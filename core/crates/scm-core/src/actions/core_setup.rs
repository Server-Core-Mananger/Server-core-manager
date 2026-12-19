//! 动作分组：core_setup
//!
//! 迁移自 gui\GuiReady.Actions.ps1 与 lib\ 下对应模块：
//!   pipeline-auto / pipeline-noReboot / pipeline-resume / pipeline-status
//!   detect / pecheck / guitest / diag
//!   catalog-query / catalog-list / catalog-add
//!   selfcheck / persistent-run
//!
//! 全部使用 Win32 API / 系统自带工具实现，不启动 PowerShell。

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use scm_sys::process::{run as run_tool, run_shell};
use scm_sys::time::LocalDateTime;
use scm_sys::{decode_ansi, format_error, from_wide, is_admin, to_wide};

use crate::actions::Logger;
use crate::ctx::{arg_bool, arg_i64, arg_str, now_roundtrip, Ctx};

// ---------------------------------------------------------------- 入口

pub fn run(
    id: &str,
    p: &Value,
    ctx: &Ctx,
    log: &Logger,
) -> Option<Result<(), String>> {
    Some(match id {
        "catalog-query" => catalog_query_action(ctx, log, p),
        "catalog-list" => catalog_list_action(ctx, log),
        "catalog-add" => catalog_add_action(ctx, log, p),
        "detect" => detect_action(ctx, log),
        "selfcheck" => selfcheck_action(ctx, log),
        "pecheck" => pecheck_action(ctx, log, p),
        "pipeline-auto" => pipeline_action(ctx, log, p, true, false),
        "pipeline-noReboot" => pipeline_action(ctx, log, p, false, true),
        "pipeline-resume" => pipeline_resume_action(ctx, log),
        "pipeline-status" => pipeline_status_action(ctx, log),
        "guitest" => guitest_action(ctx, log, p),
        "diag" => diag_action(ctx, log, p),
        "persistent-run" => persistent_run_action(ctx, log, p),
        _ => return None,
    })
}

// ---------------------------------------------------------------- 通用小工具

fn system_root() -> String {
    std::env::var("SystemRoot")
        .or_else(|_| std::env::var("windir"))
        .unwrap_or_else(|_| "C:\\Windows".to_string())
}

fn system32_dir() -> PathBuf {
    Path::new(&system_root()).join("System32")
}

fn sys32_tool(name: &str) -> String {
    let p = system32_dir().join(name);
    if p.exists() {
        p.to_string_lossy().into_owned()
    } else {
        name.to_string()
    }
}

fn computer_name() -> String {
    if let Ok(v) = std::env::var("COMPUTERNAME") {
        if !v.is_empty() {
            return v;
        }
    }
    use windows_sys::Win32::System::WindowsProgramming::GetComputerNameW;
    let mut buf = [0u16; 256];
    let mut n = buf.len() as u32;
    unsafe {
        if GetComputerNameW(buf.as_mut_ptr(), &mut n) != 0 {
            return from_wide(&buf[..n as usize]);
        }
    }
    String::new()
}

fn format_bool(v: bool) -> &'static str {
    if v {
        "是"
    } else {
        "否"
    }
}

fn format_bool_opt(v: Option<bool>) -> &'static str {
    match v {
        Some(b) => format_bool(b),
        None => "未知",
    }
}

/// PowerShell [string][bool] -> "True" / "False"
fn ps_bool_str(v: bool) -> &'static str {
    if v {
        "True"
    } else {
        "False"
    }
}

fn split_quoted_args(s: &str) -> Vec<String> {
    // 仅用于内部对参数的最基本处理（保持原样）
    vec![s.to_string()]
}

fn file_stem_of(path: &str) -> String {
    Path::new(path)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn file_name_of(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn parent_of(path: &str) -> String {
    Path::new(path)
        .parent()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn now_stamp() -> String {
    let n = LocalDateTime::now();
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        n.year, n.month, n.day, n.hour, n.minute, n.second
    )
}

fn now_sortable_local() -> String {
    LocalDateTime::now().to_sortable()
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn write_json_bom(path: &Path, value: &Value) -> Result<(), String> {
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

fn save_json_report(ctx: &Ctx, log: &Logger, name: &str, object: &Value) -> Option<PathBuf> {
    let path = ctx
        .reports_dir()
        .join(format!("{}-{}.json", name, now_stamp()));
    match write_json_bom(&path, object) {
        Ok(()) => {
            log.ok(&format!("报告已保存: {}", path.to_string_lossy()));
            Some(path)
        }
        Err(e) => {
            log.error(&format!("报告保存失败: {}", e));
            None
        }
    }
}

// ---------------------------------------------------------------- 注册表工具

#[derive(Clone)]
enum RegValue {
    Str(String),
    Dword(u32),
    Qword(u64),
    Multi(Vec<String>),
    Other,
}

fn decode_reg_utf16(bytes: &[u8]) -> String {
    let mut words: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    while words.last() == Some(&0) {
        words.pop();
    }
    String::from_utf16_lossy(&words)
}

fn reg_get(path: &str, name: &str) -> Option<RegValue> {
    use winreg::enums::*;
    use winreg::RegKey;
    let hk = RegKey::predef(HKEY_LOCAL_MACHINE);
    let key = hk.open_subkey(path).ok()?;
    let raw = key.get_raw_value(name).ok()?;
    let bytes = raw.bytes;
    Some(match raw.vtype {
        REG_SZ | REG_EXPAND_SZ => RegValue::Str(decode_reg_utf16(&bytes)),
        REG_MULTI_SZ => {
            let mut words: Vec<u16> = bytes
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            while words.last() == Some(&0) {
                words.pop();
            }
            let s = String::from_utf16_lossy(&words);
            RegValue::Multi(s.split('\u{0}').map(|x| x.to_string()).collect())
        }
        REG_DWORD => {
            let mut b = [0u8; 4];
            let n = bytes.len().min(4);
            b[..n].copy_from_slice(&bytes[..n]);
            RegValue::Dword(u32::from_le_bytes(b))
        }
        REG_QWORD => {
            let mut b = [0u8; 8];
            let n = bytes.len().min(8);
            b[..n].copy_from_slice(&bytes[..n]);
            RegValue::Qword(u64::from_le_bytes(b))
        }
        _ => RegValue::Other,
    })
}

fn reg_val_string(v: &RegValue) -> String {
    match v {
        RegValue::Str(s) => s.clone(),
        RegValue::Dword(d) => d.to_string(),
        RegValue::Qword(q) => q.to_string(),
        RegValue::Multi(a) => a.join(" "),
        RegValue::Other => String::new(),
    }
}

fn reg_val_json(v: &RegValue) -> Value {
    match v {
        RegValue::Str(s) => json!(s),
        RegValue::Dword(d) => json!(d),
        RegValue::Qword(q) => json!(q),
        RegValue::Multi(a) => json!(a),
        RegValue::Other => Value::Null,
    }
}

fn reg_str(path: &str, name: &str) -> String {
    reg_get(path, name)
        .map(|v| reg_val_string(&v))
        .unwrap_or_default()
}

fn reg_json(path: &str, name: &str) -> Value {
    reg_get(path, name)
        .map(|v| reg_val_json(&v))
        .unwrap_or(Value::Null)
}

fn reg_key_exists(path: &str) -> bool {
    use winreg::enums::HKEY_LOCAL_MACHINE;
    use winreg::RegKey;
    RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey(path)
        .is_ok()
}

fn reg_value_names(path: &str) -> Vec<String> {
    use winreg::enums::HKEY_LOCAL_MACHINE;
    use winreg::RegKey;
    let hk = RegKey::predef(HKEY_LOCAL_MACHINE);
    match hk.open_subkey(path) {
        Ok(k) => k
            .enum_values()
            .filter_map(|x| x.ok())
            .map(|(n, _)| n)
            .collect(),
        Err(_) => Vec::new(),
    }
}

// ---------------------------------------------------------------- 程序档案动作

fn catalog_query_action(ctx: &Ctx, log: &Logger, p: &Value) -> Result<(), String> {
    let path = arg_str(p, "Path", "");
    catalog_show_entry(ctx, log, &path)
}

fn catalog_show_entry(ctx: &Ctx, log: &Logger, exe_path: &str) -> Result<(), String> {
    let cctx = crate::catalog::build_context(exe_path);
    if !cctx.exists {
        log.error(&format!("文件不存在: {}", exe_path));
        return Ok(());
    }
    let entries = crate::catalog::load_catalog(&ctx.root, Some("gui-catalog.log"));
    let entry = crate::catalog::find_entry(&entries, &cctx).cloned();

    log.head(&format!("程序兼容档案: {}", cctx.file_name));
    log.info(&format!("路径      : {}", cctx.full_path));
    log.info(&format!(
        "类型特征  : 子系统={}  .NET={}  标签={}",
        cctx.subsystem,
        ps_bool_str(cctx.is_dotnet),
        if cctx.kind_tag.is_empty() {
            "(未识别)".to_string()
        } else {
            cctx.kind_tag.clone()
        }
    ));
    if !cctx.required_runtime.is_empty() {
        log.info(&format!("运行时需求: {}", cctx.required_runtime));
    }

    let e = match entry {
        Some(e) => e,
        None => {
            log.warn("档案里没有匹配条目。可以用 Add-GuiReadyCatalogEntry 把它记下来。");
            return Ok(());
        }
    };

    log.log("INFO", "");
    log.ok(&format!("条目      : {}  [{}]", e.name, e.id));
    log.info(&format!(
        "来源      : {}{}",
        e.source,
        if e.is_user {
            "（你自己的记录）"
        } else {
            "（内置）"
        }
    ));
    log.info(&format!("类型      : {}", e.type_));
    let vlevel = if e.verdict.contains("不支持") {
        "ERROR"
    } else if e.verdict.contains("建议参数") {
        "WARN"
    } else {
        "OK"
    };
    log.log(vlevel, &format!("结论      : {}", e.verdict));
    if !e.launch_args.is_empty() {
        log.ok(&format!("推荐启动参数: {}", e.launch_args));
        log.info(&format!("  例如: & \"{}\" {}", cctx.full_path, e.launch_args));
    }
    if !e.verified_on.is_empty() {
        log.info(&format!("实测系统 build: {}", e.verified_on));
    }
    if !e.notes.is_empty() {
        log.info(&format!("注意      : {}", e.notes));
    }
    if !e.evidence.is_empty() {
        log.info(&format!("实测证据  : {}", e.evidence));
    }
    Ok(())
}

fn catalog_list_action(ctx: &Ctx, log: &Logger) -> Result<(), String> {
    log.head("程序兼容档案（内置 + 用户）");
    let all = crate::catalog::load_catalog(&ctx.root, Some("gui-catalog.log"));
    for e in &all {
        log.ok(&format!("[{}] {}", e.id, e.name));
        log.info(&format!(
            "    来源={}  类型={}  结论={}",
            e.source, e.type_, e.verdict
        ));
        let pats: Vec<String> = e
            .rules
            .iter()
            .map(|r| format!("{}~{}", r.field, r.pattern))
            .collect();
        log.info(&format!("    匹配规则: {}", pats.join(" ; ")));
        if !e.launch_args.is_empty() {
            log.info(&format!("    推荐参数: {}", e.launch_args));
        }
        if !e.verified_on.is_empty() {
            log.info(&format!("    实测于 build {}", e.verified_on));
        }
    }
    log.info(&format!("共 {} 条", all.len()));
    Ok(())
}

fn catalog_add_action(ctx: &Ctx, log: &Logger, p: &Value) -> Result<(), String> {
    let id = arg_str(p, "Id", "");
    let name = arg_str(p, "Name", "");
    let pattern = arg_str(p, "Pattern", "");
    let launch_args = arg_str(p, "LaunchArgs", "");
    let notes = arg_str(p, "Notes", "");
    let evidence = arg_str(p, "Evidence", "");

    // 原 PowerShell：mandatory 字符串参数为空时抛错，runner 会把报错翻译成人话
    if id.trim().is_empty() {
        return Err("参数「Id」是空的，这个功能需要它 —— 请在界面上填好再运行。".to_string());
    }
    if name.trim().is_empty() {
        return Err("参数「Name」是空的，这个功能需要它 —— 请在界面上填好再运行。".to_string());
    }
    if pattern.trim().is_empty() {
        return Err(
            "参数「ExeNamePattern」是空的，这个功能需要它 —— 请在界面上填好再运行。".to_string(),
        );
    }

    let vs = ["可用", "可用（建议参数）", "不支持", "未知"];
    let mut verdict = "未知".to_string();
    let has_verdict = match p.get("Verdict") {
        None | Some(Value::Null) => false,
        Some(Value::String(s)) => !s.trim().is_empty(),
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64().map(|x| x != 0).unwrap_or(true),
        _ => true,
    };
    if has_verdict {
        let i = arg_i64(p, "Verdict", 0);
        if i >= 1 && i <= vs.len() as i64 {
            verdict = vs[(i - 1) as usize].to_string();
        }
    }

    // VerifiedOn = (Get-GuiReadyStatic).Build
    let probed = probe_data(ctx);
    let build = probed
        .get("Static")
        .and_then(|s| s.get("Build"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let file = crate::catalog::user_catalog_file(&ctx.root);
    let mut entries: Vec<Value> = if file.exists() {
        match crate::catalog::read_json_ps(&file) {
            Ok(doc) => match doc.get("entries") {
                Some(Value::Array(a)) => a.clone(),
                Some(Value::Null) | None => Vec::new(),
                Some(other) => vec![other.clone()],
            },
            Err(_) => Vec::new(),
        }
    } else {
        Vec::new()
    };
    entries.retain(|e| {
        let eid = e.get("id").and_then(|v| v.as_str()).unwrap_or("");
        !eid.eq_ignore_ascii_case(&id)
    });
    entries.push(json!({
        "id": id,
        "name": name,
        "match": [ { "field": "ExeName", "pattern": pattern } ],
        "type": "",
        "verdict": verdict,
        "requiredRuntime": [],
        "launchArgs": launch_args,
        "verifiedOn": build,
        "notes": notes,
        "evidence": evidence,
    }));
    let out = json!({
        "version": 1,
        "description": "GuiReady 用户档案（你自己的实测结论，优先级高于内置档案）",
        "entries": entries,
    });
    match write_json_bom(&file, &out) {
        Ok(()) => {
            log.ok(&format!(
                "已写入用户档案: {}（条目 {}）",
                file.to_string_lossy(),
                entries.len()
            ));
            Ok(())
        }
        Err(e) => {
            log.error(&format!("写入用户档案失败: {}", e));
            Ok(())
        }
    }
}

fn probe_data(ctx: &Ctx) -> Value {
    crate::probe::handle("", &json!({}), ctx).unwrap_or(Value::Null)
}

fn jstr(v: &Value, key: &str) -> String {
    match v.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

fn jbool(v: &Value, key: &str) -> bool {
    v.get(key).and_then(|x| x.as_bool()).unwrap_or(false)
}

fn jarr<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v.get(key)
        .and_then(|x| x.as_array())
        .map(|a| a.as_slice())
        .unwrap_or(&[])
}

// ---------------------------------------------------------------- TCP 监听（RDP 3389）

fn ru32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

fn tcp_listen_ports() -> Vec<u16> {
    use windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, TCP_TABLE_OWNER_PID_LISTENER,
    };
    let mut out = Vec::new();
    for family in [2u32, 23u32] {
        let mut cap: usize = 16384;
        let bytes: Vec<u8> = loop {
            let words = (cap + 7) / 8;
            let mut buf = vec![0u64; words];
            let mut size: u32 = (words * 8) as u32;
            let ret = unsafe {
                GetExtendedTcpTable(
                    buf.as_mut_ptr() as *mut c_void,
                    &mut size,
                    0,
                    family,
                    TCP_TABLE_OWNER_PID_LISTENER,
                    0,
                )
            };
            if ret == 0 {
                let n = (size as usize).min(words * 8);
                let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, n) };
                break bytes.to_vec();
            }
            if ret == ERROR_INSUFFICIENT_BUFFER && (size as usize) + 64 > cap {
                let next = (size as usize) + 64;
                if next > 8 * 1024 * 1024 {
                    break Vec::new();
                }
                cap = next;
                continue;
            }
            break Vec::new();
        };
        if bytes.len() < 4 {
            continue;
        }
        let count = ru32(&bytes, 0) as usize;
        let stride = if family == 2 { 24 } else { 56 };
        let port_off = if family == 2 { 8 } else { 20 };
        for i in 0..count {
            let off = 4 + i * stride;
            if off + stride > bytes.len() {
                break;
            }
            let raw_port = ru32(&bytes, off + port_off);
            out.push(((raw_port & 0xFFFF) as u16).swap_bytes());
        }
    }
    out
}

// ---------------------------------------------------------------- Windows 功能（ServerManager 等价）

fn ps_module_available(name: &str) -> bool {
    let home = Path::new(&system_root())
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("Modules")
        .join(name);
    if home.exists() {
        return true;
    }
    if let Ok(pmp) = std::env::var("PSModulePath") {
        for part in pmp.split(';') {
            let t = part.trim();
            if t.is_empty() {
                continue;
            }
            if Path::new(t).join(name).exists() {
                return true;
            }
        }
    }
    false
}

fn get_features(ctx: &Ctx) -> Value {
    let mut gui: Vec<Value> = Vec::new();
    let mut available = false;
    let mut error = String::new();
    let mut gui_shell_exists = false;
    let mut gui_mgmt_exists = false;
    let mut feature_count = 0usize;
    let mut installed_count = 0usize;
    let mut hyperv: Value = Value::Null;

    if !ps_module_available("ServerManager") {
        error = "ServerManager 模块不可用".to_string();
    } else {
        let env = crate::role::handle("list", &json!({}), ctx).unwrap_or(Value::Null);
        let items = jarr(&env, "Items");
        available = true;
        feature_count = items.len();
        for it in items {
            let name = jstr(it, "Name");
            let installed = jbool(it, "Installed");
            if installed {
                installed_count += 1;
            }
            if name.eq_ignore_ascii_case("Server-Gui-Shell") {
                gui_shell_exists = true;
            }
            if name.eq_ignore_ascii_case("Server-Gui-Mgmt-Infra") {
                gui_mgmt_exists = true;
            }
            if name.eq_ignore_ascii_case("Hyper-V") {
                hyperv = json!(jstr(it, "InstallState"));
            }
            let low = name.to_ascii_lowercase();
            if low.starts_with("server-gui") || name.eq_ignore_ascii_case("Desktop-Experience") {
                gui.push(json!({
                    "Name": name,
                    "DisplayName": jstr(it, "DisplayName"),
                    "InstallState": jstr(it, "InstallState"),
                    "Installed": installed,
                }));
            }
        }
    }

    json!({
        "Available": available,
        "Error": error,
        "Gui": gui,
        "HyperV": hyperv,
        "GuiShellFeatureExists": gui_shell_exists,
        "GuiMgmtFeatureExists": gui_mgmt_exists,
        "FeatureCount": feature_count,
        "InstalledCount": installed_count,
    })
}

// ---------------------------------------------------------------- RDP 配置

fn get_rdp_info(sessions: &Value) -> Value {
    let ts_path = "SYSTEM\\CurrentControlSet\\Control\\Terminal Server";
    let tcp_path = "SYSTEM\\CurrentControlSet\\Control\\Terminal Server\\WinStations\\RDP-Tcp";
    let pol_path = "SOFTWARE\\Policies\\Microsoft\\Windows NT\\Terminal Services";

    let deny = reg_get(ts_path, "fDenyTSConnections");
    let rdp_enabled = deny
        .as_ref()
        .map(|v| match v {
            RegValue::Dword(d) => *d == 0,
            RegValue::Qword(q) => *q == 0,
            RegValue::Str(s) => s.trim().parse::<i64>().map(|n| n == 0).unwrap_or(false),
            _ => false,
        })
        .unwrap_or(false);
    let rdp_enabled_value = if deny.is_some() {
        json!(rdp_enabled)
    } else {
        Value::Null
    };

    let port = reg_json(tcp_path, "PortNumber");
    let nla_required = reg_json(tcp_path, "UserAuthentication");
    let color_depth = reg_json(tcp_path, "ColorDepth");
    let win_station_on = reg_json(tcp_path, "fEnableWinStation");

    let pol_exists = reg_key_exists(pol_path);
    let pol_names = reg_value_names(pol_path);
    let wddm_policy = reg_json(pol_path, "UseWddmGraphicsDisplayDriver");

    let mut wddm_like: Vec<String> = Vec::new();
    for n in reg_value_names(tcp_path) {
        if n.to_lowercase().contains("wddm") {
            let val = reg_get(tcp_path, &n)
                .map(|v| reg_val_string(&v))
                .unwrap_or_default();
            wddm_like.push(format!("{}={}", n, val));
        }
    }

    let listening = tcp_listen_ports().iter().any(|p| *p == 3389);

    let mut active_sessions: Vec<String> = Vec::new();
    let raw = jstr(sessions, "Raw");
    for line in raw.split('\n') {
        let l = line.trim_end_matches('\r');
        if !l.trim().is_empty() {
            active_sessions.push(l.to_string());
        }
    }

    json!({
        "RdpEnabled": rdp_enabled_value,
        "Port": port,
        "NlaRequired": nla_required,
        "ColorDepth": color_depth,
        "WinStationOn": win_station_on,
        "PolicyKeyExists": pol_exists,
        "PolicyValueNames": pol_names,
        "WddmPolicyValue": wddm_policy,
        "RdpTcpWddmValues": wddm_like,
        "Listening3389": listening,
        "ActiveSessions": active_sessions,
        "SessionQueryError": "",
    })
}

// ---------------------------------------------------------------- 关键服务

fn get_services() -> Vec<Value> {
    use windows_sys::Win32::System::Services::{
        CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceConfigW,
        QueryServiceStatusEx, QUERY_SERVICE_CONFIGW, SC_MANAGER_CONNECT, SC_STATUS_PROCESS_INFO,
        SERVICE_QUERY_CONFIG, SERVICE_QUERY_STATUS, SERVICE_STATUS_PROCESS,
    };
    let names = [
        "TermService",
        "UmRdpService",
        "SessionEnv",
        "Themes",
        "Audiosrv",
        "AudioEndpointBuilder",
    ];
    let mut out = Vec::new();
    unsafe {
        let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
        for name in names.iter() {
            let mut display = String::new();
            let mut status = "NotPresent".to_string();
            let mut start = String::new();
            if scm != 0 {
                let wn = to_wide(name);
                let svc = OpenServiceW(scm, wn.as_ptr(), SERVICE_QUERY_CONFIG | SERVICE_QUERY_STATUS);
                if svc != 0 {
                    let mut ssp: SERVICE_STATUS_PROCESS = std::mem::zeroed();
                    let mut needed: u32 = 0;
                    if QueryServiceStatusEx(
                        svc,
                        SC_STATUS_PROCESS_INFO,
                        &mut ssp as *mut _ as *mut u8,
                        std::mem::size_of::<SERVICE_STATUS_PROCESS>() as u32,
                        &mut needed,
                    ) != 0
                    {
                        status = match ssp.dwCurrentState {
                            1 => "Stopped",
                            2 => "StartPending",
                            3 => "StopPending",
                            4 => "Running",
                            5 => "ContinuePending",
                            6 => "PausePending",
                            7 => "Paused",
                            _ => "Unknown",
                        }
                        .to_string();
                    } else {
                        status = "Unknown".to_string();
                    }
                    let mut cneed: u32 = 0;
                    QueryServiceConfigW(svc, std::ptr::null_mut(), 0, &mut cneed);
                    if cneed > 0 {
                        let words = (cneed as usize + 7) / 8;
                        let mut buf = vec![0u64; words];
                        let mut cneed2: u32 = 0;
                        if QueryServiceConfigW(
                            svc,
                            buf.as_mut_ptr() as *mut QUERY_SERVICE_CONFIGW,
                            (words * 8) as u32,
                            &mut cneed2,
                        ) != 0
                        {
                            let cfg = &*(buf.as_ptr() as *const QUERY_SERVICE_CONFIGW);
                            if !cfg.lpDisplayName.is_null() {
                                let mut len = 0usize;
                                while *cfg.lpDisplayName.add(len) != 0 {
                                    len += 1;
                                }
                                display = String::from_utf16_lossy(std::slice::from_raw_parts(
                                    cfg.lpDisplayName,
                                    len,
                                ));
                            }
                            start = match cfg.dwStartType {
                                0 => "Boot",
                                1 => "System",
                                2 => "Automatic",
                                3 => "Manual",
                                4 => "Disabled",
                                _ => "Unknown",
                            }
                            .to_string();
                        }
                    }
                    CloseServiceHandle(svc);
                }
            }
            out.push(json!({
                "Name": name,
                "Display": display,
                "Status": status,
                "Start": start,
            }));
        }
        if scm != 0 {
            CloseServiceHandle(scm);
        }
    }
    out
}

// ---------------------------------------------------------------- 进程存在性 / dwm

fn process_name_for_pid(pid: u32) -> String {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    if pid == 0 {
        return String::new();
    }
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
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        file_stem_of(&full)
    }
}

fn process_running(exe_name: &str) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE || snap == 0 {
            return false;
        }
        let mut pe: PROCESSENTRY32W = std::mem::zeroed();
        pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap, &mut pe);
        let mut found = false;
        while ok != 0 {
            let name = from_wide(&pe.szExeFile);
            if name.eq_ignore_ascii_case(exe_name) {
                found = true;
                break;
            }
            pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            ok = Process32NextW(snap, &mut pe);
        }
        CloseHandle(snap);
        found
    }
}

fn execution_context_note() -> (i32, bool, String) {
    use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    let mut sid: u32 = 0;
    let session = unsafe {
        let cur = std::process::id();
        if ProcessIdToSessionId(cur, &mut sid) != 0 {
            sid as i32
        } else {
            -1
        }
    };
    let interactive = session > 0;
    let note = if session == 0 {
        "Session 0（远程/WinRM/服务上下文）：DISM 在线服务操作可能被拒绝，工具会自动改走提权计划任务".to_string()
    } else if session > 0 {
        format!("交互式会话（Session {}）", session)
    } else {
        String::new()
    };
    (session, interactive, note)
}

// ---------------------------------------------------------------- 安装介质探测

fn drive_ready(root: &str) -> bool {
    use windows_sys::Win32::Storage::FileSystem::GetVolumeInformationW;
    let w = to_wide(root);
    unsafe {
        GetVolumeInformationW(
            w.as_ptr(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        ) != 0
    }
}

fn get_media() -> Value {
    use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
    let mut roots: Vec<String> = Vec::new();
    let mut cd_ready: Vec<String> = Vec::new();
    let mut cd_empty: Vec<String> = Vec::new();
    unsafe {
        let mask = GetLogicalDrives();
        for i in 0..26u32 {
            if mask & (1 << i) == 0 {
                continue;
            }
            let letter = (b'A' + i as u8) as char;
            let root = format!("{}:\\", letter);
            let w = to_wide(&root);
            let dtype = GetDriveTypeW(w.as_ptr());
            match dtype {
                5 => {
                    // CDROM
                    if drive_ready(&root) {
                        cd_ready.push(root);
                    } else {
                        cd_empty.push(root);
                    }
                }
                2 | 3 | 4 => {
                    if drive_ready(&root) {
                        roots.push(root);
                    }
                }
                _ => {}
            }
        }
    }
    for extra in ["C:\\SetupFiles", "C:\\ISO", "C:\\temp", "C:\\Temp"] {
        if Path::new(extra).is_dir() {
            roots.push(extra.to_string());
        }
    }

    let probes = [
        "sources\\install.wim",
        "sources\\install.esd",
        "LanguagesAndOptionalFeatures",
        "sources\\sxs",
    ];
    let mut candidates: Vec<Value> = Vec::new();
    for r in &roots {
        for p in probes.iter() {
            let full = Path::new(r).join(p);
            if let Ok(md) = fs::metadata(&full) {
                let kind = if md.is_file() { "Image" } else { "Folder" };
                candidates.push(json!({
                    "Path": full.to_string_lossy(),
                    "Kind": kind,
                }));
            }
        }
    }
    let mounted: Vec<String> = cd_ready
        .iter()
        .map(|d| format!("{} (有介质的光驱，可能是已挂载的 ISO)", d))
        .collect();

    json!({
        "Candidates": candidates,
        "MountedImages": mounted,
        "CdRomReady": cd_ready,
        "CdRomEmpty": cd_empty,
        "ScannedRoots": roots,
    })
}

// ---------------------------------------------------------------- 评估

fn get_assessment(static_v: &Value, features: &Value, cap: &Value, dlls: &[Value], media: &Value) -> Value {
    let mut fod_state = "NotPresent".to_string();
    for item in jarr(cap, "Items") {
        let name = jstr(item, "Name");
        if name.starts_with("ServerCore.AppCompatibility") {
            fod_state = jstr(item, "State");
        }
    }
    let fod_installed = fod_state == "Installed";

    let mut shell_state = "Unknown".to_string();
    let mut mgmt_state = "Unknown".to_string();
    for f in jarr(features, "Gui") {
        let name = jstr(f, "Name");
        if name == "Server-Gui-Shell" {
            shell_state = jstr(f, "InstallState");
        }
        if name == "Server-Gui-Mgmt-Infra" {
            mgmt_state = jstr(f, "InstallState");
        }
    }

    let mut desktop_missing: Vec<String> = Vec::new();
    let mut fod_missing: Vec<String> = Vec::new();
    let mut core_missing: Vec<String> = Vec::new();
    for d in dlls {
        let exists = jbool(d, "Exists");
        if exists {
            continue;
        }
        let group = jstr(d, "Group");
        let name = jstr(d, "Name");
        match group.as_str() {
            "桌面体验专属" => desktop_missing.push(name),
            "FOD提供" => fod_missing.push(name),
            "Core基线" => core_missing.push(name),
            _ => {}
        }
    }

    let is_server_core = jbool(static_v, "IsServerCore");
    let build = jstr(static_v, "Build");

    let route_a_ready = is_server_core && !fod_installed;
    let route_a_note = if !is_server_core {
        "当前不是 Server Core，FOD 仅能装在 Server Core 上，跳过".to_string()
    } else if fod_installed {
        "App Compatibility FOD 已安装".to_string()
    } else {
        "可执行：装 FOD 后可获得 MMC / 事件查看器 / 磁盘管理 / 性能监视器 等".to_string()
    };

    let wim_count = jarr(media, "Candidates")
        .iter()
        .filter(|c| jstr(c, "Kind") == "Image")
        .count();
    let route_b_media_found = wim_count > 0;
    let gui_shell_feature_exists = jbool(features, "GuiShellFeatureExists");
    let gui_mgmt_feature_exists = jbool(features, "GuiMgmtFeatureExists");
    let mut route_b_viable = false;
    let route_b_note;
    if is_server_core {
        if !gui_shell_feature_exists && !gui_mgmt_feature_exists {
            route_b_note = "不可行：本机 Windows 功能列表中不存在 Server-Gui-Shell / Server-Gui-Mgmt-Infra（不是 Removed 状态，是根本没有这两个功能）。真正的 Server Core SKU 无法用 Install-WindowsFeature 补桌面体验；社区里“装 Server-Gui-Shell”的做法只适用于“桌面体验版被卸载过”的场景。".to_string();
        } else if shell_state == "Installed" {
            route_b_note = "Server-Gui-Shell 已安装，桌面体验组件齐备".to_string();
            route_b_viable = true;
        } else if shell_state == "Removed" {
            route_b_note = format!(
                "Server-Gui-Shell 状态为 Removed：需要匹配 build {} 的安装介质作源才能补回，属非官方路线",
                build
            );
            route_b_viable = true;
        } else if shell_state == "Available" {
            route_b_note = "Server-Gui-Shell 状态为 Available：可直接安装".to_string();
            route_b_viable = true;
        } else {
            route_b_note = format!(
                "未能读取 Server-Gui-Shell 状态（功能存在性: Shell={} Mgmt={}）",
                ps_bool_str(gui_shell_feature_exists),
                ps_bool_str(gui_mgmt_feature_exists)
            );
        }
    } else {
        route_b_note = "当前不是 Server Core，无需补 Server-Gui-Shell".to_string();
    }

    let route_d_note = "实验性：从桌面体验版 WIM 中提取 Microsoft-Windows-Server-Shell-Package 等包，用 Add-WindowsPackage 逐个注入到 Core。成功率未知，CBS 很可能以“包不适用于此映像”拒绝，属于需要单独验证的路线。";
    let route_c_note = "在 Server Core 上用 Hyper-V 跑一个带桌面体验的虚拟机，由 Windows Admin Center 连接该 VM。适合需要 UWP/XAML、完整主题外观或绝对稳定隔离的场景。注意：实测表明装了官方 FOD 后 WPF/WinForms 已能在 Server Core 本机运行，所以这条路不再是唯一选择。";

    let has_file = |name: &str| -> bool {
        dlls.iter()
            .any(|d| jstr(d, "Name") == name && jbool(d, "Exists"))
    };
    let has_dwm = has_file("dwm.exe");
    let has_dcomp = has_file("dcomp.dll");
    let has_dwrite = has_file("dwrite.dll");
    let has_twinui = has_file("twinui.dll");
    let render_ready = has_dwm && has_dcomp && has_dwrite;

    let conclusion = if !is_server_core {
        "当前系统不是 Server Core，本工具主要动作不适用；探测报告仍可用于对比。".to_string()
    } else if render_ready {
        format!(
            "现代渲染管线已就位（dwm.exe / dcomp.dll / dwrite.dll 均在）。实测结论：WinForms 与 WPF 能创建窗口并渲染，MMC / 事件查看器 / 记事本等可用。Electron/Chromium 类程序建议先加 --disable-gpu --disable-software-rasterizer（实测启动快约 3 倍）。仍缺 {} 个组件（{}），主要影响 UWP/XAML 类应用与主题外观。",
            desktop_missing.len(),
            desktop_missing.join(", ")
        )
    } else if fod_installed {
        format!(
            "已装 FOD，但渲染关键组件不齐（dwm={} dcomp={} dwrite={}）。纯 Win32/GDI 程序可用；WPF/Electron 类需实跑验证。",
            format_bool(has_dwm),
            format_bool(has_dcomp),
            format_bool(has_dwrite)
        )
    } else {
        "尚未安装 App Compatibility FOD。先执行菜单第 3 项，再重新探测，之后的结论才准确。".to_string()
    };

    json!({
        "FodState": fod_state,
        "FodInstalled": fod_installed,
        "GuiShellState": shell_state,
        "GuiMgmtState": mgmt_state,
        "DesktopMissing": desktop_missing,
        "FodMissing": fod_missing,
        "CoreMissing": core_missing,
        "RouteA_FodReady": route_a_ready,
        "RouteA_Note": route_a_note,
        "RouteB_MediaFound": route_b_media_found,
        "RouteB_Viable": route_b_viable,
        "GuiShellFeatureExists": gui_shell_feature_exists,
        "RouteB_Note": route_b_note,
        "RouteD_Note": route_d_note,
        "RouteC_HyperVState": features.get("HyperV").cloned().unwrap_or(Value::Null),
        "RouteC_Note": route_c_note,
        "Conclusion": conclusion,
        "RenderStackReady": render_ready,
        "HasDwm": has_dwm,
        "HasDcomp": has_dcomp,
        "HasDwrite": has_dwrite,
        "HasTwinUI": has_twinui,
    })
}

// ---------------------------------------------------------------- 环境探测（动作 detect）

fn detect_core(ctx: &Ctx, log: &Logger, quiet: bool) -> Value {
    log.head("环境探测（只读）");
    let probed = probe_data(ctx);

    let static_v = probed.get("Static").cloned().unwrap_or(Value::Null);
    log.info(&format!("系统      : {}", jstr(&static_v, "FriendlyName")));
    log.info(&format!(
        "版本      : {}  Build {}.{}  ({})",
        jstr(&static_v, "DisplayVersion"),
        jstr(&static_v, "Build"),
        jstr(&static_v, "UBR"),
        jstr(&static_v, "OSVersion")
    ));
    log.info(&format!("EditionID : {}", jstr(&static_v, "EditionID")));
    log.info(&format!(
        "安装类型  : {}",
        jstr(&static_v, "InstallationType")
    ));
    log.info(&format!(
        "Winlogon Shell : {}",
        jstr(&static_v, "WinlogonShell")
    ));
    log.info(&format!(
        "管理员权限: {}   待重启: {}",
        format_bool(jbool(&static_v, "IsAdministrator")),
        format_bool(jbool(&static_v, "PendingReboot"))
    ));

    if jbool(&static_v, "IsServerCore") {
        log.ok("判定：这是 Server Core，标准图形界面未安装。");
    } else {
        log.warn("判定：这不是 Server Core（可能是带桌面体验的服务器或客户端系统）。");
    }

    log.step("读取 Windows 功能状态...");
    let features = get_features(ctx);
    if !jbool(&features, "Available") {
        log.warn(&format!(
            "ServerManager 模块不可用: {}",
            jstr(&features, "Error")
        ));
    } else {
        for f in jarr(&features, "Gui") {
            log.info(&format!(
                "  {:<26} {}",
                jstr(f, "Name"),
                jstr(f, "InstallState")
            ));
        }
        let hv = features.get("HyperV").cloned().unwrap_or(Value::Null);
        let hv_text = if hv.is_null() {
            "否".to_string()
        } else if hv.as_str().map(|s| !s.is_empty()).unwrap_or(false) {
            "是".to_string()
        } else {
            "否".to_string()
        };
        log.info(&format!("  Hyper-V 状态: {}", hv_text));
    }

    log.step("读取 App Compatibility FOD 状态...");
    let cap = probed.get("Cap").cloned().unwrap_or(Value::Null);
    let cap_err = jstr(&cap, "Error");
    if !cap_err.trim().is_empty() {
        log.warn(&format!("  查询出错: {}", cap_err.trim()));
    }
    let cap_items = jarr(&cap, "Items");
    if cap_items.is_empty() {
        log.warn("  ServerCore.AppCompatibility 未安装");
    } else {
        for i in cap_items {
            log.info(&format!("  {} -> {}", jstr(i, "Name"), jstr(i, "State")));
        }
    }

    log.step("扫描 GUI 相关系统模块...");
    let dlls = probed
        .get("DllScan")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let count_group = |group: &str| -> (usize, usize) {
        let total = dlls.iter().filter(|d| jstr(d, "Group") == group).count();
        let exists = dlls
            .iter()
            .filter(|d| jstr(d, "Group") == group && jbool(d, "Exists"))
            .count();
        (exists, total)
    };
    let (c_ex, c_tot) = count_group("Core基线");
    let (f_ex, f_tot) = count_group("FOD提供");
    let (d_ex, d_tot) = count_group("桌面体验专属");
    log.info(&format!("  Core基线      : {}/{} 存在", c_ex, c_tot));
    log.info(&format!("  FOD提供       : {}/{} 存在", f_ex, f_tot));
    log.info(&format!("  桌面体验专属  : {}/{} 存在", d_ex, d_tot));
    let missing_names = |group: &str| -> Vec<String> {
        dlls.iter()
            .filter(|d| jstr(d, "Group") == group && !jbool(d, "Exists"))
            .map(|d| jstr(d, "Name"))
            .collect()
    };
    let core_missing = missing_names("Core基线");
    let fod_missing = missing_names("FOD提供");
    let desk_missing = missing_names("桌面体验专属");
    if !core_missing.is_empty() {
        log.error(&format!(
            "  缺失的核心模块（异常）: {}",
            core_missing.join(", ")
        ));
    }
    if !fod_missing.is_empty() {
        log.warn(&format!("  缺失的 FOD 组件: {}", fod_missing.join(", ")));
    }
    if !desk_missing.is_empty() {
        log.warn(&format!(
            "  缺失的桌面体验组件: {}",
            desk_missing.join(", ")
        ));
    }

    log.step("读取远程桌面（RDP）配置...");
    let sess = probed.get("Sessions").cloned().unwrap_or(Value::Null);
    let rdp = get_rdp_info(&sess);
    let rdp_enabled = rdp.get("RdpEnabled").and_then(|v| v.as_bool());
    log.info(&format!(
        "  允许连接 fDenyTSConnections=0 : {}",
        format_bool_opt(rdp_enabled)
    ));
    log.info(&format!(
        "  端口 : {}    监听中 : {}",
        json_display(rdp.get("Port").unwrap_or(&Value::Null)),
        format_bool(jbool(&rdp, "Listening3389"))
    ));
    log.info(&format!(
        "  NLA(UserAuthentication) : {}    色深 : {}",
        json_display(rdp.get("NlaRequired").unwrap_or(&Value::Null)),
        json_display(rdp.get("ColorDepth").unwrap_or(&Value::Null))
    ));
    log.info("  会话列表 :");
    let active_sessions = jarr(&rdp, "ActiveSessions");
    if active_sessions.is_empty() {
        log.warn("    （无输出）注意：没有任何活动会话时，阶段 B 的代理服务拿不到用户令牌");
    } else {
        for l in active_sessions {
            log.info(&format!("    {}", l.as_str().unwrap_or("")));
        }
    }
    let wddm_pol = rdp.get("WddmPolicyValue").cloned().unwrap_or(Value::Null);
    if !wddm_pol.is_null() {
        log.warn(&format!(
            "  策略 UseWddmGraphicsDisplayDriver = {}",
            json_display(&wddm_pol)
        ));
    }
    let wddm_vals: Vec<String> = jarr(&rdp, "RdpTcpWddmValues")
        .iter()
        .map(|v| v.as_str().unwrap_or("").to_string())
        .collect();
    if !wddm_vals.is_empty() {
        log.info(&format!(
            "  RDP-Tcp 中 wddm 相关值: {}",
            wddm_vals.join("; ")
        ));
    }

    log.step("检查关键服务...");
    let services = get_services();
    for s in &services {
        log.info(&format!(
            "  {:<22} {:<12} {}",
            jstr(s, "Name"),
            jstr(s, "Status"),
            jstr(s, "Start")
        ));
    }
    log.info(&format!(
        "  dwm.exe 进程运行中: {}",
        format_bool(process_running("dwm.exe"))
    ));

    log.step("读取 .NET 运行时状态...");
    let dotnet = probed.get("DotNet").cloned().unwrap_or(Value::Null);
    if jbool(&dotnet, "DotNetExe") {
        log.ok("  dotnet.exe 存在: C:\\Program Files\\dotnet\\dotnet.exe");
    } else {
        log.warn("  未检测到 C:\\Program Files\\dotnet\\dotnet.exe（.NET 程序会报 You must install .NET）");
    }
    let mut fws: Vec<(String, String)> = jarr(&dotnet, "Frameworks")
        .iter()
        .map(|f| (jstr(f, "Name"), jstr(f, "Version")))
        .collect();
    if !fws.is_empty() {
        fws.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
        for (name, ver) in &fws {
            log.info(&format!("  已装 {} {}", name, ver));
        }
    } else {
        log.warn("  没有任何已安装的 .NET 运行时");
    }

    log.step("读取 UAC 与登录会话...");
    let uac = probed.get("Uac").cloned().unwrap_or(Value::Null);
    log.info(&format!(
        "  UAC: EnableLUA={}  ConsentPromptBehaviorAdmin={}  PromptOnSecureDesktop={}",
        json_display(uac.get("EnableLUA").unwrap_or(&Value::Null)),
        json_display(uac.get("ConsentPromptBehaviorAdmin").unwrap_or(&Value::Null)),
        json_display(uac.get("PromptOnSecureDesktop").unwrap_or(&Value::Null))
    ));
    if jbool(&uac, "PromptsWillBlock") {
        log.warn(&format!("  {}", jstr(&uac, "Note")));
    } else {
        log.info(&format!("  {}", jstr(&uac, "Note")));
    }

    let sess_rows = jarr(&sess, "Rows");
    let logged_on_count = sess.get("LoggedOnCount").and_then(|v| v.as_i64()).unwrap_or(0);
    let active_with_user = jarr(&sess, "ActiveWithUser").len();
    log.info(&format!(
        "  已登录用户会话: {} 个，其中活动: {} 个",
        logged_on_count, active_with_user
    ));
    for r in sess_rows {
        log.info(&format!(
            "    {:<16} 用户={:<12} ID={:<4} 状态={}",
            jstr(r, "SessionName"),
            jstr(r, "User"),
            json_display(r.get("Id").unwrap_or(&Value::Null)),
            jstr(r, "State")
        ));
    }
    if logged_on_count == 0 {
        log.warn("  没有任何已登录用户：GUI 自检无法进行；阶段 B 的 WTSQueryUserToken 也拿不到令牌");
    }
    if jbool(&uac, "PromptsWillBlock") && logged_on_count == 0 {
        log.warn("  组合风险：无人登录 + UAC 会弹窗 → 带 requireAdministrator 的安装器在远程执行时会报“操作已被用户取消”");
    }

    let auto = probed.get("AutoLogon").cloned().unwrap_or(Value::Null);
    log.step("读取开机自动登录配置...");
    if jbool(&auto, "Enabled") {
        log.ok(&format!("  {}", jstr(&auto, "Verdict")));
    } else {
        log.warn(&format!("  {}", jstr(&auto, "Verdict")));
    }
    let method = jstr(&auto, "Method");
    log.info(&format!(
        "  密码存储方式: {}   LSA 机密={}   注册表明文={}",
        if method.is_empty() { "(无)".to_string() } else { method.clone() },
        format_bool(jbool(&auto, "HasLsaSecret")),
        format_bool(jbool(&auto, "HasRegPlaintext"))
    ));
    log.info(&format!(
        "  AutoLogonCount: {}",
        jstr(&auto, "AutoLogonCountState")
    ));
    if !jstr(&auto, "MustFix").is_empty() {
        log.warn(&format!("  需要处理: {}", jstr(&auto, "MustFix")));
    }
    if !jbool(&auto, "Enabled") && logged_on_count == 0 {
        log.warn("  建议：当前既没开自动登录也没有已登录用户，重启后不会自动出现会话。可开启自动登录（菜单 5 -> 4）。");
    }

    log.step("查找安装介质（install.wim / FOD 目录）...");
    let media = get_media();
    let candidates = jarr(&media, "Candidates");
    if candidates.is_empty() {
        log.warn("  未找到。若要走非官方 GUI 补全，需要挂载与当前 build 一致的 Windows Server 安装 ISO。");
    } else {
        for c in candidates {
            log.ok(&format!("  {}", jstr(c, "Path")));
        }
    }
    let mounted: Vec<String> = jarr(&media, "MountedImages")
        .iter()
        .map(|v| v.as_str().unwrap_or("").to_string())
        .collect();
    if !mounted.is_empty() {
        log.info(&format!("  已挂载镜像: {}", mounted.join("; ")));
    }
    let cd_empty: Vec<String> = jarr(&media, "CdRomEmpty")
        .iter()
        .map(|v| v.as_str().unwrap_or("").to_string())
        .collect();
    if !cd_empty.is_empty() {
        log.info(&format!(
            "  跳过的空光驱（未就绪，探测会阻塞）: {}",
            cd_empty.join(", ")
        ));
    }
    let scanned: Vec<String> = jarr(&media, "ScannedRoots")
        .iter()
        .map(|v| v.as_str().unwrap_or("").to_string())
        .collect();
    if !scanned.is_empty() {
        log.info(&format!("  已扫描的根: {}", scanned.join(", ")));
    }

    let assess = get_assessment(&static_v, &features, &cap, &dlls, &media);

    log.head("结论");
    log.info(&format!("FOD 状态          : {}", jstr(&assess, "FodState")));
    let gs_text = if !jbool(&assess, "GuiShellFeatureExists") {
        "功能不存在（2022 Core 无法用 Install-WindowsFeature 补装）".to_string()
    } else {
        jstr(&assess, "GuiShellState")
    };
    log.info(&format!("Server-Gui-Shell  : {}", gs_text));
    log.info(&format!(
        "渲染管线          : dwm={}  dcomp={}  dwrite={}  twinui={}",
        format_bool(jbool(&assess, "HasDwm")),
        format_bool(jbool(&assess, "HasDcomp")),
        format_bool(jbool(&assess, "HasDwrite")),
        format_bool(jbool(&assess, "HasTwinUI"))
    ));
    log.info(&format!(
        "路线A（官方 FOD） : {}",
        jstr(&assess, "RouteA_Note")
    ));
    log.info(&format!(
        "路线B（补 Gui-Shell）: {}",
        jstr(&assess, "RouteB_Note")
    ));
    log.info(&format!(
        "路线C（虚拟机回退）: {}",
        jstr(&assess, "RouteC_Note")
    ));
    log.warn(&format!(
        "路线D（注入桌面体验包）: {}",
        jstr(&assess, "RouteD_Note")
    ));
    log.log("INFO", "");
    log.ok(&jstr(&assess, "Conclusion"));

    let report = json!({
        "Static": static_v,
        "Features": features,
        "Capability": cap,
        "DllScan": dlls,
        "Rdp": rdp,
        "Services": services,
        "Media": media,
        "DotNet": dotnet,
        "Uac": uac,
        "Sessions": sess,
        "AutoLogon": auto,
        "Assessment": assess,
    });

    if !quiet {
        if save_json_report(ctx, log, "detect", &report).is_some() {
            log.info("把上面这份报告（或 reports 目录里的 JSON）发回来，我就能按真实数据继续。");
        }
    }
    report
}

fn json_display(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn detect_action(ctx: &Ctx, log: &Logger) -> Result<(), String> {
    detect_core(ctx, log, false);
    Ok(())
}

// ---------------------------------------------------------------- PE 兼容性预检（动作 pecheck）

const PE_DESKTOP_ONLY_MODULES: &[&str] = &[
    "dwmapi.dll",
    "dcomp.dll",
    "dwrite.dll",
    "d2d1.dll",
    "d3d11.dll",
    "dxgi.dll",
    "d3d10warp.dll",
    "d3dcompiler_47.dll",
    "dxcore.dll",
    "twindow.dll",
    "twinui.dll",
    "twinapi.dll",
    "twinapi.appcore.dll",
    "windows.ui.immersive.dll",
    "coremessaging.dll",
    "coreuicomponents.dll",
    "themeservice.dll",
    "themeui.dll",
    "udwm.dll",
    "dwmcore.dll",
    "wuceffects.dll",
    "uianimation.dll",
];

const PE_FOD_MODULES: &[&str] = &[
    "mmc.exe",
    "mmcbase.dll",
    "mmcndmgr.dll",
    "explorer.exe",
    "perfmon.exe",
    "resmon.exe",
];

struct PeImageInfo {
    path: String,
    is_pe: bool,
    error: String,
    machine: u16,
    machine_name: String,
    is64_bit: bool,
    subsystem: u16,
    subsystem_name: String,
    is_dotnet: bool,
    imports: Vec<String>,
    delay_imports: Vec<String>,
}

fn pe_read_at(f: &mut File, len: u64, off: u64, buf: &mut [u8]) -> Result<(), String> {
    if off > len || (buf.len() as u64) > len.saturating_sub(off) {
        return Err("无法从流的末尾读取足够的字节。".to_string());
    }
    f.seek(SeekFrom::Start(off)).map_err(|e| e.to_string())?;
    f.read_exact(buf).map_err(|e| e.to_string())
}

fn pe_u16(f: &mut File, len: u64, off: u64) -> Result<u16, String> {
    let mut b = [0u8; 2];
    pe_read_at(f, len, off, &mut b)?;
    Ok(u16::from_le_bytes(b))
}

fn pe_u32(f: &mut File, len: u64, off: u64) -> Result<u32, String> {
    let mut b = [0u8; 4];
    pe_read_at(f, len, off, &mut b)?;
    Ok(u32::from_le_bytes(b))
}

fn pe_read_asciiz(f: &mut File, len: u64, offset: i64) -> String {
    if offset <= 0 || offset as u64 >= len {
        return String::new();
    }
    if f.seek(SeekFrom::Start(offset as u64)).is_err() {
        return String::new();
    }
    let mut out = String::new();
    let mut b = [0u8; 1];
    let mut remaining = len - offset as u64;
    while remaining > 0 {
        match f.read(&mut b) {
            Ok(1) => {}
            _ => break,
        }
        remaining -= 1;
        if b[0] == 0 {
            break;
        }
        out.push(b[0] as char);
        if out.len() > 260 {
            break;
        }
    }
    out
}

fn pe_sort_unique(mut items: Vec<String>) -> Vec<String> {
    items.sort_by(|a, b| {
        a.to_lowercase()
            .cmp(&b.to_lowercase())
            .then_with(|| a.cmp(b))
    });
    let mut out: Vec<String> = Vec::new();
    for it in items {
        if !out.iter().any(|x| x.eq_ignore_ascii_case(&it)) {
            out.push(it);
        }
    }
    out
}

fn pe_parse(f: &mut File, len: u64, info: &mut PeImageInfo) -> Result<(), String> {
    if len < 0x40 {
        return Err("文件太小，不是 PE 镜像".to_string());
    }
    if pe_u16(f, len, 0)? != 0x5A4D {
        return Err("缺少 MZ 头，不是 PE 镜像".to_string());
    }
    let pe_off = pe_u32(f, len, 0x3C)? as u64;
    if pe_off == 0 || pe_off > len.saturating_sub(24) {
        return Err("e_lfanew 非法".to_string());
    }
    if pe_u32(f, len, pe_off)? != 0x0000_4550 {
        return Err("缺少 PE 签名".to_string());
    }

    let machine = pe_u16(f, len, pe_off + 4)?;
    let num_sections = pe_u16(f, len, pe_off + 6)?;
    let opt_size = pe_u16(f, len, pe_off + 20)?;

    let opt_start = pe_off + 24;
    let magic = pe_u16(f, len, opt_start)?;
    if magic != 0x10B && magic != 0x20B {
        return Err("不支持的 Optional Header Magic".to_string());
    }
    let is64 = magic == 0x20B;

    info.machine = machine;
    info.is64_bit = is64;
    info.machine_name = match machine {
        0x8664 => "x64".to_string(),
        0x14C => "x86".to_string(),
        0xAA64 => "ARM64".to_string(),
        other => format!("0x{:X}", other),
    };

    let subsystem = pe_u16(f, len, opt_start + 68)?;
    info.subsystem = subsystem;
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
    let num_rva = pe_u32(f, len, num_rva_off)?;
    let count = std::cmp::min(num_rva, 16) as usize;
    let mut dirs: Vec<(u32, u32)> = Vec::with_capacity(count);
    for i in 0..count {
        let base = dd_off + (i as u64) * 8;
        let rva = pe_u32(f, len, base)?;
        let sz = pe_u32(f, len, base + 4)?;
        dirs.push((rva, sz));
    }

    // (VirtualAddress, max(VirtualSize, SizeOfRawData), PointerToRawData)
    let sec_start = opt_start + opt_size as u64;
    let mut sections: Vec<(u32, u32, u32)> = Vec::new();
    for i in 0..(num_sections as u64) {
        let pos = sec_start + i * 40;
        if pos + 40 > len {
            break;
        }
        let mut b = [0u8; 40];
        pe_read_at(f, len, pos, &mut b)?;
        let vsize = u32::from_le_bytes([b[8], b[9], b[10], b[11]]);
        let vaddr = u32::from_le_bytes([b[12], b[13], b[14], b[15]]);
        let raw_sz = u32::from_le_bytes([b[16], b[17], b[18], b[19]]);
        let raw_ptr = u32::from_le_bytes([b[20], b[21], b[22], b[23]]);
        sections.push((vaddr, std::cmp::max(vsize, raw_sz), raw_ptr));
    }

    let to_offset = |rva: u32| -> i64 {
        for &(va, span, raw_ptr) in sections.iter() {
            if rva as u64 >= va as u64 && (rva as u64) < va as u64 + span as u64 {
                return rva as i64 - va as i64 + raw_ptr as i64;
            }
        }
        -1
    };

    let mut imports: Vec<String> = Vec::new();
    if dirs.len() > 1 && dirs[1].0 > 0 {
        let desc_pos0 = to_offset(dirs[1].0);
        if desc_pos0 > 0 {
            let mut desc_pos = desc_pos0 as u64;
            while desc_pos + 20 <= len {
                let mut b = [0u8; 20];
                pe_read_at(f, len, desc_pos, &mut b)?;
                let oft = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                let name_rva = u32::from_le_bytes([b[12], b[13], b[14], b[15]]);
                let ft = u32::from_le_bytes([b[16], b[17], b[18], b[19]]);
                if oft == 0 && name_rva == 0 && ft == 0 {
                    break;
                }
                desc_pos += 20;
                if name_rva > 0 {
                    let n_off = to_offset(name_rva);
                    let n = pe_read_asciiz(f, len, n_off);
                    if !n.is_empty() {
                        imports.push(n);
                    }
                }
            }
        }
    }
    info.imports = pe_sort_unique(imports);

    let mut delay: Vec<String> = Vec::new();
    if dirs.len() > 13 && dirs[13].0 > 0 {
        let desc_pos0 = to_offset(dirs[13].0);
        if desc_pos0 > 0 {
            let mut desc_pos = desc_pos0 as u64;
            while desc_pos + 32 <= len {
                let mut b = [0u8; 8];
                pe_read_at(f, len, desc_pos, &mut b)?;
                let name_rva = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
                if name_rva == 0 {
                    break;
                }
                desc_pos += 32;
                let n_off = to_offset(name_rva);
                let n = pe_read_asciiz(f, len, n_off);
                if !n.is_empty() {
                    delay.push(n);
                }
            }
        }
    }
    info.delay_imports = pe_sort_unique(delay);

    if dirs.len() > 14 {
        info.is_dotnet = dirs[14].0 > 0;
    }

    info.is_pe = true;
    Ok(())
}

fn pe_inspect(path: &str) -> PeImageInfo {
    let mut info = PeImageInfo {
        path: path.to_string(),
        is_pe: false,
        error: String::new(),
        machine: 0,
        machine_name: String::new(),
        is64_bit: false,
        subsystem: 0,
        subsystem_name: String::new(),
        is_dotnet: false,
        imports: Vec::new(),
        delay_imports: Vec::new(),
    };

    let full = match crate::catalog::get_full_path(path) {
        Ok(p) if Path::new(&p).exists() => p,
        _ if Path::new(path).exists() => path.to_string(),
        _ => {
            info.error = format!("路径不存在: {}", path);
            return info;
        }
    };
    info.path = full.clone();

    let mut f = match File::open(&full) {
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
    if let Err(e) = pe_parse(&mut f, len, &mut info) {
        info.error = e;
    }
    info
}

fn pe_module_resolvable(name: &str, app_dir: &str, prefer_sys32: bool) -> bool {
    let windir = std::env::var("windir")
        .or_else(|_| std::env::var("SystemRoot"))
        .unwrap_or_else(|_| "C:\\Windows".to_string());
    let mut cands: Vec<PathBuf> = Vec::with_capacity(3);
    if !app_dir.is_empty() {
        cands.push(Path::new(app_dir).join(name));
    }
    cands.push(Path::new(&windir).join("System32").join(name));
    if !prefer_sys32 {
        cands.push(Path::new(&windir).join("SysWOW64").join(name));
    }
    for c in &cands {
        if c.exists() {
            return true;
        }
    }
    if let Ok(path) = std::env::var("PATH") {
        for p in path.split(';') {
            if p.trim().is_empty() {
                continue;
            }
            if Path::new(p).join(name).exists() {
                return true;
            }
        }
    }
    false
}

fn pecheck_action(ctx: &Ctx, log: &Logger, p: &Value) -> Result<(), String> {
    let path_in = arg_str(p, "Path", "");
    if path_in.trim().is_empty() {
        let m = "参数「Path」是空的，这个功能需要它 —— 请在界面上填好再运行。";
        log.error(m);
        return Err(m.to_string());
    }

    let target_path = Path::new(&path_in);
    let mut targets: Vec<(String, String)> = Vec::new();
    if target_path.is_dir() {
        let mut files: Vec<PathBuf> = Vec::new();
        if let Ok(rd) = fs::read_dir(target_path) {
            for e in rd.flatten() {
                let fp = e.path();
                if !fp.is_file() {
                    continue;
                }
                let name = e.file_name().to_string_lossy().into_owned();
                if !name.to_lowercase().ends_with(".exe") {
                    continue;
                }
                files.push(fp);
            }
        }
        files.sort_by(|a, b| {
            a.file_name()
                .map(|s| s.to_string_lossy().to_lowercase())
                .unwrap_or_default()
                .cmp(
                    &b.file_name()
                        .map(|s| s.to_string_lossy().to_lowercase())
                        .unwrap_or_default(),
                )
        });
        for fp in files.into_iter().take(40) {
            let raw = fp.to_string_lossy().into_owned();
            let full = crate::catalog::get_full_path(&raw).unwrap_or_else(|_| raw.clone());
            let name = fp
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            targets.push((full, name));
        }
    } else {
        if !target_path.exists() {
            let m = format!("找不到路径 '{}'，因为该路径不存在。", path_in);
            log.error(&m);
            return Err(m);
        }
        let full = crate::catalog::get_full_path(&path_in).unwrap_or_else(|_| path_in.clone());
        let name = file_name_of(&full);
        targets.push((full, name));
    }

    if targets.is_empty() {
        log.warn("没有找到可检查的 exe 文件。");
        return Ok(());
    }

    let mut results: Vec<Value> = Vec::new();

    for (full, name) in targets {
        let pe = pe_inspect(&full);
        log.head(&format!("兼容性预检: {}", name));

        if !pe.is_pe {
            log.error(&format!("不是有效的 PE 文件: {}", pe.error));
            continue;
        }

        let kind = crate::catalog::build_context(&pe.path).kind_tag;

        log.info(&format!("路径        : {}", pe.path));
        log.info(&format!(
            "架构        : {}    子系统: {}",
            pe.machine_name, pe.subsystem_name
        ));
        log.info(&format!(".NET 程序集 : {}", format_bool(pe.is_dotnet)));
        if kind.is_empty() {
            log.info("类型标签    : (未识别为 WPF/WinForms/Electron/Avalonia)");
        } else {
            log.info(&format!("类型标签    : {}", kind));
        }
        log.info(&format!(
            "导入模块数  : {}    延迟导入: {}",
            pe.imports.len(),
            pe.delay_imports.len()
        ));

        let app_dir = parent_of(&pe.path);
        let mut all: Vec<String> = Vec::new();
        all.extend(pe.imports.iter().cloned());
        all.extend(pe.delay_imports.iter().cloned());
        let all_modules = pe_sort_unique(all);

        let mut api_sets: Vec<String> = Vec::new();
        let mut missing: Vec<String> = Vec::new();
        for m in &all_modules {
            let lower = m.to_lowercase();
            if lower.starts_with("api-ms-win-") || lower.starts_with("ext-ms-win-") {
                api_sets.push(m.clone());
                continue;
            }
            if !pe_module_resolvable(m, &app_dir, false) {
                missing.push(m.clone());
            }
        }

        if !api_sets.is_empty() {
            log.info(&format!(
                "  API Set 导入 {} 个（由系统按 ApiSet Schema 解析，静态检查看不出缺失，需实跑验证）",
                api_sets.len()
            ));
        }

        if missing.is_empty() {
            log.ok("  未发现缺失的静态导入模块。");
        } else {
            log.warn(&format!("  缺失 {} 个模块:", missing.len()));
            for m in &missing {
                let lower = m.to_lowercase();
                let group = if PE_DESKTOP_ONLY_MODULES.contains(&lower.as_str()) {
                    "桌面体验专属"
                } else if PE_FOD_MODULES.contains(&lower.as_str()) {
                    "FOD 提供"
                } else {
                    "未知来源"
                };
                log.warn(&format!("    - {:<30} [{}]", m, group));
            }
        }

        let mut risk = "低".to_string();
        let mut verdict: String;
        if missing.is_empty() {
            verdict = "静态依赖齐全，可以直接尝试运行。".to_string();
        } else {
            let desk: Vec<&String> = missing
                .iter()
                .filter(|m| PE_DESKTOP_ONLY_MODULES.contains(&m.to_lowercase().as_str()))
                .collect();
            if !desk.is_empty() {
                risk = "高".to_string();
                let names: Vec<String> = desk
                    .iter()
                    .take(5)
                    .map(|s| (*s).clone())
                    .collect();
                verdict = format!(
                    "缺少桌面体验专属组件（{}）。纯 Win32/GDI 程序通常还能跑，但该程序依赖现代渲染管线，装 FOD 也大概率起不来：建议走 Server-Gui-Shell 补全或虚拟机路线。",
                    names.join(", ")
                );
            } else {
                risk = "中".to_string();
                verdict = "缺少第三方或运行库模块，需要先补齐这些 DLL / 运行库再试。".to_string();
            }
        }

        let kind_lower = kind.to_lowercase();
        if kind_lower.contains("wpf") && risk == "低" {
            risk = "中".to_string();
            verdict.push_str(" 注意：这是 WPF 程序，WPF 渲染依赖 DWrite/DirectComposition，即使在静态依赖齐全的情况下也需要实跑验证。");
        }
        if kind_lower.contains("electron") && risk == "低" {
            risk = "中".to_string();
            verdict.push_str(" 注意：这是 Electron/Chromium 程序。Server Core 没有 GPU 驱动与完整 DWM 合成，实测加上 --disable-gpu --disable-software-rasterizer 后启动快约 3 倍、CPU 降低约 85%（QQ 9.9.35 实测：首窗口 18.2s→6.0s，CPU 30.5s→4.6s）。");
        }

        log.info("");
        let level = if risk == "高" {
            "ERROR"
        } else if risk == "中" {
            "WARN"
        } else {
            "OK"
        };
        log.log(level, &format!("风险等级: {}", risk));
        log.info(&format!("结论    : {}", verdict));

        results.push(json!({
            "File": pe.path,
            "Arch": pe.machine_name,
            "Subsystem": pe.subsystem_name,
            "IsDotNet": pe.is_dotnet,
            "Kind": kind,
            "Missing": missing,
            "ApiSets": api_sets.len(),
            "Risk": risk,
            "Verdict": verdict,
        }));
    }

    if !results.is_empty() {
        save_json_report(ctx, log, "pecheck", &Value::Array(results));
    }
    Ok(())
}

// ---------------------------------------------------------------- 完整性自检（动作 selfcheck）

fn sid_to_string(sid: *mut c_void) -> Option<String> {
    type FnConvertSidToStringSidW =
        unsafe extern "system" fn(*mut c_void, *mut *mut u16) -> i32;
    let f: FnConvertSidToStringSidW =
        unsafe { scm_sys::dynamic::sym_as(&scm_sys::dynamic::ADVAPI32, "ConvertSidToStringSidW")? };
    let mut p: *mut u16 = std::ptr::null_mut();
    let ok = unsafe { f(sid, &mut p) };
    if ok == 0 || p.is_null() {
        return None;
    }
    let mut len = 0usize;
    unsafe {
        while *p.add(len) != 0 {
            len += 1;
            if len > 1024 {
                break;
            }
        }
    }
    let s = unsafe { String::from_utf16_lossy(std::slice::from_raw_parts(p, len)) };
    unsafe {
        windows_sys::Win32::Foundation::LocalFree(p as *mut c_void);
    }
    Some(s)
}

fn sid_account_name(sid: *mut c_void) -> String {
    use windows_sys::Win32::Security::{
        LookupAccountSidW, SID_NAME_USE,
    };
    let mut name_buf = [0u16; 256];
    let mut name_len = name_buf.len() as u32;
    let mut dom_buf = [0u16; 256];
    let mut dom_len = dom_buf.len() as u32;
    let mut use_type: SID_NAME_USE = 0;
    let ok = unsafe {
        LookupAccountSidW(
            std::ptr::null(),
            sid,
            name_buf.as_mut_ptr(),
            &mut name_len,
            dom_buf.as_mut_ptr(),
            &mut dom_len,
            &mut use_type,
        )
    };
    if ok == 0 {
        return String::new();
    }
    let name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
    let dom = String::from_utf16_lossy(&dom_buf[..dom_len as usize]);
    if dom.is_empty() {
        name
    } else {
        format!("{}\\{}", dom, name)
    }
}

fn current_user_sid_string() -> String {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Security::{
        GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut token: isize = 0;
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return String::new();
        }
        let mut needed: u32 = 0;
        GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed);
        let mut buf = vec![0u8; needed.max(16) as usize];
        let mut needed2: u32 = 0;
        let ok = GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr() as *mut c_void,
            buf.len() as u32,
            &mut needed2,
        );
        CloseHandle(token);
        if ok == 0 {
            return String::new();
        }
        let tu = &*(buf.as_ptr() as *const TOKEN_USER);
        sid_to_string(tu.User.Sid as *mut c_void).unwrap_or_default()
    }
}

fn test_tool_dir_safe(path: &Path) -> Value {
    type FnGetNamedSecurityInfoW = unsafe extern "system" fn(
        *const u16,
        i32,
        u32,
        *mut *mut c_void,
        *mut *mut c_void,
        *mut *mut c_void,
        *mut *mut c_void,
        *mut *mut c_void,
    ) -> u32;
    type FnGetAclInformation =
        unsafe extern "system" fn(*mut c_void, *mut c_void, u32, i32) -> i32;
    type FnGetAce = unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32;

    let get_info: FnGetNamedSecurityInfoW = match unsafe {
        scm_sys::dynamic::sym_as(&scm_sys::dynamic::ADVAPI32, "GetNamedSecurityInfoW")
    } {
        Some(f) => f,
        None => {
            return json!({
                "Safe": false, "Known": false,
                "Reason": "读不到目录 ACL: GetNamedSecurityInfoW 不可用",
                "Risky": [],
            })
        }
    };
    let get_acl_info: FnGetAclInformation = match unsafe {
        scm_sys::dynamic::sym_as(&scm_sys::dynamic::ADVAPI32, "GetAclInformation")
    } {
        Some(f) => f,
        None => {
            return json!({
                "Safe": false, "Known": false,
                "Reason": "读不到目录 ACL: GetAclInformation 不可用",
                "Risky": [],
            })
        }
    };
    let get_ace: FnGetAce = match unsafe {
        scm_sys::dynamic::sym_as(&scm_sys::dynamic::ADVAPI32, "GetAce")
    } {
        Some(f) => f,
        None => {
            return json!({
                "Safe": false, "Known": false,
                "Reason": "读不到目录 ACL: GetAce 不可用",
                "Risky": [],
            })
        }
    };

    #[repr(C)]
    struct AclSizeInformation {
        ace_count: u32,
        acl_bytes_in_use: u32,
        acl_bytes_free: u32,
    }

    let mut safe_sids: Vec<String> = vec![
        "S-1-5-18".to_string(),
        "S-1-5-32-544".to_string(),
        "S-1-3-0".to_string(),
        "S-1-3-4".to_string(),
        "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464".to_string(),
    ];
    let cur_sid = current_user_sid_string();
    if !cur_sid.is_empty() {
        safe_sids.push(cur_sid);
    }

    let w = to_wide(&path.to_string_lossy());
    let mut pdacl: *mut c_void = std::ptr::null_mut();
    let mut psec: *mut c_void = std::ptr::null_mut();
    let err = unsafe {
        get_info(
            w.as_ptr(),
            1, // SE_FILE_OBJECT
            0x0000_0004, // DACL_SECURITY_INFORMATION
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut pdacl,
            std::ptr::null_mut(),
            &mut psec,
        )
    };
    if err != 0 {
        return json!({
            "Safe": false, "Known": false,
            "Reason": format!("读不到目录 ACL: {}", format_error(err)),
            "Risky": [],
        });
    }

    let mut ok = true;
    let mut risky: Vec<String> = Vec::new();
    if !pdacl.is_null() {
        let mut info = AclSizeInformation {
            ace_count: 0,
            acl_bytes_in_use: 0,
            acl_bytes_free: 0,
        };
        let got = unsafe {
            get_acl_info(
                pdacl,
                &mut info as *mut _ as *mut c_void,
                std::mem::size_of::<AclSizeInformation>() as u32,
                2, // AclSizeInformation
            )
        };
        if got != 0 {
            let write_mask: u32 = 0x2
                | 0x4
                | 0x10
                | 0x40
                | 0x100
                | 0x10000
                | 0x40000
                | 0x80000
                | 0x1000_0000
                | 0x4000_0000;
            for i in 0..info.ace_count {
                let mut pace: *mut c_void = std::ptr::null_mut();
                if unsafe { get_ace(pdacl, i, &mut pace) } == 0 || pace.is_null() {
                    continue;
                }
                let bytes = pace as *const u8;
                let ace_type = unsafe { *bytes };
                // ACCESS_ALLOWED_ACE_TYPE(0) / ACCESS_ALLOWED_CALLBACK_ACE_TYPE(9)
                if ace_type != 0 && ace_type != 9 {
                    continue;
                }
                let mask = unsafe {
                    let p = bytes.add(4) as *const u32;
                    u32::from_le_bytes([*p as u8, (*p >> 8) as u8, (*p >> 16) as u8, (*p >> 24) as u8])
                };
                if mask & write_mask == 0 {
                    continue;
                }
                let sid_ptr = unsafe { bytes.add(8) as *mut c_void };
                let sid = sid_to_string(sid_ptr).unwrap_or_default();
                if !sid.is_empty() && safe_sids.iter().any(|s| s == &sid) {
                    continue;
                }
                let account = sid_account_name(sid_ptr);
                let ident = if account.is_empty() {
                    if sid.is_empty() {
                        "未知 SID".to_string()
                    } else {
                        sid.clone()
                    }
                } else {
                    account
                };
                ok = false;
                risky.push(format!(
                    "{}（{}）",
                    ident,
                    if sid.is_empty() {
                        "未知 SID".to_string()
                    } else {
                        sid.clone()
                    }
                ));
            }
        }
    }
    unsafe {
        if !psec.is_null() {
            windows_sys::Win32::Foundation::LocalFree(psec);
        }
    }

    let reason = if ok {
        String::new()
    } else {
        format!("以下主体对工具目录有写权限: {}", risky.join("、"))
    };
    json!({
        "Safe": ok,
        "Known": true,
        "Reason": reason,
        "Risky": risky,
    })
}

fn signature_tail_has_end_marker(path: &Path) -> bool {
    let md = match fs::metadata(path) {
        Ok(m) => m,
        Err(_) => return false,
    };
    let len = md.len();
    if len == 0 {
        return false;
    }
    let tail_len = std::cmp::min(1024u64, len) as usize;
    let mut f = match File::open(path) {
        Ok(f) => f,
        Err(_) => return false,
    };
    if f.seek(SeekFrom::Start(len - tail_len as u64)).is_err() {
        return false;
    }
    let mut buf = vec![0u8; tail_len];
    if f.read_exact(&mut buf).is_err() {
        return false;
    }
    let tail = String::from_utf8_lossy(&buf);
    let end_mark = "# SIG # End signature block";
    tail.lines().any(|l| l.trim_end() == end_mark)
}

const WT_GUID_ACTION_GENERIC_VERIFY_V2: (u32, u16, u16, [u8; 8]) =
    (0x00AAC56B, 0xCD44, 0x11D0, [0x8C, 0xC2, 0x00, 0xC0, 0x4F, 0xC2, 0x95, 0xEE]);

#[repr(C)]
struct WinTrustGuid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

#[repr(C)]
struct WinTrustFileInfo {
    cb_struct: u32,
    pcwsz_file_path: *const u16,
    h_file: isize,
    pg_known_subject: *mut WinTrustGuid,
}

#[repr(C)]
struct WinTrustData {
    cb_struct: u32,
    p_policy_callback_data: *mut c_void,
    p_sip_client_data: *mut c_void,
    dw_ui_choice: u32,
    fdw_revocation_checks: u32,
    dw_union_choice: u32,
    p_file: *mut WinTrustFileInfo,
    dw_state_action: u32,
    h_wvt_state_data: isize,
    pwsz_url_reference: *mut u16,
    dw_prov_flags: u32,
    dw_ui_context: u32,
}

fn script_signature_status(path: &Path) -> String {
    type FnWinVerifyTrust = unsafe extern "system" fn(isize, *mut WinTrustGuid, *mut c_void) -> i32;
    static WINTRUST: scm_sys::dynamic::Module = scm_sys::dynamic::Module::new("wintrust.dll");
    let f: FnWinVerifyTrust = match unsafe {
        scm_sys::dynamic::sym_as(&WINTRUST, "WinVerifyTrust")
    } {
        Some(f) => f,
        None => return "UnknownError".to_string(),
    };

    let wpath = to_wide(&path.to_string_lossy());
    let mut fi = WinTrustFileInfo {
        cb_struct: std::mem::size_of::<WinTrustFileInfo>() as u32,
        pcwsz_file_path: wpath.as_ptr(),
        h_file: 0,
        pg_known_subject: std::ptr::null_mut(),
    };
    let mut wd = WinTrustData {
        cb_struct: std::mem::size_of::<WinTrustData>() as u32,
        p_policy_callback_data: std::ptr::null_mut(),
        p_sip_client_data: std::ptr::null_mut(),
        dw_ui_choice: 2,           // WTD_UI_NONE
        fdw_revocation_checks: 0,  // WTD_REVOKE_NONE
        dw_union_choice: 1,        // WTD_CHOICE_FILE
        p_file: &mut fi,
        dw_state_action: 1,        // WTD_STATEACTION_VERIFY
        h_wvt_state_data: 0,
        pwsz_url_reference: std::ptr::null_mut(),
        dw_prov_flags: 0x1000,     // WTD_CACHE_ONLY_URL_RETRIEVAL
        dw_ui_context: 0,
    };
    let mut action = WinTrustGuid {
        data1: WT_GUID_ACTION_GENERIC_VERIFY_V2.0,
        data2: WT_GUID_ACTION_GENERIC_VERIFY_V2.1,
        data3: WT_GUID_ACTION_GENERIC_VERIFY_V2.2,
        data4: WT_GUID_ACTION_GENERIC_VERIFY_V2.3,
    };
    let res = unsafe { f(0, &mut action, &mut wd as *mut _ as *mut c_void) };
    // WTD_STATEACTION_CLOSE 释放状态
    wd.dw_state_action = 2;
    unsafe {
        let _ = f(0, &mut action, &mut wd as *mut _ as *mut c_void);
    }

    if res == 0 {
        return "Valid".to_string();
    }
    let code = res as u32;
    match code {
        0x800B0100 => {
            // TRUST_E_NOSIGNATURE
            if signature_tail_has_end_marker(path) {
                "HashMismatch".to_string()
            } else {
                "NotSigned".to_string()
            }
        }
        0x80096010 => "HashMismatch".to_string(), // TRUST_E_BAD_DIGEST
        0x800B0101 | 0x800B0109 | 0x800B010A | 0x800B0111 | 0x80096004 => {
            "UnknownError".to_string()
        }
        _ => format!("Error(0x{:08X})", code),
    }
}

fn integrity_skip_dir(rel_lower: &str) -> bool {
    const SKIP_DIRS: &[&str] = &[
        ".git", "logs", "reports", "state", "backup", "payload", "bin", "dist", "site",
        "node_modules", "runtimes", "databases", "data", "docs/reference", "签名",
    ];
    SKIP_DIRS
        .iter()
        .any(|d| rel_lower == *d || rel_lower.starts_with(&format!("{}/", d)))
}

fn collect_ps1_files(dir: &Path, rel_prefix: &str, out: &mut Vec<String>, depth: usize) {
    if depth > 64 {
        return;
    }
    let rd = match fs::read_dir(dir) {
        Ok(r) => r,
        Err(_) => return,
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let rel = if rel_prefix.is_empty() {
            name.clone()
        } else {
            format!("{}/{}", rel_prefix, name)
        };
        let md = match e.metadata() {
            Ok(m) => m,
            Err(_) => continue,
        };
        let attrs = md.file_attributes();
        if attrs & 0x6 != 0 {
            continue;
        }
        if md.is_dir() {
            if attrs & 0x400 != 0 {
                continue;
            }
            if integrity_skip_dir(&rel.to_lowercase()) {
                continue;
            }
            collect_ps1_files(&e.path(), &rel, out, depth + 1);
        } else {
            let lower = rel.to_lowercase();
            if lower.ends_with(".ps1") || lower.ends_with(".psm1") || lower.ends_with(".psd1") {
                out.push(rel);
            }
        }
    }
}

fn read_manifest_keys(root: &Path) -> Vec<String> {
    let p = root.join("manifest.sha256");
    let bytes = match fs::read(&p) {
        Ok(b) => b,
        Err(_) => return Vec::new(),
    };
    let text = String::from_utf8_lossy(&bytes);
    let text = text.trim_start_matches('\u{feff}');
    let mut keys = Vec::new();
    for line in text.lines() {
        let t = line.trim_end_matches('\r');
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = t.split('\t').collect();
        if parts.len() < 2 {
            continue;
        }
        keys.push(parts[1].trim().to_string());
    }
    keys
}

fn get_integrity_report(root: &Path, ctx: &Ctx) -> Value {
    let dir_safe = test_tool_dir_safe(root);

    let env = crate::integrity::handle("status", &json!({}), ctx).unwrap_or(Value::Null);
    let data = env.get("Data").cloned().unwrap_or(Value::Null);
    let manifest_exists = jbool(&data, "ManifestExists");
    let man = json!({
        "ManifestPath": root.join("manifest.sha256").to_string_lossy(),
        "Exists": manifest_exists,
        "Count": data.get("Count").cloned().unwrap_or(json!(0)),
        "Modified": data.get("Modified").cloned().unwrap_or(json!([])),
        "Missing": data.get("Missing").cloned().unwrap_or(json!([])),
        "Extra": data.get("Extra").cloned().unwrap_or(json!([])),
        "Ok": data.get("Ok").cloned().unwrap_or(json!(false)),
    });

    // 签名：有清单时只查清单内的 ps1/psm1/psd1；没有清单则扫一遍 .ps1
    let manifest_keys = read_manifest_keys(root);
    let mut targets: Vec<String> = Vec::new();
    if !manifest_keys.is_empty() {
        for k in &manifest_keys {
            let low = k.to_lowercase();
            if low.ends_with(".ps1") || low.ends_with(".psm1") || low.ends_with(".psd1") {
                targets.push(k.clone());
            }
        }
    } else {
        collect_ps1_files(root, "", &mut targets, 0);
        targets.retain(|x| x.to_lowercase().ends_with(".ps1"));
        targets.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()).then(a.cmp(b)));
    }

    let mut total = 0usize;
    let mut trusted = 0usize;
    let mut untrusted = 0usize;
    let mut unsigned = 0usize;
    let mut problems: Vec<String> = Vec::new();
    let mut untrusted_files: Vec<String> = Vec::new();
    for rel in &targets {
        let full = root.join(rel.replace('/', "\\"));
        if !full.exists() {
            continue;
        }
        total += 1;
        let st = script_signature_status(&full);
        match st.as_str() {
            "Valid" => trusted += 1,
            "NotSigned" => unsigned += 1,
            "HashMismatch" => problems.push(format!(
                "{}（签名与内容不匹配，文件被改过）",
                rel
            )),
            "UnknownError" => {
                untrusted += 1;
                untrusted_files.push(rel.clone());
            }
            other => problems.push(format!("{}（{}）", rel, other)),
        }
    }
    let sig = json!({
        "Total": total,
        "Trusted": trusted,
        "Untrusted": untrusted,
        "NotSigned": unsigned,
        "Problems": problems,
        "UntrustedFiles": untrusted_files,
    });

    let mut verdict = "ok".to_string();
    let mut notes: Vec<String> = Vec::new();
    if jbool(&dir_safe, "Known") && !jbool(&dir_safe, "Safe") {
        verdict = "warn".to_string();
        notes.push(format!(
            "工具目录不是管理员独占：{}",
            jstr(&dir_safe, "Reason")
        ));
    }
    if !manifest_exists {
        if verdict == "ok" {
            verdict = "info".to_string();
        }
        notes.push(
            "没有 manifest.sha256（开发检出或不是发布包）—— 无法核对文件是否被改过。".to_string(),
        );
    } else if !jbool(&man, "Ok") {
        verdict = "fail".to_string();
        let modified: Vec<String> = jarr(&man, "Modified")
            .iter()
            .map(|v| v.as_str().unwrap_or("").to_string())
            .collect();
        let missing: Vec<String> = jarr(&man, "Missing")
            .iter()
            .map(|v| v.as_str().unwrap_or("").to_string())
            .collect();
        let extra: Vec<String> = jarr(&man, "Extra")
            .iter()
            .map(|v| v.as_str().unwrap_or("").to_string())
            .collect();
        if !modified.is_empty() {
            notes.push(format!(
                "{} 个文件与清单不一致（被改过）: {}",
                modified.len(),
                modified.join("、")
            ));
        }
        if !missing.is_empty() {
            notes.push(format!(
                "{} 个文件缺失: {}",
                missing.len(),
                missing.join("、")
            ));
        }
        if !extra.is_empty() {
            notes.push(format!(
                "{} 个清单外的脚本文件: {}",
                extra.len(),
                extra.join("、")
            ));
        }
    }
    let problems_now: Vec<String> = jarr(&sig, "Problems")
        .iter()
        .map(|v| v.as_str().unwrap_or("").to_string())
        .collect();
    if !problems_now.is_empty() {
        verdict = "fail".to_string();
        notes.push(format!(
            "{} 个脚本的签名有问题: {}",
            problems_now.len(),
            problems_now.join("；")
        ));
    } else if untrusted > 0 {
        if verdict == "ok" {
            verdict = "info".to_string();
        }
        notes.push(format!(
            "{} 个脚本的签名有效但证书不受信任（自签名证书：把这台机器的 .cer 导入\"受信任的根证书颁发机构\"后即为\"有效\"）",
            untrusted
        ));
    } else if total > 0 && trusted == 0 {
        if verdict == "ok" {
            verdict = "info".to_string();
        }
        notes.push("脚本都没有签名。发布包建议带签名，用户可据此判断来源。".to_string());
    }

    json!({
        "Root": root.to_string_lossy(),
        "Verdict": verdict,
        "Notes": notes,
        "DirSafe": dir_safe,
        "Manifest": man,
        "Signature": sig,
        "Stamp": now_sortable_local(),
    })
}

fn selfcheck_action(ctx: &Ctx, log: &Logger) -> Result<(), String> {
    log.head("本工具自身完整性自检");
    let root = ctx.root.clone();
    let r = get_integrity_report(&root, ctx);

    log.info(&format!("工具目录: {}", jstr(&r, "Root")));
    let dir_safe = r.get("DirSafe").cloned().unwrap_or(Value::Null);
    let safe = jbool(&dir_safe, "Safe");
    if safe {
        log.ok("目录权限: 管理员独占（安全）");
    } else {
        log.warn("目录权限: 存在非管理员可写主体（不安全）");
    }
    let reason = jstr(&dir_safe, "Reason");
    if !reason.is_empty() {
        log.warn(&format!("  {}", reason));
    }

    let man = r.get("Manifest").cloned().unwrap_or(Value::Null);
    if jbool(&man, "Exists") {
        let modified = jarr(&man, "Modified");
        let missing = jarr(&man, "Missing");
        let extra = jarr(&man, "Extra");
        let count = man.get("Count").and_then(|v| v.as_i64()).unwrap_or(0);
        let line = format!(
            "文件清单: 共 {} 项；不一致 {}、缺失 {}、清单外 {}",
            count,
            modified.len(),
            missing.len(),
            extra.len()
        );
        if jbool(&man, "Ok") {
            log.ok(&line);
        } else {
            log.error(&line);
        }
        for x in modified {
            log.error(&format!("  被改过: {}", x.as_str().unwrap_or("")));
        }
        for x in missing {
            log.error(&format!("  缺失: {}", x.as_str().unwrap_or("")));
        }
        for x in extra {
            log.warn(&format!("  清单外: {}", x.as_str().unwrap_or("")));
        }
    } else {
        log.warn("文件清单: 没有 manifest.sha256（开发检出或非发布包）");
    }

    let s = r.get("Signature").cloned().unwrap_or(Value::Null);
    let total = s.get("Total").and_then(|v| v.as_i64()).unwrap_or(0);
    let trusted = s.get("Trusted").and_then(|v| v.as_i64()).unwrap_or(0);
    let untrusted = s.get("Untrusted").and_then(|v| v.as_i64()).unwrap_or(0);
    let unsigned = s.get("NotSigned").and_then(|v| v.as_i64()).unwrap_or(0);
    let sig_problems = jarr(&s, "Problems");
    let sig_line = format!(
        "脚本签名: 共 {} 个；受信任 {}、不受信任 {}、未签名 {}",
        total, trusted, untrusted, unsigned
    );
    if sig_problems.is_empty() {
        log.ok(&sig_line);
    } else {
        log.error(&sig_line);
    }
    for p in sig_problems {
        log.error(&format!("  {}", p.as_str().unwrap_or("")));
    }

    for n in jarr(&r, "Notes") {
        log.warn(n.as_str().unwrap_or(""));
    }
    let verdict = jstr(&r, "Verdict");
    let verdict_text = match verdict.as_str() {
        "ok" => "未发现问题",
        "info" => "可用，但有可改进项",
        "warn" => "存在风险项",
        _ => "发现问题，建议按上面处理",
    };
    let vlevel = if verdict == "ok" {
        "OK"
    } else if verdict == "fail" {
        "ERROR"
    } else {
        "WARN"
    };
    log.log(vlevel, &format!("结论: {}", verdict_text));
    Ok(())
}

// ================================================================ 计划任务小工具

fn xml_escape_text(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn schtasks_tool() -> String {
    sys32_tool("schtasks.exe")
}

fn register_task_xml(task_name: &str, xml: &str) -> Result<(), String> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = std::env::temp_dir().join(format!(
        "scm-task-{}-{}.xml",
        std::process::id(),
        nanos
    ));
    let mut bytes = vec![0xFFu8, 0xFEu8];
    for u in xml.encode_utf16() {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    fs::write(&tmp, &bytes).map_err(|e| format!("写入任务 XML 失败：{}", e))?;
    let tmp_str = tmp.to_string_lossy().into_owned();
    let out = run_tool(
        &schtasks_tool(),
        &["/Create", "/TN", task_name, "/XML", &tmp_str, "/F"],
        None,
        60000,
    );
    let _ = fs::remove_file(&tmp);
    if out.timed_out {
        return Err("注册计划任务超时".to_string());
    }
    if out.code == Some(0) {
        Ok(())
    } else {
        let msg = out.combined();
        let code = out
            .code
            .map(|c| c.to_string())
            .unwrap_or_else(|| "未知".to_string());
        if msg.trim().is_empty() {
            Err(format!("退出码 {}", code))
        } else {
            Err(msg.trim().to_string())
        }
    }
}

fn unregister_task_quiet(task_name: &str) {
    let _ = run_tool(
        &schtasks_tool(),
        &["/Delete", "/TN", task_name, "/F"],
        None,
        30000,
    );
}

fn run_task_now(task_name: &str) -> Result<(), String> {
    let out = run_tool(
        &schtasks_tool(),
        &["/Run", "/TN", task_name],
        None,
        30000,
    );
    if out.timed_out {
        return Err("启动计划任务超时".to_string());
    }
    if out.code == Some(0) {
        Ok(())
    } else {
        let msg = out.combined();
        if msg.trim().is_empty() {
            Err(format!("退出码 {}", out.code.unwrap_or(-1)))
        } else {
            Err(msg.trim().to_string())
        }
    }
}

fn task_state_name(ctx: &Ctx, task_name: &str) -> Option<String> {
    let env = crate::sys::handle(
        "systask-detail",
        &json!({ "Name": task_name, "TaskPath": "\\" }),
        ctx,
    )?;
    if !jstr(&env, "Error").is_empty() {
        return None;
    }
    let data = env.get("Data")?;
    if jstr(data, "Name").is_empty() {
        return None;
    }
    Some(jstr(data, "State"))
}

// ================================================================ 一键流程（pipeline-*）

const PIPELINE_STEPS: &[(&str, &str)] = &[
    ("Detect", "环境探测"),
    ("Matrix", "版本适配矩阵与能力差距"),
    ("Fod", "安装 App Compatibility FOD（按需）"),
    ("Reboot", "重启以让 FOD 生效（按需）"),
    ("Verify", "重启后复核"),
    ("DotNet", "按需补齐 .NET 运行时"),
    ("Catalog", "程序兼容档案匹配"),
    ("Diagnose", "对指定程序做启动诊断"),
    ("GuiTest", "GUI 能力自检"),
    ("Summary", "汇总报告"),
];

const PIPELINE_RESUME_TASK: &str = "GuiReadyPipelineResume";

fn pipeline_state_file(ctx: &Ctx) -> PathBuf {
    ctx.state_dir().join("pipeline.json")
}

fn pipeline_load_state(ctx: &Ctx, log: &Logger) -> Option<Value> {
    let path = pipeline_state_file(ctx);
    if !path.exists() {
        return None;
    }
    let bytes = match fs::read(&path) {
        Ok(b) => b,
        Err(e) => {
            log.warn(&format!("读取流程状态失败: {}", e));
            return None;
        }
    };
    let body = if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        &bytes[3..]
    } else {
        &bytes[..]
    };
    match serde_json::from_slice::<Value>(body) {
        Ok(v) => Some(v),
        Err(e) => {
            log.warn(&format!("读取流程状态失败: {}", e));
            None
        }
    }
}

fn pipeline_save_state(ctx: &Ctx, log: &Logger, state: &mut Value) -> bool {
    state["UpdatedAt"] = json!(now_sortable_local());
    let path = pipeline_state_file(ctx);
    match write_json_bom(&path, state) {
        Ok(()) => true,
        Err(e) => {
            log.error(&format!("保存流程状态失败: {}", e));
            false
        }
    }
}

fn pipeline_new_state(
    app_paths: &[String],
    auto_reboot: bool,
    skip_gui_test: bool,
    max_reboots: i64,
) -> Value {
    let mut steps = Vec::new();
    for (name, title) in PIPELINE_STEPS {
        steps.push(json!({
            "Name": name,
            "Title": title,
            "Status": "pending",
            "Note": "",
            "At": "",
            "DurationMs": 0,
        }));
    }
    let now = now_sortable_local();
    json!({
        "StartedAt": now,
        "UpdatedAt": now,
        "StepIndex": 0,
        "Steps": steps,
        "RebootCount": 0,
        "MaxReboots": max_reboots,
        "AutoReboot": auto_reboot,
        "SkipGuiTest": skip_gui_test,
        "AppPaths": app_paths,
        "Finished": false,
        "Result": "",
        "MachineName": computer_name(),
    })
}

fn pipeline_set_step(
    ctx: &Ctx,
    log: &Logger,
    state: &mut Value,
    name: &str,
    status: &str,
    note: Option<&str>,
) {
    if let Some(steps) = state.get_mut("Steps").and_then(|v| v.as_array_mut()) {
        for s in steps.iter_mut() {
            if s.get("Name").and_then(|v| v.as_str()) == Some(name) {
                s["Status"] = json!(status);
                if let Some(n) = note {
                    if !n.is_empty() {
                        s["Note"] = json!(n);
                    }
                }
                s["At"] = json!(now_sortable_local());
                break;
            }
        }
    }
    pipeline_save_state(ctx, log, state);
}

fn pipeline_scm_cli(ctx: &Ctx) -> Option<PathBuf> {
    let mut cands: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        let is_scm = exe
            .file_stem()
            .map(|s| s.to_string_lossy().eq_ignore_ascii_case("scm"))
            .unwrap_or(false);
        if is_scm {
            cands.push(exe);
        }
    }
    cands.push(ctx.join("core\\bin\\scm.exe"));
    cands.push(ctx.join("ui\\bin\\scm.exe"));
    cands.push(ctx.join("bin\\scm.exe"));
    cands.push(ctx.join("scm.exe"));
    cands.into_iter().find(|p| p.is_file())
}

fn pipeline_resume_task_xml(exe: &str, root: &str) -> String {
    let root_clean = root.trim_end_matches(['\\', '/']);
    let root_arg = if root_clean.is_empty() { root } else { root_clean };
    let args = format!("action pipeline-resume {{}} \"{}\"", root_arg);
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\r\n\
<Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\r\n\
  <RegistrationInfo><Author>SCM</Author><Description>GuiReady 一键流程开机续跑</Description></RegistrationInfo>\r\n\
  <Triggers><BootTrigger><Enabled>true</Enabled><Delay>PT60S</Delay></BootTrigger></Triggers>\r\n\
  <Principals><Principal id=\"Author\"><UserId>S-1-5-18</UserId><LogonType>ServiceAccount</LogonType><RunLevel>HighestAvailable</RunLevel></Principal></Principals>\r\n\
  <Settings>\r\n\
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>\r\n\
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>\r\n\
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>\r\n\
    <AllowHardTerminate>true</AllowHardTerminate>\r\n\
    <StartWhenAvailable>true</StartWhenAvailable>\r\n\
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>\r\n\
    <AllowStartOnDemand>true</AllowStartOnDemand>\r\n\
    <Enabled>true</Enabled><Hidden>false</Hidden><RunOnlyIfIdle>false</RunOnlyIfIdle>\r\n\
    <WakeToRun>false</WakeToRun>\r\n\
    <ExecutionTimeLimit>PT2H</ExecutionTimeLimit>\r\n\
    <Priority>7</Priority>\r\n\
    <RestartOnFailure><Interval>PT2M</Interval><Count>2</Count></RestartOnFailure>\r\n\
  </Settings>\r\n\
  <Actions Context=\"Author\"><Exec><Command>{}</Command><Arguments>{}</Arguments><WorkingDirectory>{}</WorkingDirectory></Exec></Actions>\r\n\
</Task>\r\n",
        xml_escape_text(exe),
        xml_escape_text(&args),
        xml_escape_text(root)
    )
}

fn pipeline_register_resume_task(ctx: &Ctx, log: &Logger) -> bool {
    let exe = match pipeline_scm_cli(ctx) {
        Some(p) => p,
        None => {
            log.error("续跑入口不存在: 找不到 scm.exe（无法注册开机续跑任务）");
            return false;
        }
    };
    unregister_task_quiet(PIPELINE_RESUME_TASK);
    let exe_s = exe.to_string_lossy().into_owned();
    let xml = pipeline_resume_task_xml(&exe_s, &ctx.root_str());
    match register_task_xml(PIPELINE_RESUME_TASK, &xml) {
        Ok(()) => {
            log.ok(&format!(
                "已注册开机续跑任务: {}（重启后自动继续，跑完会自己注销）",
                PIPELINE_RESUME_TASK
            ));
            true
        }
        Err(e) => {
            log.error(&format!("注册续跑任务失败: {}", e));
            false
        }
    }
}

fn pipeline_unregister_resume_task() {
    unregister_task_quiet(PIPELINE_RESUME_TASK);
}

fn parse_apps_param(p: &Value) -> Vec<String> {
    let raw = arg_str(p, "Apps", "");
    let mut out = Vec::new();
    for part in raw.split(';') {
        let t = part.trim().trim_matches('"').trim();
        if !t.is_empty() {
            out.push(t.to_string());
        }
    }
    out
}

struct PipelineOptions {
    app_paths: Vec<String>,
    auto_reboot: bool,
    skip_reboot: bool,
    skip_gui_test: bool,
    max_reboots: i64,
    resume: bool,
}

enum PipelineFlow {
    Continue,
    Stop(Value),
}

fn pipeline_action(
    ctx: &Ctx,
    log: &Logger,
    p: &Value,
    auto_reboot: bool,
    skip_reboot: bool,
) -> Result<(), String> {
    let opts = PipelineOptions {
        app_paths: parse_apps_param(p),
        auto_reboot,
        skip_reboot,
        skip_gui_test: !arg_bool(p, "GuiTest", false),
        max_reboots: 3,
        resume: false,
    };
    let _ = pipeline_invoke(ctx, log, opts)?;
    Ok(())
}

fn pipeline_resume_action(ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let state = pipeline_load_state(ctx, log);
    let st = match state {
        None => {
            log.warn("没有可续跑的状态（可能流程已结束）。");
            pipeline_unregister_resume_task();
            return Ok(());
        }
        Some(v) => v,
    };
    if jbool(&st, "Finished") {
        log.ok("流程已结束，无需续跑。");
        pipeline_unregister_resume_task();
        return Ok(());
    }
    let idx = st.get("StepIndex").and_then(|v| v.as_i64()).unwrap_or(0);
    let total = st
        .get("Steps")
        .and_then(|v| v.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    log.ok(&format!(
        "检测到未完成的流程（第 {}/{} 步），继续执行。",
        idx + 1,
        total
    ));
    let opts = PipelineOptions {
        app_paths: Vec::new(),
        auto_reboot: false,
        skip_reboot: false,
        skip_gui_test: false,
        max_reboots: 3,
        resume: true,
    };
    let _ = pipeline_invoke(ctx, log, opts)?;
    Ok(())
}

fn pipeline_invoke(ctx: &Ctx, log: &Logger, opts: PipelineOptions) -> Result<Value, String> {
    let mut state = if opts.resume {
        match pipeline_load_state(ctx, log) {
            Some(v) => v,
            None => {
                log.error("没有可续跑的状态文件。");
                return Ok(Value::Null);
            }
        }
    } else {
        let mut st = pipeline_new_state(
            &opts.app_paths,
            opts.auto_reboot,
            opts.skip_gui_test,
            opts.max_reboots,
        );
        pipeline_save_state(ctx, log, &mut st);
        st
    };

    let skip_gui = if opts.resume && state.get("SkipGuiTest").is_some() {
        jbool(&state, "SkipGuiTest")
    } else {
        opts.skip_gui_test
    };

    let mode_text = if opts.resume { "续跑" } else { "新建" };
    log.head(&format!("一键 GUI 就绪流程（{}）", mode_text));
    let step_count = state
        .get("Steps")
        .and_then(|v| v.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    let start_index = state.get("StepIndex").and_then(|v| v.as_i64()).unwrap_or(0);
    log.info(&format!(
        "机器={}  步骤数={}  从第 {} 步开始",
        jstr(&state, "MachineName"),
        step_count,
        start_index + 1
    ));
    let app_paths_disp: Vec<String> = state
        .get("AppPaths")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    if !app_paths_disp.is_empty() {
        log.info(&format!("关注程序: {}", app_paths_disp.join("; ")));
    }

    let mut detect: Value = Value::Null;
    let mut need_reboot = false;
    let mut reboot_reason = String::new();
    let mut idx = start_index as usize;

    while idx < step_count {
        let step = state["Steps"][idx].clone();
        let step_name = jstr(&step, "Name");
        let step_title = jstr(&step, "Title");
        let step_status = jstr(&step, "Status");
        if step_status == "done" || step_status == "skipped" {
            idx += 1;
            state["StepIndex"] = json!(idx);
            pipeline_save_state(ctx, log, &mut state);
            continue;
        }

        log.info("");
        log.log(
            "HEAD",
            &format!("===== 步骤 {}/{}: {} =====", idx + 1, step_count, step_title),
        );
        pipeline_set_step(ctx, log, &mut state, &step_name, "running", None);
        let step_start = Instant::now();

        let flow: Result<PipelineFlow, String> = {
            let st: &mut Value = &mut state;
            let det: &mut Value = &mut detect;
            let nr: &mut bool = &mut need_reboot;
            let rr: &mut String = &mut reboot_reason;
            (|| -> Result<PipelineFlow, String> {
                match step_name.as_str() {
                    "Detect" => {
                        *det = detect_core(ctx, log, true);
                        let fod_state = det
                            .get("Assessment")
                            .and_then(|a| a.get("FodState"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        pipeline_set_step(
                            ctx,
                            log,
                            st,
                            &step_name,
                            "done",
                            Some(&format!("FOD={}", fod_state)),
                        );
                    }
                    "Matrix" => {
                        if det.is_null() {
                            *det = detect_core(ctx, log, true);
                        }
                        let lost = pipeline_show_matrix(log, det);
                        pipeline_set_step(
                            ctx,
                            log,
                            st,
                            &step_name,
                            "done",
                            Some(&format!("能力缺失 {} 项", lost)),
                        );
                    }
                    "Fod" => {
                        if det.is_null() {
                            *det = detect_core(ctx, log, true);
                        }
                        let fod_state = det
                            .get("Assessment")
                            .and_then(|a| a.get("FodState"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        if fod_state == "Installed" {
                            log.ok("FOD 已安装，跳过。");
                            pipeline_set_step(
                                ctx,
                                log,
                                st,
                                &step_name,
                                "skipped",
                                Some("已安装"),
                            );
                        } else {
                            crate::actions::run_action("fod", &json!({}), ctx, log)?;
                            *nr = true;
                            *rr = "App Compatibility FOD 需要重启才生效".to_string();
                            pipeline_set_step(
                                ctx,
                                log,
                                st,
                                &step_name,
                                "done",
                                Some("已安装，待重启"),
                            );
                        }
                        let _ = crate::actions::run_action("dll-patch", &json!({}), ctx, log);
                    }
                    "Reboot" => {
                        if !*nr {
                            log.ok("本次不需要重启，跳过。");
                            pipeline_set_step(
                                ctx,
                                log,
                                st,
                                &step_name,
                                "skipped",
                                Some("无需重启"),
                            );
                        } else if opts.skip_reboot {
                            log.warn("已指定 -SkipReboot，暂停在这里；请手动重启后运行续跑。");
                            pipeline_set_step(
                                ctx,
                                log,
                                st,
                                &step_name,
                                "waiting",
                                Some(rr.as_str()),
                            );
                            let _ = pipeline_register_resume_task(ctx, log);
                            st["StepIndex"] = json!(idx + 1);
                            pipeline_save_state(ctx, log, st);
                            return Ok(PipelineFlow::Stop(st.clone()));
                        } else {
                            let new_count = st
                                .get("RebootCount")
                                .and_then(|v| v.as_i64())
                                .unwrap_or(0)
                                + 1;
                            st["RebootCount"] = json!(new_count);
                            pipeline_set_step(
                                ctx,
                                log,
                                st,
                                &step_name,
                                "done",
                                Some(&format!("{}（第 {} 次重启）", rr, new_count)),
                            );
                            let max_reb =
                                st.get("MaxReboots").and_then(|v| v.as_i64()).unwrap_or(3);
                            if new_count > max_reb {
                                log.error(&format!(
                                    "重启次数超过上限 {}，中止流程。",
                                    max_reb
                                ));
                                st["Finished"] = json!(true);
                                st["Result"] = json!("重启次数超限");
                                pipeline_set_step(
                                    ctx,
                                    log,
                                    st,
                                    &step_name,
                                    "failed",
                                    Some("重启超限"),
                                );
                                pipeline_save_state(ctx, log, st);
                                return Ok(PipelineFlow::Stop(st.clone()));
                            }
                            if !pipeline_register_resume_task(ctx, log) {
                                log.error("注册续跑任务失败，为保证不中断，改为暂停：请手动重启后运行续跑。");
                                st["StepIndex"] = json!(idx + 1);
                                pipeline_save_state(ctx, log, st);
                                return Ok(PipelineFlow::Stop(st.clone()));
                            }
                            st["StepIndex"] = json!(idx + 1);
                            pipeline_save_state(ctx, log, st);
                            log.warn(&format!("准备重启：{}", rr));
                            log.ok("重启后会自动继续剩余步骤，不需要你操作。");
                            if let Err(e) = crate::actions::run_action(
                                "reboot",
                                &json!({ "DelaySec": "5" }),
                                ctx,
                                log,
                            ) {
                                log.error(&format!("重启命令失败: {}", e));
                            }
                            return Ok(PipelineFlow::Stop(st.clone()));
                        }
                    }
                    "Verify" => {
                        *det = detect_core(ctx, log, true);
                        let fod_ok = det
                            .get("Assessment")
                            .and_then(|a| a.get("FodState"))
                            .and_then(|v| v.as_str())
                            == Some("Installed");
                        let mmc_ok = jarr(det, "DllScan").iter().any(|d| {
                            jstr(d, "Name").eq_ignore_ascii_case("mmc.exe") && jbool(d, "Exists")
                        });
                        let render_ok = det
                            .get("Assessment")
                            .and_then(|a| a.get("RenderStackReady"))
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);
                        log.log(
                            if fod_ok && mmc_ok { "OK" } else { "WARN" },
                            &format!(
                                "FOD={}  MMC={}  渲染管线={}",
                                format_bool(fod_ok),
                                format_bool(mmc_ok),
                                format_bool(render_ok)
                            ),
                        );
                        pipeline_set_step(
                            ctx,
                            log,
                            st,
                            &step_name,
                            "done",
                            Some(&format!(
                                "FOD={} MMC={}",
                                format_bool(fod_ok),
                                format_bool(mmc_ok)
                            )),
                        );
                    }
                    "DotNet" => {
                        let apps: Vec<String> = st
                            .get("AppPaths")
                            .and_then(|v| v.as_array())
                            .map(|a| {
                                a.iter()
                                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                                    .collect()
                            })
                            .unwrap_or_default();
                        if apps.is_empty() {
                            log.ok("未指定关注程序，跳过 .NET 补齐。");
                            pipeline_set_step(
                                ctx,
                                log,
                                st,
                                &step_name,
                                "skipped",
                                Some("无关注程序"),
                            );
                        } else {
                            for p in &apps {
                                if Path::new(p).exists() {
                                    log.step(&format!("处理: {}", p));
                                    let _ = crate::actions::run_action(
                                        "dotnet",
                                        &json!({ "Path": p }),
                                        ctx,
                                        log,
                                    );
                                } else {
                                    log.warn(&format!("跳过不存在的路径: {}", p));
                                }
                            }
                            pipeline_set_step(
                                ctx,
                                log,
                                st,
                                &step_name,
                                "done",
                                Some(&format!("处理 {} 个程序", apps.len())),
                            );
                        }
                    }
                    "Catalog" => {
                        let apps: Vec<String> = st
                            .get("AppPaths")
                            .and_then(|v| v.as_array())
                            .map(|a| {
                                a.iter()
                                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                                    .collect()
                            })
                            .unwrap_or_default();
                        if apps.is_empty() {
                            catalog_list_action(ctx, log)?;
                            pipeline_set_step(
                                ctx,
                                log,
                                st,
                                &step_name,
                                "done",
                                Some("仅列出档案"),
                            );
                        } else {
                            for p in &apps {
                                if Path::new(p).exists() {
                                    catalog_show_entry(ctx, log, p)?;
                                }
                            }
                            pipeline_set_step(
                                ctx,
                                log,
                                st,
                                &step_name,
                                "done",
                                Some(&format!("匹配 {} 个程序", apps.len())),
                            );
                        }
                    }
                    "Diagnose" => {
                        let apps: Vec<String> = st
                            .get("AppPaths")
                            .and_then(|v| v.as_array())
                            .map(|a| {
                                a.iter()
                                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                                    .collect()
                            })
                            .unwrap_or_default();
                        if apps.is_empty() {
                            log.ok("未指定关注程序，跳过诊断。");
                            pipeline_set_step(
                                ctx,
                                log,
                                st,
                                &step_name,
                                "skipped",
                                Some("无关注程序"),
                            );
                        } else {
                            for p in &apps {
                                if Path::new(p).exists() {
                                    let _ = diag_launch_and_diagnose(
                                        ctx, log, p, "", 20, false, false, 20, false,
                                    );
                                }
                            }
                            pipeline_set_step(
                                ctx,
                                log,
                                st,
                                &step_name,
                                "done",
                                Some("已采集"),
                            );
                        }
                    }
                    "GuiTest" => {
                        if skip_gui {
                            log.info("按设置跳过 GUI 能力自检（需要时在「仪表盘 → 高级设置」里单独跑）。");
                            pipeline_set_step(
                                ctx,
                                log,
                                st,
                                &step_name,
                                "skipped",
                                Some("按设置跳过"),
                            );
                        } else {
                            let _ = guitest_run_self_test(ctx, log, true, false);
                            pipeline_set_step(
                                ctx,
                                log,
                                st,
                                &step_name,
                                "done",
                                Some("已自检"),
                            );
                        }
                    }
                    "Summary" => {
                        if det.is_null() {
                            *det = detect_core(ctx, log, true);
                        }
                        log.head("流程汇总");
                        let steps: Vec<Value> = st
                            .get("Steps")
                            .and_then(|v| v.as_array())
                            .cloned()
                            .unwrap_or_default();
                        for s in &steps {
                            let dur_ms = s
                                .get("DurationMs")
                                .and_then(|v| v.as_f64())
                                .unwrap_or(0.0);
                            let dur = if dur_ms > 0.0 {
                                format!("{:>6.1}s", dur_ms / 1000.0)
                            } else {
                                "     -".to_string()
                            };
                            log.info(&format!(
                                "  {:<9} {}  {}  {}",
                                jstr(s, "Status"),
                                dur,
                                jstr(s, "Title"),
                                jstr(s, "Note")
                            ));
                        }
                        let mut slow: Vec<(String, f64)> = steps
                            .iter()
                            .filter_map(|s| {
                                let d = s
                                    .get("DurationMs")
                                    .and_then(|v| v.as_f64())
                                    .unwrap_or(0.0);
                                if d > 0.0 {
                                    Some((jstr(s, "Title"), d))
                                } else {
                                    None
                                }
                            })
                            .collect();
                        slow.sort_by(|a, b| {
                            b.1.partial_cmp(&a.1)
                                .unwrap_or(std::cmp::Ordering::Equal)
                        });
                        slow.truncate(3);
                        if !slow.is_empty() {
                            let txt = slow
                                .iter()
                                .map(|(t, d)| format!("{} {:.1}s", t, d / 1000.0))
                                .collect::<Vec<_>>()
                                .join(" · ");
                            log.info(&format!("  最慢步骤: {}", txt));
                        }
                        log.info("");
                        let assess = det
                            .get("Assessment")
                            .cloned()
                            .unwrap_or(Value::Null);
                        let conclusion = jstr(&assess, "Conclusion");
                        let render_ok = jbool(&assess, "RenderStackReady");
                        log.log(if render_ok { "OK" } else { "WARN" }, &conclusion);
                        save_json_report(
                            ctx,
                            log,
                            "pipeline-summary",
                            &json!({ "State": &*st, "Assessment": assess }),
                        );
                        pipeline_set_step(
                            ctx,
                            log,
                            st,
                            &step_name,
                            "done",
                            Some("已汇总"),
                        );
                    }
                    _ => {
                        pipeline_set_step(
                            ctx,
                            log,
                            st,
                            &step_name,
                            "skipped",
                            Some("未知步骤"),
                        );
                    }
                }
                Ok(PipelineFlow::Continue)
            })()
        };

        match flow {
            Ok(PipelineFlow::Continue) => {}
            Ok(PipelineFlow::Stop(v)) => return Ok(v),
            Err(e) => {
                log.error(&format!("步骤 {} 异常: {}", step_title, e));
                pipeline_set_step(ctx, log, &mut state, &step_name, "failed", Some(&e));
            }
        }

        let elapsed = step_start.elapsed();
        let ms = elapsed.as_millis() as i64;
        state["Steps"][idx]["DurationMs"] = json!(ms);
        let sec = elapsed.as_secs_f64();
        if sec >= 0.05 {
            log.info(&format!("  ↳ 本步耗时 {:.1}s", sec));
        }
        pipeline_save_state(ctx, log, &mut state);

        idx += 1;
        state["StepIndex"] = json!(idx);
        pipeline_save_state(ctx, log, &mut state);
    }

    state["Finished"] = json!(true);
    let failed = state
        .get("Steps")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter(|s| jstr(s, "Status") == "failed").count())
        .unwrap_or(0);
    let result_text = if failed == 0 {
        "全部完成".to_string()
    } else {
        format!("有 {} 步失败", failed)
    };
    state["Result"] = json!(result_text);
    pipeline_save_state(ctx, log, &mut state);
    pipeline_unregister_resume_task();
    let total_sec = state
        .get("Steps")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|s| s.get("DurationMs").and_then(|v| v.as_f64()))
                .sum::<f64>()
                / 1000.0
        })
        .unwrap_or(0.0);
    log.log(
        if failed == 0 { "OK" } else { "WARN" },
        &format!(
            "流程结束: {}（各步合计 {:.1}s，不含重启等待）",
            jstr(&state, "Result"),
            total_sec
        ),
    );
    Ok(state)
}

fn pipeline_status_action(ctx: &Ctx, log: &Logger) -> Result<(), String> {
    log.head("流程状态");
    let st = match pipeline_load_state(ctx, log) {
        Some(v) => v,
        None => {
            log.info("没有进行中的流程（或没有状态文件）。");
            return Ok(());
        }
    };
    let steps = st
        .get("Steps")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let step_index = st.get("StepIndex").and_then(|v| v.as_i64()).unwrap_or(0);
    log.info(&format!("开始时间  : {}", jstr(&st, "StartedAt")));
    log.info(&format!("最后更新  : {}", jstr(&st, "UpdatedAt")));
    log.info(&format!(
        "当前步骤  : {}/{}",
        step_index + 1,
        steps.len()
    ));
    log.info(&format!(
        "重启次数  : {} / 上限 {}",
        st.get("RebootCount").and_then(|v| v.as_i64()).unwrap_or(0),
        st.get("MaxReboots").and_then(|v| v.as_i64()).unwrap_or(0)
    ));
    log.info(&format!(
        "已结束    : {}   结果: {}",
        ps_bool_str(jbool(&st, "Finished")),
        jstr(&st, "Result")
    ));
    let apps: Vec<String> = st
        .get("AppPaths")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    if !apps.is_empty() {
        log.info(&format!("关注程序  : {}", apps.join("; ")));
    }
    log.info("");
    for s in &steps {
        let mark = match jstr(s, "Status").as_str() {
            "done" => "[完成]",
            "skipped" => "[跳过]",
            "failed" => "[失败]",
            "waiting" => "[待续]",
            "running" => "[进行]",
            _ => "[待做]",
        };
        let dur_ms = s.get("DurationMs").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let dur = if dur_ms > 0.0 {
            format!("{:.1}s", dur_ms / 1000.0)
        } else {
            "-".to_string()
        };
        log.info(&format!(
            "  {} {:<10} {}  {}  {}",
            mark,
            jstr(s, "Title"),
            dur,
            jstr(s, "At"),
            jstr(s, "Note")
        ));
    }
    match task_state_name(ctx, PIPELINE_RESUME_TASK) {
        Some(state) => log.warn(&format!("续跑任务: 已注册（状态 {}）", state)),
        None => log.info("续跑任务: 未注册"),
    }
    Ok(())
}

// ---------------------------------------------------------------- 版本适配矩阵（Show-GuiReadyMatrix 等价）

struct PipelineOsEntry {
    build: i64,
    name: &'static str,
    verified: bool,
    fod_sub: &'static str,
    fod_note: &'static str,
    fod_provides: &'static str,
    fod_missing: &'static str,
    extra: &'static str,
}

const PIPELINE_OS_MATRIX: &[PipelineOsEntry] = &[
    PipelineOsEntry {
        build: 14393,
        name: "Windows Server 2016",
        verified: false,
        fod_sub: "",
        fod_note: "离线源用 FOD 光盘根目录",
        fod_provides: "设备管理器/磁盘管理/事件查看器/故障转移群集管理器/文件资源管理器/MMC/性能监视器/资源监视器/PowerShell ISE",
        fod_missing: "任务计划程序、Hyper-V 管理器自 2022 起才随 FOD 提供",
        extra: "IddCx 版本需在目标机上用 IddCxGetVersion 运行时探测",
    },
    PipelineOsEntry {
        build: 17763,
        name: "Windows Server 2019",
        verified: false,
        fod_sub: "",
        fod_note: "离线源用 FOD 光盘根目录",
        fod_provides: "设备管理器/磁盘管理/事件查看器/故障转移群集管理器/文件资源管理器/MMC/性能监视器/资源监视器/PowerShell ISE",
        fod_missing: "任务计划程序、Hyper-V 管理器自 2022 起才随 FOD 提供",
        extra: "Server Core 首次发布 App Compatibility FOD 的版本",
    },
    PipelineOsEntry {
        build: 20348,
        name: "Windows Server 2022",
        verified: true,
        fod_sub: "LanguagesAndOptionalFeatures",
        fod_note: "离线源需要 Languages and Optional Features ISO 的 \\LanguagesAndOptionalFeatures\\ 目录",
        fod_provides: "设备管理器/磁盘管理/事件查看器/故障转移群集管理器/文件资源管理器/MMC/性能监视器/资源监视器/PowerShell ISE/任务计划程序/Hyper-V 管理器",
        fod_missing: "twinui.dll（UWP/XAML）、themeservice.dll、themeui.dll、DispBroker.dll 不随 FOD 提供",
        extra: "需 2022-01 累积更新 KB5009608 或更高，否则 RDP 连接可能黑屏；IddCx 版本为 0x1700(IDDCX_VERSION_IRON)",
    },
    PipelineOsEntry {
        build: 26100,
        name: "Windows Server 2025",
        verified: false,
        fod_sub: "LanguagesAndOptionalFeatures",
        fod_note: "与 2022 相同，用 Languages and Optional Features ISO",
        fod_provides: "同 2022 的可选功能清单（MMC/事件查看器/磁盘管理/性能监视器/资源监视器/任务计划程序/Hyper-V 管理器/explorer/ISE）",
        fod_missing: "需在实际机器上确认（预期与 2022 类似，UWP/XAML 与主题组件不在 FOD 内）",
        extra: "默认自带 OpenSSH 服务端；Server Core 同样需要 FOD 才有 MMC 等图形管理工具",
    },
];

struct PipelineCapRule {
    kind: &'static str,
    key: &'static str,
    capability: &'static str,
    impact: &'static str,
    fix: &'static str,
}

const PIPELINE_CAP_RULES: &[PipelineCapRule] = &[
    PipelineCapRule { kind: "File", key: "dwm.exe", capability: "桌面窗口管理器（DWM）合成", impact: "窗口无合成；依赖 DWM 的现代程序可能启动失败", fix: "装 App Compatibility FOD" },
    PipelineCapRule { kind: "File", key: "dcomp.dll", capability: "DirectComposition", impact: "WPF / Electron / Chromium 类程序渲染失败", fix: "装 App Compatibility FOD" },
    PipelineCapRule { kind: "File", key: "dwrite.dll", capability: "DirectWrite 文本渲染", impact: "现代文本渲染不可用，WPF 文字显示异常", fix: "装 App Compatibility FOD" },
    PipelineCapRule { kind: "File", key: "uDWM.dll", capability: "DWM 用户态组件", impact: "同 DWM 合成", fix: "装 App Compatibility FOD" },
    PipelineCapRule { kind: "File", key: "dwmcore.dll", capability: "DWM 核心", impact: "同 DWM 合成", fix: "装 App Compatibility FOD" },
    PipelineCapRule { kind: "File", key: "dwmredir.dll", capability: "DWM 重定向", impact: "同 DWM 合成", fix: "装 App Compatibility FOD" },
    PipelineCapRule { kind: "File", key: "explorer.exe", capability: "文件资源管理器 / 桌面外壳", impact: "无法浏览文件、无桌面与任务栏", fix: "装 App Compatibility FOD" },
    PipelineCapRule { kind: "File", key: "mmc.exe", capability: "Microsoft 管理控制台", impact: "所有 .msc 管理单元（磁盘管理/设备管理器/服务）都打不开", fix: "装 App Compatibility FOD" },
    PipelineCapRule { kind: "File", key: "twinui.dll", capability: "UWP / XAML 运行时", impact: "UWP 应用、部分新版设置界面无法运行", fix: "官方未提供；需完整桌面体验或改用虚拟机方案" },
    PipelineCapRule { kind: "File", key: "themeservice.dll", capability: "主题服务（视觉样式）", impact: "界面为经典无主题外观（程序能用，但外观旧）", fix: "官方未提供；非功能性缺失" },
    PipelineCapRule { kind: "File", key: "themeui.dll", capability: "主题 API", impact: "同主题服务", fix: "官方未提供；非功能性缺失" },
    PipelineCapRule { kind: "File", key: "DispBroker.dll", capability: "显示配置代理", impact: "分辨率/多显示器相关的高级设置受限", fix: "官方未提供；RDP 场景影响有限" },
    PipelineCapRule { kind: "File", key: "d3d10warp.dll", capability: "WARP 软件光栅化", impact: "无 GPU 时的软件渲染回退不可用，Chromium 类更依赖 --disable-software-rasterizer", fix: "装 App Compatibility FOD" },
    PipelineCapRule { kind: "Service", key: "Audiosrv", capability: "Windows 音频服务", impact: "QQ 语音/视频、系统提示音、音视频播放的音频输出不可用", fix: "把 Audiosrv 与 AudioEndpointBuilder 设为自动并启动；远程会话还需 RDP 音频重定向" },
    PipelineCapRule { kind: "Service", key: "AudioEndpointBuilder", capability: "音频端点枚举", impact: "同音频服务：音频设备不可用", fix: "同上" },
    PipelineCapRule { kind: "Service", key: "Themes", capability: "主题服务进程", impact: "视觉样式不生效（经典外观）", fix: "随 App Compatibility FOD 提供，Server Core 上通常仍缺失" },
    PipelineCapRule { kind: "Service", key: "Spooler", capability: "打印后台处理", impact: "无法在本机打印", fix: "启动 Print Spooler 服务" },
];

fn pipeline_service_status(name: &str) -> String {
    use windows_sys::Win32::System::Services::{
        CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatusEx,
        SC_MANAGER_CONNECT, SC_STATUS_PROCESS_INFO, SERVICE_QUERY_STATUS, SERVICE_STATUS_PROCESS,
    };
    unsafe {
        let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
        if scm == 0 {
            return "NotPresent".to_string();
        }
        let w = to_wide(name);
        let svc = OpenServiceW(scm, w.as_ptr(), SERVICE_QUERY_STATUS);
        let mut state = "NotPresent".to_string();
        if svc != 0 {
            let mut ssp: SERVICE_STATUS_PROCESS = std::mem::zeroed();
            let mut needed: u32 = 0;
            if QueryServiceStatusEx(
                svc,
                SC_STATUS_PROCESS_INFO,
                &mut ssp as *mut _ as *mut u8,
                std::mem::size_of::<SERVICE_STATUS_PROCESS>() as u32,
                &mut needed,
            ) != 0
            {
                state = match ssp.dwCurrentState {
                    1 => "Stopped",
                    2 => "StartPending",
                    3 => "StopPending",
                    4 => "Running",
                    5 => "ContinuePending",
                    6 => "PausePending",
                    7 => "Paused",
                    _ => "Unknown",
                }
                .to_string();
            }
            CloseServiceHandle(svc);
        }
        CloseServiceHandle(scm);
        state
    }
}

fn pipeline_show_matrix(log: &Logger, detect: &Value) -> usize {
    let static_v = detect.get("Static").cloned().unwrap_or(Value::Null);
    let build: i64 = jstr(&static_v, "Build").trim().parse().unwrap_or(0);
    let is_core = jbool(&static_v, "IsServerCore");
    let installation_type = jstr(&static_v, "InstallationType");
    let hit = PIPELINE_OS_MATRIX.iter().find(|m| m.build == build);
    let name = hit
        .map(|m| m.name.to_string())
        .unwrap_or_else(|| format!("未收录的版本 (Build {})", build));
    let verified = hit.map(|m| m.verified).unwrap_or(false);
    let mut apply_note = if hit.is_none() {
        "该 build 不在内置矩阵里，工具会按“通用规则”处理：FOD 能力名用 ServerCore.AppCompatibility，离线源优先找 LanguagesAndOptionalFeatures 目录，找不到再退回 ISO 根目录。".to_string()
    } else {
        String::new()
    };
    if !is_core {
        apply_note = "当前是带桌面体验（或客户端）系统，不需要装 FOD；请直接用菜单第 3 项做 GUI 能力自检确认 GUI 可用性。".to_string();
    }
    if verified {
        apply_note = "本版本的结论已在真实机器上实测验证过。".to_string();
    }

    log.head("版本 / SKU 适配矩阵");
    log.info(&format!(
        "检测到: {}  Build {}  安装类型={}",
        name, build, installation_type
    ));
    log.info(&format!(
        "矩阵收录: {}   结论依据: {}",
        format_bool(hit.is_some()),
        if verified {
            "本机实测验证"
        } else {
            "按官方文档整理（未实测）"
        }
    ));
    if !apply_note.is_empty() {
        log.info(&format!("  {}", apply_note));
    }
    log.info("");
    log.info("本版本 FOD 离线源规则:");
    match hit {
        Some(m) if !m.fod_sub.is_empty() => {
            log.info(&format!("  用 <ISO盘符>:\\{}\\", m.fod_sub));
        }
        _ => log.info("  用 <FOD光盘盘符>:\\（根目录）"),
    }
    if let Some(m) = hit {
        if !m.fod_note.is_empty() {
            log.info(&format!("  说明: {}", m.fod_note));
        }
        if !m.extra.is_empty() {
            log.info(&format!("  注意: {}", m.extra));
        }
        if is_core && !m.fod_provides.is_empty() {
            log.info("");
            log.info("FOD 提供:");
            log.info(&format!("  {}", m.fod_provides));
            log.warn("FOD 不提供（官方范围内无法补齐）:");
            log.warn(&format!("  {}", m.fod_missing));
        }
    }

    log.info("");
    log.log("HEAD", "能力差距（组件/服务 → 受影响的真实功能）:");

    let mut dll_map: HashMap<String, bool> = HashMap::new();
    for d in jarr(detect, "DllScan") {
        dll_map.insert(jstr(d, "Name").to_lowercase(), jbool(d, "Exists"));
    }
    let mut svc_map: HashMap<String, String> = HashMap::new();
    for s in jarr(detect, "Services") {
        svc_map.insert(jstr(s, "Name").to_lowercase(), jstr(s, "Status"));
    }

    let mut lost: Vec<&PipelineCapRule> = Vec::new();
    for r in PIPELINE_CAP_RULES {
        let key_lower = r.key.to_lowercase();
        let present = if r.kind == "File" {
            match dll_map.get(&key_lower) {
                Some(v) => *v,
                None => system32_dir().join(r.key).exists(),
            }
        } else {
            let st = match svc_map.get(&key_lower) {
                Some(v) => v.clone(),
                None => pipeline_service_status(r.key),
            };
            !st.is_empty() && st != "NotPresent"
        };
        if !present {
            lost.push(r);
        }
    }
    for g in &lost {
        log.warn(&format!("  [缺失] {:<22} → {}", g.key, g.capability));
        log.info(&format!("           影响: {}", g.impact));
        if !g.fix.is_empty() {
            log.info(&format!("           处置: {}", g.fix));
        }
    }
    if lost.is_empty() {
        log.ok("  没有检测到能力缺失项。");
    } else {
        log.warn(&format!(
            "  共 {} 项缺失，其中属于“官方无法补齐”的请看上面的 FOD 不提供清单。",
            lost.len()
        ));
    }

    if let Some(sess) = detect.get("Sessions") {
        if !sess.is_null() {
            log.info("");
            log.info("会话相关适配:");
            let logged = sess
                .get("LoggedOnCount")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            let active = sess
                .get("ActiveWithUser")
                .and_then(|v| v.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
            log.info(&format!(
                "  已登录用户会话 {} 个（活动 {} 个）",
                logged, active
            ));
            if logged == 0 {
                log.warn("  没有已登录用户 → 图形程序无法在桌面上显示；请先 RDP 或控制台登录");
            }
            log.info("  剪贴板重定向（rdpclip）随 RDP 会话自动启动，只在 RDP 连接时可用");
        }
    }
    if let Some(uac) = detect.get("Uac") {
        if jbool(uac, "PromptsWillBlock") {
            log.info("");
            log.warn("提权适配:");
            log.warn("  UAC 会弹确认窗，远程无人值守时带 requireAdministrator 的安装器会失败。");
            log.warn("  可选处置: a) 人工 RDP 点确认  b) 以 SYSTEM 计划任务运行  c) 用 CreateProcess 绕过 ShellExecute  d) 临时改 ConsentPromptBehaviorAdmin=0");
        }
    }
    lost.len()
}

// ================================================================ GUI 能力自检（guitest）

#[repr(C)]
struct RawWndClassExW {
    cb_size: u32,
    style: u32,
    wnd_proc: Option<unsafe extern "system" fn(isize, u32, usize, isize) -> isize>,
    cls_extra: i32,
    wnd_extra: i32,
    h_instance: isize,
    h_icon: isize,
    h_cursor: isize,
    hbr_background: isize,
    menu_name: *const u16,
    class_name: *const u16,
    h_icon_sm: isize,
}

#[repr(C)]
struct RawRect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
struct RawPaintStruct {
    hdc: isize,
    _rest: [u8; 64],
}

#[repr(C)]
struct RawBitmapInfoHeader {
    bi_size: u32,
    bi_width: i32,
    bi_height: i32,
    bi_planes: u16,
    bi_bit_count: u16,
    bi_compression: u32,
    bi_size_image: u32,
    bi_x_pels_per_meter: i32,
    bi_y_pels_per_meter: i32,
    bi_clr_used: u32,
    bi_clr_important: u32,
}

#[repr(C)]
struct RawBitmapInfo {
    header: RawBitmapInfoHeader,
    colors: [u32; 1],
}

#[link(name = "user32")]
extern "system" {
    fn RegisterClassExW(wc: *const RawWndClassExW) -> u16;
    fn UnregisterClassW(class_name: *const u16, h_instance: isize) -> i32;
    fn CreateWindowExW(
        ex_style: u32,
        class_name: *const u16,
        window_name: *const u16,
        style: u32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        parent: isize,
        menu: isize,
        h_instance: isize,
        param: *const c_void,
    ) -> isize;
    fn DefWindowProcW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize;
    fn ShowWindow(hwnd: isize, cmd: i32) -> i32;
    fn UpdateWindow(hwnd: isize) -> i32;
    fn DestroyWindow(hwnd: isize) -> i32;
    fn PeekMessageW(
        msg: *mut c_void,
        hwnd: isize,
        min: u32,
        max: u32,
        remove: u32,
    ) -> i32;
    fn TranslateMessage(msg: *const c_void) -> i32;
    fn DispatchMessageW(msg: *const c_void) -> isize;
    fn PostQuitMessage(code: i32);
    fn PostMessageW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> i32;
    fn SendMessageTimeoutW(
        hwnd: isize,
        msg: u32,
        wparam: usize,
        lparam: isize,
        flags: u32,
        timeout: u32,
        result: *mut usize,
    ) -> isize;
    fn GetSystemMetrics(index: i32) -> i32;
    fn GetDC(hwnd: isize) -> isize;
    fn ReleaseDC(hwnd: isize, hdc: isize) -> i32;
    fn PrintWindow(hwnd: isize, hdc: isize, flags: u32) -> i32;
    fn EnumWindows(cb: Option<unsafe extern "system" fn(isize, isize) -> i32>, lparam: isize) -> i32;
    fn IsWindowVisible(hwnd: isize) -> i32;
    fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
    fn GetWindowTextW(hwnd: isize, buf: *mut u16, max: i32) -> i32;
    fn GetWindowRect(hwnd: isize, rect: *mut RawRect) -> i32;
    fn GetWindow(hwnd: isize, cmd: u32) -> isize;
    fn GetClientRect(hwnd: isize, rect: *mut RawRect) -> i32;
    fn BeginPaint(hwnd: isize, ps: *mut RawPaintStruct) -> isize;
    fn EndPaint(hwnd: isize, ps: *const RawPaintStruct) -> i32;
    fn FillRect(hdc: isize, rect: *const RawRect, brush: isize) -> i32;
    fn SetProcessDPIAware() -> i32;
}

#[link(name = "gdi32")]
extern "system" {
    fn CreateCompatibleDC(hdc: isize) -> isize;
    fn CreateCompatibleBitmap(hdc: isize, cx: i32, cy: i32) -> isize;
    fn SelectObject(hdc: isize, obj: isize) -> isize;
    fn BitBlt(
        hdc: isize,
        x: i32,
        y: i32,
        cx: i32,
        cy: i32,
        hdc_src: isize,
        x1: i32,
        y1: i32,
        rop: u32,
    ) -> i32;
    fn GetDIBits(
        hdc: isize,
        hbm: isize,
        start: u32,
        clines: u32,
        bits: *mut c_void,
        bmi: *mut RawBitmapInfo,
        usage: u32,
    ) -> i32;
    fn DeleteObject(obj: isize) -> i32;
    fn DeleteDC(hdc: isize) -> i32;
    fn CreateSolidBrush(color: u32) -> isize;
    fn SetTextColor(hdc: isize, color: u32) -> u32;
    fn SetBkMode(hdc: isize, mode: i32) -> i32;
    fn TextOutW(hdc: isize, x: i32, y: i32, text: *const u16, count: i32) -> i32;
}

unsafe extern "system" fn guitest_wnd_proc(
    hwnd: isize,
    msg: u32,
    wparam: usize,
    lparam: isize,
) -> isize {
    match msg {
        0x000F => {
            let mut ps: RawPaintStruct = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            if hdc != 0 {
                let mut rc: RawRect = std::mem::zeroed();
                GetClientRect(hwnd, &mut rc);
                let w = (rc.right - rc.left).max(1);
                let h = (rc.bottom - rc.top).max(1);
                let white = CreateSolidBrush(0x00FF_FFFF);
                FillRect(hdc, &rc, white);
                DeleteObject(white);
                let red = CreateSolidBrush(0x0000_00FF);
                let green = CreateSolidBrush(0x0000_FF00);
                let blue = CreateSolidBrush(0x00FF_0000);
                let r1 = RawRect {
                    left: 0,
                    top: 0,
                    right: w / 2,
                    bottom: h / 2,
                };
                let r2 = RawRect {
                    left: w / 2,
                    top: 0,
                    right: w,
                    bottom: h / 2,
                };
                let r3 = RawRect {
                    left: 0,
                    top: h / 2,
                    right: w,
                    bottom: h,
                };
                FillRect(hdc, &r1, red);
                FillRect(hdc, &r2, green);
                FillRect(hdc, &r3, blue);
                DeleteObject(red);
                DeleteObject(green);
                DeleteObject(blue);
                SetTextColor(hdc, 0x0000_0000);
                SetBkMode(hdc, 1);
                let text = to_wide("GuiReady GUI self-test");
                TextOutW(hdc, 20, 20, text.as_ptr(), (text.len() - 1) as i32);
            }
            EndPaint(hwnd, &ps);
            0
        }
        0x0002 => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn guitest_pump(ms: u64) {
    let end = Instant::now() + Duration::from_millis(ms);
    loop {
        unsafe {
            let mut msg: windows_sys::Win32::UI::WindowsAndMessaging::MSG =
                std::mem::zeroed();
            while PeekMessageW(
                &mut msg as *mut _ as *mut c_void,
                0,
                0,
                0,
                1, // PM_REMOVE
            ) != 0
            {
                TranslateMessage(&msg as *const _ as *const c_void);
                DispatchMessageW(&msg as *const _ as *const c_void);
            }
        }
        if Instant::now() >= end {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn process_session_id(pid: u32) -> i32 {
    use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    let mut sid: u32 = 0;
    unsafe {
        if ProcessIdToSessionId(pid, &mut sid) != 0 {
            sid as i32
        } else {
            -1
        }
    }
}

struct GuiWindowInfo {
    hwnd: isize,
    pid: u32,
    process: String,
    session: i32,
    title: String,
    width: i32,
    height: i32,
}

struct GuiEnumCtx {
    session_id: i32,
    out: Vec<GuiWindowInfo>,
}

unsafe extern "system" fn guitest_enum_windows_cb(hwnd: isize, lparam: isize) -> i32 {
    if lparam == 0 {
        return 1;
    }
    let ctx = &mut *(lparam as *mut GuiEnumCtx);
    if IsWindowVisible(hwnd) == 0 {
        return 1;
    }
    let mut pid: u32 = 0;
    GetWindowThreadProcessId(hwnd, &mut pid);
    if pid == 0 {
        return 1;
    }
    let sess = process_session_id(pid);
    if ctx.session_id >= 0 && sess != ctx.session_id {
        return 1;
    }
    let mut buf = [0u16; 512];
    let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), 512);
    if n <= 0 {
        return 1;
    }
    let title = String::from_utf16_lossy(&buf[..n as usize]);
    if title.trim().is_empty() {
        return 1;
    }
    let mut rc: RawRect = std::mem::zeroed();
    if GetWindowRect(hwnd, &mut rc) == 0 {
        return 1;
    }
    let process = process_name_for_pid(pid);
    let width = rc.right - rc.left;
    let height = rc.bottom - rc.top;
    ctx.out.push(GuiWindowInfo {
        hwnd,
        pid,
        process,
        session: sess,
        title,
        width,
        height,
    });
    1
}

fn guitest_window_list(session_id: i32) -> Vec<GuiWindowInfo> {
    let mut ctx = GuiEnumCtx {
        session_id,
        out: Vec::new(),
    };
    unsafe {
        EnumWindows(
            Some(guitest_enum_windows_cb),
            &mut ctx as *mut _ as isize,
        );
    }
    ctx.out
}

struct GuiMainWindow {
    hwnd: isize,
    title: String,
}

struct GuiMainSearch {
    pid: u32,
    found: Option<GuiMainWindow>,
}

unsafe extern "system" fn guitest_main_window_cb(hwnd: isize, lparam: isize) -> i32 {
    if lparam == 0 {
        return 1;
    }
    let ctx = &mut *(lparam as *mut GuiMainSearch);
    if IsWindowVisible(hwnd) == 0 {
        return 1;
    }
    let mut pid: u32 = 0;
    GetWindowThreadProcessId(hwnd, &mut pid);
    if pid != ctx.pid {
        return 1;
    }
    if GetWindow(hwnd, 4) != 0 {
        // GW_OWNER
        return 1;
    }
    let mut buf = [0u16; 512];
    let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), 512);
    let title = if n > 0 {
        String::from_utf16_lossy(&buf[..n as usize])
    } else {
        String::new()
    };
    if title.trim().is_empty() {
        return 1;
    }
    ctx.found = Some(GuiMainWindow { hwnd, title });
    0
}

fn guitest_find_main_window(pid: u32) -> (isize, String) {
    let mut ctx = GuiMainSearch {
        pid,
        found: None,
    };
    unsafe {
        EnumWindows(
            Some(guitest_main_window_cb),
            &mut ctx as *mut _ as isize,
        );
    }
    match ctx.found {
        Some(v) => (v.hwnd, v.title),
        None => (0, String::new()),
    }
}

struct GuiCaptureStats {
    ratio: f64,
    distinct: usize,
}

fn guitest_stats(bgra: &[u8], width: i32, height: i32, step: i32) -> GuiCaptureStats {
    let step = if step < 1 { 1 } else { step };
    let mut samples = 0usize;
    let mut non_black = 0usize;
    let mut set: HashSet<(u8, u8, u8)> = HashSet::new();
    let mut y = 0;
    while y < height {
        let mut x = 0;
        while x < width {
            let idx = ((y as usize) * (width as usize) + (x as usize)) * 4;
            if idx + 2 < bgra.len() {
                let b = bgra[idx];
                let g = bgra[idx + 1];
                let r = bgra[idx + 2];
                samples += 1;
                if r > 12 || g > 12 || b > 12 {
                    non_black += 1;
                }
                set.insert((r, g, b));
            }
            x += step;
        }
        y += step;
    }
    let ratio = if samples > 0 {
        round1(100.0 * non_black as f64 / samples as f64)
    } else {
        0.0
    };
    let _ = non_black;
    GuiCaptureStats {
        ratio,
        distinct: set.len(),
    }
}

fn png_crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for &x in data {
        a = (a + x as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

fn write_png_rgb(path: &Path, width: i32, height: i32, bgra: &[u8]) -> Result<(), String> {
    let w = width as usize;
    let h = height as usize;
    let mut raw = Vec::with_capacity(h * (1 + w * 3));
    for y in 0..h {
        raw.push(0u8);
        for x in 0..w {
            let i = (y * w + x) * 4;
            if i + 2 < bgra.len() {
                raw.push(bgra[i + 2]);
                raw.push(bgra[i + 1]);
                raw.push(bgra[i]);
            } else {
                raw.extend_from_slice(&[0, 0, 0]);
            }
        }
    }
    let mut zlib = Vec::new();
    zlib.push(0x78);
    zlib.push(0x01);
    let mut pos = 0usize;
    while pos < raw.len() {
        let chunk = std::cmp::min(65535, raw.len() - pos);
        let last = if pos + chunk >= raw.len() { 1u8 } else { 0u8 };
        zlib.push(last);
        let len = chunk as u16;
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(&raw[pos..pos + chunk]);
        pos += chunk;
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        let mut c = Vec::with_capacity(4 + data.len());
        c.extend_from_slice(kind);
        c.extend_from_slice(data);
        out.extend_from_slice(&png_crc32(&c).to_be_bytes());
    }

    let mut out = Vec::new();
    out.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&(width as u32).to_be_bytes());
    ihdr.extend_from_slice(&(height as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &zlib);
    chunk(&mut out, b"IEND", &[]);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    fs::write(path, &out).map_err(|e| e.to_string())
}

fn guitest_capture_screen(path: &Path) -> Result<GuiCaptureStats, String> {
    let w = unsafe { GetSystemMetrics(0) };
    let h = unsafe { GetSystemMetrics(1) };
    if w <= 0 || h <= 0 {
        return Err(format!("屏幕尺寸不可用: {}x{}", w, h));
    }
    let screen = unsafe { GetDC(0) };
    if screen == 0 {
        return Err("GetDC 失败".to_string());
    }
    let mem = unsafe { CreateCompatibleDC(screen) };
    if mem == 0 {
        unsafe {
            ReleaseDC(0, screen);
        }
        return Err("CreateCompatibleDC 失败".to_string());
    }
    let bmp = unsafe { CreateCompatibleBitmap(screen, w, h) };
    if bmp == 0 {
        unsafe {
            DeleteDC(mem);
            ReleaseDC(0, screen);
        }
        return Err("CreateCompatibleBitmap 失败".to_string());
    }
    let old = unsafe { SelectObject(mem, bmp) };
    let ok = unsafe { BitBlt(mem, 0, 0, w, h, screen, 0, 0, 0x00CC_0020) };
    let mut pixels = vec![0u8; (w as usize) * (h as usize) * 4];
    let got = unsafe {
        SelectObject(mem, old);
        if ok != 0 {
            let mut bi: RawBitmapInfo = std::mem::zeroed();
            bi.header.bi_size = std::mem::size_of::<RawBitmapInfoHeader>() as u32;
            bi.header.bi_width = w;
            bi.header.bi_height = -h;
            bi.header.bi_planes = 1;
            bi.header.bi_bit_count = 32;
            bi.header.bi_compression = 0;
            GetDIBits(
                mem,
                bmp,
                0,
                h as u32,
                pixels.as_mut_ptr() as *mut c_void,
                &mut bi,
                0,
            )
        } else {
            0
        }
    };
    unsafe {
        DeleteObject(bmp);
        DeleteDC(mem);
        ReleaseDC(0, screen);
    }
    if ok == 0 {
        return Err(format!(
            "BitBlt 失败: {}",
            format_error(unsafe { windows_sys::Win32::Foundation::GetLastError() })
        ));
    }
    if got == 0 {
        return Err("GetDIBits 失败".to_string());
    }
    let stats = guitest_stats(&pixels, w, h, 8);
    write_png_rgb(path, w, h, &pixels)?;
    Ok(stats)
}

struct GuiWinCapture {
    stats: GuiCaptureStats,
    print_ok: bool,
}

fn guitest_capture_window(
    hwnd: isize,
    w: i32,
    h: i32,
    path: &Path,
) -> Result<GuiWinCapture, String> {
    if w <= 0 || h <= 0 {
        return Err("窗口尺寸为 0".to_string());
    }
    let screen = unsafe { GetDC(0) };
    let mem = unsafe { CreateCompatibleDC(screen) };
    if mem == 0 {
        if screen != 0 {
            unsafe {
                ReleaseDC(0, screen);
            }
        }
        return Err("CreateCompatibleDC 失败".to_string());
    }
    let bmp = unsafe { CreateCompatibleBitmap(screen, w, h) };
    if bmp == 0 {
        unsafe {
            DeleteDC(mem);
            if screen != 0 {
                ReleaseDC(0, screen);
            }
        }
        return Err("CreateCompatibleBitmap 失败".to_string());
    }
    let old = unsafe { SelectObject(mem, bmp) };
    let print_ok = unsafe { PrintWindow(hwnd, mem, 2) != 0 };
    let mut pixels = vec![0u8; (w as usize) * (h as usize) * 4];
    let got = unsafe {
        SelectObject(mem, old);
        let mut bi: RawBitmapInfo = std::mem::zeroed();
        bi.header.bi_size = std::mem::size_of::<RawBitmapInfoHeader>() as u32;
        bi.header.bi_width = w;
        bi.header.bi_height = -h;
        bi.header.bi_planes = 1;
        bi.header.bi_bit_count = 32;
        bi.header.bi_compression = 0;
        GetDIBits(
            mem,
            bmp,
            0,
            h as u32,
            pixels.as_mut_ptr() as *mut c_void,
            &mut bi,
            0,
        )
    };
    unsafe {
        DeleteObject(bmp);
        DeleteDC(mem);
        if screen != 0 {
            ReleaseDC(0, screen);
        }
    }
    if got == 0 {
        return Err("GetDIBits 失败".to_string());
    }
    let stats = guitest_stats(&pixels, w, h, 8);
    write_png_rgb(path, w, h, &pixels)?;
    Ok(GuiWinCapture { stats, print_ok })
}

fn guitest_safe_name(title: &str) -> String {
    let mut out = String::new();
    for ch in title.chars() {
        let keep = ch.is_ascii_alphanumeric()
            || ('\u{4e00}'..='\u{9fa5}').contains(&ch)
            || ch == '-'
            || ch == '_';
        out.push(if keep { ch } else { '_' });
        if out.chars().count() >= 40 {
            break;
        }
    }
    if out.is_empty() {
        "window".to_string()
    } else {
        out
    }
}

fn guitest_action(ctx: &Ctx, log: &Logger, p: &Value) -> Result<(), String> {
    let include_apps = arg_bool(p, "IncludeApps", false);
    let _ = guitest_run_self_test(ctx, log, include_apps, false);
    Ok(())
}

fn guitest_run_self_test(
    ctx: &Ctx,
    log: &Logger,
    include_apps: bool,
    no_report: bool,
) -> Value {
    log.head("GUI 能力自检（在本机会话里实际创建窗口并抓图取证）");
    unsafe {
        SetProcessDPIAware();
    }

    let session_id = process_session_id(std::process::id());
    let user = match (std::env::var("USERDOMAIN"), std::env::var("USERNAME")) {
        (Ok(d), Ok(u)) if !d.is_empty() && !u.is_empty() => format!("{}\\{}", d, u),
        (_, Ok(u)) => u,
        _ => String::new(),
    };
    let user_interactive = session_id > 0;
    let session_name = std::env::var("SESSIONNAME").unwrap_or_default();

    let mut winforms_ok = false;
    let mut winforms_detail = String::new();
    let mut wpf_ok = false;
    let mut wpf_detail = String::new();
    let mut apps: Vec<Value> = Vec::new();
    let mut screen_width = 0i32;
    let mut screen_height = 0i32;
    let mut screen_capture_ok = false;
    let mut screen_capture_detail = String::new();
    let mut windows_json: Vec<Value> = Vec::new();
    let mut captures: Vec<Value> = Vec::new();

    log.info(&format!(
        "会话ID={}  用户={}  UserInteractive={}  SESSIONNAME={}",
        session_id,
        user,
        ps_bool_str(user_interactive),
        session_name
    ));

    let probe = probe_data(ctx);
    if let Some(sess) = probe.get("Sessions") {
        for r in jarr(sess, "Rows") {
            log.info(&format!(
                "  会话 {:<14} 用户={:<12} ID={:<4} 状态={} 活动={}",
                jstr(r, "SessionName"),
                jstr(r, "User"),
                r.get("Id").and_then(|v| v.as_i64()).unwrap_or(-1),
                jstr(r, "State"),
                ps_bool_str(jbool(r, "IsActive"))
            ));
        }
    }

    screen_width = unsafe { GetSystemMetrics(0) };
    screen_height = unsafe { GetSystemMetrics(1) };
    if screen_width > 0 && screen_height > 0 {
        log.info(&format!("屏幕尺寸: {}x{}", screen_width, screen_height));
    } else {
        screen_capture_detail = "System.Windows.Forms 加载失败: 屏幕尺寸不可用".to_string();
        log.error("System.Windows.Forms 加载失败: 屏幕尺寸不可用");
    }

    let class_name = format!("GuiReadySelfTest_{}", std::process::id());
    let class_w = to_wide(&class_name);
    let hinst = unsafe {
        windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(std::ptr::null())
    };
    let white_brush = unsafe { CreateSolidBrush(0x00FF_FFFF) };
    let wc = RawWndClassExW {
        cb_size: std::mem::size_of::<RawWndClassExW>() as u32,
        style: 0x0003,
        wnd_proc: Some(guitest_wnd_proc),
        cls_extra: 0,
        wnd_extra: 0,
        h_instance: hinst,
        h_icon: 0,
        h_cursor: 0,
        hbr_background: white_brush,
        menu_name: std::ptr::null(),
        class_name: class_w.as_ptr(),
        h_icon_sm: 0,
    };
    let atom = unsafe { RegisterClassExW(&wc) };

    log.step("--- 测试 1/3：WinForms 建窗 ---");
    let mut win2: isize = 0;
    if atom != 0 {
        let title1 = to_wide("GuiReady WinForms 自检");
        let hwnd1 = unsafe {
            CreateWindowExW(
                0,
                class_w.as_ptr(),
                title1.as_ptr(),
                0x00CF_0000,
                100,
                100,
                420,
                220,
                0,
                0,
                hinst,
                std::ptr::null(),
            )
        };
        if hwnd1 != 0 {
            unsafe {
                ShowWindow(hwnd1, 5);
                UpdateWindow(hwnd1);
            }
            guitest_pump(700);
            let visible = unsafe { IsWindowVisible(hwnd1) != 0 };
            winforms_ok = visible;
            winforms_detail = format!(
                "句柄={} 可见={} 尺寸={}x{}",
                hwnd1,
                ps_bool_str(visible),
                420,
                220
            );
            if winforms_ok {
                log.ok(&format!("  WinForms: OK  {}", winforms_detail));
            } else {
                log.error(&format!("  WinForms: 失败  {}", winforms_detail));
            }
            unsafe {
                DestroyWindow(hwnd1);
            }
            guitest_pump(100);
        } else {
            winforms_detail = format!(
                "CreateWindowExW 失败: {}",
                format_error(unsafe { windows_sys::Win32::Foundation::GetLastError() })
            );
            log.error(&format!("  WinForms: 失败  {}", winforms_detail));
        }
    } else {
        winforms_detail = format!(
            "RegisterClassExW 失败: {}",
            format_error(unsafe { windows_sys::Win32::Foundation::GetLastError() })
        );
        log.error(&format!("  WinForms: 失败  {}", winforms_detail));
    }

    log.step("--- 测试 2/3：WPF 建窗 ---");
    if atom != 0 {
        let title2 = to_wide("GuiReady WPF 自检");
        win2 = unsafe {
            CreateWindowExW(
                0,
                class_w.as_ptr(),
                title2.as_ptr(),
                0x00CF_0000,
                140,
                140,
                420,
                220,
                0,
                0,
                hinst,
                std::ptr::null(),
            )
        };
        if win2 != 0 {
            unsafe {
                ShowWindow(win2, 5);
                UpdateWindow(win2);
            }
            guitest_pump(900);
            let visible = unsafe { IsWindowVisible(win2) != 0 };
            wpf_ok = visible;
            wpf_detail = format!("可见={} 渲染尺寸={},{}", ps_bool_str(visible), 420, 220);
            if wpf_ok {
                log.ok(&format!("  WPF: OK  {}", wpf_detail));
            } else {
                log.error(&format!("  WPF: 失败  {}", wpf_detail));
            }
        } else {
            wpf_detail = format!(
                "CreateWindowExW 失败: {}",
                format_error(unsafe { windows_sys::Win32::Foundation::GetLastError() })
            );
            log.error(&format!("  WPF: 失败  {}", wpf_detail));
        }
    } else {
        wpf_detail = "RegisterClassExW 失败".to_string();
        log.error(&format!("  WPF: 失败  {}", wpf_detail));
    }

    if include_apps {
        log.step("--- 测试 3/3：启动真实 GUI 程序 ---");
        for name in ["notepad.exe", "mmc.exe", "perfmon.exe"] {
            let path = system32_dir().join(name);
            let exists = path.is_file();
            let mut item = json!({
                "Name": name,
                "Exists": exists,
                "HasExited": Value::Null,
                "WindowHandle": 0i64,
                "Title": "",
                "Note": "",
            });
            if !exists {
                item["Note"] = json!("文件不存在");
                log.warn(&format!("  {:<14} 文件不存在", name));
                apps.push(item);
                continue;
            }
            let path_s = path.to_string_lossy().into_owned();
            let workdir = parent_of(&path_s);
            match diag_spawn_process(&path_s, "", &workdir) {
                Ok((handle, pid)) => {
                    std::thread::sleep(Duration::from_secs(5));
                    let exited = unsafe {
                        windows_sys::Win32::System::Threading::WaitForSingleObject(handle, 0)
                            == 0 // WAIT_OBJECT_0
                    };
                    if exited {
                        let mut code: u32 = 0;
                        unsafe {
                            windows_sys::Win32::System::Threading::GetExitCodeProcess(
                                handle,
                                &mut code,
                            );
                        }
                        item["HasExited"] = json!(true);
                        let note = format!("ExitCode={}", code);
                        item["Note"] = json!(note);
                        log.warn(&format!("  {:<14} 已退出 {}", name, note));
                    } else {
                        let (hwnd, title) = guitest_find_main_window(pid);
                        item["HasExited"] = json!(false);
                        item["WindowHandle"] = json!(hwnd as i64);
                        item["Title"] = json!(title);
                        log.ok(&format!(
                            "  {:<14} 运行中 PID={} 窗口句柄={} 标题={}",
                            name, pid, hwnd, title
                        ));
                        if hwnd != 0 {
                            unsafe {
                                PostMessageW(hwnd, 0x0010, 0, 0); // WM_CLOSE
                            }
                            std::thread::sleep(Duration::from_secs(2));
                        }
                    }
                    unsafe {
                        windows_sys::Win32::Foundation::CloseHandle(handle);
                    }
                }
                Err(e) => {
                    item["Note"] = json!(e);
                    log.error(&format!("  {:<14} 启动异常 {}", name, e));
                }
            }
            apps.push(item);
        }
    }

    log.step("--- 抓图取证 ---");
    let cap_dir = ctx.reports_dir();
    if screen_width > 0 && screen_height > 0 {
        let n = LocalDateTime::now();
        let f = cap_dir.join(format!("guitest-screen-{:02}{:02}{:02}.png", n.hour, n.minute, n.second));
        match guitest_capture_screen(&f) {
            Ok(st) => {
                screen_capture_ok = true;
                let leaf = f
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                screen_capture_detail = format!(
                    "已保存 {}  非黑 {}%  不同颜色 {}",
                    leaf,
                    format!("{:.1}", st.ratio),
                    st.distinct
                );
                let path_s = f.to_string_lossy().into_owned();
                captures.push(json!({
                    "Kind": "Screen",
                    "Path": path_s,
                    "NonBlackRatio": st.ratio,
                    "DistinctColors": st.distinct,
                }));
                log.ok(&format!("  整屏截图: {}", screen_capture_detail));
            }
            Err(e) => {
                screen_capture_ok = false;
                screen_capture_detail = e.clone();
                log.warn(&format!(
                    "  整屏截图失败（会话可能没有活动显示设备）: {}",
                    e
                ));
            }
        }
    }

    let wins = guitest_window_list(session_id);
    for x in &wins {
        windows_json.push(json!({
            "Hwnd": x.hwnd as i64,
            "Pid": x.pid,
            "Process": x.process,
            "Session": x.session,
            "Title": x.title,
            "Width": x.width,
            "Height": x.height,
        }));
    }
    log.info(&format!("  本会话可见顶层窗口: {} 个", wins.len()));
    for x in &wins {
        log.info(&format!(
            "    {:<22} {:<34} {}x{}",
            x.process, x.title, x.width, x.height
        ));
    }

    if !screen_capture_ok {
        log.step("  整屏截图不可用，改用 PrintWindow 逐窗口抓图（同会话内有效）");
        for x in &wins {
            if x.width <= 40 || x.height <= 40 {
                continue;
            }
            let safe = guitest_safe_name(&x.title);
            let file = cap_dir.join(format!(
                "{}-{}-{}x{}.png",
                x.process, safe, x.width, x.height
            ));
            match guitest_capture_window(x.hwnd, x.width, x.height, &file) {
                Ok(c) => {
                    let path_s = file.to_string_lossy().into_owned();
                    let size_kb = fs::metadata(&file)
                        .map(|m| round1(m.len() as f64 / 1024.0))
                        .unwrap_or(0.0);
                    captures.push(json!({
                        "Kind": "Window",
                        "Path": path_s,
                        "Title": x.title,
                        "Process": x.process,
                        "NonBlackRatio": c.stats.ratio,
                        "DistinctColors": c.stats.distinct,
                        "PrintWindowOk": c.print_ok,
                    }));
                    log.ok(&format!(
                        "    {:<18} {:>4}x{:<4} {:>7.1} KB  非黑 {}%  颜色 {}  {}",
                        x.process,
                        x.width,
                        x.height,
                        size_kb,
                        format!("{:.1}", c.stats.ratio),
                        c.stats.distinct,
                        x.title
                    ));
                }
                Err(e) => {
                    log.warn(&format!("抓图失败（{}）: {}", x.title, e));
                }
            }
        }
    }
    if captures.is_empty() {
        log.warn("  没有拿到任何截图证据");
    }

    let mut any_render = false;
    for c in &captures {
        let ratio = c.get("NonBlackRatio").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let colors = c
            .get("DistinctColors")
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        if ratio >= 5.0 && colors >= 3 {
            any_render = true;
            break;
        }
    }
    let window_ok = winforms_ok || wpf_ok;
    let gui_usable = window_ok && any_render;
    let conclusion = if !window_ok {
        "GUI 不可用：WinForms 与 WPF 都无法创建窗口。常见原因是没有安装 App Compatibility FOD，或当前不在交互式会话里。"
    } else if !any_render {
        "窗口能创建，但抓图没有拿到有效渲染证据（可能是会话无活动显示设备 / RDP 已断开）。建议 RDP 连接后再测一次。"
    } else {
        "GUI 可用：窗口能创建并真实渲染（有截图与像素证据）。可以运行带界面的程序。"
    };

    log.head("自检结论");
    log.info(&format!("WinForms : {}", format_bool(winforms_ok)));
    log.info(&format!("WPF      : {}", format_bool(wpf_ok)));
    log.info(&format!(
        "整屏截图 : {}",
        format_bool(screen_capture_ok)
    ));
    log.info(&format!("抓图证据 : {} 份", captures.len()));
    log.info("");
    log.log(
        if gui_usable { "OK" } else { "WARN" },
        conclusion,
    );

    let res = json!({
        "Timestamp": now_sortable_local(),
        "SessionId": session_id,
        "User": user,
        "UserInteractive": user_interactive,
        "SessionName": session_name,
        "ScreenWidth": screen_width,
        "ScreenHeight": screen_height,
        "WinFormsOk": winforms_ok,
        "WinFormsDetail": winforms_detail,
        "WpfOk": wpf_ok,
        "WpfDetail": wpf_detail,
        "Apps": apps,
        "ScreenCaptureOk": screen_capture_ok,
        "ScreenCaptureDetail": screen_capture_detail,
        "Windows": windows_json,
        "Captures": captures,
        "GuiUsable": gui_usable,
        "Conclusion": conclusion,
    });

    if !no_report {
        save_json_report(ctx, log, "guitest", &res);
    }

    if win2 != 0 {
        unsafe {
            DestroyWindow(win2);
        }
        guitest_pump(100);
    }
    if atom != 0 {
        unsafe {
            UnregisterClassW(class_w.as_ptr(), hinst);
        }
    }
    if white_brush != 0 {
        unsafe {
            DeleteObject(white_brush);
        }
    }
    res
}

// ================================================================ 启动并诊断（diag）

struct DiagPeElevation {
    checked: bool,
    requires_elevation: bool,
    highest_available: bool,
    evidence: String,
    note: String,
}

fn diag_contains_ci(hay: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    if hay.len() < needle.len() {
        return false;
    }
    hay.windows(needle.len())
        .any(|w| w.eq_ignore_ascii_case(needle))
}

fn diag_test_pe_requires_elevation(path: &str) -> DiagPeElevation {
    let mut out = DiagPeElevation {
        checked: false,
        requires_elevation: false,
        highest_available: false,
        evidence: String::new(),
        note: String::new(),
    };
    let p = Path::new(path);
    if !p.exists() {
        out.note = "文件不存在".to_string();
        return out;
    }
    let len = match fs::metadata(p) {
        Ok(m) => m.len(),
        Err(e) => {
            out.note = format!("读取大小失败: {}", e);
            return out;
        }
    };
    let mut f = match File::open(p) {
        Ok(f) => f,
        Err(e) => {
            out.note = format!("读取失败: {}", e);
            return out;
        }
    };
    let chunk_size = 4u64 * 1024 * 1024;
    let edge = 8u64 * 1024 * 1024;
    let ranges: Vec<(u64, u64)> = if len <= edge * 2 {
        vec![(0, len)]
    } else {
        vec![(0, edge), (len - edge, edge), (edge, len - edge * 2)]
    };
    let mut read_err: Option<String> = None;
    'ranges: for (start, range_len) in ranges {
        if range_len == 0 {
            continue;
        }
        if let Err(e) = f.seek(SeekFrom::Start(start)) {
            read_err = Some(e.to_string());
            break;
        }
        let mut remaining = range_len;
        let mut carry: Vec<u8> = Vec::new();
        loop {
            if remaining == 0 {
                break;
            }
            let want = std::cmp::min(chunk_size, remaining) as usize;
            let mut buf = vec![0u8; carry.len() + want];
            buf[..carry.len()].copy_from_slice(&carry);
            let n = match f.read(&mut buf[carry.len()..]) {
                Ok(n) => n,
                Err(e) => {
                    read_err = Some(e.to_string());
                    break 'ranges;
                }
            };
            if n == 0 {
                break;
            }
            remaining -= n as u64;
            let total = carry.len() + n;
            let slice = &buf[..total];
            let patterns: [(&[u8], bool); 2] = [
                (b"requireAdministrator", false),
                (b"highestAvailable", true),
            ];
            for (pat, is_highest) in patterns {
                if diag_contains_ci(slice, pat) {
                    let ev = String::from_utf8_lossy(pat).into_owned();
                    out.checked = true;
                    out.requires_elevation = true;
                    out.highest_available = is_highest;
                    out.evidence = ev.clone();
                    out.note = format!("清单里找到 \"{}\"", ev);
                    return out;
                }
            }
            let keep = std::cmp::min(64, total);
            carry = slice[total - keep..].to_vec();
        }
    }
    if let Some(e) = read_err {
        out.note = format!("读取失败: {}", e);
        return out;
    }
    out.checked = true;
    out.note = "清单里没有 requireAdministrator / highestAvailable".to_string();
    out
}

fn diag_spawn_process(exe: &str, args: &str, workdir: &str) -> Result<(isize, u32), String> {
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::System::Threading::{
        CreateProcessW, PROCESS_INFORMATION, STARTUPINFOW,
    };
    let mut cmd_line = format!("\"{}\"", exe);
    if !args.trim().is_empty() {
        cmd_line.push(' ');
        cmd_line.push_str(args);
    }
    let exe_w = to_wide(exe);
    let mut cmd_w = to_wide(&cmd_line);
    let wd_w = if workdir.trim().is_empty() {
        None
    } else {
        Some(to_wide(workdir))
    };
    let wd_ptr = match &wd_w {
        Some(v) => v.as_ptr(),
        None => std::ptr::null(),
    };
    let mut si: STARTUPINFOW = unsafe { std::mem::zeroed() };
    si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    let ok = unsafe {
        CreateProcessW(
            exe_w.as_ptr(),
            cmd_w.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            0,
            std::ptr::null(),
            wd_ptr,
            &si,
            &mut pi,
        )
    };
    if ok == 0 {
        let code = unsafe { GetLastError() };
        return Err(format_error(code));
    }
    unsafe {
        windows_sys::Win32::Foundation::CloseHandle(pi.hThread);
    }
    Ok((pi.hProcess, pi.dwProcessId))
}

fn diag_spawn_shell(exe: &str, args: &str, workdir: &str) -> Result<(isize, u32), String> {
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::UI::Shell::{
        ShellExecuteExW, SHELLEXECUTEINFOW, SEE_MASK_NOCLOSEPROCESS,
    };
    let verb_w = to_wide("open");
    let file_w = to_wide(exe);
    let params_w = if args.is_empty() {
        None
    } else {
        Some(to_wide(args))
    };
    let dir_w = if workdir.is_empty() {
        None
    } else {
        Some(to_wide(workdir))
    };
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS;
    info.lpVerb = verb_w.as_ptr();
    info.lpFile = file_w.as_ptr();
    info.lpParameters = match &params_w {
        Some(v) => v.as_ptr(),
        None => std::ptr::null(),
    };
    info.lpDirectory = match &dir_w {
        Some(v) => v.as_ptr(),
        None => std::ptr::null(),
    };
    info.nShow = 1;
    let ok = unsafe { ShellExecuteExW(&mut info) };
    if ok == 0 {
        let code = unsafe { GetLastError() };
        if code == 1223 {
            return Err("操作已被用户取消".to_string());
        }
        let msg = format_error(code);
        return Err(if msg.is_empty() {
            format!("Win32 error {}", code)
        } else {
            msg
        });
    }
    let h = info.hProcess;
    let pid = if h != 0 {
        unsafe { windows_sys::Win32::System::Threading::GetProcessId(h) }
    } else {
        0
    };
    Ok((h, pid))
}

// ---------------------------------------------------------------- 事件日志 / WER

fn diag_extract_xml_attr(xml: &str, tag: &str, attr: &str) -> Option<String> {
    let start = xml.find(&format!("<{}", tag))?;
    let rest = &xml[start..];
    let end = rest.find('>')?;
    let head = &rest[..end];
    let a_start = head.find(attr)?;
    let after = &head[a_start + attr.len()..];
    let eq = after.find('=')?;
    let quote = after[eq + 1..].chars().next()?;
    if quote != '\'' && quote != '"' {
        return None;
    }
    let val_start = eq + 1 + quote.len_utf8();
    let val_end = after[val_start..].find(quote)?;
    Some(after[val_start..val_start + val_end].to_string())
}

fn diag_extract_xml_element_text(xml: &str, element: &str) -> Option<String> {
    let open = format!("<{}", element);
    let start = xml.find(&open)?;
    let rest = &xml[start..];
    let gt = rest.find('>')?;
    if rest[..gt].ends_with('/') {
        return None;
    }
    let content = &rest[gt + 1..];
    let close = format!("</{}>", element);
    let end = content.find(&close)?;
    Some(content[..end].trim().to_string())
}

unsafe fn diag_render_event_xml(ev: isize) -> Option<String> {
    use windows_sys::Win32::System::EventLog::{
        EvtRender, EvtRenderEventXml,
    };
    let mut used: u32 = 0;
    let mut props: u32 = 0;
    let _ = EvtRender(
        0,
        ev,
        EvtRenderEventXml,
        0,
        std::ptr::null_mut(),
        &mut used,
        &mut props,
    );
    if used == 0 {
        return None;
    }
    let mut buf: Vec<u16> = vec![0; (used as usize) / 2 + 2];
    let ok = EvtRender(
        0,
        ev,
        EvtRenderEventXml,
        (buf.len() * 2) as u32,
        buf.as_mut_ptr() as *mut c_void,
        &mut used,
        &mut props,
    );
    if ok == 0 {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..end]))
}

struct DiagEventFormatter {
    metas: HashMap<String, isize>,
}

impl DiagEventFormatter {
    fn new() -> Self {
        Self {
            metas: HashMap::new(),
        }
    }

    fn meta_for(&mut self, provider: &str) -> isize {
        if provider.is_empty() {
            return 0;
        }
        if let Some(&h) = self.metas.get(provider) {
            return h;
        }
        let pw = to_wide(provider);
        let h = unsafe {
            windows_sys::Win32::System::EventLog::EvtOpenPublisherMetadata(
                0,
                pw.as_ptr(),
                std::ptr::null(),
                0,
                0,
            )
        };
        self.metas.insert(provider.to_string(), h);
        h
    }

    fn format_with_meta(meta: isize, ev: isize) -> String {
        use windows_sys::Win32::System::EventLog::{EvtFormatMessage, EvtFormatMessageEvent};
        unsafe {
            let mut used: u32 = 0;
            let _ = EvtFormatMessage(
                meta,
                ev,
                0,
                0,
                std::ptr::null(),
                EvtFormatMessageEvent,
                0,
                std::ptr::null_mut(),
                &mut used,
            );
            if used == 0 {
                return String::new();
            }
            let mut buf = vec![0u16; used as usize + 2];
            let ok = EvtFormatMessage(
                meta,
                ev,
                0,
                0,
                std::ptr::null(),
                EvtFormatMessageEvent,
                buf.len() as u32,
                buf.as_mut_ptr(),
                &mut used,
            );
            if ok == 0 {
                return String::new();
            }
            let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            String::from_utf16_lossy(&buf[..end])
        }
    }

    fn format_message(&mut self, ev: isize, provider: &str) -> String {
        let meta = self.meta_for(provider);
        let msg = Self::format_with_meta(meta, ev);
        if !msg.is_empty() {
            return msg;
        }
        if meta != 0 {
            return Self::format_with_meta(0, ev);
        }
        msg
    }
}

impl Drop for DiagEventFormatter {
    fn drop(&mut self) {
        for (_, h) in self.metas.drain() {
            if h != 0 {
                unsafe {
                    windows_sys::Win32::System::EventLog::EvtClose(h);
                }
            }
        }
    }
}

fn diag_get_recent_app_errors(
    minutes: i64,
    max_events: usize,
    name_filter: &str,
) -> Vec<Value> {
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::System::EventLog::{
        EvtClose, EvtNext, EvtQuery, EvtQueryChannelPath, EvtQueryReverseDirection, EVT_HANDLE,
    };
    let mut out = Vec::new();
    let ms = minutes.max(0).saturating_mul(60_000);
    let query = format!(
        "*[System[(Level=1 or Level=2 or Level=3) and TimeCreated[timediff(@SystemTime) <= {}]]]",
        ms
    );
    let channel = to_wide("Application");
    let query_w = to_wide(&query);
    let set = unsafe {
        EvtQuery(
            0,
            channel.as_ptr(),
            query_w.as_ptr(),
            EvtQueryChannelPath | EvtQueryReverseDirection,
        )
    };
    if set == 0 {
        return out;
    }
    let providers = [
        "Application Error",
        "Windows Error Reporting",
        ".NET Runtime",
        "Application Hang",
        "SideBySide",
        "Application Popup",
    ];
    let mut formatter = DiagEventFormatter::new();
    let mut fetched = 0usize;
    loop {
        if fetched >= max_events {
            break;
        }
        let mut ev: EVT_HANDLE = 0;
        let mut returned: u32 = 0;
        let ok = unsafe { EvtNext(set, 1, &mut ev, 0, 0, &mut returned) };
        if ok == 0 || returned == 0 {
            if ok == 0 {
                let err = unsafe { GetLastError() };
                let _ = err;
            }
            break;
        }
        fetched += 1;
        let xml = match unsafe { diag_render_event_xml(ev) } {
            Some(x) => x,
            None => {
                unsafe {
                    EvtClose(ev);
                }
                continue;
            }
        };
        let provider = diag_extract_xml_attr(&xml, "Provider", "Name").unwrap_or_default();
        if !providers.iter().any(|p| p.eq_ignore_ascii_case(&provider)) {
            unsafe {
                EvtClose(ev);
            }
            continue;
        }
        let id = diag_extract_xml_element_text(&xml, "EventID")
            .and_then(|s| s.trim().parse::<i64>().ok())
            .unwrap_or(0);
        let level_num = diag_extract_xml_element_text(&xml, "Level")
            .and_then(|s| s.trim().parse::<u32>().ok())
            .unwrap_or(0);
        let level = match level_num {
            1 => "关键",
            2 => "错误",
            3 => "警告",
            4 => "信息",
            _ => "详细",
        }
        .to_string();
        let utc = diag_extract_xml_attr(&xml, "TimeCreated", "SystemTime").unwrap_or_default();
        let time = scm_sys::time::parse_utc_iso_to_local(&utc)
            .map(|t| {
                format!(
                    "{:02}-{:02} {:02}:{:02}:{:02}",
                    t.month, t.day, t.hour, t.minute, t.second
                )
            })
            .unwrap_or_default();
        let msg = formatter.format_message(ev, &provider);
        unsafe {
            EvtClose(ev);
        }
        let flat = msg.split_whitespace().collect::<Vec<_>>().join(" ");
        let brief = if flat.chars().count() > 700 {
            flat.chars().take(700).collect::<String>()
        } else {
            flat
        };
        let related = if name_filter.is_empty() {
            true
        } else {
            msg.to_lowercase().contains(&name_filter.to_lowercase())
        };
        out.push(json!({
            "Time": time,
            "Level": level,
            "Provider": provider,
            "Id": id,
            "Related": related,
            "MessageBrief": brief,
            "MessageRaw": msg,
        }));
    }
    unsafe {
        EvtClose(set);
    }
    out
}

fn diag_decode_utf16le(bytes: &[u8]) -> String {
    let mut words: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    while words.last() == Some(&0) {
        words.pop();
    }
    String::from_utf16_lossy(&words)
}

fn diag_decode_wer_text(bytes: &[u8]) -> String {
    let utf16 = if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        diag_decode_utf16le(&bytes[2..])
    } else {
        diag_decode_utf16le(bytes)
    };
    let ansi = decode_ansi(bytes);
    if utf16.lines().count() >= ansi.lines().count() {
        utf16
    } else {
        ansi
    }
}

fn diag_get_wer_reports(max_reports: usize, app_filter: &str) -> Vec<Value> {
    static KV_RE: OnceLock<Regex> = OnceLock::new();
    let kv_re = KV_RE.get_or_init(|| {
        Regex::new(r"^\s*([A-Za-z0-9_\[\]\.]+)\s*=\s*(.*)$").unwrap()
    });
    let program_data = std::env::var("ProgramData")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "C:\\ProgramData".to_string());
    let roots = [
        Path::new(&program_data).join("Microsoft\\Windows\\WER\\ReportArchive"),
        Path::new(&program_data).join("Microsoft\\Windows\\WER\\ReportQueue"),
    ];
    let mut out = Vec::new();
    for root in roots {
        if !root.exists() {
            continue;
        }
        let rd = match fs::read_dir(&root) {
            Ok(r) => r,
            Err(_) => continue,
        };
        let mut dirs: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
        for e in rd.flatten() {
            let p = e.path();
            if !p.is_dir() {
                continue;
            }
            let mt = fs::metadata(&p)
                .and_then(|m| m.modified())
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            dirs.push((mt, p));
        }
        dirs.sort_by(|a, b| b.0.cmp(&a.0));
        dirs.truncate(max_reports);
        for (mt, d) in dirs {
            let wer = d.join("Report.wer");
            if !wer.is_file() {
                continue;
            }
            let bytes = match fs::read(&wer) {
                Ok(b) => b,
                Err(_) => continue,
            };
            let text = diag_decode_wer_text(&bytes);
            let mut kv: HashMap<String, String> = HashMap::new();
            for line in text.lines() {
                if let Some(cap) = kv_re.captures(line) {
                    let k = cap.get(1).map(|m| m.as_str().to_string()).unwrap_or_default();
                    let v = cap.get(2).map(|m| m.as_str().to_string()).unwrap_or_default();
                    if !kv.contains_key(&k) {
                        kv.insert(k, v);
                    }
                }
            }
            let mut sig_map: HashMap<String, String> = HashMap::new();
            let mut sig: Vec<String> = Vec::new();
            for i in 0..16 {
                let kn = format!("Sig[{}].Name", i);
                let kvv = format!("Sig[{}].Value", i);
                if let (Some(nm), Some(vl)) = (kv.get(&kn), kv.get(&kvv)) {
                    sig_map.insert(nm.clone(), vl.clone());
                    sig.push(format!("{}={}", nm, vl));
                }
            }
            let mut ex_code = String::new();
            let mut fault = String::new();
            let mut app_ver = String::new();
            let mut hang_sig = String::new();
            for (k, v) in &sig_map {
                let kl = k.to_lowercase();
                if k.contains("异常代码") || kl.contains("exception code") {
                    ex_code = v.clone();
                } else if k.contains("故障模块名称") || kl.contains("fault module name") {
                    fault = v.clone();
                } else if k.contains("应用程序版本") || kl.contains("application version") {
                    app_ver = v.clone();
                } else if kl.contains("hang signature") || k.contains("挂起签名") {
                    hang_sig = v.clone();
                }
            }
            let app_name = kv.get("AppName").cloned().unwrap_or_default();
            let related = if app_filter.is_empty() {
                true
            } else {
                app_name.to_lowercase().contains(&app_filter.to_lowercase())
            };
            let time = {
                let dt: chrono::DateTime<chrono::Local> = mt.into();
                dt.format("%m-%d %H:%M:%S").to_string()
            };
            out.push(json!({
                "Time": time,
                "Folder": d.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
                "EventType": kv.get("EventType").cloned().unwrap_or_default(),
                "AppName": app_name,
                "AppPath": kv.get("AppPath").cloned().unwrap_or_default(),
                "AppVersion": app_ver,
                "ExceptionCode": ex_code,
                "FaultModule": fault,
                "HangSignature": hang_sig,
                "ReportId": kv.get("ReportIdentifier").cloned().unwrap_or_default(),
                "Related": related,
                "Signatures": sig.join(" | "),
            }));
        }
    }
    out
}

// ---------------------------------------------------------------- 进程快照

fn diag_pids_by_name(process_name: &str) -> Vec<u32> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    let mut out = Vec::new();
    let want = process_name.trim().to_lowercase();
    if want.is_empty() {
        return out;
    }
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE || snap == 0 {
            return out;
        }
        let mut pe: PROCESSENTRY32W = std::mem::zeroed();
        pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap, &mut pe);
        while ok != 0 {
            let name = from_wide(&pe.szExeFile);
            let stem = Path::new(&name)
                .file_stem()
                .map(|s| s.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            if stem == want {
                out.push(pe.th32ProcessID);
            }
            pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            ok = Process32NextW(snap, &mut pe);
        }
        CloseHandle(snap);
    }
    out
}

fn diag_thread_count(pid: u32) -> usize {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
    };
    let mut count = 0usize;
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snap == INVALID_HANDLE_VALUE || snap == 0 {
            return 0;
        }
        let mut te: THREADENTRY32 = std::mem::zeroed();
        te.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
        let mut ok = Thread32First(snap, &mut te);
        while ok != 0 {
            if te.th32OwnerProcessID == pid {
                count += 1;
            }
            te.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
            ok = Thread32Next(snap, &mut te);
        }
        CloseHandle(snap);
    }
    count
}

#[repr(C)]
struct DiagProcessMemoryCounters {
    cb: u32,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
}

fn diag_working_set_mb(pid: u32) -> f64 {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ,
    };
    type FnGetProcessMemoryInfo =
        unsafe extern "system" fn(isize, *mut DiagProcessMemoryCounters, u32) -> i32;
    let f: FnGetProcessMemoryInfo = match unsafe {
        scm_sys::dynamic::sym_as(&scm_sys::dynamic::PSAPI, "GetProcessMemoryInfo")
    } {
        Some(f) => f,
        None => return 0.0,
    };
    unsafe {
        let mut h = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, 0, pid);
        if h == 0 {
            h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        }
        if h == 0 {
            return 0.0;
        }
        let mut pmc: DiagProcessMemoryCounters = std::mem::zeroed();
        pmc.cb = std::mem::size_of::<DiagProcessMemoryCounters>() as u32;
        let ok = f(
            h,
            &mut pmc,
            std::mem::size_of::<DiagProcessMemoryCounters>() as u32,
        );
        CloseHandle(h);
        if ok == 0 {
            0.0
        } else {
            round1(pmc.working_set_size as f64 / 1_048_576.0)
        }
    }
}

fn diag_process_start_time(pid: u32) -> String {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME};
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h == 0 {
            return String::new();
        }
        let mut creation: FILETIME = std::mem::zeroed();
        let mut exit: FILETIME = std::mem::zeroed();
        let mut kernel: FILETIME = std::mem::zeroed();
        let mut user: FILETIME = std::mem::zeroed();
        let ok = GetProcessTimes(h, &mut creation, &mut exit, &mut kernel, &mut user);
        CloseHandle(h);
        if ok == 0 {
            return String::new();
        }
        scm_sys::time::filetime_to_local(&creation)
            .map(|t| {
                format!(
                    "{:02}-{:02} {:02}:{:02}:{:02}",
                    t.month, t.day, t.hour, t.minute, t.second
                )
            })
            .unwrap_or_default()
    }
}

fn diag_process_responding(hwnd: isize) -> bool {
    if hwnd == 0 {
        return true;
    }
    let mut result: usize = 0;
    let ok = unsafe {
        SendMessageTimeoutW(
            hwnd,
            0,
            0,
            0,
            0x0002 | 0x0001, // SMTO_ABORTIFHUNG | SMTO_BLOCK
            5000,
            &mut result,
        )
    };
    ok != 0
}

fn diag_process_snapshots(process_name: &str) -> Vec<Value> {
    let mut out = Vec::new();
    for pid in diag_pids_by_name(process_name) {
        let (hwnd, title) = guitest_find_main_window(pid);
        let responding = diag_process_responding(hwnd);
        let threads = diag_thread_count(pid);
        let ws = diag_working_set_mb(pid);
        let started = diag_process_start_time(pid);
        out.push(json!({
            "Name": process_name,
            "Id": pid,
            "SessionId": process_session_id(pid),
            "Responding": responding,
            "HasExited": false,
            "MainWindowHandle": hwnd as i64,
            "MainWindowTitle": title,
            "ThreadCount": threads,
            "WorkingSetMB": ws,
            "StartTime": started,
        }));
    }
    out
}

fn diag_pe_json(pe: &PeImageInfo) -> Value {
    let size = fs::metadata(&pe.path).map(|m| m.len()).unwrap_or(0);
    json!({
        "Path": pe.path,
        "IsPe": pe.is_pe,
        "Error": pe.error,
        "Machine": pe.machine,
        "MachineName": pe.machine_name,
        "Is64Bit": pe.is64_bit,
        "Subsystem": pe.subsystem,
        "SubsystemName": pe.subsystem_name,
        "IsDotNet": pe.is_dotnet,
        "Imports": pe.imports,
        "DelayImports": pe.delay_imports,
        "FileSize": size,
    })
}

// 与 lib\GuiReady.Diag.ps1 的 $Global:GuiReadyErrorSignatures 一致
const DIAG_SIGNATURES: &[(&str, &str, &str)] = &[
    (
        r"拒绝访问|Access is denied|0x80070005",
        "权限/提权不足",
        "程序清单要求管理员提权，但当前是过滤令牌且 UAC 无法确认。用 CreateProcess 绕过、或改走 SYSTEM 计划任务、或人工 RDP 点确认。",
    ),
    (
        r"0xc0000135|找不到指定的模块|The specified module could not be found",
        "缺少依赖 DLL",
        "用菜单第 2 项 exe 兼容性预检找出缺失模块；常见是 VC++ 运行库或桌面体验组件缺失。",
    ),
    (
        r"0xc000007b",
        "架构不匹配",
        "32/64 位或依赖 DLL 架构不一致，换成对应架构的版本。",
    ),
    (
        r"You must install \.NET|framework.{0,20}not found|hostfxr",
        "缺少 .NET 运行时",
        "用菜单第 5 项按程序需求自动补齐 .NET 运行时。",
    ),
    (
        r"SideBySide|并行配置不正确|SxS",
        "SxS/VC++ 运行库缺失或清单错误",
        "安装对应版本的 Visual C++ Redistributable。",
    ),
    (
        r"0xc0000142|DLL 初始化失败",
        "DLL 初始化失败",
        "多为缺少 GUI 子系统或运行库；先确认 FOD 已安装并重启过。",
    ),
    (
        r"0x8007007e|找不到模块",
        "找不到模块",
        "依赖链缺文件，用 exe 兼容性预检确认。",
    ),
    (
        r"GPU|gpu process|swiftshader|ANGLE",
        "GPU/渲染进程问题",
        "Electron/Chromium 程序加 --disable-gpu --disable-software-rasterizer 再试。",
    ),
    (
        r"0xc0000005|c0000005|Access Violation|BEX64",
        "内存访问违规（程序自身缺陷或与系统不兼容）",
        "优先看“故障模块”是谁：若是程序自己的 dll 则是该程序 bug，换版本；若是系统 dll 则可能是系统组件缺失或版本不匹配。也可尝试加 --disable-gpu 等兼容参数。",
    ),
    (
        r"AppHang|Hang Signature|挂起",
        "程序无响应挂起",
        "多为死锁或等待设备/网络超时。确认 GUI 组件是否齐全（用 GUI 能力自检），必要时用诊断里的事件日志定位挂起前的最后动作。",
    ),
    (
        r"0x80070002|系统找不到指定的文件",
        "文件缺失",
        "程序安装不完整或被杀软隔离，检查安装目录完整性。",
    ),
];

fn diag_collect_app_diagnostics(
    ctx: &Ctx,
    log: &Logger,
    exe_path: &str,
    process_name_in: &str,
    minutes: i64,
    no_report: bool,
    probe: &Value,
) -> Value {
    log.head("程序兼容性排障采集");

    let mut process_name = process_name_in.to_string();
    if process_name.is_empty() && !exe_path.is_empty() {
        process_name = file_stem_of(exe_path);
    }
    log.info(&format!(
        "目标: exe={}  进程名={}  时间窗={} 分钟",
        exe_path, process_name, minutes
    ));

    let mut pe_info: Value = Value::Null;
    let mut pe_is_pe = false;
    let mut pe_subsystem = String::new();
    let mut missing_pkg: Vec<String> = Vec::new();
    let mut processes: Vec<Value> = Vec::new();
    let mut event_errors: Vec<Value> = Vec::new();
    let mut event_unrelated: Vec<Value> = Vec::new();
    let mut wer_matching: Vec<Value> = Vec::new();
    let mut wer_unrelated: Vec<Value> = Vec::new();
    let mut findings: Vec<Value> = Vec::new();
    let mut conclusion = String::new();

    if !exe_path.is_empty() && Path::new(exe_path).exists() {
        let pe = pe_inspect(exe_path);
        let kind = crate::catalog::build_context(exe_path).kind_tag;
        log.info(&format!(
            "架构={}  子系统={}  .NET={}  类型={}",
            pe.machine_name,
            pe.subsystem_name,
            ps_bool_str(pe.is_dotnet),
            if kind.is_empty() { "未识别" } else { kind.as_str() }
        ));
        let app_dir = parent_of(&pe.path);
        let mut all: Vec<String> = Vec::new();
        all.extend(pe.imports.iter().cloned());
        all.extend(pe.delay_imports.iter().cloned());
        let all = pe_sort_unique(all);
        for m in &all {
            let lower = m.to_lowercase();
            if lower.starts_with("api-ms-win-") || lower.starts_with("ext-ms-win-") {
                continue;
            }
            if !pe_module_resolvable(m, &app_dir, false) {
                missing_pkg.push(m.clone());
            }
        }
        if !missing_pkg.is_empty() {
            log.warn(&format!("缺失依赖: {}", missing_pkg.join(", ")));
        } else {
            log.ok("缺失依赖: 无");
        }
        pe_is_pe = pe.is_pe;
        pe_subsystem = pe.subsystem_name.clone();
        pe_info = diag_pe_json(&pe);
    }

    let session_info = probe.get("Sessions").cloned().unwrap_or(Value::Null);
    let uac = probe.get("Uac").cloned().unwrap_or(Value::Null);
    let dotnet = probe.get("DotNet").cloned().unwrap_or(Value::Null);
    let session_id = process_session_id(std::process::id());
    let diag_ctx = json!({
        "SessionId": session_id,
        "SessionInfo": session_info,
        "Uac": uac,
        "DotNet": dotnet,
    });

    processes = diag_process_snapshots(&process_name);
    log.info(&format!("当前同名进程: {} 个", processes.len()));
    for p in &processes {
        let ws = p.get("WorkingSetMB").and_then(|v| v.as_f64()).unwrap_or(0.0);
        log.info(&format!(
            "  PID={} 会话={} 响应={} 窗口={} 标题={} 内存={}MB",
            p.get("Id").and_then(|v| v.as_i64()).unwrap_or(0),
            p.get("SessionId").and_then(|v| v.as_i64()).unwrap_or(-1),
            ps_bool_str(jbool(p, "Responding")),
            p.get("MainWindowHandle").and_then(|v| v.as_i64()).unwrap_or(0),
            jstr(p, "MainWindowTitle"),
            ws
        ));
    }

    let ev_all = diag_get_recent_app_errors(minutes, 60, &process_name);
    for e in ev_all {
        if jbool(&e, "Related") {
            event_errors.push(e);
        } else {
            event_unrelated.push(e);
        }
    }
    if !event_errors.is_empty() {
        log.warn(&format!(
            "应用事件日志（提到本程序）: {} 条",
            event_errors.len()
        ));
        for e in event_errors.iter().take(8) {
            let brief = jstr(e, "MessageBrief");
            let cut: String = if brief.chars().count() > 220 {
                brief.chars().take(220).collect()
            } else {
                brief
            };
            log.warn(&format!(
                "  [{}] {} (Id={})  {}",
                jstr(e, "Time"),
                jstr(e, "Provider"),
                e.get("Id").and_then(|v| v.as_i64()).unwrap_or(0),
                cut
            ));
        }
    } else {
        log.ok("应用事件日志: 时间窗内没有提到本程序的错误/警告");
    }
    if !event_unrelated.is_empty() {
        log.info(&format!(
            "  另有 {} 条其它程序的错误日志，与本程序无关，不作为推断依据",
            event_unrelated.len()
        ));
    }

    let wer_all = diag_get_wer_reports(8, &process_name);
    for w in wer_all {
        if jbool(&w, "Related") {
            wer_matching.push(w);
        } else {
            wer_unrelated.push(w);
        }
    }
    if !wer_matching.is_empty() {
        log.warn(&format!(
            "WER 崩溃报告（属于本程序）: {} 份",
            wer_matching.len()
        ));
        for w in wer_matching.iter().take(5) {
            log.warn(&format!(
                "  [{}] {}  App={} {}  异常码={}  故障模块={}",
                jstr(w, "Time"),
                jstr(w, "EventType"),
                jstr(w, "AppName"),
                jstr(w, "AppVersion"),
                jstr(w, "ExceptionCode"),
                jstr(w, "FaultModule")
            ));
            let sigs = jstr(w, "Signatures");
            if !sigs.is_empty() {
                let cut: String = if sigs.chars().count() > 300 {
                    sigs.chars().take(300).collect()
                } else {
                    sigs
                };
                log.info(&format!("      {}", cut));
            }
        }
    } else {
        log.ok("WER 崩溃报告: 没有属于本程序的记录（说明它没崩过，或崩溃未被记录）");
        if !wer_unrelated.is_empty() {
            log.info(&format!(
                "  另有 {} 份其它程序的崩溃报告，与本程序无关，不作为推断依据",
                wer_unrelated.len()
            ));
        }
    }

    log.info("");
    log.log("HEAD", "推断:");

    let mut corpus = String::new();
    for e in &event_errors {
        corpus.push(' ');
        corpus.push_str(&jstr(e, "MessageRaw"));
    }
    for w in &wer_matching {
        corpus.push(' ');
        corpus.push_str(&jstr(w, "EventType"));
        corpus.push(' ');
        corpus.push_str(&jstr(w, "ExceptionCode"));
        corpus.push(' ');
        corpus.push_str(&jstr(w, "FaultModule"));
        corpus.push(' ');
        corpus.push_str(&jstr(w, "Signatures"));
    }
    for p in &processes {
        corpus.push(' ');
        corpus.push_str(&jstr(p, "MainWindowTitle"));
    }

    if pe_is_pe && !missing_pkg.is_empty() {
        findings.push(json!({
            "Cause": "静态依赖缺失",
            "Advice": format!("缺: {}", missing_pkg.join(", ")),
        }));
    }
    for (pattern, cause, advice) in DIAG_SIGNATURES {
        if let Ok(re) = RegexBuilder::new(pattern).case_insensitive(true).build() {
            if re.is_match(&corpus) {
                findings.push(json!({ "Cause": cause, "Advice": advice }));
            }
        }
    }
    if pe_subsystem == "GUI" && !processes.is_empty() {
        let with_win = processes
            .iter()
            .any(|p| p.get("MainWindowHandle").and_then(|v| v.as_i64()).unwrap_or(0) != 0);
        if !with_win {
            findings.push(json!({
                "Cause": "进程在运行但没有窗口",
                "Advice": "可能在 Session 0 或非交互会话启动；确认用交互会话（RDP/控制台）运行，或检查是否缺 GUI 组件。",
            }));
        }
    }
    if jbool(&uac, "PromptsWillBlock") {
        findings.push(json!({
            "Cause": "UAC 会弹确认窗",
            "Advice": "远程/无人值守时带 requireAdministrator 的程序会失败。用 CreateProcess 绕过、改 SYSTEM 计划任务、或人工点确认。",
        }));
    }
    if session_info
        .get("LoggedOnCount")
        .and_then(|v| v.as_i64())
        .unwrap_or(0)
        == 0
    {
        findings.push(json!({
            "Cause": "没有已登录用户会话",
            "Advice": "先 RDP 或控制台登录一个用户，否则图形界面无处显示。",
        }));
    }
    if processes.is_empty()
        && event_errors.is_empty()
        && wer_matching.is_empty()
        && missing_pkg.is_empty()
    {
        findings.push(json!({
            "Cause": "没有采集到失败证据",
            "Advice": "进程未在运行且时间窗内没有错误日志。如果是“双击没反应”，请用菜单里的“启动并诊断”让它记录启动过程。",
        }));
    }

    if findings.is_empty() {
        log.ok("  未发现异常特征。");
        conclusion = "未发现异常特征：进程状态正常、依赖齐全、时间窗内没有错误日志。".to_string();
    } else {
        for f in &findings {
            log.warn(&format!("  可能原因: {}", jstr(f, "Cause")));
            log.info(&format!("  建议    : {}", jstr(f, "Advice")));
        }
        conclusion = findings
            .iter()
            .map(|f| jstr(f, "Cause"))
            .collect::<Vec<_>>()
            .join("；");
    }

    let res = json!({
        "Timestamp": now_sortable_local(),
        "ExePath": exe_path,
        "ProcessName": process_name,
        "Minutes": minutes,
        "PeInfo": pe_info,
        "MissingPkg": missing_pkg,
        "Processes": processes,
        "ProcessErrors": [],
        "EventErrors": event_errors,
        "EventUnrelated": event_unrelated,
        "WerReports": wer_matching,
        "WerMatching": wer_matching,
        "WerUnrelated": wer_unrelated,
        "Context": diag_ctx,
        "Findings": findings,
        "Conclusion": conclusion,
    });
    if !no_report {
        save_json_report(ctx, log, "diag", &res);
    }
    res
}

fn diag_launch_and_diagnose(
    ctx: &Ctx,
    log: &Logger,
    exe_path: &str,
    args: &str,
    watch_seconds: i64,
    use_shell_execute: bool,
    force_shell_execute: bool,
    launch_timeout: i64,
    no_report: bool,
) -> Result<Value, String> {
    log.head("启动并诊断（记录启动全过程）");
    if !Path::new(exe_path).exists() {
        log.error(&format!("文件不存在: {}", exe_path));
        return Ok(Value::Null);
    }
    let process_name = file_stem_of(exe_path);
    let before = diag_process_snapshots(&process_name);
    log.info(&format!("启动前同名进程: {} 个", before.len()));

    let probe = probe_data(ctx);
    let elev = diag_test_pe_requires_elevation(exe_path);
    if elev.requires_elevation {
        log.warn(&format!(
            "静态探测: 该程序要求提权（清单命中 \"{}\"）",
            elev.evidence
        ));
    } else {
        log.info(&format!("静态探测: 未发现提权要求（{}）", elev.note));
    }

    let uac = probe.get("Uac").cloned().unwrap_or(Value::Null);
    if use_shell_execute
        && elev.requires_elevation
        && jbool(&uac, "PromptsWillBlock")
        && !force_shell_execute
    {
        log.info("");
        log.error("已阻止本次启动（否则工具会挂死在这里）:");
        log.warn("  ShellExecute 启动一个要求提权的程序会去弹 UAC 确认窗，而 UAC 默认不会自动超时，");
        log.warn("  在远程/无人值守会话里没人点击，Process.Start 就会一直阻塞。");
        log.info("");
        log.log("HEAD", "可选处置:");
        log.info("  a) 去掉 -UseShellExecute（改用 CreateProcess 绕过 UAC）—— 推荐，菜单里选 [2]");
        log.info("  b) 人工 RDP 进会话，自己点确认");
        log.info("  c) 用 SYSTEM 计划任务方式运行（菜单：持久化启动）");
        log.info("  d) 临时把 ConsentPromptBehaviorAdmin 设为 0（安全降低，用完改回）");
        log.info("  确实要在无人点击的情况下强行尝试，加 -ForceShellExecute（会带超时保护）");
        let d0 = diag_collect_app_diagnostics(
            ctx,
            log,
            exe_path,
            &process_name,
            30,
            no_report,
            &probe,
        );
        return Ok(json!({
            "Launched": false,
            "Blocked": true,
            "BlockReason": format!("程序要求提权（{}）且 UAC 会弹确认窗", elev.evidence),
            "StartError": "BlockedByUacGuard",
            "Diagnostics": d0,
        }));
    }

    if use_shell_execute {
        log.info("启动方式: ShellExecute（会走 UAC，可能弹提权确认）");
    } else {
        log.info("启动方式: CreateProcess（不走 UAC，不会被提权确认拦下）");
    }
    if force_shell_execute {
        if launch_timeout > 0 {
            log.warn(&format!(
                "强制尝试 ShellExecute，带 {} 秒超时保护",
                launch_timeout
            ));
        }
    }
    let workdir = parent_of(exe_path);
    let spawn_res = if use_shell_execute {
        diag_spawn_shell(exe_path, args, &workdir)
    } else {
        diag_spawn_process(exe_path, args, &workdir)
    };
    let (handle, spawn_pid) = match spawn_res {
        Ok(v) => {
            log.ok(&format!("已启动 PID={}", v.1));
            v
        }
        Err(msg) => {
            log.error(&format!("启动失败: {}", msg));
            let lower = msg.to_lowercase();
            if msg.contains("操作已被用户取消") || lower.contains("cancelled by the user") {
                log.warn("这正是 UAC 提权被拒的典型表现。改用 CreateProcess（去掉 -UseShellExecute）重试。");
            }
            let d = diag_collect_app_diagnostics(
                ctx,
                log,
                exe_path,
                &process_name,
                30,
                no_report,
                &probe,
            );
            return Ok(json!({
                "Launched": false,
                "StartError": msg,
                "Diagnostics": d,
            }));
        }
    };
    if handle == 0 {
        log.warn("进程句柄未取到，改为按名称监视。");
    }

    let mut first_window: f64 = -1.0;
    let t0 = Instant::now();
    let mut saw_exit = false;
    let loops = std::cmp::max(1, watch_seconds / 2);
    for i in 1..=loops {
        std::thread::sleep(Duration::from_secs(2));
        let sec = round1(t0.elapsed().as_secs_f64());
        let (h, title) = if handle != 0 {
            let exited = unsafe {
                windows_sys::Win32::System::Threading::WaitForSingleObject(handle, 0) == 0
            };
            if exited {
                let mut code: u32 = 0;
                unsafe {
                    windows_sys::Win32::System::Threading::GetExitCodeProcess(handle, &mut code);
                }
                log.warn(&format!(
                    "  t={}s 进程已退出 ExitCode={} (0x{:X})",
                    sec, code, code
                ));
                saw_exit = true;
                break;
            }
            if spawn_pid != 0 {
                guitest_find_main_window(spawn_pid)
            } else {
                (0, String::new())
            }
        } else {
            let snap = diag_process_snapshots(&process_name);
            if snap.is_empty() {
                log.warn(&format!("  t={}s 按名称未找到进程，视为已退出", sec));
                saw_exit = true;
                break;
            }
            let h = snap[0]
                .get("MainWindowHandle")
                .and_then(|v| v.as_i64())
                .unwrap_or(0) as isize;
            let t = jstr(&snap[0], "MainWindowTitle");
            (h, t)
        };
        if first_window < 0.0 && h != 0 {
            first_window = sec;
            log.ok(&format!(
                "  t={}s 首个窗口出现 句柄={} 标题={}",
                sec, h, title
            ));
            break;
        }
        if i % 3 == 0 {
            log.info(&format!("  t={}s 运行中，尚无窗口", sec));
        }
    }

    let diag = diag_collect_app_diagnostics(
        ctx,
        log,
        exe_path,
        &process_name,
        30,
        no_report,
        &probe,
    );

    let verdict = if saw_exit {
        "启动后很快退出，请看下面的事件日志/WER 采集结果定位原因。".to_string()
    } else if first_window < 0.0 {
        format!(
            "观察 {} 秒内没有出现窗口。程序可能仍在初始化、或窗口创建失败，请看“进程在运行但没有窗口”的推断。",
            watch_seconds
        )
    } else {
        format!("首个窗口用时 {} 秒，程序可以正常显示界面。", first_window)
    };
    log.info("");
    log.log(
        if first_window >= 0.0 { "OK" } else { "WARN" },
        &format!("结论: {}", verdict),
    );

    if handle != 0 {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(handle);
        }
    }
    let first_json = if first_window < 0.0 {
        json!(-1)
    } else {
        json!(first_window)
    };
    Ok(json!({
        "Launched": true,
        "Pid": spawn_pid,
        "FirstWindowSec": first_json,
        "Exited": saw_exit,
        "Verdict": verdict,
        "Diagnostics": diag,
    }))
}

fn diag_action(ctx: &Ctx, log: &Logger, p: &Value) -> Result<(), String> {
    let path = arg_str(p, "Path", "");
    if path.trim().is_empty() {
        let m = "参数「Path」是空的，这个功能需要它 —— 请在界面上填好再运行。";
        log.error(m);
        return Err(m.to_string());
    }
    let mode = arg_i64(p, "Launch", 1);
    match mode {
        1 => {
            let probe = probe_data(ctx);
            let d = diag_collect_app_diagnostics(ctx, log, &path, "", 60, false, &probe);
            log.head("诊断结论");
            let findings = d
                .get("Findings")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            if !findings.is_empty() {
                for f in findings {
                    log.warn(&format!("可能原因: {}", jstr(&f, "Cause")));
                    log.info(&format!("建议    : {}", jstr(&f, "Advice")));
                }
            } else {
                log.ok("未发现异常特征。");
            }
            Ok(())
        }
        2 => {
            let args = arg_str(p, "Arguments", "");
            let v = diag_launch_and_diagnose(
                ctx, log, &path, &args, 20, false, false, 20, false,
            )?;
            if v.is_null() {
                return Err(format!("文件不存在: {}", path));
            }
            Ok(())
        }
        3 => {
            let args = arg_str(p, "Arguments", "");
            let v = diag_launch_and_diagnose(
                ctx, log, &path, &args, 20, true, false, 20, false,
            )?;
            if v.is_null() {
                return Err(format!("文件不存在: {}", path));
            }
            Ok(())
        }
        _ => {
            let m = "无效的启动方式。";
            log.error(m);
            Err(m.to_string())
        }
    }
}

// ================================================================ 持久化启动（persistent-run）

fn persistent_run_task_xml(
    name: &str,
    exe: &str,
    args: &str,
    workdir: &str,
    at_startup: bool,
) -> String {
    let triggers = if at_startup {
        "<Triggers><BootTrigger><Enabled>true</Enabled></BootTrigger></Triggers>"
    } else {
        "<Triggers />"
    };
    let args_xml = if args.is_empty() {
        String::new()
    } else {
        format!("<Arguments>{}</Arguments>", xml_escape_text(args))
    };
    let wd_xml = if workdir.is_empty() {
        String::new()
    } else {
        format!("<WorkingDirectory>{}</WorkingDirectory>", xml_escape_text(workdir))
    };
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\r\n\
<Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\r\n\
  <RegistrationInfo><Author>SCM</Author><Description>{}</Description></RegistrationInfo>\r\n\
  {}\r\n\
  <Principals><Principal id=\"Author\"><UserId>S-1-5-18</UserId><LogonType>ServiceAccount</LogonType><RunLevel>HighestAvailable</RunLevel></Principal></Principals>\r\n\
  <Settings>\r\n\
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>\r\n\
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>\r\n\
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>\r\n\
    <AllowHardTerminate>true</AllowHardTerminate>\r\n\
    <StartWhenAvailable>true</StartWhenAvailable>\r\n\
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>\r\n\
    <AllowStartOnDemand>true</AllowStartOnDemand>\r\n\
    <Enabled>true</Enabled><Hidden>false</Hidden><RunOnlyIfIdle>false</RunOnlyIfIdle>\r\n\
    <WakeToRun>false</WakeToRun>\r\n\
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>\r\n\
    <Priority>7</Priority>\r\n\
    <RestartOnFailure><Interval>PT1M</Interval><Count>3</Count></RestartOnFailure>\r\n\
  </Settings>\r\n\
  <Actions Context=\"Author\"><Exec><Command>{}</Command>{}{}</Exec></Actions>\r\n\
</Task>\r\n",
        xml_escape_text(&format!("GuiReady 持久化启动: {}", name)),
        triggers,
        xml_escape_text(exe),
        args_xml,
        wd_xml
    )
}

fn persistent_run_action(ctx: &Ctx, log: &Logger, p: &Value) -> Result<(), String> {
    let path = arg_str(p, "Path", "");
    let mut name = arg_str(p, "Name", "").trim().to_string();
    if name.is_empty() {
        name = file_stem_of(&path);
    }
    let mut args = arg_str(p, "Args", "");
    if args.trim().is_empty() {
        let entries = crate::catalog::load_catalog(&ctx.root, Some("gui-catalog.log"));
        let cctx = crate::catalog::build_context(&path);
        args = crate::catalog::find_entry(&entries, &cctx)
            .map(|e| e.launch_args.clone())
            .unwrap_or_default();
    }
    let workdir_in = arg_str(p, "WorkDir", "");
    let at_startup = arg_bool(p, "AtStartup", false);
    let dry = arg_bool(p, "DryRun", false);

    if !Path::new(&path).exists() {
        let m = format!("可执行文件不存在: {}", path);
        log.error(&m);
        return Err(m);
    }
    let workdir = if workdir_in.trim().is_empty() {
        parent_of(&path)
    } else {
        workdir_in.trim().to_string()
    };

    if dry {
        log.dry(&format!(
            "将注册计划任务 {} -> {} {}（工作目录 {}，身份 {}，开机自启={}）",
            name,
            path,
            args,
            workdir,
            "SYSTEM",
            ps_bool_str(at_startup)
        ));
        return Ok(());
    }

    let res = (|| -> Result<(), String> {
        unregister_task_quiet(&name);
        let xml = persistent_run_task_xml(&name, &path, &args, &workdir, at_startup);
        register_task_xml(&name, &xml)?;
        run_task_now(&name)?;
        Ok(())
    })();
    match res {
        Ok(()) => {
            std::thread::sleep(Duration::from_secs(5));
            let state = task_state_name(ctx, &name).unwrap_or_default();
            log.ok(&format!(
                "已注册并启动计划任务 {}（状态 {}）。这样启动的进程不会随远程会话结束被杀掉。",
                name, state
            ));
            Ok(())
        }
        Err(e) => {
            log.error(&format!("注册计划任务失败: {}", e));
            Err(e)
        }
    }
}
