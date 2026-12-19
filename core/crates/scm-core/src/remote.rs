//! Run-GuiReadyRemote.ps1 与 lib\GuiReady.Hosts.ps1 / GuiReady.Remote.ps1 的 Rust 迁移。
//!
//! 目录布局（与原脚本一致）：
//!   state\hosts\hosts.json                 主机清单（不含凭据）
//!   state\hosts\credentials\<Id>.dat       DPAPI(CurrentUser) 加密的 {User,Password}
//!   state\remote\batch-<taskId>.json       批量执行结果
//!
//! 远程执行不启动本机 PowerShell：命令走系统自带 winrs.exe（WinRM），
//! 文件传输走 SMB 管理共享（WNetAddConnection2W 显式凭据，凭据只在本进程内存中使用）。

use std::collections::HashSet;
use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use regex::Regex;
use serde_json::{json, Value};

use crate::ctx::{ensure_dir, now_roundtrip, Ctx};
use scm_sys::process::run as run_process;
use scm_sys::time::LocalDateTime;
use scm_sys::{format_error, to_wide};

// ---------------------------------------------------------------- 公共小工具

fn ps_str_value(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => {
            if *b {
                "True".to_string()
            } else {
                "False".to_string()
            }
        }
        Value::Number(n) => n.to_string(),
        Value::Array(a) => a
            .iter()
            .map(ps_str_value)
            .collect::<Vec<_>>()
            .join(" "),
        other => other.to_string(),
    }
}

fn ps_str_opt(v: Option<&Value>) -> String {
    v.map(ps_str_value).unwrap_or_default()
}

fn ps_str_field(v: &Value, key: &str) -> String {
    ps_str_opt(v.get(key))
}

/// PowerShell 的 `[bool]$v`
fn ps_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|x| x != 0.0).unwrap_or(false),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(_) => true,
    }
}

fn ps_truthy_opt(v: Option<&Value>) -> bool {
    v.map(ps_truthy).unwrap_or(false)
}

/// PowerShell 的 `[int]$v`（解析失败返回 default）
fn ps_int_value(v: &Value, default: i64) -> i64 {
    match v {
        Value::Null => default,
        Value::Bool(b) => {
            if *b {
                1
            } else {
                0
            }
        }
        Value::Number(n) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|f| f.round() as i64))
            .unwrap_or(default),
        Value::String(s) => {
            let t = s.trim();
            if let Ok(i) = t.parse::<i64>() {
                i
            } else if let Ok(f) = t.parse::<f64>() {
                f.round() as i64
            } else {
                default
            }
        }
        _ => default,
    }
}

fn ps_int_opt(v: Option<&Value>, default: i64) -> i64 {
    v.map(|x| ps_int_value(x, default)).unwrap_or(default)
}

fn arg_str_ps(args: &Value, key: &str, default: &str) -> String {
    match args.get(key) {
        None | Some(Value::Null) => default.to_string(),
        Some(v) => ps_str_value(v),
    }
}

fn arg_int_ps(args: &Value, key: &str, default: i64) -> i64 {
    match args.get(key) {
        None | Some(Value::Null) => default,
        Some(v) => ps_int_value(v, default),
    }
}

fn arg_bool_ps(args: &Value, key: &str, default: bool) -> bool {
    match args.get(key) {
        None | Some(Value::Null) => default,
        Some(v) => ps_truthy(v),
    }
}

fn eq_ci(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

fn round1(v: f64) -> f64 {
    if v.is_finite() {
        (v * 10.0).round() / 10.0
    } else {
        0.0
    }
}

/// PowerShell ConvertTo-Json 对数值的写法：整数不带小数点，浮点保留原值
fn num_json(v: f64) -> Value {
    if !v.is_finite() {
        return json!(0);
    }
    if v.fract() == 0.0 && v.abs() < 9_000_000_000_000_000.0 {
        json!(v as i64)
    } else {
        json!(v)
    }
}

fn fmt_ps_num(v: f64) -> String {
    if !v.is_finite() {
        return "0".to_string();
    }
    if v.fract() == 0.0 && v.abs() < 9_000_000_000_000_000.0 {
        format!("{}", v as i64)
    } else {
        format!("{}", v)
    }
}

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    s.chars().take(max).collect()
}

static RNG_STATE: AtomicU64 = AtomicU64::new(0);

fn next_rand() -> u64 {
    let mut x = RNG_STATE.load(Ordering::Relaxed);
    if x == 0 {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        x = nanos ^ ((std::process::id() as u64) << 32) ^ 0x9E37_79B9_7F4A_7C15;
    }
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    RNG_STATE.store(x, Ordering::Relaxed);
    x
}

fn rand_hex(n: usize) -> String {
    let mut s = String::new();
    while s.len() < n {
        s.push_str(&format!("{:016x}", next_rand()));
    }
    s.truncate(n);
    s
}

fn compact_stamp(dt: &LocalDateTime) -> String {
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        dt.year, dt.month, dt.day, dt.hour, dt.minute, dt.second
    )
}

fn compact_stamp_ms(dt: &LocalDateTime) -> String {
    format!("{}-{:03}", compact_stamp(dt), dt.millis)
}

// ---------------------------------------------------------------- 封套

fn ok_envelope(mode: &str, data: Value) -> Value {
    json!({
        "Mode": mode,
        "Stamp": now_roundtrip(),
        "Error": "",
        "Data": data,
    })
}

fn err_envelope(mode: &str, msg: &str) -> Value {
    json!({
        "Mode": mode,
        "Stamp": now_roundtrip(),
        "Error": msg,
        "Data": Value::Null,
    })
}

// ---------------------------------------------------------------- 审计

fn write_audit(ctx: &Ctx, event: &str, level: &str, task_id: &str, detail: &str) {
    use chrono::{Datelike, Local};
    use std::io::Write as _;

    let now = Local::now();
    let dir = ctx
        .join("state\\audit")
        .join(format!("{:04}{:02}", now.year(), now.month()));
    let _ = ensure_dir(&dir);
    let file = dir.join(format!("audit-{:04}{:02}.jsonl", now.year(), now.month()));
    let o = json!({
        "Time": now_roundtrip(),
        "Event": event,
        "Level": level,
        "ActionId": "",
        "TaskId": task_id,
        "User": std::env::var("USERNAME").unwrap_or_default(),
        "Machine": std::env::var("COMPUTERNAME").unwrap_or_default(),
        "Detail": detail,
    });
    let line = format!("{}\r\n", o);
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&file) {
        let _ = f.write_all(line.as_bytes());
    }
}

// ---------------------------------------------------------------- 文件原子写

fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            ensure_dir(parent).map_err(|e| e.to_string())?;
        }
    }
    let tmp = PathBuf::from(format!(
        "{}.{}.tmp",
        path.to_string_lossy(),
        rand_hex(6)
    ));
    fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        e.to_string()
    })
}

fn atomic_write_text(path: &Path, text: &str) -> Result<(), String> {
    atomic_write_bytes(path, text.as_bytes())
}

fn read_json_retry(path: &Path) -> Option<Value> {
    if !path.is_file() {
        return None;
    }
    for i in 0..3 {
        match fs::read(path) {
            Ok(bytes) => {
                let text = String::from_utf8_lossy(&bytes);
                let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
                if text.trim().is_empty() {
                    return None;
                }
                if let Ok(v) = serde_json::from_str::<Value>(text) {
                    return Some(v);
                }
            }
            Err(_) => {}
        }
        if i < 2 {
            std::thread::sleep(Duration::from_millis(60));
        }
    }
    None
}

// ---------------------------------------------------------------- 主机清单

fn host_dir(ctx: &Ctx) -> PathBuf {
    ctx.join("state\\hosts")
}

fn host_store_path(ctx: &Ctx) -> PathBuf {
    host_dir(ctx).join("hosts.json")
}

fn host_cred_dir(ctx: &Ctx) -> PathBuf {
    host_dir(ctx).join("credentials")
}

fn host_cred_path(ctx: &Ctx, id: &str) -> PathBuf {
    host_cred_dir(ctx).join(format!("{}.dat", id))
}

struct HostStore {
    updated_at: String,
    hosts: Vec<Value>,
}

fn read_host_store(ctx: &Ctx) -> HostStore {
    let doc = read_json_retry(&host_store_path(ctx));
    match doc {
        Some(v) => {
            let updated_at = ps_str_field(&v, "UpdatedAt");
            let mut hosts = Vec::new();
            match v.get("Hosts") {
                Some(Value::Array(a)) => hosts = a.clone(),
                Some(Value::Object(_)) => hosts.push(v.get("Hosts").cloned().unwrap()),
                _ => {}
            }
            HostStore { updated_at, hosts }
        }
        None => HostStore {
            updated_at: String::new(),
            hosts: Vec::new(),
        },
    }
}

fn tags_for_list(v: Option<&Value>) -> Value {
    match v {
        None | Some(Value::Null) => json!([null]),
        Some(Value::Array(a)) => Value::Array(a.clone()),
        Some(other) => json!([other]),
    }
}

fn host_list_from_store(ctx: &Ctx, store: &HostStore) -> Vec<Value> {
    let mut out = Vec::new();
    for raw in &store.hosts {
        if raw.is_null() || !raw.is_object() {
            continue;
        }
        let id = ps_str_field(raw, "Id");
        if id.is_empty() {
            continue;
        }
        let enabled = match raw.get("Enabled") {
            None | Some(Value::Null) => true,
            Some(v) => ps_truthy(v),
        };
        let has_cred = host_cred_path(ctx, &id).is_file();
        out.push(json!({
            "Id": id,
            "Name": ps_str_field(raw, "Name"),
            "Address": ps_str_field(raw, "Address"),
            "Port": ps_int_opt(raw.get("Port"), 0),
            "Protocol": ps_str_field(raw, "Protocol"),
            "Auth": ps_str_field(raw, "Auth"),
            "AllowUntrusted": ps_truthy_opt(raw.get("AllowUntrusted")),
            "Enabled": enabled,
            "Tags": tags_for_list(raw.get("Tags")),
            "Notes": ps_str_field(raw, "Notes"),
            "CreatedAt": ps_str_field(raw, "CreatedAt"),
            "UpdatedAt": ps_str_field(raw, "UpdatedAt"),
            "LastTestAt": ps_str_field(raw, "LastTestAt"),
            "LastTestStatus": ps_str_field(raw, "LastTestStatus"),
            "LastTestMessage": ps_str_field(raw, "LastTestMessage"),
            "HasCredential": has_cred,
            "CredentialUser": "",
        }));
    }
    out
}

pub(crate) fn get_host_list(ctx: &Ctx) -> Vec<Value> {
    let store = read_host_store(ctx);
    host_list_from_store(ctx, &store)
}

fn tags_for_save(v: Option<&Value>) -> Value {
    match v {
        Some(Value::Array(a)) => Value::Array(a.clone()),
        Some(Value::Null) | None => json!([null]),
        Some(other) => json!([other]),
    }
}

fn host_for_save(h: &Value) -> Value {
    json!({
        "Id": ps_str_field(h, "Id"),
        "Name": ps_str_field(h, "Name"),
        "Address": ps_str_field(h, "Address"),
        "Port": ps_int_opt(h.get("Port"), 0),
        "Protocol": ps_str_field(h, "Protocol"),
        "Auth": ps_str_field(h, "Auth"),
        "AllowUntrusted": ps_truthy_opt(h.get("AllowUntrusted")),
        "Enabled": ps_truthy_opt(h.get("Enabled")),
        "Tags": tags_for_save(h.get("Tags")),
        "Notes": ps_str_field(h, "Notes"),
        "CreatedAt": ps_str_field(h, "CreatedAt"),
        "UpdatedAt": ps_str_field(h, "UpdatedAt"),
        "LastTestAt": ps_str_field(h, "LastTestAt"),
        "LastTestStatus": ps_str_field(h, "LastTestStatus"),
        "LastTestMessage": ps_str_field(h, "LastTestMessage"),
    })
}

fn save_host_list(ctx: &Ctx, hosts: &[Value]) -> Result<(), String> {
    let mut clean = Vec::new();
    for h in hosts {
        if h.is_null() {
            continue;
        }
        clean.push(host_for_save(h));
    }
    let doc = json!({
        "Version": 1,
        "UpdatedAt": now_roundtrip(),
        "Hosts": Value::Array(clean),
    });
    let text = serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?;
    atomic_write_text(&host_store_path(ctx), &text)
}

fn host_field(h: &Value, key: &str) -> String {
    ps_str_field(h, key)
}

pub(crate) fn resolve_host_targets(ctx: &Ctx, spec: &str) -> Result<Vec<Value>, String> {
    let all = get_host_list(ctx);
    let s = spec.trim();
    if s.is_empty() || eq_ci(s, "all") || s == "*" {
        let enabled: Vec<Value> = all
            .into_iter()
            .filter(|h| ps_truthy_opt(h.get("Enabled")))
            .collect();
        if enabled.is_empty() {
            return Err("主机清单里没有启用的主机。".to_string());
        }
        return Ok(enabled);
    }
    let mut picked: Vec<Value> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut missing: Vec<String> = Vec::new();
    for raw in s.split(|c| c == ',' || c == ';' || c == '，' || c == '；') {
        let t = raw.trim();
        if t.is_empty() {
            continue;
        }
        let mut hit: Option<Value> = None;
        for h in &all {
            let id = host_field(h, "Id");
            let addr = host_field(h, "Address");
            let name = host_field(h, "Name");
            if eq_ci(&id, t) || eq_ci(&addr, t) || eq_ci(&name, t) {
                hit = Some(h.clone());
                break;
            }
        }
        let hit = match hit {
            Some(h) => h,
            None => {
                missing.push(t.to_string());
                continue;
            }
        };
        let id = host_field(&hit, "Id").to_lowercase();
        if !seen.insert(id) {
            continue;
        }
        picked.push(hit);
    }
    if !missing.is_empty() {
        return Err(format!(
            "找不到主机：{}。请检查名称、地址或 Id。",
            missing.join("、")
        ));
    }
    if picked.is_empty() {
        return Err("没有选中任何主机。".to_string());
    }
    Ok(picked)
}

// ---------------------------------------------------------------- JSON / 标签规范化

fn split_tags(s: &str, out: &mut Vec<String>) {
    for x in s.split(|c| c == ',' || c == ';' || c == '，' || c == '；') {
        out.push(x.to_string());
    }
}

fn convert_tags(v: Option<&Value>) -> Result<Vec<String>, String> {
    let mut parts: Vec<String> = Vec::new();
    if let Some(val) = v {
        match val {
            Value::Null => {}
            Value::String(s) => split_tags(s, &mut parts),
            Value::Array(a) => {
                for item in a {
                    split_tags(&ps_str_value(item), &mut parts);
                }
            }
            other => split_tags(&ps_str_value(other), &mut parts),
        }
    }
    let mut out: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for x in parts {
        let t = x.trim().to_string();
        if t.is_empty() {
            continue;
        }
        if t.chars().count() > 24 {
            return Err(format!("标签过长（最多 24 个字符）：{}", t));
        }
        let k = t.to_lowercase();
        if !seen.insert(k) {
            continue;
        }
        out.push(t);
    }
    if out.len() > 8 {
        return Err("一台主机最多 8 个标签。".to_string());
    }
    Ok(out)
}

struct HostInput {
    name: String,
    address: String,
    port: i64,
    protocol: String,
    auth: String,
    allow_untrusted: bool,
    enabled: bool,
    tags: Vec<String>,
    notes: String,
    last_test_at: String,
    last_test_status: String,
    last_test_message: String,
}

fn new_host_id(ctx: &Ctx) -> String {
    for _ in 0..20 {
        let dt = LocalDateTime::now();
        let id = format!("h-{}-{}", compact_stamp(&dt), rand_hex(4));
        if !host_cred_path(ctx, &id).exists() {
            return id;
        }
    }
    format!("h-{}", rand_hex(32))
}

fn build_host_record(
    ctx: &Ctx,
    input: HostInput,
    id_in: &str,
    created_at_in: &str,
    default_port: i64,
) -> Result<Value, String> {
    let name = input.name.trim().to_string();
    if name.is_empty() {
        return Err("主机名称不能为空。".to_string());
    }
    if name.chars().count() > 64 {
        return Err("主机名称过长（最多 64 个字符）。".to_string());
    }

    let address = input.address.trim().to_string();
    if address.is_empty() {
        return Err("主机地址不能为空。".to_string());
    }
    if address.starts_with("\\\\") {
        return Err("主机地址不支持 UNC 路径，请填 IP 或主机名。".to_string());
    }
    let addr_re = Regex::new(r"^[A-Za-z0-9.\-:]+$").unwrap();
    if !addr_re.is_match(&address) {
        return Err(format!("主机地址含非法字符：{}", address));
    }
    if address.chars().count() > 255 {
        return Err("主机地址过长。".to_string());
    }

    let mut protocol = input.protocol.trim().to_string();
    if protocol.is_empty() {
        protocol = "Http".to_string();
    }
    match protocol.to_lowercase().as_str() {
        "http" => protocol = "Http".to_string(),
        "https" => protocol = "Https".to_string(),
        _ => return Err(format!("协议只支持 Http 或 Https：{}", protocol)),
    }

    let mut port = input.port;
    if port < 0 || port > 65535 {
        return Err(format!("端口必须在 1-65535 之间：{}", port));
    }
    if port <= 0 {
        if default_port > 0 {
            port = default_port;
        } else if protocol == "Https" {
            port = 5986;
        } else {
            port = 5985;
        }
    }

    let mut auth = input.auth.trim().to_string();
    if auth.is_empty() {
        auth = "Default".to_string();
    }
    match auth.to_lowercase().as_str() {
        "default" | "current" => auth = "Default".to_string(),
        "credential" => auth = "Credential".to_string(),
        _ => {
            return Err(format!(
                "认证方式只支持 Default（当前用户）或 Credential（保存的凭据）：{}",
                auth
            ))
        }
    }

    let notes = truncate_chars(&input.notes, 2000);

    let when = now_roundtrip();
    let mut created_at = created_at_in.to_string();
    if created_at.is_empty() {
        created_at = when.clone();
    }
    let mut id = id_in.to_string();
    if id.is_empty() {
        id = new_host_id(ctx);
    }

    Ok(json!({
        "Id": id,
        "Name": name,
        "Address": address,
        "Port": port,
        "Protocol": protocol,
        "Auth": auth,
        "AllowUntrusted": input.allow_untrusted,
        "Enabled": input.enabled,
        "Tags": input.tags,
        "Notes": notes,
        "CreatedAt": created_at,
        "UpdatedAt": when,
        "LastTestAt": input.last_test_at,
        "LastTestStatus": input.last_test_status,
        "LastTestMessage": input.last_test_message,
    }))
}

// ---------------------------------------------------------------- DPAPI 凭据

#[repr(C)]
struct DataBlob {
    cb_data: u32,
    pb_data: *mut u8,
}

#[allow(non_snake_case)]
mod crypt_ffi {
    use super::DataBlob;
    use std::ffi::c_void;

    #[link(name = "crypt32")]
    extern "system" {
        pub fn CryptProtectData(
            pDataIn: *const DataBlob,
            szDataDescr: *const u16,
            pOptionalEntropy: *const DataBlob,
            pvReserved: *const c_void,
            pPromptStruct: *const c_void,
            dwFlags: u32,
            pDataOut: *mut DataBlob,
        ) -> i32;
        pub fn CryptUnprotectData(
            pDataIn: *const DataBlob,
            ppszDataDescr: *mut *mut u16,
            pOptionalEntropy: *const DataBlob,
            pvReserved: *const c_void,
            pPromptStruct: *const c_void,
            dwFlags: u32,
            pDataOut: *mut DataBlob,
        ) -> i32;
    }
}

const HOST_ENTROPY: &[u8] = b"GuiReady.Hosts.v1";
const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;

fn dpapi_protect(ctx_name: &str, plain: &[u8]) -> Result<Vec<u8>, String> {
    let _ = ctx_name;
    let mut input_bytes = plain.to_vec();
    let mut entropy_bytes = HOST_ENTROPY.to_vec();
    let input = DataBlob {
        cb_data: input_bytes.len() as u32,
        pb_data: input_bytes.as_mut_ptr(),
    };
    let entropy = DataBlob {
        cb_data: entropy_bytes.len() as u32,
        pb_data: entropy_bytes.as_mut_ptr(),
    };
    let mut out = DataBlob {
        cb_data: 0,
        pb_data: std::ptr::null_mut(),
    };
    let ok = unsafe {
        crypt_ffi::CryptProtectData(
            &input,
            std::ptr::null(),
            &entropy,
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    };
    if ok == 0 || out.pb_data.is_null() {
        let code = unsafe { windows_sys::Win32::Foundation::GetLastError() };
        return Err(format_error(code));
    }
    let slice = unsafe { std::slice::from_raw_parts(out.pb_data, out.cb_data as usize) };
    let result = slice.to_vec();
    unsafe {
        windows_sys::Win32::Foundation::LocalFree(out.pb_data as *mut c_void);
    }
    Ok(result)
}

fn dpapi_unprotect(blob: &[u8]) -> Result<Vec<u8>, String> {
    let mut input_bytes = blob.to_vec();
    let mut entropy_bytes = HOST_ENTROPY.to_vec();
    let input = DataBlob {
        cb_data: input_bytes.len() as u32,
        pb_data: input_bytes.as_mut_ptr(),
    };
    let entropy = DataBlob {
        cb_data: entropy_bytes.len() as u32,
        pb_data: entropy_bytes.as_mut_ptr(),
    };
    let mut out = DataBlob {
        cb_data: 0,
        pb_data: std::ptr::null_mut(),
    };
    let ok = unsafe {
        crypt_ffi::CryptUnprotectData(
            &input,
            std::ptr::null_mut(),
            &entropy,
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    };
    if ok == 0 || out.pb_data.is_null() {
        let code = unsafe { windows_sys::Win32::Foundation::GetLastError() };
        return Err(format_error(code));
    }
    let slice = unsafe { std::slice::from_raw_parts(out.pb_data, out.cb_data as usize) };
    let result = slice.to_vec();
    unsafe {
        windows_sys::Win32::Foundation::LocalFree(out.pb_data as *mut c_void);
    }
    Ok(result)
}

fn get_host_credential(ctx: &Ctx, id: &str) -> Result<(String, String), String> {
    let path = host_cred_path(ctx, id);
    if !path.is_file() {
        return Err("这台主机没有保存凭据，请先填写用户名和密码。".to_string());
    }
    let blob = fs::read(&path).map_err(|e| {
        format!(
            "已保存的凭据无法解密（DPAPI 仅限原用户原机器），请重新填写用户名和密码。原始信息：{}",
            e
        )
    })?;
    let bytes = match dpapi_unprotect(&blob) {
        Ok(b) => b,
        Err(m) => {
            return Err(format!(
                "已保存的凭据无法解密（DPAPI 仅限原用户原机器），请重新填写用户名和密码。原始信息：{}",
                m
            ))
        }
    };
    let plain = String::from_utf8_lossy(&bytes);
    let plain = plain.strip_prefix('\u{feff}').unwrap_or(&plain);
    let obj: Value = match serde_json::from_str(plain) {
        Ok(v) => v,
        Err(e) => {
            return Err(format!(
                "已保存的凭据无法解密（DPAPI 仅限原用户原机器），请重新填写用户名和密码。原始信息：{}",
                e
            ))
        }
    };
    let get_ci = |key: &str| -> String {
        if let Some(o) = obj.as_object() {
            for (k, v) in o {
                if eq_ci(k, key) {
                    return ps_str_value(v);
                }
            }
        }
        String::new()
    };
    let user = get_ci("User");
    let pass = get_ci("Password");
    if user.is_empty() || pass.is_empty() {
        return Err("凭据内容不完整，请重新填写用户名和密码。".to_string());
    }
    Ok((user, pass))
}

// ---------------------------------------------------------------- TrustedHosts（注册表 / WinRM 服务检查）

fn winrm_service_running() -> bool {
    use windows_sys::Win32::System::Services::{
        CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatus, SC_MANAGER_CONNECT,
        SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_STATUS,
    };
    unsafe {
        let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
        if scm == 0 {
            return false;
        }
        let name = to_wide("WinRM");
        let svc = OpenServiceW(scm, name.as_ptr(), SERVICE_QUERY_STATUS);
        let mut running = false;
        if svc != 0 {
            let mut st: SERVICE_STATUS = std::mem::zeroed();
            if QueryServiceStatus(svc, &mut st) != 0 && st.dwCurrentState == SERVICE_RUNNING {
                running = true;
            }
            CloseServiceHandle(svc);
        }
        CloseServiceHandle(scm);
        running
    }
}

fn decode_utf16_reg(bytes: &[u8]) -> String {
    let mut units: Vec<u16> = Vec::new();
    for pair in bytes.chunks_exact(2) {
        let u = u16::from_le_bytes([pair[0], pair[1]]);
        if u == 0 {
            break;
        }
        units.push(u);
    }
    String::from_utf16_lossy(&units)
}

fn decode_multi_sz_reg(bytes: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur: Vec<u16> = Vec::new();
    for pair in bytes.chunks_exact(2) {
        let u = u16::from_le_bytes([pair[0], pair[1]]);
        if u == 0 {
            if cur.is_empty() {
                break;
            }
            out.push(String::from_utf16_lossy(&cur));
            cur.clear();
        } else {
            cur.push(u);
        }
    }
    if !cur.is_empty() {
        out.push(String::from_utf16_lossy(&cur));
    }
    out
}

fn read_trusted_hosts_registry() -> Result<Vec<String>, String> {
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, REG_EXPAND_SZ, REG_MULTI_SZ, REG_SZ};
    use winreg::RegKey;

    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let key = hklm
        .open_subkey_with_flags(
            "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\WSMAN\\Client",
            KEY_READ,
        )
        .map_err(|e| e.to_string())?;
    let raw = match key.get_raw_value("trusted_hosts") {
        Ok(r) => r,
        Err(e) => {
            if e.kind() == std::io::ErrorKind::NotFound {
                return Ok(Vec::new());
            }
            return Err(e.to_string());
        }
    };
    let mut strings: Vec<String> = Vec::new();
    match raw.vtype {
        REG_SZ | REG_EXPAND_SZ | winreg::enums::REG_LINK => {
            strings.push(decode_utf16_reg(&raw.bytes));
        }
        REG_MULTI_SZ => strings.extend(decode_multi_sz_reg(&raw.bytes)),
        _ => strings.push(decode_utf16_reg(&raw.bytes)),
    }
    let mut items = Vec::new();
    for s in strings {
        for x in s.split(',') {
            let t = x.trim();
            if !t.is_empty() {
                items.push(t.to_string());
            }
        }
    }
    Ok(items)
}

fn get_trusted_hosts_state() -> (Vec<String>, String) {
    if !winrm_service_running() {
        return (
            Vec::new(),
            "当前系统没有 WSMan 客户端配置（WinRM 可能未安装）。".to_string(),
        );
    }
    match read_trusted_hosts_registry() {
        Ok(items) => (items, String::new()),
        Err(e) => (Vec::new(), e),
    }
}

fn set_trusted_hosts_registry(value: &str) -> Result<(), String> {
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE};
    use winreg::RegKey;

    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let key = hklm
        .open_subkey_with_flags(
            "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\WSMAN\\Client",
            KEY_READ | KEY_SET_VALUE,
        )
        .map_err(|e| e.to_string())?;
    key.set_value("trusted_hosts", &value.to_string())
        .map_err(|e| e.to_string())
}

/// 返回 (Items, Error)；对应 Get-GuiReadyTrustedHostsState
fn save_trusted_hosts(items: &[String]) -> Result<(Vec<String>, String), String> {
    let mut clean: Vec<String> = Vec::new();
    for x in items {
        let t = x.trim();
        if !t.is_empty() {
            clean.push(t.to_string());
        }
    }
    if clean.iter().any(|x| x == "*") && clean.len() > 1 {
        return Err(
            "TrustedHosts 里的 * 表示信任所有主机，只能单独使用；请先移除 *，再按地址逐个管理。"
                .to_string(),
        );
    }
    let value = clean.join(",");
    if let Err(e) = set_trusted_hosts_registry(&value) {
        return Err(format!(
            "修改 TrustedHosts 失败（通常需要管理员权限）：{}",
            e
        ));
    }
    Ok(get_trusted_hosts_state())
}

fn split_trusted_input(address: &str) -> Vec<String> {
    let re = Regex::new(r"[,;，；\s]+").unwrap();
    let mut out = Vec::new();
    for x in re.split(address) {
        let t = x.trim();
        if !t.is_empty() {
            out.push(t.to_string());
        }
    }
    out
}

// ---------------------------------------------------------------- 远程命令（winrs.exe）

/// 把常见英文/中文 WinRM 异常翻译成可操作提示，保留原文
pub(crate) fn convert_remote_error_text(message: &str) -> String {
    let m = message;
    if m.is_empty() {
        return String::new();
    }
    let hint = if Regex::new(r"(?i)access is denied|拒绝访问|unauthorized|401")
        .unwrap()
        .is_match(m)
    {
        "认证失败：用户名/密码不对，或该账号没有远程登录权限。"
    } else if Regex::new(r"(?i)cannot connect|无法连接|连接失败|network path|主机不可达|no route")
        .unwrap()
        .is_match(m)
    {
        "连不上目标：请检查 IP、端口和网络连通性。"
    } else if Regex::new(r"(?i)WinRM.*(cannot|未启用)|WS-Management|winrm service|服务未启动")
        .unwrap()
        .is_match(m)
    {
        "WinRM 未启用或端口不可达：请在目标上运行 Enable-PSRemoting -Force 并放通 5985/5986。"
    } else if Regex::new(r"(?i)TrustedHosts").unwrap().is_match(m) {
        "目标不在 TrustedHosts：工作组 HTTP 认证需要显式信任目标地址（本页「信任设置」）。"
    } else if Regex::new(r"(?i)certificate|证书").unwrap().is_match(m) {
        "HTTPS 证书校验失败：可编辑该主机勾选「跳过证书校验」，或为 WinRM 配置受信任证书。"
    } else if Regex::new(r"(?i)timeout|timed out|超时").unwrap().is_match(m) {
        "操作超时：命令执行时间超过限制，或目标无响应。"
    } else if Regex::new(r"(?i)credential|DPAPI|凭据").unwrap().is_match(m) {
        "凭据不可用：请在主机编辑框重新填写用户名和密码。"
    } else {
        ""
    };
    if !hint.is_empty() {
        return format!("{} 原始信息：{}", hint, m);
    }
    m.to_string()
}

fn encode_ps_encoded_command(script: &str) -> String {
    let mut bytes: Vec<u8> = Vec::with_capacity(script.len() * 2);
    for u in script.encode_utf16() {
        let b = u.to_le_bytes();
        bytes.push(b[0]);
        bytes.push(b[1]);
    }
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn remote_wrapper_script() -> String {
    // 用环境变量传递 base64(UTF8) 的用户命令，避免长命令挤占命令行长度
    concat!(
        "$ErrorActionPreference='Continue';",
        "$ProgressPreference='SilentlyContinue';",
        "try{[Console]::OutputEncoding=[System.Text.Encoding]::UTF8}catch{};",
        "$cmd=[System.Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($env:SCM_CMD_B64));",
        "$sb=[scriptblock]::Create($cmd);",
        "& $sb 2>&1 | ForEach-Object { ",
        "if ($_ -is [System.Management.Automation.ErrorRecord]) { 'ERR: ' + $_.ToString() } else { [string]$_ } }"
    )
    .to_string()
}

fn build_winrs_args(ctx: &Ctx, target: &Value, command: &str) -> Result<Vec<String>, String> {
    let id = host_field(target, "Id");
    let address = host_field(target, "Address");
    let port = ps_int_opt(target.get("Port"), 0);
    let protocol = host_field(target, "Protocol");
    let auth = host_field(target, "Auth");
    let https = eq_ci(&protocol, "Https");

    let host_part = if address.contains(':')
        && !address.starts_with('[')
        && !address.contains(']')
    {
        format!("[{}]", address)
    } else {
        address
    };
    let endpoint = format!(
        "{}://{}:{}",
        if https { "https" } else { "http" },
        host_part,
        port
    );
    let mut args: Vec<String> = vec![format!("-r:{}", endpoint), "-noprofile".to_string()];
    if eq_ci(&auth, "Credential") {
        let (user, pass) = get_host_credential(ctx, &id)?;
        args.push(format!("-u:{}", user));
        args.push(format!("-p:{}", pass));
    }
    let payload = base64::engine::general_purpose::STANDARD.encode(command.as_bytes());
    args.push(format!("-env:SCM_CMD_B64={}", payload));
    let wrapper = remote_wrapper_script();
    args.push("powershell.exe".to_string());
    args.push("-NoProfile".to_string());
    args.push("-NonInteractive".to_string());
    args.push("-ExecutionPolicy".to_string());
    args.push("Bypass".to_string());
    args.push("-EncodedCommand".to_string());
    args.push(encode_ps_encoded_command(&wrapper));
    Ok(args)
}

struct RemoteCommandResult {
    host_id: String,
    name: String,
    address: String,
    status: String,
    ok: bool,
    output: String,
    error: String,
    started_at: String,
    ended_at: String,
    duration_sec: f64,
}

fn strip_trailing_newlines(s: &str) -> String {
    s.trim_end_matches(|c| c == '\r' || c == '\n').to_string()
}

fn invoke_remote_command(
    ctx: &Ctx,
    target: &Value,
    command: &str,
    timeout_sec: i64,
) -> RemoteCommandResult {
    let started_at = now_roundtrip();
    let start = Instant::now();
    let host_id = host_field(target, "Id");
    let name = host_field(target, "Name");
    let address = host_field(target, "Address");

    let make = |ok: bool, output: String, error: String| RemoteCommandResult {
        host_id: host_id.clone(),
        name: name.clone(),
        address: address.clone(),
        status: if ok {
            "Succeeded".to_string()
        } else {
            "Failed".to_string()
        },
        ok,
        output,
        error,
        started_at: started_at.clone(),
        ended_at: now_roundtrip(),
        duration_sec: round1(start.elapsed().as_secs_f64()),
    };

    if command.trim().is_empty() {
        return make(false, String::new(), "命令是空的。".to_string());
    }

    let timeout_sec_eff = if timeout_sec < 10 { 10 } else { timeout_sec };
    let args = match build_winrs_args(ctx, target, command) {
        Ok(a) => a,
        Err(e) => return make(false, String::new(), convert_remote_error_text(&e)),
    };
    let arg_refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    let out = run_process(
        "winrs.exe",
        &arg_refs,
        None,
        (timeout_sec_eff as u64).saturating_mul(1000),
    );

    if out.timed_out {
        let msg = format!(
            "操作超时：超过 {} 秒仍未返回（主机可能无响应，或命令执行时间过长）。",
            timeout_sec_eff
        );
        return make(false, String::new(), msg);
    }
    if out.code == Some(0) {
        let mut text = strip_trailing_newlines(&out.stdout);
        if text.chars().count() > 20000 {
            let cut: String = text.chars().take(20000).collect();
            text = format!("{}\r\n…（已截断）", cut);
        }
        return make(true, text, String::new());
    }
    let raw = if !out.stderr.trim().is_empty() {
        out.stderr.trim().to_string()
    } else if !out.stdout.trim().is_empty() {
        out.stdout.trim().to_string()
    } else {
        format!("winrs 退出码 {}", out.code.unwrap_or(-1))
    };
    make(false, String::new(), convert_remote_error_text(&raw))
}

fn result_row(r: &RemoteCommandResult) -> Value {
    json!({
        "HostId": r.host_id,
        "Name": r.name,
        "Address": r.address,
        "Status": r.status,
        "Output": r.output,
        "Error": r.error,
        "StartedAt": r.started_at,
        "EndedAt": r.ended_at,
        "DurationSec": num_json(r.duration_sec),
    })
}

// ---------------------------------------------------------------- 主机测试

fn update_host_test_result(
    ctx: &Ctx,
    id: &str,
    ok: bool,
    message: &str,
) -> Result<(), String> {
    let mut list = get_host_list(ctx);
    let idx = match list.iter().position(|h| eq_ci(&host_field(h, "Id"), id)) {
        Some(i) => i,
        None => return Ok(()),
    };
    let h = &list[idx];
    let msg = truncate_chars(message, 300);
    let obj = json!({
        "Id": ps_str_field(h, "Id"),
        "Name": ps_str_field(h, "Name"),
        "Address": ps_str_field(h, "Address"),
        "Port": ps_int_opt(h.get("Port"), 0),
        "Protocol": ps_str_field(h, "Protocol"),
        "Auth": ps_str_field(h, "Auth"),
        "AllowUntrusted": ps_truthy_opt(h.get("AllowUntrusted")),
        "Enabled": ps_truthy_opt(h.get("Enabled")),
        "Tags": tags_for_save(h.get("Tags")),
        "Notes": ps_str_field(h, "Notes"),
        "CreatedAt": ps_str_field(h, "CreatedAt"),
        "UpdatedAt": ps_str_field(h, "UpdatedAt"),
        "LastTestAt": now_roundtrip(),
        "LastTestStatus": if ok { "OK" } else { "Failed" },
        "LastTestMessage": msg,
    });
    list[idx] = obj;
    save_host_list(ctx, &list)
}

fn test_probe_command() -> String {
    [
        "$cn = $env:COMPUTERNAME",
        "$os = ''",
        "try { $os = (Get-CimInstance Win32_OperatingSystem -ErrorAction Stop).Caption } catch { $os = '未知系统' }",
        "'{0}|{1}|{2}' -f $cn, $os, $PSVersionTable.PSVersion.ToString()",
    ]
    .join("\r\n")
}

fn parse_probe_detail(output: &str) -> String {
    let mut line = "";
    for ln in output.split(|c| c == '\r' || c == '\n') {
        if ln.contains('|') {
            line = ln;
            break;
        }
    }
    if line.is_empty() {
        return "连接成功。".to_string();
    }
    let parts: Vec<&str> = line.split('|').collect();
    let p0 = parts.get(0).copied().unwrap_or("");
    if p0.is_empty() {
        return "连接成功。".to_string();
    }
    let mut detail = p0.to_string();
    if let Some(p1) = parts.get(1) {
        if !p1.is_empty() {
            detail.push_str(" / ");
            detail.push_str(p1);
        }
    }
    if let Some(p2) = parts.get(2) {
        if !p2.is_empty() {
            detail.push_str(" / PowerShell ");
            detail.push_str(p2);
        }
    }
    detail
}

// ---------------------------------------------------------------- 批量执行基础

pub(crate) struct RemoteBatchOutcome {
    pub task_id: String,
    pub file: String,
    pub started_at: String,
    pub ended_at: String,
    pub command: String,
    pub total: i64,
    pub succeeded: i64,
    pub failed: i64,
    pub skipped: i64,
    pub results: Vec<Value>,
}

impl RemoteBatchOutcome {
    pub fn to_value(&self) -> Value {
        json!({
            "TaskId": self.task_id,
            "File": self.file,
            "StartedAt": self.started_at,
            "EndedAt": self.ended_at,
            "Command": self.command,
            "Total": self.total,
            "Succeeded": self.succeeded,
            "Failed": self.failed,
            "Skipped": self.skipped,
            "Results": self.results,
        })
    }
}

fn remote_dir(ctx: &Ctx) -> PathBuf {
    ctx.join("state\\remote")
}

fn safe_remote_id(id: &str) -> String {
    let re = Regex::new(r"[^A-Za-z0-9._-]").unwrap();
    let s = re.replace_all(id, "_").into_owned();
    if s.is_empty() {
        let dt = LocalDateTime::now();
        format!("batch-{}", compact_stamp_ms(&dt))
    } else {
        s
    }
}

pub(crate) fn remote_batch_file(ctx: &Ctx, task_id: &str) -> PathBuf {
    remote_dir(ctx).join(format!("batch-{}.json", safe_remote_id(task_id)))
}

fn write_batch_doc(
    ctx: &Ctx,
    task_id: &str,
    started_at: &str,
    ended_at: &str,
    command: &str,
    total: i64,
    succeeded: i64,
    failed: i64,
    skipped: i64,
    results: &[Value],
) -> Result<String, String> {
    let path = remote_batch_file(ctx, task_id);
    let dir = remote_dir(ctx);
    ensure_dir(&dir).map_err(|e| e.to_string())?;
    let doc = json!({
        "TaskId": task_id,
        "StartedAt": started_at,
        "EndedAt": ended_at,
        "Command": command,
        "Total": total,
        "Succeeded": succeeded,
        "Failed": failed,
        "Skipped": skipped,
        "Results": results,
    });
    let text = serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?;
    let tmp = PathBuf::from(format!(
        "{}.{}.tmp",
        path.to_string_lossy(),
        rand_hex(6)
    ));
    fs::write(&tmp, text.as_bytes()).map_err(|e| e.to_string())?;
    fs::rename(&tmp, &path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        e.to_string()
    })?;
    Ok(path.to_string_lossy().into_owned())
}

pub(crate) fn invoke_remote_batch(
    ctx: &Ctx,
    spec: &str,
    command: &str,
    timeout_sec: i64,
    continue_on_error: bool,
    task_id: &str,
    with_audit: bool,
) -> Result<RemoteBatchOutcome, String> {
    if command.trim().is_empty() {
        return Err("命令是空的。".to_string());
    }
    let hosts = resolve_host_targets(ctx, spec)?;
    let task_id = if task_id.is_empty() {
        let dt = LocalDateTime::now();
        format!("batch-{}", compact_stamp_ms(&dt))
    } else {
        task_id.to_string()
    };

    let started_at = now_roundtrip();
    let command_text = if command.chars().count() > 4000 {
        format!("{}…（已截断）", command.chars().take(4000).collect::<String>())
    } else {
        command.to_string()
    };
    let total = hosts.len() as i64;

    let mut results: Vec<Value> = Vec::new();
    let mut succeeded: i64 = 0;
    let mut failed: i64 = 0;
    let mut stopped = false;

    write_batch_doc(
        ctx,
        &task_id,
        &started_at,
        "",
        &command_text,
        total,
        0,
        0,
        0,
        &results,
    )?;

    for h in &hosts {
        let h_id = host_field(h, "Id");
        let h_name = host_field(h, "Name");
        let h_addr = host_field(h, "Address");
        if stopped {
            let now = now_roundtrip();
            results.push(json!({
                "HostId": h_id,
                "Name": h_name,
                "Address": h_addr,
                "Status": "Skipped",
                "Output": "",
                "Error": "前一台主机失败，已跳过（未勾选“出错继续”）。",
                "StartedAt": now,
                "EndedAt": now,
                "DurationSec": 0,
            }));
            continue;
        }

        let r = invoke_remote_command(ctx, h, command, timeout_sec);
        results.push(result_row(&r));
        if r.ok {
            succeeded += 1;
        } else {
            failed += 1;
            if !continue_on_error {
                stopped = true;
            }
        }
        let skipped = results
            .iter()
            .filter(|x| x.get("Status").and_then(|v| v.as_str()) == Some("Skipped"))
            .count() as i64;
        write_batch_doc(
            ctx,
            &task_id,
            &started_at,
            "",
            &command_text,
            total,
            succeeded,
            failed,
            skipped,
            &results,
        )?;

        if with_audit {
            let detail = format!(
                "{}（{}）= {}，耗时 {} 秒",
                h_name,
                h_addr,
                r.status,
                fmt_ps_num(r.duration_sec)
            );
            write_audit(
                ctx,
                "remote-host",
                if r.ok { "Info" } else { "Warn" },
                &task_id,
                &detail,
            );
        }
    }

    let ended_at = now_roundtrip();
    let skipped = results
        .iter()
        .filter(|x| x.get("Status").and_then(|v| v.as_str()) == Some("Skipped"))
        .count() as i64;
    let file = write_batch_doc(
        ctx,
        &task_id,
        &started_at,
        &ended_at,
        &command_text,
        total,
        succeeded,
        failed,
        skipped,
        &results,
    )?;

    if with_audit {
        let level = if failed == 0 && skipped == 0 {
            "Success"
        } else if succeeded > 0 {
            "Warn"
        } else {
            "Error"
        };
        let detail = format!(
            "{} 台：成功 {}、失败 {}、跳过 {}",
            total, succeeded, failed, skipped
        );
        write_audit(ctx, "remote-batch", level, &task_id, &detail);
    }

    Ok(RemoteBatchOutcome {
        task_id,
        file,
        started_at,
        ended_at,
        command: command_text,
        total,
        succeeded,
        failed,
        skipped,
        results,
    })
}

// ---------------------------------------------------------------- SMB 传输

#[repr(C)]
struct NetResourceW {
    dw_scope: u32,
    dw_type: u32,
    dw_display_type: u32,
    dw_usage: u32,
    lp_local_name: *const u16,
    lp_remote_name: *const u16,
    lp_comment: *const u16,
    lp_provider: *const u16,
}

#[allow(non_snake_case)]
mod mpr_ffi {
    use super::NetResourceW;

    #[link(name = "mpr")]
    extern "system" {
        pub fn WNetAddConnection2W(
            lpNetResource: *const NetResourceW,
            lpPassword: *const u16,
            lpUsername: *const u16,
            dwFlags: u32,
        ) -> u32;
        pub fn WNetCancelConnection2W(
            lpName: *const u16,
            dwFlags: u32,
            fForce: i32,
        ) -> u32;
    }
}

struct SmbGuard {
    resource_wide: Option<Vec<u16>>,
}

impl Drop for SmbGuard {
    fn drop(&mut self) {
        if let Some(ref w) = self.resource_wide {
            unsafe {
                mpr_ffi::WNetCancelConnection2W(w.as_ptr(), 0, 1);
            }
        }
    }
}

/// 把远程 Windows 路径映射为 `\\host\C$\...` 形式的管理共享路径
fn remote_to_unc(host: &str, remote_path: &str) -> Result<(String, String), String> {
    let p = remote_path.trim();
    if p.is_empty() {
        return Err("远程路径不能为空。".to_string());
    }
    let normalized = p.replace('/', "\\");
    if normalized.starts_with("\\\\") {
        // 已经是 UNC：取前两段作为共享根
        let rest = &normalized[2..];
        let mut parts = rest.splitn(2, '\\');
        let server = parts.next().unwrap_or("");
        let share = parts.next().unwrap_or("");
        let share_only = share.split('\\').next().unwrap_or("");
        if server.is_empty() || share_only.is_empty() {
            return Err(format!("无效的 UNC 路径：{}", remote_path));
        }
        let root = format!("\\\\{}\\{}", server, share_only);
        return Ok((normalized, root));
    }
    // 带盘符：C:\...
    let bytes = normalized.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        let drive = (bytes[0] as char).to_ascii_uppercase();
        let rest = normalized[2..].trim_start_matches('\\');
        let root = format!("\\\\{}\\{}$", host, drive);
        let unc = if rest.is_empty() {
            format!("{}\\", root)
        } else {
            format!("{}\\{}", root, rest)
        };
        return Ok((unc, root));
    }
    let rest = normalized.trim_start_matches('\\');
    let root = format!("\\\\{}\\C$", host);
    let unc = if rest.is_empty() {
        format!("{}\\", root)
    } else {
        format!("{}\\{}", root, rest)
    };
    Ok((unc, root))
}

fn join_remote_path(remote_dir: &str, leaf: &str) -> String {
    let d = remote_dir.trim_end_matches(|c| c == '\\' || c == '/');
    if d.is_empty() {
        leaf.to_string()
    } else {
        format!("{}\\{}", d, leaf)
    }
}

fn smb_connect(
    ctx: &Ctx,
    target: &Value,
    share_root: &str,
) -> Result<SmbGuard, String> {
    let auth = host_field(target, "Auth");
    let mut guard = SmbGuard {
        resource_wide: None,
    };
    if !eq_ci(&auth, "Credential") {
        return Ok(guard);
    }
    let id = host_field(target, "Id");
    let (user, pass) = get_host_credential(ctx, &id)?;
    let resource_w = to_wide(share_root);
    let user_w = to_wide(&user);
    let pass_w = to_wide(&pass);
    let nr = NetResourceW {
        dw_scope: 0,
        dw_type: 1, // RESOURCETYPE_DISK
        dw_display_type: 0,
        dw_usage: 0,
        lp_local_name: std::ptr::null(),
        lp_remote_name: resource_w.as_ptr(),
        lp_comment: std::ptr::null(),
        lp_provider: std::ptr::null(),
    };
    let mut code = unsafe {
        mpr_ffi::WNetAddConnection2W(&nr, pass_w.as_ptr(), user_w.as_ptr(), 0x0000_0004)
    };
    if code == 1219 {
        // ERROR_SESSION_CREDENTIAL_CONFLICT：先断开已有连接再重试一次
        unsafe {
            mpr_ffi::WNetCancelConnection2W(resource_w.as_ptr(), 0, 1);
        }
        code = unsafe {
            mpr_ffi::WNetAddConnection2W(&nr, pass_w.as_ptr(), user_w.as_ptr(), 0x0000_0004)
        };
    }
    if code != 0 {
        return Err(format_error(code));
    }
    guard.resource_wide = Some(resource_w);
    Ok(guard)
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    ensure_dir(dst).map_err(|e| e.to_string())?;
    let rd = fs::read_dir(src).map_err(|e| e.to_string())?;
    for ent in rd.flatten() {
        let p = ent.path();
        let name = ent.file_name();
        let out = dst.join(name);
        let meta = ent.metadata().map_err(|e| e.to_string())?;
        if meta.is_dir() {
            copy_dir_recursive(&p, &out)?;
        } else {
            if out.exists() {
                let _ = fs::remove_file(&out);
            }
            fs::copy(&p, &out).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

pub(crate) struct FileBatchOutcome {
    pub total: i64,
    pub succeeded: i64,
    pub failed: i64,
    pub results: Vec<Value>,
}

impl FileBatchOutcome {
    pub fn to_value(&self) -> Value {
        json!({
            "Total": self.total,
            "Succeeded": self.succeeded,
            "Failed": self.failed,
            "Results": self.results,
        })
    }
}

/// 对应 Send-GuiReadyBatchFile
pub(crate) fn send_batch_file(
    ctx: &Ctx,
    spec: &str,
    local_path: &str,
    remote_path: &str,
) -> Result<FileBatchOutcome, String> {
    if local_path.is_empty() {
        return Err(format!("本地文件不存在：{}", local_path));
    }
    let local = PathBuf::from(local_path);
    let local = if local.exists() {
        local
    } else if !local_path.is_empty() && ctx.root.join(local_path).exists() {
        ctx.root.join(local_path)
    } else {
        return Err(format!("本地文件不存在：{}", local_path));
    };
    let remote_dir = if remote_path.is_empty() {
        "C:\\Windows\\Temp"
    } else {
        remote_path
    };
    let leaf = local
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let hosts = resolve_host_targets(ctx, spec)?;

    let mut rows: Vec<Value> = Vec::new();
    for h in &hosts {
        let start = Instant::now();
        let mut status = "Failed";
        let mut out = String::new();
        let mut err = String::new();
        let host_name = host_field(h, "Name");
        let host_addr = host_field(h, "Address");
        let result: Result<(), String> = (|| {
            let dest = join_remote_path(remote_dir, &leaf);
            let (unc, share_root) = remote_to_unc(&host_addr, &dest)?;
            let _guard = smb_connect(ctx, h, &share_root)?;
            let unc_path = PathBuf::from(&unc);
            if local.is_dir() {
                copy_dir_recursive(&local, &unc_path)?;
            } else {
                if let Some(parent) = unc_path.parent() {
                    if !parent.exists() {
                        return Err(format!(
                            "找不到路径“{}”的一部分。",
                            parent.to_string_lossy()
                        ));
                    }
                }
                if unc_path.exists() {
                    let _ = fs::remove_file(&unc_path);
                }
                fs::copy(&local, &unc_path).map_err(|e| e.to_string())?;
            }
            out = dest;
            Ok(())
        })();
        if let Err(e) = result {
            err = convert_remote_error_text(&e);
        } else {
            status = "OK";
        }
        let dur = round1(start.elapsed().as_secs_f64());
        rows.push(json!({
            "Host": host_name,
            "Address": host_addr,
            "Status": status,
            "Output": out,
            "Error": err,
            "DurationSec": num_json(dur),
        }));
    }
    let succeeded = rows
        .iter()
        .filter(|r| r.get("Status").and_then(|v| v.as_str()) == Some("OK"))
        .count() as i64;
    let failed = rows.len() as i64 - succeeded;
    Ok(FileBatchOutcome {
        total: hosts.len() as i64,
        succeeded,
        failed,
        results: rows,
    })
}

/// 对应 Receive-GuiReadyBatchFile
pub(crate) fn receive_batch_file(
    ctx: &Ctx,
    spec: &str,
    remote_path: &str,
    out_dir: &str,
) -> Result<FileBatchOutcome, String> {
    if remote_path.is_empty() {
        return Err("RemotePath 不能为空。".to_string());
    }
    if out_dir.is_empty() {
        return Err("OutDir 不能为空。".to_string());
    }
    ensure_dir(Path::new(out_dir)).map_err(|e| e.to_string())?;
    let hosts = resolve_host_targets(ctx, spec)?;
    let base = PathBuf::from(out_dir);
    let leaf = {
        let p = Path::new(remote_path.trim().trim_end_matches(|c| c == '\\' || c == '/'));
        p.file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    };

    let mut rows: Vec<Value> = Vec::new();
    for h in &hosts {
        let start = Instant::now();
        let mut status = "Failed";
        let mut out = String::new();
        let mut err = String::new();
        let host_name = host_field(h, "Name");
        let host_addr = host_field(h, "Address");
        let result: Result<(), String> = (|| {
            let (unc, share_root) = remote_to_unc(&host_addr, remote_path)?;
            let _guard = smb_connect(ctx, h, &share_root)?;
            let sub = base.join(&host_name);
            ensure_dir(&sub).map_err(|e| e.to_string())?;
            let src = PathBuf::from(&unc);
            if leaf.is_empty() {
                return Err(format!("远程路径无效：{}", remote_path));
            }
            let target = sub.join(&leaf);
            let meta = fs::metadata(&src).map_err(|e| e.to_string())?;
            if meta.is_dir() {
                copy_dir_recursive(&src, &target)?;
            } else {
                if target.exists() {
                    let _ = fs::remove_file(&target);
                }
                fs::copy(&src, &target).map_err(|e| e.to_string())?;
            }
            out = sub.to_string_lossy().into_owned();
            Ok(())
        })();
        if let Err(e) = result {
            err = convert_remote_error_text(&e);
        } else {
            status = "OK";
        }
        let dur = round1(start.elapsed().as_secs_f64());
        rows.push(json!({
            "Host": host_name,
            "Address": host_addr,
            "Status": status,
            "Output": out,
            "Error": err,
            "DurationSec": num_json(dur),
        }));
    }
    let succeeded = rows
        .iter()
        .filter(|r| r.get("Status").and_then(|v| v.as_str()) == Some("OK"))
        .count() as i64;
    let failed = rows.len() as i64 - succeeded;
    Ok(FileBatchOutcome {
        total: hosts.len() as i64,
        succeeded,
        failed,
        results: rows,
    })
}

// ---------------------------------------------------------------- 模式实现

fn mode_hosts(mode: &str, ctx: &Ctx) -> Value {
    let store = read_host_store(ctx);
    let items = Value::Array(host_list_from_store(ctx, &store));
    let (trusted, trusted_err) = get_trusted_hosts_state();
    let data = json!({
        "Items": items,
        "TrustedHosts": trusted,
        "TrustedError": trusted_err,
        "StorePath": host_store_path(ctx).to_string_lossy(),
        "UpdatedAt": store.updated_at,
        "Now": now_roundtrip(),
    });
    ok_envelope(mode, data)
}

fn mode_test(mode: &str, args: &Value, ctx: &Ctx) -> Value {
    let mut timeout = arg_int_ps(args, "TimeoutSec", 60);
    if timeout < 10 {
        timeout = 10;
    }
    if timeout > 1800 {
        timeout = 1800;
    }
    let spec = arg_str_ps(args, "Hosts", "");
    let hosts = match resolve_host_targets(ctx, &spec) {
        Ok(h) => h,
        Err(e) => return err_envelope(mode, &e),
    };
    let probe = test_probe_command();
    let mut results: Vec<Value> = Vec::new();
    let mut ok_count: i64 = 0;
    let mut failed_count: i64 = 0;
    for h in &hosts {
        let r = invoke_remote_command(ctx, h, &probe, timeout);
        let (detail, ok) = if r.ok {
            (parse_probe_detail(&r.output), true)
        } else {
            (r.error.clone(), false)
        };
        if ok {
            ok_count += 1;
        } else {
            failed_count += 1;
        }
        if let Err(e) = update_host_test_result(ctx, &r.host_id, ok, &detail) {
            return err_envelope(mode, &e);
        }
        let h_name = host_field(h, "Name");
        write_audit(
            ctx,
            "host-test",
            if ok { "Info" } else { "Warn" },
            "",
            &format!(
                "{} = {}，耗时 {} 秒",
                h_name,
                if ok { "OK" } else { "Failed" },
                fmt_ps_num(r.duration_sec)
            ),
        );
        results.push(json!({
            "HostId": r.host_id,
            "Name": r.name,
            "Address": r.address,
            "Status": if ok { "OK" } else { "Failed" },
            "Detail": detail,
            "Output": r.output,
            "DurationSec": num_json(r.duration_sec),
        }));
    }
    let data = json!({
        "Total": hosts.len() as i64,
        "Ok": ok_count,
        "Failed": failed_count,
        "Results": results,
    });
    ok_envelope(mode, data)
}

pub(crate) fn read_remote_batch_file(ctx: &Ctx, task_id: &str) -> Option<Value> {
    let path = remote_batch_file(ctx, task_id);
    if !path.is_file() {
        return None;
    }
    let bytes = fs::read(&path).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    if text.trim().is_empty() {
        return None;
    }
    serde_json::from_str::<Value>(text).ok()
}

fn mode_batch(mode: &str, args: &Value, ctx: &Ctx) -> Value {
    let id = arg_str_ps(args, "TaskId", "");
    if id.is_empty() {
        return err_envelope(mode, "TaskId is required");
    }
    match read_remote_batch_file(ctx, &id) {
        Some(v) => ok_envelope(mode, v),
        None => err_envelope(mode, &format!("batch result not found: {}", id)),
    }
}

fn mode_host_add(mode: &str, args: &Value, ctx: &Ctx) -> Value {
    let res: Result<Value, String> = (|| {
        let name = arg_str_ps(args, "Name", "");
        let addr = arg_str_ps(args, "Address", "");
        if name.is_empty() {
            return Err("Name is required".to_string());
        }
        if addr.is_empty() {
            return Err("Address is required".to_string());
        }
        let port = arg_int_ps(args, "Port", 0);
        let protocol = arg_str_ps(args, "Protocol", "Http");
        let auth = arg_str_ps(args, "Auth", "Default");
        let notes = arg_str_ps(args, "Notes", "");
        let enabled = !arg_bool_ps(args, "Disabled", false);
        let rec = build_host_record(
            ctx,
            HostInput {
                name,
                address: addr,
                port,
                protocol,
                auth,
                allow_untrusted: false,
                enabled,
                tags: Vec::new(),
                notes,
                last_test_at: String::new(),
                last_test_status: String::new(),
                last_test_message: String::new(),
            },
            "",
            "",
            0,
        )?;
        let mut list = get_host_list(ctx);
        let rec_name = host_field(&rec, "Name");
        for h in &list {
            if eq_ci(&host_field(h, "Name"), &rec_name) {
                return Err(format!("主机名称已存在：{}", rec_name));
            }
        }
        list.push(rec.clone());
        save_host_list(ctx, &list)?;
        let rec_id = host_field(&rec, "Id");
        write_audit(
            ctx,
            "host-add",
            "Info",
            "",
            &format!(
                "{}（{}:{}）",
                rec_name,
                host_field(&rec, "Address"),
                ps_int_opt(rec.get("Port"), 0)
            ),
        );
        Ok(json!({"Ok": true, "Id": rec_id, "Name": rec_name}))
    })();
    match res {
        Ok(data) => ok_envelope(mode, data),
        Err(e) => err_envelope(mode, &e),
    }
}

fn mode_host_update(mode: &str, args: &Value, ctx: &Ctx) -> Value {
    let res: Result<Value, String> = (|| {
        let id = arg_str_ps(args, "Id", "");
        if id.is_empty() {
            return Err("Id is required".to_string());
        }
        let enabled_arg: Option<bool> = if args.get("Enabled").is_some() {
            Some(ps_truthy_opt(args.get("Enabled")))
        } else {
            None
        };
        let name_arg = arg_str_ps(args, "Name", "");
        let addr_arg = arg_str_ps(args, "Address", "");
        let port_arg = arg_int_ps(args, "Port", 0);
        let protocol_arg = arg_str_ps(args, "Protocol", "");
        let auth_arg = arg_str_ps(args, "Auth", "");
        let notes_arg = arg_str_ps(args, "Notes", "");

        let mut list = get_host_list(ctx);
        let idx = match list
            .iter()
            .position(|h| eq_ci(&host_field(h, "Id"), &id))
        {
            Some(i) => i,
            None => return Err(format!("找不到主机：{}", id)),
        };
        let old = list[idx].clone();
        let old_port = ps_int_opt(old.get("Port"), 0);
        let old_tags = old.get("Tags").cloned().unwrap_or(Value::Null);
        let tags = convert_tags(Some(&old_tags))?;
        let input = HostInput {
            name: if name_arg.is_empty() {
                host_field(&old, "Name")
            } else {
                name_arg
            },
            address: if addr_arg.is_empty() {
                host_field(&old, "Address")
            } else {
                addr_arg
            },
            port: if port_arg > 0 { port_arg } else { old_port },
            protocol: if protocol_arg.is_empty() {
                host_field(&old, "Protocol")
            } else {
                protocol_arg
            },
            auth: if auth_arg.is_empty() {
                host_field(&old, "Auth")
            } else {
                auth_arg
            },
            allow_untrusted: ps_truthy_opt(old.get("AllowUntrusted")),
            enabled: match enabled_arg {
                Some(b) => b,
                None => ps_truthy_opt(old.get("Enabled")),
            },
            tags,
            notes: notes_arg,
            last_test_at: host_field(&old, "LastTestAt"),
            last_test_status: host_field(&old, "LastTestStatus"),
            last_test_message: host_field(&old, "LastTestMessage"),
        };
        let rec = build_host_record(
            ctx,
            input,
            &host_field(&old, "Id"),
            &host_field(&old, "CreatedAt"),
            old_port,
        )?;
        let rec_id = host_field(&rec, "Id");
        let rec_name = host_field(&rec, "Name");
        for h in &list {
            if !eq_ci(&host_field(h, "Id"), &rec_id) && eq_ci(&host_field(h, "Name"), &rec_name) {
                return Err(format!("主机名称已存在：{}", rec_name));
            }
        }
        list[idx] = rec.clone();
        save_host_list(ctx, &list)?;
        write_audit(
            ctx,
            "host-update",
            "Info",
            "",
            &format!(
                "{}（{}:{}）",
                rec_name,
                host_field(&rec, "Address"),
                ps_int_opt(rec.get("Port"), 0)
            ),
        );
        Ok(json!({"Ok": true, "Id": rec_id, "Name": rec_name}))
    })();
    match res {
        Ok(data) => ok_envelope(mode, data),
        Err(e) => err_envelope(mode, &e),
    }
}

fn mode_host_remove(mode: &str, args: &Value, ctx: &Ctx) -> Value {
    let res: Result<Value, String> = (|| {
        let id = arg_str_ps(args, "Id", "");
        if id.is_empty() {
            return Err("Id is required".to_string());
        }
        let list = get_host_list(ctx);
        let keep: Vec<Value> = list
            .iter()
            .filter(|h| !eq_ci(&host_field(h, "Id"), &id))
            .cloned()
            .collect();
        if keep.len() == list.len() {
            return Err(format!("找不到主机：{}", id));
        }
        let removed = list
            .iter()
            .find(|h| eq_ci(&host_field(h, "Id"), &id))
            .cloned()
            .unwrap();
        save_host_list(ctx, &keep)?;
        let cp = host_cred_path(ctx, &id);
        let _ = fs::remove_file(cp);
        let rec_name = host_field(&removed, "Name");
        write_audit(
            ctx,
            "host-remove",
            "Warn",
            "",
            &format!(
                "{}（{}:{}）",
                rec_name,
                host_field(&removed, "Address"),
                ps_int_opt(removed.get("Port"), 0)
            ),
        );
        Ok(json!({
            "Ok": true,
            "Id": host_field(&removed, "Id"),
            "Name": rec_name,
        }))
    })();
    match res {
        Ok(data) => ok_envelope(mode, data),
        Err(e) => err_envelope(mode, &e),
    }
}

fn find_host_for_credential(ctx: &Ctx, key: &str) -> Option<Value> {
    let key = key.trim();
    if key.is_empty() {
        return None;
    }
    let list = get_host_list(ctx);
    for h in &list {
        if eq_ci(&host_field(h, "Id"), key) {
            return Some(h.clone());
        }
    }
    for h in &list {
        if eq_ci(&host_field(h, "Address"), key) || eq_ci(&host_field(h, "Name"), key) {
            return Some(h.clone());
        }
    }
    None
}

fn mode_host_cred(mode: &str, args: &Value, ctx: &Ctx) -> Value {
    let res: Result<Value, String> = (|| {
        let id = arg_str_ps(args, "Id", "");
        let user = arg_str_ps(args, "UserName", "");
        let pass = arg_str_ps(args, "Password", "");
        if id.is_empty() {
            return Err("Id is required".to_string());
        }
        let h = match find_host_for_credential(ctx, &id) {
            Some(h) => h,
            None => return Err(format!("找不到主机：{}", id)),
        };
        let u = user.trim();
        if u.is_empty() {
            return Err("用户名不能为空。".to_string());
        }
        if pass.is_empty() {
            return Err("密码不能为空。".to_string());
        }
        let dir = host_cred_dir(ctx);
        ensure_dir(&dir).map_err(|e| format!("保存凭据失败：{}", e))?;
        let plain = format!(
            "{{\"User\":{},\"Password\":{}}}",
            serde_json::to_string(u).unwrap_or_else(|_| "\"\"".to_string()),
            serde_json::to_string(&pass).unwrap_or_else(|_| "\"\"".to_string())
        );
        let blob = dpapi_protect("hosts", plain.as_bytes())?;
        let host_id = host_field(&h, "Id");
        let path = host_cred_path(ctx, &host_id);
        atomic_write_bytes(&path, &blob)?;
        write_audit(
            ctx,
            "host-credential-set",
            "Info",
            "",
            &format!("主机 {} 已保存凭据（DPAPI 加密）", host_id),
        );
        Ok(json!({"Ok": true, "Saved": true}))
    })();
    match res {
        Ok(data) => ok_envelope(mode, data),
        Err(e) => err_envelope(mode, &e),
    }
}

fn mode_trust_add(mode: &str, args: &Value, ctx: &Ctx) -> Value {
    let res: Result<Value, String> = (|| {
        let addr = arg_str_ps(args, "Address", "");
        if addr.is_empty() {
            return Err("Address is required".to_string());
        }
        let (state_items, state_err) = get_trusted_hosts_state();
        if !state_err.is_empty() {
            return Err(state_err);
        }
        if state_items.iter().any(|x| x == "*") {
            return Err(
                "当前 TrustedHosts 是 *（信任所有主机），已无需再添加单个地址；如需按地址管理，请先移除 *。"
                    .to_string(),
            );
        }
        let mut items = state_items.clone();
        let mut seen: HashSet<String> = items.iter().map(|x| x.to_lowercase()).collect();
        let mut added: Vec<String> = Vec::new();
        for t in split_trusted_input(&addr) {
            if t == "*" {
                return Err(
                    "不能通过「添加」加入 *（信任所有主机）；请先清空现有地址，再单独设为 *。"
                        .to_string(),
                );
            }
            let k = t.to_lowercase();
            if seen.contains(&k) {
                continue;
            }
            seen.insert(k);
            items.push(t.clone());
            added.push(t);
        }
        let final_items = if added.is_empty() {
            state_items
        } else {
            let (new_items, _err) = save_trusted_hosts(&items)?;
            write_audit(
                ctx,
                "trustedhosts-add",
                "Warn",
                "",
                &format!("加入 TrustedHosts：{}", added.join("、")),
            );
            new_items
        };
        Ok(json!({
            "Ok": true,
            "Added": [Value::Null],
            "Items": final_items,
        }))
    })();
    match res {
        Ok(data) => ok_envelope(mode, data),
        Err(e) => err_envelope(mode, &e),
    }
}

fn mode_trust_remove(mode: &str, args: &Value, ctx: &Ctx) -> Value {
    let res: Result<Value, String> = (|| {
        let addr = arg_str_ps(args, "Address", "");
        if addr.is_empty() {
            return Err("Address is required".to_string());
        }
        let (state_items, state_err) = get_trusted_hosts_state();
        if !state_err.is_empty() {
            return Err(state_err);
        }
        let remove: HashSet<String> = split_trusted_input(&addr)
            .iter()
            .map(|x| x.to_lowercase())
            .collect();
        if remove.is_empty() {
            return Err("请填写要移除的地址。".to_string());
        }
        if state_items.iter().any(|x| x == "*") && !remove.contains("*") {
            return Err(
                "当前 TrustedHosts 是 *（信任所有主机），不包含单条地址；如需删除具体地址，请先移除 *。"
                    .to_string(),
            );
        }
        let mut keep: Vec<String> = Vec::new();
        let mut gone: Vec<String> = Vec::new();
        for x in &state_items {
            if remove.contains(&x.to_lowercase()) {
                gone.push(x.clone());
            } else {
                keep.push(x.clone());
            }
        }
        let final_items = if gone.is_empty() {
            state_items
        } else {
            let (new_items, _err) = save_trusted_hosts(&keep)?;
            write_audit(
                ctx,
                "trustedhosts-remove",
                "Warn",
                "",
                &format!("移出 TrustedHosts：{}", gone.join("、")),
            );
            new_items
        };
        Ok(json!({
            "Ok": true,
            "Removed": [Value::Null],
            "Items": final_items,
        }))
    })();
    match res {
        Ok(data) => ok_envelope(mode, data),
        Err(e) => err_envelope(mode, &e),
    }
}

// ---------------------------------------------------------------- 入口

pub fn handle(mode: &str, args: &Value, ctx: &Ctx) -> Option<Value> {
    let v = match mode {
        "hosts" => mode_hosts(mode, ctx),
        "test" => mode_test(mode, args, ctx),
        "batch" => mode_batch(mode, args, ctx),
        "host-add" => mode_host_add(mode, args, ctx),
        "host-update" => mode_host_update(mode, args, ctx),
        "host-remove" => mode_host_remove(mode, args, ctx),
        "host-cred" => mode_host_cred(mode, args, ctx),
        "host-trust-add" => mode_trust_add(mode, args, ctx),
        "host-trust-remove" => mode_trust_remove(mode, args, ctx),
        _ => err_envelope(mode, &format!("unknown mode: {}", mode)),
    };
    Some(v)
}

