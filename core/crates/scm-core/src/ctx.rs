//! 请求上下文与通用小工具

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use scm_sys::time::LocalDateTime;

#[derive(Clone)]
pub struct Ctx {
    pub root: PathBuf,
}

impl Ctx {
    pub fn new(root: &str) -> Self {
        let r = if root.trim().is_empty() {
            std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
        } else {
            PathBuf::from(root)
        };
        Self { root: r }
    }

    pub fn join(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.join("logs")
    }

    pub fn state_dir(&self) -> PathBuf {
        self.join("state")
    }

    pub fn backup_dir(&self) -> PathBuf {
        self.join("backup")
    }

    pub fn reports_dir(&self) -> PathBuf {
        self.join("reports")
    }

    pub fn root_str(&self) -> String {
        self.root.to_string_lossy().into_owned()
    }
}

pub fn arg_str(args: &Value, key: &str, default: &str) -> String {
    match args.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => default.to_string(),
        Some(v) => v.to_string(),
    }
}

pub fn arg_opt_str(args: &Value, key: &str) -> Option<String> {
    match args.get(key) {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Null) | None => None,
        Some(v) => Some(v.to_string()),
    }
}

pub fn arg_i64(args: &Value, key: &str, default: i64) -> i64 {
    match args.get(key) {
        Some(Value::Number(n)) => n.as_i64().unwrap_or(default),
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

pub fn arg_f64(args: &Value, key: &str, default: f64) -> f64 {
    match args.get(key) {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(default),
        Some(Value::String(s)) => s.trim().parse::<f64>().unwrap_or(default),
        _ => default,
    }
}

/// PowerShell 的真值判断：true / 'true' / 1 / '1' 都算真
pub fn arg_bool(args: &Value, key: &str, default: bool) -> bool {
    match args.get(key) {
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

pub fn arg_str_list(args: &Value, key: &str) -> Vec<String> {
    match args.get(key) {
        Some(Value::Array(a)) => a
            .iter()
            .filter(|v| !v.is_null())
            .map(|v| match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .collect(),
        Some(Value::String(s)) => {
            let t = s.trim();
            if t.is_empty() {
                Vec::new()
            } else {
                vec![t.to_string()]
            }
        }
        _ => Vec::new(),
    }
}

/// 兼容旧调用的小工具（生成清单时间文本）
pub struct LocalDateTimeCompat;
impl LocalDateTimeCompat {
    pub fn now_text() -> String {
        chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
    }
}

pub fn now_sortable() -> String {
    LocalDateTime::now().to_sortable()
}

pub fn now_roundtrip() -> String {
    LocalDateTime::now().to_roundtrip()
}

pub fn envelope_error(mode: &str, msg: &str) -> Value {
    json!({
        "Mode": mode,
        "Stamp": now_roundtrip(),
        "Error": msg,
    })
}

pub fn envelope_data(mode: &str, data: Value) -> Value {
    json!({
        "Mode": mode,
        "Stamp": now_roundtrip(),
        "Error": "",
        "Data": data,
    })
}

pub fn ensure_dir(p: &Path) -> std::io::Result<()> {
    if !p.exists() {
        std::fs::create_dir_all(p)?;
    }
    Ok(())
}

pub fn read_json_file(p: &Path) -> Option<Value> {
    let txt = std::fs::read_to_string(p).ok()?;
    serde_json::from_str(&txt).ok()
}

pub fn write_text_utf8_no_bom(p: &Path, text: &str) -> std::io::Result<()> {
    if let Some(parent) = p.parent() {
        ensure_dir(parent)?;
    }
    std::fs::write(p, text.as_bytes())
}

/// 与 PowerShell Export-Csv 类似的基础 CSV 字段转义
pub fn csv_cell(s: &str) -> String {
    if s.contains(',') || s.contains('"') || s.contains('\n') || s.contains('\r') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}
