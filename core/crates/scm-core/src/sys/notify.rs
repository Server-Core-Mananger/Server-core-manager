//! Run-GuiReadySys.ps1 子模块：notify
//!
//! 对应 lib\GuiReady.Notify.ps1：SMTP / Webhook（钉钉 / 飞书 / 企业微信 / 通用 JSON）。
//! 配置在 state\notify\notify.json；SMTP 密码用 DPAPI LocalMachine 加密保存。
//! 不依赖 PowerShell / .NET：SMTP 直接走 TCP + SChannel STARTTLS，Webhook 走 WinHTTP。

use std::ffi::c_void;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine as _;
use serde_json::{json, Value};

use crate::ctx::{
    arg_bool, arg_i64, ensure_dir, now_roundtrip, read_json_file, write_text_utf8_no_bom, Ctx,
};
use scm_sys::time::LocalDateTime;
use scm_sys::to_wide;

pub fn handle(mode: &str, args: &Value, ctx: &Ctx) -> Option<Value> {
    match mode {
        "notify-status" => Some(notify_status(mode, ctx)),
        "notify-save" => Some(notify_save(mode, args, ctx)),
        "notify-test" => Some(notify_test(mode, ctx)),
        "notify-send" => Some(notify_send(mode, args, ctx)),
        "notify-log" => Some(notify_log(mode, args, ctx)),
        _ if mode.starts_with("notify-") => {
            Some(err_envelope(mode, &format!("unknown mode: {}", mode)))
        }
        _ => None,
    }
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

// ---------------------------------------------------------------- 配置与日志

#[derive(Clone, Debug)]
struct Config {
    enabled: bool,
    smtp_server: String,
    smtp_port: i64,
    smtp_ssl: bool,
    smtp_user: String,
    smtp_password: String,
    smtp_from: String,
    smtp_to: String,
    webhook_type: String,
    webhook_url: String,
    quiet_from: String,
    quiet_to: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: false,
            smtp_server: String::new(),
            smtp_port: 587,
            smtp_ssl: true,
            smtp_user: String::new(),
            smtp_password: String::new(),
            smtp_from: String::new(),
            smtp_to: String::new(),
            webhook_type: "generic".to_string(),
            webhook_url: String::new(),
            quiet_from: String::new(),
            quiet_to: String::new(),
        }
    }
}

fn notify_dir(ctx: &Ctx) -> PathBuf {
    ctx.join("state\\notify")
}

fn notify_config_path(ctx: &Ctx) -> PathBuf {
    notify_dir(ctx).join("notify.json")
}

fn notify_log_path(ctx: &Ctx) -> PathBuf {
    notify_dir(ctx).join("notify.log")
}

fn val_is_empty(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::String(s) => s.is_empty(),
        _ => false,
    }
}

fn val_to_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Bool(b) => {
            if *b {
                "True".to_string()
            } else {
                "False".to_string()
            }
        }
        Value::Number(n) => n.to_string(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn val_to_bool(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_i64().map(|x| x != 0).unwrap_or(false),
        Value::String(s) => {
            let t = s.trim();
            t.eq_ignore_ascii_case("true") || t == "1"
        }
        _ => false,
    }
}

impl Config {
    fn load(ctx: &Ctx) -> Self {
        let mut cfg = Config::default();
        let p = notify_config_path(ctx);
        let j = match read_json_file(&p) {
            Some(v) => v,
            None => return cfg,
        };
        let obj = match j.as_object() {
            Some(o) => o,
            None => return cfg,
        };
        let get = |k: &str| -> Option<&Value> {
            match obj.get(k) {
                Some(v) if !val_is_empty(v) => Some(v),
                _ => None,
            }
        };
        if let Some(v) = get("Enabled") {
            cfg.enabled = val_to_bool(v);
        }
        if let Some(v) = get("SmtpServer") {
            cfg.smtp_server = val_to_string(v);
        }
        if let Some(v) = get("SmtpPort") {
            let port = match v {
                Value::Number(n) => n.as_i64(),
                Value::String(s) => s.trim().parse::<i64>().ok(),
                Value::Bool(b) => Some(if *b { 1 } else { 0 }),
                _ => None,
            };
            if let Some(n) = port {
                cfg.smtp_port = n;
            }
        }
        if let Some(v) = get("SmtpSsl") {
            cfg.smtp_ssl = val_to_bool(v);
        }
        if let Some(v) = get("SmtpUser") {
            cfg.smtp_user = val_to_string(v);
        }
        if let Some(v) = get("SmtpPassword") {
            cfg.smtp_password = val_to_string(v);
        }
        if let Some(v) = get("SmtpFrom") {
            cfg.smtp_from = val_to_string(v);
        }
        if let Some(v) = get("SmtpTo") {
            cfg.smtp_to = val_to_string(v);
        }
        if let Some(v) = get("WebhookType") {
            cfg.webhook_type = val_to_string(v);
        }
        if let Some(v) = get("WebhookUrl") {
            cfg.webhook_url = val_to_string(v);
        }
        if let Some(v) = get("QuietFrom") {
            cfg.quiet_from = val_to_string(v);
        }
        if let Some(v) = get("QuietTo") {
            cfg.quiet_to = val_to_string(v);
        }
        cfg
    }

    fn to_value(&self) -> Value {
        json!({
            "Enabled": self.enabled,
            "SmtpServer": self.smtp_server,
            "SmtpPort": self.smtp_port,
            "SmtpSsl": self.smtp_ssl,
            "SmtpUser": self.smtp_user,
            "SmtpPassword": self.smtp_password,
            "SmtpFrom": self.smtp_from,
            "SmtpTo": self.smtp_to,
            "WebhookType": self.webhook_type,
            "WebhookUrl": self.webhook_url,
            "QuietFrom": self.quiet_from,
            "QuietTo": self.quiet_to,
        })
    }

    fn status_value(&self) -> Value {
        let has_password = !self.smtp_password.is_empty();
        let password = if has_password { "******" } else { "" };
        json!({
            "Enabled": self.enabled,
            "SmtpServer": self.smtp_server,
            "SmtpPort": self.smtp_port,
            "SmtpSsl": self.smtp_ssl,
            "SmtpUser": self.smtp_user,
            "SmtpPassword": password,
            "SmtpFrom": self.smtp_from,
            "SmtpTo": self.smtp_to,
            "WebhookType": self.webhook_type,
            "WebhookUrl": self.webhook_url,
            "QuietFrom": self.quiet_from,
            "QuietTo": self.quiet_to,
            "HasPassword": has_password,
        })
    }
}

fn write_log(ctx: &Ctx, message: &str, level: &str) {
    let now = LocalDateTime::now();
    let dir = ctx.logs_dir();
    let _ = ensure_dir(&dir);
    let path = dir.join(format!(
        "sys-{:04}{:02}{:02}.log",
        now.year, now.month, now.day
    ));
    let line = format!(
        "[{:02}:{:02}:{:02}] [{}] {}\r\n",
        now.hour, now.minute, now.second, level, message
    );
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = f.write_all(line.as_bytes());
    }
}

fn append_notify_log(ctx: &Ctx, line: &str) {
    let dir = notify_dir(ctx);
    if ensure_dir(&dir).is_err() {
        return;
    }
    let path = notify_log_path(ctx);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = f.write_all(line.as_bytes());
        let _ = f.write_all(b"\r\n");
    }
}

fn read_notify_log(ctx: &Ctx, max: i64) -> Vec<Value> {
    let mut rows = Vec::new();
    if max <= 0 {
        return rows;
    }
    let p = notify_log_path(ctx);
    let data = match std::fs::read(&p) {
        Ok(d) => d,
        Err(_) => return rows,
    };
    let text = String::from_utf8_lossy(&data);
    let text = text.trim_start_matches('\u{feff}');
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(max as usize);
    for line in &lines[start..] {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let j: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let channels = match j.get("channels") {
            Some(Value::Array(a)) => a
                .iter()
                .map(|v| match v {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                })
                .collect::<Vec<String>>()
                .join(","),
            Some(Value::String(s)) => s.clone(),
            Some(Value::Null) | None => String::new(),
            Some(other) => other.to_string(),
        };
        let sent = match j.get("sent") {
            Some(Value::Bool(b)) => *b,
            Some(Value::Number(n)) => n.as_i64().map(|x| x != 0).unwrap_or(false),
            Some(Value::String(s)) => {
                s.eq_ignore_ascii_case("true") || s == "1"
            }
            _ => false,
        };
        let sfield = |k: &str| -> String {
            match j.get(k) {
                Some(Value::String(s)) => s.clone(),
                Some(Value::Null) | None => String::new(),
                Some(other) => val_to_string(other),
            }
        };
        rows.push(json!({
            "Time": sfield("time"),
            "Level": sfield("level"),
            "Title": sfield("title"),
            "Text": sfield("text"),
            "Sent": sent,
            "Channels": channels,
            "Error": sfield("error"),
        }));
    }
    rows
}

// ---------------------------------------------------------------- 模式实现

fn notify_status(mode: &str, ctx: &Ctx) -> Value {
    let cfg = Config::load(ctx);
    let items = read_notify_log(ctx, 20);
    ok_envelope(mode, cfg.status_value(), items)
}

fn notify_log(mode: &str, args: &Value, ctx: &Ctx) -> Value {
    let max = arg_i64(args, "Max", 50);
    let rows = read_notify_log(ctx, max);
    let count = rows.len();
    ok_envelope(mode, json!({ "Count": count }), rows)
}

fn opt_string(args: &Value, key: &str) -> String {
    match args.get(key) {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => {
            if *b {
                "True".to_string()
            } else {
                "False".to_string()
            }
        }
        Some(v) => v.to_string(),
    }
}

fn notify_save(mode: &str, args: &Value, ctx: &Ctx) -> Value {
    let mut cfg = Config::load(ctx);

    let enabled = opt_string(args, "Enabled");
    if !enabled.is_empty() {
        cfg.enabled = enabled.eq_ignore_ascii_case("true") || enabled == "1";
    }
    let smtp_server = opt_string(args, "SmtpServer");
    if !smtp_server.is_empty() {
        cfg.smtp_server = smtp_server;
    }
    let smtp_port = opt_string(args, "SmtpPort");
    if !smtp_port.is_empty() {
        match smtp_port.trim().parse::<i64>() {
            Ok(n) => cfg.smtp_port = n,
            Err(_) => {
                return err_envelope(
                    mode,
                    &format!("无法把 SmtpPort 转为整数：{}", smtp_port),
                )
            }
        }
    }
    let smtp_ssl = opt_string(args, "SmtpSsl");
    if !smtp_ssl.is_empty() {
        cfg.smtp_ssl = smtp_ssl.eq_ignore_ascii_case("true") || smtp_ssl == "1";
    }
    let smtp_user = opt_string(args, "SmtpUser");
    if !smtp_user.is_empty() {
        cfg.smtp_user = smtp_user;
    }
    let smtp_from = opt_string(args, "SmtpFrom");
    if !smtp_from.is_empty() {
        cfg.smtp_from = smtp_from;
    }
    let smtp_to = opt_string(args, "SmtpTo");
    if !smtp_to.is_empty() {
        cfg.smtp_to = smtp_to;
    }
    let webhook_type = opt_string(args, "WebhookType");
    if !webhook_type.is_empty() {
        cfg.webhook_type = webhook_type;
    }
    let webhook_url = opt_string(args, "WebhookUrl");
    if !webhook_url.is_empty() {
        cfg.webhook_url = webhook_url;
    }
    let quiet_from = opt_string(args, "QuietFrom");
    if !quiet_from.is_empty() {
        cfg.quiet_from = quiet_from;
    }
    let quiet_to = opt_string(args, "QuietTo");
    if !quiet_to.is_empty() {
        cfg.quiet_to = quiet_to;
    }

    let clear_password = arg_bool(args, "ClearPassword", false);
    let smtp_password = opt_string(args, "SmtpPassword");
    if clear_password {
        cfg.smtp_password.clear();
    } else if !smtp_password.is_empty() {
        cfg.smtp_password = protect_secret(&smtp_password);
    }

    let dry_run = arg_bool(args, "DryRun", false);
    if dry_run {
        write_log(
            ctx,
            &format!(
                "[预览] 通知配置：启用={} SMTP={}:{} 收件人={} Webhook={}",
                cfg.enabled, cfg.smtp_server, cfg.smtp_port, cfg.smtp_to, cfg.webhook_type
            ),
            "DRY",
        );
        return ok_envelope(mode, json!({ "Enabled": cfg.enabled }), Vec::new());
    }

    let dir = notify_dir(ctx);
    if let Err(e) = ensure_dir(&dir) {
        return err_envelope(mode, &format!("保存通知配置失败：{}", e));
    }
    let text = match serde_json::to_string_pretty(&cfg.to_value()) {
        Ok(t) => t,
        Err(e) => return err_envelope(mode, &format!("保存通知配置失败：{}", e)),
    };
    let path = notify_config_path(ctx);
    let tmp = PathBuf::from(format!("{}.tmp", path.to_string_lossy()));
    if let Err(e) = write_text_utf8_no_bom(&tmp, &text) {
        return err_envelope(mode, &format!("保存通知配置失败：{}", e));
    }
    if std::fs::rename(&tmp, &path).is_err() {
        let _ = std::fs::remove_file(&path);
        if let Err(e) = std::fs::rename(&tmp, &path) {
            let _ = std::fs::remove_file(&tmp);
            return err_envelope(mode, &format!("保存通知配置失败：{}", e));
        }
    }
    write_log(
        ctx,
        &format!("通知配置已保存（启用={}）", cfg.enabled),
        "OK",
    );
    ok_envelope(mode, json!({ "Enabled": cfg.enabled }), Vec::new())
}

fn notify_test(mode: &str, ctx: &Ctx) -> Value {
    let host = computer_name();
    let title = format!("测试通知（{}）", host);
    let r = send_notify(
        ctx,
        &title,
        "如果你看到这条消息，说明通知渠道配置正确。",
        "Info",
        "",
        true,
        false,
    );
    ok_envelope(mode, r, Vec::new())
}

fn notify_send(mode: &str, args: &Value, ctx: &Ctx) -> Value {
    let title = match args.get("Title") {
        None | Some(Value::Null) => "SCM 通知".to_string(),
        Some(_) => opt_string(args, "Title"),
    };
    if title.is_empty() {
        return err_envelope(mode, "Title 不能为空");
    }
    let text = opt_string(args, "Text");
    let level_arg = match args.get("Level") {
        None | Some(Value::Null) => "Info".to_string(),
        Some(_) => opt_string(args, "Level").trim().to_string(),
    };
    let level = match level_arg.to_ascii_lowercase().as_str() {
        "info" => "Info",
        "warn" => "Warn",
        "error" => "Error",
        _ => {
            return err_envelope(
                mode,
                &format!("Level 必须是 Info / Warn / Error：{}", level_arg),
            )
        }
    };
    let r = send_notify(ctx, &title, &text, level, "", false, false);
    ok_envelope(mode, r, Vec::new())
}

fn computer_name() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_default()
}

fn format_ymd_hms(t: &LocalDateTime) -> String {
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        t.year, t.month, t.day, t.hour, t.minute, t.second
    )
}

fn parse_timespan_seconds(s: &str) -> Option<i64> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let (days, time_part) = match s.find('.') {
        Some(idx) if idx > 0 && s[..idx].chars().all(|c| c.is_ascii_digit()) => {
            let d = s[..idx].parse::<i64>().ok()?;
            (d, &s[idx + 1..])
        }
        Some(idx) if idx == 0 => (0, &s[1..]),
        _ => (0, s),
    };
    let parts: Vec<&str> = time_part.split(':').collect();
    if parts.len() < 2 || parts.len() > 3 {
        return None;
    }
    let h = parts[0].trim().parse::<i64>().ok()?;
    let m = parts[1].trim().parse::<i64>().ok()?;
    let sec = if parts.len() == 3 {
        let p = parts[2].trim();
        let base = p.split('.').next().unwrap_or(p);
        base.parse::<i64>().ok()?
    } else {
        0
    };
    Some(days * 86400 + h * 3600 + m * 60 + sec)
}

fn in_quiet_hour(cfg: &Config) -> bool {
    if cfg.quiet_from.is_empty() || cfg.quiet_to.is_empty() {
        return false;
    }
    let from = match parse_timespan_seconds(&cfg.quiet_from) {
        Some(v) => v,
        None => return false,
    };
    let to = match parse_timespan_seconds(&cfg.quiet_to) {
        Some(v) => v,
        None => return false,
    };
    let now = LocalDateTime::now();
    let cur = now.hour as i64 * 3600 + now.minute as i64 * 60 + now.second as i64;
    if from <= to {
        cur >= from && cur < to
    } else {
        cur >= from || cur < to
    }
}

fn send_notify(
    ctx: &Ctx,
    title: &str,
    text: &str,
    level: &str,
    attachment: &str,
    ignore_quiet: bool,
    dry_run: bool,
) -> Value {
    let cfg = Config::load(ctx);
    let mut channels: Vec<String> = Vec::new();
    let mut error = String::new();

    if !cfg.enabled {
        return json!({ "Sent": false, "Channels": [], "Error": "通知未启用" });
    }
    if !ignore_quiet && in_quiet_hour(&cfg) {
        return json!({ "Sent": false, "Channels": [], "Error": "处于静默时段" });
    }
    if dry_run {
        write_log(ctx, &format!("[预览] 通知：{}（{}）", title, level), "DRY");
        return json!({ "Sent": false, "Channels": [], "Error": "预览" });
    }

    let hostname = computer_name();
    let now_text = format_ymd_hms(&LocalDateTime::now());
    let mut body = format!("[SCM] {}", title);
    if !text.is_empty() {
        body.push_str("\r\n");
        body.push_str(text);
    }
    if !attachment.is_empty() {
        body.push_str("\r\n附件：");
        body.push_str(attachment);
    }
    body.push_str(&format!("\r\n主机：{}  时间：{}", hostname, now_text));

    // ---- SMTP
    if !cfg.smtp_server.is_empty() && !cfg.smtp_to.is_empty() {
        match send_smtp(&cfg, title, &body, attachment) {
            Ok(()) => {
                channels.push("smtp".to_string());
                write_log(ctx, &format!("通知已发邮件：{}", title), "OK");
            }
            Err(e) => {
                write_log(ctx, &format!("邮件通知失败：{}", e), "WARN");
                error = format!("邮件：{}", e);
            }
        }
    }

    // ---- Webhook
    if !cfg.webhook_url.is_empty() {
        let payload = webhook_payload(&cfg.webhook_type, title, text, &body, level, &hostname);
        match http_post_json(&cfg.webhook_url, payload.as_bytes()) {
            Ok(status) => {
                channels.push(format!("webhook({})", cfg.webhook_type));
                write_log(
                    ctx,
                    &format!("通知已发 Webhook（HTTP {}）：{}", status, title),
                    "OK",
                );
            }
            Err(e) => {
                write_log(ctx, &format!("Webhook 通知失败：{}", e), "WARN");
                if error.is_empty() {
                    error = format!("Webhook：{}", e);
                }
            }
        }
    }

    let sent = !channels.is_empty();
    if channels.is_empty() && error.is_empty() {
        error = "没有可用的通知渠道（SMTP 或 Webhook 都没配全）".to_string();
    }

    let log_obj = json!({
        "time": now_roundtrip(),
        "level": level,
        "title": title,
        "text": text,
        "sent": sent,
        "channels": channels,
        "error": error,
    });
    if let Ok(line) = serde_json::to_string(&log_obj) {
        append_notify_log(ctx, &line);
    }

    json!({
        "Sent": sent,
        "Channels": channels,
        "Error": error,
    })
}

fn webhook_payload(
    webhook_type: &str,
    title: &str,
    text: &str,
    body: &str,
    level: &str,
    hostname: &str,
) -> String {
    let value = match webhook_type.to_ascii_lowercase().as_str() {
        "dingtalk" | "wecom" => json!({
            "msgtype": "text",
            "text": { "content": body },
        }),
        "feishu" => json!({
            "msg_type": "text",
            "content": { "text": body },
        }),
        _ => json!({
            "title": title,
            "text": text,
            "level": level,
            "host": hostname,
            "time": now_roundtrip(),
        }),
    };
    serde_json::to_string(&value).unwrap_or_else(|_| "{}".to_string())
}

// ---------------------------------------------------------------- DPAPI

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

fn protect_secret(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let mut input_bytes = text.as_bytes().to_vec();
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

// ---------------------------------------------------------------- HTTP (WinHTTP)

#[allow(non_snake_case)]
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

fn http_post_json(url: &str, body: &[u8]) -> Result<u32, String> {
    let parsed = parse_url(url)?;
    let agent = to_wide("SCM-Notify/1.0");
    let session_raw = unsafe {
        winhttp_ffi::WinHttpOpen(agent.as_ptr(), 0, std::ptr::null(), std::ptr::null(), 0)
    };
    if session_raw.is_null() {
        return Err(format!(
            "无法初始化 HTTP 会话：{}",
            scm_sys::last_error_message()
        ));
    }
    let session = WinHttpHandle(session_raw);
    unsafe {
        winhttp_ffi::WinHttpSetTimeouts(session.0, 20000, 20000, 20000, 20000);
    }
    let host_w = to_wide(&parsed.host);
    let conn_raw = unsafe { winhttp_ffi::WinHttpConnect(session.0, host_w.as_ptr(), parsed.port, 0) };
    if conn_raw.is_null() {
        return Err(format!(
            "无法连接主机 {}：{}",
            parsed.host,
            scm_sys::last_error_message()
        ));
    }
    let conn = WinHttpHandle(conn_raw);
    let verb_w = to_wide("POST");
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
        return Err(format!(
            "无法创建 HTTP 请求：{}",
            scm_sys::last_error_message()
        ));
    }
    let req = WinHttpHandle(req_raw);
    let headers = to_wide("Content-Type: application/json; charset=utf-8\r\n");
    // headers 长度不含结尾 NUL；传 (u32)-1 让 WinHTTP 自己计算
    let body_ptr = if body.is_empty() {
        std::ptr::null()
    } else {
        body.as_ptr() as *const c_void
    };
    let ok = unsafe {
        winhttp_ffi::WinHttpSendRequest(
            req.0,
            headers.as_ptr(),
            u32::MAX,
            body_ptr,
            body.len() as u32,
            body.len() as u32,
            0,
        )
    };
    if ok == 0 {
        return Err(format!(
            "发送 HTTP 请求失败：{}",
            scm_sys::last_error_message()
        ));
    }
    let ok = unsafe { winhttp_ffi::WinHttpReceiveResponse(req.0, std::ptr::null_mut()) };
    if ok == 0 {
        return Err(format!(
            "接收 HTTP 响应失败：{}",
            scm_sys::last_error_message()
        ));
    }
    let mut status: u32 = 0;
    let mut status_len: u32 = std::mem::size_of::<u32>() as u32;
    let ok = unsafe {
        winhttp_ffi::WinHttpQueryHeaders(
            req.0,
            0x2000_0000 | 19, // WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER
            std::ptr::null(),
            &mut status as *mut u32 as *mut c_void,
            &mut status_len,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(format!(
            "读取 HTTP 状态码失败：{}",
            scm_sys::last_error_message()
        ));
    }
    // 读完响应体，保证连接正常释放
    let mut tmp = [0u8; 4096];
    loop {
        let mut read = 0u32;
        let ok = unsafe {
            winhttp_ffi::WinHttpReadData(
                req.0,
                tmp.as_mut_ptr() as *mut c_void,
                tmp.len() as u32,
                &mut read,
            )
        };
        if ok == 0 || read == 0 {
            break;
        }
    }
    if (200..300).contains(&status) {
        Ok(status)
    } else {
        Err(format!("远程服务器返回错误: ({})", status))
    }
}

// ---------------------------------------------------------------- SMTP + SChannel

#[repr(C)]
#[derive(Clone, Copy)]
struct SecHandle {
    dw_lower: usize,
    dw_upper: usize,
}

impl SecHandle {
    fn zeroed() -> Self {
        Self {
            dw_lower: 0,
            dw_upper: 0,
        }
    }
    fn is_null(&self) -> bool {
        self.dw_lower == 0 && self.dw_upper == 0
    }
}

#[repr(C)]
struct SecBuffer {
    cb_buffer: u32,
    buffer_type: u32,
    pv_buffer: *mut c_void,
}

#[repr(C)]
struct SecBufferDesc {
    ul_version: u32,
    c_buffers: u32,
    p_buffers: *mut SecBuffer,
}

#[repr(C)]
struct StreamSizes {
    cb_header: u32,
    cb_trailer: u32,
    cb_maximum_message: u32,
    c_buffers: u32,
    cb_block_size: u32,
}

#[allow(non_snake_case)]
mod sspi_ffi {
    use super::{SecBufferDesc, SecHandle};
    use std::ffi::c_void;

    #[link(name = "secur32")]
    extern "system" {
        pub fn AcquireCredentialsHandleW(
            pszPrincipal: *const u16,
            pszPackage: *const u16,
            fCredentialUse: u32,
            pvLogonID: *const c_void,
            pAuthData: *const c_void,
            pGetKeyFn: *const c_void,
            pvGetKeyArgument: *const c_void,
            phCredential: *mut SecHandle,
            ptsExpiry: *mut i64,
        ) -> i32;
        pub fn FreeCredentialsHandle(phCredential: *const SecHandle) -> i32;
        pub fn InitializeSecurityContextW(
            phCredential: *const SecHandle,
            phContext: *const SecHandle,
            pszTargetName: *const u16,
            fContextReq: u32,
            Reserved1: u32,
            TargetDataRep: u32,
            pInput: *const SecBufferDesc,
            Reserved2: u32,
            phNewContext: *mut SecHandle,
            pOutput: *mut SecBufferDesc,
            pfContextAttr: *mut u32,
            ptsExpiry: *mut i64,
        ) -> i32;
        pub fn DeleteSecurityContext(phContext: *const SecHandle) -> i32;
        pub fn EncryptMessage(
            phContext: *const SecHandle,
            fQOP: u32,
            pMessage: *const SecBufferDesc,
            MessageSeqNo: u32,
        ) -> i32;
        pub fn DecryptMessage(
            phContext: *const SecHandle,
            pMessage: *const SecBufferDesc,
            MessageSeqNo: u32,
            pfQOP: *mut u32,
        ) -> i32;
        pub fn QueryContextAttributesW(
            phContext: *const SecHandle,
            ulAttribute: u32,
            pBuffer: *mut c_void,
        ) -> i32;
        pub fn FreeContextBuffer(pvContextBuffer: *mut c_void) -> i32;
    }
}

const SEC_E_OK: i32 = 0;
const SEC_I_CONTINUE_NEEDED: i32 = 0x0009_0312;
const SEC_I_INCOMPLETE_CREDENTIALS: i32 = 0x0009_0320;
const SEC_E_INCOMPLETE_MESSAGE: i32 = 0x8009_0318u32 as i32;
const SEC_I_CONTEXT_EXPIRED: i32 = 0x0009_0317;
const SEC_E_DECRYPT_FAILURE: i32 = 0x8009_0330u32 as i32;
const SECBUFFER_EMPTY: u32 = 0;
const SECBUFFER_DATA: u32 = 1;
const SECBUFFER_TOKEN: u32 = 2;
const SECBUFFER_EXTRA: u32 = 5;
const SECBUFFER_STREAM_TRAILER: u32 = 6;
const SECBUFFER_STREAM_HEADER: u32 = 7;
const SECPKG_CRED_OUTBOUND: u32 = 2;
const ISC_REQ_FLAGS: u32 = 0x0000_0008 // SEQUENCE_DETECT
    | 0x0000_0004 // REPLAY_DETECT
    | 0x0000_0010 // CONFIDENTIALITY
    | 0x0000_0100 // ALLOCATE_MEMORY
    | 0x0000_4000 // EXTENDED_ERROR
    | 0x0000_8000; // STREAM
const SECPKG_ATTR_STREAM_SIZES: u32 = 4;

fn tls_error_label(hr: i32) -> String {
    let code = hr as u32;
    let desc = match code {
        0x8009_0325 => "证书链不受信任",
        0x8009_0322 => "服务器名称与证书不匹配",
        0x8009_0324 => "证书已过期或尚未生效",
        0x8009_0301 => "证书无效",
        0x8009_0304 => "不支持的协议",
        0x8009_0305 => "缓冲区不足",
        0x8009_0318 => "消息不完整",
        0x8009_0308 => "令牌无效",
        0x8009_0300 => "安全包错误",
        _ => "TLS 错误",
    };
    format!("{}（0x{:08X}）", desc, code)
}

struct CredGuard {
    handle: SecHandle,
    valid: bool,
}

impl Drop for CredGuard {
    fn drop(&mut self) {
        if self.valid {
            unsafe {
                sspi_ffi::FreeCredentialsHandle(&self.handle);
            }
        }
    }
}

struct CtxGuard {
    handle: SecHandle,
    valid: bool,
}

impl Drop for CtxGuard {
    fn drop(&mut self) {
        if self.valid {
            unsafe {
                sspi_ffi::DeleteSecurityContext(&self.handle);
            }
        }
    }
}

struct TlsStream {
    tcp: TcpStream,
    _cred: CredGuard,
    ctx: CtxGuard,
    sizes: StreamSizes,
    raw: Vec<u8>,
}

fn read_tcp_some(tcp: &mut TcpStream, buf: &mut Vec<u8>) -> Result<usize, String> {
    let mut tmp = [0u8; 8192];
    match tcp.read(&mut tmp) {
        Ok(n) => {
            buf.extend_from_slice(&tmp[..n]);
            Ok(n)
        }
        Err(e) => Err(format!("TLS 读取失败：{}", e)),
    }
}

fn tls_handshake(mut tcp: TcpStream, host: &str) -> Result<TlsStream, String> {
    let pkg = to_wide("Microsoft Unified Security Protocol Provider");
    let mut cred_handle = SecHandle::zeroed();
    let mut expiry: i64 = 0;
    let hr = unsafe {
        sspi_ffi::AcquireCredentialsHandleW(
            std::ptr::null(),
            pkg.as_ptr(),
            SECPKG_CRED_OUTBOUND,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            &mut cred_handle,
            &mut expiry,
        )
    };
    if hr != SEC_E_OK {
        return Err(format!("无法初始化 TLS：{}", tls_error_label(hr)));
    }
    let cred = CredGuard {
        handle: cred_handle,
        valid: true,
    };

    let target = to_wide(host);
    let mut ctx = CtxGuard {
        handle: SecHandle::zeroed(),
        valid: false,
    };
    let mut pending: Vec<u8> = Vec::new();
    let mut first = true;
    let mut handshake_ok = false;

    for _ in 0..64 {
        if !first {
            // Schannel 每次需要一条完整的 TLS 记录；TCP 读取可能只拿到半条记录
            if pending.is_empty() {
                let n = read_tcp_some(&mut tcp, &mut pending)?;
                if n == 0 {
                    return Err("TLS 握手失败：连接已关闭".to_string());
                }
            }
            loop {
                if pending.len() >= 5 {
                    let rec_len = ((pending[3] as usize) << 8) | pending[4] as usize;
                    if rec_len > 18432 {
                        return Err("TLS 握手失败：记录长度异常".to_string());
                    }
                    if pending.len() >= 5 + rec_len {
                        break;
                    }
                }
                let n = read_tcp_some(&mut tcp, &mut pending)?;
                if n == 0 {
                    return Err("TLS 握手失败：连接已关闭".to_string());
                }
            }
        }
        first = false;

        let mut in_bufs: [SecBuffer; 2] = [
            SecBuffer {
                cb_buffer: pending.len() as u32,
                buffer_type: SECBUFFER_TOKEN,
                pv_buffer: if pending.is_empty() {
                    std::ptr::null_mut()
                } else {
                    pending.as_mut_ptr() as *mut c_void
                },
            },
            SecBuffer {
                cb_buffer: 0,
                buffer_type: SECBUFFER_EMPTY,
                pv_buffer: std::ptr::null_mut(),
            },
        ];
        let in_desc = SecBufferDesc {
            ul_version: 0,
            c_buffers: 2,
            p_buffers: in_bufs.as_mut_ptr(),
        };
        let input_ptr: *const SecBufferDesc = if pending.is_empty() {
            std::ptr::null()
        } else {
            &in_desc as *const SecBufferDesc
        };

        let mut out_buf = SecBuffer {
            cb_buffer: 0,
            buffer_type: SECBUFFER_TOKEN,
            pv_buffer: std::ptr::null_mut(),
        };
        let mut out_desc = SecBufferDesc {
            ul_version: 0,
            c_buffers: 1,
            p_buffers: &mut out_buf as *mut SecBuffer,
        };
        let mut attrs: u32 = 0;
        let mut new_ctx_handle = SecHandle::zeroed();
        // Schannel：首次调用用 phNewContext 接收新句柄；之后 phContext 传已有句柄且 phNewContext 必须为 NULL
        let hr = unsafe {
            sspi_ffi::InitializeSecurityContextW(
                &cred.handle,
                if ctx.valid {
                    &ctx.handle
                } else {
                    std::ptr::null()
                },
                target.as_ptr(),
                ISC_REQ_FLAGS,
                0,
                0,
                input_ptr,
                0,
                if ctx.valid {
                    std::ptr::null_mut()
                } else {
                    &mut new_ctx_handle
                },
                &mut out_desc,
                &mut attrs,
                &mut expiry,
            )
        };

        // 发送输出令牌
        if !out_buf.pv_buffer.is_null() && out_buf.cb_buffer > 0 {
            let out_slice = unsafe {
                std::slice::from_raw_parts(out_buf.pv_buffer as *const u8, out_buf.cb_buffer as usize)
            };
            if let Err(e) = tcp.write_all(out_slice) {
                unsafe {
                    sspi_ffi::FreeContextBuffer(out_buf.pv_buffer);
                }
                return Err(format!("TLS 握手发送失败：{}", e));
            }
        }
        if !out_buf.pv_buffer.is_null() {
            unsafe {
                sspi_ffi::FreeContextBuffer(out_buf.pv_buffer);
            }
        }

        // 计算输入缓冲区中未消费的剩余数据
        let mut remaining: Vec<u8> = Vec::new();
        if !pending.is_empty() {
            let base = pending.as_ptr() as usize;
            for b in in_bufs.iter() {
                if b.buffer_type == SECBUFFER_EXTRA && b.cb_buffer > 0 {
                    let ptr = b.pv_buffer as usize;
                    let len = b.cb_buffer as usize;
                    if ptr > base && ptr + len <= base + pending.len() {
                        remaining = pending[ptr - base..ptr - base + len].to_vec();
                    } else {
                        let start = pending.len().saturating_sub(len);
                        remaining = pending[start..].to_vec();
                    }
                    break;
                }
            }
        }

        if hr == SEC_E_INCOMPLETE_MESSAGE {
            // 保持 pending；下一轮会补齐完整 TLS 记录后重试
            if remaining.len() < pending.len() {
                pending = remaining;
            }
            continue;
        }

        if hr == SEC_I_CONTINUE_NEEDED || hr == SEC_I_INCOMPLETE_CREDENTIALS {
            if !ctx.valid && !new_ctx_handle.is_null() {
                ctx.handle = new_ctx_handle;
                ctx.valid = true;
            }
            pending = remaining;
            continue;
        }

        if hr == SEC_E_OK {
            if !ctx.valid && !new_ctx_handle.is_null() {
                ctx.handle = new_ctx_handle;
                ctx.valid = true;
            }
            pending = remaining;
            handshake_ok = true;
            break;
        }

        return Err(format!("TLS 握手失败：{}", tls_error_label(hr)));
    }

    if !handshake_ok {
        return Err("TLS 握手失败：步骤过多".to_string());
    }

    let mut sizes: StreamSizes = unsafe { std::mem::zeroed() };
    let hr = unsafe {
        sspi_ffi::QueryContextAttributesW(
            &ctx.handle,
            SECPKG_ATTR_STREAM_SIZES,
            &mut sizes as *mut StreamSizes as *mut c_void,
        )
    };
    if hr != SEC_E_OK {
        return Err(format!("无法读取 TLS 会话参数：{}", tls_error_label(hr)));
    }

    Ok(TlsStream {
        tcp,
        _cred: cred,
        ctx,
        sizes,
        raw: pending,
    })
}

impl TlsStream {
    fn encrypt_write(&mut self, data: &[u8]) -> Result<(), String> {
        let max_msg = (self.sizes.cb_maximum_message as usize).max(1);
        for chunk in data.chunks(max_msg) {
            let mut header = vec![0u8; self.sizes.cb_header.max(1) as usize];
            let mut payload = chunk.to_vec();
            let mut trailer = vec![0u8; self.sizes.cb_trailer.max(1) as usize];
            let mut bufs = [
                SecBuffer {
                    cb_buffer: header.len() as u32,
                    buffer_type: SECBUFFER_STREAM_HEADER,
                    pv_buffer: header.as_mut_ptr() as *mut c_void,
                },
                SecBuffer {
                    cb_buffer: payload.len() as u32,
                    buffer_type: SECBUFFER_DATA,
                    pv_buffer: payload.as_mut_ptr() as *mut c_void,
                },
                SecBuffer {
                    cb_buffer: trailer.len() as u32,
                    buffer_type: SECBUFFER_STREAM_TRAILER,
                    pv_buffer: trailer.as_mut_ptr() as *mut c_void,
                },
                SecBuffer {
                    cb_buffer: 0,
                    buffer_type: SECBUFFER_EMPTY,
                    pv_buffer: std::ptr::null_mut(),
                },
            ];
            let desc = SecBufferDesc {
                ul_version: 0,
                c_buffers: 4,
                p_buffers: bufs.as_mut_ptr(),
            };
            let hr = unsafe { sspi_ffi::EncryptMessage(&self.ctx.handle, 0, &desc, 0) };
            if hr != SEC_E_OK {
                return Err(format!("TLS 加密失败：{}", tls_error_label(hr)));
            }
            let hlen = bufs[0].cb_buffer as usize;
            let dlen = bufs[1].cb_buffer as usize;
            let tlen = bufs[2].cb_buffer as usize;
            if let Err(e) = self
                .tcp
                .write_all(&header[..hlen.min(header.len())])
                .and_then(|_| self.tcp.write_all(&payload[..dlen.min(payload.len())]))
                .and_then(|_| self.tcp.write_all(&trailer[..tlen.min(trailer.len())]))
            {
                return Err(format!("TLS 写入失败：{}", e));
            }
        }
        let _ = self.tcp.flush();
        Ok(())
    }

    fn decrypt_raw(&mut self) -> Result<Vec<u8>, String> {
        if self.raw.is_empty() {
            return Ok(Vec::new());
        }
        let mut bufs = [
            SecBuffer {
                cb_buffer: self.raw.len() as u32,
                buffer_type: SECBUFFER_DATA,
                pv_buffer: self.raw.as_mut_ptr() as *mut c_void,
            },
            SecBuffer {
                cb_buffer: 0,
                buffer_type: SECBUFFER_EMPTY,
                pv_buffer: std::ptr::null_mut(),
            },
            SecBuffer {
                cb_buffer: 0,
                buffer_type: SECBUFFER_EMPTY,
                pv_buffer: std::ptr::null_mut(),
            },
            SecBuffer {
                cb_buffer: 0,
                buffer_type: SECBUFFER_EMPTY,
                pv_buffer: std::ptr::null_mut(),
            },
        ];
        let desc = SecBufferDesc {
            ul_version: 0,
            c_buffers: 4,
            p_buffers: bufs.as_mut_ptr(),
        };
        let mut qop: u32 = 0;
        let hr = unsafe { sspi_ffi::DecryptMessage(&self.ctx.handle, &desc, 0, &mut qop) };
        if hr == SEC_E_INCOMPLETE_MESSAGE {
            return Ok(Vec::new());
        }
        if hr == SEC_I_CONTEXT_EXPIRED {
            self.raw.clear();
            return Ok(Vec::new());
        }
        if hr != SEC_E_OK {
            if hr == SEC_E_DECRYPT_FAILURE {
                return Err("TLS 解密失败：数据损坏或会话密钥不匹配".to_string());
            }
            return Err(format!("TLS 解密失败：{}", tls_error_label(hr)));
        }
        let base = self.raw.as_ptr() as usize;
        let mut out = Vec::new();
        let mut extra: Option<(usize, usize)> = None;
        for b in bufs.iter() {
            if b.buffer_type == SECBUFFER_DATA && b.cb_buffer > 0 && !b.pv_buffer.is_null() {
                let s = unsafe {
                    std::slice::from_raw_parts(b.pv_buffer as *const u8, b.cb_buffer as usize)
                };
                out.extend_from_slice(s);
            } else if b.buffer_type == SECBUFFER_EXTRA && b.cb_buffer > 0 {
                let off = (b.pv_buffer as usize).saturating_sub(base);
                extra = Some((off, b.cb_buffer as usize));
            }
        }
        if let Some((off, len)) = extra {
            if off > 0 && off + len <= self.raw.len() {
                self.raw = self.raw[off..off + len].to_vec();
            } else {
                let start = self.raw.len().saturating_sub(len);
                self.raw = self.raw[start..].to_vec();
            }
        } else {
            self.raw.clear();
        }
        Ok(out)
    }

    /// 读取并解密一些明文；连接正常关闭时返回空
    fn read_plain(&mut self) -> Result<Vec<u8>, String> {
        loop {
            if !self.raw.is_empty() {
                let out = self.decrypt_raw()?;
                if !out.is_empty() {
                    return Ok(out);
                }
            }
            let n = read_tcp_some(&mut self.tcp, &mut self.raw)?;
            if n == 0 {
                if self.raw.is_empty() {
                    return Ok(Vec::new());
                }
                let out = self.decrypt_raw()?;
                if !out.is_empty() {
                    return Ok(out);
                }
                return Ok(Vec::new());
            }
        }
    }
}

// ---------------------------------------------------------------- SMTP 协议

struct SmtpConn {
    tcp: Option<TcpStream>,
    tls: Option<TlsStream>,
    plain: Vec<u8>,
    pos: usize,
}

impl SmtpConn {
    fn new(tcp: TcpStream) -> Self {
        Self {
            tcp: Some(tcp),
            tls: None,
            plain: Vec::new(),
            pos: 0,
        }
    }

    fn upgrade_tls(&mut self, host: &str) -> Result<(), String> {
        let tcp = match self.tcp.take() {
            Some(t) => t,
            None => return Err("SMTP 连接状态异常".to_string()),
        };
        let tls = tls_handshake(tcp, host)?;
        self.tls = Some(tls);
        Ok(())
    }

    fn write_all(&mut self, data: &[u8]) -> Result<(), String> {
        if let Some(tls) = self.tls.as_mut() {
            tls.encrypt_write(data)
        } else if let Some(tcp) = self.tcp.as_mut() {
            tcp.write_all(data)
                .and_then(|_| tcp.flush())
                .map_err(|e| format!("写入 SMTP 失败：{}", e))
        } else {
            Err("SMTP 连接已关闭".to_string())
        }
    }

    fn send_line(&mut self, line: &str) -> Result<(), String> {
        let mut data = Vec::with_capacity(line.len() + 2);
        data.extend_from_slice(line.as_bytes());
        data.extend_from_slice(b"\r\n");
        self.write_all(&data)
    }

    fn fill(&mut self) -> Result<bool, String> {
        if self.pos > 0 && self.pos >= self.plain.len() {
            self.plain.clear();
            self.pos = 0;
        } else if self.pos > 0 && self.pos > 4096 {
            self.plain.drain(..self.pos);
            self.pos = 0;
        }
        let chunk = if let Some(tls) = self.tls.as_mut() {
            tls.read_plain()?
        } else if let Some(tcp) = self.tcp.as_mut() {
            let mut tmp = [0u8; 4096];
            match tcp.read(&mut tmp) {
                Ok(n) => tmp[..n].to_vec(),
                Err(e) => return Err(format!("读取 SMTP 失败：{}", e)),
            }
        } else {
            Vec::new()
        };
        if chunk.is_empty() {
            return Ok(false);
        }
        self.plain.extend_from_slice(&chunk);
        Ok(true)
    }

    fn read_line(&mut self) -> Result<String, String> {
        loop {
            if self.pos < self.plain.len() {
                let rest = &self.plain[self.pos..];
                if let Some(idx) = rest.iter().position(|&b| b == b'\n') {
                    let end = self.pos + idx;
                    let mut line_bytes = self.plain[self.pos..end].to_vec();
                    if line_bytes.last() == Some(&b'\r') {
                        line_bytes.pop();
                    }
                    self.pos = end + 1;
                    return Ok(String::from_utf8_lossy(&line_bytes).into_owned());
                }
            }
            if !self.fill()? {
                if self.pos < self.plain.len() {
                    let line = String::from_utf8_lossy(&self.plain[self.pos..])
                        .trim_end_matches('\r')
                        .to_string();
                    self.pos = self.plain.len();
                    return Ok(line);
                }
                return Err("SMTP 服务器提前关闭连接".to_string());
            }
        }
    }

    fn read_response(&mut self) -> Result<(u32, Vec<String>), String> {
        let first = self.read_line()?;
        let mut lines = vec![first.clone()];
        let code = first
            .get(0..3)
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        let mut more = first.as_bytes().get(3) == Some(&b'-');
        while more {
            let line = self.read_line()?;
            more = line.as_bytes().get(3) == Some(&b'-');
            lines.push(line);
        }
        Ok((code, lines))
    }

    fn expect(&mut self, command: &str, ok_codes: &[u32]) -> Result<(u32, Vec<String>), String> {
        if !command.is_empty() {
            self.send_line(command)?;
        }
        let (code, lines) = self.read_response()?;
        if ok_codes.contains(&code) {
            Ok((code, lines))
        } else {
            let text = lines
                .iter()
                .map(|l| l.trim())
                .collect::<Vec<&str>>()
                .join(" | ");
            Err(format!("SMTP 服务器返回 {}：{}", code, text))
        }
    }
}

fn extract_address(input: &str) -> Result<String, String> {
    let s = input.trim();
    if s.is_empty() {
        return Err("地址为空".to_string());
    }
    let inner = if let (Some(a), Some(b)) = (s.find('<'), s.rfind('>')) {
        if b > a + 1 {
            &s[a + 1..b]
        } else {
            s
        }
    } else {
        s
    };
    let inner = inner.trim();
    if inner.is_empty() || !inner.contains('@') || inner.chars().any(|c| c.is_whitespace()) {
        return Err(format!("邮件地址格式不正确：{}", input));
    }
    Ok(inner.to_string())
}

fn base64_lines(data: &[u8]) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(data);
    let mut out = String::new();
    let bytes = encoded.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let end = (i + 76).min(bytes.len());
        out.push_str(&String::from_utf8_lossy(&bytes[i..end]));
        out.push_str("\r\n");
        i = end;
    }
    out
}

fn rfc2047(s: &str) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(s.as_bytes());
    format!("=?utf-8?B?{}?=", encoded)
}

fn header_safe(s: &str) -> String {
    s.chars().filter(|c| *c != '\r' && *c != '\n').collect()
}

fn rfc2822_date(t: &LocalDateTime) -> String {
    let (y, m, d) = (t.year as i32, t.month as u32, t.day as u32);
    let weekday = {
        // Sakamoto 算法
        let t_arr = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
        let yy = if m < 3 { y - 1 } else { y };
        let w = (yy + yy / 4 - yy / 100 + yy / 400 + t_arr[(m - 1) as usize] + d as i32) % 7;
        ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"][w as usize]
    };
    let month = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ][(m - 1) as usize];
    let offset_min = local_utc_offset_minutes();
    let sign = if offset_min >= 0 { '+' } else { '-' };
    let abs = offset_min.abs();
    format!(
        "{}, {:02} {} {:04} {:02}:{:02}:{:02} {}{:02}{:02}",
        weekday,
        t.day,
        month,
        t.year,
        t.hour,
        t.minute,
        t.second,
        sign,
        abs / 60,
        abs % 60
    )
}

fn local_utc_offset_minutes() -> i32 {
    use windows_sys::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
    unsafe {
        let mut tz: TIME_ZONE_INFORMATION = std::mem::zeroed();
        let ret = GetTimeZoneInformation(&mut tz);
        let mut bias = tz.Bias;
        if ret == 2 {
            bias += tz.DaylightBias;
        } else if ret == 1 {
            bias += tz.StandardBias;
        }
        -bias
    }
}

fn build_mime_message(
    from_header: &str,
    recipients: &[String],
    subject: &str,
    body: &str,
    attachment: &str,
    attachment_data: Option<&[u8]>,
) -> Vec<u8> {
    let now = LocalDateTime::now();
    let mut msg = String::new();
    msg.push_str(&format!("From: {}\r\n", header_safe(from_header)));
    msg.push_str(&format!(
        "To: {}\r\n",
        recipients
            .iter()
            .map(|r| header_safe(r))
            .collect::<Vec<String>>()
            .join(", ")
    ));
    msg.push_str(&format!("Subject: {}\r\n", rfc2047(&header_safe(subject))));
    msg.push_str(&format!("Date: {}\r\n", rfc2822_date(&now)));
    msg.push_str("MIME-Version: 1.0\r\n");

    let attach_info = match attachment_data {
        Some(data) if !attachment.is_empty() && !data.is_empty() => {
            let name_no_path = Path::new(attachment)
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| attachment.to_string());
            Some((data, header_safe(&name_no_path)))
        }
        _ => None,
    };

    match attach_info {
        Some((data, filename)) => {
            let boundary = "----=_SCM_NextPart_0001";
            msg.push_str(&format!(
                "Content-Type: multipart/mixed; boundary=\"{}\"\r\n\r\n",
                boundary
            ));
            msg.push_str(&format!("--{}\r\n", boundary));
            msg.push_str("Content-Type: text/plain; charset=utf-8\r\n");
            msg.push_str("Content-Transfer-Encoding: base64\r\n\r\n");
            msg.push_str(&base64_lines(body.as_bytes()));
            msg.push_str(&format!("--{}\r\n", boundary));
            msg.push_str("Content-Type: application/octet-stream\r\n");
            msg.push_str(&format!(
                "Content-Disposition: attachment; filename=\"{}\"\r\n",
                filename.replace('"', "'")
            ));
            msg.push_str("Content-Transfer-Encoding: base64\r\n\r\n");
            msg.push_str(&base64_lines(data));
            msg.push_str(&format!("--{}--\r\n", boundary));
        }
        None => {
            msg.push_str("Content-Type: text/plain; charset=utf-8\r\n");
            msg.push_str("Content-Transfer-Encoding: base64\r\n\r\n");
            msg.push_str(&base64_lines(body.as_bytes()));
        }
    }
    msg.into_bytes()
}

fn dot_stuff(message: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(message.len() + 64);
    let mut at_line_start = true;
    for &b in message {
        if at_line_start && b == b'.' {
            out.push(b'.');
        }
        out.push(b);
        at_line_start = b == b'\n';
    }
    out
}

fn send_smtp(cfg: &Config, title: &str, body: &str, attachment: &str) -> Result<(), String> {
    let from_header = if !cfg.smtp_from.is_empty() {
        cfg.smtp_from.trim().to_string()
    } else {
        cfg.smtp_user.trim().to_string()
    };
    if from_header.is_empty() {
        return Err("未填发件人".to_string());
    }
    let from_addr = extract_address(&from_header)?;
    let recipients: Vec<String> = cfg
        .smtp_to
        .split(|c| c == ';' || c == ',')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect();
    if recipients.is_empty() {
        return Err("收件人为空".to_string());
    }
    let mut rcpt_addrs = Vec::new();
    for r in &recipients {
        rcpt_addrs.push(extract_address(r)?);
    }

    let attachment_data = if !attachment.is_empty() && Path::new(attachment).is_file() {
        match std::fs::read(attachment) {
            Ok(d) => Some(d),
            Err(e) => return Err(format!("读取附件失败：{}", e)),
        }
    } else {
        None
    };
    let message = build_mime_message(
        &from_header,
        &recipients,
        &format!("[SCM] {}", title),
        body,
        attachment,
        attachment_data.as_deref(),
    );

    let host = cfg.smtp_server.trim();
    let port = cfg.smtp_port;
    if port <= 0 || port > 65535 {
        return Err(format!("SMTP 端口无效：{}", port));
    }
    let addr = format!("{}:{}", host, port);
    let tcp = TcpStream::connect(&addr).map_err(|e| format!("无法连接 SMTP 服务器 {}：{}", addr, e))?;
    let timeout = Some(Duration::from_millis(20000));
    let _ = tcp.set_read_timeout(timeout);
    let _ = tcp.set_write_timeout(timeout);
    let mut conn = SmtpConn::new(tcp);

    let (code, _) = conn.read_response()?;
    if code != 220 {
        return Err(format!("SMTP 服务器未就绪（{}）", code));
    }

    let ehlo_host = {
        let h = computer_name();
        if h.is_empty() {
            "localhost".to_string()
        } else {
            h
        }
    };

    let mut capabilities = smtp_ehlo(&mut conn, &ehlo_host)?;

    if cfg.smtp_ssl {
        if !capabilities.iter().any(|c| c == "STARTTLS") {
            return Err("SMTP 服务器不支持 STARTTLS".to_string());
        }
        conn.expect("STARTTLS", &[220])?;
        conn.upgrade_tls(host)?;
        capabilities = smtp_ehlo(&mut conn, &ehlo_host)?;
    }

    if !cfg.smtp_user.is_empty() {
        let pw = unprotect_secret(&cfg.smtp_password);
        let user = cfg.smtp_user.clone();
        let auth_line = capabilities
            .iter()
            .find(|c| c.starts_with("AUTH "))
            .cloned()
            .unwrap_or_default();
        let upper = auth_line.to_ascii_uppercase();
        if upper.contains("PLAIN") {
            let mut raw = Vec::new();
            raw.push(0u8);
            raw.extend_from_slice(user.as_bytes());
            raw.push(0u8);
            raw.extend_from_slice(pw.as_bytes());
            let token = base64::engine::general_purpose::STANDARD.encode(&raw);
            conn.expect(&format!("AUTH PLAIN {}", token), &[235])?;
        } else {
            conn.expect("AUTH LOGIN", &[334])?;
            let u = base64::engine::general_purpose::STANDARD.encode(user.as_bytes());
            conn.expect(&u, &[334])?;
            let p = base64::engine::general_purpose::STANDARD.encode(pw.as_bytes());
            conn.expect(&p, &[235])?;
        }
    }

    conn.expect(&format!("MAIL FROM:<{}>", from_addr), &[250])?;
    for r in &rcpt_addrs {
        conn.expect(&format!("RCPT TO:<{}>", r), &[250, 251])?;
    }
    conn.expect("DATA", &[354])?;

    let stuffed = dot_stuff(&message);
    let mut data = stuffed;
    if !data.ends_with(b"\r\n") {
        data.extend_from_slice(b"\r\n");
    }
    data.extend_from_slice(b".\r\n");
    conn.write_all(&data)?;
    conn.expect("", &[250])?;
    let _ = conn.expect("QUIT", &[221, 250]);
    Ok(())
}

fn smtp_ehlo(conn: &mut SmtpConn, host: &str) -> Result<Vec<String>, String> {
    let (_, lines) = conn.expect(&format!("EHLO {}", host), &[250, 220])?;
    let mut caps = Vec::new();
    for line in lines.iter().skip(1) {
        if line.len() > 4 {
            caps.push(line[4..].trim().to_ascii_uppercase());
        }
    }
    Ok(caps)
}
