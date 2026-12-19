//! 图形界面启动器与交互菜单（对应 Start-GuiReadyApp.ps1 / Start-GuiReady.ps1）
//!
//! 图形界面固定为 `ui\bin\ScmUi.exe`（PowerShell 版界面已移除，不再回退 powershell）。
//! 提权走 ShellExecuteExW("runas")：启动图形界面时直接以管理员身份启动 ScmUi.exe；
//! 控制台菜单则重启自身（带 --elevated / SCM_ELEVATED 标记避免重复提权循环）。
//! 每次关键尝试都追加到 logs\launcher.log。

use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime};

use serde_json::{json, Map, Value};
use winreg::enums::HKEY_LOCAL_MACHINE;
use winreg::RegKey;

use scm_sys::{decode_ansi, format_error, is_admin, to_wide};

use crate::ctx::Ctx;

// ============================================================ 日志 / 小工具

fn append_launcher_log(ctx: &Ctx, level: &str, msg: &str) {
    let dir = ctx.logs_dir();
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("launcher.log");
    let line = format!(
        "[{}] [{}] {}\r\n",
        chrono::Local::now().format("%Y-%m-%d %H:%M:%S"),
        level,
        msg
    );
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = f.write_all(line.as_bytes());
    }
}

fn tail_lines(path: &Path, max: usize) -> Vec<String> {
    if max == 0 {
        return Vec::new();
    }
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(_) => return Vec::new(),
    };
    let text = match std::str::from_utf8(&bytes) {
        Ok(s) => s.to_string(),
        Err(_) => decode_ansi(&bytes),
    };
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let all: Vec<String> = text
        .lines()
        .map(|l| l.trim_end_matches('\r').to_string())
        .collect();
    if all.len() > max {
        all[all.len() - max..].to_vec()
    } else {
        all
    }
}

fn vstr(v: &Value, key: &str) -> String {
    match v.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => {
            if *b {
                "true".to_string()
            } else {
                "false".to_string()
            }
        }
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

fn vbool(v: &Value, key: &str) -> bool {
    match v.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64().map(|x| x != 0).unwrap_or(false),
        Some(Value::String(s)) => {
            let t = s.trim().to_ascii_lowercase();
            t == "true" || t == "1" || t == "yes"
        }
        _ => false,
    }
}

fn val_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Bool(b) => {
            if *b {
                "true".to_string()
            } else {
                "false".to_string()
            }
        }
        Value::Number(n) => n.to_string(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn reg_sz(path: &str, name: &str) -> String {
    let hk = RegKey::predef(HKEY_LOCAL_MACHINE);
    hk.open_subkey(path)
        .ok()
        .and_then(|k| k.get_value::<String, _>(name).ok())
        .unwrap_or_default()
}

fn ui_exe_path(ctx: &Ctx) -> PathBuf {
    ctx.root.join("ui").join("bin").join("ScmUi.exe")
}

// ============================================================ 系统信息 / 版本档位

struct SystemInfo {
    product_name: String,
    friendly: String,
    build_text: String,
    build_num: u32,
    installation_type: String,
    edition_id: String,
}

impl SystemInfo {
    fn load() -> Self {
        let cv = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion";
        let build_text = reg_sz(cv, "CurrentBuildNumber");
        let build_num = build_text.trim().parse::<u32>().unwrap_or(0);
        let friendly = match build_num {
            7600 | 7601 => "Windows Server 2008 R2",
            9200 => "Windows Server 2012",
            9600 => "Windows Server 2012 R2",
            14393 => "Windows Server 2016",
            17763 => "Windows Server 2019",
            20348 => "Windows Server 2022",
            26100 => "Windows Server 2025",
            _ => "",
        }
        .to_string();
        Self {
            product_name: reg_sz(cv, "ProductName"),
            friendly,
            build_text,
            build_num,
            installation_type: reg_sz(cv, "InstallationType"),
            edition_id: reg_sz(cv, "EditionID"),
        }
    }

    fn display_name(&self) -> String {
        let product = self.product_name.trim();
        if product.is_empty() {
            if self.friendly.is_empty() {
                return "未知系统".to_string();
            }
            return self.friendly.clone();
        }
        if !self.friendly.is_empty()
            && !product
                .to_lowercase()
                .contains(&self.friendly.to_lowercase())
        {
            format!("{}（{}）", product, self.friendly)
        } else {
            product.to_string()
        }
    }

    fn build_label(&self) -> String {
        if self.build_text.trim().is_empty() {
            if self.build_num > 0 {
                self.build_num.to_string()
            } else {
                "?".to_string()
            }
        } else {
            self.build_text.trim().to_string()
        }
    }
}

fn tier_info(ctx: &Ctx, build_num: u32) -> (String, String, String) {
    let cfg = crate::ctx::read_json_file(&ctx.state_dir().join("ui-settings.json"))
        .and_then(|j| {
            j.get("VersionTier")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "auto".to_string());
    let low = cfg.to_ascii_lowercase();
    if low == "modern" || (low != "legacy" && low != "old" && build_num >= 17763) {
        (
            cfg,
            "modern".to_string(),
            "现代（Windows 10 / Server 2016+ 风格）".to_string(),
        )
    } else if low == "old" || (low == "auto" && build_num > 0 && build_num <= 7601) {
        (
            cfg,
            "old".to_string(),
            "老版本（2008 R2 等）".to_string(),
        )
    } else {
        (
            cfg,
            "legacy".to_string(),
            "传统兼容（2012 / 2012 R2 / 2016）".to_string(),
        )
    }
}

// ============================================================ 提权（ShellExecuteExW runas）

enum Elevation {
    Admin,
    Relaunched,
    Failed,
    Skipped,
}

fn quote_windows_arg(a: &str) -> String {
    if a.is_empty() {
        return "\"\"".to_string();
    }
    if !a
        .chars()
        .any(|c| c == ' ' || c == '\t' || c == '"' || c == '\n' || c == '\r')
    {
        return a.to_string();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0usize;
    for ch in a.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            other => {
                if backslashes > 0 {
                    out.push_str(&"\\".repeat(backslashes));
                    backslashes = 0;
                }
                out.push(other);
            }
        }
    }
    if backslashes > 0 {
        out.push_str(&"\\".repeat(backslashes * 2));
    }
    out.push('"');
    out
}

fn arg_disables_elevation(args: &[String]) -> bool {
    args.iter().any(|a| {
        let n = a.trim().trim_start_matches('-').to_ascii_lowercase();
        n == "no-elevate" || n == "noelevate"
    })
}

fn args_mark_elevated(args: &[String]) -> bool {
    args.iter().any(|a| {
        let n = a.trim().trim_start_matches('-').to_ascii_lowercase();
        n == "elevated"
    })
}

fn env_marks_elevated() -> bool {
    std::env::var("SCM_ELEVATED").map(|v| v == "1").unwrap_or(false)
}

fn env_disables_elevation() -> bool {
    std::env::var("SCM_NO_ELEVATE").map(|v| v == "1").unwrap_or(false)
}

/// 以管理员身份重启当前进程（控制台菜单用）。
/// 用完整的进程命令行 + --elevated 标记保留入口语义；SCM_ELEVATED=1 由子进程继承。
fn request_elevation_self(ctx: &Ctx, what: &str) -> Elevation {
    if is_admin() {
        return Elevation::Admin;
    }
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    if env_disables_elevation() || arg_disables_elevation(&raw_args) {
        append_launcher_log(ctx, "INFO", "已按参数/环境禁用提权");
        return Elevation::Skipped;
    }
    if env_marks_elevated() || args_mark_elevated(&raw_args) {
        append_launcher_log(
            ctx,
            "WARN",
            "当前进程带提权标记但仍不是管理员，跳过重复提权",
        );
        return Elevation::Failed;
    }

    println!();
    println!("  {} 需要管理员权限（补环境、装软件、改服务都要）。", what);
    println!("  正在请求提权，请在弹出的 UAC 窗口里点「是」…");

    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            let msg = format!("无法获取当前程序路径: {}", e);
            append_launcher_log(ctx, "ERROR", &msg);
            println!("  [X] {}，没法提权重启。", msg);
            return Elevation::Failed;
        }
    };

    let mut params: Vec<String> = raw_args.clone();
    params.retain(|a| !args_mark_elevated(std::slice::from_ref(a)));
    params.push("--elevated".to_string());
    let params_text = params
        .iter()
        .map(|a| quote_windows_arg(a))
        .collect::<Vec<_>>()
        .join(" ");

    let verb = to_wide("runas");
    let file = to_wide(&exe.to_string_lossy());
    let param_w = to_wide(&params_text);
    let dir_w = to_wide(&ctx.root.to_string_lossy());
    let prev_marker = std::env::var("SCM_ELEVATED").ok();
    std::env::set_var("SCM_ELEVATED", "1");

    let ok = unsafe {
        use windows_sys::Win32::Foundation::{CloseHandle, GetLastError};
        use windows_sys::Win32::UI::Shell::{
            ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

        let mut sei: SHELLEXECUTEINFOW = std::mem::zeroed();
        sei.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        sei.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
        sei.lpVerb = verb.as_ptr();
        sei.lpFile = file.as_ptr();
        sei.lpParameters = param_w.as_ptr();
        sei.lpDirectory = dir_w.as_ptr();
        sei.nShow = SW_SHOWNORMAL;
        let r = ShellExecuteExW(&mut sei);
        if r != 0 {
            if sei.hProcess != 0 {
                CloseHandle(sei.hProcess);
            }
            0
        } else {
            let code = GetLastError();
            if code == 0 {
                1
            } else {
                code as i32
            }
        }
    };
    if let Some(v) = prev_marker {
        std::env::set_var("SCM_ELEVATED", v);
    } else {
        std::env::remove_var("SCM_ELEVATED");
    }

    if ok == 0 {
        append_launcher_log(
            ctx,
            "OK",
            &format!("已请求提权重启: {}", exe.display()),
        );
        println!("  提权进程已启动（新窗口），本窗口可以关掉了。");
        Elevation::Relaunched
    } else {
        let code = ok as u32;
        let msg = if code == 1 {
            "ShellExecuteExW 失败".to_string()
        } else {
            format_error(code)
        };
        append_launcher_log(
            ctx,
            "WARN",
            &format!("提权失败: {} (Win32 {})", msg, code),
        );
        println!();
        println!("  [!] 提权失败：{}", msg);
        println!("      常见原因：UAC 窗口里点了「否」；或者当前是标准用户（弹出来的是「输入管理员密码」）。");
        Elevation::Failed
    }
}

/// 直接以管理员身份启动 ScmUi.exe。成功返回 Ok(Some(退出码))；UAC 被取消等返回 Err(原因)。
fn launch_ui_elevated(exe: &Path, ctx: &Ctx) -> Result<Option<i32>, String> {
    let verb = to_wide("runas");
    let file = to_wide(&exe.to_string_lossy());
    let dir_w = to_wide(&ctx.root.to_string_lossy());
    let prev_marker = std::env::var("SCM_ELEVATED").ok();
    std::env::set_var("SCM_ELEVATED", "1");

    let result = unsafe {
        use windows_sys::Win32::Foundation::{CloseHandle, GetLastError};
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, WaitForSingleObject, INFINITE,
        };
        use windows_sys::Win32::UI::Shell::{
            ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

        let mut sei: SHELLEXECUTEINFOW = std::mem::zeroed();
        sei.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        sei.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
        sei.lpVerb = verb.as_ptr();
        sei.lpFile = file.as_ptr();
        sei.lpParameters = std::ptr::null();
        sei.lpDirectory = dir_w.as_ptr();
        sei.nShow = SW_SHOWNORMAL;
        if ShellExecuteExW(&mut sei) == 0 {
            let code = GetLastError();
            let msg = if code == 0 {
                "ShellExecuteExW 失败".to_string()
            } else {
                format!("{} (Win32 {})", format_error(code), code)
            };
            Err(msg)
        } else if sei.hProcess == 0 {
            Ok(None)
        } else {
            WaitForSingleObject(sei.hProcess, INFINITE);
            let mut exit_code: u32 = 0;
            let got = GetExitCodeProcess(sei.hProcess, &mut exit_code);
            CloseHandle(sei.hProcess);
            if got != 0 {
                Ok(Some(exit_code as i32))
            } else {
                Ok(None)
            }
        }
    };
    if let Some(v) = prev_marker {
        std::env::set_var("SCM_ELEVATED", v);
    } else {
        std::env::remove_var("SCM_ELEVATED");
    }
    result
}

// ============================================================ run_gui

fn print_gui_help() {
    println!("用法: scm-core gui [选项] [CLI 参数...]");
    println!("  （或直接运行 ScmUi.exe 所在发行包的一键入口）");
    println!();
    println!("选项:");
    println!("  --console, -Console          打开命令行菜单而不是图形界面");
    println!("  --no-hide-console           兼容旧开关（原生界面忽略）");
    println!("  --powershell-gui            已移除：PowerShell 版界面不再提供，忽略并提示");
    println!("  --self-test, --layout-dump  已移除：原 PowerShell 界面的自检/布局诊断，忽略并提示");
    println!("  --no-elevate                不尝试提权（测试/排障用；也可设 SCM_NO_ELEVATE=1）");
    println!("  --help, -h                  显示本帮助");
    println!();
    println!("说明: 启动 ui\\bin\\ScmUi.exe 并等待其退出；退出码原样返回。");
    println!("      非管理员时用 ShellExecuteExW(\"runas\") 以管理员身份启动；UAC 被取消时回退普通权限启动。");
}

fn print_elevation_fallback_hint() {
    println!("  现在用普通权限打开界面：补环境 / 装软件 / 改服务这些会被系统拒绝，");
    println!("  环境查看、仪表盘、日志、程序档案这些只读功能照常可用。");
    println!("  想要完整功能：关掉本窗口，右键「一键运行.bat」→ 以管理员身份运行。");
    println!();
}

fn show_ui_error_tail(ctx: &Ctx) {
    let mut err_file = ctx.logs_dir().join("ui-error.log");
    if !err_file.is_file() {
        err_file = ctx.root.join("ui").join("bin").join("error.txt");
    }
    if err_file.is_file() {
        println!("  最近一次错误（完整内容在 {}）：", err_file.display());
        for line in tail_lines(&err_file, 12) {
            println!("  {}", line);
        }
    }
}

pub fn run_gui(args: &[String], ctx: &Ctx) -> i32 {
    let mut console = false;
    let mut keep_console = false;
    let mut no_elevate = false;
    let mut ps_gui = false;
    let mut self_test = false;
    let mut layout_dump = false;
    let mut help = false;
    let mut cli_args: Vec<String> = Vec::new();

    for a in args {
        let low = a.trim().to_ascii_lowercase();
        if low.is_empty() {
            continue;
        }
        if low == "/?" || low == "-?" {
            help = true;
            continue;
        }
        let norm = low.trim_start_matches('-');
        match norm {
            "help" | "h" => help = true,
            "console" => console = true,
            "keepconsole" | "no-hide-console" => keep_console = true,
            "powershell-gui" | "powershellgui" => ps_gui = true,
            "self-test" | "selftest" => self_test = true,
            "layout-dump" | "layoutdump" => layout_dump = true,
            "no-elevate" | "noelevate" => no_elevate = true,
            "elevated" => {}
            _ => {
                if a.starts_with('-') {
                    println!("  忽略未知参数: {}", a);
                    append_launcher_log(ctx, "WARN", &format!("忽略未知参数: {}", a));
                } else {
                    cli_args.push(a.clone());
                }
            }
        }
    }

    if help {
        print_gui_help();
        return 0;
    }

    if ps_gui {
        println!("  [!] --powershell-gui：PowerShell 版界面已移除，继续使用原生界面 ScmUi.exe。");
        append_launcher_log(ctx, "INFO", "--powershell-gui 已移除，忽略");
    }
    if std::env::var("SCM_FORCE_PS_GUI").map(|v| v == "1").unwrap_or(false) {
        println!("  [!] SCM_FORCE_PS_GUI=1：PowerShell 版界面已移除，继续使用原生界面 ScmUi.exe。");
        append_launcher_log(ctx, "INFO", "SCM_FORCE_PS_GUI 已移除，忽略");
    }

    // 自检/布局诊断原本只存在于 PowerShell 版界面，现在安全跳过，避免误弹 UAC/界面。
    if self_test || layout_dump {
        println!("  [!] 自检 / 布局诊断属于已移除的 PowerShell 版界面，原生界面不支持；已跳过启动。");
        append_launcher_log(ctx, "INFO", "收到 --self-test/--layout-dump，已跳过启动");
        return 0;
    }

    if !cli_args.is_empty() {
        return crate::cli::run_cli(&cli_args, ctx);
    }

    if keep_console {
        append_launcher_log(ctx, "INFO", "已接收 --no-hide-console（原生界面忽略该参数）");
    }

    if console {
        append_launcher_log(ctx, "INFO", "以 --console 打开命令行菜单");
        return run_menu(ctx);
    }

    let exe = ui_exe_path(ctx);
    if !exe.is_file() {
        let msg = format!("找不到图形界面：{}", exe.display());
        append_launcher_log(ctx, "ERROR", &msg);
        println!("  [X] {}", msg);
        println!("  请确认安装包完整（ui\\bin\\ScmUi.exe 随发行包分发）。");
        println!("  也可以改用命令行菜单：使用 --console 参数（或运行本工具的菜单入口）。");
        return 1;
    }

    // 提权：非管理员时直接以管理员身份启动 ScmUi.exe；失败/取消则回退普通权限启动。
    if !is_admin() {
        if no_elevate || env_disables_elevation() {
            append_launcher_log(ctx, "INFO", "已按参数/环境禁用图形界面提权");
        } else if env_marks_elevated() || args_mark_elevated(args) {
            append_launcher_log(
                ctx,
                "WARN",
                "已带提权标记但当前仍非管理员，跳过再次提权，按普通权限启动",
            );
        } else {
            println!();
            println!("  图形界面 需要管理员权限（补环境、装软件、改服务都要）。");
            println!("  正在请求提权，请在弹出的 UAC 窗口里点「是」…");
            append_launcher_log(
                ctx,
                "INFO",
                &format!("请求以管理员身份启动原生界面: {}", exe.display()),
            );
            match launch_ui_elevated(&exe, ctx) {
                Ok(code) => {
                    let code = code.unwrap_or(0);
                    if code == 0 {
                        append_launcher_log(ctx, "OK", "提权后的原生界面已正常退出");
                    } else {
                        append_launcher_log(
                            ctx,
                            "WARN",
                            &format!("提权后的原生界面退出码 {}", code),
                        );
                        println!("原生界面异常退出（退出码 {}）。", code);
                        println!("  PowerShell 版界面已移除，不再自动回退；可改用命令行菜单（--console）。");
                        show_ui_error_tail(ctx);
                    }
                    return code;
                }
                Err(msg) => {
                    append_launcher_log(ctx, "WARN", &format!("提权失败: {}", msg));
                    println!();
                    println!("  [!] 提权失败：{}", msg);
                    println!("      常见原因：UAC 窗口里点了「否」；或者当前是标准用户（弹出来的是「输入管理员密码」）。");
                    print_elevation_fallback_hint();
                }
            }
        }
    }

    append_launcher_log(
        ctx,
        "INFO",
        &format!("启动原生界面: {}", exe.display()),
    );
    let mut cmd = Command::new(&exe);
    if !ctx.root.as_os_str().is_empty() {
        cmd.current_dir(&ctx.root);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            let msg = format!("原生界面启动失败：{}", e);
            append_launcher_log(ctx, "ERROR", &msg);
            println!("  {}", msg);
            println!("  文件: {}", exe.display());
            println!("  可改用命令行菜单：使用 --console 参数。");
            return 1;
        }
    };
    match child.wait() {
        Ok(status) => {
            let code = status.code().unwrap_or(1);
            if code == 0 {
                append_launcher_log(ctx, "OK", "原生界面已退出（退出码 0）");
            } else {
                append_launcher_log(
                    ctx,
                    "WARN",
                    &format!("原生界面异常退出（退出码 {}）", code),
                );
                println!("原生界面异常退出（退出码 {}）。", code);
                println!("  PowerShell 版界面已移除，不再自动回退；可改用命令行菜单（--console）。");
                show_ui_error_tail(ctx);
            }
            code
        }
        Err(e) => {
            let msg = format!("等待原生界面退出失败：{}", e);
            append_launcher_log(ctx, "ERROR", &msg);
            println!("  {}", msg);
            1
        }
    }
}

// ============================================================ 交互菜单基础设施

fn prompt(text: &str) -> Option<String> {
    print!("{}", text);
    let _ = io::stdout().flush();
    let mut line = String::new();
    match io::stdin().read_line(&mut line) {
        Ok(0) => None,
        Ok(_) => Some(
            line.trim_end_matches(|c| c == '\r' || c == '\n')
                .trim_start_matches('\u{feff}')
                .trim()
                .to_string(),
        ),
        Err(_) => None,
    }
}

fn prompt_secret(text: &str) -> Option<String> {
    print!("{}", text);
    let _ = io::stdout().flush();
    let mut hidden = false;
    let mut saved_mode: u32 = 0;
    unsafe {
        use windows_sys::Win32::System::Console::{
            GetConsoleMode, GetStdHandle, SetConsoleMode, ENABLE_ECHO_INPUT, STD_INPUT_HANDLE,
        };
        let h = GetStdHandle(STD_INPUT_HANDLE);
        if h != 0 && h != -1 && GetConsoleMode(h, &mut saved_mode) != 0 {
            if SetConsoleMode(h, saved_mode & !ENABLE_ECHO_INPUT) != 0 {
                hidden = true;
            }
        }
    }
    let mut line = String::new();
    let res = match io::stdin().read_line(&mut line) {
        Ok(0) => None,
        Ok(_) => Some(
            line.trim_end_matches(|c| c == '\r' || c == '\n')
                .to_string(),
        ),
        Err(_) => None,
    };
    if hidden {
        unsafe {
            use windows_sys::Win32::System::Console::{
                GetStdHandle, SetConsoleMode, STD_INPUT_HANDLE,
            };
            let h = GetStdHandle(STD_INPUT_HANDLE);
            if h != 0 && h != -1 {
                SetConsoleMode(h, saved_mode);
            }
        }
        println!();
    }
    res
}

fn print_banner(ctx: &Ctx) {
    let sys = SystemInfo::load();
    let (cfg, eff_key, eff_label) = tier_info(ctx, sys.build_num);
    let admin = if is_admin() { "是" } else { "否" };
    let ui = ui_exe_path(ctx);
    println!();
    println!("  ================================================================");
    println!("   Server Core GUI 就绪工具");
    println!("   目标：在 Windows Server Core 上把带界面的程序跑起来、看得见");
    println!("   作者 mmm   QQ群 1131093424");
    println!("   https://github.com/Server-Core-Mananger/Server-core-manager");
    println!("  ================================================================");
    println!(
        "   系统: {}  Build {}  {}",
        sys.display_name(),
        sys.build_label(),
        sys.installation_type
    );
    println!("   版本档位: {} → {}（{}）", cfg, eff_key, eff_label);
    println!(
        "   管理员权限: {}    日志: {}",
        admin,
        ctx.logs_dir().join("launcher.log").display()
    );
    println!("   工具目录: {}", ctx.root_str());
    if !ui.is_file() {
        println!("   [提示] 未找到图形界面 {}，可继续使用控制台菜单/动作。", ui.display());
    }
    println!();
}

fn print_main_menu(ctx: &Ctx) {
    let _ = ctx;
    println!("  [1] 启动图形界面（ScmUi.exe）");
    println!("  [2] 环境探测与状态（只读）");
    println!("  [3] 系统管理（服务 / 网络 / 账户 / 防火墙 / 更新 / 存储 / 系统任务）");
    println!("  [4] 动作中心（动作列表 / 搜索 / 运行，写操作确认，支持 DryRun）");
    println!("  [5] 任务与审计（任务列表 / 任务详情 / 审计事件）");
    println!("  [6] 日志与报告（日志源 / 系统事件 / logs 目录 / 启动器日志）");
    println!("  [0] 退出");
    println!();
}

pub fn run_menu(ctx: &Ctx) -> i32 {
    // 非交互（stdin 被关闭 / 被管道重定向）时只输出一次信息就退出，避免卡死。
    if !io::stdin().is_terminal() {
        print_banner(ctx);
        print_main_menu(ctx);
        return 0;
    }

    match request_elevation_self(ctx, "命令行菜单") {
        Elevation::Relaunched => return 0,
        Elevation::Failed => {
            println!("  提权没成功，菜单照常显示，但需要管理员权限的项会失败。");
            println!("  想要完整功能：关掉本窗口，右键「打开命令行菜单.bat」→ 以管理员身份运行。");
            println!();
        }
        Elevation::Admin | Elevation::Skipped => {}
    }

    print_banner(ctx);

    loop {
        print_main_menu(ctx);
        let sel = match prompt("  请选择: ") {
            Some(s) => s,
            None => {
                println!();
                return 0;
            }
        };
        if sel.is_empty() {
            continue;
        }
        match sel.as_str() {
            "0" | "q" | "quit" | "exit" => return 0,
            "1" => {
                println!();
                let _ = run_gui(&[], ctx);
            }
            "2" => menu_probe(ctx),
            "3" => menu_system(ctx),
            "4" => menu_actions(ctx),
            "5" => menu_tasks_audit(ctx),
            "6" => menu_logs(ctx),
            other => {
                println!("  无效选项：{}，请重新输入（0 退出）。", other);
                append_launcher_log(ctx, "WARN", &format!("菜单无效选项: {}", other));
            }
        }
        println!();
    }
}

// ============================================================ 环境探测与状态

fn print_probe_summary(ctx: &Ctx) {
    let v = match crate::probe::handle("full", &json!({}), ctx) {
        Some(v) => v,
        None => {
            println!("  环境探测失败：没有返回结果。");
            return;
        }
    };
    let st = v.get("Static").cloned().unwrap_or_else(|| json!({}));
    let prof = v.get("Profile").cloned().unwrap_or_else(|| json!({}));
    println!("  ===== 环境探测（只读） =====");
    println!(
        "  系统: {} | {} | Build {} UBR {} | {}",
        vstr(&st, "ProductName"),
        vstr(&st, "FriendlyName"),
        vstr(&st, "Build"),
        vstr(&st, "UBR"),
        vstr(&st, "OSVersion")
    );
    println!(
        "  Edition: {}  安装类型: {}  Server Core: {}  待重启: {}",
        vstr(&st, "EditionID"),
        vstr(&st, "InstallationType"),
        if vbool(&st, "IsServerCore") { "是" } else { "否" },
        if vbool(&st, "PendingReboot") { "是" } else { "否" }
    );
    println!(
        "  管理员: {}  登录 Shell: {}",
        if vbool(&st, "IsAdministrator") { "是" } else { "否" },
        vstr(&st, "WinlogonShell")
    );
    if !prof.is_null() && !prof.as_object().map(|m| m.is_empty()).unwrap_or(true) {
        println!(
            "  版本矩阵: {}（{}） 已知={} 已实测={}",
            vstr(&prof, "Name"),
            vstr(&prof, "Short"),
            if vbool(&prof, "Known") { "是" } else { "否" },
            if vbool(&prof, "Verified") { "是" } else { "否" }
        );
        let note = vstr(&prof, "ApplyNote");
        if !note.is_empty() {
            println!("    建议: {}", note);
        }
    }
    if let Some(cap) = v.get("Cap") {
        let items = cap
            .get("Items")
            .and_then(|x| x.as_array())
            .cloned()
            .unwrap_or_default();
        if items.is_empty() {
            let err = vstr(cap, "Error");
            println!(
                "  App Compatibility FOD: 未查询到（{}）",
                if err.trim().is_empty() { "无数据" } else { err.trim() }
            );
        } else {
            let parts: Vec<String> = items
                .iter()
                .map(|it| format!("{}={}", vstr(it, "Name"), vstr(it, "State")))
                .collect();
            println!("  App Compatibility FOD: {}", parts.join(", "));
        }
    }
    if let Some(dn) = v.get("DotNet") {
        let fws = dn
            .get("Frameworks")
            .and_then(|x| x.as_array())
            .cloned()
            .unwrap_or_default();
        if fws.is_empty() {
            println!("  .NET 运行时: 未发现");
        } else {
            println!("  .NET 运行时:");
            for f in fws.iter().take(16) {
                println!("    {} {}", vstr(f, "Name"), vstr(f, "Version"));
            }
        }
        println!(
            "    dotnet.exe: {}  DOTNET_ROOT: {}",
            vstr(dn, "DotNetExe"),
            vstr(dn, "DotNetRoot")
        );
    }
    if let Some(sess) = v.get("Sessions") {
        let active = sess
            .get("ActiveWithUser")
            .and_then(|x| x.as_array())
            .map(|a| a.len())
            .unwrap_or(0);
        println!(
            "  登录会话: 已登录 {} 个，活动且有用户 {} 个",
            sess.get("LoggedOnCount")
                .and_then(|x| x.as_i64())
                .unwrap_or(0),
            active
        );
    }
    if let Some(al) = v.get("AutoLogon") {
        println!("  自动登录: {}", vstr(al, "Verdict"));
    }
    if let Some(uac) = v.get("Uac") {
        println!("  UAC: {}", vstr(uac, "Note"));
    }
    append_launcher_log(ctx, "INFO", "执行环境探测（只读）");
}

fn print_system_details(ctx: &Ctx) {
    let sys = SystemInfo::load();
    let (cfg, eff_key, eff_label) = tier_info(ctx, sys.build_num);
    let ui = ui_exe_path(ctx);
    let total = crate::actions_catalog::catalog_items().len();
    println!("  ===== 系统与版本档位 =====");
    println!("  系统名称: {}", sys.display_name());
    println!(
        "  Build: {}    EditionID: {}    安装类型: {}",
        sys.build_label(),
        sys.edition_id,
        sys.installation_type
    );
    println!("  版本档位配置: {}", cfg);
    println!("  版本档位生效: {}（{}）", eff_key, eff_label);
    println!("  管理员权限: {}", if is_admin() { "是" } else { "否" });
    println!("  工具根目录: {}", ctx.root_str());
    println!(
        "  图形界面: {}（{}）",
        ui.display(),
        if ui.is_file() { "存在" } else { "不存在" }
    );
    println!("  日志目录: {}", ctx.logs_dir().display());
    println!("  报告目录: {}", ctx.reports_dir().display());
    println!("  内置动作总数: {}", total);
}

fn menu_probe(ctx: &Ctx) {
    loop {
        println!();
        println!("  环境探测与状态");
        println!("  {}", "-".repeat(52));
        println!("    1. 环境探测（只读：系统/版本矩阵/FOD/.NET/会话/UAC）");
        println!("    2. 系统与版本档位详情");
        println!("    0. 返回上级");
        println!();
        let sel = match prompt("  请选择: ") {
            Some(s) => s,
            None => return,
        };
        match sel.as_str() {
            "" | "0" => return,
            "1" => {
                println!();
                print_probe_summary(ctx);
            }
            "2" => {
                println!();
                print_system_details(ctx);
            }
            other => {
                println!("  无效选项：{}，请重新输入。", other);
                append_launcher_log(ctx, "WARN", &format!("探测菜单无效选项: {}", other));
            }
        }
    }
}

// ============================================================ 动作目录 / 执行

fn all_catalog_items() -> Vec<Value> {
    // 控制台菜单不受 UI 策略过滤：常用系统管理入口（现代系统默认会被 UI 策略隐藏）在这里始终可用。
    crate::actions_catalog::catalog_items()
}

fn action_dry_supported(a: &Value) -> bool {
    a.get("DryRun").and_then(|v| v.as_bool()).unwrap_or(false)
}

fn print_action_item(idx: usize, a: &Value) {
    let id = vstr(a, "Id");
    let name = vstr(a, "Name");
    let group = vstr(a, "Group");
    let dry = if action_dry_supported(a) {
        "  [支持 DryRun]"
    } else {
        ""
    };
    if group.is_empty() {
        println!("  {:>3}. [{}] {}{}", idx, id, name, dry);
    } else {
        println!("  {:>3}. [{}] {}  · {}{}", idx, id, name, group, dry);
    }
}

fn default_string(pd: &Value) -> String {
    match pd.get("Default") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => {
            if *b {
                "true".to_string()
            } else {
                "false".to_string()
            }
        }
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn prompt_text_param(pd: &Value, label: &str, req: bool) -> (String, bool) {
    let def = default_string(pd);
    let hint = if !def.is_empty() {
        format!(" [回车用 {}]", def)
    } else if req {
        " *".to_string()
    } else {
        "（可留空）".to_string()
    };
    loop {
        let s = match prompt(&format!("  {}{}: ", label, hint)) {
            Some(v) => v,
            None => {
                println!();
                println!("  已取消。");
                return (String::new(), false);
            }
        };
        let val = if s.is_empty() { def.clone() } else { s };
        if req && val.trim().is_empty() {
            println!("  {} 为必填项，请重新输入。", label);
            continue;
        }
        return (val, true);
    }
}

fn run_action_interactive(ctx: &Ctx, action: &Value) {
    let id = vstr(action, "Id");
    let name = vstr(action, "Name");
    let desc = vstr(action, "Desc");
    let dry_supported = action_dry_supported(action);
    println!();
    println!("  动作: {} ({})", name, id);
    if !desc.is_empty() {
        println!("  说明: {}", desc);
    }
    if !action_dry_supported(action) && action.get("DryRun").is_some() {
        println!("  （此动作不支持 DryRun 预览）");
    }

    let params = action
        .get("Params")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let mut args = Map::new();
    for pd in &params {
        let pname = vstr(pd, "Name");
        if pname.is_empty() {
            continue;
        }
        let raw_label = vstr(pd, "Label");
        let label = if raw_label.is_empty() {
            pname.clone()
        } else {
            raw_label
        };
        let typ = vstr(pd, "Type");
        let req = pd.get("Req").and_then(|v| v.as_bool()).unwrap_or(false);
        if typ.eq_ignore_ascii_case("Check") {
            let def = pd.get("Default").and_then(|v| v.as_bool()).unwrap_or(false);
            let hint = if def { "[Y/n]" } else { "[y/N]" };
            loop {
                let s = match prompt(&format!("  {} {}: ", label, hint)) {
                    Some(v) => v,
                    None => {
                        println!();
                        println!("  已取消。");
                        return;
                    }
                };
                let t = s.trim().to_ascii_lowercase();
                if t.is_empty() {
                    args.insert(pname, json!(def));
                    break;
                }
                if ["y", "yes", "1", "true", "是", "开"].contains(&t.as_str()) {
                    args.insert(pname, json!(true));
                    break;
                }
                if ["n", "no", "0", "false", "否", "关"].contains(&t.as_str()) {
                    args.insert(pname, json!(false));
                    break;
                }
                println!("  请输入 y 或 n。");
            }
        } else if typ.eq_ignore_ascii_case("Combo") {
            let opts: Vec<String> = pd
                .get("Options")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().map(val_text).collect())
                .unwrap_or_default();
            if opts.is_empty() {
                let (val, ok) = prompt_text_param(pd, &label, req);
                if !ok {
                    return;
                }
                args.insert(pname, json!(val));
                continue;
            }
            let mut def_idx = 1usize;
            match pd.get("Default") {
                Some(Value::Number(n)) => {
                    if let Some(i) = n.as_i64() {
                        if i >= 1 && (i as usize) <= opts.len() {
                            def_idx = i as usize;
                        }
                    }
                }
                Some(Value::String(s)) => {
                    let t = s.trim();
                    if let Ok(i) = t.parse::<usize>() {
                        if i >= 1 && i <= opts.len() {
                            def_idx = i;
                        }
                    } else if let Some(pos) =
                        opts.iter().position(|o| o.eq_ignore_ascii_case(t))
                    {
                        def_idx = pos + 1;
                    }
                }
                _ => {}
            }
            println!("  {}:", label);
            for (i, o) in opts.iter().enumerate() {
                println!("    {}. {}", i + 1, o);
            }
            let chosen = loop {
                let s = match prompt(&format!("  选择 [回车用 {}]: ", def_idx)) {
                    Some(v) => v,
                    None => {
                        println!();
                        println!("  已取消。");
                        return;
                    }
                };
                if s.is_empty() {
                    break def_idx;
                }
                if let Ok(n) = s.parse::<usize>() {
                    if n >= 1 && n <= opts.len() {
                        break n;
                    }
                }
                if let Some(pos) = opts.iter().position(|o| o.eq_ignore_ascii_case(&s)) {
                    break pos + 1;
                }
                println!("  无效选项，请输入 1-{}。", opts.len());
            };
            args.insert(pname, json!(chosen));
        } else if typ.eq_ignore_ascii_case("Password") {
            let def = default_string(pd);
            let hint = if def.is_empty() {
                "（输入不显示）"
            } else {
                "（输入不显示，回车用默认值）"
            };
            loop {
                let s = match prompt_secret(&format!("  {} {}: ", label, hint)) {
                    Some(v) => v,
                    None => {
                        println!();
                        println!("  已取消。");
                        return;
                    }
                };
                let val = if s.is_empty() { def.clone() } else { s };
                if req && val.is_empty() {
                    println!("  {} 为必填项，请重新输入。", label);
                    continue;
                }
                args.insert(pname, json!(val));
                break;
            }
        } else {
            // Text / Multi 等按字符串处理
            let (val, ok) = prompt_text_param(pd, &label, req);
            if !ok {
                return;
            }
            args.insert(pname, json!(val));
        }
    }

    // 写操作前确认；支持 DryRun 的动作提供「仅预览」。
    let mut dry = false;
    if dry_supported {
        let s = match prompt(
            "  请选择: [1] 确认执行  [2] 仅预览（DryRun，不改系统）  [0] 取消: ",
        ) {
            Some(v) => v,
            None => {
                println!();
                println!("  已取消。");
                return;
            }
        };
        match s.trim() {
            "1" => {}
            "2" => dry = true,
            _ => {
                println!("  已取消。");
                return;
            }
        }
    } else {
        let s = match prompt("  请选择: [1] 确认执行  [0] 取消（该动作不支持 DryRun 预览）: ") {
            Some(v) => v,
            None => {
                println!();
                println!("  已取消。");
                return;
            }
        };
        if s.trim() != "1" {
            println!("  已取消。");
            return;
        }
    }
    args.insert("DryRun".to_string(), json!(dry));

    let job_id = format!(
        "menu-{}-{}",
        chrono::Local::now().format("%Y%m%d-%H%M%S"),
        std::process::id()
    );
    let req = json!({
        "action": id,
        "args": Value::Object(args),
        "root": ctx.root_str(),
        "jobId": job_id,
    });
    let resp = crate::actions::start_action(&req);
    if !vbool(&resp, "ok") {
        let msg = vstr(&resp, "message");
        println!("  动作未启动：{}", msg);
        append_launcher_log(ctx, "ERROR", &format!("动作 {} 未启动: {}", id, msg));
        return;
    }
    let run_id = vstr(&resp, "runId");
    let log_file = vstr(&resp, "logFile");
    println!(
        "  已启动（{}）：runId={}",
        if dry { "仅预览 DryRun" } else { "执行" },
        run_id
    );
    if !log_file.is_empty() {
        println!("  日志: {}", log_file);
    }
    append_launcher_log(
        ctx,
        "INFO",
        &format!("菜单运行动作 {}（{}）", id, if dry { "DryRun" } else { "执行" }),
    );

    let started = Instant::now();
    let mut last_report = 0u64;
    loop {
        let st = crate::actions::status_action(&run_id);
        if !vbool(&st, "ok") {
            println!("  无法获取运行状态：{}", vstr(&st, "message"));
            break;
        }
        let running = vbool(&st, "running");
        if !running {
            let code = st.get("exitCode").and_then(|v| v.as_i64()).unwrap_or(-1);
            let msg = vstr(&st, "message");
            let secs = st
                .get("seconds")
                .and_then(|v| v.as_f64())
                .unwrap_or_else(|| started.elapsed().as_secs_f64());
            if code == 0 {
                println!(
                    "  完成（退出码 0，用时 {:.1} 秒）{}",
                    secs,
                    if msg.is_empty() {
                        String::new()
                    } else {
                        format!("：{}", msg)
                    }
                );
            } else {
                println!("  失败（退出码 {}，用时 {:.1} 秒）：{}", code, secs, msg);
                if !log_file.is_empty() {
                    let tail = tail_lines(Path::new(&log_file), 15);
                    if !tail.is_empty() {
                        println!("  ---- 日志末尾 ----");
                        for l in tail {
                            println!("    {}", l);
                        }
                    }
                }
            }
            break;
        }
        let elapsed = started.elapsed().as_secs();
        if elapsed >= last_report + 5 {
            last_report = elapsed;
            println!("  ... 仍在运行（已 {} 秒）", elapsed);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn catalog_for_groups(groups: &[&str]) -> Vec<Value> {
    all_catalog_items()
        .into_iter()
        .filter(|a| {
            let g = vstr(a, "Group");
            groups.iter().any(|x| *x == g)
        })
        .collect()
}

fn menu_action_group(ctx: &Ctx, title: &str, groups: &[&str]) {
    loop {
        let items = catalog_for_groups(groups);
        println!();
        println!("  {}（{} 项）", title, items.len());
        println!("  {}", "-".repeat(52));
        if items.is_empty() {
            println!("  （该分组暂无动作）");
        }
        for (i, a) in items.iter().enumerate() {
            print_action_item(i + 1, a);
        }
        println!("     0. 返回上级");
        println!();
        let sel = match prompt("  选择动作编号（或直接输入动作 Id）: ") {
            Some(s) => s,
            None => return,
        };
        if sel.is_empty() || sel == "0" {
            return;
        }
        let chosen = if let Ok(n) = sel.parse::<usize>() {
            if n >= 1 && n <= items.len() {
                Some(items[n - 1].clone())
            } else {
                None
            }
        } else {
            items
                .iter()
                .find(|a| vstr(a, "Id").eq_ignore_ascii_case(&sel))
                .cloned()
        };
        match chosen {
            Some(a) => run_action_interactive(ctx, &a),
            None => {
                println!("  无效选择：{}，请重新输入。", sel);
                append_launcher_log(ctx, "WARN", &format!("无效动作选项: {}", sel));
            }
        }
    }
}

fn menu_system(ctx: &Ctx) {
    loop {
        println!();
        println!("  系统管理");
        println!("  {}", "-".repeat(52));
        println!("    1. 服务管理");
        println!("    2. 网络配置 / 网络诊断");
        println!("    3. 本地账户 / 会话与登录");
        println!("    4. 防火墙");
        println!("    5. Windows 更新");
        println!("    6. 存储与备份");
        println!("    7. 系统任务 / 守护与计划");
        println!("    8. 监控与诊断 / 安全与合规");
        println!("    0. 返回上级");
        println!();
        let sel = match prompt("  请选择: ") {
            Some(s) => s,
            None => return,
        };
        match sel.as_str() {
            "" | "0" => return,
            "1" => menu_action_group(ctx, "服务管理", &["服务管理"]),
            "2" => menu_action_group(ctx, "网络配置 / 网络诊断", &["网络配置", "网络诊断"]),
            "3" => menu_action_group(ctx, "本地账户 / 会话与登录", &["本地账户", "会话与登录"]),
            "4" => menu_action_group(ctx, "防火墙", &["防火墙"]),
            "5" => menu_action_group(ctx, "Windows 更新", &["Windows 更新"]),
            "6" => menu_action_group(ctx, "存储与备份", &["存储与备份"]),
            "7" => menu_action_group(ctx, "系统任务 / 守护与计划", &["系统任务", "守护与计划"]),
            "8" => menu_action_group(ctx, "监控与诊断 / 安全与合规", &["监控与诊断", "安全与合规"]),
            other => {
                println!("  无效选项：{}，请重新输入。", other);
                append_launcher_log(ctx, "WARN", &format!("系统管理菜单无效选项: {}", other));
            }
        }
    }
}

fn list_all_actions() {
    let items = all_catalog_items();
    let mut order: Vec<String> = Vec::new();
    let mut grouped: BTreeMap<String, Vec<&Value>> = BTreeMap::new();
    let mut flat: Vec<&Value> = Vec::new();
    for a in &items {
        let g = vstr(a, "Group");
        if !grouped.contains_key(&g) {
            order.push(g.clone());
            grouped.insert(g.clone(), Vec::new());
        }
        if let Some(v) = grouped.get_mut(&g) {
            v.push(a);
        }
        flat.push(a);
    }
    println!("  动作总数：{}，分组：{}", flat.len(), order.len());
    for g in order {
        if let Some(list) = grouped.get(&g) {
            println!();
            println!("  【{}】（{} 项）", g, list.len());
            for a in list {
                let dry = if action_dry_supported(a) { " [DryRun]" } else { "" };
                println!("    {:<28} {}{}", vstr(a, "Id"), vstr(a, "Name"), dry);
            }
        }
    }
}

fn search_actions(ctx: &Ctx) {
    let kw = match prompt("  搜索关键字（Id / 名称 / 说明 / 分组，回车返回）: ") {
        Some(s) => s,
        None => return,
    };
    if kw.trim().is_empty() {
        return;
    }
    let low = kw.to_lowercase();
    let items: Vec<Value> = all_catalog_items()
        .into_iter()
        .filter(|a| {
            let hay = format!(
                "{} {} {} {}",
                vstr(a, "Id"),
                vstr(a, "Name"),
                vstr(a, "Desc"),
                vstr(a, "Group")
            )
            .to_lowercase();
            hay.contains(&low)
        })
        .collect();
    if items.is_empty() {
        println!("  没有匹配的动作。");
        return;
    }
    println!("  匹配 {} 项：", items.len());
    for (i, a) in items.iter().enumerate() {
        print_action_item(i + 1, a);
    }
    let sel = match prompt("  输入编号运行（回车返回）: ") {
        Some(s) => s,
        None => return,
    };
    if sel.is_empty() {
        return;
    }
    match sel.parse::<usize>() {
        Ok(n) if n >= 1 && n <= items.len() => run_action_interactive(ctx, &items[n - 1]),
        _ => {
            println!("  无效编号：{}", sel);
        }
    }
}

fn menu_actions(ctx: &Ctx) {
    loop {
        println!();
        println!("  动作中心");
        println!("  {}", "-".repeat(52));
        println!("    1. 列出全部动作（按分组）");
        println!("    2. 按分组浏览并运行");
        println!("    3. 搜索动作并运行");
        println!("    4. 直接输入动作 Id 运行");
        println!("    0. 返回上级");
        println!();
        let sel = match prompt("  请选择: ") {
            Some(s) => s,
            None => return,
        };
        match sel.as_str() {
            "" | "0" => return,
            "1" => {
                println!();
                list_all_actions();
            }
            "2" => {
                // 用一个通用的分组选择界面
                println!();
                let all = all_catalog_items();
                let mut order: Vec<String> = Vec::new();
                for a in &all {
                    let g = vstr(a, "Group");
                    if !order.contains(&g) {
                        order.push(g);
                    }
                }
                println!("  选择分组：");
                for (i, g) in order.iter().enumerate() {
                    let count = all.iter().filter(|a| vstr(a, "Group") == *g).count();
                    println!("    {:>3}. {}（{} 项）", i + 1, g, count);
                }
                println!("      0. 返回上级");
                let gs = match prompt("  分组编号（回车返回）: ") {
                    Some(s) => s,
                    None => return,
                };
                if gs.is_empty() || gs == "0" {
                    continue;
                }
                match gs.parse::<usize>() {
                    Ok(n) if n >= 1 && n <= order.len() => {
                        let chosen_group = order[n - 1].clone();
                        let refs: Vec<&str> = vec![chosen_group.as_str()];
                        menu_action_group(ctx, &chosen_group, &refs);
                    }
                    _ => println!("  无效分组编号：{}", gs),
                }
            }
            "3" => {
                println!();
                search_actions(ctx);
            }
            "4" => {
                let id = match prompt("  动作 Id（回车返回）: ") {
                    Some(s) => s,
                    None => return,
                };
                if id.is_empty() {
                    continue;
                }
                match all_catalog_items()
                    .into_iter()
                    .find(|a| vstr(a, "Id").eq_ignore_ascii_case(&id))
                {
                    Some(a) => run_action_interactive(ctx, &a),
                    None => println!("  未找到动作: {}", id),
                }
            }
            other => {
                println!("  无效选项：{}，请重新输入。", other);
                append_launcher_log(ctx, "WARN", &format!("动作中心菜单无效选项: {}", other));
            }
        }
    }
}

// ============================================================ 任务与审计

fn show_tasks(ctx: &Ctx) {
    let resp = match crate::tasks::handle("list", &json!({ "Limit": 30 }), ctx) {
        Some(v) => v,
        None => {
            println!("  任务列表不可用。");
            return;
        }
    };
    let err = vstr(&resp, "Error");
    if !err.is_empty() {
        println!("  读取任务失败：{}", err);
        return;
    }
    let empty = json!({});
    let data = resp.get("Data").unwrap_or(&empty);
    if let Some(stats) = data.get("Stats") {
        println!(
            "  任务统计: 总数 {} | 运行中 {} | 成功 {} | 失败 {} | 今日 {}（失败 {}）",
            stats.get("Total").and_then(|v| v.as_i64()).unwrap_or(0),
            stats.get("Running").and_then(|v| v.as_i64()).unwrap_or(0),
            stats.get("Succeeded").and_then(|v| v.as_i64()).unwrap_or(0),
            stats.get("Failed").and_then(|v| v.as_i64()).unwrap_or(0),
            stats.get("TodayTotal").and_then(|v| v.as_i64()).unwrap_or(0),
            stats.get("TodayFailed").and_then(|v| v.as_i64()).unwrap_or(0),
        );
    }
    let items = data
        .get("Items")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    if items.is_empty() {
        println!("  （暂无任务记录）");
        return;
    }
    println!("  最近 {} 条任务：", items.len());
    for (i, t) in items.iter().enumerate() {
        let action_label = {
            let n = vstr(t, "ActionName");
            if n.is_empty() {
                vstr(t, "ActionId")
            } else {
                n
            }
        };
        let dry = if vbool(t, "DryRun") { " (DryRun)" } else { "" };
        println!(
            "  {:>3}. {} | {} | {}{} | {} | {}s",
            i + 1,
            vstr(t, "Id"),
            vstr(t, "Status"),
            action_label,
            dry,
            vstr(t, "QueuedAt"),
            vstr(t, "DurationSec")
        );
        let msg = vstr(t, "Message");
        if !msg.is_empty() {
            println!("       {}", msg);
        }
    }
}

fn show_task_detail(ctx: &Ctx, id: &str) {
    let resp = match crate::tasks::handle("detail", &json!({ "Id": id }), ctx) {
        Some(v) => v,
        None => {
            println!("  任务详情不可用。");
            return;
        }
    };
    let err = vstr(&resp, "Error");
    if !err.is_empty() {
        println!("  读取任务失败：{}", err);
        return;
    }
    let empty = json!({});
    let data = resp.get("Data").unwrap_or(&empty);
    let t = data.get("Task").unwrap_or(&empty);
    println!("  任务: {}", vstr(t, "Id"));
    println!("    动作: {} ({})", vstr(t, "ActionName"), vstr(t, "ActionId"));
    println!(
        "    状态: {}  退出码: {}  DryRun: {}",
        vstr(t, "Status"),
        vstr(t, "ExitCode"),
        if vbool(t, "DryRun") { "是" } else { "否" }
    );
    println!(
        "    排队: {}  开始: {}  结束: {}  用时: {}s",
        vstr(t, "QueuedAt"),
        vstr(t, "StartedAt"),
        vstr(t, "EndedAt"),
        vstr(t, "DurationSec")
    );
    println!("    用户/机器: {} @ {}", vstr(t, "User"), vstr(t, "Machine"));
    let msg = vstr(t, "Message");
    if !msg.is_empty() {
        println!("    消息: {}", msg);
    }
    let log_path = vstr(t, "LogPath");
    if !log_path.is_empty() {
        println!("    日志: {}", log_path);
    }
    let trail = data
        .get("Trail")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    if !trail.is_empty() {
        println!("  审计轨迹（{} 条）：", trail.len());
        for e in trail.iter().rev().take(20) {
            println!(
                "    {} [{}] {} {}",
                vstr(e, "Time"),
                vstr(e, "Level"),
                vstr(e, "Event"),
                vstr(e, "Detail")
            );
        }
    }
}

fn show_audit(ctx: &Ctx) {
    let resp = match crate::tasks::handle("audit", &json!({ "Limit": 50 }), ctx) {
        Some(v) => v,
        None => {
            println!("  审计日志不可用。");
            return;
        }
    };
    let err = vstr(&resp, "Error");
    if !err.is_empty() {
        println!("  读取审计失败：{}", err);
        return;
    }
    let empty = json!({});
    let data = resp.get("Data").unwrap_or(&empty);
    let items = data
        .get("Items")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    if items.is_empty() {
        println!("  （暂无审计事件）");
        return;
    }
    println!("  最近 {} 条审计事件：", items.len());
    for e in items.iter().take(50) {
        let detail = crate::util::truncate_chars(&vstr(e, "Detail"), 120);
        println!(
            "  {} [{}] {} action={} task={} {}",
            vstr(e, "Time"),
            vstr(e, "Level"),
            vstr(e, "Event"),
            vstr(e, "ActionId"),
            vstr(e, "TaskId"),
            detail
        );
    }
}

fn menu_tasks_audit(ctx: &Ctx) {
    loop {
        println!();
        println!("  任务与审计");
        println!("  {}", "-".repeat(52));
        println!("    1. 查看最近任务");
        println!("    2. 查看任务详情（按任务 Id）");
        println!("    3. 查看最近审计事件");
        println!("    0. 返回上级");
        println!();
        let sel = match prompt("  请选择: ") {
            Some(s) => s,
            None => return,
        };
        match sel.as_str() {
            "" | "0" => return,
            "1" => {
                println!();
                show_tasks(ctx);
            }
            "2" => {
                let id = match prompt("  任务 Id（回车返回）: ") {
                    Some(s) => s,
                    None => return,
                };
                if !id.is_empty() {
                    println!();
                    show_task_detail(ctx, &id);
                }
            }
            "3" => {
                println!();
                show_audit(ctx);
            }
            other => {
                println!("  无效选项：{}，请重新输入。", other);
                append_launcher_log(ctx, "WARN", &format!("任务审计菜单无效选项: {}", other));
            }
        }
    }
}

// ============================================================ 日志与报告

fn list_dir_files(ctx: &Ctx, dir: &Path) {
    let _ = ctx;
    if !dir.is_dir() {
        println!("  目录不存在: {}", dir.display());
        return;
    }
    let mut rows: Vec<(String, u64, SystemTime)> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for ent in rd.flatten() {
            let meta = match ent.metadata() {
                Ok(m) => m,
                Err(_) => continue,
            };
            if meta.is_dir() {
                continue;
            }
            let name = ent.file_name().to_string_lossy().into_owned();
            let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            rows.push((name, meta.len(), modified));
        }
    }
    if rows.is_empty() {
        println!("  （目录为空）: {}", dir.display());
        return;
    }
    rows.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
    println!("  {}（{} 个文件）：", dir.display(), rows.len());
    for (name, len, modified) in rows.into_iter().take(60) {
        let dt: chrono::DateTime<chrono::Local> = modified.into();
        println!(
            "    {:<40} {:>8} KB  {}",
            name,
            len / 1024,
            dt.format("%Y-%m-%d %H:%M")
        );
    }
}

fn show_file_tail(label: &str, path: &Path, max: usize) {
    if !path.is_file() {
        println!("  {} 不存在: {}", label, path.display());
        return;
    }
    let lines = tail_lines(path, max);
    println!("  {}（{}，末尾 {} 行）：", label, path.display(), lines.len());
    if lines.is_empty() {
        println!("    （空文件）");
        return;
    }
    for l in lines {
        println!("    {}", l);
    }
}

fn show_log_sources(ctx: &Ctx) {
    let resp = match crate::logs::handle("sources", &json!({}), ctx) {
        Some(v) => v,
        None => {
            println!("  日志源列表不可用。");
            return;
        }
    };
    let err = vstr(&resp, "Error");
    if !err.is_empty() {
        println!("  读取日志源失败：{}", err);
        return;
    }
    let empty = json!([]);
    let data = resp.get("Data").unwrap_or(&empty);
    let items = data.as_array().cloned().unwrap_or_default();
    if items.is_empty() {
        println!("  （没有可用日志源）");
        return;
    }
    for it in items {
        println!(
            "  [{}] {:<10} {:<28} {}{}",
            vstr(&it, "Kind"),
            vstr(&it, "Name"),
            vstr(&it, "Id"),
            vstr(&it, "Detail"),
            {
                let p = vstr(&it, "Path");
                if p.is_empty() {
                    String::new()
                } else {
                    format!("  {}", p)
                }
            }
        );
    }
}

fn show_event_log_recent(ctx: &Ctx) {
    let args = json!({
        "Source": "event:System",
        "Max": 30,
        "Level": "All",
        "Since": "24h",
    });
    let resp = match crate::logs::handle("read", &args, ctx) {
        Some(v) => v,
        None => {
            println!("  事件日志读取不可用。");
            return;
        }
    };
    let err = vstr(&resp, "Error");
    if !err.is_empty() {
        println!("  读取事件日志失败：{}", err);
        return;
    }
    let empty = json!({});
    let data = resp.get("Data").unwrap_or(&empty);
    let entries = data
        .get("Entries")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    if entries.is_empty() {
        println!("  最近 24 小时没有匹配的系统事件。");
        return;
    }
    println!(
        "  System 事件日志（最近 24 小时，{} 条）：",
        entries.len()
    );
    for e in entries.iter().take(30) {
        let msg = vstr(e, "Message").replace('\r', " ").replace('\n', " ");
        println!(
            "  {} [{}] {} ({}): {}",
            vstr(e, "Time"),
            vstr(e, "Level"),
            vstr(e, "Source"),
            vstr(e, "Id"),
            crate::util::truncate_chars(&msg, 160)
        );
    }
}

fn menu_logs(ctx: &Ctx) {
    loop {
        println!();
        println!("  日志与报告");
        println!("  {}", "-".repeat(52));
        println!("    1. 查看日志源（事件日志 / logs 目录文件）");
        println!("    2. 读取最近系统事件日志（System，24h 内最新 30 条）");
        println!("    3. 列出 logs 目录文件");
        println!("    4. 查看启动器日志（logs\\launcher.log 末尾 50 行）");
        println!("    5. 列出 reports 目录文件");
        println!("    6. 显示日志 / 报告目录路径");
        println!("    0. 返回上级");
        println!();
        let sel = match prompt("  请选择: ") {
            Some(s) => s,
            None => return,
        };
        match sel.as_str() {
            "" | "0" => return,
            "1" => {
                println!();
                show_log_sources(ctx);
            }
            "2" => {
                println!();
                show_event_log_recent(ctx);
            }
            "3" => {
                println!();
                list_dir_files(ctx, &ctx.logs_dir());
            }
            "4" => {
                println!();
                show_file_tail(
                    "启动器日志",
                    &ctx.logs_dir().join("launcher.log"),
                    50,
                );
            }
            "5" => {
                println!();
                list_dir_files(ctx, &ctx.reports_dir());
            }
            "6" => {
                println!("  日志目录: {}", ctx.logs_dir().display());
                println!("  报告目录: {}", ctx.reports_dir().display());
            }
            other => {
                println!("  无效选项：{}，请重新输入。", other);
                append_launcher_log(ctx, "WARN", &format!("日志菜单无效选项: {}", other));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_ctx(tag: &str) -> (Ctx, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "scm-launcher-{}-{}-{}",
            tag,
            std::process::id(),
            chrono::Local::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let _ = std::fs::create_dir_all(&dir);
        let ctx = Ctx::new(&dir.to_string_lossy());
        (ctx, dir)
    }

    #[test]
    fn gui_help_and_selftest_are_safe() {
        let (ctx, dir) = temp_ctx("help");
        assert_eq!(run_gui(&["--help".to_string()], &ctx), 0);
        assert_eq!(run_gui(&["--self-test".to_string()], &ctx), 0);
        assert_eq!(run_gui(&["--layout-dump".to_string()], &ctx), 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn gui_missing_ui_returns_error_without_elevation() {
        let (ctx, dir) = temp_ctx("missing");
        assert_ne!(run_gui(&["--no-elevate".to_string()], &ctx), 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn menu_non_interactive_returns_zero() {
        if io::stdin().is_terminal() {
            // 交互终端下不自动测试菜单循环，避免等待输入/触发 UAC
            return;
        }
        let (ctx, dir) = temp_ctx("menu");
        let prev = std::env::var("SCM_NO_ELEVATE").ok();
        std::env::set_var("SCM_NO_ELEVATE", "1");
        let code = run_menu(&ctx);
        if let Some(v) = prev {
            std::env::set_var("SCM_NO_ELEVATE", v);
        } else {
            std::env::remove_var("SCM_NO_ELEVATE");
        }
        assert_eq!(code, 0);
        let _ = std::fs::remove_dir_all(dir);
    }
}
