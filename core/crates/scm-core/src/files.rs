//! 文件查询（对应 gui\Run-GuiReadyFiles.ps1 与 lib\GuiReady.Files.ps1 的只读部分）
//!
//! 模式：
//!   list -> 目录列表（目录在前、名称升序，最多 2000 项）
//!   info -> 单个路径元数据（不存在时返回 Exists=false）
//!   read -> 文本预览（二进制检测、编码识别与 BOM 处理）

use std::cmp::Ordering;
use std::ffi::c_void;
use std::fs;
use std::io::Read;
use std::os::windows::fs::MetadataExt;
use std::time::SystemTime;

use chrono::{DateTime, Local};
use serde_json::{json, Value};

use scm_sys::{decode_ansi, from_wide, format_error, to_wide};
use windows_sys::Win32::Foundation::{GetLastError, LocalFree, BOOL, PSID};
use windows_sys::Win32::Globalization::CompareStringW;
use windows_sys::Win32::Security::{
    GetFileSecurityW, GetSecurityDescriptorOwner, LookupAccountSidW, OWNER_SECURITY_INFORMATION,
    PSECURITY_DESCRIPTOR,
};
use windows_sys::Win32::Storage::FileSystem::GetFullPathNameW;

const FILE_ATTRIBUTE_READONLY: u32 = 0x1;
const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
const FILE_ATTRIBUTE_ARCHIVE: u32 = 0x20;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

// ---------------------------------------------------------------- 小工具

fn envelope_ok(mode: &str, data: Value) -> Value {
    crate::ctx::envelope_data(mode, data)
}

fn envelope_fail(mode: &str, msg: &str) -> Value {
    let mut v = crate::ctx::envelope_error(mode, msg);
    if let Value::Object(map) = &mut v {
        map.insert("Data".to_string(), Value::Null);
    }
    v
}

fn arg_ps_int(args: &Value, key: &str, default: i64) -> i64 {
    match args.get(key) {
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|f| f.round() as i64))
            .unwrap_or(default),
        Some(Value::String(s)) => s.trim().parse::<i64>().unwrap_or(0),
        Some(Value::Bool(b)) => {
            if *b {
                1
            } else {
                0
            }
        }
        Some(Value::Null) => 0,
        _ => default,
    }
}

fn ps_string(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => {
            if *b {
                "True".to_string()
            } else {
                "False".to_string()
            }
        }
        Some(Value::Number(n)) => n.to_string(),
        Some(other) => other.to_string(),
    }
}

fn expand_env_vars(p: &str) -> String {
    if !p.contains('%') {
        return p.to_string();
    }
    let mut out = String::with_capacity(p.len());
    let mut rest = p;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        if let Some(end) = after.find('%') {
            let name = &after[..end];
            if !name.is_empty() {
                if let Some(val) = std::env::var_os(name) {
                    out.push_str(&val.to_string_lossy());
                    rest = &after[end + 1..];
                    continue;
                }
            }
        }
        out.push('%');
        rest = after;
    }
    out.push_str(rest);
    out
}

fn is_rooted(p: &str) -> bool {
    let b = p.as_bytes();
    if b.is_empty() {
        return false;
    }
    if b[0] == b'\\' || b[0] == b'/' {
        return true;
    }
    if b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic() {
        return true;
    }
    false
}

fn get_full_path(input: &str) -> Result<String, String> {
    let replaced = input.replace('/', "\\");
    let w = to_wide(&replaced);
    unsafe {
        let needed = GetFullPathNameW(w.as_ptr(), 0, std::ptr::null_mut(), std::ptr::null_mut());
        if needed == 0 {
            return Err(format_error(GetLastError()));
        }
        let mut buf = vec![0u16; needed as usize + 1];
        let n = GetFullPathNameW(
            w.as_ptr(),
            buf.len() as u32,
            buf.as_mut_ptr(),
            std::ptr::null_mut(),
        );
        if n == 0 {
            return Err(format_error(GetLastError()));
        }
        if n as usize > buf.len() {
            let mut buf2 = vec![0u16; n as usize + 1];
            let n2 = GetFullPathNameW(
                w.as_ptr(),
                buf2.len() as u32,
                buf2.as_mut_ptr(),
                std::ptr::null_mut(),
            );
            if n2 == 0 {
                return Err(format_error(GetLastError()));
            }
            return Ok(from_wide(&buf2[..n2 as usize]));
        }
        Ok(from_wide(&buf[..n as usize]))
    }
}

fn path_root(full: &str) -> String {
    let b = full.as_bytes();
    if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\' {
        return full[..3].to_string();
    }
    if full.starts_with("\\\\") {
        let rest = &full[2..];
        if let Some(i) = rest.find('\\') {
            let after_server = &rest[i + 1..];
            if let Some(j) = after_server.find('\\') {
                let root_len = 2 + i + 1 + j + 1;
                return full[..root_len].to_string();
            }
            return full.to_string();
        }
    }
    String::new()
}

fn directory_name(full: &str) -> String {
    let root = path_root(full);
    if full == root {
        return String::new();
    }
    match full.rfind('\\') {
        Some(idx) => {
            if root.len() == idx + 1 {
                root
            } else {
                full[..idx].to_string()
            }
        }
        None => String::new(),
    }
}

fn file_extension(name: &str) -> String {
    if name.ends_with('.') {
        return String::new();
    }
    match name.rfind('.') {
        Some(i) => name[i..].to_string(),
        None => String::new(),
    }
}

/// ConvertTo-GuiReadyFilePath
fn convert_path(input: &str) -> Result<String, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("路径不能为空。".to_string());
    }
    let p = expand_env_vars(trimmed);
    if p.chars()
        .any(|c| (c as u32) <= 0x1F || matches!(c, '<' | '>' | '"' | '|' | '*' | '?'))
    {
        return Err(format!("路径包含非法字符：{}", p));
    }
    let b = p.as_bytes();
    if b.len() >= 2
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && (b.len() == 2 || (b[2] != b'\\' && b[2] != b'/'))
    {
        return Err(format!(
            "请给出完整路径（例如 C:\\Windows），不要用盘符相对路径：{}",
            p
        ));
    }
    if !is_rooted(&p) {
        return Err(format!("请使用绝对路径（例如 C:\\Windows）：{}", p));
    }
    let mut full = get_full_path(&p).map_err(|e| format!("路径无法解析：{}", e))?;
    let root = path_root(&full);
    if full.len() > root.len() && (full.ends_with('\\') || full.ends_with('/')) {
        full.pop();
    }
    Ok(full)
}

fn format_1dec(v: f64) -> String {
    let r = (v * 10.0).round() / 10.0;
    format!("{:.1}", r)
}

fn format_byte_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{} B", bytes)
    } else if bytes < 1_048_576 {
        format!("{} KB", format_1dec(bytes as f64 / 1024.0))
    } else if bytes < 1_073_741_824 {
        format!("{} MB", format_1dec(bytes as f64 / 1_048_576.0))
    } else {
        format!("{} GB", format_1dec(bytes as f64 / 1_073_741_824.0))
    }
}

fn attribute_text(attr: u32) -> String {
    let mut s = String::new();
    if attr & FILE_ATTRIBUTE_READONLY != 0 {
        s.push('R');
    }
    if attr & FILE_ATTRIBUTE_HIDDEN != 0 {
        s.push('H');
    }
    if attr & FILE_ATTRIBUTE_SYSTEM != 0 {
        s.push('S');
    }
    if attr & FILE_ATTRIBUTE_ARCHIVE != 0 {
        s.push('A');
    }
    if attr & FILE_ATTRIBUTE_DIRECTORY != 0 {
        s.push('D');
    }
    if attr & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        s.push('L');
    }
    if s.is_empty() {
        s.push('-');
    }
    s
}

fn format_system_time(t: Option<SystemTime>, fmt: &str) -> String {
    match t {
        Some(st) => {
            let dt: DateTime<Local> = st.into();
            dt.format(fmt).to_string()
        }
        None => String::new(),
    }
}

/// 与 PowerShell Sort-Object 一致：按当前用户区域设置比较字符串
fn culture_compare(a: &str, b: &str) -> Ordering {
    const LOCALE_USER_DEFAULT: u32 = 0x400;
    unsafe {
        let aw = to_wide(a);
        let bw = to_wide(b);
        let r = CompareStringW(
            LOCALE_USER_DEFAULT,
            0,
            aw.as_ptr(),
            -1,
            bw.as_ptr(),
            -1,
        );
        match r {
            1 => Ordering::Less,
            3 => Ordering::Greater,
            2 => Ordering::Equal,
            _ => a.cmp(b),
        }
    }
}

// ---------------------------------------------------------------- 所有者

#[link(name = "advapi32")]
extern "system" {
    fn ConvertSidToStringSidW(sid: PSID, string_sid: *mut *mut u16) -> BOOL;
}

fn sid_to_string(sid: PSID) -> Option<String> {
    unsafe {
        let mut ptr: *mut u16 = std::ptr::null_mut();
        if ConvertSidToStringSidW(sid, &mut ptr) == 0 || ptr.is_null() {
            return None;
        }
        let mut len = 0usize;
        while *ptr.add(len) != 0 {
            len += 1;
            if len > 512 {
                break;
            }
        }
        let s = from_wide(std::slice::from_raw_parts(ptr, len));
        LocalFree(ptr as *mut c_void);
        Some(s)
    }
}

fn sid_to_account(sid: PSID) -> Option<String> {
    unsafe {
        let mut name_len: u32 = 0;
        let mut domain_len: u32 = 0;
        let mut sid_type: i32 = 0;
        LookupAccountSidW(
            std::ptr::null(),
            sid,
            std::ptr::null_mut(),
            &mut name_len,
            std::ptr::null_mut(),
            &mut domain_len,
            &mut sid_type,
        );
        if name_len == 0 {
            return sid_to_string(sid);
        }
        let mut name_buf = vec![0u16; name_len as usize + 1];
        let mut domain_buf = vec![0u16; domain_len as usize + 1];
        let ok = LookupAccountSidW(
            std::ptr::null(),
            sid,
            name_buf.as_mut_ptr(),
            &mut name_len,
            domain_buf.as_mut_ptr(),
            &mut domain_len,
            &mut sid_type,
        );
        if ok == 0 {
            return sid_to_string(sid);
        }
        let name = from_wide(&name_buf[..name_len as usize]);
        let domain = from_wide(&domain_buf[..domain_len as usize]);
        if domain.is_empty() {
            Some(name)
        } else {
            Some(format!("{}\\{}", domain, name))
        }
    }
}

fn get_owner(path: &str) -> Option<String> {
    unsafe {
        let w = to_wide(path);
        let mut needed: u32 = 0;
        GetFileSecurityW(
            w.as_ptr(),
            OWNER_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            0,
            &mut needed,
        );
        if needed == 0 {
            return None;
        }
        let mut buf = vec![0u8; needed as usize];
        if GetFileSecurityW(
            w.as_ptr(),
            OWNER_SECURITY_INFORMATION,
            buf.as_mut_ptr() as PSECURITY_DESCRIPTOR,
            needed,
            &mut needed,
        ) == 0
        {
            return None;
        }
        let mut sid: PSID = std::ptr::null_mut();
        let mut defaulted: BOOL = 0;
        if GetSecurityDescriptorOwner(
            buf.as_mut_ptr() as PSECURITY_DESCRIPTOR,
            &mut sid,
            &mut defaulted,
        ) == 0
            || sid.is_null()
        {
            return None;
        }
        sid_to_account(sid)
    }
}

// ---------------------------------------------------------------- list

struct FileItem {
    name: String,
    full_name: String,
    is_dir: bool,
    is_link: bool,
    size: u64,
    size_text: String,
    type_text: String,
    modified: String,
    attributes: String,
    hidden: bool,
}

fn require_path(args: &Value) -> Result<String, String> {
    let p = ps_string(args.get("Path"));
    if p.is_empty() {
        return Err(
            "Cannot bind argument to parameter 'Path' because it is an empty string.".to_string(),
        );
    }
    Ok(p)
}

fn list_dir(args: &Value) -> Result<Value, String> {
    let path_arg = require_path(args)?;
    let show_hidden = crate::ctx::arg_bool(args, "ShowHidden", false);
    let full = convert_path(&path_arg)?;
    let is_dir = fs::metadata(&full).map(|m| m.is_dir()).unwrap_or(false);
    if !is_dir {
        return Err(format!("目录不存在：{}", full));
    }
    let rd = fs::read_dir(&full).map_err(|e| e.to_string())?;
    let mut list: Vec<FileItem> = Vec::new();
    for ent in rd {
        let ent = match ent {
            Ok(e) => e,
            Err(_) => continue,
        };
        let name = ent.file_name().to_string_lossy().into_owned();
        let entry_path = ent.path();
        let md = match fs::symlink_metadata(&entry_path) {
            Ok(m) => m,
            Err(_) => continue,
        };
        let attr = md.file_attributes();
        let hidden =
            (attr & FILE_ATTRIBUTE_HIDDEN != 0) || (attr & FILE_ATTRIBUTE_SYSTEM != 0);
        if !show_hidden && hidden {
            continue;
        }
        let is_dir = attr & FILE_ATTRIBUTE_DIRECTORY != 0;
        let is_link = attr & FILE_ATTRIBUTE_REPARSE_POINT != 0;
        let size = if is_dir { 0 } else { md.len() };
        let size_text = if is_dir {
            "—".to_string()
        } else {
            format_byte_size(size)
        };
        let type_text = if is_dir {
            "文件夹".to_string()
        } else if is_link {
            "链接".to_string()
        } else {
            let ext = file_extension(&name);
            if !ext.is_empty() {
                format!("{} 文件", ext.trim_start_matches('.').to_uppercase())
            } else {
                "文件".to_string()
            }
        };
        let modified = format_system_time(md.modified().ok(), "%Y-%m-%d %H:%M:%S");
        let full_name = entry_path.to_string_lossy().into_owned();
        list.push(FileItem {
            name,
            full_name,
            is_dir,
            is_link,
            size,
            size_text,
            type_text,
            modified,
            attributes: attribute_text(attr),
            hidden,
        });
    }

    list.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| culture_compare(&a.name.to_lowercase(), &b.name.to_lowercase()))
    });

    let total = list.len();
    let truncated = total > 2000;
    if truncated {
        list.truncate(2000);
    }
    let items: Vec<Value> = list
        .iter()
        .map(|it| {
            json!({
                "Name": it.name,
                "FullName": it.full_name,
                "IsDir": it.is_dir,
                "IsLink": it.is_link,
                "Size": it.size,
                "SizeText": it.size_text,
                "Type": it.type_text,
                "Modified": it.modified,
                "Attributes": it.attributes,
                "Hidden": it.hidden,
            })
        })
        .collect();

    Ok(json!({
        "Path": full,
        "Parent": directory_name(&full),
        "Total": total,
        "Truncated": truncated,
        "Items": items,
    }))
}

// ---------------------------------------------------------------- info

fn path_info(args: &Value) -> Result<Value, String> {
    let path_arg = require_path(args)?;
    let full = convert_path(&path_arg)?;
    let exists = fs::metadata(&full).is_ok();
    if !exists {
        return Ok(json!({
            "Exists": false,
            "FullName": full,
            "Parent": directory_name(&full),
            "IsDir": false,
            "IsReparsePoint": false,
            "Size": 0,
            "SizeText": "",
            "Created": "",
            "Modified": "",
            "Accessed": "",
            "Attributes": "",
            "Owner": "",
        }));
    }
    let md = fs::symlink_metadata(&full).map_err(|e| e.to_string())?;
    let attr = md.file_attributes();
    let is_dir = attr & FILE_ATTRIBUTE_DIRECTORY != 0;
    let is_reparse = attr & FILE_ATTRIBUTE_REPARSE_POINT != 0;
    let size = if is_dir { 0 } else { md.len() };
    let size_text = if is_dir {
        "—".to_string()
    } else {
        format_byte_size(size)
    };
    let created = format_system_time(md.created().ok(), "%Y-%m-%d %H:%M:%S");
    let modified = format_system_time(md.modified().ok(), "%Y-%m-%d %H:%M:%S");
    let accessed = format_system_time(md.accessed().ok(), "%Y-%m-%d %H:%M:%S");
    let owner = get_owner(&full).unwrap_or_default();

    Ok(json!({
        "Exists": true,
        "FullName": full,
        "Parent": directory_name(&full),
        "IsDir": is_dir,
        "IsReparsePoint": is_reparse,
        "Size": size,
        "SizeText": size_text,
        "Created": created,
        "Modified": modified,
        "Accessed": accessed,
        "Attributes": attribute_text(attr),
        "Owner": owner,
    }))
}

// ---------------------------------------------------------------- read

fn read_text(args: &Value) -> Result<Value, String> {
    let path_arg = require_path(args)?;
    let full = convert_path(&path_arg)?;
    match fs::metadata(&full) {
        Ok(m) if m.is_dir() => return Err("这是目录，不能按文本预览。".to_string()),
        Ok(_) => {}
        Err(_) => return Err(format!("文件不存在：{}", full)),
    }

    let mut max_kb = arg_ps_int(args, "MaxKB", 256);
    if max_kb < 1 {
        max_kb = 1;
    }
    if max_kb > 4096 {
        max_kb = 4096;
    }
    let char_limit = (max_kb as usize) * 1024;

    let meta = fs::metadata(&full).map_err(|e| e.to_string())?;
    let size = meta.len();
    let mut f = fs::File::open(&full).map_err(|e| e.to_string())?;

    let head_want = std::cmp::min(8192usize, size as usize);
    let mut head = vec![0u8; head_want];
    let mut n = 0usize;
    while n < head_want {
        let k = f.read(&mut head[n..]).map_err(|e| e.to_string())?;
        if k == 0 {
            break;
        }
        n += k;
    }
    head.truncate(n);

    if head.contains(&0u8) {
        return Ok(json!({
            "Path": full,
            "Text": "",
            "Binary": true,
            "Truncated": false,
            "Size": size,
            "Encoding": "二进制",
            "Lines": 0,
        }));
    }

    #[derive(PartialEq)]
    enum Enc {
        Utf8Bom,
        Utf8,
        Utf16Le,
        Utf16Be,
        Ansi,
    }
    let (enc, enc_name) = if n >= 3 && head[0] == 0xEF && head[1] == 0xBB && head[2] == 0xBF {
        (Enc::Utf8Bom, "UTF-8 (BOM)")
    } else if n >= 2 && head[0] == 0xFF && head[1] == 0xFE {
        (Enc::Utf16Le, "UTF-16 LE")
    } else if n >= 2 && head[0] == 0xFE && head[1] == 0xFF {
        (Enc::Utf16Be, "UTF-16 BE")
    } else {
        // 严格 UTF-8 校验头部，失败回退 ANSI
        let ok = if n == 0 {
            true
        } else {
            std::str::from_utf8(&head).is_ok()
        };
        if ok {
            (Enc::Utf8, "UTF-8")
        } else {
            (Enc::Ansi, "ANSI")
        }
    };

    // 有界读取：每个字符最多 4 字节，再多读一点用于判断是否截断
    let max_read: usize = (char_limit.saturating_add(2))
        .saturating_mul(4)
        .saturating_add(16)
        .min(usize::MAX as usize);
    use std::io::{Seek, SeekFrom};
    f.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    let mut buf: Vec<u8> = Vec::with_capacity(std::cmp::min(max_read, size as usize).saturating_add(1));
    let mut chunk = [0u8; 65536];
    while buf.len() < max_read {
        let want = std::cmp::min(chunk.len(), max_read - buf.len());
        let k = f.read(&mut chunk[..want]).map_err(|e| e.to_string())?;
        if k == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..k]);
    }

    let decoded: String = match enc {
        Enc::Utf8Bom => {
            let body = if buf.len() >= 3 { &buf[3..] } else { &buf[..] };
            encoding_rs::UTF_8
                .decode_without_bom_handling(body)
                .0
                .into_owned()
        }
        Enc::Utf8 => encoding_rs::UTF_8
            .decode_without_bom_handling(&buf)
            .0
            .into_owned(),
        Enc::Utf16Le => {
            let body = if buf.len() >= 2 { &buf[2..] } else { &buf[..] };
            encoding_rs::UTF_16LE
                .decode_without_bom_handling(body)
                .0
                .into_owned()
        }
        Enc::Utf16Be => {
            let body = if buf.len() >= 2 { &buf[2..] } else { &buf[..] };
            encoding_rs::UTF_16BE
                .decode_without_bom_handling(body)
                .0
                .into_owned()
        }
        Enc::Ansi => decode_ansi(&buf),
    };

    let total_chars = decoded.chars().count();
    let truncated = total_chars > char_limit;
    let text: String = if truncated {
        decoded.chars().take(char_limit).collect()
    } else {
        decoded
    };
    // PowerShell 原实现：$lines 初值为 1，空文本也返回 1
    let lines = if text.is_empty() {
        1
    } else {
        text.matches('\n').count() + 1
    };

    Ok(json!({
        "Path": full,
        "Text": text,
        "Binary": false,
        "Truncated": truncated,
        "Size": size,
        "Encoding": enc_name,
        "Lines": lines,
    }))
}

// ---------------------------------------------------------------- 入口

pub fn handle(mode: &str, args: &Value, _ctx: &crate::ctx::Ctx) -> Option<Value> {
    match mode {
        "list" => Some(match list_dir(args) {
            Ok(data) => envelope_ok("list", data),
            Err(msg) => envelope_fail("list", &msg),
        }),
        "info" => Some(match path_info(args) {
            Ok(data) => envelope_ok("info", data),
            Err(msg) => envelope_fail("info", &msg),
        }),
        "read" => Some(match read_text(args) {
            Ok(data) => envelope_ok("read", data),
            Err(msg) => envelope_fail("read", &msg),
        }),
        other => Some(envelope_fail(other, &format!("unknown mode: {}", other))),
    }
}
