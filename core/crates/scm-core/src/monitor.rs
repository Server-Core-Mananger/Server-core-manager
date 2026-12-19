//! 系统监控（对应 lib\GuiReady.Monitor.ps1 的 snapshot / metrics）
//!
//! 全部走 Win32 API（NT 6.1 / Server 2008 R2 起可用），不依赖 PowerShell / Get-Counter。

use serde_json::Value as JsonValue;

pub fn handle(mode: &str, args: &JsonValue, _ctx: &crate::ctx::Ctx) -> Option<JsonValue> {
    let stamp = crate::ctx::now_roundtrip();
    match mode {
        "snapshot" => {
            let ev = args.get("EventCount").and_then(|v| v.as_u64()).unwrap_or(15) as usize;
            let tp = args.get("TopProcess").and_then(|v| v.as_u64()).unwrap_or(8) as usize;
            Some(serde_json::json!({
                "Mode": "snapshot",
                "Stamp": stamp,
                "Error": "",
                "Snap": snapshot(ev.clamp(1, 100), tp.clamp(1, 50)),
            }))
        }
        "metrics" => Some(serde_json::json!({
            "Mode": "metrics",
            "Stamp": stamp,
            "Error": "",
            "Snap": metrics(),
        })),
        _ => Some(serde_json::json!({
            "Mode": mode,
            "Stamp": stamp,
            "Error": format!("unknown mode: {}", mode),
            "Snap": JsonValue::Null,
        })),
    }
}

use std::ffi::c_void;
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{json, Value};
use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDriveStringsW, GetVolumeInformationW,
};

const DRIVE_FIXED: u32 = 3;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::EventLog::{
    EvtClose, EvtFormatMessage, EvtNext, EvtOpenPublisherMetadata, EvtQuery, EvtRender, EVT_HANDLE,
    EvtFormatMessageEvent, EvtQueryChannelPath, EvtQueryReverseDirection, EvtRenderEventXml,
};
use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD};
use windows_sys::Win32::System::Services::{
    CloseServiceHandle, GetServiceDisplayNameW, OpenSCManagerW, OpenServiceW, QueryServiceStatusEx,
    SC_MANAGER_CONNECT, SC_STATUS_PROCESS_INFO, SERVICE_QUERY_STATUS, SERVICE_STATUS_PROCESS,
};

type ScHandle = isize;
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::{
    GetProcessTimes, GetSystemTimes, OpenProcess, PROCESS_QUERY_INFORMATION,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ,
};

use scm_sys::time::LocalDateTime;
use scm_sys::{format_error, from_wide, to_wide};

fn now_sortable() -> String {
    LocalDateTime::now().to_sortable()
}

// ---------------------------------------------------------------- CPU

static CPU_LAST: Mutex<Option<(u64, u64, u64)>> = Mutex::new(None);

fn ft_to_u64(ft: &FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

fn read_system_times() -> Option<(u64, u64, u64)> {
    unsafe {
        let mut idle: FILETIME = std::mem::zeroed();
        let mut kernel: FILETIME = std::mem::zeroed();
        let mut user: FILETIME = std::mem::zeroed();
        if GetSystemTimes(&mut idle, &mut kernel, &mut user) == 0 {
            return None;
        }
        Some((ft_to_u64(&idle), ft_to_u64(&kernel), ft_to_u64(&user)))
    }
}

fn sample_cpu_percent() -> Value {
    let guard = match CPU_LAST.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    let first = read_system_times();
    let (idle0, kernel0, user0) = match first {
        Some(v) => v,
        None => {
            return json!({ "Percent": Value::Null, "Source": "", "Error": "GetSystemTimes 失败".to_string() })
        }
    };
    let (idle1, kernel1, user1) = match *guard {
        Some(prev) if prev.0 <= idle0 && prev.1 <= kernel0 && prev.2 <= user0 => {
            drop(guard);
            let (i, k, u) = (idle0, kernel0, user0);
            // 保留基准，下一次调用就能拿到区间数据
            if let Ok(mut g) = CPU_LAST.lock() {
                *g = Some((i, k, u));
            }
            (i, k, u)
        }
        _ => {
            drop(guard);
            std::thread::sleep(Duration::from_millis(120));
            let second = read_system_times().unwrap_or((idle0, kernel0, user0));
            if let Ok(mut g) = CPU_LAST.lock() {
                *g = Some((idle0, kernel0, user0));
            }
            // 用 120ms 的窗口计算本次结果
            let di = second.0.saturating_sub(idle0) as f64;
            let dk = second.1.saturating_sub(kernel0) as f64;
            let du = second.2.saturating_sub(user0) as f64;
            let total = dk + du;
            let pct = if total > 0.0 { ((total - di) / total * 100.0).clamp(0.0, 100.0) } else { 0.0 };
            return json!({ "Percent": super::util::approx1(pct), "Source": "Rust 原生采样", "Error": "" });
        }
    };
    let _ = (idle0, kernel0, user0);
    // 已有基线：用上次基线到本次的差值
    let prev = {
        let mut g = match CPU_LAST.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        g.replace((idle1, kernel1, user1))
    };
    if let Some((pi, pk, pu)) = prev {
        let di = idle1.saturating_sub(pi) as f64;
        let dk = kernel1.saturating_sub(pk) as f64;
        let du = user1.saturating_sub(pu) as f64;
        let total = dk + du;
        if total > 0.0 {
            let pct = ((total - di) / total * 100.0).clamp(0.0, 100.0);
            return json!({ "Percent": super::util::approx1(pct), "Source": "Rust 原生采样", "Error": "" });
        }
    }
    json!({ "Percent": Value::Null, "Source": "", "Error": "CPU 采样失败" })
}

// ---------------------------------------------------------------- 内存

fn memory_info() -> Option<(f64, f64, f64, f64)> {
    unsafe {
        let mut ms: MEMORYSTATUSEX = std::mem::zeroed();
        ms.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        if GlobalMemoryStatusEx(&mut ms) == 0 {
            return None;
        }
        let total = ms.ullTotalPhys as f64;
        let free = ms.ullAvailPhys as f64;
        let used = (total - free).max(0.0);
        let pct = if total > 0.0 { used / total * 100.0 } else { 0.0 };
        Some((total / 1024.0 / 1024.0 / 1024.0, used / 1024.0 / 1024.0 / 1024.0, free / 1024.0 / 1024.0 / 1024.0, pct))
    }
}

// ---------------------------------------------------------------- 磁盘

struct DiskInfo {
    name: String,
    label: String,
    total_gb: f64,
    free_gb: f64,
    used_pct: f64,
}

fn list_fixed_disks() -> Vec<DiskInfo> {
    let mut result = Vec::new();
    unsafe {
        let mut buf = [0u16; 512];
        let n = GetLogicalDriveStringsW(buf.len() as u32, buf.as_mut_ptr());
        if n == 0 {
            return result;
        }
        let mut start = 0usize;
        while start < n as usize {
            let end = buf[start..].iter().position(|&c| c == 0).map(|i| start + i).unwrap_or(n as usize);
            if end == start {
                break;
            }
            let root = from_wide(&buf[start..end]);
            start = end + 1;
            if GetDriveTypeW(to_wide(&root).as_ptr()) != DRIVE_FIXED {
                continue;
            }
            let mut available: u64 = 0;
            let mut total: u64 = 0;
            let mut free: u64 = 0;
            if GetDiskFreeSpaceExW(
                to_wide(&root).as_ptr(),
                &mut available,
                &mut total,
                &mut free,
            ) == 0
                || total == 0
            {
                continue;
            }
            let mut vol = [0u16; 261];
            let _ = GetVolumeInformationW(
                to_wide(&root).as_ptr(),
                vol.as_mut_ptr(),
                vol.len() as u32,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
            );
            let label = from_wide(&vol);
            let total_gb = total as f64 / 1024.0 / 1024.0 / 1024.0;
            let free_gb = free as f64 / 1024.0 / 1024.0 / 1024.0;
            let used_pct = if total > 0 { (total - free) as f64 / total as f64 * 100.0 } else { 0.0 };
            result.push(DiskInfo {
                name: root.trim_end_matches('\\').to_string(),
                label,
                total_gb,
                free_gb,
                used_pct,
            });
        }
    }
    result
}

// ---------------------------------------------------------------- 关键服务

const WANT_SERVICES: &[(&str, &str)] = &[
    ("EventLog", "事件日志"),
    ("RpcSs", "远程过程调用"),
    ("Dnscache", "DNS 客户端"),
    ("LanmanServer", "文件共享服务端"),
    ("LanmanWorkstation", "文件共享客户端"),
    ("WinRM", "远程管理（PowerShell Remoting）"),
    ("TermService", "远程桌面"),
    ("W32Time", "时间同步"),
    ("WindowsAdminCenter", "Windows Admin Center"),
];

struct SvcInfo {
    name: String,
    display: String,
    why: String,
    status: String,
    start: String,
}

fn status_name(state: u32) -> &'static str {
    // SERVICE_* 状态值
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

fn start_type_name(t: u32) -> String {
    match t {
        0 => "Boot".to_string(),
        1 => "System".to_string(),
        2 => "Automatic".to_string(),
        3 => "Manual".to_string(),
        4 => "Disabled".to_string(),
        _ => "Unknown".to_string(),
    }
}

fn service_display_name(scm: ScHandle, name: &str) -> String {
    unsafe {
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        if GetServiceDisplayNameW(scm, to_wide(name).as_ptr(), buf.as_mut_ptr(), &mut len) != 0 {
            from_wide(&buf)
        } else {
            name.to_string()
        }
    }
}

fn service_start_type(name: &str) -> String {
    unsafe {
        let sub = format!("SYSTEM\\CurrentControlSet\\Services\\{}", name);
        let mut data: u32 = 0;
        let mut size: u32 = 4;
        let r = RegGetValueW(
            HKEY_LOCAL_MACHINE,
            to_wide(&sub).as_ptr(),
            to_wide("Start").as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            &mut data as *mut _ as *mut core::ffi::c_void,
            &mut size,
        );
        if r == 0 {
            start_type_name(data)
        } else {
            "Unknown".to_string()
        }
    }
}

fn query_service(scm: ScHandle, name: &str) -> Option<SvcInfo> {
    unsafe {
        let h = OpenServiceW(scm, to_wide(name).as_ptr(), SERVICE_QUERY_STATUS);
        if h == 0 {
            return None;
        }
        let mut status: SERVICE_STATUS_PROCESS = std::mem::zeroed();
        let mut needed: u32 = 0;
        let status_ok = QueryServiceStatusEx(
            h,
            SC_STATUS_PROCESS_INFO,
            &mut status as *mut _ as *mut u8,
            std::mem::size_of::<SERVICE_STATUS_PROCESS>() as u32,
            &mut needed,
        ) != 0;

        let display = service_display_name(scm, name);
        let start = service_start_type(name);
        CloseServiceHandle(h);
        let why = WANT_SERVICES
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, w)| w.to_string())
            .unwrap_or_default();
        Some(SvcInfo {
            name: name.to_string(),
            display,
            why,
            status: if status_ok { status_name(status.dwCurrentState).to_string() } else { "Unknown".to_string() },
            start,
        })
    }
}

fn query_key_services() -> Vec<SvcInfo> {
    let mut result = Vec::new();
    unsafe {
        let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
        if scm == 0 {
            return result;
        }
        for (name, _) in WANT_SERVICES {
            if let Some(s) = query_service(scm, name) {
                result.push(s);
            }
        }
        CloseServiceHandle(scm);
    }
    result
}

// ---------------------------------------------------------------- 系统事件

struct EventInfo {
    time: String,
    level: String,
    provider: String,
    id: i64,
    message: String,
}

fn extract_xml_attr(xml: &str, tag: &str, attr: &str) -> Option<String> {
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

fn extract_xml_element_text(xml: &str, element: &str) -> Option<String> {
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

fn read_event_message(ev: EVT_HANDLE, provider: &str) -> String {
    unsafe {
        let meta = if provider.is_empty() {
            0
        } else {
            EvtOpenPublisherMetadata(0, to_wide(provider).as_ptr(), std::ptr::null(), 0, 0)
        };
        let meta_for_call = if meta != 0 { meta } else { 0 };
        let mut used: u32 = 0;
        let _ = EvtFormatMessage(
            meta_for_call,
            ev,
            0,
            0,
            std::ptr::null(),
            EvtFormatMessageEvent,
            0,
            std::ptr::null_mut(),
            &mut used,
        );
        let mut result = String::new();
        if used > 0 {
            let mut buf = vec![0u16; used as usize + 2];
            let ok = EvtFormatMessage(
                meta_for_call,
                ev,
                0,
                0,
                std::ptr::null(),
                EvtFormatMessageEvent,
                buf.len() as u32,
                buf.as_mut_ptr(),
                &mut used,
            );
            if ok != 0 {
                let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                let s = String::from_utf16_lossy(&buf[..end]);
                // 与 PowerShell 一致：换行替换成空格
                result = s.replace("\r\n", " ").replace('\r', " ").replace('\n', " ").trim().to_string();
            }
        }
        if meta != 0 {
            EvtClose(meta);
        }
        result
    }
}

fn list_recent_events(max_count: usize) -> Result<Vec<EventInfo>, String> {
    let mut result = Vec::new();
    unsafe {
        let query = to_wide("*[System[(Level=1 or Level=2)]]");
        let channel = to_wide("System");
        let set = EvtQuery(
            0,
            channel.as_ptr(),
            query.as_ptr(),
            EvtQueryChannelPath | EvtQueryReverseDirection,
        );
        if set == 0 {
            return Err("EvtQuery 失败".to_string());
        }
        loop {
            if result.len() >= max_count {
                break;
            }
            let mut ev: EVT_HANDLE = 0;
            let mut returned: u32 = 0;
            let ok = EvtNext(set, 1, &mut ev, 0, 0, &mut returned);
            if ok == 0 || returned == 0 {
                break;
            }
            let mut used: u32 = 0;
            let mut props: u32 = 0;
            let _ = EvtRender(0, ev, EvtRenderEventXml, 0, std::ptr::null_mut(), &mut used, &mut props);
            if used == 0 {
                EvtClose(ev);
                continue;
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
                EvtClose(ev);
                continue;
            }
            let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            let xml = String::from_utf16_lossy(&buf[..end]);

            let provider = extract_xml_attr(&xml, "Provider", "Name").unwrap_or_default();
            let id = extract_xml_element_text(&xml, "EventID")
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(0);
            let level_num = extract_xml_element_text(&xml, "Level")
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(0);
            let level = match level_num {
                1 => "错误".to_string(),
                2 => "警告".to_string(),
                3 => "信息".to_string(),
                _ => String::new(),
            };
            let utc = extract_xml_attr(&xml, "TimeCreated", "SystemTime").unwrap_or_default();
            let time = scm_sys::time::parse_utc_iso_to_local(&utc)
                .map(|t| t.to_short_time())
                .unwrap_or_default();
            let msg_raw = read_event_message(ev, &provider);
            let message = if msg_raw.chars().count() > 200 {
                let cut: String = msg_raw.chars().take(200).collect();
                format!("{} …", cut)
            } else {
                msg_raw
            };
            EvtClose(ev);
            result.push(EventInfo { time, level, provider, id, message });
        }
        EvtClose(set);
    }
    Ok(result)
}

// ---------------------------------------------------------------- 进程

struct ProcInfo {
    name: String,
    id: u32,
    mem_mb: f64,
    cpu_sec: Option<f64>,
}

fn filetime_secs(ft: &FILETIME) -> f64 {
    // FILETIME 单位 100ns
    (((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)) as f64 / 10_000_000.0
}

fn top_processes(top_n: usize) -> Vec<ProcInfo> {
    let mut list: Vec<ProcInfo> = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE || snap == 0 {
            return list;
        }
        let mut pe: PROCESSENTRY32W = std::mem::zeroed();
        pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap, &mut pe);
        while ok != 0 {
            let pid = pe.th32ProcessID;
            let exe_name = from_wide(&pe.szExeFile);
            let name = exe_name
                .strip_suffix(".exe")
                .or_else(|| exe_name.strip_suffix(".EXE"))
                .unwrap_or(&exe_name)
                .to_string();
            let mut mem_bytes: usize = 0;
            let mut cpu_sec: Option<f64> = None;
            let h = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, 0, pid);
            let h = if h == 0 {
                OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid)
            } else {
                h
            };
            if h != 0 {
                let mut pmc: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
                pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
                if K32GetProcessMemoryInfo(h, &mut pmc, pmc.cb) != 0 {
                    mem_bytes = pmc.WorkingSetSize;
                }
                let mut ct: FILETIME = std::mem::zeroed();
                let mut et: FILETIME = std::mem::zeroed();
                let mut kt: FILETIME = std::mem::zeroed();
                let mut ut: FILETIME = std::mem::zeroed();
                if GetProcessTimes(h, &mut ct, &mut et, &mut kt, &mut ut) != 0 {
                    cpu_sec = Some(filetime_secs(&kt) + filetime_secs(&ut));
                }
                CloseHandle(h);
            }
            if mem_bytes > 0 {
                list.push(ProcInfo {
                    name,
                    id: pid,
                    mem_mb: mem_bytes as f64 / 1024.0 / 1024.0,
                    cpu_sec,
                });
            }
            pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            ok = Process32NextW(snap, &mut pe);
        }
        CloseHandle(snap);
    }
    list.sort_by(|a, b| b.mem_mb.partial_cmp(&a.mem_mb).unwrap_or(std::cmp::Ordering::Equal));
    list.truncate(top_n);
    list
}

// ---------------------------------------------------------------- 对外接口

pub fn snapshot(event_count: usize, top_process: usize) -> Value {
    let mut notes: Vec<String> = Vec::new();

    let cpu = sample_cpu_percent();
    if cpu.get("Error").and_then(|v| v.as_str()).map(|s| !s.is_empty()).unwrap_or(false) {
        notes.push("CPU 采样不可用。".to_string());
    }

    let memory = match memory_info() {
        Some((total, used, free, pct)) => json!({
            "TotalGB": super::util::approx1(total),
            "UsedGB": super::util::approx1(used),
            "FreeGB": super::util::approx1(free),
            "UsedPercent": super::util::approx1(pct),
        }),
        None => {
            notes.push("内存信息读取失败".to_string());
            Value::Null
        }
    };

    let disks: Vec<Value> = list_fixed_disks()
        .into_iter()
        .map(|d| {
            json!({
                "Name": d.name,
                "Label": d.label,
                "TotalGB": super::util::approx1(d.total_gb),
                "FreeGB": super::util::approx1(d.free_gb),
                "UsedPercent": super::util::approx1(d.used_pct),
            })
        })
        .collect();

    let services: Vec<Value> = query_key_services()
        .into_iter()
        .map(|s| {
            json!({
                "Name": s.name,
                "Display": s.display,
                "Why": s.why,
                "Status": s.status,
                "Start": s.start,
            })
        })
        .collect();

    let events: Vec<Value> = match list_recent_events(event_count) {
        Ok(evs) => evs
            .into_iter()
            .map(|e| {
                json!({
                    "Time": e.time,
                    "Level": e.level,
                    "Provider": e.provider,
                    "Id": e.id,
                    "Message": e.message,
                })
            })
            .collect(),
        Err(e) => {
            notes.push(format!("系统事件日志读取失败（可能是权限或日志为空）: {}", e));
            Vec::new()
        }
    };

    let processes: Vec<Value> = top_processes(top_process)
        .into_iter()
        .map(|p| {
            json!({
                "Name": p.name,
                "Id": p.id,
                "MemMB": super::util::approx1(p.mem_mb),
                "CpuSec": p.cpu_sec.map(super::util::approx1).unwrap_or(Value::Null),
            })
        })
        .collect();

    json!({
        "Stamp": now_sortable(),
        "Cpu": cpu,
        "Memory": memory,
        "Disks": disks,
        "Services": services,
        "Events": events,
        "Processes": processes,
        "Notes": notes,
    })
}

pub fn metrics() -> Value {
    let cpu = sample_cpu_percent();
    let cpu_pct = cpu.get("Percent").cloned().unwrap_or(Value::Null);
    let cpu_src = cpu.get("Source").and_then(|v| v.as_str()).unwrap_or("").to_string();

    let mem_pct = memory_info().map(|(_, _, _, pct)| super::util::approx1(pct)).unwrap_or(Value::Null);

    let sys_drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_string());
    let disks = list_fixed_disks();
    let chosen = disks
        .iter()
        .find(|d| d.name.eq_ignore_ascii_case(&sys_drive))
        .or_else(|| disks.first());
    let (disk_name, disk_pct) = match chosen {
        Some(d) => (d.name.clone(), super::util::approx1(d.used_pct)),
        None => (String::new(), Value::Null),
    };

    json!({
        "Stamp": now_sortable(),
        "Cpu": cpu_pct,
        "CpuSrc": cpu_src,
        "MemPct": mem_pct,
        "DiskName": disk_name,
        "DiskPct": disk_pct,
    })
}

/// 供诊断输出使用（确保 dynamic 模块可用）
pub fn platform_probe() -> String {
    let mut parts = Vec::new();
    for (name, m) in [
        ("kernel32", &scm_sys::dynamic::KERNEL32),
        ("advapi32", &scm_sys::dynamic::ADVAPI32),
        ("wevtapi", &scm_sys::dynamic::WEVTAPI),
    ] {
        if scm_sys::dynamic::has_symbol(m, "GetProcAddress") || m.handle() != 0 {
            parts.push(format!("{}={}", name, scm_sys::dynamic::module_path(m)));
        }
    }
    let _ = format_error(0);
    parts.join("; ")
}
