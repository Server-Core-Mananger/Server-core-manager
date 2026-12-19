//! Run-GuiReadySys.ps1 子模块：systasks
//!
//! 使用任务计划 COM（Schedule.Service）读取 / 操作系统计划任务，
//! Win7 / Server 2008 R2 起可用，不依赖 ScheduledTasks 模块，也不解析 schtasks 的本地化文本。

use serde_json::{json, Value};

use crate::ctx::{arg_bool, arg_str, now_roundtrip};
use scm_sys::is_admin;

use super::firewall::com::{self, Dispatch, Var};

pub fn handle(mode: &str, args: &Value, _ctx: &crate::ctx::Ctx) -> Option<Value> {
    match mode {
        "systask-list" => Some(systask_list(mode, args)),
        "systask-detail" => Some(systask_detail(mode, args)),
        "systask-action" => Some(systask_action(mode, args)),
        _ if mode.starts_with("systask-") => {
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

fn ok_only(mode: &str) -> Value {
    ok_envelope(mode, json!({ "Ok": true }), Vec::new())
}

// ---------------------------------------------------------------- 日期/枚举转换

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

struct DateParts {
    year: i64,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
}

fn ole_date(v: f64) -> Option<DateParts> {
    if !v.is_finite() {
        return None;
    }
    let days = v.floor() as i64;
    let frac = v - days as f64;
    let mut total_sec = (frac * 86400.0).round() as i64;
    let mut days = days;
    if total_sec >= 86400 {
        total_sec -= 86400;
        days += 1;
    }
    let unix_days = days - 25569;
    let (year, month, day) = civil_from_days(unix_days);
    let hour = (total_sec / 3600) as u32;
    let minute = ((total_sec % 3600) / 60) as u32;
    let second = (total_sec % 60) as u32;
    Some(DateParts {
        year,
        month,
        day,
        hour,
        minute,
        second,
    })
}

fn format_ole_date(v: f64, with_seconds: bool) -> String {
    match ole_date(v) {
        Some(p) if p.year >= 1990 => {
            if with_seconds {
                format!(
                    "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
                    p.year, p.month, p.day, p.hour, p.minute, p.second
                )
            } else {
                format!(
                    "{:04}-{:02}-{:02} {:02}:{:02}",
                    p.year, p.month, p.day, p.hour, p.minute
                )
            }
        }
        _ => String::new(),
    }
}

fn state_name(state: i32) -> String {
    match state {
        0 => "Unknown".to_string(),
        1 => "Disabled".to_string(),
        2 => "Queued".to_string(),
        3 => "Ready".to_string(),
        4 => "Running".to_string(),
        other => other.to_string(),
    }
}

fn trigger_class_name(t: i32) -> String {
    match t {
        0 => "MSFT_TaskEventTrigger".to_string(),
        1 => "MSFT_TaskTimeTrigger".to_string(),
        2 => "MSFT_TaskDailyTrigger".to_string(),
        3 => "MSFT_TaskWeeklyTrigger".to_string(),
        4 => "MSFT_TaskMonthlyTrigger".to_string(),
        5 => "MSFT_TaskMonthlyDOWTrigger".to_string(),
        6 => "MSFT_TaskIdleTrigger".to_string(),
        7 => "MSFT_TaskRegistrationTrigger".to_string(),
        8 => "MSFT_TaskBootTrigger".to_string(),
        9 => "MSFT_TaskLogonTrigger".to_string(),
        11 => "MSFT_TaskSessionStateChangeTrigger".to_string(),
        other => format!("MSFT_TaskType{}Trigger", other),
    }
}

fn run_level_name(v: i32) -> String {
    match v {
        0 => "Limited".to_string(),
        1 => "Highest".to_string(),
        other => other.to_string(),
    }
}

fn logon_type_name(v: i32) -> String {
    match v {
        0 => "None".to_string(),
        1 => "Password".to_string(),
        2 => "S4U".to_string(),
        3 => "Interactive".to_string(),
        4 => "Group".to_string(),
        5 => "ServiceAccount".to_string(),
        6 => "InteractiveOrPassword".to_string(),
        other => other.to_string(),
    }
}

// ---------------------------------------------------------------- COM 访问

fn open_service() -> Result<Dispatch, String> {
    let svc = com::create_instance(&com::CLSID_SCHEDULE, &com::IID_IDISPATCH)?;
    if svc.call("Connect", Vec::new()).is_err() {
        svc.call(
            "Connect",
            vec![Var::missing(), Var::missing(), Var::missing(), Var::missing()],
        )?;
    }
    Ok(svc)
}

fn normalize_path(p: &str) -> String {
    let t = p.trim();
    if t.is_empty() {
        return "\\".to_string();
    }
    let mut s = t.replace('/', "\\");
    if !s.starts_with('\\') {
        s = format!("\\{}", s);
    }
    if !s.ends_with('\\') {
        s.push('\\');
    }
    s
}

/// Task Scheduler COM 的 GetFolder 只接受 "\" 或 "\a\b"（不要结尾反斜杠）
fn folder_request_path(display_path: &str) -> String {
    if display_path == "\\" {
        "\\".to_string()
    } else {
        display_path.trim_end_matches('\\').to_string()
    }
}

fn folder_display_path(folder: &Dispatch) -> String {
    let mut p = folder
        .get("Path")
        .map(|v| v.as_string())
        .unwrap_or_else(|_| "\\".to_string());
    if p.is_empty() {
        p = "\\".to_string();
    }
    if !p.ends_with('\\') {
        p.push('\\');
    }
    p
}

fn get_count(coll: &Dispatch) -> i32 {
    coll.get("Count").and_then(|v| v.as_i32()).unwrap_or(0)
}

fn item_at(coll: &Dispatch, index: i32) -> Result<Dispatch, String> {
    coll.call("Item", vec![Var::i32(index)])?.into_dispatch()
}

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let cut: String = s.chars().take(max).collect();
        format!("{}…", cut)
    }
}

fn action_lines(def: &Dispatch, truncate_arg: bool) -> Vec<String> {
    let mut lines = Vec::new();
    let coll = match def.get("Actions").and_then(|v| v.into_dispatch()) {
        Ok(v) => v,
        Err(_) => return lines,
    };
    let count = get_count(&coll);
    for i in 1..=count {
        let a = match item_at(&coll, i) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let path = a
            .get_opt("Path")
            .map(|v| v.as_string())
            .unwrap_or_default();
        let mut args = a
            .get_opt("Arguments")
            .map(|v| v.as_string())
            .unwrap_or_default();
        if truncate_arg {
            args = truncate_chars(&args, 60);
        }
        let line = format!("{} {}", path, args).trim().to_string();
        lines.push(line);
    }
    lines
}

fn trigger_names(def: &Dispatch) -> Vec<String> {
    let mut names = Vec::new();
    let coll = match def.get("Triggers").and_then(|v| v.into_dispatch()) {
        Ok(v) => v,
        Err(_) => return names,
    };
    let count = get_count(&coll);
    for i in 1..=count {
        let t = match item_at(&coll, i) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let ty = t.get("Type").and_then(|v| v.as_i32()).unwrap_or(-1);
        names.push(trigger_class_name(ty));
    }
    names
}

fn task_author(def: &Dispatch) -> String {
    def.get("RegistrationInfo")
        .and_then(|v| v.into_dispatch())
        .ok()
        .and_then(|ri| ri.get_opt("Author").map(|v| v.as_string()))
        .unwrap_or_default()
}

fn task_description(def: &Dispatch) -> String {
    def.get("RegistrationInfo")
        .and_then(|v| v.into_dispatch())
        .ok()
        .and_then(|ri| ri.get_opt("Description").map(|v| v.as_string()))
        .unwrap_or_default()
}

fn task_principal(def: &Dispatch) -> (String, String, String) {
    let p = match def.get("Principal").and_then(|v| v.into_dispatch()) {
        Ok(v) => v,
        Err(_) => return (String::new(), String::new(), String::new()),
    };
    let user = p.get_opt("UserId").map(|v| v.as_string()).unwrap_or_default();
    let run_level = p
        .get_opt("RunLevel")
        .and_then(|v| v.as_i32().ok())
        .map(run_level_name)
        .unwrap_or_default();
    let logon_type = p
        .get_opt("LogonType")
        .and_then(|v| v.as_i32().ok())
        .map(logon_type_name)
        .unwrap_or_default();
    (user, run_level, logon_type)
}

fn task_last_result(task: &Dispatch) -> i64 {
    let v = task
        .get("LastTaskResult")
        .and_then(|v| v.as_i32())
        .unwrap_or(0);
    (v as u32) as i64
}

fn task_time(task: &Dispatch, prop: &str, with_seconds: bool) -> String {
    match task.get(prop) {
        Ok(v) => match v.as_f64() {
            Ok(d) => format_ole_date(d, with_seconds),
            Err(_) => String::new(),
        },
        Err(_) => String::new(),
    }
}

fn collect_folder(
    folder: &Dispatch,
    filter_lower: &str,
    depth: usize,
    out: &mut Vec<(String, String, Value)>,
) {
    if depth > 32 {
        return;
    }
    let folder_path = folder_display_path(folder);
    if let Ok(coll) = folder.call("GetTasks", vec![Var::i32(1)]).and_then(|v| v.into_dispatch()) {
        let count = get_count(&coll);
        for i in 1..=count {
            let task = match item_at(&coll, i) {
                Ok(v) => v,
                Err(_) => continue,
            };
            let name = task.get("Name").map(|v| v.as_string()).unwrap_or_default();
            let full = format!("{}{}", folder_path, name);
            if !filter_lower.is_empty() && !full.to_lowercase().contains(filter_lower) {
                continue;
            }
            let state_num = task.get("State").and_then(|v| v.as_i32()).unwrap_or(0);
            let def = task.get("Definition").and_then(|v| v.into_dispatch()).ok();
            let author = def.as_ref().map(task_author).unwrap_or_default();
            let actions = def
                .as_ref()
                .map(|d| action_lines(d, true).join(" | "))
                .unwrap_or_default();
            let last_result = task_last_result(&task);
            let last_run = task_time(&task, "LastRunTime", false);
            let next_run = task_time(&task, "NextRunTime", false);
            let is_own = name.starts_with("ScmOps-");
            let row = json!({
                "Name": name,
                "Path": folder_path,
                "FullName": full,
                "State": state_name(state_num),
                "Author": author,
                "Actions": actions,
                "LastRun": last_run,
                "LastResult": last_result,
                "NextRun": next_run,
                "IsOwn": is_own,
            });
            out.push((folder_path.to_lowercase(), name.to_lowercase(), row));
        }
    }

    if let Ok(folders) = folder.call("GetFolders", vec![Var::i32(0)]).and_then(|v| v.into_dispatch()) {
        let count = get_count(&folders);
        for i in 1..=count {
            if let Ok(sub) = item_at(&folders, i) {
                collect_folder(&sub, filter_lower, depth + 1, out);
            }
        }
    }
}

// ---------------------------------------------------------------- 模式实现

fn systask_list(mode: &str, args: &Value) -> Value {
    let filter = arg_str(args, "Filter", "");
    let filter_lower = filter.to_lowercase();
    let include_own = arg_bool(args, "IncludeOwn", false);
    let max = 300usize;

    let mut rows: Vec<(String, String, Value)> = Vec::new();
    {
        let _com = com::ComGuard::init();
        if let Ok(svc) = open_service() {
            if let Ok(root) = svc
                .call("GetFolder", vec![Var::bstr("\\")])
                .and_then(|v| v.into_dispatch())
            {
                collect_folder(&root, &filter_lower, 0, &mut rows);
            }
        }
    }
    rows.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    let mut items: Vec<Value> = rows.into_iter().map(|(_, _, v)| v).take(max).collect();
    if !include_own {
        items.retain(|v| !v.get("IsOwn").and_then(|x| x.as_bool()).unwrap_or(false));
    }
    let data = json!({ "Count": items.len() });
    ok_envelope(mode, data, items)
}

fn systask_detail(mode: &str, args: &Value) -> Value {
    let name = arg_str(args, "Name", "");
    let task_path = normalize_path(&arg_str(args, "TaskPath", "\\"));
    let _com = com::ComGuard::init();

    let svc = match open_service() {
        Ok(v) => v,
        Err(e) => return err_envelope(mode, &e),
    };
    let folder_req = folder_request_path(&task_path);
    let folder = match svc
        .call("GetFolder", vec![Var::bstr(&folder_req)])
        .and_then(|v| v.into_dispatch())
    {
        Ok(v) => v,
        Err(_) => {
            return err_envelope(mode, &format!("找不到计划任务：{}{}", task_path, name));
        }
    };
    let task = match folder
        .call("GetTask", vec![Var::bstr(&name)])
        .and_then(|v| v.into_dispatch())
    {
        Ok(v) => v,
        Err(_) => {
            return err_envelope(mode, &format!("找不到计划任务：{}{}", task_path, name));
        }
    };

    let actual_name = task.get("Name").map(|v| v.as_string()).unwrap_or(name);
    let state_num = task.get("State").and_then(|v| v.as_i32()).unwrap_or(0);
    let def = task.get("Definition").and_then(|v| v.into_dispatch()).ok();
    let author = def.as_ref().map(task_author).unwrap_or_default();
    let description = def.as_ref().map(task_description).unwrap_or_default();
    let (user_id, run_level, logon_type) = def
        .as_ref()
        .map(task_principal)
        .unwrap_or((String::new(), String::new(), String::new()));
    let triggers = def
        .as_ref()
        .map(|d| trigger_names(d).join(","))
        .unwrap_or_default();
    let actions = def
        .as_ref()
        .map(|d| action_lines(d, false).join(" | "))
        .unwrap_or_default();
    let last_run = task_time(&task, "LastRunTime", true);
    let last_result = task_last_result(&task);
    let next_run = task_time(&task, "NextRunTime", true);

    let data = json!({
        "Name": actual_name,
        "Path": task_path,
        "State": state_name(state_num),
        "Author": author,
        "Description": description,
        "UserId": user_id,
        "RunLevel": run_level,
        "LogonType": logon_type,
        "Triggers": triggers,
        "Actions": actions,
        "LastRun": last_run,
        "LastResult": last_result,
        "NextRun": next_run,
    });
    ok_envelope(mode, data, Vec::new())
}

fn systask_action(mode: &str, args: &Value) -> Value {
    let name = arg_str(args, "Name", "");
    let task_path = normalize_path(&arg_str(args, "TaskPath", "\\"));
    let action = arg_str(args, "TaskAction", "run");
    let action_lower = action.to_lowercase();
    let dry_run = arg_bool(args, "DryRun", false);

    if !matches!(
        action_lower.as_str(),
        "enable" | "disable" | "run" | "stop" | "remove"
    ) {
        return err_envelope(mode, &format!("不支持的操作：{}", action));
    }

    let _com = com::ComGuard::init();
    let svc = match open_service() {
        Ok(v) => v,
        Err(e) => return err_envelope(mode, &e),
    };
    let folder_req = folder_request_path(&task_path);
    let folder = match svc
        .call("GetFolder", vec![Var::bstr(&folder_req)])
        .and_then(|v| v.into_dispatch())
    {
        Ok(v) => v,
        Err(_) => {
            return err_envelope(mode, &format!("找不到计划任务：{}{}", task_path, name));
        }
    };
    let task = match folder
        .call("GetTask", vec![Var::bstr(&name)])
        .and_then(|v| v.into_dispatch())
    {
        Ok(v) => v,
        Err(_) => {
            return err_envelope(mode, &format!("找不到计划任务：{}{}", task_path, name));
        }
    };

    if action_lower == "remove" && name.starts_with("ScmOps-") {
        return err_envelope(
            mode,
            "ScmOps-* 是本工具创建的任务，请到「自动化」页删除，否则会留下孤儿记录",
        );
    }
    if dry_run {
        return ok_only(mode);
    }
    if !is_admin() {
        return err_envelope(
            mode,
            "当前不是管理员权限，该操作无法进行。请用“以管理员身份运行”重开。",
        );
    }

    let result = match action_lower.as_str() {
        "enable" => task.put("Enabled", Var::bool_(true)),
        "disable" => task.put("Enabled", Var::bool_(false)),
        "run" => task.call("Run", vec![Var::null()]).map(|_| ()),
        "stop" => task.call("Stop", vec![Var::i32(0)]).map(|_| ()),
        "remove" => folder
            .call("DeleteTask", vec![Var::bstr(&name), Var::i32(0)])
            .map(|_| ()),
        _ => Ok(()),
    };
    match result {
        Ok(()) => ok_only(mode),
        Err(e) => err_envelope(mode, &e),
    }
}
