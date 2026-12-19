//! 动作元数据与动作执行器（替换 gui\Run-GuiReadyActions.ps1 与 gui\Run-GuiReadyAction.ps1）

pub mod apps;
pub mod core_setup;
pub mod misc_actions;
pub mod ops_actions;
pub mod sys_actions;

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use regex::Regex;
use serde_json::{json, Value};

use crate::actions_catalog::catalog_items;
use crate::ctx::{now_roundtrip, Ctx};

// ---------------------------------------------------------------- 日志

pub struct Logger {
    path: PathBuf,
    file: Mutex<Option<File>>,
    started: Instant,
    echo_stdout: bool,
}

impl Logger {
    pub fn new(path: &Path) -> Self {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let file = OpenOptions::new().create(true).write(true).truncate(true).open(path).ok();
        let mut l = Self {
            path: path.to_path_buf(),
            file: Mutex::new(file),
            started: Instant::now(),
            echo_stdout: false,
        };
        l.echo_stdout = false;
        l
    }

    pub fn open_append(path: &Path) -> Self {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let file = OpenOptions::new().create(true).append(true).open(path).ok();
        Self {
            path: path.to_path_buf(),
            file: Mutex::new(file),
            started: Instant::now(),
            echo_stdout: true,
        }
    }

    /// 控制台日志（CLI 测试用，不落文件）
    pub fn console() -> Self {
        Self {
            path: PathBuf::new(),
            file: Mutex::new(None),
            started: Instant::now(),
            echo_stdout: true,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn elapsed_secs(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    pub fn log(&self, level: &str, msg: &str) {
        let now = chrono::Local::now();
        let line = format!("[{}] [{}] {}", now.format("%H:%M:%S"), level, msg);
        self.write_line(&line);
    }

    pub fn raw(&self, line: &str) {
        self.write_line(line);
    }

    fn write_line(&self, line: &str) {
        if let Ok(mut f) = self.file.lock() {
            if let Some(file) = f.as_mut() {
                let _ = writeln!(file, "{}", line);
                let _ = file.flush();
            }
        }
        if self.echo_stdout {
            println!("{}", line);
        }
    }

    pub fn info(&self, msg: &str) {
        self.log("INFO", msg);
    }
    pub fn ok(&self, msg: &str) {
        self.log("OK", msg);
    }
    pub fn warn(&self, msg: &str) {
        self.log("WARN", msg);
    }
    pub fn error(&self, msg: &str) {
        self.log("ERROR", msg);
    }
    pub fn step(&self, msg: &str) {
        self.log("STEP", msg);
    }
    pub fn dry(&self, msg: &str) {
        self.log("DRY", msg);
    }
    pub fn head(&self, title: &str) {
        self.log("", "");
        self.log("HEAD", &"=".repeat(62));
        self.log("HEAD", &format!("  {}", title));
        self.log("HEAD", &"=".repeat(62));
    }
}

// ---------------------------------------------------------------- 策略过滤（对应 Get-GuiReadyUiPolicy）

fn read_u16_reg(path: &str, name: &str) -> Option<String> {
    use winreg::enums::HKEY_LOCAL_MACHINE;
    use winreg::RegKey;
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let k = hklm.open_subkey(path).ok()?;
    let v: String = k.get_value(name).ok()?;
    Some(v)
}

fn os_build() -> u32 {
    read_u16_reg(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", "CurrentBuildNumber")
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(0)
}

struct UiPolicy {
    modern: bool,
    is_old: bool,
    hide_wac: bool,
    hide_unsupported: bool,
    show_legacy: bool,
}

fn load_ui_policy(ctx: &Ctx) -> UiPolicy {
    let file = ctx.state_dir().join("ui-settings.json");
    let mut tier = "auto".to_string();
    let mut hide_wac_setting = true;
    let mut hide_unsupported_setting = true;
    let mut legacy_mode = "auto".to_string();
    if let Some(j) = crate::ctx::read_json_file(&file) {
        if let Some(t) = j.get("VersionTier").and_then(|v| v.as_str()) {
            if !t.is_empty() {
                tier = t.to_string();
            }
        }
        if let Some(v) = j.get("HideWacDuplicates").and_then(|v| v.as_bool()) {
            hide_wac_setting = v;
        }
        if let Some(v) = j.get("HideUnsupported").and_then(|v| v.as_bool()) {
            hide_unsupported_setting = v;
        }
        match j.get("LegacyToolsMode").and_then(|v| v.as_str()) {
            Some(m) if m == "auto" || m == "on" || m == "off" => legacy_mode = m.to_string(),
            _ => {
                if let Some(v) = j.get("ShowLegacyTools").and_then(|v| v.as_bool()) {
                    legacy_mode = if v { "on".to_string() } else { "off".to_string() };
                }
            }
        }
    }
    let build = os_build();
    let modern = tier == "modern" || (tier != "legacy" && tier != "old" && build >= 17763);
    let is_old = tier == "old" || (tier == "auto" && build > 0 && build <= 7601);
    let show_legacy = legacy_mode == "on" || (legacy_mode != "off" && !modern);
    UiPolicy {
        modern,
        is_old,
        hide_wac: hide_wac_setting && modern,
        hide_unsupported: hide_unsupported_setting && !modern,
        show_legacy,
    }
}

pub fn filtered_catalog(ctx: &Ctx) -> Vec<Value> {
    let policy = load_ui_policy(ctx);
    let wac_groups = [
        "Windows 更新",
        "网络配置",
        "本地账户",
        "服务管理",
        "防火墙",
        "存储与备份",
        "系统任务",
        "文件与日志",
    ];
    let legacy_groups = [
        "一键流程",
        "探测与诊断",
        "程序档案",
        "补给",
        "Windows Admin Center",
    ];
    let old_storage_ids = ["storage-extend", "storage-format", "storage-init"];
    catalog_items()
        .into_iter()
        .filter(|a| {
            let group = a.get("Group").and_then(|v| v.as_str()).unwrap_or("");
            let id = a.get("Id").and_then(|v| v.as_str()).unwrap_or("");
            if policy.hide_wac && wac_groups.contains(&group) {
                return false;
            }
            if policy.hide_wac && id == "monitor-service" {
                return false;
            }
            if policy.hide_unsupported && legacy_groups.contains(&group) {
                return false;
            }
            if policy.is_old && old_storage_ids.contains(&id) {
                return false;
            }
            if !policy.show_legacy && group == "老版本工具箱" {
                return false;
            }
            true
        })
        .collect()
}

// ---------------------------------------------------------------- 清单查询（Run-GuiReadyActions.ps1）

pub fn handle(mode: &str, _args: &Value, ctx: &Ctx) -> Option<Value> {
    if mode != "list" {
        return Some(json!({
            "Mode": mode,
            "Stamp": now_roundtrip(),
            "Error": format!("unknown mode: {}", mode),
            "Items": [],
        }));
    }
    Some(json!({
        "Mode": "list",
        "Stamp": now_roundtrip(),
        "Error": "",
        "Items": filtered_catalog(ctx),
    }))
}

// ---------------------------------------------------------------- 动作执行

fn find_action(id: &str) -> Option<Value> {
    catalog_items()
        .into_iter()
        .find(|a| a.get("Id").and_then(|v| v.as_str()) == Some(id))
}

fn missing_required(action: &Value, p: &Value) -> Vec<String> {
    let mut missing = Vec::new();
    if let Some(params) = action.get("Params").and_then(|v| v.as_array()) {
        for pd in params {
            if pd.get("Req").and_then(|v| v.as_bool()) != Some(true) {
                continue;
            }
            let name = pd.get("Name").and_then(|v| v.as_str()).unwrap_or("");
            let val = match p.get(name) {
                Some(Value::String(s)) => s.trim().to_string(),
                Some(Value::Null) | None => String::new(),
                Some(other) => other.to_string(),
            };
            if val.is_empty() {
                missing.push(
                    pd.get("Label")
                        .and_then(|v| v.as_str())
                        .unwrap_or(name)
                        .to_string(),
                );
            }
        }
    }
    missing
}

/// 执行动作主体：返回 Ok(()) / Err(消息)
pub fn run_action(id: &str, p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let action = find_action(id).ok_or_else(|| format!("未知动作: {}", id))?;
    let missing = missing_required(&action, p);
    if !missing.is_empty() {
        let msg = format!("缺少必填项：{} —— 请填好之后再运行。", missing.join("、"));
        log.error(&msg);
        return Err(msg);
    }
    let handlers: [fn(&str, &Value, &Ctx, &Logger) -> Option<Result<(), String>>; 5] = [
        core_setup::run,
        apps::run,
        sys_actions::run,
        ops_actions::run,
        misc_actions::run,
    ];
    for h in handlers {
        if let Some(res) = h(id, p, ctx, log) {
            return res;
        }
    }
    let msg = format!("动作还没有迁移到 Rust：{}", id);
    log.error(&msg);
    Err(msg)
}

// ---------------------------------------------------------------- 后台运行注册表（C# Actions / CLI 共用）

struct RunState {
    running: bool,
    exit_code: i32,
    message: String,
    seconds: f64,
    cancel: Arc<AtomicBool>,
}

// ---------------------------------------------------------------- 任务记录 / 审计（对应 lib\GuiReady.Tasks.ps1）

fn local_iso_now() -> String {
    chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, false)
}

fn safe_params(p: &Value, dry_run: bool) -> (Value, bool, bool) {
    let re = Regex::new(r"(?i)(pass(word|wd)?$|^pwd$|secret|token|credential|api[-_]?key|private[-_]?key)").unwrap();
    let mut map = serde_json::Map::new();
    let mut sensitive = false;
    let mut truncated = false;
    if let Some(obj) = p.as_object() {
        let mut keys: Vec<&String> = obj.keys().collect();
        keys.sort();
        for k in keys {
            if k == "DryRun" || k == "__TaskId" {
                continue;
            }
            let v = &obj[k];
            if re.is_match(k) {
                map.insert(k.clone(), json!("***"));
                sensitive = true;
                continue;
            }
            match v {
                Value::Null => {
                    map.insert(k.clone(), json!(""));
                }
                Value::Bool(_) | Value::Number(_) => {
                    map.insert(k.clone(), v.clone());
                }
                Value::String(s) => {
                    let chars: Vec<char> = s.chars().collect();
                    if chars.len() > 800 {
                        let cut: String = chars.into_iter().take(800).collect();
                        map.insert(k.clone(), json!(format!("{}…（已截断）", cut)));
                        truncated = true;
                    } else {
                        map.insert(k.clone(), json!(s));
                    }
                }
                other => {
                    map.insert(k.clone(), json!(other.to_string()));
                }
            }
        }
    }
    let _ = dry_run;
    (Value::Object(map), sensitive, truncated)
}

fn task_dir_for(now: &chrono::DateTime<chrono::Local>) -> PathBuf {
    now.format("state/tasks/%Y%m").to_string().into()
}

fn task_path(ctx: &Ctx, id: &str, task: &Value) -> PathBuf {
    // 查找已有记录（任意月份目录），否则按 QueuedAt 或当前月
    if let Some(tasks) = Some(ctx.state_dir().join("tasks")) {
        if let Ok(rd) = std::fs::read_dir(&tasks) {
            for ent in rd.flatten() {
                if ent.path().is_dir() {
                    let p = ent.path().join(format!("{}.json", id));
                    if p.exists() {
                        return p;
                    }
                }
            }
        }
    }
    let month = task
        .get("QueuedAt")
        .and_then(|v| v.as_str())
        .and_then(|s| if s.len() >= 7 { chrono::NaiveDate::parse_from_str(&format!("{}-01", &s[0..7]), "%Y-%m-%d").ok() } else { None })
        .map(|d| d.format("%Y%m").to_string())
        .unwrap_or_else(|| chrono::Local::now().format("%Y%m").to_string());
    ctx.state_dir().join("tasks").join(month).join(format!("{}.json", id))
}

fn save_task(ctx: &Ctx, id: &str, task: &Value) {
    let path = task_path(ctx, id, task);
    let _ = crate::ctx::write_text_utf8_no_bom(&path, &serde_json::to_string_pretty(task).unwrap_or_default());
}

fn load_task(ctx: &Ctx, id: &str) -> Option<Value> {
    let path = task_path(ctx, id, &json!({}));
    crate::ctx::read_json_file(&path)
}

fn write_audit(ctx: &Ctx, event: &str, level: &str, action_id: &str, task_id: &str, detail: &str) {
    let now = chrono::Local::now();
    let month = now.format("%Y%m").to_string();
    let dir = ctx.state_dir().join("audit").join(&month);
    let _ = std::fs::create_dir_all(&dir);
    let file = dir.join(format!("audit-{}.jsonl", month));
    let user = std::env::var("USERNAME").unwrap_or_default();
    let machine = std::env::var("COMPUTERNAME").unwrap_or_default();
    let line = json!({
        "Time": local_iso_now(),
        "Event": event,
        "Level": level,
        "ActionId": action_id,
        "TaskId": task_id,
        "User": user,
        "Machine": machine,
        "Detail": detail,
    })
    .to_string();
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&file) {
        let _ = writeln!(f, "{}", line);
    }
}

fn create_task(ctx: &Ctx, action_id: &str, p: &Value, log_path: &str, job_id: &str, retry_of: &str) -> Option<Value> {
    if job_id.is_empty() {
        return None;
    }
    let meta = find_action(action_id).unwrap_or_else(|| json!({}));
    let dry_run = crate::ctx::arg_bool(p, "DryRun", false);
    let (safe, sensitive, truncated) = safe_params(p, dry_run);
    let now = local_iso_now();
    let user = std::env::var("USERNAME").unwrap_or_default();
    let machine = std::env::var("COMPUTERNAME").unwrap_or_default();
    let task = json!({
        "Id": job_id,
        "ActionId": action_id,
        "ActionName": meta.get("Name").and_then(|v| v.as_str()).unwrap_or(""),
        "Group": meta.get("Group").and_then(|v| v.as_str()).unwrap_or(""),
        "Params": safe,
        "ParamsTruncated": truncated,
        "Sensitive": sensitive,
        "CanRetry": !sensitive && !truncated,
        "Status": "Queued",
        "DryRun": dry_run,
        "QueuedAt": now,
        "StartedAt": "",
        "EndedAt": "",
        "DurationSec": 0,
        "ExitCode": Value::Null,
        "Message": "",
        "LogPath": log_path,
        "Pid": 0,
        "Machine": machine,
        "User": user,
        "RetryOf": retry_of,
    });
    save_task(ctx, job_id, &task);
    let param_count = safe.as_object().map(|m| m.len()).unwrap_or(0);
    write_audit(
        ctx,
        "task-queued",
        "Info",
        action_id,
        job_id,
        &format!(
            "参数 {} 项{}",
            param_count,
            if sensitive { "，含敏感项（已脱敏）" } else { "" }
        ),
    );
    Some(task)
}

fn update_task(
    ctx: &Ctx,
    job_id: &str,
    status: Option<&str>,
    exit_code: Option<i32>,
    message: Option<&str>,
    started: Option<&str>,
    ended: Option<&str>,
    pid: Option<u32>,
) -> Option<Value> {
    if job_id.is_empty() {
        return None;
    }
    let mut t = load_task(ctx, job_id)?;
    let obj = t.as_object_mut()?;
    if let Some(s) = status {
        obj.insert("Status".into(), json!(s));
    }
    if let Some(c) = exit_code {
        obj.insert("ExitCode".into(), json!(c));
    }
    if let Some(m) = message {
        obj.insert("Message".into(), json!(m));
    }
    if let Some(s) = started {
        obj.insert("StartedAt".into(), json!(s));
    }
    if let Some(s) = ended {
        obj.insert("EndedAt".into(), json!(s));
    }
    if let Some(p) = pid {
        obj.insert("Pid".into(), json!(p));
    }
    let sa = obj.get("StartedAt").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let ea = obj.get("EndedAt").and_then(|v| v.as_str()).unwrap_or("").to_string();
    if !sa.is_empty() && !ea.is_empty() {
        if let (Ok(a), Ok(b)) = (
            chrono::DateTime::parse_from_rfc3339(&sa),
            chrono::DateTime::parse_from_rfc3339(&ea),
        ) {
            let secs = (b - a).num_milliseconds() as f64 / 1000.0;
            let rounded = (secs * 10.0).round() / 10.0;
            obj.insert("DurationSec".into(), json!(rounded));
        }
    }
    save_task(ctx, job_id, &t);
    Some(t)
}

static RUNS: OnceLock<Mutex<HashMap<String, RunState>>> = OnceLock::new();
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn runs() -> &'static Mutex<HashMap<String, RunState>> {
    RUNS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn new_run_id() -> String {
    let n = NEXT_ID.fetch_add(1, Ordering::SeqCst);
    format!("{}-{}", chrono::Local::now().format("%Y%m%d%H%M%S"), n)
}

/// 启动后台动作。request: {"action":"...","args":{...},"logFile":"...","root":"..."}
pub fn start_action(request: &Value) -> Value {
    let action_id = request.get("action").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let args = request.get("args").cloned().unwrap_or_else(|| json!({}));
    let log_file = request
        .get("logFile")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let ctx = Ctx::new(request.get("root").and_then(|v| v.as_str()).unwrap_or(""));

    if action_id.is_empty() {
        return json!({ "ok": false, "message": "缺少 action" });
    }
    let log_path = if log_file.is_empty() {
        let dir = ctx.logs_dir();
        let _ = std::fs::create_dir_all(&dir);
        dir.join(format!("gui-{}-{}.log", action_id, chrono::Local::now().format("%Y%m%d-%H%M%S")))
    } else {
        PathBuf::from(&log_file)
    };
    let run_id = new_run_id();
    let cancel = Arc::new(AtomicBool::new(false));
    let job_id = request.get("jobId").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let retry_of = request.get("retryOf").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let log_s = log_path.to_string_lossy().into_owned();
    {
        let mut g = runs().lock().unwrap_or_else(|e| e.into_inner());
        g.insert(
            run_id.clone(),
            RunState {
                running: true,
                exit_code: -1,
                message: String::new(),
                seconds: 0.0,
                cancel: cancel.clone(),
            },
        );
    }
    let _ = create_task(&ctx, &action_id, &args, &log_s, &job_id, &retry_of);
    let rid = run_id.clone();
    let log_path_clone = log_path.clone();
    let action_id_clone = action_id.clone();
    let job_clone = job_id.clone();
    let cancel_clone = cancel.clone();
    std::thread::spawn(move || {
        let started_iso = local_iso_now();
        if !job_clone.is_empty() {
            update_task(
                &ctx,
                &job_clone,
                Some("Running"),
                None,
                None,
                Some(&started_iso),
                None,
                Some(std::process::id()),
            );
            write_audit(
                &ctx,
                "task-start",
                "Info",
                &action_id_clone,
                &job_clone,
                &format!("PID {}，会话 {}", std::process::id(), current_session_id()),
            );
        }
        let logger = Logger::new(&log_path_clone);
        logger.step(&format!("动作: {}", action_id_clone));
        logger.info(&format!("参数: {}", compact_params(&args)));
        let started = Instant::now();
        let res = crate::actions::run_action(&action_id_clone, &args, &ctx, &logger);
        let seconds = (started.elapsed().as_secs_f64() * 10.0).round() / 10.0;
        let cancelled = cancel_clone.load(Ordering::SeqCst);
        let (code, message, status, audit_level) = if cancelled {
            let m = "用户取消".to_string();
            logger.warn(&m);
            (-1, m, "Canceled", "Warn")
        } else {
            match res {
                Ok(()) => {
                    logger.ok("动作执行完成。");
                    (0, format!("用时 {} 秒", seconds), "Succeeded", "Success")
                }
                Err(e) => {
                    if e.starts_with("缺少必填项：") {
                        (3, e, "Failed", "Error")
                    } else {
                        logger.error(&format!("动作执行失败: {}", e));
                        (1, e, "Failed", "Error")
                    }
                }
            }
        };
        let ended_iso = local_iso_now();
        if !job_clone.is_empty() {
            let _ = update_task(
                &ctx,
                &job_clone,
                Some(status),
                Some(code),
                Some(&message),
                None,
                Some(&ended_iso),
                None,
            );
            let t = load_task(&ctx, &job_clone).unwrap_or_else(|| json!({}));
            let dur = t.get("DurationSec").and_then(|v| v.as_f64()).unwrap_or(seconds);
            write_audit(
                &ctx,
                "task-finish",
                audit_level,
                &action_id_clone,
                &job_clone,
                &format!(
                    "{}；退出码 {}；耗时 {} 秒{}",
                    status,
                    code,
                    dur,
                    if message.is_empty() { String::new() } else { format!("；{}", message) }
                ),
            );
        }
        let mut g = runs().lock().unwrap_or_else(|err| err.into_inner());
        if let Some(st) = g.get_mut(&rid) {
            st.running = false;
            st.exit_code = code;
            st.message = message;
            st.seconds = seconds;
        }
    });
    json!({
        "ok": true,
        "runId": run_id,
        "actionId": action_id,
        "logFile": log_path.to_string_lossy(),
    })
}

fn compact_params(p: &Value) -> String {
    let mut parts = Vec::new();
    if let Some(obj) = p.as_object() {
        for (k, v) in obj {
            if v.is_null() || v.as_str() == Some("") {
                continue;
            }
            let s = match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            let s = if s.chars().count() > 60 {
                format!("{}…", s.chars().take(60).collect::<String>())
            } else {
                s
            };
            parts.push(format!("{}={}", k, s));
        }
    }
    if parts.is_empty() {
        "（无）".to_string()
    } else {
        parts.join("; ")
    }
}

pub fn status_action(run_id: &str) -> Value {
    let g = runs().lock().unwrap_or_else(|e| e.into_inner());
    match g.get(run_id) {
        Some(st) => json!({
            "ok": true,
            "runId": run_id,
            "running": st.running,
            "exitCode": st.exit_code,
            "message": st.message,
            "seconds": st.seconds,
        }),
        None => json!({ "ok": false, "message": "未知的动作运行编号" }),
    }
}

pub fn cancel_action(run_id: &str) -> Value {
    let g = runs().lock().unwrap_or_else(|e| e.into_inner());
    match g.get(run_id) {
        Some(st) => {
            st.cancel.store(true, Ordering::SeqCst);
            json!({ "ok": true })
        }
        None => json!({ "ok": false, "message": "未知的动作运行编号" }),
    }
}

fn current_session_id() -> u32 {
    use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    unsafe {
        let mut sid: u32 = 0;
        if ProcessIdToSessionId(std::process::id(), &mut sid) != 0 {
            sid
        } else {
            0
        }
    }
}

pub fn start_action_json(req_json: &str) -> String {
    match serde_json::from_str::<Value>(req_json) {
        Ok(v) => start_action(&v).to_string(),
        Err(e) => json!({ "ok": false, "message": format!("请求不是合法 JSON: {}", e) }).to_string(),
    }
}
