//! 任务中心 / 结构审计 / 通知收件箱（对应 gui\Run-GuiReadyTasks.ps1、lib\GuiReady.Tasks.ps1）
//!
//! 目录布局（都在工具根目录下）：
//!   state\tasks\yyyyMM\task-<时间戳>.json    单条任务记录
//!   state\audit\yyyyMM\audit-yyyyMM.jsonl    审计事件（每行一条 JSON）
//!   state\notify\notify.json                 通知收件箱（最近 200 条）

use std::ffi::c_void;
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::{DateTime, Datelike, Local, LocalResult, NaiveDateTime, TimeZone};
use serde_json::{json, Value};

use crate::ctx::{arg_str, ensure_dir, now_roundtrip, Ctx};

use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, GetLastError};
use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, GetProcessTimes, OpenProcess, TerminateProcess, PROCESS_QUERY_INFORMATION,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ,
};

// ---------------------------------------------------------------- 入口 / 封套

pub fn handle(mode: &str, args: &Value, ctx: &Ctx) -> Option<Value> {
    let res = match mode {
        "list" => mode_list(mode, args, ctx),
        "detail" => mode_detail(mode, args, ctx),
        "audit" => mode_audit(mode, args, ctx),
        "audit-export" => mode_audit_export(mode, args, ctx),
        "notify" => mode_notify(mode, args, ctx),
        "notify-read" => mode_notify_read(mode, args, ctx),
        "notify-clear" => mode_notify_clear(mode, ctx),
        "cancel" => mode_cancel(mode, args, ctx),
        _ => return Some(err_envelope(mode, &format!("unknown mode: {}", mode))),
    };
    Some(res)
}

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

fn with_error(mode: &str, msg: &str) -> Value {
    err_envelope(mode, msg)
}

// ---------------------------------------------------------------- 通用小工具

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
    if !v.is_finite() {
        return "0".to_string();
    }
    let r = round1(v);
    if r.fract() == 0.0 && r.abs() < 9_000_000_000_000_000.0 {
        format!("{}", r as i64)
    } else {
        format!("{}", r)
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

/// 模拟 PowerShell 的 `[bool]$value`
fn ps_bool(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().map(|x| x != 0.0).unwrap_or(false),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(_)) => true,
    }
}

fn arg_int_ps(args: &Value, key: &str, default: i64) -> i64 {
    match args.get(key) {
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|f| f.round() as i64))
            .unwrap_or(default),
        Some(Value::String(s)) => s.trim().parse::<i64>().unwrap_or(default),
        Some(Value::Bool(b)) => {
            if *b {
                1
            } else {
                0
            }
        }
        _ => default,
    }
}

fn arg_bool_tasks(args: &Value, key: &str, default: bool) -> bool {
    match args.get(key) {
        None => default,
        Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().map(|x| x != 0.0).unwrap_or(false),
        Some(Value::String(s)) => {
            let t = s.trim().to_ascii_lowercase();
            t == "true" || t == "1" || t == "yes" || t == "on"
        }
        Some(_) => true,
    }
}

fn local_from_naive(n: NaiveDateTime) -> Option<DateTime<Local>> {
    match Local.from_local_datetime(&n) {
        LocalResult::Single(d) => Some(d),
        LocalResult::Ambiguous(a, b) => Some(if a <= b { a } else { b }),
        LocalResult::None => Some(Local.from_utc_datetime(&n)),
    }
}

/// 对应 ConvertTo-GuiReadyTaskTime（解析失败按 MinValue 处理，这里返回 None）
fn parse_task_time(s: &str) -> Option<DateTime<Local>> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    if let Ok(d) = DateTime::parse_from_rfc3339(t) {
        return Some(d.with_timezone(&Local));
    }
    for fmt in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S",
        "%Y/%m/%d %H:%M:%S",
        "%Y-%m-%d %H:%M",
        "%m/%d/%Y %H:%M:%S",
    ] {
        if let Ok(n) = NaiveDateTime::parse_from_str(t, fmt) {
            return local_from_naive(n);
        }
    }
    None
}

fn contains_ignore_case(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack.to_lowercase().contains(&needle.to_lowercase())
}

fn rand6() -> String {
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    format!("{:06x}", (nanos ^ (std::process::id() << 8)) & 0xFF_FFFF).chars().take(6).collect()
}

// ---------------------------------------------------------------- 目录与文件

fn tasks_dir(ctx: &Ctx) -> PathBuf {
    ctx.join("state\\tasks")
}

fn audit_dir(ctx: &Ctx) -> PathBuf {
    ctx.join("state\\audit")
}

fn notify_file(ctx: &Ctx) -> PathBuf {
    ctx.join("state\\notify\\notify.json")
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
            std::thread::sleep(std::time::Duration::from_millis(60));
        }
    }
    None
}

fn write_json_atomic(path: &Path, text: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            ensure_dir(parent).map_err(|e| e.to_string())?;
        }
    }
    let tmp = PathBuf::from(format!("{}.{}.tmp", path.to_string_lossy(), rand6()));
    fs::write(&tmp, text.as_bytes()).map_err(|e| e.to_string())?;
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        e.to_string()
    })
}

fn walk_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let rd = match fs::read_dir(dir) {
        Ok(r) => r,
        Err(_) => return,
    };
    for ent in rd.flatten() {
        let p = ent.path();
        let is_dir = ent.metadata().map(|m| m.is_dir()).unwrap_or(false);
        if is_dir {
            walk_files(&p, out);
        } else {
            out.push(p);
        }
    }
}

fn file_name_of(p: &Path) -> String {
    p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

fn user_name() -> String {
    std::env::var("USERNAME").unwrap_or_default()
}

fn machine_name() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_default()
}

// ---------------------------------------------------------------- 审计写入 / 读取

fn write_audit(ctx: &Ctx, event: &str, level: &str, action_id: &str, task_id: &str, detail: &str) {
    let now = Local::now();
    let dir = audit_dir(ctx).join(format!("{:04}{:02}", now.year(), now.month()));
    let _ = ensure_dir(&dir);
    let file = dir.join(format!("audit-{:04}{:02}.jsonl", now.year(), now.month()));
    let o = json!({
        "Time": now_roundtrip(),
        "Event": event,
        "Level": level,
        "ActionId": action_id,
        "TaskId": task_id,
        "User": user_name(),
        "Machine": machine_name(),
        "Detail": detail,
    });
    let line = format!("{}\r\n", o);
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&file) {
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

fn get_audit_list(
    ctx: &Ctx,
    limit: usize,
    since_hours: i64,
    level: &str,
    event_filter: &str,
    task_id: &str,
    keyword: &str,
) -> Vec<Value> {
    let root = audit_dir(ctx);
    if !root.exists() {
        return Vec::new();
    }
    let cut = if since_hours > 0 {
        Some(Local::now() - chrono::Duration::hours(since_hours))
    } else {
        None
    };
    let mut files: Vec<PathBuf> = Vec::new();
    walk_files(&root, &mut files);
    files.retain(|p| {
        let n = file_name_of(p).to_lowercase();
        n.starts_with("audit-") && n.ends_with(".jsonl")
    });
    // Sort-Object Name -Descending | Select-Object -First 4
    files.sort_by(|a, b| {
        let na = file_name_of(a).to_lowercase();
        let nb = file_name_of(b).to_lowercase();
        nb.cmp(&na)
    });
    files.truncate(4);

    let tail = std::cmp::max(200usize, limit.saturating_mul(3));
    let mut out: Vec<Value> = Vec::new();
    let event_lower = event_filter.to_lowercase();
    for f in files {
        if out.len() >= limit {
            break;
        }
        let lines = read_tail_lines(&f, tail);
        for line in lines.iter().rev() {
            if out.len() >= limit {
                break;
            }
            let raw = line.trim();
            if raw.is_empty() {
                continue;
            }
            let e: Value = match serde_json::from_str(raw) {
                Ok(v) => v,
                Err(_) => continue,
            };
            if !e.is_object() {
                continue;
            }
            if !level.is_empty() && !vstr(&e, "Level").eq_ignore_ascii_case(level) {
                continue;
            }
            if !event_lower.is_empty() && !vstr(&e, "Event").to_lowercase().starts_with(&event_lower) {
                continue;
            }
            if !task_id.is_empty() && !vstr(&e, "TaskId").eq_ignore_ascii_case(task_id) {
                continue;
            }
            if let Some(cut) = cut {
                if let Some(when) = parse_task_time(&vstr(&e, "Time")) {
                    if when < cut {
                        continue;
                    }
                }
            }
            if !keyword.is_empty() {
                let hay = format!(
                    "{} {} {} {}",
                    vstr(&e, "Event"),
                    vstr(&e, "ActionId"),
                    vstr(&e, "TaskId"),
                    vstr(&e, "Detail")
                );
                if !contains_ignore_case(&hay, keyword) {
                    continue;
                }
            }
            out.push(e);
        }
    }
    out
}

// ---------------------------------------------------------------- 任务记录读取 / 更新

fn get_task_path(ctx: &Ctx, id: &str) -> Option<PathBuf> {
    let root = tasks_dir(ctx);
    if !root.exists() || id.is_empty() {
        return None;
    }
    let want = format!("{}.json", id).to_lowercase();
    let mut all: Vec<PathBuf> = Vec::new();
    walk_files(&root, &mut all);
    for p in all {
        if file_name_of(&p).to_lowercase() == want {
            return Some(p);
        }
    }
    None
}

fn get_task(ctx: &Ctx, id: &str) -> Option<Value> {
    let p = get_task_path(ctx, id)?;
    read_json_retry(&p)
}

fn save_task_record(ctx: &Ctx, task: &Value) -> Result<(), String> {
    let id = vstr(task, "Id");
    let when = parse_task_time(&vstr(task, "QueuedAt")).unwrap_or_else(Local::now);
    let dir = tasks_dir(ctx).join(format!("{:04}{:02}", when.year(), when.month()));
    ensure_dir(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("{}.json", id));
    write_json_atomic(&path, &task.to_string())
}

fn task_status_text(status: &str) -> String {
    match status {
        "Queued" => "排队中".to_string(),
        "Running" => "运行中".to_string(),
        "Succeeded" => "成功".to_string(),
        "Failed" => "失败".to_string(),
        "Canceled" => "已取消".to_string(),
        "Interrupted" => "已中断".to_string(),
        other => {
            if other.is_empty() {
                "未知".to_string()
            } else {
                other.to_string()
            }
        }
    }
}

fn complete_task(
    ctx: &Ctx,
    id: &str,
    status: &str,
    exit_code: Option<i64>,
    message: &str,
    quiet: bool,
) -> Option<Value> {
    let path = get_task_path(ctx, id)?;
    let mut task = read_json_retry(&path)?;
    if !task.is_object() {
        return None;
    }
    let now_iso = now_roundtrip();
    let mut started = vstr(&task, "StartedAt");
    if started.is_empty() {
        started = now_iso.clone();
    }
    {
        let obj = task.as_object_mut()?;
        obj.insert("StartedAt".to_string(), Value::String(started.clone()));
        obj.insert("Status".to_string(), Value::String(status.to_string()));
        obj.insert(
            "ExitCode".to_string(),
            match exit_code {
                Some(c) => json!(c),
                None => Value::Null,
            },
        );
        obj.insert("Message".to_string(), Value::String(message.to_string()));
        obj.insert("EndedAt".to_string(), Value::String(now_iso.clone()));
    }
    let mut duration = 0.0;
    if let (Some(a), Some(b)) = (parse_task_time(&started), parse_task_time(&now_iso)) {
        duration = round1((b - a).num_milliseconds() as f64 / 1000.0);
    }
    if let Some(obj) = task.as_object_mut() {
        obj.insert("DurationSec".to_string(), num_val(duration));
    }
    let _ = save_task_record(ctx, &task);

    let level = match status {
        "Succeeded" => "Success",
        "Failed" => "Error",
        "Canceled" | "Interrupted" => "Warn",
        _ => "Info",
    };
    let action_id = vstr(&task, "ActionId");
    let exit_text = match exit_code {
        Some(c) => c.to_string(),
        None => "-".to_string(),
    };
    let msg_part = if message.is_empty() {
        String::new()
    } else {
        format!("；{}", message)
    };
    let detail = format!(
        "{}；退出码 {}；耗时 {} 秒{}",
        status,
        exit_text,
        fmt_double(duration),
        msg_part
    );
    write_audit(ctx, "task-finish", level, &action_id, id, &detail);

    if status == "Failed" && !quiet {
        let action_name = vstr(&task, "ActionName");
        let title = format!(
            "动作失败：{}",
            if action_name.is_empty() { action_id } else { action_name }
        );
        let _ = add_notification(ctx, "Failed", &title, message, id);
    }
    Some(task)
}

fn add_notification(
    ctx: &Ctx,
    kind: &str,
    title: &str,
    text: &str,
    task_id: &str,
) -> Option<Value> {
    let mut items = load_notification_items(ctx);
    let text = if text.chars().count() > 2000 {
        let cut: String = text.chars().take(2000).collect();
        format!("{}…", cut)
    } else {
        text.to_string()
    };
    let now = Local::now();
    let id = format!("ntf-{}", now.format("%Y%m%d-%H%M%S-%3f"));
    let n = json!({
        "Id": id,
        "Kind": kind,
        "Title": title,
        "Text": text,
        "TaskId": task_id,
        "CreatedAt": now_roundtrip(),
        "Read": false,
    });
    items.insert(0, n.clone());
    if items.len() > 200 {
        items.truncate(200);
    }
    let _ = save_notification_items(ctx, &items);
    Some(n)
}

fn process_start_time(pid: u32) -> Option<DateTime<Local>> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h == 0 {
            return None;
        }
        let mut ct: FILETIME = std::mem::zeroed();
        let mut et: FILETIME = std::mem::zeroed();
        let mut kt: FILETIME = std::mem::zeroed();
        let mut ut: FILETIME = std::mem::zeroed();
        let ok = GetProcessTimes(h, &mut ct, &mut et, &mut kt, &mut ut);
        CloseHandle(h);
        if ok == 0 {
            return None;
        }
        let ticks = ((ct.dwHighDateTime as u64) << 32) | (ct.dwLowDateTime as u64);
        if ticks < 11644473600_0000000u64 {
            return None;
        }
        let unix_100ns = ticks - 11644473600_0000000u64;
        Local
            .timestamp_opt(
                (unix_100ns / 10_000_000) as i64,
                ((unix_100ns % 10_000_000) * 100) as u32,
            )
            .single()
            .or_else(|| Some(Local::now()))
    }
}

fn process_handle(pid: u32) -> (isize, u32) {
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if h != 0 {
        return (h, 0);
    }
    let err = unsafe { GetLastError() };
    (0, err)
}

fn process_alive_for_task(pid: u32, started: Option<DateTime<Local>>) -> bool {
    let (h, err) = process_handle(pid);
    if h == 0 {
        // 拒绝访问：进程多半存在只是无法查询
        return err == 5;
    }
    unsafe {
        let mut code: u32 = 0;
        let got = GetExitCodeProcess(h, &mut code);
        if got != 0 && code != 259 {
            // STILL_ACTIVE = 259
            CloseHandle(h);
            return false;
        }
        let start = process_start_time(pid);
        CloseHandle(h);
        match (start, started) {
            (Some(c), Some(s)) => (c - s).num_minutes().abs() < 5,
            _ => true,
        }
    }
}

fn update_stale_tasks(ctx: &Ctx) -> usize {
    let root = tasks_dir(ctx);
    if !root.exists() {
        return 0;
    }
    let mut fixed = 0usize;
    let now = Local::now();
    let cut = now - chrono::Duration::hours(12);

    let mut dirs: Vec<(String, PathBuf)> = Vec::new();
    if let Ok(rd) = fs::read_dir(&root) {
        for ent in rd.flatten() {
            let meta = match ent.metadata() {
                Ok(m) => m,
                Err(_) => continue,
            };
            if meta.is_dir() {
                dirs.push((ent.file_name().to_string_lossy().to_lowercase(), ent.path()));
            }
        }
    }
    dirs.sort_by(|a, b| b.0.cmp(&a.0));
    dirs.truncate(3);

    for (_, dir) in dirs {
        let mut files: Vec<(SystemTime, PathBuf)> = Vec::new();
        if let Ok(rd) = fs::read_dir(&dir) {
            for ent in rd.flatten() {
                let name = ent.file_name().to_string_lossy().to_lowercase();
                if !(name.starts_with("task-") && name.ends_with(".json")) {
                    continue;
                }
                let meta = match ent.metadata() {
                    Ok(m) => m,
                    Err(_) => continue,
                };
                if !meta.is_file() {
                    continue;
                }
                let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                let mdt: DateTime<Local> = modified.into();
                if mdt <= cut {
                    continue;
                }
                files.push((modified, ent.path()));
            }
        }
        files.sort_by(|a, b| b.0.cmp(&a.0));
        for (_, path) in files {
            let task = match read_json_retry(&path) {
                Some(v) => v,
                None => continue,
            };
            if !vstr(&task, "Status").eq_ignore_ascii_case("Running") {
                continue;
            }
            let started = parse_task_time(&vstr(&task, "StartedAt"));
            if let Some(s) = started {
                if (now - s).num_seconds() < 30 {
                    continue;
                }
            }
            let pid = arg_int_ps(&task, "Pid", 0);
            let alive = if pid > 0 {
                process_alive_for_task(pid as u32, started)
            } else {
                false
            };
            if !alive {
                let id = vstr(&task, "Id");
                let _ = complete_task(
                    ctx,
                    &id,
                    "Interrupted",
                    Some(-1),
                    "进程已退出但没有写入结果（可能被手动停止、会话断开或崩溃）。",
                    true,
                );
                fixed += 1;
            }
        }
    }
    fixed
}

fn task_list(
    ctx: &Ctx,
    limit: usize,
    since_hours: i64,
    status: &str,
    action_id: &str,
    keyword: &str,
) -> Vec<Value> {
    let root = tasks_dir(ctx);
    if !root.exists() {
        return Vec::new();
    }
    let cut = if since_hours > 0 {
        Some(Local::now() - chrono::Duration::hours(since_hours))
    } else {
        None
    };
    let mut dirs: Vec<(String, PathBuf)> = Vec::new();
    if let Ok(rd) = fs::read_dir(&root) {
        for ent in rd.flatten() {
            if ent.metadata().map(|m| m.is_dir()).unwrap_or(false) {
                dirs.push((ent.file_name().to_string_lossy().to_lowercase(), ent.path()));
            }
        }
    }
    dirs.sort_by(|a, b| b.0.cmp(&a.0));

    let mut out: Vec<Value> = Vec::new();
    for (_, dir) in dirs {
        if out.len() >= limit {
            break;
        }
        let mut files: Vec<(SystemTime, PathBuf)> = Vec::new();
        if let Ok(rd) = fs::read_dir(&dir) {
            for ent in rd.flatten() {
                let name = ent.file_name().to_string_lossy().to_lowercase();
                if !(name.starts_with("task-") && name.ends_with(".json")) {
                    continue;
                }
                let meta = match ent.metadata() {
                    Ok(m) => m,
                    Err(_) => continue,
                };
                if !meta.is_file() {
                    continue;
                }
                files.push((meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), ent.path()));
            }
        }
        files.sort_by(|a, b| b.0.cmp(&a.0));
        for (modified, path) in files {
            if out.len() >= limit {
                break;
            }
            if let Some(cut) = cut {
                let mdt: DateTime<Local> = modified.into();
                if mdt < cut {
                    continue;
                }
            }
            let t = match read_json_retry(&path) {
                Some(v) => v,
                None => continue,
            };
            if !t.is_object() {
                continue;
            }
            if !status.is_empty() && !vstr(&t, "Status").eq_ignore_ascii_case(status) {
                continue;
            }
            if !action_id.is_empty() && !vstr(&t, "ActionId").eq_ignore_ascii_case(action_id) {
                continue;
            }
            if let Some(cut) = cut {
                if let Some(when) = parse_task_time(&vstr(&t, "QueuedAt")) {
                    if when < cut {
                        continue;
                    }
                }
            }
            if !keyword.is_empty() {
                let hay = format!(
                    "{} {} {} {}",
                    vstr(&t, "ActionId"),
                    vstr(&t, "ActionName"),
                    vstr(&t, "Message"),
                    vstr(&t, "User")
                );
                if !contains_ignore_case(&hay, keyword) {
                    continue;
                }
            }
            out.push(t);
        }
    }
    out
}

fn task_stats(items: &[Value]) -> Value {
    let today = Local::now().date_naive();
    let mut total = 0i64;
    let mut queued = 0i64;
    let mut running = 0i64;
    let mut succeeded = 0i64;
    let mut failed = 0i64;
    let mut canceled = 0i64;
    let mut interrupted = 0i64;
    let mut today_total = 0i64;
    let mut today_failed = 0i64;
    for t in items {
        total += 1;
        let st = vstr(t, "Status");
        match st.as_str() {
            "Queued" => queued += 1,
            "Running" => running += 1,
            "Succeeded" => succeeded += 1,
            "Failed" => failed += 1,
            "Canceled" => canceled += 1,
            "Interrupted" => interrupted += 1,
            _ => {}
        }
        if let Some(when) = parse_task_time(&vstr(t, "QueuedAt")) {
            if when.date_naive() == today {
                today_total += 1;
                if st == "Failed" {
                    today_failed += 1;
                }
            }
        }
    }
    json!({
        "Total": total,
        "Queued": queued,
        "Running": running,
        "Succeeded": succeeded,
        "Failed": failed,
        "Canceled": canceled,
        "Interrupted": interrupted,
        "TodayTotal": today_total,
        "TodayFailed": today_failed,
    })
}

// ---------------------------------------------------------------- 通知收件箱

fn load_notification_items(ctx: &Ctx) -> Vec<Value> {
    let p = notify_file(ctx);
    let v = match read_json_retry(&p) {
        Some(v) => v,
        None => return Vec::new(),
    };
    match v {
        Value::Object(mut m) => {
            if let Some(items) = m.remove("Items") {
                match items {
                    Value::Array(a) => a,
                    Value::Null => Vec::new(),
                    other => vec![other],
                }
            } else {
                vec![Value::Object(m)]
            }
        }
        Value::Array(a) => a,
        Value::Null => Vec::new(),
        other => vec![other],
    }
}

fn save_notification_items(ctx: &Ctx, items: &[Value]) -> Result<(), String> {
    let payload = json!({ "Version": 1, "Items": items });
    write_json_atomic(&notify_file(ctx), &payload.to_string())
}

fn notification_unread_count(items: &[Value]) -> usize {
    items
        .iter()
        .filter(|n| !ps_bool(n.get("Read")))
        .count()
}

// ---------------------------------------------------------------- 模式实现

fn mode_list(mode: &str, args: &Value, ctx: &Ctx) -> Value {
    let mut limit = arg_int_ps(args, "Limit", 200);
    if limit < 1 {
        limit = 200;
    }
    if limit > 1000 {
        limit = 1000;
    }
    let _ = update_stale_tasks(ctx);
    let items = task_list(
        ctx,
        limit as usize,
        arg_int_ps(args, "SinceHours", 0),
        &arg_str(args, "Status", ""),
        &arg_str(args, "ActionId", ""),
        &arg_str(args, "Keyword", ""),
    );
    let stats = task_stats(&items);
    let unread = notification_unread_count(&load_notification_items(ctx));
    let data = json!({
        "Items": items,
        "Stats": stats,
        "Unread": unread,
        "Now": now_roundtrip(),
    });
    ok_envelope(mode, data)
}

fn mode_detail(mode: &str, args: &Value, ctx: &Ctx) -> Value {
    let id = arg_str(args, "Id", "");
    if id.is_empty() {
        return with_error(mode, "Id is required");
    }
    let t = match get_task(ctx, &id) {
        Some(v) => v,
        None => return with_error(mode, &format!("task not found: {}", id)),
    };
    let trail = get_audit_list(ctx, 200, 0, "", "", &id, "");
    let data = json!({
        "Task": t,
        "Trail": trail,
    });
    ok_envelope(mode, data)
}

fn mode_audit(mode: &str, args: &Value, ctx: &Ctx) -> Value {
    let mut limit = arg_int_ps(args, "Limit", 300);
    if limit < 1 {
        limit = 300;
    }
    if limit > 2000 {
        limit = 2000;
    }
    let items = get_audit_list(
        ctx,
        limit as usize,
        arg_int_ps(args, "SinceHours", 0),
        &arg_str(args, "Level", ""),
        &arg_str(args, "Event", ""),
        &arg_str(args, "TaskId", ""),
        &arg_str(args, "Keyword", ""),
    );
    let count = items.len();
    ok_envelope(mode, json!({ "Items": items, "Count": count }))
}

fn is_rooted_path(p: &str) -> bool {
    let b = p.as_bytes();
    if b.is_empty() {
        return false;
    }
    if b[0] == b'\\' || b[0] == b'/' {
        return true;
    }
    if b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic() {
        return true;
    }
    false
}

fn csv_quote(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

fn mode_audit_export(mode: &str, args: &Value, ctx: &Ctx) -> Value {
    let path = arg_str(args, "Path", "");
    if path.is_empty() {
        return with_error(mode, "Path is required");
    }
    if !is_rooted_path(&path) {
        return with_error(mode, "Path must be absolute");
    }
    let limit = arg_int_ps(args, "Limit", 5000);
    let limit = if limit < 0 { 0 } else { limit as usize };
    let items = get_audit_list(
        ctx,
        limit,
        arg_int_ps(args, "SinceHours", 0),
        &arg_str(args, "Level", ""),
        &arg_str(args, "Event", ""),
        "",
        &arg_str(args, "Keyword", ""),
    );
    let format_arg = arg_str(args, "Format", "Csv");
    let fmt = if format_arg.trim().to_lowercase().starts_with("json") {
        "Jsonl"
    } else {
        "Csv"
    };
    let what_if = arg_bool_tasks(args, "DryRun", false);
    let count = items.len();
    if what_if {
        return ok_envelope(mode, json!({ "Path": path, "Format": fmt, "Count": count }));
    }
    if let Some(parent) = Path::new(&path).parent() {
        if !parent.as_os_str().is_empty() {
            let _ = ensure_dir(parent);
        }
    }
    let write_result: Result<(), String> = if fmt == "Jsonl" {
        let lines: Vec<String> = items.iter().map(|e| e.to_string()).collect();
        let content = format!("{}\r\n", lines.join("\r\n"));
        fs::write(&path, content.as_bytes()).map_err(|e| e.to_string())
    } else {
        let fields = [
            "Time", "Event", "Level", "ActionId", "TaskId", "User", "Machine", "Detail",
        ];
        let header: Vec<String> = fields.iter().map(|f| csv_quote(f)).collect();
        let mut lines: Vec<String> = vec![header.join(",")];
        for e in &items {
            let cells: Vec<String> = fields.iter().map(|f| csv_quote(&vstr(e, f))).collect();
            lines.push(cells.join(","));
        }
        let mut bytes: Vec<u8> = vec![0xEF, 0xBB, 0xBF];
        let content = format!("{}\r\n", lines.join("\r\n"));
        bytes.extend_from_slice(content.as_bytes());
        fs::write(&path, &bytes).map_err(|e| e.to_string())
    };
    if let Err(e) = write_result {
        return with_error(mode, &e);
    }
    write_audit(
        ctx,
        "audit-export",
        "Info",
        "",
        "",
        &format!("导出 {} 条到 {}（{}）", count, path, fmt),
    );
    ok_envelope(mode, json!({ "Path": path, "Format": fmt, "Count": count }))
}

fn mode_notify(mode: &str, args: &Value, ctx: &Ctx) -> Value {
    let limit = arg_int_ps(args, "Limit", 200);
    let unread_only = arg_bool_tasks(args, "UnreadOnly", false);
    let mut items = load_notification_items(ctx);
    if unread_only {
        items.retain(|n| !ps_bool(n.get("Read")));
    }
    if limit > 0 && items.len() > limit as usize {
        items.truncate(limit as usize);
    }
    let unread = notification_unread_count(&items);
    ok_envelope(mode, json!({ "Items": items, "Unread": unread }))
}

fn mode_notify_read(mode: &str, args: &Value, ctx: &Ctx) -> Value {
    let id = arg_str(args, "Id", "");
    let all = arg_bool_tasks(args, "All", false);
    let mut items = load_notification_items(ctx);
    let mut changed = 0usize;
    for n in items.iter_mut() {
        let obj = match n.as_object_mut() {
            Some(o) => o,
            None => continue,
        };
        let matches = all
            || id
                .eq_ignore_ascii_case(obj.get("Id").and_then(|v| v.as_str()).unwrap_or(""));
        if matches && !ps_bool(obj.get("Read")) {
            obj.insert("Read".to_string(), Value::Bool(true));
            changed += 1;
        }
    }
    if changed > 0 {
        if let Err(e) = save_notification_items(ctx, &items) {
            return with_error(mode, &e);
        }
    }
    // Get-GuiReadyNotificationUnreadCount 重新读文件
    let unread = notification_unread_count(&load_notification_items(ctx));
    ok_envelope(mode, json!({ "Unread": unread }))
}

fn mode_notify_clear(mode: &str, ctx: &Ctx) -> Value {
    if let Err(e) = save_notification_items(ctx, &[]) {
        return with_error(mode, &e);
    }
    ok_envelope(mode, json!({ "Unread": 0 }))
}

// ---------------------------------------------------------------- 取消任务

unsafe fn read_proc_mem(handle: isize, addr: usize, buf: *mut u8, len: usize) -> bool {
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

unsafe fn read_proc_usize(handle: isize, addr: usize) -> Option<usize> {
    let mut raw = [0u8; 8];
    if !read_proc_mem(handle, addr, raw.as_mut_ptr(), 8) {
        return None;
    }
    Some(usize::from_le_bytes(raw))
}

fn process_command_line(pid: u32) -> String {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, 0, pid);
        if h != 0 {
            let f: Option<
                unsafe extern "system" fn(isize, u32, *mut c_void, u32, *mut u32) -> i32,
            > = scm_sys::dynamic::sym_as(&scm_sys::dynamic::NTDLL, "NtQueryInformationProcess");
            if let Some(ntq) = f {
                let mut pbi = [0u8; 64];
                let mut ret: u32 = 0;
                let status = ntq(
                    h,
                    0,
                    pbi.as_mut_ptr() as *mut c_void,
                    48,
                    &mut ret,
                );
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
                                        if read_proc_mem(
                                            h,
                                            buf,
                                            w.as_mut_ptr() as *mut u8,
                                            len,
                                        ) && !w.is_empty()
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
    }
    // 回退：wmic（老系统可用；新系统若已移除则失败返回空）
    let pid_s = pid.to_string();
    let filter = format!("ProcessId={}", pid_s);
    let out = scm_sys::process::run(
        "wmic.exe",
        &["process", "where", &filter, "get", "CommandLine", "/value"],
        None,
        8000,
    );
    if out.ok() {
        for line in out.stdout.lines() {
            let l = line.trim();
            if let Some(rest) = l.strip_prefix("CommandLine=") {
                if !rest.trim().is_empty() {
                    return rest.trim().to_string();
                }
            }
        }
    }
    String::new()
}

fn mode_cancel(mode: &str, args: &Value, ctx: &Ctx) -> Value {
    let id = arg_str(args, "Id", "");
    if id.is_empty() {
        return with_error(mode, "Id is required");
    }
    let task = match get_task(ctx, &id) {
        Some(t) => t,
        None => {
            return ok_envelope(
                mode,
                json!({ "Ok": false, "Killed": false, "Message": "找不到这个任务。" }),
            )
        }
    };
    let status = vstr(&task, "Status");
    if !status.eq_ignore_ascii_case("Running") && !status.eq_ignore_ascii_case("Queued") {
        let msg = format!(
            "任务已经结束（{}），不需要取消。",
            task_status_text(&status)
        );
        return ok_envelope(mode, json!({ "Ok": false, "Killed": false, "Message": msg }));
    }

    let pid = arg_int_ps(&task, "Pid", 0);
    let mut killed = false;
    if pid > 0 {
        let (h, _err) = process_handle(pid as u32);
        if h != 0 {
            let cmd = process_command_line(pid as u32);
            let lower = cmd.to_lowercase();
            let ours = lower.contains("run-guireadyaction.ps1")
                && lower.contains(&id.to_lowercase());
            if !ours {
                unsafe { CloseHandle(h) };
                return ok_envelope(
                    mode,
                    json!({
                        "Ok": false,
                        "Killed": false,
                        "Message": "进程号已被其它程序复用，未终止。请用任务管理器确认后再处理。"
                    }),
                );
            }
            let ok = unsafe { TerminateProcess(h, 1) };
            unsafe { CloseHandle(h) };
            if ok != 0 {
                killed = true;
            }
        }
    }
    let msg = if killed {
        "用户取消（进程已终止）"
    } else {
        "用户取消"
    };
    let _ = complete_task(ctx, &id, "Canceled", Some(-1), msg, true);
    ok_envelope(
        mode,
        json!({ "Ok": true, "Killed": killed, "Message": "任务已取消。" }),
    )
}
