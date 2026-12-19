//! gui\Run-GuiReadyDiag.ps1：网络与进程诊断
//!
//! 对应 lib\GuiReady.NetDiag.ps1 / lib\GuiReady.Proc.ps1：
//!   listening / scan / dns / proxy / connectivity / capture / capture-stop / captures
//!   proc-list / proc-tree / proc-detail / proc-snapshot / proc-history / proc-kill
//!
//! 全部走 Win32 API 与系统自带工具（netsh / pktmon / ping），不启动 PowerShell。
//! 兼容 Windows Server 2008 R2+（Win7 已有 API；NtQuerySystemInformation 走 ntdll 动态加载）。

use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::c_void;
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chrono::{Duration as ChronoDuration, Local, NaiveDateTime};
use serde_json::{json, Value};

use crate::ctx::{ensure_dir, now_roundtrip, Ctx};
use scm_sys::dynamic::{sym_as, Module, NTDLL};
use scm_sys::process::{run, run_shell, CmdOutput};
use scm_sys::time::{filetime_to_local, LocalDateTime};
use scm_sys::{decode_ansi, from_wide, last_error_message, to_wide};

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_INSUFFICIENT_BUFFER, ERROR_MORE_DATA, FILETIME, HANDLE,
    INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, GetExtendedUdpTable, IcmpCloseHandle, IcmpCreateFile, IcmpSendEcho,
    ICMP_ECHO_REPLY, TCP_TABLE_OWNER_PID_LISTENER, UDP_TABLE_OWNER_PID,
};
use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows_sys::Win32::System::Services::{
    CloseServiceHandle, EnumServicesStatusExW, OpenSCManagerW, ENUM_SERVICE_STATUS_PROCESSW,
    SC_ENUM_PROCESS_INFO, SC_MANAGER_CONNECT, SC_MANAGER_ENUMERATE_SERVICE, SERVICE_STATE_ALL,
};
use windows_sys::Win32::System::Threading::{
    GetProcessHandleCount, GetProcessTimes, OpenProcess, QueryFullProcessImageNameW,
    TerminateProcess, PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
    PROCESS_VM_READ,
};

static DNSAPI: Module = Module::new("dnsapi.dll");

const AF_INET_U32: u32 = 2;
const AF_INET6_U32: u32 = 23;
const INVALID_HANDLE: isize = -1;

const CAPTURE_MISSING: &str = "本机没有 pktmon.exe（Windows Server 2019+ 才自带）。";
const PORT_SPEC_EMPTY: &str = "端口列表为空或格式不对（示例 80,443,1000-1010）。";
const KILL_PROTECTED: &str = "拒绝结束系统关键进程或当前进程。";

// ---------------------------------------------------------------- 入口 / 封套

pub fn handle(mode: &str, args: &Value, ctx: &Ctx) -> Option<Value> {
    let m = mode.to_ascii_lowercase();
    let r: Result<(Value, Vec<Value>), String> = match m.as_str() {
        "listening" => cmd_listening(),
        "scan" => cmd_scan(args),
        "dns" => cmd_dns(args),
        "proxy" => cmd_proxy(),
        "connectivity" => cmd_connectivity(args),
        "capture" => cmd_capture(args, ctx),
        "capture-stop" => cmd_capture_stop(ctx),
        "captures" => cmd_captures(ctx),
        "proc-list" => cmd_proc_list(args),
        "proc-tree" => cmd_proc_tree(),
        "proc-detail" => cmd_proc_detail(args),
        "proc-snapshot" => cmd_proc_snapshot(ctx),
        "proc-history" => cmd_proc_history(args, ctx),
        "proc-kill" => cmd_proc_kill(args, ctx),
        _ => return Some(err_envelope(mode, &format!("未知模式：{}", mode))),
    };
    Some(match r {
        Ok((data, items)) => ok_envelope(mode, data, items),
        Err(e) => err_envelope(mode, &e),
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

// ---------------------------------------------------------------- 参数解析（对齐 runner 的 Get-Opt*）

fn opt_get<'a>(args: &'a Value, key: &str) -> Option<&'a Value> {
    match args.get(key) {
        Some(Value::Null) | None => None,
        Some(v) => Some(v),
    }
}

fn opt_str_ps(args: &Value, key: &str, default: &str) -> String {
    match opt_get(args, key) {
        None => default.to_string(),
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
                ps_num_text(f)
            } else {
                n.to_string()
            }
        }
        Some(other) => other.to_string(),
    }
}

fn opt_int_ps(args: &Value, key: &str, default: i32) -> i32 {
    match opt_get(args, key) {
        None => default,
        Some(Value::Number(n)) => {
            if let Some(i) = n.as_i64() {
                if i >= i32::MIN as i64 && i <= i32::MAX as i64 {
                    i as i32
                } else {
                    default
                }
            } else if let Some(f) = n.as_f64() {
                if f.is_finite() && f.fract() == 0.0 && f >= i32::MIN as f64 && f <= i32::MAX as f64 {
                    f as i32
                } else {
                    default
                }
            } else {
                default
            }
        }
        Some(Value::String(s)) => s.trim().parse::<i32>().unwrap_or(default),
        Some(_) => default,
    }
}

fn opt_bool_ps(args: &Value, key: &str, default: bool) -> bool {
    match opt_get(args, key) {
        None => default,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => {
            if let Some(i) = n.as_i64() {
                i == 1
            } else if let Some(f) = n.as_f64() {
                f == 1.0
            } else {
                false
            }
        }
        Some(Value::String(s)) => {
            let l = s.to_ascii_lowercase();
            l == "1" || l == "true" || l == "yes" || l == "on"
        }
        Some(_) => false,
    }
}

// ---------------------------------------------------------------- 数值 / 时间小工具

/// .NET Math.Round 默认是银行家舍入（MidpointRounding.ToEven）
fn round_half_even(x: f64) -> f64 {
    let fl = x.floor();
    let diff = x - fl;
    if diff > 0.5 {
        fl + 1.0
    } else if diff < 0.5 {
        fl
    } else if (fl as i64) % 2 == 0 {
        fl
    } else {
        fl + 1.0
    }
}

fn round_even(v: f64, digits: i32) -> f64 {
    if !v.is_finite() {
        return 0.0;
    }
    let f = 10f64.powi(digits);
    round_half_even(v * f) / f
}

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

/// PowerShell -f / ToString 的 double 文本（整数不带 .0）
fn ps_num_text(v: f64) -> String {
    if !v.is_finite() {
        return "0".to_string();
    }
    if v.fract() == 0.0 && v.abs() < 9_000_000_000_000_000.0 {
        format!("{}", v as i64)
    } else {
        format!("{}", v)
    }
}

fn fmt_ymd_hms(t: &LocalDateTime) -> String {
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        t.year, t.month, t.day, t.hour, t.minute, t.second
    )
}

fn ft_u64(ft: &FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

fn local_from_filetime_u64(v: u64) -> Option<LocalDateTime> {
    let ft = FILETIME {
        dwLowDateTime: (v & 0xFFFF_FFFF) as u32,
        dwHighDateTime: (v >> 32) as u32,
    };
    filetime_to_local(&ft)
}

/// 与 Write-Log 一致：logs\diagplus-yyyyMMdd.log
fn write_log(ctx: &Ctx, message: &str, level: &str) {
    let now = LocalDateTime::now();
    let dir = ctx.logs_dir();
    let _ = ensure_dir(&dir);
    let file = dir.join(format!(
        "diagplus-{:04}{:02}{:02}.log",
        now.year, now.month, now.day
    ));
    let line = format!(
        "[{:02}:{:02}:{:02}] [{}] {}\r\n",
        now.hour, now.minute, now.second, level, message
    );
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&file)
    {
        let _ = f.write_all(line.as_bytes());
    }
}

// ---------------------------------------------------------------- 通用 Win32 小工具

unsafe fn pwstr_to_string(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while len < 32768 && *p.add(len) != 0 {
        len += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
}

fn format_ipv6(b: &[u8; 16]) -> String {
    let mut segs = [0u16; 8];
    for i in 0..8 {
        segs[i] = ((b[i * 2] as u16) << 8) | b[i * 2 + 1] as u16;
    }
    let (mut best_start, mut best_len) = (0usize, 0usize);
    let mut i = 0usize;
    while i < 8 {
        if segs[i] == 0 {
            let s = i;
            while i < 8 && segs[i] == 0 {
                i += 1;
            }
            let l = i - s;
            if l > best_len && l >= 2 {
                best_start = s;
                best_len = l;
            }
        } else {
            i += 1;
        }
    }
    let mut out = String::new();
    let mut idx = 0usize;
    while idx < 8 {
        if best_len > 0 && idx == best_start {
            out.push_str("::");
            idx += best_len;
            continue;
        }
        if !out.is_empty() && !out.ends_with(':') {
            out.push(':');
        }
        out.push_str(&format!("{:x}", segs[idx]));
        idx += 1;
    }
    if out.is_empty() {
        out.push_str("::");
    }
    out
}

fn strip_exe(name: &str) -> String {
    let bytes = name.as_bytes();
    if bytes.len() >= 4 && bytes[bytes.len() - 4..].eq_ignore_ascii_case(b".exe") {
        name[..name.len() - 4].to_string()
    } else {
        name.to_string()
    }
}

fn truncate_ellipsis(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_string();
    }
    let cut: String = s.chars().take(max_chars).collect();
    format!("{}…", cut)
}

// ---------------------------------------------------------------- 进程枚举（Toolhelp + NtQuerySystemInformation）

#[derive(Clone)]
struct ProcEntry {
    pid: u32,
    ppid: u32,
    threads: u32,
    exe: String,
}

fn toolhelp_processes() -> Vec<ProcEntry> {
    let mut out = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE || snap == 0 || snap == INVALID_HANDLE {
            return out;
        }
        let mut pe: PROCESSENTRY32W = std::mem::zeroed();
        pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap, &mut pe);
        while ok != 0 {
            out.push(ProcEntry {
                pid: pe.th32ProcessID,
                ppid: pe.th32ParentProcessID,
                threads: pe.cntThreads,
                exe: from_wide(&pe.szExeFile),
            });
            pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            ok = Process32NextW(snap, &mut pe);
        }
        CloseHandle(snap);
    }
    out
}

/// Get-Process 的 ProcessName：去掉 .exe；PID 0 是 Idle
fn ps_process_name(e: &ProcEntry) -> String {
    if e.pid == 0 {
        "Idle".to_string()
    } else {
        strip_exe(&e.exe)
    }
}

/// Win32_Process.Name：保留 .exe；PID 0 是 System Idle Process
fn wmi_process_name(e: &ProcEntry) -> String {
    if e.pid == 0 {
        "System Idle Process".to_string()
    } else {
        e.exe.clone()
    }
}

#[derive(Clone, Copy)]
struct SysProcInfo {
    handles: u32,
    session: u32,
    ws_bytes: u64,
}

fn ru32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

fn ru64(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        b[off],
        b[off + 1],
        b[off + 2],
        b[off + 3],
        b[off + 4],
        b[off + 5],
        b[off + 6],
        b[off + 7],
    ])
}

/// 一次 NtQuerySystemInformation(SystemProcessInformation) 拿到全部进程的
/// 工作集大小 / 句柄数 / 会话（与 .NET Get-Process 缓存的属性同源，含受保护进程）。
fn system_process_info() -> HashMap<u32, SysProcInfo> {
    let mut map: HashMap<u32, SysProcInfo> = HashMap::new();
    unsafe {
        let f: Option<unsafe extern "system" fn(u32, *mut c_void, u32, *mut u32) -> i32> =
            sym_as(&NTDLL, "NtQuerySystemInformation");
        let f = match f {
            Some(f) => f,
            None => return map,
        };
        let mut cap: usize = 256 * 1024;
        let buf: Vec<u64>;
        let used_len: usize;
        loop {
            let words = (cap + 7) / 8;
            let mut cur = vec![0u64; words];
            let mut ret_len: u32 = 0;
            let status = f(
                5, // SystemProcessInformation
                cur.as_mut_ptr() as *mut c_void,
                (words * 8) as u32,
                &mut ret_len,
            );
            if status == 0 {
                used_len = if ret_len > 0 {
                    (ret_len as usize).min(words * 8)
                } else {
                    words * 8
                };
                buf = cur;
                break;
            }
            if (status as u32) == 0xC000_0004 {
                let need = (ret_len as usize).max(cap + 65536);
                if need > 64 * 1024 * 1024 {
                    return map;
                }
                cap = need;
                continue;
            }
            return map;
        }
        let bytes = std::slice::from_raw_parts(buf.as_ptr() as *const u8, used_len);
        let mut off = 0usize;
        for _ in 0..200000 {
            if off + 152 > bytes.len() {
                break;
            }
            let next = ru32(bytes, off) as usize;
            let pid = ru64(bytes, off + 80) as u32;
            let handles = ru32(bytes, off + 96);
            let session = ru32(bytes, off + 100);
            let ws_bytes = ru64(bytes, off + 144);
            map.insert(
                pid,
                SysProcInfo {
                    handles,
                    session,
                    ws_bytes,
                },
            );
            if next == 0 || next < 8 {
                break;
            }
            off = match off.checked_add(next) {
                Some(v) if v < bytes.len() => v,
                _ => break,
            };
        }
    }
    map
}

struct TimesInfo {
    cpu_sec: f64,
    created: Option<LocalDateTime>,
}

/// 与 Get-Process 的 CPU / StartTime 类似：拿不到句柄（受保护进程）时返回 None
fn process_times(pid: u32) -> Option<TimesInfo> {
    unsafe {
        let mut h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h == 0 {
            h = OpenProcess(PROCESS_QUERY_INFORMATION, 0, pid);
        }
        if h == 0 {
            return None;
        }
        let mut c: FILETIME = std::mem::zeroed();
        let mut e: FILETIME = std::mem::zeroed();
        let mut k: FILETIME = std::mem::zeroed();
        let mut u: FILETIME = std::mem::zeroed();
        let ok = GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u);
        CloseHandle(h);
        if ok == 0 {
            return None;
        }
        let cpu = (ft_u64(&k) + ft_u64(&u)) as f64 / 10_000_000.0;
        let created = filetime_to_local(&c);
        Some(TimesInfo {
            cpu_sec: cpu,
            created,
        })
    }
}

fn process_mem_fallback(pid: u32) -> u64 {
    unsafe {
        let mut h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h == 0 {
            h = OpenProcess(PROCESS_QUERY_INFORMATION, 0, pid);
        }
        if h == 0 {
            return 0;
        }
        let mut pmc: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        let ok = K32GetProcessMemoryInfo(h, &mut pmc, pmc.cb);
        CloseHandle(h);
        if ok != 0 {
            pmc.WorkingSetSize as u64
        } else {
            0
        }
    }
}

fn session_fallback(pid: u32) -> u32 {
    unsafe {
        let mut sid: u32 = 0;
        if ProcessIdToSessionId(pid, &mut sid) != 0 {
            sid
        } else {
            0
        }
    }
}

fn image_path(pid: u32) -> String {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h == 0 {
            return String::new();
        }
        let mut buf = vec![0u16; 32768];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len);
        CloseHandle(h);
        if ok == 0 {
            String::new()
        } else {
            String::from_utf16_lossy(&buf[..len as usize])
        }
    }
}

unsafe fn read_proc_mem(handle: HANDLE, addr: usize, buf: *mut u8, len: usize) -> bool {
    let mut read: usize = 0;
    ReadProcessMemory(
        handle,
        addr as *const c_void,
        buf as *mut c_void,
        len,
        &mut read,
    ) != 0
        && read == len
}

unsafe fn read_proc_usize(handle: HANDLE, addr: usize) -> Option<usize> {
    let mut raw = [0u8; 8];
    if !read_proc_mem(handle, addr, raw.as_mut_ptr(), 8) {
        return None;
    }
    Some(usize::from_le_bytes(raw))
}

/// 通过 PEB 读取命令行（x64；与 WMI Win32_Process.CommandLine 同源）。失败返回空串。
fn process_command_line(pid: u32) -> String {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, 0, pid);
        if h == 0 {
            return String::new();
        }
        let f: Option<unsafe extern "system" fn(HANDLE, u32, *mut c_void, u32, *mut u32) -> i32> =
            sym_as(&NTDLL, "NtQueryInformationProcess");
        if let Some(ntq) = f {
            let mut pbi = [0u8; 64];
            let mut ret: u32 = 0;
            let status = ntq(h, 0, pbi.as_mut_ptr() as *mut c_void, 48, &mut ret);
            if status >= 0 {
                let peb = usize::from_le_bytes(pbi[8..16].try_into().unwrap());
                if peb != 0 {
                    if let Some(pp) = read_proc_usize(h, peb + 0x20) {
                        if pp != 0 {
                            let mut us = [0u8; 16];
                            if read_proc_mem(h, pp + 0x70, us.as_mut_ptr(), 16) {
                                let len = u16::from_le_bytes([us[0], us[1]]) as usize;
                                let buf = usize::from_le_bytes(us[8..16].try_into().unwrap());
                                if len > 0 && buf != 0 {
                                    let mut w = vec![0u16; len / 2];
                                    if read_proc_mem(h, buf, w.as_mut_ptr() as *mut u8, len)
                                        && !w.is_empty()
                                    {
                                        CloseHandle(h);
                                        return String::from_utf16_lossy(&w);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        CloseHandle(h);
    }
    String::new()
}

// ---------------------------------------------------------------- 服务枚举（Win32_Service 等价）

fn list_services() -> Vec<(String, u32)> {
    let mut result: Vec<(String, u32)> = Vec::new();
    unsafe {
        let scm = OpenSCManagerW(
            std::ptr::null(),
            std::ptr::null(),
            SC_MANAGER_CONNECT | SC_MANAGER_ENUMERATE_SERVICE,
        );
        if scm == 0 {
            return result;
        }
        let mut resume: u32 = 0;
        loop {
            let mut probe_resume = resume;
            let mut needed: u32 = 0;
            let mut dummy: u32 = 0;
            EnumServicesStatusExW(
                scm,
                SC_ENUM_PROCESS_INFO,
                0x3F,
                SERVICE_STATE_ALL,
                std::ptr::null_mut(),
                0,
                &mut needed,
                &mut dummy,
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
                0x3F,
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
                let st = &e.ServiceStatusProcess;
                // Win32_Service 只含 Win32 服务（own / share / interactive），不含驱动
                if (st.dwServiceType & 0x30) == 0 {
                    continue;
                }
                let name = pwstr_to_string(e.lpServiceName);
                if name.is_empty() {
                    continue;
                }
                result.push((name, st.dwProcessId));
            }
            if ok != 0 {
                break;
            }
            if err == ERROR_MORE_DATA {
                continue;
            }
            break;
        }
        CloseServiceHandle(scm);
    }
    // 保持 SCM 枚举顺序（与 Win32_Service 返回顺序一致：机器服务按名称不区分大小写，
    // 每用户服务排在后面）
    result
}

// ---------------------------------------------------------------- TCP / UDP 表（GetExtended*Table）

#[derive(Clone)]
struct ListenerRow {
    address: String,
    port: u16,
    pid: u32,
}

fn parse_ipv4_dword(v: u32) -> String {
    format!(
        "{}.{}.{}.{}",
        v & 0xFF,
        (v >> 8) & 0xFF,
        (v >> 16) & 0xFF,
        (v >> 24) & 0xFF
    )
}

fn parse_port_dword(v: u32) -> u16 {
    ((v & 0xFFFF) as u16).swap_bytes()
}

fn query_ext_table(is_tcp: bool, family: u32, class: i32) -> Vec<u8> {
    let mut cap: usize = 16384;
    loop {
        let words = (cap + 7) / 8;
        let mut buf = vec![0u64; words];
        let mut size: u32 = (words * 8) as u32;
        let ret = unsafe {
            if is_tcp {
                GetExtendedTcpTable(
                    buf.as_mut_ptr() as *mut c_void,
                    &mut size,
                    0,
                    family,
                    class,
                    0,
                )
            } else {
                GetExtendedUdpTable(
                    buf.as_mut_ptr() as *mut c_void,
                    &mut size,
                    0,
                    family,
                    class,
                    0,
                )
            }
        };
        if ret == 0 {
            let n = (size as usize).min(words * 8);
            let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, n) };
            return bytes.to_vec();
        }
        if ret == ERROR_INSUFFICIENT_BUFFER && (size as usize) + 64 > cap {
            let next = (size as usize) + 64;
            if next > 32 * 1024 * 1024 {
                return Vec::new();
            }
            cap = next;
            continue;
        }
        return Vec::new();
    }
}

fn parse_tcp_v4(bytes: &[u8]) -> Vec<ListenerRow> {
    let mut out = Vec::new();
    if bytes.len() < 4 {
        return out;
    }
    let count = ru32(bytes, 0) as usize;
    for i in 0..count {
        let off = 4 + i * 24;
        if off + 24 > bytes.len() {
            break;
        }
        let addr = parse_ipv4_dword(ru32(bytes, off + 4));
        let port = parse_port_dword(ru32(bytes, off + 8));
        let pid = ru32(bytes, off + 20);
        out.push(ListenerRow { address: addr, port, pid });
    }
    out
}

fn parse_tcp_v6(bytes: &[u8]) -> Vec<ListenerRow> {
    let mut out = Vec::new();
    if bytes.len() < 4 {
        return out;
    }
    let count = ru32(bytes, 0) as usize;
    for i in 0..count {
        let off = 4 + i * 56;
        if off + 56 > bytes.len() {
            break;
        }
        let mut b = [0u8; 16];
        b.copy_from_slice(&bytes[off..off + 16]);
        let scope = ru32(bytes, off + 16);
        let port = parse_port_dword(ru32(bytes, off + 20));
        let pid = ru32(bytes, off + 52);
        let mut addr = format_ipv6(&b);
        if scope != 0 {
            addr.push_str(&format!("%{}", scope));
        }
        out.push(ListenerRow { address: addr, port, pid });
    }
    out
}

fn parse_udp_v4(bytes: &[u8]) -> Vec<ListenerRow> {
    let mut out = Vec::new();
    if bytes.len() < 4 {
        return out;
    }
    let count = ru32(bytes, 0) as usize;
    for i in 0..count {
        let off = 4 + i * 12;
        if off + 12 > bytes.len() {
            break;
        }
        let addr = parse_ipv4_dword(ru32(bytes, off));
        let port = parse_port_dword(ru32(bytes, off + 4));
        let pid = ru32(bytes, off + 8);
        out.push(ListenerRow { address: addr, port, pid });
    }
    out
}

fn parse_udp_v6(bytes: &[u8]) -> Vec<ListenerRow> {
    let mut out = Vec::new();
    if bytes.len() < 4 {
        return out;
    }
    let count = ru32(bytes, 0) as usize;
    for i in 0..count {
        let off = 4 + i * 28;
        if off + 28 > bytes.len() {
            break;
        }
        let mut b = [0u8; 16];
        b.copy_from_slice(&bytes[off..off + 16]);
        let scope = ru32(bytes, off + 16);
        let port = parse_port_dword(ru32(bytes, off + 20));
        let pid = ru32(bytes, off + 24);
        let mut addr = format_ipv6(&b);
        if scope != 0 {
            addr.push_str(&format!("%{}", scope));
        }
        out.push(ListenerRow { address: addr, port, pid });
    }
    out
}

/// TCP 监听端口（等价 Get-GuiReadyTcpListeners：Get-NetTCPConnection -State Listen 或 netstat -ano -p tcp）
/// 顺序与 Get-NetTCPConnection 类似：IPv6 在前、IPv4 在后。
fn tcp_listeners() -> Vec<ListenerRow> {
    let mut out = Vec::new();
    let v6 = query_ext_table(true, AF_INET6_U32, TCP_TABLE_OWNER_PID_LISTENER);
    out.extend(parse_tcp_v6(&v6));
    let v4 = query_ext_table(true, AF_INET_U32, TCP_TABLE_OWNER_PID_LISTENER);
    out.extend(parse_tcp_v4(&v4));
    out
}

/// UDP 端点（等价 Get-GuiReadyUdpEndpoints）
fn udp_endpoints() -> Vec<ListenerRow> {
    let mut out = Vec::new();
    let v6 = query_ext_table(false, AF_INET6_U32, UDP_TABLE_OWNER_PID);
    out.extend(parse_udp_v6(&v6));
    let v4 = query_ext_table(false, AF_INET_U32, UDP_TABLE_OWNER_PID);
    out.extend(parse_udp_v4(&v4));
    out
}

// ---------------------------------------------------------------- 进程列表

struct ProcListRow {
    id: u32,
    name: String,
    cpu_sec: f64,
    mem_mb: f64,
    session: u32,
    services: String,
    ports: String,
    command_line: String,
}

fn build_proc_list(top: i32) -> Vec<ProcListRow> {
    let entries = toolhelp_processes();
    let sysinfo = system_process_info();

    let services = list_services();
    let mut svc_map: HashMap<u32, Vec<String>> = HashMap::new();
    for (name, pid) in &services {
        if *pid > 0 {
            svc_map.entry(*pid).or_default().push(name.clone());
        }
    }

    let listeners = tcp_listeners();
    let mut port_map: HashMap<u32, BTreeSet<u16>> = HashMap::new();
    for l in &listeners {
        port_map.entry(l.pid).or_default().insert(l.port);
    }

    let mut rows: Vec<ProcListRow> = Vec::with_capacity(entries.len());
    for e in &entries {
        let cpu = process_times(e.pid).map(|t| t.cpu_sec).unwrap_or(0.0);
        let ws = sysinfo
            .get(&e.pid)
            .map(|s| s.ws_bytes)
            .unwrap_or_else(|| process_mem_fallback(e.pid));
        let session = sysinfo
            .get(&e.pid)
            .map(|s| s.session)
            .unwrap_or_else(|| session_fallback(e.pid));

        let cpu_r = round_even(cpu, 1);
        let mem_r = round_even(ws as f64 / 1048576.0, 1);

        let svc_text = svc_map
            .get(&e.pid)
            .map(|v| v.join(","))
            .unwrap_or_default();
        let port_text = port_map
            .get(&e.pid)
            .map(|s| s.iter().map(|p| p.to_string()).collect::<Vec<String>>().join(","))
            .unwrap_or_default();

        let cmd_raw = process_command_line(e.pid);
        let cmd = truncate_ellipsis(&cmd_raw, 240);

        rows.push(ProcListRow {
            id: e.pid,
            name: ps_process_name(e),
            cpu_sec: cpu_r,
            mem_mb: mem_r,
            session,
            services: svc_text,
            ports: port_text,
            command_line: cmd,
        });
    }

    rows.sort_by(|a, b| {
        b.cpu_sec
            .partial_cmp(&a.cpu_sec)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                b.mem_mb
                    .partial_cmp(&a.mem_mb)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });
    let take = top.max(1) as usize;
    rows.truncate(take);
    rows
}

fn proc_list_row_json(r: &ProcListRow) -> Value {
    json!({
        "Id": r.id,
        "Name": r.name,
        "CpuSec": num_json(r.cpu_sec),
        "MemMB": num_json(r.mem_mb),
        "Session": r.session,
        "Services": r.services,
        "Ports": r.ports,
        "CommandLine": r.command_line,
    })
}

fn cmd_proc_list(args: &Value) -> Result<(Value, Vec<Value>), String> {
    let top = opt_int_ps(args, "Top", 80);
    let rows = build_proc_list(top);
    let items: Vec<Value> = rows.iter().map(proc_list_row_json).collect();
    Ok((json!({ "Count": items.len() }), items))
}

// ---------------------------------------------------------------- 进程树

struct TreeProc {
    pid: u32,
    ppid: u32,
    name: String,
}

fn walk_tree(
    pid: u32,
    depth: usize,
    procs: &HashMap<u32, TreeProc>,
    children: &HashMap<u32, Vec<u32>>,
    rows: &mut Vec<Value>,
    max: usize,
) {
    if rows.len() >= max {
        return;
    }
    let p = match procs.get(&pid) {
        Some(p) => p,
        None => return,
    };
    let pad = "  ".repeat(depth);
    let text = format!("{}{} ({})", pad, p.name, p.pid);
    rows.push(json!({
        "Id": p.pid,
        "Name": p.name,
        "Depth": depth,
        "Text": text,
        "Parent": p.ppid,
    }));
    if let Some(cs) = children.get(&pid) {
        for c in cs {
            if rows.len() >= max {
                return;
            }
            walk_tree(*c, depth + 1, procs, children, rows, max);
        }
    }
}

fn cmd_proc_tree() -> Result<(Value, Vec<Value>), String> {
    let entries = toolhelp_processes();
    let mut procs: HashMap<u32, TreeProc> = HashMap::new();
    for e in &entries {
        procs.insert(
            e.pid,
            TreeProc {
                pid: e.pid,
                ppid: e.ppid,
                name: wmi_process_name(e),
            },
        );
    }
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for e in &entries {
        children.entry(e.ppid).or_default().push(e.pid);
    }
    for v in children.values_mut() {
        v.sort_unstable();
    }
    let mut roots: Vec<u32> = entries
        .iter()
        .filter(|e| !procs.contains_key(&e.ppid))
        .map(|e| e.pid)
        .collect();
    roots.sort_unstable();

    let mut rows: Vec<Value> = Vec::new();
    let max = 400;
    for r in roots {
        if rows.len() >= max {
            break;
        }
        walk_tree(r, 0, &procs, &children, &mut rows, max);
    }
    Ok((json!({ "Count": rows.len() }), rows))
}

// ---------------------------------------------------------------- 进程详情

fn cmd_proc_detail(args: &Value) -> Result<(Value, Vec<Value>), String> {
    let id = opt_int_ps(args, "Id", 0);
    let entries = toolhelp_processes();
    let entry = if id >= 0 {
        entries.iter().find(|e| e.pid == id as u32).cloned()
    } else {
        None
    };
    let sysinfo = system_process_info();

    let (name, parent_id, threads) = match &entry {
        Some(e) => (wmi_process_name(e), e.ppid, e.threads),
        None => (String::new(), 0u32, 0u32),
    };

    let pid_opt = if id >= 0 { Some(id as u32) } else { None };
    let times = pid_opt.and_then(process_times);
    let cpu_sec = times.as_ref().map(|t| t.cpu_sec).unwrap_or(0.0);
    let start_time = times
        .as_ref()
        .and_then(|t| t.created.as_ref())
        .map(fmt_ymd_hms)
        .unwrap_or_default();

    let (mem_mb, handles) = match pid_opt {
        Some(p) => {
            let ws = sysinfo
                .get(&p)
                .map(|s| s.ws_bytes)
                .unwrap_or_else(|| process_mem_fallback(p));
            let hc = sysinfo
                .get(&p)
                .map(|s| s.handles)
                .unwrap_or_else(|| get_handle_count(p));
            (round_even(ws as f64 / 1048576.0, 1), hc)
        }
        None => (0.0, 0),
    };

    let command_line = match &entry {
        Some(e) => process_command_line(e.pid),
        None => String::new(),
    };
    let executable_path = match &entry {
        Some(e) => image_path(e.pid),
        None => String::new(),
    };

    let services = list_services();
    let svc_text = match pid_opt {
        Some(p) => services
            .iter()
            .filter(|(_, sp)| *sp == p)
            .map(|(n, _)| n.clone())
            .collect::<Vec<String>>()
            .join(","),
        None => String::new(),
    };

    let listeners = tcp_listeners();
    let ports_text = match pid_opt {
        Some(p) => listeners
            .iter()
            .filter(|l| l.pid == p)
            .map(|l| format!("{}:{}", l.address, l.port))
            .collect::<Vec<String>>()
            .join(","),
        None => String::new(),
    };

    let data = json!({
        "Id": id,
        "Name": name,
        "ParentId": parent_id,
        "CommandLine": command_line,
        "ExecutablePath": executable_path,
        "CpuSec": num_json(round_even(cpu_sec, 1)),
        "MemMB": num_json(mem_mb),
        "Threads": threads,
        "Handles": handles,
        "Services": svc_text,
        "Ports": ports_text,
        "StartTime": start_time,
    });
    Ok((data, Vec::new()))
}

fn get_handle_count(pid: u32) -> u32 {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h == 0 {
            return 0;
        }
        let mut count: u32 = 0;
        let ok = GetProcessHandleCount(h, &mut count);
        CloseHandle(h);
        if ok != 0 {
            count
        } else {
            0
        }
    }
}

// ---------------------------------------------------------------- 进程快照 / 历史

fn cmd_proc_snapshot(ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let top = build_proc_list(10);
    let now = LocalDateTime::now();
    let dir = ctx.join("state\\metrics");
    ensure_dir(&dir).map_err(|e| format!("创建快照目录失败：{}", e))?;
    let file = dir.join(format!("top-{:04}{:02}.csv", now.year, now.month));
    let file_text = file.to_string_lossy().into_owned();

    let mut out = String::new();
    if !file.exists() {
        out.push_str("Time,Id,Name,CpuSec,MemMB,CommandLine\r\n");
    }
    let t = fmt_ymd_hms(&now);
    for p in &top {
        let cmd: String = p
            .command_line
            .chars()
            .map(|c| if c == '\r' || c == '\n' || c == ',' { ' ' } else { c })
            .collect();
        out.push_str(&format!(
            "{},{},{},{},{},{}\r\n",
            t,
            p.id,
            p.name,
            ps_num_text(p.cpu_sec),
            ps_num_text(p.mem_mb),
            cmd
        ));
    }
    if let Err(e) = append_text(&file, &out) {
        return Err(format!("写入进程快照失败：{}", e));
    }
    write_log(ctx, &format!("已记录 Top {} 进程快照。", top.len()), "OK");
    Ok((
        json!({ "Count": top.len(), "File": file_text }),
        Vec::new(),
    ))
}

fn append_text(path: &Path, text: &str) -> std::io::Result<()> {
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    f.write_all(text.as_bytes())
}

fn cmd_proc_history(args: &Value, ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let days = opt_int_ps(args, "Days", 7);
    let since_days = days.max(1) as i64;
    let today = Local::now().date_naive();
    let since_date = today - ChronoDuration::days(since_days);
    let since = since_date.and_hms_opt(0, 0, 0).unwrap();

    let dir = ctx.join("state\\metrics");
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().into_owned();
            let lower = name.to_ascii_lowercase();
            if !lower.starts_with("top-") || !lower.ends_with(".csv") {
                continue;
            }
            let md = match ent.metadata() {
                Ok(m) => m,
                Err(_) => continue,
            };
            if !md.is_file() {
                continue;
            }
            files.push((name, ent.path()));
        }
    }
    files.sort_by(|a, b| {
        a.0.to_ascii_lowercase()
            .cmp(&b.0.to_ascii_lowercase())
            .then_with(|| a.0.cmp(&b.0))
    });

    struct HistRow {
        time: String,
        id: i64,
        name: String,
        cpu: f64,
        mem: f64,
        cmd: String,
    }
    let mut rows: Vec<HistRow> = Vec::new();

    for (_, path) in &files {
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(_) => continue,
        };
        let bytes = if bytes.len() >= 3 && bytes[0] == 0xEF && bytes[1] == 0xBB && bytes[2] == 0xBF {
            &bytes[3..]
        } else {
            &bytes[..]
        };
        let text = match std::str::from_utf8(bytes) {
            Ok(s) => s.to_string(),
            Err(_) => decode_ansi(bytes),
        };
        let records = parse_csv_records(&text);
        if records.is_empty() {
            continue;
        }
        let header = &records[0];
        let find = |name: &str| -> Option<usize> {
            header.iter().position(|h| h.trim().eq_ignore_ascii_case(name))
        };
        let i_time = find("Time");
        let i_id = find("Id");
        let i_name = find("Name");
        let i_cpu = find("CpuSec");
        let i_mem = find("MemMB");
        let i_cmd = find("CommandLine");
        let i_time = match i_time {
            Some(v) => v,
            None => continue,
        };
        for rec in records.iter().skip(1) {
            if rec.len() == 1 && rec[0].is_empty() {
                continue;
            }
            let get = |idx: Option<usize>| -> String {
                idx.and_then(|i| rec.get(i))
                    .cloned()
                    .unwrap_or_default()
            };
            let time_raw = get(Some(i_time));
            let dt = match parse_local_dt(time_raw.trim()) {
                Some(d) => d,
                None => continue,
            };
            if dt < since {
                continue;
            }
            rows.push(HistRow {
                time: dt.format("%Y-%m-%d %H:%M:%S").to_string(),
                id: get(i_id).trim().parse::<i64>().unwrap_or(0),
                name: get(i_name),
                cpu: get(i_cpu).trim().parse::<f64>().unwrap_or(0.0),
                mem: get(i_mem).trim().parse::<f64>().unwrap_or(0.0),
                cmd: get(i_cmd),
            });
        }
    }

    rows.sort_by(|a, b| b.time.cmp(&a.time));
    rows.truncate(500);

    let items: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "Time": r.time,
                "Id": r.id,
                "Name": r.name,
                "CpuSec": num_json(r.cpu),
                "MemMB": num_json(r.mem),
                "CommandLine": r.cmd,
            })
        })
        .collect();
    Ok((json!({ "Count": items.len() }), items))
}

fn parse_local_dt(s: &str) -> Option<NaiveDateTime> {
    if s.is_empty() {
        return None;
    }
    NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S")
        .ok()
        .or_else(|| NaiveDateTime::parse_from_str(s, "%Y/%m/%d %H:%M:%S").ok())
        .or_else(|| NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S").ok())
}

/// 与 PowerShell Import-Csv 接近的宽松 CSV 解析：
/// 字段起始的引号进入引用态；闭合引号后若还有字符则按字面续接，直到逗号/换行。
fn parse_csv_records(text: &str) -> Vec<Vec<String>> {
    let mut records: Vec<Vec<String>> = Vec::new();
    let mut rec: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut field_start = true;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    cur.push('"');
                    chars.next();
                } else {
                    in_quotes = false;
                }
            } else {
                cur.push(ch);
            }
        } else {
            match ch {
                ',' => {
                    rec.push(std::mem::take(&mut cur));
                    field_start = true;
                }
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    rec.push(std::mem::take(&mut cur));
                    records.push(std::mem::take(&mut rec));
                    field_start = true;
                }
                '\n' => {
                    rec.push(std::mem::take(&mut cur));
                    records.push(std::mem::take(&mut rec));
                    field_start = true;
                }
                '"' if field_start => {
                    in_quotes = true;
                    field_start = false;
                }
                _ => {
                    cur.push(ch);
                    field_start = false;
                }
            }
        }
    }
    if !cur.is_empty() || !rec.is_empty() {
        rec.push(cur);
        records.push(rec);
    }
    records
}

// ---------------------------------------------------------------- 列出 / 扫描 / 连通性

fn cmd_listening() -> Result<(Value, Vec<Value>), String> {
    let entries = toolhelp_processes();
    let mut names: HashMap<u32, String> = HashMap::new();
    for e in &entries {
        names.insert(e.pid, ps_process_name(e));
    }
    struct Row {
        protocol: &'static str,
        address: String,
        port: u16,
        pid: u32,
        process: String,
    }
    let mut rows: Vec<Row> = Vec::new();
    for l in tcp_listeners() {
        let process = names.get(&l.pid).cloned().unwrap_or_default();
        rows.push(Row {
            protocol: "TCP",
            address: l.address,
            port: l.port,
            pid: l.pid,
            process,
        });
    }
    for u in udp_endpoints() {
        rows.push(Row {
            protocol: "UDP",
            address: u.address,
            port: u.port,
            pid: u.pid,
            process: String::new(),
        });
    }
    rows.sort_by_key(|r| r.port);
    let items: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "Protocol": r.protocol,
                "Address": r.address,
                "Port": r.port,
                "PID": r.pid,
                "Process": r.process,
            })
        })
        .collect();
    Ok((json!({ "Count": items.len() }), items))
}

fn split_target_list(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for ch in s.chars() {
        if ch == ',' || ch == ';' || ch == '，' || ch == '；' || ch.is_whitespace() {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out.into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

fn expand_port_spec(spec: &str) -> Vec<i64> {
    let mut ports: Vec<i64> = Vec::new();
    let mut seen: HashSet<i64> = HashSet::new();
    let re_range = regex::Regex::new(r"^(\d+)\s*-\s*(\d+)$").unwrap();
    for raw in split_target_list(spec) {
        let t = raw.trim();
        if t.is_empty() {
            continue;
        }
        if let Some(cap) = re_range.captures(t) {
            let mut a = cap.get(1).and_then(|m| m.as_str().parse::<i64>().ok()).unwrap_or(0);
            let mut b = cap.get(2).and_then(|m| m.as_str().parse::<i64>().ok()).unwrap_or(0);
            if a > b {
                std::mem::swap(&mut a, &mut b);
            }
            let mut p = a;
            while p <= b && ports.len() < 500 {
                if seen.insert(p) {
                    ports.push(p);
                }
                if p == i64::MAX {
                    break;
                }
                p += 1;
            }
        } else {
            let mut parsed = None;
            let trimmed = t.strip_prefix('+').unwrap_or(t);
            if !trimmed.is_empty() && trimmed.bytes().all(|c| c.is_ascii_digit()) {
                if let Ok(n) = trimmed.parse::<i64>() {
                    if n >= 1 && n <= 65535 {
                        parsed = Some(n);
                    }
                }
            }
            if let Some(n) = parsed {
                if seen.insert(n) {
                    ports.push(n);
                }
            }
            if ports.len() >= 500 {
                break;
            }
        }
    }
    ports
}

fn resolve_host(host: &str, port: u16) -> Vec<SocketAddr> {
    let h = host.trim();
    let h = h.strip_prefix('[').and_then(|s| s.strip_suffix(']')).unwrap_or(h);
    if h.is_empty() {
        return Vec::new();
    }
    if let Ok(ip) = h.parse::<IpAddr>() {
        return vec![SocketAddr::new(ip, port)];
    }
    match (h, port).to_socket_addrs() {
        Ok(it) => {
            let mut v: Vec<SocketAddr> = it.collect();
            v.dedup();
            v
        }
        Err(_) => Vec::new(),
    }
}

fn tcp_probe(host: &str, port: i64, timeout_ms: i64) -> bool {
    if !(0..=65535).contains(&port) {
        return false;
    }
    let total = Duration::from_millis(if timeout_ms <= 0 { 1 } else { timeout_ms as u64 });
    let start = Instant::now();
    let addrs = resolve_host(host, port as u16);
    for addr in addrs {
        let elapsed = start.elapsed();
        if elapsed >= total {
            return false;
        }
        let remain = total - elapsed;
        let remain = remain.max(Duration::from_millis(1));
        if TcpStream::connect_timeout(&addr, remain).is_ok() {
            return true;
        }
    }
    false
}

fn cmd_scan(args: &Value) -> Result<(Value, Vec<Value>), String> {
    let target = opt_str_ps(args, "Target", "127.0.0.1");
    let ports_raw = opt_str_ps(args, "Ports", "80,443,3389");
    let timeout_ms = opt_int_ps(args, "TimeoutMs", 800) as i64;
    let ports = expand_port_spec(&ports_raw);
    if ports.is_empty() {
        return Err(PORT_SPEC_EMPTY.to_string());
    }

    let listeners = tcp_listeners();
    let mut owners: HashMap<u16, u32> = HashMap::new();
    for l in &listeners {
        owners.insert(l.port, l.pid);
    }
    let entries = toolhelp_processes();
    let mut names: HashMap<u32, String> = HashMap::new();
    for e in &entries {
        names.insert(e.pid, ps_process_name(e));
    }

    let mut items: Vec<Value> = Vec::with_capacity(ports.len());
    for p in ports {
        let sw = Instant::now();
        let open = tcp_probe(&target, p, timeout_ms);
        let ms = sw.elapsed().as_millis() as i64;
        let pid2 = if (0..=65535).contains(&p) {
            owners.get(&(p as u16)).copied().unwrap_or(0)
        } else {
            0
        };
        let pname = if pid2 > 0 {
            names.get(&pid2).cloned().unwrap_or_default()
        } else {
            String::new()
        };
        items.push(json!({
            "Port": p,
            "Open": open,
            "LatencyMs": ms,
            "PID": pid2,
            "Process": pname,
        }));
    }
    Ok((
        json!({ "Count": items.len(), "Target": target }),
        items,
    ))
}

fn icmp_ping(host: &str) -> bool {
    let h = host.trim();
    if h.is_empty() {
        return false;
    }
    let addrs = resolve_host(h, 0);
    let mut v4: Option<Ipv4Addr> = None;
    for a in &addrs {
        if let IpAddr::V4(ip) = a.ip() {
            v4 = Some(ip);
            break;
        }
    }
    if let Some(ip) = v4 {
        unsafe {
            let handle = IcmpCreateFile();
            if handle == 0 || handle == INVALID_HANDLE_VALUE || handle == INVALID_HANDLE {
                return ping_exe_fallback(h);
            }
            let payload = [0u8; 32];
            let mut reply = vec![0u8; 1024];
            let dest = u32::from_ne_bytes(ip.octets());
            let n = IcmpSendEcho(
                handle,
                dest,
                payload.as_ptr() as *const c_void,
                payload.len() as u16,
                std::ptr::null(),
                reply.as_mut_ptr() as *mut c_void,
                reply.len() as u32,
                2000,
            );
            IcmpCloseHandle(handle);
            if n == 0 {
                return false;
            }
            let r = &*(reply.as_ptr() as *const ICMP_ECHO_REPLY);
            r.Status == 0
        }
    } else {
        ping_exe_fallback(h)
    }
}

fn ping_exe_fallback(host: &str) -> bool {
    let out = run("ping.exe", &["-n", "1", "-w", "2000", host], None, 6000);
    out.code == Some(0)
}

fn cmd_connectivity(args: &Value) -> Result<(Value, Vec<Value>), String> {
    let targets = opt_str_ps(args, "Targets", "127.0.0.1:445");
    let re = regex::Regex::new(r"^(.*):(\d+)$").unwrap();
    let mut items: Vec<Value> = Vec::new();
    for t in split_target_list(&targets) {
        let mut host = t.clone();
        let mut port: i64 = 0;
        if let Some(cap) = re.captures(&t) {
            host = cap.get(1).map(|m| m.as_str()).unwrap_or("").to_string();
            port = cap
                .get(2)
                .and_then(|m| m.as_str().parse::<i64>().ok())
                .unwrap_or(0);
        }
        let sw = Instant::now();
        let ok = if port > 0 {
            tcp_probe(&host, port, 1500)
        } else {
            icmp_ping(&host)
        };
        let ms = sw.elapsed().as_millis() as i64;
        items.push(json!({
            "Target": t,
            "Ok": ok,
            "LatencyMs": ms,
        }));
    }
    Ok((json!({ "Count": items.len() }), items))
}

// ---------------------------------------------------------------- DNS

struct DnsRow {
    name: String,
    rtype: &'static str,
    value: String,
    ttl: u32,
}

fn next_dns_id() -> u16 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id() as u128;
    (((nanos ^ (pid << 17)) ^ (nanos >> 13)) & 0xFFFF) as u16
}

fn dns_build_query(name: &str, qtype: u16, id: u16) -> Result<Vec<u8>, String> {
    let trimmed = name.trim().trim_end_matches('.');
    if trimmed.is_empty() {
        return Err("名称为空".to_string());
    }
    let mut q: Vec<u8> = Vec::with_capacity(64);
    q.extend_from_slice(&id.to_be_bytes());
    q.extend_from_slice(&[0x01, 0x00]); // RD
    q.extend_from_slice(&1u16.to_be_bytes());
    q.extend_from_slice(&0u16.to_be_bytes());
    q.extend_from_slice(&0u16.to_be_bytes());
    q.extend_from_slice(&0u16.to_be_bytes());
    for label in trimmed.split('.') {
        let bytes = label.as_bytes();
        if bytes.is_empty() {
            return Err(format!("域名格式不正确：{}", name));
        }
        if bytes.len() > 63 {
            return Err(format!("域名标签过长：{}", name));
        }
        q.push(bytes.len() as u8);
        q.extend_from_slice(bytes);
    }
    q.push(0);
    q.extend_from_slice(&qtype.to_be_bytes());
    q.extend_from_slice(&1u16.to_be_bytes());
    Ok(q)
}

fn dns_read_name(buf: &[u8], start: usize) -> Option<(String, usize)> {
    if start >= buf.len() {
        return None;
    }
    let mut pos = start;
    let mut jumped = false;
    let mut end = start;
    let mut labels: Vec<String> = Vec::new();
    let mut hops = 0usize;
    loop {
        if pos >= buf.len() {
            return None;
        }
        let len = buf[pos];
        if len == 0 {
            if !jumped {
                end = pos + 1;
            }
            break;
        }
        if len & 0xC0 == 0xC0 {
            if pos + 1 >= buf.len() {
                return None;
            }
            let ptr = (((len & 0x3F) as usize) << 8) | (buf[pos + 1] as usize);
            if !jumped {
                end = pos + 2;
                jumped = true;
            }
            pos = ptr;
            hops += 1;
            if hops > 64 {
                return None;
            }
            continue;
        }
        if len & 0xC0 != 0 {
            return None;
        }
        let l = len as usize;
        if pos + 1 + l > buf.len() {
            return None;
        }
        labels.push(String::from_utf8_lossy(&buf[pos + 1..pos + 1 + l]).into_owned());
        pos += 1 + l;
        if !jumped {
            end = pos;
        }
    }
    Some((labels.join("."), end))
}

fn dns_parse_response(buf: &[u8], id: u16) -> Result<Vec<DnsRow>, String> {
    if buf.len() < 12 {
        return Err("DNS 响应过短".to_string());
    }
    let rid = u16::from_be_bytes([buf[0], buf[1]]);
    if rid != id {
        return Err("DNS 响应 ID 不匹配".to_string());
    }
    let flags = u16::from_be_bytes([buf[2], buf[3]]);
    if flags & 0x8000 == 0 {
        return Err("DNS 响应不是应答报文".to_string());
    }
    let rcode = flags & 0x000F;
    if rcode != 0 {
        return Err(format!("DNS 服务器返回错误码 {}", rcode));
    }
    let qd = u16::from_be_bytes([buf[4], buf[5]]) as usize;
    let an = u16::from_be_bytes([buf[6], buf[7]]) as usize;
    let mut pos = 12usize;
    for _ in 0..qd {
        let (_, np) = match dns_read_name(buf, pos) {
            Some(v) => v,
            None => return Err("DNS 响应问题段损坏".to_string()),
        };
        pos = np + 4;
        if pos > buf.len() {
            return Err("DNS 响应问题段损坏".to_string());
        }
    }
    let mut rows: Vec<DnsRow> = Vec::new();
    for _ in 0..an {
        if pos >= buf.len() {
            break;
        }
        let (owner, np) = match dns_read_name(buf, pos) {
            Some(v) => v,
            None => break,
        };
        pos = np;
        if pos + 10 > buf.len() {
            break;
        }
        let rtype = u16::from_be_bytes([buf[pos], buf[pos + 1]]);
        let ttl = u32::from_be_bytes([buf[pos + 4], buf[pos + 5], buf[pos + 6], buf[pos + 7]]);
        let rdlen = u16::from_be_bytes([buf[pos + 8], buf[pos + 9]]) as usize;
        pos += 10;
        let rd_start = pos;
        let rd_end = pos + rdlen;
        if rd_end > buf.len() {
            break;
        }
        let mut val: Option<(&'static str, String)> = None;
        match rtype {
            1 if rdlen >= 4 => {
                val = Some((
                    "A",
                    format!("{}.{}.{}.{}", buf[rd_start], buf[rd_start + 1], buf[rd_start + 2], buf[rd_start + 3]),
                ));
            }
            28 if rdlen >= 16 => {
                let mut b = [0u8; 16];
                b.copy_from_slice(&buf[rd_start..rd_start + 16]);
                val = Some(("AAAA", format_ipv6(&b)));
            }
            5 => {
                if let Some((target, _)) = dns_read_name(buf, rd_start) {
                    val = Some(("CNAME", target));
                }
            }
            _ => {}
        }
        if let Some((rtype_name, value)) = val {
            rows.push(DnsRow {
                name: owner,
                rtype: rtype_name,
                value,
                ttl,
            });
        }
        pos = rd_end;
    }
    Ok(rows)
}

fn dns_udp_query(server: SocketAddr, name: &str, qtype: u16) -> Result<Vec<DnsRow>, String> {
    let id = next_dns_id();
    let query = dns_build_query(name, qtype, id)?;
    let bind_addr = if server.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" };
    let sock = UdpSocket::bind(bind_addr).map_err(|e| format!("无法创建 DNS 套接字：{}", e))?;
    sock.set_read_timeout(Some(Duration::from_millis(2500)))
        .map_err(|e| format!("DNS 套接字超时设置失败：{}", e))?;
    sock.send_to(&query, server)
        .map_err(|e| format!("DNS 请求发送失败：{}", e))?;
    let mut buf = [0u8; 8192];
    for _ in 0..4 {
        let (n, _) = sock
            .recv_from(&mut buf)
            .map_err(|e| format!("DNS 请求超时或失败：{}", e))?;
        if n < 12 {
            continue;
        }
        let rid = u16::from_be_bytes([buf[0], buf[1]]);
        if rid != id {
            continue;
        }
        return dns_parse_response(&buf[..n], id);
    }
    Err("DNS 响应 ID 不匹配".to_string())
}

fn dns_custom(name: &str, server: &str) -> Result<Vec<DnsRow>, String> {
    let s = server.trim();
    let s_unbracketed = s.strip_prefix('[').and_then(|x| x.strip_suffix(']')).unwrap_or(s);
    let addr: SocketAddr = if let Ok(ip) = s_unbracketed.parse::<IpAddr>() {
        SocketAddr::new(ip, 53)
    } else if !s_unbracketed.is_empty() {
        (s_unbracketed, 53u16)
            .to_socket_addrs()
            .map_err(|e| format!("无法解析 DNS 服务器 {}：{}", server, e))?
            .next()
            .ok_or_else(|| format!("无法解析 DNS 服务器 {}", server))?
    } else {
        return Err("DNS 服务器为空".to_string());
    };

    let mut rows: Vec<DnsRow> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut last_err: Option<String> = None;
    for qtype in [28u16, 1u16] {
        match dns_udp_query(addr, name, qtype) {
            Ok(list) => {
                for r in list {
                    let key = format!("{}|{}|{}", r.name, r.rtype, r.value);
                    if seen.insert(key) {
                        rows.push(r);
                    }
                }
            }
            Err(e) => {
                if last_err.is_none() {
                    last_err = Some(e);
                }
            }
        }
    }
    if !rows.is_empty() {
        Ok(rows)
    } else {
        Err(last_err.unwrap_or_else(|| "没有解析到记录".to_string()))
    }
}

/// DNS_RECORDW 公共前缀（Data 联合按 64 字节放大，只按类型读前部）
#[repr(C)]
struct DnsRecordW {
    next: *mut DnsRecordW,
    name: *mut u16,
    w_type: u16,
    w_data_length: u16,
    flags: u32,
    ttl: u32,
    reserved: u32,
    data: [u8; 64],
}

unsafe fn dns_data_pwstr(rec: &DnsRecordW, off: usize) -> String {
    if off + 8 > rec.data.len() {
        return String::new();
    }
    let ptr = *(rec.data.as_ptr().add(off) as *const *const u16);
    pwstr_to_string(ptr)
}

fn dns_system(name: &str) -> Result<Vec<DnsRow>, String> {
    unsafe {
        let query: Option<
            unsafe extern "system" fn(
                *const u16,
                u16,
                u32,
                *mut c_void,
                *mut *mut c_void,
                *mut *mut c_void,
            ) -> i32,
        > = sym_as(&DNSAPI, "DnsQuery_W");
        let free: Option<unsafe extern "system" fn(*mut c_void, i32)> =
            sym_as(&DNSAPI, "DnsRecordListFree");
        let query = query.ok_or_else(|| "DnsQuery_W 不可用".to_string())?;

        let wide = to_wide(name);
        let mut rows: Vec<DnsRow> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut last_err: i32 = 0;

        for qtype in [28u16, 1u16] {
            let mut list: *mut c_void = std::ptr::null_mut();
            let status = query(
                wide.as_ptr(),
                qtype,
                0,
                std::ptr::null_mut(),
                &mut list,
                std::ptr::null_mut(),
            );
            if status != 0 {
                if last_err == 0 {
                    last_err = status;
                }
                continue;
            }
            if list.is_null() {
                continue;
            }
            let mut rec = list as *const DnsRecordW;
            while !rec.is_null() {
                let r = &*rec;
                let owner = {
                    let n = pwstr_to_string(r.name);
                    if n.is_empty() {
                        name.to_string()
                    } else {
                        n
                    }
                };
                let mut val: Option<(&'static str, String)> = None;
                match r.w_type {
                    1 => {
                        if r.data.len() >= 4 {
                            val = Some((
                                "A",
                                format!("{}.{}.{}.{}", r.data[0], r.data[1], r.data[2], r.data[3]),
                            ));
                        }
                    }
                    28 => {
                        let mut b = [0u8; 16];
                        b.copy_from_slice(&r.data[..16]);
                        val = Some(("AAAA", format_ipv6(&b)));
                    }
                    5 => {
                        let target = dns_data_pwstr(r, 0);
                        if !target.is_empty() {
                            val = Some(("CNAME", target));
                        }
                    }
                    _ => {}
                }
                if let Some((rtype, value)) = val {
                    let key = format!("{}|{}|{}", owner, rtype, value);
                    if seen.insert(key) {
                        rows.push(DnsRow {
                            name: owner,
                            rtype,
                            value,
                            ttl: r.ttl,
                        });
                    }
                }
                rec = r.next;
            }
            if let Some(free) = free {
                if !list.is_null() {
                    free(list, 1); // DnsFreeRecordList
                }
            }
        }
        if !rows.is_empty() {
            return Ok(rows);
        }
        if last_err != 0 {
            let msg = scm_sys::format_error(last_err as u32);
            Err(if msg.is_empty() {
                format!("DnsQuery 失败（错误码 {}）", last_err)
            } else {
                msg
            })
        } else {
            Err("没有解析到记录".to_string())
        }
    }
}

fn dns_fallback(name: &str) -> Result<Vec<DnsRow>, String> {
    let addrs: Vec<SocketAddr> = (name, 0u16)
        .to_socket_addrs()
        .map_err(|e| e.to_string())?
        .collect();
    let mut rows: Vec<DnsRow> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for a in addrs {
        let v = a.ip().to_string();
        if seen.insert(v.clone()) {
            rows.push(DnsRow {
                name: name.to_string(),
                rtype: "A/AAAA",
                value: v,
                ttl: 0,
            });
        }
    }
    if rows.is_empty() {
        Err("没有解析到地址".to_string())
    } else {
        Ok(rows)
    }
}

fn cmd_dns(args: &Value) -> Result<(Value, Vec<Value>), String> {
    let name = opt_str_ps(args, "Name", "");
    let server = opt_str_ps(args, "Server", "");
    // Resolve-GuiReadyDns 的 Name 是 Mandatory 参数，空字符串在参数绑定阶段就被拒绝
    if name.is_empty() {
        return Err("无法将参数绑定到参数“Name”，因为该参数为空字符串。".to_string());
    }

    let first = if !server.is_empty() {
        dns_custom(&name, &server)
    } else {
        dns_system(&name)
    };
    let resolved = match first {
        Ok(r) if !r.is_empty() => r,
        _ => dns_fallback(&name).map_err(|e| format!("DNS 解析失败：{}", e))?,
    };
    let items: Vec<Value> = resolved
        .iter()
        .map(|r| {
            json!({
                "Name": r.name,
                "Type": r.rtype,
                "Value": r.value,
                "TTL": r.ttl,
            })
        })
        .collect();
    Ok((
        json!({ "Count": items.len(), "Name": name }),
        items,
    ))
}

// ---------------------------------------------------------------- 代理信息

fn registry_string_value(key: &winreg::RegKey, name: &str) -> String {
    use winreg::enums::RegType;
    match key.get_raw_value(name) {
        Ok(v) => match v.vtype {
            RegType::REG_SZ | RegType::REG_EXPAND_SZ => {
                let mut u16s: Vec<u16> = Vec::with_capacity(v.bytes.len() / 2);
                for ch in v.bytes.chunks_exact(2) {
                    u16s.push(u16::from_le_bytes([ch[0], ch[1]]));
                }
                while u16s.last() == Some(&0) {
                    u16s.pop();
                }
                String::from_utf16_lossy(&u16s)
            }
            RegType::REG_DWORD => {
                if v.bytes.len() >= 4 {
                    u32::from_le_bytes([v.bytes[0], v.bytes[1], v.bytes[2], v.bytes[3]]).to_string()
                } else {
                    String::new()
                }
            }
            RegType::REG_QWORD => {
                if v.bytes.len() >= 8 {
                    let mut b = [0u8; 8];
                    b.copy_from_slice(&v.bytes[..8]);
                    u64::from_le_bytes(b).to_string()
                } else {
                    String::new()
                }
            }
            _ => String::new(),
        },
        Err(_) => String::new(),
    }
}

fn cmd_proxy() -> Result<(Value, Vec<Value>), String> {
    let mut parts: Vec<String> = Vec::new();

    // 原 runner 设置了 UTF-8 控制台输出编码，netsh 会输出英文；这里用 chcp 65001 保持同样结果
    let out = run_shell(
        "chcp 65001>nul & netsh.exe winhttp show proxy",
        None,
        15000,
    );
    if !out.timed_out && out.code.is_some() {
        let mut s = out.stdout.clone();
        let err_text = out.stderr.trim_end();
        if !err_text.is_empty() {
            if !s.is_empty() && !s.ends_with('\n') && !s.ends_with('\r') {
                s.push_str("\r\n");
            }
            s.push_str(&out.stderr);
        }
        parts.push(s);
    }

    let reg_line = (|| -> Option<String> {
        use winreg::enums::HKEY_CURRENT_USER;
        use winreg::RegKey;
        let key = RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey("Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings")
            .ok()?;
        Some(format!(
            "ProxyEnable={} ProxyServer={} AutoConfigURL={}",
            registry_string_value(&key, "ProxyEnable"),
            registry_string_value(&key, "ProxyServer"),
            registry_string_value(&key, "AutoConfigURL")
        ))
    })();
    if let Some(line) = reg_line {
        parts.push(line);
    }

    let text = parts.join("\r\n");
    Ok((json!({ "Text": text }), Vec::new()))
}

// ---------------------------------------------------------------- 抓包

fn capture_dir(ctx: &Ctx) -> Result<PathBuf, String> {
    let dir = ctx.join("reports\\netdiag");
    ensure_dir(&dir).map_err(|e| format!("创建抓包目录失败：{}", e))?;
    Ok(dir)
}

fn find_pktmon() -> Option<String> {
    let mut roots: Vec<String> = Vec::new();
    if let Ok(w) = std::env::var("windir") {
        roots.push(w);
    }
    if let Ok(w) = std::env::var("SystemRoot") {
        if !roots.iter().any(|x| x.eq_ignore_ascii_case(&w)) {
            roots.push(w);
        }
    }
    for w in roots {
        let p = Path::new(&w).join("System32").join("pktmon.exe");
        if p.is_file() {
            return Some(p.to_string_lossy().into_owned());
        }
    }
    if let Ok(path) = std::env::var("PATH") {
        for dir in path.split(';') {
            let d = dir.trim().trim_matches('"');
            if d.is_empty() {
                continue;
            }
            let p = Path::new(d).join("pktmon.exe");
            if p.is_file() {
                return Some(p.to_string_lossy().into_owned());
            }
        }
    }
    None
}

fn output_lines_text(o: &CmdOutput) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for l in o.stdout.lines().chain(o.stderr.lines()) {
        let t = l.trim();
        if !t.is_empty() {
            parts.push(t);
        }
    }
    parts.join(" ")
}

fn cmd_capture(args: &Value, ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let pktmon = match find_pktmon() {
        Some(p) => p,
        None => return Err(CAPTURE_MISSING.to_string()),
    };
    let seconds_arg = opt_int_ps(args, "Seconds", 30);
    let sec = seconds_arg.max(3).min(300);
    let dry = opt_bool_ps(args, "DryRun", false);

    let now = LocalDateTime::now();
    let stamp = format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        now.year, now.month, now.day, now.hour, now.minute, now.second
    );
    let dir = capture_dir(ctx)?;
    let etl = dir
        .join(format!("capture-{}.etl", stamp))
        .to_string_lossy()
        .into_owned();
    let pcap = dir
        .join(format!("capture-{}.pcapng", stamp))
        .to_string_lossy()
        .into_owned();

    if dry {
        write_log(
            ctx,
            &format!("[预览] 将抓包 {} 秒 → {}", sec, pcap),
            "DRY",
        );
        return Ok((
            json!({
                "DryRun": true,
                "Seconds": sec,
                "File": pcap,
            }),
            Vec::new(),
        ));
    }

    let _ = run(
        &pktmon,
        &["start", "--capture", "--pkt-size", "128", "--file", &etl],
        None,
        30000,
    );
    std::thread::sleep(Duration::from_secs(sec.max(0) as u64));
    let _ = run(&pktmon, &["stop"], None, 30000);
    let conv1 = run(&pktmon, &["etl2pcap", &etl, "--out", &pcap], None, 180000);
    let mut conv_text = output_lines_text(&conv1);
    if !Path::new(&pcap).is_file() {
        let conv2 = run(&pktmon, &["etl2pcap", &etl, "-o", &pcap], None, 180000);
        let conv2_text = output_lines_text(&conv2);
        if !Path::new(&pcap).is_file() {
            if !conv_text.is_empty() && !conv2_text.is_empty() {
                conv_text.push(' ');
                conv_text.push_str(&conv2_text);
            } else if conv_text.is_empty() {
                conv_text = conv2_text;
            }
            return Err(format!("抓包已停止，但转换 pcapng 失败：{}", conv_text));
        }
    }
    let len = std::fs::metadata(&pcap).map(|m| m.len()).unwrap_or(0);
    let size_mb = round_even(len as f64 / 1048576.0, 2);
    write_log(ctx, &format!("抓包完成：{}", pcap), "OK");
    Ok((
        json!({
            "Seconds": sec,
            "File": pcap,
            "Etl": etl,
            "SizeMB": num_json(size_mb),
        }),
        Vec::new(),
    ))
}

fn cmd_capture_stop(ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    if let Some(pktmon) = find_pktmon() {
        let _ = run(&pktmon, &["stop"], None, 30000);
    }
    write_log(ctx, "已停止 pktmon 抓包（如果有）。", "OK");
    Ok((json!({ "Stopped": true }), Vec::new()))
}

fn cmd_captures(ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let dir = capture_dir(ctx)?;
    struct CapRow {
        ft: u64,
        file: String,
        size_mb: f64,
        time: String,
        path: String,
    }
    let mut rows: Vec<CapRow> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().into_owned();
            if !name.to_ascii_lowercase().starts_with("capture-") {
                continue;
            }
            let md = match ent.metadata() {
                Ok(m) => m,
                Err(_) => continue,
            };
            if !md.is_file() {
                continue;
            }
            let ft = md.last_write_time();
            let time = local_from_filetime_u64(ft)
                .map(|t| fmt_ymd_hms(&t))
                .unwrap_or_default();
            let size_mb = round_even(md.len() as f64 / 1048576.0, 2);
            rows.push(CapRow {
                ft,
                file: name,
                size_mb,
                time,
                path: ent.path().to_string_lossy().into_owned(),
            });
        }
    }
    rows.sort_by(|a, b| b.ft.cmp(&a.ft));
    let items: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "File": r.file,
                "SizeMB": num_json(r.size_mb),
                "Time": r.time,
                "Path": r.path,
            })
        })
        .collect();
    Ok((json!({ "Count": items.len() }), items))
}

// ---------------------------------------------------------------- 结束进程

fn cmd_proc_kill(args: &Value, ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let id = opt_int_ps(args, "Id", 0);
    let dry = opt_bool_ps(args, "DryRun", false);
    let entries = toolhelp_processes();
    let entry = if id >= 0 {
        entries.iter().find(|e| e.pid == id as u32).cloned()
    } else {
        None
    };
    let entry = match entry {
        Some(e) => e,
        None => return Err(format!("进程不存在：{}", id)),
    };
    if id <= 4 || (id as u32) == std::process::id() {
        return Err(KILL_PROTECTED.to_string());
    }
    let pname = ps_process_name(&entry);
    let protect = [
        "System", "Idle", "smss", "csrss", "wininit", "winlogon", "services", "lsass", "lsm",
        "svchost",
    ];
    if protect.iter().any(|x| x.eq_ignore_ascii_case(&pname)) {
        return Err(format!("拒绝结束关键进程：{}", pname));
    }
    if dry {
        write_log(
            ctx,
            &format!("[预览] 将结束进程 {} ({})", pname, id),
            "DRY",
        );
        return Ok((json!({ "Id": id }), Vec::new()));
    }
    unsafe {
        let h = OpenProcess(PROCESS_TERMINATE, 0, id as u32);
        if h == 0 {
            return Err(format!("结束进程失败：{}", last_error_message()));
        }
        let ok = TerminateProcess(h, 1);
        let err = if ok == 0 { last_error_message() } else { String::new() };
        CloseHandle(h);
        if ok == 0 {
            return Err(format!("结束进程失败：{}", err));
        }
    }
    write_log(ctx, &format!("已结束进程 {} ({})", pname, id), "OK");
    Ok((json!({ "Id": id }), Vec::new()))
}
