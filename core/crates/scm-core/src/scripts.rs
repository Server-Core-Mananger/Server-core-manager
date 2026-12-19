//! 脚本库（对应 gui\Run-GuiReadyScripts.ps1 与 lib\GuiReady.ScriptLib.ps1）
//!
//! 模式：list / preview / run / root
//! 封套与 runner 的 Write-ScriptResult 一致：{ Mode, Stamp, Error, Data, Items }

use std::fs;
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use regex::Regex;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::ctx::{ensure_dir, now_roundtrip, Ctx};
use scm_sys::process::CREATE_NO_WINDOW;
use scm_sys::time::{filetime_to_local, LocalDateTime};
use scm_sys::decode_ansi;

pub fn handle(mode: &str, args: &Value, ctx: &Ctx) -> Option<Value> {
    let lower = mode.to_ascii_lowercase();
    let res: Result<Option<Value>, String> = match lower.as_str() {
        "list" => mode_list(mode, ctx).map(Some),
        "preview" => mode_preview(mode, args, ctx).map(Some),
        "run" => mode_run(mode, args, ctx).map(Some),
        "root" => mode_root(mode, ctx).map(Some),
        _ => Ok(None),
    };
    Some(match res {
        Ok(Some(v)) => v,
        Ok(None) => err_envelope(mode, &format!("未知模式：{}", mode)),
        Err(msg) => {
            write_log(ctx, &format!("scripts runner 失败：{}", msg), "ERROR");
            err_envelope(mode, &msg)
        }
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

// ---------------------------------------------------------------- 日志

fn write_log(ctx: &Ctx, msg: &str, level: &str) {
    let now = LocalDateTime::now();
    let dir = ctx.logs_dir();
    let _ = ensure_dir(&dir);
    let path = dir.join(format!(
        "scripts-{:04}{:02}{:02}.log",
        now.year, now.month, now.day
    ));
    let line = format!(
        "[{:02}:{:02}:{:02}] [{}] {}\r\n",
        now.hour, now.minute, now.second, level, msg
    );
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = f.write_all(line.as_bytes());
    }
}

// ---------------------------------------------------------------- 小工具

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

fn get_ci_raw<'a>(args: &'a Value, key: &str) -> Option<&'a Value> {
    let obj = args.as_object()?;
    if let Some(v) = obj.get(key) {
        return Some(v);
    }
    obj.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v)
}

/// 对应 runner 的 Get-Opt：键不存在或值为 null 时返回 None
fn opt_raw<'a>(args: &'a Value, key: &str) -> Option<&'a Value> {
    match get_ci_raw(args, key) {
        None | Some(Value::Null) => None,
        Some(v) => Some(v),
    }
}

fn opt_string(args: &Value, key: &str) -> String {
    match opt_raw(args, key) {
        Some(v) => ps_string(v),
        None => String::new(),
    }
}

/// 对应 Get-OptInt：`[int]::TryParse([string](Get-Opt $Name ''))`
fn opt_int(args: &Value, key: &str, default: i64) -> i64 {
    match opt_raw(args, key) {
        Some(v) => {
            let s = ps_string(v);
            s.trim().parse::<i64>().unwrap_or(default)
        }
        None => default,
    }
}

/// 对应 Get-OptBool：bool 直接用，其余 `[string]$v -match '^(1|true|yes|on)$'`（不区分大小写）
fn opt_bool(args: &Value, key: &str, default: bool) -> bool {
    match opt_raw(args, key) {
        None => default,
        Some(Value::Bool(b)) => *b,
        Some(v) => {
            let s = ps_string(v).to_ascii_lowercase();
            matches!(s.as_str(), "1" | "true" | "yes" | "on")
        }
    }
}

fn full_path(p: &Path) -> PathBuf {
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(p)
    };
    let mut out = PathBuf::new();
    for c in abs.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn random_hex8() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id() as u128;
    format!("{:08x}", ((nanos ^ (pid << 17)) & 0xFFFF_FFFF) as u32)
}

/// PowerShell [Math]::Round（默认银行家舍入）
fn ps_round(v: f64, digits: i32) -> f64 {
    let factor = 10f64.powi(digits);
    let x = v * factor;
    let f = x.floor();
    let diff = x - f;
    let r = if (diff - 0.5).abs() < 1e-9 {
        if (f as i64) % 2 == 0 {
            f
        } else {
            f + 1.0
        }
    } else {
        x.round()
    };
    r / factor
}

fn systemtime_to_local(st: SystemTime) -> Option<LocalDateTime> {
    let dur = st.duration_since(UNIX_EPOCH).ok()?;
    let intervals: u64 = dur
        .as_secs()
        .checked_mul(10_000_000)?
        .checked_add(u64::from(dur.subsec_nanos() / 100))?
        .checked_add(116_444_736_000_000_000)?;
    let ft = windows_sys::Win32::Foundation::FILETIME {
        dwLowDateTime: (intervals & 0xFFFF_FFFF) as u32,
        dwHighDateTime: (intervals >> 32) as u32,
    };
    filetime_to_local(&ft)
}

fn format_minute(t: &LocalDateTime) -> String {
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        t.year, t.month, t.day, t.hour, t.minute
    )
}

// ---------------------------------------------------------------- 脚本目录与元数据

fn script_root(ctx: &Ctx) -> PathBuf {
    let dir = full_path(&ctx.root).join("scripts");
    if !dir.exists() {
        let _ = fs::create_dir_all(&dir);
    }
    dir
}

/// 按 Get-Content -Encoding UTF8 的行为解码：识别 BOM，否则按 UTF-8（非法字节替换）
fn decode_script_bytes(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(&bytes[3..]).into_owned();
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let mut units = Vec::with_capacity((bytes.len() - 2) / 2);
        let mut i = 2;
        while i + 1 < bytes.len() {
            units.push(u16::from_le_bytes([bytes[i], bytes[i + 1]]));
            i += 2;
        }
        return String::from_utf16_lossy(&units);
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let mut units = Vec::with_capacity((bytes.len() - 2) / 2);
        let mut i = 2;
        while i + 1 < bytes.len() {
            units.push(u16::from_be_bytes([bytes[i], bytes[i + 1]]));
            i += 2;
        }
        return String::from_utf16_lossy(&units);
    }
    String::from_utf8_lossy(bytes).into_owned()
}

/// 与 Get-Content 一致的行切分（\r\n / \n / \r 都算换行，结尾换行不产生多余空行）
fn split_lines(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    if text.is_empty() {
        return out;
    }
    let mut cur = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push(std::mem::take(&mut cur));
            }
            '\n' => {
                out.push(std::mem::take(&mut cur));
            }
            _ => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    hex::encode(h.finalize())
}

struct ScriptItem {
    id: String,
    name: String,
    desc: String,
    risk: String,
    file: String,
    path: String,
    size_kb: f64,
    modified: String,
    sha256: String,
}

impl ScriptItem {
    fn to_value(&self) -> Value {
        json!({
            "Id": self.id,
            "Name": self.name,
            "Desc": self.desc,
            "Risk": self.risk,
            "File": self.file,
            "Path": self.path,
            "SizeKB": self.size_kb,
            "Modified": self.modified,
            "Sha256": self.sha256,
        })
    }
}

fn script_meta(path: &Path) -> std::collections::HashMap<String, String> {
    let mut meta = std::collections::HashMap::new();
    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(_) => return meta,
    };
    let text = decode_script_bytes(&bytes);
    let re = Regex::new(r"(?i)^#\s*@scm-([A-Za-z]+)\s+(.+)$").unwrap();
    for line in split_lines(&text).into_iter().take(30) {
        if let Some(c) = re.captures(&line) {
            let key = c.get(1).map(|m| m.as_str().to_lowercase()).unwrap_or_default();
            let val = c.get(2).map(|m| m.as_str().trim().to_string()).unwrap_or_default();
            meta.insert(key, val);
        }
    }
    meta
}

fn script_library(ctx: &Ctx) -> Vec<ScriptItem> {
    let root = script_root(ctx);
    let mut files: Vec<(String, String, PathBuf)> = Vec::new();
    if let Ok(rd) = fs::read_dir(&root) {
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().into_owned();
            if !name.to_lowercase().ends_with(".ps1") {
                continue;
            }
            let path = root.join(&name);
            if !path.is_file() {
                continue;
            }
            files.push((name.to_lowercase(), name, path));
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut rows = Vec::new();
    for (_, file_name, path) in files {
        let meta = script_meta(&path);
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let id = meta
            .get("id")
            .filter(|s| !s.is_empty())
            .cloned()
            .unwrap_or_else(|| stem.clone());
        let name = meta
            .get("name")
            .filter(|s| !s.is_empty())
            .cloned()
            .unwrap_or_else(|| id.clone());
        let desc = meta.get("desc").cloned().unwrap_or_default();
        let risk = meta
            .get("risk")
            .filter(|s| !s.is_empty())
            .cloned()
            .unwrap_or_else(|| "medium".to_string());

        let md = fs::metadata(&path).ok();
        let size = md.as_ref().map(|m| m.len()).unwrap_or(0);
        let modified = md
            .as_ref()
            .and_then(|m| m.modified().ok())
            .and_then(systemtime_to_local)
            .map(|t| format_minute(&t))
            .unwrap_or_default();
        let sha = fs::read(&path).map(|b| sha256_hex(&b)).unwrap_or_default();

        rows.push(ScriptItem {
            id,
            name,
            desc,
            risk,
            file: file_name,
            path: path.to_string_lossy().into_owned(),
            size_kb: ps_round(size as f64 / 1024.0, 1),
            modified,
            sha256: sha,
        });
    }
    rows
}

// ---------------------------------------------------------------- 模式

fn mode_list(mode: &str, ctx: &Ctx) -> Result<Value, String> {
    let root = script_root(ctx);
    let items = script_library(ctx);
    let count = items.len();
    let values: Vec<Value> = items.iter().map(|it| it.to_value()).collect();
    Ok(ok_envelope(
        mode,
        json!({
            "Count": count,
            "Root": root.to_string_lossy(),
        }),
        values,
    ))
}

fn mode_root(mode: &str, ctx: &Ctx) -> Result<Value, String> {
    let root = script_root(ctx);
    Ok(ok_envelope(
        mode,
        json!({ "Root": root.to_string_lossy() }),
        Vec::new(),
    ))
}

fn find_script(ctx: &Ctx, id: &str) -> Result<ScriptItem, String> {
    let items = script_library(ctx);
    items
        .into_iter()
        .find(|it| it.id.eq_ignore_ascii_case(id))
        .ok_or_else(|| format!("脚本库里没有：{}", id))
}

fn mode_preview(mode: &str, args: &Value, ctx: &Ctx) -> Result<Value, String> {
    let id = opt_string(args, "Id");
    let lines = opt_int(args, "Lines", 80);
    let item = find_script(ctx, &id)?;
    let bytes = fs::read(Path::new(&item.path))
        .map_err(|e| format!("读取脚本失败：{}", e))?;
    let text = decode_script_bytes(&bytes);
    let all = split_lines(&text);
    let take = if lines <= 0 { 0 } else { lines as usize };
    let joined = all
        .into_iter()
        .take(take)
        .collect::<Vec<String>>()
        .join("\r\n");
    Ok(ok_envelope(
        mode,
        json!({
            "Id": item.id,
            "Name": item.name,
            "Risk": item.risk,
            "Sha256": item.sha256,
            "Text": joined,
        }),
        Vec::new(),
    ))
}

fn read_text_ansi(path: &Path) -> String {
    match fs::read(path) {
        Ok(b) => {
            if b.is_empty() {
                String::new()
            } else {
                decode_ansi(&b)
            }
        }
        Err(_) => String::new(),
    }
}

fn mode_run(mode: &str, args: &Value, ctx: &Ctx) -> Result<Value, String> {
    let id = opt_string(args, "Id");
    let dry = opt_bool(args, "DryRun", false);
    let timeout_sec = opt_int(args, "TimeoutSec", 600);
    let item = find_script(ctx, &id)?;

    if dry {
        write_log(
            ctx,
            &format!("[预览] 脚本 {}（{}，风险 {}）", item.name, item.id, item.risk),
            "DRY",
        );
        write_log(ctx, &format!("SHA256 {}", item.sha256), "DRY");
        return Ok(ok_envelope(
            mode,
            json!({
                "Id": item.id,
                "DryRun": true,
                "Path": item.path,
                "Risk": item.risk,
                "Sha256": item.sha256,
            }),
            Vec::new(),
        ));
    }

    let work = std::env::temp_dir().join(format!("scm-script-{}", random_hex8()));
    fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let stdout_path = work.join("out.txt");
    let stderr_path = work.join("err.txt");
    let started = Instant::now();

    let result = (|| -> Result<Value, String> {
        let out_f = fs::File::create(&stdout_path).map_err(|e| e.to_string())?;
        let err_f = fs::File::create(&stderr_path).map_err(|e| e.to_string())?;
        let script_path = PathBuf::from(&item.path);
        let script_dir = script_path
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| script_root(ctx));
        let mut cmd = Command::new("powershell.exe");
        cmd.arg("-NoProfile")
            .arg("-ExecutionPolicy")
            .arg("Bypass")
            .arg("-File")
            .arg(&script_path)
            .current_dir(&script_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::from(out_f))
            .stderr(Stdio::from(err_f))
            .creation_flags(CREATE_NO_WINDOW);
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("启动 powershell.exe 失败：{}", e))?;

        let wait_ms = std::cmp::max(10, timeout_sec).saturating_mul(1000) as u64;
        let deadline = Instant::now() + Duration::from_millis(wait_ms);
        let mut code: Option<i32> = None;
        loop {
            match child.try_wait() {
                Ok(Some(st)) => {
                    code = Some(st.code().unwrap_or(-1));
                    break;
                }
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(format!("脚本超过 {} 秒仍未结束，已终止。", timeout_sec));
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(_) => break,
            }
        }
        let code = code.unwrap_or(-1);
        let seconds = ps_round(started.elapsed().as_secs_f64(), 1);
        let out = read_text_ansi(&stdout_path);
        let err = read_text_ansi(&stderr_path);
        write_log(
            ctx,
            &format!(
                "脚本 {} 结束，退出码 {}，用时 {:.1} 秒",
                item.name, code, seconds
            ),
            if code == 0 { "OK" } else { "WARN" },
        );
        Ok(ok_envelope(
            mode,
            json!({
                "Id": item.id,
                "Name": item.name,
                "Ok": code == 0,
                "ExitCode": code,
                "Seconds": seconds,
                "Output": out.trim(),
                "Error": err.trim(),
                "Sha256": item.sha256,
                "Risk": item.risk,
            }),
            Vec::new(),
        ))
    })();

    let _ = fs::remove_dir_all(&work);
    result
}
