//! 数据库管理（对应 gui\Run-GuiReadyDatabase.ps1 与 lib\GuiReady.Database.ps1）
//!
//! 模式：list / install / init / service / backup / createdb / restore
//! 封套与 runner 的 Write-DbResult 一致：{ Mode, Stamp, Error, Data, Items }
//!
//! 不依赖 PowerShell / 安装器：
//!   - 官方 zip 下载走系统 curl.exe（没有时退回 WinHTTP），解压走 zip crate；
//!   - initdb / pg_ctl / createdb / pg_dump / pg_restore、mysqld / mysql / mysqladmin / mysqldump 直接调用官方 exe；
//!   - 服务状态与启停走 SCM API（Win32_System_Services，NT 6.1 起可用）；
//!   - 实例密码按原 lib 用 DPAPI(LocalMachine) 加密成 Base64 存进 state\database-instances.json。

use std::ffi::c_void;
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::windows::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use regex::Regex;
use serde_json::{json, Value};

use crate::ctx::{ensure_dir, now_roundtrip, write_text_utf8_no_bom, Ctx};
use scm_sys::process::CREATE_NO_WINDOW;
use scm_sys::time::{filetime_to_local, LocalDateTime};
use scm_sys::{decode_ansi, format_error, is_admin, last_error_message, to_wide};

use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::System::Services::{
    CloseServiceHandle, ControlService, EnumDependentServicesW, OpenSCManagerW, OpenServiceW,
    QueryServiceStatusEx, StartServiceW, ENUM_SERVICE_STATUSW, SC_MANAGER_CONNECT,
    SC_STATUS_PROCESS_INFO, SERVICE_ACTIVE, SERVICE_CONTROL_STOP, SERVICE_ENUMERATE_DEPENDENTS,
    SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START, SERVICE_STATUS, SERVICE_STATUS_PROCESS,
    SERVICE_STOP, SERVICE_STOPPED,
};

// ---------------------------------------------------------------- 入口与封套

pub fn handle(mode: &str, args: &Value, ctx: &Ctx) -> Option<Value> {
    let lower = mode.to_ascii_lowercase();
    let res: Result<Value, String> = match lower.as_str() {
        "list" => list_mode(mode, args, ctx),
        "install" => install_mode(mode, args, ctx),
        "init" => init_mode(mode, args, ctx),
        "service" => service_mode(mode, args, ctx),
        "backup" => backup_mode(mode, args, ctx),
        "createdb" => createdb_mode(mode, args, ctx),
        "restore" => restore_mode(mode, args, ctx),
        _ => Err(format!("unknown mode: {}", mode)),
    };
    Some(match res {
        Ok(v) => v,
        Err(msg) => err_envelope(mode, &msg),
    })
}

fn ok_envelope(mode: &str, data: Value, items: Vec<Value>) -> Value {
    json!({
        "Mode": mode,
        "Stamp": now_roundtrip(),
        "Error": "",
        "Data": data,
        "Items": items,
    })
}

fn err_envelope(mode: &str, msg: &str) -> Value {
    json!({
        "Mode": mode,
        "Stamp": now_roundtrip(),
        "Error": msg,
        "Data": Value::Null,
        "Items": [],
    })
}

fn action_envelope(mode: &str, ctx: &Ctx, item: Value) -> Result<Value, String> {
    let (data, _items) = database_status(ctx);
    Ok(ok_envelope(mode, data, vec![item]))
}

// ---------------------------------------------------------------- 日志

fn write_log(ctx: &Ctx, msg: &str, level: &str) {
    let now = LocalDateTime::now();
    let dir = ctx.logs_dir();
    let _ = ensure_dir(&dir);
    let path = dir.join("gui-database.log");
    let line = format!(
        "[{:02}:{:02}:{:02}] [{}] {}\r\n",
        now.hour, now.minute, now.second, level, msg
    );
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = f.write_all(line.as_bytes());
    }
}

// ---------------------------------------------------------------- 参数解析（模拟 runner 的 ArgsFile 覆盖）

fn get_ci<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    let obj = v.as_object()?;
    if let Some(x) = obj.get(key) {
        return Some(x);
    }
    obj.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, val)| val)
}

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

fn ps_string(v: &Value) -> String {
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
        other => other.to_string(),
    }
}

/// PowerShell 的 `[bool]$v` 转换
fn ps_bool_cast(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|x| x != 0.0).unwrap_or(false),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(_) => true,
    }
}

/// `if ($a.Key) { $Key = [string]$a.Key }`：只有真值才覆盖默认（默认都是空）
fn arg_over_str(args: &Value, key: &str) -> String {
    match get_ci(args, key) {
        Some(v) if ps_truthy(v) => ps_string(v),
        _ => String::new(),
    }
}

/// `if ($a.Port) { $Port = [int]$a.Port }`
fn arg_over_i64(args: &Value, key: &str) -> i64 {
    match get_ci(args, key) {
        Some(v) if ps_truthy(v) => value_to_i64(v),
        _ => 0,
    }
}

/// `if ($a.DryRun) { $dry = [bool]$a.DryRun }`
fn arg_over_bool(args: &Value, key: &str) -> bool {
    match get_ci(args, key) {
        Some(v) if ps_truthy(v) => ps_bool_cast(v),
        _ => false,
    }
}

fn value_to_i64(v: &Value) -> i64 {
    match v {
        Value::Number(n) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|f| f.round() as i64))
            .unwrap_or(0),
        Value::String(s) => {
            let t = s.trim();
            t.parse::<i64>()
                .or_else(|_| t.parse::<f64>().map(|f| f.round() as i64))
                .unwrap_or(0)
        }
        Value::Bool(b) => {
            if *b {
                1
            } else {
                0
            }
        }
        _ => 0,
    }
}

// ---------------------------------------------------------------- 小工具

fn full_path(p: &Path) -> PathBuf {
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(p)
    };
    let mut out = PathBuf::new();
    for c in abs.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// 对应 PowerShell Join-Path 的字符串拼接（保持与原输出一致的分隔符）
fn join_display(base: &str, child: &str) -> String {
    if base.ends_with('\\') || base.ends_with('/') {
        format!("{}{}", base, child)
    } else {
        format!("{}\\{}", base, child)
    }
}

fn random_hex8() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id() as u128;
    format!("{:08x}", ((nanos ^ (pid << 17)) & 0xFFFF_FFFF) as u32)
}

/// PowerShell [Math]::Round（默认银行家舍入）
fn ps_round(v: f64, digits: i32) -> f64 {
    let factor = 10f64.powi(digits);
    let x = v * factor;
    let f = x.floor();
    let diff = x - f;
    let r = if (diff - 0.5).abs() < 1e-9 {
        if (f as i64) % 2 == 0 {
            f
        } else {
            f + 1.0
        }
    } else {
        x.round()
    };
    r / factor
}

/// PowerShell 默认 double 格式化（整数不带 .0）
fn fmt_ps_num(v: f64) -> String {
    let r = ps_round(v, 2);
    if r.fract() == 0.0 {
        format!("{}", r as i64)
    } else {
        format!("{}", r)
    }
}

fn format_minute(t: &LocalDateTime) -> String {
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        t.year, t.month, t.day, t.hour, t.minute
    )
}

fn format_stamp_compact(t: &LocalDateTime) -> String {
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        t.year, t.month, t.day, t.hour, t.minute, t.second
    )
}

fn systemtime_to_local(st: SystemTime) -> Option<LocalDateTime> {
    let dur = st.duration_since(UNIX_EPOCH).ok()?;
    let intervals: u64 = dur
        .as_secs()
        .checked_mul(10_000_000)?
        .checked_add(u64::from(dur.subsec_nanos() / 100))?
        .checked_add(116_444_736_000_000_000)?;
    let ft = windows_sys::Win32::Foundation::FILETIME {
        dwLowDateTime: (intervals & 0xFFFF_FFFF) as u32,
        dwHighDateTime: (intervals >> 32) as u32,
    };
    filetime_to_local(&ft)
}

/// 与 Get-Content 一致的行切分（\r\n / \n / \r 都算换行，结尾换行不产生多余空行）
fn content_lines(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    if text.is_empty() {
        return out;
    }
    let mut cur = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push(std::mem::take(&mut cur));
            }
            '\n' => {
                out.push(std::mem::take(&mut cur));
            }
            _ => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// 非空行（对应 `-split "`r?`n" | Where-Object { $_.Trim() }`）
fn nonempty_lines(s: &str) -> Vec<&str> {
    s.split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .filter(|l| !l.trim().is_empty())
        .collect()
}

/// `((@($err, $out) -join "`n") -split ... | ... | Select-Object -First N) -join ' / '`
fn head_join(err: &str, out: &str, first_n: usize) -> String {
    let combined = format!("{}\n{}", err, out);
    let lines = nonempty_lines(&combined);
    lines
        .into_iter()
        .take(first_n)
        .collect::<Vec<&str>>()
        .join(" / ")
}

/// 同上，取最后 N 行
fn tail_join(err: &str, out: &str, last_n: usize) -> String {
    let combined = format!("{}\n{}", err, out);
    let lines = nonempty_lines(&combined);
    let start = lines.len().saturating_sub(last_n);
    lines[start..].join(" / ")
}

// ---------------------------------------------------------------- 目录与清单

fn root_base(ctx: &Ctx) -> PathBuf {
    full_path(&ctx.root)
}

fn env_path(name: &str) -> Option<PathBuf> {
    match std::env::var(name) {
        Ok(v) if !v.is_empty() => Some(full_path(Path::new(&v))),
        _ => None,
    }
}

fn database_root(ctx: &Ctx) -> PathBuf {
    if let Some(p) = env_path("SCM_DATABASE_ROOT") {
        return p;
    }
    root_base(ctx).join("databases")
}

fn database_data_root(ctx: &Ctx) -> PathBuf {
    if let Some(p) = env_path("SCM_DATABASE_DATA_ROOT") {
        return p;
    }
    root_base(ctx).join("data").join("postgresql")
}

fn instances_path(ctx: &Ctx) -> PathBuf {
    root_base(ctx)
        .join("state")
        .join("database-instances.json")
}

struct CatalogEntry {
    version: &'static str,
    major: &'static str,
    size: &'static str,
    url: &'static str,
    note: &'static str,
}

const PG_CATALOG: &[CatalogEntry] = &[
    CatalogEntry {
        version: "16.4-1",
        major: "16",
        size: "约 320 MB",
        url: "https://get.enterprisedb.com/postgresql/postgresql-16.4-1-windows-x64-binaries.zip",
        note: "EDB 官方 Windows binaries zip；解压即用，不含 pgAdmin。",
    },
    CatalogEntry {
        version: "17.0-1",
        major: "17",
        size: "约 330 MB",
        url: "https://get.enterprisedb.com/postgresql/postgresql-17.0-1-windows-x64-binaries.zip",
        note: "较新大版本；老客户端驱动兼容性需自行确认。",
    },
];

const MYSQL_CATALOG: &[CatalogEntry] = &[
    CatalogEntry {
        version: "8.4.3",
        major: "8.4",
        size: "约 300 MB",
        url: "https://dev.mysql.com/get/Downloads/MySQL-8.4/mysql-8.4.3-winx64.zip",
        note: "8.4 LTS；mysql_native_password 已移除，客户端需支持 caching_sha2_password。",
    },
    CatalogEntry {
        version: "8.0.40",
        major: "8.0",
        size: "约 300 MB",
        url: "https://dev.mysql.com/get/Downloads/MySQL-8.0/mysql-8.0.40-winx64.zip",
        note: "8.0 稳定线；老客户端 / 老驱动兼容性最好。",
    },
];

fn pg_entry(version: &str) -> Option<&'static CatalogEntry> {
    PG_CATALOG
        .iter()
        .find(|e| e.version.eq_ignore_ascii_case(version))
}

fn mysql_entry(version: &str) -> Option<&'static CatalogEntry> {
    MYSQL_CATALOG
        .iter()
        .find(|e| e.version.eq_ignore_ascii_case(version))
}

fn pg_version_dir(ctx: &Ctx, version: &str) -> PathBuf {
    database_root(ctx).join("postgresql").join(version)
}

fn pg_bin(ctx: &Ctx, version: &str) -> PathBuf {
    pg_version_dir(ctx, version).join("bin")
}

fn pg_installed(ctx: &Ctx, version: &str) -> bool {
    pg_bin(ctx, version).join("initdb.exe").exists()
}

fn mysql_version_dir(ctx: &Ctx, version: &str) -> PathBuf {
    database_root(ctx).join("mysql").join(version)
}

fn mysql_bin(ctx: &Ctx, version: &str) -> PathBuf {
    mysql_version_dir(ctx, version).join("bin")
}

fn mysql_installed(ctx: &Ctx, version: &str) -> bool {
    mysql_bin(ctx, version).join("mysqld.exe").exists()
}

// ---------------------------------------------------------------- 实例记录

fn inst_str(v: &Value, key: &str) -> String {
    get_ci(v, key).map(ps_string).unwrap_or_default()
}

fn inst_i64(v: &Value, key: &str) -> i64 {
    get_ci(v, key).map(value_to_i64).unwrap_or(0)
}

fn read_instances(ctx: &Ctx) -> Vec<Value> {
    let path = instances_path(ctx);
    if !path.exists() {
        return Vec::new();
    }
    let raw = match fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            write_log(ctx, &format!("实例记录读取失败: {}", e), "WARN");
            return Vec::new();
        }
    };
    let raw = raw.trim_start_matches('\u{feff}');
    if raw.trim().is_empty() {
        return Vec::new();
    }
    let v: Value = match serde_json::from_str(raw) {
        Ok(v) => v,
        Err(e) => {
            write_log(ctx, &format!("实例记录读取失败: {}", e), "WARN");
            return Vec::new();
        }
    };
    match get_ci(&v, "Instances") {
        Some(Value::Array(a)) => a
            .iter()
            .filter(|x| x.is_object())
            .cloned()
            .collect(),
        Some(Value::Object(_)) => vec![get_ci(&v, "Instances").cloned().unwrap_or(Value::Null)],
        _ => Vec::new(),
    }
}

fn save_instances(ctx: &Ctx, instances: &[Value]) -> Result<(), String> {
    let path = instances_path(ctx);
    if let Some(dir) = path.parent() {
        ensure_dir(dir).map_err(|e| e.to_string())?;
    }
    let o = json!({
        "Updated": now_roundtrip(),
        "Instances": instances,
    });
    let text = serde_json::to_string_pretty(&o).map_err(|e| e.to_string())?;
    let tmp = PathBuf::from(format!("{}.tmp", path.to_string_lossy()));
    write_text_utf8_no_bom(&tmp, &text).map_err(|e| e.to_string())?;
    if fs::rename(&tmp, &path).is_err() {
        let _ = fs::remove_file(&path);
        if let Err(e) = fs::rename(&tmp, &path) {
            let _ = fs::remove_file(&tmp);
            return Err(e.to_string());
        }
    }
    Ok(())
}

fn find_instance(instances: &[Value], id: &str) -> Option<Value> {
    instances
        .iter()
        .find(|i| {
            id.is_empty() || inst_str(i, "Id").eq_ignore_ascii_case(id)
        })
        .cloned()
}

// ---------------------------------------------------------------- DPAPI（LocalMachine）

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

fn protect_secret_raw(plain: &str) -> String {
    if plain.is_empty() {
        return String::new();
    }
    let mut input_bytes = plain.as_bytes().to_vec();
    let input = DataBlob {
        cb_data: input_bytes.len() as u32,
        pb_data: input_bytes.as_mut_ptr(),
    };
    let mut out = DataBlob {
        cb_data: 0,
        pb_data: std::ptr::null_mut(),
    };
    let ok = unsafe {
        crypt_ffi::CryptProtectData(
            &input,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            0x4 | 0x1,
            &mut out,
        )
    };
    if ok == 0 || out.pb_data.is_null() {
        return String::new();
    }
    let slice = unsafe { std::slice::from_raw_parts(out.pb_data, out.cb_data as usize) };
    let encoded = base64::engine::general_purpose::STANDARD.encode(slice);
    unsafe {
        windows_sys::Win32::Foundation::LocalFree(out.pb_data as *mut c_void);
    }
    encoded
}

fn protect_secret(ctx: &Ctx, plain: &str) -> String {
    let enc = protect_secret_raw(plain);
    if enc.is_empty() && !plain.is_empty() {
        write_log(ctx, "密码加密失败（不落盘）：CryptProtectData 失败", "WARN");
    }
    enc
}

fn unprotect_secret(cipher: &str) -> String {
    if cipher.is_empty() {
        return String::new();
    }
    let mut bytes = match base64::engine::general_purpose::STANDARD.decode(cipher.trim()) {
        Ok(b) => b,
        Err(_) => return String::new(),
    };
    if bytes.is_empty() {
        return String::new();
    }
    let input = DataBlob {
        cb_data: bytes.len() as u32,
        pb_data: bytes.as_mut_ptr(),
    };
    let mut out = DataBlob {
        cb_data: 0,
        pb_data: std::ptr::null_mut(),
    };
    let ok = unsafe {
        crypt_ffi::CryptUnprotectData(
            &input,
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            0x1,
            &mut out,
        )
    };
    if ok == 0 || out.pb_data.is_null() {
        return String::new();
    }
    let slice = unsafe { std::slice::from_raw_parts(out.pb_data, out.cb_data as usize) };
    let decoded = String::from_utf8_lossy(slice).into_owned();
    unsafe {
        windows_sys::Win32::Foundation::LocalFree(out.pb_data as *mut c_void);
    }
    decoded
}

// ---------------------------------------------------------------- 服务（SCM API）

struct SvcHandle(isize);

impl Drop for SvcHandle {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                CloseServiceHandle(self.0);
            }
        }
    }
}

fn controller_state(state: u32) -> &'static str {
    match state {
        1 => "Stopped",
        2 => "StartPending",
        3 => "StopPending",
        4 => "Running",
        5 => "ContinuePending",
        6 => "PausePending",
        7 => "Paused",
        _ => "Unknown",
    }
}

fn service_state(name: &str) -> Option<String> {
    if name.trim().is_empty() {
        return None;
    }
    unsafe {
        let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
        if scm == 0 {
            return None;
        }
        let _scm = SvcHandle(scm);
        let w = to_wide(name);
        let h = OpenServiceW(scm, w.as_ptr(), SERVICE_QUERY_STATUS);
        if h == 0 {
            return None;
        }
        let _h = SvcHandle(h);
        let mut st: SERVICE_STATUS_PROCESS = std::mem::zeroed();
        let mut needed: u32 = 0;
        if QueryServiceStatusEx(
            h,
            SC_STATUS_PROCESS_INFO,
            &mut st as *mut _ as *mut u8,
            std::mem::size_of::<SERVICE_STATUS_PROCESS>() as u32,
            &mut needed,
        ) == 0
        {
            return None;
        }
        Some(controller_state(st.dwCurrentState).to_string())
    }
}

fn svc_query_state(h: isize) -> Result<u32, String> {
    unsafe {
        let mut st: SERVICE_STATUS_PROCESS = std::mem::zeroed();
        let mut needed: u32 = 0;
        if QueryServiceStatusEx(
            h,
            SC_STATUS_PROCESS_INFO,
            &mut st as *mut _ as *mut u8,
            std::mem::size_of::<SERVICE_STATUS_PROCESS>() as u32,
            &mut needed,
        ) == 0
        {
            Err(format!("查询服务状态失败：{}", format_error(GetLastError())))
        } else {
            Ok(st.dwCurrentState)
        }
    }
}

fn svc_wait_state(h: isize, target: u32, timeout_ms: u64) -> Result<(), String> {
    let start = Instant::now();
    loop {
        let cur = svc_query_state(h)?;
        if cur == target {
            return Ok(());
        }
        if start.elapsed() >= Duration::from_millis(timeout_ms) {
            return Err(format!(
                "等待服务进入 {} 状态超时（当前 {}）",
                controller_state(target),
                controller_state(cur)
            ));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn svc_start(name: &str) -> Result<(), String> {
    unsafe {
        let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
        if scm == 0 {
            return Err(format!("无法打开服务管理器：{}", last_error_message()));
        }
        let _scm = SvcHandle(scm);
        let w = to_wide(name);
        let h = OpenServiceW(scm, w.as_ptr(), SERVICE_START | SERVICE_QUERY_STATUS);
        if h == 0 {
            return Err(format!(
                "无法打开服务 {}：{}",
                name,
                format_error(GetLastError())
            ));
        }
        let _h = SvcHandle(h);
        let st = svc_query_state(h)?;
        if st == SERVICE_RUNNING {
            return Ok(());
        }
        if StartServiceW(h, 0, std::ptr::null()) == 0 {
            let code = GetLastError();
            // ERROR_SERVICE_ALREADY_RUNNING：已经在运行，当成成功
            if code != 1056 {
                return Err(format!("无法启动服务 {}：{}", name, format_error(code)));
            }
        }
        svc_wait_state(h, SERVICE_RUNNING, 30000)
    }
}

unsafe fn enum_dependent_names(handle: isize, states: u32) -> Vec<String> {
    let mut result = Vec::new();
    let mut needed: u32 = 0;
    let mut returned: u32 = 0;
    let ok = EnumDependentServicesW(
        handle,
        states,
        std::ptr::null_mut(),
        0,
        &mut needed,
        &mut returned,
    );
    if ok != 0 || needed == 0 {
        return result;
    }
    let words = (needed as usize + 7) / 8;
    let mut buf = vec![0u64; words];
    let mut needed2: u32 = 0;
    let mut returned2: u32 = 0;
    if EnumDependentServicesW(
        handle,
        states,
        buf.as_mut_ptr() as *mut ENUM_SERVICE_STATUSW,
        (words * 8) as u32,
        &mut needed2,
        &mut returned2,
    ) == 0
    {
        return result;
    }
    let stride = std::mem::size_of::<ENUM_SERVICE_STATUSW>();
    let base = buf.as_ptr() as *const u8;
    for i in 0..returned2 as usize {
        let e = &*(base.add(i * stride) as *const ENUM_SERVICE_STATUSW);
        if !e.lpServiceName.is_null() {
            let mut len = 0usize;
            while *e.lpServiceName.add(len) != 0 {
                len += 1;
            }
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(e.lpServiceName, len));
            result.push(s);
        }
    }
    result
}

fn stop_dependents(scm: isize, handle: isize, depth: usize) {
    if depth > 8 {
        return;
    }
    let deps = unsafe { enum_dependent_names(handle, SERVICE_ACTIVE) };
    for dep in deps {
        unsafe {
            let w = to_wide(&dep);
            let dh = OpenServiceW(
                scm,
                w.as_ptr(),
                SERVICE_STOP | SERVICE_QUERY_STATUS | SERVICE_ENUMERATE_DEPENDENTS,
            );
            if dh == 0 {
                continue;
            }
            let _g = SvcHandle(dh);
            stop_dependents(scm, dh, depth + 1);
            if let Ok(st) = svc_query_state(dh) {
                if st == SERVICE_STOPPED {
                    continue;
                }
            }
            let mut status: SERVICE_STATUS = std::mem::zeroed();
            let _ = ControlService(dh, SERVICE_CONTROL_STOP, &mut status);
            let _ = svc_wait_state(dh, SERVICE_STOPPED, 15000);
        }
    }
}

fn svc_stop(name: &str) -> Result<(), String> {
    unsafe {
        let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
        if scm == 0 {
            return Err(format!("无法打开服务管理器：{}", last_error_message()));
        }
        let _scm = SvcHandle(scm);
        let w = to_wide(name);
        let h = OpenServiceW(
            scm,
            w.as_ptr(),
            SERVICE_STOP | SERVICE_QUERY_STATUS | SERVICE_ENUMERATE_DEPENDENTS,
        );
        if h == 0 {
            return Err(format!(
                "无法打开服务 {}：{}",
                name,
                format_error(GetLastError())
            ));
        }
        let _h = SvcHandle(h);
        let st = svc_query_state(h)?;
        if st == SERVICE_STOPPED {
            return Ok(());
        }
        stop_dependents(scm, h, 0);
        let mut status: SERVICE_STATUS = std::mem::zeroed();
        if ControlService(h, SERVICE_CONTROL_STOP, &mut status) == 0 {
            let code = GetLastError();
            // ERROR_SERVICE_NOT_ACTIVE：服务没在跑
            if code != 1062 {
                return Err(format!("无法停止服务 {}：{}", name, format_error(code)));
            }
        }
        svc_wait_state(h, SERVICE_STOPPED, 30000)
    }
}

fn svc_restart(name: &str) -> Result<(), String> {
    svc_stop(name)?;
    svc_start(name)
}

// ---------------------------------------------------------------- 端口

fn port_in_use(port: i64) -> bool {
    if port <= 0 || port > 65535 {
        return false;
    }
    let addr = SocketAddr::from(([127, 0, 0, 1], port as u16));
    TcpStream::connect_timeout(&addr, Duration::from_millis(400)).is_ok()
}

fn free_port(ctx: &Ctx, start: i64) -> i64 {
    let instances = read_instances(ctx);
    for p in start..(start + 50) {
        if !port_in_use(p) {
            let used = instances.iter().any(|i| inst_i64(i, "Port") == p);
            if !used {
                return p;
            }
        }
    }
    start
}

// ---------------------------------------------------------------- 外部工具执行

struct ToolOut {
    code: i32,
    out: String,
    err: String,
}

fn decode_output(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => decode_ansi(bytes),
    }
}

/// 只有文件名（如 sc.exe / icacls.exe）时按 System32 与 PATH 查找，等价 PowerShell 的命令调用
fn resolve_exe(exe: &Path) -> PathBuf {
    let has_dir = exe.is_absolute()
        || exe
            .parent()
            .map(|p| !p.as_os_str().is_empty())
            .unwrap_or(false);
    if has_dir {
        return exe.to_path_buf();
    }
    let name = exe.to_string_lossy().into_owned();
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(w) = std::env::var("windir") {
        dirs.push(Path::new(&w).join("System32"));
    }
    if let Ok(path) = std::env::var("PATH") {
        for d in path.split(';') {
            let t = d.trim();
            if !t.is_empty() {
                dirs.push(PathBuf::from(t));
            }
        }
    }
    for d in &dirs {
        let p = d.join(&name);
        if p.is_file() {
            return p;
        }
    }
    exe.to_path_buf()
}

/// 对应 Invoke-GuiReadyPgTool：跑数据库自带 exe，返回 { Code; Out; Err }
/// timeout_ms == 0 表示不限时。
fn run_tool(
    exe: &Path,
    args: &[String],
    env: &[(&str, String)],
    stdin_file: Option<&Path>,
    timeout_ms: u64,
) -> ToolOut {
    let exe = resolve_exe(exe);
    let exe_str = exe.to_string_lossy().into_owned();
    if !exe.exists() {
        return ToolOut {
            code: -1,
            out: String::new(),
            err: format!("找不到 {}", exe_str),
        };
    }
    let mut cmd = Command::new(&exe);
    cmd.args(args)
        .stdin(if stdin_file.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW);
    if let Some(dir) = exe.parent() {
        cmd.current_dir(dir);
    }
    for (k, v) in env {
        cmd.env(k, v);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return ToolOut {
                code: -1,
                out: String::new(),
                err: e.to_string(),
            }
        }
    };

    let mut out_pipe = child.stdout.take();
    let mut err_pipe = child.stderr.take();
    let out_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(p) = out_pipe.as_mut() {
            let _ = p.read_to_end(&mut buf);
        }
        buf
    });
    let err_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(p) = err_pipe.as_mut() {
            let _ = p.read_to_end(&mut buf);
        }
        buf
    });

    if let Some(sf) = stdin_file {
        if let Some(mut stdin) = child.stdin.take() {
            let path = sf.to_path_buf();
            std::thread::spawn(move || {
                if let Ok(mut f) = fs::File::open(&path) {
                    let mut buf = [0u8; 64 * 1024];
                    loop {
                        match f.read(&mut buf) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                if stdin.write_all(&buf[..n]).is_err() {
                                    break;
                                }
                            }
                        }
                    }
                }
                drop(stdin);
            });
        }
    }

    let start = Instant::now();
    let mut code: Option<i32> = None;
    let mut timed_out = false;
    loop {
        match child.try_wait() {
            Ok(Some(st)) => {
                code = Some(st.code().unwrap_or(-1));
                break;
            }
            Ok(None) => {
                if timeout_ms > 0 && start.elapsed() >= Duration::from_millis(timeout_ms) {
                    let _ = child.kill();
                    let _ = child.wait();
                    timed_out = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => break,
        }
    }
    if timed_out {
        return ToolOut {
            code: -1,
            out: String::new(),
            err: "执行超时".to_string(),
        };
    }
    let out_bytes = out_thread.join().unwrap_or_default();
    let err_bytes = err_thread.join().unwrap_or_default();
    ToolOut {
        code: code.unwrap_or(-1),
        out: decode_output(&out_bytes),
        err: decode_output(&err_bytes),
    }
}

fn dir_non_empty(p: &Path) -> bool {
    match fs::read_dir(p) {
        Ok(mut rd) => rd.next().is_some(),
        Err(_) => false,
    }
}

// ---------------------------------------------------------------- 下载 / 解压

fn append_text(path: &Path, text: &str) -> std::io::Result<()> {
    let mut f = fs::OpenOptions::new().create(true).append(true).open(path)?;
    f.write_all(text.as_bytes())
}

fn system_curl_path() -> Option<PathBuf> {
    let windir = std::env::var("windir").unwrap_or_else(|_| "C:\\Windows".to_string());
    let p = Path::new(&windir).join("System32").join("curl.exe");
    if p.exists() {
        Some(p)
    } else {
        None
    }
}

fn save_db_file(ctx: &Ctx, url: &str, out_file: &Path) -> Result<(), String> {
    if let Some(dir) = out_file.parent() {
        if !dir.exists() {
            fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
    }
    if out_file.exists() {
        let _ = fs::remove_file(out_file);
    }
    write_log(ctx, &format!("下载 {}", url), "STEP");
    let started = Instant::now();
    let out_s = out_file.to_string_lossy().into_owned();

    match system_curl_path() {
        Some(curl) => {
            let r = run_tool(
                &curl,
                &[
                    "-L".into(),
                    "--ssl-no-revoke".into(),
                    "--fail".into(),
                    "--retry".into(),
                    "2".into(),
                    "--retry-delay".into(),
                    "3".into(),
                    "--connect-timeout".into(),
                    "20".into(),
                    "--max-time".into(),
                    "3600".into(),
                    "-sS".into(),
                    "-o".into(),
                    out_s.clone(),
                    url.to_string(),
                ],
                &[],
                None,
                3_700_000,
            );
            if r.code != 0 || !out_file.exists() {
                return Err(format!("下载失败（curl 退出码 {}）", r.code));
            }
        }
        None => {
            winhttp_download(url, out_file).map_err(|e| format!("下载失败：{}", e))?;
        }
    }

    let len = fs::metadata(out_file).map(|m| m.len()).unwrap_or(0);
    if len < 1024 * 1024 {
        return Err(format!(
            "下载到的文件只有 {:.1} MB，不像完整安装包",
            len as f64 / 1048576.0
        ));
    }
    write_log(
        ctx,
        &format!(
            "下载完成 {:.1} MB，用时 {:.1} 秒",
            len as f64 / 1048576.0,
            started.elapsed().as_secs_f64()
        ),
        "OK",
    );
    Ok(())
}

fn move_path(src: &Path, dst: &Path) -> Result<(), String> {
    if fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    let md = fs::symlink_metadata(src).map_err(|e| e.to_string())?;
    if md.is_dir() {
        fs::create_dir_all(dst).map_err(|e| e.to_string())?;
        for ent in fs::read_dir(src).map_err(|e| e.to_string())?.flatten() {
            move_path(&ent.path(), &dst.join(ent.file_name()))?;
        }
        fs::remove_dir(src).map_err(|e| e.to_string())?;
    } else {
        if let Some(p) = dst.parent() {
            fs::create_dir_all(p).map_err(|e| e.to_string())?;
        }
        fs::copy(src, dst).map_err(|e| e.to_string())?;
        fs::remove_file(src).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn expand_db_zip(zip_path: &Path, target_dir: &Path) -> Result<(), String> {
    let file = fs::File::open(zip_path).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    let stage = std::env::temp_dir().join(format!("scm-db-{}", random_hex8()));
    fs::create_dir_all(&stage).map_err(|e| e.to_string())?;
    let res = (|| -> Result<(), String> {
        archive.extract(&stage).map_err(|e| e.to_string())?;
        let mut top_dirs: Vec<PathBuf> = Vec::new();
        let mut top_files = 0usize;
        if let Ok(rd) = fs::read_dir(&stage) {
            for ent in rd.flatten() {
                if ent.path().is_dir() {
                    top_dirs.push(ent.path());
                } else {
                    top_files += 1;
                }
            }
        }
        // binaries zip 里只有一层 pgsql\ / mysql-x.y.z-winx64\
        let src = if top_dirs.len() == 1 && top_files == 0 {
            top_dirs[0].clone()
        } else {
            stage.clone()
        };
        if !target_dir.exists() {
            fs::create_dir_all(target_dir).map_err(|e| e.to_string())?;
        }
        for ent in fs::read_dir(&src).map_err(|e| e.to_string())?.flatten() {
            move_path(&ent.path(), &target_dir.join(ent.file_name()))?;
        }
        Ok(())
    })();
    let _ = fs::remove_dir_all(&stage);
    res
}

// ---------------------------------------------------------------- WinHTTP（无 curl.exe 的旧系统回退）

mod winhttp_ffi {
    use std::ffi::c_void;

    #[link(name = "winhttp")]
    extern "system" {
        pub fn WinHttpOpen(
            pszAgentW: *const u16,
            dwAccessType: u32,
            pszProxyW: *const u16,
            pszProxyBypassW: *const u16,
            dwFlags: u32,
        ) -> *mut c_void;
        pub fn WinHttpConnect(
            hSession: *mut c_void,
            pswzServerName: *const u16,
            nServerPort: u16,
            dwReserved: u32,
        ) -> *mut c_void;
        pub fn WinHttpOpenRequest(
            hConnect: *mut c_void,
            pwszVerb: *const u16,
            pwszObjectName: *const u16,
            pwszVersion: *const u16,
            pwszReferrer: *const u16,
            ppwszAcceptTypes: *const *const u16,
            dwFlags: u32,
        ) -> *mut c_void;
        pub fn WinHttpSetTimeouts(
            hInternet: *mut c_void,
            nResolveTimeout: i32,
            nConnectTimeout: i32,
            nSendTimeout: i32,
            nReceiveTimeout: i32,
        ) -> i32;
        pub fn WinHttpSendRequest(
            hRequest: *mut c_void,
            lpszHeaders: *const u16,
            dwHeadersLength: u32,
            lpOptional: *const c_void,
            dwOptionalLength: u32,
            dwTotalLength: u32,
            dwContext: usize,
        ) -> i32;
        pub fn WinHttpReceiveResponse(hRequest: *mut c_void, lpReserved: *mut c_void) -> i32;
        pub fn WinHttpQueryHeaders(
            hRequest: *mut c_void,
            dwInfoLevel: u32,
            pwszName: *const u16,
            lpBuffer: *mut c_void,
            lpdwBufferLength: *mut u32,
            lpdwIndex: *mut u32,
        ) -> i32;
        pub fn WinHttpReadData(
            hRequest: *mut c_void,
            lpBuffer: *mut c_void,
            dwNumberOfBytesToRead: u32,
            lpdwNumberOfBytesRead: *mut u32,
        ) -> i32;
        pub fn WinHttpCloseHandle(hInternet: *mut c_void) -> i32;
    }
}

struct WinHttpHandle(*mut c_void);

impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                winhttp_ffi::WinHttpCloseHandle(self.0);
            }
        }
    }
}

struct ParsedUrl {
    secure: bool,
    host: String,
    port: u16,
    path: String,
}

fn parse_url(url: &str) -> Result<ParsedUrl, String> {
    let u = url.trim();
    let (secure, rest) = if let Some(r) = u.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = u.strip_prefix("http://") {
        (false, r)
    } else if let Some(r) = u.strip_prefix("HTTPS://") {
        (true, r)
    } else if let Some(r) = u.strip_prefix("HTTP://") {
        (false, r)
    } else {
        return Err(format!("不支持的 URL：{}", url));
    };
    let (authority, path) = match rest.find(|c| c == '/' || c == '?' || c == '#') {
        Some(idx) => {
            let (a, p) = rest.split_at(idx);
            let p = if p.starts_with('?') {
                format!("/{}", p)
            } else if p.starts_with('#') {
                "/".to_string()
            } else {
                p.to_string()
            };
            (a, p)
        }
        None => (rest, "/".to_string()),
    };
    let authority = match authority.rfind('@') {
        Some(idx) => &authority[idx + 1..],
        None => authority,
    };
    if authority.is_empty() {
        return Err(format!("URL 缺少主机名：{}", url));
    }
    let (host, port) = if authority.starts_with('[') {
        match authority.find(']') {
            Some(idx) => {
                let h = &authority[1..idx];
                let p = if authority[idx + 1..].starts_with(':') {
                    authority[idx + 2..].parse::<u16>().ok()
                } else {
                    None
                };
                (h.to_string(), p)
            }
            None => return Err(format!("URL 格式不正确：{}", url)),
        }
    } else {
        match authority.rfind(':') {
            Some(idx) if authority[idx + 1..].chars().all(|c| c.is_ascii_digit()) => {
                let h = authority[..idx].to_string();
                let p = authority[idx + 1..].parse::<u16>().ok();
                (h, p)
            }
            _ => (authority.to_string(), None),
        }
    };
    let port = port.unwrap_or(if secure { 443 } else { 80 });
    Ok(ParsedUrl {
        secure,
        host,
        port,
        path,
    })
}

fn resolve_location(current: &str, loc: &str) -> String {
    let loc = loc.trim();
    if loc.starts_with("http://") || loc.starts_with("https://") {
        return loc.to_string();
    }
    let secure = current.to_ascii_lowercase().starts_with("https://");
    let scheme = if secure { "https" } else { "http" };
    let no_scheme = current.splitn(2, "://").nth(1).unwrap_or("");
    let authority = no_scheme.split('/').next().unwrap_or("");
    if let Some(rest) = loc.strip_prefix("//") {
        return format!("{}://{}", scheme, rest);
    }
    if loc.starts_with('/') {
        return format!("{}://{}{}", scheme, authority, loc);
    }
    let base_path = match no_scheme.find('/') {
        Some(idx) => &no_scheme[idx..],
        None => "/",
    };
    let dir = match base_path.rfind('/') {
        Some(idx) => &base_path[..=idx],
        None => "/",
    };
    format!("{}://{}{}{}", scheme, authority, dir, loc)
}

fn query_header_string(req: *mut c_void, level: u32) -> String {
    let mut len: u32 = 0;
    unsafe {
        winhttp_ffi::WinHttpQueryHeaders(
            req,
            level,
            std::ptr::null(),
            std::ptr::null_mut(),
            &mut len,
            std::ptr::null_mut(),
        );
    }
    if len == 0 {
        return String::new();
    }
    let mut buf = vec![0u16; (len as usize) / 2 + 2];
    let mut len2 = (buf.len() * 2) as u32;
    let ok = unsafe {
        winhttp_ffi::WinHttpQueryHeaders(
            req,
            level,
            std::ptr::null(),
            buf.as_mut_ptr() as *mut c_void,
            &mut len2,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return String::new();
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

fn query_status_code(req: *mut c_void) -> u32 {
    let mut status: u32 = 0;
    let mut len: u32 = std::mem::size_of::<u32>() as u32;
    let ok = unsafe {
        winhttp_ffi::WinHttpQueryHeaders(
            req,
            0x2000_0000 | 19, // WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER
            std::ptr::null(),
            &mut status as *mut u32 as *mut c_void,
            &mut len,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        0
    } else {
        status
    }
}

fn open_http_request(
    url: &str,
    verb: &str,
    receive_timeout_ms: i32,
) -> Result<(WinHttpHandle, WinHttpHandle, WinHttpHandle), String> {
    let parsed = parse_url(url)?;
    let agent = to_wide("SCM-Database/1.0");
    let session_raw = unsafe {
        winhttp_ffi::WinHttpOpen(agent.as_ptr(), 0, std::ptr::null(), std::ptr::null(), 0)
    };
    if session_raw.is_null() {
        return Err(format!("无法初始化 HTTP 会话：{}", last_error_message()));
    }
    let session = WinHttpHandle(session_raw);
    unsafe {
        winhttp_ffi::WinHttpSetTimeouts(session.0, 20000, 20000, 20000, receive_timeout_ms);
    }
    let host_w = to_wide(&parsed.host);
    let conn_raw = unsafe { winhttp_ffi::WinHttpConnect(session.0, host_w.as_ptr(), parsed.port, 0) };
    if conn_raw.is_null() {
        return Err(format!(
            "无法连接主机 {}：{}",
            parsed.host,
            last_error_message()
        ));
    }
    let conn = WinHttpHandle(conn_raw);
    let verb_w = to_wide(verb);
    let path_w = to_wide(&parsed.path);
    let flags = if parsed.secure { 0x0080_0000 } else { 0 };
    let req_raw = unsafe {
        winhttp_ffi::WinHttpOpenRequest(
            conn.0,
            verb_w.as_ptr(),
            path_w.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            flags,
        )
    };
    if req_raw.is_null() {
        return Err(format!("无法创建 HTTP 请求：{}", last_error_message()));
    }
    let req = WinHttpHandle(req_raw);
    let ok = unsafe {
        winhttp_ffi::WinHttpSendRequest(
            req.0,
            std::ptr::null(),
            0,
            std::ptr::null(),
            0,
            0,
            0,
        )
    };
    if ok == 0 {
        return Err(format!("发送 HTTP 请求失败：{}", last_error_message()));
    }
    let ok = unsafe { winhttp_ffi::WinHttpReceiveResponse(req.0, std::ptr::null_mut()) };
    if ok == 0 {
        return Err(format!("接收 HTTP 响应失败：{}", last_error_message()));
    }
    Ok((session, conn, req))
}

fn winhttp_download(url: &str, out_file: &Path) -> Result<(), String> {
    let mut current = url.to_string();
    for _ in 0..10 {
        let (session, conn, req) = open_http_request(&current, "GET", 600000)?;
        let status = query_status_code(req.0);
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let loc = query_header_string(req.0, 33); // WINHTTP_QUERY_LOCATION
            drop(req);
            drop(conn);
            drop(session);
            if loc.is_empty() {
                return Err(format!("HTTP {}", status));
            }
            current = resolve_location(&current, &loc);
            continue;
        }
        if !(200..300).contains(&status) {
            return Err(format!("HTTP {}", status));
        }
        if let Some(parent) = out_file.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut f = fs::File::create(out_file).map_err(|e| e.to_string())?;
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let mut read: u32 = 0;
            let ok = unsafe {
                winhttp_ffi::WinHttpReadData(
                    req.0,
                    buf.as_mut_ptr() as *mut c_void,
                    buf.len() as u32,
                    &mut read,
                )
            };
            if ok == 0 {
                return Err(format!("读取 HTTP 响应失败：{}", last_error_message()));
            }
            if read == 0 {
                break;
            }
            f.write_all(&buf[..read as usize]).map_err(|e| e.to_string())?;
        }
        let _ = f.flush();
        return Ok(());
    }
    Err("重定向次数过多".to_string())
}

// ---------------------------------------------------------------- 安装

fn install_mode(mode: &str, args: &Value, ctx: &Ctx) -> Result<Value, String> {
    let version = arg_over_str(args, "Version");
    if version.is_empty() {
        return Err("缺少参数：Version".to_string());
    }
    let mut engine = arg_over_str(args, "Engine");
    if engine.is_empty() {
        engine = "postgresql".to_string();
    }
    let dry = arg_over_bool(args, "DryRun");
    let r = if engine.eq_ignore_ascii_case("mysql") {
        install_mysql(ctx, &version, dry)?
    } else {
        install_postgres(ctx, &version, dry)?
    };
    action_envelope(mode, ctx, r)
}

fn install_postgres(ctx: &Ctx, version: &str, dry: bool) -> Result<Value, String> {
    let entry = pg_entry(version).ok_or_else(|| format!("清单里没有 PostgreSQL {}", version))?;
    let target = pg_version_dir(ctx, version);
    let bin = pg_bin(ctx, version);

    if bin.join("initdb.exe").exists() {
        write_log(
            ctx,
            &format!(
                "PostgreSQL {} 已经解压好了：{}",
                version,
                target.to_string_lossy()
            ),
            "WARN",
        );
        return Ok(json!({
            "Kind": "version",
            "Version": version,
            "Installed": true,
            "InstalledNow": false,
            "BinDir": bin.to_string_lossy(),
        }));
    }
    if dry {
        write_log(ctx, &format!("[试运行] 将下载 {}", entry.url), "DRY");
        write_log(
            ctx,
            &format!("[试运行] 解压到 {}", target.to_string_lossy()),
            "DRY",
        );
        return Ok(json!({
            "Kind": "version",
            "Version": version,
            "Installed": false,
            "DryRun": true,
        }));
    }

    let zip = std::env::temp_dir()
        .join("scm-database")
        .join(format!("postgresql-{}.zip", version));
    save_db_file(ctx, entry.url, &zip)?;
    write_log(
        ctx,
        &format!("解压到 {}（约 1-2 分钟）", target.to_string_lossy()),
        "STEP",
    );
    expand_db_zip(&zip, &target)?;
    let _ = fs::remove_file(&zip);

    let bin = pg_bin(ctx, version);
    if !bin.join("initdb.exe").exists() {
        return Err(format!(
            "解压后没找到 initdb.exe：{}",
            bin.to_string_lossy()
        ));
    }
    let v = run_tool(
        &bin.join("postgres.exe"),
        &["--version".to_string()],
        &[],
        None,
        20000,
    );
    if !v.out.is_empty() {
        write_log(ctx, &format!("版本探测：{}", v.out.trim()), "OK");
    }
    Ok(json!({
        "Kind": "version",
        "Version": version,
        "Installed": true,
        "InstalledNow": true,
        "BinDir": bin.to_string_lossy(),
    }))
}

fn install_mysql(ctx: &Ctx, version: &str, dry: bool) -> Result<Value, String> {
    let entry = mysql_entry(version).ok_or_else(|| format!("清单里没有 MySQL {}", version))?;
    let target = mysql_version_dir(ctx, version);
    let bin = mysql_bin(ctx, version);

    if bin.join("mysqld.exe").exists() {
        write_log(
            ctx,
            &format!(
                "MySQL {} 已经解压好了：{}",
                version,
                target.to_string_lossy()
            ),
            "WARN",
        );
        return Ok(json!({
            "Kind": "version",
            "Engine": "mysql",
            "Version": version,
            "Installed": true,
            "InstalledNow": false,
            "BinDir": bin.to_string_lossy(),
        }));
    }
    if dry {
        write_log(ctx, &format!("[试运行] 将下载 {}", entry.url), "DRY");
        write_log(
            ctx,
            &format!("[试运行] 解压到 {}", target.to_string_lossy()),
            "DRY",
        );
        return Ok(json!({
            "Kind": "version",
            "Engine": "mysql",
            "Version": version,
            "Installed": false,
            "DryRun": true,
        }));
    }

    let zip = std::env::temp_dir()
        .join("scm-database")
        .join(format!("mysql-{}.zip", version));
    save_db_file(ctx, entry.url, &zip)?;
    write_log(
        ctx,
        &format!("解压到 {}（约 1-2 分钟）", target.to_string_lossy()),
        "STEP",
    );
    expand_db_zip(&zip, &target)?;
    let _ = fs::remove_file(&zip);

    let bin = mysql_bin(ctx, version);
    if !bin.join("mysqld.exe").exists() {
        return Err(format!(
            "解压后没找到 mysqld.exe：{}",
            bin.to_string_lossy()
        ));
    }
    let v = run_tool(
        &bin.join("mysqld.exe"),
        &["--version".to_string()],
        &[],
        None,
        20000,
    );
    if !v.out.is_empty() {
        write_log(ctx, &format!("版本探测：{}", v.out.trim()), "OK");
    }
    // MySQL 的 Windows 包依赖 VC++ 2015-2022 x64 运行库，缺了 mysqld 起不来
    let windir = std::env::var("windir").unwrap_or_else(|_| "C:\\Windows".to_string());
    let vc = Path::new(&windir)
        .join("System32")
        .join("vcruntime140_1.dll");
    if !vc.exists() {
        write_log(
            ctx,
            "没检测到 VC++ 2015-2022 x64 运行库（vcruntime140_1.dll），mysqld 可能起不来；到「环境补全」页补一下。",
            "WARN",
        );
    }
    Ok(json!({
        "Kind": "version",
        "Engine": "mysql",
        "Version": version,
        "Installed": true,
        "InstalledNow": true,
        "BinDir": bin.to_string_lossy(),
    }))
}

// ---------------------------------------------------------------- 初始化实例

fn init_mode(mode: &str, args: &Value, ctx: &Ctx) -> Result<Value, String> {
    let version = arg_over_str(args, "Version");
    if version.is_empty() {
        return Err("缺少参数：Version".to_string());
    }
    let mut engine = arg_over_str(args, "Engine");
    if engine.is_empty() {
        engine = "postgresql".to_string();
    }
    let mut port = arg_over_i64(args, "Port");
    if port <= 0 {
        if engine.eq_ignore_ascii_case("mysql") {
            port = free_port(ctx, 3306);
        } else {
            port = free_port(ctx, 5432);
        }
    }
    let password = arg_over_str(args, "Password");
    let dry = arg_over_bool(args, "DryRun");
    if password.is_empty() && !dry {
        return Err("缺少参数：Password".to_string());
    }
    let r = if engine.eq_ignore_ascii_case("mysql") {
        init_mysql(ctx, &version, port, &password, dry)?
    } else {
        init_postgres(ctx, &version, port, &password, dry)?
    };
    action_envelope(mode, ctx, r)
}

fn init_postgres(
    ctx: &Ctx,
    version: &str,
    port: i64,
    password: &str,
    dry: bool,
) -> Result<Value, String> {
    if !pg_installed(ctx, version) {
        return Err(format!("PostgreSQL {} 还没解压，先安装版本", version));
    }
    if !dry && password.encode_utf16().count() < 6 {
        return Err("密码至少 6 位（PostgreSQL 默认要求，太短会初始化失败）".to_string());
    }
    if !(1024..=65535).contains(&port) {
        return Err("端口要在 1024-65535 之间".to_string());
    }
    if port_in_use(port) {
        return Err(format!("端口 {} 已被占用，换一个", port));
    }

    let data_dir = database_data_root(ctx).join(format!("{}-{}", version, port));
    let id = format!("pg-{}-{}", version, port);
    let service = format!("SCM-PostgreSQL-{}", port);
    let name = format!("PostgreSQL {} ({})", version, port);

    if data_dir.exists() && dir_non_empty(&data_dir) {
        return Err(format!(
            "数据目录已存在且非空：{}",
            data_dir.to_string_lossy()
        ));
    }

    let bin = pg_bin(ctx, version);
    if dry {
        write_log(
            ctx,
            &format!(
                "[试运行] initdb -D \"{}\" -U postgres --auth=scram-sha-256 --encoding=UTF8 --locale=C --pwfile=<临时文件>",
                data_dir.to_string_lossy()
            ),
            "DRY",
        );
        write_log(
            ctx,
            &format!(
                "[试运行] 追加 postgresql.conf：port={}、listen_addresses=localhost、开启 logging_collector",
                port
            ),
            "DRY",
        );
        write_log(
            ctx,
            &format!(
                "[试运行] 服务名 {}，账号 NT AUTHORITY\\NetworkService",
                service
            ),
            "DRY",
        );
        return Ok(json!({
            "Kind": "instance",
            "Id": id,
            "DryRun": true,
        }));
    }

    fs::create_dir_all(&data_dir).map_err(|e| format!("创建数据目录失败：{}", e))?;
    let pw_file = std::env::temp_dir().join(format!("scm-pg-{}.txt", random_hex8()));
    write_text_utf8_no_bom(&pw_file, password).map_err(|e| e.to_string())?;
    let init_res = (|| -> Result<(), String> {
        write_log(ctx, "正在 initdb（约 10-30 秒）…", "STEP");
        let args = vec![
            "-D".to_string(),
            data_dir.to_string_lossy().into_owned(),
            "-U".to_string(),
            "postgres".to_string(),
            "--auth=scram-sha-256".to_string(),
            "--encoding=UTF8".to_string(),
            "--locale=C".to_string(),
            format!("--pwfile={}", pw_file.to_string_lossy()),
        ];
        let r = run_tool(&bin.join("initdb.exe"), &args, &[], None, 600000);
        if r.code != 0 {
            let tail = tail_join(&r.err, &r.out, 4);
            return Err(format!("initdb 失败（退出码 {}）：{}", r.code, tail));
        }
        write_log(ctx, "initdb 完成", "OK");
        Ok(())
    })();
    let _ = fs::remove_file(&pw_file);
    init_res?;

    // 端口与日志：写进 postgresql.conf，服务和手工启动都用这套
    let conf = data_dir.join("postgresql.conf");
    let append = vec![
        String::new(),
        "# ---------------- SCM 追加 ----------------".to_string(),
        format!("port = {}", port),
        "listen_addresses = 'localhost'".to_string(),
        "logging_collector = on".to_string(),
        "log_directory = 'log'".to_string(),
        "log_filename = 'postgresql-%Y-%m-%d.log'".to_string(),
    ]
    .join("\r\n")
        + "\r\n";
    if let Err(e) = append_text(&conf, &append) {
        write_log(ctx, &format!("写 postgresql.conf 失败: {}", e), "WARN");
    }

    // 服务账号是 NetworkService，数据目录必须让它可写
    let icacls = Path::new("icacls.exe");
    let _ = run_tool(
        icacls,
        &[
            data_dir.to_string_lossy().into_owned(),
            "/grant".to_string(),
            "*S-1-5-20:(OI)(CI)F".to_string(),
            "/T".to_string(),
            "/C".to_string(),
            "/Q".to_string(),
        ],
        &[],
        None,
        120000,
    );

    let mut instances = read_instances(ctx);
    instances.push(json!({
        "Id": id,
        "Engine": "postgresql",
        "Name": name,
        "Version": version,
        "Port": port,
        "DataDir": data_dir.to_string_lossy(),
        "Service": service,
        "Account": "NT AUTHORITY\\NetworkService",
        "DbUser": "postgres",
        "Password": protect_secret(ctx, password),
        "CreatedAt": now_roundtrip(),
    }));
    save_instances(ctx, &instances)?;
    write_log(ctx, &format!("实例已登记：{}（{}）", name, id), "OK");

    Ok(json!({
        "Kind": "instance",
        "Id": id,
        "Version": version,
        "Port": port,
        "Service": service,
        "DataDir": data_dir.to_string_lossy(),
        "ServiceState": "NotInstalled",
    }))
}

fn init_mysql(
    ctx: &Ctx,
    version: &str,
    port: i64,
    password: &str,
    dry: bool,
) -> Result<Value, String> {
    if !mysql_installed(ctx, version) {
        return Err(format!("MySQL {} 还没解压，先安装版本", version));
    }
    if !dry && password.encode_utf16().count() < 6 {
        return Err("密码至少 6 位".to_string());
    }
    if !(1024..=65535).contains(&port) {
        return Err("端口要在 1024-65535 之间".to_string());
    }
    if port_in_use(port) {
        return Err(format!("端口 {} 已被占用，换一个", port));
    }

    let data_root = database_data_root(ctx);
    let data_dir = data_root.join(format!("{}-{}", version, port));
    let id = format!("my-{}-{}", version, port);
    let service = format!("SCM-MySQL-{}", port);
    let name = format!("MySQL {} ({})", version, port);
    let ini = data_root.join(format!("{}.ini", id));

    if data_dir.exists() && dir_non_empty(&data_dir) {
        return Err(format!(
            "数据目录已存在且非空：{}",
            data_dir.to_string_lossy()
        ));
    }

    let bin = mysql_bin(ctx, version);
    if dry {
        write_log(
            ctx,
            &format!(
                "[试运行] mysqld --defaults-file=\"{}\" --initialize-insecure（root 空密码建库）",
                ini.to_string_lossy()
            ),
            "DRY",
        );
        write_log(
            ctx,
            "[试运行] 临时启动 mysqld → 设置 root 密码 → mysqladmin shutdown",
            "DRY",
        );
        write_log(
            ctx,
            &format!("[试运行] 数据目录 {}", data_dir.to_string_lossy()),
            "DRY",
        );
        return Ok(json!({
            "Kind": "instance",
            "Engine": "mysql",
            "Id": id,
            "DryRun": true,
        }));
    }

    if !data_root.exists() {
        fs::create_dir_all(&data_root).map_err(|e| e.to_string())?;
    }
    // my.ini 放在数据目录旁边：--initialize 要求 datadir 是空的
    // 注意：MySQL 的选项文件会解析 \s \t \n 这类转义，Windows 路径必须写正斜杠
    let base_slash = mysql_version_dir(ctx, version)
        .to_string_lossy()
        .trim_end_matches('\\')
        .replace('\\', "/");
    let data_slash = data_dir
        .to_string_lossy()
        .trim_end_matches('\\')
        .replace('\\', "/");
    let err_slash = data_dir
        .join("mysql-error.log")
        .to_string_lossy()
        .replace('\\', "/");
    let ini_text = vec![
        "[mysqld]".to_string(),
        format!("basedir=\"{}\"", base_slash),
        format!("datadir=\"{}\"", data_slash),
        format!("port={}", port),
        "bind-address=127.0.0.1".to_string(),
        "character-set-server=utf8mb4".to_string(),
        "collation-server=utf8mb4_0900_ai_ci".to_string(),
        "default-storage-engine=INNODB".to_string(),
        format!("log-error=\"{}\"", err_slash),
        "mysqlx=0".to_string(),
        "[client]".to_string(),
        format!("port={}", port),
        "host=127.0.0.1".to_string(),
    ]
    .join("\r\n");
    write_text_utf8_no_bom(&ini, &ini_text).map_err(|e| e.to_string())?;

    let mysqld = bin.join("mysqld.exe");
    write_log(ctx, "正在初始化 MySQL 数据目录（约 20-60 秒）…", "STEP");
    let r = run_tool(
        &mysqld,
        &[
            format!("--defaults-file={}", ini.to_string_lossy()),
            "--initialize-insecure".to_string(),
        ],
        &[],
        None,
        600000,
    );
    if r.code != 0 || !data_dir.join("mysql").exists() {
        let tail = tail_join(&r.err, &r.out, 4);
        return Err(format!("MySQL 初始化失败（退出码 {}）：{}", r.code, tail));
    }
    write_log(ctx, "数据目录初始化完成", "OK");

    // 用临时进程（不是服务）把 root 密码设好：这一步不需要管理员
    let temp_res = (|| -> Result<(), String> {
        let mut cmd = Command::new(&mysqld);
        cmd.arg(format!("--defaults-file={}", ini.to_string_lossy()))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW);
        let mut child = cmd.spawn().map_err(|e| format!("临时启动 mysqld 失败：{}", e))?;
        write_log(ctx, "临时启动 mysqld 设置 root 密码…", "STEP");

        let inner = (|| -> Result<(), String> {
            let mut up = false;
            for _ in 0..90 {
                std::thread::sleep(Duration::from_millis(1000));
                if let Ok(Some(_)) = child.try_wait() {
                    break;
                }
                if port_in_use(port) {
                    up = true;
                    break;
                }
            }
            if !up {
                let err_log = data_dir.join("mysql-error.log");
                let mut tail = String::new();
                if err_log.exists() {
                    let bytes = fs::read(&err_log).unwrap_or_default();
                    let text = decode_ansi(&bytes);
                    let lines = content_lines(&text);
                    let start = lines.len().saturating_sub(6);
                    if !lines.is_empty() {
                        tail = lines[start..].join(" / ");
                    }
                }
                return Err(format!("mysqld 没有起来：{}", tail));
            }

            let escaped = password.replace('\'', "''");
            let sql = format!("ALTER USER 'root'@'localhost' IDENTIFIED BY '{}';", escaped);
            let mysql_exe = bin.join("mysql.exe");
            let q = run_tool(
                &mysql_exe,
                &[
                    format!("--defaults-file={}", ini.to_string_lossy()),
                    "-u".to_string(),
                    "root".to_string(),
                    "--protocol=TCP".to_string(),
                    "--connect-timeout=10".to_string(),
                    "-e".to_string(),
                    sql,
                ],
                &[],
                None,
                30000,
            );
            if q.code != 0 {
                let tail = head_join(&q.err, "", 2);
                return Err(format!("设置 root 密码失败：{}", tail));
            }
            write_log(ctx, "root 密码已设置", "OK");

            let mysqladmin = bin.join("mysqladmin.exe");
            let s = run_tool(
                &mysqladmin,
                &[
                    format!("--defaults-file={}", ini.to_string_lossy()),
                    "-u".to_string(),
                    "root".to_string(),
                    "--protocol=TCP".to_string(),
                    "shutdown".to_string(),
                ],
                &[("MYSQL_PWD", password.to_string())],
                None,
                60000,
            );
            if s.code != 0 {
                write_log(
                    ctx,
                    &format!("mysqladmin shutdown 返回 {}，稍后由服务接管", s.code),
                    "WARN",
                );
            }
            // 等它自己退出（最多 20 秒），超时由 finally 杀掉
            let deadline = Instant::now() + Duration::from_millis(20000);
            loop {
                match child.try_wait() {
                    Ok(Some(_)) | Err(_) => break,
                    Ok(None) => {
                        if Instant::now() >= deadline {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
            }
            Ok(())
        })();

        // finally: if ($proc -and -not $proc.HasExited) { $proc.Kill() }
        if let Ok(None) = child.try_wait() {
            let _ = child.kill();
            let _ = child.wait();
        }
        inner
    })();
    temp_res?;

    let mut instances = read_instances(ctx);
    instances.push(json!({
        "Id": id,
        "Engine": "mysql",
        "Name": name,
        "Version": version,
        "Port": port,
        "DataDir": data_dir.to_string_lossy(),
        "IniFile": ini.to_string_lossy(),
        "Service": service,
        "Account": "LocalSystem",
        "DbUser": "root",
        "Password": protect_secret(ctx, password),
        "CreatedAt": now_roundtrip(),
    }));
    save_instances(ctx, &instances)?;
    write_log(ctx, &format!("实例已登记：{}（{}）", name, id), "OK");

    Ok(json!({
        "Kind": "instance",
        "Engine": "mysql",
        "Id": id,
        "Version": version,
        "Port": port,
        "Service": service,
        "DataDir": data_dir.to_string_lossy(),
        "ServiceState": "NotInstalled",
    }))
}

// ---------------------------------------------------------------- 服务模式

fn service_mode(mode: &str, args: &Value, ctx: &Ctx) -> Result<Value, String> {
    let id = arg_over_str(args, "Id");
    if id.is_empty() {
        return Err("缺少参数：Id（实例编号）".to_string());
    }
    let mut act = arg_over_str(args, "Action");
    if act.is_empty() {
        act = "start".to_string();
    }
    let raw_act = act.clone();
    // 动作台传的是下拉序号（1 基），界面对外则用文本
    act = match act.as_str() {
        "1" => "start".to_string(),
        "2" => "register".to_string(),
        "3" => "start".to_string(),
        "4" => "stop".to_string(),
        "5" => "restart".to_string(),
        "6" => "unregister".to_string(),
        "7" => "unregister".to_string(),
        other => other.to_string(),
    };
    let mut remove_data = arg_over_bool(args, "RemoveData");
    if raw_act == "7" {
        remove_data = true;
    }
    let dry = arg_over_bool(args, "DryRun");

    let r = match act.to_lowercase().as_str() {
        "start" => register_db_service(ctx, &id, true, dry)?,
        "register" => register_db_service(ctx, &id, false, dry)?,
        "stop" => set_db_service_state(ctx, &id, "Stop")?,
        "restart" => set_db_service_state(ctx, &id, "Restart")?,
        "unregister" => unregister_db_service(ctx, &id, remove_data, dry)?,
        _ => return Err(format!("未知操作：{}", act)),
    };
    action_envelope(mode, ctx, r)
}

fn register_db_service(ctx: &Ctx, id: &str, start: bool, dry: bool) -> Result<Value, String> {
    let instances = read_instances(ctx);
    let inst = find_instance(&instances, id).ok_or_else(|| format!("找不到实例：{}", id))?;
    if inst_str(&inst, "Engine").eq_ignore_ascii_case("mysql") {
        register_mysql_service(ctx, &inst, id, start, dry)
    } else {
        register_pg_service(ctx, &inst, id, start, dry)
    }
}

fn register_pg_service(
    ctx: &Ctx,
    inst: &Value,
    id: &str,
    start: bool,
    dry: bool,
) -> Result<Value, String> {
    let data_dir = inst_str(inst, "DataDir");
    if !Path::new(&data_dir).join("PG_VERSION").exists() {
        return Err(format!("数据目录没初始化：{}", data_dir));
    }
    let version = inst_str(inst, "Version");
    let pg_ctl = pg_bin(ctx, &version).join("pg_ctl.exe");
    let svc = inst_str(inst, "Service");
    let existing = service_state(&svc);
    if let Some(st) = &existing {
        write_log(
            ctx,
            &format!("服务 {} 已存在（{}），不重复注册", svc, st),
            "WARN",
        );
    } else {
        if dry {
            write_log(
                ctx,
                &format!(
                    "[试运行] pg_ctl register -N {} -D \"{}\" -S auto -U \"NT AUTHORITY\\NetworkService\"",
                    svc, data_dir
                ),
                "DRY",
            );
            if start {
                write_log(ctx, &format!("[试运行] Start-Service {}", svc), "DRY");
            }
            return Ok(json!({
                "Kind": "service",
                "Id": id,
                "Service": svc,
                "Registered": false,
                "DryRun": true,
            }));
        }
        write_log(
            ctx,
            &format!("注册服务 {}（账号 NetworkService）", svc),
            "STEP",
        );
        let r = run_tool(
            &pg_ctl,
            &[
                "register".to_string(),
                "-N".to_string(),
                svc.clone(),
                "-D".to_string(),
                data_dir.clone(),
                "-S".to_string(),
                "auto".to_string(),
                "-U".to_string(),
                "NT AUTHORITY\\NetworkService".to_string(),
            ],
            &[],
            None,
            60000,
        );
        if r.code != 0 {
            let tail = tail_join(&r.err, &r.out, 3);
            return Err(format!("服务注册失败（需要管理员）：{}", tail));
        }
        write_log(ctx, &format!("服务已注册：{}", svc), "OK");
    }

    if start {
        if dry {
            return Ok(json!({
                "Kind": "service",
                "Id": id,
                "Service": svc,
                "Registered": true,
                "DryRun": true,
            }));
        }
        write_log(ctx, &format!("启动服务 {}", svc), "STEP");
        svc_start(&svc).map_err(|e| format!("服务启动失败：{}", e))?;
        let port = inst_i64(inst, "Port");
        let mut ok = false;
        for _ in 0..30 {
            std::thread::sleep(Duration::from_millis(500));
            if port_in_use(port) {
                ok = true;
                break;
            }
        }
        if ok {
            write_log(ctx, &format!("服务已启动，端口 {} 可连接", port), "OK");
        } else {
            write_log(
                ctx,
                &format!(
                    "服务已启动，但端口 {} 30 秒内没通，去看日志：{}\\log",
                    port, data_dir
                ),
                "WARN",
            );
        }
    }

    let state = service_state(&svc).unwrap_or_else(|| "Unknown".to_string());
    Ok(json!({
        "Kind": "service",
        "Id": id,
        "Service": svc,
        "Registered": true,
        "ServiceState": state,
        "DryRun": false,
    }))
}

fn register_mysql_service(
    ctx: &Ctx,
    inst: &Value,
    id: &str,
    start: bool,
    dry: bool,
) -> Result<Value, String> {
    let data_dir = inst_str(inst, "DataDir");
    if !Path::new(&data_dir).join("mysql").exists() {
        return Err(format!("数据目录没初始化：{}", data_dir));
    }
    let version = inst_str(inst, "Version");
    let mysqld = mysql_bin(ctx, &version).join("mysqld.exe");
    let svc = inst_str(inst, "Service");
    let mut ini = inst_str(inst, "IniFile");
    if ini.is_empty() {
        ini = database_data_root(ctx)
            .join(format!("{}.ini", id))
            .to_string_lossy()
            .into_owned();
    }

    let existing = service_state(&svc);
    if let Some(st) = &existing {
        write_log(
            ctx,
            &format!("服务 {} 已存在（{}），不重复注册", svc, st),
            "WARN",
        );
    } else {
        if dry {
            write_log(
                ctx,
                &format!(
                    "[试运行] mysqld --install {} --defaults-file=\"{}\"",
                    svc, ini
                ),
                "DRY",
            );
            if start {
                write_log(ctx, &format!("[试运行] Start-Service {}", svc), "DRY");
            }
            return Ok(json!({
                "Kind": "service",
                "Engine": "mysql",
                "Id": id,
                "Service": svc,
                "Registered": false,
                "DryRun": true,
            }));
        }
        write_log(ctx, &format!("注册 MySQL 服务 {}", svc), "STEP");
        let r = run_tool(
            &mysqld,
            &[
                "--install".to_string(),
                svc.clone(),
                format!("--defaults-file={}", ini),
            ],
            &[],
            None,
            120000,
        );
        if r.code != 0 {
            let tail = tail_join(&r.err, &r.out, 3);
            return Err(format!("服务注册失败（需要管理员）：{}", tail));
        }
        if service_state(&svc).is_none() {
            return Err(format!(
                "mysqld --install 返回 0，但服务 {} 不存在（可能没权限）",
                svc
            ));
        }
        write_log(ctx, &format!("服务已注册：{}", svc), "OK");
    }

    if start {
        if dry {
            return Ok(json!({
                "Kind": "service",
                "Engine": "mysql",
                "Id": id,
                "Service": svc,
                "Registered": true,
                "DryRun": true,
            }));
        }
        write_log(ctx, &format!("启动服务 {}", svc), "STEP");
        // 原 lib 这里没有 try/catch（非终止错误），失败也继续等端口
        let _ = svc_start(&svc);
        let port = inst_i64(inst, "Port");
        let mut ok = false;
        for _ in 0..60 {
            std::thread::sleep(Duration::from_millis(500));
            if port_in_use(port) {
                ok = true;
                break;
            }
        }
        if ok {
            write_log(ctx, &format!("服务已启动，端口 {} 可连接", port), "OK");
        } else {
            write_log(
                ctx,
                &format!(
                    "服务已启动，但端口 {} 30 秒内没通，去看 {}\\mysql-error.log",
                    port, data_dir
                ),
                "WARN",
            );
        }
    }

    let state = service_state(&svc).unwrap_or_else(|| "Unknown".to_string());
    Ok(json!({
        "Kind": "service",
        "Engine": "mysql",
        "Id": id,
        "Service": svc,
        "Registered": true,
        "ServiceState": state,
        "DryRun": false,
    }))
}

fn set_db_service_state(ctx: &Ctx, id: &str, action: &str) -> Result<Value, String> {
    let instances = read_instances(ctx);
    let inst = find_instance(&instances, id).ok_or_else(|| format!("找不到实例：{}", id))?;
    let svc = inst_str(&inst, "Service");
    if service_state(&svc).is_none() {
        return Err(format!("服务 {} 还没注册", svc));
    }

    if action == "Stop" {
        svc_stop(&svc)?;
        write_log(ctx, &format!("已停止服务 {}", svc), "OK");
    } else if action == "Restart" {
        svc_restart(&svc)?;
        write_log(ctx, &format!("已重启服务 {}", svc), "OK");
    } else {
        svc_start(&svc)?;
        write_log(ctx, &format!("已启动服务 {}", svc), "OK");
    }
    std::thread::sleep(Duration::from_millis(600));
    let state = service_state(&svc).unwrap_or_else(|| "Unknown".to_string());
    Ok(json!({
        "Kind": "service",
        "Id": id,
        "Service": svc,
        "ServiceState": state,
    }))
}

fn unregister_db_service(
    ctx: &Ctx,
    id: &str,
    remove_data: bool,
    dry: bool,
) -> Result<Value, String> {
    let instances = read_instances(ctx);
    let inst = find_instance(&instances, id).ok_or_else(|| format!("找不到实例：{}", id))?;
    let svc = inst_str(&inst, "Service");
    let is_mysql = inst_str(&inst, "Engine").eq_ignore_ascii_case("mysql");
    let data_dir = inst_str(&inst, "DataDir");
    let exists = service_state(&svc).is_some();

    if dry {
        if exists {
            write_log(ctx, &format!("[试运行] 停止并注销服务 {}", svc), "DRY");
        }
        if remove_data {
            write_log(ctx, &format!("[试运行] 删除数据目录 {}", data_dir), "DRY");
        }
        write_log(ctx, &format!("[试运行] 删除实例记录 {}", id), "DRY");
        return Ok(json!({
            "Kind": "service",
            "Id": id,
            "DryRun": true,
        }));
    }

    if exists {
        if service_state(&svc).as_deref() != Some("Stopped") {
            let _ = svc_stop(&svc);
        }
        let version = inst_str(&inst, "Version");
        let r = if is_mysql {
            let mysqld = mysql_bin(ctx, &version).join("mysqld.exe");
            run_tool(
                &mysqld,
                &["--remove".to_string(), svc.clone()],
                &[],
                None,
                60000,
            )
        } else {
            let pg_ctl = pg_bin(ctx, &version).join("pg_ctl.exe");
            run_tool(
                &pg_ctl,
                &["unregister".to_string(), "-N".to_string(), svc.clone()],
                &[],
                None,
                60000,
            )
        };
        if r.code != 0 {
            // 各自的卸载器失败时，统一退回 sc delete
            let _ = run_tool(
                Path::new("sc.exe"),
                &["delete".to_string(), svc.clone()],
                &[],
                None,
                60000,
            );
        }
        if service_state(&svc).is_some() {
            return Err(format!(
                "服务 {} 还在，可能没权限删除（需要管理员）",
                svc
            ));
        }
        write_log(ctx, &format!("服务已注销：{}", svc), "OK");
    }

    if remove_data && Path::new(&data_dir).exists() {
        fs::remove_dir_all(&data_dir).map_err(|e| format!("删除数据目录失败：{}", e))?;
        write_log(ctx, &format!("已删除数据目录 {}", data_dir), "OK");
    }
    // MySQL 的 my.ini 放在数据目录旁边，跟着一起删
    if remove_data && is_mysql {
        let ini = inst_str(&inst, "IniFile");
        if !ini.is_empty() && Path::new(&ini).exists() {
            let _ = fs::remove_file(&ini);
            write_log(ctx, &format!("已删除 {}", ini), "OK");
        }
    }

    let keep: Vec<Value> = instances
        .into_iter()
        .filter(|i| !inst_str(i, "Id").eq_ignore_ascii_case(id))
        .collect();
    save_instances(ctx, &keep)?;
    write_log(ctx, &format!("实例记录已删除 {}", id), "OK");
    Ok(json!({
        "Kind": "service",
        "Id": id,
        "Service": svc,
        "Removed": true,
    }))
}

// ---------------------------------------------------------------- 备份

fn backup_mode(mode: &str, args: &Value, ctx: &Ctx) -> Result<Value, String> {
    let id = arg_over_str(args, "Id");
    if id.is_empty() {
        return Err("缺少参数：Id（实例编号）".to_string());
    }
    let database = arg_over_str(args, "Database");
    let dry = arg_over_bool(args, "DryRun");
    let instances = read_instances(ctx);
    let inst = find_instance(&instances, &id).ok_or_else(|| format!("找不到实例：{}", id))?;
    let r = if inst_str(&inst, "Engine").eq_ignore_ascii_case("mysql") {
        let db = if database.is_empty() {
            "mysql".to_string()
        } else {
            database
        };
        backup_mysql(ctx, &inst, &id, &db, dry)?
    } else {
        let db = if database.is_empty() {
            "postgres".to_string()
        } else {
            database
        };
        backup_postgres(ctx, &inst, &id, &db, dry)?
    };
    action_envelope(mode, ctx, r)
}

fn backup_postgres(
    ctx: &Ctx,
    inst: &Value,
    id: &str,
    database: &str,
    dry: bool,
) -> Result<Value, String> {
    let port = inst_i64(inst, "Port");
    let running = service_state(&inst_str(inst, "Service")).as_deref() == Some("Running");
    if !running && !port_in_use(port) {
        return Err("服务没在运行，先启动再备份".to_string());
    }

    let dir = root_base(ctx).join("backup").join("postgresql");
    if !dir.exists() {
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    }
    let now = LocalDateTime::now();
    let iid = inst_str(inst, "Id");
    let file = dir.join(format!("{}-{}.dump", iid, format_stamp_compact(&now)));
    let file_s = file.to_string_lossy().into_owned();

    if dry {
        write_log(
            ctx,
            &format!(
                "[试运行] pg_dump -h 127.0.0.1 -p {} -U postgres -Fc -d {} -f \"{}\"",
                port, database, file_s
            ),
            "DRY",
        );
        return Ok(json!({
            "Kind": "backup",
            "Id": id,
            "File": file_s,
            "DryRun": true,
        }));
    }

    let pw = unprotect_secret(&inst_str(inst, "Password"));
    if pw.is_empty() {
        return Err("实例密码解不开（换过机器/账号？），无法自动备份".to_string());
    }
    let pg_dump = pg_bin(ctx, &inst_str(inst, "Version")).join("pg_dump.exe");
    write_log(
        ctx,
        &format!("备份 {} 的库 {} → {}", iid, database, file_s),
        "STEP",
    );
    let r = run_tool(
        &pg_dump,
        &[
            "-h".to_string(),
            "127.0.0.1".to_string(),
            "-p".to_string(),
            port.to_string(),
            "-U".to_string(),
            "postgres".to_string(),
            "-Fc".to_string(),
            "-d".to_string(),
            database.to_string(),
            "-f".to_string(),
            file_s.clone(),
        ],
        &[("PGPASSWORD", pw)],
        None,
        1800000,
    );
    if r.code != 0 {
        let tail = head_join(&r.err, "", 3);
        return Err(format!("pg_dump 失败（退出码 {}）：{}", r.code, tail));
    }
    let size = fs::metadata(&file).map(|m| m.len()).map_err(|e| e.to_string())?;
    write_log(ctx, &format!("备份完成 {:.1} MB", size as f64 / 1048576.0), "OK");
    Ok(json!({
        "Kind": "backup",
        "Id": id,
        "File": file_s,
        "SizeMB": ps_round(size as f64 / 1048576.0, 2),
    }))
}

fn backup_mysql(
    ctx: &Ctx,
    inst: &Value,
    id: &str,
    database: &str,
    dry: bool,
) -> Result<Value, String> {
    let port = inst_i64(inst, "Port");
    let running = service_state(&inst_str(inst, "Service")).as_deref() == Some("Running");
    if !running && !port_in_use(port) {
        return Err("服务没在运行，先启动再备份".to_string());
    }

    let dir = root_base(ctx).join("backup").join("mysql");
    if !dir.exists() {
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    }
    let now = LocalDateTime::now();
    let iid = inst_str(inst, "Id");
    let file = dir.join(format!("{}-{}.sql", iid, format_stamp_compact(&now)));
    let file_s = file.to_string_lossy().into_owned();

    if dry {
        write_log(
            ctx,
            &format!(
                "[试运行] mysqldump -u root -h 127.0.0.1 -P {} --single-transaction --routines --events --databases {} --result-file=\"{}\"",
                port, database, file_s
            ),
            "DRY",
        );
        return Ok(json!({
            "Kind": "backup",
            "Engine": "mysql",
            "Id": id,
            "File": file_s,
            "DryRun": true,
        }));
    }

    let pw = unprotect_secret(&inst_str(inst, "Password"));
    if pw.is_empty() {
        return Err("实例密码解不开（换过机器/账号？），无法自动备份".to_string());
    }
    let dump = mysql_bin(ctx, &inst_str(inst, "Version")).join("mysqldump.exe");
    let ini = database_data_root(ctx).join(format!("{}.ini", id));
    write_log(
        ctx,
        &format!("备份 {} 的库 {} → {}", iid, database, file_s),
        "STEP",
    );
    let r = run_tool(
        &dump,
        &[
            format!("--defaults-file={}", ini.to_string_lossy()),
            "-u".to_string(),
            "root".to_string(),
            "-h".to_string(),
            "127.0.0.1".to_string(),
            "--protocol=TCP".to_string(),
            "--single-transaction".to_string(),
            "--routines".to_string(),
            "--events".to_string(),
            "--databases".to_string(),
            database.to_string(),
            format!("--result-file={}", file_s),
        ],
        &[("MYSQL_PWD", pw)],
        None,
        1800000,
    );
    if r.code != 0 {
        let tail = head_join(&r.err, "", 3);
        return Err(format!("mysqldump 失败（退出码 {}）：{}", r.code, tail));
    }
    let size = fs::metadata(&file).map(|m| m.len()).map_err(|e| e.to_string())?;
    write_log(ctx, &format!("备份完成 {:.1} MB", size as f64 / 1048576.0), "OK");
    Ok(json!({
        "Kind": "backup",
        "Engine": "mysql",
        "Id": id,
        "File": file_s,
        "SizeMB": ps_round(size as f64 / 1048576.0, 2),
    }))
}

// ---------------------------------------------------------------- 建库 / 还原

fn valid_db_name(name: &str) -> bool {
    if name.trim().is_empty() {
        return false;
    }
    let t = name.trim();
    if t.encode_utf16().count() > 63 {
        return false;
    }
    let re = Regex::new(r"^[A-Za-z0-9_][A-Za-z0-9_\-]{0,62}$").unwrap();
    re.is_match(t)
}

fn createdb_mode(mode: &str, args: &Value, ctx: &Ctx) -> Result<Value, String> {
    let id = arg_over_str(args, "Id");
    if id.is_empty() {
        return Err("缺少参数：Id（实例编号）".to_string());
    }
    let database = arg_over_str(args, "Database");
    if database.is_empty() {
        return Err("缺少参数：Database（要新建的库名）".to_string());
    }
    let dry = arg_over_bool(args, "DryRun");
    let r = new_database(ctx, &id, &database, dry)?;
    action_envelope(mode, ctx, r)
}

fn new_database(ctx: &Ctx, id: &str, database: &str, dry: bool) -> Result<Value, String> {
    let instances = read_instances(ctx);
    let inst = find_instance(&instances, id).ok_or_else(|| format!("找不到实例：{}", id))?;
    let name = database.trim().to_string();
    if !valid_db_name(&name) {
        return Err(
            "库名只能用字母 / 数字 / 下划线 / 短横线，且以字母数字下划线开头（最长 63）".to_string(),
        );
    }
    let is_mysql = inst_str(&inst, "Engine").eq_ignore_ascii_case("mysql");
    let engine_str = inst_str(&inst, "Engine");
    let port = inst_i64(&inst, "Port");
    let running = service_state(&inst_str(&inst, "Service")).as_deref() == Some("Running");
    if !running && !port_in_use(port) {
        return Err("服务没在运行，先启动再建库".to_string());
    }

    let version = inst_str(&inst, "Version");
    let ini = database_data_root(ctx).join(format!("{}.ini", id));
    let (tool, display_args, tool_args): (PathBuf, String, Vec<String>) = if is_mysql {
        let sql = format!(
            "CREATE DATABASE IF NOT EXISTS `{}` CHARACTER SET utf8mb4 COLLATE utf8mb4_0900_ai_ci;",
            name
        );
        let tool = mysql_bin(ctx, &version).join("mysql.exe");
        let display = format!(
            "--defaults-file=\"{}\" -u root --protocol=TCP -e \"{}\"",
            ini.to_string_lossy(),
            sql
        );
        let args = vec![
            format!("--defaults-file={}", ini.to_string_lossy()),
            "-u".to_string(),
            "root".to_string(),
            "--protocol=TCP".to_string(),
            "-e".to_string(),
            sql,
        ];
        (tool, display, args)
    } else {
        let tool = pg_bin(ctx, &version).join("createdb.exe");
        let display = format!("-h 127.0.0.1 -p {} -U postgres \"{}\"", port, name);
        let args = vec![
            "-h".to_string(),
            "127.0.0.1".to_string(),
            "-p".to_string(),
            port.to_string(),
            "-U".to_string(),
            "postgres".to_string(),
            name.clone(),
        ];
        (tool, display, args)
    };

    if dry {
        let leaf = tool
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        write_log(ctx, &format!("[试运行] {} {}", leaf, display_args), "DRY");
        return Ok(json!({
            "Kind": "database",
            "Engine": engine_str,
            "Id": id,
            "Database": name,
            "DryRun": true,
        }));
    }

    let pw = unprotect_secret(&inst_str(&inst, "Password"));
    if pw.is_empty() {
        return Err("实例密码解不开（换过机器/账号？），无法自动建库".to_string());
    }
    let iid = inst_str(&inst, "Id");
    write_log(ctx, &format!("在 {} 上建库 {}", iid, name), "STEP");
    let env_name = if is_mysql { "MYSQL_PWD" } else { "PGPASSWORD" };
    let r = run_tool(&tool, &tool_args, &[(env_name, pw)], None, 120000);
    if r.code != 0 {
        let tail = head_join(&r.err, &r.out, 3);
        return Err(format!("建库失败（退出码 {}）：{}", r.code, tail));
    }
    write_log(ctx, &format!("库 {} 已就绪", name), "OK");
    Ok(json!({
        "Kind": "database",
        "Engine": engine_str,
        "Id": id,
        "Database": name,
        "Created": true,
    }))
}

fn restore_mode(mode: &str, args: &Value, ctx: &Ctx) -> Result<Value, String> {
    let id = arg_over_str(args, "Id");
    if id.is_empty() {
        return Err("缺少参数：Id（实例编号）".to_string());
    }
    let file = arg_over_str(args, "File");
    if file.is_empty() {
        return Err("缺少参数：File（备份文件）".to_string());
    }
    let database = arg_over_str(args, "Database");
    let dry = arg_over_bool(args, "DryRun");
    let r = restore_database(ctx, &id, &file, &database, dry)?;
    action_envelope(mode, ctx, r)
}

fn restore_database(
    ctx: &Ctx,
    id: &str,
    file: &str,
    database: &str,
    dry: bool,
) -> Result<Value, String> {
    let instances = read_instances(ctx);
    let inst = find_instance(&instances, id).ok_or_else(|| format!("找不到实例：{}", id))?;
    if file.is_empty() || !Path::new(file).exists() {
        return Err(format!("备份文件不存在：{}", file));
    }
    let is_mysql = inst_str(&inst, "Engine").eq_ignore_ascii_case("mysql");
    let mut target = database.trim().to_string();
    if !target.is_empty() && !valid_db_name(&target) {
        return Err(
            "库名只能用字母 / 数字 / 下划线 / 短横线，且以字母数字下划线开头（最长 63）".to_string(),
        );
    }
    let port = inst_i64(&inst, "Port");
    let running = service_state(&inst_str(&inst, "Service")).as_deref() == Some("Running");
    if !running && !port_in_use(port) {
        return Err("服务没在运行，先启动再还原".to_string());
    }
    let size = fs::metadata(file).map(|m| m.len()).map_err(|e| e.to_string())?;
    let size_mb = ps_round(size as f64 / 1048576.0, 2);
    let leaf = Path::new(file)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| file.to_string());
    let version = inst_str(&inst, "Version");
    let iid = inst_str(&inst, "Id");

    if is_mysql {
        let ini = database_data_root(ctx).join(format!("{}.ini", id));
        let mut display = format!(
            "--defaults-file=\"{}\" -u root --protocol=TCP",
            ini.to_string_lossy()
        );
        let mut tool_args = vec![
            format!("--defaults-file={}", ini.to_string_lossy()),
            "-u".to_string(),
            "root".to_string(),
            "--protocol=TCP".to_string(),
        ];
        if !target.is_empty() {
            display.push_str(&format!(" \"{}\"", target));
            tool_args.push(target.clone());
        }
        if dry {
            write_log(
                ctx,
                &format!(
                    "[试运行] mysql {} < \"{}\"（{} MB）",
                    display,
                    file,
                    fmt_ps_num(size_mb)
                ),
                "DRY",
            );
            return Ok(json!({
                "Kind": "restore",
                "Engine": "mysql",
                "Id": id,
                "File": file,
                "Database": target,
                "DryRun": true,
            }));
        }
        let pw = unprotect_secret(&inst_str(&inst, "Password"));
        if pw.is_empty() {
            return Err("实例密码解不开（换过机器/账号？），无法自动还原".to_string());
        }
        write_log(
            ctx,
            &format!(
                "还原 {} ← {}（{} MB）",
                iid,
                leaf,
                fmt_ps_num(size_mb)
            ),
            "STEP",
        );
        let tool = mysql_bin(ctx, &version).join("mysql.exe");
        let r = run_tool(
            &tool,
            &tool_args,
            &[("MYSQL_PWD", pw)],
            Some(Path::new(file)),
            3600000,
        );
        if r.code != 0 {
            let tail = head_join(&r.err, &r.out, 4);
            return Err(format!("还原失败（退出码 {}）：{}", r.code, tail));
        }
    } else {
        if target.is_empty() {
            target = "postgres".to_string();
        }
        let display = format!(
            "-h 127.0.0.1 -p {} -U postgres --clean --if-exists --no-owner -d \"{}\" \"{}\"",
            port, target, file
        );
        if dry {
            write_log(
                ctx,
                &format!(
                    "[试运行] pg_restore {}（{} MB）",
                    display,
                    fmt_ps_num(size_mb)
                ),
                "DRY",
            );
            return Ok(json!({
                "Kind": "restore",
                "Engine": "postgresql",
                "Id": id,
                "File": file,
                "Database": target,
                "DryRun": true,
            }));
        }
        let pw = unprotect_secret(&inst_str(&inst, "Password"));
        if pw.is_empty() {
            return Err("实例密码解不开（换过机器/账号？），无法自动还原".to_string());
        }
        write_log(
            ctx,
            &format!(
                "还原 {} → 库 {} ← {}（{} MB）",
                iid,
                target,
                leaf,
                fmt_ps_num(size_mb)
            ),
            "STEP",
        );
        let tool = pg_bin(ctx, &version).join("pg_restore.exe");
        let r = run_tool(
            &tool,
            &[
                "-h".to_string(),
                "127.0.0.1".to_string(),
                "-p".to_string(),
                port.to_string(),
                "-U".to_string(),
                "postgres".to_string(),
                "--clean".to_string(),
                "--if-exists".to_string(),
                "--no-owner".to_string(),
                "-d".to_string(),
                target.clone(),
                file.to_string(),
            ],
            &[("PGPASSWORD", pw)],
            None,
            3600000,
        );
        if r.code != 0 {
            let tail = head_join(&r.err, &r.out, 4);
            return Err(format!("还原失败（退出码 {}）：{}", r.code, tail));
        }
    }

    write_log(ctx, "还原完成", "OK");
    Ok(json!({
        "Kind": "restore",
        "Engine": if is_mysql { "mysql" } else { "postgresql" },
        "Id": id,
        "File": file,
        "Database": target,
        "Restored": true,
    }))
}

// ---------------------------------------------------------------- 状态

fn dir_size_bytes(p: &Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![p.to_path_buf()];
    while let Some(d) = stack.pop() {
        if let Ok(rd) = fs::read_dir(&d) {
            for ent in rd.flatten() {
                let path = ent.path();
                if let Ok(md) = fs::symlink_metadata(&path) {
                    if md.is_dir() {
                        stack.push(path);
                    } else if md.is_file() {
                        total = total.saturating_add(md.len());
                    }
                }
            }
        }
    }
    total
}

fn backup_info(ctx: &Ctx, inst: &Value, is_mysql: bool) -> (i64, String) {
    let engine_dir = if is_mysql { "mysql" } else { "postgresql" };
    let ext = if is_mysql { ".sql" } else { ".dump" };
    let id = inst_str(inst, "Id");
    let prefix = format!("{}-", id.to_lowercase());
    let suffix = ext.to_lowercase();
    let bdir = root_base(ctx).join("backup").join(engine_dir);
    if !bdir.exists() {
        return (0, String::new());
    }
    let mut files: Vec<(SystemTime, PathBuf)> = Vec::new();
    if let Ok(rd) = fs::read_dir(&bdir) {
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().into_owned();
            let lower = name.to_lowercase();
            if !(lower.starts_with(&prefix) && lower.ends_with(&suffix)) {
                continue;
            }
            let path = ent.path();
            if !path.is_file() {
                continue;
            }
            if let Ok(md) = fs::metadata(&path) {
                if let Ok(mtime) = md.modified() {
                    files.push((mtime, path));
                }
            }
        }
    }
    if files.is_empty() {
        return (0, String::new());
    }
    // Sort-Object LastWriteTime -Descending
    files.sort_by(|a, b| b.0.cmp(&a.0));
    let last = systemtime_to_local(files[0].0)
        .map(|t| format_minute(&t))
        .unwrap_or_default();
    (files.len() as i64, last)
}

fn database_status(ctx: &Ctx) -> (Value, Vec<Value>) {
    let mut items: Vec<Value> = Vec::new();
    let instances = read_instances(ctx);
    let db_root = database_root(ctx).to_string_lossy().into_owned();
    let data_root = database_data_root(ctx).to_string_lossy().into_owned();

    for e in PG_CATALOG {
        let installed = pg_installed(ctx, e.version);
        let mine = instances
            .iter()
            .filter(|i| {
                inst_str(i, "Engine").eq_ignore_ascii_case("postgresql")
                    && inst_str(i, "Version").eq_ignore_ascii_case(e.version)
            })
            .count() as i64;
        items.push(json!({
            "Kind": "version",
            "Engine": "postgresql",
            "Name": format!("PostgreSQL {}", e.version),
            "Version": e.version,
            "Major": e.major,
            "Size": e.size,
            "Url": e.url,
            "Note": e.note,
            "Installed": installed,
            "BinDir": if installed { pg_bin(ctx, e.version).to_string_lossy().into_owned() } else { String::new() },
            "DataRoot": join_display(&data_root, &format!("{}-<端口>", e.version)),
            "Instances": mine,
        }));
    }
    for e in MYSQL_CATALOG {
        let installed = mysql_installed(ctx, e.version);
        let mine = instances
            .iter()
            .filter(|i| {
                inst_str(i, "Engine").eq_ignore_ascii_case("mysql")
                    && inst_str(i, "Version").eq_ignore_ascii_case(e.version)
            })
            .count() as i64;
        items.push(json!({
            "Kind": "version",
            "Engine": "mysql",
            "Name": format!("MySQL {}", e.version),
            "Version": e.version,
            "Major": e.major,
            "Size": e.size,
            "Url": e.url,
            "Note": e.note,
            "Installed": installed,
            "BinDir": if installed { mysql_bin(ctx, e.version).to_string_lossy().into_owned() } else { String::new() },
            "DataRoot": join_display(&data_root, &format!("{}-<端口>", e.version)),
            "Instances": mine,
        }));
    }

    for i in &instances {
        let is_mysql = inst_str(i, "Engine").eq_ignore_ascii_case("mysql");
        let svc_name = inst_str(i, "Service");
        let svc_state = service_state(&svc_name);
        let mut state = "未注册".to_string();
        if let Some(s) = &svc_state {
            state = s.clone();
        }
        let marker = if is_mysql { "mysql" } else { "PG_VERSION" };
        let data_dir = inst_str(i, "DataDir");
        let data_ok = !data_dir.is_empty() && Path::new(&data_dir).join(marker).exists();
        let port = inst_i64(i, "Port");
        // 端口能连上就算在线：手工 pg_ctl start / mysqld 起来的实例也应该显示为可用
        let online = port_in_use(port);
        if svc_state.is_none() && online {
            state = "手工运行".to_string();
        }
        let mut size_mb = 0.0f64;
        if !data_dir.is_empty() && Path::new(&data_dir).exists() {
            let sum = dir_size_bytes(Path::new(&data_dir));
            if sum > 0 {
                size_mb = ps_round(sum as f64 / 1048576.0, 1);
            }
        }
        let (backups, last_backup) = backup_info(ctx, i, is_mysql);
        items.push(json!({
            "Kind": "instance",
            "Engine": if is_mysql { "mysql" } else { "postgresql" },
            "Id": inst_str(i, "Id"),
            "Name": inst_str(i, "Name"),
            "Version": inst_str(i, "Version"),
            "Port": port,
            "Service": svc_name,
            "ServiceState": state,
            "Online": online,
            "DataDir": data_dir,
            "DataOk": data_ok,
            "SizeMB": size_mb,
            "DbUser": inst_str(i, "DbUser"),
            "Backups": backups,
            "LastBackup": last_backup,
            "CreatedAt": inst_str(i, "CreatedAt"),
        }));
    }

    let free = free_port(ctx, 5432);
    let status = json!({
        "Root": db_root,
        "DataRoot": data_root,
        "IsAdmin": is_admin(),
        "FreePort": free,
        "Items": items.clone(),
    });
    (status, items)
}

fn list_mode(mode: &str, _args: &Value, ctx: &Ctx) -> Result<Value, String> {
    let (data, items) = database_status(ctx);
    Ok(ok_envelope(mode, data, items))
}
