//! Run-GuiReadyOps.ps1：运维自动化（进程守护 / 计划任务 / 目录备份 / 端口巡检 / 下载队列）
//!
//! 对应 lib\GuiReady.Ops.ps1 与 ui\OpsPage.cs。
//! 状态统一落在 state\ops\ops.json；定时任务交给 Windows 计划任务（ScmOps-*），
//! 计划任务通过 Task Scheduler XML + schtasks 注册（2008 R2 起可用，不依赖 ScheduledTasks 模块）；
//! 下载队列使用 BITS COM 接口；端口巡检用 TCP 连接 + netstat 属主查询。

use std::ffi::c_void;
use std::fs;
use std::io::Write;
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, NaiveDate, NaiveDateTime};
use regex::Regex;
use serde_json::{json, Value};

use crate::ctx::{ensure_dir, now_roundtrip, read_json_file, write_text_utf8_no_bom, Ctx};
use crate::sys::firewall::com;
use scm_sys::process::run;
use scm_sys::time::LocalDateTime;
use scm_sys::{from_wide, is_admin, to_wide};

use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Com::{
    CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
    TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
};

pub fn handle(mode: &str, args: &Value, ctx: &Ctx) -> Option<Value> {
    let res: Result<(Value, Vec<Value>), String> = match mode {
        "list" => ops_list(mode, ctx),
        "guard-add" => guard_add(mode, args, ctx),
        "guard-remove" => guard_remove(mode, args, ctx),
        "guard-toggle" => guard_toggle(mode, args, ctx),
        "guard-check" => guard_check(mode, args, ctx),
        "plan-add" => plan_add(mode, args, ctx),
        "plan-remove" => plan_remove(mode, args, ctx),
        "plan-toggle" => plan_toggle(mode, args, ctx),
        "plan-run" => plan_run(mode, args, ctx),
        "backup-add" => backup_add(mode, args, ctx),
        "backup-run" => backup_run(mode, args, ctx),
        "backup-remove" => backup_remove(mode, args, ctx),
        "patrol-add" => patrol_add(mode, args, ctx),
        "patrol-run" => patrol_run(mode, args, ctx),
        "patrol-remove" => patrol_remove(mode, args, ctx),
        "download-add" => download_add(mode, args, ctx),
        "download-action" => download_action(mode, args, ctx),
        _ => Err(format!("unknown mode: {}", mode)),
    };
    Some(match res {
        Ok((data, items)) => ok_envelope(mode, data, items),
        Err(msg) => err_envelope(mode, &msg),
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

// ---------------------------------------------------------------- 通用工具

fn write_log(ctx: &Ctx, message: &str, level: &str) {
    let now = LocalDateTime::now();
    let dir = ctx.logs_dir();
    let _ = ensure_dir(&dir);
    let path = dir.join(format!(
        "ops-{:04}{:02}{:02}.log",
        now.year, now.month, now.day
    ));
    let line = format!(
        "[{:02}:{:02}:{:02}] [{}] {}\r\n",
        now.hour, now.minute, now.second, level, message
    );
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = f.write_all(line.as_bytes());
    }
}

fn opt_str(args: &Value, key: &str, default: &str) -> String {
    match args.get(key) {
        None | Some(Value::Null) => default.to_string(),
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

fn opt_int(args: &Value, key: &str, default: i64) -> i64 {
    match args.get(key) {
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().filter(|f| f.fract() == 0.0).map(|f| f as i64))
            .unwrap_or(default),
        Some(Value::String(s)) => s.trim().parse::<i64>().unwrap_or(default),
        Some(Value::Bool(b)) => {
            if *b {
                1
            } else {
                default
            }
        }
        _ => default,
    }
}

/// PowerShell `[bool](Get-Opt ...)`：非空字符串、非零数字、true 都算真
fn ps_bool(args: &Value, key: &str, default: bool) -> bool {
    match args.get(key) {
        None | Some(Value::Null) => default,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().map(|x| x != 0.0).unwrap_or(false),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

fn val_string(v: Option<&Value>, default: &str) -> String {
    match v {
        None | Some(Value::Null) => default.to_string(),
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

fn val_int(v: Option<&Value>, default: i64) -> i64 {
    match v {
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

fn val_truthy(v: Option<&Value>, default: bool) -> bool {
    match v {
        None | Some(Value::Null) => default,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().map(|x| x != 0.0).unwrap_or(false),
        Some(Value::String(s)) => {
            let t = s.trim().to_ascii_lowercase();
            !t.is_empty() && t != "false" && t != "0"
        }
        Some(Value::Array(a)) => !a.is_empty(),
        Some(_) => true,
    }
}

fn vstr(v: &Value, key: &str, default: &str) -> String {
    val_string(v.get(key), default)
}

fn vi64(v: &Value, key: &str, default: i64) -> i64 {
    val_int(v.get(key), default)
}

fn vbool(v: &Value, key: &str, default: bool) -> bool {
    val_truthy(v.get(key), default)
}

fn set_field(entry: &mut Value, key: &str, val: Value) {
    if let Value::Object(m) = entry {
        m.insert(key.to_string(), val);
    }
}

fn id_eq(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

fn find_id(arr: &[Value], id: &str) -> Option<usize> {
    arr.iter()
        .position(|e| id_eq(&vstr(e, "Id", ""), id))
}

fn get_full_path(input: &str) -> Option<String> {
    use windows_sys::Win32::Storage::FileSystem::GetFullPathNameW;
    if input.trim().is_empty() {
        return None;
    }
    let w = to_wide(&input.replace('/', "\\"));
    unsafe {
        let needed = GetFullPathNameW(w.as_ptr(), 0, std::ptr::null_mut(), std::ptr::null_mut());
        if needed == 0 {
            return None;
        }
        let mut buf = vec![0u16; needed as usize + 1];
        let n = GetFullPathNameW(
            w.as_ptr(),
            buf.len() as u32,
            buf.as_mut_ptr(),
            std::ptr::null_mut(),
        );
        if n == 0 {
            return None;
        }
        Some(from_wide(&buf))
    }
}

fn system_root() -> String {
    std::env::var("SystemRoot")
        .or_else(|_| std::env::var("windir"))
        .unwrap_or_else(|_| "C:\\Windows".to_string())
}

fn system32_tool(name: &str) -> String {
    let p = Path::new(&system_root()).join("System32").join(name);
    if p.exists() {
        p.to_string_lossy().into_owned()
    } else {
        name.to_string()
    }
}

fn computer_name() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_default()
}

fn now_stamp() -> String {
    let t = LocalDateTime::now();
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        t.year, t.month, t.day, t.hour, t.minute, t.second
    )
}

fn naive_from_ldt(t: &LocalDateTime) -> Option<NaiveDateTime> {
    NaiveDate::from_ymd_opt(t.year as i32, t.month as u32, t.day as u32)?
        .and_hms_opt(t.hour as u32, t.minute as u32, t.second as u32)
}

fn now_naive() -> Option<NaiveDateTime> {
    naive_from_ldt(&LocalDateTime::now())
}

fn parse_dt_local(s: &str) -> Option<NaiveDateTime> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(t) {
        return Some(dt.with_timezone(&Local).naive_local());
    }
    for fmt in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%dT%H:%M:%S"] {
        if let Ok(nd) = NaiveDateTime::parse_from_str(t, fmt) {
            return Some(nd);
        }
    }
    None
}

fn future_roundtrip(seconds: i64) -> String {
    let dt = Local::now() + chrono::Duration::seconds(seconds);
    dt.format("%Y-%m-%dT%H:%M:%S%.7f%:z").to_string()
}

fn approx_with(v: f64, scale: f64) -> Value {
    let r = (v * scale).round() / scale;
    if r.fract() == 0.0 {
        json!(r as i64)
    } else {
        json!(r)
    }
}

fn new_ops_id(prefix: &str) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    const CHARS: &[u8] = b"abcdefghijkmnpqrstuvwxyz23456789";
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut x = nanos
        ^ ((std::process::id() as u64) << 32)
        ^ SEQ.fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed);
    let mut suffix = String::new();
    for _ in 0..6 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        suffix.push(CHARS[(x % CHARS.len() as u64) as usize] as char);
    }
    format!("{}-{}", prefix, suffix)
}

fn random_hex(len: usize) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut x = nanos
        ^ ((std::process::id() as u64) << 32)
        ^ SEQ.fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed);
    let mut out = String::new();
    while out.len() < len {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        out.push_str(&format!("{:016x}", x));
    }
    out.truncate(len);
    out
}

// ---------------------------------------------------------------- ops.json 存储

struct OpsStore {
    guard: Vec<Value>,
    plans: Vec<Value>,
    backups: Vec<Value>,
    patrols: Vec<Value>,
    downloads: Vec<Value>,
}

impl Default for OpsStore {
    fn default() -> Self {
        Self {
            guard: Vec::new(),
            plans: Vec::new(),
            backups: Vec::new(),
            patrols: Vec::new(),
            downloads: Vec::new(),
        }
    }
}

fn ops_root(ctx: &Ctx) -> PathBuf {
    ctx.join("state\\ops")
}

fn ops_store_path(ctx: &Ctx) -> PathBuf {
    ops_root(ctx).join("ops.json")
}

fn list_from_value(v: Option<&Value>) -> Vec<Value> {
    match v {
        Some(Value::Array(a)) => a.iter().filter(|x| x.is_object()).cloned().collect(),
        Some(obj @ Value::Object(_)) => vec![obj.clone()],
        _ => Vec::new(),
    }
}

fn load_store(ctx: &Ctx) -> OpsStore {
    let mut store = OpsStore::default();
    let p = ops_store_path(ctx);
    let j = match read_json_file(&p) {
        Some(v) => v,
        None => return store,
    };
    if !j.is_object() {
        return store;
    }
    store.guard = list_from_value(j.get("Guard"));
    store.plans = list_from_value(j.get("Plans"));
    store.backups = list_from_value(j.get("Backups"));
    store.patrols = list_from_value(j.get("Patrols"));
    store.downloads = list_from_value(j.get("Downloads"));
    store
}

fn save_store(ctx: &Ctx, store: &OpsStore) -> Result<(), String> {
    let dir = ops_root(ctx);
    ensure_dir(&dir).map_err(|e| format!("保存运维配置失败：{}", e))?;
    let v = json!({
        "Version": 1,
        "Guard": store.guard,
        "Plans": store.plans,
        "Backups": store.backups,
        "Patrols": store.patrols,
        "Downloads": store.downloads,
    });
    let text = serde_json::to_string_pretty(&v)
        .map_err(|e| format!("保存运维配置失败：{}", e))?;
    let p = ops_store_path(ctx);
    let tmp = PathBuf::from(format!("{}.tmp", p.to_string_lossy()));
    write_text_utf8_no_bom(&tmp, &text).map_err(|e| format!("保存运维配置失败：{}", e))?;
    if fs::rename(&tmp, &p).is_err() {
        let _ = fs::remove_file(&p);
        if let Err(e) = fs::rename(&tmp, &p) {
            let _ = fs::remove_file(&tmp);
            return Err(format!("保存运维配置失败：{}", e));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- 计划任务 COM / XML

fn open_task_service() -> Result<com::Dispatch, String> {
    let svc = com::create_instance(&com::CLSID_SCHEDULE, &com::IID_IDISPATCH)?;
    if svc.call("Connect", Vec::new()).is_err() {
        svc.call(
            "Connect",
            vec![
                com::Var::missing(),
                com::Var::missing(),
                com::Var::missing(),
                com::Var::missing(),
            ],
        )?;
    }
    Ok(svc)
}

fn task_state_num_name(n: i32) -> &'static str {
    match n {
        1 => "Disabled",
        2 => "Queued",
        3 => "Ready",
        4 => "Running",
        _ => "Unknown",
    }
}

/// 对应 Get-GuiReadyOpsTaskState：找不到或服务不可用返回空字符串
fn task_state_string(task_name: &str) -> String {
    if task_name.is_empty() {
        return String::new();
    }
    let _com = com::ComGuard::init();
    let svc = match open_task_service() {
        Ok(s) => s,
        Err(_) => return String::new(),
    };
    let root = match svc
        .call("GetFolder", vec![com::Var::bstr("\\")])
        .and_then(|v| v.into_dispatch())
    {
        Ok(r) => r,
        Err(_) => return String::new(),
    };
    let task = match root
        .call("GetTask", vec![com::Var::bstr(task_name)])
        .and_then(|v| v.into_dispatch())
    {
        Ok(t) => t,
        Err(_) => return String::new(),
    };
    let n = task.get("State").and_then(|v| v.as_i32()).unwrap_or(0);
    task_state_num_name(n).to_string()
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn current_user_name() -> String {
    let user = std::env::var("USERNAME").unwrap_or_default();
    let domain = std::env::var("USERDOMAIN").unwrap_or_default();
    if domain.is_empty() || user.contains('\\') {
        user
    } else {
        format!("{}\\{}", domain, user)
    }
}

fn canonical_weekday(s: &str) -> &'static str {
    let t = s.trim();
    let days = [
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
        "Sunday",
    ];
    let take = t.chars().count().min(3);
    for d in days {
        if t.eq_ignore_ascii_case(d) {
            return d;
        }
        let prefix: String = d.chars().take(take).collect();
        if prefix.eq_ignore_ascii_case(t) {
            return d;
        }
    }
    "Monday"
}

fn build_ops_task_xml(
    task_name: &str,
    schedule: &str,
    interval_min: i64,
    time: &str,
    weekday: &str,
    run_as: &str,
    command: &str,
    arg_line: &str,
) -> Result<String, String> {
    let sch = schedule.to_ascii_lowercase();
    let t = {
        let raw = time.trim();
        if raw.is_empty() {
            "03:00".to_string()
        } else {
            raw.to_string()
        }
    };
    let trigger = if sch == "daily" {
        format!(
            "<CalendarTrigger><StartBoundary>2020-01-01T{}:00</StartBoundary><Enabled>true</Enabled><ScheduleByDay><DaysInterval>1</DaysInterval></ScheduleByDay></CalendarTrigger>",
            t
        )
    } else if sch == "weekly" {
        let day = canonical_weekday(weekday);
        format!(
            "<CalendarTrigger><StartBoundary>2020-01-01T{}:00</StartBoundary><Enabled>true</Enabled><ScheduleByWeek><WeeksInterval>1</WeeksInterval><DaysOfWeek><{}/></DaysOfWeek></ScheduleByWeek></CalendarTrigger>",
            t, day
        )
    } else if sch == "interval" {
        let every = if interval_min < 1 { 5 } else { interval_min };
        format!(
            "<CalendarTrigger><StartBoundary>2020-01-01T00:00:00</StartBoundary><Enabled>true</Enabled><Repetition><Interval>PT{}M</Interval><Duration>P1D</Duration><StopAtDurationEnd>false</StopAtDurationEnd></Repetition><ScheduleByDay><DaysInterval>1</DaysInterval></ScheduleByDay></CalendarTrigger>",
            every
        )
    } else {
        return Err(format!("不支持的计划频率：{}", schedule));
    };
    let (user, logon_type) = if run_as.eq_ignore_ascii_case("system") {
        ("S-1-5-18".to_string(), "ServiceAccount")
    } else if run_as.eq_ignore_ascii_case("user") {
        (current_user_name(), "InteractiveToken")
    } else {
        return Err(format!("不支持的运行身份：{}", run_as));
    };
    Ok(format!(
        "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\r\n\
<Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\r\n\
  <RegistrationInfo><Author>SCM</Author><Description>{}</Description></RegistrationInfo>\r\n\
  <Triggers>{}</Triggers>\r\n\
  <Principals><Principal id=\"Author\"><UserId>{}</UserId><LogonType>{}</LogonType><RunLevel>HighestAvailable</RunLevel></Principal></Principals>\r\n\
  <Settings>\r\n\
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>\r\n\
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>\r\n\
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>\r\n\
    <AllowHardTerminate>true</AllowHardTerminate>\r\n\
    <StartWhenAvailable>true</StartWhenAvailable>\r\n\
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>\r\n\
    <IdleSettings><StopOnIdleEnd>false</StopOnIdleEnd><RestartOnIdle>false</RestartOnIdle></IdleSettings>\r\n\
    <AllowStartOnDemand>true</AllowStartOnDemand>\r\n\
    <Enabled>true</Enabled>\r\n\
    <Hidden>false</Hidden>\r\n\
    <RunOnlyIfIdle>false</RunOnlyIfIdle>\r\n\
    <WakeToRun>false</WakeToRun>\r\n\
    <ExecutionTimeLimit>PT60M</ExecutionTimeLimit>\r\n\
    <Priority>7</Priority>\r\n\
  </Settings>\r\n\
  <Actions Context=\"Author\"><Exec><Command>{}</Command><Arguments>{}</Arguments></Exec></Actions>\r\n\
</Task>\r\n",
        xml_escape(&format!("SCM 运维自动化：{}", task_name)),
        trigger,
        xml_escape(&user),
        logon_type,
        xml_escape(command),
        xml_escape(arg_line),
    ))
}

fn register_task_via_xml(task_name: &str, xml: &str) -> Result<(), String> {
    let tmp = std::env::temp_dir().join(format!(
        "scm-ops-task-{}-{}.xml",
        std::process::id(),
        random_hex(8)
    ));
    let mut bytes = vec![0xFFu8, 0xFEu8];
    for u in xml.encode_utf16() {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    fs::write(&tmp, &bytes).map_err(|e| format!("写入任务 XML 失败：{}", e))?;
    let tmp_str = tmp.to_string_lossy().into_owned();
    let out = run(
        &system32_tool("schtasks.exe"),
        &["/Create", "/TN", task_name, "/XML", &tmp_str, "/F"],
        None,
        60000,
    );
    let _ = fs::remove_file(&tmp);
    if out.timed_out {
        return Err("注册计划任务超时".to_string());
    }
    if out.code == Some(0) {
        Ok(())
    } else {
        let msg = out.combined();
        let code = out
            .code
            .map(|c| c.to_string())
            .unwrap_or_else(|| "未知".to_string());
        if msg.trim().is_empty() {
            Err(format!("退出码 {}", code))
        } else {
            Err(msg.trim().to_string())
        }
    }
}

fn register_ops_task(
    ctx: &Ctx,
    task_name: &str,
    mode: &str,
    id: &str,
    schedule: &str,
    interval_min: i64,
    time: &str,
    weekday: &str,
    run_as: &str,
    dry_run: bool,
) -> Result<(), String> {
    let sch = schedule.to_ascii_lowercase();
    if sch != "interval" && sch != "daily" && sch != "weekly" {
        return Err(format!("不支持的计划频率：{}", schedule));
    }
    if !run_as.eq_ignore_ascii_case("user") && !run_as.eq_ignore_ascii_case("system") {
        return Err(format!("不支持的运行身份：{}", run_as));
    }
    let scm = ctx.root.join("scm.exe");
    if !scm.is_file() {
        return Err(format!("找不到 scm.exe：{}", scm.to_string_lossy()));
    }
    let scm_str = scm.to_string_lossy().into_owned();
    let arg_line = format!(
        "run-mode \"gui\\Run-GuiReadyOps.ps1\" {} Id={}",
        mode, id
    );
    if dry_run {
        write_log(
            ctx,
            &format!(
                "[预览] 将注册计划任务 {}（{}，{}）：\"{}\" {}",
                task_name, schedule, run_as, scm_str, arg_line
            ),
            "DRY",
        );
        return Ok(());
    }
    let xml = build_ops_task_xml(
        task_name,
        schedule,
        interval_min,
        time,
        weekday,
        run_as,
        &scm_str,
        &arg_line,
    )?;
    if let Err(e) = register_task_via_xml(task_name, &xml) {
        if e.to_ascii_lowercase().contains("access is denied") || e.contains("拒绝访问") {
            return Err(format!(
                "注册计划任务失败：权限不足。创建「{}」需要管理员权限，请以管理员身份重开本工具。",
                task_name
            ));
        }
        return Err(format!("注册计划任务失败：{}", e));
    }
    if task_state_string(task_name).is_empty() {
        return Err(format!(
            "计划任务 {} 没有注册成功（任务计划程序服务可能不可用）",
            task_name
        ));
    }
    let who = if run_as.eq_ignore_ascii_case("system") {
        "SYSTEM".to_string()
    } else {
        current_user_name()
    };
    write_log(
        ctx,
        &format!("已注册计划任务 {}（{}）", task_name, who),
        "OK",
    );
    Ok(())
}

fn unregister_ops_task(ctx: &Ctx, task_name: &str, dry_run: bool) {
    if task_name.is_empty() {
        return;
    }
    if dry_run {
        write_log(ctx, &format!("[预览] 将删除计划任务 {}", task_name), "DRY");
        return;
    }
    let out = run(
        &system32_tool("schtasks.exe"),
        &["/Delete", "/TN", task_name, "/F"],
        None,
        30000,
    );
    if out.timed_out || out.code != Some(0) {
        let msg = if out.timed_out {
            "超时".to_string()
        } else {
            out.combined()
        };
        write_log(
            ctx,
            &format!(
                "删除计划任务 {} 失败（可能本来就不存在）：{}",
                task_name,
                msg.trim()
            ),
            "WARN",
        );
    } else {
        write_log(ctx, &format!("已删除计划任务 {}", task_name), "OK");
    }
}

fn set_ops_task_enabled(ctx: &Ctx, task_name: &str, enabled: bool, dry_run: bool) -> Result<(), String> {
    if dry_run {
        write_log(
            ctx,
            &format!(
                "[预览] 计划任务 {} 将设为 {}",
                task_name,
                if enabled { "启用" } else { "暂停" }
            ),
            "DRY",
        );
        return Ok(());
    }
    let out = run(
        &system32_tool("schtasks.exe"),
        &[
            "/Change",
            "/TN",
            task_name,
            if enabled { "/ENABLE" } else { "/DISABLE" },
        ],
        None,
        30000,
    );
    if out.timed_out {
        return Err("改计划任务状态失败：超时".to_string());
    }
    if out.code == Some(0) {
        Ok(())
    } else {
        Err(format!("改计划任务状态失败：{}", out.combined().trim()))
    }
}

// ---------------------------------------------------------------- 进程守护

fn process_image_path(pid: u32) -> String {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h == 0 {
            return String::new();
        }
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len);
        CloseHandle(h);
        if ok == 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..len as usize])
    }
}

struct ProcEntry {
    pid: u32,
    exe_name: String,
}

fn list_all_processes() -> Vec<ProcEntry> {
    let mut out = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE || snap == 0 {
            return out;
        }
        let mut pe: PROCESSENTRY32W = std::mem::zeroed();
        pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap, &mut pe);
        while ok != 0 {
            let pid = pe.th32ProcessID;
            let exe_name = from_wide(&pe.szExeFile);
            out.push(ProcEntry { pid, exe_name });
            pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            ok = Process32NextW(snap, &mut pe);
        }
        CloseHandle(snap);
    }
    out
}

fn process_name_by_pid(pid: u32) -> String {
    let path = process_image_path(pid);
    if !path.is_empty() {
        if let Some(stem) = Path::new(&path).file_stem() {
            let s = stem.to_string_lossy().into_owned();
            if !s.is_empty() {
                return s;
            }
        }
    }
    for p in list_all_processes() {
        if p.pid == pid {
            let n = p.exe_name;
            if n.to_ascii_lowercase().ends_with(".exe") {
                return n[..n.len() - 4].to_string();
            }
            if !n.is_empty() {
                return n;
            }
        }
    }
    format!("PID {}", pid)
}

struct GuardProc {
    pid: u32,
    path: String,
}

fn guard_process_matches(exe: &str) -> Vec<GuardProc> {
    let leaf = Path::new(exe)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    if leaf.is_empty() {
        return Vec::new();
    }
    let want_exe = format!("{}.exe", leaf).to_lowercase();
    let mut procs: Vec<GuardProc> = Vec::new();
    for p in list_all_processes() {
        if p.exe_name.to_lowercase() == want_exe {
            let path = process_image_path(p.pid);
            procs.push(GuardProc { pid: p.pid, path });
        }
    }
    if procs.is_empty() {
        return procs;
    }
    let want = get_full_path(exe).unwrap_or_else(|| exe.to_string());
    let want_norm = want.trim_end_matches('\\').to_lowercase();
    let hit: Vec<GuardProc> = procs
        .iter()
        .filter(|p| {
            !p.path.is_empty() && p.path.trim_end_matches('\\').to_lowercase() == want_norm
        })
        .map(|p| GuardProc {
            pid: p.pid,
            path: p.path.clone(),
        })
        .collect();
    if !hit.is_empty() {
        hit
    } else {
        procs
    }
}

fn guard_add(_mode: &str, args: &Value, ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let name = opt_str(args, "Name", "守护项");
    let exe = opt_str(args, "Exe", "");
    let extra_args = opt_str(args, "Args", "");
    let workdir_in = opt_str(args, "WorkDir", "");
    let interval_min = opt_int(args, "IntervalMin", 1);
    let delay_sec = opt_int(args, "DelaySec", 15);
    let run_as = opt_str(args, "RunAs", "user");
    let dry_run = ps_bool(args, "DryRun", false);
    if name.is_empty() {
        return Err("参数 Name 不能为空".to_string());
    }
    let full = get_full_path(&exe).unwrap_or_else(|| exe.clone());
    if full.is_empty() || !Path::new(&full).exists() {
        return Err(format!("找不到要守护的程序：{}", exe));
    }
    let workdir = if workdir_in.is_empty() {
        Path::new(&full)
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default()
    } else {
        workdir_in
    };
    let id = new_ops_id("guard");
    let task = format!("ScmOps-Guard-{}", id);
    register_ops_task(
        ctx,
        &task,
        "guard-check",
        &id,
        "interval",
        interval_min,
        "03:00",
        "Monday",
        &run_as,
        dry_run,
    )?;
    let entry = json!({
        "Id": id,
        "Name": name,
        "Exe": full,
        "Args": extra_args,
        "WorkDir": workdir,
        "IntervalMin": interval_min,
        "DelaySec": delay_sec,
        "RunAs": if run_as.eq_ignore_ascii_case("system") { "system" } else { "user" },
        "Enabled": true,
        "CreatedAt": now_roundtrip(),
        "LastCheck": "",
        "LastAction": "",
        "Failures": 0,
        "NextAttempt": "",
    });
    if !dry_run {
        let mut store = load_store(ctx);
        store.guard.push(entry.clone());
        save_store(ctx, &store)?;
        write_log(
            ctx,
            &format!(
                "守护已添加：{} → {}（每 {} 分钟检查，{} 秒退避）",
                name, full, interval_min, delay_sec
            ),
            "OK",
        );
    } else {
        write_log(
            ctx,
            &format!(
                "[预览] 将添加守护：{} → {}（每 {} 分钟检查，{} 秒退避）",
                name, full, interval_min, delay_sec
            ),
            "DRY",
        );
    }
    let data = json!({
        "Id": entry["Id"],
        "Name": entry["Name"],
        "Exe": entry["Exe"],
    });
    Ok((data, Vec::new()))
}

fn guard_remove(_mode: &str, args: &Value, ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let id = opt_str(args, "Id", "");
    let dry_run = ps_bool(args, "DryRun", false);
    if id.is_empty() {
        return Err("缺少参数：Id".to_string());
    }
    let mut store = load_store(ctx);
    let idx = match find_id(&store.guard, &id) {
        Some(i) => i,
        None => return Err(format!("没有编号为 {} 的守护", id)),
    };
    let task = format!("ScmOps-Guard-{}", vstr(&store.guard[idx], "Id", &id));
    unregister_ops_task(ctx, &task, dry_run);
    if dry_run {
        return Ok((json!({ "Id": id }), Vec::new()));
    }
    let name = vstr(&store.guard[idx], "Name", "");
    store.guard.remove(idx);
    save_store(ctx, &store)?;
    write_log(ctx, &format!("守护已删除：{}", name), "OK");
    Ok((json!({ "Id": id }), Vec::new()))
}

fn guard_toggle(_mode: &str, args: &Value, ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let id = opt_str(args, "Id", "");
    let enabled = ps_bool(args, "Enabled", true);
    let dry_run = ps_bool(args, "DryRun", false);
    if id.is_empty() {
        return Err("缺少参数：Id".to_string());
    }
    let mut store = load_store(ctx);
    let idx = match find_id(&store.guard, &id) {
        Some(i) => i,
        None => return Err(format!("没有编号为 {} 的守护", id)),
    };
    let task = format!("ScmOps-Guard-{}", vstr(&store.guard[idx], "Id", &id));
    set_ops_task_enabled(ctx, &task, enabled, dry_run)?;
    if dry_run {
        return Ok((json!({ "Id": id, "Enabled": enabled }), Vec::new()));
    }
    let name = vstr(&store.guard[idx], "Name", "");
    set_field(&mut store.guard[idx], "Enabled", json!(enabled));
    save_store(ctx, &store)?;
    write_log(
        ctx,
        &format!("守护 {} 已{}", name, if enabled { "启用" } else { "暂停" }),
        "OK",
    );
    Ok((json!({ "Id": id, "Enabled": enabled }), Vec::new()))
}

fn guard_check(_mode: &str, args: &Value, ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let id = opt_str(args, "Id", "");
    let dry_run = ps_bool(args, "DryRun", false);
    let mut store = load_store(ctx);
    let targets: Vec<usize> = if id.is_empty() {
        (0..store.guard.len()).collect()
    } else {
        match find_id(&store.guard, &id) {
            Some(i) => vec![i],
            None => return Err(format!("没有编号为 {} 的守护", id)),
        }
    };
    let mut results: Vec<Value> = Vec::new();
    for idx in targets {
        let g_id = vstr(&store.guard[idx], "Id", "");
        let g_name = vstr(&store.guard[idx], "Name", "");
        let g_exe = vstr(&store.guard[idx], "Exe", "");
        let g_args = vstr(&store.guard[idx], "Args", "");
        let g_workdir = vstr(&store.guard[idx], "WorkDir", "");
        let delay_sec = vi64(&store.guard[idx], "DelaySec", 15);
        let at = now_roundtrip();
        let procs = guard_process_matches(&g_exe);
        let mut running = false;
        let mut action = "none".to_string();
        let mut message = String::new();
        let mut new_failures: Option<i64> = None;
        let mut clear_failures = false;
        let mut new_next_attempt: Option<String> = None;
        let mut clear_next_attempt = false;

        if !procs.is_empty() {
            running = true;
            action = "running".to_string();
            message = format!("进程在运行（PID {}）", procs[0].pid);
            clear_failures = true;
            clear_next_attempt = true;
        } else {
            let next_raw = vstr(&store.guard[idx], "NextAttempt", "");
            let next = parse_dt_local(&next_raw);
            let now_nd = now_naive();
            let in_backoff = match (next, now_nd) {
                (Some(n), Some(now)) => now < n,
                _ => false,
            };
            if in_backoff {
                let n = next.unwrap();
                action = "backoff".to_string();
                message = format!("退避中，下次 {}", n.format("%H:%M:%S"));
            } else if dry_run {
                action = "dry".to_string();
                message = format!("[预览] 进程不在，将启动 {}", g_exe);
            } else {
                let exe_path = if Path::new(&g_exe).exists() {
                    g_exe.clone()
                } else {
                    get_full_path(&g_exe).unwrap_or_else(|| g_exe.clone())
                };
                let mut cmd = std::process::Command::new(&exe_path);
                if !g_args.trim().is_empty() {
                    use std::os::windows::process::CommandExt;
                    cmd.raw_arg(&g_args);
                }
                if !g_workdir.is_empty() && Path::new(&g_workdir).exists() {
                    cmd.current_dir(&g_workdir);
                }
                match cmd.spawn() {
                    Ok(child) => {
                        let _ = child.id();
                        action = "started".to_string();
                        message = "进程不在，已重新拉起".to_string();
                        clear_failures = true;
                        clear_next_attempt = true;
                        write_log(
                            ctx,
                            &format!("守护 {}：进程不在，已启动 {}", g_name, g_exe),
                            "OK",
                        );
                    }
                    Err(e) => {
                        let old_failures = vi64(&store.guard[idx], "Failures", 0);
                        let failures = old_failures + 1;
                        let delay = if delay_sec <= 0 { 15 } else { delay_sec };
                        let power = (failures - 1).clamp(0, 5) as u32;
                        let backoff = ((delay as f64) * 2f64.powi(power as i32))
                            .floor()
                            .min(300.0) as i64;
                        new_next_attempt = Some(future_roundtrip(backoff));
                        new_failures = Some(failures);
                        action = "failed".to_string();
                        message = format!(
                            "启动失败（第 {} 次），{} 秒后再试：{}",
                            failures, backoff, e
                        );
                        write_log(ctx, &format!("守护 {}：{}", g_name, message), "ERROR");
                    }
                }
            }
        }

        {
            let g = &mut store.guard[idx];
            set_field(g, "LastCheck", json!(at));
            set_field(g, "LastAction", json!(action));
            if clear_failures {
                set_field(g, "Failures", json!(0));
            } else if let Some(f) = new_failures {
                set_field(g, "Failures", json!(f));
            }
            if clear_next_attempt {
                set_field(g, "NextAttempt", json!(""));
            } else if let Some(na) = &new_next_attempt {
                set_field(g, "NextAttempt", json!(na));
            }
        }
        results.push(json!({
            "Id": g_id,
            "Name": g_name,
            "Running": running,
            "Action": action,
            "Message": message,
            "At": at,
        }));
    }
    if !dry_run {
        save_store(ctx, &store)?;
    }
    let data = json!({ "Checked": results.len() });
    Ok((data, results))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ops_task_xml_uses_scm_command() {
        let xml = build_ops_task_xml(
            "ScmOps-Guard-g1",
            "interval",
            1,
            "03:00",
            "Monday",
            "system",
            "C:\\root\\scm.exe",
            "run-mode \"gui\\Run-GuiReadyOps.ps1\" guard-check Id=g1",
        )
        .unwrap();
        assert!(xml.contains("<Command>C:\\root\\scm.exe</Command>"));
        assert!(xml.contains("run-mode"));
        assert!(!xml.contains("powershell"));
    }
}

// ---------------------------------------------------------------- 计划任务（动作链）

fn split_plan_chain(chain: &str) -> Vec<String> {
    let re = Regex::new(r"[;,\r\n]+").unwrap();
    re.split(chain)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

fn plan_add(_mode: &str, args: &Value, ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let name = opt_str(args, "Name", "计划任务");
    let chain_raw = opt_str(args, "Chain", "");
    let schedule = opt_str(args, "Schedule", "interval");
    let interval_min = opt_int(args, "IntervalMin", 60);
    let time = opt_str(args, "Time", "03:00");
    let weekday = opt_str(args, "Weekday", "Monday");
    let run_as = opt_str(args, "RunAs", "user");
    let dry_run = ps_bool(args, "DryRun", false);
    if name.is_empty() {
        return Err("参数 Name 不能为空".to_string());
    }
    let chain_list = split_plan_chain(&chain_raw);
    if chain_list.is_empty() {
        return Err("动作链是空的：至少填一个动作 Id（用 ; 分隔）".to_string());
    }
    let id = new_ops_id("plan");
    let task = format!("ScmOps-Plan-{}", id);
    register_ops_task(
        ctx,
        &task,
        "plan-run",
        &id,
        &schedule,
        interval_min,
        &time,
        &weekday,
        &run_as,
        dry_run,
    )?;
    let chain_join = chain_list.join(";");
    let entry = json!({
        "Id": id,
        "Name": name,
        "Chain": chain_join,
        "Schedule": schedule,
        "IntervalMin": interval_min,
        "Time": time,
        "Weekday": weekday,
        "RunAs": if run_as.eq_ignore_ascii_case("system") { "system" } else { "user" },
        "Enabled": true,
        "CreatedAt": now_roundtrip(),
        "LastRun": "",
        "LastResult": "",
    });
    if !dry_run {
        let mut store = load_store(ctx);
        store.plans.push(entry.clone());
        save_store(ctx, &store)?;
        write_log(
            ctx,
            &format!(
                "计划已添加：{}（{}，动作链 {}）",
                name,
                schedule,
                chain_list.join(" → ")
            ),
            "OK",
        );
    } else {
        write_log(
            ctx,
            &format!(
                "[预览] 将添加计划：{}（{}，动作链 {}）",
                name,
                schedule,
                chain_list.join(" → ")
            ),
            "DRY",
        );
    }
    let data = json!({
        "Id": entry["Id"],
        "Name": entry["Name"],
        "Chain": entry["Chain"],
    });
    Ok((data, Vec::new()))
}

fn plan_remove(_mode: &str, args: &Value, ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let id = opt_str(args, "Id", "");
    let dry_run = ps_bool(args, "DryRun", false);
    if id.is_empty() {
        return Err("缺少参数：Id".to_string());
    }
    let mut store = load_store(ctx);
    let idx = match find_id(&store.plans, &id) {
        Some(i) => i,
        None => return Err(format!("没有编号为 {} 的计划", id)),
    };
    let task = format!("ScmOps-Plan-{}", vstr(&store.plans[idx], "Id", &id));
    unregister_ops_task(ctx, &task, dry_run);
    if dry_run {
        return Ok((json!({ "Id": id }), Vec::new()));
    }
    let name = vstr(&store.plans[idx], "Name", "");
    store.plans.remove(idx);
    save_store(ctx, &store)?;
    write_log(ctx, &format!("计划已删除：{}", name), "OK");
    Ok((json!({ "Id": id }), Vec::new()))
}

fn plan_toggle(_mode: &str, args: &Value, ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let id = opt_str(args, "Id", "");
    let enabled = ps_bool(args, "Enabled", true);
    let dry_run = ps_bool(args, "DryRun", false);
    if id.is_empty() {
        return Err("缺少参数：Id".to_string());
    }
    let mut store = load_store(ctx);
    let idx = match find_id(&store.plans, &id) {
        Some(i) => i,
        None => return Err(format!("没有编号为 {} 的计划", id)),
    };
    let task = format!("ScmOps-Plan-{}", vstr(&store.plans[idx], "Id", &id));
    set_ops_task_enabled(ctx, &task, enabled, dry_run)?;
    if dry_run {
        return Ok((json!({ "Id": id, "Enabled": enabled }), Vec::new()));
    }
    set_field(&mut store.plans[idx], "Enabled", json!(enabled));
    save_store(ctx, &store)?;
    Ok((json!({ "Id": id, "Enabled": enabled }), Vec::new()))
}

fn plan_run(_mode: &str, args: &Value, ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let id = opt_str(args, "Id", "");
    let dry_run = ps_bool(args, "DryRun", false);
    if id.is_empty() {
        return Err("缺少参数：Id".to_string());
    }
    let mut store = load_store(ctx);
    let idx = match find_id(&store.plans, &id) {
        Some(i) => i,
        None => return Err(format!("没有编号为 {} 的计划", id)),
    };
    let plan_id = vstr(&store.plans[idx], "Id", &id);
    let plan_name = vstr(&store.plans[idx], "Name", "");
    let chain = split_plan_chain(&vstr(&store.plans[idx], "Chain", ""));
    if dry_run {
        write_log(
            ctx,
            &format!("[预览] 计划 {} 将依次执行：{}", plan_name, chain.join(" → ")),
            "DRY",
        );
        return Ok((Value::Null, Vec::new()));
    }
    let log_path = ctx
        .logs_dir()
        .join(format!("ops-plan-{}.log", plan_id));
    let _ = ensure_dir(&ctx.logs_dir());
    let logger = crate::actions::Logger::open_append(&log_path);
    write_log(
        ctx,
        &format!("计划 {} 开始：{}", plan_name, chain.join(" → ")),
        "STEP",
    );
    let mut ok = 0i64;
    let mut fail = 0i64;
    for aid in &chain {
        write_log(ctx, &format!("→ 动作 {}", aid), "STEP");
        logger.step(&format!("执行动作 {}", aid));
        match crate::actions::run_action(aid, &json!({}), ctx, &logger) {
            Ok(()) => {
                ok += 1;
                logger.ok(&format!("动作 {} 成功", aid));
            }
            Err(e) => {
                fail += 1;
                logger.error(&format!("动作 {} 失败：{}", aid, e));
                write_log(ctx, &format!("动作 {} 失败：{}", aid, e), "ERROR");
            }
        }
    }
    let last_run = now_roundtrip();
    let last_result = format!("成功 {} / 失败 {}", ok, fail);
    set_field(&mut store.plans[idx], "LastRun", json!(last_run));
    set_field(&mut store.plans[idx], "LastResult", json!(last_result));
    save_store(ctx, &store)?;
    write_log(
        ctx,
        &format!("计划 {} 结束：{}", plan_name, last_result),
        if fail == 0 { "OK" } else { "WARN" },
    );
    let data = json!({
        "Id": plan_id,
        "Ok": ok,
        "Failed": fail,
        "LastRun": last_run,
    });
    Ok((data, Vec::new()))
}

// ---------------------------------------------------------------- 目录备份

fn safe_backup_name(text: &str) -> String {
    let mut s = String::new();
    for c in text.chars() {
        if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
            s.push('_');
        } else {
            s.push(c);
        }
    }
    let re = Regex::new(r"\s+").unwrap();
    let s = re.replace_all(&s, "-").into_owned();
    if s.is_empty() {
        "backup".to_string()
    } else {
        s
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    if src.is_file() {
        if let Some(parent) = dst.parent() {
            ensure_dir(parent).map_err(|e| e.to_string())?;
        }
        fs::copy(src, dst).map_err(|e| format!("复制失败：{}", e))?;
        return Ok(());
    }
    ensure_dir(dst).map_err(|e| format!("创建目录失败：{}", e))?;
    let rd = fs::read_dir(src).map_err(|e| format!("读取目录失败：{}", e))?;
    for ent in rd.flatten() {
        let from = ent.path();
        let to = dst.join(ent.file_name());
        if from.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else {
            fs::copy(&from, &to).map_err(|e| format!("复制失败：{}", e))?;
        }
    }
    Ok(())
}

fn write_zip_dir(src_dir: &Path, zip_path: &Path) -> Result<(), String> {
    let file = fs::File::create(zip_path).map_err(|e| format!("创建压缩包失败：{}", e))?;
    let mut zw = zip::ZipWriter::new(file);
    let opts = zip::write::FileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    let mut stack: Vec<(PathBuf, String)> = vec![(src_dir.to_path_buf(), String::new())];
    while let Some((cur, rel)) = stack.pop() {
        let rd = match fs::read_dir(&cur) {
            Ok(r) => r,
            Err(_) => continue,
        };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for ent in entries {
            let p = ent.path();
            let name = ent.file_name().to_string_lossy().into_owned();
            let child_rel = if rel.is_empty() {
                name
            } else {
                format!("{}/{}", rel, name)
            };
            if p.is_dir() {
                let _ = zw.add_directory(child_rel.clone(), opts);
                stack.push((p, child_rel));
            } else if p.is_file() {
                let data = match fs::read(&p) {
                    Ok(d) => d,
                    Err(_) => continue,
                };
                zw.start_file(child_rel, opts)
                    .map_err(|e| format!("写入压缩包失败：{}", e))?;
                zw.write_all(&data)
                    .map_err(|e| format!("写入压缩包失败：{}", e))?;
            }
        }
    }
    zw.finish().map_err(|e| format!("写入压缩包失败：{}", e))?;
    Ok(())
}

fn backup_add(_mode: &str, args: &Value, ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let name = opt_str(args, "Name", "目录备份");
    let source = opt_str(args, "Source", "");
    let target = opt_str(args, "Target", "");
    let mode = opt_str(args, "BackupMode", "zip");
    let mut keep = opt_int(args, "Keep", 3);
    let time = opt_str(args, "Time", "02:00");
    let run_as = opt_str(args, "RunAs", "user");
    let dry_run = ps_bool(args, "DryRun", false);
    if name.is_empty() {
        return Err("参数 Name 不能为空".to_string());
    }
    let ml = mode.to_ascii_lowercase();
    if ml != "zip" && ml != "copy" {
        return Err(format!("不支持的备份方式：{}", mode));
    }
    if !Path::new(&source).exists() {
        return Err(format!("源目录不存在：{}", source));
    }
    let src = get_full_path(&source).unwrap_or_else(|| source.clone());
    let dst = match get_full_path(&target) {
        Some(v) => v,
        None => return Err(format!("目标目录不合法：{}", target)),
    };
    let src_trim = src.trim_end_matches('\\');
    let dst_trim = dst.trim_end_matches('\\');
    if dst_trim.eq_ignore_ascii_case(src_trim) {
        return Err("目标目录不能和源目录相同".to_string());
    }
    let src_prefix = format!("{}\\", src_trim.to_lowercase());
    if dst.to_lowercase().starts_with(&src_prefix) {
        return Err("目标目录不能放在源目录里面（会把备份本身也打包进去）".to_string());
    }
    if keep < 1 {
        keep = 1;
    }
    let id = new_ops_id("bak");
    let task = format!("ScmOps-Backup-{}", id);
    register_ops_task(
        ctx,
        &task,
        "backup-run",
        &id,
        "daily",
        5,
        &time,
        "Monday",
        &run_as,
        dry_run,
    )?;
    let entry = json!({
        "Id": id,
        "Name": name,
        "Source": src,
        "Target": dst,
        "Mode": mode,
        "Keep": keep,
        "Time": time,
        "RunAs": if run_as.eq_ignore_ascii_case("system") { "system" } else { "user" },
        "Enabled": true,
        "CreatedAt": now_roundtrip(),
        "LastRun": "",
        "LastResult": "",
        "LastFile": "",
    });
    if !dry_run {
        let mut store = load_store(ctx);
        store.backups.push(entry.clone());
        save_store(ctx, &store)?;
        write_log(
            ctx,
            &format!(
                "备份任务已添加：{} → {}（每天 {}，保留 {} 份）",
                src, dst, time, keep
            ),
            "OK",
        );
    } else {
        write_log(
            ctx,
            &format!(
                "[预览] 将添加备份任务：{} → {}（每天 {}，保留 {} 份）",
                src, dst, time, keep
            ),
            "DRY",
        );
    }
    let data = json!({
        "Id": entry["Id"],
        "Name": entry["Name"],
        "Target": entry["Target"],
    });
    Ok((data, Vec::new()))
}

fn backup_run(_mode: &str, args: &Value, ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let id = opt_str(args, "Id", "");
    let dry_run = ps_bool(args, "DryRun", false);
    if id.is_empty() {
        return Err("缺少参数：Id".to_string());
    }
    let mut store = load_store(ctx);
    let idx = match find_id(&store.backups, &id) {
        Some(i) => i,
        None => return Err(format!("没有编号为 {} 的备份任务", id)),
    };
    let job_id = vstr(&store.backups[idx], "Id", &id);
    let job_name = vstr(&store.backups[idx], "Name", "");
    let source = vstr(&store.backups[idx], "Source", "");
    let target = vstr(&store.backups[idx], "Target", "");
    let mode = vstr(&store.backups[idx], "Mode", "zip");
    let keep = vi64(&store.backups[idx], "Keep", 3);
    if !Path::new(&source).exists() {
        return Err(format!("源目录不存在：{}", source));
    }
    let safe = safe_backup_name(&job_name);
    let stamp = now_stamp();
    if dry_run {
        write_log(
            ctx,
            &format!(
                "[预览] 将把 {} 备份到 {}（{}，保留 {} 份）",
                source, target, mode, keep
            ),
            "DRY",
        );
        return Ok((Value::Null, Vec::new()));
    }
    let target_path = Path::new(&target);
    if !target_path.exists() {
        ensure_dir(target_path).map_err(|e| format!("创建备份目录失败：{}", e))?;
    }
    let file_path: PathBuf;
    if mode.eq_ignore_ascii_case("copy") {
        let dest = target_path.join(format!("{}-{}", safe, stamp));
        copy_dir_recursive(Path::new(&source), &dest)?;
        file_path = dest;
    } else {
        let dest = target_path.join(format!("{}-{}.zip", safe, stamp));
        write_zip_dir(Path::new(&source), &dest)?;
        file_path = dest;
    }
    let file = file_path.to_string_lossy().into_owned();
    write_log(ctx, &format!("备份完成：{}", file), "OK");

    // 保留策略
    let mut candidates: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    let prefix = format!("{}-", safe.to_lowercase());
    if let Ok(rd) = fs::read_dir(target_path) {
        for ent in rd.flatten() {
            let p = ent.path();
            let name_l = p
                .file_name()
                .map(|s| s.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            let matched = if mode.eq_ignore_ascii_case("copy") {
                name_l.starts_with(&prefix)
            } else {
                name_l.starts_with(&prefix) && name_l.ends_with(".zip")
            };
            if !matched {
                continue;
            }
            let md = fs::symlink_metadata(&p).ok();
            let mtime = md
                .as_ref()
                .and_then(|m| m.modified().ok())
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            candidates.push((mtime, p));
        }
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0));
    let skip = std::cmp::max(0, keep) as usize;
    let to_remove: Vec<PathBuf> = candidates.into_iter().skip(skip).map(|(_, p)| p).collect();
    let old_count = to_remove.len() as i64;
    for p in &to_remove {
        let res = if p.is_dir() {
            fs::remove_dir_all(p)
        } else {
            fs::remove_file(p)
        };
        match res {
            Ok(()) => write_log(
                ctx,
                &format!(
                    "已清理旧备份：{}",
                    p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
                ),
                "INFO",
            ),
            Err(e) => write_log(
                ctx,
                &format!(
                    "清理旧备份失败 {}：{}",
                    p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
                    e
                ),
                "WARN",
            ),
        }
    }

    let last_run = now_roundtrip();
    let size = fs::metadata(&file_path).map(|m| m.len()).unwrap_or(0);
    let size_mb = round_to(size as f64 / 1048576.0, 1);
    let file_name = file_path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let last_result = format!(
        "{}（{} MB，清理 {} 份）",
        file_name,
        fmt_round(size as f64 / 1048576.0, 1),
        old_count
    );
    set_field(&mut store.backups[idx], "LastRun", json!(last_run));
    set_field(&mut store.backups[idx], "LastFile", json!(file));
    set_field(&mut store.backups[idx], "LastResult", json!(last_result));
    save_store(ctx, &store)?;
    let data = json!({
        "Id": job_id,
        "File": file,
        "SizeMB": approx_with(size_mb, 10.0),
        "Removed": old_count,
    });
    Ok((data, Vec::new()))
}

fn backup_remove(_mode: &str, args: &Value, ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let id = opt_str(args, "Id", "");
    let dry_run = ps_bool(args, "DryRun", false);
    if id.is_empty() {
        return Err("缺少参数：Id".to_string());
    }
    let mut store = load_store(ctx);
    let idx = match find_id(&store.backups, &id) {
        Some(i) => i,
        None => return Err(format!("没有编号为 {} 的备份任务", id)),
    };
    let task = format!("ScmOps-Backup-{}", vstr(&store.backups[idx], "Id", &id));
    unregister_ops_task(ctx, &task, dry_run);
    if dry_run {
        return Ok((json!({ "Id": id }), Vec::new()));
    }
    let name = vstr(&store.backups[idx], "Name", "");
    store.backups.remove(idx);
    save_store(ctx, &store)?;
    write_log(ctx, &format!("备份任务已删除：{}", name), "OK");
    Ok((json!({ "Id": id }), Vec::new()))
}

// ---------------------------------------------------------------- 端口巡检

fn parse_ports_list(raw: &str) -> Result<Vec<i64>, String> {
    let re = Regex::new(r"[;,\s]+").unwrap();
    let mut list = Vec::new();
    for one in re.split(raw) {
        let t = one.trim();
        if t.is_empty() {
            continue;
        }
        let n = match t.parse::<i64>() {
            Ok(n) => n,
            Err(_) => return Err(format!("端口不合法：{}", t)),
        };
        if !(1..=65535).contains(&n) {
            return Err(format!("端口不合法：{}", t));
        }
        list.push(n);
    }
    if list.is_empty() {
        return Err("至少填一个端口".to_string());
    }
    Ok(list)
}

fn test_tcp_port(host: &str, port: i64, timeout_ms: i64) -> (bool, i64, String) {
    let start = Instant::now();
    let timeout = Duration::from_millis(std::cmp::max(1, timeout_ms) as u64);
    let addrs: Vec<SocketAddr> = match (host, port as u16).to_socket_addrs() {
        Ok(it) => it.collect(),
        Err(e) => {
            return (
                false,
                start.elapsed().as_millis() as i64,
                e.to_string(),
            );
        }
    };
    if addrs.is_empty() {
        return (
            false,
            start.elapsed().as_millis() as i64,
            "无法解析主机".to_string(),
        );
    }
    let mut last_err = String::new();
    for addr in addrs {
        let elapsed = start.elapsed();
        if elapsed >= timeout {
            return (false, timeout_ms, "连接超时".to_string());
        }
        let remain = timeout.saturating_sub(elapsed);
        match TcpStream::connect_timeout(&addr, remain) {
            Ok(_) => {
                return (true, start.elapsed().as_millis() as i64, String::new());
            }
            Err(e) => {
                let timed_out = e.kind() == std::io::ErrorKind::TimedOut
                    || start.elapsed() >= timeout;
                if timed_out {
                    return (false, timeout_ms, "连接超时".to_string());
                }
                last_err = e.to_string();
            }
        }
    }
    (false, start.elapsed().as_millis() as i64, last_err)
}

fn find_listener_pid(port: i64) -> Option<u32> {
    let out = run(
        &system32_tool("netstat.exe"),
        &["-ano", "-p", "tcp"],
        None,
        15000,
    );
    if out.timed_out {
        return None;
    }
    let re = Regex::new(r"^\s*TCP\s+(\S+):(\d+)\s+\S+\s+\S+\s+(\d+)\s*$").unwrap();
    for line in out.stdout.lines() {
        if let Some(c) = re.captures(line) {
            let lp = c.get(2).and_then(|m| m.as_str().parse::<i64>().ok()).unwrap_or(-1);
            if lp == port {
                if let Some(pid) = c.get(3).and_then(|m| m.as_str().parse::<u32>().ok()) {
                    return Some(pid);
                }
            }
        }
    }
    None
}

fn port_owner(port: i64) -> String {
    match find_listener_pid(port) {
        Some(pid) => process_name_by_pid(pid),
        None => String::new(),
    }
}

fn patrol_add(_mode: &str, args: &Value, ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let name = opt_str(args, "Name", "端口巡检");
    let host = opt_str(args, "Host", "127.0.0.1");
    let ports_raw = opt_str(args, "Ports", "");
    let timeout_ms = opt_int(args, "TimeoutMs", 1500);
    let dry_run = ps_bool(args, "DryRun", false);
    if name.is_empty() {
        return Err("参数 Name 不能为空".to_string());
    }
    let list = parse_ports_list(&ports_raw)?;
    let ports_str = list
        .iter()
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join(",");
    let id = new_ops_id("port");
    let entry = json!({
        "Id": id,
        "Name": name,
        "Host": host,
        "Ports": ports_str,
        "TimeoutMs": timeout_ms,
        "CreatedAt": now_roundtrip(),
        "LastRun": "",
        "LastSummary": "",
    });
    if !dry_run {
        let mut store = load_store(ctx);
        store.patrols.push(entry.clone());
        save_store(ctx, &store)?;
        write_log(
            ctx,
            &format!("巡检目标已添加：{} → {}:{}", name, host, ports_str),
            "OK",
        );
    } else {
        write_log(
            ctx,
            &format!("[预览] 将添加巡检目标：{} → {}:{}", name, host, ports_str),
            "DRY",
        );
    }
    let data = json!({
        "Id": entry["Id"],
        "Name": entry["Name"],
        "Ports": entry["Ports"],
    });
    Ok((data, Vec::new()))
}

fn patrol_run(_mode: &str, args: &Value, ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let id = opt_str(args, "Id", "");
    let dry_run = ps_bool(args, "DryRun", false);
    if id.is_empty() {
        return Err("缺少参数：Id".to_string());
    }
    let mut store = load_store(ctx);
    let idx = match find_id(&store.patrols, &id) {
        Some(i) => i,
        None => return Err(format!("没有编号为 {} 的巡检目标", id)),
    };
    let host = vstr(&store.patrols[idx], "Host", "");
    let ports_raw = vstr(&store.patrols[idx], "Ports", "");
    let ports: Vec<i64> = ports_raw
        .split(',')
        .filter_map(|s| s.trim().parse::<i64>().ok())
        .filter(|n| *n > 0)
        .collect();
    let timeout = {
        let t = vi64(&store.patrols[idx], "TimeoutMs", 0);
        if t < 200 {
            1500
        } else {
            t
        }
    };
    let local_names = [
        "127.0.0.1".to_string(),
        "localhost".to_string(),
        ".".to_string(),
        computer_name(),
    ];
    let is_local = local_names.iter().any(|n| n.eq_ignore_ascii_case(&host));
    let mut rows: Vec<Value> = Vec::new();
    let mut open = 0i64;
    for p in &ports {
        if dry_run {
            rows.push(json!({
                "Port": *p,
                "Open": Value::Null,
                "Ms": 0,
                "Note": "[预览] 未连接",
                "Owner": "",
            }));
            continue;
        }
        let (is_open, ms, err) = test_tcp_port(&host, *p, timeout);
        let owner = if is_local { port_owner(*p) } else { String::new() };
        if is_open {
            open += 1;
        }
        let mut note = if is_open {
            "开放".to_string()
        } else {
            "不通".to_string()
        };
        if !is_open && !err.is_empty() {
            note = format!("不通（{}）", err);
        }
        rows.push(json!({
            "Port": *p,
            "Open": is_open,
            "Ms": ms,
            "Note": note,
            "Owner": owner,
        }));
        write_log(
            ctx,
            &format!(
                "  {}:{} → {} {}ms {}",
                host, p, note, ms, owner
            ),
            if is_open { "OK" } else { "WARN" },
        );
    }
    if !dry_run {
        let last_run = now_roundtrip();
        let summary = format!("{}/{} 开放", open, ports.len());
        set_field(&mut store.patrols[idx], "LastRun", json!(last_run));
        set_field(&mut store.patrols[idx], "LastSummary", json!(summary));
        save_store(ctx, &store)?;
    }
    let data = json!({ "Checked": rows.len() });
    Ok((data, rows))
}

fn patrol_remove(_mode: &str, args: &Value, ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let id = opt_str(args, "Id", "");
    let dry_run = ps_bool(args, "DryRun", false);
    if id.is_empty() {
        return Err("缺少参数：Id".to_string());
    }
    let mut store = load_store(ctx);
    let idx = match find_id(&store.patrols, &id) {
        Some(i) => i,
        None => return Err(format!("没有编号为 {} 的巡检目标", id)),
    };
    if dry_run {
        write_log(
            ctx,
            &format!("[预览] 将删除巡检目标 {}", vstr(&store.patrols[idx], "Name", "")),
            "DRY",
        );
        return Ok((json!({ "Id": id }), Vec::new()));
    }
    let name = vstr(&store.patrols[idx], "Name", "");
    store.patrols.remove(idx);
    save_store(ctx, &store)?;
    write_log(ctx, &format!("巡检目标已删除：{}", name), "OK");
    Ok((json!({ "Id": id }), Vec::new()))
}

// ---------------------------------------------------------------- BITS 下载队列

mod bits {
    use super::*;

    const fn guid(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> GUID {
        GUID {
            data1: d1,
            data2: d2,
            data3: d3,
            data4: d4,
        }
    }

    const CLSID_BITS_MANAGER: GUID = guid(
        0x4991D34B,
        0x80A1,
        0x4291,
        [0x83, 0xB6, 0x33, 0x28, 0x36, 0x6B, 0x90, 0x97],
    );
    const IID_IBITS_MANAGER: GUID = guid(
        0x5CE34C0D,
        0x0DC9,
        0x4C1F,
        [0x89, 0x7C, 0xDA, 0xA1, 0xB7, 0x8C, 0xEE, 0x7C],
    );

    type Ptr = *mut c_void;

    unsafe fn func_at<F: Copy>(ptr: Ptr, idx: usize) -> F {
        let vtbl = *(ptr as *const *const Ptr);
        let fp = *vtbl.add(idx);
        std::mem::transmute_copy(&fp)
    }

    unsafe fn com_release(ptr: Ptr) {
        if !ptr.is_null() {
            let f: unsafe extern "system" fn(Ptr) -> u32 = func_at(ptr, 2);
            let _ = f(ptr);
        }
    }

    struct ComPtr(Ptr);
    impl Drop for ComPtr {
        fn drop(&mut self) {
            unsafe {
                com_release(self.0);
            }
        }
    }

    #[repr(C)]
    struct JobProgress {
        bytes_transferred: u64,
        bytes_total: u64,
        files_transferred: u32,
        files_total: u32,
    }

    pub struct JobInfo {
        pub state: String,
        pub transferred: u64,
        pub total: u64,
        pub error_text: String,
    }

    pub enum ActionErr {
        NotFound,
        Failed(String),
    }

    fn wide_from_ptr(p: *const u16) -> String {
        if p.is_null() {
            return String::new();
        }
        let mut len = 0usize;
        unsafe {
            while len < 4096 && *p.add(len) != 0 {
                len += 1;
            }
            if len == 0 {
                return String::new();
            }
            String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
        }
    }

    fn state_name(n: i32) -> String {
        match n {
            0 => "Queued".to_string(),
            1 => "Connecting".to_string(),
            2 => "Transferring".to_string(),
            3 => "Suspended".to_string(),
            4 => "Error".to_string(),
            5 => "TransientError".to_string(),
            6 => "Transferred".to_string(),
            7 => "Acknowledged".to_string(),
            8 => "Cancelled".to_string(),
            other => other.to_string(),
        }
    }

    fn parse_guid(raw: &str) -> Option<GUID> {
        let s = raw.trim().trim_matches(|c| c == '{' || c == '}');
        let parts: Vec<&str> = s.split('-').collect();
        if parts.len() != 5
            || parts[0].len() != 8
            || parts[1].len() != 4
            || parts[2].len() != 4
            || parts[3].len() != 4
            || parts[4].len() != 12
        {
            return None;
        }
        let d1 = u32::from_str_radix(parts[0], 16).ok()?;
        let d2 = u16::from_str_radix(parts[1], 16).ok()?;
        let d3 = u16::from_str_radix(parts[2], 16).ok()?;
        let mut data4 = [0u8; 8];
        for i in 0..2 {
            data4[i] = u8::from_str_radix(&parts[3][i * 2..i * 2 + 2], 16).ok()?;
        }
        for i in 0..6 {
            data4[2 + i] = u8::from_str_radix(&parts[4][i * 2..i * 2 + 2], 16).ok()?;
        }
        Some(GUID {
            data1: d1,
            data2: d2,
            data3: d3,
            data4,
        })
    }

    fn format_guid(g: &GUID) -> String {
        format!(
            "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
            g.data1,
            g.data2,
            g.data3,
            g.data4[0],
            g.data4[1],
            g.data4[2],
            g.data4[3],
            g.data4[4],
            g.data4[5],
            g.data4[6],
            g.data4[7]
        )
    }

    fn create_manager() -> Result<ComPtr, String> {
        let mut ptr: Ptr = std::ptr::null_mut();
        let hr = unsafe {
            CoCreateInstance(
                &CLSID_BITS_MANAGER,
                std::ptr::null_mut(),
                CLSCTX_INPROC_SERVER,
                &IID_IBITS_MANAGER,
                &mut ptr,
            )
        };
        if hr < 0 || ptr.is_null() {
            Err(format!("0x{:08X}", hr as u32))
        } else {
            Ok(ComPtr(ptr))
        }
    }

    unsafe fn get_job(mgr: Ptr, g: &GUID) -> Option<Ptr> {
        let mut job: Ptr = std::ptr::null_mut();
        let f: unsafe extern "system" fn(Ptr, *const GUID, *mut Ptr) -> i32 = func_at(mgr, 4);
        let hr = f(mgr, g, &mut job);
        if hr >= 0 && !job.is_null() {
            Some(job)
        } else {
            None
        }
    }

    fn job_error_text(job: Ptr) -> String {
        unsafe {
            let mut err: Ptr = std::ptr::null_mut();
            let f: unsafe extern "system" fn(Ptr, *mut Ptr) -> i32 = func_at(job, 14);
            let hr = f(job, &mut err);
            if hr < 0 || err.is_null() {
                return String::new();
            }
            let eg = ComPtr(err);
            let mut text: *mut u16 = std::ptr::null_mut();
            let fe: unsafe extern "system" fn(Ptr, u32, *mut *mut u16) -> i32 = func_at(eg.0, 5);
            let hr2 = fe(eg.0, 0x0409, &mut text);
            if hr2 < 0 || text.is_null() {
                return String::new();
            }
            let s = wide_from_ptr(text);
            CoTaskMemFree(text as *const c_void);
            s
        }
    }

    pub fn job_info(job_id: &str) -> Option<JobInfo> {
        let g = parse_guid(job_id)?;
        let _com = com::ComGuard::init();
        let mgr = create_manager().ok()?;
        let job = unsafe { get_job(mgr.0, &g) }?;
        let jg = ComPtr(job);
        let mut state_num: i32 = 0;
        unsafe {
            let f: unsafe extern "system" fn(Ptr, *mut i32) -> i32 = func_at(jg.0, 13);
            if f(jg.0, &mut state_num) < 0 {
                return None;
            }
        }
        let state = state_name(state_num);
        let mut progress = JobProgress {
            bytes_transferred: 0,
            bytes_total: 0,
            files_transferred: 0,
            files_total: 0,
        };
        unsafe {
            let f: unsafe extern "system" fn(Ptr, *mut JobProgress) -> i32 = func_at(jg.0, 11);
            let _ = f(jg.0, &mut progress);
        }
        let error_text = if state == "Error" {
            job_error_text(jg.0)
        } else {
            String::new()
        };
        Some(JobInfo {
            state,
            transferred: progress.bytes_transferred,
            total: progress.bytes_total,
            error_text,
        })
    }

    pub fn add_job(desc: &str, url: &str, dest: &str) -> Result<String, String> {
        let _com = com::ComGuard::init();
        let mgr = create_manager()?;
        let desc_w = to_wide(desc);
        let mut g = GUID {
            data1: 0,
            data2: 0,
            data3: 0,
            data4: [0; 8],
        };
        let mut job: Ptr = std::ptr::null_mut();
        let hr = unsafe {
            let f: unsafe extern "system" fn(
                Ptr,
                *const u16,
                i32,
                *mut GUID,
                *mut Ptr,
            ) -> i32 = func_at(mgr.0, 3);
            f(mgr.0, desc_w.as_ptr(), 0, &mut g, &mut job)
        };
        if hr < 0 || job.is_null() {
            return Err(format!("0x{:08X}", hr as u32));
        }
        let jg = ComPtr(job);
        let url_w = to_wide(url);
        let dest_w = to_wide(dest);
        let res = (|| -> Result<(), String> {
            let hr = unsafe {
                let f: unsafe extern "system" fn(Ptr, *const u16, *const u16) -> i32 =
                    func_at(jg.0, 3);
                f(jg.0, url_w.as_ptr(), dest_w.as_ptr())
            };
            if hr < 0 {
                return Err(format!("0x{:08X}", hr as u32));
            }
            let hr = unsafe {
                let f: unsafe extern "system" fn(Ptr, i32) -> i32 = func_at(jg.0, 19);
                f(jg.0, 1)
            };
            if hr < 0 {
                return Err(format!("0x{:08X}", hr as u32));
            }
            let hr = unsafe {
                let f: unsafe extern "system" fn(Ptr) -> i32 = func_at(jg.0, 24);
                f(jg.0)
            };
            if hr < 0 {
                return Err(format!("0x{:08X}", hr as u32));
            }
            Ok(())
        })();
        if let Err(e) = res {
            if let Some(j) = unsafe { get_job(mgr.0, &g) } {
                let jg2 = ComPtr(j);
                unsafe {
                    let f: unsafe extern "system" fn(Ptr) -> i32 = func_at(jg2.0, 21);
                    let _ = f(jg2.0);
                }
            }
            return Err(e);
        }
        Ok(format_guid(&g))
    }

    pub fn action(job_id: &str, action: &str) -> Result<(), ActionErr> {
        let g = match parse_guid(job_id) {
            Some(g) => g,
            None => return Err(ActionErr::NotFound),
        };
        let _com = com::ComGuard::init();
        let mgr = create_manager().map_err(ActionErr::Failed)?;
        let job = match unsafe { get_job(mgr.0, &g) } {
            Some(j) => j,
            None => return Err(ActionErr::NotFound),
        };
        let jg = ComPtr(job);
        let idx = match action {
            "suspend" => 23,
            "resume" => 24,
            "cancel" => 21,
            "complete" => 22,
            other => return Err(ActionErr::Failed(format!("未知动作：{}", other))),
        };
        let hr = unsafe {
            let f: unsafe extern "system" fn(Ptr) -> i32 = func_at(jg.0, idx);
            f(jg.0)
        };
        if hr >= 0 {
            Ok(())
        } else {
            Err(ActionErr::Failed(format!("0x{:08X}", hr as u32)))
        }
    }
}

fn bits_available() -> bool {
    if Path::new(&system32_tool("bitsadmin.exe")).exists() {
        return true;
    }
    let _com = com::ComGuard::init();
    // 通过尝试创建 BITS 管理器实例判断
    let mut ptr: *mut c_void = std::ptr::null_mut();
    let cls = GUID {
        data1: 0x4991D34B,
        data2: 0x80A1,
        data3: 0x4291,
        data4: [0x83, 0xB6, 0x33, 0x28, 0x36, 0x6B, 0x90, 0x97],
    };
    let iid = GUID {
        data1: 0x5CE34C0D,
        data2: 0x0DC9,
        data3: 0x4C1F,
        data4: [0x89, 0x7C, 0xDA, 0xA1, 0xB7, 0x8C, 0xEE, 0x7C],
    };
    let hr = unsafe {
        CoCreateInstance(
            &cls,
            std::ptr::null_mut(),
            CLSCTX_INPROC_SERVER,
            &iid,
            &mut ptr,
        )
    };
    if hr >= 0 && !ptr.is_null() {
        unsafe {
            let vtbl = *(ptr as *const *const *const c_void);
            let fp = *vtbl.add(2);
            let release: unsafe extern "system" fn(*mut c_void) -> u32 =
                std::mem::transmute_copy(&fp);
            let _ = release(ptr);
        }
        true
    } else {
        false
    }
}

fn format_bits_state(state: &str) -> String {
    match state {
        "Transferring" => "传输中".to_string(),
        "Transferred" => "已完成（待收尾）".to_string(),
        "Connecting" => "连接中".to_string(),
        "Queued" => "排队中".to_string(),
        "Suspended" => "已暂停".to_string(),
        "SuspendedError" => "已暂停（出错）".to_string(),
        "TransientError" => "临时错误（自动重试）".to_string(),
        "Error" => "失败".to_string(),
        "Cancelled" => "已取消".to_string(),
        other => other.to_string(),
    }
}

fn round_half_even(v: f64) -> i64 {
    let floor = v.floor();
    let frac = v - floor;
    if frac > 0.5 {
        floor as i64 + 1
    } else if frac < 0.5 {
        floor as i64
    } else {
        let fi = floor as i64;
        if fi % 2 == 0 {
            fi
        } else {
            fi + 1
        }
    }
}

fn round_to(v: f64, digits: u32) -> f64 {
    let scale = 10f64.powi(digits as i32);
    round_half_even(v * scale) as f64 / scale
}

fn fmt_round(v: f64, digits: u32) -> String {
    let scale = 10f64.powi(digits as i32);
    let r = round_half_even(v * scale) as f64 / scale;
    if digits == 0 {
        format!("{}", r as i64)
    } else {
        let s = format!("{:.*}", digits as usize, r);
        let s = s.trim_end_matches('0').trim_end_matches('.').to_string();
        if s.is_empty() {
            "0".to_string()
        } else {
            s
        }
    }
}

fn format_ops_bytes(bytes: f64) -> String {
    if bytes >= 1073741824.0 {
        format!("{} GB", fmt_round(bytes / 1073741824.0, 2))
    } else if bytes >= 1048576.0 {
        format!("{} MB", fmt_round(bytes / 1048576.0, 1))
    } else if bytes >= 1024.0 {
        format!("{} KB", fmt_round(bytes / 1024.0, 0))
    } else {
        format!("{} B", bytes as i64)
    }
}

fn parse_http_url(url: &str) -> Result<String, String> {
    let colon = match url.find(':') {
        Some(i) if i > 0 => i,
        _ => return Err(format!("URL 不合法：{}", url)),
    };
    let scheme = &url[..colon];
    let mut chars = scheme.chars();
    let first_ok = chars
        .next()
        .map(|c| c.is_ascii_alphabetic())
        .unwrap_or(false);
    if !first_ok
        || !scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-' || c == '.')
    {
        return Err(format!("URL 不合法：{}", url));
    }
    let sl = scheme.to_ascii_lowercase();
    if sl != "http" && sl != "https" {
        return Err("只支持 http / https 下载".to_string());
    }
    let rest = &url[colon + 1..];
    let rest = match rest.strip_prefix("//") {
        Some(r) => r,
        None => return Err(format!("URL 不合法：{}", url)),
    };
    let authority_end = rest
        .find(|c| c == '/' || c == '?' || c == '#')
        .unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() {
        return Err(format!("URL 不合法：{}", url));
    }
    let after = &rest[authority_end..];
    let path = if after.starts_with('/') {
        after
            .split(|c| c == '?' || c == '#')
            .next()
            .unwrap_or("/")
            .to_string()
    } else {
        "/".to_string()
    };
    Ok(path)
}

fn download_add(_mode: &str, args: &Value, ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let url = opt_str(args, "Url", "");
    let folder_in = opt_str(args, "Folder", "");
    let file_name_in = opt_str(args, "FileName", "");
    let dry_run = ps_bool(args, "DryRun", false);
    if !bits_available() {
        return Err("本机没有 BITS（后台智能传输服务），无法使用下载队列".to_string());
    }
    let url_path = parse_http_url(&url)?;
    let folder_raw = if folder_in.is_empty() {
        ctx.join("payload\\downloads").to_string_lossy().into_owned()
    } else {
        folder_in.clone()
    };
    let folder = match get_full_path(&folder_raw) {
        Some(v) => v,
        None => return Err(format!("下载目录不合法：{}", folder_raw)),
    };
    let file_name = if file_name_in.is_empty() {
        let raw = url_path.rsplit('/').next().unwrap_or("");
        if raw.is_empty() {
            format!("download-{}.bin", now_stamp())
        } else {
            raw.to_string()
        }
    } else {
        file_name_in.clone()
    };
    let dest = Path::new(&folder).join(&file_name).to_string_lossy().into_owned();
    if dry_run {
        write_log(
            ctx,
            &format!("[预览] 将把 {} 下载到 {}", url, dest),
            "DRY",
        );
        return Ok((json!({ "Id": "", "File": dest }), Vec::new()));
    }
    if !Path::new(&folder).exists() {
        ensure_dir(Path::new(&folder)).map_err(|e| format!("创建下载目录失败：{}", e))?;
    }
    let job_id = match bits::add_job("SCM 下载队列", &url, &dest) {
        Ok(id) => id,
        Err(msg) => {
            if msg.contains("0x800704DD") || msg.contains("has not logged on to the network") {
                return Err("BITS 需要交互式登录会话才能传输（当前进程没有用户登录上下文，例如通过计划任务 / SYSTEM 运行）。请在桌面会话里用本工具添加下载，或改用其它方式获取文件。".to_string());
            }
            return Err(format!("加入下载队列失败：{}", msg));
        }
    };
    let id = new_ops_id("dl");
    let entry = json!({
        "Id": id,
        "Url": url,
        "Name": file_name,
        "Folder": folder,
        "File": dest,
        "JobId": job_id,
        "AddedAt": now_roundtrip(),
    });
    let mut store = load_store(ctx);
    store.downloads.push(entry.clone());
    save_store(ctx, &store)?;
    write_log(
        ctx,
        &format!("已加入下载队列：{} → {}", url, dest),
        "OK",
    );
    let data = json!({
        "Id": entry["Id"],
        "File": entry["File"],
    });
    Ok((data, Vec::new()))
}

fn download_action(_mode: &str, args: &Value, ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let id = opt_str(args, "Id", "");
    let act = opt_str(args, "Action", "pause");
    let dry_run = ps_bool(args, "DryRun", false);
    if id.is_empty() {
        return Err("缺少参数：Id".to_string());
    }
    let act_lower = act.to_ascii_lowercase();
    if !matches!(
        act_lower.as_str(),
        "pause" | "resume" | "cancel" | "complete" | "remove"
    ) {
        return Err(format!("不支持的下载操作：{}", act));
    }
    let mut store = load_store(ctx);
    let idx = match find_id(&store.downloads, &id) {
        Some(i) => i,
        None => return Err(format!("没有编号为 {} 的下载", id)),
    };
    let item_name = vstr(&store.downloads[idx], "Name", "");
    let item_file = vstr(&store.downloads[idx], "File", "");
    let item_job = vstr(&store.downloads[idx], "JobId", "");
    if dry_run {
        write_log(
            ctx,
            &format!("[预览] 下载 {} → {}", item_name, act),
            "DRY",
        );
        return Ok((json!({ "Id": id, "Action": act }), Vec::new()));
    }
    match act_lower.as_str() {
        "pause" => match bits::action(&item_job, "suspend") {
            Ok(()) => {
                write_log(ctx, &format!("已暂停：{}", item_name), "OK");
                Ok((json!({ "Id": id, "Action": act }), Vec::new()))
            }
            Err(bits::ActionErr::NotFound) => {
                Err("找不到这个下载的后台任务".to_string())
            }
            Err(bits::ActionErr::Failed(e)) => Err(format!("暂停下载失败：{}", e)),
        },
        "resume" => match bits::action(&item_job, "resume") {
            Ok(()) => {
                write_log(ctx, &format!("已继续：{}", item_name), "OK");
                Ok((json!({ "Id": id, "Action": act }), Vec::new()))
            }
            Err(bits::ActionErr::NotFound) => {
                Err("找不到这个下载的后台任务".to_string())
            }
            Err(bits::ActionErr::Failed(e)) => Err(format!("继续下载失败：{}", e)),
        },
        "complete" => match bits::action(&item_job, "complete") {
            Ok(()) => {
                store.downloads.remove(idx);
                save_store(ctx, &store)?;
                write_log(ctx, &format!("已完成并归档：{}", item_file), "OK");
                Ok((json!({ "Id": id, "Action": act }), Vec::new()))
            }
            Err(bits::ActionErr::NotFound) => {
                Err("找不到这个下载的后台任务".to_string())
            }
            Err(bits::ActionErr::Failed(e)) => Err(format!("完成下载失败：{}", e)),
        },
        "cancel" => {
            if !item_job.is_empty() {
                let _ = bits::action(&item_job, "cancel");
            }
            store.downloads.remove(idx);
            save_store(ctx, &store)?;
            write_log(ctx, &format!("已取消并移除：{}", item_name), "OK");
            Ok((json!({ "Id": id, "Action": act }), Vec::new()))
        }
        "remove" => {
            if !item_job.is_empty() {
                let _ = bits::action(&item_job, "cancel");
            }
            store.downloads.remove(idx);
            save_store(ctx, &store)?;
            write_log(ctx, &format!("已从队列移除：{}", item_name), "OK");
            Ok((json!({ "Id": id, "Action": act }), Vec::new()))
        }
        _ => Ok((json!({ "Id": id, "Action": act }), Vec::new())),
    }
}

// ---------------------------------------------------------------- 汇总（list）

fn ops_list(_mode: &str, ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let store = load_store(ctx);
    let mut items: Vec<Value> = Vec::new();

    for g in &store.guard {
        let id = vstr(g, "Id", "");
        let name = vstr(g, "Name", "");
        let task_state = task_state_string(&format!("ScmOps-Guard-{}", id));
        let exe = vstr(g, "Exe", "");
        let running = !guard_process_matches(&exe).is_empty();
        let enabled = vbool(g, "Enabled", false);
        let state = if !enabled {
            "已暂停"
        } else if task_state.is_empty() {
            "任务缺失"
        } else if running {
            "运行中"
        } else {
            "待拉起"
        };
        let target = format!("{} {}", exe, vstr(g, "Args", ""))
            .trim()
            .to_string();
        let last_action = vstr(g, "LastAction", "");
        let action_text = if last_action.is_empty() {
            "—".to_string()
        } else {
            last_action
        };
        let detail = format!(
            "退避 {} 秒 · 连续失败 {} 次 · 最近动作 {}",
            vi64(g, "DelaySec", 15),
            vi64(g, "Failures", 0),
            action_text
        );
        items.push(json!({
            "Kind": "guard",
            "Id": id,
            "Name": name,
            "Target": target,
            "Schedule": format!("每 {} 分钟", vi64(g, "IntervalMin", 0)),
            "State": state,
            "Running": running,
            "Enabled": enabled,
            "Detail": detail,
            "LastTime": vstr(g, "LastCheck", ""),
            "RunAs": vstr(g, "RunAs", ""),
            "TaskState": task_state,
        }));
    }

    for p in &store.plans {
        let id = vstr(p, "Id", "");
        let name = vstr(p, "Name", "");
        let task_state = task_state_string(&format!("ScmOps-Plan-{}", id));
        let sched = vstr(p, "Schedule", "");
        let sched_text = if sched.eq_ignore_ascii_case("daily") {
            format!("每天 {}", vstr(p, "Time", ""))
        } else if sched.eq_ignore_ascii_case("weekly") {
            format!("每周{} {}", vstr(p, "Weekday", ""), vstr(p, "Time", ""))
        } else {
            format!("每 {} 分钟", vi64(p, "IntervalMin", 0))
        };
        let enabled = vbool(p, "Enabled", false);
        let state = if !enabled {
            "已暂停"
        } else if task_state.is_empty() {
            "任务缺失"
        } else {
            "已启用"
        };
        let last_result = vstr(p, "LastResult", "");
        let detail = if last_result.is_empty() {
            "还没跑过".to_string()
        } else {
            format!("最近：{}", last_result)
        };
        items.push(json!({
            "Kind": "plan",
            "Id": id,
            "Name": name,
            "Target": vstr(p, "Chain", ""),
            "Schedule": sched_text,
            "State": state,
            "Enabled": enabled,
            "Detail": detail,
            "LastTime": vstr(p, "LastRun", ""),
            "RunAs": vstr(p, "RunAs", ""),
            "TaskState": task_state,
        }));
    }

    for b in &store.backups {
        let id = vstr(b, "Id", "");
        let name = vstr(b, "Name", "");
        let task_state = task_state_string(&format!("ScmOps-Backup-{}", id));
        let enabled = vbool(b, "Enabled", false);
        let state = if !enabled {
            "已暂停"
        } else if task_state.is_empty() {
            "任务缺失"
        } else {
            "已排期"
        };
        let last_result = vstr(b, "LastResult", "");
        let detail = if last_result.is_empty() {
            "还没跑过".to_string()
        } else {
            format!("最近：{}", last_result)
        };
        items.push(json!({
            "Kind": "backup",
            "Id": id,
            "Name": name,
            "Target": format!("{} → {}", vstr(b, "Source", ""), vstr(b, "Target", "")),
            "Schedule": format!(
                "每天 {} · {} · 保留 {} 份",
                vstr(b, "Time", ""),
                vstr(b, "Mode", ""),
                vi64(b, "Keep", 0)
            ),
            "State": state,
            "Enabled": enabled,
            "Detail": detail,
            "LastTime": vstr(b, "LastRun", ""),
            "RunAs": vstr(b, "RunAs", ""),
            "TaskState": task_state,
        }));
    }

    for p in &store.patrols {
        let id = vstr(p, "Id", "");
        let name = vstr(p, "Name", "");
        let last_summary = vstr(p, "LastSummary", "");
        let state = if last_summary.is_empty() {
            "未巡检".to_string()
        } else {
            last_summary.clone()
        };
        let detail = if last_summary.is_empty() {
            "点「巡检一次」开始".to_string()
        } else {
            format!("上次：{}", last_summary)
        };
        items.push(json!({
            "Kind": "patrol",
            "Id": id,
            "Name": name,
            "Target": format!("{}:{}", vstr(p, "Host", ""), vstr(p, "Ports", "")),
            "Schedule": format!("超时 {} ms", vi64(p, "TimeoutMs", 0)),
            "State": state,
            "Enabled": true,
            "Detail": detail,
            "LastTime": vstr(p, "LastRun", ""),
            "RunAs": "",
            "TaskState": "",
        }));
    }

    for d in &store.downloads {
        let id = vstr(d, "Id", "");
        let name = vstr(d, "Name", "");
        let info = bits::job_info(&vstr(d, "JobId", ""));
        let (bits_state, total, done, err_text) = match &info {
            Some(i) => (
                i.state.clone(),
                i.total as f64,
                i.transferred as f64,
                i.error_text.clone(),
            ),
            None => ("Missing".to_string(), 0.0, 0.0, String::new()),
        };
        let one_tb = 1099511627776.0f64;
        let valid_size = total > 0.0 && total < one_tb;
        let progress = if valid_size {
            format!(
                "{}%",
                round_half_even(done * 100.0 / total)
            )
        } else {
            "—".to_string()
        };
        let size_text = if valid_size {
            format!(
                "{} / {}",
                format_ops_bytes(done),
                format_ops_bytes(total)
            )
        } else {
            "—".to_string()
        };
        let state_text = if bits_state == "Missing" {
            "任务丢失".to_string()
        } else {
            format_bits_state(&bits_state)
        };
        let detail = if !err_text.is_empty() {
            format!("失败原因：{}", err_text)
        } else {
            format!("进度 {} · {}", progress, vstr(d, "File", ""))
        };
        items.push(json!({
            "Kind": "download",
            "Id": id,
            "Name": name,
            "Target": vstr(d, "Url", ""),
            "Schedule": size_text,
            "State": state_text,
            "Enabled": true,
            "Detail": detail,
            "LastTime": vstr(d, "AddedAt", ""),
            "RunAs": "",
            "TaskState": bits_state,
            "Progress": progress,
        }));
    }

    let data = json!({
        "Root": ops_root(ctx).to_string_lossy(),
        "Store": ops_store_path(ctx).to_string_lossy(),
        "Counts": {
            "Guard": store.guard.len(),
            "Plans": store.plans.len(),
            "Backups": store.backups.len(),
            "Patrols": store.patrols.len(),
            "Downloads": store.downloads.len(),
        },
        "BitsAvailable": bits_available(),
        "Admin": is_admin(),
    });
    Ok((data, items))
}
