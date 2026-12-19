use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use scm_core::ctx::Ctx;

/// 自动定位安装根目录：优先 SCM_ROOT 环境变量；其次可执行文件所在目录 / 上一级（含 ui 或 state 的目录）
fn detect_root() -> String {
    if let Ok(v) = std::env::var("SCM_ROOT") {
        if !v.trim().is_empty() {
            return v;
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for cand in [dir.to_path_buf(), dir.parent().map(|p| p.to_path_buf()).unwrap_or_default()] {
                if cand.as_os_str().is_empty() {
                    continue;
                }
                if cand.join("ui").join("bin").join("ScmUi.exe").exists()
                    || cand.join("state").exists()
                    || cand.join("lib").exists()
                {
                    return cand.to_string_lossy().into_owned();
                }
            }
            return dir.to_string_lossy().into_owned();
        }
    }
    std::env::current_dir().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let root = detect_root();
    let ctx = Ctx::new(&root);

    if args.len() < 2 {
        std::process::exit(scm_core::launcher::run_gui(&[], &ctx));
    }
    match args[1].as_str() {
        // ---- 内部/测试入口（供开发者与安装器使用） ----
        "invoke" => {
            let script = args.get(2).cloned().unwrap_or_default();
            let mode = args.get(3).cloned().unwrap_or_default();
            let args_val: serde_json::Value = args
                .get(4)
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or_else(|| serde_json::json!({}));
            let req = serde_json::json!({ "script": script, "mode": mode, "args": args_val, "root": root });
            println!("{}", scm_core::invoke_json(&req.to_string()));
        }
        "invoke-json" => {
            let mut req = args.get(2).cloned().unwrap_or_default();
            // 兼容旧测试写法：未指定 root 时补当前 root
            if let Ok(mut v) = serde_json::from_str::<serde_json::Value>(&req) {
                if v.get("root").and_then(|r| r.as_str()).map(|s| s.is_empty()).unwrap_or(true) {
                    v["root"] = serde_json::json!(root);
                    req = v.to_string();
                }
            }
            println!("{}", scm_core::invoke_json(&req));
        }
        "action" => {
            let id = args.get(2).cloned().unwrap_or_default();
            let params: serde_json::Value = args
                .get(3)
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or_else(|| serde_json::json!({}));
            let use_root = args.get(4).cloned().unwrap_or(root.clone());
            let actx = Ctx::new(&use_root);
            let log = scm_core::actions::Logger::console();
            match scm_core::actions::run_action(&id, &params, &actx, &log) {
                Ok(()) => {
                    log.ok("动作执行完成。");
                }
                Err(e) => {
                    eprintln!("ERROR: {}", e);
                    std::process::exit(1);
                }
            }
        }
        // ---- 隐藏子命令：计划任务调用 Rust runner（不启动 PowerShell） ----
        "run-mode" => {
            let script = args.get(2).cloned().unwrap_or_default();
            let mode = args.get(3).cloned().unwrap_or_default();
            if script.is_empty() || mode.is_empty() {
                eprintln!("用法: scm.exe run-mode <scriptRel> <mode> [key=value ... | --json <json>]");
                std::process::exit(2);
            }
            let rest: Vec<String> = args[4.min(args.len())..].to_vec();
            let mut map = serde_json::Map::new();
            if rest.first().map(|s| s.as_str()) == Some("--json") {
                let raw = rest.get(1).cloned().unwrap_or_default();
                match serde_json::from_str::<serde_json::Value>(&raw) {
                    Ok(serde_json::Value::Object(m)) => map = m,
                    _ => {
                        eprintln!("--json 需要 JSON 对象");
                        std::process::exit(2);
                    }
                }
            } else {
                for kv in &rest {
                    if let Some(idx) = kv.find('=') {
                        let k = kv[..idx].trim();
                        if !k.is_empty() {
                            map.insert(k.to_string(), serde_json::json!(&kv[idx + 1..]));
                        }
                    } else if !kv.trim().is_empty() {
                        map.insert(kv.trim().to_string(), serde_json::json!(true));
                    }
                }
            }
            let req = serde_json::json!({
                "script": &script,
                "mode": &mode,
                "args": serde_json::Value::Object(map),
                "root": &root,
            });
            let resp = scm_core::dispatch(&req);
            println!("{}", resp);
            let err_msg = resp
                .get("Error")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let unimplemented = resp
                .get("__unimplemented")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if !err_msg.is_empty() || unimplemented {
                let detail = if unimplemented {
                    format!("未迁移的脚本/模式: {} {}", script, mode)
                } else {
                    err_msg
                };
                append_run_mode_log(&ctx, &format!("{} {} 失败：{}", script, mode, detail));
                std::process::exit(1);
            }
        }
        // ---- 隐藏子命令：自更新替换进程（纯 Rust，替代原 PowerShell 替换脚本） ----
        "selfupdate-apply" => {
            let opts = parse_long_opts(&args[2..]);
            let code = run_selfupdate_apply(&opts);
            std::process::exit(code);
        }
        "stdin" => {
            let mut input = String::new();
            let _ = io::stdin().read_to_string(&mut input);
            let mut out = io::stdout();
            for line in input.lines() {
                if line.trim().is_empty() {
                    continue;
                }
                let resp = scm_core::invoke_json(line);
                let _ = writeln!(out, "{}", resp);
            }
        }
        "manifest" => {
            let sub = args.get(2).map(|s| s.as_str()).unwrap_or("");
            let target = args.get(3).cloned().unwrap_or(root.clone());
            let p = PathBuf::from(&target);
            match sub {
                "create" => {
                    let out = args
                        .get(4)
                        .map(PathBuf::from)
                        .unwrap_or_else(|| p.join("manifest.sha256"));
                    match scm_core::integrity::create_manifest(&p, &out) {
                        Ok(n) => {
                            println!("已生成完整性清单: {}（{} 个文件）", out.display(), n);
                        }
                        Err(e) => {
                            eprintln!("生成清单失败: {}", e);
                            std::process::exit(1);
                        }
                    }
                }
                "verify" => {
                    let data = scm_core::integrity::verify_data(&p);
                    let json_mode = args.iter().any(|a| a == "--json");
                    let ok = data.get("Ok").and_then(|v| v.as_bool()).unwrap_or(false);
                    if json_mode {
                        println!("{}", data);
                    } else {
                        let cnt = data.get("Count").and_then(|v| v.as_i64()).unwrap_or(0);
                        let modi = data.get("Modified").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                        let miss = data.get("Missing").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                        let extra = data.get("Extra").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                        if data.get("ManifestExists").and_then(|v| v.as_bool()) == Some(false) {
                            println!("没有找到 manifest.sha256");
                        } else if ok {
                            println!("完整性校验通过：{} 个文件一致", cnt);
                        } else {
                            println!("完整性校验不一致：修改 {}、缺失 {}、多余 {}", modi.len(), miss.len(), extra.len());
                            for v in modi {
                                println!("  修改: {}", v.as_str().unwrap_or(""));
                            }
                            for v in miss {
                                println!("  缺失: {}", v.as_str().unwrap_or(""));
                            }
                            for v in extra {
                                println!("  多余: {}", v.as_str().unwrap_or(""));
                            }
                        }
                    }
                    if !ok {
                        std::process::exit(1);
                    }
                }
                _ => {
                    eprintln!("用法: scm.exe manifest create <目录> [输出文件] | manifest verify <目录> [--json]");
                    std::process::exit(2);
                }
            }
        }
        // ---- 用户入口 ----
        "gui" => {
            let code = scm_core::launcher::run_gui(&args[2..], &ctx);
            std::process::exit(code);
        }
        "menu" | "console" => {
            let code = scm_core::launcher::run_menu(&ctx);
            std::process::exit(code);
        }
        "version" | "--version" => {
            println!(
                "Server Core Manager {} (Rust core {})",
                env!("CARGO_PKG_VERSION"),
                env!("CARGO_PKG_VERSION")
            );
        }
        _ => {
            let code = scm_core::cli::run_cli(&args[1..], &ctx);
            std::process::exit(code);
        }
    }
}

fn append_run_mode_log(ctx: &Ctx, msg: &str) {
    let logs = ctx.logs_dir();
    let _ = std::fs::create_dir_all(&logs);
    let path = logs.join("run-mode.log");
    let line = format!(
        "[{}] [ERROR] {}\r\n",
        chrono::Local::now().format("%Y-%m-%d %H:%M:%S"),
        msg
    );
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = f.write_all(line.as_bytes());
    }
}

fn parse_long_opts(args: &[String]) -> std::collections::HashMap<String, String> {
    let mut map = std::collections::HashMap::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if let Some(key) = a.strip_prefix("--") {
            if let Some(eq) = key.find('=') {
                map.insert(key[..eq].to_string(), key[eq + 1..].to_string());
                i += 1;
            } else if i + 1 < args.len() && !args[i + 1].starts_with("--") {
                map.insert(key.to_string(), args[i + 1].clone());
                i += 2;
            } else {
                map.insert(key.to_string(), String::new());
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    map
}

fn pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    const STILL_ACTIVE: u32 = 259;
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h == 0 {
            return false;
        }
        let mut code: u32 = 0;
        let ok = GetExitCodeProcess(h, &mut code);
        CloseHandle(h);
        ok != 0 && code == STILL_ACTIVE
    }
}

fn apply_log_line(log: &Path, msg: &str) {
    if let Some(parent) = log.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let line = format!(
        "{} {}\r\n",
        chrono::Local::now().format("%Y-%m-%dT%H:%M:%S"),
        msg
    );
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
    {
        let _ = f.write_all(line.as_bytes());
    }
}

fn write_marker(marker: &Path, value: &str) {
    if let Some(parent) = marker.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(marker, value.as_bytes());
}

fn copy_file_force(src: &Path, dst: &Path) -> Result<(), String> {
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    if let Ok(md) = std::fs::metadata(dst) {
        if md.is_file() && md.permissions().readonly() {
            let mut perms = md.permissions();
            perms.set_readonly(false);
            let _ = std::fs::set_permissions(dst, perms);
        }
    }
    std::fs::copy(src, dst).map(|_| ()).map_err(|e| e.to_string())
}

fn copy_tree_force(src: &Path, dst: &Path, skip_programs: bool, log: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dst).map_err(|e| e.to_string())?;
    let rd = std::fs::read_dir(src).map_err(|e| e.to_string())?;
    for ent in rd {
        let ent = ent.map_err(|e| e.to_string())?;
        let name = ent.file_name();
        let name_s = name.to_string_lossy();
        if skip_programs && name_s.eq_ignore_ascii_case("programs.json") {
            apply_log_line(log, "keep user programs.json");
            continue;
        }
        let from = ent.path();
        let to = dst.join(&name);
        if from.is_dir() {
            copy_tree_force(&from, &to, false, log)?;
        } else {
            copy_file_force(&from, &to)?;
        }
    }
    Ok(())
}

fn restart_app(root: &Path, restart_opt: &str, log: &Path) {
    let mut exe: Option<PathBuf> = None;
    let opt = restart_opt.trim();
    if !opt.is_empty() {
        let p = PathBuf::from(opt);
        if p.is_file() {
            exe = Some(p);
        }
    }
    if exe.is_none() {
        let scm = root.join("scm.exe");
        if scm.is_file() {
            exe = Some(scm);
        } else {
            let ui = root.join("ui").join("bin").join("ScmUi.exe");
            if ui.is_file() {
                exe = Some(ui);
            }
        }
    }
    let exe = match exe {
        Some(p) => p,
        None => {
            apply_log_line(log, "restart skipped: no scm.exe / ScmUi.exe");
            return;
        }
    };
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let is_scm = exe
        .file_name()
        .map(|s| s.to_string_lossy().eq_ignore_ascii_case("scm.exe"))
        .unwrap_or(false);
    let mut cmd = std::process::Command::new(&exe);
    if is_scm {
        cmd.arg("gui");
    }
    if root.is_dir() {
        cmd.current_dir(root);
    }
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    match cmd.spawn() {
        Ok(_) => apply_log_line(log, "restarted"),
        Err(e) => apply_log_line(log, &format!("restart failed: {}", e)),
    }
}

fn run_selfupdate_apply(opts: &std::collections::HashMap<String, String>) -> i32 {
    let root = PathBuf::from(opts.get("root").cloned().unwrap_or_default());
    let new_dir = PathBuf::from(opts.get("newdir").cloned().unwrap_or_default());
    let wait_pid: i64 = opts
        .get("wait-pid")
        .and_then(|s| s.trim().parse::<i64>().ok())
        .unwrap_or(0);
    let marker = PathBuf::from(opts.get("marker").cloned().unwrap_or_default());
    let restart_opt = opts.get("restart").cloned().unwrap_or_default();

    if root.as_os_str().is_empty()
        || new_dir.as_os_str().is_empty()
        || marker.as_os_str().is_empty()
    {
        eprintln!("用法: scm.exe selfupdate-apply --root <root> --newdir <newdir> --wait-pid <pid> [--restart <exe>] --marker <marker>");
        return 64;
    }
    let work = new_dir
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| new_dir.clone());
    let log = work.join("apply.log");

    apply_log_line(&log, &format!("waiting for pid {}", wait_pid));
    if wait_pid > 0 {
        for _ in 0..180 {
            if !pid_alive(wait_pid as u32) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    }
    if pid_alive(wait_pid as u32) {
        apply_log_line(&log, "timeout waiting for app exit");
        write_marker(&marker, "timeout");
        return 2;
    }

    let result: Result<i32, String> = (|| {
        let rollback = work.join("rollback");
        if rollback.exists() {
            let _ = std::fs::remove_dir_all(&rollback);
        }
        std::fs::create_dir_all(&rollback)
            .map_err(|e| format!("创建回滚目录失败：{}", e))?;

        // 1) 备份将被替换的现有文件
        let rd = std::fs::read_dir(&new_dir).map_err(|e| format!("读取更新目录失败：{}", e))?;
        for ent in rd {
            let ent = ent.map_err(|e| e.to_string())?;
            let name = ent.file_name();
            let target = root.join(&name);
            if !target.exists() {
                continue;
            }
            if ent.path().is_dir() {
                copy_tree_force(&target, &rollback.join(&name), false, &log)?;
            } else {
                copy_file_force(&target, &rollback.join(&name))?;
            }
        }
        apply_log_line(&log, "backup done");

        // 2) 覆盖复制（launcher\programs.json 保留用户配置）
        let copy_res: Result<(), String> = (|| {
            let rd = std::fs::read_dir(&new_dir).map_err(|e| e.to_string())?;
            for ent in rd {
                let ent = ent.map_err(|e| e.to_string())?;
                let name = ent.file_name();
                let name_s = name.to_string_lossy();
                let from = ent.path();
                if name_s.eq_ignore_ascii_case("launcher") && from.is_dir() {
                    copy_tree_force(&from, &root.join("launcher"), true, &log)?;
                } else if from.is_dir() {
                    copy_tree_force(&from, &root.join(&name), false, &log)?;
                } else {
                    copy_file_force(&from, &root.join(&name))?;
                }
            }
            Ok(())
        })();
        if let Err(e) = copy_res {
            apply_log_line(&log, &format!("copy failed: {}", e));
            let rollback_res: Result<(), String> = (|| {
                let rd = std::fs::read_dir(&rollback).map_err(|e| e.to_string())?;
                for ent in rd {
                    let ent = ent.map_err(|e| e.to_string())?;
                    let name = ent.file_name();
                    let from = ent.path();
                    if from.is_dir() {
                        copy_tree_force(&from, &root.join(&name), false, &log)?;
                    } else {
                        copy_file_force(&from, &root.join(&name))?;
                    }
                }
                Ok(())
            })();
            match rollback_res {
                Ok(()) => apply_log_line(&log, "rolled back"),
                Err(e2) => apply_log_line(&log, &format!("rollback failed: {}", e2)),
            }
            write_marker(&marker, "failed");
            restart_app(&root, &restart_opt, &log);
            return Ok(1);
        }
        apply_log_line(&log, "copy done");

        if !root.join("install.ps1").is_file() {
            apply_log_line(&log, "verify failed: install.ps1 missing");
            write_marker(&marker, "broken");
            restart_app(&root, &restart_opt, &log);
            return Ok(3);
        }

        if marker.exists() {
            let _ = std::fs::remove_file(&marker);
        }
        let _ = std::fs::remove_dir_all(&new_dir);
        write_marker(&marker, "ok");
        apply_log_line(&log, "update ok");
        restart_app(&root, &restart_opt, &log);
        Ok(0)
    })();

    match result {
        Ok(code) => code,
        Err(e) => {
            apply_log_line(&log, &format!("fatal: {}", e));
            write_marker(&marker, "failed");
            std::thread::sleep(std::time::Duration::from_secs(2));
            restart_app(&root, &restart_opt, &log);
            4
        }
    }
}

#[allow(dead_code)]
fn _unused(_p: &Path) -> PathBuf {
    _p.to_path_buf()
}
