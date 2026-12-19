//! 性能历史 / 告警 / 事件（对应 gui\Run-GuiReadyMetrics.ps1 与 lib\GuiReady.Metrics.ps1）
//!
//! 数据落地：state\metrics\samples-yyyyMM.csv；state\alerts\rules.json / state.json / history.jsonl / maintenance.json；
//! 报表：reports\metrics-*.html；计划任务通过 schtasks + Schedule.Service COM 管理。

use std::collections::HashMap;
use std::ffi::c_void;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Datelike, Local, LocalResult, NaiveDate, NaiveDateTime, TimeZone, Timelike};
use serde_json::{json, Map, Value};

use crate::ctx::{arg_bool, arg_f64, arg_i64, arg_str, ensure_dir, now_roundtrip, read_json_file, write_text_utf8_no_bom, Ctx};
use scm_sys::{from_wide, is_admin, to_wide};

use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, GetLastError};
use windows_sys::Win32::NetworkManagement::IpHelper::{GetIfTable, MIB_IFROW, MIB_IFTABLE};
use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::EventLog::{
    EvtClose, EvtFormatMessage, EvtNext, EvtOpenPublisherMetadata, EvtQuery, EvtRender, EVT_HANDLE,
    EvtFormatMessageEvent, EvtQueryChannelPath, EvtQueryReverseDirection, EvtRenderEventXml,
};
use windows_sys::Win32::System::SystemInformation::{GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::GetSystemTimes;

// ---------------------------------------------------------------- 入口 / 封套

pub fn handle(mode: &str, args: &Value, ctx: &Ctx) -> Option<Value> {
    let res = match mode {
        "sample" => mode_sample(ctx),
        "history" => mode_history(mode, args, ctx),
        "summary" => mode_summary(mode, args, ctx),
        "report" => mode_report(mode, args, ctx),
        "alert-list" => mode_alert_list(mode, ctx),
        "alert-add" => mode_alert_add(mode, args, ctx),
        "alert-remove" => mode_alert_remove(mode, args, ctx),
        "alert-toggle" => mode_alert_toggle(mode, args, ctx),
        "alert-check" => mode_alert_check(mode, args, ctx),
        "alert-history" => mode_alert_history(mode, args, ctx),
        "event-recent" => mode_event_recent(mode, args),
        "event-subscribe" | "alert-task-install" => mode_alert_task_install(mode, args, ctx),
        "event-unsubscribe" | "alert-task-remove" => mode_alert_task_remove(mode, args, ctx),
        "metrics-task-install" => mode_metrics_task_install(mode, args, ctx),
        "metrics-task-remove" => mode_metrics_task_remove(mode, args, ctx),
        "maintenance-get" => mode_maintenance_get(mode, ctx),
        "maintenance-start" => mode_maintenance_start(mode, args, ctx),
        "maintenance-stop" => mode_maintenance_stop(mode, ctx),
        "task-status" => mode_task_status(mode, ctx),
        _ => return Some(err_envelope(mode, &format!("未知模式：{}", mode))),
    };
    Some(res)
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

fn with_failed_log(ctx: &Ctx, mode: &str, msg: &str) -> Value {
    write_log(ctx, &format!("metrics runner 失败：{}", msg), "ERROR");
    err_envelope(mode, msg)
}

// ---------------------------------------------------------------- 值/时间小工具

fn round1(v: f64) -> f64 {
    if v.is_finite() {
        (v * 10.0).round() / 10.0
    } else {
        0.0
    }
}

fn num_val(v: f64) -> Value {
    let r = round1(v);
    if !r.is_finite() {
        return json!(0);
    }
    if r.fract() == 0.0 && r.abs() < 9_000_000_000_000_000.0 {
        json!(r as i64)
    } else {
        json!(r)
    }
}

fn fmt_double(v: f64) -> String {
    if v.is_finite() && v.fract() == 0.0 && v.abs() < 9_000_000_000_000_000.0 {
        format!("{}", v as i64)
    } else if v.is_finite() {
        format!("{}", v)
    } else {
        "0".to_string()
    }
}

fn vstr(v: &Value, key: &str) -> String {
    match v.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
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

fn vnum(v: &Value, key: &str) -> f64 {
    match v.get(key) {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => s.trim().parse::<f64>().unwrap_or(0.0),
        Some(Value::Bool(b)) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        _ => 0.0,
    }
}

fn vbool(v: &Value, key: &str, default: bool) -> bool {
    match v.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64().map(|x| x != 0).unwrap_or(default),
        Some(Value::String(s)) => {
            let t = s.trim().to_ascii_lowercase();
            if t.is_empty() {
                default
            } else {
                t == "true" || t == "1" || t == "yes" || t == "on"
            }
        }
        _ => default,
    }
}

fn format_roundtrip(dt: &DateTime<Local>) -> String {
    let off = dt.offset().local_minus_utc();
    let sign = if off < 0 { '-' } else { '+' };
    let off_abs = off.abs();
    let frac = (dt.timestamp_subsec_nanos() / 100) % 10_000_000;
    format!(
        "{}.{:07}{}{:02}:{:02}",
        dt.format("%Y-%m-%dT%H:%M:%S"),
        frac,
        sign,
        off_abs / 3600,
        (off_abs % 3600) / 60
    )
}

fn format_ymd_hms(dt: &DateTime<Local>) -> String {
    dt.format("%Y-%m-%d %H:%M:%S").to_string()
}

fn parse_dt(s: &str) -> Option<DateTime<Local>> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    if let Ok(d) = DateTime::parse_from_rfc3339(t) {
        return Some(d.with_timezone(&Local));
    }
    for fmt in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S", "%Y/%m/%d %H:%M:%S", "%Y-%m-%d %H:%M"] {
        if let Ok(n) = NaiveDateTime::parse_from_str(t, fmt) {
            return local_from_naive(n);
        }
    }
    None
}

fn local_from_naive(n: NaiveDateTime) -> Option<DateTime<Local>> {
    match Local.from_local_datetime(&n) {
        LocalResult::Single(d) => Some(d),
        LocalResult::Ambiguous(a, b) => Some(if a <= b { a } else { b }),
        LocalResult::None => Some(Local.from_utc_datetime(&n)),
    }
}

// ---------------------------------------------------------------- 日志（logs\metrics-yyyyMMdd.log）

fn write_log(ctx: &Ctx, message: &str, level: &str) {
    let now = Local::now();
    let dir = ctx.logs_dir();
    let _ = ensure_dir(&dir);
    let path = dir.join(format!("metrics-{:04}{:02}{:02}.log", now.year(), now.month(), now.day()));
    let line = format!("[{:02}:{:02}:{:02}] [{}] {}\r\n", now.hour(), now.minute(), now.second(), level, message);
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&path) {
        use std::io::Write;
        let _ = f.write_all(line.as_bytes());
    }
}

// ---------------------------------------------------------------- 采样

struct Sample {
    time: String,
    cpu: f64,
    mem: f64,
    disk_free: f64,
    disk_total: f64,
    disk_pct: f64,
    net_in: f64,
    net_out: f64,
    proc: i64,
    uptime: f64,
}

impl Sample {
    fn to_json(&self) -> Value {
        json!({
            "Time": self.time,
            "CpuPct": num_val(self.cpu),
            "MemPct": num_val(self.mem),
            "DiskFreeGB": num_val(self.disk_free),
            "DiskTotalGB": num_val(self.disk_total),
            "DiskPct": num_val(self.disk_pct),
            "NetInKB": num_val(self.net_in),
            "NetOutKB": num_val(self.net_out),
            "ProcCount": self.proc,
            "UptimeHours": num_val(self.uptime),
        })
    }

    fn csv_line(&self) -> String {
        format!(
            "{},{},{},{},{},{},{},{},{},{}",
            self.time,
            fmt_double(self.cpu),
            fmt_double(self.mem),
            fmt_double(self.disk_free),
            fmt_double(self.disk_total),
            fmt_double(self.disk_pct),
            fmt_double(self.net_in),
            fmt_double(self.net_out),
            self.proc,
            fmt_double(self.uptime),
        )
    }
}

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

fn read_net_octets() -> Option<(u64, u64)> {
    unsafe {
        let mut size: u32 = 0;
        let rc = GetIfTable(std::ptr::null_mut(), &mut size, 0);
        if size == 0 || rc == 0 {
            return None;
        }
        let mut buf: Vec<u64> = vec![0u64; (size as usize + 7) / 8];
        let rc2 = GetIfTable(buf.as_mut_ptr() as *mut MIB_IFTABLE, &mut size, 0);
        if rc2 != 0 {
            return None;
        }
        let base = buf.as_ptr() as *const u8;
        let count = *(base as *const u32) as usize;
        let row_size = std::mem::size_of::<MIB_IFROW>();
        let table_off = std::mem::size_of::<u32>();
        let rows = base.add(table_off) as *const MIB_IFROW;
        let mut in_octets: u64 = 0;
        let mut out_octets: u64 = 0;
        for i in 0..count {
            let row = &*rows.add(i);
            // IF_TYPE_SOFTWARE_LOOPBACK = 24, IF_TYPE_TUNNEL = 131
            if row.dwType == 24 || row.dwType == 131 {
                continue;
            }
            let name = from_wide(&row.wszName).to_lowercase();
            if name.contains("loopback") || name.contains("isatap") || name.contains("pseudo") {
                continue;
            }
            let _ = row_size;
            in_octets += row.dwInOctets as u64;
            out_octets += row.dwOutOctets as u64;
        }
        Some((in_octets, out_octets))
    }
}

fn process_count() -> i64 {
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == 0 || snap == isize::MAX {
            return 0;
        }
        let mut pe: PROCESSENTRY32W = std::mem::zeroed();
        pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut count: i64 = 0;
        let mut ok = Process32FirstW(snap, &mut pe);
        while ok != 0 {
            // Get-Process 不列出 PID 0 的 Idle 进程
            if pe.th32ProcessID != 0 {
                count += 1;
            }
            pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            ok = Process32NextW(snap, &mut pe);
        }
        CloseHandle(snap);
        count
    }
}

fn cpu_from(first: &Option<(u64, u64, u64)>, second: &Option<(u64, u64, u64)>) -> f64 {
    if let (Some(a), Some(b)) = (first, second) {
        let di = b.0.saturating_sub(a.0) as f64;
        let dk = b.1.saturating_sub(a.1) as f64;
        let du = b.2.saturating_sub(a.2) as f64;
        let total = dk + du;
        if total > 0.0 {
            return ((total - di) / total * 100.0).clamp(0.0, 100.0);
        }
    }
    0.0
}

fn net_rate(net0: &Option<(u64, u64)>, net1: &Option<(u64, u64)>, elapsed: Duration) -> (f64, f64) {
    if let (Some(a), Some(b)) = (net0, net1) {
        let secs = elapsed.as_secs_f64();
        if secs > 0.0 {
            let din = b.0.saturating_sub(a.0) as f64;
            let dout = b.1.saturating_sub(a.1) as f64;
            return (din / secs / 1024.0, dout / secs / 1024.0);
        }
    }
    (0.0, 0.0)
}

fn get_metrics_sample() -> Sample {
    let first = read_system_times();
    let net0 = read_net_octets();
    let start = std::time::Instant::now();
    std::thread::sleep(Duration::from_millis(200));
    let second = read_system_times();
    let net1 = read_net_octets();

    let cpu = cpu_from(&first, &second);
    let (net_in, net_out) = net_rate(&net0, &net1, start.elapsed());

    let mut mem_pct = 0.0;
    unsafe {
        let mut ms: MEMORYSTATUSEX = std::mem::zeroed();
        ms.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        if GlobalMemoryStatusEx(&mut ms) != 0 {
            let total = ms.ullTotalPhys as f64;
            let free = ms.ullAvailPhys as f64;
            if total > 0.0 {
                mem_pct = 100.0 * (total - free) / total;
            }
        }
    }

    let mut disk_total_gb = 0.0;
    let mut disk_free_gb = 0.0;
    let mut disk_pct = 0.0;
    {
        let sys_drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_string());
        let drive = sys_drive.trim().trim_end_matches('\\');
        let root = format!("{}\\", drive);
        let w = to_wide(&root);
        unsafe {
            let mut free_avail: u64 = 0;
            let mut total: u64 = 0;
            let mut free_total: u64 = 0;
            if GetDiskFreeSpaceExW(w.as_ptr(), &mut free_avail, &mut total, &mut free_total) != 0 {
                disk_total_gb = total as f64 / 1073741824.0;
                disk_free_gb = free_avail as f64 / 1073741824.0;
                if total > 0 {
                    disk_pct = 100.0 * (total - free_avail) as f64 / total as f64;
                }
            }
        }
    }

    let proc_count = process_count();
    let uptime = unsafe { GetTickCount64() } as f64 / 1000.0 / 3600.0;
    let now = Local::now();

    Sample {
        time: format_ymd_hms(&now),
        cpu: round1(cpu),
        mem: round1(mem_pct),
        disk_free: round1(disk_free_gb),
        disk_total: round1(disk_total_gb),
        disk_pct: round1(disk_pct),
        net_in: round1(net_in),
        net_out: round1(net_out),
        proc: proc_count,
        uptime: round1(uptime),
    }
}

fn metrics_root(ctx: &Ctx) -> PathBuf {
    let dir = ctx.join("state\\metrics");
    let _ = ensure_dir(&dir);
    dir
}

fn save_sample(ctx: &Ctx, sample: &Sample) -> Result<Value, String> {
    let dir = metrics_root(ctx);
    let now = Local::now();
    let file = dir.join(format!("samples-{:04}{:02}.csv", now.year(), now.month()));
    let is_new = !file.exists();
    let mut content = String::new();
    if is_new {
        content.push_str("Time,CpuPct,MemPct,DiskFreeGB,DiskTotalGB,DiskPct,NetInKB,NetOutKB,ProcCount,UptimeHours\r\n");
    }
    content.push_str(&sample.csv_line());
    content.push_str("\r\n");
    use std::io::Write;
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&file)
        .map_err(|e| e.to_string())?;
    f.write_all(content.as_bytes()).map_err(|e| e.to_string())?;
    Ok(sample.to_json())
}

fn mode_sample(ctx: &Ctx) -> Value {
    let sample = get_metrics_sample();
    match save_sample(ctx, &sample) {
        Ok(v) => ok_envelope("sample", v, Vec::new()),
        Err(e) => with_failed_log(ctx, "sample", &e),
    }
}

// ---------------------------------------------------------------- 历史 / 汇总 / 报表

#[derive(Clone)]
struct Row {
    time: NaiveDateTime,
    cpu: f64,
    mem: f64,
    disk_free: f64,
    disk_total: f64,
    disk_pct: f64,
    net_in: f64,
    net_out: f64,
    proc: i64,
    uptime: f64,
}

impl Row {
    fn to_item(&self) -> Value {
        json!({
            "Time": self.time.format("%Y-%m-%d %H:%M:%S").to_string(),
            "CpuPct": num_val(self.cpu),
            "MemPct": num_val(self.mem),
            "DiskFreeGB": num_val(self.disk_free),
            "DiskTotalGB": num_val(self.disk_total),
            "DiskPct": num_val(self.disk_pct),
            "NetInKB": num_val(self.net_in),
            "NetOutKB": num_val(self.net_out),
            "ProcCount": self.proc,
            "UptimeHours": num_val(self.uptime),
        })
    }
}

fn parse_csv_time(s: &str) -> Option<NaiveDateTime> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    for fmt in ["%Y-%m-%d %H:%M:%S", "%Y/%m/%d %H:%M:%S", "%Y-%m-%dT%H:%M:%S", "%Y-%m-%d %H:%M"] {
        if let Ok(n) = NaiveDateTime::parse_from_str(t, fmt) {
            return Some(n);
        }
    }
    None
}

fn parse_double_field(s: &str) -> f64 {
    s.trim().parse::<f64>().unwrap_or(0.0)
}

fn get_metrics_history(ctx: &Ctx, days: i64, max: usize) -> Vec<Row> {
    let days = days.max(1);
    let today = Local::now().date_naive();
    let since_date = today - chrono::Duration::days(days);
    let since = since_date.and_hms_opt(0, 0, 0).unwrap_or_else(|| today.and_hms_opt(0, 0, 0).unwrap());

    let mut files: Vec<(String, PathBuf)> = Vec::new();
    if let Ok(rd) = fs::read_dir(metrics_root(ctx)) {
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().into_owned();
            let lower = name.to_lowercase();
            if lower.starts_with("samples-") && lower.ends_with(".csv") {
                if ent.metadata().map(|m| m.is_file()).unwrap_or(false) {
                    files.push((name, ent.path()));
                }
            }
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut rows: Vec<Row> = Vec::new();
    for (_, path) in files {
        let raw = match fs::read(&path) {
            Ok(b) => b,
            Err(_) => continue,
        };
        let text = String::from_utf8_lossy(&raw);
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        for line in text.lines() {
            let line = line.trim_end_matches('\r').trim();
            if line.is_empty() {
                continue;
            }
            if line.starts_with("Time,") || line == "Time" {
                continue;
            }
            let parts: Vec<&str> = line.split(',').collect();
            let field = |i: usize| -> &str { parts.get(i).copied().unwrap_or("").trim() };
            let t = match parse_csv_time(field(0)) {
                Some(t) => t,
                None => continue,
            };
            if t < since {
                continue;
            }
            rows.push(Row {
                time: t,
                cpu: parse_double_field(field(1)),
                mem: parse_double_field(field(2)),
                disk_free: parse_double_field(field(3)),
                disk_total: parse_double_field(field(4)),
                disk_pct: parse_double_field(field(5)),
                net_in: parse_double_field(field(6)),
                net_out: parse_double_field(field(7)),
                proc: parse_double_field(field(8)).round() as i64,
                uptime: parse_double_field(field(9)),
            });
        }
    }
    rows.sort_by(|a, b| a.time.cmp(&b.time));
    if max > 0 && rows.len() > max {
        let skip = rows.len() - max;
        rows.drain(0..skip);
    } else if max == 0 {
        rows.clear();
    }
    rows
}

fn summary_json(rows: &[Row]) -> Value {
    if rows.is_empty() {
        return json!({
            "Count": 0,
            "CpuAvg": 0,
            "CpuMax": 0,
            "MemAvg": 0,
            "MemMax": 0,
            "DiskFreeMin": 0,
            "NetMax": 0,
            "PeakTime": "",
        });
    }
    let n = rows.len() as f64;
    let mut cpu_sum = 0.0;
    let mut cpu_max = f64::NEG_INFINITY;
    let mut mem_sum = 0.0;
    let mut mem_max = f64::NEG_INFINITY;
    let mut disk_min = f64::INFINITY;
    let mut net_max = f64::NEG_INFINITY;
    let mut peak_idx: usize = 0;
    let mut peak_cpu = f64::NEG_INFINITY;
    for (i, r) in rows.iter().enumerate() {
        cpu_sum += r.cpu;
        if r.cpu > cpu_max {
            cpu_max = r.cpu;
        }
        if r.cpu > peak_cpu {
            peak_cpu = r.cpu;
            peak_idx = i;
        }
        mem_sum += r.mem;
        if r.mem > mem_max {
            mem_max = r.mem;
        }
        if r.disk_free < disk_min {
            disk_min = r.disk_free;
        }
        if r.net_in > net_max {
            net_max = r.net_in;
        }
    }
    let peak = &rows[peak_idx];
    json!({
        "Count": rows.len(),
        "CpuAvg": num_val(cpu_sum / n),
        "CpuMax": num_val(cpu_max),
        "MemAvg": num_val(mem_sum / n),
        "MemMax": num_val(mem_max),
        "DiskFreeMin": num_val(disk_min),
        "NetMax": num_val(net_max),
        "PeakTime": peak.time.format("%Y-%m-%d %H:%M:%S").to_string(),
    })
}

fn mode_history(mode: &str, args: &Value, ctx: &Ctx) -> Value {
    let days = arg_i64(args, "Days", 7);
    let rows = get_metrics_history(ctx, days, 20000);
    let items: Vec<Value> = rows.iter().map(|r| r.to_item()).collect();
    let data = json!({
        "Days": days,
        "Summary": summary_json(&rows),
    });
    ok_envelope(mode, data, items)
}

fn mode_summary(mode: &str, args: &Value, ctx: &Ctx) -> Value {
    let days = arg_i64(args, "Days", 1);
    let rows = get_metrics_history(ctx, days, 20000);
    ok_envelope(mode, summary_json(&rows), Vec::new())
}

fn svg_chart(title: &str, values: &[f64], color: &str, min: f64, max: f64) -> String {
    let w = 900.0;
    let h = 160.0;
    let pad = 24.0;
    let mut sb = String::new();
    sb.push_str(&format!(
        "<svg viewBox=\"0 0 {} {}\" width=\"100%\" height=\"{}\">",
        fmt_double(w),
        fmt_double(h),
        fmt_double(h)
    ));
    sb.push_str(&format!(
        "<text x=\"10\" y=\"16\" fill=\"#9ca3af\" font-size=\"12\">{}</text>",
        title
    ));
    sb.push_str(&format!(
        "<polyline fill=\"none\" stroke=\"{}\" stroke-width=\"2\" points=\"",
        color
    ));
    let n = values.len();
    if n > 0 {
        let mut span = max - min;
        if span <= 0.0 {
            span = 1.0;
        }
        for (i, v) in values.iter().enumerate() {
            let ratio = if n > 1 { i as f64 / (n - 1) as f64 } else { 0.0 };
            let x = pad + (w - 2.0 * pad) * ratio;
            let y = h - pad - ((v - min) / span) * (h - 2.0 * pad);
            sb.push_str(&format!("{:.1},{:.1} ", x, y));
        }
    }
    sb.push_str("\"/></svg>");
    sb
}

fn new_metrics_report(ctx: &Ctx, days: i64, out_file: &str) -> Result<String, String> {
    let rows = get_metrics_history(ctx, days, 20000);
    let sum = summary_json(&rows);
    let now = Local::now();

    let file = if out_file.is_empty() {
        let dir = ctx.reports_dir();
        let _ = ensure_dir(&dir);
        dir.join(format!("metrics-{}d-{}.html", days, now.format("%Y%m%d-%H%M%S")))
    } else {
        PathBuf::from(out_file)
    };
    if let Some(parent) = file.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = ensure_dir(parent);
        }
    }

    let points: Vec<&Row> = if rows.len() > 120 { rows[rows.len() - 120..].iter().collect() } else { rows.iter().collect() };
    let cpu_vals: Vec<f64> = points.iter().map(|r| r.cpu).collect();
    let mem_vals: Vec<f64> = points.iter().map(|r| r.mem).collect();
    let disk_vals: Vec<f64> = points.iter().map(|r| r.disk_free).collect();
    let disk_min = 0.0;
    let disk_max = (vnum(&sum, "DiskFreeMin") + 10.0).max(1.0);

    let mut sb = String::new();
    sb.push_str("<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\"><title>SCM 性能报表</title>");
    sb.push_str("<style>body{background:#0a0a0c;color:#e5eaf3;font-family:Segoe UI,Microsoft YaHei,sans-serif;margin:24px}");
    sb.push_str("h1{font-size:22px;margin:0 0 4px}.sub{color:#a3a6ad;font-size:12px;margin-bottom:20px}");
    sb.push_str(".cards{display:flex;gap:12px;flex-wrap:wrap;margin-bottom:20px}");
    sb.push_str(".card{background:#14161e;border:1px solid #2b2b2c;border-radius:8px;padding:12px 16px;min-width:150px}");
    sb.push_str(".card b{display:block;font-size:20px;color:#66b1ff;margin-top:4px}");
    sb.push_str(".chart{background:#14161e;border:1px solid #2b2b2c;border-radius:8px;padding:10px;margin-bottom:12px}");
    sb.push_str("table{border-collapse:collapse;width:100%;font-size:12px;background:#14161e}");
    sb.push_str("th,td{border-bottom:1px solid #22232a;padding:6px 8px;text-align:left}th{color:#a3a6ad}");
    sb.push_str("</style></head><body>");
    sb.push_str(&format!(
        "<h1>Server Core Manager · 性能报表（{} 天）</h1>",
        days
    ));
    sb.push_str(&format!(
        "<div class=\"sub\">生成时间 {} ｜ 样本 {} 条 ｜ 峰值时间 {}</div>",
        format_ymd_hms(&now),
        vnum(&sum, "Count") as i64,
        vstr(&sum, "PeakTime")
    ));
    sb.push_str("<div class=\"cards\">");
    sb.push_str(&format!(
        "<div class=\"card\">CPU 平均<b>{}%</b>峰值 {}%</div>",
        fmt_double(vnum(&sum, "CpuAvg")),
        fmt_double(vnum(&sum, "CpuMax"))
    ));
    sb.push_str(&format!(
        "<div class=\"card\">内存 平均<b>{}%</b>峰值 {}%</div>",
        fmt_double(vnum(&sum, "MemAvg")),
        fmt_double(vnum(&sum, "MemMax"))
    ));
    sb.push_str(&format!(
        "<div class=\"card\">系统盘最小可用<b>{} GB</b></div>",
        fmt_double(vnum(&sum, "DiskFreeMin"))
    ));
    sb.push_str(&format!(
        "<div class=\"card\">入站峰值<b>{} KB/s</b></div>",
        fmt_double(vnum(&sum, "NetMax"))
    ));
    sb.push_str("</div>");
    sb.push_str("<div class=\"chart\">");
    sb.push_str(&svg_chart("CPU %", &cpu_vals, "#409EFF", 0.0, 100.0));
    sb.push_str("</div>");
    sb.push_str("<div class=\"chart\">");
    sb.push_str(&svg_chart("内存 %", &mem_vals, "#C084FC", 0.0, 100.0));
    sb.push_str("</div>");
    sb.push_str("<div class=\"chart\">");
    sb.push_str(&svg_chart("系统盘可用 GB", &disk_vals, "#67C23A", disk_min, disk_max));
    sb.push_str("</div>");
    sb.push_str("<h2 style=\"font-size:16px;margin:18px 0 8px\">最近样本</h2><table><thead><tr><th>时间</th><th>CPU%</th><th>内存%</th><th>系统盘可用 GB</th><th>进程数</th></tr></thead><tbody>");
    let recent: Vec<&Row> = if rows.len() > 60 { rows[rows.len() - 60..].iter().collect() } else { rows.iter().collect() };
    for r in recent {
        sb.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
            r.time.format("%Y-%m-%d %H:%M:%S"),
            fmt_double(r.cpu),
            fmt_double(r.mem),
            fmt_double(r.disk_free),
            r.proc
        ));
    }
    sb.push_str("</tbody></table></body></html>");

    let file_str = file.to_string_lossy().into_owned();
    write_text_utf8_no_bom(&file, &sb).map_err(|e| e.to_string())?;
    write_log(ctx, &format!("性能报表已生成：{}", file_str), "OK");
    Ok(file_str)
}

fn mode_report(mode: &str, args: &Value, ctx: &Ctx) -> Value {
    let days = arg_i64(args, "Days", 7);
    let out_file = arg_str(args, "OutFile", "");
    match new_metrics_report(ctx, days, &out_file) {
        Ok(file) => ok_envelope(mode, json!({ "Days": days, "File": file }), Vec::new()),
        Err(e) => with_failed_log(ctx, mode, &e),
    }
}

// ---------------------------------------------------------------- 告警规则

fn alerts_root(ctx: &Ctx) -> PathBuf {
    let dir = ctx.join("state\\alerts");
    let _ = ensure_dir(&dir);
    dir
}

fn rules_path(ctx: &Ctx) -> PathBuf {
    alerts_root(ctx).join("rules.json")
}

fn default_rules() -> Vec<Value> {
    vec![
        json!({
            "Id": "cpu-high", "Name": "CPU 持续过高", "Metric": "cpu", "Operator": "gt",
            "Threshold": 90, "DurationMin": 5, "EventId": "", "EventLog": "System",
            "Action": "notify", "ActionId": "", "CooldownMin": 30, "Enabled": true
        }),
        json!({
            "Id": "mem-high", "Name": "内存持续过高", "Metric": "mem", "Operator": "gt",
            "Threshold": 90, "DurationMin": 5, "EventId": "", "EventLog": "System",
            "Action": "notify", "ActionId": "", "CooldownMin": 30, "Enabled": true
        }),
        json!({
            "Id": "disk-low", "Name": "系统盘空间不足", "Metric": "diskfree", "Operator": "lt",
            "Threshold": 10, "DurationMin": 10, "EventId": "", "EventLog": "System",
            "Action": "notify", "ActionId": "", "CooldownMin": 60, "Enabled": true
        }),
        json!({
            "Id": "event-boot", "Name": "意外关机/服务崩溃", "Metric": "event", "Operator": "gt",
            "Threshold": 0, "DurationMin": 0, "EventId": "41,6008,7031", "EventLog": "System,Application",
            "Action": "notify", "ActionId": "", "CooldownMin": 5, "Enabled": true
        }),
        json!({
            "Id": "logon-fail", "Name": "登录失败 (4625)", "Metric": "event", "Operator": "gt",
            "Threshold": 0, "DurationMin": 0, "EventId": "4625", "EventLog": "Security",
            "Action": "notify", "ActionId": "", "CooldownMin": 10, "Enabled": true
        }),
    ]
}

fn load_rules(ctx: &Ctx) -> Vec<Value> {
    let p = rules_path(ctx);
    if p.exists() {
        if let Some(v) = read_json_file(&p) {
            match v {
                Value::Array(a) => return a,
                Value::Object(_) => return vec![v],
                _ => {}
            }
        }
    }
    let defaults = default_rules();
    let _ = save_rules(ctx, &defaults);
    defaults
}

fn save_rules(ctx: &Ctx, rules: &[Value]) -> Result<(), String> {
    let p = rules_path(ctx);
    // 与 PowerShell 的 `@($Rules) | ConvertTo-Json` 一致：单条写成对象，多条/空写成数组
    let text = if rules.len() == 1 {
        rules[0].to_string()
    } else {
        Value::Array(rules.to_vec()).to_string()
    };
    write_text_utf8_no_bom(&p, &text).map_err(|e| e.to_string())
}

fn mode_alert_list(mode: &str, ctx: &Ctx) -> Value {
    let rules = load_rules(ctx);
    ok_envelope(mode, json!({ "Count": rules.len() }), rules)
}

fn validate_set(param: &str, value: &str, set: &str) -> String {
    format!(
        "Cannot validate argument on parameter '{}'. The argument \"{}\" does not belong to the set \"{}\" specified by the ValidateSet attribute. Supply an argument that is in the set and then try the command again.",
        param, value, set
    )
}

fn mode_alert_add(mode: &str, args: &Value, ctx: &Ctx) -> Value {
    let name = arg_str(args, "Name", "告警规则");
    let metric = arg_str(args, "Metric", "cpu");
    let operator = arg_str(args, "Operator", "gt");
    let threshold = arg_f64(args, "Threshold", 0.0);
    let duration_min = arg_i64(args, "DurationMin", 5);
    let event_id = arg_str(args, "EventId", "");
    let event_log = arg_str(args, "EventLog", "System,Application");
    let action = arg_str(args, "Action", "notify");
    let action_id = arg_str(args, "ActionId", "");
    let cooldown_min = arg_i64(args, "CooldownMin", 30);

    let metric_l = metric.to_lowercase();
    if !matches!(metric_l.as_str(), "cpu" | "mem" | "diskfree" | "diskpct" | "event") {
        return err_envelope(
            mode,
            &validate_set("Metric", &metric, "cpu,mem,diskfree,diskpct,event"),
        );
    }
    let op_l = operator.to_lowercase();
    if !matches!(op_l.as_str(), "gt" | "lt") {
        return err_envelope(mode, &validate_set("Operator", &operator, "gt,lt"));
    }
    let act_l = action.to_lowercase();
    if !matches!(act_l.as_str(), "notify" | "action" | "none") {
        return err_envelope(mode, &validate_set("Action", &action, "notify,action,none"));
    }

    let mut rules = load_rules(ctx);
    let now = Local::now();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let rand3 = 100 + ((nanos as u64 + std::process::id() as u64 * 37) % 900) as i64;
    let id = format!("rule-{}-{:03}", now.format("%Y%m%d%H%M%S"), rand3);
    let rule = json!({
        "Id": id,
        "Name": name,
        "Metric": metric,
        "Operator": operator,
        "Threshold": num_val(threshold),
        "DurationMin": duration_min,
        "EventId": event_id,
        "EventLog": event_log,
        "Action": action,
        "ActionId": action_id,
        "CooldownMin": cooldown_min,
        "Enabled": true,
    });
    rules.push(rule.clone());
    if let Err(e) = save_rules(ctx, &rules) {
        return with_failed_log(ctx, mode, &e);
    }
    write_log(ctx, &format!("已添加告警规则：{}（{}）", name, id), "OK");
    ok_envelope(mode, rule, Vec::new())
}

fn mode_alert_remove(mode: &str, args: &Value, ctx: &Ctx) -> Value {
    let id = arg_str(args, "Id", "");
    let rules = load_rules(ctx);
    let kept: Vec<Value> = rules
        .into_iter()
        .filter(|r| !vstr(r, "Id").eq_ignore_ascii_case(&id))
        .collect();
    if let Err(e) = save_rules(ctx, &kept) {
        return with_failed_log(ctx, mode, &e);
    }
    write_log(ctx, &format!("已删除告警规则 {}", id), "OK");
    ok_envelope(mode, json!({ "Id": id }), Vec::new())
}

fn mode_alert_toggle(mode: &str, args: &Value, ctx: &Ctx) -> Value {
    let id = arg_str(args, "Id", "");
    let enabled = arg_bool(args, "Enabled", true);
    let mut rules = load_rules(ctx);
    for r in rules.iter_mut() {
        if vstr(r, "Id").eq_ignore_ascii_case(&id) {
            if let Value::Object(m) = r {
                m.insert("Enabled".to_string(), Value::Bool(enabled));
            }
        }
    }
    if let Err(e) = save_rules(ctx, &rules) {
        return with_failed_log(ctx, mode, &e);
    }
    write_log(
        ctx,
        &format!(
            "告警规则 {} → {}",
            id,
            if enabled { "启用" } else { "停用" }
        ),
        "OK",
    );
    ok_envelope(mode, json!({ "Id": id, "Enabled": enabled }), Vec::new())
}

// ---------------------------------------------------------------- 告警状态 / 历史

#[derive(Clone, Default)]
struct RuleState {
    first_breach: String,
    last_fired: String,
}

#[derive(Default)]
struct AlertState {
    last_event_check: String,
    rules: HashMap<String, RuleState>, // key 统一小写，模拟 PowerShell 大小写不敏感的 hashtable
}

fn state_path(ctx: &Ctx) -> PathBuf {
    alerts_root(ctx).join("state.json")
}

fn load_alert_state(ctx: &Ctx) -> AlertState {
    let mut st = AlertState::default();
    let p = state_path(ctx);
    let j = match read_json_file(&p) {
        Some(v) => v,
        None => return st,
    };
    if !j.is_object() {
        return st;
    }
    if vbool(&j, "LastEventCheck", false) || matches!(j.get("LastEventCheck"), Some(Value::String(s)) if !s.is_empty()) {
        st.last_event_check = vstr(&j, "LastEventCheck");
    }
    if let Some(Value::Object(rules)) = j.get("Rules") {
        for (k, v) in rules {
            st.rules.insert(
                k.to_lowercase(),
                RuleState {
                    first_breach: vstr(v, "FirstBreach"),
                    last_fired: vstr(v, "LastFired"),
                },
            );
        }
    }
    st
}

fn save_alert_state(ctx: &Ctx, st: &AlertState) -> Result<(), String> {
    let mut rules_map = Map::new();
    for (k, v) in &st.rules {
        rules_map.insert(
            k.clone(),
            json!({ "FirstBreach": v.first_breach, "LastFired": v.last_fired }),
        );
    }
    let val = json!({
        "LastEventCheck": st.last_event_check,
        "Rules": Value::Object(rules_map),
    });
    write_text_utf8_no_bom(&state_path(ctx), &val.to_string()).map_err(|e| e.to_string())
}

fn append_alert_history(ctx: &Ctx, rule_id: &str, name: &str, value: &str, message: &str, action: &str) {
    let file = alerts_root(ctx).join("history.jsonl");
    let o = json!({
        "Time": format_roundtrip(&Local::now()),
        "RuleId": rule_id,
        "Name": name,
        "Value": value,
        "Message": message,
        "Action": action,
    });
    let line = format!("{}\r\n", o);
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&file) {
        use std::io::Write;
        let _ = f.write_all(line.as_bytes());
    }
}

fn read_tail_lines(path: &Path, max_lines: usize) -> Vec<String> {
    if max_lines == 0 {
        return Vec::new();
    }
    let mut f = match fs::File::open(path) {
        Ok(f) => f,
        Err(_) => return Vec::new(),
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    if len == 0 {
        return Vec::new();
    }
    let chunk = 64 * 1024u64;
    let mut pos = len;
    let mut collected: Vec<u8> = Vec::new();
    let mut newlines = 0usize;
    while pos > 0 && newlines <= max_lines {
        let take = chunk.min(pos);
        pos -= take;
        if f.seek(SeekFrom::Start(pos)).is_err() {
            break;
        }
        let mut buf = vec![0u8; take as usize];
        if f.read_exact(&mut buf).is_err() {
            break;
        }
        newlines += buf.iter().filter(|&&b| b == b'\n').count();
        buf.extend_from_slice(&collected);
        collected = buf;
    }
    let text = String::from_utf8_lossy(&collected);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let mut lines: Vec<String> = text
        .split('\n')
        .map(|l| l.trim_end_matches('\r').to_string())
        .collect();
    if lines.last().map(|s| s.is_empty()).unwrap_or(false) {
        lines.pop();
    }
    if lines.len() > max_lines {
        let skip = lines.len() - max_lines;
        lines.drain(0..skip);
    }
    lines
}

fn mode_alert_history(mode: &str, args: &Value, ctx: &Ctx) -> Value {
    let max = arg_i64(args, "Max", 100);
    let file = alerts_root(ctx).join("history.jsonl");
    let mut rows: Vec<Value> = Vec::new();
    if file.exists() && max > 0 {
        for line in read_tail_lines(&file, max as usize) {
            if line.trim().is_empty() {
                continue;
            }
            if let Ok(v) = serde_json::from_str::<Value>(&line) {
                if !v.is_null() {
                    rows.push(v);
                }
            }
        }
    }
    let key_time = |v: &Value| -> (Option<DateTime<Local>>, String) { (parse_dt(&vstr(v, "Time")), vstr(v, "Time")) };
    rows.sort_by(|a, b| {
        let (ta, sa) = key_time(a);
        let (tb, sb) = key_time(b);
        match (ta, tb) {
            (Some(x), Some(y)) => y.cmp(&x),
            _ => sb.cmp(&sa),
        }
    });
    let count = rows.len();
    ok_envelope(mode, json!({ "Count": count }), rows)
}

// ---------------------------------------------------------------- 事件日志查询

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

unsafe fn render_event_xml(ev: EVT_HANDLE) -> Option<String> {
    let mut used: u32 = 0;
    let mut props: u32 = 0;
    let _ = EvtRender(0, ev, EvtRenderEventXml, 0, std::ptr::null_mut(), &mut used, &mut props);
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

struct EventFormatter {
    metas: HashMap<String, EVT_HANDLE>,
}

impl EventFormatter {
    fn new() -> Self {
        Self { metas: HashMap::new() }
    }

    fn meta_for(&mut self, provider: &str) -> EVT_HANDLE {
        if provider.is_empty() {
            return 0;
        }
        if let Some(&h) = self.metas.get(provider) {
            return h;
        }
        let h = unsafe { EvtOpenPublisherMetadata(0, to_wide(provider).as_ptr(), std::ptr::null(), 0, 0) };
        self.metas.insert(provider.to_string(), h);
        h
    }

    fn format_with_meta(meta: EVT_HANDLE, ev: EVT_HANDLE) -> String {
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

    fn format_message(&mut self, ev: EVT_HANDLE, provider: &str) -> String {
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

impl Drop for EventFormatter {
    fn drop(&mut self) {
        for (_, h) in self.metas.drain() {
            if h != 0 {
                unsafe { EvtClose(h) };
            }
        }
    }
}

struct RawEvent {
    time: DateTime<Local>,
    provider: String,
    id: i64,
    level_num: u32,
    message: String,
}

fn parse_event_time(utc: &str) -> Option<DateTime<Local>> {
    if let Ok(d) = DateTime::parse_from_rfc3339(utc.trim()) {
        return Some(d.with_timezone(&Local));
    }
    let ldt = scm_sys::time::parse_utc_iso_to_local(utc)?;
    let n = NaiveDate::from_ymd_opt(ldt.year as i32, ldt.month as u32, ldt.day as u32)?
        .and_hms_milli_opt(ldt.hour as u32, ldt.minute as u32, ldt.second as u32, ldt.millis as u32)?;
    local_from_naive(n)
}

fn query_events(log_name: &str, xpath: &str, max_events: usize) -> Result<Vec<RawEvent>, String> {
    let mut out = Vec::new();
    unsafe {
        let channel_w = to_wide(log_name);
        let query_w = to_wide(xpath);
        let set = EvtQuery(
            0,
            channel_w.as_ptr(),
            query_w.as_ptr(),
            EvtQueryChannelPath | EvtQueryReverseDirection,
        );
        if set == 0 {
            let err = GetLastError();
            return Err(if err != 0 {
                scm_sys::format_error(err)
            } else {
                format!("无法查询事件日志：{}", log_name)
            });
        }
        let mut formatter = EventFormatter::new();
        while out.len() < max_events {
            let mut ev: EVT_HANDLE = 0;
            let mut returned: u32 = 0;
            let ok = EvtNext(set, 1, &mut ev, 0, 0, &mut returned);
            if ok == 0 || returned == 0 {
                break;
            }
            let xml = match render_event_xml(ev) {
                Some(x) => x,
                None => {
                    EvtClose(ev);
                    continue;
                }
            };
            let provider = extract_xml_attr(&xml, "Provider", "Name").unwrap_or_default();
            let id = extract_xml_element_text(&xml, "EventID")
                .and_then(|s| s.trim().parse::<i64>().ok())
                .unwrap_or(0);
            let level_num = extract_xml_element_text(&xml, "Level")
                .and_then(|s| s.trim().parse::<u32>().ok())
                .unwrap_or(0);
            let utc = extract_xml_attr(&xml, "TimeCreated", "SystemTime").unwrap_or_default();
            let time = parse_event_time(&utc);
            let message = formatter.format_message(ev, &provider);
            EvtClose(ev);
            if let Some(t) = time {
                out.push(RawEvent {
                    time: t,
                    provider,
                    id,
                    level_num,
                    message,
                });
            }
        }
        EvtClose(set);
    }
    Ok(out)
}

fn truncate_with_ellipsis(s: &str, max_chars: usize) -> String {
    if s.chars().count() > max_chars {
        let cut: String = s.chars().take(max_chars).collect();
        format!("{}…", cut)
    } else {
        s.to_string()
    }
}

fn level_display(level_num: u32) -> String {
    match level_num {
        1 => "错误".to_string(),
        2 => "警告".to_string(),
        3 => "信息".to_string(),
        4 => "详细".to_string(),
        _ => String::new(),
    }
}

fn mode_event_recent(mode: &str, args: &Value) -> Value {
    let hours = arg_i64(args, "Hours", 24);
    let max = arg_i64(args, "Max", 200).max(0) as usize;
    let hours_clamped = hours.max(1);
    let ms = hours_clamped.saturating_mul(3600).saturating_mul(1000);
    let xpath = format!(
        "*[System[(Level=1 or Level=2) and TimeCreated[timediff(@SystemTime) <= {}]]]",
        ms
    );
    let mut rows: Vec<(DateTime<Local>, Value)> = Vec::new();
    for log in ["System", "Application"] {
        if let Ok(evts) = query_events(log, &xpath, max) {
            for e in evts {
                let msg = truncate_with_ellipsis(&e.message, 300);
                let item = json!({
                    "Time": format_ymd_hms(&e.time),
                    "Log": log,
                    "Provider": e.provider,
                    "Id": e.id,
                    "Level": level_display(e.level_num),
                    "Message": msg,
                });
                rows.push((e.time, item));
            }
        }
    }
    rows.sort_by(|a, b| b.0.cmp(&a.0));
    if rows.len() > max {
        rows.truncate(max);
    }
    let items: Vec<Value> = rows.into_iter().map(|(_, v)| v).collect();
    let count = items.len();
    ok_envelope(
        mode,
        json!({ "Hours": hours, "Count": count }),
        items,
    )
}

// ---------------------------------------------------------------- 维护窗口

fn maintenance_path(ctx: &Ctx) -> PathBuf {
    alerts_root(ctx).join("maintenance.json")
}

fn maintenance_window(ctx: &Ctx) -> Value {
    let file = maintenance_path(ctx);
    if file.exists() {
        if let Some(j) = read_json_file(&file) {
            if j.is_object() {
                let end_str = vstr(&j, "End");
                let end = parse_dt(&end_str);
                let active = match end {
                    Some(e) => Local::now() < e,
                    None => false,
                };
                return json!({
                    "Active": active,
                    "Start": vstr(&j, "Start"),
                    "End": end_str,
                    "Reason": vstr(&j, "Reason"),
                });
            }
        }
    }
    json!({ "Active": false, "Start": "", "End": "", "Reason": "" })
}

fn mode_maintenance_get(mode: &str, ctx: &Ctx) -> Value {
    ok_envelope(mode, maintenance_window(ctx), Vec::new())
}

fn mode_maintenance_start(mode: &str, args: &Value, ctx: &Ctx) -> Value {
    let minutes = arg_i64(args, "Minutes", 60).clamp(1, 1440);
    let reason = arg_str(args, "Reason", "维护窗口");
    let start = Local::now();
    let end = start + chrono::Duration::minutes(minutes);
    let payload = json!({
        "Start": format_roundtrip(&start),
        "End": format_roundtrip(&end),
        "Reason": reason,
    });
    if let Err(e) = write_text_utf8_no_bom(&maintenance_path(ctx), &payload.to_string()) {
        return with_failed_log(ctx, mode, &e.to_string());
    }
    write_log(
        ctx,
        &format!(
            "维护窗口已开启：{} → {}（{}）",
            start.format("%H:%M"),
            end.format("%H:%M"),
            reason
        ),
        "OK",
    );
    ok_envelope(mode, maintenance_window(ctx), Vec::new())
}

fn mode_maintenance_stop(mode: &str, ctx: &Ctx) -> Value {
    let file = maintenance_path(ctx);
    if file.exists() {
        let _ = fs::remove_file(&file);
    }
    write_log(ctx, "维护窗口已关闭。", "OK");
    ok_envelope(mode, json!({ "Active": false }), Vec::new())
}

// ---------------------------------------------------------------- 告警检查

fn send_alert_fire(ctx: &Ctx, rule: &Value, value: &str, detail: &str, dry_run: bool) {
    let name = vstr(rule, "Name");
    let rule_id = vstr(rule, "Id");
    let action = vstr(rule, "Action");
    let action_id = vstr(rule, "ActionId");
    let mut text = format!("{}：{}（规则 {}）", name, value, rule_id);
    if !detail.is_empty() {
        text.push('\n');
        text.push_str(detail);
    }
    if dry_run {
        write_log(ctx, &format!("[预览] 告警 {}", text), "DRY");
    } else {
        if action.eq_ignore_ascii_case("action") && !action_id.is_empty() {
            // 过渡期：动作执行器若已迁移到 Rust（actions::handle 支持 run），直接投递；
            // 否则只记日志，不回退启动 PowerShell。
            let job = format!("alert-{}", Local::now().format("%Y%m%d-%H%M%S-%3f"));
            let args = json!({ "ActionId": action_id, "JobId": job });
            let submitted = match crate::actions::handle("run", &args, ctx) {
                Some(v) => v.get("Error").and_then(|e| e.as_str()).map(|s| s.is_empty()).unwrap_or(true),
                None => false,
            };
            if submitted {
                write_log(ctx, &format!("告警动作已提交：{}", action_id), "INFO");
            } else {
                write_log(
                    ctx,
                    &format!("告警动作启动失败：动作执行器尚未迁移（{}）", action_id),
                    "WARN",
                );
            }
        }
        if !action.eq_ignore_ascii_case("none") {
            let _ = crate::sys::handle(
                "notify-send",
                &json!({
                    "Title": format!("SCM 告警：{}", name),
                    "Text": text,
                    "Level": "Warn",
                }),
                ctx,
            );
        }
        append_alert_history(ctx, &rule_id, &name, value, &text, &action);
    }
    write_log(ctx, &format!("告警触发：{}", text), "WARN");
}

fn cooldown_ok(last_fired: Option<DateTime<Local>>, now: DateTime<Local>, cooldown_min: f64) -> bool {
    match last_fired {
        None => true,
        Some(last) => {
            let mins = (now - last).num_milliseconds() as f64 / 60000.0;
            mins >= cooldown_min
        }
    }
}

fn mode_alert_check(mode: &str, args: &Value, ctx: &Ctx) -> Value {
    let dry_run = arg_bool(args, "DryRun", false);
    let sample = get_metrics_sample();
    let sample_json = sample.to_json();
    if !dry_run {
        if let Err(e) = save_sample(ctx, &sample) {
            return with_failed_log(ctx, mode, &e);
        }
    }
    let rules = load_rules(ctx);
    let mut state = load_alert_state(ctx);
    let now = Local::now();
    let now_iso = format_roundtrip(&now);
    let mut fired: Vec<Value> = Vec::new();

    let maint = maintenance_window(ctx);
    if vbool(&maint, "Active", false) {
        if !dry_run {
            state.last_event_check = now_iso.clone();
            if let Err(e) = save_alert_state(ctx, &state) {
                return with_failed_log(ctx, mode, &e);
            }
        }
        write_log(
            ctx,
            &format!(
                "处于维护窗口（到 {}，{}），本次告警已静默。",
                vstr(&maint, "End"),
                vstr(&maint, "Reason")
            ),
            "INFO",
        );
        let data = json!({
            "CheckedAt": now_iso,
            "Fired": [],
            "Sample": sample_json,
            "Maintenance": true,
            "MaintenanceEnd": vstr(&maint, "End"),
        });
        return ok_envelope(mode, data, Vec::new());
    }

    // ---- 指标规则
    for r in rules.iter() {
        if !vbool(r, "Enabled", false) {
            continue;
        }
        let metric = vstr(r, "Metric");
        if metric.eq_ignore_ascii_case("event") {
            continue;
        }
        let key = vstr(r, "Id").to_lowercase();
        let st = state.rules.entry(key.clone()).or_default();
        let value = if metric.eq_ignore_ascii_case("cpu") {
            sample.cpu
        } else if metric.eq_ignore_ascii_case("mem") {
            sample.mem
        } else if metric.eq_ignore_ascii_case("diskfree") {
            sample.disk_free
        } else if metric.eq_ignore_ascii_case("diskpct") {
            sample.disk_pct
        } else {
            0.0
        };
        let threshold = vnum(r, "Threshold");
        let op = vstr(r, "Operator");
        let breach = if op.eq_ignore_ascii_case("lt") {
            value < threshold
        } else {
            value > threshold
        };
        if !breach {
            st.first_breach = String::new();
            continue;
        }
        if st.first_breach.is_empty() {
            st.first_breach = now_iso.clone();
        }
        let first = parse_dt(&st.first_breach);
        let duration = match first {
            Some(f) => (now - f).num_milliseconds() as f64 / 60000.0,
            None => 0.0,
        };
        let last = parse_dt(&st.last_fired);
        let cooldown = vnum(r, "CooldownMin");
        let cooled = cooldown_ok(last, now, cooldown);
        let duration_min = vnum(r, "DurationMin");
        if duration >= duration_min && cooled {
            let value_text = format!(
                "{} {} {}",
                metric,
                op,
                fmt_double(threshold)
            );
            let detail = format!("当前值 {}，持续 {:.0} 分钟", fmt_double(value), duration);
            send_alert_fire(ctx, r, &value_text, &detail, dry_run);
            if !dry_run {
                st.last_fired = now_iso.clone();
            }
            fired.push(Value::String(vstr(r, "Id")));
        }
    }

    // ---- 事件规则
    let mut since = now - chrono::Duration::minutes(5);
    if !state.last_event_check.is_empty() {
        if let Some(t) = parse_dt(&state.last_event_check) {
            since = t;
        }
    }
    for r in rules.iter() {
        if !vbool(r, "Enabled", false) {
            continue;
        }
        if !vstr(r, "Metric").eq_ignore_ascii_case("event") {
            continue;
        }
        let ids: Vec<i64> = vstr(r, "EventId")
            .split(',')
            .filter_map(|x| x.trim().parse::<i64>().ok())
            .collect();
        if ids.is_empty() {
            continue;
        }
        let mut logs: Vec<String> = vstr(r, "EventLog")
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if logs.is_empty() {
            logs = vec!["System".to_string(), "Application".to_string()];
        }
        let ms = (now - since).num_milliseconds().max(0) + 1000;
        let id_cond = ids
            .iter()
            .map(|i| format!("EventID={}", i))
            .collect::<Vec<_>>()
            .join(" or ");
        let xpath = format!(
            "*[System[({}) and TimeCreated[timediff(@SystemTime) <= {}]]]",
            id_cond, ms
        );
        let mut matched: Vec<String> = Vec::new();
        for log in &logs {
            if let Ok(evts) = query_events(log, &xpath, 20) {
                for e in evts {
                    let msg = truncate_with_ellipsis(&e.message, 160);
                    matched.push(format!("[{}] {} ({}): {}", log, e.provider, e.id, msg));
                }
            }
        }
        if matched.is_empty() {
            continue;
        }
        let key = vstr(r, "Id").to_lowercase();
        let mut st = state.rules.get(&key).cloned().unwrap_or_default();
        let last = parse_dt(&st.last_fired);
        let cooldown = vnum(r, "CooldownMin");
        if cooldown_ok(last, now, cooldown) {
            let detail = matched.iter().take(5).cloned().collect::<Vec<_>>().join("\n");
            let value_text = format!("匹配 {} 条事件", matched.len());
            send_alert_fire(ctx, r, &value_text, &detail, dry_run);
            st.last_fired = now_iso.clone();
            state.rules.insert(key, st);
            fired.push(Value::String(vstr(r, "Id")));
        }
    }

    if !dry_run {
        state.last_event_check = now_iso.clone();
        if let Err(e) = save_alert_state(ctx, &state) {
            return with_failed_log(ctx, mode, &e);
        }
    }
    let data = json!({
        "CheckedAt": now_iso,
        "Fired": fired,
        "Sample": sample_json,
    });
    ok_envelope(mode, data, Vec::new())
}

// ---------------------------------------------------------------- 计划任务（Plus 任务）

fn task_state_name(state: i32) -> String {
    match state {
        0 => "Unknown".to_string(),
        1 => "Disabled".to_string(),
        2 => "Queued".to_string(),
        3 => "Ready".to_string(),
        4 => "Running".to_string(),
        other => other.to_string(),
    }
}

fn scheduled_task_state(name: &str) -> Value {
    use crate::sys::firewall::com::{self, Var};
    let state = (|| -> Option<String> {
        let _guard = com::ComGuard::init();
        let svc = com::create_instance(&com::CLSID_SCHEDULE, &com::IID_IDISPATCH).ok()?;
        if svc.call("Connect", Vec::new()).is_err() {
            svc.call(
                "Connect",
                vec![Var::missing(), Var::missing(), Var::missing(), Var::missing()],
            )
            .ok()?;
        }
        let folder = svc
            .call("GetFolder", vec![Var::bstr("\\")])
            .ok()?
            .into_dispatch()
            .ok()?;
        let task = folder.call("GetTask", vec![Var::bstr(name)]).ok()?.into_dispatch().ok()?;
        let st = task.get("State").ok()?.as_i32().unwrap_or(0);
        Some(task_state_name(st))
    })();
    match state {
        Some(s) => json!({ "Name": name, "State": s, "Exists": true }),
        None => json!({ "Name": name, "State": "Missing", "Exists": false }),
    }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn build_plus_task_xml(command: &str, arg_line: &str, interval_min: i64, limit_minutes: i64) -> String {
    let every = if interval_min < 1 { 5 } else { interval_min };
    let now = Local::now();
    let start = format!("{}T00:00:00", now.format("%Y-%m-%d"));
    let escaped_cmd = xml_escape(command);
    let escaped_args = xml_escape(arg_line);
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\r\n\
<Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\r\n\
  <RegistrationInfo>\r\n\
    <Author>SCM</Author>\r\n\
  </RegistrationInfo>\r\n\
  <Triggers>\r\n\
    <CalendarTrigger>\r\n\
      <StartBoundary>{start}</StartBoundary>\r\n\
      <Enabled>true</Enabled>\r\n\
      <ScheduleByDay>\r\n\
        <DaysInterval>1</DaysInterval>\r\n\
      </ScheduleByDay>\r\n\
      <Repetition>\r\n\
        <Interval>PT{every}M</Interval>\r\n\
        <Duration>PT24H</Duration>\r\n\
        <StopAtDurationEnd>false</StopAtDurationEnd>\r\n\
      </Repetition>\r\n\
    </CalendarTrigger>\r\n\
  </Triggers>\r\n\
  <Principals>\r\n\
    <Principal id=\"Author\">\r\n\
      <UserId>SYSTEM</UserId>\r\n\
      <LogonType>ServiceAccount</LogonType>\r\n\
      <RunLevel>HighestAvailable</RunLevel>\r\n\
    </Principal>\r\n\
  </Principals>\r\n\
  <Settings>\r\n\
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>\r\n\
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>\r\n\
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>\r\n\
    <AllowHardTerminate>true</AllowHardTerminate>\r\n\
    <StartWhenAvailable>true</StartWhenAvailable>\r\n\
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>\r\n\
    <IdleSettings>\r\n\
      <StopOnIdleEnd>false</StopOnIdleEnd>\r\n\
      <RestartOnIdle>false</RestartOnIdle>\r\n\
    </IdleSettings>\r\n\
    <AllowStartOnDemand>true</AllowStartOnDemand>\r\n\
    <Enabled>true</Enabled>\r\n\
    <Hidden>false</Hidden>\r\n\
    <RunOnlyIfIdle>false</RunOnlyIfIdle>\r\n\
    <WakeToRun>false</WakeToRun>\r\n\
    <ExecutionTimeLimit>PT{limit}M</ExecutionTimeLimit>\r\n\
    <Priority>7</Priority>\r\n\
  </Settings>\r\n\
  <Actions Context=\"Author\">\r\n\
    <Exec>\r\n\
      <Command>{escaped_cmd}</Command>\r\n\
      <Arguments>{escaped_args}</Arguments>\r\n\
    </Exec>\r\n\
  </Actions>\r\n\
</Task>\r\n",
        start = start,
        every = every,
        limit = limit_minutes.max(1),
        escaped_cmd = escaped_cmd,
        escaped_args = escaped_args
    )
}

fn register_plus_task(
    ctx: &Ctx,
    task_name: &str,
    runner_rel: &str,
    mode_name: &str,
    interval_min: i64,
    limit_minutes: i64,
    dry_run: bool,
) -> Result<Value, String> {
    let scm = ctx.root.join("scm.exe");
    if !scm.is_file() {
        return Err(format!("找不到 scm.exe：{}", scm.to_string_lossy()));
    }
    let scm_str = scm.to_string_lossy().into_owned();
    let arg_line = format!("run-mode \"{}\" {}", runner_rel, mode_name);

    if dry_run {
        write_log(
            ctx,
            &format!(
                "[预览] 将注册计划任务 {}（interval）：\"{}\" {}",
                task_name, scm_str, arg_line
            ),
            "DRY",
        );
        return Ok(json!({ "Name": task_name, "State": "DryRun", "Exists": false }));
    }

    let xml = build_plus_task_xml(&scm_str, &arg_line, interval_min, limit_minutes);
    let tmp = std::env::temp_dir().join(format!(
        "scm-task-{}-{}.xml",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0)
    ));
    let mut bytes: Vec<u8> = vec![0xFF, 0xFE];
    for u in xml.encode_utf16() {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    fs::write(&tmp, &bytes).map_err(|e| format!("注册计划任务失败：{}", e))?;
    let tmp_str = tmp.to_string_lossy().into_owned();
    let out = scm_sys::process::run(
        "schtasks.exe",
        &["/Create", "/TN", task_name, "/XML", &tmp_str, "/F"],
        None,
        30000,
    );
    let _ = fs::remove_file(&tmp);
    if !out.ok() {
        let msg = out.combined();
        let trimmed = msg.trim().to_string();
        let lower = trimmed.to_lowercase();
        if lower.contains("access is denied")
            || trimmed.contains("拒绝访问")
            || (!is_admin() && !trimmed.is_empty())
        {
            return Err(format!(
                "注册计划任务失败：权限不足。创建「{}」需要管理员权限。",
                task_name
            ));
        }
        let detail = if trimmed.is_empty() {
            format!("schtasks 退出码 {:?}", out.code)
        } else {
            trimmed
        };
        return Err(format!("注册计划任务失败：{}", detail));
    }
    let st = scheduled_task_state(task_name);
    if !vbool(&st, "Exists", false) {
        return Err(format!(
            "计划任务 {} 没有注册成功（任务计划程序服务可能不可用）",
            task_name
        ));
    }
    write_log(
        ctx,
        &format!("已注册计划任务 {}（{} 分钟）", task_name, interval_min),
        "OK",
    );
    Ok(st)
}

fn unregister_plus_task(ctx: &Ctx, task_name: &str, dry_run: bool) -> Result<(), String> {
    if dry_run {
        write_log(ctx, &format!("[预览] 将删除计划任务 {}", task_name), "DRY");
        return Ok(());
    }
    let out = scm_sys::process::run(
        "schtasks.exe",
        &["/Delete", "/TN", task_name, "/F"],
        None,
        30000,
    );
    if out.ok() {
        write_log(ctx, &format!("已删除计划任务 {}", task_name), "OK");
        return Ok(());
    }
    if vbool(&scheduled_task_state(task_name), "Exists", false) {
        let msg = out.combined();
        let trimmed = msg.trim();
        return Err(if trimmed.is_empty() {
            "删除计划任务失败".to_string()
        } else {
            trimmed.to_string()
        });
    }
    write_log(ctx, &format!("计划任务 {} 本来就不存在", task_name), "INFO");
    Ok(())
}

fn mode_metrics_task_install(mode: &str, args: &Value, ctx: &Ctx) -> Value {
    let interval = arg_i64(args, "IntervalMin", 5);
    let dry = arg_bool(args, "DryRun", false);
    match register_plus_task(
        ctx,
        "ScmPlus-Metrics",
        "gui\\Run-GuiReadyMetrics.ps1",
        "sample",
        interval,
        30,
        dry,
    ) {
        Ok(v) => ok_envelope(mode, v, Vec::new()),
        Err(e) => with_failed_log(ctx, mode, &e),
    }
}

fn mode_metrics_task_remove(mode: &str, args: &Value, ctx: &Ctx) -> Value {
    let dry = arg_bool(args, "DryRun", false);
    match unregister_plus_task(ctx, "ScmPlus-Metrics", dry) {
        Ok(()) => ok_envelope(mode, json!({ "Removed": true }), Vec::new()),
        Err(e) => with_failed_log(ctx, mode, &e),
    }
}

fn mode_alert_task_install(mode: &str, args: &Value, ctx: &Ctx) -> Value {
    let interval = arg_i64(args, "IntervalMin", 2);
    let dry = arg_bool(args, "DryRun", false);
    match register_plus_task(
        ctx,
        "ScmPlus-Alerts",
        "gui\\Run-GuiReadyMetrics.ps1",
        "alert-check",
        interval,
        10,
        dry,
    ) {
        Ok(v) => ok_envelope(mode, v, Vec::new()),
        Err(e) => with_failed_log(ctx, mode, &e),
    }
}

fn mode_alert_task_remove(mode: &str, args: &Value, ctx: &Ctx) -> Value {
    let dry = arg_bool(args, "DryRun", false);
    match unregister_plus_task(ctx, "ScmPlus-Alerts", dry) {
        Ok(()) => ok_envelope(mode, json!({ "Removed": true }), Vec::new()),
        Err(e) => with_failed_log(ctx, mode, &e),
    }
}

fn mode_task_status(mode: &str, ctx: &Ctx) -> Value {
    let m = scheduled_task_state("ScmPlus-Metrics");
    let a = scheduled_task_state("ScmPlus-Alerts");
    let data = json!({
        "Metrics": m,
        "Alerts": a,
        "Maintenance": maintenance_window(ctx),
    });
    ok_envelope(mode, data, Vec::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plus_task_xml_uses_scm_command() {
        let xml = build_plus_task_xml(
            "C:\\root\\scm.exe",
            "run-mode \"gui\\Run-GuiReadyMetrics.ps1\" sample",
            5,
            30,
        );
        assert!(xml.contains("<Command>C:\\root\\scm.exe</Command>"));
        assert!(xml.contains("run-mode"));
        assert!(!xml.contains("powershell"));
    }
}
