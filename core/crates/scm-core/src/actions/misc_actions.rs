//! 动作分组：misc_actions
//!
//! 迁移 GuiReady.Actions.ps1 中以下动作（不依赖 PowerShell 后端）：
//! fod / dotnet / dll-patch / console-* / session-status / rdp-fix / reboot* /
//! autologon-* / login-shell / wac-* / file-* / log-export / backup-export/import /
//! cert-* / driver-* / startup-toggle / sysbackup-* / software-* / smb-* / ntfs-set / script-run

use std::collections::HashMap;
use std::ffi::c_void;
use std::fs;
use std::io::{Read, Write};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

use regex::Regex;
use serde_json::{json, Value};
use winreg::enums::*;
use winreg::RegKey;

use crate::actions::Logger;
use crate::ctx::{arg_bool, arg_i64, arg_str, Ctx};
use scm_sys::process::CREATE_NO_WINDOW;
use scm_sys::{decode_ansi, format_error, from_wide, is_admin, to_wide};

pub fn run(id: &str, p: &Value, ctx: &Ctx, log: &Logger) -> Option<Result<(), String>> {
    let res = match id {
        "fod" => action_fod(p, ctx, log),
        "dotnet" => action_dotnet(p, ctx, log),
        "dll-patch" => action_dll_patch(p, ctx, log),
        "console-status" => action_console_status(p, ctx, log),
        "console-install" => action_console_install(p, ctx, log),
        "console-open" => action_console_open(p, ctx, log),
        "console-restore" => action_console_restore(p, ctx, log),
        "console-ps7" => action_console_ps7(p, ctx, log),
        "session-status" => action_session_status(ctx, log),
        "rdp-fix" => action_rdp_fix(p, ctx, log),
        "reboot" => action_reboot(p, log),
        "reboot-cancel" => action_reboot_cancel(log),
        "autologon-status" => action_autologon_status(ctx, log),
        "autologon-enable" => action_autologon_enable(p, ctx, log),
        "autologon-disable" => action_autologon_disable(p, ctx, log),
        "login-shell" => action_login_shell(p, ctx, log),
        "wac-status" => action_wac_status(ctx, log),
        "wac-install" => action_wac_install(p, ctx, log),
        "wac-service" => action_wac_service(p, log),
        "wac-open" => action_wac_open(p, ctx, log),
        "file-mkdir" => action_file_mkdir(p, ctx, log),
        "file-rename" => action_file_rename(p, ctx, log),
        "file-delete" => action_file_delete(p, ctx, log),
        "file-save" => action_file_save(p, ctx, log),
        "file-copy" => action_file_copy(p, ctx, log),
        "file-move" => action_file_move(p, ctx, log),
        "file-compress" => action_file_compress(p, ctx, log),
        "file-expand" => action_file_expand(p, ctx, log),
        "log-export" => action_log_export(p, ctx, log),
        "backup-export" => action_backup_export(p, ctx, log),
        "backup-import" => action_backup_import(p, ctx, log),
        "cert-import" | "cert-export" | "cert-remove" | "driver-export" | "driver-import"
        | "startup-toggle" | "sysbackup-create" | "sysbackup-share" | "sysbackup-task" => {
            action_maint_wrapped(id, p, ctx, log)
        }
        "software-uninstall" | "software-export" | "smb-grant" | "smb-revoke" | "ntfs-set" => {
            action_software_wrapped(id, p, ctx, log)
        }
        "script-run" => action_script_run(p, ctx, log),
        _ => return None,
    };
    Some(res)
}

// ============================================================ 通用小工具

fn require_admin(log: &Logger) -> Result<(), String> {
    if is_admin() {
        Ok(())
    } else {
        let m = "当前不是管理员权限，该操作无法进行。请用“以管理员身份运行”重开。".to_string();
        log.error(&m);
        Err(m)
    }
}

fn stamp_compact() -> String {
    chrono::Local::now().format("%Y%m%d-%H%M%S").to_string()
}

fn stamp_dense() -> String {
    chrono::Local::now().format("%Y%m%d%H%M%S").to_string()
}

fn random_hex(n: usize) -> String {
    let mut out = String::with_capacity(n);
    let mut t = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(1);
    let pid = std::process::id() as u128;
    while out.len() < n {
        t = t.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let v = (t ^ (t >> 17) ^ (pid as u128) << 13) & 0xF;
        out.push(char::from_digit(v as u32, 16).unwrap_or('0'));
    }
    out
}

fn windir() -> String {
    std::env::var("SystemRoot")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "C:\\Windows".to_string())
}

fn program_files() -> String {
    std::env::var("ProgramFiles")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "C:\\Program Files".to_string())
}

fn computer_name() -> String {
    std::env::var("COMPUTERNAME")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| reg_str(HKEY_LOCAL_MACHINE, "SYSTEM\\CurrentControlSet\\Control\\ComputerName\\ActiveComputerName", "ComputerName").unwrap_or_default())
}

fn system32_tool(name: &str) -> String {
    let p = Path::new(&windir()).join("System32").join(name);
    if p.exists() {
        p.to_string_lossy().into_owned()
    } else {
        name.to_string()
    }
}

fn expand_env(input: &str) -> String {
    if !input.contains('%') {
        return input.to_string();
    }
    use windows_sys::Win32::System::Environment::ExpandEnvironmentStringsW;
    let w = to_wide(input);
    unsafe {
        let n = ExpandEnvironmentStringsW(w.as_ptr(), std::ptr::null_mut(), 0);
        if n == 0 {
            return input.to_string();
        }
        let mut buf = vec![0u16; n as usize + 1];
        let n2 = ExpandEnvironmentStringsW(w.as_ptr(), buf.as_mut_ptr(), buf.len() as u32);
        if n2 == 0 {
            return input.to_string();
        }
        from_wide(&buf)
    }
}

fn reg_key(root: winreg::HKEY, path: &str) -> Option<RegKey> {
    RegKey::predef(root).open_subkey(path).ok()
}

fn reg_exists(root: winreg::HKEY, path: &str) -> bool {
    reg_key(root, path).is_some()
}

fn raw_to_string(raw: &winreg::RegValue) -> String {
    match raw.vtype {
        REG_SZ | REG_EXPAND_SZ => {
            let words: Vec<u16> = raw
                .bytes
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            from_wide(&words)
        }
        REG_DWORD => {
            if raw.bytes.len() >= 4 {
                u32::from_le_bytes([raw.bytes[0], raw.bytes[1], raw.bytes[2], raw.bytes[3]]).to_string()
            } else {
                String::new()
            }
        }
        REG_QWORD => {
            if raw.bytes.len() >= 8 {
                let mut b = [0u8; 8];
                b.copy_from_slice(&raw.bytes[..8]);
                u64::from_le_bytes(b).to_string()
            } else {
                String::new()
            }
        }
        REG_MULTI_SZ => {
            let words: Vec<u16> = raw
                .bytes
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            let s = from_wide(&words);
            s.replace('\0', "\n")
        }
        _ => {
            if raw.bytes.len() >= 4 {
                u32::from_le_bytes([raw.bytes[0], raw.bytes[1], raw.bytes[2], raw.bytes[3]]).to_string()
            } else {
                String::new()
            }
        }
    }
}

fn reg_raw(root: winreg::HKEY, path: &str, name: &str) -> Option<winreg::RegValue> {
    let k = reg_key(root, path)?;
    k.get_raw_value(name).ok()
}

fn reg_str(root: winreg::HKEY, path: &str, name: &str) -> Option<String> {
    reg_raw(root, path, name).map(|v| raw_to_string(&v))
}

fn reg_u32(root: winreg::HKEY, path: &str, name: &str) -> Option<u32> {
    let raw = reg_raw(root, path, name)?;
    if raw.bytes.len() >= 4 {
        Some(u32::from_le_bytes([raw.bytes[0], raw.bytes[1], raw.bytes[2], raw.bytes[3]]))
    } else {
        raw_to_string(&raw).trim().parse::<u32>().ok()
    }
}

fn reg_set_str(root: winreg::HKEY, path: &str, name: &str, val: &str) -> Result<(), String> {
    let (k, _) = RegKey::predef(root)
        .create_subkey(path)
        .map_err(|e| e.to_string())?;
    k.set_value(name, &val).map_err(|e| e.to_string())
}

fn reg_set_u32(root: winreg::HKEY, path: &str, name: &str, val: u32) -> Result<(), String> {
    let (k, _) = RegKey::predef(root)
        .create_subkey(path)
        .map_err(|e| e.to_string())?;
    k.set_value(name, &val).map_err(|e| e.to_string())
}

fn reg_set_multi(root: winreg::HKEY, path: &str, name: &str, vals: &[String]) -> Result<(), String> {
    let (k, _) = RegKey::predef(root)
        .create_subkey(path)
        .map_err(|e| e.to_string())?;
    let v: Vec<String> = vals.to_vec();
    k.set_value(name, &v).map_err(|e| e.to_string())
}

fn reg_delete_value(root: winreg::HKEY, path: &str, name: &str) -> Result<(), String> {
    let k = RegKey::predef(root)
        .open_subkey_with_flags(path, KEY_READ | KEY_WRITE)
        .map_err(|e| e.to_string())?;
    k.delete_value(name).map_err(|e| e.to_string())
}

fn reg_value_names(root: winreg::HKEY, path: &str) -> Vec<String> {
    match reg_key(root, path) {
        Some(k) => k.enum_values().flatten().map(|(n, _)| n).collect(),
        None => Vec::new(),
    }
}

fn bool_yes(b: bool) -> &'static str {
    if b {
        "是"
    } else {
        "否"
    }
}

fn write_bytes(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }
    fs::write(path, bytes).map_err(|e| e.to_string())
}

fn write_text_utf8_bom(path: &Path, text: &str) -> Result<(), String> {
    let mut b = vec![0xEF, 0xBB, 0xBF];
    b.extend_from_slice(text.as_bytes());
    write_bytes(path, &b)
}

fn write_text_utf8(path: &Path, text: &str) -> Result<(), String> {
    write_bytes(path, text.as_bytes())
}

fn encode_ansi(s: &str) -> Vec<u8> {
    use windows_sys::Win32::Globalization::WideCharToMultiByte;
    let w: Vec<u16> = s.encode_utf16().collect();
    unsafe {
        let n = WideCharToMultiByte(
            0,
            0,
            w.as_ptr(),
            w.len() as i32,
            std::ptr::null_mut(),
            0,
            std::ptr::null(),
            std::ptr::null_mut(),
        );
        if n <= 0 {
            return s.as_bytes().to_vec();
        }
        let mut buf = vec![0u8; n as usize];
        let n2 = WideCharToMultiByte(
            0,
            0,
            w.as_ptr(),
            w.len() as i32,
            buf.as_mut_ptr(),
            n,
            std::ptr::null(),
            std::ptr::null_mut(),
        );
        buf.truncate(n2.max(0) as usize);
        buf
    }
}

fn encode_ascii_lossy(s: &str) -> Vec<u8> {
    s.chars().map(|c| if (c as u32) < 128 { c as u8 } else { b'?' }).collect()
}

fn save_json_report(ctx: &Ctx, name: &str, data: &Value) -> Option<String> {
    let stamp = stamp_compact();
    let path = ctx.reports_dir().join(format!("{}-{}.json", name, stamp));
    let txt = serde_json::to_string_pretty(data).unwrap_or_else(|_| "{}".to_string());
    match write_text_utf8_bom(&path, &txt) {
        Ok(()) => Some(path.to_string_lossy().into_owned()),
        Err(e) => {
            let _ = e;
            None
        }
    }
}

fn check_envelope(v: Value, log: &Logger) -> Result<Value, String> {
    if let Some(e) = v.get("Error").and_then(|x| x.as_str()) {
        if !e.is_empty() {
            log.error(e);
            return Err(e.to_string());
        }
    }
    Ok(v)
}

fn call_handle(
    f: fn(&str, &Value, &Ctx) -> Option<Value>,
    mode: &str,
    args: &Value,
    ctx: &Ctx,
    log: &Logger,
) -> Result<Value, String> {
    match f(mode, args, ctx) {
        Some(v) => check_envelope(v, log),
        None => Err(format!("未知模式：{}", mode)),
    }
}

fn probe_full(ctx: &Ctx) -> Value {
    crate::probe::handle("full", &json!({}), ctx).unwrap_or_else(|| json!({}))
}

// ============================================================ LSA / 自动登录基础

fn lsa_open_policy() -> Result<windows_sys::Win32::Security::Authentication::Identity::LSA_HANDLE, String> {
    use windows_sys::Win32::Security::Authentication::Identity::{
        LsaOpenPolicy, LSA_OBJECT_ATTRIBUTES,
    };
    let mut oa: LSA_OBJECT_ATTRIBUTES = unsafe { std::mem::zeroed() };
    oa.Length = std::mem::size_of::<LSA_OBJECT_ATTRIBUTES>() as u32;
    let mut handle = 0isize;
    let st = unsafe { LsaOpenPolicy(std::ptr::null(), &oa, 0x000F_0FFF, &mut handle) };
    if st != 0 {
        Err(format!("NTSTATUS=0x{:08X}", st as u32))
    } else {
        Ok(handle)
    }
}

fn lsa_store_secret(value: Option<&str>) -> Result<(), String> {
    use windows_sys::Win32::Security::Authentication::Identity::{
        LsaClose, LsaNtStatusToWinError, LsaStorePrivateData, LSA_UNICODE_STRING,
    };
    let policy = lsa_open_policy()?;
    let mut key_buf: Vec<u16> = "DefaultPassword".encode_utf16().collect();
    key_buf.push(0);
    let key = LSA_UNICODE_STRING {
        Length: ((key_buf.len() - 1) * 2) as u16,
        MaximumLength: (key_buf.len() * 2) as u16,
        Buffer: key_buf.as_mut_ptr(),
    };
    let mut val_buf: Vec<u16> = Vec::new();
    let mut val = LSA_UNICODE_STRING {
        Length: 0,
        MaximumLength: 0,
        Buffer: std::ptr::null_mut(),
    };
    let val_ptr: *const LSA_UNICODE_STRING = if let Some(s) = value {
        val_buf = s.encode_utf16().collect();
        val_buf.push(0);
        val.Length = ((val_buf.len() - 1) * 2) as u16;
        val.MaximumLength = (val_buf.len() * 2) as u16;
        val.Buffer = val_buf.as_mut_ptr();
        &val
    } else {
        std::ptr::null()
    };
    let st = unsafe { LsaStorePrivateData(policy, &key, val_ptr) };
    unsafe {
        LsaClose(policy);
    }
    if st == 0 {
        Ok(())
    } else {
        let win = unsafe { LsaNtStatusToWinError(st) };
        Err(format!("NTSTATUS=0x{:08X} Win32={}", st as u32, win))
    }
}

/// 查询本地账户：返回 (存在, 已启用, 密码永不过期)
fn query_local_user(name: &str) -> Option<(bool, bool, bool)> {
    #[repr(C)]
    struct UserInfo1 {
        name: *mut u16,
        password: *mut u16,
        password_age: u32,
        priv_: u32,
        home_dir: *mut u16,
        comment: *mut u16,
        flags: u32,
        script_path: *mut u16,
    }
    type NetUserGetInfoFn =
        unsafe extern "system" fn(*const u16, *const u16, u32, *mut *mut u8) -> u32;
    let module = &scm_sys::dynamic::NETAPI32;
    let f: Option<NetUserGetInfoFn> = unsafe { scm_sys::dynamic::sym_as(module, "NetUserGetInfo") };
    let f = f?;
    let w = to_wide(name);
    let mut buf: *mut u8 = std::ptr::null_mut();
    let st = unsafe { f(std::ptr::null(), w.as_ptr(), 1, &mut buf) };
    if st != 0 || buf.is_null() {
        return None;
    }
    let info = unsafe { &*(buf as *const UserInfo1) };
    let flags = info.flags;
    let disabled = (flags & 0x0002) != 0;
    let never_expire = (flags & 0x0001_0000) != 0;
    // 释放（NetApiBufferFree 动态取）
    type NetApiBufferFreeFn = unsafe extern "system" fn(*mut c_void) -> u32;
    if let Some(free) = unsafe { scm_sys::dynamic::sym_as::<NetApiBufferFreeFn>(module, "NetApiBufferFree") } {
        unsafe {
            free(buf as *mut c_void);
        }
    }
    Some((true, !disabled, never_expire))
}

// ============================================================ 1. FOD

#[repr(C)]
struct DismCapabilityInfo {
    name: *const u16,
    state: i32,
}

fn dism_state_name(state: i32) -> String {
    match state {
        0 => "NotPresent".to_string(),
        1 => "UninstallPending".to_string(),
        2 => "Staged".to_string(),
        3 => "Removed".to_string(),
        4 => "Installed".to_string(),
        5 => "InstallPending".to_string(),
        6 => "Superseded".to_string(),
        7 => "PartiallyInstalled".to_string(),
        other => other.to_string(),
    }
}

fn dism_hr_text(hr: i32) -> String {
    let u = hr as u32;
    format!("0x{:08X} {}", u, format_error(u & 0xFFFF))
}

fn dism_capability_state(cap: &str) -> Result<String, String> {
    use scm_sys::dynamic::{sym_as, DISMAPI};
    if DISMAPI.handle() == 0 {
        return Err("DISM API 不可用".to_string());
    }
    type InitFn = unsafe extern "system" fn(i32, *const u16, *const u16) -> i32;
    type OpenFn = unsafe extern "system" fn(*const u16, *const u16, *const u16, *mut u32) -> i32;
    type GetFn = unsafe extern "system" fn(u32, *const u16, *mut *mut DismCapabilityInfo, *mut u32) -> i32;
    type CloseFn = unsafe extern "system" fn(u32) -> i32;
    type ShutdownFn = unsafe extern "system" fn() -> i32;
    type DeleteFn = unsafe extern "system" fn(*mut c_void);
    let init: InitFn = unsafe { sym_as(&DISMAPI, "DismInitialize") }.ok_or("DISM API 缺少 DismInitialize")?;
    let open: OpenFn = unsafe { sym_as(&DISMAPI, "DismOpenSession") }.ok_or("DISM API 缺少 DismOpenSession")?;
    let get: GetFn = unsafe { sym_as(&DISMAPI, "DismGetCapabilityInfo") }.ok_or("DISM API 缺少 DismGetCapabilityInfo")?;
    let close: Option<CloseFn> = unsafe { sym_as(&DISMAPI, "DismCloseSession") };
    let shutdown: Option<ShutdownFn> = unsafe { sym_as(&DISMAPI, "DismShutdown") };
    let delete: Option<DeleteFn> = unsafe { sym_as(&DISMAPI, "DismDelete") };
    unsafe {
        let hr = init(0, std::ptr::null(), std::ptr::null());
        if hr < 0 {
            return Err(dism_hr_text(hr));
        }
        let online = to_wide("DISM_{53BFAE52-7480-4C8D-B9C4-0B0BBF0A1C4E}");
        let mut session: u32 = 0;
        let hr_open = open(online.as_ptr(), std::ptr::null(), std::ptr::null(), &mut session);
        if hr_open < 0 {
            if let Some(sd) = shutdown {
                sd();
            }
            return Err(dism_hr_text(hr_open));
        }
        let name_w = to_wide(cap);
        let mut ptr: *mut DismCapabilityInfo = std::ptr::null_mut();
        let mut count: u32 = 0;
        let hr_get = get(session, name_w.as_ptr(), &mut ptr, &mut count);
        let mut result = Ok("NotPresent".to_string());
        if hr_get < 0 {
            result = Err(dism_hr_text(hr_get));
        } else if !ptr.is_null() && count > 0 {
            let info = &*ptr;
            let mut len = 0usize;
            while *info.name.add(len) != 0 {
                len += 1;
            }
            let _n = String::from_utf16_lossy(std::slice::from_raw_parts(info.name, len));
            result = Ok(dism_state_name(info.state));
        }
        if !ptr.is_null() {
            if let Some(del) = delete {
                del(ptr as *mut c_void);
            }
        }
        if let Some(cl) = close {
            cl(session);
        }
        if let Some(sd) = shutdown {
            sd();
        }
        result
    }
}

fn dism_add_capability(cap: &str, source: Option<&str>) -> Result<(bool, String), String> {
    use scm_sys::dynamic::{sym_as, DISMAPI};
    if DISMAPI.handle() == 0 {
        return Err("DISM API 不可用".to_string());
    }
    type InitFn = unsafe extern "system" fn(i32, *const u16, *const u16) -> i32;
    type OpenFn = unsafe extern "system" fn(*const u16, *const u16, *const u16, *mut u32) -> i32;
    type AddFn = unsafe extern "system" fn(u32, *const u16, i32, *const *const u16, u32, *mut i32) -> i32;
    type CloseFn = unsafe extern "system" fn(u32) -> i32;
    type ShutdownFn = unsafe extern "system" fn() -> i32;
    let init: InitFn = unsafe { sym_as(&DISMAPI, "DismInitialize") }.ok_or("DISM API 缺少 DismInitialize")?;
    let open: OpenFn = unsafe { sym_as(&DISMAPI, "DismOpenSession") }.ok_or("DISM API 缺少 DismOpenSession")?;
    let add: AddFn = unsafe { sym_as(&DISMAPI, "DismAddCapability") }.ok_or("DISM API 缺少 DismAddCapability")?;
    let close: Option<CloseFn> = unsafe { sym_as(&DISMAPI, "DismCloseSession") };
    let shutdown: Option<ShutdownFn> = unsafe { sym_as(&DISMAPI, "DismShutdown") };
    unsafe {
        let hr = init(0, std::ptr::null(), std::ptr::null());
        if hr < 0 {
            return Err(dism_hr_text(hr));
        }
        let online = to_wide("DISM_{53BFAE52-7480-4C8D-B9C4-0B0BBF0A1C4E}");
        let mut session: u32 = 0;
        let hr_open = open(online.as_ptr(), std::ptr::null(), std::ptr::null(), &mut session);
        if hr_open < 0 {
            if let Some(sd) = shutdown {
                sd();
            }
            return Err(dism_hr_text(hr_open));
        }
        let name_w = to_wide(cap);
        let src_w = source.map(|s| to_wide(s));
        let mut restart: i32 = 0;
        let (limit, paths_ptr, count) = match &src_w {
            Some(w) => {
                let arr: [*const u16; 1] = [w.as_ptr()];
                (1, arr.as_ptr(), 1u32)
            }
            None => (0, std::ptr::null(), 0u32),
        };
        let hr_add = add(session, name_w.as_ptr(), limit, paths_ptr, count, &mut restart);
        if let Some(cl) = close {
            cl(session);
        }
        if let Some(sd) = shutdown {
            sd();
        }
        if hr_add < 0 {
            Err(dism_hr_text(hr_add))
        } else {
            Ok((restart != 0, format!("HRESULT=0x{:08X}", hr_add as u32)))
        }
    }
}

fn fod_error_hints(text: &str) -> Vec<String> {
    let map = [
        ("0x800f0954", "无法从 Windows Update 取包（通常是被组策略/WU 源限制）。改用离线介质：-Source 指向 FOD ISO 的 LanguagesAndOptionalFeatures 目录并加 -LimitAccess。"),
        ("0x800f081f", "找不到源文件。检查 -Source 路径是否正确、介质版本是否与本机一致。"),
        ("0x800f0906", "源文件无法下载。多半是网络或 WU 不可达，改用离线介质。"),
        ("0x800f0907", "策略禁止按需功能安装（“指定可选组件安装和组件修复的设置”）。需要先在组策略中放行或指向本地源。"),
        ("0x800f0831", "包与当前映像不匹配。你用的介质版本与本机 build 不一致，换匹配的介质。"),
        ("0x800f0922", "系统保留分区空间不足，或 .NET 组件安装失败。清理 WinSxS / 释放系统盘后重试。"),
        ("0x80240021", "Windows Update 下载超时（WU_E_TIME_OUT）。FOD 走 UUP 下载，体积大且对网络敏感。处置：直接重试（已下载部分会被复用）；或改用离线 Languages and Optional Features ISO 配 -Source 与 -LimitAccess。"),
        ("0x8024402c", "Windows Update 网络连接失败。检查代理/DNS，或改用离线介质。"),
        ("0x80072ee2", "连接 Windows Update 超时。改用离线介质。"),
        ("0x80072efe", "与 Windows Update 的连接被中断。改用离线介质。"),
    ];
    let low = text.to_ascii_lowercase();
    let mut out = Vec::new();
    for (code, hint) in map {
        if low.contains(&code.to_ascii_lowercase()) {
            out.push(hint.to_string());
        }
    }
    out
}

fn kv_build() -> u32 {
    reg_str(HKEY_LOCAL_MACHINE, "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion", "CurrentBuildNumber")
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(0)
}

// 动态加载 virtdisk.dll 挂载 ISO（Win7+ 都有）
fn mount_iso_letter(iso: &str) -> Result<(isize, String), String> {
    use scm_sys::dynamic::{sym_as, Module};
    #[repr(C)]
    struct Guid {
        d1: u32,
        d2: u16,
        d3: u16,
        d4: [u8; 8],
    }
    #[repr(C)]
    struct VirtualStorageType {
        device_id: u32,
        vendor_id: Guid,
    }
    #[repr(C)]
    struct OpenParams {
        version: u32,
        rw_depth: u32,
    }
    static VIRTDISK: Module = Module::new("virtdisk.dll");
    type OpenFn = unsafe extern "system" fn(
        *const VirtualStorageType,
        *const u16,
        u32,
        u32,
        *const OpenParams,
        *mut isize,
    ) -> u32;
    type AttachFn = unsafe extern "system" fn(isize, *const c_void, u32, u32, *const c_void, *const c_void) -> u32;
    type GetPathFn = unsafe extern "system" fn(isize, *mut u32, *mut u16) -> u32;
    type CloseFn = unsafe extern "system" fn(isize) -> u32;
    let open: OpenFn = unsafe { sym_as(&VIRTDISK, "OpenVirtualDisk") }.ok_or("virtdisk.dll 不可用")?;
    let attach: AttachFn = unsafe { sym_as(&VIRTDISK, "AttachVirtualDisk") }.ok_or("virtdisk.dll 缺少 AttachVirtualDisk")?;
    let get_path: GetPathFn = unsafe { sym_as(&VIRTDISK, "GetVirtualDiskPhysicalPath") }.ok_or("virtdisk.dll 缺少 GetVirtualDiskPhysicalPath")?;
    let close: CloseFn = unsafe { sym_as(&VIRTDISK, "CloseHandle") }.unwrap_or(CloseHandleRaw);
    // VIRTUAL_STORAGE_TYPE_VENDOR_MICROSOFT {ec984a6c-20f0-4121-9812-3e7140004483}
    let vendor = Guid {
        d1: 0xEC98_4A6C,
        d2: 0x20F0,
        d3: 0x4121,
        d4: [0x98, 0x12, 0x3E, 0x71, 0x40, 0x00, 0x44, 0x83],
    };
    let vst = VirtualStorageType {
        device_id: 1, // VIRTUAL_STORAGE_TYPE_DEVICE_ISO
        vendor_id: vendor,
    };
    let params = OpenParams { version: 1, rw_depth: 0 };
    let w = to_wide(iso);
    let mut handle: isize = 0;
    let err = unsafe {
        open(
            &vst,
            w.as_ptr(),
            0x0001_0000, // VIRTUAL_DISK_ACCESS_READ
            0x0000_0001, // OPEN_VIRTUAL_DISK_FLAG_READ_ONLY
            &params,
            &mut handle,
        )
    };
    if err != 0 || handle == 0 {
        return Err(format_error(err));
    }
    let err = unsafe { attach(handle, std::ptr::null(), 0x1 /* READ_ONLY */, 0, std::ptr::null(), std::ptr::null()) };
    if err != 0 {
        unsafe { close(handle) };
        return Err(format_error(err));
    }
    let mut size: u32 = 0;
    let mut path_buf = vec![0u16; 1024];
    let mut r = unsafe { get_path(handle, &mut size, path_buf.as_mut_ptr()) };
    if r == 0 {
        size = 1024;
        r = unsafe { get_path(handle, &mut size, path_buf.as_mut_ptr()) };
    }
    if r != 0 {
        let _ = r;
        // 仍然尝试按 QueryDosDevice 匹配（物理路径失败时返回空）
    }
    let phys = from_wide(&path_buf);
    // 找到盘符
    let mut letter = String::new();
    if !phys.is_empty() {
        for c in 'C'..='Z' {
            let dev = format!("{}:", c);
            let dev_w = to_wide(&dev);
            let mut buf = vec![0u16; 1024];
            let n = unsafe { QueryDosDeviceW(dev_w.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
            if n > 0 {
                let target = from_wide(&buf);
                if target.eq_ignore_ascii_case(&phys) {
                    letter = format!("{}:\\", c);
                    break;
                }
            }
        }
    }
    Ok((handle, letter))
}

extern "system" fn CloseHandleRaw(h: isize) -> u32 {
    unsafe {
        windows_sys::Win32::Foundation::CloseHandle(h as _);
    }
    1
}

#[link(name = "kernel32")]
extern "system" {
    fn QueryDosDeviceW(lpDeviceName: *const u16, lpTargetPath: *mut u16, ucchMax: u32) -> u32;
}

fn resolve_fod_source(source: &str, dry: bool, log: &Logger) -> (bool, String, String, Option<(isize, String)>) {
    if source.trim().is_empty() {
        return (false, String::new(), "未指定 -SourcePath，将尝试走 Windows Update".to_string(), None);
    }
    let p = Path::new(source);
    if !p.exists() {
        return (false, String::new(), format!("指定的 -SourcePath 不存在: {}", source), None);
    }
    let mut root = String::new();
    let mut mounted: Option<(isize, String)> = None;
    if p.is_dir() {
        root = source.to_string();
    } else {
        let ext = p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        if ext == "iso" || ext == "img" {
            log.step(&format!("挂载镜像: {}", source));
            if dry {
                // 预览不实际挂载
                root = String::new();
            } else {
                match mount_iso_letter(source) {
                    Ok((h, letter)) => {
                        mounted = Some((h, letter.clone()));
                        std::thread::sleep(Duration::from_secs(2));
                        if letter.is_empty() {
                            return (false, String::new(), "镜像已挂载但拿不到盘符".to_string(), mounted);
                        }
                        root = letter;
                    }
                    Err(e) => {
                        return (false, String::new(), format!("挂载失败: {}", e), None);
                    }
                }
            }
        } else {
            return (
                false,
                String::new(),
                format!("无法识别的 -SourcePath（需要目录、ISO 或 IMG）: {}", source),
                None,
            );
        }
    }
    let build = kv_build();
    let mut candidates: Vec<String> = Vec::new();
    if build >= 20348 {
        candidates.push(join_win(&root, "LanguagesAndOptionalFeatures"));
    }
    candidates.push(root.clone());
    candidates.push(join_win(&root, "sources\\sxs"));
    for c in candidates {
        if Path::new(&c).exists() {
            let note = if c.to_lowercase().ends_with("sources\\sxs") {
                format!(
                    "build {} 使用源目录: {}（注意：主安装 ISO 的 sources\\sxs 通常只含 IE/NetFx3 等包，不含 ServerCore.AppCompatibility 载荷；FOD 需要单独的 Languages and Optional Features ISO）",
                    build, c
                )
            } else {
                format!("build {} 使用源目录: {}", build, c)
            };
            return (true, c, note, mounted);
        }
    }
    (
        false,
        String::new(),
        format!("在 {} 下找不到可用的按需功能源目录", root),
        mounted,
    )
}

fn join_win(base: &str, rel: &str) -> String {
    let b = base.trim_end_matches(['\\', '/']);
    let r = rel.trim_start_matches(['\\', '/']);
    format!("{}\\{}", b, r)
}

fn action_fod(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    const FOD_NAME: &str = "ServerCore.AppCompatibility~~~~0.0.1.0";
    let dry = arg_bool(p, "DryRun", false);
    let mode = arg_i64(p, "Mode", 1);
    let source = arg_str(p, "Source", "");
    let source = source.trim().trim_matches('"').to_string();

    log.head("安装 App Compatibility FOD（微软官方路线）");
    require_admin(log)?;

    let stat = probe_full(ctx);
    let is_core = stat
        .get("Static")
        .and_then(|s| s.get("IsServerCore"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if !is_core {
        let m = "当前不是 Server Core。FOD 只能装在 Server Core 上，已中止。";
        log.error(m);
        return Err(m.to_string());
    }

    let state = match dism_capability_state(FOD_NAME) {
        Ok(s) => s,
        Err(e) => {
            log.warn(&format!("无法确认 FOD 状态，但继续尝试安装。原因: {}", e));
            format!("QueryFailed: {}", e)
        }
    };
    log.info(&format!("当前 FOD 状态: {}", state));
    if state == "Installed" {
        log.ok("App Compatibility FOD 已安装，无需重复操作。");
        let mmc = Path::new(&windir()).join("System32\\mmc.exe");
        log.info(&format!("mmc.exe 是否存在: {}", bool_yes(mmc.exists())));
        return Ok(());
    }

    let (src_ok, src_path, src_note, mounted) = if mode == 1 {
        (
            false,
            String::new(),
            "未指定 -SourcePath，将尝试走 Windows Update".to_string(),
            None,
        )
    } else {
        resolve_fod_source(&source, dry, log)
    };
    log.info(&src_note);

    let mut cmdline = format!("Add-WindowsCapability -Online -Name '{}'", FOD_NAME);
    if src_ok {
        cmdline.push_str(&format!(" -Source '{}' -LimitAccess", src_path));
    }

    if dry {
        log.dry("预览模式，未执行。将运行:");
        log.dry(&format!("  {}", cmdline));
        log.dry("说明：安装完成后需要重启服务器才能生效。");
        if mounted.is_some() {
            log.dry("提示：预览模式未挂载镜像，实际执行时会自动挂载");
        }
        return Ok(());
    }

    log.step(&format!("执行: {}", cmdline));
    let result = if let Some((handle, _)) = &mounted {
        // 保持挂载句柄有效
        let r = dism_add_capability(FOD_NAME, if src_ok { Some(&src_path) } else { None });
        // 卸载镜像
        if *handle != 0 {
            let _ = unsafe { windows_sys::Win32::Foundation::CloseHandle(*handle as _) };
        }
        r
    } else {
        dism_add_capability(FOD_NAME, if src_ok { Some(&src_path) } else { None })
    };

    let mut failed = false;
    let mut out = String::new();
    match result {
        Ok((restart, raw)) => {
            out = raw;
            log.ok("安装命令已返回。");
            for h in fod_error_hints(&out) {
                log.warn(&format!("处置建议: {}", h));
            }
            let new_state = dism_capability_state(FOD_NAME).unwrap_or_else(|e| format!("QueryFailed: {}", e));
            log.info(&format!("安装后 FOD 状态: {}", new_state));
            let mmc = Path::new(&windir()).join("System32\\mmc.exe");
            let expl = Path::new(&windir()).join("explorer.exe");
            log.info(&format!("mmc.exe      存在: {}", bool_yes(mmc.exists())));
            log.info(&format!("explorer.exe 存在: {}", bool_yes(expl.exists())));
            if restart || new_state == "Installed" {
                log.warn("需要重启服务器才能让 FOD 生效。重启后请重新跑一次环境探测。");
            }
            return Ok(());
        }
        Err(e) => {
            failed = true;
            out = e.clone();
            log.error(&format!("安装失败: {}", e));
        }
    }
    let _ = failed;
    if !out.is_empty() {
        let compact: Vec<&str> = out.split_whitespace().collect();
        log.info(&format!("原始输出: {}", compact.join(" ")));
    }
    for h in fod_error_hints(&out) {
        log.warn(&format!("处置建议: {}", h));
    }
    Err("FOD 安装失败。".to_string())
}

// ============================================================ 2. dotnet

const DOTNET_ROOT: &str = "C:\\Program Files\\dotnet";

fn dotnet_sections() -> HashMap<&'static str, &'static str> {
    let mut m = HashMap::new();
    m.insert("Microsoft.NETCore.App", "runtime");
    m.insert("Microsoft.AspNetCore.App", "aspnetcore-runtime");
    m.insert("Microsoft.WindowsDesktop.App", "windowsdesktop");
    m
}

struct DotNetStatus {
    root: String,
    root_exists: bool,
    dotnet_exe: bool,
    frameworks: Vec<(String, String, i64)>,
}

fn dotnet_status() -> DotNetStatus {
    let root = DOTNET_ROOT.to_string();
    let rp = Path::new(&root);
    let shared = rp.join("shared");
    let mut frameworks = Vec::new();
    if shared.exists() {
        if let Ok(rd) = fs::read_dir(&shared) {
            let mut fw_dirs: Vec<(String, PathBuf)> = rd
                .flatten()
                .filter(|e| e.path().is_dir())
                .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
                .collect();
            fw_dirs.sort_by(|a, b| a.0.cmp(&b.0));
            for (fw, fp) in fw_dirs {
                let mut versions: Vec<String> = Vec::new();
                if let Ok(rd2) = fs::read_dir(&fp) {
                    for e in rd2.flatten() {
                        if e.path().is_dir() {
                            versions.push(e.file_name().to_string_lossy().into_owned());
                        }
                    }
                }
                versions.sort();
                for ver in versions {
                    let major = ver.split('.').next().unwrap_or("").parse::<i64>().unwrap_or(0);
                    frameworks.push((fw.clone(), ver, major));
                }
            }
        }
    }
    DotNetStatus {
        root_exists: rp.exists(),
        dotnet_exe: rp.join("dotnet.exe").exists(),
        frameworks,
        root,
    }
}

fn dotnet_required_runtime(exe_path: &str) -> Result<(Vec<(String, String, i64, String)>, String), String> {
    let p = Path::new(exe_path);
    if !p.is_file() {
        return Ok((Vec::new(), "文件不存在".to_string()));
    }
    let scan = 64u64 * 1024 * 1024;
    let mut f = fs::File::open(p).map_err(|e| format!("读取失败: {}", e))?;
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let take = std::cmp::min(scan, len);
    let mut buf = vec![0u8; take as usize];
    let n = f.read(&mut buf).unwrap_or(0);
    buf.truncate(n);
    if len > scan {
        use std::io::{Seek, SeekFrom};
        let _ = f.seek(SeekFrom::Start(len - scan));
        let mut tail = vec![0u8; scan as usize];
        let n2 = f.read(&mut tail).unwrap_or(0);
        tail.truncate(n2);
        buf.extend_from_slice(&tail);
    }
    let re = Regex::new(r#""name"\s*:\s*"([^"]+)"\s*,\s*"version"\s*:\s*"([^"]+)""#).unwrap();
    let sections = dotnet_sections();
    let mut seen: Vec<String> = Vec::new();
    let mut out = Vec::new();
    // ISO-8859-1 视角逐字节转字符（与 PS GetEncoding(28591) 一致，避免截断 UTF-8 失败）
    let text: String = buf.iter().map(|&b| b as char).collect();
    for cap in re.captures_iter(&text) {
        let nm = cap[1].to_string();
        let ver = cap[2].to_string();
        let sec = match sections.get(nm.as_str()) {
            Some(s) => s.to_string(),
            None => continue,
        };
        if seen.iter().any(|x| x == &nm) {
            continue;
        }
        seen.push(nm.clone());
        let major = ver.split('.').next().unwrap_or("").parse::<i64>().unwrap_or(0);
        out.push((nm, ver, major, sec));
    }
    let note = if !out.is_empty() {
        format!("从 exe 内嵌的 runtimeconfig 里识别到 {} 个框架需求", out.len())
    } else {
        "未能从 exe 里识别 .NET 框架需求（可能不是 .NET 程序、是自包含发布、或 runtimeconfig 被压缩）。若确认是 .NET 程序，请手动指定版本。".to_string()
    };
    Ok((out, note))
}

fn curl_exe() -> String {
    system32_tool("curl.exe")
}

fn http_get_text(url: &str, timeout_sec: u32) -> Result<String, String> {
    let t = timeout_sec.to_string();
    let out = scm_sys::process::run(
        &curl_exe(),
        &["-sL", "--ssl-no-revoke", "--max-time", &t, url],
        None,
        (timeout_sec as u64 + 10) * 1000,
    );
    if out.timed_out {
        return Err("请求超时".to_string());
    }
    if out.code != Some(0) {
        let msg = out.combined();
        return Err(if msg.trim().is_empty() {
            format!("curl 退出码 {:?}", out.code)
        } else {
            msg.trim().to_string()
        });
    }
    Ok(out.stdout)
}

fn rewrite_download_url(url: &str) -> String {
    let tuna = std::env::var("SCM_MIRROR_TUNA")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.trim_end_matches('/').to_string())
        .unwrap_or_else(|| "https://mirrors.tuna.tsinghua.edu.cn".to_string());
    let gh = std::env::var("SCM_MIRROR_GITHUB").unwrap_or_default();
    let dn = std::env::var("SCM_MIRROR_DOTNET").unwrap_or_default();
    if let Some(rest) = url.strip_prefix("https://github.com/PowerShell/PowerShell/releases/download/") {
        return format!("{}/github-release/PowerShell/PowerShell/{}", tuna, rest);
    }
    if !gh.trim().is_empty() && url.starts_with("https://github.com/") {
        return url.replacen("https://github.com", gh.trim_end_matches('/'), 1);
    }
    if !dn.trim().is_empty() && url.starts_with("https://builds.dotnet.microsoft.com/dotnet") {
        return url.replacen(
            "https://builds.dotnet.microsoft.com/dotnet",
            dn.trim_end_matches('/'),
            1,
        );
    }
    url.to_string()
}

fn curl_download(url: &str, out_path: &Path, timeout_sec: u64) -> Result<(), String> {
    if let Some(parent) = out_path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let out_s = out_path.to_string_lossy().into_owned();
    let t = timeout_sec.to_string();
    let r = scm_sys::process::run(
        &curl_exe(),
        &[
            "-L", "--ssl-no-revoke", "--retry", "3", "--retry-delay", "3", "-s", "-S", "-o", &out_s,
            "--max-time", &t, url,
        ],
        None,
        (timeout_sec + 30) * 1000,
    );
    if r.timed_out {
        return Err("下载超时".to_string());
    }
    if r.code != Some(0) {
        return Err(r.combined().trim().to_string());
    }
    let md = fs::metadata(out_path).map_err(|e| e.to_string())?;
    if md.len() == 0 {
        return Err("下载到的文件是空的".to_string());
    }
    Ok(())
}

struct DotNetReleaseInfo {
    ok: bool,
    version: String,
    url: String,
    file_name: String,
    note: String,
}

fn dotnet_release_info(major_minor: &str, section: &str) -> DotNetReleaseInfo {
    let url = format!(
        "https://builds.dotnet.microsoft.com/dotnet/release-metadata/{}/releases.json",
        major_minor
    );
    let mut out = DotNetReleaseInfo {
        ok: false,
        version: String::new(),
        url: String::new(),
        file_name: String::new(),
        note: String::new(),
    };
    let meta = match http_get_text(&url, 60).and_then(|t| {
        serde_json::from_str::<Value>(&t).map_err(|e| format!("元数据解析失败: {}", e))
    }) {
        Ok(v) => v,
        Err(e) => {
            out.note = format!("获取发布元数据失败: {}", e);
            return out;
        }
    };
    let releases = meta.get("releases").and_then(|v| v.as_array());
    let rel = match releases.and_then(|a| a.first()) {
        Some(r) => r,
        None => {
            out.note = format!("元数据里没有 {} 的发布记录", major_minor);
            return out;
        }
    };
    out.version = rel
        .get("release-version")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let node = match rel.get(section) {
        Some(n) => n,
        None => {
            let keys: Vec<String> = rel
                .as_object()
                .map(|o| o.keys().cloned().collect())
                .unwrap_or_default();
            out.note = format!("元数据里没有 \"{}\" 段。可用段: {}", section, keys.join(", "));
            return out;
        }
    };
    let files: Vec<&Value> = node
        .get("files")
        .and_then(|f| f.as_array())
        .map(|a| {
            a.iter()
                .filter(|f| {
                    let rid = f.get("rid").and_then(|v| v.as_str()).unwrap_or("");
                    let name = f.get("name").and_then(|v| v.as_str()).unwrap_or("");
                    rid == "win-x64"
                        && name.to_lowercase().ends_with(".zip")
                        && !name.to_lowercase().contains("apphost")
                })
                .collect()
        })
        .unwrap_or_default();
    if files.is_empty() {
        out.note = format!("{} 段里没有 win-x64 的 zip 包", section);
        return out;
    }
    let prefix = format!("{}-runtime-", section.trim_end_matches("-runtime"));
    let pick = files
        .iter()
        .find(|f| {
            f.get("name")
                .and_then(|v| v.as_str())
                .map(|n| n.to_lowercase().starts_with(&prefix.to_lowercase()))
                .unwrap_or(false)
        })
        .copied()
        .unwrap_or(files[0]);
    out.ok = true;
    out.url = pick.get("url").and_then(|v| v.as_str()).unwrap_or("").to_string();
    out.file_name = pick.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
    out.note = format!(
        "{} 最新补丁版本 {}，包名 {}",
        major_minor, out.version, out.file_name
    );
    out
}

fn expand_zip_overwrite(zip_path: &Path, target: &Path) -> Result<usize, String> {
    let file = fs::File::open(zip_path).map_err(|e| format!("打开压缩包失败：{}", e))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("解包失败: {}", e))?;
    fs::create_dir_all(target).map_err(|e| e.to_string())?;
    let root = target.to_path_buf();
    let mut count = 0usize;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let name = entry.name().replace('\\', "/");
        if name.ends_with('/') {
            let dir = root.join(name.trim_end_matches('/'));
            fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            continue;
        }
        if name.is_empty() {
            continue;
        }
        let rel = name.replace('/', "\\");
        let dest = root.join(&rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut data = Vec::new();
        entry.read_to_end(&mut data).map_err(|e| e.to_string())?;
        fs::write(&dest, &data).map_err(|e| e.to_string())?;
        count += 1;
    }
    Ok(count)
}

fn action_dotnet(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let exe_path = arg_str(p, "Path", "");
    let dry = arg_bool(p, "DryRun", false);
    log.head("按程序需求补齐 .NET 运行时");
    log.info(&format!("目标程序: {}", exe_path));
    let (required, note) = dotnet_required_runtime(&exe_path)?;
    log.info(&format!("识别结果: {}", note));
    let st = dotnet_status();
    log.info(&format!("dotnet 根目录: {}（存在={}）", st.root, bool_yes(st.root_exists)));
    if !st.frameworks.is_empty() {
        let mut sorted = st.frameworks.clone();
        sorted.sort_by(|a, b| (a.0.as_str(), a.1.as_str()).cmp(&(b.0.as_str(), b.1.as_str())));
        for (name, ver, _) in &sorted {
            log.info(&format!("  已装 {} {}", name, ver));
        }
    } else {
        log.warn("  当前没有检测到任何已装的 .NET 运行时");
    }
    if required.is_empty() {
        log.warn("无法自动识别需要的版本。请用 -Framework / -MajorMinor 手动指定，例如:");
        log.warn("  Install-GuiReadyDotNetRuntime -Framework Microsoft.AspNetCore.App -MajorMinor 10.0");
        return Ok(());
    }
    struct Todo {
        name: String,
        major: i64,
        section: String,
    }
    let mut todo: Vec<Todo> = Vec::new();
    for (name, ver, major, section) in &required {
        let installed: Vec<&(String, String, i64)> = st
            .frameworks
            .iter()
            .filter(|(n, _, m)| n == name && *m >= *major)
            .collect();
        if installed.is_empty() {
            log.warn(&format!("缺少 {}（程序需要 {}）", name, ver));
            todo.push(Todo {
                name: name.clone(),
                major: *major,
                section: section.clone(),
            });
        } else {
            let vers: Vec<&str> = installed.iter().map(|(_, v, _)| v.as_str()).collect();
            log.ok(&format!(
                "已满足 {}（程序需要 {}，本机有 {}）",
                name,
                ver,
                vers.join(", ")
            ));
        }
    }
    if todo.is_empty() {
        log.ok("所有 .NET 依赖都已满足，无需部署。");
        return Ok(());
    }
    if todo.iter().any(|t| t.name == "Microsoft.AspNetCore.App") {
        log.info("提示：部署 ASP.NET Core Runtime 会同时提供 Microsoft.NETCore.App。");
    }
    let download_dir = ctx.logs_dir().join("dotnet");
    let mut done: Vec<String> = Vec::new();
    for t in &todo {
        if t.name == "Microsoft.NETCore.App" && done.iter().any(|x| x == "Microsoft.AspNetCore.App") {
            log.info("Microsoft.NETCore.App 已随 ASP.NET Core Runtime 一起提供，跳过。");
            continue;
        }
        if t.name == "Microsoft.WindowsDesktop.App" {
            log.warn("注意：Windows Desktop Runtime 不支持 Server Core（它需要完整桌面体验）。本项一般无法部署成功。");
        }
        let mm = format!("{}.0", t.major);
        log.head(&format!("部署 .NET 运行时: {} {}", t.name, mm));
        if !is_admin() {
            log.error("当前不是管理员权限，该操作无法进行。请用“以管理员身份运行”重开。");
            continue;
        }
        if !dotnet_sections().contains_key(t.name.as_str()) {
            log.error(&format!("不支持的框架名: {}", t.name));
            continue;
        }
        if dry {
            log.dry(&format!(
                "将查询 {} 的最新补丁版本（{}）",
                t.name, mm
            ));
            log.dry(&format!("将下载运行时包并解包到 {}", DOTNET_ROOT));
            done.push(t.name.clone());
            continue;
        }
        let info = dotnet_release_info(&mm, &t.section);
        if info.ok {
            log.info(&info.note);
        } else {
            log.error(&info.note);
            continue;
        }
        let zip = download_dir.join(&info.file_name);
        if !zip.exists() {
            log.step(&format!("下载 {} ...", info.file_name));
            let dl_url = rewrite_download_url(&info.url);
            if dl_url != info.url {
                log.info(&format!("下载源: {}（已按镜像配置改写）", dl_url));
            }
            match curl_download(&dl_url, &zip, 1800) {
                Ok(()) => {
                    let mb = fs::metadata(&zip).map(|m| m.len() as f64 / 1048576.0).unwrap_or(0.0);
                    log.ok(&format!("下载完成 {:.1} MB", mb));
                }
                Err(e) => {
                    log.error(&format!("下载失败: {}", e));
                    continue;
                }
            }
        } else {
            log.info(&format!("已有缓存包: {}", zip.to_string_lossy()));
        }
        log.step(&format!("解包到 {}", DOTNET_ROOT));
        match expand_zip_overwrite(&zip, Path::new(DOTNET_ROOT)) {
            Ok(n) => {
                log.ok(&format!("解出 {} 个文件", n));
                done.push(t.name.clone());
            }
            Err(e) => {
                log.error(&format!("解包失败: {}", e));
                continue;
            }
        }
        let st2 = dotnet_status();
        let hits: Vec<&str> = st2
            .frameworks
            .iter()
            .filter(|(n, _, _)| n == &t.name)
            .map(|(_, v, _)| v.as_str())
            .collect();
        if !hits.is_empty() {
            log.ok(&format!("当前已装 {}: {}", t.name, hits.join(", ")));
        } else {
            log.warn(&format!(
                "解包完成，但未在 {} 下看到 {}，请检查包内容",
                DOTNET_ROOT, t.name
            ));
        }
    }
    log.ok(&format!("完成，处理了 {} 项", done.len()));
    Ok(())
}

// ============================================================ 3. dll-patch

fn file_version_info(path: &Path) -> Option<(String, u16)> {
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, VS_FIXEDFILEINFO,
    };
    let w = to_wide(&path.to_string_lossy());
    unsafe {
        let mut handle: u32 = 0;
        let size = GetFileVersionInfoSizeW(w.as_ptr(), &mut handle);
        if size == 0 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        if GetFileVersionInfoW(w.as_ptr(), 0, size, buf.as_mut_ptr() as *mut c_void) == 0 {
            return None;
        }
        let mut file_version = String::new();
        let trans_w = to_wide("\\VarFileInfo\\Translation");
        let mut ptr: *mut c_void = std::ptr::null_mut();
        let mut len: u32 = 0;
        let mut translations: Vec<(u16, u16)> = Vec::new();
        if VerQueryValueW(buf.as_ptr() as *const c_void, trans_w.as_ptr(), &mut ptr, &mut len) != 0
            && !ptr.is_null()
            && len >= 4
        {
            let count = len as usize / 4;
            let p = ptr as *const u16;
            for i in 0..count {
                translations.push((*p.add(i * 2), *p.add(i * 2 + 1)));
            }
        }
        if translations.is_empty() {
            translations.push((0x0409, 0x04B0));
        }
        for (lang, cp) in translations {
            let sub = to_wide(&format!("\\StringFileInfo\\{:04X}{:04X}\\FileVersion", lang, cp));
            let mut sptr: *mut c_void = std::ptr::null_mut();
            let mut slen: u32 = 0;
            if VerQueryValueW(buf.as_ptr() as *const c_void, sub.as_ptr(), &mut sptr, &mut slen) != 0
                && !sptr.is_null()
                && slen > 0
            {
                let slice = std::slice::from_raw_parts(sptr as *const u16, slen as usize);
                let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
                let s = String::from_utf16_lossy(&slice[..end]).trim().to_string();
                if !s.is_empty() {
                    file_version = s;
                    break;
                }
            }
        }
        let mut build_part: u16 = 0;
        let root_w = to_wide("\\");
        let mut fptr: *mut c_void = std::ptr::null_mut();
        let mut flen: u32 = 0;
        if VerQueryValueW(buf.as_ptr() as *const c_void, root_w.as_ptr(), &mut fptr, &mut flen) != 0
            && !fptr.is_null()
            && (flen as usize) >= std::mem::size_of::<VS_FIXEDFILEINFO>()
        {
            let fi = &*(fptr as *const VS_FIXEDFILEINFO);
            if fi.dwSignature == 0xFEEF04BD {
                build_part = ((fi.dwFileVersionLS >> 16) & 0xFFFF) as u16;
                if file_version.is_empty() {
                    let a = (fi.dwFileVersionMS >> 16) & 0xFFFF;
                    let b = fi.dwFileVersionMS & 0xFFFF;
                    let c = (fi.dwFileVersionLS >> 16) & 0xFFFF;
                    let d = fi.dwFileVersionLS & 0xFFFF;
                    file_version = format!("{}.{}.{}.{}", a, b, c, d);
                }
            }
        }
        if file_version.is_empty() {
            return None;
        }
        Some((file_version, build_part))
    }
}

fn action_dll_patch(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let dry = arg_bool(p, "DryRun", false);
    let os_build = kv_build();
    log.head("补齐桌面体验 DLL");
    log.info(&format!("系统版本: build {}", os_build));

    struct Target {
        arch: &'static str,
        dir: &'static str,
        names: &'static [&'static str],
    }
    let targets = [
        Target {
            arch: "amd64",
            dir: "System32",
            names: &["twinui.dll", "themeui.dll", "themeservice.dll", "DispBroker.dll"],
        },
        Target {
            arch: "x86",
            dir: "SysWOW64",
            names: &["twinui.dll", "themeui.dll", "DispBroker.dll"],
        },
    ];
    let mut ok = true;
    let mut copied = 0usize;
    let backup_root = ctx.backup_dir().join(format!("dll-{}", stamp_compact()));
    let mut found_any = false;
    for t in &targets {
        let cands = [
            ctx.join(&format!("setup\\dll\\{}\\{}", os_build, t.arch)),
            ctx.join(&format!("setup\\dll\\{}", t.arch)),
        ];
        let mut src_dir: Option<PathBuf> = None;
        for c in &cands {
            if c.exists() {
                src_dir = Some(c.clone());
                break;
            }
        }
        let src_dir = match src_dir {
            Some(d) => d,
            None => {
                log.info(&format!(
                    "{}: 没有内置该版本的 32/64 位 DLL，跳过（setup\\dll\\{}\\{} 不存在）",
                    t.arch, os_build, t.arch
                ));
                continue;
            }
        };
        found_any = true;
        let dst_dir = Path::new(&windir()).join(t.dir);
        let backup = backup_root.join(t.arch);
        log.info(&format!(
            "{}: {}  →  {}",
            t.arch,
            src_dir.to_string_lossy(),
            dst_dir.to_string_lossy()
        ));
        for n in t.names {
            let src = src_dir.join(n);
            if !src.exists() {
                log.warn(&format!("{}: 源文件不存在，跳过: {}", t.arch, n));
                continue;
            }
            let (sv_ver, sv_build) = match file_version_info(&src) {
                Some(v) => v,
                None => (String::new(), 0),
            };
            if sv_build != os_build as u16 {
                log.error(&format!(
                    "{}: 版本不匹配，拒绝复制 {}: 文件 build={}，系统 build={}",
                    t.arch, n, sv_build, os_build
                ));
                log.info(&format!(
                    "  请把 build {} 的同版本 DLL 放到: setup\\dll\\{}\\{}",
                    os_build, os_build, t.arch
                ));
                ok = false;
                continue;
            }
            let dst = dst_dir.join(n);
            if dst.exists() {
                let (dv_ver, _) = file_version_info(&dst).unwrap_or((String::new(), 0));
                if dv_ver.eq_ignore_ascii_case(&sv_ver) {
                    log.ok(&format!("{}: 已存在且版本一致: {}", t.arch, n));
                    continue;
                }
                if dry {
                    log.dry(&format!(
                        "{}: 将备份并覆盖 {}（当前 {} -> {}）",
                        t.arch, n, dv_ver, sv_ver
                    ));
                    continue;
                }
                if !backup.exists() {
                    let _ = fs::create_dir_all(&backup);
                }
                let _ = fs::copy(&dst, backup.join(n));
            } else if dry {
                log.dry(&format!("{}: 将新增 {} {}", t.arch, n, sv_ver));
                continue;
            }
            match fs::copy(&src, &dst) {
                Ok(_) => {
                    log.ok(&format!("{}: 已补齐 {}  {}", t.arch, n, sv_ver));
                    copied += 1;
                }
                Err(e) => {
                    log.error(&format!(
                        "{}: 复制失败 {}: {}（若文件正被系统占用，请重启后再运行本动作）",
                        t.arch, n, e
                    ));
                    ok = false;
                }
            }
        }
    }
    if !found_any {
        return Ok(());
    }
    if dry {
        return if ok { Ok(()) } else { Err("部分 DLL 版本不匹配，未复制。".to_string()) };
    }
    if copied > 0 {
        log.info(&format!(
            "补齐完成：{} 个文件（含 32 位）。主题/XAML 相关组件需要重启或注销后生效。",
            copied
        ));
    }
    if ok {
        Ok(())
    } else {
        Err("部分 DLL 补齐失败。".to_string())
    }
}

// ============================================================ 服务 / 进程查询基础

struct SvcInfo {
    exists: bool,
    state: String,
    start: String,
}

fn service_state_text(t: u32) -> &'static str {
    match t {
        1 => "Stopped",
        2 => "Start Pending",
        3 => "Stop Pending",
        4 => "Running",
        5 => "Continue Pending",
        6 => "Pause Pending",
        7 => "Paused",
        _ => "Unknown",
    }
}

fn service_start_text(t: u32) -> &'static str {
    match t {
        0 => "Boot",
        1 => "System",
        2 => "Automatic",
        3 => "Manual",
        4 => "Disabled",
        _ => "Unknown",
    }
}

fn service_info(name: &str) -> SvcInfo {
    use windows_sys::Win32::System::Services::{
        CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceConfigW, QueryServiceStatus,
        QUERY_SERVICE_CONFIGW, SC_MANAGER_CONNECT, SERVICE_QUERY_CONFIG, SERVICE_QUERY_STATUS,
    };
    let none = SvcInfo {
        exists: false,
        state: "NotPresent".to_string(),
        start: String::new(),
    };
    let w = to_wide(name);
    unsafe {
        let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
        if scm == 0 {
            return none;
        }
        let svc = OpenServiceW(scm, w.as_ptr(), SERVICE_QUERY_STATUS | SERVICE_QUERY_CONFIG);
        if svc == 0 {
            CloseServiceHandle(scm);
            return none;
        }
        let mut status: windows_sys::Win32::System::Services::SERVICE_STATUS =
            std::mem::zeroed();
        let mut state = "Unknown".to_string();
        if QueryServiceStatus(svc, &mut status) != 0 {
            state = service_state_text(status.dwCurrentState).to_string();
        }
        let mut start = String::new();
        let mut needed: u32 = 0;
        QueryServiceConfigW(svc, std::ptr::null_mut(), 0, &mut needed);
        if needed > 0 {
            let words = (needed as usize + 7) / 8;
            let mut buf = vec![0u64; words];
            let mut needed2: u32 = 0;
            if QueryServiceConfigW(
                svc,
                buf.as_mut_ptr() as *mut QUERY_SERVICE_CONFIGW,
                (words * 8) as u32,
                &mut needed2,
            ) != 0
            {
                let cfg = &*(buf.as_ptr() as *const QUERY_SERVICE_CONFIGW);
                start = service_start_text(cfg.dwStartType).to_string();
            }
        }
        CloseServiceHandle(svc);
        CloseServiceHandle(scm);
        SvcInfo {
            exists: true,
            state,
            start,
        }
    }
}

fn netstat_listen_entries() -> Vec<(u16, u32)> {
    // 返回 (本地端口, PID)；只把外网地址为 :0 的视为监听
    let out = scm_sys::process::run(
        &system32_tool("netstat.exe"),
        &["-ano", "-p", "tcp"],
        None,
        15000,
    );
    let mut rows = Vec::new();
    for line in out.stdout.lines() {
        let toks: Vec<&str> = line.split_whitespace().collect();
        if toks.len() < 5 || !toks[0].eq_ignore_ascii_case("TCP") {
            continue;
        }
        let local = toks[1];
        let foreign = toks[2];
        let pid: u32 = toks[toks.len() - 1].parse().unwrap_or(0);
        if !foreign.ends_with(":0") {
            continue;
        }
        if let Some(port) = local.rsplit(':').next().and_then(|p| p.parse::<u16>().ok()) {
            rows.push((port, pid));
        }
    }
    rows
}

fn process_name_by_pid(pid: u32) -> String {
    if pid == 0 {
        return String::new();
    }
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h == 0 {
            return String::new();
        }
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len);
        CloseHandle(h);
        if ok == 0 {
            return String::new();
        }
        let full = from_wide(&buf[..len as usize]);
        Path::new(&full)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
}

fn port_owner_text(port: u16) -> String {
    for (p, pid) in netstat_listen_entries() {
        if p == port && pid > 0 {
            // 找同名进程名；打不开的 PID 跳过继续找
            let name = process_name_by_pid(pid);
            if !name.is_empty() {
                return format!("{} (PID {})", name, pid);
            }
        }
    }
    String::new()
}

fn bool_json(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64().map(|x| x != 0).unwrap_or(false),
        Some(Value::String(s)) => matches!(s.trim().to_ascii_lowercase().as_str(), "true" | "1" | "yes" | "on"),
        _ => false,
    }
}

fn val_display(v: Option<&Value>) -> String {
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
        Some(other) => other.to_string(),
    }
}

fn parse_bool_param_pairs(v: &Value, key: &str) -> Vec<String> {
    v.get(key)
        .and_then(|x| x.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|i| i.get("IPAddress").and_then(|x| x.as_str()).map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default()
}

// ============================================================ 4. session-status

fn action_session_status(ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let probe = probe_full(ctx);
    let stat = probe.get("Static").cloned().unwrap_or(json!({}));
    log.head("RDP 会话状态");
    let friendly = val_display(stat.get("FriendlyName"));
    let install_type = val_display(stat.get("InstallationType"));
    log.info(&format!("系统: {}   安装类型: {}", friendly, install_type));
    log.info(&format!("Winlogon Shell: {}", val_display(stat.get("WinlogonShell"))));

    let ts = "SYSTEM\\CurrentControlSet\\Control\\Terminal Server";
    let tcp = "SYSTEM\\CurrentControlSet\\Control\\Terminal Server\\WinStations\\RDP-Tcp";
    let pol = "SOFTWARE\\Policies\\Microsoft\\Windows NT\\Terminal Services";
    let deny = reg_u32(HKEY_LOCAL_MACHINE, ts, "fDenyTSConnections");
    let rdp_enabled = deny.map(|d| d == 0);
    let port = reg_raw(HKEY_LOCAL_MACHINE, tcp, "PortNumber").map(|v| raw_to_string(&v));
    let listen_3389 = netstat_listen_entries().iter().any(|(p, _)| *p == 3389);
    log.info(&format!(
        "允许远程连接 (fDenyTSConnections=0): {}",
        match rdp_enabled {
            Some(true) => "是",
            Some(false) => "否",
            None => "未知",
        }
    ));
    log.info(&format!(
        "监听端口: {}    3389 监听中: {}",
        port.unwrap_or_default(),
        bool_yes(listen_3389)
    ));
    let nla = reg_str(HKEY_LOCAL_MACHINE, tcp, "UserAuthentication").unwrap_or_default();
    log.info(&format!("要求 NLA: {}", if nla.is_empty() { "否".to_string() } else { nla.clone() }));
    log.info(&format!("策略键存在: {}", bool_yes(reg_exists(HKEY_LOCAL_MACHINE, pol))));
    match reg_u32(HKEY_LOCAL_MACHINE, pol, "UseWddmGraphicsDisplayDriver") {
        Some(v) => log.info(&format!(
            "策略 UseWddmGraphicsDisplayDriver = {}  （0 表示已禁用 WDDM 驱动，用于规避远程黑屏）",
            v
        )),
        None => log.info("策略 UseWddmGraphicsDisplayDriver 未设置（系统默认值）"),
    }
    let mut wddm_vals = Vec::new();
    for n in reg_value_names(HKEY_LOCAL_MACHINE, tcp) {
        if n.to_lowercase().contains("wddm") {
            let v = reg_str(HKEY_LOCAL_MACHINE, tcp, &n).unwrap_or_default();
            wddm_vals.push(format!("{}={}", n, v));
        }
    }
    if !wddm_vals.is_empty() {
        log.info(&format!("RDP-Tcp 下 wddm 相关值: {}", wddm_vals.join("; ")));
    }

    for n in ["TermService", "UmRdpService", "SessionEnv", "Themes", "Audiosrv", "AudioEndpointBuilder"] {
        let si = service_info(n);
        let display = si.name_display(n);
        let _ = display;
        log.info(&format!("  服务 {:<22} {:<10} {}", n, si.state, si.start));
    }

    log.info("当前会话:");
    let sessions = probe.get("Sessions").cloned().unwrap_or(json!({}));
    let raw = sessions.get("Raw").and_then(|v| v.as_str()).unwrap_or("");
    let active_lines: Vec<&str> = raw.lines().filter(|l| !l.trim().is_empty()).collect();
    if active_lines.is_empty() {
        log.warn("  （无）没有活动会话时，阶段 B 的代理无法用 WTSQueryUserToken 拿到用户令牌");
    } else {
        for l in active_lines {
            log.info(&format!("  {}", l.trim_end()));
        }
    }

    log.info("");
    log.info("登录会话（结构化）:");
    let rows = sessions.get("Rows").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    for r in &rows {
        let name = val_display(r.get("SessionName"));
        let user = val_display(r.get("User"));
        let id = r.get("Id").and_then(|v| v.as_i64()).unwrap_or(-1);
        let state = val_display(r.get("State"));
        let active = bool_json(r.get("IsActive"));
        log.info(&format!(
            "    {:<18} 用户={:<14} ID={:<5} 状态={:<8} 活动={}",
            name, user, id, state, active
        ));
    }
    let logged = sessions.get("LoggedOnCount").and_then(|v| v.as_i64()).unwrap_or(0);
    let active_cnt = sessions
        .get("ActiveWithUser")
        .and_then(|v| v.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    log.info(&format!("  已登录用户会话 {} 个（活动 {} 个）", logged, active_cnt));
    if logged == 0 {
        log.warn("  没有已登录用户：GUI 自检做不了，进程也别指望在桌面上显示");
    }

    log.info("");
    log.info("UAC 状态:");
    let uac = probe.get("Uac").cloned().unwrap_or(json!({}));
    log.info(&format!(
        "  EnableLUA={}  ConsentPromptBehaviorAdmin={}  PromptOnSecureDesktop={}  FilterAdministratorToken={}",
        val_display(uac.get("EnableLUA")),
        val_display(uac.get("ConsentPromptBehaviorAdmin")),
        val_display(uac.get("PromptOnSecureDesktop")),
        val_display(uac.get("FilterAdministratorToken"))
    ));
    let block = bool_json(uac.get("PromptsWillBlock"));
    log.log(if block { "WARN" } else { "INFO" }, &val_display(uac.get("Note")));
    if block {
        log.warn("  处置选择：a) 人工 RDP 进去点一下确认  b) 以 SYSTEM 计划任务运行  c) 用 CreateProcess 绕过 ShellExecute（不触发 UAC）  d) 临时设 ConsentPromptBehaviorAdmin=0");
    }

    log.info("");
    log.info(".NET 运行时:");
    let dn = probe.get("DotNet").cloned().unwrap_or(json!({}));
    log.info(&format!("  dotnet.exe: {}", bool_yes(bool_json(dn.get("DotNetExe")))));
    let fws = dn.get("Frameworks").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    if fws.is_empty() {
        log.warn("    未安装任何 .NET 运行时（菜单第 5 项可自动补齐）");
    } else {
        let mut list: Vec<(String, String)> = fws
            .iter()
            .map(|f| (val_display(f.get("Name")), val_display(f.get("Version"))))
            .collect();
        list.sort();
        for (n, v) in list {
            log.info(&format!("    {} {}", n, v));
        }
    }
    Ok(())
}

impl SvcInfo {
    fn name_display(&self, name: &str) -> String {
        let _ = name;
        self.state.clone()
    }
}

// ============================================================ 5. rdp-fix

fn backup_registry(ctx: &Ctx, tag: &str, log: &Logger) -> PathBuf {
    let dir = ctx.backup_dir().join(format!("{}-{}", tag, stamp_compact()));
    let _ = fs::create_dir_all(&dir);
    let targets = [
        "HKLM\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Winlogon",
        "HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows NT\\Terminal Services",
        "HKLM\\SYSTEM\\CurrentControlSet\\Control\\Terminal Server",
        "HKLM\\SYSTEM\\CurrentControlSet\\Control\\Terminal Server\\WinStations\\RDP-Tcp",
    ];
    let reg = system32_tool("reg.exe");
    for t in targets {
        let short = t.rsplit('\\').next().unwrap_or("key");
        let file = dir.join(format!("{}.reg", short));
        let r = scm_sys::process::run(
            &reg,
            &["export", t, &file.to_string_lossy(), "/y"],
            None,
            60000,
        );
        if r.code != Some(0) {
            log.warn(&format!("注册表备份失败（可能键不存在）: {}", t));
        }
    }
    log.ok(&format!("备份目录: {}", dir.to_string_lossy()));
    dir
}

fn action_rdp_fix(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let dry = arg_bool(p, "DryRun", false);
    log.head("远程会话一键修复（启用 RDP + 关闭 WDDM 驱动）");
    require_admin(log)?;

    let ts = "SYSTEM\\CurrentControlSet\\Control\\Terminal Server";
    let tcp = "SYSTEM\\CurrentControlSet\\Control\\Terminal Server\\WinStations\\RDP-Tcp";
    let pol = "SOFTWARE\\Policies\\Microsoft\\Windows NT\\Terminal Services";

    // Enable-GuiReadyRdp
    log.head("启用远程桌面");
    let steps = [
        (
            "允许远程桌面连接 (fDenyTSConnections=0)",
            ts,
            "fDenyTSConnections",
            0u32,
        ),
        (
            "确保 RDP-Tcp 监听器启用 (fEnableWinStation=1)",
            tcp,
            "fEnableWinStation",
            1u32,
        ),
    ];
    if dry {
        for (_, key, name, value) in steps {
            log.dry(&format!("将写入 HKLM\\{} -> {} = {}", key, name, value));
        }
        log.dry("将启用防火墙“远程桌面”规则组，并确保 TermService 已启动");
    } else {
        backup_registry(ctx, "rdpEnable", log);
        for (desc, key, name, value) in steps {
            match reg_set_u32(HKEY_LOCAL_MACHINE, key, name, value) {
                Ok(()) => log.ok(desc),
                Err(e) => log.error(&format!("失败: {} :: {}", desc, e)),
            }
        }
        // 启用防火墙“远程桌面”规则组（本地化组名都试一遍）
        let mut enabled = false;
        for group in ["remote desktop", "远程桌面"] {
            let r = scm_sys::process::run(
                &system32_tool("netsh.exe"),
                &[
                    "advfirewall",
                    "firewall",
                    "set",
                    "rule",
                    &format!("group={}", group),
                    "new",
                    "enable=yes",
                ],
                None,
                30000,
            );
            if r.code == Some(0) {
                enabled = true;
                break;
            }
        }
        if enabled {
            log.ok("已启用防火墙“远程桌面”规则组");
        } else {
            let r = scm_sys::process::run(
                &system32_tool("netsh.exe"),
                &[
                    "advfirewall",
                    "firewall",
                    "add",
                    "rule",
                    "name=Remote Desktop (3389, ServerCoreManager)",
                    "dir=in",
                    "protocol=TCP",
                    "localport=3389",
                    "action=allow",
                    "profile=any",
                ],
                None,
                30000,
            );
            if r.code == Some(0) {
                log.ok("未找到系统自带规则，已新建一条放行 TCP 3389 的入站规则");
            } else {
                log.warn(&format!(
                    "启用防火墙规则失败（可能本就放行，或用 netsh 手动处理）: {}",
                    r.combined().trim()
                ));
            }
        }
        let svc = service_info("TermService");
        if svc.exists && svc.state != "Running" {
            let r = scm_sys::process::run("sc.exe", &["start", "TermService"], None, 60000);
            if r.code == Some(0) {
                log.ok("已启动 TermService");
            } else {
                log.error(&format!("启动 TermService 失败: {}", r.combined().trim()));
            }
        } else if svc.exists {
            log.ok("TermService 已在运行");
        }
        log.info("完成后请用 mstsc 或 WAC 远程桌面连接验证。");
    }

    // Disable-GuiReadyWddmForRdp
    log.head("关闭 RDP 的 WDDM 图形驱动（规避远程黑屏）");
    log.info("依据：组策略“对远程桌面连接使用 WDDM 图形显示驱动”，禁用后 RDP 会话回退到较老的显示驱动模型，");
    log.info("      这是远程会话黑屏/无法渲染时的常规排错手段。");
    if dry {
        log.dry(&format!("将写入 HKLM\\{} -> UseWddmGraphicsDisplayDriver = 0", pol));
    } else {
        backup_registry(ctx, "rdpWddm", log);
        match reg_set_u32(HKEY_LOCAL_MACHINE, pol, "UseWddmGraphicsDisplayDriver", 0) {
            Ok(()) => {
                let rb = reg_u32(HKEY_LOCAL_MACHINE, pol, "UseWddmGraphicsDisplayDriver")
                    .map(|v| v.to_string())
                    .unwrap_or_default();
                log.ok(&format!("已写入并回读: UseWddmGraphicsDisplayDriver = {}", rb));
                log.warn("需要重启或重启 TermService 后生效。");
            }
            Err(e) => log.error(&format!("写入失败: {}", e)),
        }
    }

    if !dry {
        // 重启 TermService 让策略生效
        let stop = scm_sys::process::run("sc.exe", &["stop", "TermService"], None, 30000);
        let _ = stop;
        let deadline = Instant::now() + Duration::from_secs(60);
        while Instant::now() < deadline {
            let st = service_info("TermService");
            if st.state == "Stopped" {
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        let start = scm_sys::process::run("sc.exe", &["start", "TermService"], None, 60000);
        if start.code == Some(0) {
            log.ok("已重启 TermService 以让策略生效。");
        } else {
            log.warn(&format!(
                "重启 TermService 失败，请手动重启服务器: {}",
                start.combined().trim()
            ));
        }
        log.warn("注意：重启 TermService 会断开当前所有 RDP 会话。");
    }
    Ok(())
}

// ============================================================ 6. reboot / reboot-cancel

const ROLE_REBOOT_COMMENT: &str = "SCM: restart after role change";

fn action_reboot(p: &Value, log: &Logger) -> Result<(), String> {
    let dry = arg_bool(p, "DryRun", false);
    let mut delay = 30i64;
    let raw = arg_str(p, "DelaySec", "");
    if let Ok(t) = raw.trim().parse::<i64>() {
        if t > 0 {
            delay = t;
        }
    }
    if delay < 5 {
        delay = 5;
    }
    if delay > 3600 {
        delay = 3600;
    }
    if !is_admin() {
        log.error("重启需要管理员权限。");
        return Err("重启需要管理员权限。".to_string());
    }
    if dry {
        log.dry("--- 预览模式，不做任何改动 ---");
        log.dry(&format!(
            "将执行: shutdown.exe /r /t {} /f /d p:4:1 /c \"{}\"",
            delay, ROLE_REBOOT_COMMENT
        ));
        log.dry(&format!(
            "所有会话会断开；{} 秒内可在命令行执行 shutdown /a 取消。",
            delay
        ));
        return Ok(());
    }
    log.warn(&format!("{} 秒后重启服务器（取消: shutdown /a）", delay));
    let ds = delay.to_string();
    let r = scm_sys::process::run(
        &system32_tool("shutdown.exe"),
        &["/r", "/t", &ds, "/f", "/d", "p:4:1", "/c", ROLE_REBOOT_COMMENT],
        None,
        30000,
    );
    let text = r.combined();
    for l in text.lines() {
        if !l.trim().is_empty() {
            log.info(l.trim());
        }
    }
    if r.code != Some(0) {
        log.error(&format!(
            "shutdown 返回退出码 {}，重启没有排上。",
            r.code.unwrap_or(-1)
        ));
        return Err("重启命令失败。".to_string());
    }
    Ok(())
}

fn action_reboot_cancel(log: &Logger) -> Result<(), String> {
    log.step("取消已计划的重启…");
    let r = scm_sys::process::run(&system32_tool("shutdown.exe"), &["/a"], None, 30000);
    for l in r.combined().lines() {
        if !l.trim().is_empty() {
            log.info(l.trim());
        }
    }
    if r.code == Some(0) {
        log.ok("已取消。");
        Ok(())
    } else {
        log.warn(&format!(
            "没有可取消的重启计划（退出码 {}）。",
            r.code.unwrap_or(-1)
        ));
        Ok(())
    }
}

// ============================================================ 7. autologon

const WINLOGON_KEY: &str = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Winlogon";

fn action_autologon_status(ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let probe = probe_full(ctx);
    let a = probe.get("AutoLogon").cloned().unwrap_or(json!({}));
    log.head("开机自动登录状态");
    let aal = val_display(a.get("AutoAdminLogon"));
    let un = val_display(a.get("DefaultUserName"));
    let dn = val_display(a.get("DefaultDomainName"));
    let force = val_display(a.get("ForceAutoLogon"));
    log.info(&format!(
        "AutoAdminLogon    : {}",
        if aal.is_empty() { "(不存在)" } else { &aal }
    ));
    log.info(&format!(
        "DefaultUserName   : {}",
        if un.is_empty() { "(不存在)" } else { &un }
    ));
    log.info(&format!(
        "DefaultDomainName : {}",
        if dn.is_empty() { "(不存在)" } else { &dn }
    ));
    let method = val_display(a.get("Method"));
    log.log(
        if method == "RegistryPlaintext" { "WARN" } else { "INFO" },
        &format!(
            "密码存储方式      : {}",
            if method.is_empty() { "(未检测到密码)" } else { &method }
        ),
    );
    let has_lsa = bool_json(a.get("HasLsaSecret"));
    log.info(&format!(
        "  LSA 机密存在    : {}   {}",
        bool_yes(has_lsa),
        val_display(a.get("LsaSecretStatus"))
    ));
    log.info(&format!(
        "  注册表明文存在  : {}   （值不打印）",
        bool_yes(bool_json(a.get("HasRegPlaintext")))
    ));
    log.info(&format!(
        "AutoLogonCount    : {}",
        val_display(a.get("AutoLogonCountState"))
    ));
    log.info(&format!(
        "ForceAutoLogon    : {}",
        if force.is_empty() { "(不存在)" } else { &force }
    ));
    log.info("");
    let enabled = bool_json(a.get("Enabled"));
    log.log(if enabled { "OK" } else { "WARN" }, &val_display(a.get("Verdict")));
    let must_fix = val_display(a.get("MustFix"));
    if !must_fix.is_empty() {
        log.warn(&format!("需要处理: {}", must_fix));
    }

    log.info("");
    log.info("当前登录会话:");
    let sessions = probe.get("Sessions").cloned().unwrap_or(json!({}));
    let rows = sessions.get("Rows").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    for r in &rows {
        log.info(&format!(
            "  {:<18} 用户={:<14} ID={:<5} 状态={}",
            val_display(r.get("SessionName")),
            val_display(r.get("User")),
            val_display(r.get("Id")),
            val_display(r.get("State"))
        ));
    }
    if sessions.get("LoggedOnCount").and_then(|v| v.as_i64()).unwrap_or(0) == 0 {
        log.warn("  没有已登录用户 —— 这正是需要自动登录的场景");
    }
    Ok(())
}

fn action_autologon_enable(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let dry = arg_bool(p, "DryRun", false);
    log.head("配置开机自动登录");
    require_admin(log)?;
    let user = arg_str(p, "User", "");
    let password = arg_str(p, "Password", "");
    let mut domain = arg_str(p, "Domain", "");
    if domain.trim().is_empty() {
        domain = computer_name();
    }
    let count_raw = arg_str(p, "Count", "0");
    let count: i64 = count_raw.trim().parse().unwrap_or(0);
    let plain = arg_i64(p, "Method", 1) == 2 || arg_str(p, "Method", "").eq_ignore_ascii_case("2");

    match query_local_user(&user) {
        Some((_, true, never)) => {
            log.ok(&format!(
                "账户校验: {} 启用=是 密码永不过期={}",
                user,
                bool_yes(never)
            ));
        }
        Some((_, false, _)) => {
            let m = format!("账户 {} 已被禁用，自动登录不会生效。请先启用它。", user);
            log.error(&m);
            return Err(m);
        }
        None => {
            let m = format!("找不到本地账户: {}", user);
            log.error(&m);
            return Err(m);
        }
    }

    log.info("");
    log.warn("安全提示:");
    log.warn("  启用自动登录后，任何能开机的人都能直接进入该系统及其连接的所有网络。");
    log.warn("  仅建议用于虚拟机、实验机、Kiosk 这类物理受控的场景。");
    if plain {
        log.warn("  当前选择的是【注册表明文】方式：密码会以明文写入 DefaultPassword，");
        log.warn("  且该键可被 Authenticated Users 组远程读取。能用 LSA 机密就别用这个。");
    } else {
        log.ok("  当前选择的是【LSA 机密】方式：密码作为 LSA 私有数据存储，不写注册表明文。");
    }
    log.info("");

    if dry {
        log.dry(&format!(
            "将设置 AutoAdminLogon=1  DefaultUserName={}  DefaultDomainName={}",
            user, domain
        ));
        if count > 0 {
            log.dry(&format!(
                "将设置 AutoLogonCount={}（只自动登录 {} 次，之后 Windows 自动清除密码）",
                count, count
            ));
        } else {
            log.dry("将确保删除 AutoLogonCount（残留 0 会导致下次重启自动关闭自动登录）");
        }
        if plain {
            log.dry("将把密码明文写入 DefaultPassword");
        } else {
            log.dry("将把密码写入 LSA 机密 DefaultPassword（失败时自动改用 SYSTEM 重试）");
        }
        return Ok(());
    }

    let method = if plain { "RegistryPlaintext" } else { "LsaSecret" };
    if !plain {
        match lsa_store_secret(Some(&password)) {
            Ok(()) => {
                log.ok("LSA 机密写入成功（以当前身份写入成功）");
            }
            Err(e) => {
                log.warn(&format!(
                    "以当前身份写 LSA 机密失败（{}），改用 SYSTEM 重试...",
                    e
                ));
                let m = format!(
                    "LSA 写入失败: {}（需要以 SYSTEM 身份执行；可改用注册表明文方式，安全性较低）",
                    e
                );
                log.error(&m);
                log.warn("  回退建议：选择“注册表明文”使用注册表明文方式（安全性较低）。");
                return Err(m);
            }
        }
        if reg_raw(HKEY_LOCAL_MACHINE, WINLOGON_KEY, "DefaultPassword").is_some() {
            match reg_delete_value(HKEY_LOCAL_MACHINE, WINLOGON_KEY, "DefaultPassword") {
                Ok(()) => log.ok("已移除注册表里的明文 DefaultPassword（避免两条并存）"),
                Err(_) => {}
            }
        }
    }

    if !reg_exists(HKEY_LOCAL_MACHINE, WINLOGON_KEY) {
        return Err(format!("Winlogon 注册表键不存在：HKLM\\{}", WINLOGON_KEY));
    }
    let mut werr: Option<String> = None;
    for (name, val) in [
        ("AutoAdminLogon", "1"),
        ("DefaultUserName", user.as_str()),
        ("DefaultDomainName", domain.as_str()),
    ] {
        if let Err(e) = reg_set_str(HKEY_LOCAL_MACHINE, WINLOGON_KEY, name, val) {
            werr = Some(e);
            break;
        }
    }
    if let Some(e) = werr {
        log.error(&format!("写 Winlogon 注册表失败: {}", e));
        return Err(e);
    }
    if method == "RegistryPlaintext" {
        if let Err(e) = reg_set_str(HKEY_LOCAL_MACHINE, WINLOGON_KEY, "DefaultPassword", &password) {
            log.error(&format!("写 Winlogon 注册表失败: {}", e));
            return Err(e);
        }
        log.warn("已写入注册表明文 DefaultPassword（注意：可被远程读取）");
    }
    if count > 0 {
        if let Err(e) = reg_set_u32(HKEY_LOCAL_MACHINE, WINLOGON_KEY, "AutoLogonCount", count as u32) {
            log.error(&format!("写 Winlogon 注册表失败: {}", e));
            return Err(e);
        }
        log.ok(&format!(
            "已设置 AutoLogonCount={}：自动登录 {} 次后 Windows 会自行清除密码并关闭自动登录",
            count, count
        ));
    } else if let Some(existing) = reg_str(HKEY_LOCAL_MACHINE, WINLOGON_KEY, "AutoLogonCount") {
        let _ = reg_delete_value(HKEY_LOCAL_MACHINE, WINLOGON_KEY, "AutoLogonCount");
        log.warn(&format!(
            "已删除残留的 AutoLogonCount={}（否则下次重启 Windows 会清掉密码、关闭自动登录）",
            existing
        ));
    }
    log.ok("AutoAdminLogon / DefaultUserName / DefaultDomainName 已写入");

    let probe = probe_full(ctx);
    let after = probe.get("AutoLogon").cloned().unwrap_or(json!({}));
    log.info("");
    let ok = bool_json(after.get("HasLsaSecret")) || bool_json(after.get("HasRegPlaintext"));
    log.log(
        if ok { "OK" } else { "WARN" },
        &format!("当前状态: {}", val_display(after.get("Verdict"))),
    );
    log.ok("重启后会自动登录该账户，从而建立可用的用户会话。");
    Ok(())
}

fn action_autologon_disable(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let dry = arg_bool(p, "DryRun", false);
    log.head("关闭自动登录");
    require_admin(log)?;
    let before = probe_full(ctx);
    let before_a = before.get("AutoLogon").cloned().unwrap_or(json!({}));
    log.info(&format!("关闭前: {}", val_display(before_a.get("Verdict"))));
    if dry {
        log.dry("将设置 AutoAdminLogon=0，并删除 DefaultPassword / AutoLogonCount（明文）");
        log.dry("将删除 LSA 机密 DefaultPassword（LsaStorePrivateData 传 NULL 即为删除）");
        log.dry("将保留 DefaultUserName / DefaultDomainName（无害，仅用于登录界面预填用户名）");
        return Ok(());
    }
    if reg_exists(HKEY_LOCAL_MACHINE, WINLOGON_KEY) {
        if let Err(e) = reg_set_str(HKEY_LOCAL_MACHINE, WINLOGON_KEY, "AutoAdminLogon", "0") {
            log.error(&format!("写注册表失败: {}", e));
        }
        for n in ["DefaultPassword", "AutoLogonCount"] {
            if reg_raw(HKEY_LOCAL_MACHINE, WINLOGON_KEY, n).is_some() {
                if reg_delete_value(HKEY_LOCAL_MACHINE, WINLOGON_KEY, n).is_ok() {
                    log.ok(&format!("已删除注册表项: {}", n));
                }
            }
        }
    }
    match lsa_store_secret(None) {
        Ok(()) => log.ok("已删除 LSA 机密 DefaultPassword"),
        Err(e) => log.warn(&format!(
            "删除 LSA 机密失败（{}）；若之前是 LSA 方式，请以 SYSTEM 身份重试",
            e
        )),
    }
    let after = probe_full(ctx);
    let after_a = after.get("AutoLogon").cloned().unwrap_or(json!({}));
    log.info("");
    log.ok(&format!("当前状态: {}", val_display(after_a.get("Verdict"))));
    Ok(())
}

// ============================================================ 8. login-shell

fn action_login_shell(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let dry = arg_bool(p, "DryRun", false);
    let mode_idx = arg_i64(p, "Mode", 1);
    let modes = ["SConfig", "Cmd", "Restore", "Launcher", "Explorer"];
    let mode = if mode_idx >= 1 && mode_idx <= modes.len() as i64 {
        modes[(mode_idx - 1) as usize]
    } else {
        "SConfig"
    };
    log.head(&format!("设置 Winlogon Shell 为: {}", mode));
    require_admin(log)?;
    let current = reg_str(HKEY_LOCAL_MACHINE, WINLOGON_KEY, "Shell").unwrap_or_default();
    log.info(&format!(
        "当前 Shell: {}",
        if current.is_empty() { "(未设置)" } else { &current }
    ));

    if mode == "Restore" {
        let backup_dir = ctx.backup_dir();
        let mut best: Option<(SystemTime, PathBuf)> = None;
        if let Ok(rd) = fs::read_dir(&backup_dir) {
            for e in rd.flatten() {
                let p = e.path();
                let n = e.file_name().to_string_lossy().to_ascii_lowercase();
                if p.is_dir() && n.starts_with("shell-") {
                    let mt = e
                        .metadata()
                        .ok()
                        .and_then(|m| m.modified().ok())
                        .unwrap_or(SystemTime::UNIX_EPOCH);
                    if best.as_ref().map(|(t, _)| mt > *t).unwrap_or(true) {
                        best = Some((mt, p));
                    }
                }
            }
        }
        let bk = match best {
            Some((_, p)) => p,
            None => {
                let m = format!(
                    "没有找到 shell 备份（{}），无法恢复。",
                    ctx.backup_dir().join("shell-*").to_string_lossy()
                );
                log.error(&m);
                return Err(m);
            }
        };
        let reg = bk.join("Winlogon.reg");
        if !reg.exists() {
            let m = format!("备份目录里没有 Winlogon.reg: {}", bk.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default());
            log.error(&m);
            return Err(m);
        }
        if dry {
            log.dry(&format!("将导入备份: {}", reg.to_string_lossy()));
            return Ok(());
        }
        let r = scm_sys::process::run(
            &system32_tool("reg.exe"),
            &["import", &reg.to_string_lossy()],
            None,
            60000,
        );
        if r.code == Some(0) {
            let now = reg_str(HKEY_LOCAL_MACHINE, WINLOGON_KEY, "Shell").unwrap_or_default();
            log.ok(&format!(
                "已从备份恢复: Shell = {}",
                if now.is_empty() { "(未设置)" } else { &now }
            ));
            Ok(())
        } else {
            let m = format!("恢复失败（reg import 退出码 {}）", r.code.unwrap_or(-1));
            log.error(&m);
            Err(m)
        }
    } else {
        let target = match mode {
            "Explorer" => "explorer.exe".to_string(),
            "Cmd" => "cmd.exe".to_string(),
            "Default" => "cmd.exe".to_string(),
            "SConfig" => {
                let bat = Path::new(&windir())
                    .join("System32")
                    .join("servercoreshelllaunch.bat");
                if !bat.exists() {
                    let m = "本机没有 servercoreshelllaunch.bat（这不是 Server Core？），已中止。";
                    log.error(m);
                    return Err(m.to_string());
                }
                format!("cmd.exe /c {}", bat.to_string_lossy())
            }
            "Launcher" => {
                let lp = ctx.join("launcher\\Start-Launcher.ps1");
                if !lp.exists() {
                    let m = format!("启动器脚本不存在: {}", lp.to_string_lossy());
                    log.error(&m);
                    return Err(m);
                }
                format!(
                    "powershell.exe -NoProfile -ExecutionPolicy Bypass -WindowStyle Maximized -File \"{}\"",
                    lp.to_string_lossy()
                )
            }
            _ => "cmd.exe".to_string(),
        };
        if mode == "Explorer" {
            let expl = Path::new(&windir()).join("explorer.exe");
            if !expl.exists() {
                let m = "explorer.exe 不存在。需要先装 App Compatibility FOD，否则登录后会是黑屏加一个错误框。已中止。";
                log.error(m);
                return Err(m.to_string());
            }
        }
        if dry {
            log.dry(&format!(
                "将写入 HKLM\\{} -> Shell = \"{}\"",
                WINLOGON_KEY, target
            ));
            return Ok(());
        }
        backup_registry(ctx, "shell", log);
        match reg_set_str(HKEY_LOCAL_MACHINE, WINLOGON_KEY, "Shell", &target) {
            Ok(()) => {
                let rb = reg_str(HKEY_LOCAL_MACHINE, WINLOGON_KEY, "Shell").unwrap_or_default();
                log.ok(&format!("已写入并回读: Shell = {}", rb));
                log.info("下次登录生效。");
                log.warn("若登录后界面异常，可用远程 PowerShell 执行: 菜单 -> 设置 Shell -> Cmd 恢复。");
                Ok(())
            }
            Err(e) => {
                log.error(&format!("写入失败: {}", e));
                Err(e)
            }
        }
    }
}

// ============================================================ 9. WAC

fn wac_http_probe(url: &str, timeout_sec: u32) -> (bool, i32, String) {
    let t = timeout_sec.to_string();
    let r = scm_sys::process::run(
        &curl_exe(),
        &[
            "-k",
            "-s",
            "-S",
            "-o",
            "NUL",
            "-w",
            "%{http_code}",
            "--max-time",
            &t,
            url,
        ],
        None,
        (timeout_sec as u64 + 10) * 1000,
    );
    if r.code.is_none() {
        return (false, 0, format!("探测失败: {}", r.stderr.trim()));
    }
    let mut code = 0i32;
    for line in r.combined().lines() {
        let s = line.trim();
        if s.len() == 3 && s.chars().all(|c| c.is_ascii_digit()) {
            if let Ok(v) = s.parse::<i32>() {
                code = v;
            }
        }
    }
    if matches!(code, 302 | 301 | 200) {
        (true, code, "网关响应正常".to_string())
    } else if code == 403 {
        (true, code, "返回 403：这是未登录时登录页的正常状态码".to_string())
    } else if code == 0 {
        (false, code, "连接失败（端口不通或服务未就绪）".to_string())
    } else {
        (false, code, format!("返回 HTTP {}", code))
    }
}

fn wac_cert_info(ctx: &Ctx) -> (String, String, String, i64) {
    let v = crate::maint::handle("cert-list", &json!({"Location": "My"}), ctx).unwrap_or(json!({}));
    let items = v.get("Items").and_then(|x| x.as_array()).cloned().unwrap_or_default();
    let mut best: Option<&Value> = None;
    for it in &items {
        let subj = it.get("Subject").and_then(|x| x.as_str()).unwrap_or("");
        if !subj.to_lowercase().contains("windowsadmincenter") {
            continue;
        }
        let not_after = it.get("NotAfter").and_then(|x| x.as_str()).unwrap_or("");
        if best.is_none()
            || not_after
                > best
                    .and_then(|b| b.get("NotAfter"))
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
        {
            best = Some(it);
        }
    }
    match best {
        Some(b) => (
            b.get("Subject").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            b.get("Thumbprint").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            b.get("NotAfter").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            b.get("DaysLeft").and_then(|x| x.as_i64()).unwrap_or(0),
        ),
        None => (String::new(), String::new(), String::new(), 0),
    }
}

fn wac_firewall_rules(ctx: &Ctx) -> Vec<String> {
    let v = crate::sys::firewall::handle(
        "firewall-list",
        &json!({"Direction": "Inbound", "Filter": "windows admin center"}),
        ctx,
    )
    .unwrap_or(json!({}));
    let items = v.get("Items").and_then(|x| x.as_array()).cloned().unwrap_or_default();
    items
        .iter()
        .filter_map(|r| {
            let dn = r.get("DisplayName").and_then(|x| x.as_str()).unwrap_or("");
            if dn.to_lowercase().contains("windows admin center") {
                Some(dn.to_string())
            } else {
                None
            }
        })
        .collect()
}

fn first_lan_ipv4(ctx: &Ctx) -> String {
    let v = crate::sys::network::handle("network-list", &json!({}), ctx).unwrap_or(json!({}));
    let adapters = v
        .get("Data")
        .and_then(|d| d.get("Adapters"))
        .and_then(|a| a.as_array())
        .cloned()
        .unwrap_or_default();
    for a in adapters {
        let ip = a.get("Ip").and_then(|x| x.as_str()).unwrap_or("");
        for part in ip.split(|c| c == ',' || c == ';' || c == ' ') {
            let p = part.trim();
            if p.is_empty() || p.starts_with("127.") || p.contains(':') {
                continue;
            }
            if p.chars().all(|c| c.is_ascii_digit() || c == '.') && p.matches('.').count() == 3 {
                return p.to_string();
            }
        }
    }
    String::new()
}

fn build_wac_status(ctx: &Ctx) -> Value {
    let probe = probe_full(ctx);
    let w = probe.get("Wac").cloned().unwrap_or(json!({}));
    let installed = bool_json(w.get("Installed"));
    let version = val_display(w.get("Version"));
    let installer_kind = val_display(w.get("InstallerKind"));
    let inno_version = val_display(w.get("InnoVersion"));
    let install_mode = val_display(w.get("InstallMode"));
    let language = val_display(w.get("Language"));
    let install_path = val_display(w.get("InstallPath"));
    let service_name = val_display(w.get("ServiceName"));
    let service_state = val_display(w.get("ServiceState"));
    let servicing = service_state == "Running";
    let port = w.get("Port").and_then(|v| v.as_i64()).unwrap_or(443) as u16;
    let port_owner = port_owner_text(port);
    let fqdn = {
        let s = val_display(w.get("EndpointFqdn"));
        if s.is_empty() {
            computer_name()
        } else {
            s
        }
    };
    let (cert_subject, cert_thumb, cert_not_after, cert_days) = if installed {
        wac_cert_info(ctx)
    } else {
        (String::new(), String::new(), String::new(), 0)
    };
    let fw_rules = if installed {
        wac_firewall_rules(ctx)
    } else {
        Vec::new()
    };
    let ip = if installed { first_lan_ipv4(ctx) } else { String::new() };
    let url_local = format!("https://127.0.0.1:{}/shell/", port);
    let url_ip = if ip.is_empty() {
        String::new()
    } else {
        format!("https://{}:{}/shell/", ip, port)
    };
    let url_host = format!("https://{}:{}/shell/", fqdn, port);
    let probe_v = if servicing {
        let (ok, code, note) = wac_http_probe(&url_local, 15);
        json!({"Ok": ok, "StatusCode": code, "Note": note, "Via": "curl"})
    } else {
        Value::Null
    };
    let services = w.get("Services").cloned().unwrap_or(json!([]));
    json!({
        "Installed": installed,
        "Version": version,
        "InstallerKind": installer_kind,
        "InnoVersion": inno_version,
        "InstallMode": install_mode,
        "Language": language,
        "InstallPath": install_path,
        "Services": services,
        "ServiceName": service_name,
        "ServiceState": service_state,
        "Servicing": servicing,
        "Port": port,
        "PortOwner": port_owner,
        "EndpointFqdn": fqdn,
        "CertSubject": cert_subject,
        "CertThumb": cert_thumb,
        "CertNotAfter": cert_not_after,
        "CertDaysLeft": cert_days,
        "FirewallRules": fw_rules,
        "Probe": probe_v,
        "UrlLocal": url_local,
        "UrlIp": url_ip,
        "UrlHost": url_host,
    })
}

fn log_wac_status(s: &Value, log: &Logger) {
    log.head("Windows Admin Center 状态");
    if !bool_json(s.get("Installed")) {
        log.warn("未安装 Windows Admin Center。");
        log.info("可以用「Windows Admin Center → 一键安装并配置」来装（需要安装包）。");
        return;
    }
    let version = val_display(s.get("Version"));
    let kind = val_display(s.get("InstallerKind"));
    let inno = val_display(s.get("InnoVersion"));
    log.ok(&format!(
        "已安装: 版本 {}   安装方式 {}",
        version,
        if kind == "Inno" {
            format!("v2 / Inno Setup {}", inno)
        } else {
            "经典 MSI".to_string()
        }
    ));
    let im = val_display(s.get("InstallMode"));
    if !im.is_empty() {
        log.info(&format!(
            "安装时选择: {}   语言: {}",
            im,
            val_display(s.get("Language"))
        ));
    }
    log.info(&format!("安装目录: {}", val_display(s.get("InstallPath"))));
    log.step("服务:");
    if let Some(arr) = s.get("Services").and_then(|v| v.as_array()) {
        for sv in arr {
            log.info(&format!(
                "  {:<38} {:<8} 启动={}",
                val_display(sv.get("Name")),
                val_display(sv.get("State")),
                val_display(sv.get("StartMode"))
            ));
        }
    }
    log.step("网关:");
    let owner = val_display(s.get("PortOwner"));
    log.info(&format!(
        "  端口 {}   监听者: {}",
        val_display(s.get("Port")),
        if owner.is_empty() { "(无人监听)" } else { &owner }
    ));
    log.info(&format!("  端点 FQDN: {}", val_display(s.get("EndpointFqdn"))));
    let cert_subject = val_display(s.get("CertSubject"));
    if !cert_subject.is_empty() {
        log.info(&format!(
            "  证书: {}   到期 {}",
            cert_subject,
            val_display(s.get("CertNotAfter"))
        ));
        let days = s.get("CertDaysLeft").and_then(|v| v.as_i64()).unwrap_or(0);
        if days < 0 {
            log.error(&format!("  证书已过期 {} 天，Web 界面会报证书错误。", -days));
        } else if days < 15 {
            log.warn(&format!("  证书还有 {} 天到期，建议尽快更换。", days));
        }
    } else {
        log.warn("  证书: 未找到（Web 界面可能无法访问）");
    }
    let fw_cnt = s.get("FirewallRules").and_then(|v| v.as_array()).map(|a| a.len()).unwrap_or(0);
    log.info(&format!("防火墙入站规则: {} 条", fw_cnt));

    log.step("连通性:");
    let servicing = bool_json(s.get("Servicing"));
    if servicing {
        if let Some(pr) = s.get("Probe").filter(|v| !v.is_null()) {
            let ok = bool_json(pr.get("Ok"));
            if ok {
                log.ok(&format!(
                    "  /shell/ 探测: HTTP {}  {}",
                    val_display(pr.get("StatusCode")),
                    val_display(pr.get("Note"))
                ));
            } else {
                log.error(&format!("  /shell/ 探测: {}", val_display(pr.get("Note"))));
            }
        } else {
            log.warn("  服务未运行，跳过探测。");
        }
    } else {
        log.warn("  服务未运行，跳过探测。");
    }
    log.step("访问地址（浏览器里打开）:");
    let url_ip = val_display(s.get("UrlIp"));
    if !url_ip.is_empty() {
        log.ok(&url_ip);
    }
    log.ok(&val_display(s.get("UrlHost")));
    log.warn("注意：入口是 /shell/，直接开根路径会看到 403；登录页本身就是 403 状态码，属正常现象。");
    log.warn("首次访问浏览器会提示自签名证书不受信任，选择继续访问即可。");
}

fn action_wac_status(ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let s = build_wac_status(ctx);
    log_wac_status(&s, log);
    Ok(())
}

fn xml_escape_misc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn register_misc_task(task_name: &str, xml: &str) -> Result<(), String> {
    let tmp = std::env::temp_dir().join(format!("scm-task-{}-{}.xml", std::process::id(), random_hex(8)));
    let mut bytes = vec![0xFFu8, 0xFEu8];
    for u in xml.encode_utf16() {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    fs::write(&tmp, &bytes).map_err(|e| format!("写入任务 XML 失败：{}", e))?;
    let out = scm_sys::process::run(
        &system32_tool("schtasks.exe"),
        &["/Create", "/TN", task_name, "/XML", &tmp.to_string_lossy(), "/F"],
        None,
        60000,
    );
    let _ = fs::remove_file(&tmp);
    if out.code == Some(0) {
        Ok(())
    } else {
        Err(out.combined().trim().to_string())
    }
}

fn build_task_xml_simple(description: &str, command: &str, arguments: &str, limit_minutes: i64) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\r\n\
<Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\r\n\
  <RegistrationInfo><Author>SCM</Author><Description>{}</Description></RegistrationInfo>\r\n\
  <Triggers></Triggers>\r\n\
  <Principals><Principal id=\"Author\"><UserId>S-1-5-18</UserId><LogonType>ServiceAccount</LogonType><RunLevel>HighestAvailable</RunLevel></Principal></Principals>\r\n\
  <Settings>\r\n\
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>\r\n\
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>\r\n\
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>\r\n\
    <AllowHardTerminate>true</AllowHardTerminate>\r\n\
    <StartWhenAvailable>true</StartWhenAvailable>\r\n\
    <AllowStartOnDemand>true</AllowStartOnDemand>\r\n\
    <Enabled>true</Enabled>\r\n\
    <Hidden>false</Hidden>\r\n\
    <ExecutionTimeLimit>PT{}M</ExecutionTimeLimit>\r\n\
    <Priority>7</Priority>\r\n\
  </Settings>\r\n\
  <Actions Context=\"Author\"><Exec><Command>{}</Command><Arguments>{}</Arguments></Exec></Actions>\r\n\
</Task>\r\n",
        xml_escape_misc(description),
        limit_minutes.max(1),
        xml_escape_misc(command),
        xml_escape_misc(arguments),
    )
}

fn action_wac_service(p: &Value, log: &Logger) -> Result<(), String> {
    let raw = arg_str(p, "Action", "1");
    let idx = raw.trim().parse::<i64>().unwrap_or(1);
    let action = match raw.trim().to_ascii_lowercase().as_str() {
        "restart" => "Restart",
        "start" => "Start",
        "stop" => "Stop",
        "auto" => "Auto",
        _ => match idx {
            2 => "Start",
            3 => "Stop",
            4 => "Auto",
            _ => "Restart",
        },
    };
    let svc = "WindowsAdminCenter";
    if !service_info(svc).exists {
        let m = format!("未找到服务 {}（可能未安装 WAC）", svc);
        log.error(&m);
        return Err(m);
    }
    let mut err: Option<String> = None;
    match action {
        "Start" => {
            let r = scm_sys::process::run("sc.exe", &["start", svc], None, 120000);
            if r.code != Some(0) && service_info(svc).state != "Running" {
                err = Some(r.combined().trim().to_string());
            }
        }
        "Stop" => {
            let _ = scm_sys::process::run("sc.exe", &["stop", svc], None, 30000);
            let deadline = Instant::now() + Duration::from_secs(120);
            while Instant::now() < deadline {
                if service_info(svc).state == "Stopped" {
                    break;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        }
        "Restart" => {
            if service_info(svc).state != "Stopped" {
                let _ = scm_sys::process::run("sc.exe", &["stop", svc], None, 30000);
                let deadline = Instant::now() + Duration::from_secs(120);
                while Instant::now() < deadline {
                    if service_info(svc).state == "Stopped" {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(500));
                }
            }
            let r = scm_sys::process::run("sc.exe", &["start", svc], None, 120000);
            if r.code != Some(0) && service_info(svc).state != "Running" {
                err = Some(r.combined().trim().to_string());
            }
        }
        "Auto" => {
            let r = scm_sys::process::run("sc.exe", &["config", svc, "start=", "auto"], None, 30000);
            if r.code != Some(0) {
                err = Some(r.combined().trim().to_string());
            }
        }
        _ => {}
    }
    if let Some(e) = err {
        let m = format!("服务操作失败: {}", e);
        log.error(&m);
        return Err(m);
    }
    std::thread::sleep(Duration::from_secs(2));
    let now = service_info(svc).state;
    log.ok(&format!("服务 {} 执行 {} 完成，当前状态: {}", svc, action, now));
    Ok(())
}

fn action_wac_open(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    let mut url = arg_str(p, "Url", "");
    let s = build_wac_status(ctx);
    if !bool_json(s.get("Installed")) {
        let m = "WAC 未安装，无法打开。";
        log.error(m);
        return Err(m.to_string());
    }
    if url.trim().is_empty() {
        url = val_display(s.get("UrlLocal"));
    }
    let browser = reg_str(HKEY_LOCAL_MACHINE, "SOFTWARE\\Classes\\http\\shell\\open\\command", "")
        .unwrap_or_default();
    if browser.trim().is_empty() {
        log.warn("这台机器没有注册默认浏览器（Server Core 正常现象），无法在本机打开。");
        log.ok(&format!("请在另一台机器的浏览器里访问: {}", url));
        let ip_url = val_display(s.get("UrlIp"));
        if !ip_url.is_empty() {
            log.ok(&format!("  或: {}", ip_url));
        }
        log.info("提示：入口是 /shell/；自签名证书需在浏览器里选择“继续访问”。");
        return Ok(());
    }
    let op = to_wide("open");
    let file = to_wide(&url);
    let r = unsafe {
        ShellExecuteW(
            0,
            op.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
        )
    };
    if (r as isize) > 32 {
        log.ok(&format!("已在默认浏览器打开: {}", url));
        Ok(())
    } else {
        log.warn(&format!("打开浏览器失败: ShellExecuteW 返回 {}", r as isize));
        Ok(())
    }
}

fn find_wac_installer(ctx: &Ctx) -> String {
    let mut dirs: Vec<PathBuf> = vec![ctx.root.clone(), ctx.join("payload"), ctx.join("setup")];
    let mut cands: Vec<(u64, String)> = Vec::new();
    for d in dirs.drain(..) {
        if !d.exists() {
            continue;
        }
        if let Ok(rd) = fs::read_dir(&d) {
            for e in rd.flatten() {
                let p = e.path();
                if !p.is_file() {
                    continue;
                }
                let name = e.file_name().to_string_lossy().to_ascii_lowercase();
                if (name.contains("admincenter") && name.ends_with(".exe"))
                    || (name.contains("admincenter") && name.ends_with(".msi"))
                {
                    let len = e.metadata().map(|m| m.len()).unwrap_or(0);
                    cands.push((len, p.to_string_lossy().into_owned()));
                }
            }
        }
    }
    cands.sort_by(|a, b| b.0.cmp(&a.0));
    for (len, path) in cands {
        if len > 5 * 1024 * 1024 {
            return path;
        }
    }
    String::new()
}

fn save_wac_installer(ctx: &Ctx, log: &Logger) -> String {
    let url = "https://aka.ms/WACDownload";
    let payload = ctx.join("payload");
    let _ = fs::create_dir_all(&payload);
    log.step("本地没有安装包，尝试从官方地址下载...");
    let t = "60";
    let head = scm_sys::process::run(
        &curl_exe(),
        &[
            "-sIL",
            "--max-time",
            t,
            "--retry",
            "3",
            "--retry-delay",
            "2",
            "--retry-all-errors",
            url,
        ],
        None,
        120000,
    );
    let mut file_name = String::new();
    let mut total: u64 = 0;
    for line in head.stdout.lines() {
        let low = line.to_ascii_lowercase();
        if low.starts_with("content-disposition:") {
            if let Some(pos) = low.find("filename=") {
                let rest = line[pos + "filename=".len()..].trim();
                let rest = rest.trim_matches('"').trim_end_matches(';').trim().trim_matches('"');
                if !rest.is_empty() {
                    file_name = rest.to_string();
                }
            }
        } else if low.starts_with("content-length:") {
            if let Ok(v) = line[15..].trim().parse::<u64>() {
                if v > total {
                    total = v;
                }
            }
        }
    }
    if total == 0 {
        log.warn("  拿不到下载信息（网络不通或被代理拦截），仍尝试直接下载。");
    }
    if file_name.is_empty() {
        file_name = "WindowsAdminCenter.exe".to_string();
    }
    let dest = payload.join(&file_name);
    if dest.exists() {
        let have = fs::metadata(&dest).map(|m| m.len()).unwrap_or(0);
        if total > 0 && have == total {
            log.ok(&format!("  已存在完整安装包，跳过下载: {}", dest.to_string_lossy()));
            return dest.to_string_lossy().into_owned();
        }
        if total == 0 && have > 5 * 1024 * 1024 {
            log.ok(&format!("  已存在安装包且大于 5 MB，跳过下载: {}", dest.to_string_lossy()));
            return dest.to_string_lossy().into_owned();
        }
    }
    log.info(&format!("  地址: {}", url));
    if total > 0 {
        log.info(&format!(
            "  保存到: {}（{:.1} MB）",
            dest.to_string_lossy(),
            total as f64 / 1048576.0
        ));
    } else {
        log.info(&format!("  保存到: {}", dest.to_string_lossy()));
    }
    let dest_s = dest.to_string_lossy().into_owned();
    let r = scm_sys::process::run(
        &curl_exe(),
        &[
            "-L",
            "--fail",
            "--retry",
            "3",
            "--retry-delay",
            "3",
            "--retry-all-errors",
            "-s",
            "-S",
            "-o",
            &dest_s,
            url,
        ],
        None,
        1_800_000,
    );
    if r.code != Some(0) {
        log.error(&format!("  下载失败: {}", r.combined().trim()));
        return String::new();
    }
    let size = fs::metadata(&dest).map(|m| m.len()).unwrap_or(0);
    if size < 5 * 1024 * 1024 {
        log.error(&format!("  下载结果不可用: 文件 {:.1} MB。", size as f64 / 1048576.0));
        return String::new();
    }
    if total > 0 && size != total {
        log.error(&format!(
            "  下载不完整: {:.1} / {:.1} MB，请重试。",
            size as f64 / 1048576.0,
            total as f64 / 1048576.0
        ));
        return String::new();
    }
    log.ok(&format!(
        "  下载完成: {}（{:.1} MB）",
        dest.to_string_lossy(),
        size as f64 / 1048576.0
    ));
    dest_s
}

fn ensure_wac_firewall(ctx: &Ctx, port: u16, log: &Logger) -> bool {
    let existing = wac_firewall_rules(ctx);
    if !existing.is_empty() {
        log.ok("防火墙规则已存在，跳过。");
        return true;
    }
    let v = crate::sys::firewall::handle(
        "firewall-port",
        &json!({
            "Name": "Windows Admin Center",
            "Port": port.to_string(),
            "Protocol": "TCP",
            "RuleAction": "Allow",
            "Profile": "Any"
        }),
        ctx,
    )
    .unwrap_or(json!({}));
    let err = v.get("Error").and_then(|x| x.as_str()).unwrap_or("");
    if err.is_empty() {
        log.ok(&format!("已添加防火墙入站规则: TCP {}", port));
        true
    } else {
        log.warn(&format!("添加防火墙规则失败: {}", err));
        false
    }
}

fn action_wac_install(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let dry = arg_bool(p, "DryRun", false);
    let installer_in = arg_str(p, "InstallerPath", "").trim().trim_matches('"').to_string();
    let port: u16 = arg_str(p, "Port", "443").trim().parse().unwrap_or(443);
    let force = arg_bool(p, "Force", false);
    let no_download = arg_bool(p, "NoDownload", false);
    let skip_firewall = arg_bool(p, "SkipFirewall", false);
    let no_autostart = arg_bool(p, "NoAutoStart", false);
    let skip_verify = arg_bool(p, "SkipVerify", false);

    log.head("Windows Admin Center 一键安装并配置");

    let status = build_wac_status(ctx);
    if bool_json(status.get("Installed")) && !force {
        log.warn(&format!(
            "检测到已安装版本 {}（安装目录 {}）。",
            val_display(status.get("Version")),
            val_display(status.get("InstallPath"))
        ));
        log.warn("为避免破坏现有配置，本次不做安装。");
        log.info("如需覆盖安装，请用 -Force；如需升级，建议用 WAC 自带的更新机制或先卸载。");
        log_wac_status(&status, log);
        return Ok(());
    }

    let explicit = !installer_in.is_empty();
    if explicit && !Path::new(&installer_in).exists() {
        let m = format!("指定的安装包不存在: {}", installer_in);
        log.error(&m);
        return Err(m);
    }
    let mut installer = if explicit {
        installer_in.clone()
    } else {
        find_wac_installer(ctx)
    };
    let mut will_download = false;
    if installer.is_empty() && !no_download {
        if dry {
            will_download = true;
        } else {
            installer = save_wac_installer(ctx, log);
        }
    }
    if !will_download && (installer.is_empty() || !Path::new(&installer).exists()) {
        log.error("没有找到安装包。");
        if no_download {
            log.info("已指定不自动下载。请把 WindowsAdminCenter.msi（经典版）或 WindowsAdminCenter.exe（v2 安装器）放到工具目录、payload 或 setup 子目录，或用 -InstallerPath 指定。");
        } else {
            log.info("自动下载也未成功。可手工从 https://aka.ms/WACDownload 下载后放到工具目录，再用 -InstallerPath 指定。");
        }
        return Err("没有找到 WAC 安装包。".to_string());
    }

    let mut is_msi = false;
    let mut item_size: u64 = 0;
    if will_download {
        log.dry("本地没有安装包，将先从 https://aka.ms/WACDownload 下载（约 140 MB），再静默安装。");
    } else {
        let pth = Path::new(&installer);
        item_size = fs::metadata(pth).map(|m| m.len()).unwrap_or(0);
        is_msi = pth
            .extension()
            .map(|e| e.eq_ignore_ascii_case("msi"))
            .unwrap_or(false);
        log.ok(&format!(
            "安装包: {}（{:.1} MB）",
            installer,
            item_size as f64 / 1048576.0
        ));
        log.info(&format!(
            "类型判定: {}",
            if is_msi {
                "MSI（经典版，用 msiexec + SME_ 参数）"
            } else {
                "可执行安装器（v2 / Inno Setup，用 /VERYSILENT 参数）"
            }
        ));
        if !is_msi && port != 443 {
            log.warn(&format!(
                "v2 安装器的“快速设置”固定使用 443 端口；你指定了 {}，该值在 v2 静默安装下不生效。",
                port
            ));
            log.warn("如需自定义端口，请改用交互式安装或手工修改 Service\\appsettings.json。");
        }
    }

    log.step("前置检查:");
    let mut blocking = false;
    if !is_admin() {
        log.error("  当前不是管理员，无法安装。");
        blocking = true;
    } else {
        log.ok("  管理员权限: 是");
    }
    let free_gb = {
        use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        let root = to_wide("C:\\");
        let mut avail: u64 = 0;
        let ok = unsafe {
            GetDiskFreeSpaceExW(root.as_ptr(), &mut avail, std::ptr::null_mut(), std::ptr::null_mut())
        };
        if ok != 0 {
            (avail as f64 / 1073741824.0 * 10.0).round() / 10.0
        } else {
            0.0
        }
    };
    if free_gb < 5.0 {
        log.warn(&format!("  C: 可用空间仅 {} GB，建议至少 5 GB。", free_gb));
    } else {
        log.ok(&format!("  C: 可用空间 {} GB", free_gb));
    }
    let owner = port_owner_text(port);
    if !owner.is_empty() {
        if owner.to_lowercase().starts_with("windowsadmincenter") {
            log.info(&format!(
                "  端口 {} 已由 WAC 自己占用（覆盖安装时会短暂释放）",
                port
            ));
        } else {
            log.error(&format!(
                "  端口 {} 已被 {} 占用，安装后网关将无法监听，请先释放或改用其他端口。",
                port, owner
            ));
            blocking = true;
        }
    } else {
        log.ok(&format!("  端口 {} 空闲", port));
    }
    if blocking {
        log.error("前置检查未通过，已中止。");
        return Err("WAC 安装前置检查未通过。".to_string());
    }

    if dry {
        log.dry("--- 预览模式，不实际安装 ---");
        if will_download {
            log.dry("将执行: 下载完成后的安装器 /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /SP- /LOG=<日志>");
        } else if is_msi {
            log.dry(&format!(
                "将执行: msiexec /i \"{}\" /qn /L*v <日志> SME_PORT={} SSL_CERTIFICATE_OPTION=generate RESTART_WINRM=0",
                installer, port
            ));
        } else {
            log.dry(&format!(
                "将执行: \"{}\" /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /SP- /LOG=<日志>",
                installer
            ));
        }
        log.dry("将通过 SYSTEM 计划任务执行（安装会重启 WinRM，必须脱离当前会话）。");
        if !skip_firewall {
            log.dry(&format!("将确保防火墙放行 TCP {}", port));
        }
        if !skip_verify {
            log.dry("将验证服务状态与 /shell/ 可达性，并输出访问地址。");
        }
        return Ok(());
    }

    // 真实安装：生成 SYSTEM worker cmd，通过计划任务执行
    let log_dir = ctx.logs_dir().join("wac");
    let _ = fs::create_dir_all(&log_dir);
    let stamp = stamp_compact();
    let setup_log = log_dir.join(format!("wac-setup-{}.log", stamp));
    let elev_dir = ctx.logs_dir().join("elevated");
    let _ = fs::create_dir_all(&elev_dir);
    let worker = elev_dir.join(format!(
        "worker-WacInstall-{}-{}.cmd",
        stamp,
        random_hex(8)
    ));
    let worker_log = worker.with_extension("log");
    let result_file = worker.with_extension("result");
    let want_fw = !skip_firewall;
    let want_auto = !no_autostart;
    let exe_s = installer.clone();
    let exe_low = exe_s.to_ascii_lowercase();
    let setup_log_s = setup_log.to_string_lossy().into_owned();
    let worker_log_s = worker_log.to_string_lossy().into_owned();
    let result_s = result_file.to_string_lossy().into_owned();
    let mut lines: Vec<String> = vec![
        "@echo off".to_string(),
        "setlocal".to_string(),
    ];
    if exe_low.ends_with(".msi") {
        lines.push(format!(
            "msiexec.exe /i \"{}\" /qn /norestart /L*v \"{}\" SME_PORT={} SSL_CERTIFICATE_OPTION=generate RESTART_WINRM=0 >> \"{}\" 2>&1",
            exe_s, setup_log_s, port, worker_log_s
        ));
    } else {
        lines.push(format!(
            "\"{}\" /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /SP- /LOG=\"{}\" >> \"{}\" 2>&1",
            exe_s, setup_log_s, worker_log_s
        ));
    }
    lines.push("set \"EC=%ERRORLEVEL%\"".to_string());
    if want_fw {
        lines.push(format!("netsh advfirewall firewall show rule name=\"Windows Admin Center\" >nul 2>&1 || netsh advfirewall firewall add rule name=\"Windows Admin Center\" dir=in action=allow protocol=TCP localport={} >> \"{}\" 2>&1", port, worker_log_s));
    }
    if want_auto {
        lines.push("sc config WindowsAdminCenter start= auto >> \"".to_string() + &worker_log_s + "\" 2>&1");
        lines.push("sc query WindowsAdminCenter | find /i \"RUNNING\" >nul 2>&1 || sc start WindowsAdminCenter >> \"".to_string() + &worker_log_s + "\" 2>&1");
    }
    lines.push(format!("echo EXITCODE=%EC%> \"{}\"", result_s));
    let worker_body = lines.join("\r\n") + "\r\n";
    if let Err(e) = write_bytes(&worker, worker_body.as_bytes()) {
        log.error(&format!("生成安装 worker 失败: {}", e));
        return Err(e);
    }
    let task_name = "GuiReadyElevated-WacInstall";
    let _ = scm_sys::process::run(&system32_tool("schtasks.exe"), &["/Delete", "/TN", task_name, "/F"], None, 30000);
    let arg_line = format!("/c \"{}\"", worker.to_string_lossy());
    let xml = build_task_xml_simple(
        "SCM WAC Install",
        &system32_tool("cmd.exe"),
        &arg_line,
        90,
    );
    log.step("开始安装（通过 SYSTEM 计划任务，安装会重启 WinRM，这是预期行为）...");
    if let Err(e) = register_misc_task(task_name, &xml) {
        let m = format!("创建计划任务失败: {}", e);
        log.error(&m);
        let _ = fs::remove_file(&worker);
        return Err(m);
    }
    let _ = scm_sys::process::run(&system32_tool("schtasks.exe"), &["/Run", "/TN", task_name], None, 30000);
    let deadline = Instant::now() + Duration::from_secs(3600);
    let mut last_note = String::new();
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_secs(5));
        if result_file.exists() {
            break;
        }
        let st = service_info(task_name).state;
        let lsize = fs::metadata(&worker_log).map(|m| m.len()).unwrap_or(0);
        let note = format!("任务状态={}  日志={} 字节", st, lsize);
        if note != last_note {
            log.info(&format!("  {}", note));
            last_note = note;
        }
    }
    let result_text = fs::read_to_string(&result_file).unwrap_or_default();
    let wlog = fs::read_to_string(&worker_log).unwrap_or_else(|_| {
        fs::read(&worker_log).map(|b| decode_ansi(&b)).unwrap_or_default()
    });
    if !wlog.trim().is_empty() {
        for l in wlog.lines() {
            if !l.trim().is_empty() {
                log.info(&format!("  {}", l.trim()));
            }
        }
    }
    log.info(&format!("计划任务结果: {}", result_text.trim()));
    let _ = scm_sys::process::run(&system32_tool("schtasks.exe"), &["/Delete", "/TN", task_name, "/F"], None, 30000);
    let _ = fs::remove_file(&worker);
    let _ = fs::remove_file(&worker_log);
    let _ = fs::remove_file(&result_file);

    let exit_code = Regex::new(r"EXITCODE=(-?\d+)")
        .ok()
        .and_then(|re| re.captures(&result_text))
        .and_then(|c| c.get(1))
        .and_then(|m| m.as_str().parse::<i32>().ok());
    if let Some(code) = exit_code {
        if code == 0 {
            log.ok("安装器返回 0，安装成功。");
        } else if code == 3010 {
            log.warn("安装器返回 3010，需要重启才能完成。");
        } else if code == 1641 {
            log.warn("安装器返回 1641，已发起重启。");
        } else {
            log.error(&format!(
                "安装器返回 {}，安装可能失败。安装日志: {}",
                code,
                setup_log.to_string_lossy()
            ));
        }
    } else {
        log.warn(&format!(
            "未能取得安装器退出码。安装器日志: {}",
            setup_log.to_string_lossy()
        ));
    }

    log.step("后置配置:");
    if !skip_firewall {
        let _ = ensure_wac_firewall(ctx, port, log);
    }
    if !no_autostart {
        let svc = service_info("WindowsAdminCenter");
        if svc.exists {
            let r = scm_sys::process::run("sc.exe", &["config", "WindowsAdminCenter", "start=", "auto"], None, 30000);
            if r.code == Some(0) {
                log.ok("已设为自动启动。");
            } else {
                log.warn(&format!("设置自启失败: {}", r.combined().trim()));
            }
            if service_info("WindowsAdminCenter").state != "Running" {
                let r = scm_sys::process::run("sc.exe", &["start", "WindowsAdminCenter"], None, 120000);
                if r.code == Some(0) {
                    log.ok("已启动服务。");
                } else {
                    log.warn(&format!("启动服务失败: {}", r.combined().trim()));
                }
            }
        } else {
            log.warn("未找到 WindowsAdminCenter 服务，安装可能未完成。");
        }
    }

    if !skip_verify {
        log.step("等待服务就绪...");
        let url = format!("https://127.0.0.1:{}/shell/", port);
        let mut ok = false;
        for i in 1..=12 {
            std::thread::sleep(Duration::from_secs(10));
            let (pok, code, note) = wac_http_probe(&url, 10);
            log.info(&format!("  第 {} 次探测: HTTP {}  {}", i, code, note));
            if pok {
                ok = true;
                break;
            }
        }
        if ok {
            log.ok("网关已就绪。");
        } else {
            log.warn("仍未探测到网关响应，请稍后用“状态检查”再看一次。");
        }
    }

    log.info("");
    let after = build_wac_status(ctx);
    log_wac_status(&after, log);
    Ok(())
}

// ============================================================ 10. 终端美化

const CONSOLE_FONT_FACE: &str = "MesloLGS NF";
const CONSOLE_TAG: &str = "ServerCoreManager console theme";

struct ConsoleAssets {
    dir: String,
    fonts: Vec<String>,
    posh: String,
    fastfetch: String,
    theme: String,
    themes_dir: String,
    themes: Vec<String>,
    font_script: String,
    launcher: String,
    missing: Vec<String>,
}

fn console_root(ctx: &Ctx) -> PathBuf {
    ctx.join("bin")
}

fn find_console_assets(ctx: &Ctx, override_dir: Option<&str>) -> ConsoleAssets {
    let mut dirs: Vec<String> = Vec::new();
    if let Some(d) = override_dir {
        if !d.trim().is_empty() && Path::new(d).is_dir() {
            dirs.push(d.to_string());
        }
    }
    for c in [
        ctx.join("setup\\console"),
        ctx.join("payload"),
        ctx.join("setup"),
        ctx.root.clone(),
    ] {
        if c.is_dir() {
            let s = c.to_string_lossy().into_owned();
            if !dirs.iter().any(|x| x.eq_ignore_ascii_case(&s)) {
                dirs.push(s);
            }
        }
    }
    let mut o = ConsoleAssets {
        dir: String::new(),
        fonts: Vec::new(),
        posh: String::new(),
        fastfetch: String::new(),
        theme: String::new(),
        themes_dir: String::new(),
        themes: Vec::new(),
        font_script: String::new(),
        launcher: String::new(),
        missing: Vec::new(),
    };
    for d in &dirs {
        let rd = match fs::read_dir(d) {
            Ok(r) => r,
            Err(_) => continue,
        };
        let mut files: Vec<(String, String)> = rd
            .flatten()
            .filter(|e| e.path().is_file())
            .map(|e| {
                (
                    e.file_name().to_string_lossy().into_owned(),
                    e.path().to_string_lossy().into_owned(),
                )
            })
            .collect();
        files.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
        for (name, full) in files {
            let low = name.to_lowercase();
            if low.ends_with(".ttf") {
                o.fonts.push(full);
                if o.dir.is_empty() {
                    o.dir = d.clone();
                }
            } else if o.posh.is_empty()
                && (low.starts_with("oh-my-posh") || low.starts_with("posh-windows"))
                && low.ends_with(".exe")
            {
                o.posh = full;
                if o.dir.is_empty() {
                    o.dir = d.clone();
                }
            } else if o.fastfetch.is_empty() && low.starts_with("fastfetch") && low.ends_with(".exe") {
                o.fastfetch = full;
                if o.dir.is_empty() {
                    o.dir = d.clone();
                }
            } else if o.theme.is_empty() && low.ends_with(".omp.json") {
                o.theme = full;
                if o.dir.is_empty() {
                    o.dir = d.clone();
                }
            } else if o.font_script.is_empty() && low == "set-scmconsolefont.ps1" {
                o.font_script = full;
            } else if o.launcher.is_empty() && low == "scm-term.cmd" {
                o.launcher = full;
            }
        }
    }
    if !o.dir.is_empty() {
        let td = Path::new(&o.dir).join("themes");
        if td.is_dir() {
            o.themes_dir = td.to_string_lossy().into_owned();
            if let Ok(rd) = fs::read_dir(&td) {
                let mut th: Vec<(String, String)> = rd
                    .flatten()
                    .filter(|e| e.path().is_file())
                    .filter_map(|e| {
                        let n = e.file_name().to_string_lossy().into_owned();
                        if n.to_lowercase().ends_with(".omp.json") {
                            Some((n, e.path().to_string_lossy().into_owned()))
                        } else {
                            None
                        }
                    })
                    .collect();
                th.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
                o.themes = th.into_iter().map(|(_, p)| p).collect();
            }
        }
    }
    if o.fonts.is_empty() {
        o.missing.push("MesloLGS NF 的 ttf 字体文件（*.ttf）".to_string());
    }
    if o.posh.is_empty() {
        o.missing.push("oh-my-posh.exe".to_string());
    }
    if o.theme.is_empty() {
        o.missing.push("oh-my-posh 主题（*.omp.json）".to_string());
    }
    if o.font_script.is_empty() {
        o.missing.push("Set-ScmConsoleFont.ps1".to_string());
    }
    if o.launcher.is_empty() {
        o.missing.push("scm-term.cmd".to_string());
    }
    o
}

fn console_font_status() -> (bool, String) {
    let fonts_key = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Fonts";
    let mut found = false;
    if let Some(k) = reg_key(HKEY_LOCAL_MACHINE, fonts_key) {
        for (n, _) in k.enum_values().flatten() {
            if n.to_lowercase().contains("meslolgs nf") {
                found = true;
                break;
            }
        }
    }
    if !found {
        if let Ok(rd) = fs::read_dir(Path::new(&windir()).join("Fonts")) {
            for e in rd.flatten() {
                let n = e.file_name().to_string_lossy().to_lowercase();
                if n.starts_with("meslolgs nf") && n.ends_with(".ttf") {
                    found = true;
                    break;
                }
            }
        }
    }
    if found {
        (true, "字体已安装且可解析".to_string())
    } else {
        (false, "字体族未安装（或名字不对）".to_string())
    }
}

fn console_font_keys() -> (Vec<String>, bool) {
    let ttf = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Console\\TrueTypeFont";
    let link = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\FontLink\\SystemLink";
    let mut keys = Vec::new();
    if let Some(k) = reg_key(HKEY_LOCAL_MACHINE, ttf) {
        for (n, _) in k.enum_values().flatten() {
            if let Some(v) = reg_str(HKEY_LOCAL_MACHINE, ttf, &n) {
                if v.eq_ignore_ascii_case(CONSOLE_FONT_FACE) {
                    keys.push(n);
                }
            }
        }
    }
    let linked = reg_value_names(HKEY_LOCAL_MACHINE, link)
        .iter()
        .any(|n| n.eq_ignore_ascii_case(CONSOLE_FONT_FACE));
    (keys, linked)
}

fn user_documents() -> PathBuf {
    if let Ok(p) = std::env::var("USERPROFILE") {
        if !p.trim().is_empty() {
            return PathBuf::from(p).join("Documents");
        }
    }
    let drive = std::env::var("HOMEDRIVE").unwrap_or_else(|_| "C:".to_string());
    let path = std::env::var("HOMEPATH").unwrap_or_default();
    PathBuf::from(format!("{}{}", drive, path)).join("Documents")
}

fn console_profile_paths() -> Vec<PathBuf> {
    let docs = user_documents();
    vec![
        docs.join("WindowsPowerShell").join("profile.ps1"),
        docs.join("PowerShell").join("profile.ps1"),
    ]
}

fn current_hook_profile_path() -> PathBuf {
    user_documents().join("WindowsPowerShell").join("profile.ps1")
}

fn read_text_lossy(p: &Path) -> String {
    match fs::read(p) {
        Ok(b) => {
            let b = if b.starts_with(&[0xEF, 0xBB, 0xBF]) { &b[3..] } else { &b[..] };
            String::from_utf8_lossy(b).into_owned()
        }
        Err(_) => String::new(),
    }
}

fn console_profile_hooked() -> (String, bool) {
    let p = current_hook_profile_path();
    let ps = p.to_string_lossy().into_owned();
    if p.exists() {
        let txt = read_text_lossy(&p);
        (ps, txt.contains(CONSOLE_TAG))
    } else {
        (ps, false)
    }
}

struct Ps7Info {
    installed: bool,
    exe: String,
    dir: String,
    version: String,
}

fn ps7_paths() -> Ps7Info {
    let mut cands: Vec<String> = Vec::new();
    cands.push(Path::new(&program_files()).join("PowerShell\\7\\pwsh.exe").to_string_lossy().into_owned());
    if let Ok(pf86) = std::env::var("ProgramFiles(x86)") {
        if !pf86.trim().is_empty() {
            cands.push(Path::new(&pf86).join("PowerShell\\7\\pwsh.exe").to_string_lossy().into_owned());
        }
    }
    if let Ok(path) = std::env::var("PATH") {
        for d in path.split(';') {
            let d = d.trim();
            if d.is_empty() {
                continue;
            }
            let p = Path::new(d).join("pwsh.exe");
            if p.exists() {
                cands.push(p.to_string_lossy().into_owned());
                break;
            }
        }
    }
    for c in cands {
        if Path::new(&c).exists() {
            let dir = Path::new(&c)
                .parent()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default();
            let r = scm_sys::process::run(
                &c,
                &["-NoProfile", "-Command", "$PSVersionTable.PSVersion.ToString()"],
                None,
                15000,
            );
            let ver = r
                .stdout
                .lines()
                .map(|l| l.trim())
                .find(|l| !l.is_empty())
                .unwrap_or("")
                .to_string();
            return Ps7Info {
                installed: true,
                exe: c,
                dir,
                version: ver,
            };
        }
    }
    Ps7Info {
        installed: false,
        exe: String::new(),
        dir: String::new(),
        version: String::new(),
    }
}

fn all_users_profile_paths() -> Vec<PathBuf> {
    let mut out = Vec::new();
    let ps51 = Path::new(&windir())
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("profile.ps1");
    out.push(ps51);
    let p7 = ps7_paths();
    if p7.installed && !p7.dir.is_empty() {
        let p = Path::new(&p7.dir).join("profile.ps1");
        if !out.iter().any(|x| x == &p) {
            out.push(p);
        }
    }
    out
}

fn console_profile_block(ctx: &Ctx) -> String {
    let bin = console_root(ctx);
    let omp_cache = bin.join("omp-init.ps1").to_string_lossy().into_owned();
    let posh = bin.join("oh-my-posh.exe").to_string_lossy().into_owned();
    let theme = bin.join("theme.omp.json").to_string_lossy().into_owned();
    let block = r#"
# --- __TAG__ (managed block) ---
# 入口提示统一由 AllUsersAllHosts profile 显示（见 Set-GuiReadyConsoleAllUsersWelcome）。
# 这里只放 oh-my-posh 初始化 —— 两个 profile 各显示一遍会造成提示重复（实测被用户抓到）。
# 优先用安装时缓存好的 omp-init.ps1：省掉每次启动都调一次 oh-my-posh.exe（实测 0.3~0.6s）。
if (Test-Path '__OMPINIT__') {
    try { . '__OMPINIT__' } catch {
        Write-Host ('[scm] oh-my-posh 初始化失败，已回退默认提示符: ' + $_.Exception.Message) -ForegroundColor Yellow
    }
} elseif (Test-Path '__POSH__') {
    try {
        $ompInit = & '__POSH__' init pwsh --config '__THEME__' 2>$null
        if ($ompInit) { $ompInit | Invoke-Expression }
    } catch {
        Write-Host ('[scm] oh-my-posh 初始化失败，已回退默认提示符: ' + $_.Exception.Message) -ForegroundColor Yellow
    }
}
# --- end managed block ---

"#;
    block
        .replace("__TAG__", CONSOLE_TAG)
        .replace("__OMPINIT__", &omp_cache)
        .replace("__POSH__", &posh)
        .replace("__THEME__", &theme)
}

fn exec_policy_blocked() -> bool {
    let sources: [(winreg::HKEY, &str); 4] = [
        (HKEY_LOCAL_MACHINE, "SOFTWARE\\Policies\\Microsoft\\Windows\\PowerShell\\ExecutionPolicy"),
        (HKEY_CURRENT_USER, "SOFTWARE\\Policies\\Microsoft\\Windows\\PowerShell\\ExecutionPolicy"),
        (HKEY_CURRENT_USER, "Software\\Microsoft\\PowerShell\\1\\ShellIds\\Microsoft.PowerShell"),
        (HKEY_LOCAL_MACHINE, "Software\\Microsoft\\PowerShell\\1\\ShellIds\\Microsoft.PowerShell"),
    ];
    for (root, path) in sources {
        if let Some(v) = reg_str(root, path, "ExecutionPolicy") {
            let t = v.trim();
            if t.eq_ignore_ascii_case("Restricted") || t.eq_ignore_ascii_case("AllSigned") {
                return true;
            }
            if !t.is_empty() && !t.eq_ignore_ascii_case("Undefined") {
                return false;
            }
        }
    }
    true
}

fn enable_profile_loading(ctx: &Ctx, log: &Logger) -> bool {
    if !exec_policy_blocked() {
        return true;
    }
    let cur = "Software\\Microsoft\\PowerShell\\1\\ShellIds\\Microsoft.PowerShell";
    log.warn("当前执行策略会拒绝加载 PowerShell profile（生效值 Restricted / AllSigned），美化提示符不会生效。");
    let old = reg_str(HKEY_CURRENT_USER, cur, "ExecutionPolicy").unwrap_or_else(|| "Undefined".to_string());
    let rec = ctx.backup_dir().join("console-executionpolicy.txt");
    if !rec.exists() {
        let _ = write_text_utf8(&rec, &old);
    }
    match reg_set_str(HKEY_CURRENT_USER, cur, "ExecutionPolicy", "RemoteSigned") {
        Ok(()) => {
            log.ok(&format!(
                "已把「当前用户」执行策略设为 RemoteSigned（原值: {}；只影响当前用户、不需要管理员）。",
                old
            ));
            true
        }
        Err(e) => {
            if !exec_policy_blocked() {
                log.ok(&format!(
                    "已把「当前用户」执行策略设为 RemoteSigned（原值: {}；只影响当前用户、不需要管理员）。",
                    old
                ));
                log.info(&format!("  设置时报告「{}」，但实测生效值已经改过来了。", e));
                true
            } else {
                log.error("设置执行策略失败，请手动执行：Set-ExecutionPolicy -Scope CurrentUser RemoteSigned");
                log.error(&format!("  原因: {}", e));
                false
            }
        }
    }
}

fn profile_filter_lines(cur: &str, remove: bool) -> Vec<String> {
    // 去掉历史 managed 块与孤儿残留行
    let orphan_re = Regex::new(r"^\s*\.Exception\.Message\).*ForegroundColor\s+Yellow\s*$").ok();
    let mut keep = Vec::new();
    let mut in_block = false;
    for ln in cur.split('\n') {
        let line = ln.trim_end_matches('\r');
        if line.contains(CONSOLE_TAG) {
            in_block = true;
            continue;
        }
        if in_block {
            if line.contains("# --- end managed block ---") {
                in_block = false;
            }
            continue;
        }
        if line.contains("[Console]::IsOutputRedirected")
            || line.contains("[scm] oh-my-posh 初始化失败")
            || line.contains("init pwsh --config")
            || line.contains("# --- end managed block ---")
            || orphan_re.as_ref().map(|r| r.is_match(line)).unwrap_or(false)
        {
            continue;
        }
        let _ = remove;
        keep.push(line.to_string());
    }
    keep
}

fn write_console_profile_hook(ctx: &Ctx, log: &Logger, remove: bool, quiet: bool) -> Vec<String> {
    if !remove {
        let _ = enable_profile_loading(ctx, log);
    }
    let block = console_profile_block(ctx);
    let mut done = Vec::new();
    for p in console_profile_paths() {
        let ps = p.to_string_lossy().into_owned();
        if let Some(parent) = p.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let cur = if p.exists() { read_text_lossy(&p) } else { String::new() };
        if remove {
            let keep = profile_filter_lines(&cur, true);
            let new = keep.join("\r\n").trim_end_matches(['\r', '\n']).to_string()
                + if keep.is_empty() { "" } else { "" };
            let new_cmp = new.trim_end_matches(['\r', '\n']).to_string();
            let cur_cmp = cur.trim_end_matches(['\r', '\n']).to_string();
            if new_cmp != cur_cmp {
                let out = if new_cmp.is_empty() { String::new() } else { format!("{}\r\n", new_cmp) };
                if write_text_utf8_bom(&p, &out).is_ok() {
                    done.push(format!("已移除 {}", ps));
                } else {
                    done.push(format!("失败 {}: 写入失败", ps));
                }
            }
        } else {
            let keep = profile_filter_lines(&cur, false);
            let joined = keep.join("\r\n").trim_end_matches(['\r', '\n']).to_string();
            let new = format!(
                "{}\r\n{}\r\n",
                joined,
                block.trim_end_matches(['\r', '\n'])
            );
            if new != cur {
                if write_text_utf8_bom(&p, &new).is_ok() {
                    done.push(format!("已写入/更新 {}", ps));
                } else {
                    done.push(format!("失败 {}: 写入失败", ps));
                }
            } else {
                done.push(format!("已是最新 {}", ps));
            }
        }
    }
    if !quiet {
        for d in &done {
            log.ok(&format!("profile: {}", d));
        }
    }
    done
}

fn console_welcome_cmd_text() -> String {
    let esc = '\u{1b}';
    let bat = format!(
        "@echo off\r\n\
rem ServerCoreManager: welcome note for interactive cmd (managed by ServerCoreManager)\r\n\
rem --force: called by the \"cls\" doskey macro - always print, skip the guards below\r\n\
if \"%~1\"==\"--force\" goto :show\r\n\
rem guard: AutoRun runs for every new cmd instance - this flag makes sure it runs only once\r\n\
if defined SCM_WELCOME_DONE exit /b 0\r\n\
set SCM_WELCOME_DONE=1\r\n\
rem stay silent for non-interactive calls (cmd /c ...) - no pipes, no external commands\r\n\
set \"SCM_CL=%CMDCMDLINE:\"=%\"\r\n\
if not \"%SCM_CL:/c=%\"==\"%SCM_CL%\" exit /b 0\r\n\
rem make \"cls\" print the note again: doskey macros are per-process, so register on every start\r\n\
rem (must stay freestanding - no pipe, no external command, or AutoRun recursion comes back)\r\n\
doskey cls=cls `$T \"%~f0\" --force >nul 2>&1\r\n\
:show\r\n\
echo.\r\n\
rem 两个入口各自独立判断，有几个提示几个 —— 与 PowerShell 侧的 profile 用的是同一套规则。\r\n\
rem 一律用 if exist 这个 cmd 内建判断 —— 不能用 where/find 之类的**外部命令或管道**，\r\n\
rem 否则 AutoRun 会拉起子进程（历史上踩过 cmd 递归把机器拖死）。\r\n\
if exist \"%SystemRoot%\\System32\\sconfig.cmd\"  echo   {esc}[93m输入 \"Sconfig\" 返回服务器菜单{esc}[0m\r\n\
rem \"scm\" 默认装在 System32（由「一行命令安装」写入）。\r\n\
if exist \"%SystemRoot%\\System32\\scm.cmd\"      echo   {esc}[93m输入 \"scm\" 打开 GUI 工具{esc}[0m\r\n\
echo.\r\n",
        esc = esc
    );
    bat
}

fn set_console_welcome(ctx: &Ctx, log: &Logger, remove: bool, quiet: bool) -> bool {
    let setup_dir = ctx.join("setup\\console");
    let welcome = setup_dir.join("scm-welcome.cmd");
    let cp_path = "Software\\Microsoft\\Command Processor";
    let mut ok = true;
    if remove {
        let old = reg_str(HKEY_CURRENT_USER, cp_path, "AutoRun").unwrap_or_default();
        if old.to_lowercase().contains("scm-welcome.cmd") {
            let _ = reg_delete_value(HKEY_CURRENT_USER, cp_path, "AutoRun");
            if !quiet {
                log.ok("已移除 cmd 启动提示（AutoRun）");
            }
        } else if !old.is_empty() && !quiet {
            log.warn(&format!("AutoRun 是别的程序设置的，保留不动: {}", old));
        }
        let old_m = reg_str(HKEY_LOCAL_MACHINE, cp_path, "AutoRun").unwrap_or_default();
        if old_m.to_lowercase().contains("scm-welcome.cmd") {
            let _ = reg_delete_value(HKEY_LOCAL_MACHINE, cp_path, "AutoRun");
            if !quiet {
                log.ok("已移除机器级 cmd 启动提示（HKLM AutoRun）");
            }
        }
        if welcome.exists() {
            let _ = fs::remove_file(&welcome);
        }
        return true;
    }
    if let Err(e) = fs::create_dir_all(&setup_dir) {
        if !quiet {
            log.warn(&format!("写 cmd 启动提示失败: {}", e));
        }
        return false;
    }
    let old = reg_str(HKEY_CURRENT_USER, cp_path, "AutoRun").unwrap_or_default();
    if !old.is_empty() && !old.to_lowercase().contains("scm-welcome.cmd") {
        let bk_dir = ctx.backup_dir().join(format!("cmdAutoRun-{}", stamp_compact()));
        if fs::create_dir_all(&bk_dir).is_ok() {
            let _ = write_text_utf8_bom(&bk_dir.join("AutoRun.txt"), &old);
            if !quiet {
                log.ok(&format!("已备份原 AutoRun: {}", old));
            }
        }
    }
    if welcome.exists() {
        if !quiet {
            log.info("cmd 提示脚本已随包存在，跳过生成（保持与清单一致）");
        }
    } else {
        let bat = console_welcome_cmd_text();
        let bytes = encode_ansi(&bat);
        if write_bytes(&welcome, &bytes).is_err() {
            ok = false;
        }
    }
    let chk = fs::read(&welcome).unwrap_or_default();
    let has_crlf = chk.windows(2).any(|w| w[0] == 13 && w[1] == 10);
    if !has_crlf {
        let _ = fs::remove_file(&welcome);
        log.error("生成的 cmd 提示脚本缺少 CRLF（cmd 会解析错乱），已取消设置 AutoRun。");
        return false;
    }
    let want = format!("\"{}\"", welcome.to_string_lossy());
    if let Err(e) = reg_set_str(HKEY_CURRENT_USER, cp_path, "AutoRun", &want) {
        ok = false;
        if !quiet {
            log.warn(&format!("写 cmd 启动提示失败: {}", e));
        }
    } else if !quiet {
        let rb = reg_str(HKEY_CURRENT_USER, cp_path, "AutoRun").unwrap_or_default();
        log.ok(&format!("cmd 启动提示已启用（AutoRun = {}）", rb));
    }
    // HKLM 机器级兜底
    let old_m = reg_str(HKEY_LOCAL_MACHINE, cp_path, "AutoRun").unwrap_or_default();
    if old_m.trim().is_empty() {
        if reg_set_str(HKEY_LOCAL_MACHINE, cp_path, "AutoRun", &want).is_ok() {
            if !quiet {
                log.ok("已启用机器级 cmd 启动提示（HKLM AutoRun，所有用户）");
            }
        } else if !quiet {
            log.warn("机器级 cmd 提示写入失败（不影响当前用户）");
        }
    } else if old_m.to_lowercase().contains("scm-welcome.cmd") {
        if old_m != want {
            if reg_set_str(HKEY_LOCAL_MACHINE, cp_path, "AutoRun", &want).is_ok() && !quiet {
                log.ok(&format!("已修正指向旧目录的机器级 cmd 提示: {} -> {}", old_m, welcome.to_string_lossy()));
            }
        } else if !quiet {
            log.ok("机器级 cmd 启动提示已存在（HKLM AutoRun）");
        }
    } else if !quiet {
        log.warn(&format!("HKLM AutoRun 已被其他程序占用，未覆盖: {}", old_m));
    }
    // 其它已加载用户 hive
    for hive in RegKey::predef(HKEY_USERS).enum_keys().flatten() {
        let p2 = format!("{}\\{}", hive, cp_path);
        if let Some(cur2) = reg_str(HKEY_USERS, &p2, "AutoRun") {
            if cur2.to_lowercase().contains("scm-welcome.cmd") && cur2 != want {
                if reg_set_str(HKEY_USERS, &p2, "AutoRun", &want).is_ok() && !quiet {
                    log.ok(&format!("已修正其它用户的 cmd 提示路径: {}", hive));
                }
            }
        }
    }
    ok
}

fn all_users_welcome_block() -> String {
    let tag = format!("{} (all users welcome)", CONSOLE_TAG);
    let block = r#"

# --- __TAG__ (managed block) ---
# 入口提示：所有用户生效；只在真终端里显示，输出被重定向时保持安静。
function global:Show-ScmWelcomeAllUsers {
    if ([Console]::IsOutputRedirected) { return }
    if (Test-Path "$env:SystemRoot\System32\sconfig.cmd")  { Write-Host '  输入 "Sconfig" 返回服务器菜单' -ForegroundColor Yellow }
    if (Test-Path "$env:SystemRoot\System32\scm.cmd")      { Write-Host '  输入 "scm" 打开 GUI 工具' -ForegroundColor Yellow }
}

# Sconfig 是一个全屏 PowerShell 菜单（sconfig.cmd 执行 powershell -Command Invoke-Sconfig）。
# 在那个会话里【不能在 profile 加载时打印】：菜单自己会重画屏幕，
# 结果就是「进 sconfig → 退出」后提示出现两遍（实测被用户抓到）。
# 这里只在退出菜单后由包装函数打印一次。其它 PowerShell 会话照常启动就打印。
$__scmInSconfig = (([Environment]::GetCommandLineArgs() -join ' ') -match 'Invoke-Sconfig')
if (-not $__scmInSconfig -and -not [Console]::IsOutputRedirected) { Show-ScmWelcomeAllUsers }

# 清屏后把提示重新打到最上面（cls / clear 都是 Clear-Host 的别名）。
# sconfig 会话里菜单会频繁清屏，那里不重打，否则提示会跟着菜单反复刷。
function global:Clear-Host {
    try { [Console]::Clear() } catch { }
    if (-not $__scmInSconfig -and -not [Console]::IsOutputRedirected) { try { Show-ScmWelcomeAllUsers } catch { } }
}

# 给 Invoke-Sconfig 包一层：菜单退出（例如选 15）后重新打印一次提示。
# 这里【不预先 Import-Module】—— 那个模块在导入时会打一行 WARNING（"若要再次启动服务器配置工具…"），
# 用户会误以为是我们报的。改用模块限定名调用，让 PowerShell 自己按需加载。
if ($__scmInSconfig) {
    function global:Invoke-Sconfig {
        try {
            & 'Microsoft.ServerCore.SConfig\Invoke-Sconfig' @args
        } catch {
            try {
                Import-Module Microsoft.ServerCore.SConfig -ErrorAction SilentlyContinue
                & (Get-Command Invoke-Sconfig -CommandType Function -ErrorAction SilentlyContinue) @args
            } catch { }
        } finally {
            try { Show-ScmWelcomeAllUsers } catch { }
        }
    }
}

# 从普通 PowerShell 里敲 sconfig（cfg 是外部 .cmd）时，退出菜单后也补一次提示。
# 函数优先级高于外部命令，所以这会接管 "sconfig" 这个名字。
function global:sconfig {
    & "$env:SystemRoot\System32\sconfig.cmd" @args
    try { Show-ScmWelcomeAllUsers } catch { }
}
# --- end managed block ---

"#;
    block.replace("__TAG__", &tag)
}

fn set_console_all_users_welcome(log: &Logger, remove: bool, quiet: bool) -> Vec<String> {
    let tag = format!("{} (all users welcome)", CONSOLE_TAG);
    let block = all_users_welcome_block();
    let mut done = Vec::new();
    for p in all_users_profile_paths() {
        let ps = p.to_string_lossy().into_owned();
        if let Some(parent) = p.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let cur = if p.exists() { read_text_lossy(&p) } else { String::new() };
        let mut keep: Vec<String> = Vec::new();
        let mut in_block = false;
        for ln in cur.split('\n') {
            let line = ln.trim_end_matches('\r');
            if line.contains(&tag) {
                in_block = true;
                continue;
            }
            if in_block {
                if line.contains("# --- end managed block ---") {
                    in_block = false;
                }
                continue;
            }
            keep.push(line.to_string());
        }
        let joined = keep.join("\r\n").trim_end_matches(['\r', '\n']).to_string();
        if remove {
            let new_cmp = joined.clone();
            let cur_cmp = cur.trim_end_matches(['\r', '\n']).to_string();
            if new_cmp != cur_cmp {
                let out = if new_cmp.is_empty() { String::new() } else { format!("{}\r\n", new_cmp) };
                if write_text_utf8_bom(&p, &out).is_ok() {
                    done.push(format!("已移除 {}", ps));
                } else {
                    done.push(format!("失败 {}: 写入失败", ps));
                }
            }
        } else {
            let new = format!("{}\r\n{}\r\n", joined, block.trim_end_matches(['\r', '\n']));
            if new != cur {
                if write_text_utf8_bom(&p, &new).is_ok() {
                    done.push(format!("已写入/更新 {}", ps));
                } else {
                    done.push(format!("失败 {}: 写入失败", ps));
                }
            } else {
                done.push(format!("已是最新 {}", ps));
            }
        }
    }
    if !quiet {
        for d in &done {
            log.ok(&format!("all-users profile: {}", d));
        }
    }
    done
}

fn download_with_mirrors(url: &str, out_file: &Path, log: &Logger) -> bool {
    if let Some(parent) = out_file.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let mut cands: Vec<String> = vec![url.to_string()];
    if let Ok(m) = std::env::var("SCM_CONSOLE_MIRROR") {
        if !m.trim().is_empty() {
            cands.push(format!("{}/{}", m.trim_end_matches('/'), url));
        }
    }
    if url.to_lowercase().starts_with("https://github.com/") {
        for p in ["https://ghproxy.net", "https://ghfast.top", "https://gh-proxy.com"] {
            cands.push(format!("{}/{}", p, url));
        }
    }
    cands.dedup();
    let tmp = PathBuf::from(format!("{}.part", out_file.to_string_lossy()));
    let mut last_err = String::new();
    for u in &cands {
        let tmp_s = tmp.to_string_lossy().into_owned();
        let r = scm_sys::process::run(
            &curl_exe(),
            &[
                "-L", "--ssl-no-revoke", "--retry", "2", "--retry-delay", "3", "-s", "-S", "-o",
                &tmp_s, "--max-time", "600", u,
            ],
            None,
            630_000,
        );
        let size = fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
        if r.code == Some(0) && size > 0 {
            if fs::rename(&tmp, out_file).is_err() {
                let _ = fs::copy(&tmp, out_file);
                let _ = fs::remove_file(&tmp);
            }
            if u != url {
                log.info(&format!("（走镜像下载: {}）", u));
            }
            return true;
        }
        last_err = if !r.combined().trim().is_empty() {
            r.combined().trim().to_string()
        } else {
            format!("退出码 {:?}", r.code)
        };
        let _ = fs::remove_file(&tmp);
    }
    log.warn(&format!("下载失败: {} —— {}", url, last_err));
    false
}

fn expand_zip_select(zip: &Path, pattern: &Regex, dest_dir: &Path, rename_to: Option<&str>) -> Vec<String> {
    let _ = fs::create_dir_all(dest_dir);
    let mut out = Vec::new();
    let file = match fs::File::open(zip) {
        Ok(f) => f,
        Err(_) => return out,
    };
    let mut archive = match zip::ZipArchive::new(file) {
        Ok(a) => a,
        Err(e) => {
            let _ = e;
            return out;
        }
    };
    for i in 0..archive.len() {
        let mut e = match archive.by_index(i) {
            Ok(e) => e,
            Err(_) => continue,
        };
        let full_name = e.name().replace('\\', "/");
        let leaf = Path::new(&full_name)
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        if leaf.is_empty() || !pattern.is_match(&leaf) {
            continue;
        }
        let name = rename_to.map(|s| s.to_string()).unwrap_or_else(|| leaf.clone());
        let to = dest_dir.join(&name);
        let mut data = Vec::new();
        if e.read_to_end(&mut data).is_err() {
            continue;
        }
        if fs::write(&to, &data).is_ok() {
            out.push(to.to_string_lossy().into_owned());
        }
    }
    out
}

fn install_console_assets(ctx: &Ctx, dir: &Path, log: &Logger) -> ConsoleAssets {
    let _ = fs::create_dir_all(dir);
    let a = find_console_assets(ctx, Some(&dir.to_string_lossy()));
    log.step("发布包不内置第三方程序/字体，正在从官方源下载缺失素材（需要联网）…");
    if a.posh.is_empty() {
        let dst = dir.join("oh-my-posh.exe");
        log.info("下载 oh-my-posh（GitHub Releases）…");
        if download_with_mirrors(
            "https://github.com/JanDeDobbeleer/oh-my-posh/releases/latest/download/posh-windows-amd64.exe",
            &dst,
            log,
        ) {
            let mb = fs::metadata(&dst).map(|m| m.len() as f64 / 1048576.0).unwrap_or(0.0);
            log.ok(&format!("已下载 oh-my-posh.exe（{:.1} MB）", mb));
        }
    }
    if a.fastfetch.is_empty() {
        let zip = std::env::temp_dir().join("scm-fastfetch.zip");
        log.info("下载 fastfetch（GitHub Releases）…");
        if download_with_mirrors(
            "https://github.com/fastfetch-cli/fastfetch/releases/latest/download/fastfetch-windows-amd64.zip",
            &zip,
            log,
        ) {
            let re = Regex::new(r"(?i)^fastfetch\.exe$").unwrap();
            let got = expand_zip_select(&zip, &re, dir, None);
            if let Some(g) = got.first() {
                log.ok(&format!("已解出 fastfetch.exe: {}", g));
            }
            let _ = fs::remove_file(&zip);
        }
    }
    if a.fonts.is_empty() {
        let zip = std::env::temp_dir().join("scm-meslo.zip");
        log.info("下载 MesloLGS NF 字体（Nerd Fonts v2.3.3 Releases）…");
        if download_with_mirrors(
            "https://github.com/ryanoasis/nerd-fonts/releases/download/v2.3.3/Meslo.zip",
            &zip,
            log,
        ) {
            let re = Regex::new(r"(?i)^MesloLGS NF.*\.ttf$").unwrap();
            let got = expand_zip_select(&zip, &re, dir, None);
            if !got.is_empty() {
                log.ok(&format!("已解出 {} 个字体文件", got.len()));
            }
            let _ = fs::remove_file(&zip);
        }
    }
    find_console_assets(ctx, Some(&dir.to_string_lossy()))
}

fn console_probe(ctx: &Ctx, log: &Logger) -> (bool, String, String) {
    let launcher = console_root(ctx).join("scm-term.cmd");
    let probe_file = ctx.logs_dir().join("console-probe.txt");
    if !launcher.exists() {
        return (false, String::new(), "找不到启动器 scm-term.cmd".to_string());
    }
    let _ = fs::remove_file(&probe_file);
    // 不重定向 stdout/stderr：子进程需要控制台句柄
    let mut cmd = Command::new("cmd.exe");
    cmd.arg("/c").arg(&launcher).arg("--probe");
    let child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return (false, String::new(), format!("探针执行失败: {}", e)),
    };
    let mut child = child;
    let deadline = Instant::now() + Duration::from_secs(40);
    let mut exited = false;
    while Instant::now() < deadline {
        match child.try_wait() {
            Ok(Some(_)) => {
                exited = true;
                break;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(_) => break,
        }
    }
    if !exited {
        let _ = child.kill();
        let _ = child.wait();
        return (
            false,
            String::new(),
            "探针超过 40 秒未结束，已终止".to_string(),
        );
    }
    std::thread::sleep(Duration::from_millis(800));
    let result = if probe_file.exists() {
        read_text_lossy(&probe_file).trim().to_string()
    } else {
        String::new()
    };
    if result.contains(CONSOLE_FONT_FACE) {
        (true, result, String::new())
    } else {
        (false, result, "启动器没能应用 Nerd Font".to_string())
    }
}

fn console_status_obj(ctx: &Ctx) -> Value {
    let assets = find_console_assets(ctx, None);
    let (font_installed, font_note) = console_font_status();
    let (whitelist, linked) = console_font_keys();
    let bin = console_root(ctx);
    let (profile_path, hooked) = console_profile_hooked();
    let ps7 = ps7_paths();
    let mut theme_cur = String::new();
    if hooked && Path::new(&profile_path).exists() {
        let txt = read_text_lossy(Path::new(&profile_path));
        if let Ok(re) = Regex::new(r"--config '([^']+)'") {
            if let Some(c) = re.captures(&txt) {
                theme_cur = Path::new(&c[1])
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
            }
        }
    }
    let themes_avail = fs::read_dir(bin.join("themes"))
        .map(|rd| {
            rd.flatten()
                .filter(|e| {
                    e.path().is_file()
                        && e.file_name()
                            .to_string_lossy()
                            .to_lowercase()
                            .ends_with(".omp.json")
                })
                .count()
        })
        .unwrap_or(0);
    let console_key = "Console";
    let face = reg_str(HKEY_CURRENT_USER, console_key, "FaceName").unwrap_or_default();
    let vt = reg_raw(HKEY_CURRENT_USER, console_key, "VirtualTerminalLevel").map(|v| raw_to_string(&v));
    let force_v2 = reg_raw(HKEY_CURRENT_USER, console_key, "ForceV2").map(|v| raw_to_string(&v));
    let colors = (0..16)
        .filter(|i| reg_raw(HKEY_CURRENT_USER, console_key, &format!("ColorTable{:02}", i)).is_some())
        .count();
    let tuna = std::env::var("SCM_MIRROR_TUNA")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.trim_end_matches('/').to_string())
        .unwrap_or_else(|| "https://mirrors.tuna.tsinghua.edu.cn".to_string());
    let gh = std::env::var("SCM_MIRROR_GITHUB").unwrap_or_default();
    let posh_installed = bin.join("oh-my-posh.exe").exists();
    let fastfetch_installed = bin.join("fastfetch.exe").exists();
    let launcher_installed = bin.join("scm-term.cmd").exists();
    let conclusion = if !font_installed {
        "还没美化：Nerd Font 未安装。用「终端美化 → 一键美化终端」安装（素材按需从官方源下载，需要联网）。"
    } else if whitelist.is_empty() {
        "字体装了但没进控制台白名单：conhost 不会列出它。请重跑一次「一键美化终端」。"
    } else if !launcher_installed {
        "字体与白名单就绪，但缺启动器 scm-term.cmd（美化终端靠它切 UTF-8 并应用字体）。请重跑一次「一键美化终端」。"
    } else {
        "已就绪：用「终端美化 → 打开美化终端」（或命令行输入 scm-term）即可；中文代码页 936 下 conhost 不接受拉丁 Nerd Font，所以必须走这个入口。"
    };
    json!({
        "AssetDir": assets.dir,
        "AssetMissing": assets.missing,
        "FontFace": CONSOLE_FONT_FACE,
        "FontInstalled": font_installed,
        "FontNote": font_note,
        "FontWhitelist": whitelist,
        "FontLinked": linked,
        "BinDir": bin.to_string_lossy(),
        "PoshInstalled": posh_installed,
        "FastfetchInstalled": fastfetch_installed,
        "LauncherInstalled": launcher_installed,
        "ProfilePath": profile_path,
        "ProfileHooked": hooked,
        "PowerShell7": ps7.installed,
        "PowerShell7Ver": ps7.version,
        "PowerShell7Exe": ps7.exe,
        "ThemeCurrent": theme_cur,
        "ThemesAvailable": themes_avail,
        "MirrorTuna": tuna,
        "MirrorGithub": gh,
        "UserFaceName": face,
        "UserVT": vt,
        "UserForceV2": force_v2,
        "UserColors": colors,
        "Conclusion": conclusion,
    })
}

fn log_console_status(s: &Value, ctx: &Ctx, deep_probe: bool, log: &Logger) {
    log.head("终端美化状态（Nerd Font + Oh My Posh + Fastfetch）");
    let face = val_display(s.get("FontFace"));
    let installed = bool_json(s.get("FontInstalled"));
    log.log(
        if installed { "OK" } else { "WARN" },
        &format!("字体        : {}  {}", face, val_display(s.get("FontNote"))),
    );
    let wl: Vec<String> = s
        .get("FontWhitelist")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().map(|x| val_display(Some(x))).collect())
        .unwrap_or_default();
    log.log(
        if !wl.is_empty() { "OK" } else { "WARN" },
        &format!(
            "控制台白名单: {}",
            if wl.is_empty() { "(没有)".to_string() } else { wl.join(", ") }
        ),
    );
    let linked = bool_json(s.get("FontLinked"));
    log.log(
        if linked { "OK" } else { "WARN" },
        &format!(
            "中文回退    : {}",
            if linked { "已配置（FontLink）" } else { "(未配置)" }
        ),
    );
    let posh = bool_json(s.get("PoshInstalled"));
    log.log(
        if posh { "OK" } else { "WARN" },
        &format!("oh-my-posh  : {}", if posh { "已安装" } else { "未安装" }),
    );
    let ff = bool_json(s.get("FastfetchInstalled"));
    log.log(
        if ff { "OK" } else { "WARN" },
        &format!("fastfetch   : {}", if ff { "已安装" } else { "未安装" }),
    );
    let launcher = bool_json(s.get("LauncherInstalled"));
    log.log(
        if launcher { "OK" } else { "WARN" },
        &format!(
            "启动器      : scm-term.cmd  {}",
            if launcher { "已就绪" } else { "缺失" }
        ),
    );
    let hooked = bool_json(s.get("ProfileHooked"));
    log.log(
        if hooked { "OK" } else { "WARN" },
        &format!(
            "PowerShell profile: {}",
            if hooked {
                format!("已写入初始化（{}）", val_display(s.get("ProfilePath")))
            } else {
                "未写入".to_string()
            }
        ),
    );
    log.info(&format!(
        "控制台外观（HKCU）: FaceName={}  VT={}  ForceV2={}  配色={}/16",
        val_display(s.get("UserFaceName")),
        val_display(s.get("UserVT")),
        val_display(s.get("UserForceV2")),
        val_display(s.get("UserColors"))
    ));
    let ps7 = bool_json(s.get("PowerShell7"));
    log.log(
        if ps7 { "OK" } else { "INFO" },
        &format!(
            "PowerShell 7: {}",
            if ps7 {
                format!("已安装 {}", val_display(s.get("PowerShell7Ver")))
            } else {
                "未安装（可选，装了体验更好）".to_string()
            }
        ),
    );
    let theme_cur = val_display(s.get("ThemeCurrent"));
    log.info(&format!(
        "oh-my-posh 主题: {}（bin\\themes 可切换 {} 个）",
        if theme_cur.is_empty() { "默认 theme.omp.json".to_string() } else { theme_cur },
        val_display(s.get("ThemesAvailable"))
    ));
    // 入口提示
    let auto_run = reg_str(HKEY_CURRENT_USER, "Software\\Microsoft\\Command Processor", "AutoRun").unwrap_or_default();
    let cmd_hook = auto_run.to_lowercase().contains("scm-welcome.cmd");
    let mut profile_note = false;
    for p in all_users_profile_paths() {
        if p.exists() && read_text_lossy(&p).contains("Sconfig") {
            profile_note = true;
            break;
        }
    }
    log.info(&format!(
        "入口提示    : cmd {} / PowerShell {}（\"Sconfig\" 返回服务器菜单、\"scm\" 打开 GUI）",
        if cmd_hook { "已启用" } else { "未启用" },
        if profile_note { "已启用" } else { "未启用" }
    ));
    log.info(&format!(
        "下载源      : PowerShell 7 走清华镜像 {}",
        val_display(s.get("MirrorTuna"))
    ));
    let gh = val_display(s.get("MirrorGithub"));
    if !gh.is_empty() {
        log.info(&format!("              GitHub 走自建源 {}", gh));
    }
    let missing: Vec<String> = s
        .get("AssetMissing")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().map(|x| val_display(Some(x))).collect())
        .unwrap_or_default();
    if !missing.is_empty() {
        log.warn(&format!("离线素材缺失: {}", missing.join("，")));
        log.info(&format!(
            "把它们放进 {}（发布包内应已自带）",
            ctx.join("setup\\console").to_string_lossy()
        ));
    } else {
        log.ok(&format!("离线素材: 完整（{}）", val_display(s.get("AssetDir"))));
    }
    if deep_probe && launcher {
        log.step("实测：用 scm-term 新开一个控制台并回读实际字体...");
        let (ok, result, note) = console_probe(ctx, log);
        if ok {
            log.ok(&format!("  {}", result));
        } else {
            log.error(&format!("  失败：{}  {}", note, result));
        }
    }
    log.info("");
    log.log(
        if installed && !wl.is_empty() && launcher { "OK" } else { "WARN" },
        &val_display(s.get("Conclusion")),
    );
}

fn action_console_status(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let deep = arg_bool(p, "DeepProbe", false);
    let s = console_status_obj(ctx);
    log_console_status(&s, ctx, deep, log);
    Ok(())
}

fn action_console_open(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let _ = p;
    log.head("打开美化终端");
    let launcher = console_root(ctx).join("scm-term.cmd");
    if !launcher.exists() {
        let m = "还没安装美化终端（缺 scm-term.cmd）。先做「一键美化终端」。";
        log.error(m);
        return Err(m.to_string());
    }
    let sid = unsafe {
        let mut session = 0u32;
        let pid = windows_sys::Win32::System::Threading::GetCurrentProcessId();
        windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId(pid, &mut session);
        session
    };
    if sid > 0 {
        let mut cmd = Command::new("cmd.exe");
        cmd.args(["/c", "start", "", &launcher.to_string_lossy()]);
        match cmd.spawn() {
            Ok(_) => {
                log.ok(&format!(
                    "已在当前会话打开美化终端: {}",
                    launcher.to_string_lossy()
                ));
                return Ok(());
            }
            Err(e) => {
                log.error(&format!("打开失败: {}", e));
                return Err(e.to_string());
            }
        }
    }
    // Session 0：切到已登录用户会话
    let probe = probe_full(ctx);
    let sessions = probe.get("Sessions").cloned().unwrap_or(json!({}));
    let pick = |key: &str| -> Option<(i64, String)> {
        let arr = sessions.get(key).and_then(|v| v.as_array())?;
        for r in arr {
            let user = val_display(r.get("User"));
            let id = r.get("Id").and_then(|v| v.as_i64()).unwrap_or(-1);
            if !user.is_empty() && id > 0 {
                return Some((id, user));
            }
        }
        None
    };
    let chosen = pick("ActiveWithUser").or_else(|| pick("LoggedOn"));
    let (target_session, target_user) = match chosen {
        Some(v) => v,
        None => {
            let m = "当前是 Session 0，且没有已登录用户会话，无法打开窗口。";
            log.error(m);
            return Err(m.to_string());
        }
    };
    log.step(&format!(
        "当前是 Session 0，改到用户 {} 的会话里打开。",
        target_user
    ));
    match launch_in_session(target_session, &launcher.to_string_lossy()) {
        Ok(()) => {
            log.ok("任务结果: EXIT=OK");
            Ok(())
        }
        Err(e) => {
            log.error(&format!("任务结果: EXIT=FAIL {}", e));
            Err(e)
        }
    }
}

fn launch_in_session(session_id: i64, launcher: &str) -> Result<(), String> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::RemoteDesktop::WTSQueryUserToken;
    use windows_sys::Win32::System::Threading::{
        CreateProcessAsUserW, CREATE_NEW_CONSOLE, CREATE_UNICODE_ENVIRONMENT, PROCESS_INFORMATION,
        STARTUPINFOW,
    };
    unsafe {
        let mut token = 0isize;
        if WTSQueryUserToken(session_id as u32, &mut token) == 0 {
            return Err("WTSQueryUserToken 失败（需要 SYSTEM 权限或有效用户会话）".to_string());
        }
        let mut cmdline: Vec<u16> = format!("\"cmd.exe\" /c \"{}\"", launcher)
            .encode_utf16()
            .collect();
        cmdline.push(0);
        let desk = to_wide("winsta0\\default");
        let mut si: STARTUPINFOW = std::mem::zeroed();
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        si.lpDesktop = desk.as_ptr() as *mut u16;
        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
        let ok = CreateProcessAsUserW(
            token,
            std::ptr::null(),
            cmdline.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            CREATE_NEW_CONSOLE | CREATE_UNICODE_ENVIRONMENT,
            std::ptr::null(),
            std::ptr::null(),
            &si,
            &mut pi,
        );
        CloseHandle(token);
        if ok == 0 {
            return Err(format!(
                "CreateProcessAsUserW 失败: {}",
                format_error(windows_sys::Win32::Foundation::GetLastError())
            ));
        }
        CloseHandle(pi.hThread);
        CloseHandle(pi.hProcess);
        Ok(())
    }
}

fn action_console_ps7(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let dry = arg_bool(p, "DryRun", false);
    let url_in = arg_str(p, "Url", "").trim().to_string();
    let zip_in = arg_str(p, "ZipPath", "").trim().to_string();
    let skip_profile = arg_bool(p, "SkipProfile", false);
    let skip_path = arg_bool(p, "SkipPath", false);
    log.head("安装 PowerShell 7（zip 免安装，国内源优先）");
    require_admin(log)?;
    let target = Path::new(&program_files()).join("PowerShell\\7");
    if dry {
        log.dry("--- 预览模式，不做任何改动 ---");
        if !zip_in.is_empty() {
            log.dry(&format!("将使用本地 zip: {}", zip_in));
            log.dry(&format!("将解压到 {}", target.to_string_lossy()));
        } else if !url_in.is_empty() {
            log.dry(&format!("将从指定链接下载: {}", url_in));
            log.dry(&format!("将解压到 {}", target.to_string_lossy()));
        } else {
            let tuna = std::env::var("SCM_MIRROR_TUNA")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "https://mirrors.tuna.tsinghua.edu.cn".to_string());
            log.dry(&format!(
                "将先查最新版本（优先清华镜像 {}，拿不到再回退 GitHub 官方）",
                tuna
            ));
            log.dry(&format!("将解压到 {}", target.to_string_lossy()));
        }
        if !skip_path {
            log.dry("将把该目录加入系统 PATH");
        }
        if !skip_profile {
            log.dry("将给 PowerShell 5.1 与 7 都写 oh-my-posh 初始化（若已做过美化）");
        }
        return Ok(());
    }

    let (ok, version, name, url, note): (bool, String, String, String, String) = if !zip_in.is_empty() {
        if !Path::new(&zip_in).exists() {
            let m = format!("本地 zip 不存在: {}", zip_in);
            log.error(&m);
            return Err(m);
        }
        (
            true,
            "(本地包)".to_string(),
            Path::new(&zip_in)
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default(),
            String::new(),
            "使用本地 zip".to_string(),
        )
    } else if !url_in.is_empty() {
        (
            true,
            "(指定链接)".to_string(),
            url_in
                .rsplit('/')
                .next()
                .unwrap_or("")
                .to_string(),
            url_in.clone(),
            "用户指定链接".to_string(),
        )
    } else {
        let tuna = std::env::var("SCM_MIRROR_TUNA")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.trim_end_matches('/').to_string())
            .unwrap_or_else(|| "https://mirrors.tuna.tsinghua.edu.cn".to_string());
        log.step(&format!(
            "查询最新版本（优先清华镜像 {}，避开 GitHub 限流）...",
            tuna
        ));
        let idx = format!("{}/github-release/PowerShell/PowerShell/LatestRelease/", tuna);
        let mut res = (false, String::new(), String::new(), String::new(), String::new());
        match http_get_text(&idx, 30) {
            Ok(txt) => {
                if let Ok(re) = Regex::new(r"PowerShell-([\d\.]+)-win-x64\.zip") {
                    if let Some(c) = re.captures(&txt) {
                        let name = c[0].to_string();
                        res = (
                            true,
                            c[1].to_string(),
                            name.clone(),
                            format!("{}{}", idx, name),
                            format!("来自清华镜像 {}", name),
                        );
                    } else {
                        res.4 = "清华镜像索引里没解析到 PowerShell-<版本>-win-x64.zip".to_string();
                    }
                }
            }
            Err(e) => res.4 = format!("查询清华镜像失败: {}", e),
        }
        if !res.0 {
            let gh = std::env::var("SCM_MIRROR_GITHUB").unwrap_or_default();
            if !gh.trim().is_empty() {
                res.4.push_str("；已配置 SCM_MIRROR_GITHUB，但内网源无法自动探测版本，请手动指定 -Url");
            } else {
                match http_get_text("https://api.github.com/repos/PowerShell/PowerShell/releases/latest", 40)
                {
                    Ok(txt) => match serde_json::from_str::<Value>(&txt) {
                        Ok(v) => {
                            let tag = v.get("tag_name").and_then(|x| x.as_str()).unwrap_or("").to_string();
                            let mut found = None;
                            if let Some(assets) = v.get("assets").and_then(|x| x.as_array()) {
                                for a in assets {
                                    let n = a.get("name").and_then(|x| x.as_str()).unwrap_or("");
                                    if let Ok(re) = Regex::new(r"^PowerShell-[\d\.]+-win-x64\.zip$") {
                                        if re.is_match(n) {
                                            found = Some((
                                                n.to_string(),
                                                a.get("browser_download_url")
                                                    .and_then(|x| x.as_str())
                                                    .unwrap_or("")
                                                    .to_string(),
                                            ));
                                            break;
                                        }
                                    }
                                }
                            }
                            if let Some((n, u)) = found {
                                res = (
                                    true,
                                    tag,
                                    n.clone(),
                                    u,
                                    format!("清华镜像不可用，改用 GitHub 官方 {}", n),
                                );
                            } else {
                                res.4.push_str("；GitHub 官方也没有找到 x64 zip");
                            }
                        }
                        Err(e) => res.4.push_str(&format!("；GitHub 官方查询失败: {}", e)),
                    },
                    Err(e) => res.4.push_str(&format!("；GitHub 官方查询失败: {}", e)),
                }
            }
        }
        res
    };
    if !ok {
        log.error(&format!("拿不到 PowerShell 7 的下载信息：{}", note));
        log.info("可以在参数里直接给一个 zip 路径或下载链接（内网源也行）。");
        return Err("拿不到 PowerShell 7 的下载信息".to_string());
    }
    log.ok(&format!("版本 {}，包 {}", version, name));
    log.info(&format!("来源 {}", note));

    let mut zip = PathBuf::from(&zip_in);
    if zip_in.is_empty() {
        let dl_dir = ctx.logs_dir().join("powershell7");
        let _ = fs::create_dir_all(&dl_dir);
        let dl = dl_dir.join(&name);
        let size = fs::metadata(&dl).map(|m| m.len()).unwrap_or(0);
        if size > 20 * 1024 * 1024 {
            log.ok(&format!("已存在下载好的包，跳过下载: {}", dl.to_string_lossy()));
        } else {
            let use_url = rewrite_download_url(&url);
            log.step(&format!("下载: {}", use_url));
            let mut ok_dl = false;
            let _ = curl_download(&use_url, &dl, 1800).map(|_| ok_dl = true);
            if !ok_dl || fs::metadata(&dl).map(|m| m.len()).unwrap_or(0) < 20 * 1024 * 1024 {
                log.warn("镜像没下下来，回退官方地址再试一次...");
                let _ = curl_download(&url, &dl, 1800);
            }
            if fs::metadata(&dl).map(|m| m.len()).unwrap_or(0) < 20 * 1024 * 1024 {
                log.error("下载失败（网络或镜像不可用）。");
                return Err("PowerShell 7 下载失败".to_string());
            }
        }
        zip = dl;
    }
    let zsize = fs::metadata(&zip).map(|m| m.len()).unwrap_or(0);
    log.ok(&format!("包大小 {:.1} MB", zsize as f64 / 1048576.0));
    expand_zip_overwrite(&zip, &target).map_err(|e| {
        log.error(&e);
        e
    })?;
    let exe = target.join("pwsh.exe");
    if !exe.exists() {
        log.error("解压后没找到 pwsh.exe，可能包不完整。");
        return Err("pwsh.exe 不存在".to_string());
    }
    log.ok(&format!("已解压到 {}", target.to_string_lossy()));

    if !skip_path {
        let key = "SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Environment";
        let cur = reg_str(HKEY_LOCAL_MACHINE, key, "Path").unwrap_or_default();
        let tstr = target.to_string_lossy().into_owned();
        if !cur.to_lowercase().contains(&tstr.to_lowercase()) {
            let newp = format!("{};{}", cur.trim_end_matches(';'), tstr);
            match reg_set_str(HKEY_LOCAL_MACHINE, key, "Path", &newp) {
                Ok(()) => {
                    log.ok("已加入系统 PATH（新开的窗口里可直接输入 pwsh）");
                    // 广播环境变量变更
                    use windows_sys::Win32::UI::WindowsAndMessaging::{
                        SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE,
                    };
                    let wparam_str = to_wide("Environment");
                    unsafe {
                        let mut res: usize = 0;
                        SendMessageTimeoutW(
                            HWND_BROADCAST,
                            WM_SETTINGCHANGE,
                            0,
                            wparam_str.as_ptr() as isize,
                            SMTO_ABORTIFHUNG,
                            5000,
                            &mut res,
                        );
                    }
                }
                Err(e) => log.warn(&format!("PATH 写入失败: {}", e)),
            }
        } else {
            log.ok("系统 PATH 里已有该目录");
        }
    }
    if !skip_profile {
        write_console_profile_hook(ctx, log, false, false);
    }
    let r = scm_sys::process::run(
        &exe.to_string_lossy(),
        &["-NoProfile", "-Command", "$PSVersionTable.PSVersion.ToString()"],
        None,
        20000,
    );
    let v = r
        .stdout
        .lines()
        .map(|l| l.trim())
        .find(|l| !l.is_empty())
        .unwrap_or("");
    if !v.is_empty() {
        log.ok(&format!("实测 pwsh 版本: {}", v));
    } else {
        log.warn("pwsh 启动失败");
    }
    log.info("PowerShell 7 装好了：新开窗口输入 pwsh 即可（scm-term 里也没问题）。");
    let s = console_status_obj(ctx);
    let _ = save_json_report(ctx, "console-ps7", &s);
    Ok(())
}

// ============================================================ 11. 一键美化终端 / 还原

fn backup_console_hkcu(ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let key = "Console";
    let mut map = serde_json::Map::new();
    let mut names: Vec<String> = [
        "FaceName",
        "FontFamily",
        "FontSize",
        "FontWeight",
        "VirtualTerminalLevel",
        "ForceV2",
        "ScreenColors",
        "PopupColors",
        "CodePage",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    for i in 0..16 {
        names.push(format!("ColorTable{:02}", i));
    }
    for n in names {
        if let Some(raw) = reg_raw(HKEY_CURRENT_USER, key, &n) {
            match raw.vtype {
                REG_DWORD => {
                    if raw.bytes.len() >= 4 {
                        let v = u32::from_le_bytes([
                            raw.bytes[0], raw.bytes[1], raw.bytes[2], raw.bytes[3],
                        ]);
                        map.insert(n, json!(v));
                    }
                }
                REG_QWORD => {
                    if raw.bytes.len() >= 8 {
                        let mut b = [0u8; 8];
                        b.copy_from_slice(&raw.bytes[..8]);
                        map.insert(n, json!(u64::from_le_bytes(b)));
                    }
                }
                _ => {
                    map.insert(n, json!(raw_to_string(&raw)));
                }
            }
        }
    }
    let bp = ctx
        .backup_dir()
        .join(format!("console-hkcu-{}.json", stamp_compact()));
    let txt = serde_json::to_string_pretty(&Value::Object(map)).map_err(|e| e.to_string())?;
    write_text_utf8_bom(&bp, &txt)?;
    log.ok(&format!("已备份当前控制台外观: {}", bp.to_string_lossy()));
    Ok(())
}

fn action_console_install(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let dry = arg_bool(p, "DryRun", false);
    let asset_dir = arg_str(p, "AssetDir", "").trim().to_string();
    let no_download = arg_bool(p, "NoDownload", false);
    let skip_posh = arg_bool(p, "SkipPosh", false);
    let skip_fastfetch = arg_bool(p, "SkipFastfetch", false);
    let skip_appearance = arg_bool(p, "SkipAppearance", false);
    let skip_probe = arg_bool(p, "SkipProbe", false);
    let theme_names = [
        "",
        "1_shell",
        "atomic",
        "catppuccin_frappe",
        "dracula",
        "emodipt-extend",
        "zash",
    ];
    let ti = arg_i64(p, "Theme", 1);
    let mut want_theme = if ti >= 2 && (ti as usize) <= theme_names.len() {
        theme_names[(ti - 1) as usize].to_string()
    } else {
        String::new()
    };
    if want_theme.is_empty() {
        if let Some(Value::String(s)) = p.get("Theme") {
            let t = s.trim();
            if !t.is_empty() && t.parse::<i64>().is_err() {
                if let Some(hit) = theme_names
                    .iter()
                    .find(|n| !n.is_empty() && n.eq_ignore_ascii_case(t))
                {
                    want_theme = hit.to_string();
                }
            }
        }
    }

    log.head("一键美化终端（Nerd Font + Oh My Posh + Fastfetch）");
    require_admin(log)?;

    let assets = find_console_assets(
        ctx,
        if asset_dir.is_empty() {
            None
        } else {
            Some(asset_dir.as_str())
        },
    );
    let assets = if !assets.missing.is_empty() && !no_download {
        let dir = if asset_dir.is_empty() {
            ctx.join("setup\\console")
        } else {
            PathBuf::from(&asset_dir)
        };
        install_console_assets(ctx, &dir, log)
    } else {
        assets
    };
    if !assets.missing.is_empty() {
        let m = format!("素材不完整，缺少: {}", assets.missing.join("，"));
        log.error(&m);
        log.info(&format!(
            "应该放在: {}",
            ctx.join("setup\\console").to_string_lossy()
        ));
        log.info("离线环境请手工放入：MesloLGS NF 的 ttf、oh-my-posh.exe、主题 *.omp.json、Set-ScmConsoleFont.ps1、scm-term.cmd");
        return Err(m);
    }
    log.ok(&format!("素材目录: {}", assets.dir));

    let mut theme_src = assets.theme.clone();
    let mut theme_note = "默认主题".to_string();
    if !want_theme.is_empty() {
        let mut want = want_theme.clone();
        if !want.to_lowercase().ends_with(".omp.json") {
            want.push_str(".omp.json");
        }
        let hit = assets.themes.iter().find(|t| {
            Path::new(t)
                .file_name()
                .map(|f| f.to_string_lossy().eq_ignore_ascii_case(&want))
                .unwrap_or(false)
        });
        match hit {
            Some(h) => {
                theme_src = h.clone();
                let leaf = Path::new(h)
                    .file_name()
                    .map(|f| f.to_string_lossy().into_owned())
                    .unwrap_or_default();
                theme_note = format!("内置主题 {}", leaf);
                log.ok(&format!("使用主题: {}", theme_note));
            }
            None => {
                let avail: Vec<String> = assets
                    .themes
                    .iter()
                    .filter_map(|t| {
                        Path::new(t)
                            .file_name()
                            .map(|f| f.to_string_lossy().into_owned())
                    })
                    .collect();
                log.warn(&format!(
                    "没有找到主题 \"{}\"，改用默认主题。可用: {}",
                    want_theme,
                    avail.join(", ")
                ));
            }
        }
    }
    if !assets.themes.is_empty() {
        let names: Vec<String> = assets
            .themes
            .iter()
            .filter_map(|t| {
                Path::new(t).file_name().map(|f| {
                    let n = f.to_string_lossy().into_owned();
                    if n.to_lowercase().ends_with(".omp.json") {
                        n[..n.len() - 9].to_string()
                    } else {
                        n
                    }
                })
            })
            .collect();
        log.info(&format!(
            "内置主题 {} 个: {}",
            assets.themes.len(),
            names.join(", ")
        ));
    }

    let bin = console_root(ctx);
    let font_dir = Path::new(&windir()).join("Fonts");
    if dry {
        log.dry("--- 预览模式，不做任何改动 ---");
        log.dry(&format!(
            "将安装字体 {} 个 → {}，并写 Fonts / TrueTypeFont(0936) / FontLink 注册表",
            assets.fonts.len(),
            font_dir.to_string_lossy()
        ));
        log.dry("将复制到 bin: oh-my-posh.exe、fastfetch.exe、主题、Set-ScmConsoleFont.ps1、scm-term.cmd");
        log.dry(&format!(
            "将使用的主题: {}（另有 {} 个内置主题会一起复制到 bin\\themes）",
            theme_note,
            assets.themes.len()
        ));
        log.dry("将写 HKCU\\Console: VirtualTerminalLevel=1、ForceV2=1、FaceName/字号/配色（先备份原值到 backup 目录）");
        log.dry("将往 PowerShell profile 写入 oh-my-posh 初始化（可撤销的 managed 块）");
        log.dry("将给 cmd（AutoRun）与 PowerShell（profile）都加上入口提示：输入 \"Sconfig\" 返回服务器菜单 / 输入 \"scm\" 打开 GUI 工具");
        log.dry("将把 scm-term.cmd 放进 PATH，方便任意目录输入 scm-term");
        return Ok(());
    }

    // 1) 备份用户当前控制台外观
    if let Err(e) = backup_console_hkcu(ctx, log) {
        log.warn(&format!("备份失败（继续）: {}", e));
    }

    // 2) 安装字体（全机）
    let mut ok = true;
    let fonts_key = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Fonts";
    for f in &assets.fonts {
        let src = Path::new(f);
        let name = match src.file_name() {
            Some(n) => n.to_string_lossy().into_owned(),
            None => continue,
        };
        let dst = font_dir.join(&name);
        let mut already = false;
        if dst.exists() {
            let src_len = fs::metadata(src).map(|m| m.len()).unwrap_or(0);
            let dst_len = fs::metadata(&dst).map(|m| m.len()).unwrap_or(u64::MAX);
            already = src_len == dst_len;
        }
        if already {
            log.ok(&format!("字体已就位（跳过覆盖）: {}", name));
        } else {
            match fs::copy(src, &dst) {
                Ok(_) => log.ok(&format!("字体就位: {}", name)),
                Err(e) => {
                    if dst.exists() {
                        log.ok(&format!("字体已在系统中（被加载中无法覆盖，跳过）: {}", name));
                    } else {
                        log.error(&format!("字体安装失败 {}: {}", name, e));
                        ok = false;
                        continue;
                    }
                }
            }
        }
        if let Err(e) = reg_set_str(
            HKEY_LOCAL_MACHINE,
            fonts_key,
            &format!("{} (TrueType)", name),
            &name,
        ) {
            log.warn(&format!("字体注册表写入失败 {}: {}", name, e));
        }
    }
    if !ok {
        let m = "字体安装失败，已中止。".to_string();
        log.error(&m);
        return Err(m);
    }

    // 3) 控制台字体白名单
    let ttf_key = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Console\\TrueTypeFont";
    for k in ["0936", "936", "0", "00"] {
        let cur = reg_str(HKEY_LOCAL_MACHINE, ttf_key, k).unwrap_or_default();
        if cur.is_empty() {
            match reg_set_str(HKEY_LOCAL_MACHINE, ttf_key, k, CONSOLE_FONT_FACE) {
                Ok(()) => log.ok(&format!("控制台白名单 {} → {}", k, CONSOLE_FONT_FACE)),
                Err(e) => log.warn(&format!("白名单 {} 写入失败: {}", k, e)),
            }
        }
    }

    // 4) 中文回退
    let link_key = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\FontLink\\SystemLink";
    let fallback = vec![
        "msyh.ttc,Microsoft YaHei".to_string(),
        "msyh.ttc,Microsoft YaHei UI".to_string(),
        "simsun.ttc,SimSun".to_string(),
    ];
    match reg_set_multi(HKEY_LOCAL_MACHINE, link_key, CONSOLE_FONT_FACE, &fallback) {
        Ok(()) => log.ok("中文回退（FontLink → 微软雅黑）已配置"),
        Err(e) => log.warn(&format!("FontLink 写入失败: {}", e)),
    }

    // 5) 复制程序与脚本到 bin
    let _ = fs::create_dir_all(&bin);
    let mut copy_map: Vec<(String, &str)> = Vec::new();
    if !skip_posh && !assets.posh.is_empty() {
        copy_map.push((assets.posh.clone(), "oh-my-posh.exe"));
    }
    if !skip_fastfetch && !assets.fastfetch.is_empty() {
        copy_map.push((assets.fastfetch.clone(), "fastfetch.exe"));
    }
    if !theme_src.is_empty() {
        copy_map.push((theme_src.clone(), "theme.omp.json"));
    }
    if !assets.font_script.is_empty() {
        copy_map.push((assets.font_script.clone(), "Set-ScmConsoleFont.ps1"));
    }
    if !assets.launcher.is_empty() {
        copy_map.push((assets.launcher.clone(), "scm-term.cmd"));
    }
    for (src, name) in &copy_map {
        match fs::copy(src, bin.join(name)) {
            Ok(_) => log.ok(&format!("已复制: {}", name)),
            Err(e) => log.error(&format!("复制失败 {}: {}", name, e)),
        }
    }

    // 5.5) 缓存 oh-my-posh 初始化脚本
    if !skip_posh && !assets.posh.is_empty() && !theme_src.is_empty() {
        let r = scm_sys::process::run(
            &assets.posh,
            &["init", "pwsh", "--config", &theme_src],
            None,
            30000,
        );
        let text = r.stdout.trim_end_matches(['\r', '\n']);
        if !text.is_empty() {
            let norm = text
                .split('\n')
                .map(|l| l.trim_end_matches('\r'))
                .collect::<Vec<_>>()
                .join("\r\n")
                + "\r\n";
            let omp_cache = bin.join("omp-init.ps1");
            match write_text_utf8_bom(&omp_cache, &norm) {
                Ok(()) => log.ok("已缓存 oh-my-posh 初始化脚本（下次启动更快）"),
                Err(e) => log.warn(&format!("缓存 oh-my-posh 初始化失败（不影响使用）: {}", e)),
            }
        }
    }

    // 内置主题集合也一起带上
    if !assets.themes.is_empty() {
        let theme_dst = bin.join("themes");
        let _ = fs::create_dir_all(&theme_dst);
        let mut nok = 0usize;
        for t in &assets.themes {
            let leaf = match Path::new(t).file_name() {
                Some(n) => n.to_string_lossy().into_owned(),
                None => continue,
            };
            match fs::copy(t, theme_dst.join(&leaf)) {
                Ok(_) => nok += 1,
                Err(e) => log.warn(&format!("主题复制失败 {}: {}", leaf, e)),
            }
        }
        log.ok(&format!(
            "已复制内置主题 {}/{} 个 → {}",
            nok,
            assets.themes.len(),
            theme_dst.to_string_lossy()
        ));
    }
    if !skip_fastfetch && assets.fastfetch.is_empty() {
        log.warn("未找到 fastfetch.exe（若素材是 zip，请解包后把 exe 放到 setup\\console\\）—— 跳过首屏 banner。");
    }

    // 6) 用户级控制台外观
    if !skip_appearance {
        let key = "Console";
        let colors: [u32; 16] = [
            0x001E1E1E, 0x00562A2A, 0x004E6B2E, 0x00A0A000, 0x00355A8C, 0x00834E9E, 0x0000A0A0,
            0x00D4D4D4, 0x00808080, 0x00E05757, 0x0072C554, 0x00E5E510, 0x004F9CF0, 0x00C678DD,
            0x0000D7D7, 0x00FFFFFF,
        ];
        let mut err: Option<String> = None;
        for (name, v) in [
            ("VirtualTerminalLevel", 1u32),
            ("ForceV2", 1),
            ("FontFamily", 54),
            ("FontWeight", 400),
            ("FontSize", 0x00120000),
            ("ScreenColors", 0x0007),
        ] {
            if let Err(e) = reg_set_u32(HKEY_CURRENT_USER, key, name, v) {
                if err.is_none() {
                    err = Some(e);
                }
            }
        }
        if let Err(e) = reg_set_str(HKEY_CURRENT_USER, key, "FaceName", CONSOLE_FONT_FACE) {
            if err.is_none() {
                err = Some(e);
            }
        }
        for (i, c) in colors.iter().enumerate() {
            if let Err(e) = reg_set_u32(HKEY_CURRENT_USER, key, &format!("ColorTable{:02}", i), *c)
            {
                if err.is_none() {
                    err = Some(e);
                }
            }
        }
        match err {
            None => log.ok("控制台外观已设置（打开 ANSI/VT、Nerd Font、One Dark 配色）"),
            Some(e) => log.warn(&format!("控制台外观写入失败: {}", e)),
        }
    }

    // 7) PowerShell profile / cmd / 所有用户提示
    write_console_profile_hook(ctx, log, false, false);
    set_console_welcome(ctx, log, false, false);
    set_console_all_users_welcome(log, false, false);

    // 8) 把启动器放进 System32（PATH）
    let sys32 = Path::new(&windir()).join("System32");
    let target = sys32.join("scm-term.cmd");
    let src_launcher = bin.join("scm-term.cmd");
    if src_launcher.exists() {
        let content = format!(
            "@echo off\r\nrem launcher installed by ServerCoreManager - do not edit\r\ncall \"{}\" %*\r\n",
            src_launcher.to_string_lossy()
        );
        let bytes = encode_ascii_lossy(&content);
        match write_bytes(&target, &bytes) {
            Ok(()) => log.ok(&format!("已安装命令: scm-term  （{}）", target.to_string_lossy())),
            Err(e) => log.warn(&format!("安装 scm-term 命令失败: {}", e)),
        }
    }

    // 9) 实测
    if !skip_probe {
        log.step("实测：用启动器新开控制台并回读 conhost 实际字体...");
        let (okp, result, note) = console_probe(ctx, log);
        if okp {
            log.ok(&format!("  {}", result));
        } else {
            log.error(&format!("  失败：{}  {}", note, result));
        }
    }

    log.info("");
    log.info("完成后用「终端美化 → 打开美化终端」（或命令行 scm-term）打开即可看到效果。");
    log.warn("注意：中文代码页 936 下 conhost 不接受拉丁 Nerd Font，所以普通 cmd 窗口还是老样子，美化终端必须走 scm-term 入口。");
    let s = console_status_obj(ctx);
    let _ = save_json_report(ctx, "console-theme", &s);
    Ok(())
}

fn action_console_restore(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let keep_fonts = arg_bool(p, "KeepFonts", false);
    let keep_files = arg_bool(p, "KeepFiles", false);
    let dry = arg_bool(p, "DryRun", false);
    log.head("还原终端美化");
    require_admin(log)?;
    let bin = console_root(ctx);
    let ttf_key = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Console\\TrueTypeFont";
    let link_key = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\FontLink\\SystemLink";
    let reg_fonts = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Fonts";
    let font_dir = Path::new(&windir()).join("Fonts");

    if dry {
        log.dry("--- 预览模式，不做任何改动 ---");
        log.dry("将把 HKCU\\Console 恢复为安装前的备份值（backup\\console-hkcu-*.json）");
        log.dry("将删除 profile 里的 managed 初始化块");
        if !keep_fonts {
            log.dry("将删除字体文件与 Fonts / TrueTypeFont / FontLink 里的相关项");
        }
        if !keep_files {
            log.dry(&format!(
                "将删除 {} 下的 oh-my-posh/fastfetch/脚本",
                bin.to_string_lossy()
            ));
        }
        log.dry("将删除 PATH 里的 scm-term.cmd");
        return Ok(());
    }

    // 1) 恢复 HKCU\Console（取最近的备份）
    let mut best: Option<(SystemTime, PathBuf)> = None;
    if let Ok(rd) = fs::read_dir(ctx.backup_dir()) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_ascii_lowercase();
            if e.path().is_file() && name.starts_with("console-hkcu-") && name.ends_with(".json") {
                let mt = e
                    .metadata()
                    .and_then(|m| m.modified())
                    .unwrap_or(SystemTime::UNIX_EPOCH);
                if best.as_ref().map(|(t, _)| mt > *t).unwrap_or(true) {
                    best = Some((mt, e.path()));
                }
            }
        }
    }
    let mut restore_err: Option<String> = None;
    match best {
        Some((_, bp)) => {
            let name = bp
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let parsed = fs::read(&bp)
                .ok()
                .and_then(|b| serde_json::from_slice::<Value>(&b).ok());
            match parsed {
                Some(Value::Object(map)) => {
                    for (k, v) in map {
                        match &v {
                            Value::String(s) => {
                                let _ = reg_set_str(HKEY_CURRENT_USER, "Console", &k, s);
                            }
                            Value::Number(n) => {
                                let uv = n.as_u64().unwrap_or(0) as u32;
                                let _ = reg_set_u32(HKEY_CURRENT_USER, "Console", &k, uv);
                            }
                            Value::Bool(b) => {
                                let _ = reg_set_u32(
                                    HKEY_CURRENT_USER,
                                    "Console",
                                    &k,
                                    if *b { 1 } else { 0 },
                                );
                            }
                            _ => {}
                        }
                    }
                    log.ok(&format!("已恢复控制台外观（来自 {}）", name));
                }
                _ => restore_err = Some("备份文件无法解析".to_string()),
            }
        }
        None => log.warn("没有找到控制台外观备份，跳过恢复 HKCU\\Console。"),
    }
    if let Some(e) = restore_err {
        log.warn(&format!("恢复 HKCU\\Console 失败: {}", e));
    }

    // 2) 删 profile managed 块（5.1 与 7 两边都清）
    write_console_profile_hook(ctx, log, true, false);

    // 2b) 执行策略：只有我们改过才放回原值
    let rec = ctx.backup_dir().join("console-executionpolicy.txt");
    if rec.exists() {
        let old = read_text_lossy(&rec).trim().to_string();
        let old_eff = if old.is_empty() {
            "Undefined".to_string()
        } else {
            old.clone()
        };
        let cur_key = "Software\\Microsoft\\PowerShell\\1\\ShellIds\\Microsoft.PowerShell";
        let res = if old_eff.eq_ignore_ascii_case("Undefined") {
            let _ = reg_delete_value(HKEY_CURRENT_USER, cur_key, "ExecutionPolicy");
            Ok(())
        } else {
            reg_set_str(HKEY_CURRENT_USER, cur_key, "ExecutionPolicy", &old_eff)
        };
        match res {
            Ok(()) => {
                let _ = fs::remove_file(&rec);
                log.ok(&format!("已把「当前用户」执行策略恢复为: {}", old_eff));
            }
            Err(e) => log.warn(&format!(
                "恢复执行策略失败（可手动执行 Set-ExecutionPolicy -Scope CurrentUser Undefined）: {}",
                e
            )),
        }
    }

    // 3) 字体与注册表
    if !keep_fonts {
        for k in ["0936", "936", "0", "00"] {
            let cur = reg_str(HKEY_LOCAL_MACHINE, ttf_key, k).unwrap_or_default();
            if cur.eq_ignore_ascii_case(CONSOLE_FONT_FACE) {
                let _ = reg_delete_value(HKEY_LOCAL_MACHINE, ttf_key, k);
                log.ok(&format!("已移除白名单 {}", k));
            }
        }
        let _ = reg_delete_value(HKEY_LOCAL_MACHINE, link_key, CONSOLE_FONT_FACE);
        let mut names: Vec<String> = Vec::new();
        if let Some(k) = reg_key(HKEY_LOCAL_MACHINE, reg_fonts) {
            for (n, _) in k.enum_values().flatten() {
                if let Some(v) = reg_str(HKEY_LOCAL_MACHINE, reg_fonts, &n) {
                    if v.to_lowercase().starts_with("meslolgs") {
                        names.push(n);
                    }
                }
            }
        }
        for n in names {
            let file = reg_str(HKEY_LOCAL_MACHINE, reg_fonts, &n).unwrap_or_default();
            let _ = reg_delete_value(HKEY_LOCAL_MACHINE, reg_fonts, &n);
            if !file.is_empty() {
                let _ = fs::remove_file(font_dir.join(&file));
            }
            log.ok(&format!("已移除字体: {}", file));
        }
    }

    // 3.5) 移除 cmd 启动提示
    if !keep_files {
        set_console_welcome(ctx, log, true, true);
        set_console_all_users_welcome(log, true, true);
    }

    // 4) bin 与 PATH 里的命令
    if !keep_files {
        for n in [
            "oh-my-posh.exe",
            "fastfetch.exe",
            "theme.omp.json",
            "Set-ScmConsoleFont.ps1",
            "scm-term.cmd",
        ] {
            let _ = fs::remove_file(bin.join(n));
        }
        let _ = fs::remove_dir_all(bin.join("themes"));
        log.ok(&format!("已清理 {}", bin.to_string_lossy()));
    }
    let target = Path::new(&windir()).join("System32").join("scm-term.cmd");
    if target.exists() {
        let _ = fs::remove_file(&target);
        log.ok("已移除命令 scm-term");
    }

    log.info("还原完成。已打开的窗口需要关掉重开才会恢复旧外观。");
    Ok(())
}

// ============================================================ 12. 文件操作

fn file_path_root(full: &str) -> String {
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

fn file_directory_name(full: &str) -> String {
    let root = file_path_root(full);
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

fn file_full_path_raw(input: &str) -> Result<String, String> {
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::Storage::FileSystem::GetFullPathNameW;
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

fn file_convert_path(input: &str) -> Result<String, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("路径不能为空。".to_string());
    }
    let p = expand_env(trimmed);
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
    let rooted = p.starts_with('\\')
        || p.starts_with('/')
        || (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':');
    if !rooted {
        return Err(format!("请使用绝对路径（例如 C:\\Windows）：{}", p));
    }
    let mut full = file_full_path_raw(&p).map_err(|e| format!("路径无法解析：{}", e))?;
    let root = file_path_root(&full);
    if full.len() > root.len() && (full.ends_with('\\') || full.ends_with('/')) {
        full.pop();
    }
    Ok(full)
}

fn file_guard(ctx: &Ctx, input: &str, op: &str) -> Result<String, String> {
    let full = file_convert_path(input)?;
    let root = file_path_root(&full);
    if full == root && op != "Read" {
        return Err(format!("不允许对盘符根执行 {} 操作：{}", op, full));
    }
    if op == "Delete" || op == "Rename" {
        let mut envs: Vec<String> = Vec::new();
        for k in [
            "SystemRoot",
            "ProgramFiles",
            "ProgramFiles(x86)",
            "ProgramData",
            "USERPROFILE",
        ] {
            if let Ok(v) = std::env::var(k) {
                if !v.trim().is_empty() {
                    envs.push(v);
                }
            }
        }
        envs.push(ctx.root_str());
        let cmp = full.trim_end_matches('\\');
        for x in envs {
            if let Ok(f) = file_convert_path(&x) {
                let prot = f.trim_end_matches('\\');
                if cmp.eq_ignore_ascii_case(prot) {
                    return Err(format!("这是受保护的系统目录，不允许 {}：{}", op, full));
                }
            }
        }
    }
    if op == "Write" {
        let parent = file_directory_name(&full);
        if parent.is_empty() {
            return Err(format!("无法确定上级目录：{}", full));
        }
        if !Path::new(&parent).is_dir() {
            return Err(format!("上级目录不存在：{}", parent));
        }
    }
    Ok(full)
}

fn file_join(base: &str, child: &str) -> String {
    if base.is_empty() {
        return child.to_string();
    }
    if base.ends_with('\\') || base.ends_with(':') {
        format!("{}{}", base, child)
    } else {
        format!("{}\\{}", base, child)
    }
}

fn file_leaf(full: &str) -> String {
    let t = full.trim_end_matches('\\');
    match t.rfind('\\') {
        Some(i) => t[i + 1..].to_string(),
        None => t.to_string(),
    }
}

fn remove_path_force(path: &Path) -> Result<(), String> {
    let md = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    let attrs = md.file_attributes();
    let is_reparse = (attrs & 0x400) != 0;
    if is_reparse {
        let followed_dir = fs::metadata(path).map(|m| m.is_dir()).unwrap_or(false);
        if followed_dir {
            return fs::remove_dir(path).map_err(|e| e.to_string());
        }
        return fs::remove_file(path).map_err(|e| e.to_string());
    }
    if md.is_dir() {
        for e in fs::read_dir(path).map_err(|e| e.to_string())? {
            let e = e.map_err(|e| e.to_string())?;
            remove_path_force(&e.path())?;
        }
        let mut perms = md.permissions();
        if perms.readonly() {
            perms.set_readonly(false);
            let _ = fs::set_permissions(path, perms);
        }
        fs::remove_dir(path).map_err(|e| e.to_string())
    } else {
        let mut perms = md.permissions();
        if perms.readonly() {
            perms.set_readonly(false);
            let _ = fs::set_permissions(path, perms);
        }
        fs::remove_file(path).map_err(|e| e.to_string())
    }
}

fn copy_path_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    let md = fs::metadata(src).map_err(|e| e.to_string())?;
    if md.is_dir() {
        fs::create_dir_all(dst).map_err(|e| e.to_string())?;
        for e in fs::read_dir(src).map_err(|e| e.to_string())? {
            let e = e.map_err(|e| e.to_string())?;
            copy_path_recursive(&e.path(), &dst.join(e.file_name()))?;
        }
        Ok(())
    } else {
        if let Some(parent) = dst.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
        }
        fs::copy(src, dst).map_err(|e| e.to_string())?;
        Ok(())
    }
}

fn zip_compress_dir(src_dir: &Path, zip_path: &Path) -> Result<usize, String> {
    let file = fs::File::create(zip_path).map_err(|e| format!("创建压缩包失败：{}", e))?;
    let mut zw = zip::ZipWriter::new(file);
    let opts = zip::write::FileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    let mut count = 0usize;
    let mut stack: Vec<(PathBuf, String)> = vec![(src_dir.to_path_buf(), String::new())];
    while let Some((cur, rel)) = stack.pop() {
        let rd = fs::read_dir(&cur).map_err(|e| format!("读取目录失败：{}", e))?;
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for ent in entries {
            let p = ent.path();
            let name = ent.file_name().to_string_lossy().into_owned();
            let child_rel = if rel.is_empty() {
                name
            } else {
                format!("{}/{}", rel, name)
            };
            if p.is_dir() {
                zw.add_directory(child_rel.clone(), opts)
                    .map_err(|e| format!("写入压缩包失败：{}", e))?;
                count += 1;
                stack.push((p, child_rel));
            } else if p.is_file() {
                let data = fs::read(&p).map_err(|e| format!("读取文件失败：{}", e))?;
                zw.start_file(child_rel, opts)
                    .map_err(|e| format!("写入压缩包失败：{}", e))?;
                zw.write_all(&data)
                    .map_err(|e| format!("写入压缩包失败：{}", e))?;
                count += 1;
            }
        }
    }
    zw.finish().map_err(|e| format!("写入压缩包失败：{}", e))?;
    Ok(count)
}

fn zip_compress_path(src: &Path, zip_path: &Path, is_dir: bool) -> Result<usize, String> {
    if is_dir {
        return zip_compress_dir(src, zip_path);
    }
    let file = fs::File::create(zip_path).map_err(|e| format!("创建压缩包失败：{}", e))?;
    let mut zw = zip::ZipWriter::new(file);
    let opts = zip::write::FileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    let leaf = src
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .ok_or_else(|| "无法从源路径推导压缩包名称，请显式指定目标。".to_string())?;
    let data = fs::read(src).map_err(|e| format!("读取文件失败：{}", e))?;
    zw.start_file(leaf, opts)
        .map_err(|e| format!("写入压缩包失败：{}", e))?;
    zw.write_all(&data)
        .map_err(|e| format!("写入压缩包失败：{}", e))?;
    zw.finish().map_err(|e| format!("写入压缩包失败：{}", e))?;
    Ok(1)
}

fn expand_zip_checked(
    zip_path: &Path,
    dest: &str,
    overwrite: bool,
    dry: bool,
) -> Result<usize, String> {
    let file = fs::File::open(zip_path)
        .map_err(|e| format!("当前系统缺少 ZIP 支持，无法解压：{}", e))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|e| format!("当前系统缺少 ZIP 支持，无法解压：{}", e))?;
    let dest_root = dest.trim_end_matches('\\').to_string();
    let dest_lower = dest_root.to_lowercase();
    let dest_prefix = format!("{}\\", dest_lower);
    let mut plan: Vec<(usize, String, bool)> = Vec::new();
    for i in 0..archive.len() {
        let e = archive.by_index(i).map_err(|e| e.to_string())?;
        let orig = e.name().to_string();
        let rel = orig.replace('/', "\\");
        if rel.split('\\').any(|c| c == "..") {
            return Err(format!("压缩包包含越界路径，已拒绝解压：{}", orig));
        }
        let b = rel.as_bytes();
        let joined = if rel.starts_with('\\')
            || rel.starts_with('/')
            || (b.len() >= 2 && b[1] == b':')
        {
            rel.clone()
        } else {
            format!("{}\\{}", dest_root, rel)
        };
        let target = file_full_path_raw(&joined)
            .map_err(|e| format!("压缩包路径无法解析：{}", e))?;
        let tl = target.to_lowercase();
        if tl != dest_lower && !tl.starts_with(&dest_prefix) {
            return Err(format!("压缩包包含越界路径，已拒绝解压：{}", orig));
        }
        let is_dir = orig.is_empty() || orig.ends_with('/') || orig.ends_with('\\');
        plan.push((i, target, is_dir));
    }
    if !overwrite {
        let mut conflicts: Vec<String> = Vec::new();
        for (_, target, is_dir) in &plan {
            if !*is_dir && Path::new(target).exists() {
                conflicts.push(target.clone());
            }
        }
        if !conflicts.is_empty() {
            let show = conflicts
                .iter()
                .take(3)
                .cloned()
                .collect::<Vec<_>>()
                .join("；");
            return Err(format!(
                "目标已存在 {} 个同名文件，未解压（勾选覆盖后重试）：{}",
                conflicts.len(),
                show
            ));
        }
    }
    if dry {
        return Ok(plan.len());
    }
    fs::create_dir_all(&dest_root).map_err(|e| e.to_string())?;
    let mut n = 0usize;
    for (idx, target, is_dir) in plan {
        if is_dir {
            fs::create_dir_all(&target).map_err(|e| e.to_string())?;
        } else {
            if let Some(parent) = Path::new(&target).parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
            }
            let mut e = archive.by_index(idx).map_err(|e| e.to_string())?;
            let mut data = Vec::new();
            e.read_to_end(&mut data).map_err(|e| e.to_string())?;
            fs::write(&target, &data).map_err(|e| e.to_string())?;
            n += 1;
        }
    }
    Ok(n)
}

fn action_file_mkdir(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let dry = arg_bool(p, "DryRun", false);
    let name = arg_str(p, "Name", "").trim().to_string();
    if name.is_empty() {
        let m = "文件夹名称不能为空。".to_string();
        log.error(&m);
        return Err(m);
    }
    if name == "."
        || name == ".."
        || name
            .chars()
            .any(|c| matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
    {
        let m = format!("文件夹名称包含非法字符：{}", name);
        log.error(&m);
        return Err(m);
    }
    let base = arg_str(p, "Path", "");
    let base = base.trim_end_matches('\\');
    let joined = file_join(base, &name);
    let full = file_guard(ctx, &joined, "Write").map_err(|e| {
        log.error(&e);
        e
    })?;
    if Path::new(&full).exists() {
        let m = format!("目标已存在：{}", full);
        log.error(&m);
        return Err(m);
    }
    if dry {
        log.dry("--- 预览模式，不做任何改动 ---");
        log.dry(&format!("将新建文件夹: {}", full));
        return Ok(());
    }
    fs::create_dir_all(&full).map_err(|e| {
        let m = format!("创建文件夹失败: {}", e);
        log.error(&m);
        m
    })?;
    log.ok(&format!("已新建文件夹: {}", full));
    Ok(())
}

fn action_file_rename(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let dry = arg_bool(p, "DryRun", false);
    let full = file_guard(ctx, &arg_str(p, "Path", ""), "Rename").map_err(|e| {
        log.error(&e);
        e
    })?;
    if !Path::new(&full).exists() {
        let m = format!("路径不存在：{}", full);
        log.error(&m);
        return Err(m);
    }
    let name = arg_str(p, "NewName", "").trim().to_string();
    if name.is_empty() {
        let m = "新名称不能为空。".to_string();
        log.error(&m);
        return Err(m);
    }
    if name == "." || name == ".." {
        let m = "新名称不能是 . 或 ..。".to_string();
        log.error(&m);
        return Err(m);
    }
    if name.encode_utf16().count() > 255 {
        let m = "新名称不能超过 255 个字符。".to_string();
        log.error(&m);
        return Err(m);
    }
    if name
        .chars()
        .any(|c| matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
    {
        let m = format!("新名称包含非法字符：{}", name);
        log.error(&m);
        return Err(m);
    }
    let parent = file_directory_name(&full);
    let dest = file_join(&parent, &name);
    if Path::new(&dest).exists() {
        let m = format!("目标名称已存在：{}", dest);
        log.error(&m);
        return Err(m);
    }
    if dry {
        log.dry("--- 预览模式，不做任何改动 ---");
        log.dry(&format!("将重命名: {} → {}", full, dest));
        return Ok(());
    }
    fs::rename(&full, &dest).map_err(|e| {
        let m = format!("重命名失败: {}", e);
        log.error(&m);
        m
    })?;
    log.ok(&format!("已重命名: {} → {}", full, dest));
    Ok(())
}

fn action_file_delete(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let dry = arg_bool(p, "DryRun", false);
    let recurse = arg_bool(p, "Recurse", false);
    let full = file_guard(ctx, &arg_str(p, "Path", ""), "Delete").map_err(|e| {
        log.error(&e);
        e
    })?;
    let md = match fs::symlink_metadata(&full) {
        Ok(m) => m,
        Err(_) => {
            let m = format!("路径不存在：{}", full);
            log.error(&m);
            return Err(m);
        }
    };
    let attrs = md.file_attributes();
    let is_reparse = (attrs & 0x400) != 0;
    let is_dir = (attrs & 0x10) != 0;
    if is_dir && is_reparse {
        if dry {
            log.dry("--- 预览模式，不做任何改动 ---");
            log.dry(&format!("将删除目录链接: {}", full));
            return Ok(());
        }
        fs::remove_dir(&full).map_err(|e| {
            let m = format!("删除失败: {}", e);
            log.error(&m);
            m
        })?;
        log.ok(&format!("已删除: {}", full));
        return Ok(());
    }
    if is_dir && !recurse {
        let has_child = fs::read_dir(&full)
            .map(|mut rd| rd.next().is_some())
            .unwrap_or(false);
        if has_child {
            let m = "目录非空，需要递归删除。".to_string();
            log.error(&m);
            return Err(m);
        }
    }
    if dry {
        log.dry("--- 预览模式，不做任何改动 ---");
        log.dry(&format!("将删除: {}", full));
        return Ok(());
    }
    remove_path_force(Path::new(&full)).map_err(|e| {
        let m = format!("删除失败: {}", e);
        log.error(&m);
        m
    })?;
    log.ok(&format!("已删除: {}", full));
    Ok(())
}

fn action_file_save(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let dry = arg_bool(p, "DryRun", false);
    let full = file_guard(ctx, &arg_str(p, "Path", ""), "Write").map_err(|e| {
        log.error(&e);
        e
    })?;
    if Path::new(&full).is_dir() {
        let m = format!("目标是目录，不能写文本：{}", full);
        log.error(&m);
        return Err(m);
    }
    let text = arg_str(p, "Text", "");
    let mut has_bom = false;
    if Path::new(&full).is_file() {
        if let Ok(mut f) = fs::File::open(&full) {
            let mut b = [0u8; 3];
            if f.read(&mut b).map(|n| n == 3).unwrap_or(false) && b == [0xEF, 0xBB, 0xBF] {
                has_bom = true;
            }
        }
    }
    let byte_count = text.as_bytes().len();
    if dry {
        log.dry("--- 预览模式，不做任何改动 ---");
        log.dry(&format!("将写入 {} 字节到 {}", byte_count, full));
        return Ok(());
    }
    let dir = file_directory_name(&full);
    let leaf = file_leaf(&full);
    let tmp = Path::new(&dir).join(format!(".{}.tmp-{}", leaf, std::process::id()));
    let mut bytes: Vec<u8> = Vec::with_capacity(byte_count + 3);
    if has_bom {
        bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    }
    bytes.extend_from_slice(text.as_bytes());
    let res = fs::write(&tmp, &bytes).and_then(|_| fs::rename(&tmp, &full));
    if let Err(e) = res {
        let _ = fs::remove_file(&tmp);
        let m = format!("写入失败: {}", e);
        log.error(&m);
        return Err(m);
    }
    log.ok(&format!("已保存 {} 字节到 {}", byte_count, full));
    Ok(())
}

fn file_resolve_copy_target(
    ctx: &Ctx,
    source: &str,
    destination: &str,
) -> Result<(String, String), String> {
    let src = file_guard(ctx, source, "Read")?;
    if !Path::new(&src).exists() {
        return Err(format!("源路径不存在：{}", src));
    }
    let dst = file_convert_path(destination)?;
    let mut target = dst.clone();
    if Path::new(&dst).is_dir() {
        let leaf = Path::new(src.trim_end_matches('\\'))
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        target = file_join(&dst, &leaf);
    }
    file_guard(ctx, &target, "Write")?;
    if Path::new(&src).is_dir() {
        let src_norm = format!("{}\\", src.trim_end_matches('\\'));
        let tgt_norm = format!("{}\\", target.trim_end_matches('\\'));
        if tgt_norm.to_lowercase().starts_with(&src_norm.to_lowercase()) {
            return Err(format!("不能把目录复制/移动到它自身或子目录：{}", src));
        }
    }
    Ok((src, target))
}

fn action_file_copy(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let dry = arg_bool(p, "DryRun", false);
    let overwrite = arg_bool(p, "Overwrite", false);
    let (src, target) = file_resolve_copy_target(
        ctx,
        &arg_str(p, "Path", ""),
        &arg_str(p, "Destination", ""),
    )
    .map_err(|e| {
        log.error(&e);
        e
    })?;
    if Path::new(&target).exists() {
        if !overwrite {
            let m = format!("目标已存在：{}（勾选覆盖后重试）", target);
            log.error(&m);
            return Err(m);
        }
        if !dry {
            remove_path_force(Path::new(&target)).map_err(|e| {
                let m = format!("删除已存在的目标失败: {}", e);
                log.error(&m);
                m
            })?;
        }
    }
    if dry {
        log.dry("--- 预览模式，不做任何改动 ---");
        log.dry(&format!("将复制: {} → {}", src, target));
        return Ok(());
    }
    copy_path_recursive(Path::new(&src), Path::new(&target)).map_err(|e| {
        let m = format!("复制失败: {}", e);
        log.error(&m);
        m
    })?;
    log.ok(&format!("已复制: {} → {}", src, target));
    Ok(())
}

fn action_file_move(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let dry = arg_bool(p, "DryRun", false);
    let overwrite = arg_bool(p, "Overwrite", false);
    let (src, target) = file_resolve_copy_target(
        ctx,
        &arg_str(p, "Path", ""),
        &arg_str(p, "Destination", ""),
    )
    .map_err(|e| {
        log.error(&e);
        e
    })?;
    if Path::new(&target).exists() {
        if !overwrite {
            let m = format!("目标已存在：{}（勾选覆盖后重试）", target);
            log.error(&m);
            return Err(m);
        }
        if !dry {
            remove_path_force(Path::new(&target)).map_err(|e| {
                let m = format!("删除已存在的目标失败: {}", e);
                log.error(&m);
                m
            })?;
        }
    }
    if dry {
        log.dry("--- 预览模式，不做任何改动 ---");
        log.dry(&format!("将移动: {} → {}", src, target));
        return Ok(());
    }
    if let Err(_) = fs::rename(&src, &target) {
        copy_path_recursive(Path::new(&src), Path::new(&target)).and_then(|_| {
            remove_path_force(Path::new(&src))
        }).map_err(|e| {
            let m = format!("移动失败: {}", e);
            log.error(&m);
            m
        })?;
    }
    log.ok(&format!("已移动: {} → {}", src, target));
    Ok(())
}

fn action_file_compress(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let dry = arg_bool(p, "DryRun", false);
    let src = file_guard(ctx, &arg_str(p, "Path", ""), "Read").map_err(|e| {
        log.error(&e);
        e
    })?;
    if !Path::new(&src).exists() {
        let m = format!("源路径不存在：{}", src);
        log.error(&m);
        return Err(m);
    }
    let src_is_dir = Path::new(&src).is_dir();
    let mut dest_in = arg_str(p, "Destination", "");
    if dest_in.is_empty() {
        let parent = file_directory_name(&src);
        let leaf = Path::new(src.trim_end_matches('\\'))
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        if leaf.is_empty() {
            let m = "无法从源路径推导压缩包名称，请显式指定目标。".to_string();
            log.error(&m);
            return Err(m);
        }
        let mut l = leaf;
        if !l.to_lowercase().ends_with(".zip") {
            l.push_str(".zip");
        }
        dest_in = file_join(&parent, &l);
    }
    let dst = file_convert_path(&dest_in).map_err(|e| {
        log.error(&e);
        e
    })?;
    if !dst.to_lowercase().ends_with(".zip") {
        let m = format!("压缩包目标必须以 .zip 结尾：{}", dst);
        log.error(&m);
        return Err(m);
    }
    if Path::new(&dst).exists() {
        let m = format!("压缩包已存在：{}", dst);
        log.error(&m);
        return Err(m);
    }
    file_guard(ctx, &dst, "Write").map_err(|e| {
        log.error(&e);
        e
    })?;
    if src_is_dir {
        let src_norm = format!("{}\\", src.trim_end_matches('\\'));
        let dst_norm = dst.trim_end_matches('\\');
        if dst_norm.to_lowercase().starts_with(&src_norm.to_lowercase()) {
            let m = "不能把压缩包放进被压缩的目录里。".to_string();
            log.error(&m);
            return Err(m);
        }
    }
    if dry {
        log.dry("--- 预览模式，不做任何改动 ---");
        log.dry(&format!("将压缩: {} → {}", src, dst));
        return Ok(());
    }
    let n = zip_compress_path(Path::new(&src), Path::new(&dst), src_is_dir).map_err(|e| {
        log.error(&e);
        e
    })?;
    log.ok(&format!("已压缩 {} 个条目到 {}", n, dst));
    Ok(())
}

fn action_file_expand(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let dry = arg_bool(p, "DryRun", false);
    let overwrite = arg_bool(p, "Overwrite", false);
    let zip_path = file_guard(ctx, &arg_str(p, "Path", ""), "Read").map_err(|e| {
        log.error(&e);
        e
    })?;
    if !Path::new(&zip_path).is_file() {
        let m = format!("压缩包不存在：{}", zip_path);
        log.error(&m);
        return Err(m);
    }
    if !zip_path.to_lowercase().ends_with(".zip") {
        let m = "当前只支持 .zip 压缩包。".to_string();
        log.error(&m);
        return Err(m);
    }
    let dst = file_convert_path(&arg_str(p, "Destination", "")).map_err(|e| {
        log.error(&e);
        e
    })?;
    if Path::new(&dst).is_file() {
        let m = format!("解压目标已存在且是文件：{}", dst);
        log.error(&m);
        return Err(m);
    }
    file_guard(ctx, &dst, "Write").map_err(|e| {
        log.error(&e);
        e
    })?;
    let n = expand_zip_checked(Path::new(&zip_path), &dst, overwrite, dry).map_err(|e| {
        log.error(&e);
        e
    })?;
    if dry {
        log.dry("--- 预览模式，不做任何改动 ---");
        log.dry(&format!("将解压 {} 个条目到 {}", n, dst));
    } else {
        log.ok(&format!("已解压 {} 个文件到 {}", n, dst));
    }
    Ok(())
}

// ============================================================ 13. 导出日志

fn log_export_validate_path(path: &str) -> Result<String, String> {
    let expanded = expand_env(path.trim());
    if expanded.is_empty() {
        return Err("导出路径不能为空。".to_string());
    }
    let b = expanded.as_bytes();
    let drive_rel = b.len() >= 2
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && (b.len() == 2 || (b[2] != b'\\' && b[2] != b'/'));
    let rooted = expanded.starts_with('\\')
        || expanded.starts_with('/')
        || (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':');
    if drive_rel || !rooted {
        return Err(format!("请使用绝对路径导出：{}", expanded));
    }
    let full = file_full_path_raw(&expanded).map_err(|e| format!("导出路径无法解析：{}", e))?;
    if Path::new(&full).is_dir() {
        return Err(format!("导出路径是目录：{}", full));
    }
    let parent = file_directory_name(&full);
    if parent.is_empty() || !Path::new(&parent).is_dir() {
        return Err(format!("导出目录不存在：{}", parent));
    }
    Ok(full)
}

fn action_log_export(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let dry = arg_bool(p, "DryRun", false);
    let levels = ["All", "Error", "Warning", "Information"];
    let ranges = ["1h", "6h", "24h", "7d", "30d", "all"];
    let formats = ["Csv", "Text"];
    let level = combo_or(p, "Level", &levels, "All");
    let since = combo_or(p, "Since", &ranges, "24h");
    let format = combo_or(p, "Format", &formats, "Csv");
    let src_raw = arg_str(p, "Source", "");
    let source = if src_raw.trim().is_empty() {
        "event:System".to_string()
    } else {
        src_raw.trim().to_string()
    };
    let keyword = arg_str(p, "Keyword", "");
    let path = arg_str(p, "Path", "");
    log.head("导出日志");
    log.info(&format!(
        "日志源: {}  级别: {}  时间范围: {}  格式: {}",
        source, level, since, format
    ));
    if dry {
        let read_args = json!({
            "Source": source,
            "Max": 2000,
            "Level": level,
            "Since": since,
            "Keyword": keyword,
        });
        let v = call_handle(crate::logs::handle, "read", &read_args, ctx, log)?;
        let count = v
            .get("Data")
            .and_then(|d| d.get("Count"))
            .and_then(|c| c.as_i64())
            .unwrap_or(0);
        let full = log_export_validate_path(&path).map_err(|e| {
            log.error(&e);
            e
        })?;
        log.dry("--- 预览模式，不做任何改动 ---");
        log.info(&format!(
            "将导出 {} 条日志到 {}（格式 {}）",
            count, full, format
        ));
        return Ok(());
    }
    let args = json!({
        "Source": source,
        "Max": 2000,
        "Level": level,
        "Since": since,
        "Keyword": keyword,
        "Path": path,
        "Format": format,
    });
    let v = call_handle(crate::logs::handle, "export", &args, ctx, log)?;
    let data = v.get("Data").cloned().unwrap_or(Value::Null);
    let rows = data.get("Rows").and_then(|x| x.as_i64()).unwrap_or(0);
    let out_path = val_display(data.get("Path"));
    log.ok(&format!("已导出 {} 条日志到 {}", rows, out_path));
    Ok(())
}

// ============================================================ 14. 配置备份 / 恢复

const CONFIG_BACKUP_ITEMS: [&str; 5] = [
    "lib\\catalog.user.json",
    "launcher\\programs.json",
    "state\\pipeline.json",
    "state\\role-cache.json",
    "state\\hosts\\hosts.json",
];

fn action_backup_export(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let dry = arg_bool(p, "DryRun", false);
    let dest_in = arg_str(p, "Destination", "");
    let raw_dest = if dest_in.trim().is_empty() {
        file_join(
            &ctx.backup_dir().to_string_lossy(),
            &format!("config-{}.zip", stamp_compact()),
        )
    } else {
        dest_in
    };
    let dst = file_convert_path(&raw_dest).map_err(|e| {
        log.error(&e);
        e
    })?;
    if !dst.to_lowercase().ends_with(".zip") {
        let m = format!("备份目标必须以 .zip 结尾：{}", dst);
        log.error(&m);
        return Err(m);
    }
    if Path::new(&dst).exists() {
        let m = format!("备份文件已存在：{}", dst);
        log.error(&m);
        return Err(m);
    }
    let mut present: Vec<String> = Vec::new();
    for rel in CONFIG_BACKUP_ITEMS {
        let src = ctx.root.join(rel);
        if src.is_file() {
            present.push(rel.to_string());
        }
    }
    if dry {
        log.head("配置备份");
        log.info(&format!(
            "将要以 {} 个文件写入: {}",
            present.len(),
            dst
        ));
        for f in &present {
            log.info(&format!("  包含: {}", f));
        }
        return Ok(());
    }
    if present.is_empty() {
        let m = "没有找到可备份的配置文件（可能还没使用过相关功能）。".to_string();
        log.error(&m);
        return Err(m);
    }
    let stage = std::env::temp_dir().join(format!("scm-config-{}", random_hex(8)));
    let res = (|| -> Result<(), String> {
        fs::create_dir_all(&stage).map_err(|e| e.to_string())?;
        for rel in &present {
            let src = ctx.root.join(rel);
            let tgt = stage.join(rel);
            if let Some(parent) = tgt.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            fs::copy(&src, &tgt).map_err(|e| format!("复制配置文件失败（{}）: {}", rel, e))?;
        }
        let manifest = json!({
            "Version": 1,
            "CreatedAt": chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, false),
            "Machine": computer_name(),
            "User": std::env::var("USERNAME").unwrap_or_default(),
            "ToolRoot": ctx.root_str(),
            "Files": present,
            "Note": "SCM 配置备份：只含可重建的用户配置，不含口令与日志。",
        });
        let mtxt = serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())?;
        write_text_utf8(&stage.join("manifest.json"), &mtxt)?;
        if let Some(parent) = Path::new(&dst).parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
        }
        zip_compress_dir(&stage, Path::new(&dst))?;
        Ok(())
    })();
    let _ = fs::remove_dir_all(&stage);
    res.map_err(|e| {
        log.error(&e);
        e
    })?;
    log.head("配置备份");
    log.ok(&format!("已备份 {} 个文件到 {}", present.len(), dst));
    for f in &present {
        log.info(&format!("  包含: {}", f));
    }
    Ok(())
}

fn action_backup_import(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let dry = arg_bool(p, "DryRun", false);
    let zip_s = file_convert_path(&arg_str(p, "Path", "")).map_err(|e| {
        log.error(&e);
        e
    })?;
    if !Path::new(&zip_s).is_file() {
        let m = format!("备份文件不存在：{}", zip_s);
        log.error(&m);
        return Err(m);
    }
    if !zip_s.to_lowercase().ends_with(".zip") {
        let m = "只支持 .zip 备份包。".to_string();
        log.error(&m);
        return Err(m);
    }
    let backup_dir = ctx
        .backup_dir()
        .join(format!("config-restore-{}", stamp_compact()));
    let stage = std::env::temp_dir().join(format!("scm-restore-{}", random_hex(8)));
    let res = (|| -> Result<Vec<String>, String> {
        fs::create_dir_all(&stage).map_err(|e| e.to_string())?;
        expand_zip_checked(Path::new(&zip_s), &stage.to_string_lossy(), true, false)?;
        let mf_path = stage.join("manifest.json");
        if !mf_path.is_file() {
            return Err("备份包缺少 manifest.json，不是本工具生成的配置备份。".to_string());
        }
        let mf_raw = fs::read_to_string(&mf_path).map_err(|e| e.to_string())?;
        let mf_raw = mf_raw.trim_start_matches('\u{feff}');
        let mf: Value =
            serde_json::from_str(mf_raw).map_err(|_| "manifest.json 无法解析。".to_string())?;
        let files = mf
            .get("Files")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let mut restore: Vec<String> = Vec::new();
        for f in files {
            let rel = match f.as_str() {
                Some(s) => s,
                None => continue,
            };
            let rel_norm = rel.trim_start_matches('\\');
            if rel_norm.split('\\').any(|c| c == "..") {
                return Err(format!("备份清单包含越界路径：{}", rel_norm));
            }
            if !CONFIG_BACKUP_ITEMS
                .iter()
                .any(|a| a.eq_ignore_ascii_case(rel_norm))
            {
                return Err(format!("备份清单包含不允许恢复的路径：{}", rel_norm));
            }
            if stage.join(rel_norm).is_file() {
                restore.push(rel_norm.to_string());
            }
        }
        if restore.is_empty() {
            return Err("备份包里没有可恢复的配置文件。".to_string());
        }
        if !dry {
            for rel in &restore {
                let src = stage.join(rel);
                let tgt = ctx.root.join(rel);
                if let Some(parent) = tgt.parent() {
                    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                if tgt.is_file() {
                    let bk = backup_dir.join(rel);
                    if let Some(parent) = bk.parent() {
                        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                    }
                    fs::copy(&tgt, &bk).map_err(|e| format!("备份原文件失败（{}）: {}", rel, e))?;
                }
                fs::copy(&src, &tgt).map_err(|e| format!("恢复文件失败（{}）: {}", rel, e))?;
            }
        }
        Ok(restore)
    })();
    let _ = fs::remove_dir_all(&stage);
    let restore = match res {
        Ok(v) => v,
        Err(e) => {
            log.error(&e);
            return Err(e);
        }
    };
    log.head("配置恢复");
    if dry {
        log.info(&format!(
            "将要从 {} 恢复 {} 个文件",
            zip_s,
            restore.len()
        ));
    } else {
        log.ok(&format!(
            "已从 {} 恢复 {} 个文件；原文件在 {}",
            zip_s,
            restore.len(),
            backup_dir.to_string_lossy()
        ));
    }
    for f in &restore {
        log.info(&format!("  {}", f));
    }
    Ok(())
}

// ============================================================ 15. 维护 / 软件动作封装

fn combo_or(p: &Value, key: &str, options: &[&str], fallback: &str) -> String {
    let pick = |n: i64| -> Option<String> {
        if n >= 1 && (n as usize) <= options.len() {
            Some(options[(n - 1) as usize].to_string())
        } else {
            None
        }
    };
    let res = match p.get(key) {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => {
            let t = s.trim();
            if t.is_empty() {
                None
            } else if let Ok(n) = t.parse::<i64>() {
                pick(n)
            } else {
                options
                    .iter()
                    .find(|o| o.eq_ignore_ascii_case(t))
                    .map(|o| o.to_string())
            }
        }
        Some(Value::Number(n)) => n.as_i64().and_then(pick),
        Some(Value::Bool(b)) => {
            if *b {
                pick(1)
            } else {
                None
            }
        }
        _ => None,
    };
    res.unwrap_or_else(|| fallback.to_string())
}

fn action_maint_wrapped(id: &str, p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let dry = arg_bool(p, "DryRun", false);
    let locs = ["My", "Root", "CA", "TrustedPeople"];
    let (mode, args, title): (&str, Value, &str) = match id {
        "cert-import" => (
            "cert-import",
            json!({
                "Path": arg_str(p, "Path", ""),
                "Password": arg_str(p, "Password", ""),
                "Location": combo_or(p, "Location", &locs, "My"),
                "DryRun": dry,
            }),
            "导入证书",
        ),
        "cert-export" => (
            "cert-export",
            json!({
                "Thumbprint": arg_str(p, "Thumbprint", ""),
                "Path": arg_str(p, "Path", ""),
                "Format": combo_or(p, "Format", &["cer", "pfx"], "cer"),
                "Password": arg_str(p, "Password", ""),
                "Location": combo_or(p, "Location", &locs, "My"),
                "DryRun": dry,
            }),
            "导出证书",
        ),
        "cert-remove" => (
            "cert-remove",
            json!({
                "Thumbprint": arg_str(p, "Thumbprint", ""),
                "Location": combo_or(p, "Location", &locs, "My"),
                "DryRun": dry,
            }),
            "删除证书",
        ),
        "driver-export" => (
            "driver-export",
            json!({
                "Path": arg_str(p, "Path", ""),
                "DryRun": dry,
            }),
            "导出驱动",
        ),
        "driver-import" => (
            "driver-import",
            json!({
                "Path": arg_str(p, "Path", ""),
                "DryRun": dry,
            }),
            "导入驱动",
        ),
        "startup-toggle" => (
            "startup-toggle",
            json!({
                "Id": arg_str(p, "Id", ""),
                "Enabled": arg_bool(p, "Enabled", false),
                "DryRun": dry,
            }),
            "启用 / 禁用启动项",
        ),
        "sysbackup-create" => (
            "backup-create",
            json!({
                "OutDir": arg_str(p, "OutDir", ""),
                "WithDrivers": arg_bool(p, "WithDrivers", false),
                "FullRegistry": arg_bool(p, "FullRegistry", false),
                "DryRun": dry,
            }),
            "创建系统状态备份",
        ),
        "sysbackup-share" => (
            "backup-share",
            json!({
                "File": arg_str(p, "File", ""),
                "Share": arg_str(p, "Share", ""),
                "Keep": arg_i64(p, "Keep", 5),
                "DryRun": dry,
            }),
            "复制备份到共享",
        ),
        "sysbackup-task" => (
            "backup-task-install",
            json!({
                "Share": arg_str(p, "Share", ""),
                "Keep": arg_i64(p, "Keep", 5),
                "Time": arg_str(p, "Time", "03:00"),
                "WithDrivers": arg_bool(p, "WithDrivers", false),
                "FullRegistry": arg_bool(p, "FullRegistry", false),
                "DryRun": dry,
            }),
            "安装每日备份计划任务",
        ),
        _ => return Err(format!("未知维护动作：{}", id)),
    };
    log.head(title);
    let v = call_handle(crate::maint::handle, mode, &args, ctx, log)?;
    let data = v.get("Data").cloned().unwrap_or(Value::Null);
    if dry {
        log.dry("--- 预览模式，不做任何改动 ---");
        match id {
            "cert-export" => log.dry(&format!("将导出证书到: {}", val_display(data.get("Path")))),
            "startup-toggle" => log.dry(&format!(
                "将{}启动项: {}",
                if arg_bool(p, "Enabled", false) {
                    "启用"
                } else {
                    "禁用"
                },
                arg_str(p, "Id", "")
            )),
            "sysbackup-create" => {
                log.dry(&format!("将创建系统状态备份: {}", val_display(data.get("File"))))
            }
            "sysbackup-share" => log.dry(&format!(
                "将复制 {} → {}",
                arg_str(p, "File", ""),
                arg_str(p, "Share", "")
            )),
            "sysbackup-task" => log.dry("将注册计划任务 ScmPlus-SysBackup。"),
            _ => {}
        }
        return Ok(());
    }
    match id {
        "cert-import" => log.ok("证书已导入本机证书存储。"),
        "cert-export" => log.ok(&format!("证书已导出: {}", val_display(data.get("Path")))),
        "cert-remove" => log.ok("证书已删除。"),
        "driver-export" => {
            let n = data.get("InfCount").and_then(|x| x.as_i64()).unwrap_or(0);
            log.ok(&format!(
                "已导出 {} 个驱动到: {}",
                n,
                val_display(data.get("Path"))
            ));
        }
        "driver-import" => {
            log.ok(&format!("已从 {} 导入驱动。", val_display(data.get("Path"))));
            let out = val_display(data.get("Output"));
            if !out.is_empty() {
                log.info(&out);
            }
        }
        "startup-toggle" => log.ok(&format!(
            "启动项 {} 已{}。",
            val_display(data.get("Id")),
            if arg_bool(p, "Enabled", false) {
                "启用"
            } else {
                "禁用"
            }
        )),
        "sysbackup-create" => {
            log.ok(&format!(
                "系统状态备份已生成: {}",
                val_display(data.get("File"))
            ));
            let sha = val_display(data.get("Sha256"));
            if !sha.is_empty() {
                log.info(&format!("SHA256: {}", sha));
            }
        }
        "sysbackup-share" => log.ok(&format!(
            "已复制备份到共享: {}",
            val_display(data.get("Dest"))
        )),
        "sysbackup-task" => log.ok("计划任务 ScmPlus-SysBackup 已注册。"),
        _ => log.ok("完成。"),
    }
    Ok(())
}

fn action_software_wrapped(id: &str, p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let dry = arg_bool(p, "DryRun", false);
    let (mode, args, title): (&str, Value, &str) = match id {
        "software-uninstall" => (
            "uninstall",
            json!({
                "Key": arg_str(p, "Key", ""),
                "DryRun": dry,
            }),
            "静默卸载软件",
        ),
        "software-export" => (
            "export",
            json!({
                "Path": arg_str(p, "Path", ""),
            }),
            "导出软件清单",
        ),
        "smb-grant" => (
            "share-grant",
            json!({
                "Name": arg_str(p, "Name", ""),
                "Account": arg_str(p, "Account", ""),
                "Access": combo_or(p, "Access", &["Full", "Change", "Read"], "Read"),
                "DryRun": dry,
            }),
            "授予 SMB 共享权限",
        ),
        "smb-revoke" => (
            "share-revoke",
            json!({
                "Name": arg_str(p, "Name", ""),
                "Account": arg_str(p, "Account", ""),
                "DryRun": dry,
            }),
            "收回 SMB 共享权限",
        ),
        "ntfs-set" => (
            "acl-set",
            json!({
                "Path": arg_str(p, "Path", ""),
                "Account": arg_str(p, "Account", ""),
                "Rights": combo_or(
                    p,
                    "Rights",
                    &["FullControl", "Modify", "ReadAndExecute", "Read", "Write"],
                    "Read"
                ),
                "Type": combo_or(p, "Type", &["Allow", "Deny"], "Allow"),
                "Inherit": combo_or(
                    p,
                    "Inherit",
                    &[
                        "ContainerInherit,ObjectInherit",
                        "ContainerInherit",
                        "ObjectInherit",
                        "None"
                    ],
                    "ContainerInherit,ObjectInherit"
                ),
                "DryRun": dry,
            }),
            "设置 NTFS 权限",
        ),
        _ => return Err(format!("未知软件动作：{}", id)),
    };
    log.head(title);
    if id == "software-export" && dry {
        log.dry(&format!("[预览] 将导出软件清单到 {}", arg_str(p, "Path", "")));
        return Ok(());
    }
    let v = call_handle(crate::software::handle, mode, &args, ctx, log)?;
    let data = v.get("Data").cloned().unwrap_or(Value::Null);
    if id == "software-export" {
        log.ok(&format!("软件清单已导出: {}", val_display(data.get("Path"))));
        return Ok(());
    }
    if dry {
        log.dry("--- 预览模式，不做任何改动 ---");
        if id == "software-uninstall" {
            let name = val_display(data.get("Name"));
            if !name.is_empty() {
                log.info(&format!("将静默卸载: {}", name));
                log.info(&format!("命令: {}", val_display(data.get("Command"))));
            }
        }
        return Ok(());
    }
    match id {
        "software-uninstall" => {
            let name = val_display(data.get("Name"));
            let code = data.get("ExitCode").and_then(|x| x.as_i64()).unwrap_or(-1);
            log.ok(&format!("已执行卸载命令「{}」，退出码 {}。", name, code));
        }
        "smb-grant" => log.ok("已授予 SMB 共享权限。"),
        "smb-revoke" => log.ok("已收回 SMB 共享权限。"),
        "ntfs-set" => log.ok("已设置 NTFS 权限。"),
        _ => log.ok("完成。"),
    }
    Ok(())
}

// ============================================================ 16. 脚本库

fn action_script_run(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let id = arg_str(p, "Id", "");
    let dry = arg_bool(p, "DryRun", false);
    let timeout_sec = arg_i64(p, "TimeoutSec", 600);
    log.head("运行维护脚本");
    log.info(&format!("脚本 Id: {}", id));
    let args = json!({
        "Id": id,
        "DryRun": dry,
        "TimeoutSec": timeout_sec,
    });
    let v = call_handle(crate::scripts::handle, "run", &args, ctx, log)?;
    let data = v.get("Data").cloned().unwrap_or(Value::Null);
    if bool_json(data.get("DryRun")) {
        log.info(&format!(
            "路径: {}",
            val_display(data.get("Path"))
        ));
        log.info(&format!("风险: {}", val_display(data.get("Risk"))));
        log.info(&format!("SHA256: {}", val_display(data.get("Sha256"))));
        log.ok("（预览模式：未执行脚本）");
        return Ok(());
    }
    let name = val_display(data.get("Name"));
    let code = data.get("ExitCode").and_then(|x| x.as_i64()).unwrap_or(-1);
    let secs = data.get("Seconds").and_then(|x| x.as_f64()).unwrap_or(0.0);
    let ok = data
        .get("Ok")
        .and_then(|x| x.as_bool())
        .unwrap_or(code == 0);
    if ok {
        log.ok(&format!(
            "脚本 {} 结束，退出码 {}，用时 {:.1} 秒",
            name, code, secs
        ));
    } else {
        log.warn(&format!(
            "脚本 {} 结束，退出码 {}，用时 {:.1} 秒",
            name, code, secs
        ));
    }
    let out = val_display(data.get("Output"));
    if !out.is_empty() {
        log.info(&format!("输出:\n{}", out));
    }
    let err = val_display(data.get("Error"));
    if !err.is_empty() {
        log.warn(&format!("错误输出:\n{}", err));
    }
    Ok(())
}
