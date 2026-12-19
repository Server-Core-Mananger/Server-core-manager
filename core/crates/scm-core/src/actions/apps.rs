//! 动作分组：apps（应用商店 / 运行库 / 数据库 / 角色与功能 / dsh / 附属工具）

use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};

use regex::Regex;
use serde_json::{json, Value};

use crate::actions::Logger;
use crate::ctx::{arg_bool, arg_i64, arg_str, arg_str_list, Ctx};
use scm_sys::dynamic::{sym_as, Module};
use scm_sys::process::run as run_cmd;
use scm_sys::{is_admin, last_error_message, to_wide};

pub fn run(id: &str, p: &Value, ctx: &Ctx, log: &Logger) -> Option<Result<(), String>> {
    let res = match id {
        // ---------------- 应用商店 ----------------
        "pkg-source-status" => pkg_source_status(ctx, log),
        "pkg-install-choco" => pkg_install_choco(p, log),
        "pkg-install" => pkg_install_action(p, log),
        "store-install" => store_install_action(p, ctx, log),
        "store-queue" => store_queue_action(p, ctx, log),
        "manifest-export" => manifest_export(p, ctx, log),
        "manifest-import" => manifest_import(p, ctx, log),
        "pkg-info" => pkg_info(p, ctx, log),
        "pkg-uninstall" => pkg_uninstall_action(p, log),
        // ---------------- 运行库 ----------------
        "runtime-status" => runtime_status(ctx, log),
        "runtime-install" => runtime_install_action(p, ctx, log),
        "runtime-switch" => runtime_switch_action(p, ctx, log),
        "runtime-remove" => runtime_remove_action(p, ctx, log),
        "runtime-path" => runtime_path_action(ctx, log),
        // ---------------- 数据库 ----------------
        "db-status" => db_status(ctx, log),
        "db-install" => db_install_action(p, ctx, log),
        "db-init" => db_init_action(p, ctx, log),
        "db-service" => db_service_action(p, ctx, log),
        "db-backup" => db_backup_action(p, ctx, log),
        "db-createdb" => db_createdb_action(p, ctx, log),
        "db-restore" => db_restore_action(p, ctx, log),
        // ---------------- 角色与功能 ----------------
        "role-status" => role_status(ctx, log),
        "role-install" => role_install_action(p, ctx, log, false),
        "role-batch-install" => role_install_action(p, ctx, log, true),
        "role-remove" => role_remove_action(p, ctx, log, false),
        "role-batch-remove" => role_remove_action(p, ctx, log, true),
        // ---------------- AI 辅助 ----------------
        "dsh-status" => dsh_status(ctx, log),
        "dsh-install" => dsh_install_action(p, ctx, log),
        "dsh-launch" => dsh_launch_action(p, ctx, log),
        // ---------------- SCM 附属 ----------------
        "plugin-download-github" => plugin_download("github", p, ctx, log),
        "plugin-download-gitee" => plugin_download("gitee", p, ctx, log),
        _ => return None,
    };
    Some(res)
}

// ---------------------------------------------------------------- 通用小工具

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

fn sval(v: &Value, key: &str) -> String {
    v.get(key).map(ps_string).unwrap_or_default()
}

fn bval(v: &Value, key: &str) -> bool {
    match v.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64().map(|x| x != 0).unwrap_or(false),
        Some(Value::String(s)) => {
            let t = s.trim().to_ascii_lowercase();
            t == "true" || t == "1"
        }
        _ => false,
    }
}

fn ival(v: &Value, key: &str) -> i64 {
    match v.get(key) {
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|f| f.round() as i64))
            .unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse::<i64>().unwrap_or(0),
        Some(Value::Bool(b)) => {
            if *b {
                1
            } else {
                0
            }
        }
        _ => 0,
    }
}

fn arr<'a>(v: &'a Value, key: &str) -> Vec<&'a Value> {
    match v.get(key) {
        Some(Value::Array(a)) => a.iter().collect(),
        Some(Value::Null) | None => Vec::new(),
        Some(other) => vec![other],
    }
}

fn str_list(v: &Value, key: &str) -> Vec<String> {
    arr(v, key)
        .into_iter()
        .map(|x| ps_string(x))
        .filter(|s| !s.trim().is_empty())
        .collect()
}

fn fmt_bool(v: bool) -> &'static str {
    if v {
        "是"
    } else {
        "否"
    }
}

fn pad_right(s: &str, width: usize) -> String {
    let n = s.chars().count();
    if n >= width {
        s.to_string()
    } else {
        let mut out = s.to_string();
        for _ in 0..(width - n) {
            out.push(' ');
        }
        out
    }
}

fn log_lines(log: &Logger, text: &str, level: &str) {
    for line in text.lines() {
        let l = line.trim_end_matches('\r');
        if l.trim().is_empty() {
            continue;
        }
        log.log(level, l);
    }
}

fn fail<T>(log: &Logger, msg: &str) -> Result<T, String> {
    log.error(msg);
    Err(msg.to_string())
}

/// 校验模块封套的 Error 字段；非空则记日志并转 Err
fn check_env(env: &Value, log: &Logger) -> Result<(), String> {
    let err = sval(env, "Error");
    if !err.is_empty() {
        log.error(&err);
        return Err(err);
    }
    Ok(())
}

fn first_item(env: &Value) -> Value {
    env.get("Items")
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
        .cloned()
        .unwrap_or(Value::Null)
}

fn combo_index(v: Option<&Value>, default: i64) -> i64 {
    match v {
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|f| f.round() as i64))
            .unwrap_or(default),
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

// ---------------------------------------------------------------- 包管理器可执行文件解析

fn path_extensions() -> Vec<String> {
    let raw = std::env::var("PATHEXT").unwrap_or_else(|_| {
        ".COM;.EXE;.BAT;.CMD;.VBS;.VBE;.JS;.JSE;.WSF;.WSH;.MSC".to_string()
    });
    raw.split(';')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

fn find_file_ci(dir: &Path, name: &str) -> Option<PathBuf> {
    if let Ok(rd) = fs::read_dir(dir) {
        for ent in rd.flatten() {
            if ent.file_name().to_string_lossy().eq_ignore_ascii_case(name) {
                let p = ent.path();
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    let direct = dir.join(name);
    if direct.is_file() {
        return Some(direct);
    }
    None
}

fn resolve_on_path(id: &str) -> Option<String> {
    let path_var = std::env::var("PATH").ok()?;
    let exts = path_extensions();
    for raw_dir in path_var.split(';') {
        let mut dir = raw_dir.trim();
        if dir.is_empty() {
            continue;
        }
        if dir.starts_with('"') && dir.ends_with('"') && dir.len() >= 2 {
            dir = &dir[1..dir.len() - 1];
        }
        let base = Path::new(dir);
        // PowerShell 的 ExternalScript（.ps1）优先级高于 Application
        if let Some(p) = find_file_ci(base, &format!("{}.ps1", id)) {
            return Some(p.to_string_lossy().into_owned());
        }
        for ext in &exts {
            if let Some(p) = find_file_ci(base, &format!("{}{}", id, ext)) {
                return Some(p.to_string_lossy().into_owned());
            }
        }
        if let Some(p) = find_file_ci(base, id) {
            return Some(p.to_string_lossy().into_owned());
        }
    }
    None
}

fn resolve_pkg_exe(id: &str) -> String {
    if let Some(p) = resolve_on_path(id) {
        return p;
    }
    let mut cands: Vec<String> = Vec::new();
    match id {
        "choco" => {
            if let Ok(pd) = std::env::var("ProgramData") {
                if !pd.is_empty() {
                    cands.push(
                        Path::new(&pd)
                            .join("chocolatey\\bin\\choco.exe")
                            .to_string_lossy()
                            .into_owned(),
                    );
                }
            }
            cands.push("C:\\ProgramData\\chocolatey\\bin\\choco.exe".to_string());
        }
        "scoop" => {
            if let Ok(s) = std::env::var("SCOOP") {
                if !s.is_empty() {
                    cands.push(
                        Path::new(&s)
                            .join("shims\\scoop.cmd")
                            .to_string_lossy()
                            .into_owned(),
                    );
                }
            }
            if let Ok(up) = std::env::var("USERPROFILE") {
                if !up.is_empty() {
                    cands.push(
                        Path::new(&up)
                            .join("scoop\\shims\\scoop.cmd")
                            .to_string_lossy()
                            .into_owned(),
                    );
                }
            }
            cands.push("C:\\ProgramData\\scoop\\shims\\scoop.cmd".to_string());
        }
        _ => {}
    }
    for c in cands {
        if Path::new(&c).is_file() {
            return c;
        }
    }
    String::new()
}

/// 解析出来的显示路径是 .ps1 时，实际执行换成同目录的 .cmd/.exe
fn runnable_path(path: &str, id: &str) -> String {
    let p = Path::new(path);
    let ext = p
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ext == "ps1" {
        if let Some(dir) = p.parent() {
            for e in ["cmd", "exe", "bat", "com"] {
                let c = dir.join(format!("{}.{}", id, e));
                if c.is_file() {
                    return c.to_string_lossy().into_owned();
                }
            }
            let bare = dir.join(id);
            if bare.is_file() {
                return bare.to_string_lossy().into_owned();
            }
        }
    }
    path.to_string()
}

fn normal_source(p: &Value) -> String {
    match p.get("Source") {
        Some(Value::Number(n)) => {
            let i = n.as_i64().unwrap_or(1);
            if i == 2 {
                "scoop".to_string()
            } else if i == 3 {
                "npm".to_string()
            } else {
                "choco".to_string()
            }
        }
        Some(Value::String(s)) => {
            let t = s.trim();
            match t.to_ascii_lowercase().as_str() {
                "2" | "scoop" => "scoop".to_string(),
                "3" | "npm" => "npm".to_string(),
                "1" | "choco" | "chocolatey" => "choco".to_string(),
                other => match other.parse::<i64>() {
                    Ok(2) => "scoop".to_string(),
                    Ok(3) => "npm".to_string(),
                    _ => "choco".to_string(),
                },
            }
        }
        _ => "choco".to_string(),
    }
}

fn valid_pkg_id(id: &str, source: &str) -> bool {
    if id.trim().is_empty() {
        return false;
    }
    if source == "npm" {
        let re = Regex::new(
            r"^@[A-Za-z0-9][A-Za-z0-9\._\+\-]{0,63}/[A-Za-z0-9][A-Za-z0-9\._\+\-]{0,63}$",
        )
        .unwrap();
        if re.is_match(id) {
            return true;
        }
    }
    let re = Regex::new(r"^[A-Za-z0-9][A-Za-z0-9\._\+\-]{0,63}$").unwrap();
    re.is_match(id)
}

// ---------------------------------------------------------------- 应用商店动作

fn pkg_source_status(ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let env = crate::store::handle("status", &json!({}), ctx)
        .unwrap_or_else(|| json!({"Error": "应用商店后端不可用"}));
    check_env(&env, log)?;

    log.head("应用商店：包管理器状态");
    let items = env
        .get("Items")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let mut searchable: Vec<String> = Vec::new();
    for s in &items {
        let name = sval(s, "Name");
        let installed = bval(s, "Installed");
        let ver = sval(s, "Version");
        let path = sval(s, "Path");
        let state = if installed {
            format!("已安装 {}", ver)
        } else {
            "未安装".to_string()
        };
        log.log(
            if installed { "OK" } else { "INFO" },
            &format!("{} {}", pad_right(&name, 12), state),
        );
        if installed && !path.is_empty() {
            log.info(&format!("             {}", path));
        }
        log.info(&format!(
            "             搜索={}  安装/卸载={}  {}",
            fmt_bool(bval(s, "CanSearch")),
            fmt_bool(bval(s, "CanInstall")),
            sval(s, "Note")
        ));
        if bval(s, "CanSearch") {
            searchable.push(name);
        }
    }
    if searchable.is_empty() {
        log.warn("当前没有可用于搜索的源：先在「商店」页点「安装 Chocolatey」。");
    } else {
        log.ok(&format!("可用于搜索的源: {}", searchable.join("、")));
    }
    Ok(())
}

fn pkg_install_choco(p: &Value, log: &Logger) -> Result<(), String> {
    let url = arg_str(p, "Url", "");
    let allow_insecure = arg_bool(p, "AllowInsecure", false);
    let dry = arg_bool(p, "DryRun", false);
    install_choco(&url, allow_insecure, dry, log)
}

fn install_choco(
    url_in: &str,
    allow_insecure: bool,
    what_if: bool,
    log: &Logger,
) -> Result<(), String> {
    if !resolve_pkg_exe("choco").is_empty() {
        log.ok("Chocolatey 已经装好了。");
        return Ok(());
    }
    let url = if url_in.trim().is_empty() {
        "https://community.chocolatey.org/install.ps1".to_string()
    } else {
        url_in.to_string()
    };
    let insecure = !url.to_ascii_lowercase().starts_with("https://");
    if insecure && !allow_insecure {
        log.error(&format!("拒绝执行非 https 的安装脚本地址: {}", url));
        log.error("  这条链会以管理员身份执行下载到的内容，明文 http 等于把权限交给网络中间人。");
        log.info("  内网确实只有 http 时，加 -AllowInsecure 显式放开（会打警告）。");
        return Err(format!("拒绝执行非 https 的安装脚本地址: {}", url));
    }

    if what_if {
        log.dry("--- 预览模式，不做任何改动 ---");
        log.dry(&format!("将下载安装脚本: {}", url));
        if insecure {
            log.warn("注意：该地址不是 https（已用 -AllowInsecure 放开）。");
        }
        log.dry("将用 PowerShell 执行它（等价于官方的一行安装），装到 C:\\ProgramData\\chocolatey");
        log.dry("下载后会先检查内容像不像 PowerShell 脚本，不像就拒绝执行");
        log.dry("需要管理员权限与联网；内网环境请用 -Url 指向内网副本");
        return Ok(());
    }

    if !is_admin() {
        return fail(
            log,
            "安装 Chocolatey 需要管理员权限（工具本身以管理员运行时没问题）。",
        );
    }

    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let tmp = std::env::temp_dir().join(format!("choco-install-{}.ps1", stamp));
    let tmp_s = tmp.to_string_lossy().into_owned();
    log.step(&format!("下载安装脚本: {}", url));
    if insecure {
        log.warn("该地址不是 https（已用 -AllowInsecure 放开）—— 内容不可信，请自行确认来源。");
    }
    if let Err(e) = http_download(&url, &tmp) {
        log.error(&format!("下载失败: {}", e));
        log.warn("国内网络下可以改用内网/自建副本：动作参数里填 Url。");
        return Err(format!("下载失败: {}", e));
    }

    let len = fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
    if len < 200 {
        log.error(&format!(
            "下载到的内容只有 {} 字节，不像安装脚本，已拒绝执行。",
            len
        ));
        let _ = fs::remove_file(&tmp);
        return Err("下载到的内容不像安装脚本".to_string());
    }
    let bytes = fs::read(&tmp).unwrap_or_default();
    let head = String::from_utf8_lossy(&bytes);
    let looks_ps = Regex::new(r"(?mi)^\s*(#|param|function|\$|\<#)")
        .map(|re| re.is_match(&head))
        .unwrap_or(false);
    if !looks_ps {
        log.error("下载到的内容不像 PowerShell 脚本（开头没有注释/param/变量），已拒绝执行。");
        let _ = fs::remove_file(&tmp);
        return Err("下载到的内容不像 PowerShell 脚本".to_string());
    }

    log.step("执行安装脚本…");
    // 与原 lib 等价：官方安装脚本本体是 PowerShell 脚本，落盘校验后用系统自带的
    // powershell.exe 执行（不使用 iex，出问题有文件可查）。
    let o = run_cmd(
        "powershell.exe",
        &[
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
            &tmp_s,
        ],
        None,
        900000,
    );
    let ok = o.code == Some(0);
    if o.code.is_none() && !o.timed_out {
        log.error(&format!("安装脚本执行异常: {}", o.stderr.trim()));
    }
    let _ = fs::remove_file(&tmp);

    if resolve_on_path("choco").is_some() {
        log.ok("Chocolatey 安装完成，可以直接搜包了。");
        return Ok(());
    }
    let exe = resolve_pkg_exe("choco");
    if !exe.is_empty() {
        log.warn(&format!(
            "已装到 {}，但当前进程的 PATH 还没刷新 —— 工具会自动用这个路径，不用重开。",
            exe
        ));
        return Ok(());
    }
    log.warn("安装脚本跑完了，但没检测到 choco。请重开一个终端再试。");
    if ok {
        Ok(())
    } else {
        Err("安装脚本执行失败".to_string())
    }
}

fn run_pkg_command(
    exe: &str,
    display: &str,
    argv: &[String],
    log: &Logger,
) -> Result<(), String> {
    log.step(&format!("执行: {} {}", display, argv.join(" ")));
    let run_exe = runnable_path(exe, display);
    let arg_refs: Vec<&str> = argv.iter().map(|s| s.as_str()).collect();
    let o = run_cmd(&run_exe, &arg_refs, None, 3_600_000);
    if o.timed_out {
        log_lines(log, &o.combined(), "info");
        return fail(log, "命令执行超时。");
    }
    if o.code.is_none() {
        return fail(log, &format!("命令执行异常: {}", o.stderr.trim()));
    }
    log_lines(log, &o.combined(), "info");
    match o.code {
        Some(0) => {
            log.ok("命令成功（退出码 0）。");
            Ok(())
        }
        Some(c) => {
            let msg = format!("命令返回退出码 {}。", c);
            log.error(&msg);
            Err(msg)
        }
        None => fail(log, "命令执行异常。"),
    }
}

fn ensure_choco_for_install(log: &Logger, what_if: bool) -> bool {
    if !resolve_pkg_exe("choco").is_empty() {
        return true;
    }
    if what_if {
        log.dry("本机还没有包管理器 —— 下面是\"真跑时会先做的事\"：");
        let _ = install_choco("", false, true, log);
        return false;
    }
    log.step("本机没有包管理器，先自动安装 Chocolatey（Server Core 首选源，装完再继续）。");
    if install_choco("", false, false, log).is_err() {
        log.error("Chocolatey 自动安装失败，后续步骤没法继续。");
        return false;
    }
    if resolve_pkg_exe("choco").is_empty() {
        log.warn("Chocolatey 装完了但命令还解析不到 —— 请重开本工具再试一次。");
        return false;
    }
    log.ok("Chocolatey 已就绪，继续原来的操作。");
    true
}

fn pkg_install(source: &str, package: &str, what_if: bool, log: &Logger) -> Result<(), String> {
    if package.trim().is_empty() {
        return fail(log, "包名为空。");
    }
    if !valid_pkg_id(package, source) {
        return fail(
            log,
            &format!(
                "包名含非法字符: {}（只允许字母数字与 . _ + -；npm 作用域包用 @scope/name）",
                package
            ),
        );
    }

    let argv: Vec<String> = match source {
        "choco" => vec![
            "install".to_string(),
            package.to_string(),
            "-y".to_string(),
            "--no-progress".to_string(),
        ],
        "scoop" => vec!["install".to_string(), package.to_string()],
        "npm" => vec![
            "install".to_string(),
            "-g".to_string(),
            package.to_string(),
        ],
        other => {
            return fail(log, &format!("源 {} 暂不支持安装。", other));
        }
    };

    let mut exe = resolve_pkg_exe(source);
    if what_if {
        log.dry("--- 预览模式，不做任何改动 ---");
        if exe.is_empty() {
            log.dry(&format!(
                "本机没有 {} —— 真跑时会**先自动装包管理器**，再执行下面这条：",
                source
            ));
            if source == "choco" {
                let _ = ensure_choco_for_install(log, true);
            } else {
                log.error(&format!(
                    "本机没有 {}，且本工具只自动部署 Chocolatey（其它源请手动装）。",
                    source
                ));
            }
        }
        log.dry(&format!("将执行: {} {}", source, argv.join(" ")));
        if source == "choco" {
            log.dry("Chocolatey 安装写 C:\\ProgramData\\chocolatey，需要管理员权限。");
        }
        return Ok(());
    }

    if exe.is_empty() {
        if source == "choco" {
            if !ensure_choco_for_install(log, false) {
                return Err("Chocolatey 未就绪，无法安装。".to_string());
            }
            exe = resolve_pkg_exe("choco");
        } else {
            return fail(
                log,
                &format!(
                    "本机没有 {}，且本工具只自动部署 Chocolatey（其它源请手动装）。",
                    source
                ),
            );
        }
        if exe.is_empty() {
            return fail(log, &format!("本机没有 {} 命令。", source));
        }
    }
    if source == "choco" && !is_admin() {
        return fail(log, "Chocolatey 安装包需要管理员权限。");
    }
    run_pkg_command(&exe, source, &argv, log)
}

fn pkg_install_action(p: &Value, log: &Logger) -> Result<(), String> {
    let source = normal_source(p);
    let package = arg_str(p, "Package", "");
    let dry = arg_bool(p, "DryRun", false);
    pkg_install(&source, &package, dry, log)
}

fn pkg_uninstall_action(p: &Value, log: &Logger) -> Result<(), String> {
    let source = normal_source(p);
    let package = arg_str(p, "Package", "");
    let what_if = arg_bool(p, "DryRun", false);

    if package.trim().is_empty() {
        return fail(log, "包名为空。");
    }
    if !valid_pkg_id(&package, &source) {
        return fail(
            log,
            &format!(
                "包名含非法字符: {}（只允许字母数字与 . _ + -；npm 作用域包用 @scope/name）",
                package
            ),
        );
    }

    let argv: Vec<String> = match source.as_str() {
        "choco" => vec![
            "uninstall".to_string(),
            package.clone(),
            "-y".to_string(),
            "--no-progress".to_string(),
        ],
        "scoop" => vec!["uninstall".to_string(), package.clone()],
        "npm" => vec![
            "uninstall".to_string(),
            "-g".to_string(),
            package.clone(),
        ],
        other => {
            return fail(log, &format!("源 {} 暂不支持卸载。", other));
        }
    };

    let exe = resolve_pkg_exe(&source);
    if what_if {
        log.dry("--- 预览模式，不做任何改动 ---");
        log.dry(&format!("将执行: {} {}", source, argv.join(" ")));
        if exe.is_empty() {
            log.warn(&format!("注意：本机现在没有 {} 命令。", source));
        }
        return Ok(());
    }
    if exe.is_empty() {
        return fail(log, &format!("本机没有 {} 命令。", source));
    }
    if source == "choco" && !is_admin() {
        return fail(log, "Chocolatey 卸载包需要管理员权限。");
    }
    run_pkg_command(&exe, &source, &argv, log)
}

fn pkg_info(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let package = arg_str(p, "Package", "");
    log.head(&format!("软件包详情: {}", package));
    let env = crate::store::handle(
        "info",
        &json!({"Source": "choco", "Package": package}),
        ctx,
    )
    .unwrap_or_else(|| json!({"Error": "应用商店后端不可用"}));
    if !sval(&env, "Error").is_empty() {
        check_env(&env, log)?;
    }
    let item = first_item(&env);
    let err = sval(&item, "Error");
    if !err.is_empty() {
        log.error(&err);
        return Err(err);
    }
    let title = sval(&item, "Title");
    let version = sval(&item, "Version");
    log.ok(&format!("{}  {}", title, version));
    for (key, label) in [
        ("Published", "发布时间"),
        ("Downloads", "下载量"),
        ("Summary", "摘要"),
        ("Tags", "标签"),
        ("Site", "官网"),
        ("License", "许可证"),
        ("Url", "包页面"),
    ] {
        let v = sval(&item, key);
        if !v.is_empty() {
            log.info(&format!("{}: {}", label, v));
        }
    }
    let desc = sval(&item, "Description");
    if !desc.is_empty() {
        log.log("HEAD", "描述:");
        let lines: Vec<&str> = desc.split('\n').collect();
        for (n, l) in lines.iter().enumerate() {
            if n >= 40 {
                log.info(&format!(
                    "  …（还有更多，共 {} 行；GUI 里看完整描述）",
                    lines.len()
                ));
                break;
            }
            log.info(&format!("  {}", l.trim_end_matches('\r')));
        }
    }
    Ok(())
}

fn manifest_export(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let exe = resolve_pkg_exe("choco");
    if exe.is_empty() {
        return fail(log, "本机没有 Chocolatey，无法导出清单。");
    }
    let mut path_s = arg_str(p, "Path", "");
    if path_s.trim().is_empty() {
        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
        path_s = ctx
            .reports_dir()
            .join(format!("packages-{}.config", stamp))
            .to_string_lossy()
            .into_owned();
    }
    let path = Path::new(&path_s).to_path_buf();
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            let _ = fs::create_dir_all(dir);
        }
    }
    if path.exists() {
        let _ = fs::remove_file(&path);
    }

    log.info(&format!("导出已装清单到: {}", path_s));
    let run_exe = runnable_path(&exe, "choco");
    let out_arg = format!("--output-file-path={}", path_s);
    let o = run_cmd(
        &run_exe,
        &["export", &out_arg, "--include-version-numbers"],
        None,
        180000,
    );
    if o.code.is_none() && !o.timed_out {
        return fail(log, &format!("导出失败: {}", o.stderr.trim()));
    }
    log_lines(log, &o.combined(), "info");
    if path.exists() {
        log.ok(&format!("已导出: {}", path_s));
        Ok(())
    } else {
        fail(log, "导出命令执行了，但没有生成文件。")
    }
}

fn manifest_import(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let path_s = arg_str(p, "Path", "");
    if path_s.trim().is_empty() {
        return fail(
            log,
            "参数「Path」是空的，这个功能需要它 —— 请在界面上填好再运行。",
        );
    }
    if !Path::new(&path_s).exists() {
        return fail(log, &format!("找不到清单文件: {}", path_s));
    }
    let exe = resolve_pkg_exe("choco");
    if exe.is_empty() {
        return fail(log, "本机没有 Chocolatey，无法导入清单。");
    }
    let what_if = arg_bool(p, "DryRun", false);
    if what_if {
        log.dry("--- 预览模式，不做任何改动 ---");
        log.dry(&format!("将执行: choco install \"{}\" -y --no-progress", path_s));
        return Ok(());
    }
    log.info(&format!("从清单安装: {}", path_s));
    let run_exe = runnable_path(&exe, "choco");
    let o = run_cmd(
        &run_exe,
        &["install", &path_s, "-y", "--no-progress"],
        None,
        3_600_000,
    );
    if o.code.is_none() && !o.timed_out {
        return fail(log, &format!("导入失败: {}", o.stderr.trim()));
    }
    log_lines(log, &o.combined(), "info");
    if o.code == Some(0) {
        log.ok("清单导入完成。");
        Ok(())
    } else {
        fail(
            log,
            &format!("清单导入失败（退出码 {}）。", o.code.unwrap_or(-1)),
        )
    }
}

// ---------------------------------------------------------------- 精选库安装

fn read_store_catalog(ctx: &Ctx) -> Option<Vec<Value>> {
    let path = ctx.root.join("store").join("catalog.json");
    let raw = fs::read_to_string(&path).ok()?;
    let raw = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    let v: Value = serde_json::from_str(raw).ok()?;
    v.get("apps").and_then(|a| a.as_array()).cloned()
}

fn store_install_action(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let app_id = arg_str(p, "AppId", "");
    let dry = arg_bool(p, "DryRun", false);
    if app_id.trim().is_empty() {
        return fail(
            log,
            "参数「Id」是空的，这个功能需要它 —— 请在界面上填好再运行。",
        );
    }
    store_install(&app_id, dry, ctx, log)
}

fn store_install(app_id: &str, dry: bool, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let apps = read_store_catalog(ctx).unwrap_or_default();
    let key = app_id.trim().to_lowercase();
    let entry = apps
        .iter()
        .find(|a| sval(a, "id").trim().to_lowercase() == key)
        .cloned();
    let e = match entry {
        Some(e) => e,
        None => {
            log.info(&format!("精选库里没有 {}，按裸包安装处理。", app_id));
            return pkg_install("choco", app_id, dry, log);
        }
    };

    let id = sval(&e, "id");
    let title = if ps_truthy(e.get("name_zh").unwrap_or(&Value::Null)) {
        sval(&e, "name_zh")
    } else {
        id.clone()
    };
    log.head(&format!("安装精选应用: {} ({})", title, id));

    let compat = sval(&e, "compatibility");
    if compat.eq_ignore_ascii_case("unsupported") {
        log.error("该应用在当前系统上不兼容，已停止安装。");
        for k in str_list(&e, "known_issues") {
            log.info(&format!("  {}", k));
        }
        for a in str_list(&e, "alternatives") {
            log.info(&format!("  替代方案: {}", a));
        }
        return Err("该应用在当前系统上不兼容，已停止安装。".to_string());
    }
    if compat.eq_ignore_ascii_case("unverified") {
        log.warn("该条目尚未在真机实测（unverified），安装后请自行验证。");
    }

    // FOD 依赖
    for cap in str_list(&e, "fod_required") {
        let c = cap.trim();
        if c.is_empty() {
            continue;
        }
        let state = query_capability_state(c).unwrap_or_else(|| "Unknown".to_string());
        if !state.eq_ignore_ascii_case("Installed") {
            let msg = format!(
                "需要 FOD 组件 {}（当前 {}）。请先在「环境补全」里安装并重启。",
                c, state
            );
            return fail(log, &msg);
        }
        log.ok(&format!("FOD 已就绪: {}", c));
    }

    // 运行库 / Windows 功能依赖
    for dep in str_list(&e, "runtime_deps") {
        if dep.contains("Containers") {
            let containers_installed = role_feature_installed(ctx, "Containers");
            if containers_installed == Some(false) {
                if dry {
                    log.dry("将启用 Windows 功能: Containers");
                } else {
                    log.info("启用 Windows 功能: Containers（Docker Engine 需要）");
                    let env = crate::role::handle(
                        "install",
                        &json!({"Name": "Containers", "DryRun": false}),
                        ctx,
                    )
                    .unwrap_or_else(|| json!({"Error": "角色模块不可用"}));
                    let err = sval(&env, "Error");
                    if !err.is_empty() {
                        log.error(&format!("启用 Containers 失败: {}", err));
                        return Err(err);
                    }
                    let data = env.get("Data").cloned().unwrap_or(Value::Null);
                    if !bval(&data, "Ok") {
                        log.error("启用 Containers 失败");
                        return Err("启用 Containers 失败".to_string());
                    }
                    let restart = bval(&data, "RestartNeeded");
                    log.ok(&format!(
                        "已启用 Containers（RestartNeeded={}）",
                        if restart { "True" } else { "False" }
                    ));
                }
            } else {
                log.ok("Windows 功能 Containers 已就绪。");
            }
        } else {
            log.warn(&format!("依赖提示: {}（请确认已满足）", dep));
        }
    }

    // 主安装
    let itype = e
        .get("install")
        .map(|v| sval(v, "type"))
        .unwrap_or_default();
    let ipkg = e
        .get("install")
        .map(|v| sval(v, "id"))
        .unwrap_or_default();
    let ok = if itype.eq_ignore_ascii_case("choco") {
        pkg_install("choco", &ipkg, dry, log).is_ok()
    } else if itype.eq_ignore_ascii_case("npm") {
        if dry {
            log.dry(&format!("将执行: npm install -g {}", ipkg));
            true
        } else {
            let exe = resolve_pkg_exe("npm");
            if exe.is_empty() {
                log.error("npm 安装失败: 本机没有 npm 命令。");
                false
            } else {
                let run_exe = runnable_path(&exe, "npm");
                let o = run_cmd(&run_exe, &["install", "-g", &ipkg], None, 3_600_000);
                log_lines(log, &o.combined(), "info");
                if o.code == Some(0) {
                    true
                } else {
                    log.error(&format!("npm 安装失败（退出码 {}）。", o.code.unwrap_or(-1)));
                    false
                }
            }
        }
    } else {
        log.error(&format!(
            "该条目的安装方式暂不支持: {}（可参考 known_issues 手动安装）",
            itype
        ));
        false
    };
    if !ok {
        log.error("安装失败。");
        for k in str_list(&e, "known_issues") {
            log.info(&format!("  {}", k));
        }
        return Err("安装失败。".to_string());
    }
    if dry {
        return Ok(());
    }

    // 安装后验证
    let exe = e
        .get("launch")
        .map(|v| sval(v, "exe"))
        .unwrap_or_default();
    if exe.is_empty() {
        log.ok("安装完成。");
        return Ok(());
    }
    let mut found = resolve_on_path(&exe);
    if found.is_none() {
        let pd = std::env::var("ProgramData").unwrap_or_else(|_| "C:\\ProgramData".to_string());
        let fp = Path::new(&pd)
            .join("chocolatey")
            .join("bin")
            .join(&exe);
        if fp.is_file() {
            found = Some(fp.to_string_lossy().into_owned());
        }
    }
    if let Some(src) = found {
        log.ok(&format!("验证通过: {} → {}", exe, src));
    } else {
        log.warn(&format!(
            "安装完成，但 PATH 里还找不到 {}。可能需要重开终端（或重启）。",
            exe
        ));
    }
    Ok(())
}

/// 通过 DISM API 查询按需功能状态；不可用时返回 None（调用方按 Unknown 处理）
fn query_capability_state(cap: &str) -> Option<String> {
    #[repr(C)]
    struct DismCapabilityInfo {
        name: *const u16,
        state: i32,
    }
    type DismInitializeFn = unsafe extern "system" fn(i32, *const u16, *const u16) -> i32;
    type DismOpenSessionFn =
        unsafe extern "system" fn(*const u16, *const u16, *const u16, *mut u32) -> i32;
    type DismGetCapabilityInfoFn =
        unsafe extern "system" fn(u32, *const u16, *mut *mut DismCapabilityInfo, *mut u32) -> i32;
    type DismCloseSessionFn = unsafe extern "system" fn(u32) -> i32;
    type DismShutdownFn = unsafe extern "system" fn() -> i32;
    type DismDeleteFn = unsafe extern "system" fn(*mut c_void);

    let module = &scm_sys::dynamic::DISMAPI;
    if module.handle() == 0 {
        return None;
    }
    let init: Option<DismInitializeFn> = unsafe { sym_as(module, "DismInitialize") };
    let open: Option<DismOpenSessionFn> = unsafe { sym_as(module, "DismOpenSession") };
    let get_info: Option<DismGetCapabilityInfoFn> =
        unsafe { sym_as(module, "DismGetCapabilityInfo") };
    let close_session: Option<DismCloseSessionFn> = unsafe { sym_as(module, "DismCloseSession") };
    let shutdown: Option<DismShutdownFn> = unsafe { sym_as(module, "DismShutdown") };
    let delete: Option<DismDeleteFn> = unsafe { sym_as(module, "DismDelete") };
    let (init, open, get_info) = match (init, open, get_info) {
        (Some(a), Some(b), Some(c)) => (a, b, c),
        _ => return None,
    };

    unsafe {
        if init(0, std::ptr::null(), std::ptr::null()) < 0 {
            return None;
        }
        let online = to_wide("DISM_{53BFAE52-7480-4C8D-B9C4-0B0BBF0A1C4E}");
        let mut session: u32 = 0;
        if open(
            online.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            &mut session,
        ) < 0
        {
            if let Some(sd) = shutdown {
                sd();
            }
            return None;
        }
        let name_w = to_wide(cap);
        let mut ptr: *mut DismCapabilityInfo = std::ptr::null_mut();
        let mut count: u32 = 0;
        let hr = get_info(session, name_w.as_ptr(), &mut ptr, &mut count);
        let mut result: Option<String> = None;
        if hr >= 0 && !ptr.is_null() && count > 0 {
            let info = &*ptr;
            result = Some(
                match info.state {
                    0 => "NotPresent",
                    1 => "UninstallPending",
                    2 => "Staged",
                    3 => "Removed",
                    4 => "Installed",
                    5 => "InstallPending",
                    6 => "Superseded",
                    7 => "PartiallyInstalled",
                    _ => "Unknown",
                }
                .to_string(),
            );
        }
        if !ptr.is_null() {
            if let Some(del) = delete {
                del(ptr as *mut c_void);
            }
        }
        if let Some(close) = close_session {
            close(session);
        }
        if let Some(sd) = shutdown {
            sd();
        }
        result
    }
}

/// 查询角色/功能是否已安装；清单里没有该项时返回 None
fn role_feature_installed(ctx: &Ctx, name: &str) -> Option<bool> {
    let env = crate::role::handle("support", &json!({}), ctx)?;
    let items = env.get("Items").and_then(|v| v.as_array())?;
    for it in items {
        if sval(it, "Name").eq_ignore_ascii_case(name) {
            return Some(bval(it, "Installed"));
        }
    }
    None
}

fn store_queue_action(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let dry = arg_bool(p, "DryRun", false);
    let raw_values: Vec<String> = match p.get("AppIds") {
        Some(Value::Array(a)) => a.iter().map(ps_string).collect(),
        Some(Value::Null) | None => Vec::new(),
        Some(other) => vec![ps_string(other)],
    };
    let id_ok = Regex::new(r"^[A-Za-z0-9._+-]+$").unwrap();
    let mut list: Vec<String> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for raw in raw_values {
        for one in raw.split(',') {
            let id = one.trim();
            if id.is_empty() {
                continue;
            }
            if !id_ok.is_match(id) {
                log.error(&format!("跳过非法包名: {}", id));
                continue;
            }
            let k = id.to_lowercase();
            if seen.iter().any(|x| *x == k) {
                continue;
            }
            seen.push(k);
            list.push(id.to_string());
        }
    }
    if list.is_empty() {
        return fail(log, "安装队列是空的。");
    }

    log.head(&format!("安装队列: {} 个应用", list.len()));
    if dry {
        log.dry("--- 预览模式，不做任何改动 ---");
        for (i, id) in list.iter().enumerate() {
            log.dry(&format!("  [{}/{}] {}", i + 1, list.len(), id));
        }
        log.dry("真跑时会逐个安装；某个失败不会中断后面的条目。");
        return Ok(());
    }

    let mut done: Vec<String> = Vec::new();
    let mut failed: Vec<(String, String)> = Vec::new();
    for (i, id) in list.iter().enumerate() {
        log.step(&format!("[{}/{}] {}", i + 1, list.len(), id));
        match store_install(id, false, ctx, log) {
            Ok(()) => done.push(id.clone()),
            Err(e) => {
                log.error(&format!("安装异常: {}", e));
                failed.push((id.clone(), "安装未完成，详见上方日志".to_string()));
            }
        }
    }

    log.head("安装队列结果");
    let summary = format!("成功 {} 个，失败 {} 个。", done.len(), failed.len());
    if failed.is_empty() {
        log.ok(&summary);
    } else {
        log.warn(&summary);
    }
    for (id, reason) in &failed {
        log.error(&format!("  失败: {}（{}）", id, reason));
    }

    let failed_json: Vec<Value> = failed
        .iter()
        .map(|(id, reason)| json!({"Id": id, "Reason": reason}))
        .collect();
    let state = json!({
        "Updated": crate::ctx::now_roundtrip(),
        "Total": list.len(),
        "Succeeded": done,
        "Failed": failed_json,
    });
    let state_path = ctx.state_dir().join("store-queue.json");
    if let Err(e) = crate::ctx::write_text_utf8_no_bom(&state_path, &state.to_string()) {
        log.warn(&format!("写入队列状态失败: {}", e));
    }
    if failed.is_empty() {
        Ok(())
    } else {
        Err(format!("队列中有 {} 个应用安装失败", failed.len()))
    }
}

// ---------------------------------------------------------------- 运行库动作

fn runtime_lang_id(p: &Value) -> String {
    let ids = ["node", "python", "go", "java", "php", "bun"];
    match p.get("Lang") {
        Some(Value::Number(n)) => {
            let i = n.as_i64().unwrap_or(1);
            if (1..=6).contains(&i) {
                ids[(i - 1) as usize].to_string()
            } else {
                "node".to_string()
            }
        }
        Some(Value::String(s)) => {
            let t = s.trim();
            if let Ok(n) = t.parse::<i64>() {
                if (1..=6).contains(&n) {
                    return ids[(n - 1) as usize].to_string();
                }
                return "node".to_string();
            }
            let low = t.to_lowercase();
            if ids.contains(&low.as_str()) {
                low
            } else if low.contains("node") {
                "node".to_string()
            } else if low.contains("python") {
                "python".to_string()
            } else if low == "go" || low.contains("golang") {
                "go".to_string()
            } else if low.contains("java") {
                "java".to_string()
            } else if low.contains("php") {
                "php".to_string()
            } else if low.contains("bun") {
                "bun".to_string()
            } else {
                "node".to_string()
            }
        }
        _ => "node".to_string(),
    }
}

fn runtime_name(id: &str) -> &'static str {
    match id {
        "node" => "Node.js",
        "python" => "Python",
        "go" => "Go",
        "java" => "Java (Temurin)",
        "php" => "PHP",
        "bun" => "Bun",
        _ => "运行时",
    }
}

fn runtime_latest_version(id: &str) -> &'static str {
    match id {
        "node" => "22.11.0",
        "python" => "3.12.7",
        "go" => "1.23.4",
        "java" => "21.0.5",
        "php" => "8.1.34",
        "bun" => "1.1.38",
        _ => "",
    }
}

fn runtime_status(ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let env = crate::runtime::handle("list", &json!({}), ctx)
        .unwrap_or_else(|| json!({"Error": "运行库后端不可用"}));
    check_env(&env, log)?;
    let items = env
        .get("Items")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    log.info(&format!(
        "{} {} {} {}",
        pad_right("Name", 16),
        pad_right("Current", 12),
        pad_right("OnPath", 8),
        "Detected"
    ));
    for it in &items {
        let name = sval(it, "Name");
        let current = sval(it, "Current");
        let on_path = bval(it, "OnPath");
        let detected = sval(it, "Detected");
        log.info(&format!(
            "{} {} {} {}",
            pad_right(&name, 16),
            pad_right(if current.is_empty() { "-" } else { &current }, 12),
            pad_right(fmt_bool(on_path), 8),
            if detected.is_empty() { "-" } else { &detected }
        ));
    }
    Ok(())
}

fn runtime_install_action(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let id = runtime_lang_id(p);
    let mut version = arg_str(p, "Version", "");
    if version.trim().is_empty() {
        version = runtime_latest_version(&id).to_string();
    }
    let dry = arg_bool(p, "DryRun", false);
    let env = crate::runtime::handle(
        "install",
        &json!({"Id": id, "Version": version, "DryRun": dry}),
        ctx,
    )
    .unwrap_or_else(|| json!({"Error": "运行库后端不可用"}));
    check_env(&env, log)?;
    let item = first_item(&env);
    let name = runtime_name(&id);
    let installed = bval(&item, "Installed");
    if dry && !installed && bval(&item, "DryRun") {
        let url = sval(&item, "Url");
        log.dry(&format!(
            "[试运行] 将下载 {} {}：{}",
            name,
            sval(&item, "Version").if_empty(&version),
            url
        ));
        let root = env
            .get("Data")
            .map(|d| sval(d, "Root"))
            .unwrap_or_default();
        let target = if root.is_empty() {
            format!("runtimes\\{}\\{}", id, version)
        } else {
            format!("{}\\{}\\{}", root.trim_end_matches('\\'), id, version)
        };
        log.dry(&format!("[试运行] 解压到 {}", target));
    } else if installed {
        log.ok(&format!(
            "{} {} 已安装（current={}）",
            name,
            sval(&item, "Version").if_empty(&version),
            sval(&item, "Current")
        ));
        let detected = sval(&item, "Detected");
        if !detected.is_empty() {
            log.ok(&format!("版本探测：{}", detected));
        }
        if bval(&item, "PathChanged") {
            log.ok("已更新机器 PATH（新开的命令行才生效）");
        }
        let perr = sval(&item, "PathError");
        if !perr.is_empty() {
            log.warn(&format!("写机器 PATH 失败（需要管理员）：{}", perr));
        }
    }
    Ok(())
}

fn runtime_switch_action(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let id = runtime_lang_id(p);
    let version = arg_str(p, "Version", "");
    let env = crate::runtime::handle(
        "switch",
        &json!({"Id": id, "Version": version}),
        ctx,
    )
    .unwrap_or_else(|| json!({"Error": "运行库后端不可用"}));
    check_env(&env, log)?;
    let item = first_item(&env);
    log.ok(&format!(
        "{} current -> {}",
        runtime_name(&id),
        sval(&item, "Version").if_empty(&version)
    ));
    let detected = sval(&item, "Detected");
    if !detected.is_empty() {
        log.ok(&format!("版本探测：{}", detected));
    }
    if bval(&item, "PathChanged") {
        log.ok("已更新机器 PATH（新开的命令行才生效）");
    }
    let perr = sval(&item, "PathError");
    if !perr.is_empty() {
        log.warn(&format!("写机器 PATH 失败（需要管理员）：{}", perr));
    }
    Ok(())
}

fn runtime_remove_action(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let id = runtime_lang_id(p);
    let version = arg_str(p, "Version", "");
    let dry = arg_bool(p, "DryRun", false);
    let env = crate::runtime::handle(
        "remove",
        &json!({"Id": id, "Version": version, "DryRun": dry}),
        ctx,
    )
    .unwrap_or_else(|| json!({"Error": "运行库后端不可用"}));
    check_env(&env, log)?;
    let item = first_item(&env);
    let name = runtime_name(&id);
    let ver = sval(&item, "Version").if_empty(&version);
    if bval(&item, "DryRun") || (dry && !bval(&item, "Removed")) {
        log.dry(&format!("[试运行] 将卸载 {} {}", name, ver));
    } else {
        log.ok(&format!("已卸载 {} {}", name, ver));
        let cur = sval(&item, "Current");
        if !cur.is_empty() {
            log.info(&format!("current 指向 {}", cur));
        }
        let left = str_list(&item, "Left");
        if !left.is_empty() {
            log.info(&format!("剩余版本: {}", left.join(", ")));
        }
    }
    if bval(&item, "PathChanged") {
        log.ok("已更新机器 PATH（新开的命令行才生效）");
    }
    let perr = sval(&item, "PathError");
    if !perr.is_empty() {
        log.warn(&format!("写机器 PATH 失败（需要管理员）：{}", perr));
    }
    Ok(())
}

trait IfEmpty {
    fn if_empty(self, fallback: &str) -> String;
}
impl IfEmpty for String {
    fn if_empty(self, fallback: &str) -> String {
        if self.is_empty() {
            fallback.to_string()
        } else {
            self
        }
    }
}

fn runtime_path_action(ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let env = crate::runtime::handle("path", &json!({}), ctx)
        .unwrap_or_else(|| json!({"Error": "运行库后端不可用"}));
    check_env(&env, log)?;
    let data = env.get("Data").cloned().unwrap_or(Value::Null);
    log.info(&format!("Changed : {}", if bval(&data, "Changed") { "True" } else { "False" }));
    log.info(&format!("Added   : {}", str_list(&data, "Added").join("; ")));
    log.info(&format!("Removed : {}", str_list(&data, "Removed").join("; ")));
    log.info(&format!("Error   : {}", sval(&data, "Error")));
    Ok(())
}

// ---------------------------------------------------------------- 数据库动作

fn db_target(p: &Value) -> (&'static str, &'static str) {
    let i = combo_index(p.get("Target"), 1);
    match i {
        2 => ("postgresql", "17.0-1"),
        3 => ("mysql", "8.4.3"),
        4 => ("mysql", "8.0.40"),
        _ => ("postgresql", "16.4-1"),
    }
}

fn db_call(mode: &str, args: &Value, ctx: &Ctx, log: &Logger) -> Result<Value, String> {
    let env = crate::database::handle(mode, args, ctx)
        .unwrap_or_else(|| json!({"Error": "数据库后端不可用"}));
    check_env(&env, log)?;
    Ok(env)
}

fn db_status(ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let env = db_call("list", &json!({}), ctx, log)?;
    let items = env
        .get("Items")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    log.info(&format!(
        "{} {} {}",
        pad_right("Version", 12),
        pad_right("Installed", 10),
        "BinDir"
    ));
    for it in &items {
        if sval(it, "Kind") == "version" {
            log.info(&format!(
                "{} {} {}",
                pad_right(&sval(it, "Version"), 12),
                pad_right(fmt_bool(bval(it, "Installed")), 10),
                sval(it, "BinDir")
            ));
        }
    }
    log.info(&format!(
        "{} {} {} {} {} {} {}",
        pad_right("Id", 22),
        pad_right("Port", 6),
        pad_right("Service", 24),
        pad_right("ServiceState", 14),
        pad_right("Online", 7),
        pad_right("SizeMB", 8),
        "Backups"
    ));
    for it in &items {
        if sval(it, "Kind") == "instance" {
            log.info(&format!(
                "{} {} {} {} {} {} {}",
                pad_right(&sval(it, "Id"), 22),
                pad_right(&ival(it, "Port").to_string(), 6),
                pad_right(&sval(it, "Service"), 24),
                pad_right(&sval(it, "ServiceState"), 14),
                pad_right(fmt_bool(bval(it, "Online")), 7),
                pad_right(&ps_string(it.get("SizeMB").unwrap_or(&Value::Null)), 8),
                ival(it, "Backups")
            ));
        }
    }
    Ok(())
}

fn db_install_action(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let (engine, version) = db_target(p);
    let dry = arg_bool(p, "DryRun", false);
    let env = db_call(
        "install",
        &json!({"Engine": engine, "Version": version, "DryRun": dry}),
        ctx,
        log,
    )?;
    let item = first_item(&env);
    if bval(&item, "DryRun") {
        log.dry("--- 预览模式，不做任何改动 ---");
        log.dry(&format!(
            "[试运行] 将下载并解压 {} {} 到 databases\\{}\\{}",
            engine, version, engine, version
        ));
    } else if bval(&item, "Installed") {
        log.ok(&format!(
            "{} {} 已就绪，BinDir={}",
            engine,
            version,
            sval(&item, "BinDir")
        ));
    } else {
        log.warn(&format!("{} {} 安装未完成。", engine, version));
    }
    Ok(())
}

fn db_init_action(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let (engine, version) = db_target(p);
    let port = arg_i64(p, "Port", 0);
    let password = arg_str(p, "Password", "");
    let dry = arg_bool(p, "DryRun", false);
    let env = db_call(
        "init",
        &json!({
            "Engine": engine,
            "Version": version,
            "Port": if port > 0 { port } else { 0 },
            "Password": password,
            "DryRun": dry,
        }),
        ctx,
        log,
    )?;
    let item = first_item(&env);
    if bval(&item, "DryRun") {
        log.dry("--- 预览模式，不做任何改动 ---");
        log.dry(&format!(
            "[试运行] 将初始化 {} {} 实例（实例编号 {}）",
            engine,
            version,
            sval(&item, "Id")
        ));
    } else {
        log.ok(&format!(
            "{} 实例已初始化：{}（版本 {}，端口 {}，服务 {}）",
            engine,
            sval(&item, "Id"),
            sval(&item, "Version").if_empty(version),
            if ival(&item, "Port") > 0 {
                ival(&item, "Port").to_string()
            } else {
                port.to_string()
            },
            sval(&item, "Service")
        ));
    }
    Ok(())
}

fn db_service_action(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let id = arg_str(p, "Id", "");
    let idx = combo_index(p.get("Action"), 1);
    if id.trim().is_empty() {
        return fail(log, "缺少参数：Id（实例编号）");
    }
    let (act, remove_data) = match idx {
        1 => ("start", false),
        2 => ("register", false),
        3 => ("start", false),
        4 => ("stop", false),
        5 => ("restart", false),
        6 => ("unregister", false),
        7 => ("unregister", true),
        _ => ("start", false),
    };
    let dry = arg_bool(p, "DryRun", false);
    let env = db_call(
        "service",
        &json!({"Id": id, "Action": act, "RemoveData": remove_data, "DryRun": dry}),
        ctx,
        log,
    )?;
    let item = first_item(&env);
    if bval(&item, "DryRun") {
        log.dry("--- 预览模式，不做任何改动 ---");
        log.dry(&format!(
            "[试运行] 实例 {} 服务操作: {}（服务 {}）",
            id,
            act,
            sval(&item, "Service")
        ));
    } else if act == "stop" || act == "restart" {
        log.ok(&format!(
            "实例 {} 服务 {} 已{}（当前状态 {}）",
            id,
            sval(&item, "Service"),
            if act == "stop" { "停止" } else { "重启" },
            sval(&item, "ServiceState")
        ));
    } else {
        log.ok(&format!(
            "实例 {} 服务 {} 操作完成：{}",
            id,
            sval(&item, "Service"),
            act
        ));
    }
    Ok(())
}

fn db_backup_action(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let id = arg_str(p, "Id", "");
    let database = arg_str(p, "Database", "");
    let dry = arg_bool(p, "DryRun", false);
    let env = db_call(
        "backup",
        &json!({"Id": id, "Database": database, "DryRun": dry}),
        ctx,
        log,
    )?;
    let item = first_item(&env);
    if bval(&item, "DryRun") {
        log.dry("--- 预览模式，不做任何改动 ---");
        log.dry(&format!(
            "[试运行] 将备份实例 {} 到 {}",
            id,
            sval(&item, "File")
        ));
    } else {
        log.ok(&format!(
            "备份完成：{}（{:.2} MB）",
            sval(&item, "File"),
            item.get("SizeMB")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0)
        ));
    }
    Ok(())
}

fn db_createdb_action(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let id = arg_str(p, "Id", "");
    let database = arg_str(p, "Database", "");
    let dry = arg_bool(p, "DryRun", false);
    let env = db_call(
        "createdb",
        &json!({"Id": id, "Database": database, "DryRun": dry}),
        ctx,
        log,
    )?;
    let item = first_item(&env);
    if bval(&item, "DryRun") {
        log.dry("--- 预览模式，不做任何改动 ---");
        log.dry(&format!(
            "[试运行] 将在实例 {} 上新建库 {}",
            id,
            sval(&item, "Database")
        ));
    } else {
        log.ok(&format!(
            "库 {} 已就绪（实例 {}）",
            sval(&item, "Database").if_empty(&database),
            id
        ));
    }
    Ok(())
}

fn db_restore_action(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let id = arg_str(p, "Id", "");
    let file = arg_str(p, "File", "");
    let database = arg_str(p, "Database", "");
    let dry = arg_bool(p, "DryRun", false);
    let env = db_call(
        "restore",
        &json!({"Id": id, "File": file, "Database": database, "DryRun": dry}),
        ctx,
        log,
    )?;
    let item = first_item(&env);
    if bval(&item, "DryRun") {
        log.dry("--- 预览模式，不做任何改动 ---");
        log.dry(&format!(
            "[试运行] 将从 {} 还原到实例 {} 的库 {}",
            sval(&item, "File").if_empty(&file),
            id,
            sval(&item, "Database").if_empty(&database)
        ));
    } else {
        log.ok(&format!(
            "还原完成：{} → 实例 {} 的库 {}",
            sval(&item, "File").if_empty(&file),
            id,
            sval(&item, "Database").if_empty(&database)
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------- 角色与功能动作

fn role_status(ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let env = crate::role::handle("support", &json!({}), ctx)
        .unwrap_or_else(|| json!({"Error": "角色后端不可用"}));
    check_env(&env, log)?;
    log.head("角色与功能：状态");

    let sup = env.get("Support").cloned().unwrap_or(Value::Null);
    let server_os = bval(&sup, "ServerOs");
    log.info(&format!(
        "系统类型: {}（ProductType={}）",
        if server_os {
            "Windows Server"
        } else {
            "客户端 Windows"
        },
        sval(&sup, "ProductType")
    ));
    log.info(&format!(
        "ServerManager 模块: {}    按需功能(DISM): {}    管理员: {}",
        fmt_bool(bval(&sup, "ServerManager")),
        fmt_bool(bval(&sup, "Dism")),
        fmt_bool(bval(&sup, "Administrator"))
    ));
    let note = sval(&sup, "Note");
    if !note.is_empty() {
        log.warn(&note);
    }
    if !bval(&sup, "ServerManager") {
        log.warn("没有 ServerManager，跳过角色列表。");
        log.info("客户端系统上只有「按需功能」：用「更多 → 补给 → 安装 App Compatibility FOD」那一项。");
        return Ok(());
    }

    let sum = env.get("Summary").cloned().unwrap_or(Value::Null);
    log.ok(&format!(
        "角色/功能共 {} 项：角色 {} 项，已安装 {} 项，未安装 {} 项。",
        ival(&sum, "Total"),
        ival(&sum, "Roles"),
        ival(&sum, "Installed"),
        ival(&sum, "Available")
    ));
    let items = env
        .get("Items")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    log.log("HEAD", "已安装的角色/功能（最多列 40 项）:");
    for it in items
        .iter()
        .filter(|i| bval(i, "Installed"))
        .take(40)
    {
        log.ok(&format!(
            "  [已装] {} {}",
            pad_right(&sval(it, "Name"), 28),
            sval(it, "DisplayName")
        ));
    }
    log.log("HEAD", "未安装的角色（最多列 20 项，装之前先看依赖）:");
    for it in items
        .iter()
        .filter(|i| {
            !bval(i, "Installed") && sval(i, "FeatureType").eq_ignore_ascii_case("Role")
        })
        .take(20)
    {
        log.info(&format!(
            "  [未装] {} {}",
            pad_right(&sval(it, "Name"), 28),
            sval(it, "DisplayName")
        ));
    }
    Ok(())
}

fn collect_action_role_names(p: &Value) -> Vec<String> {
    let mut raw = arg_str_list(p, "Name");
    raw.extend(arg_str_list(p, "Names"));
    let mut out: Vec<String> = Vec::new();
    for item in raw {
        for one in item.split(',') {
            let n = one.trim();
            if n.is_empty() {
                continue;
            }
            let valid = n
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-');
            if !valid {
                continue;
            }
            if !out.iter().any(|x| x.eq_ignore_ascii_case(n)) {
                out.push(n.to_string());
            }
        }
    }
    out
}

fn role_install_action(p: &Value, ctx: &Ctx, log: &Logger, batch: bool) -> Result<(), String> {
    let names = collect_action_role_names(p);
    let with_mgmt = arg_bool(p, "WithManagementTools", false);
    let dry = arg_bool(p, "DryRun", false);
    if names.is_empty() {
        return fail(log, "没有要安装的角色/功能（名称是空的）。");
    }

    log.head(&format!("安装角色/功能: {}（依赖已自动展开）", names.join(", ")));
    if dry {
        log.dry("--- 预览模式，不做任何改动 ---");
        for (i, n) in names.iter().enumerate() {
            log.dry(&format!(
                "  [{}/{}] Install-WindowsFeature -Name {}{}",
                i + 1,
                names.len(),
                n,
                if with_mgmt {
                    " -IncludeManagementTools"
                } else {
                    ""
                }
            ));
        }
    }

    let mode = if batch { "batch-install" } else { "install" };
    let args = if batch {
        json!({"Names": names, "WithManagementTools": with_mgmt, "DryRun": dry})
    } else {
        json!({"Name": names, "WithManagementTools": with_mgmt, "DryRun": dry})
    };
    let env = crate::role::handle(mode, &args, ctx)
        .unwrap_or_else(|| json!({"Error": "角色后端不可用"}));
    check_env(&env, log)?;
    let data = env.get("Data").cloned().unwrap_or(Value::Null);
    let ok = bval(&data, "Ok");
    let succeeded = str_list(&data, "Succeeded");
    let failed = str_list(&data, "Failed");
    let skipped = str_list(&data, "Skipped");
    let restart_items = str_list(&data, "RestartItems");
    let restart_needed = bval(&data, "RestartNeeded");

    if !skipped.is_empty() {
        log.info(&format!("已安装，跳过: {}", skipped.join(", ")));
    }
    if dry {
        if ok {
            log.ok("预览完成，未做任何改动。");
        }
        return if ok {
            Ok(())
        } else {
            Err("预览失败。".to_string())
        };
    }
    log.head("安装结果");
    if failed.is_empty() {
        log.ok(&format!("成功 {} 项，失败 0 项。", succeeded.len()));
    } else {
        log.error(&format!(
            "成功 {} 项，失败 {} 项。",
            succeeded.len(),
            failed.len()
        ));
        for f in &failed {
            log.error(&format!("  失败: {}", f));
        }
    }
    if restart_needed {
        log.warn(&format!(
            "需要重启才能生效（{} 项）: {}",
            restart_items.len(),
            restart_items.join(", ")
        ));
    }
    if ok {
        Ok(())
    } else {
        Err("角色/功能安装未全部完成。".to_string())
    }
}

fn role_remove_action(p: &Value, ctx: &Ctx, log: &Logger, batch: bool) -> Result<(), String> {
    let names = collect_action_role_names(p);
    let dry = arg_bool(p, "DryRun", false);
    if names.is_empty() {
        return fail(log, "没有要移除的角色/功能（名称是空的）。");
    }
    if dry {
        log.dry("--- 预览模式，不做任何改动 ---");
        for n in &names {
            log.dry(&format!("将执行: Uninstall-WindowsFeature -Name {}", n));
        }
    }
    let mode = if batch { "batch-remove" } else { "remove" };
    let args = if batch {
        json!({"Names": names, "DryRun": dry})
    } else {
        json!({"Name": names, "DryRun": dry})
    };
    let env = crate::role::handle(mode, &args, ctx)
        .unwrap_or_else(|| json!({"Error": "角色后端不可用"}));
    check_env(&env, log)?;
    let data = env.get("Data").cloned().unwrap_or(Value::Null);
    let ok = bval(&data, "Ok");
    let succeeded = str_list(&data, "Succeeded");
    let failed = str_list(&data, "Failed");
    let restart_items = str_list(&data, "RestartItems");
    let restart_needed = bval(&data, "RestartNeeded");

    if dry {
        if ok {
            log.ok("预览完成，未做任何改动。");
        }
        return if ok {
            Ok(())
        } else {
            Err("预览失败。".to_string())
        };
    }
    log.head("移除结果");
    if failed.is_empty() {
        log.ok(&format!("成功 {} 项，失败 0 项。", succeeded.len()));
    } else {
        log.error(&format!(
            "成功 {} 项，失败 {} 项。",
            succeeded.len(),
            failed.len()
        ));
        for f in &failed {
            log.error(&format!("  失败: {}", f));
        }
    }
    if restart_needed {
        log.warn(&format!(
            "需要重启才能彻底生效（{} 项）: {}",
            restart_items.len(),
            restart_items.join(", ")
        ));
    }
    if ok {
        Ok(())
    } else {
        Err("角色/功能移除未全部完成。".to_string())
    }
}

// ---------------------------------------------------------------- dsh 动作

fn dsh_status(ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let env = crate::dsh::handle("dsh-status", &json!({}), ctx)
        .unwrap_or_else(|| json!({"Error": "dsh 后端不可用"}));
    check_env(&env, log)?;
    log.head("DeepSeek Harness（dsh-TUI）依赖检查");
    let st = env.get("Status").cloned().unwrap_or(Value::Null);
    for i in arr(&st, "Items") {
        let name = sval(i, "Name");
        let installed = bval(i, "Installed");
        let ver = sval(i, "Version");
        let ok = bval(i, "Ok");
        let state = if installed {
            format!("已就绪 {}", ver)
        } else {
            "缺失".to_string()
        };
        log.log(
            if ok { "OK" } else { "WARN" },
            &format!("{} {}", pad_right(&name, 42), state),
        );
        let detail = sval(i, "Detail");
        if !detail.is_empty() {
            log.info(&format!("    {}", detail));
        }
        let advice = sval(i, "Advice");
        if !advice.is_empty() {
            log.info(&format!("    {}", advice));
        }
    }
    let ready = bval(&st, "Ready");
    log.log(
        if ready { "OK" } else { "WARN" },
        &format!("就绪: {}", fmt_bool(ready)),
    );

    log.head("npm 上的包（实测）");
    let npm = arr(&st, "Npm");
    if npm.is_empty() {
        log.warn("没有 npm，跳过实查。");
    } else {
        let mut any_missing = false;
        for pk in npm {
            let package = sval(pk, "Package");
            if bval(pk, "Exists") {
                log.ok(&format!("{} → 最新版本 {}", package, sval(pk, "Version")));
            } else {
                any_missing = true;
                log.error(&format!(
                    "{} → 查不到（{}）",
                    package,
                    sval(pk, "Error")
                ));
            }
        }
        if any_missing {
            log.warn("查不到的包名不要照抄 —— 以官方仓库/README 为准。");
        }
    }
    Ok(())
}

fn node_available() -> bool {
    if resolve_on_path("node").is_some() {
        return true;
    }
    Path::new("C:\\Program Files\\nodejs\\node.exe").is_file()
}

fn dsh_install_action(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let skip_pnpm = arg_bool(p, "SkipPnpm", false);
    let dry = arg_bool(p, "DryRun", false);
    if dry {
        log.dry("--- 预览模式，不做任何改动 ---");
        if !node_available() {
            log.dry("本机没有 Node.js —— 真跑时会**先自动装包管理器并 choco install nodejs**，再往下走。");
        }
        if !skip_pnpm {
            log.dry("将执行: npm install -g pnpm");
        }
        log.dry("将执行: npm install -g @deepseek-ai/dsh @deepseek-harness-tui/dsh-tui");
        log.dry("将复核 node / pnpm / dsh / dsh-tui 是否可用（刚装完当前进程 PATH 可能还没刷新，会走回退路径）");
        log.dry("不会碰 DEEPSEEK_API_KEY：密钥由你自己 setx 设置。");
    }
    let env = crate::dsh::handle(
        "dsh-install",
        &json!({"SkipPnpm": skip_pnpm, "DryRun": dry}),
        ctx,
    )
    .unwrap_or_else(|| json!({"Error": "dsh 后端不可用"}));
    check_env(&env, log)?;
    let st = env.get("Status").cloned().unwrap_or(Value::Null);
    let ok = bval(&st, "Ok");
    if ok {
        if !dry {
            log.ok("dsh-TUI 依赖安装完成。");
        }
        Ok(())
    } else {
        fail(log, "dsh-TUI 依赖安装未完成，详见 logs\\gui-dsh.log。")
    }
}

fn dsh_launch_action(p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let resume = arg_bool(p, "Resume", false);
    let env = crate::dsh::handle("dsh-launch", &json!({"Resume": resume}), ctx)
        .unwrap_or_else(|| json!({"Error": "dsh 后端不可用"}));
    check_env(&env, log)?;
    let st = env.get("Status").cloned().unwrap_or(Value::Null);
    if bval(&st, "Ok") {
        log.ok("已在新窗口里启动 dsh-TUI。");
        Ok(())
    } else {
        fail(log, "启动 dsh-TUI 失败，详见 logs\\gui-dsh.log。")
    }
}

// ---------------------------------------------------------------- 附属工具

fn plugin_download(source: &str, p: &Value, ctx: &Ctx, log: &Logger) -> Result<(), String> {
    let ids = ["scterm", "tuimonitor", "textm"];
    let raw = match p.get("Id") {
        Some(Value::Null) | None => String::new(),
        Some(v) => ps_string(v),
    };
    let trimmed = raw.trim();
    let mut id = match trimmed.parse::<i64>() {
        Ok(n) if (1..=3).contains(&n) => ids[(n - 1) as usize].to_string(),
        _ => trimmed.to_string(),
    };
    if !ids.contains(&id.as_str()) {
        id = "scterm".to_string();
    }
    let dry = arg_bool(p, "DryRun", false);

    let env = crate::plugins::handle(
        "install",
        &json!({"Id": id, "Source": source, "DryRun": dry}),
        ctx,
    )
    .unwrap_or_else(|| json!({"Error": "附属工具后端不可用"}));
    let err = sval(&env, "Error");
    if !err.is_empty() {
        log.error(&err);
        return Err(err);
    }
    let data = env.get("Data").cloned().unwrap_or(Value::Null);
    let title = match id.as_str() {
        "tuimonitor" => "scm-top",
        "textm" => "Textm",
        _ => "scterm",
    };
    log.step(&format!("附属工具 {}（{} 线路）", title, source));
    let url = sval(&data, "Url");
    log.info(&format!("下载地址：{}", url));
    let target = sval(&data, "Path");
    log.info(&format!("安装目录：{}", target));
    if dry || bval(&data, "DryRun") {
        log.dry(&format!(
            "[预览] 将下载并解压到 {}（已安装时整体替换，失败保留旧版本）",
            target
        ));
    } else {
        let count = ival(&data, "FileCount");
        log.ok(&format!(
            "已安装到 {}（{} 个文件），SHA256 {}",
            target,
            count,
            sval(&data, "Sha256")
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------- WinHTTP 下载（动态加载，兼容 2008 R2）

type WinHttpOpenFn =
    unsafe extern "system" fn(*const u16, u32, *const u16, *const u16, u32) -> *mut c_void;
type WinHttpConnectFn =
    unsafe extern "system" fn(*mut c_void, *const u16, u16, u32) -> *mut c_void;
type WinHttpOpenRequestFn = unsafe extern "system" fn(
    *mut c_void,
    *const u16,
    *const u16,
    *const u16,
    *const u16,
    *const *const u16,
    u32,
) -> *mut c_void;
type WinHttpSetTimeoutsFn = unsafe extern "system" fn(*mut c_void, i32, i32, i32, i32) -> i32;
type WinHttpSetOptionFn = unsafe extern "system" fn(*mut c_void, u32, *mut c_void, u32) -> i32;
type WinHttpSendRequestFn = unsafe extern "system" fn(
    *mut c_void,
    *const u16,
    u32,
    *const c_void,
    u32,
    u32,
    usize,
) -> i32;
type WinHttpReceiveResponseFn = unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32;
type WinHttpQueryHeadersFn = unsafe extern "system" fn(
    *mut c_void,
    u32,
    *const u16,
    *mut c_void,
    *mut u32,
    *mut u32,
) -> i32;
type WinHttpReadDataFn = unsafe extern "system" fn(*mut c_void, *mut c_void, u32, *mut u32) -> i32;
type WinHttpCloseHandleFn = unsafe extern "system" fn(*mut c_void) -> i32;

static WINHTTP: Module = Module::new("winhttp.dll");

struct WinHttpHandle {
    raw: *mut c_void,
    close: WinHttpCloseHandleFn,
}

impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe {
                (self.close)(self.raw);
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
            } else if p.starts_with('#') {
                "/".to_string()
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

fn http_download(url: &str, dest: &Path) -> Result<(), String> {
    let parsed = parse_url(url)?;

    let open: WinHttpOpenFn = unsafe { sym_as(&WINHTTP, "WinHttpOpen") }
        .ok_or_else(|| "无法加载 winhttp.dll".to_string())?;
    let connect: WinHttpConnectFn = unsafe { sym_as(&WINHTTP, "WinHttpConnect") }
        .ok_or_else(|| "无法加载 winhttp.dll".to_string())?;
    let open_request: WinHttpOpenRequestFn = unsafe { sym_as(&WINHTTP, "WinHttpOpenRequest") }
        .ok_or_else(|| "无法加载 winhttp.dll".to_string())?;
    let set_timeouts: WinHttpSetTimeoutsFn = unsafe { sym_as(&WINHTTP, "WinHttpSetTimeouts") }
        .ok_or_else(|| "无法加载 winhttp.dll".to_string())?;
    let set_option: Option<WinHttpSetOptionFn> = unsafe { sym_as(&WINHTTP, "WinHttpSetOption") };
    let send: WinHttpSendRequestFn = unsafe { sym_as(&WINHTTP, "WinHttpSendRequest") }
        .ok_or_else(|| "无法加载 winhttp.dll".to_string())?;
    let receive: WinHttpReceiveResponseFn =
        unsafe { sym_as(&WINHTTP, "WinHttpReceiveResponse") }
            .ok_or_else(|| "无法加载 winhttp.dll".to_string())?;
    let query_headers: WinHttpQueryHeadersFn =
        unsafe { sym_as(&WINHTTP, "WinHttpQueryHeaders") }
            .ok_or_else(|| "无法加载 winhttp.dll".to_string())?;
    let read_data: WinHttpReadDataFn = unsafe { sym_as(&WINHTTP, "WinHttpReadData") }
        .ok_or_else(|| "无法加载 winhttp.dll".to_string())?;
    let close: WinHttpCloseHandleFn = unsafe { sym_as(&WINHTTP, "WinHttpCloseHandle") }
        .ok_or_else(|| "无法加载 winhttp.dll".to_string())?;

    let agent = to_wide("Mozilla/5.0 (Windows NT 6.1; Win64; x64) SCM-Action/1.0");
    let session_raw = unsafe {
        open(
            agent.as_ptr(),
            0,
            std::ptr::null(),
            std::ptr::null(),
            0,
        )
    };
    if session_raw.is_null() {
        return Err(format!(
            "无法初始化 HTTP 会话：{}",
            last_error_message()
        ));
    }
    let session = WinHttpHandle {
        raw: session_raw,
        close,
    };
    unsafe {
        set_timeouts(session.raw, 60000, 60000, 60000, 60000);
    }

    let host_w = to_wide(&parsed.host);
    let conn_raw = unsafe { connect(session.raw, host_w.as_ptr(), parsed.port, 0) };
    if conn_raw.is_null() {
        return Err(format!(
            "无法连接主机 {}：{}",
            parsed.host,
            last_error_message()
        ));
    }
    let conn = WinHttpHandle {
        raw: conn_raw,
        close,
    };

    let verb_w = to_wide("GET");
    let path_w = to_wide(&parsed.path);
    let flags = if parsed.secure { 0x0080_0000 } else { 0 };
    let req_raw = unsafe {
        open_request(
            conn.raw,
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
            last_error_message()
        ));
    }
    let req = WinHttpHandle { raw: req_raw, close };

    // WINHTTP_OPTION_REDIRECT_POLICY = 88, ALWAYS = 2
    if let Some(opt) = set_option {
        let mut policy: u32 = 2;
        unsafe {
            opt(
                req.raw,
                88,
                &mut policy as *mut u32 as *mut c_void,
                4,
            );
        }
    }

    let ok = unsafe {
        send(
            req.raw,
            std::ptr::null(),
            0,
            std::ptr::null(),
            0,
            0,
            0,
        )
    };
    if ok == 0 {
        return Err(format!("发送 HTTP 请求失败：{}", last_error_message()));
    }
    let ok = unsafe { receive(req.raw, std::ptr::null_mut()) };
    if ok == 0 {
        return Err(format!("接收 HTTP 响应失败：{}", last_error_message()));
    }

    let mut status: u32 = 0;
    let mut status_len: u32 = std::mem::size_of::<u32>() as u32;
    let ok = unsafe {
        query_headers(
            req.raw,
            0x2000_0000 | 19,
            std::ptr::null(),
            &mut status as *mut u32 as *mut c_void,
            &mut status_len,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(format!("读取 HTTP 状态码失败：{}", last_error_message()));
    }

    let mut data: Vec<u8> = Vec::new();
    let mut buf = [0u8; 16384];
    loop {
        let mut read: u32 = 0;
        let ok = unsafe {
            read_data(
                req.raw,
                buf.as_mut_ptr() as *mut c_void,
                buf.len() as u32,
                &mut read,
            )
        };
        if ok == 0 {
            return Err(format!("读取 HTTP 响应失败：{}", last_error_message()));
        }
        if read == 0 {
            break;
        }
        data.extend_from_slice(&buf[..read as usize]);
    }

    if !(200..300).contains(&status) {
        return Err(format!("远程服务器返回错误: ({})", status));
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(dest, &data).map_err(|e| e.to_string())?;
    Ok(())
}
