//! 动作分组：ops_actions
//!
//! 覆盖运维自动化（守护 / 计划 / 备份 / 巡检 / 下载）、性能历史与告警、报告中心、
//! 批量管理与远程执行、网络与进程诊断、老版本工具箱。参数按 GuiReady.Actions.ps1
//! 中各动作 Script 块映射到对应 Rust 模块的 runner 参数后再调用。

use serde_json::{json, Value};

use crate::actions::Logger;
use crate::ctx::{arg_bool, arg_f64, arg_i64, arg_str, Ctx};

pub fn run(id: &str, p: &Value, ctx: &Ctx, log: &Logger) -> Option<Result<(), String>> {
    let res = match id {
        // 守护与计划
        "guard-add" => act_guard_add(p, ctx, log),
        "guard-check" => act_guard_check(p, ctx, log),
        "guard-toggle" => act_guard_toggle(p, ctx, log),
        "guard-remove" => act_guard_remove(p, ctx, log),
        "plan-add" => act_plan_add(p, ctx, log),
        "plan-run" => act_plan_run(p, ctx, log),
        "plan-toggle" => act_plan_toggle(p, ctx, log),
        "plan-remove" => act_plan_remove(p, ctx, log),
        // 备份与巡检
        "backup-add" => act_backup_add(p, ctx, log),
        "backup-run" => act_backup_run(p, ctx, log),
        "backup-remove" => act_backup_remove(p, ctx, log),
        "patrol-add" => act_patrol_add(p, ctx, log),
        "patrol-run" => act_patrol_run(p, ctx, log),
        "patrol-remove" => act_patrol_remove(p, ctx, log),
        // 下载队列
        "download-add" => act_download_add(p, ctx, log),
        "download-pause" => act_download_action(p, ctx, log, "pause"),
        "download-resume" => act_download_action(p, ctx, log, "resume"),
        "download-complete" => act_download_action(p, ctx, log, "complete"),
        "download-cancel" => act_download_action(p, ctx, log, "cancel"),
        "download-remove" => act_download_action(p, ctx, log, "remove"),
        // 性能历史 / 告警 / 事件 / 维护窗口
        "metrics-sample" => act_metrics_sample(p, ctx, log),
        "metrics-report" => act_metrics_report(p, ctx, log),
        "metrics-task-install" => act_metrics_task_install(p, ctx, log),
        "metrics-task-remove" => act_metrics_task_remove(p, ctx, log),
        "alert-rule-add" => act_alert_rule_add(p, ctx, log),
        "alert-rule-remove" => act_alert_rule_remove(p, ctx, log),
        "alert-rule-toggle" => act_alert_rule_toggle(p, ctx, log),
        "alert-check" => act_alert_check(p, ctx, log),
        "alert-task-install" => act_alert_task_install(p, ctx, log, false),
        "event-subscribe" => act_alert_task_install(p, ctx, log, true),
        "event-unsubscribe" => act_event_unsubscribe(p, ctx, log),
        "maintenance-start" => act_maintenance_start(p, ctx, log),
        "maintenance-stop" => act_maintenance_stop(p, ctx, log),
        // 报告中心
        "report-bundle" => act_report_bundle(p, ctx, log),
        "report-send" => act_report_send(p, ctx, log),
        "report-task-install" => act_report_task_install(p, ctx, log),
        "report-task-remove" => act_report_task_remove(p, ctx, log),
        // 批量管理 / 远程运维
        "batch-exec" => act_batch_exec(p, ctx, log),
        "batch-collect" => act_batch_collect(p, ctx, log),
        "batch-install" => act_batch_install(p, ctx, log),
        "batch-upload" => act_batch_upload(p, ctx, log),
        "batch-download" => act_batch_download(p, ctx, log),
        "batch-script" => act_batch_script(p, ctx, log),
        "remote-run" => act_remote_run(p, ctx, log),
        // 网络诊断 / 进程分析
        "netdiag-scan" => act_netdiag_scan(p, ctx, log),
        "netdiag-dns" => act_netdiag_dns(p, ctx, log),
        "netdiag-connectivity" => act_netdiag_connectivity(p, ctx, log),
        "netdiag-capture" => act_netdiag_capture(p, ctx, log),
        "netdiag-capture-stop" => act_netdiag_capture_stop(p, ctx, log),
        "proc-snapshot" => act_proc_snapshot(p, ctx, log),
        "proc-kill" => act_proc_kill(p, ctx, log),
        // 老版本工具箱
        "legacy-hostname" => act_legacy_hostname(p, ctx, log),
        "legacy-timezone" => act_legacy_timezone(p, ctx, log),
        "legacy-rdp" => act_legacy_rdp(p, ctx, log),
        "legacy-winrm" => act_legacy_winrm(p, ctx, log),
        "legacy-fw-port" => act_legacy_fw_port(p, ctx, log),
        "legacy-prereq" => act_legacy_prereq(p, ctx, log),
        "legacy-tune" => act_legacy_tune(p, ctx, log),
        _ => return None,
    };
    Some(res)
}

// ---------------------------------------------------------------- 通用

/// 调用已迁移的模块并检查封套里的 Error 字段，成功时返回整个封套
fn call(module: &str, mode: &str, args: &Value, ctx: &Ctx) -> Result<Value, String> {
    let out = match module {
        "ops" => crate::ops::handle(mode, args, ctx),
        "metrics" => crate::metrics::handle(mode, args, ctx),
        "reports" => crate::reports::handle(mode, args, ctx),
        "batch" => crate::batch::handle(mode, args, ctx),
        "diag" => crate::diag::handle(mode, args, ctx),
        "legacy" => crate::legacy::handle(mode, args, ctx),
        "remote" => crate::remote::handle(mode, args, ctx),
        _ => None,
    };
    let env = out.ok_or_else(|| format!("模块不可用：{}", module))?;
    let err = env
        .get("Error")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if !err.is_empty() {
        return Err(err.to_string());
    }
    Ok(env)
}

fn env_data(env: &Value) -> Value {
    env.get("Data").cloned().unwrap_or(Value::Null)
}

fn env_items(env: &Value) -> Vec<Value> {
    env.get("Items")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
}

fn log_dry_or_ok(log: &Logger, dry: bool, dry_msg: &str, ok_msg: &str) {
    if dry {
        log.dry(dry_msg);
    } else {
        log.ok(ok_msg);
    }
}

// ---------------------------------------------------------------- 守护与计划

fn act_guard_add(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let interval = arg_i64(p, "IntervalMin", 1);
    let delay = arg_i64(p, "DelaySec", 15);
    let run_as = if arg_i64(p, "RunAs", 1) == 2 {
        "system"
    } else {
        "user"
    };
    let dry = arg_bool(p, "DryRun", false);
    let args = json!({
        "Name": arg_str(p, "Name", "守护项"),
        "Exe": arg_str(p, "Exe", ""),
        "Args": arg_str(p, "Args", ""),
        "WorkDir": arg_str(p, "WorkDir", ""),
        "IntervalMin": interval,
        "DelaySec": delay,
        "RunAs": run_as,
        "DryRun": dry,
    });
    let env = call("ops", "guard-add", &args, ctx)?;
    let d = env_data(&env);
    log_dry_or_ok(
        log,
        dry,
        &format!(
            "[预览] 将添加守护：{} → {}（每 {} 分钟检查，{} 秒退避）",
            arg_str(&d, "Name", ""),
            arg_str(&d, "Exe", ""),
            interval,
            delay
        ),
        &format!(
            "守护已添加：{}（{}） → {}（每 {} 分钟检查，{} 秒退避）",
            arg_str(&d, "Name", ""),
            arg_str(&d, "Id", ""),
            arg_str(&d, "Exe", ""),
            interval,
            delay
        ),
    );
    Ok(())
}

fn act_guard_check(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let args = json!({
        "Id": arg_str(p, "Id", ""),
        "DryRun": arg_bool(p, "DryRun", false),
    });
    let env = call("ops", "guard-check", &args, ctx)?;
    log.head("守护检查");
    for x in env_items(&env) {
        let action = arg_str(&x, "Action", "");
        let lvl = match action.as_str() {
            "running" | "started" => "OK",
            "failed" => "ERROR",
            _ => "INFO",
        };
        log.log(
            lvl,
            &format!(
                "{}：{}（{}）",
                arg_str(&x, "Name", ""),
                arg_str(&x, "Message", ""),
                action
            ),
        );
    }
    Ok(())
}

fn act_guard_toggle(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let id = arg_str(p, "Id", "");
    let enabled = arg_i64(p, "Enabled", 0) == 1;
    let dry = arg_bool(p, "DryRun", false);
    let args = json!({ "Id": id, "Enabled": enabled, "DryRun": dry });
    call("ops", "guard-toggle", &args, ctx)?;
    log_dry_or_ok(
        log,
        dry,
        &format!(
            "[预览] 守护 {} 将{}",
            id,
            if enabled { "启用" } else { "暂停" }
        ),
        &format!("守护 {} 已{}", id, if enabled { "启用" } else { "暂停" }),
    );
    Ok(())
}

fn act_guard_remove(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let id = arg_str(p, "Id", "");
    let dry = arg_bool(p, "DryRun", false);
    call(
        "ops",
        "guard-remove",
        &json!({ "Id": id, "DryRun": dry }),
        ctx,
    )?;
    log_dry_or_ok(
        log,
        dry,
        &format!("[预览] 将删除守护 {}", id),
        &format!("守护已删除：{}", id),
    );
    Ok(())
}

fn act_plan_add(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let schedule = match arg_i64(p, "Schedule", 0) {
        3 => "weekly",
        2 => "daily",
        _ => "interval",
    };
    let interval = arg_i64(p, "IntervalMin", 60);
    let time = arg_str(p, "Time", "03:00");
    let days = [
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
        "Sunday",
    ];
    let mut di = arg_i64(p, "Weekday", 0);
    if di < 1 || di > 7 {
        di = 1;
    }
    let weekday = days[(di - 1) as usize];
    let run_as = if arg_i64(p, "RunAs", 0) == 2 {
        "system"
    } else {
        "user"
    };
    let dry = arg_bool(p, "DryRun", false);
    let args = json!({
        "Name": arg_str(p, "Name", "计划任务"),
        "Chain": arg_str(p, "Chain", ""),
        "Schedule": schedule,
        "IntervalMin": interval,
        "Time": time,
        "Weekday": weekday,
        "RunAs": run_as,
        "DryRun": dry,
    });
    let env = call("ops", "plan-add", &args, ctx)?;
    let d = env_data(&env);
    log_dry_or_ok(
        log,
        dry,
        &format!(
            "[预览] 将添加计划：{}（{}，动作链 {}）",
            arg_str(&d, "Name", ""),
            schedule,
            arg_str(&d, "Chain", "")
        ),
        &format!(
            "计划已添加：{}（{}，{}，动作链 {}）",
            arg_str(&d, "Name", ""),
            arg_str(&d, "Id", ""),
            schedule,
            arg_str(&d, "Chain", "")
        ),
    );
    Ok(())
}

fn act_plan_run(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let args = json!({
        "Id": arg_str(p, "Id", ""),
        "DryRun": arg_bool(p, "DryRun", false),
    });
    let env = call("ops", "plan-run", &args, ctx)?;
    let d = env_data(&env);
    if !d.is_null() {
        log.info(&format!(
            "成功 {} 步 / 失败 {} 步",
            arg_i64(&d, "Ok", 0),
            arg_i64(&d, "Failed", 0)
        ));
    }
    Ok(())
}

fn act_plan_toggle(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let id = arg_str(p, "Id", "");
    let enabled = arg_i64(p, "Enabled", 0) == 1;
    let dry = arg_bool(p, "DryRun", false);
    call(
        "ops",
        "plan-toggle",
        &json!({ "Id": id, "Enabled": enabled, "DryRun": dry }),
        ctx,
    )?;
    log_dry_or_ok(
        log,
        dry,
        &format!(
            "[预览] 计划 {} 将{}",
            id,
            if enabled { "启用" } else { "暂停" }
        ),
        &format!("计划 {} 已{}", id, if enabled { "启用" } else { "暂停" }),
    );
    Ok(())
}

fn act_plan_remove(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let id = arg_str(p, "Id", "");
    let dry = arg_bool(p, "DryRun", false);
    call(
        "ops",
        "plan-remove",
        &json!({ "Id": id, "DryRun": dry }),
        ctx,
    )?;
    log_dry_or_ok(
        log,
        dry,
        &format!("[预览] 将删除计划 {}", id),
        &format!("计划已删除：{}", id),
    );
    Ok(())
}

// ---------------------------------------------------------------- 备份与巡检

fn act_backup_add(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let mode = if arg_i64(p, "BackupMode", 0) == 2 {
        "copy"
    } else {
        "zip"
    };
    let keep = arg_i64(p, "Keep", 3);
    let time = arg_str(p, "Time", "02:00");
    let run_as = if arg_i64(p, "RunAs", 0) == 2 {
        "system"
    } else {
        "user"
    };
    let dry = arg_bool(p, "DryRun", false);
    let args = json!({
        "Name": arg_str(p, "Name", "目录备份"),
        "Source": arg_str(p, "Source", ""),
        "Target": arg_str(p, "Target", ""),
        "BackupMode": mode,
        "Keep": keep,
        "Time": time,
        "RunAs": run_as,
        "DryRun": dry,
    });
    let env = call("ops", "backup-add", &args, ctx)?;
    let d = env_data(&env);
    log_dry_or_ok(
        log,
        dry,
        &format!(
            "[预览] 将添加备份任务：{}（{} → {}，{}，保留 {} 份）",
            arg_str(&d, "Name", ""),
            arg_str(p, "Source", ""),
            arg_str(p, "Target", ""),
            mode,
            keep
        ),
        &format!(
            "备份任务已添加：{}（{}） → {}（{}，每天 {}，保留 {} 份）",
            arg_str(&d, "Name", ""),
            arg_str(&d, "Id", ""),
            arg_str(&d, "Target", ""),
            mode,
            time,
            keep
        ),
    );
    Ok(())
}

fn act_backup_run(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let dry = arg_bool(p, "DryRun", false);
    let env = call(
        "ops",
        "backup-run",
        &json!({ "Id": arg_str(p, "Id", ""), "DryRun": dry }),
        ctx,
    )?;
    let d = env_data(&env);
    if d.is_object() {
        log.ok(&format!(
            "已生成 {}（{} MB），清理 {} 份旧备份",
            arg_str(&d, "File", ""),
            arg_str(&d, "SizeMB", ""),
            arg_i64(&d, "Removed", 0)
        ));
    } else if dry {
        log.dry(&format!("[预览] 将执行备份任务 {}", arg_str(p, "Id", "")));
    }
    Ok(())
}

fn act_backup_remove(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let id = arg_str(p, "Id", "");
    let dry = arg_bool(p, "DryRun", false);
    call(
        "ops",
        "backup-remove",
        &json!({ "Id": id, "DryRun": dry }),
        ctx,
    )?;
    log_dry_or_ok(
        log,
        dry,
        &format!("[预览] 将删除备份任务 {}", id),
        &format!("备份任务已删除：{}", id),
    );
    Ok(())
}

fn act_patrol_add(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let tmo = arg_i64(p, "TimeoutMs", 1500);
    let dry = arg_bool(p, "DryRun", false);
    let args = json!({
        "Name": arg_str(p, "Name", "端口巡检"),
        "Host": arg_str(p, "Host", "127.0.0.1"),
        "Ports": arg_str(p, "Ports", ""),
        "TimeoutMs": tmo,
        "DryRun": dry,
    });
    let env = call("ops", "patrol-add", &args, ctx)?;
    let d = env_data(&env);
    log_dry_or_ok(
        log,
        dry,
        &format!(
            "[预览] 将添加巡检目标：{} → {}:{}",
            arg_str(&d, "Name", ""),
            arg_str(&args, "Host", ""),
            arg_str(&d, "Ports", "")
        ),
        &format!(
            "巡检目标已添加：{}（{}） → {}:{}",
            arg_str(&d, "Name", ""),
            arg_str(&d, "Id", ""),
            arg_str(&args, "Host", ""),
            arg_str(&d, "Ports", "")
        ),
    );
    Ok(())
}

fn act_patrol_run(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let args = json!({
        "Id": arg_str(p, "Id", ""),
        "DryRun": arg_bool(p, "DryRun", false),
    });
    let env = call("ops", "patrol-run", &args, ctx)?;
    log.head("端口巡检");
    for r in env_items(&env) {
        let closed = r.get("Open").and_then(|v| v.as_bool()) == Some(false);
        let lvl = if closed { "WARN" } else { "INFO" };
        log.log(
            lvl,
            &format!(
                "{} → {}  {} ms  {}",
                arg_str(&r, "Port", ""),
                arg_str(&r, "Note", ""),
                arg_str(&r, "Ms", ""),
                arg_str(&r, "Owner", "")
            ),
        );
    }
    Ok(())
}

fn act_patrol_remove(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let id = arg_str(p, "Id", "");
    let dry = arg_bool(p, "DryRun", false);
    call(
        "ops",
        "patrol-remove",
        &json!({ "Id": id, "DryRun": dry }),
        ctx,
    )?;
    log_dry_or_ok(
        log,
        dry,
        &format!("[预览] 将删除巡检目标 {}", id),
        &format!("巡检目标已删除：{}", id),
    );
    Ok(())
}

// ---------------------------------------------------------------- 下载队列

fn act_download_add(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let dry = arg_bool(p, "DryRun", false);
    let args = json!({
        "Url": arg_str(p, "Url", ""),
        "Folder": arg_str(p, "Folder", ""),
        "FileName": arg_str(p, "FileName", ""),
        "DryRun": dry,
    });
    let env = call("ops", "download-add", &args, ctx)?;
    let d = env_data(&env);
    let file = arg_str(&d, "File", "");
    if !file.is_empty() {
        log.info(&format!("目标文件：{}", file));
    }
    if dry {
        log.dry(&format!("[预览] 将下载 {} 到 {}", arg_str(p, "Url", ""), file));
    }
    Ok(())
}

fn act_download_action(
    p: &Value,
    ctx: &Ctx,
    log: &Logger,
    action: &str,
) -> Result<(), String> {
    let id = arg_str(p, "Id", "");
    let dry = arg_bool(p, "DryRun", false);
    let args = json!({ "Id": id, "Action": action, "DryRun": dry });
    call("ops", "download-action", &args, ctx)?;
    let label = match action {
        "pause" => "暂停",
        "resume" => "继续",
        "complete" => "收尾完成",
        "cancel" => "取消",
        "remove" => "移除",
        other => other,
    };
    log_dry_or_ok(
        log,
        dry,
        &format!("[预览] 下载 {} 将{}", id, label),
        &format!("下载 {} 已{}", id, label),
    );
    Ok(())
}

// ---------------------------------------------------------------- 性能历史 / 告警 / 事件

fn act_metrics_sample(_p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let env = call("metrics", "sample", &json!({}), ctx)?;
    let d = env_data(&env);
    log.ok(&format!(
        "性能样本：CPU {}% · 内存 {}% · 系统盘可用 {} GB · 进程 {}",
        arg_str(&d, "CpuPct", ""),
        arg_str(&d, "MemPct", ""),
        arg_str(&d, "DiskFreeGB", ""),
        arg_str(&d, "ProcCount", "")
    ));
    Ok(())
}

fn act_metrics_report(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let days = arg_i64(p, "Days", 7);
    let env = call("metrics", "report", &json!({ "Days": days }), ctx)?;
    let d = env_data(&env);
    log.ok(&format!(
        "性能报表已生成：{}（{} 天）",
        arg_str(&d, "File", ""),
        arg_i64(&d, "Days", days)
    ));
    Ok(())
}

fn act_metrics_task_install(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let interval = arg_i64(p, "IntervalMin", 5);
    let dry = arg_bool(p, "DryRun", false);
    let env = call(
        "metrics",
        "metrics-task-install",
        &json!({ "IntervalMin": interval, "DryRun": dry }),
        ctx,
    )?;
    let d = env_data(&env);
    log_dry_or_ok(
        log,
        dry,
        &format!("[预览] 将安装性能采样计划任务 ScmPlus-Metrics（每 {} 分钟）", interval),
        &format!(
            "已安装性能采样计划任务 ScmPlus-Metrics（每 {} 分钟，状态 {}）",
            interval,
            arg_str(&d, "State", "")
        ),
    );
    Ok(())
}

fn act_metrics_task_remove(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let dry = arg_bool(p, "DryRun", false);
    call(
        "metrics",
        "metrics-task-remove",
        &json!({ "DryRun": dry }),
        ctx,
    )?;
    log_dry_or_ok(
        log,
        dry,
        "[预览] 将移除性能采样计划任务 ScmPlus-Metrics",
        "已移除性能采样计划任务 ScmPlus-Metrics",
    );
    Ok(())
}

fn act_alert_rule_add(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let metrics = ["cpu", "mem", "diskfree", "diskpct", "event"];
    let mut mi = arg_i64(p, "Metric", 0);
    if mi < 1 || mi > 5 {
        mi = 1;
    }
    let metric = metrics[(mi - 1) as usize];
    let op = if arg_i64(p, "Operator", 0) == 2 {
        "lt"
    } else {
        "gt"
    };
    let threshold = arg_f64(p, "Threshold", 0.0);
    let duration_min = arg_i64(p, "DurationMin", 5);
    let cooldown_min = arg_i64(p, "CooldownMin", 30);
    let action_id = arg_str(p, "ActionId", "");
    let action = if action_id.is_empty() { "notify" } else { "action" };
    let args = json!({
        "Name": arg_str(p, "Name", "告警规则"),
        "Metric": metric,
        "Operator": op,
        "Threshold": threshold,
        "DurationMin": duration_min,
        "EventId": arg_str(p, "EventId", ""),
        "Action": action,
        "ActionId": action_id,
        "CooldownMin": cooldown_min,
    });
    let env = call("metrics", "alert-add", &args, ctx)?;
    let d = env_data(&env);
    log.ok(&format!(
        "已添加告警规则：{}（{}）",
        arg_str(&d, "Name", ""),
        arg_str(&d, "Id", "")
    ));
    Ok(())
}

fn act_alert_rule_remove(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let id = arg_str(p, "Id", "");
    call("metrics", "alert-remove", &json!({ "Id": id }), ctx)?;
    log.ok(&format!("已删除告警规则：{}", id));
    Ok(())
}

fn act_alert_rule_toggle(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let id = arg_str(p, "Id", "");
    let enabled = arg_bool(p, "Enabled", true);
    call(
        "metrics",
        "alert-toggle",
        &json!({ "Id": id, "Enabled": enabled }),
        ctx,
    )?;
    log.ok(&format!(
        "告警规则 {} → {}",
        id,
        if enabled { "启用" } else { "停用" }
    ));
    Ok(())
}

fn act_alert_check(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let dry = arg_bool(p, "DryRun", false);
    let env = call("metrics", "alert-check", &json!({ "DryRun": dry }), ctx)?;
    let d = env_data(&env);
    let fired = d
        .get("Fired")
        .and_then(|v| v.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    if arg_bool(&d, "Maintenance", false) {
        log.info(&format!(
            "处于维护窗口（到 {}），本次告警已静默。",
            arg_str(&d, "MaintenanceEnd", "")
        ));
    } else if fired > 0 {
        log.warn(&format!("告警检查完成：触发 {} 条规则", fired));
    } else if dry {
        log.dry("告警检查（预览）完成：没有规则触发。");
    } else {
        log.ok("告警检查完成：没有规则触发。");
    }
    Ok(())
}

fn act_alert_task_install(
    p: &Value,
    ctx: &Ctx,
    log: &Logger,
    event_subscribe: bool,
) -> Result<(), String> {
    let interval = arg_i64(p, "IntervalMin", 2);
    let dry = arg_bool(p, "DryRun", false);
    let mode = if event_subscribe {
        "event-subscribe"
    } else {
        "alert-task-install"
    };
    let env = call(
        "metrics",
        mode,
        &json!({ "IntervalMin": interval, "DryRun": dry }),
        ctx,
    )?;
    let d = env_data(&env);
    if event_subscribe {
        log_dry_or_ok(
            log,
            dry,
            &format!(
                "[预览] 将订阅关键事件 ScmPlus-Alerts（每 {} 分钟检查）",
                interval
            ),
            &format!(
                "已订阅关键事件 ScmPlus-Alerts（每 {} 分钟，状态 {}）",
                interval,
                arg_str(&d, "State", "")
            ),
        );
    } else {
        log_dry_or_ok(
            log,
            dry,
            &format!("[预览] 将安装告警检查计划任务 ScmPlus-Alerts（每 {} 分钟）", interval),
            &format!(
                "已安装告警检查计划任务 ScmPlus-Alerts（每 {} 分钟，状态 {}）",
                interval,
                arg_str(&d, "State", "")
            ),
        );
    }
    Ok(())
}

fn act_event_unsubscribe(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let dry = arg_bool(p, "DryRun", false);
    call(
        "metrics",
        "event-unsubscribe",
        &json!({ "DryRun": dry }),
        ctx,
    )?;
    log_dry_or_ok(
        log,
        dry,
        "[预览] 将取消事件订阅并删除 ScmPlus-Alerts",
        "已取消事件订阅并删除 ScmPlus-Alerts",
    );
    Ok(())
}

fn act_maintenance_start(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let minutes = arg_i64(p, "Minutes", 60);
    let reason = arg_str(p, "Reason", "维护窗口");
    let dry = arg_bool(p, "DryRun", false);
    if dry {
        log.dry(&format!(
            "[预览] 将开始 {} 分钟维护窗口：{}",
            minutes, reason
        ));
        return Ok(());
    }
    let env = call(
        "metrics",
        "maintenance-start",
        &json!({ "Minutes": minutes, "Reason": reason }),
        ctx,
    )?;
    let d = env_data(&env);
    log.ok(&format!(
        "维护窗口已开启：{} → {}（{}）",
        arg_str(&d, "Start", ""),
        arg_str(&d, "End", ""),
        arg_str(&d, "Reason", &reason)
    ));
    Ok(())
}

fn act_maintenance_stop(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    if arg_bool(p, "DryRun", false) {
        log.dry("[预览] 将结束维护窗口");
        return Ok(());
    }
    call("metrics", "maintenance-stop", &json!({}), ctx)?;
    log.ok("维护窗口已结束。");
    Ok(())
}

// ---------------------------------------------------------------- 报告中心

fn act_report_bundle(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let out_file = arg_str(p, "OutFile", "");
    if arg_bool(p, "DryRun", false) {
        log.dry(&format!("[预览] 将打包最近报表到 {}", out_file));
        return Ok(());
    }
    let env = call(
        "reports",
        "bundle",
        &json!({ "OutFile": out_file }),
        ctx,
    )?;
    let d = env_data(&env);
    log.ok(&format!(
        "报告包已生成：{}（{} 个文件，{} KB，SHA256 {}）",
        arg_str(&d, "File", ""),
        arg_i64(&d, "Count", 0),
        arg_str(&d, "SizeKB", ""),
        arg_str(&d, "Sha256", "")
    ));
    Ok(())
}

fn act_report_send(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let title = arg_str(p, "Title", "SCM 报告");
    let text = arg_str(p, "Text", "");
    let dry = arg_bool(p, "DryRun", false);
    let args = json!({ "Title": title, "Text": text, "DryRun": dry });
    let env = call("reports", "send", &args, ctx)?;
    let d = env_data(&env);
    let file = arg_str(&d, "File", "");
    if dry {
        log.dry(&format!("[预览] 已生成报告包 {}（通知为预览，未真正发送）", file));
    } else {
        let notify = d.get("Notify").cloned().unwrap_or(Value::Null);
        if arg_bool(&notify, "Sent", false) {
            log.ok(&format!("报告已发送：{}（通知：{}）", file, arg_str(&notify, "Channels", "")));
        } else {
            log.warn(&format!(
                "报告包已生成：{}；通知未发送：{}",
                file,
                arg_str(&notify, "Error", "")
            ));
        }
    }
    Ok(())
}

fn act_report_task_install(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let time = arg_str(p, "Time", "08:00");
    let send = arg_bool(p, "Send", false);
    let dry = arg_bool(p, "DryRun", false);
    let args = json!({ "Send": send, "Time": time, "DryRun": dry });
    let env = call("reports", "task-install", &args, ctx)?;
    let d = env_data(&env);
    log_dry_or_ok(
        log,
        dry,
        &format!("[预览] 将安装每日报告任务 ScmPlus-Reports（每天 {}）", time),
        &format!(
            "已安装每日报告任务 ScmPlus-Reports（每天 {}，{}，状态 {}）",
            time,
            if send { "打包后发送邮件" } else { "仅打包" },
            arg_str(&d, "State", "")
        ),
    );
    Ok(())
}

fn act_report_task_remove(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let dry = arg_bool(p, "DryRun", false);
    call(
        "reports",
        "task-remove",
        &json!({ "DryRun": dry }),
        ctx,
    )?;
    log_dry_or_ok(
        log,
        dry,
        "[预览] 将取消每日报告任务 ScmPlus-Reports",
        "已取消每日报告任务 ScmPlus-Reports",
    );
    Ok(())
}

// ---------------------------------------------------------------- 批量管理 / 远程运维

fn log_batch_result(log: &Logger, env: &Value, label: &str) {
    let d = env_data(env);
    let total = arg_i64(&d, "Total", 0);
    let succeeded = arg_i64(&d, "Succeeded", 0);
    let failed = arg_i64(&d, "Failed", 0);
    let skipped = arg_i64(&d, "Skipped", -1);
    let lvl = if failed > 0 { "WARN" } else { "OK" };
    let msg = if skipped >= 0 {
        format!(
            "{}完成：主机 {} 台，成功 {}、失败 {}、跳过 {}",
            label, total, succeeded, failed, skipped
        )
    } else {
        format!(
            "{}完成：主机 {} 台，成功 {}、失败 {}",
            label, total, succeeded, failed
        )
    };
    log.log(lvl, &msg);
    let file = arg_str(&d, "File", "");
    if !file.is_empty() {
        log.info(&format!("逐机结果文件：{}", file));
    }
}

fn act_batch_exec(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let args = json!({
        "HostSpec": arg_str(p, "HostSpec", ""),
        "Command": arg_str(p, "Command", ""),
        "TimeoutSec": arg_i64(p, "TimeoutSec", 120),
    });
    let env = call("batch", "exec", &args, ctx)?;
    log_batch_result(log, &env, "批量执行");
    Ok(())
}

fn act_batch_collect(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let args = json!({
        "HostSpec": arg_str(p, "HostSpec", ""),
        "TimeoutSec": arg_i64(p, "TimeoutSec", 90),
    });
    let env = call("batch", "collect", &args, ctx)?;
    log_batch_result(log, &env, "批量采集");
    Ok(())
}

fn act_batch_install(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let manager = if arg_i64(p, "Manager", 0) == 2 {
        "winget"
    } else {
        "choco"
    };
    let args = json!({
        "HostSpec": arg_str(p, "HostSpec", ""),
        "Package": arg_str(p, "Package", ""),
        "Manager": manager,
    });
    let env = call("batch", "install", &args, ctx)?;
    log_batch_result(log, &env, &format!("批量安装（{}）", manager));
    Ok(())
}

fn act_batch_upload(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let args = json!({
        "HostSpec": arg_str(p, "HostSpec", ""),
        "LocalPath": arg_str(p, "LocalPath", ""),
        "RemotePath": arg_str(p, "RemotePath", "C:\\Windows\\Temp"),
    });
    let env = call("batch", "upload", &args, ctx)?;
    log_batch_result(log, &env, "批量上传");
    Ok(())
}

fn act_batch_download(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let args = json!({
        "HostSpec": arg_str(p, "HostSpec", ""),
        "RemotePath": arg_str(p, "RemotePath", ""),
        "OutDir": arg_str(p, "OutDir", ""),
    });
    let env = call("batch", "download", &args, ctx)?;
    log_batch_result(log, &env, "批量下载");
    Ok(())
}

fn act_batch_script(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let args = json!({
        "HostSpec": arg_str(p, "HostSpec", ""),
        "LocalScript": arg_str(p, "LocalScript", ""),
        "TimeoutSec": arg_i64(p, "TimeoutSec", 300),
    });
    let env = call("batch", "script", &args, ctx)?;
    log_batch_result(log, &env, "批量分发脚本");
    Ok(())
}

fn act_remote_run(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let spec = arg_str(p, "Hosts", "");
    let cmd = arg_str(p, "Command", "");
    let mut timeout = arg_i64(p, "TimeoutSec", 120);
    if timeout < 10 {
        timeout = 10;
    }
    if timeout > 1800 {
        timeout = 1800;
    }
    let cont = arg_bool(p, "ContinueOnError", true);
    let task_id = arg_str(p, "__TaskId", "");
    let dry = arg_bool(p, "DryRun", false);

    if dry {
        let hosts = crate::remote::resolve_host_targets(ctx, &spec)?;
        log.head("远程批量（预览）");
        log.info(&format!("将要对 {} 台主机执行命令：", hosts.len()));
        for h in &hosts {
            log.info(&format!(
                "  {}  {}:{}  认证={}",
                arg_str(h, "Name", ""),
                arg_str(h, "Address", ""),
                arg_str(h, "Port", ""),
                arg_str(h, "Auth", "")
            ));
        }
        log.dry(&format!("命令：{}", cmd));
        return Ok(());
    }

    let r = crate::remote::invoke_remote_batch(ctx, &spec, &cmd, timeout, cont, &task_id, true)?;
    log.head("远程批量结果");
    log.log(
        if r.failed > 0 { "WARN" } else { "OK" },
        &format!(
            "主机 {} 台：成功 {}、失败 {}、跳过 {}",
            r.total, r.succeeded, r.failed, r.skipped
        ),
    );
    for x in &r.results {
        log.info(&format!(
            "----- {}（{}） {}  {} 秒 -----",
            arg_str(x, "Name", ""),
            arg_str(x, "Address", ""),
            arg_str(x, "Status", ""),
            arg_str(x, "DurationSec", "")
        ));
        let output = arg_str(x, "Output", "");
        if !output.is_empty() {
            for ln in output.lines() {
                log.info(&format!("  {}", ln));
            }
        }
        let err = arg_str(x, "Error", "");
        if !err.is_empty() {
            log.error(&format!("  {}", err));
        }
    }
    log.info(&format!("逐机结果文件：{}", r.file));
    if r.failed > 0 {
        return Err(format!("{} 台主机执行失败，详见 {}", r.failed, r.file));
    }
    Ok(())
}

// ---------------------------------------------------------------- 网络诊断 / 进程分析

fn act_netdiag_scan(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let args = json!({
        "Target": arg_str(p, "Target", "127.0.0.1"),
        "Ports": arg_str(p, "Ports", "80,443,3389"),
        "TimeoutMs": arg_i64(p, "TimeoutMs", 800),
    });
    let env = call("diag", "scan", &args, ctx)?;
    let d = env_data(&env);
    let items = env_items(&env);
    let open_count = items
        .iter()
        .filter(|x| x.get("Open").and_then(|v| v.as_bool()) == Some(true))
        .count();
    log.ok(&format!(
        "端口扫描 {}：共 {} 个端口，开放 {} 个",
        arg_str(&d, "Target", ""),
        items.len(),
        open_count
    ));
    for x in &items {
        if x.get("Open").and_then(|v| v.as_bool()) == Some(true) {
            log.info(&format!(
                "  {} 开放（{} ms，PID {} {}）",
                arg_str(x, "Port", ""),
                arg_str(x, "LatencyMs", ""),
                arg_str(x, "PID", ""),
                arg_str(x, "Process", "")
            ));
        }
    }
    Ok(())
}

fn act_netdiag_dns(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let args = json!({
        "Name": arg_str(p, "Name", ""),
        "Server": arg_str(p, "Server", ""),
    });
    let env = call("diag", "dns", &args, ctx)?;
    let d = env_data(&env);
    let items = env_items(&env);
    log.ok(&format!(
        "DNS 解析 {}：{} 条记录",
        arg_str(&d, "Name", ""),
        items.len()
    ));
    for x in &items {
        log.info(&format!(
            "  {} {} {} (TTL {})",
            arg_str(x, "Name", ""),
            arg_str(x, "Type", ""),
            arg_str(x, "Value", ""),
            arg_str(x, "TTL", "")
        ));
    }
    Ok(())
}

fn act_netdiag_connectivity(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let args = json!({
        "Targets": arg_str(p, "Targets", "127.0.0.1:445"),
    });
    let env = call("diag", "connectivity", &args, ctx)?;
    let items = env_items(&env);
    let ok_count = items
        .iter()
        .filter(|x| x.get("Ok").and_then(|v| v.as_bool()) == Some(true))
        .count();
    log.ok(&format!(
        "连通性测试：{} 个目标，通 {} 个，不通 {} 个",
        items.len(),
        ok_count,
        items.len() - ok_count
    ));
    for x in &items {
        let ok = x.get("Ok").and_then(|v| v.as_bool()) == Some(true);
        log.log(
            if ok { "OK" } else { "WARN" },
            &format!(
                "  {} → {}  {} ms",
                arg_str(x, "Target", ""),
                if ok { "通" } else { "不通" },
                arg_str(x, "LatencyMs", "")
            ),
        );
    }
    Ok(())
}

fn act_netdiag_capture(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let seconds = arg_i64(p, "Seconds", 30);
    let dry = arg_bool(p, "DryRun", false);
    let args = json!({ "Seconds": seconds, "DryRun": dry });
    let env = call("diag", "capture", &args, ctx)?;
    let d = env_data(&env);
    if dry {
        log.dry(&format!(
            "[预览] 将抓包 {} 秒 → {}",
            arg_i64(&d, "Seconds", seconds),
            arg_str(&d, "File", "")
        ));
    } else {
        log.ok(&format!(
            "抓包完成：{}（{} MB）",
            arg_str(&d, "File", ""),
            arg_str(&d, "SizeMB", "")
        ));
    }
    Ok(())
}

fn act_netdiag_capture_stop(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    if arg_bool(p, "DryRun", false) {
        log.dry("[预览] 将停止 pktmon 抓包");
        return Ok(());
    }
    call("diag", "capture-stop", &json!({}), ctx)?;
    log.ok("已停止 pktmon 抓包。");
    Ok(())
}

fn act_proc_snapshot(_p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let env = call("diag", "proc-snapshot", &json!({}), ctx)?;
    let d = env_data(&env);
    log.ok(&format!(
        "已记录 Top {} 进程快照：{}",
        arg_i64(&d, "Count", 0),
        arg_str(&d, "File", "")
    ));
    Ok(())
}

fn act_proc_kill(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let id = arg_i64(p, "Id", 0);
    let dry = arg_bool(p, "DryRun", false);
    call(
        "diag",
        "proc-kill",
        &json!({ "Id": id, "DryRun": dry }),
        ctx,
    )?;
    log_dry_or_ok(
        log,
        dry,
        &format!("[预览] 将结束进程 {}", id),
        &format!("已结束进程 {}", id),
    );
    Ok(())
}

// ---------------------------------------------------------------- 老版本工具箱

fn act_legacy_hostname(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let name = arg_str(p, "Name", "");
    let dry = arg_bool(p, "DryRun", false);
    call(
        "legacy",
        "legacy-hostname",
        &json!({ "Name": name, "DryRun": dry }),
        ctx,
    )?;
    log_dry_or_ok(
        log,
        dry,
        &format!("[预览] 计算机名将设为：{}", name),
        &format!("计算机名已修改为 {}，重启后生效", name),
    );
    Ok(())
}

fn act_legacy_timezone(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let zone = arg_str(p, "Zone", "");
    let dry = arg_bool(p, "DryRun", false);
    call(
        "legacy",
        "legacy-timezone",
        &json!({ "Zone": zone, "DryRun": dry }),
        ctx,
    )?;
    log_dry_or_ok(
        log,
        dry,
        &format!("[预览] 时区将设为：{}", zone),
        &format!("时区已设为 {}", zone),
    );
    Ok(())
}

fn act_legacy_rdp(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let enable = arg_i64(p, "Enable", 0) != 2;
    let nla = arg_i64(p, "Nla", 0) != 2;
    let port = arg_i64(p, "Port", 0);
    let dry = arg_bool(p, "DryRun", false);
    let args = json!({
        "Enable": enable,
        "Nla": nla,
        "Port": port,
        "DryRun": dry,
    });
    call("legacy", "legacy-rdp", &args, ctx)?;
    let port_text = if port > 0 {
        port.to_string()
    } else {
        "不变".to_string()
    };
    if dry {
        log.dry(&format!(
            "[预览] 将设置 RDP：允许连接={}  NLA={}  端口={}",
            if enable { "是" } else { "否" },
            if nla { "是" } else { "否" },
            port_text
        ));
    } else {
        log.ok(&format!(
            "远程桌面设置已写入：允许连接={}  NLA={}  端口={}",
            if enable { "是" } else { "否" },
            if nla { "是" } else { "否" },
            port_text
        ));
    }
    Ok(())
}

fn act_legacy_winrm(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let enable = arg_i64(p, "Enable", 0) != 2;
    let dry = arg_bool(p, "DryRun", false);
    call(
        "legacy",
        "legacy-winrm",
        &json!({ "Enable": enable, "DryRun": dry }),
        ctx,
    )?;
    log_dry_or_ok(
        log,
        dry,
        &format!(
            "[预览] WinRM 将{}",
            if enable { "启用" } else { "停止并禁用" }
        ),
        &format!("WinRM 已{}", if enable { "启用" } else { "停止并禁用" }),
    );
    Ok(())
}

fn act_legacy_fw_port(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let proto = if arg_i64(p, "Protocol", 0) == 2 {
        "UDP"
    } else {
        "TCP"
    };
    let port = arg_str(p, "Port", "");
    let dry = arg_bool(p, "DryRun", false);
    let args = json!({
        "Name": arg_str(p, "Name", ""),
        "Port": port,
        "Protocol": proto,
        "DryRun": dry,
    });
    call("legacy", "legacy-fw-port", &args, ctx)?;
    log_dry_or_ok(
        log,
        dry,
        &format!("[预览] 将放行防火墙 {} 端口 {}", proto, port),
        &format!("防火墙已放行 {} 端口 {}", proto, port),
    );
    Ok(())
}

fn act_legacy_prereq(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let ids = ["dotnet48", "wmf51", "vcpp"];
    let mut i = arg_i64(p, "Component", 0);
    if i < 1 || i > 3 {
        i = 1;
    }
    let component = ids[(i - 1) as usize];
    let dry = arg_bool(p, "DryRun", false);
    call(
        "legacy",
        "legacy-prereq",
        &json!({ "Component": component, "DryRun": dry }),
        ctx,
    )?;
    log_dry_or_ok(
        log,
        dry,
        &format!("[预览] 将下载并静默安装：{}", component),
        &format!("运行库安装完成：{}", component),
    );
    Ok(())
}

fn act_legacy_tune(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let keys = ["uac", "dep", "hibernate", "pagefile", "power", "timesync", "ipv6"];
    let mut i = arg_i64(p, "Item", 0);
    if i < 1 || i > 7 {
        i = 1;
    }
    let key = keys[(i - 1) as usize];
    let value = arg_str(p, "Value", "");
    let dry = arg_bool(p, "DryRun", false);
    call(
        "legacy",
        "legacy-tune",
        &json!({ "Key": key, "Value": value, "DryRun": dry }),
        ctx,
    )?;
    log_dry_or_ok(
        log,
        dry,
        &format!("[预览] 系统调优 {} 将设为：{}", key, value),
        &format!("系统调优 {} 已设为 {}", key, value),
    );
    Ok(())
}
