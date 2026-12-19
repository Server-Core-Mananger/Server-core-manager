//! 程序兼容档案（对应 gui\Run-GuiReadyCatalog.ps1 与 lib\GuiReady.Catalog.ps1）
//!
//! 模式：
//!   list   -> 内置档案 + 用户档案的全部条目
//!   add    -> 写入/覆盖一条用户档案条目
//!   remove -> 按 Id 删除一条用户档案条目（内置条目不可删）
//!
//! 同时导出 PE 头解析、版本信息读取与规则匹配，供 programs.rs 复用。

use std::ffi::c_void;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};

use regex::RegexBuilder;
use serde_json::{json, Value};

use scm_sys::time::LocalDateTime;
use scm_sys::{format_error, from_wide, to_wide};
use windows_sys::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, GetFullPathNameW, VerQueryValueW,
};

const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;

const USER_CATALOG_DESC: &str = "GuiReady 用户档案（你自己的实测结论，优先级高于内置档案）";

// ---------------------------------------------------------------- 基础工具

pub(crate) fn catalog_file(root: &Path) -> PathBuf {
    root.join("lib").join("catalog.json")
}

pub(crate) fn user_catalog_file(root: &Path) -> PathBuf {
    root.join("lib").join("catalog.user.json")
}

pub(crate) fn path_exists(p: &str) -> bool {
    if p.is_empty() {
        return false;
    }
    fs::metadata(p).is_ok()
}

pub(crate) fn is_leaf(p: &str) -> bool {
    if p.is_empty() {
        return false;
    }
    fs::metadata(p).map(|m| m.is_file()).unwrap_or(false)
}

pub(crate) fn read_text_utf8(path: &Path) -> Result<String, String> {
    let bytes = fs::read(path).map_err(|e| e.to_string())?;
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let mut w = Vec::with_capacity((bytes.len() - 2) / 2);
        for chunk in bytes[2..].chunks_exact(2) {
            w.push(u16::from_le_bytes([chunk[0], chunk[1]]));
        }
        return Ok(String::from_utf16_lossy(&w));
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let mut w = Vec::with_capacity((bytes.len() - 2) / 2);
        for chunk in bytes[2..].chunks_exact(2) {
            w.push(u16::from_be_bytes([chunk[0], chunk[1]]));
        }
        return Ok(String::from_utf16_lossy(&w));
    }
    let body = if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        &bytes[3..]
    } else {
        &bytes[..]
    };
    Ok(String::from_utf8_lossy(body).into_owned())
}

pub(crate) fn read_json_ps(path: &Path) -> Result<Value, String> {
    let text = read_text_utf8(path)?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

pub(crate) fn write_json_bom(path: &Path, value: &Value) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    let text = text.replace('\n', "\r\n");
    let mut bytes = Vec::with_capacity(text.len() + 3);
    bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    bytes.extend_from_slice(text.as_bytes());
    fs::write(path, bytes).map_err(|e| e.to_string())
}

pub(crate) fn get_full_path(input: &str) -> Result<String, String> {
    let replaced = input.replace('/', "\\");
    let w = to_wide(&replaced);
    unsafe {
        let needed = GetFullPathNameW(w.as_ptr(), 0, std::ptr::null_mut(), std::ptr::null_mut());
        if needed == 0 {
            return Err(format_error(windows_sys::Win32::Foundation::GetLastError()));
        }
        let mut buf = vec![0u16; needed as usize + 1];
        let n = GetFullPathNameW(
            w.as_ptr(),
            buf.len() as u32,
            buf.as_mut_ptr(),
            std::ptr::null_mut(),
        );
        if n == 0 {
            return Err(format_error(windows_sys::Win32::Foundation::GetLastError()));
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
                return Err(format_error(windows_sys::Win32::Foundation::GetLastError()));
            }
            return Ok(from_wide(&buf2[..n2 as usize]));
        }
        Ok(from_wide(&buf[..n as usize]))
    }
}

fn split_dir_file(full: &str) -> (String, String) {
    match full.rfind('\\') {
        Some(idx) => {
            let file = full[idx + 1..].to_string();
            let dir = if idx == 2 && full.as_bytes().get(1) == Some(&b':') {
                full[..idx + 1].to_string()
            } else if idx == 0 {
                "\\".to_string()
            } else {
                full[..idx].to_string()
            };
            (dir, file)
        }
        None => (String::new(), full.to_string()),
    }
}

pub(crate) fn file_name_without_ext(name: &str) -> String {
    match name.rfind('.') {
        Some(idx) => name[..idx].to_string(),
        None => name.to_string(),
    }
}

pub(crate) fn ci_eq(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

fn get_ci<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    let m = v.as_object()?;
    if let Some(x) = m.get(key) {
        return Some(x);
    }
    for (k, val) in m {
        if k.eq_ignore_ascii_case(key) {
            return Some(val);
        }
    }
    None
}

fn format_ps_object(m: &serde_json::Map<String, Value>) -> String {
    let parts: Vec<String> = m
        .iter()
        .map(|(k, v)| format!("{}={}", k, ps_cast_string(Some(v))))
        .collect();
    format!("@{{{}}}", parts.join("; "))
}

/// 模拟 PowerShell 的 `[string]$value`
pub(crate) fn ps_cast_string(v: Option<&Value>) -> String {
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
        Some(Value::Number(n)) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(f) = n.as_f64() {
                if f.fract() == 0.0 && f.abs() < 9.0e15 {
                    format!("{}", f as i64)
                } else {
                    n.to_string()
                }
            } else {
                n.to_string()
            }
        }
        Some(Value::Array(a)) => a
            .iter()
            .map(|x| ps_cast_string(Some(x)))
            .collect::<Vec<_>>()
            .join(" "),
        Some(Value::Object(m)) => format_ps_object(m),
    }
}

/// PowerShell `-join` 对 PSCustomObject 的转换结果是空串（`[string]` 却会给出 @{...}）
fn join_element_string(v: &Value) -> String {
    match v {
        Value::Object(_) | Value::Array(_) | Value::Null => String::new(),
        other => ps_cast_string(Some(other)),
    }
}

pub(crate) fn arg_ps_string(args: &Value, key: &str, default: &str) -> String {
    match get_ci(args, key) {
        None | Some(Value::Null) => default.to_string(),
        Some(v) => ps_cast_string(Some(v)),
    }
}

fn array_like(v: Option<&Value>) -> Vec<Value> {
    match v {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(a)) => a.clone(),
        Some(other) => vec![other.clone()],
    }
}

fn log_line(root: &Path, file: &str, level: &str, msg: &str) {
    let dir = root.join("logs");
    let _ = fs::create_dir_all(&dir);
    let p = dir.join(file);
    let now = LocalDateTime::now();
    let line = format!(
        "[{:02}:{:02}:{:02}] [{}] {}\r\n",
        now.hour, now.minute, now.second, level, msg
    );
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&p) {
        let _ = f.write_all(line.as_bytes());
    }
}

// ---------------------------------------------------------------- 版本信息

fn file_version_strings(path: &str) -> (String, String) {
    let wide = to_wide(path);
    unsafe {
        let mut handle: u32 = 0;
        let size = GetFileVersionInfoSizeW(wide.as_ptr(), &mut handle);
        if size == 0 {
            return (String::new(), String::new());
        }
        let mut buf = vec![0u8; size as usize];
        if GetFileVersionInfoW(wide.as_ptr(), 0, size, buf.as_mut_ptr() as *mut c_void) == 0 {
            return (String::new(), String::new());
        }

        let mut lang: u16 = 0x0409;
        let mut codepage: u16 = 0x04B0;
        let tr = to_wide("\\VarFileInfo\\Translation");
        let mut ptr: *mut c_void = std::ptr::null_mut();
        let mut len: u32 = 0;
        if VerQueryValueW(
            buf.as_ptr() as *const c_void,
            tr.as_ptr(),
            &mut ptr,
            &mut len,
        ) != 0
            && !ptr.is_null()
            && len >= 4
        {
            let bytes = std::slice::from_raw_parts(ptr as *const u8, 4);
            lang = u16::from_le_bytes([bytes[0], bytes[1]]);
            codepage = u16::from_le_bytes([bytes[2], bytes[3]]);
        }

        let query = |key: &str, lang: u16, codepage: u16| -> String {
            let sub = to_wide(&format!(
                "\\StringFileInfo\\{:04x}{:04x}\\{}",
                lang, codepage, key
            ));
            let mut p: *mut c_void = std::ptr::null_mut();
            let mut l: u32 = 0;
            if VerQueryValueW(
                buf.as_ptr() as *const c_void,
                sub.as_ptr(),
                &mut p,
                &mut l,
            ) != 0
                && !p.is_null()
                && l > 0
            {
                let words = std::slice::from_raw_parts(p as *const u16, l as usize);
                let end = words.iter().position(|&c| c == 0).unwrap_or(words.len());
                String::from_utf16_lossy(&words[..end])
            } else {
                String::new()
            }
        };

        let mut product = query("ProductName", lang, codepage);
        let mut desc = query("FileDescription", lang, codepage);
        if product.is_empty() {
            product = query("ProductName", 0x0409, 0x04B0);
        }
        if desc.is_empty() {
            desc = query("FileDescription", 0x0409, 0x04B0);
        }
        (product, desc)
    }
}

// ---------------------------------------------------------------- PE 解析

struct PeInfo {
    error: String,
    subsystem_name: String,
    is_dotnet: bool,
}

fn read_at(f: &mut File, len: u64, off: u64, buf: &mut [u8]) -> Result<(), String> {
    if off > len || (buf.len() as u64) > len.saturating_sub(off) {
        return Err("无法从流的末尾读取足够的字节。".to_string());
    }
    f.seek(SeekFrom::Start(off)).map_err(|e| e.to_string())?;
    f.read_exact(buf).map_err(|e| e.to_string())?;
    Ok(())
}

fn u16_at(f: &mut File, len: u64, off: u64) -> Result<u16, String> {
    let mut b = [0u8; 2];
    read_at(f, len, off, &mut b)?;
    Ok(u16::from_le_bytes(b))
}

fn u32_at(f: &mut File, len: u64, off: u64) -> Result<u32, String> {
    let mut b = [0u8; 4];
    read_at(f, len, off, &mut b)?;
    Ok(u32::from_le_bytes(b))
}

fn parse_pe_file(f: &mut File, len: u64, info: &mut PeInfo) -> Result<(), String> {
    if len < 0x40 {
        return Err("文件太小，不是 PE 镜像".to_string());
    }
    if u16_at(f, len, 0)? != 0x5A4D {
        return Err("缺少 MZ 头，不是 PE 镜像".to_string());
    }
    let pe_off = u32_at(f, len, 0x3C)? as u64;
    if pe_off == 0 || pe_off > len.saturating_sub(24) {
        return Err("e_lfanew 非法".to_string());
    }
    if u32_at(f, len, pe_off)? != 0x0000_4550 {
        return Err("缺少 PE 签名".to_string());
    }
    let _machine = u16_at(f, len, pe_off + 4)?;
    let num_sections = u16_at(f, len, pe_off + 6)?;
    let opt_size = u16_at(f, len, pe_off + 20)?;

    let opt_start = pe_off + 24;
    let magic = u16_at(f, len, opt_start)?;
    if magic != 0x10B && magic != 0x20B {
        return Err("不支持的 Optional Header Magic".to_string());
    }
    let is64 = magic == 0x20B;

    let subsystem = u16_at(f, len, opt_start + 68)?;
    info.subsystem_name = match subsystem {
        2 => "GUI".to_string(),
        3 => "Console".to_string(),
        other => format!("其他({})", other),
    };

    let (num_rva_off, dd_off) = if is64 {
        (opt_start + 108, opt_start + 112)
    } else {
        (opt_start + 92, opt_start + 96)
    };
    let num_rva = u32_at(f, len, num_rva_off)?;
    let count = std::cmp::min(num_rva, 16) as usize;
    let mut dirs: Vec<(u32, u32)> = Vec::with_capacity(count);
    for i in 0..count {
        let base = dd_off + (i as u64) * 8;
        let rva = u32_at(f, len, base)?;
        let sz = u32_at(f, len, base + 4)?;
        dirs.push((rva, sz));
    }

    // 读取节表（截断时与 PowerShell 一样直接停止）
    let sec_start = opt_start + opt_size as u64;
    for i in 0..(num_sections as u64) {
        let pos = sec_start + i * 40;
        if pos + 40 > len {
            break;
        }
        let mut buf = [0u8; 40];
        read_at(f, len, pos, &mut buf)?;
    }

    if count > 14 && dirs[14].0 > 0 {
        info.is_dotnet = true;
    }
    Ok(())
}

fn pe_info(path: &str) -> PeInfo {
    let mut info = PeInfo {
        error: String::new(),
        subsystem_name: String::new(),
        is_dotnet: false,
    };
    if !path_exists(path) {
        info.error = format!("路径不存在: {}", path);
        return info;
    }
    let mut f = match File::open(path) {
        Ok(f) => f,
        Err(e) => {
            info.error = e.to_string();
            return info;
        }
    };
    let len = match f.metadata() {
        Ok(m) => m.len(),
        Err(e) => {
            info.error = e.to_string();
            return info;
        }
    };
    if let Err(e) = parse_pe_file(&mut f, len, &mut info) {
        info.error = e;
    }
    info
}

// ---------------------------------------------------------------- 类型标签

fn list_children(dir: &str, limit: usize) -> Vec<(String, bool, String)> {
    let mut out = Vec::new();
    if limit == 0 || dir.is_empty() {
        return out;
    }
    let rd = match fs::read_dir(dir) {
        Ok(r) => r,
        Err(_) => return out,
    };
    for entry in rd.flatten() {
        let meta = match entry.metadata() {
            Ok(m) => m,
            Err(_) => continue,
        };
        let attrs = meta.file_attributes();
        if attrs & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM) != 0 {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let full = entry.path().to_string_lossy().into_owned();
        out.push((name, meta.is_dir(), full));
        if out.len() >= limit {
            break;
        }
    }
    out
}

fn contains_bytes(hay: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || needle.len() > hay.len() {
        return false;
    }
    hay.windows(needle.len()).any(|w| w == needle)
}

fn file_kind_tag(path: &str, is_dotnet: bool, pe_error_empty: bool) -> String {
    let mut tags: Vec<&'static str> = Vec::new();
    let (dir, _) = split_dir_file(path);
    let base = Path::new(&dir);

    let markers = [
        "resources\\app.asar",
        "resources\\app",
        "resources.pak",
        "icudtl.dat",
        "v8_context_snapshot.bin",
        "libEGL.dll",
        "libGLESv2.dll",
    ];
    for m in markers.iter() {
        if path_exists(&base.join(m).to_string_lossy()) {
            tags.push("Electron/Chromium");
            break;
        }
    }

    if tags.is_empty() {
        let leafs = [
            "resources\\app",
            "resources\\app.asar",
            "resources.pak",
            "icudtl.dat",
            "v8_context_snapshot.bin",
        ];
        let lvl1 = list_children(&dir, 10);
        'outer: for (_, is_dir, s1) in lvl1.iter() {
            if !*is_dir {
                continue;
            }
            for leaf in leafs.iter() {
                if path_exists(&Path::new(s1).join(leaf).to_string_lossy()) {
                    tags.push("Electron/Chromium");
                    break;
                }
            }
            if !tags.is_empty() {
                break;
            }
            let lvl2 = list_children(s1, 10);
            for (_, is_dir2, s2) in lvl2.iter() {
                if !*is_dir2 {
                    continue;
                }
                for leaf in leafs.iter() {
                    if path_exists(&Path::new(s2).join(leaf).to_string_lossy()) {
                        tags.push("Electron/Chromium");
                        break;
                    }
                }
                if !tags.is_empty() {
                    break;
                }
            }
            if !tags.is_empty() {
                break 'outer;
            }
        }
    }

    if is_dotnet && pe_error_empty {
        let text: Vec<u8> = match fs::metadata(path) {
            Ok(m) if m.len() <= 67_108_864 => fs::read(path).unwrap_or_default(),
            _ => Vec::new(),
        };
        if !text.is_empty() {
            let wpf = [
                "PresentationFramework",
                "PresentationCore",
                "WindowsBase",
                "ReachFramework",
            ]
            .iter()
            .filter(|m| contains_bytes(&text, m.as_bytes()))
            .count();
            if wpf >= 2 {
                tags.push("WPF");
            }
            if contains_bytes(&text, b"System.Windows.Forms") {
                tags.push("WinForms");
            }
            if contains_bytes(&text, b"Avalonia") {
                tags.push("Avalonia");
            }
        }
    }

    tags.join(" + ")
}

// ---------------------------------------------------------------- 档案上下文与匹配

#[derive(Clone, Default)]
pub(crate) struct CatalogContext {
    pub exists: bool,
    pub full_path: String,
    pub file_name: String,
    pub exe_name: String,
    pub dir: String,
    pub product_name: String,
    pub file_description: String,
    pub kind_tag: String,
    pub subsystem: String,
    pub is_dotnet: bool,
    pub required_runtime: String,
    pub file_inside: String,
}

pub(crate) fn build_context(exe_path: &str) -> CatalogContext {
    let mut ctx = CatalogContext::default();
    if !path_exists(exe_path) {
        return ctx;
    }
    let full = get_full_path(exe_path).unwrap_or_else(|_| exe_path.to_string());
    let (dir, file_name) = split_dir_file(&full);
    let exe_name = file_name_without_ext(&file_name);

    ctx.exists = true;
    ctx.full_path = full.clone();
    ctx.file_name = file_name;
    ctx.exe_name = exe_name;
    ctx.dir = dir.clone();

    let (product_name, file_description) = file_version_strings(&full);
    ctx.product_name = product_name;
    ctx.file_description = file_description;

    let pe = pe_info(&full);
    ctx.subsystem = pe.subsystem_name;
    ctx.is_dotnet = pe.is_dotnet;
    ctx.kind_tag = file_kind_tag(&full, pe.is_dotnet, pe.error.is_empty());

    // 两个 runner 只加载 Common/PeInspect/Catalog(/Command)，没有 DotNet 模块，
    // 因此 Get-GuiReadyRequiredRuntime 不存在，RequiredRuntime 保持空串。

    let mut names: Vec<String> = Vec::new();
    let lvl1 = list_children(&dir, 40);
    for (n, _, _) in lvl1.iter() {
        names.push(n.clone());
    }
    let mut dir_count = 0;
    for (_, is_dir, full1) in lvl1.iter() {
        if !*is_dir {
            continue;
        }
        if dir_count >= 15 {
            break;
        }
        dir_count += 1;
        for (n2, _, _) in list_children(full1, 40) {
            names.push(n2);
        }
    }
    ctx.file_inside = names.join("|");

    ctx
}

#[derive(Clone)]
pub(crate) struct CatalogRule {
    pub field: String,
    pub pattern: String,
}

#[derive(Clone)]
pub(crate) struct CatalogEntry {
    pub id: String,
    pub name: String,
    pub rules: Vec<CatalogRule>,
    pub type_: String,
    pub verdict: String,
    pub required_runtime_values: Vec<Value>,
    pub launch_args: String,
    pub verified_on: String,
    pub notes: String,
    pub evidence: String,
    pub is_user: bool,
    pub source: String,
}

impl CatalogEntry {
    pub fn required_runtime_joined(&self) -> String {
        self.required_runtime_values
            .iter()
            .map(join_element_string)
            .collect::<Vec<_>>()
            .join("、")
    }

    pub fn match_joined(&self) -> String {
        self.rules
            .iter()
            .map(|r| r.pattern.clone())
            .collect::<Vec<_>>()
            .join("、")
    }
}

fn entry_from_value(e: &Value, is_user: bool, source: &str) -> CatalogEntry {
    let rules = array_like(get_ci(e, "match"))
        .into_iter()
        .map(|r| CatalogRule {
            field: ps_cast_string(get_ci(&r, "field")),
            pattern: ps_cast_string(get_ci(&r, "pattern")),
        })
        .collect();
    CatalogEntry {
        id: ps_cast_string(get_ci(e, "id")),
        name: ps_cast_string(get_ci(e, "name")),
        rules,
        type_: ps_cast_string(get_ci(e, "type")),
        verdict: ps_cast_string(get_ci(e, "verdict")),
        required_runtime_values: array_like(get_ci(e, "requiredRuntime")),
        launch_args: ps_cast_string(get_ci(e, "launchArgs")),
        verified_on: ps_cast_string(get_ci(e, "verifiedOn")),
        notes: ps_cast_string(get_ci(e, "notes")),
        evidence: ps_cast_string(get_ci(e, "evidence")),
        is_user,
        source: source.to_string(),
    }
}

pub(crate) fn load_catalog(root: &Path, log_file: Option<&str>) -> Vec<CatalogEntry> {
    let files = [
        (catalog_file(root), false, "catalog.json"),
        (user_catalog_file(root), true, "catalog.user.json"),
    ];
    let mut all = Vec::new();
    for (path, is_user, leaf) in files.iter() {
        if !path.exists() {
            continue;
        }
        let text = match read_text_utf8(path) {
            Ok(t) => t,
            Err(e) => {
                if let Some(lf) = log_file {
                    log_line(
                        root,
                        lf,
                        "WARN",
                        &format!("读取档案失败 {}: {}", path.display(), e),
                    );
                }
                continue;
            }
        };
        if text.trim().is_empty() {
            if let Some(lf) = log_file {
                log_line(
                    root,
                    lf,
                    "WARN",
                    &format!("读取档案失败 {}: 内容为空", path.display()),
                );
            }
            continue;
        }
        let v: Value = match serde_json::from_str(&text) {
            Ok(v) => v,
            Err(e) => {
                if let Some(lf) = log_file {
                    log_line(
                        root,
                        lf,
                        "WARN",
                        &format!("读取档案失败 {}: {}", path.display(), e),
                    );
                }
                continue;
            }
        };
        let entries = match get_ci(&v, "entries") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(a)) => a.clone(),
            Some(other) => vec![other.clone()],
        };
        for e in entries.iter() {
            all.push(entry_from_value(e, *is_user, leaf));
        }
    }
    all
}

fn regex_hit(pattern: &str, text: &str) -> bool {
    match RegexBuilder::new(pattern).case_insensitive(true).build() {
        Ok(re) => re.is_match(text),
        Err(_) => false,
    }
}

fn rule_matches(rule: &CatalogRule, ctx: &CatalogContext) -> bool {
    let text = match rule.field.as_str() {
        "ExeName" => &ctx.exe_name,
        "FileName" => &ctx.file_name,
        "ProductName" => &ctx.product_name,
        "FileDescription" => &ctx.file_description,
        "KindTag" => &ctx.kind_tag,
        "DirContains" => &ctx.dir,
        "FullPath" => &ctx.full_path,
        "Subsystem" => &ctx.subsystem,
        "RequiredRuntime" => &ctx.required_runtime,
        "FileInside" => &ctx.file_inside,
        _ => return false,
    };
    regex_hit(&rule.pattern, text)
}

pub(crate) fn find_entry<'a>(
    entries: &'a [CatalogEntry],
    ctx: &CatalogContext,
) -> Option<&'a CatalogEntry> {
    if !ctx.exists {
        return None;
    }
    for e in entries.iter() {
        if e.rules.is_empty() {
            continue;
        }
        if e.rules.iter().all(|r| rule_matches(r, ctx)) {
            return Some(e);
        }
    }
    None
}

// ---------------------------------------------------------------- 用户档案读写

fn raw_entries_of_doc(doc: &Value) -> Vec<Value> {
    match get_ci(doc, "entries") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(a)) => a.clone(),
        Some(other) => vec![other.clone()],
    }
}

fn add_user_entry(
    root: &Path,
    id: &str,
    name: &str,
    exe_pattern: &str,
    verdict: &str,
    type_: &str,
    launch_args: &str,
    notes: &str,
    evidence: &str,
    verified_on: &str,
    log_file: &str,
) -> bool {
    let file = user_catalog_file(root);
    let mut entries: Vec<Value> = if file.exists() {
        match read_json_ps(&file) {
            Ok(doc) => raw_entries_of_doc(&doc),
            Err(_) => Vec::new(),
        }
    } else {
        Vec::new()
    };

    entries.retain(|e| !ci_eq(&ps_cast_string(get_ci(e, "id")), id));

    let new_entry = json!({
        "id": id,
        "name": name,
        "match": [ { "field": "ExeName", "pattern": exe_pattern } ],
        "type": type_,
        "verdict": verdict,
        "requiredRuntime": [],
        "launchArgs": launch_args,
        "verifiedOn": verified_on,
        "notes": notes,
        "evidence": evidence,
    });
    entries.push(new_entry);

    let out = json!({
        "version": 1,
        "description": USER_CATALOG_DESC,
        "entries": entries,
    });

    match write_json_bom(&file, &out) {
        Ok(_) => {
            log_line(
                root,
                log_file,
                "OK",
                &format!(
                    "已写入用户档案: {}（条目 {}）",
                    file.to_string_lossy(),
                    entries.len()
                ),
            );
            true
        }
        Err(e) => {
            log_line(
                root,
                log_file,
                "ERROR",
                &format!("写入用户档案失败: {}", e),
            );
            false
        }
    }
}

fn remove_user_entry(root: &Path, id: &str, log_file: &str) -> Result<(), String> {
    let file = user_catalog_file(root);
    if !file.exists() {
        return Err("用户档案里没有可删除的条目".to_string());
    }
    let doc = read_json_ps(&file)?;
    let before = raw_entries_of_doc(&doc);
    let keep: Vec<Value> = before
        .iter()
        .filter(|e| !ci_eq(&ps_cast_string(get_ci(e, "id")), id))
        .cloned()
        .collect();
    if keep.len() == before.len() {
        return Err(format!("用户档案里没有这个条目：{}", id));
    }
    let out = json!({
        "version": 1,
        "description": USER_CATALOG_DESC,
        "entries": keep,
    });
    write_json_bom(&file, &out)?;
    log_line(
        root,
        log_file,
        "OK",
        &format!("已从用户档案删除: {}", id),
    );
    Ok(())
}

// ---------------------------------------------------------------- 入口

fn catalog_envelope(mode: &str, error: &str, items: Value) -> Value {
    json!({
        "Mode": mode,
        "Stamp": crate::ctx::now_roundtrip(),
        "Error": error,
        "Items": items,
    })
}

pub fn handle(mode: &str, args: &Value, ctx: &crate::ctx::Ctx) -> Option<Value> {
    let log_file = "gui-catalog.log";
    match mode {
        "list" => {
            let entries = load_catalog(&ctx.root, Some(log_file));
            let items: Vec<Value> = entries
                .iter()
                .map(|e| {
                    json!({
                        "Id": e.id,
                        "Name": e.name,
                        "Type": e.type_,
                        "Verdict": e.verdict,
                        "LaunchArgs": e.launch_args,
                        "RequiredRuntime": e.required_runtime_joined(),
                        "Match": e.match_joined(),
                        "Notes": e.notes,
                        "VerifiedOn": e.verified_on,
                        "IsUserEntry": e.is_user,
                        "Source": e.source,
                    })
                })
                .collect();
            Some(catalog_envelope("list", "", Value::Array(items)))
        }
        "add" => {
            let mut id = arg_ps_string(args, "Id", "");
            let name = arg_ps_string(args, "Name", "");
            let exe = arg_ps_string(args, "ExeName", "");
            if id.is_empty() {
                let now = LocalDateTime::now();
                id = format!(
                    "user-{:04}{:02}{:02}{:02}{:02}{:02}",
                    now.year, now.month, now.day, now.hour, now.minute, now.second
                );
            }
            if name.is_empty() {
                return Some(catalog_envelope("add", "Name is required", json!([])));
            }
            if exe.is_empty() {
                return Some(catalog_envelope("add", "ExeName is required", json!([])));
            }

            let mut verdict = arg_ps_string(args, "Verdict", "未知");
            let allowed = ["可用", "可用（建议参数）", "不支持", "未知"];
            if !allowed.iter().any(|v| *v == verdict) {
                verdict = "未知".to_string();
            }
            let type_ = arg_ps_string(args, "Type", "");
            let launch_args = arg_ps_string(args, "LaunchArgs", "");
            let notes = arg_ps_string(args, "Notes", "");

            let ok = add_user_entry(
                &ctx.root,
                &id,
                &name,
                &exe,
                &verdict,
                &type_,
                &launch_args,
                &notes,
                "",
                "",
                log_file,
            );
            if !ok {
                return Some(catalog_envelope("add", "写入用户档案失败", json!([])));
            }
            Some(catalog_envelope(
                "add",
                "",
                json!([{ "Id": id, "Name": name }]),
            ))
        }
        "remove" => {
            let id = arg_ps_string(args, "Id", "");
            if id.is_empty() {
                return Some(catalog_envelope("remove", "Id is required", json!([])));
            }
            match remove_user_entry(&ctx.root, &id, log_file) {
                Ok(_) => Some(catalog_envelope(
                    "remove",
                    "",
                    json!([{ "Id": id }]),
                )),
                Err(e) => Some(catalog_envelope("remove", &e, json!([]))),
            }
        }
        _ => Some(catalog_envelope(
            mode,
            &format!("unknown mode: {}", mode),
            json!([]),
        )),
    }
}
