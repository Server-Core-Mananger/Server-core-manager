//! 命令行入口（对应 lib\GuiReady.Cli.ps1 与 ScmCli.ps1）
//!
//! 用法：scm <verb> [options] [--json]
//! 输出：文本模式按原 CLI 文本；--json 输出 { ok, verb, data } / { ok:false, verb, error }。

use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Map, Value};

use crate::ctx::Ctx;

const HELP_TEXT: &str = r#"Server Core Manager CLI

  scm status                         系统概览（CPU / 内存 / 磁盘 / 运行时长）
  scm metrics [--days 7] [--report]  性能历史；--report 生成 HTML 报表
  scm alerts [list|check|history]    告警规则与立即检查
  scm backup [--share \\host\share] [--drivers] [--full-registry]
  scm update [--install]            检查 / 安装 Windows 更新
  scm run <actionId> [--set k=v ...] 运行动作（有任务记录与审计）
  scm tools list | download <id> [--source github|gitee]
  scm certs [list] [--location My|Root|CA]
  scm drivers [list|problems|disks]
  scm startup [list|toggle <id> on|off]
  scm batch exec --hosts <spec> --command <cmd>
  scm batch collect --hosts <spec>
  scm batch install --hosts <spec> --package <pkg> [--manager choco|winget]
  scm scripts [list|run <id>]

  所有命令都支持 --json，输出 { ok, verb, data }。"#;

// ---------------------------------------------------------------- 参数解析（对应 Get-CliOpt / Get-CliInt / Has-CliFlag）

struct Args {
    argv: Vec<String>,
    json: bool,
}

fn looks_like_program(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    lower.ends_with(".exe")
        || lower.ends_with(".cmd")
        || lower.ends_with(".bat")
        || s.contains('/')
        || s.contains('\\')
}

impl Args {
    fn parse(raw: &[String]) -> Self {
        // 允许调用方把 argv[0]（程序路径）一并传入
        let raw = if raw.first().map(|s| looks_like_program(s)).unwrap_or(false) {
            &raw[1..]
        } else {
            raw
        };
        let is_json = |s: &String| s.eq_ignore_ascii_case("--json");
        let json = raw.iter().any(is_json);
        let argv: Vec<String> = raw.iter().filter(|s| !is_json(s)).cloned().collect();
        Self { argv, json }
    }

    fn opt_raw(&self, name: &str) -> Option<String> {
        let flag = format!("--{}", name);
        for i in 0..self.argv.len() {
            if self.argv[i].eq_ignore_ascii_case(&flag) && i + 1 < self.argv.len() {
                return Some(self.argv[i + 1].clone());
            }
        }
        None
    }

    fn opt_default(&self, name: &str, default: &str) -> String {
        self.opt_raw(name).unwrap_or_else(|| default.to_string())
    }

    fn int(&self, name: &str, default: i64) -> i64 {
        match self.opt_raw(name) {
            Some(s) => s
                .trim()
                .parse::<i32>()
                .map(|v| v as i64)
                .unwrap_or(default),
            None => default,
        }
    }

    fn flag(&self, name: &str) -> bool {
        let flag = format!("--{}", name);
        self.argv.iter().any(|s| s.eq_ignore_ascii_case(&flag))
    }

    fn sub(&self, default: &str) -> String {
        self.argv
            .get(1)
            .map(|s| s.to_lowercase())
            .unwrap_or_else(|| default.to_string())
    }
}

// ---------------------------------------------------------------- 小工具

fn value_text(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => {
            if *b {
                "True".to_string()
            } else {
                "False".to_string()
            }
        }
        Some(Value::Number(n)) => n.to_string(),
        Some(other) => other.to_string(),
    }
}

fn field(v: &Value, key: &str) -> String {
    value_text(v.get(key))
}

fn pad(s: &str, width: usize) -> String {
    let len = s.chars().count();
    if len >= width {
        s.to_string()
    } else {
        let mut out = String::with_capacity(s.len() + (width - len));
        out.push_str(s);
        for _ in 0..(width - len) {
            out.push(' ');
        }
        out
    }
}

fn join_lines(lines: &[String]) -> String {
    lines.join("\r\n")
}

fn random_hex8() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id() as u128;
    format!("{:08x}", ((nanos ^ (pid << 17)) & 0xFFFF_FFFF) as u32)
}

fn validate_set(param: &str, value: &str, set: &str) -> String {
    format!(
        "Cannot validate argument on parameter '{}'. The argument \"{}\" does not belong to the set \"{}\" specified by the ValidateSet attribute. Supply an argument that is in the set and then try the command again.",
        param, value, set
    )
}

/// 统一取模块封套：Error 非空视为失败；返回 (Data, Items)
fn unwrap_envelope(mode: &str, v: Option<Value>) -> Result<(Value, Vec<Value>), String> {
    let v = v.ok_or_else(|| format!("未知模式：{}", mode))?;
    let err = v.get("Error").and_then(|x| x.as_str()).unwrap_or("");
    if !err.is_empty() {
        return Err(err.to_string());
    }
    let data = v.get("Data").cloned().unwrap_or(Value::Null);
    let items = match v.get("Items") {
        Some(Value::Array(a)) => a.clone(),
        _ => Vec::new(),
    };
    Ok((data, items))
}

fn list_payload(items: Vec<Value>) -> Value {
    let count = items.len();
    json!({ "Count": count, "Items": items })
}

// ---------------------------------------------------------------- 输出

fn write_line(out: &mut dyn Write, line: &str) {
    let _ = out.write_all(line.as_bytes());
    let _ = out.write_all(b"\r\n");
    let _ = out.flush();
}

/// 解析参数并执行；把输出写到 out，返回进程退出码
fn run_cli_to(args: &[String], ctx: &Ctx, out: &mut dyn Write) -> i32 {
    let a = Args::parse(args);
    let verb = if a.argv.is_empty() {
        "help".to_string()
    } else {
        a.argv[0].to_lowercase()
    };
    match dispatch(&verb, &a, ctx) {
        Ok((data, text, code)) => {
            if a.json {
                let payload = json!({ "ok": true, "verb": verb.as_str(), "data": data });
                let s = serde_json::to_string_pretty(&payload)
                    .unwrap_or_else(|_| "{}".to_string());
                write_line(out, &s);
            } else {
                write_line(out, &text);
            }
            code
        }
        Err(msg) => {
            if a.json {
                let payload = json!({ "ok": false, "verb": verb.as_str(), "error": msg });
                let s = serde_json::to_string_pretty(&payload)
                    .unwrap_or_else(|_| "{}".to_string());
                write_line(out, &s);
            } else {
                write_line(out, &format!("ERROR: {}", msg));
            }
            1
        }
    }
}

pub fn run_cli(args: &[String], ctx: &Ctx) -> i32 {
    let stdout = std::io::stdout();
    let mut lock = stdout.lock();
    run_cli_to(args, ctx, &mut lock)
}

fn dispatch(verb: &str, a: &Args, ctx: &Ctx) -> Result<(Value, String, i32), String> {
    match verb {
        "help" => Ok((
            json!({ "Version": "3.0" }),
            HELP_TEXT.replace("\r\n", "\n").replace('\n', "\r\n"),
            0,
        )),
        "status" => cmd_status(ctx),
        "metrics" => cmd_metrics(a, ctx),
        "alerts" => cmd_alerts(a, ctx),
        "backup" => cmd_backup(a, ctx),
        "update" => cmd_update(a, ctx),
        "run" => cmd_run(a, ctx),
        "tools" => cmd_tools(a, ctx),
        "certs" => cmd_certs(a, ctx),
        "drivers" => cmd_drivers(a, ctx),
        "startup" => cmd_startup(a, ctx),
        "batch" => cmd_batch(a, ctx),
        "scripts" => cmd_scripts(a, ctx),
        _ => Err(format!("未知命令：{}。运行 scm help 查看用法。", verb)),
    }
}

// ---------------------------------------------------------------- status

fn os_caption_version() -> (String, String) {
    use winreg::enums::HKEY_LOCAL_MACHINE;
    use winreg::RegKey;
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let key = match hklm.open_subkey(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion") {
        Ok(k) => k,
        Err(_) => return (String::new(), String::new()),
    };
    let caption: String = key.get_value("ProductName").unwrap_or_default();
    let build: String = key.get_value("CurrentBuildNumber").unwrap_or_default();
    let major = key.get_value::<u32, _>("CurrentMajorVersionNumber").ok();
    let minor = key.get_value::<u32, _>("CurrentMinorVersionNumber").ok();
    let (maj, min) = match (major, minor) {
        (Some(a), Some(b)) => (a.to_string(), b.to_string()),
        _ => {
            let cur: String = key.get_value("CurrentVersion").unwrap_or_default();
            let mut parts = cur.split('.');
            (
                parts.next().unwrap_or("").trim().to_string(),
                parts.next().unwrap_or("0").trim().to_string(),
            )
        }
    };
    let version = if maj.is_empty() {
        build.trim().to_string()
    } else if build.trim().is_empty() {
        format!("{}.{}", maj, min)
    } else {
        format!("{}.{}.{}", maj, min, build.trim())
    };
    (caption, version)
}

/// 采样但不写入仓库 state（写到临时目录，用完清理）
fn sample_without_save(ctx: &Ctx) -> Result<Value, String> {
    let tmp = std::env::temp_dir().join(format!("scm-cli-sample-{}", random_hex8()));
    let (sample_ctx, cleanup) = match fs::create_dir_all(&tmp) {
        Ok(()) => (Ctx::new(&tmp.to_string_lossy()), true),
        Err(_) => (ctx.clone(), false),
    };
    let v = crate::metrics::handle("sample", &json!({}), &sample_ctx);
    if cleanup {
        let _ = fs::remove_dir_all(&tmp);
    }
    let (data, _) = unwrap_envelope("sample", v)?;
    Ok(data)
}

fn cmd_status(ctx: &Ctx) -> Result<(Value, String, i32), String> {
    let s = sample_without_save(ctx)?;
    let (caption, version) = os_caption_version();
    let computer = std::env::var("COMPUTERNAME").unwrap_or_default();
    let data = json!({
        "Computer": computer,
        "OS": caption,
        "Version": version,
        "Time": s.get("Time").cloned().unwrap_or(json!("")),
        "CpuPct": s.get("CpuPct").cloned().unwrap_or(json!(0)),
        "MemPct": s.get("MemPct").cloned().unwrap_or(json!(0)),
        "DiskFreeGB": s.get("DiskFreeGB").cloned().unwrap_or(json!(0)),
        "DiskTotalGB": s.get("DiskTotalGB").cloned().unwrap_or(json!(0)),
        "ProcCount": s.get("ProcCount").cloned().unwrap_or(json!(0)),
        "UptimeHours": s.get("UptimeHours").cloned().unwrap_or(json!(0)),
    });
    let lines = vec![
        format!("计算机 : {}", field(&data, "Computer")),
        format!("系统   : {} {}", field(&data, "OS"), field(&data, "Version")),
        format!("CPU    : {} %", field(&data, "CpuPct")),
        format!("内存   : {} %", field(&data, "MemPct")),
        format!(
            "系统盘 : {} / {} GB 可用",
            field(&data, "DiskFreeGB"),
            field(&data, "DiskTotalGB")
        ),
        format!("进程   : {}", field(&data, "ProcCount")),
        format!("运行   : {} 小时", field(&data, "UptimeHours")),
    ];
    Ok((data, join_lines(&lines), 0))
}

// ---------------------------------------------------------------- metrics

fn cmd_metrics(a: &Args, ctx: &Ctx) -> Result<(Value, String, i32), String> {
    let days = a.int("days", 7);
    if a.flag("report") {
        let (data, _) = unwrap_envelope(
            "report",
            crate::metrics::handle("report", &json!({ "Days": days }), ctx),
        )?;
        let file = field(&data, "File");
        Ok((
            json!({ "Days": days, "Report": file.clone() }),
            format!("报表已生成：{}", file),
            0,
        ))
    } else {
        let (data, _) = unwrap_envelope(
            "history",
            crate::metrics::handle("history", &json!({ "Days": days }), ctx),
        )?;
        let sum = data
            .get("Summary")
            .cloned()
            .unwrap_or_else(|| json!({}));
        let text = format!(
            "样本 {} 条 ｜ CPU 平均 {}% 峰值 {}% ｜ 内存平均 {}% 峰值 {}% ｜ 系统盘最小可用 {} GB",
            field(&sum, "Count"),
            field(&sum, "CpuAvg"),
            field(&sum, "CpuMax"),
            field(&sum, "MemAvg"),
            field(&sum, "MemMax"),
            field(&sum, "DiskFreeMin")
        );
        Ok((json!({ "Days": days, "Summary": sum }), text, 0))
    }
}

// ---------------------------------------------------------------- alerts

fn cmd_alerts(a: &Args, ctx: &Ctx) -> Result<(Value, String, i32), String> {
    let sub = a.sub("list");
    if sub == "check" {
        let (data, _) = unwrap_envelope(
            "alert-check",
            crate::metrics::handle("alert-check", &json!({}), ctx),
        )?;
        let fired = data
            .get("Fired")
            .and_then(|v| v.as_array())
            .map(|v| v.len())
            .unwrap_or(0);
        Ok((data, format!("告警检查完成，触发 {} 条", fired), 0))
    } else if sub == "history" {
        let max = a.int("max", 50);
        let (_, items) = unwrap_envelope(
            "alert-history",
            crate::metrics::handle("alert-history", &json!({ "Max": max }), ctx),
        )?;
        let text = join_lines(
            &items
                .iter()
                .map(|it| {
                    format!(
                        "{}  {}  {}",
                        field(it, "Time"),
                        field(it, "Name"),
                        field(it, "Value")
                    )
                })
                .collect::<Vec<_>>(),
        );
        Ok((list_payload(items), text, 0))
    } else {
        let (_, items) = unwrap_envelope(
            "alert-list",
            crate::metrics::handle("alert-list", &json!({}), ctx),
        )?;
        let text = join_lines(
            &items
                .iter()
                .map(|it| {
                    format!(
                        "{} {} {} {}  {}",
                        pad(&field(it, "Id"), 16),
                        pad(&field(it, "Metric"), 10),
                        field(it, "Operator"),
                        field(it, "Threshold"),
                        field(it, "Name")
                    )
                })
                .collect::<Vec<_>>(),
        );
        Ok((list_payload(items), text, 0))
    }
}

// ---------------------------------------------------------------- backup

fn cmd_backup(a: &Args, ctx: &Ctx) -> Result<(Value, String, i32), String> {
    let with_drivers = a.flag("drivers");
    let full_registry = a.flag("full-registry");
    let (b, _) = unwrap_envelope(
        "backup-create",
        crate::maint::handle(
            "backup-create",
            &json!({ "WithDrivers": with_drivers, "FullRegistry": full_registry }),
            ctx,
        ),
    )?;
    let share = a.opt_default("share", "");
    if !share.is_empty() {
        let keep = a.int("keep", 5);
        unwrap_envelope(
            "backup-share",
            crate::maint::handle(
                "backup-share",
                &json!({ "File": field(&b, "File"), "Share": share.clone(), "Keep": keep }),
                ctx,
            ),
        )?;
    }
    let mut text = format!("备份完成：{}（{} MB）", field(&b, "File"), field(&b, "SizeMB"));
    if !share.is_empty() {
        text.push_str("\r\n已复制到：");
        text.push_str(&share);
    }
    Ok((b, text, 0))
}

// ---------------------------------------------------------------- update

fn wu_last_change() -> String {
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ};
    use winreg::RegKey;
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    hklm.open_subkey_with_flags(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\WindowsUpdate\Auto Update\Results\Detect",
        KEY_READ,
    )
    .and_then(|k| k.get_value::<String, _>("LastSuccessTime"))
    .unwrap_or_default()
}

fn update_timeout_payload(ctx: &Ctx, started: Instant, err: String) -> (Value, Vec<Value>) {
    // 只读获取自动更新状态（DryRun 不写注册表）
    let auto = crate::sys::update::handle(
        "update-auto",
        &json!({ "AutoMode": "manual", "DryRun": true }),
        ctx,
    )
    .and_then(|v| {
        let e = v.get("Error").and_then(|x| x.as_str()).unwrap_or("");
        if e.is_empty() {
            v.get("Data").cloned()
        } else {
            None
        }
    })
    .unwrap_or(Value::Null);
    let last_change = wu_last_change();
    let secs = started.elapsed().as_secs_f64();
    let rounded = (secs * 10.0).round() / 10.0;
    let seconds_val = if rounded.fract() == 0.0 {
        json!(rounded as i64)
    } else {
        json!(rounded)
    };
    let data = json!({
        "Auto": auto,
        "Error": err,
        "Seconds": seconds_val,
        "Count": 0,
        "LastChange": last_change,
    });
    (data, Vec::new())
}

/// 对应 Get-GuiReadyPendingUpdate -TimeoutMin：外层超时控制（内层核心模块固定 8 分钟）
fn update_pending(ctx: &Ctx, timeout_min: i64) -> (Value, Vec<Value>) {
    let t = if timeout_min <= 0 { 8 } else { timeout_min };
    let started = Instant::now();
    let (tx, rx) = mpsc::channel();
    let ctx2 = ctx.clone();
    std::thread::spawn(move || {
        let v = crate::sys::update::handle("update-list", &json!({}), &ctx2);
        let _ = tx.send(v);
    });
    match rx.recv_timeout(Duration::from_secs((t as u64).saturating_mul(60))) {
        Ok(Some(v)) => {
            let err = v.get("Error").and_then(|x| x.as_str()).unwrap_or("");
            if err.is_empty() {
                let data = v.get("Data").cloned().unwrap_or(Value::Null);
                let items = match v.get("Items") {
                    Some(Value::Array(a)) => a.clone(),
                    _ => Vec::new(),
                };
                (data, items)
            } else {
                update_timeout_payload(ctx, started, err.to_string())
            }
        }
        _ => update_timeout_payload(
            ctx,
            started,
            format!("检查更新超时（超过 {} 分钟），已停止本次查询", t),
        ),
    }
}

fn cmd_update(a: &Args, ctx: &Ctx) -> Result<(Value, String, i32), String> {
    if a.flag("install") {
        let (_, items) = unwrap_envelope(
            "update-install",
            crate::sys::update::handle("update-install", &json!({ "All": true }), ctx),
        )?;
        let n = items.len();
        Ok((
            json!({ "Installed": n, "Items": items }),
            format!("已安装 {} 个更新。", n),
            0,
        ))
    } else {
        let timeout = a.int("timeout", 8);
        let (data, items) = update_pending(ctx, timeout);
        let error_text = field(&data, "Error");
        let count = items.len();
        let p = json!({
            "Items": items,
            "Error": error_text.clone(),
            "Seconds": data.get("Seconds").cloned().unwrap_or(json!(0)),
            "Auto": data.get("Auto").cloned().unwrap_or(Value::Null),
            "LastChange": field(&data, "LastChange"),
        });
        let mut text = format!(
            "待安装更新：{} 个 ｜ 检查用时 {} 秒",
            count,
            field(&p, "Seconds")
        );
        if !error_text.is_empty() {
            text = error_text;
        }
        Ok((p, text, 0))
    }
}

// ---------------------------------------------------------------- run

fn read_log_tail(path: &Path, max_lines: usize) -> String {
    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(_) => return String::new(),
    };
    let text = String::from_utf8_lossy(&bytes);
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
    lines.join("\r\n")
}

fn cmd_run(a: &Args, ctx: &Ctx) -> Result<(Value, String, i32), String> {
    if a.argv.len() < 2 {
        return Err("用法：scm run <actionId> [--set k=v ...]".to_string());
    }
    let id = a.argv[1].clone();
    let mut map = Map::new();
    let mut i = 0;
    while i < a.argv.len() {
        if a.argv[i].eq_ignore_ascii_case("--set") && i + 1 < a.argv.len() {
            let kv = &a.argv[i + 1];
            if let Some(ix) = kv.find('=') {
                if ix > 0 {
                    map.insert(kv[..ix].to_string(), Value::String(kv[ix + 1..].to_string()));
                }
            }
            i += 2;
        } else {
            i += 1;
        }
    }

    let tmp = std::env::temp_dir().join(format!("scm-cli-{}", random_hex8()));
    fs::create_dir_all(&tmp).map_err(|e| format!("创建临时目录失败：{}", e))?;
    let log_path = tmp.join("run.log");
    let log_str = log_path.to_string_lossy().into_owned();
    let job_id = format!("cli-{}", chrono::Local::now().format("%Y%m%d-%H%M%S-%3f"));
    let req = json!({
        "action": id.clone(),
        "args": Value::Object(map),
        "logFile": log_str,
        "jobId": job_id.clone(),
        "root": ctx.root_str(),
    });
    let started = crate::actions::start_action(&req);
    if started.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        let _ = fs::remove_dir_all(&tmp);
        return Err(value_text(started.get("message")));
    }
    let run_id = started
        .get("runId")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let exit_code = loop {
        let st = crate::actions::status_action(&run_id);
        if st.get("ok").and_then(|v| v.as_bool()) != Some(true) {
            let _ = fs::remove_dir_all(&tmp);
            return Err(value_text(st.get("message")));
        }
        if st.get("running").and_then(|v| v.as_bool()).unwrap_or(false) {
            std::thread::sleep(Duration::from_millis(30));
            continue;
        }
        break st.get("exitCode").and_then(|v| v.as_i64()).unwrap_or(-1) as i32;
    };
    let tail = read_log_tail(&log_path, 30);
    let _ = fs::remove_dir_all(&tmp);
    let data = json!({
        "ActionId": id,
        "JobId": job_id,
        "ExitCode": exit_code,
        "Log": tail,
    });
    let text = format!("动作 {} 结束，退出码 {}\r\n{}", id, exit_code, tail);
    let code = if exit_code != 0 { 1 } else { 0 };
    Ok((data, text, code))
}

// ---------------------------------------------------------------- tools

fn cmd_tools(a: &Args, ctx: &Ctx) -> Result<(Value, String, i32), String> {
    let sub = a.sub("list");
    if sub == "download" {
        if a.argv.len() < 3 {
            return Err("用法：scm tools download <id> [--source github|gitee]".to_string());
        }
        let id = a.argv[2].clone();
        let source = a.opt_default("source", "github");
        if !source.eq_ignore_ascii_case("github") && !source.eq_ignore_ascii_case("gitee") {
            return Err(validate_set("Source", &source, "github,gitee"));
        }
        let (data, _) = unwrap_envelope(
            "install",
            crate::plugins::handle("install", &json!({ "Id": id, "Source": source }), ctx),
        )?;
        let text = format!(
            "已下载 {} → {}",
            field(&data, "Id"),
            field(&data, "Path")
        );
        Ok((data, text, 0))
    } else {
        let (_, items) = unwrap_envelope(
            "list",
            crate::plugins::handle("list", &json!({}), ctx),
        )?;
        let text = join_lines(
            &items
                .iter()
                .map(|it| {
                    format!(
                        "{} {} {}",
                        pad(&field(it, "Id"), 12),
                        pad(&field(it, "LocalState"), 8),
                        field(it, "Branch")
                    )
                })
                .collect::<Vec<_>>(),
        );
        Ok((list_payload(items), text, 0))
    }
}

// ---------------------------------------------------------------- certs

fn cmd_certs(a: &Args, ctx: &Ctx) -> Result<(Value, String, i32), String> {
    let loc = a.opt_default("location", "My");
    let (_, items) = unwrap_envelope(
        "cert-list",
        crate::maint::handle("cert-list", &json!({ "Location": loc.clone() }), ctx),
    )?;
    let text = join_lines(
        &items
            .iter()
            .map(|it| {
                format!(
                    "{}  {}  {} 天  {}",
                    field(it, "NotAfter"),
                    field(it, "Subject"),
                    field(it, "DaysLeft"),
                    field(it, "Thumbprint")
                )
            })
            .collect::<Vec<_>>(),
    );
    let count = items.len();
    let data = json!({ "Location": loc, "Count": count, "Items": items });
    Ok((data, text, 0))
}

// ---------------------------------------------------------------- drivers

fn cmd_drivers(a: &Args, ctx: &Ctx) -> Result<(Value, String, i32), String> {
    let sub = a.sub("list");
    if sub == "problems" {
        let (_, items) = unwrap_envelope(
            "driver-problems",
            crate::maint::handle("driver-problems", &json!({}), ctx),
        )?;
        let text = join_lines(
            &items
                .iter()
                .map(|it| {
                    format!(
                        "{}  {}  code={}",
                        field(it, "Device"),
                        field(it, "Class"),
                        field(it, "Code")
                    )
                })
                .collect::<Vec<_>>(),
        );
        Ok((list_payload(items), text, 0))
    } else if sub == "disks" {
        let (_, items) = unwrap_envelope(
            "disk-health",
            crate::maint::handle("disk-health", &json!({}), ctx),
        )?;
        let text = join_lines(
            &items
                .iter()
                .map(|it| {
                    format!(
                        "{}  {}  {} GB  {}",
                        field(it, "Disk"),
                        field(it, "Media"),
                        field(it, "SizeGB"),
                        field(it, "Health")
                    )
                })
                .collect::<Vec<_>>(),
        );
        Ok((list_payload(items), text, 0))
    } else {
        let (_, items) = unwrap_envelope(
            "driver-list",
            crate::maint::handle("driver-list", &json!({}), ctx),
        )?;
        let text = join_lines(
            &items
                .iter()
                .map(|it| {
                    format!(
                        "{}  {}  {}",
                        field(it, "Device"),
                        field(it, "Version"),
                        field(it, "Status")
                    )
                })
                .collect::<Vec<_>>(),
        );
        Ok((list_payload(items), text, 0))
    }
}

// ---------------------------------------------------------------- startup

fn cmd_startup(a: &Args, ctx: &Ctx) -> Result<(Value, String, i32), String> {
    let sub = a.sub("list");
    if sub == "toggle" && a.argv.len() >= 4 {
        let id = a.argv[2].clone();
        let raw = a.argv[3].to_ascii_lowercase();
        let enabled = matches!(raw.as_str(), "on" | "enable" | "true" | "1");
        unwrap_envelope(
            "startup-toggle",
            crate::maint::handle(
                "startup-toggle",
                &json!({ "Id": id, "Enabled": enabled }),
                ctx,
            ),
        )?;
        let text = format!("启动项 {} → {}", id, if enabled { "启用" } else { "禁用" });
        Ok((json!({ "Id": id, "Enabled": enabled }), text, 0))
    } else {
        let (_, items) = unwrap_envelope(
            "startup-list",
            crate::maint::handle("startup-list", &json!({}), ctx),
        )?;
        let text = join_lines(
            &items
                .iter()
                .map(|it| {
                    format!(
                        "{} {} {}",
                        pad(&field(it, "Type"), 8),
                        pad(&field(it, "Name"), 30),
                        field(it, "Source")
                    )
                })
                .collect::<Vec<_>>(),
        );
        Ok((list_payload(items), text, 0))
    }
}

// ---------------------------------------------------------------- batch

fn cmd_batch(a: &Args, ctx: &Ctx) -> Result<(Value, String, i32), String> {
    let sub = a.sub("collect");
    let spec = a.opt_default("hosts", "");
    let (mode, args) = if sub == "exec" {
        (
            "exec",
            json!({
                "HostSpec": spec,
                "Command": a.opt_default("command", ""),
                "TimeoutSec": a.int("timeout", 120),
            }),
        )
    } else if sub == "install" {
        (
            "install",
            json!({
                "HostSpec": spec,
                "Package": a.opt_default("package", ""),
                "Manager": a.opt_default("manager", "choco"),
            }),
        )
    } else {
        ("collect", json!({ "HostSpec": spec }))
    };
    let (data, _) = unwrap_envelope(mode, crate::batch::handle(mode, &args, ctx))?;
    let text = format!(
        "任务 {}：成功 {} / 失败 {} / 共 {}",
        field(&data, "TaskId"),
        field(&data, "Succeeded"),
        field(&data, "Failed"),
        field(&data, "Total")
    );
    Ok((data, text, 0))
}

// ---------------------------------------------------------------- scripts

fn cmd_scripts(a: &Args, ctx: &Ctx) -> Result<(Value, String, i32), String> {
    let sub = a.sub("list");
    if sub == "run" && a.argv.len() >= 3 {
        let id = a.argv[2].clone();
        let (data, _) = unwrap_envelope(
            "run",
            crate::scripts::handle("run", &json!({ "Id": id }), ctx),
        )?;
        let text = field(&data, "Output");
        Ok((data, text, 0))
    } else {
        let (_, items) = unwrap_envelope(
            "list",
            crate::scripts::handle("list", &json!({}), ctx),
        )?;
        let text = join_lines(
            &items
                .iter()
                .map(|it| {
                    format!(
                        "{} {} {}",
                        pad(&field(it, "Id"), 20),
                        pad(&field(it, "Risk"), 8),
                        field(it, "Name")
                    )
                })
                .collect::<Vec<_>>(),
        );
        Ok((list_payload(items), text, 0))
    }
}

// ---------------------------------------------------------------- 测试

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_ctx(tag: &str) -> (Ctx, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("scm-cli-test-{}-{}", tag, random_hex8()));
        let _ = fs::create_dir_all(&dir);
        (Ctx::new(&dir.to_string_lossy()), dir)
    }

    fn run(args: &[&str], ctx: &Ctx) -> (i32, String) {
        let owned: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let mut buf: Vec<u8> = Vec::new();
        let code = run_cli_to(&owned, ctx, &mut buf);
        (code, String::from_utf8_lossy(&buf).into_owned())
    }

    #[test]
    fn help_text_and_json() {
        let (ctx, dir) = temp_ctx("help");
        let (code, out) = run(&["help"], &ctx);
        assert_eq!(code, 0);
        assert!(out.contains("Server Core Manager CLI"));
        assert!(out.contains("scm status"));
        assert!(out.starts_with("Server Core Manager CLI\r\n"));
        let (code, out) = run(&["help", "--json"], &ctx);
        assert_eq!(code, 0);
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["ok"], json!(true));
        assert_eq!(v["verb"], json!("help"));
        assert_eq!(v["data"]["Version"], json!("3.0"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_args_shows_help() {
        let (ctx, dir) = temp_ctx("noargs");
        let (code, out) = run(&[], &ctx);
        assert_eq!(code, 0);
        assert!(out.contains("Server Core Manager CLI"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_command_error() {
        let (ctx, dir) = temp_ctx("unknown");
        let (code, out) = run(&["Nope"], &ctx);
        assert_eq!(code, 1);
        assert_eq!(
            out.trim_end(),
            "ERROR: 未知命令：nope。运行 scm help 查看用法。"
        );
        let (code, out) = run(&["nope", "--json"], &ctx);
        assert_eq!(code, 1);
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["ok"], json!(false));
        assert_eq!(v["verb"], json!("nope"));
        assert!(v["error"].as_str().unwrap().contains("未知命令：nope"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_args_errors() {
        let (ctx, dir) = temp_ctx("missing");
        let (code, out) = run(&["run"], &ctx);
        assert_eq!(code, 1);
        assert!(out.contains("用法：scm run <actionId> [--set k=v ...]"));
        let (code, out) = run(&["tools", "download"], &ctx);
        assert_eq!(code, 1);
        assert!(out.contains("用法：scm tools download <id> [--source github|gitee]"));
        let (code, out) = run(&["tools", "download", "scterm", "--source", "foo"], &ctx);
        assert_eq!(code, 1);
        assert!(out.contains("ValidateSet"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_only_commands_json() {
        let (ctx, dir) = temp_ctx("ro");
        let cases: &[(&[&str], &str)] = &[
            (&["status", "--json"], "status"),
            (&["metrics", "--days", "7", "--json"], "metrics"),
            (&["alerts", "list", "--json"], "alerts"),
            (&["alerts", "history", "--max", "5", "--json"], "alerts"),
            (&["certs", "--json"], "certs"),
            (&["certs", "--location", "Root", "--json"], "certs"),
            (&["tools", "list", "--json"], "tools"),
            (&["scripts", "list", "--json"], "scripts"),
            (&["startup", "list", "--json"], "startup"),
            (&["drivers", "list", "--json"], "drivers"),
        ];
        for (args, verb) in cases {
            let (code, out) = run(args, &ctx);
            assert_eq!(code, 0, "args={:?} out={}", args, out);
            let v: Value = serde_json::from_str(&out)
                .unwrap_or_else(|e| panic!("args={:?} parse {} out={}", args, e, out));
            assert_eq!(v["ok"], json!(true), "args={:?} out={}", args, out);
            assert_eq!(v["verb"], json!(*verb), "args={:?}", args);
            assert!(v.get("data").is_some(), "args={:?}", args);
        }

        let (_, out) = run(&["status", "--json"], &ctx);
        let v: Value = serde_json::from_str(&out).unwrap();
        assert!(v["data"].get("Computer").is_some());
        assert!(v["data"].get("CpuPct").is_some());
        assert!(v["data"].get("UptimeHours").is_some());

        let (_, out) = run(&["metrics", "--days", "7", "--json"], &ctx);
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["data"]["Days"], json!(7));
        assert_eq!(v["data"]["Summary"]["Count"], json!(0));

        let (_, out) = run(&["alerts", "list", "--json"], &ctx);
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["data"]["Count"], json!(5));
        assert_eq!(v["data"]["Items"].as_array().unwrap().len(), 5);

        let (_, out) = run(&["tools", "list", "--json"], &ctx);
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["data"]["Count"], json!(3));

        let (_, out) = run(&["certs", "--json"], &ctx);
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["data"]["Location"], json!("My"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_only_text_outputs() {
        let (ctx, dir) = temp_ctx("text");
        let (code, out) = run(&["metrics", "--days", "7"], &ctx);
        assert_eq!(code, 0);
        assert!(out.starts_with("样本 0 条 ｜ CPU 平均 0% 峰值 0%"));
        let (code, out) = run(&["status"], &ctx);
        assert_eq!(code, 0);
        assert!(out.contains("计算机 : "));
        assert!(out.contains("CPU    : "));
        let (_, out) = run(&["alerts", "list"], &ctx);
        assert!(out.contains("cpu-high"));
        let (_, out) = run(&["tools", "list"], &ctx);
        assert!(out.contains("scterm"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_monitor_snapshot() {
        let (ctx, dir) = temp_ctx("run");
        let (code, out) = run(&["run", "monitor-snapshot", "--json"], &ctx);
        assert_eq!(code, 0, "out={}", out);
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["ok"], json!(true));
        assert_eq!(v["verb"], json!("run"));
        assert_eq!(v["data"]["ActionId"], json!("monitor-snapshot"));
        assert!(v["data"]["JobId"].as_str().unwrap().starts_with("cli-"));
        assert_eq!(v["data"]["ExitCode"], json!(0));
        assert!(v["data"]["Log"].as_str().unwrap().contains("动作执行完成"));

        // 任务记录与审计应已生成
        let tasks = ctx.state_dir().join("tasks");
        let mut found = false;
        if let Ok(rd) = fs::read_dir(&tasks) {
            for m in rd.flatten() {
                if let Ok(inner) = fs::read_dir(m.path()) {
                    for f in inner.flatten() {
                        let txt = fs::read_to_string(f.path()).unwrap_or_default();
                        if txt.contains("monitor-snapshot") {
                            found = true;
                        }
                    }
                }
            }
        }
        assert!(found, "任务记录未生成");
        assert!(ctx.state_dir().join("audit").exists(), "审计目录未生成");
        let _ = fs::remove_dir_all(&dir);
    }
}
