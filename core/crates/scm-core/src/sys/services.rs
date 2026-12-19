//! Run-GuiReadySys.ps1 子模块：services
//!
//! 对应 lib\GuiReady.Services.ps1：
//!   service-list / service-action / service-startup / service-recovery / service-detail

use std::ffi::c_void;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use scm_sys::process::{run, run_shell};
use scm_sys::{format_error, to_wide};

use windows_sys::Win32::Foundation::{GetLastError, ERROR_MORE_DATA};
use windows_sys::Win32::System::Services::{
    ChangeServiceConfig2W, ChangeServiceConfigW, CloseServiceHandle, ControlService,
    EnumDependentServicesW, EnumServicesStatusExW, OpenSCManagerW, OpenServiceW,
    QueryServiceConfig2W, QueryServiceConfigW, QueryServiceStatusEx, StartServiceW,
    ENUM_SERVICE_STATUSW, ENUM_SERVICE_STATUS_PROCESSW, QUERY_SERVICE_CONFIGW, SC_ACTION,
    SC_ACTION_NONE, SC_ACTION_RESTART, SC_ENUM_PROCESS_INFO, SC_MANAGER_CONNECT,
    SC_MANAGER_ENUMERATE_SERVICE, SC_STATUS_PROCESS_INFO, SERVICE_ACTIVE, SERVICE_AUTO_START,
    SERVICE_CHANGE_CONFIG, SERVICE_CONFIG_DELAYED_AUTO_START_INFO,
    SERVICE_CONFIG_DESCRIPTION, SERVICE_CONFIG_FAILURE_ACTIONS, SERVICE_CONTROL_CONTINUE,
    SERVICE_CONTROL_PAUSE, SERVICE_CONTROL_STOP, SERVICE_DELAYED_AUTO_START_INFO,
    SERVICE_DEMAND_START, SERVICE_DESCRIPTIONW, SERVICE_DISABLED, SERVICE_ENUMERATE_DEPENDENTS,
    SERVICE_FAILURE_ACTIONSW, SERVICE_NO_CHANGE, SERVICE_PAUSED, SERVICE_PAUSE_CONTINUE,
    SERVICE_QUERY_CONFIG, SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START,
    SERVICE_STATE_ALL, SERVICE_STATUS, SERVICE_STATUS_PROCESS, SERVICE_STOP, SERVICE_STOPPED,
};
/// Win32_Service（WMI）面向的服务类型：Win32OwnProcess | Win32ShareProcess
const SERVICE_TYPE_WIN32: u32 = 0x30;
/// Get-Service 能查到的全部类型（含驱动）
const SERVICE_TYPE_ALL: u32 = 0x3F;

// ---------------------------------------------------------------- 封套与通用

fn ok_env(mode: &str, data: Value, items: Vec<Value>) -> Value {
    let mut v = crate::ctx::envelope_data(mode, data);
    if let Value::Object(ref mut m) = v {
        m.insert("Items".to_string(), Value::Array(items));
    }
    v
}

fn err_env(mode: &str, msg: &str) -> Value {
    let mut v = crate::ctx::envelope_error(mode, msg);
    if let Value::Object(ref mut m) = v {
        m.insert("Data".to_string(), Value::Null);
        m.insert("Items".to_string(), Value::Array(Vec::new()));
    }
    v
}

/// 读取以 NUL 结尾的 UTF-16 字符串指针
unsafe fn pstr(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while *p.add(len) != 0 {
        len += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
}

/// 解析以双 NUL 结尾的多字符串（REG_MULTI_SZ 风格）
unsafe fn read_multi_sz(mut p: *const u16) -> Vec<String> {
    let mut out = Vec::new();
    if p.is_null() {
        return out;
    }
    loop {
        if *p == 0 {
            break;
        }
        let mut len = 0usize;
        while *p.add(len) != 0 {
            len += 1;
        }
        out.push(String::from_utf16_lossy(std::slice::from_raw_parts(p, len)));
        p = p.add(len + 1);
    }
    out
}

struct Handle(isize);

impl Drop for Handle {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                CloseServiceHandle(self.0);
            }
        }
    }
}

fn state_name(state: u32) -> &'static str {
    // SERVICE_STATUS_CURRENT_STATE（Win32_Service.State 的写法，带空格）
    match state {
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

fn controller_state(state: u32) -> &'static str {
    // ServiceControllerStatus 枚举字符串（Get-Service .Status）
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

fn start_mode_name(t: u32) -> &'static str {
    match t {
        0 => "Boot",
        1 => "System",
        2 => "Auto",
        3 => "Manual",
        4 => "Disabled",
        _ => "Unknown",
    }
}

// ---------------------------------------------------------------- 服务枚举

struct SvcEntry {
    name: String,
    display: String,
    state: u32,
    pid: u32,
    raw_type: u32,
}

fn enum_services(scm: isize, service_type: u32) -> Vec<SvcEntry> {
    let mut result = Vec::new();
    if scm == 0 {
        return result;
    }
    unsafe {
        let mut resume: u32 = 0;
        loop {
            let mut probe_resume = resume;
            let mut needed: u32 = 0;
            let mut dummy_count: u32 = 0;
            EnumServicesStatusExW(
                scm,
                SC_ENUM_PROCESS_INFO,
                service_type,
                SERVICE_STATE_ALL,
                std::ptr::null_mut(),
                0,
                &mut needed,
                &mut dummy_count,
                &mut probe_resume,
                std::ptr::null(),
            );
            if needed == 0 {
                break;
            }
            let words = (needed as usize + 7) / 8;
            let mut buf = vec![0u64; words];
            let mut needed2: u32 = 0;
            let mut count: u32 = 0;
            let ok = EnumServicesStatusExW(
                scm,
                SC_ENUM_PROCESS_INFO,
                service_type,
                SERVICE_STATE_ALL,
                buf.as_mut_ptr() as *mut u8,
                (words * 8) as u32,
                &mut needed2,
                &mut count,
                &mut resume,
                std::ptr::null(),
            );
            let err = if ok == 0 { GetLastError() } else { 0 };
            let stride = std::mem::size_of::<ENUM_SERVICE_STATUS_PROCESSW>();
            let base = buf.as_ptr() as *const u8;
            for i in 0..count as usize {
                let e = &*(base.add(i * stride) as *const ENUM_SERVICE_STATUS_PROCESSW);
                result.push(SvcEntry {
                    name: pstr(e.lpServiceName),
                    display: pstr(e.lpDisplayName),
                    state: e.ServiceStatusProcess.dwCurrentState,
                    pid: e.ServiceStatusProcess.dwProcessId,
                    raw_type: e.ServiceStatusProcess.dwServiceType,
                });
            }
            if ok != 0 {
                break;
            }
            if err == ERROR_MORE_DATA {
                continue;
            }
            break;
        }
    }
    result
}

struct ConfigInfo {
    start_type: u32,
    path: String,
    start_name: String,
    deps: Vec<String>,
}

unsafe fn query_config(handle: isize) -> Option<ConfigInfo> {
    let mut needed: u32 = 0;
    QueryServiceConfigW(handle, std::ptr::null_mut(), 0, &mut needed);
    if needed == 0 {
        return None;
    }
    let words = (needed as usize + 7) / 8;
    let mut buf = vec![0u64; words];
    let mut needed2: u32 = 0;
    if QueryServiceConfigW(
        handle,
        buf.as_mut_ptr() as *mut QUERY_SERVICE_CONFIGW,
        (words * 8) as u32,
        &mut needed2,
    ) == 0
    {
        return None;
    }
    let cfg = &*(buf.as_ptr() as *const QUERY_SERVICE_CONFIGW);
    Some(ConfigInfo {
        start_type: cfg.dwStartType,
        path: pstr(cfg.lpBinaryPathName),
        start_name: pstr(cfg.lpServiceStartName),
        deps: read_multi_sz(cfg.lpDependencies),
    })
}

unsafe fn query_description(handle: isize) -> String {
    let mut needed: u32 = 0;
    QueryServiceConfig2W(
        handle,
        SERVICE_CONFIG_DESCRIPTION,
        std::ptr::null_mut(),
        0,
        &mut needed,
    );
    if needed == 0 {
        return String::new();
    }
    let words = (needed as usize + 7) / 8;
    let mut buf = vec![0u64; words];
    let mut needed2: u32 = 0;
    if QueryServiceConfig2W(
        handle,
        SERVICE_CONFIG_DESCRIPTION,
        buf.as_mut_ptr() as *mut u8,
        (words * 8) as u32,
        &mut needed2,
    ) == 0
    {
        return String::new();
    }
    let desc = &*(buf.as_ptr() as *const SERVICE_DESCRIPTIONW);
    pstr(desc.lpDescription)
}

fn enum_dependent_names(handle: isize, states: u32) -> Vec<String> {
    let mut result = Vec::new();
    unsafe {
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
            result.push(pstr(e.lpServiceName));
        }
    }
    result
}

fn query_status(handle: isize) -> Result<(u32, u32), u32> {
    unsafe {
        let mut st: SERVICE_STATUS_PROCESS = std::mem::zeroed();
        let mut needed: u32 = 0;
        if QueryServiceStatusEx(
            handle,
            SC_STATUS_PROCESS_INFO,
            &mut st as *mut _ as *mut u8,
            std::mem::size_of::<SERVICE_STATUS_PROCESS>() as u32,
            &mut needed,
        ) == 0
        {
            Err(GetLastError())
        } else {
            Ok((st.dwCurrentState, st.dwProcessId))
        }
    }
}

fn open_scm(access: u32) -> Handle {
    unsafe { Handle(OpenSCManagerW(std::ptr::null(), std::ptr::null(), access)) }
}

fn lookup_service<'a>(entries: &'a [SvcEntry], name: &str) -> Option<&'a SvcEntry> {
    entries
        .iter()
        .find(|e| e.name.eq_ignore_ascii_case(name))
}

fn resolve_names(names: &str) -> Result<Vec<String>, String> {
    let list: Vec<String> = names
        .split(|c| c == ';' || c == ',')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect();
    if list.is_empty() {
        return Err("服务名不能为空".to_string());
    }
    Ok(list)
}

// ---------------------------------------------------------------- service-list

fn handle_service_list(_mode: &str, args: &Value, _ctx: &crate::ctx::Ctx) -> Value {
    let filter = crate::ctx::arg_str(args, "Filter", "");
    let filter_lower = filter.to_lowercase();
    let scm = open_scm(SC_MANAGER_CONNECT | SC_MANAGER_ENUMERATE_SERVICE);
    let mut entries = enum_services(scm.0, SERVICE_TYPE_WIN32);
    entries.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));

    let mut items = Vec::new();
    let mut running = 0i64;
    unsafe {
        for e in &entries {
            if !filter_lower.is_empty() {
                let blob = format!("{} {}", e.name, e.display).to_lowercase();
                if !blob.contains(&filter_lower) {
                    continue;
                }
            }
            let mut start_type: u32 = SERVICE_NO_CHANGE;
            let mut start_name = String::new();
            let mut path_name = String::new();
            let mut description = String::new();
            let h = OpenServiceW(scm.0, to_wide(&e.name).as_ptr(), SERVICE_QUERY_CONFIG);
            if h != 0 {
                let gh = Handle(h);
                if let Some(cfg) = query_config(gh.0) {
                    start_type = cfg.start_type;
                    start_name = cfg.start_name;
                    path_name = cfg.path;
                }
                description = query_description(gh.0);
            }
            let state = state_name(e.state);
            if state == "Running" {
                running += 1;
            }
            items.push(json!({
                "Name": e.name,
                "DisplayName": e.display,
                "State": state,
                "StartMode": start_mode_name(start_type),
                "StartName": start_name,
                "ProcessId": e.pid,
                "PathName": path_name,
                "Description": description,
            }));
        }
    }
    let count = items.len();
    ok_env(
        "service-list",
        json!({ "Count": count, "Running": running }),
        items,
    )
}

// ---------------------------------------------------------------- service-action

fn open_service(scm: isize, name: &str, access: u32) -> Result<Handle, u32> {
    unsafe {
        let w = to_wide(name);
        let h = OpenServiceW(scm, w.as_ptr(), access);
        if h == 0 {
            Err(GetLastError())
        } else {
            Ok(Handle(h))
        }
    }
}

fn do_start(h: isize, name: &str) -> Result<(), String> {
    unsafe {
        if StartServiceW(h, 0, std::ptr::null()) == 0 {
            let code = GetLastError();
            return Err(format!("无法启动服务 {}：{}", name, format_error(code)));
        }
    }
    Ok(())
}

fn do_control(h: isize, ctrl: u32, verb: &str, name: &str) -> Result<(), String> {
    unsafe {
        let mut st: SERVICE_STATUS = std::mem::zeroed();
        if ControlService(h, ctrl, &mut st) == 0 {
            let code = GetLastError();
            return Err(format!("无法{}服务 {}：{}", verb, name, format_error(code)));
        }
    }
    Ok(())
}

fn wait_state(h: isize, target: u32, timeout_ms: u64) -> Result<(), String> {
    let start = Instant::now();
    loop {
        match query_status(h) {
            Ok((st, _)) => {
                if st == target {
                    return Ok(());
                }
                if start.elapsed() >= Duration::from_millis(timeout_ms) {
                    return Err(format!(
                        "等待服务进入 {} 状态超时（当前 {}）",
                        controller_state(target),
                        controller_state(st)
                    ));
                }
            }
            Err(code) => {
                return Err(format!("查询服务状态失败：{}", format_error(code)));
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn collect_dependents(scm: isize, handle: isize, out: &mut Vec<String>, depth: usize) {
    if depth > 8 {
        return;
    }
    for dep in enum_dependent_names(handle, SERVICE_ACTIVE) {
        if out.iter().any(|x| x.eq_ignore_ascii_case(&dep)) {
            continue;
        }
        if let Ok(gh) = open_service(
            scm,
            &dep,
            SERVICE_STOP | SERVICE_QUERY_STATUS | SERVICE_ENUMERATE_DEPENDENTS,
        ) {
            collect_dependents(scm, gh.0, out, depth + 1);
            out.push(dep);
        } else {
            out.push(dep);
        }
    }
}

fn stop_dependents(scm: isize, handle: isize) {
    let mut names = Vec::new();
    collect_dependents(scm, handle, &mut names, 0);
    for name in names {
        if let Ok(gh) = open_service(scm, &name, SERVICE_STOP | SERVICE_QUERY_STATUS) {
            if let Ok((st, _)) = query_status(gh.0) {
                if st == SERVICE_STOPPED {
                    continue;
                }
            }
            let _ = do_control(gh.0, SERVICE_CONTROL_STOP, "停止", &name);
            let _ = wait_state(gh.0, SERVICE_STOPPED, 15000);
        }
    }
}

fn perform_action(scm: isize, name: &str, action: &str) -> Result<String, String> {
    match action {
        "start" => {
            let h = open_service(scm, name, SERVICE_START | SERVICE_QUERY_STATUS)
                .map_err(|c| format!("无法打开服务 {}：{}", name, format_error(c)))?;
            let (st, _) = query_status(h.0).map_err(|c| format_error(c))?;
            if st == SERVICE_RUNNING {
                return Ok("本来就在运行".to_string());
            }
            do_start(h.0, name)?;
            wait_state(h.0, SERVICE_RUNNING, 30000)?;
            Ok(String::new())
        }
        "stop" => {
            let h = open_service(
                scm,
                name,
                SERVICE_STOP | SERVICE_QUERY_STATUS | SERVICE_ENUMERATE_DEPENDENTS,
            )
            .map_err(|c| format!("无法打开服务 {}：{}", name, format_error(c)))?;
            let (st, _) = query_status(h.0).map_err(|c| format_error(c))?;
            if st == SERVICE_STOPPED {
                return Ok("本来就是停止的".to_string());
            }
            stop_dependents(scm, h.0);
            do_control(h.0, SERVICE_CONTROL_STOP, "停止", name)?;
            wait_state(h.0, SERVICE_STOPPED, 30000)?;
            Ok(String::new())
        }
        "restart" => {
            let h = open_service(
                scm,
                name,
                SERVICE_START | SERVICE_STOP | SERVICE_QUERY_STATUS | SERVICE_ENUMERATE_DEPENDENTS,
            )
            .map_err(|c| format!("无法打开服务 {}：{}", name, format_error(c)))?;
            let (st, _) = query_status(h.0).map_err(|c| format_error(c))?;
            if st == SERVICE_RUNNING {
                stop_dependents(scm, h.0);
                do_control(h.0, SERVICE_CONTROL_STOP, "停止", name)?;
                wait_state(h.0, SERVICE_STOPPED, 30000)?;
            }
            do_start(h.0, name)?;
            wait_state(h.0, SERVICE_RUNNING, 30000)?;
            Ok(String::new())
        }
        "pause" => {
            let h = open_service(scm, name, SERVICE_PAUSE_CONTINUE | SERVICE_QUERY_STATUS)
                .map_err(|c| format!("无法打开服务 {}：{}", name, format_error(c)))?;
            do_control(h.0, SERVICE_CONTROL_PAUSE, "暂停", name)?;
            wait_state(h.0, SERVICE_PAUSED, 30000)?;
            Ok(String::new())
        }
        "resume" => {
            let h = open_service(scm, name, SERVICE_PAUSE_CONTINUE | SERVICE_QUERY_STATUS)
                .map_err(|c| format!("无法打开服务 {}：{}", name, format_error(c)))?;
            do_control(h.0, SERVICE_CONTROL_CONTINUE, "继续", name)?;
            wait_state(h.0, SERVICE_RUNNING, 30000)?;
            Ok(String::new())
        }
        _ => Err("未知操作".to_string()),
    }
}

fn handle_service_action(_mode: &str, args: &Value, _ctx: &crate::ctx::Ctx) -> Value {
    let names = crate::ctx::arg_str(args, "Names", "");
    let action = crate::ctx::arg_str(args, "Action", "restart");
    let dry_run = crate::ctx::arg_bool(args, "DryRun", false);
    if names.is_empty() {
        return err_env(
            "service-action",
            "无法将参数绑定到参数“Names”，因为该参数为空字符串。",
        );
    }
    if action.is_empty() {
        return err_env(
            "service-action",
            "无法将参数绑定到参数“Action”，因为该参数为空字符串。",
        );
    }
    let valid = ["start", "stop", "restart", "pause", "resume"];
    if !valid.iter().any(|a| *a == action) {
        return err_env(
            "service-action",
            &format!(
                "Cannot validate argument on parameter 'Action'. The argument \"{}\" does not belong to the set \"start,stop,restart,pause,resume\" specified by the ValidateSet attribute. Supply an argument that is in the set and then try the command again.",
                action
            ),
        );
    }
    let list = match resolve_names(&names) {
        Ok(v) => v,
        Err(e) => return err_env("service-action", &e),
    };
    let protected = ["RpcSs", "DcomLaunch", "PlugPlay", "Power", "Winmgmt", "LSM"];
    let scm = open_scm(SC_MANAGER_CONNECT | SC_MANAGER_ENUMERATE_SERVICE);
    let entries = enum_services(scm.0, SERVICE_TYPE_ALL);
    let mut items = Vec::new();
    let mut failed = 0i64;
    for n in &list {
        let entry = match lookup_service(&entries, n) {
            Some(e) => e,
            None => {
                failed += 1;
                items.push(json!({
                    "Name": n,
                    "Ok": false,
                    "Message": "服务不存在",
                    "State": "",
                }));
                continue;
            }
        };
        let is_protected = protected.iter().any(|p| p.eq_ignore_ascii_case(&entry.name));
        if dry_run {
            items.push(json!({
                "Name": entry.name,
                "Ok": true,
                "Message": "预览",
                "State": controller_state(entry.state),
            }));
            continue;
        }
        if is_protected && (action == "stop" || action == "restart") {
            items.push(json!({
                "Name": entry.name,
                "Ok": false,
                "Message": "系统关键服务，已跳过",
                "State": controller_state(entry.state),
            }));
            failed += 1;
            continue;
        }
        let res = perform_action(scm.0, &entry.name, &action);
        std::thread::sleep(Duration::from_millis(400));
        let state = match open_service(scm.0, &entry.name, SERVICE_QUERY_STATUS) {
            Ok(h) => match query_status(h.0) {
                Ok((st, _)) => controller_state(st).to_string(),
                Err(_) => String::new(),
            },
            Err(_) => String::new(),
        };
        match res {
            Ok(msg) => items.push(json!({
                "Name": entry.name,
                "Ok": true,
                "Message": msg,
                "State": state,
            })),
            Err(msg) => {
                failed += 1;
                items.push(json!({
                    "Name": entry.name,
                    "Ok": false,
                    "Message": msg,
                    "State": state,
                }));
            }
        }
    }
    let count = items.len();
    ok_env(
        "service-action",
        json!({ "Count": count, "Failed": failed }),
        items,
    )
}

// ---------------------------------------------------------------- service-startup

unsafe fn set_start_type(handle: isize, mode: &str) -> Result<(), String> {
    let start_type = match mode {
        "auto" | "delayed" => SERVICE_AUTO_START,
        "manual" => SERVICE_DEMAND_START,
        "disabled" => SERVICE_DISABLED,
        _ => SERVICE_NO_CHANGE,
    };
    if ChangeServiceConfigW(
        handle,
        SERVICE_NO_CHANGE,
        start_type,
        SERVICE_NO_CHANGE,
        std::ptr::null(),
        std::ptr::null(),
        std::ptr::null_mut(),
        std::ptr::null(),
        std::ptr::null(),
        std::ptr::null(),
        std::ptr::null(),
    ) == 0
    {
        return Err(format!("启动类型修改失败：{}", format_error(GetLastError())));
    }
    if mode == "auto" || mode == "delayed" {
        let info = SERVICE_DELAYED_AUTO_START_INFO {
            fDelayedAutostart: if mode == "delayed" { 1 } else { 0 },
        };
        if ChangeServiceConfig2W(
            handle,
            SERVICE_CONFIG_DELAYED_AUTO_START_INFO,
            &info as *const _ as *const c_void,
        ) == 0
        {
            return Err(format!("启动类型修改失败：{}", format_error(GetLastError())));
        }
    }
    Ok(())
}

fn handle_service_startup(_mode: &str, args: &Value, _ctx: &crate::ctx::Ctx) -> Value {
    let names = crate::ctx::arg_str(args, "Names", "");
    let startup_mode = crate::ctx::arg_str(args, "Mode", "auto");
    let dry_run = crate::ctx::arg_bool(args, "DryRun", false);
    if names.is_empty() {
        return err_env(
            "service-startup",
            "无法将参数绑定到参数“Names”，因为该参数为空字符串。",
        );
    }
    if startup_mode.is_empty() {
        return err_env(
            "service-startup",
            "无法将参数绑定到参数“Mode”，因为该参数为空字符串。",
        );
    }
    let valid = ["auto", "delayed", "manual", "disabled"];
    if !valid.iter().any(|m| *m == startup_mode) {
        return err_env(
            "service-startup",
            &format!(
                "Cannot validate argument on parameter 'Mode'. The argument \"{}\" does not belong to the set \"auto,delayed,manual,disabled\" specified by the ValidateSet attribute. Supply an argument that is in the set and then try the command again.",
                startup_mode
            ),
        );
    }
    let list = match resolve_names(&names) {
        Ok(v) => v,
        Err(e) => return err_env("service-startup", &e),
    };
    let scm = open_scm(SC_MANAGER_CONNECT | SC_MANAGER_ENUMERATE_SERVICE);
    let entries = enum_services(scm.0, SERVICE_TYPE_ALL);
    for n in &list {
        let entry = match lookup_service(&entries, n) {
            Some(e) => e,
            None => continue,
        };
        if dry_run {
            continue;
        }
        if let Ok(h) = open_service(scm.0, &entry.name, SERVICE_CHANGE_CONFIG) {
            let _ = unsafe { set_start_type(h.0, &startup_mode) };
        }
    }
    ok_env("service-startup", json!({ "Ok": true }), Vec::new())
}

// ---------------------------------------------------------------- service-recovery

fn handle_service_recovery(_mode: &str, args: &Value, _ctx: &crate::ctx::Ctx) -> Value {
    let names = crate::ctx::arg_str(args, "Names", "");
    let mut reset_days = crate::ctx::arg_i64(args, "ResetDays", 1);
    let mut restart_minutes = crate::ctx::arg_i64(args, "RestartMinutes", 1);
    let dry_run = crate::ctx::arg_bool(args, "DryRun", false);
    if names.is_empty() {
        return err_env(
            "service-recovery",
            "无法将参数绑定到参数“Names”，因为该参数为空字符串。",
        );
    }
    let list = match resolve_names(&names) {
        Ok(v) => v,
        Err(e) => return err_env("service-recovery", &e),
    };
    if reset_days < 1 {
        reset_days = 1;
    }
    if restart_minutes < 1 {
        restart_minutes = 1;
    }
    let reset_sec = (reset_days as u64).saturating_mul(86400).min(u32::MAX as u64) as u32;
    let restart_ms = (restart_minutes as u64).saturating_mul(60000).min(u32::MAX as u64) as u32;

    let scm = open_scm(SC_MANAGER_CONNECT | SC_MANAGER_ENUMERATE_SERVICE);
    let entries = enum_services(scm.0, SERVICE_TYPE_ALL);
    for n in &list {
        let entry = match lookup_service(&entries, n) {
            Some(e) => e,
            None => continue,
        };
        if dry_run {
            continue;
        }
        if let Ok(h) = open_service(scm.0, &entry.name, SERVICE_CHANGE_CONFIG) {
            let actions = [
                SC_ACTION {
                    Type: SC_ACTION_RESTART,
                    Delay: restart_ms,
                },
                SC_ACTION {
                    Type: SC_ACTION_RESTART,
                    Delay: restart_ms,
                },
                SC_ACTION {
                    Type: SC_ACTION_NONE,
                    Delay: 0,
                },
            ];
            let fa = SERVICE_FAILURE_ACTIONSW {
                dwResetPeriod: reset_sec,
                lpRebootMsg: std::ptr::null_mut(),
                lpCommand: std::ptr::null_mut(),
                cActions: actions.len() as u32,
                lpsaActions: actions.as_ptr() as *mut SC_ACTION,
            };
            unsafe {
                let _ = ChangeServiceConfig2W(
                    h.0,
                    SERVICE_CONFIG_FAILURE_ACTIONS,
                    &fa as *const _ as *const c_void,
                );
            }
        }
    }
    ok_env("service-recovery", json!({ "Ok": true }), Vec::new())
}

// ---------------------------------------------------------------- service-detail

fn join_ps_lines(stdout: &str, stderr: &str) -> String {
    let mut lines: Vec<&str> = Vec::new();
    for part in [stdout, stderr] {
        if part.is_empty() {
            continue;
        }
        for l in part.lines() {
            lines.push(l);
        }
    }
    lines.join("\r\n")
}

fn handle_service_detail(_mode: &str, args: &Value, _ctx: &crate::ctx::Ctx) -> Value {
    let name = crate::ctx::arg_str(args, "Name", "");
    if name.is_empty() {
        return err_env(
            "service-detail",
            "Cannot bind argument to parameter 'Name' because it is an empty string.",
        );
    }
    let scm = open_scm(SC_MANAGER_CONNECT | SC_MANAGER_ENUMERATE_SERVICE);
    let entries = enum_services(scm.0, SERVICE_TYPE_ALL);
    let entry = match lookup_service(&entries, &name) {
        Some(e) => e,
        None => return err_env("service-detail", &format!("服务不存在：{}", name)),
    };
    let h = match open_service(
        scm.0,
        &entry.name,
        SERVICE_QUERY_STATUS | SERVICE_QUERY_CONFIG | SERVICE_ENUMERATE_DEPENDENTS,
    ) {
        Ok(h) => h,
        Err(c) => return err_env("service-detail", &format!("{}", format_error(c))),
    };
    let state = match query_status(h.0) {
        Ok((st, _)) => controller_state(st).to_string(),
        Err(c) => return err_env("service-detail", &format!("{}", format_error(c))),
    };
    let cfg = unsafe { query_config(h.0) };
    let is_win32 = (entry.raw_type & 0x30) != 0;
    let (start_type, account, path_name, depends_on) = match cfg {
        Some(c) => (
            if is_win32 {
                start_mode_name(c.start_type).to_string()
            } else {
                String::new()
            },
            if is_win32 { c.start_name } else { String::new() },
            if is_win32 { c.path } else { String::new() },
            c.deps.join(","),
        ),
        None => (String::new(), String::new(), String::new(), String::new()),
    };
    let dependents = enum_dependent_names(h.0, SERVICE_STATE_ALL).join(",");
    let safe_name = entry
        .name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    let failure = if safe_name {
        // 与 PowerShell runner（UTF8 控制台）一致，避免 sc.exe 走中文消息
        let cmd = format!("chcp 65001 >nul & sc.exe qfailure {}", entry.name);
        let sc = run_shell(&cmd, None, 15000);
        join_ps_lines(&sc.stdout, &sc.stderr)
    } else {
        let sc = run("sc.exe", &["qfailure", &entry.name], None, 15000);
        join_ps_lines(&sc.stdout, &sc.stderr)
    };
    let data = json!({
        "Name": entry.name,
        "DisplayName": entry.display,
        "State": state,
        "StartType": start_type,
        "Account": account,
        "PathName": path_name,
        "DependsOn": depends_on,
        "Dependents": dependents,
        "Failure": failure,
    });
    ok_env("service-detail", data, Vec::new())
}

// ---------------------------------------------------------------- 对外入口

pub fn handle(mode: &str, args: &Value, ctx: &crate::ctx::Ctx) -> Option<Value> {
    match mode {
        "service-list" => Some(handle_service_list(mode, args, ctx)),
        "service-action" => Some(handle_service_action(mode, args, ctx)),
        "service-startup" => Some(handle_service_startup(mode, args, ctx)),
        "service-recovery" => Some(handle_service_recovery(mode, args, ctx)),
        "service-detail" => Some(handle_service_detail(mode, args, ctx)),
        _ => None,
    }
}
