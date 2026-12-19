//! 动作分组：sys_actions
//!
//! 对应 gui\GuiReady.Actions.ps1 里系统管理类动作：
//! 监控 / 安全 / 更新 / 网络 / 账户 / 服务 / 防火墙 / 存储与备份 /
//! 系统计划任务 / 角色工具 / 通知。

use std::ffi::c_void;

use serde_json::{json, Value};

use crate::actions::Logger;
use crate::ctx::{arg_bool, Ctx};
use scm_sys::{format_error, to_wide};
use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::System::Services::{
    CloseServiceHandle, ControlService, OpenSCManagerW, OpenServiceW, QueryServiceStatusEx,
    StartServiceW, SC_MANAGER_CONNECT, SC_STATUS_PROCESS_INFO, SERVICE_CONTROL_STOP,
    SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START, SERVICE_STATUS, SERVICE_STATUS_PROCESS,
    SERVICE_STOP, SERVICE_STOPPED,
};

pub fn run(id: &str, p: &Value, ctx: &Ctx, log: &Logger) -> Option<Result<(), String>> {
    let res = match id {
        "monitor-snapshot" | "monitor-service" => monitor_group(id, p, ctx, log),
        "security-audit" | "security-fix" => security_group(id, p, ctx, log),
        "update-check" | "update-install" | "update-history" | "update-auto" => {
            update_group(id, p, ctx, log)
        }
        "net-status" | "net-set-ip" | "net-adapter" | "net-dns-test" | "net-routes" => {
            net_group(id, p, ctx, log)
        }
        "account-status" | "account-groups" | "account-add" | "account-update"
        | "account-remove" | "session-list" => account_group(id, p, ctx, log),
        "service-status" | "service-action" | "service-startup" | "service-recovery"
        | "service-detail" => service_group(id, p, ctx, log),
        "firewall-status" | "firewall-open-port" | "firewall-toggle" | "firewall-remove" => {
            firewall_group(id, p, ctx, log)
        }
        "storage-status" | "storage-extend" | "storage-format" | "storage-init"
        | "storage-cleanup" | "vss-list" | "vss-create" | "vss-remove" | "wb-status"
        | "wb-start" | "wb-history" | "wb-install" => storage_group(id, p, ctx, log),
        "systask-status" | "systask-detail" | "systask-action" => systask_group(id, p, ctx, log),
        "roletools-status" | "hyperv-status" | "hyperv-action" | "hyperv-snapshot"
        | "iis-status" | "iis-action" | "print-status" | "print-action" | "share-status"
        | "share-add" | "share-remove" | "share-close" => role_group(id, p, ctx, log),
        "notify-status" | "notify-config" | "notify-test" | "notify-send" => {
            notify_group(id, p, ctx, log)
        }
        _ => return None,
    };
    Some(res)
}

// ---------------------------------------------------------------- 通用小工具

fn text_of(v: &Value) -> String {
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
            .map(text_of)
            .collect::<Vec<String>>()
            .join(" "),
        other => other.to_string(),
    }
}

fn field(v: &Value, key: &str) -> String {
    v.get(key).map(text_of).unwrap_or_default()
}

fn arg_text(p: &Value, key: &str, default: &str) -> String {
    match p.get(key) {
        None | Some(Value::Null) => default.to_string(),
        Some(v) => text_of(v),
    }
}

fn ps_int_val(v: &Value) -> i64 {
    match v {
        Value::Number(n) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|f| f as i64))
            .unwrap_or(0),
        Value::String(s) => s.trim().parse::<i64>().unwrap_or(0),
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

fn ps_int(p: &Value, key: &str) -> i64 {
    p.get(key).map(ps_int_val).unwrap_or(0)
}

/// 与 PowerShell 的 `$x = 默认值; [int]::TryParse(..., [ref]$x)` 一致：解析失败保留默认值
fn try_int(p: &Value, key: &str, default: i64) -> i64 {
    match p.get(key) {
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|f| f as i64))
            .unwrap_or(default),
        Some(Value::String(s)) => s.trim().parse::<i64>().unwrap_or(default),
        _ => default,
    }
}

/// Combo 取值：按 1 起始的序号映射到 options（越界回退到 fallback_index），
/// 同时容忍直接传选项文本（大小写不敏感）。
fn combo(p: &Value, key: &str, options: &[&str], fallback_index: usize) -> String {
    let idx = match p.get(key) {
        Some(Value::String(s)) => {
            let t = s.trim();
            if let Ok(n) = t.parse::<i64>() {
                n
            } else if let Some(pos) = options.iter().position(|o| o.eq_ignore_ascii_case(t)) {
                return options[pos].to_string();
            } else {
                0
            }
        }
        Some(v) => ps_int_val(v),
        None => 0,
    };
    let fb = fallback_index.clamp(1, options.len());
    if idx < 1 || idx > options.len() as i64 {
        options[fb - 1].to_string()
    } else {
        options[(idx - 1) as usize].to_string()
    }
}

/// 通知 / 账户启用状态那种 `switch ([int]$P['X']) { 2 {'true'} 3 {'false'} }` 的三态
fn tri_bool(p: &Value, key: &str) -> String {
    match p.get(key) {
        Some(Value::String(s)) if s.trim().parse::<i64>().is_err() => {
            match s.trim().to_ascii_lowercase().as_str() {
                "true" | "1" | "启用" | "on" | "yes" => "true".to_string(),
                "false" | "0" | "禁用" | "off" | "no" => "false".to_string(),
                _ => String::new(),
            }
        }
        _ => match ps_int(p, key) {
            2 => "true".to_string(),
            3 => "false".to_string(),
            _ => String::new(),
        },
    }
}

fn bool_text(b: bool) -> &'static str {
    if b {
        "True"
    } else {
        "False"
    }
}

fn data_ref(env: &Value) -> &Value {
    env.get("Data").unwrap_or(&Value::Null)
}

fn items(env: &Value) -> Vec<Value> {
    env.get("Items")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
}

fn arr_refs<'a>(v: &'a Value, key: &str) -> Vec<&'a Value> {
    v.get(key)
        .and_then(|x| x.as_array())
        .map(|a| a.iter().collect())
        .unwrap_or_default()
}

fn join_text_list(v: &Value, key: &str, sep: &str) -> String {
    arr_refs(v, key)
        .iter()
        .map(|x| text_of(x))
        .collect::<Vec<String>>()
        .join(sep)
}

fn split_names(raw: &str) -> Vec<String> {
    raw.split(|c| c == ';' || c == ',')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect()
}

fn split_tokens(raw: &str) -> Vec<String> {
    raw.split(|c: char| c == ';' || c == ',' || c.is_whitespace())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect()
}

fn normalize_letter(raw: &str) -> String {
    raw.trim()
        .trim_end_matches(':')
        .trim()
        .to_uppercase()
}

fn check_env(env: &Value, log: &Logger) -> Result<(), String> {
    let err = env.get("Error").and_then(|v| v.as_str()).unwrap_or("");
    if err.is_empty() {
        Ok(())
    } else {
        log.error(err);
        Err(err.to_string())
    }
}

fn call_sys(mode: &str, args: &Value, ctx: &Ctx, log: &Logger) -> Result<Value, String> {
    let env = match crate::sys::handle(mode, args, ctx) {
        Some(v) => v,
        None => {
            let msg = format!("sys runner 不支持模式：{}", mode);
            log.error(&msg);
            return Err(msg);
        }
    };
    check_env(&env, log)?;
    Ok(env)
}

// ---------------------------------------------------------------- 监控与诊断

fn monitor_group(id: &str, p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    match id {
        "monitor-snapshot" => {
            let env = crate::monitor::handle("snapshot", &json!({}), ctx).unwrap_or(Value::Null);
            check_env(&env, log)?;
            let snap = env.get("Snap").cloned().unwrap_or(Value::Null);
            log.head("系统监控快照");

            let cpu = snap.get("Cpu").cloned().unwrap_or(Value::Null);
            if !cpu.is_null() {
                log.ok(&format!(
                    "CPU: {}%   （来源: {}）",
                    field(&cpu, "Percent"),
                    field(&cpu, "Source")
                ));
            }
            let mem = snap.get("Memory").cloned().unwrap_or(Value::Null);
            if !mem.is_null() {
                let pct = mem.get("UsedPercent").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let lvl = if pct >= 90.0 { "WARN" } else { "OK" };
                log.log(
                    lvl,
                    &format!(
                        "内存: 已用 {} GB / 共 {} GB（{}%）",
                        field(&mem, "UsedGB"),
                        field(&mem, "TotalGB"),
                        field(&mem, "UsedPercent")
                    ),
                );
            }
            for d in arr_refs(&snap, "Disks") {
                let pct = d.get("UsedPercent").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let lvl = if pct >= 90.0 { "WARN" } else { "OK" };
                log.log(
                    lvl,
                    &format!(
                        "磁盘 {} {}: 已用 {}%（剩余 {} GB / 共 {} GB）",
                        field(d, "Name"),
                        field(d, "Label"),
                        field(d, "UsedPercent"),
                        field(d, "FreeGB"),
                        field(d, "TotalGB")
                    ),
                );
            }

            log.head("关键服务");
            let mut stopped = 0;
            for sv in arr_refs(&snap, "Services") {
                let status = field(sv, "Status");
                if status != "Running" {
                    stopped += 1;
                }
                let lvl = if status == "Running" { "OK" } else { "WARN" };
                log.log(
                    lvl,
                    &format!(
                        "{:<20} {:<9} {:<8} {}",
                        field(sv, "Name"),
                        status,
                        field(sv, "Start"),
                        field(sv, "Why")
                    ),
                );
            }
            if stopped > 0 {
                log.warn(&format!(
                    "有 {} 个关键服务没在运行（看上面标 WARN 的）。",
                    stopped
                ));
            }

            log.head("占内存最多的进程");
            for proc_item in arr_refs(&snap, "Processes") {
                log.info(&format!(
                    "{:<24} PID {:<7} {:>8} MB",
                    field(proc_item, "Name"),
                    field(proc_item, "Id"),
                    field(proc_item, "MemMB")
                ));
            }

            let events = arr_refs(&snap, "Events");
            log.head(&format!("最近的系统错误/警告（{} 条）", events.len()));
            for e in events {
                log.info(&format!(
                    "{}  [{}] {} (Id={})  {}",
                    field(e, "Time"),
                    field(e, "Level"),
                    field(e, "Provider"),
                    field(e, "Id"),
                    field(e, "Message")
                ));
            }
            for n in arr_refs(&snap, "Notes") {
                let s = text_of(n);
                if !s.is_empty() {
                    log.warn(&s);
                }
            }
            Ok(())
        }
        "monitor-service" => monitor_service(p, ctx, log),
        _ => Err(format!("sys_actions 未处理动作: {}", id)),
    }
}

fn monitor_service(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let name = arg_text(p, "Name", "");
    let action = combo(p, "Action", &["Start", "Stop", "Restart"], 1);
    let dry = arg_bool(p, "DryRun", false);

    if name.is_empty() {
        let msg = "参数「Name」是空的，这个功能需要它 —— 请在界面上填好再运行。";
        log.error(msg);
        return Err(msg.to_string());
    }
    if name.trim().is_empty() {
        log.error("服务名为空。");
        return Err(format!("服务控制失败：{} / {}", name, action));
    }

    let detail = crate::sys::handle(
        "service-detail",
        &json!({ "Name": name.trim() }),
        ctx,
    )
    .unwrap_or(Value::Null);
    let derr = detail.get("Error").and_then(|v| v.as_str()).unwrap_or("");
    if !derr.is_empty() {
        log.error(&format!(
            "找不到服务 {}（用服务名而不是显示名，例如 WinRM / LanmanServer）。",
            name
        ));
        return Err(format!("服务控制失败：{} / {}", name, action));
    }
    let dd = data_ref(&detail);
    let canonical = {
        let n = field(dd, "Name");
        if n.is_empty() {
            name.trim().to_string()
        } else {
            n
        }
    };
    let display = field(dd, "DisplayName");
    let before_state = field(dd, "State");
    let start_type = field(dd, "StartType");

    if dry {
        log.dry("--- 预览模式，不做任何改动 ---");
        log.dry(&format!(
            "服务 {}（{}）当前状态: {}  启动类型: {}",
            canonical, display, before_state, start_type
        ));
        let cmd = if action == "Start" {
            format!("Start-Service -Name {}", canonical)
        } else {
            format!("{}-Service -Name {} -Force", action, canonical)
        };
        log.dry(&format!("将执行: {}", cmd));
        return Ok(());
    }

    let risky = [
        "WinRM",
        "TermService",
        "LanmanServer",
        "RpcSs",
        "EventLog",
        "DcomLaunch",
    ];
    if action != "Start" && risky.iter().any(|r| r.eq_ignore_ascii_case(&canonical)) {
        log.warn(&format!(
            "注意: {} 是远程管理/基础服务，停掉它可能直接断开你的远程会话。",
            canonical
        ));
    }

    if let Err(e) = svc_control(&canonical, &action) {
        log.error(&format!("{} 失败: {}", action, e));
        return Err(format!("服务控制失败：{} / {}", canonical, action));
    }

    // 复核一次真实状态
    std::thread::sleep(std::time::Duration::from_millis(600));
    match svc_query_state_by_name(&canonical) {
        Some(state) => {
            let state_text = svc_state_name(state);
            let lvl = if state_text == "Running" || action == "Stop" {
                "OK"
            } else {
                "WARN"
            };
            log.log(
                lvl,
                &format!("{} 完成: {} → {}", action, before_state, state_text),
            );
        }
        None => log.warn(&format!("{} 已下发（读不回状态）。", action)),
    }
    Ok(())
}

// ---- 服务控制（Win32 SCM）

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

fn svc_open_scm() -> Result<SvcHandle, String> {
    let h = unsafe { OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT) };
    if h == 0 {
        Err(format_error(unsafe { GetLastError() }))
    } else {
        Ok(SvcHandle(h))
    }
}

fn svc_open(scm: &SvcHandle, name: &str, access: u32) -> Result<SvcHandle, String> {
    let w = to_wide(name);
    let h = unsafe { OpenServiceW(scm.0, w.as_ptr(), access) };
    if h == 0 {
        Err(format_error(unsafe { GetLastError() }))
    } else {
        Ok(SvcHandle(h))
    }
}

fn svc_state(h: &SvcHandle) -> Result<u32, String> {
    unsafe {
        let mut st: SERVICE_STATUS_PROCESS = std::mem::zeroed();
        let mut needed: u32 = 0;
        let ok = QueryServiceStatusEx(
            h.0,
            SC_STATUS_PROCESS_INFO,
            &mut st as *mut _ as *mut u8,
            std::mem::size_of::<SERVICE_STATUS_PROCESS>() as u32,
            &mut needed,
        );
        if ok == 0 {
            Err(format_error(GetLastError()))
        } else {
            Ok(st.dwCurrentState)
        }
    }
}

fn svc_state_name(state: u32) -> &'static str {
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

fn svc_wait_state(h: &SvcHandle, target: u32, timeout_ms: u64) -> Result<(), String> {
    let start = std::time::Instant::now();
    loop {
        let st = svc_state(h)?;
        if st == target {
            return Ok(());
        }
        if start.elapsed() >= std::time::Duration::from_millis(timeout_ms) {
            return Err(format!(
                "等待服务进入 {} 状态超时（当前 {}）",
                svc_state_name(target),
                svc_state_name(st)
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

fn svc_start(h: &SvcHandle, name: &str) -> Result<(), String> {
    if unsafe { StartServiceW(h.0, 0, std::ptr::null()) } == 0 {
        let code = unsafe { GetLastError() };
        // ERROR_SERVICE_ALREADY_RUNNING
        if code != 1056 {
            return Err(format!("无法启动服务 {}：{}", name, format_error(code)));
        }
    }
    svc_wait_state(h, SERVICE_RUNNING, 30000)
}

fn svc_stop(h: &SvcHandle, name: &str) -> Result<(), String> {
    if unsafe { ControlService(h.0, SERVICE_CONTROL_STOP, &mut std::mem::zeroed()) } == 0 {
        let code = unsafe { GetLastError() };
        // 1060 服务不存在 / 1061 服务暂时不接受控制 / 1062 服务未启动
        if code != 1060 && code != 1061 && code != 1062 {
            return Err(format!("无法停止服务 {}：{}", name, format_error(code)));
        }
    }
    svc_wait_state(h, SERVICE_STOPPED, 30000)
}

fn svc_control(name: &str, action: &str) -> Result<(), String> {
    let scm = svc_open_scm()?;
    let access = SERVICE_QUERY_STATUS | SERVICE_START | SERVICE_STOP;
    let h = svc_open(&scm, name, access).map_err(|e| format!("无法打开服务 {}：{}", name, e))?;
    let state = svc_state(&h).map_err(|e| format!("查询服务状态失败：{}", e))?;
    match action {
        "Start" => {
            if state == SERVICE_RUNNING {
                return Ok(());
            }
            svc_start(&h, name)
        }
        "Stop" => {
            if state == SERVICE_STOPPED {
                return Ok(());
            }
            svc_stop(&h, name)
        }
        "Restart" => {
            if state != SERVICE_STOPPED {
                svc_stop(&h, name)?;
            }
            svc_start(&h, name)
        }
        other => Err(format!("未知操作：{}", other)),
    }
}

fn svc_query_state_by_name(name: &str) -> Option<u32> {
    let scm = svc_open_scm().ok()?;
    let h = svc_open(&scm, name, SERVICE_QUERY_STATUS).ok()?;
    svc_state(&h).ok()
}

// ---------------------------------------------------------------- 安全与合规

// netapi32 声明（与 security.rs 相同的来宾账户识别方式）
const MAX_PREFERRED_LENGTH: u32 = 0xFFFF_FFFF;
const ERROR_MORE_DATA: u32 = 234;

#[repr(C)]
struct UserInfo1 {
    usri1_name: *mut u16,
    usri1_password: *mut u16,
    usri1_password_age: u32,
    usri1_priv: u32,
    usri1_home_dir: *mut u16,
    usri1_comment: *mut u16,
    usri1_flags: u32,
    usri1_script_path: *mut u16,
}

#[link(name = "netapi32")]
extern "system" {
    fn NetApiBufferFree(buffer: *const c_void) -> u32;
    fn NetUserEnum(
        servername: *const u16,
        level: u32,
        filter: u32,
        bufptr: *mut *mut u8,
        prefmaxlen: u32,
        entriesread: *mut u32,
        totalentries: *mut u32,
        resume_handle: *mut u32,
    ) -> u32;
}

unsafe fn wide_ptr_to_string(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while *p.add(len) != 0 {
        len += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
}

fn sid_bytes_to_text(bytes: &[u8]) -> String {
    if bytes.len() < 8 {
        return String::new();
    }
    let rev = bytes[0];
    let count = bytes[1] as usize;
    let mut auth: u64 = 0;
    for i in 0..6 {
        auth = (auth << 8) | bytes[2 + i] as u64;
    }
    let mut s = format!("S-{}-{}", rev, auth);
    for i in 0..count {
        let off = 8 + i * 4;
        if off + 4 > bytes.len() {
            break;
        }
        let v = u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]]);
        s.push_str(&format!("-{}", v));
    }
    s
}

fn account_sid_text(name: &str) -> Option<String> {
    use windows_sys::Win32::Security::LookupAccountNameW;
    let w = to_wide(name);
    unsafe {
        let mut sid_len: u32 = 0;
        let mut dom_len: u32 = 0;
        let mut sid_use: i32 = 0;
        LookupAccountNameW(
            std::ptr::null(),
            w.as_ptr(),
            std::ptr::null_mut(),
            &mut sid_len,
            std::ptr::null_mut(),
            &mut dom_len,
            &mut sid_use,
        );
        if sid_len == 0 {
            return None;
        }
        let mut words: Vec<u32> = vec![0; (sid_len as usize + 3) / 4];
        let mut dom: Vec<u16> = vec![0; dom_len as usize + 1];
        let mut sid_len2 = (words.len() * 4) as u32;
        let mut dom_len2 = dom.len() as u32;
        let ok = LookupAccountNameW(
            std::ptr::null(),
            w.as_ptr(),
            words.as_mut_ptr() as *mut c_void,
            &mut sid_len2,
            dom.as_mut_ptr(),
            &mut dom_len2,
            &mut sid_use,
        );
        if ok == 0 {
            return None;
        }
        let bytes: Vec<u8> = words.iter().flat_map(|x| x.to_le_bytes()).collect();
        let len = (sid_len2 as usize).min(bytes.len());
        Some(sid_bytes_to_text(&bytes[..len]))
    }
}

fn find_guest_accounts() -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    unsafe {
        let mut resume: u32 = 0;
        loop {
            let mut buf: *mut u8 = std::ptr::null_mut();
            let mut read: u32 = 0;
            let mut total: u32 = 0;
            // FILTER_NORMAL_ACCOUNT = 0x0002
            let st = NetUserEnum(
                std::ptr::null(),
                1,
                0x0002,
                &mut buf,
                MAX_PREFERRED_LENGTH,
                &mut read,
                &mut total,
                &mut resume,
            );
            if st != 0 && st != ERROR_MORE_DATA {
                return out;
            }
            if buf.is_null() {
                break;
            }
            let stride = std::mem::size_of::<UserInfo1>();
            for i in 0..read as usize {
                let u = &*(buf.add(i * stride) as *const UserInfo1);
                let name = wide_ptr_to_string(u.usri1_name);
                if name.is_empty() {
                    continue;
                }
                if let Some(sid) = account_sid_text(&name) {
                    if sid.ends_with("-501") && !out.iter().any(|x| x.eq_ignore_ascii_case(&name)) {
                        out.push(name);
                    }
                }
            }
            NetApiBufferFree(buf as *const c_void);
            if st != ERROR_MORE_DATA {
                break;
            }
        }
    }
    out
}

fn security_group(id: &str, p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    match id {
        "security-audit" => {
            let env = crate::security::handle("audit", &json!({}), ctx).unwrap_or(Value::Null);
            check_env(&env, log)?;
            let list = items(&env);
            let sum = env.get("Summary").cloned().unwrap_or(Value::Null);
            let fail_i = sum.get("Fail").and_then(|v| v.as_i64()).unwrap_or(0);
            log.head("安全基线审计（本地可验证项）");
            let lvl = if fail_i > 0 { "WARN" } else { "OK" };
            log.log(
                lvl,
                &format!(
                    "共 {} 项: 通过 {}  警告 {}  不合格 {}  无法判断 {}（其中 {} 项可一键修复）",
                    field(&sum, "Total"),
                    field(&sum, "Ok"),
                    field(&sum, "Warn"),
                    field(&sum, "Fail"),
                    field(&sum, "Unknown"),
                    field(&sum, "Fixable")
                ),
            );
            for it in &list {
                let status = field(it, "Status");
                if status == "OK" {
                    continue;
                }
                let tag = match status.as_str() {
                    "Fail" => "不合格",
                    "Warn" => "警告",
                    _ => "未知",
                };
                log.warn(&format!("[{}] {}", tag, field(it, "Title")));
                let detail = field(it, "Detail");
                if !detail.is_empty() {
                    log.info(&format!("     证据: {}", detail));
                }
                let advice = field(it, "Advice");
                if !advice.is_empty() {
                    log.info(&format!("     建议: {}", advice));
                }
                let fix = field(it, "Fix");
                if !fix.is_empty() {
                    log.info(&format!("     可修复: 动作里用 security-fix 选 {}", fix));
                }
            }
            log.info("（通过项已省略；要看全部请跑 GUI 的「安全」页。）");
            Ok(())
        }
        "security-fix" => security_fix(p, ctx, log),
        _ => Err(format!("sys_actions 未处理动作: {}", id)),
    }
}

fn security_fix(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let fix_id = combo(
        p,
        "Fix",
        &[
            "firewall",
            "defender-rt",
            "smbv1",
            "guest",
            "rdp-nla",
            "password-policy",
        ],
        1,
    );
    let dry = arg_bool(p, "DryRun", false);

    match fix_id.as_str() {
        "firewall" => {
            if dry {
                log.dry("--- 预览模式，不做任何改动 ---");
                log.dry("将执行: Set-NetFirewallProfile -Profile Domain,Private,Public -Enabled True");
                return Ok(());
            }
            match enable_firewall_all_profiles() {
                Ok(()) => log.ok("已把三个防火墙配置文件都打开。"),
                Err(e) => log.error(&format!("设置失败: {}", e)),
            }
            Ok(())
        }
        "defender-rt" => {
            if dry {
                log.dry("--- 预览模式，不做任何改动 ---");
                log.dry("将执行: Set-MpPreference -DisableRealtimeMonitoring $false");
                return Ok(());
            }
            match enable_defender_realtime() {
                Ok(()) => log.ok("已打开 Defender 实时保护。"),
                Err(e) => log.error(&format!("设置失败: {}", e)),
            }
            Ok(())
        }
        "smbv1" => {
            if dry {
                log.dry("--- 预览模式，不做任何改动 ---");
                log.dry("将执行: Set-SmbServerConfiguration -EnableSMB1Protocol $false -Force");
                log.dry("注意：彻底生效需要重启；老旧的扫描仪/NAS 可能依赖 SMBv1，关之前先确认。");
                return Ok(());
            }
            match disable_smbv1() {
                Ok(()) => log.ok("已关闭 SMBv1 服务端协议（重启后彻底生效）。"),
                Err(e) => log.error(&format!("设置失败: {}", e)),
            }
            Ok(())
        }
        "guest" => {
            if dry {
                log.dry("--- 预览模式，不做任何改动 ---");
                log.dry("将执行: Disable-LocalUser（SID 以 -501 结尾的来宾账户）");
                return Ok(());
            }
            let names = find_guest_accounts();
            if names.is_empty() {
                log.warn("本机没有来宾账户，无需处理。");
                return Ok(());
            }
            let mut disabled: Vec<String> = Vec::new();
            for n in &names {
                let env = crate::sys::handle(
                    "account-update",
                    &json!({ "Name": n, "Enabled": "false", "DryRun": false }),
                    ctx,
                )
                .unwrap_or(Value::Null);
                let err = env.get("Error").and_then(|v| v.as_str()).unwrap_or("");
                if !err.is_empty() {
                    log.error(&format!("设置失败: {}", err));
                    return Ok(());
                }
                disabled.push(n.clone());
            }
            log.ok(&format!("已禁用来宾账户: {}", disabled.join("、")));
            Ok(())
        }
        "rdp-nla" => {
            let path = r"HKLM:\SYSTEM\CurrentControlSet\Control\Terminal Server\WinStations\RDP-Tcp";
            if dry {
                log.dry("--- 预览模式，不做任何改动 ---");
                log.dry(&format!(
                    "将把 {} 的 UserAuthentication 设为 1（强制 NLA）",
                    path
                ));
                return Ok(());
            }
            match enable_rdp_nla() {
                Ok(old) => log.ok(&format!("已开启 RDP 的 NLA（原值 {} → 1）。", old)),
                Err(e) => log.error(&format!("设置失败: {}", e)),
            }
            Ok(())
        }
        "password-policy" => {
            const SECPOL_INF: &str = "[Unicode]\r\nUnicode=yes\r\n[System Access]\r\nMinimumPasswordLength = 8\r\nPasswordComplexity = 1\r\nLockoutBadCount = 5\r\nLockoutDuration = 15\r\nResetLockoutCount = 15\r\n[Version]\r\nsignature=\"$CHICAGO$\"\r\nRevision=1\r\n";
            if dry {
                log.dry("--- 预览模式，不做任何改动 ---");
                log.dry("将导出并应用以下本地安全策略（只动 System Access 这一区，不碰别的）:");
                for l in SECPOL_INF.lines() {
                    log.dry(&format!("    {}", l));
                }
                log.dry("说明：锁定 5 次失败 → 锁 15 分钟（**必须带上 LockoutDuration，否则 Windows 的默认是\"锁到管理员解锁\"**，单管理员机器上会把自己关在门外）。");
                log.dry("注意：域机器上本地策略会被域策略覆盖。");
                return Ok(());
            }
            match apply_password_policy(SECPOL_INF) {
                Ok(()) => log.ok("已应用：最小密码长度 8、启用复杂度、失败 5 次锁定。"),
                Err(e) => log.error(&format!("设置失败: {}", e)),
            }
            Ok(())
        }
        other => {
            log.warn(&format!(
                "检查项 {} 不在可自动修复的白名单里 —— 请按建议人工处理。",
                other
            ));
            Ok(())
        }
    }
}

fn enable_firewall_all_profiles() -> Result<(), String> {
    let out = scm_sys::process::run(
        "netsh",
        &["advfirewall", "set", "allprofiles", "state", "on"],
        None,
        30000,
    );
    if out.timed_out {
        return Err("netsh 执行超时".to_string());
    }
    if out.code == Some(0) {
        Ok(())
    } else {
        let code = out
            .code
            .map(|c| c.to_string())
            .unwrap_or_else(|| "未知".to_string());
        let msg = out.combined();
        if msg.trim().is_empty() {
            Err(format!("netsh 退出码 {}", code))
        } else {
            Err(format!("netsh 退出码 {}：{}", code, msg.trim()))
        }
    }
}

fn enable_defender_realtime() -> Result<(), String> {
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE};
    use winreg::RegKey;
    let hk = RegKey::predef(HKEY_LOCAL_MACHINE);
    let (key, _) = hk
        .create_subkey("SOFTWARE\\Microsoft\\Windows Defender\\Real-Time Protection")
        .map_err(|e| e.to_string())?;
    key.set_value("DisableRealtimeMonitoring", &0u32)
        .map_err(|e| e.to_string())?;
    if let Ok(pol) = hk.open_subkey_with_flags(
        "SOFTWARE\\Policies\\Microsoft\\Windows Defender\\Real-Time Protection",
        KEY_READ | KEY_SET_VALUE,
    ) {
        if pol.get_value::<u32, _>("DisableRealtimeMonitoring").is_ok() {
            let _ = pol.set_value("DisableRealtimeMonitoring", &0u32);
        }
    }
    Ok(())
}

fn disable_smbv1() -> Result<(), String> {
    use winreg::enums::HKEY_LOCAL_MACHINE;
    use winreg::RegKey;
    let hk = RegKey::predef(HKEY_LOCAL_MACHINE);
    let (key, _) = hk
        .create_subkey("SYSTEM\\CurrentControlSet\\Services\\LanmanServer\\Parameters")
        .map_err(|e| e.to_string())?;
    key.set_value("SMB1", &0u32).map_err(|e| e.to_string())?;
    Ok(())
}

fn enable_rdp_nla() -> Result<String, String> {
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WRITE};
    use winreg::RegKey;
    let hk = RegKey::predef(HKEY_LOCAL_MACHINE);
    let path = r"SYSTEM\CurrentControlSet\Control\Terminal Server\WinStations\RDP-Tcp";
    let key = hk
        .open_subkey_with_flags(path, KEY_READ | KEY_WRITE)
        .map_err(|e| e.to_string())?;
    let old = key
        .get_value::<u32, _>("UserAuthentication")
        .map(|v| v.to_string())
        .unwrap_or_else(|_| "未知".to_string());
    key.set_value("UserAuthentication", &1u32)
        .map_err(|e| e.to_string())?;
    Ok(old)
}

fn apply_password_policy(body: &str) -> Result<(), String> {
    let stamp = chrono::Local::now().format("%Y%m%d%H%M%S").to_string();
    let dir = std::env::temp_dir();
    let inf = dir.join(format!("scm-secpol-set-{}.inf", stamp));
    let db = dir.join(format!("scm-secpol-set-{}.sdb", stamp));
    if let Err(e) = std::fs::write(&inf, body.as_bytes()) {
        return Err(e.to_string());
    }
    let win = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_string());
    let candidate = format!("{}\\System32\\secedit.exe", win);
    let exe = if std::path::Path::new(&candidate).exists() {
        candidate
    } else {
        "secedit.exe".to_string()
    };
    let db_s = db.to_string_lossy().into_owned();
    let inf_s = inf.to_string_lossy().into_owned();
    let out = scm_sys::process::run(
        &exe,
        &[
            "/configure",
            "/db",
            &db_s,
            "/cfg",
            &inf_s,
            "/areas",
            "SECURITYPOLICY",
            "/quiet",
        ],
        None,
        60000,
    );
    let _ = std::fs::remove_file(&inf);
    let _ = std::fs::remove_file(&db);
    if out.timed_out {
        return Err("secedit 执行超时".to_string());
    }
    match out.code {
        Some(0) => Ok(()),
        Some(c) => Err(format!("secedit 返回退出码 {}。", c)),
        None => Err("secedit 返回退出码 未知。".to_string()),
    }
}

// ---------------------------------------------------------------- Windows 更新

fn update_group(id: &str, p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    match id {
        "update-check" => {
            let env = call_sys("update-list", &json!({}), ctx, log)?;
            let d = data_ref(&env);
            let auto = d.get("Auto").cloned().unwrap_or(Value::Null);
            let list = items(&env);
            log.head("Windows Update");
            log.info(&format!(
                "自动更新：{} · 服务 {}",
                field(&auto, "Text"),
                field(&auto, "Service")
            ));
            log.ok(&format!(
                "检查用时 {} 秒，可用更新 {} 个",
                field(d, "Seconds"),
                list.len()
            ));
            for u in &list {
                log.info(&format!(
                    "  [{}] {}  {}  {} MB",
                    field(u, "Index"),
                    field(u, "Title"),
                    field(u, "Kb"),
                    field(u, "SizeMB")
                ));
            }
            let err = field(d, "Error");
            if !err.is_empty() {
                log.error(&err);
                return Err(err);
            }
            Ok(())
        }
        "update-install" => {
            let raw = arg_text(p, "Indexes", "");
            let all = arg_bool(p, "All", false);
            let dry = arg_bool(p, "DryRun", false);
            if split_tokens(&raw).is_empty() && !all {
                let msg = "没有选中更新：填编号，或勾上「安装全部」";
                log.error(msg);
                return Err(msg.to_string());
            }
            let env = call_sys(
                "update-install",
                &json!({ "Indexes": raw, "All": all, "DryRun": dry }),
                ctx,
                log,
            )?;
            log.head("更新安装结果");
            if dry {
                log.dry("[预览] 将下载并安装选中的更新（没有实际改动）");
            }
            for r in items(&env) {
                let code = r.get("ResultCode").and_then(|v| v.as_i64()).unwrap_or(0);
                let lvl = if code == 2 || code == 3 { "OK" } else { "ERROR" };
                log.log(
                    lvl,
                    &format!("  {} → {}", field(&r, "Title"), field(&r, "Text")),
                );
            }
            Ok(())
        }
        "update-history" => {
            let env = call_sys("update-history", &json!({ "Max": 30 }), ctx, log)?;
            let rows = items(&env);
            log.head("已安装更新");
            for r in &rows {
                log.info(&format!(
                    "  {}  {}  {}",
                    field(r, "Kb"),
                    field(r, "InstalledOn"),
                    field(r, "Description")
                ));
            }
            if rows.is_empty() {
                log.warn("没有读到更新记录");
            }
            Ok(())
        }
        "update-auto" => {
            let mode = combo(p, "Mode", &["auto", "manual", "notify", "off"], 1);
            let dry = arg_bool(p, "DryRun", false);
            let env = call_sys(
                "update-auto",
                &json!({ "AutoMode": mode, "DryRun": dry }),
                ctx,
                log,
            )?;
            if dry {
                let (no, opt) = match mode.as_str() {
                    "auto" => (0, 4),
                    "manual" => (0, 3),
                    "notify" => (0, 2),
                    _ => (1, 1),
                };
                log.dry(&format!(
                    "[预览] 自动更新将设为：{}（NoAutoUpdate={} / AUOptions={}）",
                    mode, no, opt
                ));
            } else {
                let d = data_ref(&env);
                log.ok(&format!("自动更新已设为：{}（{}）", mode, field(d, "Text")));
            }
            Ok(())
        }
        _ => Err(format!("sys_actions 未处理动作: {}", id)),
    }
}

// ---------------------------------------------------------------- 网络配置

fn net_group(id: &str, p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    match id {
        "net-status" => {
            let env = call_sys("network-list", &json!({}), ctx, log)?;
            let d = data_ref(&env);
            log.head(&format!("网络状态 · {}", field(d, "Hostname")));
            for a in items(&env) {
                log.info(&format!(
                    "{}（ifIndex {}）：{} / {} / IP {} / 网关 {} / DNS {} / DHCP {}",
                    field(&a, "Name"),
                    field(&a, "ifIndex"),
                    field(&a, "Status"),
                    field(&a, "LinkSpeed"),
                    field(&a, "Ip"),
                    field(&a, "Gateway"),
                    field(&a, "Dns"),
                    field(&a, "Dhcp")
                ));
            }
            for r in arr_refs(d, "Routes") {
                log.info(&format!(
                    "默认路由：ifIndex {} → {}（metric {}）",
                    field(r, "IfIndex"),
                    field(r, "NextHop"),
                    field(r, "Metric")
                ));
            }
            Ok(())
        }
        "net-set-ip" => {
            let adapter = arg_text(p, "Adapter", "");
            let dhcp = arg_bool(p, "Dhcp", false);
            let ip = arg_text(p, "Ip", "");
            let prefix = try_int(p, "PrefixLength", 24);
            let gateway = arg_text(p, "Gateway", "");
            let dns = arg_text(p, "Dns", "");
            let dry = arg_bool(p, "DryRun", false);
            if !dry {
                if dhcp {
                    log.step(&format!("把 {} 切到 DHCP…", adapter));
                } else {
                    log.step(&format!("把 {} 设为 {}/{}…", adapter, ip, prefix));
                }
            }
            let env = call_sys(
                "network-set",
                &json!({
                    "Adapter": adapter,
                    "Dhcp": dhcp,
                    "Ip": ip,
                    "PrefixLength": prefix,
                    "Gateway": gateway,
                    "Dns": dns,
                    "DryRun": dry,
                }),
                ctx,
                log,
            )?;
            let d = data_ref(&env);
            if dry {
                let adapter_name = {
                    let n = field(d, "Adapter");
                    if n.is_empty() {
                        adapter.clone()
                    } else {
                        n
                    }
                };
                let if_index = arr_refs(d, "Before")
                    .first()
                    .map(|b| field(b, "ifIndex"))
                    .unwrap_or_default();
                log.dry(&format!(
                    "[预览] 网卡 {}（ifIndex {}）",
                    adapter_name, if_index
                ));
                if dhcp {
                    log.dry("  将切换为 DHCP（自动获取 IP 与 DNS）");
                } else {
                    let gw = if gateway.is_empty() {
                        "（无）".to_string()
                    } else {
                        gateway.clone()
                    };
                    log.dry(&format!("  将设为 {}/{}，网关 {}", ip, prefix, gw));
                    let dns_list = split_tokens(&dns);
                    if !dns_list.is_empty() {
                        log.dry(&format!("  DNS：{}", dns_list.join(", ")));
                    }
                }
            } else {
                for x in arr_refs(d, "After") {
                    log.ok(&format!(
                        "  现在：{} / IP {} / 网关 {} / DNS {} / DHCP {}",
                        field(x, "Name"),
                        field(x, "Ip"),
                        field(x, "Gateway"),
                        field(x, "Dns"),
                        field(x, "Dhcp")
                    ));
                }
            }
            Ok(())
        }
        "net-adapter" => {
            let adapter = arg_text(p, "Adapter", "");
            let action = combo(p, "Action", &["enable", "disable", "restart"], 3);
            let dry = arg_bool(p, "DryRun", false);
            let env = call_sys(
                "network-adapter",
                &json!({ "Adapter": adapter, "Action": action, "DryRun": dry }),
                ctx,
                log,
            )?;
            let _ = env;
            if dry {
                log.dry(&format!("[预览] 网卡 {} → {}", adapter, action));
            } else {
                log.ok(&format!("网卡 {} → {} 完成", adapter, action));
            }
            Ok(())
        }
        "net-dns-test" => {
            let name = arg_text(p, "Name", "");
            let server = arg_text(p, "Server", "");
            let env = call_sys(
                "network-dns",
                &json!({ "Name": name, "Server": server }),
                ctx,
                log,
            )?;
            let d = data_ref(&env);
            log.head("DNS 解析");
            for x in items(&env) {
                log.info(&format!(
                    "{}  {}  {}  TTL {}",
                    field(&x, "Name"),
                    field(&x, "Type"),
                    field(&x, "Value"),
                    field(&x, "Ttl")
                ));
            }
            log.ok(&format!("用时 {} ms", field(d, "Ms")));
            Ok(())
        }
        "net-routes" => {
            let env = call_sys("network-routes", &json!({ "Max": 60 }), ctx, log)?;
            log.head("路由表");
            for r in items(&env) {
                log.info(&format!(
                    "{:<20} {:<16} {:<16} metric {}",
                    field(&r, "Destination"),
                    field(&r, "NextHop"),
                    field(&r, "Interface"),
                    field(&r, "Metric")
                ));
            }
            Ok(())
        }
        _ => Err(format!("sys_actions 未处理动作: {}", id)),
    }
}

// ---------------------------------------------------------------- 本地账户

fn account_group(id: &str, p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    match id {
        "account-status" => {
            let env = call_sys("account-list", &json!({}), ctx, log)?;
            let d = data_ref(&env);
            log.head(&format!("本地用户 · {}", field(d, "Computer")));
            for u in items(&env) {
                log.info(&format!(
                    "{:<20} 启用={:<5} 最近={:<18} 组={}",
                    field(&u, "Name"),
                    field(&u, "Enabled"),
                    field(&u, "LastLogon"),
                    field(&u, "Groups")
                ));
            }
            log.info(&format!(
                "管理员组成员：{}",
                join_text_list(d, "Admins", ", ")
            ));
            log.info(&format!(
                "远程桌面用户：{}",
                join_text_list(d, "RdpUsers", ", ")
            ));
            Ok(())
        }
        "account-groups" => {
            let env = call_sys("account-groups", &json!({}), ctx, log)?;
            log.head("本地组");
            for g in items(&env) {
                log.info(&format!(
                    "{:<28} {:>3} 人：{}",
                    field(&g, "Name"),
                    field(&g, "Count"),
                    field(&g, "Members")
                ));
            }
            Ok(())
        }
        "account-add" => {
            let name = arg_text(p, "Name", "");
            let password = arg_text(p, "Password", "");
            let description = arg_text(p, "Description", "");
            let groups = arg_text(p, "Groups", "");
            let dry = arg_bool(p, "DryRun", false);
            let group_list = split_names(&groups);
            let env = call_sys(
                "account-add",
                &json!({
                    "Name": name,
                    "Password": password,
                    "Description": description,
                    "Groups": groups,
                    "DryRun": dry,
                }),
                ctx,
                log,
            )?;
            let _ = env;
            if dry {
                let desc = if description.is_empty() {
                    "无".to_string()
                } else {
                    description.clone()
                };
                let gl = if group_list.is_empty() {
                    "无".to_string()
                } else {
                    group_list.join(", ")
                };
                log.dry(&format!(
                    "[预览] 将创建用户 {}（描述：{}），并加入组：{}",
                    name, desc, gl
                ));
            } else {
                log.ok(&format!("已创建用户：{}", name));
                for g in &group_list {
                    log.ok(&format!("  已加入组：{}", g));
                }
            }
            Ok(())
        }
        "account-update" => {
            let name = arg_text(p, "Name", "");
            let enabled = tri_bool(p, "Enabled");
            let password = arg_text(p, "Password", "");
            let description = arg_text(p, "Description", "");
            let groups = arg_text(p, "Groups", "");
            let dry = arg_bool(p, "DryRun", false);
            let env = call_sys(
                "account-update",
                &json!({
                    "Name": name,
                    "Enabled": enabled,
                    "Password": password,
                    "Description": description,
                    "Groups": groups,
                    "DryRun": dry,
                }),
                ctx,
                log,
            )?;
            let _ = env;
            if dry {
                let mut what: Vec<String> = Vec::new();
                if !enabled.is_empty() {
                    what.push(format!("启用状态 → {}", enabled));
                }
                if !password.is_empty() {
                    what.push("重设密码".to_string());
                }
                if !description.is_empty() {
                    what.push("改描述".to_string());
                }
                if !groups.is_empty() {
                    what.push(format!("组成员 → {}", groups));
                }
                log.dry(&format!("[预览] 用户 {}：{}", name, what.join("；")));
            } else {
                if enabled == "true" {
                    log.ok(&format!("已启用用户：{}", name));
                } else if enabled == "false" {
                    log.ok(&format!("已禁用用户：{}", name));
                }
                if !password.is_empty() {
                    log.ok(&format!("已重设密码：{}", name));
                }
                if !description.is_empty() {
                    log.ok("已更新描述");
                }
                if !groups.is_empty() {
                    log.ok(&format!("组成员已更新：{}", name));
                }
            }
            Ok(())
        }
        "account-remove" => {
            let name = arg_text(p, "Name", "");
            let dry = arg_bool(p, "DryRun", false);
            let env = call_sys(
                "account-remove",
                &json!({ "Name": name, "DryRun": dry }),
                ctx,
                log,
            )?;
            let _ = env;
            if dry {
                log.dry(&format!("[预览] 将删除用户：{}", name));
            } else {
                log.ok(&format!("已删除用户：{}", name));
            }
            Ok(())
        }
        "session-list" => {
            let env = call_sys("session-list", &json!({}), ctx, log)?;
            let rows = items(&env);
            log.head("登录会话");
            for s in &rows {
                log.info(&format!(
                    "{} / 会话 {} / ID {} / {} / 空闲 {}",
                    field(s, "User"),
                    field(s, "Session"),
                    field(s, "Id"),
                    field(s, "State"),
                    field(s, "Idle")
                ));
            }
            if rows.is_empty() {
                log.warn("没有读到登录会话");
            }
            Ok(())
        }
        _ => Err(format!("sys_actions 未处理动作: {}", id)),
    }
}

// ---------------------------------------------------------------- 服务管理

fn service_group(id: &str, p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    match id {
        "service-status" => {
            let filter = arg_text(p, "Filter", "");
            let env = call_sys("service-list", &json!({ "Filter": filter }), ctx, log)?;
            let rows = items(&env);
            log.head(&format!("服务 · {} 条", rows.len()));
            for s in &rows {
                log.info(&format!(
                    "{:<40} {:<10} {:<10} {}",
                    field(s, "Name"),
                    field(s, "State"),
                    field(s, "StartMode"),
                    field(s, "DisplayName")
                ));
            }
            Ok(())
        }
        "service-action" => {
            let names = arg_text(p, "Names", "");
            let action = combo(
                p,
                "Action",
                &["start", "stop", "restart", "pause", "resume"],
                3,
            );
            let dry = arg_bool(p, "DryRun", false);
            let env = call_sys(
                "service-action",
                &json!({ "Names": names, "Action": action, "DryRun": dry }),
                ctx,
                log,
            )?;
            for it in items(&env) {
                let name = field(&it, "Name");
                let msg = field(&it, "Message");
                let state = field(&it, "State");
                let ok = it.get("Ok").and_then(|v| v.as_bool()).unwrap_or(false);
                if dry {
                    if ok {
                        log.dry(&format!("[预览] {} → {}", name, action));
                    } else if msg == "服务不存在" {
                        log.error(&format!("服务不存在：{}", name));
                    } else {
                        log.error(&format!("{}：{}", name, msg));
                    }
                } else if ok {
                    if msg.is_empty() {
                        log.ok(&format!("{} → {}（现在 {}）", name, action, state));
                    } else {
                        log.info(&format!("{}：{}（现在 {}）", name, msg, state));
                    }
                } else if msg == "服务不存在" {
                    log.error(&format!("服务不存在：{}", name));
                } else {
                    log.error(&format!("{} {} 失败：{}", action, name, msg));
                }
            }
            Ok(())
        }
        "service-startup" => {
            let names = arg_text(p, "Names", "");
            let mode = combo(p, "Mode", &["auto", "delayed", "manual", "disabled"], 1);
            let dry = arg_bool(p, "DryRun", false);
            let env = call_sys(
                "service-startup",
                &json!({ "Names": names, "Mode": mode, "DryRun": dry }),
                ctx,
                log,
            )?;
            let _ = env;
            for n in split_names(&names) {
                if dry {
                    log.dry(&format!("[预览] {} 启动类型 → {}", n, mode));
                } else {
                    log.ok(&format!("{} 启动类型 → {}", n, mode));
                }
            }
            Ok(())
        }
        "service-recovery" => {
            let names = arg_text(p, "Names", "");
            let rm = try_int(p, "RestartMinutes", 1).max(1);
            let rd = try_int(p, "ResetDays", 1).max(1);
            let dry = arg_bool(p, "DryRun", false);
            let env = call_sys(
                "service-recovery",
                &json!({
                    "Names": names,
                    "RestartMinutes": rm,
                    "ResetDays": rd,
                    "DryRun": dry,
                }),
                ctx,
                log,
            )?;
            let _ = env;
            for n in split_names(&names) {
                if dry {
                    log.dry(&format!(
                        "[预览] {} 失败恢复：{} 分钟内重启，{} 天后重置计数",
                        n, rm, rd
                    ));
                } else {
                    log.ok(&format!(
                        "{} 失败恢复已设置（重启 / {} 分钟，{} 天重置）",
                        n, rm, rd
                    ));
                }
            }
            Ok(())
        }
        "service-detail" => {
            let name = arg_text(p, "Name", "");
            let env = call_sys("service-detail", &json!({ "Name": name }), ctx, log)?;
            let d = data_ref(&env);
            log.head(&format!("服务 · {}", field(d, "Name")));
            log.info(&format!("显示名：{}", field(d, "DisplayName")));
            log.info(&format!(
                "状态：{} / 启动类型：{} / 账户：{}",
                field(d, "State"),
                field(d, "StartType"),
                field(d, "Account")
            ));
            log.info(&format!("路径：{}", field(d, "PathName")));
            log.info(&format!("依赖：{}", field(d, "DependsOn")));
            log.info(&format!("被依赖：{}", field(d, "Dependents")));
            log.info(&format!("失败策略：{}", field(d, "Failure")));
            Ok(())
        }
        _ => Err(format!("sys_actions 未处理动作: {}", id)),
    }
}

// ---------------------------------------------------------------- 防火墙

fn firewall_group(id: &str, p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    match id {
        "firewall-status" => {
            let direction = combo(p, "Direction", &["Inbound", "Outbound", "All"], 1);
            let filter = arg_text(p, "Filter", "");
            let env = call_sys(
                "firewall-list",
                &json!({ "Direction": direction, "Filter": filter }),
                ctx,
                log,
            )?;
            let rows = items(&env);
            let d = data_ref(&env);
            log.head(&format!("防火墙规则 · {} 条", rows.len()));
            for r in &rows {
                let enabled = r.get("Enabled").and_then(|v| v.as_bool()).unwrap_or(false);
                log.info(&format!(
                    "{:<5} {:<45} {:<6} {:<6} {}",
                    if enabled { "开" } else { "关" },
                    field(r, "DisplayName"),
                    field(r, "Action"),
                    field(r, "Protocol"),
                    field(r, "LocalPort")
                ));
            }
            for pr in arr_refs(d, "Profiles") {
                let en = pr.get("Enabled").and_then(|v| v.as_bool()).unwrap_or(false);
                log.info(&format!(
                    "配置文件 {}：启用={} 入站默认={}",
                    field(pr, "Name"),
                    bool_text(en),
                    field(pr, "Inbound")
                ));
            }
            Ok(())
        }
        "firewall-open-port" => {
            let name = arg_text(p, "Name", "");
            let port = arg_text(p, "Port", "");
            let proto = combo(p, "Protocol", &["TCP", "UDP"], 1);
            let rule_action = combo(p, "RuleAction", &["Allow", "Block"], 1);
            let profile = combo(p, "Profile", &["Any", "Domain", "Private", "Public"], 1);
            let remote = arg_text(p, "RemoteAddress", "Any");
            let dry = arg_bool(p, "DryRun", false);
            let env = call_sys(
                "firewall-port",
                &json!({
                    "Name": name,
                    "Port": port,
                    "Protocol": proto,
                    "RuleAction": rule_action,
                    "Profile": profile,
                    "RemoteAddress": remote,
                    "DryRun": dry,
                }),
                ctx,
                log,
            )?;
            let _ = env;
            let ports = split_tokens(&port).join(",");
            if dry {
                log.dry(&format!(
                    "[预览] 新建入站规则「{}」：{} {} → {}（配置文件 {}，来源 {}）",
                    name, proto, ports, rule_action, profile, remote
                ));
            } else {
                log.ok(&format!(
                    "已新建入站规则「{}」：{} {} → {}",
                    name, proto, ports, rule_action
                ));
            }
            Ok(())
        }
        "firewall-toggle" => {
            let name = arg_text(p, "Name", "");
            let enabled = match p.get("Enabled") {
                Some(Value::String(s)) if s.trim().parse::<i64>().is_err() => matches!(
                    s.trim().to_ascii_lowercase().as_str(),
                    "true" | "1" | "启用" | "enable" | "enabled" | "on" | "yes"
                ),
                _ => ps_int(p, "Enabled") == 1,
            };
            let dry = arg_bool(p, "DryRun", false);
            let env = call_sys(
                "firewall-toggle",
                &json!({ "Name": name, "Enabled": enabled, "DryRun": dry }),
                ctx,
                log,
            )?;
            let _ = env;
            if dry {
                log.dry(&format!(
                    "[预览] 规则「{}」→ {}",
                    name,
                    if enabled { "启用" } else { "禁用" }
                ));
            } else {
                log.ok(&format!(
                    "规则「{}」现在：{}",
                    name,
                    if enabled { "True" } else { "False" }
                ));
            }
            Ok(())
        }
        "firewall-remove" => {
            let name = arg_text(p, "Name", "");
            let dry = arg_bool(p, "DryRun", false);
            let env = call_sys(
                "firewall-remove",
                &json!({ "Name": name, "DryRun": dry }),
                ctx,
                log,
            )?;
            let _ = env;
            if dry {
                log.dry(&format!("[预览] 删除规则「{}」", name));
            } else {
                log.ok(&format!("已删除规则：{}", name));
            }
            Ok(())
        }
        _ => Err(format!("sys_actions 未处理动作: {}", id)),
    }
}

// ---------------------------------------------------------------- 存储与备份

fn storage_group(id: &str, p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    match id {
        "storage-status" => {
            let env = call_sys("storage-list", &json!({}), ctx, log)?;
            let d = data_ref(&env);
            log.head("磁盘与卷");
            for disk in items(&env) {
                log.info(&format!(
                    "磁盘 {}: {} / {} GB / {} / {} / {}",
                    field(&disk, "Number"),
                    field(&disk, "FriendlyName"),
                    field(&disk, "SizeGB"),
                    field(&disk, "PartitionStyle"),
                    field(&disk, "HealthStatus"),
                    field(&disk, "BusType")
                ));
            }
            for v in arr_refs(d, "Volumes") {
                log.info(&format!(
                    "卷 {}: {} / {} / {} GB（可用 {} GB，{}%）",
                    field(v, "DriveLetter"),
                    field(v, "Label"),
                    field(v, "FileSystem"),
                    field(v, "SizeGB"),
                    field(v, "FreeGB"),
                    field(v, "FreePercent")
                ));
            }
            log.info(&format!("卷影副本：{} 个", field(d, "Snapshots")));
            Ok(())
        }
        "storage-extend" => {
            let drive = arg_text(p, "DriveLetter", "");
            let letter = normalize_letter(&drive);
            let dry = arg_bool(p, "DryRun", false);
            let env = call_sys(
                "storage-volume",
                &json!({ "VolumeAction": "extend", "DriveLetter": drive, "DryRun": dry }),
                ctx,
                log,
            )?;
            let _ = env;
            if dry {
                log.dry(&format!("[预览] 将扩展卷 {}:", letter));
            } else {
                log.ok(&format!("{}: 已扩展", letter));
            }
            Ok(())
        }
        "storage-format" => {
            let drive = arg_text(p, "DriveLetter", "");
            let letter = normalize_letter(&drive);
            let fs = combo(p, "FileSystem", &["NTFS", "ReFS", "exFAT"], 1);
            let label = arg_text(p, "Label", "");
            let dry = arg_bool(p, "DryRun", false);
            let env = call_sys(
                "storage-volume",
                &json!({
                    "VolumeAction": "format",
                    "DriveLetter": drive,
                    "FileSystem": fs,
                    "Label": label,
                    "DryRun": dry,
                }),
                ctx,
                log,
            )?;
            let _ = env;
            let suffix = if label.is_empty() {
                String::new()
            } else {
                format!("，卷标 {}", label)
            };
            if dry {
                log.dry(&format!(
                    "[预览] 将格式化 {}: 为 {}{} —— 卷上的数据会全部丢失",
                    letter, fs, suffix
                ));
            } else {
                log.ok(&format!("已格式化 {}: 为 {}", letter, fs));
            }
            Ok(())
        }
        "storage-init" => {
            let n = try_int(p, "DiskNumber", -1);
            let dry = arg_bool(p, "DryRun", false);
            let env = call_sys(
                "storage-volume",
                &json!({ "VolumeAction": "initialize", "DiskNumber": n, "DryRun": dry }),
                ctx,
                log,
            )?;
            let _ = env;
            if dry {
                log.dry(&format!("[预览] 将把磁盘 {} 初始化为 GPT", n));
            } else {
                log.ok(&format!("磁盘 {} 已初始化为 GPT", n));
            }
            Ok(())
        }
        "storage-cleanup" => {
            let days = try_int(p, "OlderThanDays", 1);
            let dry = arg_bool(p, "DryRun", false);
            let env = call_sys(
                "storage-cleanup",
                &json!({ "OlderThanDays": days, "DryRun": dry }),
                ctx,
                log,
            )?;
            let d = data_ref(&env);
            if dry {
                log.dry(&format!(
                    "[预览] 将删除 {} 个临时文件，约 {} MB",
                    field(d, "Removed"),
                    field(d, "MB")
                ));
            } else {
                log.ok(&format!(
                    "已清理 {} 个临时文件，释放约 {} MB",
                    field(d, "Removed"),
                    field(d, "MB")
                ));
            }
            Ok(())
        }
        "vss-list" => {
            let env = call_sys("vss-list", &json!({}), ctx, log)?;
            let rows = items(&env);
            log.head(&format!("卷影副本 · {} 个", rows.len()));
            for s in &rows {
                log.info(&format!(
                    "{}  {}  {}",
                    field(s, "Created"),
                    field(s, "Volume"),
                    field(s, "Device")
                ));
            }
            Ok(())
        }
        "vss-create" => {
            let raw = arg_text(p, "Volume", "");
            let volume = if raw.trim().is_empty() {
                "C:\\".to_string()
            } else {
                raw
            };
            let dry = arg_bool(p, "DryRun", false);
            let env = call_sys(
                "vss-create",
                &json!({ "Volume": volume, "DryRun": dry }),
                ctx,
                log,
            )?;
            let _ = env;
            if dry {
                log.dry(&format!("[预览] 将为 {} 创建卷影副本", volume));
            } else {
                log.ok("已创建卷影副本");
            }
            Ok(())
        }
        "vss-remove" => {
            let shadow_id = arg_text(p, "ShadowId", "");
            let dry = arg_bool(p, "DryRun", false);
            let env = call_sys(
                "vss-remove",
                &json!({ "ShadowId": shadow_id, "DryRun": dry }),
                ctx,
                log,
            )?;
            let _ = env;
            if dry {
                log.dry(&format!("[预览] 将删除卷影副本 {}", shadow_id));
            } else {
                log.ok(&format!("已删除卷影副本：{}", shadow_id));
            }
            Ok(())
        }
        "wb-status" => {
            let env = call_sys("wb-status", &json!({}), ctx, log)?;
            let d = data_ref(&env);
            log.head("Windows Server Backup");
            let installed = d.get("Installed").and_then(|v| v.as_bool()).unwrap_or(false);
            if !installed {
                log.warn("本机没有安装 Windows Server Backup（可用「安装备份功能」）");
                return Ok(());
            }
            log.info(&format!(
                "上次备份：{}  结果码 {}",
                field(d, "LastTime"),
                field(d, "LastResult")
            ));
            log.info(&format!(
                "下次备份：{} / 版本数 {}",
                field(d, "NextTime"),
                field(d, "Versions")
            ));
            log.info(&format!(
                "目标：{} / 计划：{}",
                field(d, "Target"),
                field(d, "Schedule")
            ));
            Ok(())
        }
        "wb-start" => {
            let dry = arg_bool(p, "DryRun", false);
            let env = call_sys("wb-start", &json!({ "DryRun": dry }), ctx, log)?;
            let _ = env;
            if dry {
                log.dry("[预览] 将按现有策略立即执行一次备份");
            } else {
                log.step("开始执行 Windows Server Backup（后台作业）…");
                log.ok("备份作业已提交，可在状态里查看进度");
            }
            Ok(())
        }
        "wb-history" => {
            let env = call_sys("wb-history", &json!({ "Max": 20 }), ctx, log)?;
            let rows = items(&env);
            log.head("备份历史");
            for r in &rows {
                log.info(&format!(
                    "{}  {}  {}",
                    field(r, "Time"),
                    field(r, "Target"),
                    field(r, "Result")
                ));
            }
            if rows.is_empty() {
                log.warn("没有读到备份记录");
            }
            Ok(())
        }
        "wb-install" => {
            let dry = arg_bool(p, "DryRun", false);
            let env = call_sys("wb-install", &json!({ "DryRun": dry }), ctx, log)?;
            let _ = env;
            if dry {
                log.dry("[预览] 将安装 Windows-Server-Backup 功能");
            } else {
                log.ok("Windows-Server-Backup 安装完成");
            }
            Ok(())
        }
        _ => Err(format!("sys_actions 未处理动作: {}", id)),
    }
}

// ---------------------------------------------------------------- 系统计划任务

fn systask_group(id: &str, p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    match id {
        "systask-status" => {
            let filter = arg_text(p, "Filter", "");
            let include_own = arg_bool(p, "IncludeOwn", false);
            let env = call_sys(
                "systask-list",
                &json!({ "Filter": filter, "IncludeOwn": include_own }),
                ctx,
                log,
            )?;
            let rows = items(&env);
            log.head(&format!("系统计划任务 · {} 条", rows.len()));
            for t in &rows {
                log.info(&format!(
                    "{:<10} {}{}",
                    field(t, "State"),
                    field(t, "Path"),
                    field(t, "Name")
                ));
            }
            Ok(())
        }
        "systask-detail" => {
            let name = arg_text(p, "Name", "");
            let task_path = arg_text(p, "TaskPath", "\\");
            let env = call_sys(
                "systask-detail",
                &json!({ "Name": name, "TaskPath": task_path }),
                ctx,
                log,
            )?;
            let d = data_ref(&env);
            log.head(&format!("计划任务 · {}{}", field(d, "Path"), field(d, "Name")));
            log.info(&format!(
                "状态：{} / 账户：{} / 权限：{}",
                field(d, "State"),
                field(d, "UserId"),
                field(d, "RunLevel")
            ));
            log.info(&format!("触发器：{}", field(d, "Triggers")));
            log.info(&format!("动作：{}", field(d, "Actions")));
            log.info(&format!(
                "最近：{}（结果 {}） / 下次：{}",
                field(d, "LastRun"),
                field(d, "LastResult"),
                field(d, "NextRun")
            ));
            Ok(())
        }
        "systask-action" => {
            let name = arg_text(p, "Name", "");
            let task_path = arg_text(p, "TaskPath", "\\");
            let action = combo(
                p,
                "TaskAction",
                &["enable", "disable", "run", "stop", "remove"],
                3,
            );
            let dry = arg_bool(p, "DryRun", false);
            let env = call_sys(
                "systask-action",
                &json!({
                    "Name": name,
                    "TaskPath": task_path,
                    "TaskAction": action,
                    "DryRun": dry,
                }),
                ctx,
                log,
            )?;
            let _ = env;
            if dry {
                log.dry(&format!(
                    "[预览] 计划任务 {}{} → {}",
                    task_path, name, action
                ));
            } else {
                log.ok(&format!("{}{} → {} 完成", task_path, name, action));
            }
            Ok(())
        }
        _ => Err(format!("sys_actions 未处理动作: {}", id)),
    }
}

// ---------------------------------------------------------------- 角色工具

fn role_group(id: &str, p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    match id {
        "roletools-status" => {
            let env = call_sys("role-tools", &json!({}), ctx, log)?;
            let d = data_ref(&env);
            log.head("角色工具可用性");
            log.info(&format!(
                "Hyper-V={} / IIS={} / 打印={} / SMB 共享={}",
                bool_text(d.get("HyperV").and_then(|v| v.as_bool()).unwrap_or(false)),
                bool_text(d.get("IIS").and_then(|v| v.as_bool()).unwrap_or(false)),
                bool_text(d.get("Print").and_then(|v| v.as_bool()).unwrap_or(false)),
                bool_text(d.get("Smb").and_then(|v| v.as_bool()).unwrap_or(false))
            ));
            Ok(())
        }
        "hyperv-status" => {
            let env = call_sys("hyperv-list", &json!({}), ctx, log)?;
            let d = data_ref(&env);
            let rows = items(&env);
            log.head(&format!("Hyper-V 虚拟机 · {}", rows.len()));
            for v in &rows {
                log.info(&format!(
                    "{:<24} {:<10} CPU {}% MEM {} MB {}",
                    field(v, "Name"),
                    field(v, "State"),
                    field(v, "CPU"),
                    field(v, "MemoryMB"),
                    field(v, "Uptime")
                ));
            }
            for s in arr_refs(d, "Snapshots") {
                log.info(&format!(
                    "快照：{} / {} / {}",
                    field(s, "VM"),
                    field(s, "Name"),
                    field(s, "Created")
                ));
            }
            Ok(())
        }
        "hyperv-action" => {
            let name = arg_text(p, "Name", "");
            let action = combo(
                p,
                "VmAction",
                &["start", "shutdown", "stop", "save", "restart", "pause", "resume"],
                1,
            );
            let dry = arg_bool(p, "DryRun", false);
            let env = call_sys(
                "hyperv-action",
                &json!({ "Name": name, "VmAction": action, "DryRun": dry }),
                ctx,
                log,
            )?;
            let _ = env;
            if dry {
                log.dry(&format!("[预览] 虚拟机 {} → {}", name, action));
            } else {
                log.ok(&format!("虚拟机 {} → {} 完成", name, action));
            }
            Ok(())
        }
        "hyperv-snapshot" => {
            let action = combo(p, "SnapshotAction", &["create", "apply", "remove"], 1);
            let vm_name = arg_text(p, "VmName", "");
            let snap_name = arg_text(p, "SnapshotName", "");
            let dry = arg_bool(p, "DryRun", false);
            let env = call_sys(
                "hyperv-snapshot",
                &json!({
                    "SnapshotAction": action,
                    "VmName": vm_name,
                    "SnapshotName": snap_name,
                    "DryRun": dry,
                }),
                ctx,
                log,
            )?;
            let _ = env;
            if dry {
                log.dry(&format!(
                    "[预览] 虚拟机 {} 快照「{}」→ {}",
                    vm_name, snap_name, action
                ));
            } else {
                log.ok(&format!("快照「{}」{} 完成", snap_name, action));
            }
            Ok(())
        }
        "iis-status" => {
            let env = call_sys("iis-list", &json!({}), ctx, log)?;
            let d = data_ref(&env);
            let sites = items(&env);
            log.head(&format!("IIS 站点 · {}", sites.len()));
            for s in &sites {
                log.info(&format!(
                    "{:<24} {:<10} {}",
                    field(s, "Name"),
                    field(s, "State"),
                    field(s, "Bindings")
                ));
            }
            for pool in arr_refs(d, "Pools") {
                log.info(&format!(
                    "应用池 {:<20} {}",
                    field(pool, "Name"),
                    field(pool, "State")
                ));
            }
            Ok(())
        }
        "iis-action" => {
            let action = combo(
                p,
                "IisAction",
                &[
                    "site-start",
                    "site-stop",
                    "site-restart",
                    "pool-recycle",
                    "pool-start",
                    "pool-stop",
                ],
                3,
            );
            let name = arg_text(p, "Name", "");
            let dry = arg_bool(p, "DryRun", false);
            let env = call_sys(
                "iis-action",
                &json!({ "IisAction": action, "Name": name, "DryRun": dry }),
                ctx,
                log,
            )?;
            let _ = env;
            if dry {
                log.dry(&format!("[预览] IIS {}：{}", action, name));
            } else {
                log.ok(&format!("IIS {} 完成：{}", action, name));
            }
            Ok(())
        }
        "print-status" => {
            let env = call_sys("print-list", &json!({}), ctx, log)?;
            let rows = items(&env);
            log.head(&format!("打印机 · {}", rows.len()));
            for pr in &rows {
                log.info(&format!(
                    "{:<28} {:<12} 作业 {} 共享={}",
                    field(pr, "Name"),
                    field(pr, "Status"),
                    field(pr, "Jobs"),
                    field(pr, "Shared")
                ));
            }
            Ok(())
        }
        "print-action" => {
            let name = arg_text(p, "Name", "");
            let action = combo(p, "PrintAction", &["pause", "resume", "clear-jobs"], 3);
            let dry = arg_bool(p, "DryRun", false);
            let env = call_sys(
                "print-action",
                &json!({ "Name": name, "PrintAction": action, "DryRun": dry }),
                ctx,
                log,
            )?;
            let _ = env;
            if dry {
                log.dry(&format!("[预览] 打印机 {} → {}", name, action));
            } else {
                log.ok(&format!("打印机 {}：{} 完成", name, action));
            }
            Ok(())
        }
        "share-status" => {
            let env = call_sys("share-list", &json!({}), ctx, log)?;
            let d = data_ref(&env);
            let rows = items(&env);
            log.head(&format!("SMB 共享 · {}", rows.len()));
            for s in &rows {
                log.info(&format!(
                    "{:<24} {:<40} 用户 {}",
                    field(s, "Name"),
                    field(s, "Path"),
                    field(s, "Users")
                ));
            }
            for x in arr_refs(d, "Sessions") {
                log.info(&format!(
                    "会话：{} / {} / 打开 {}",
                    field(x, "Client"),
                    field(x, "User"),
                    field(x, "Opens")
                ));
            }
            for f in arr_refs(d, "OpenFiles") {
                log.info(&format!(
                    "打开：{} / {} / {}",
                    field(f, "Client"),
                    field(f, "User"),
                    field(f, "Path")
                ));
            }
            Ok(())
        }
        "share-add" => {
            let name = arg_text(p, "Name", "");
            let path = arg_text(p, "Path", "");
            let description = arg_text(p, "Description", "");
            let full_raw = arg_text(p, "FullAccess", "Administrators");
            let full = if full_raw.trim().is_empty() {
                "Administrators".to_string()
            } else {
                full_raw
            };
            let dry = arg_bool(p, "DryRun", false);
            let env = call_sys(
                "share-add",
                &json!({
                    "Name": name,
                    "Path": path,
                    "Description": description,
                    "FullAccess": full,
                    "DryRun": dry,
                }),
                ctx,
                log,
            )?;
            let _ = env;
            if dry {
                log.dry(&format!(
                    "[预览] 将共享 {} → {}（完全控制：{}）",
                    name, path, full
                ));
            } else {
                log.ok(&format!("已创建共享：{} → {}", name, path));
            }
            Ok(())
        }
        "share-remove" => {
            let name = arg_text(p, "Name", "");
            let dry = arg_bool(p, "DryRun", false);
            let env = call_sys(
                "share-remove",
                &json!({ "Name": name, "DryRun": dry }),
                ctx,
                log,
            )?;
            let _ = env;
            if dry {
                log.dry(&format!("[预览] 将删除共享 {}", name));
            } else {
                log.ok(&format!("已删除共享：{}", name));
            }
            Ok(())
        }
        "share-close" => {
            let file_id = arg_text(p, "FileId", "");
            let dry = arg_bool(p, "DryRun", false);
            let env = call_sys(
                "share-close",
                &json!({ "FileId": file_id, "DryRun": dry }),
                ctx,
                log,
            )?;
            let _ = env;
            if dry {
                log.dry(&format!("[预览] 将断开打开的文件句柄 {}", file_id));
            } else {
                log.ok(&format!("已断开句柄：{}", file_id));
            }
            Ok(())
        }
        _ => Err(format!("sys_actions 未处理动作: {}", id)),
    }
}

// ---------------------------------------------------------------- 通知

fn notify_group(id: &str, p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    match id {
        "notify-status" => {
            let env = call_sys("notify-status", &json!({}), ctx, log)?;
            let d = data_ref(&env);
            log.head("通知配置");
            log.info(&format!(
                "启用={} SMTP={}:{} 收件人={}",
                field(d, "Enabled"),
                field(d, "SmtpServer"),
                field(d, "SmtpPort"),
                field(d, "SmtpTo")
            ));
            log.info(&format!(
                "Webhook={} 静默时段={}-{}",
                field(d, "WebhookType"),
                field(d, "QuietFrom"),
                field(d, "QuietTo")
            ));
            let logs = items(&env);
            let start = logs.len().saturating_sub(10);
            for l in &logs[start..] {
                let sent = l.get("Sent").and_then(|v| v.as_bool()).unwrap_or(false);
                let target = if sent {
                    field(l, "Channels")
                } else {
                    format!("未发送：{}", field(l, "Error"))
                };
                log.info(&format!(
                    "{} [{}] {} → {}",
                    field(l, "Time"),
                    field(l, "Level"),
                    field(l, "Title"),
                    target
                ));
            }
            Ok(())
        }
        "notify-config" => {
            let enabled = tri_bool(p, "Enabled");
            let ssl = tri_bool(p, "SmtpSsl");
            let webhook_type = combo(
                p,
                "WebhookType",
                &["", "generic", "dingtalk", "feishu", "wecom"],
                1,
            );
            let dry = arg_bool(p, "DryRun", false);
            let env = call_sys(
                "notify-save",
                &json!({
                    "Enabled": enabled,
                    "SmtpServer": arg_text(p, "SmtpServer", ""),
                    "SmtpPort": arg_text(p, "SmtpPort", ""),
                    "SmtpSsl": ssl,
                    "SmtpUser": arg_text(p, "SmtpUser", ""),
                    "SmtpPassword": arg_text(p, "SmtpPassword", ""),
                    "SmtpFrom": arg_text(p, "SmtpFrom", ""),
                    "SmtpTo": arg_text(p, "SmtpTo", ""),
                    "WebhookType": webhook_type,
                    "WebhookUrl": arg_text(p, "WebhookUrl", ""),
                    "QuietFrom": arg_text(p, "QuietFrom", ""),
                    "QuietTo": arg_text(p, "QuietTo", ""),
                    "DryRun": dry,
                }),
                ctx,
                log,
            )?;
            let d = data_ref(&env);
            if dry {
                log.dry(&format!("[预览] 通知配置：启用={}", field(d, "Enabled")));
            } else {
                log.ok(&format!("通知配置已保存（启用={}）", field(d, "Enabled")));
            }
            Ok(())
        }
        "notify-test" => {
            let env = call_sys("notify-test", &json!({}), ctx, log)?;
            let d = data_ref(&env);
            log.head("测试通知");
            let sent = d.get("Sent").and_then(|v| v.as_bool()).unwrap_or(false);
            if sent {
                log.ok(&format!(
                    "已通过 {} 发送",
                    join_text_list(d, "Channels", ", ")
                ));
            } else {
                log.warn(&format!("未发送：{}", field(d, "Error")));
            }
            Ok(())
        }
        "notify-send" => {
            let title_raw = arg_text(p, "Title", "");
            let title = if title_raw.is_empty() {
                "SCM 通知".to_string()
            } else {
                title_raw
            };
            let text = arg_text(p, "Text", "");
            let level = combo(p, "Level", &["Info", "Warn", "Error"], 1);
            let env = call_sys(
                "notify-send",
                &json!({ "Title": title, "Text": text, "Level": level }),
                ctx,
                log,
            )?;
            let d = data_ref(&env);
            let sent = d.get("Sent").and_then(|v| v.as_bool()).unwrap_or(false);
            if sent {
                log.ok(&format!("已发送：{}", join_text_list(d, "Channels", ", ")));
            } else {
                log.warn(&format!("未发送：{}", field(d, "Error")));
            }
            Ok(())
        }
        _ => Err(format!("sys_actions 未处理动作: {}", id)),
    }
}
