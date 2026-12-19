//! Run-GuiReadyBatch.ps1 与 lib\GuiReady.Batch.ps1 的 Rust 迁移。
//!
//! 目录布局：state\remote\batch-<taskId>.json（与 GuiReady.Remote.ps1 共用）。
//! 远程执行、SMB 上传下载复用 crate::remote 中的实现；本模块只负责批量模式与封套。

use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use regex::Regex;
use serde_json::{json, Value};

use crate::ctx::{now_roundtrip, Ctx};
use crate::remote;

// ---------------------------------------------------------------- 封套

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
    // 原 Write-BatchResult 在未传 -Items 时 `@($Items)` 得到 [null]
    json!({
        "Mode": mode,
        "Stamp": now_roundtrip(),
        "Error": msg,
        "Data": Value::Null,
        "Items": [Value::Null],
    })
}

// ---------------------------------------------------------------- 参数与取值

fn ps_str_value(v: &Value) -> String {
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
        Value::Array(a) => a
            .iter()
            .map(ps_str_value)
            .collect::<Vec<_>>()
            .join(" "),
        other => other.to_string(),
    }
}

fn field_str(v: &Value, key: &str) -> String {
    v.get(key).map(ps_str_value).unwrap_or_default()
}

fn ps_int_strict(v: &Value) -> Option<i64> {
    match v {
        Value::Null => Some(0),
        Value::Bool(b) => Some(if *b { 1 } else { 0 }),
        Value::Number(n) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|f| f.round() as i64)),
        Value::String(s) => {
            let t = s.trim();
            if let Ok(i) = t.parse::<i64>() {
                Some(i)
            } else {
                t.parse::<f64>().ok().map(|f| f.round() as i64)
            }
        }
        _ => None,
    }
}

fn field_int(v: &Value, key: &str) -> Option<i64> {
    match v.get(key) {
        None => Some(0),
        Some(x) => ps_int_strict(x),
    }
}

fn ps_double_value(v: &Value) -> f64 {
    match v {
        Value::Null => 0.0,
        Value::Bool(b) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        Value::String(s) => s.trim().parse::<f64>().unwrap_or(0.0),
        _ => 0.0,
    }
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

fn opt_value<'a>(args: &'a Value, key: &str) -> Option<&'a Value> {
    match args.get(key) {
        Some(Value::Null) | None => None,
        Some(v) => Some(v),
    }
}

/// Get-Opt 后接 `[string]`
fn opt_str(args: &Value, key: &str, default: &str) -> String {
    match opt_value(args, key) {
        Some(v) => ps_str_value(v),
        None => default.to_string(),
    }
}

/// Get-OptInt：`[int]::TryParse([string](Get-Opt $Name ''))`
fn opt_int(args: &Value, key: &str, default: i64) -> i64 {
    match opt_value(args, key) {
        Some(v) => {
            let s = ps_str_value(v);
            let t = s.trim();
            t.parse::<i64>().unwrap_or(default)
        }
        None => default,
    }
}

/// Get-OptBool：bool 原样，其余 `[string] -match '^(1|true|yes|on)$'`
fn opt_bool(args: &Value, key: &str, default: bool) -> bool {
    match opt_value(args, key) {
        None => default,
        Some(Value::Bool(b)) => *b,
        Some(v) => {
            let s = ps_str_value(v).to_ascii_lowercase();
            matches!(s.as_str(), "1" | "true" | "yes" | "on")
        }
    }
}

// ---------------------------------------------------------------- 批量历史

fn batch_dir(ctx: &Ctx) -> PathBuf {
    ctx.join("state\\remote")
}

fn batch_list_rows(ctx: &Ctx) -> Vec<Value> {
    let dir = batch_dir(ctx);
    let rd = match fs::read_dir(&dir) {
        Ok(r) => r,
        Err(_) => return Vec::new(),
    };
    let mut files: Vec<(SystemTime, String, PathBuf)> = Vec::new();
    for ent in rd.flatten() {
        let path = ent.path();
        let name = ent.file_name().to_string_lossy().into_owned();
        let meta = match ent.metadata() {
            Ok(m) => m,
            Err(_) => continue,
        };
        if !meta.is_file() {
            continue;
        }
        let lower = name.to_ascii_lowercase();
        if !(lower.starts_with("batch-") && lower.ends_with(".json")) {
            continue;
        }
        let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        files.push((modified, name, path));
    }
    // Sort-Object LastWriteTime -Descending
    files.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.to_ascii_lowercase().cmp(&a.1.to_ascii_lowercase()))
    });

    let mut rows = Vec::new();
    for (_, _, path) in files {
        let bytes = match fs::read(&path) {
            Ok(b) => b,
            Err(_) => continue,
        };
        let text = String::from_utf8_lossy(&bytes);
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        if text.trim().is_empty() {
            continue;
        }
        let b: Value = match serde_json::from_str(text) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let total = match field_int(&b, "Total") {
            Some(n) => n,
            None => continue,
        };
        let succeeded = match field_int(&b, "Succeeded") {
            Some(n) => n,
            None => continue,
        };
        let failed = match field_int(&b, "Failed") {
            Some(n) => n,
            None => continue,
        };
        let skipped = match field_int(&b, "Skipped") {
            Some(n) => n,
            None => continue,
        };
        rows.push(json!({
            "TaskId": field_str(&b, "TaskId"),
            "StartedAt": field_str(&b, "StartedAt"),
            "EndedAt": field_str(&b, "EndedAt"),
            "Command": field_str(&b, "Command"),
            "Total": total,
            "Succeeded": succeeded,
            "Failed": failed,
            "Skipped": skipped,
            "File": path.to_string_lossy(),
        }));
    }
    rows
}

// ---------------------------------------------------------------- 模式

fn mode_hosts(args: &Value, ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let _ = args;
    let items = remote::get_host_list(ctx);
    let data = json!({"Count": items.len()});
    Ok((data, items))
}

fn mode_list(args: &Value, ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let _ = args;
    let items = batch_list_rows(ctx);
    let data = json!({"Count": items.len()});
    Ok((data, items))
}

fn mode_last(args: &Value, ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let _ = args;
    let rows = batch_list_rows(ctx);
    let data = rows.into_iter().next().unwrap_or(Value::Null);
    // 原脚本：-Items @($d.Results)，行对象没有 Results 属性，得到 [null]
    Ok((data, vec![Value::Null]))
}

fn mode_exec(args: &Value, ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let spec = opt_str(args, "HostSpec", "");
    let command = opt_str(args, "Command", "");
    if command.is_empty() {
        return Err(
            "Cannot bind argument to parameter 'Command' because it is an empty string."
                .to_string(),
        );
    }
    let timeout = opt_int(args, "TimeoutSec", 120);
    let cont = opt_bool(args, "ContinueOnError", true);
    let b = remote::invoke_remote_batch(ctx, &spec, &command, timeout, cont, "", false)?;
    let items = b.results.clone();
    Ok((b.to_value(), items))
}

fn collect_command() -> String {
    [
        "$os = Get-CimInstance Win32_OperatingSystem",
        "$cpu = (Get-CimInstance Win32_Processor | Measure-Object -Property LoadPercentage -Average).Average",
        "$d = Get-CimInstance Win32_LogicalDisk -Filter \"DeviceID='C:'\"",
        "$mem = 0",
        "if ($os.TotalVisibleMemorySize -gt 0) { $mem = [Math]::Round(100 * ($os.TotalVisibleMemorySize - $os.FreePhysicalMemory) / $os.TotalVisibleMemorySize, 1) }",
        "[pscustomobject]@{",
        "    Host = $env:COMPUTERNAME",
        "    OS = [string]$os.Caption",
        "    Build = [string]$os.Version",
        "    CpuPct = [Math]::Round([double]$cpu, 1)",
        "    MemPct = $mem",
        "    DiskFreeGB = $(if ($d) { [Math]::Round([double]$d.FreeSpace / 1GB, 1) } else { 0 })",
        "    UptimeHours = [Math]::Round(((Get-Date) - $os.LastBootUpTime).TotalHours, 1)",
        "} | ConvertTo-Json -Compress",
    ]
    .join("\r\n")
}

fn mode_collect(args: &Value, ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let spec = opt_str(args, "HostSpec", "");
    let timeout = opt_int(args, "TimeoutSec", 90);
    let cmd = collect_command();
    let b = remote::invoke_remote_batch(ctx, &spec, &cmd, timeout, true, "", false)?;
    let mut rows: Vec<Value> = Vec::new();
    for r in &b.results {
        let name = field_str(r, "Name");
        let address = field_str(r, "Address");
        let status = field_str(r, "Status");
        let output = field_str(r, "Output");
        let error = field_str(r, "Error");
        let dur = r.get("DurationSec").cloned().unwrap_or(json!(0));

        let mut os = String::new();
        let mut build = String::new();
        let mut cpu = 0.0f64;
        let mut mem = 0.0f64;
        let mut disk = 0.0f64;
        let mut uptime = 0.0f64;
        // 与原脚本保持一致：原脚本这里判断的是 $r.Status -eq 'OK'
        if status == "OK" {
            if let Ok(o) = serde_json::from_str::<Value>(output.trim()) {
                os = field_str(&o, "OS");
                build = field_str(&o, "Build");
                cpu = o.get("CpuPct").map(ps_double_value).unwrap_or(0.0);
                mem = o.get("MemPct").map(ps_double_value).unwrap_or(0.0);
                disk = o.get("DiskFreeGB").map(ps_double_value).unwrap_or(0.0);
                uptime = o.get("UptimeHours").map(ps_double_value).unwrap_or(0.0);
            }
        }
        rows.push(json!({
            "Host": name,
            "Address": address,
            "Status": status,
            "OS": os,
            "Build": build,
            "CpuPct": num_json(cpu),
            "MemPct": num_json(mem),
            "DiskFreeGB": num_json(disk),
            "UptimeHours": num_json(uptime),
            "Output": output,
            "Error": error,
            "DurationSec": dur,
        }));
    }
    let data = json!({
        "TaskId": b.task_id,
        "Total": b.total,
        "Succeeded": b.succeeded,
        "Failed": b.failed,
        "Results": rows,
    });
    Ok((data, rows))
}

fn mode_upload(args: &Value, ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let spec = opt_str(args, "HostSpec", "");
    let local = opt_str(args, "LocalPath", "");
    if local.is_empty() {
        return Err(
            "Cannot bind argument to parameter 'LocalPath' because it is an empty string."
                .to_string(),
        );
    }
    let remote_path = opt_str(args, "RemotePath", "C:\\Windows\\Temp");
    let up = remote::send_batch_file(ctx, &spec, &local, &remote_path)?;
    let items = up.results.clone();
    Ok((up.to_value(), items))
}

fn mode_download(args: &Value, ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let spec = opt_str(args, "HostSpec", "");
    let remote_path = opt_str(args, "RemotePath", "");
    let out_dir = opt_str(args, "OutDir", "");
    if remote_path.is_empty() {
        return Err(
            "Cannot bind argument to parameter 'RemotePath' because it is an empty string."
                .to_string(),
        );
    }
    if out_dir.is_empty() {
        return Err(
            "Cannot bind argument to parameter 'OutDir' because it is an empty string."
                .to_string(),
        );
    }
    let d = remote::receive_batch_file(ctx, &spec, &remote_path, &out_dir)?;
    let items = d.results.clone();
    Ok((d.to_value(), items))
}

fn map_result_rows(results: &[Value]) -> Vec<Value> {
    results
        .iter()
        .map(|r| {
            json!({
                "Host": field_str(r, "Name"),
                "Address": field_str(r, "Address"),
                "Status": field_str(r, "Status"),
                "Output": field_str(r, "Output"),
                "Error": field_str(r, "Error"),
                "DurationSec": r.get("DurationSec").cloned().unwrap_or(json!(0)),
            })
        })
        .collect()
}

fn resolve_local_file(ctx: &Ctx, local: &str) -> Option<PathBuf> {
    if local.is_empty() {
        return None;
    }
    let p = PathBuf::from(local);
    if p.exists() {
        return Some(p);
    }
    let alt = ctx.root.join(local);
    if alt.exists() {
        return Some(alt);
    }
    None
}

fn mode_script(args: &Value, ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let spec = opt_str(args, "HostSpec", "");
    let local_script = opt_str(args, "LocalScript", "");
    if local_script.is_empty() {
        return Err(
            "Cannot bind argument to parameter 'LocalScript' because it is an empty string."
                .to_string(),
        );
    }
    let timeout = opt_int(args, "TimeoutSec", 300);
    if resolve_local_file(ctx, &local_script).is_none() {
        return Err(format!("脚本不存在：{}", local_script));
    }
    let leaf = Path::new(&local_script)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let name = format!("scm-{}", leaf);
    let up = remote::send_batch_file(ctx, &spec, &local_script, "C:\\Windows\\Temp")?;
    let remote_script = format!("C:\\Windows\\Temp\\{}", name);
    let command = format!("& '{}'", remote_script);
    let run = remote::invoke_remote_batch(ctx, &spec, &command, timeout, true, "", false)?;
    let rows = map_result_rows(&run.results);
    let data = json!({
        "TaskId": run.task_id,
        "Total": run.total,
        "Succeeded": run.succeeded,
        "Failed": run.failed,
        "Upload": up.to_value(),
        "Results": rows,
        "RemoteScript": remote_script,
    });
    Ok((data, rows))
}

fn mode_install(args: &Value, ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let spec = opt_str(args, "HostSpec", "");
    let package = opt_str(args, "Package", "");
    if package.is_empty() {
        return Err(
            "Cannot bind argument to parameter 'Package' because it is an empty string."
                .to_string(),
        );
    }
    let manager_raw = opt_str(args, "Manager", "choco");
    let ml = manager_raw.to_ascii_lowercase();
    if ml != "choco" && ml != "winget" {
        return Err(format!(
            "Cannot validate argument on parameter 'Manager'. The argument \"{}\" does not belong to the set \"choco,winget\" specified by the ValidateSet attribute. Supply an argument that is in the set and then try the command again.",
            manager_raw
        ));
    }
    let re = Regex::new(r"^[A-Za-z0-9._+-]+$").unwrap();
    if !re.is_match(&package) {
        return Err("包名只允许字母、数字、点、下划线、加号、减号。".to_string());
    }
    let timeout = opt_int(args, "TimeoutSec", 600);
    let cmd = if ml == "winget" {
        format!(
            "if (Get-Command winget -ErrorAction SilentlyContinue) {{ & winget install --id \"{}\" -e --silent --accept-package-agreements --accept-source-agreements; if ($LASTEXITCODE -ne 0) {{ throw (\"winget exit \" + $LASTEXITCODE) }} }} else {{ throw \"winget 未安装\" }}",
            package
        )
    } else {
        format!(
            "if (Get-Command choco -ErrorAction SilentlyContinue) {{ & choco install \"{}\" -y --no-progress; if ($LASTEXITCODE -ne 0) {{ throw (\"choco exit \" + $LASTEXITCODE) }} }} else {{ throw \"Chocolatey 未安装\" }}",
            package
        )
    };
    let b = remote::invoke_remote_batch(ctx, &spec, &cmd, timeout, true, "", false)?;
    let rows = map_result_rows(&b.results);
    let data = json!({
        "TaskId": b.task_id,
        "Total": b.total,
        "Succeeded": b.succeeded,
        "Failed": b.failed,
        "Results": rows,
        "Package": package,
        "Manager": manager_raw,
    });
    Ok((data, rows))
}

// ---------------------------------------------------------------- 入口

pub fn handle(mode: &str, args: &Value, ctx: &Ctx) -> Option<Value> {
    let res: Result<(Value, Vec<Value>), String> = match mode {
        "hosts" => mode_hosts(args, ctx),
        "list" => mode_list(args, ctx),
        "last" => mode_last(args, ctx),
        "exec" => mode_exec(args, ctx),
        "collect" => mode_collect(args, ctx),
        "upload" => mode_upload(args, ctx),
        "download" => mode_download(args, ctx),
        "script" => mode_script(args, ctx),
        "install" => mode_install(args, ctx),
        _ => return Some(err_envelope(mode, &format!("未知模式：{}", mode))),
    };
    Some(match res {
        Ok((data, items)) => ok_envelope(mode, data, items),
        Err(e) => err_envelope(mode, &e),
    })
}
