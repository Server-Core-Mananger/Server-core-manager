//! 日志中心（对应 gui\Run-GuiReadyLogs.ps1 与 lib\GuiReady.Logs.ps1）
//!
//! 模式：
//!   sources -> 事件日志（System/Application/Setup/Security）与 logs 目录下的文本日志
//!   read    -> 按级别 / 时间范围 / 关键词筛选后的最新 N 条
//!   export  -> 把筛选结果导出为 CSV 或 Text（UTF-8 BOM）

use std::collections::HashMap;
use std::ffi::c_void;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::OnceLock;
use std::time::SystemTime;

use chrono::{DateTime, Local, NaiveDateTime};
use regex::Regex;
use serde_json::{json, Value};

use scm_sys::time::LocalDateTime;
use scm_sys::{decode_ansi, from_wide, format_error, is_admin, to_wide};

use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::Storage::FileSystem::GetFullPathNameW;
use windows_sys::Win32::System::EventLog::{
    EvtClose, EvtFormatMessage, EvtGetLogInfo, EvtNext, EvtOpenLog, EvtOpenPublisherMetadata,
    EvtQuery, EvtRender, EVT_HANDLE, EVT_VARIANT, EvtFormatMessageEvent, EvtLogNumberOfLogRecords,
    EvtOpenChannelPath, EvtQueryChannelPath, EvtQueryReverseDirection, EvtRenderEventXml,
};

const SECURITY_DENIED: &str = "读取安全日志需要管理员权限。请以管理员身份运行本工具。";

// ---------------------------------------------------------------- 小工具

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

/// 对应 `if ($A.ContainsKey('X') -and $A['X']) { $x = [string]$A['X'] }`
fn arg_truthy_string(args: &Value, key: &str, default: &str) -> String {
    match args.get(key) {
        Some(v) if ps_truthy(v) => ps_string(v),
        _ => default.to_string(),
    }
}

/// 对应 `if ($A.ContainsKey('X')) { $x = [string]$A['X'] }`
fn arg_raw_string(args: &Value, key: &str) -> String {
    match args.get(key) {
        Some(v) => ps_string(v),
        None => String::new(),
    }
}

fn arg_ps_int(args: &Value, key: &str, default: i64) -> i64 {
    match args.get(key) {
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|f| f.round() as i64))
            .unwrap_or(default),
        Some(Value::String(s)) => s.trim().parse::<i64>().unwrap_or(0),
        Some(Value::Bool(b)) => {
            if *b {
                1
            } else {
                0
            }
        }
        Some(Value::Null) => 0,
        _ => default,
    }
}

fn envelope_ok(mode: &str, data: Value) -> Value {
    crate::ctx::envelope_data(mode, data)
}

fn envelope_fail(mode: &str, msg: &str) -> Value {
    let mut v = crate::ctx::envelope_error(mode, msg);
    if let Value::Object(map) = &mut v {
        map.insert("Data".to_string(), Value::Null);
    }
    v
}

fn contains_ignore_case(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack.to_lowercase().contains(&needle.to_lowercase())
}

fn format_local_seconds(dt: &LocalDateTime) -> String {
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        dt.year, dt.month, dt.day, dt.hour, dt.minute, dt.second
    )
}

fn format_system_time(t: Option<SystemTime>, fmt: &str) -> String {
    match t {
        Some(st) => {
            let dt: DateTime<Local> = st.into();
            dt.format(fmt).to_string()
        }
        None => String::new(),
    }
}

fn format_1dec(v: f64) -> String {
    let r = (v * 10.0).round() / 10.0;
    format!("{:.1}", r)
}

fn get_full_path(input: &str) -> Result<String, String> {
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
            // 极少数情况下缓冲区仍不够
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

/// 展开 %VAR%（对应 [Environment]::ExpandEnvironmentVariables）
fn expand_env_vars(p: &str) -> String {
    if !p.contains('%') {
        return p.to_string();
    }
    let mut out = String::with_capacity(p.len());
    let mut rest = p;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        if let Some(end) = after.find('%') {
            let name = &after[..end];
            if !name.is_empty() {
                if let Some(val) = std::env::var_os(name) {
                    out.push_str(&val.to_string_lossy());
                    rest = &after[end + 1..];
                    continue;
                }
            }
        }
        out.push('%');
        rest = after;
    }
    out.push_str(rest);
    out
}

fn is_rooted(p: &str) -> bool {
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

fn path_root(full: &str) -> String {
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

fn directory_name(full: &str) -> String {
    let root = path_root(full);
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

fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    let len = s.len();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (len - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

// ---------------------------------------------------------------- 来源列表

fn event_log_record_count(name: &str) -> Result<u64, String> {
    unsafe {
        let channel = to_wide(name);
        let h = EvtOpenLog(0, channel.as_ptr(), EvtOpenChannelPath);
        if h == 0 {
            let err = GetLastError();
            return Err(if err != 0 {
                format_error(err)
            } else {
                format!("无法打开事件日志：{}", name)
            });
        }
        let mut variant: EVT_VARIANT = std::mem::zeroed();
        let mut used: u32 = 0;
        let ok = EvtGetLogInfo(
            h,
            EvtLogNumberOfLogRecords,
            std::mem::size_of::<EVT_VARIANT>() as u32,
            &mut variant,
            &mut used,
        );
        let result = if ok != 0 {
            Ok(variant.Anonymous.UInt64Val)
        } else {
            let err = GetLastError();
            Err(if err != 0 {
                format_error(err)
            } else {
                format!("无法读取事件日志记录数：{}", name)
            })
        };
        EvtClose(h);
        result
    }
}

fn collect_sources(ctx: &crate::ctx::Ctx) -> Vec<Value> {
    let admin = is_admin();
    let mut list: Vec<Value> = Vec::new();
    for name in ["System", "Application", "Setup", "Security"] {
        let detail = match event_log_record_count(name) {
            Ok(count) => format!("{} 条记录", thousands(count)),
            Err(msg) => msg,
        };
        let detail = if name == "Security" && !admin {
            "需要管理员权限".to_string()
        } else {
            detail
        };
        list.push(json!({
            "Id": format!("event:{}", name),
            "Kind": "event",
            "Name": name,
            "Path": "",
            "Detail": detail,
        }));
    }

    let logs_dir = ctx.logs_dir();
    let is_dir = fs::metadata(&logs_dir).map(|m| m.is_dir()).unwrap_or(false);
    if is_dir {
        let base = get_full_path(&logs_dir.to_string_lossy()).unwrap_or_else(|_| logs_dir.to_string_lossy().into_owned());
        let mut files: Vec<(SystemTime, u64, String, String)> = Vec::new();
        if let Ok(rd) = fs::read_dir(&logs_dir) {
            for ent in rd.flatten() {
                let name_os = ent.file_name();
                let name = name_os.to_string_lossy().into_owned();
                let ext = file_extension(&name);
                let ext_lower = ext.to_ascii_lowercase();
                if ext_lower != ".log" && ext_lower != ".txt" {
                    continue;
                }
                let meta = match ent.metadata() {
                    Ok(m) => m,
                    Err(_) => continue,
                };
                if meta.is_dir() {
                    continue;
                }
                let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                let len = meta.len();
                let full = if base.ends_with('\\') {
                    format!("{}{}", base, name)
                } else {
                    format!("{}\\{}", base, name)
                };
                files.push((modified, len, name, full));
            }
        }
        files.sort_by(|a, b| b.0.cmp(&a.0));
        files.truncate(20);
        for (modified, len, name, full) in files {
            let kb = format_1dec(len as f64 / 1024.0);
            let time = format_system_time(Some(modified), "%Y-%m-%d %H:%M");
            list.push(json!({
                "Id": format!("file:{}", full),
                "Kind": "file",
                "Name": name,
                "Path": full,
                "Detail": format!("{} KB · {}", kb, time),
            }));
        }
    }
    list
}

fn file_extension(name: &str) -> String {
    if name.ends_with('.') {
        return String::new();
    }
    match name.rfind('.') {
        Some(i) => name[i..].to_string(),
        None => String::new(),
    }
}

// ---------------------------------------------------------------- 文件日志

fn read_tail_lines(path: &Path, max_bytes: u64) -> Result<Vec<String>, String> {
    let mut f = fs::File::open(path).map_err(|e| e.to_string())?;
    let len = f.metadata().map_err(|e| e.to_string())?.len();
    let start = len.saturating_sub(max_bytes);
    f.seek(SeekFrom::Start(start)).map_err(|e| e.to_string())?;
    let want = (len - start) as usize;
    let mut buf = vec![0u8; want];
    let mut read = 0usize;
    while read < buf.len() {
        let k = f.read(&mut buf[read..]).map_err(|e| e.to_string())?;
        if k == 0 {
            break;
        }
        read += k;
    }
    buf.truncate(read);

    let mut text = match std::str::from_utf8(&buf) {
        Ok(s) => s.to_string(),
        Err(_) => decode_ansi(&buf),
    };
    if start > 0 {
        if let Some(i) = text.find('\n') {
            text = text[i + 1..].to_string();
        }
    }
    Ok(split_lines(&text))
}

fn split_lines(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut cur = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' && chars.peek() == Some(&'\n') {
            chars.next();
            lines.push(std::mem::take(&mut cur));
        } else if c == '\n' {
            lines.push(std::mem::take(&mut cur));
        } else {
            cur.push(c);
        }
    }
    lines.push(cur);
    lines
}

struct FileLogEntry {
    time: String,
    level: String,
    source: String,
    id: String,
    message: String,
    stamp: Option<NaiveDateTime>,
}

fn line_time_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\s*\[?(\d{4}-\d{2}-\d{2}[ T]\d{2}:\d{2}:\d{2})").unwrap())
}

fn level_re() -> &'static (Regex, Regex, Regex, Regex) {
    static RE: OnceLock<(Regex, Regex, Regex, Regex)> = OnceLock::new();
    RE.get_or_init(|| {
        (
            Regex::new(r"(?i)(?:错误|FATAL|CRITICAL|\bERROR\b|\bERR\b)").unwrap(),
            Regex::new(r"(?i)(?:警告|WARN|WARNING)").unwrap(),
            Regex::new(r"(?i)(?:调试|DEBUG|TRACE)").unwrap(),
            Regex::new(r"(?i)(?:信息|INFO)").unwrap(),
        )
    })
}

fn parse_file_log_line(line: &str, source_name: &str) -> FileLogEntry {
    let mut t = String::new();
    let mut ts: Option<NaiveDateTime> = None;
    if let Some(cap) = line_time_re().captures(line) {
        if let Some(m) = cap.get(1) {
            let raw = m.as_str().replace('T', " ");
            if let Ok(parsed) = NaiveDateTime::parse_from_str(&raw, "%Y-%m-%d %H:%M:%S") {
                ts = Some(parsed);
            }
            t = raw;
        }
    }
    let (re_err, re_warn, re_debug, re_info) = level_re();
    let level = if re_err.is_match(line) {
        "错误"
    } else if re_warn.is_match(line) {
        "警告"
    } else if re_debug.is_match(line) {
        "详细"
    } else if re_info.is_match(line) {
        "信息"
    } else {
        "信息"
    };
    FileLogEntry {
        time: t,
        level: level.to_string(),
        source: source_name.to_string(),
        id: String::new(),
        message: line.to_string(),
        stamp: ts,
    }
}

// ---------------------------------------------------------------- 条目结构

struct LogEntry {
    time: String,
    level: String,
    source: String,
    id: String,
    message: String,
}

impl LogEntry {
    fn to_json(&self) -> Value {
        json!({
            "Time": self.time,
            "Level": self.level,
            "Source": self.source,
            "Id": self.id,
            "Message": self.message,
        })
    }
}

struct Bundle {
    source: String,
    truncated: bool,
    entries: Vec<LogEntry>,
}

fn level_matches(filter: &str, level: &str) -> bool {
    if filter.eq_ignore_ascii_case("All") {
        return true;
    }
    if filter.eq_ignore_ascii_case("Error") {
        return level == "错误";
    }
    if filter.eq_ignore_ascii_case("Warning") {
        return level == "警告";
    }
    if filter.eq_ignore_ascii_case("Information") {
        return level == "信息";
    }
    true
}

fn since_duration(s: &str) -> Option<i64> {
    // 毫秒数；与 Get-GuiReadySinceTime 的 switch 一致（大小写不敏感）
    match s.to_ascii_lowercase().as_str() {
        "1h" => Some(3_600_000),
        "6h" => Some(21_600_000),
        "24h" => Some(86_400_000),
        "7d" => Some(604_800_000),
        "30d" => Some(2_592_000_000),
        _ => None,
    }
}

struct QueryParams {
    source: String,
    max: i64,
    level: String,
    since: String,
    keyword: String,
}

fn read_entries(params: &QueryParams) -> Result<Bundle, String> {
    let mut max = params.max;
    if max < 1 {
        max = 1;
    }
    if max > 2000 {
        max = 2000;
    }
    let max = max as usize;
    let since_ms = since_duration(&params.since);
    let start_naive: Option<NaiveDateTime> = since_ms.map(|ms| {
        let now: DateTime<Local> = Local::now();
        (now - chrono::Duration::milliseconds(ms)).naive_local()
    });
    let admin = is_admin();

    let src = params.source.trim().to_string();
    let src = if src.is_empty() {
        "event:System".to_string()
    } else {
        src
    };

    let mut is_file = false;
    let mut file_path = String::new();
    let mut log_name = String::new();

    let event_re = Regex::new(r"^event:(.+)$").unwrap();
    let file_re = Regex::new(r"^file:(.+)$").unwrap();
    if let Some(cap) = event_re.captures(&src) {
        log_name = cap.get(1).map(|m| m.as_str().to_string()).unwrap_or_default();
    } else if let Some(cap) = file_re.captures(&src) {
        is_file = true;
        file_path = cap.get(1).map(|m| m.as_str().to_string()).unwrap_or_default();
    } else {
        let p = Path::new(&src);
        if let Ok(meta) = fs::metadata(p) {
            if !meta.is_dir() {
                is_file = true;
                file_path = src.clone();
            } else {
                log_name = src.clone();
            }
        } else {
            log_name = src.clone();
        }
    }

    if is_file {
        let meta = fs::metadata(&file_path).ok().filter(|m| !m.is_dir());
        let meta = match meta {
            Some(m) => m,
            None => return Err(format!("日志文件不存在：{}", file_path)),
        };
        let max_bytes = if meta.len() <= 8 * 1024 * 1024 {
            std::cmp::max(65536, meta.len())
        } else {
            1024 * 1024
        };
        let lines = read_tail_lines(Path::new(&file_path), max_bytes)?;
        let src_name = Path::new(&file_path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| file_path.clone());

        let mut entries: Vec<FileLogEntry> = Vec::new();
        for line in &lines {
            if line.trim().is_empty() {
                continue;
            }
            let e = parse_file_log_line(line, &src_name);
            if !params.keyword.is_empty() && !contains_ignore_case(&e.message, &params.keyword) {
                continue;
            }
            if let (Some(start), Some(stamp)) = (start_naive, e.stamp) {
                if stamp < start {
                    continue;
                }
            }
            if !level_matches(&params.level, &e.level) {
                continue;
            }
            entries.push(e);
        }

        let truncated = entries.len() > max;
        if truncated {
            let skip = entries.len() - max;
            entries.drain(0..skip);
        }
        entries.reverse();
        let out: Vec<LogEntry> = entries
            .into_iter()
            .map(|e| LogEntry {
                time: e.time,
                level: e.level,
                source: e.source,
                id: e.id,
                message: e.message,
            })
            .collect();
        return Ok(Bundle {
            source: format!("file:{}", file_path),
            truncated,
            entries: out,
        });
    }

    if log_name.is_empty() {
        log_name = "System".to_string();
    }
    if log_name.eq_ignore_ascii_case("Security") && !admin {
        return Err(SECURITY_DENIED.to_string());
    }

    // 事件日志查询：与 Get-WinEvent -FilterHashtable 保持一致的条件
    let mut conds: Vec<String> = Vec::new();
    if params.level.eq_ignore_ascii_case("Error") {
        conds.push("(Level=1 or Level=2)".to_string());
    } else if params.level.eq_ignore_ascii_case("Warning") {
        conds.push("(Level=3)".to_string());
    } else if params.level.eq_ignore_ascii_case("Information") {
        conds.push("(Level=4)".to_string());
    }
    if let Some(ms) = since_ms {
        conds.push(format!("TimeCreated[timediff(@SystemTime) <= {}]", ms));
    }
    let query = if conds.is_empty() {
        "*".to_string()
    } else {
        format!("*[System[{}]]", conds.join(" and "))
    };

    unsafe {
        let channel_w = to_wide(&log_name);
        let query_w = to_wide(&query);
        let set = EvtQuery(
            0,
            channel_w.as_ptr(),
            query_w.as_ptr(),
            EvtQueryChannelPath | EvtQueryReverseDirection,
        );
        if set == 0 {
            let err = GetLastError();
            let msg = if err == 15007 {
                // ERROR_EVT_CHANNEL_NOT_FOUND：与 .NET EventLogException 的文案一致
                format!(
                    "There is not an event log on the localhost computer that matches \"{}\".",
                    log_name
                )
            } else if err != 0 {
                format_error(err)
            } else {
                format!("无法查询事件日志：{}", log_name)
            };
            let lower = msg.to_lowercase();
            if log_name.eq_ignore_ascii_case("Security")
                && (lower.contains("access")
                    || lower.contains("denied")
                    || msg.contains("拒绝")
                    || msg.contains("权限")
                    || lower.contains("privilege"))
            {
                return Err(SECURITY_DENIED.to_string());
            }
            return Err(format!("读取事件日志失败：{}", msg));
        }

        let mut formatter = EventFormatter::new();
        let mut out: Vec<LogEntry> = Vec::new();
        let mut fetched = 0usize;
        loop {
            if fetched >= max {
                break;
            }
            let mut ev: EVT_HANDLE = 0;
            let mut returned: u32 = 0;
            let ok = EvtNext(set, 1, &mut ev, 0, 0, &mut returned);
            if ok == 0 || returned == 0 {
                if ok == 0 {
                    let err = GetLastError();
                    if err != 0 && err != 259 {
                        EvtClose(set);
                        return Err(format!("读取事件日志失败：{}", format_error(err)));
                    }
                }
                break;
            }
            fetched += 1;

            let xml = match render_event_xml(ev) {
                Some(x) => x,
                None => {
                    EvtClose(ev);
                    continue;
                }
            };
            let provider = extract_xml_attr(&xml, "Provider", "Name").unwrap_or_default();
            let id_num = extract_xml_element_text(&xml, "EventID")
                .and_then(|s| s.trim().parse::<i64>().ok())
                .unwrap_or(0);
            let level_num = extract_xml_element_text(&xml, "Level")
                .and_then(|s| s.trim().parse::<u32>().ok())
                .unwrap_or(0);
            let level = match level_num {
                1 | 2 => "错误".to_string(),
                3 => "警告".to_string(),
                4 => "信息".to_string(),
                _ => "详细".to_string(),
            };
            let utc = extract_xml_attr(&xml, "TimeCreated", "SystemTime").unwrap_or_default();
            let time = scm_sys::time::parse_utc_iso_to_local(&utc)
                .map(|t| format_local_seconds(&t))
                .unwrap_or_default();
            let message = formatter.format_message(ev, &provider);
            EvtClose(ev);

            if !params.keyword.is_empty() && !contains_ignore_case(&message, &params.keyword) {
                continue;
            }
            if !level_matches(&params.level, &level) {
                continue;
            }
            out.push(LogEntry {
                time,
                level,
                source: provider,
                id: id_num.to_string(),
                message,
            });
        }
        EvtClose(set);

        Ok(Bundle {
            source: format!("event:{}", log_name),
            truncated: fetched >= max,
            entries: out,
        })
    }
}

unsafe fn render_event_xml(ev: EVT_HANDLE) -> Option<String> {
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

struct EventFormatter {
    metas: HashMap<String, EVT_HANDLE>,
}

impl EventFormatter {
    fn new() -> Self {
        Self {
            metas: HashMap::new(),
        }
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
            // 有些经典事件源在发布者元数据里没有消息，退回不带元数据的格式化
            return Self::format_with_meta(0, ev);
        }
        msg
    }
}

impl Drop for EventFormatter {
    fn drop(&mut self) {
        for (_, h) in self.metas.drain() {
            if h != 0 {
                unsafe {
                    EvtClose(h);
                }
            }
        }
    }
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

// ---------------------------------------------------------------- 导出

fn replace_newlines(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' && chars.peek() == Some(&'\n') {
            chars.next();
            out.push_str(" | ");
        } else if c == '\n' {
            out.push_str(" | ");
        } else {
            out.push(c);
        }
    }
    out
}

fn csv_quote(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

fn validate_set_error(param: &str, value: &str, set: &str) -> String {
    format!(
        "Cannot validate argument on parameter '{}'. The argument \"{}\" does not belong to the set \"{}\" specified by the ValidateSet attribute. Supply an argument that is in the set and then try the command again.",
        param, value, set
    )
}

fn write_export(
    entries: &[LogEntry],
    path: &str,
    format: &str,
) -> Result<(String, usize, String), String> {
    // PowerShell 参数绑定：Path 为 Mandatory 字符串，空串在进函数前就报错
    if path.is_empty() {
        return Err(
            "Cannot bind argument to parameter 'Path' because it is an empty string.".to_string(),
        );
    }
    let fmt_is_csv = if format.eq_ignore_ascii_case("Csv") {
        true
    } else if format.eq_ignore_ascii_case("Text") {
        false
    } else {
        return Err(validate_set_error("Format", format, "Csv,Text"));
    };

    let p = expand_env_vars(path.trim());
    if p.is_empty() {
        return Err("导出路径不能为空。".to_string());
    }
    let b = p.as_bytes();
    let is_drive_relative = b.len() >= 2
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && (b.len() == 2 || (b[2] != b'\\' && b[2] != b'/'));
    if is_drive_relative || !is_rooted(&p) {
        return Err(format!("请使用绝对路径导出：{}", p));
    }
    let full = get_full_path(&p).map_err(|e| format!("导出路径无法解析：{}", e))?;
    if fs::metadata(&full).map(|m| m.is_dir()).unwrap_or(false) {
        return Err(format!("导出路径是目录：{}", full));
    }
    let parent = directory_name(&full);
    let parent_ok = !parent.is_empty()
        && fs::metadata(&parent).map(|m| m.is_dir()).unwrap_or(false);
    if !parent_ok {
        return Err(format!("导出目录不存在：{}", parent));
    }

    let rows = entries.len();
    let mut content = String::new();
    if fmt_is_csv {
        if rows == 0 {
            content.push_str("Time,Level,Source,Id,Message\r\n");
        } else {
            content.push_str("\"Time\",\"Level\",\"Source\",\"Id\",\"Message\"\r\n");
            for r in entries {
                content.push_str(&csv_quote(&r.time));
                content.push(',');
                content.push_str(&csv_quote(&r.level));
                content.push(',');
                content.push_str(&csv_quote(&r.source));
                content.push(',');
                content.push_str(&csv_quote(&r.id));
                content.push(',');
                content.push_str(&csv_quote(&r.message));
                content.push_str("\r\n");
            }
        }
    } else {
        content.push_str("时间\t级别\t来源\t事件ID\t消息\r\n");
        for r in entries {
            let msg = replace_newlines(&r.message);
            content.push_str(&format!(
                "{}\t{}\t{}\t{}\t{}\r\n",
                r.time, r.level, r.source, r.id, msg
            ));
        }
    }

    let mut bytes = Vec::with_capacity(content.len() + 3);
    bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    bytes.extend_from_slice(content.as_bytes());
    fs::write(&full, &bytes).map_err(|e| e.to_string())?;
    Ok((full, rows, format.to_string()))
}

// ---------------------------------------------------------------- 入口

pub fn handle(mode: &str, args: &Value, ctx: &crate::ctx::Ctx) -> Option<Value> {
    match mode {
        "sources" => Some(envelope_ok("sources", Value::Array(collect_sources(ctx)))),
        "read" => {
            let params = QueryParams {
                source: arg_truthy_string(args, "Source", "event:System"),
                max: arg_ps_int(args, "Max", 300),
                level: arg_truthy_string(args, "Level", "All"),
                since: arg_truthy_string(args, "Since", "24h"),
                keyword: arg_raw_string(args, "Keyword"),
            };
            if !(params.level.eq_ignore_ascii_case("All")
                || params.level.eq_ignore_ascii_case("Error")
                || params.level.eq_ignore_ascii_case("Warning")
                || params.level.eq_ignore_ascii_case("Information"))
            {
                return Some(envelope_fail(
                    "read",
                    &validate_set_error("Level", &params.level, "All,Error,Warning,Information"),
                ));
            }
            match read_entries(&params) {
                Ok(bundle) => {
                    let entries: Vec<Value> = bundle.entries.iter().map(|e| e.to_json()).collect();
                    Some(envelope_ok(
                        "read",
                        json!({
                            "Source": bundle.source,
                            "Count": entries.len(),
                            "Truncated": bundle.truncated,
                            "Entries": entries,
                        }),
                    ))
                }
                Err(msg) => Some(envelope_fail("read", &msg)),
            }
        }
        "export" => {
            let params = QueryParams {
                source: arg_truthy_string(args, "Source", "event:System"),
                max: arg_ps_int(args, "Max", 2000),
                level: arg_truthy_string(args, "Level", "All"),
                since: arg_truthy_string(args, "Since", "24h"),
                keyword: arg_raw_string(args, "Keyword"),
            };
            let path = arg_raw_string(args, "Path");
            let format = arg_truthy_string(args, "Format", "Csv");
            if !(params.level.eq_ignore_ascii_case("All")
                || params.level.eq_ignore_ascii_case("Error")
                || params.level.eq_ignore_ascii_case("Warning")
                || params.level.eq_ignore_ascii_case("Information"))
            {
                return Some(envelope_fail(
                    "export",
                    &validate_set_error("Level", &params.level, "All,Error,Warning,Information"),
                ));
            }
            match read_entries(&params) {
                Ok(bundle) => match write_export(&bundle.entries, &path, &format) {
                    Ok((full, rows, fmt)) => Some(envelope_ok(
                        "export",
                        json!({
                            "Path": full,
                            "Rows": rows,
                            "Format": fmt,
                        }),
                    )),
                    Err(msg) => Some(envelope_fail("export", &msg)),
                },
                Err(msg) => Some(envelope_fail("export", &msg)),
            }
        }
        other => Some(envelope_fail(other, &format!("unknown mode: {}", other))),
    }
}
