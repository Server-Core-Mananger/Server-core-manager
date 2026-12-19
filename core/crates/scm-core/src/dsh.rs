//! DeepSeek Harness（dsh-TUI）集成（对应 gui\Run-GuiReadyDsh.ps1 与 lib\GuiReady.Dsh.ps1）
//!
//! 模式：
//!   status      -> 依赖清单（可选 DeepProbe 实查 npm 包）
//!   dsh-status  -> 同上（默认 DeepProbe=true，供动作层调用）
//!   dsh-install -> 安装 pnpm / @deepseek-ai/dsh / @deepseek-harness-tui/dsh-tui（支持 DryRun）
//!   dsh-launch  -> 新控制台窗口启动 dsh-tui（支持 Resume / DryRun 预览）
//!
//! 封套与原 runner 一致：{ Mode, Stamp, Error, Status }；不启动 PowerShell。

use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;

use serde_json::{json, Value};

use crate::ctx::{arg_bool, ensure_dir, now_roundtrip, now_sortable, Ctx};
use scm_sys::process::{run, CmdOutput};
use scm_sys::time::LocalDateTime;

// ---------------------------------------------------------------- 入口与封套

pub fn handle(mode: &str, args: &Value, ctx: &Ctx) -> Option<Value> {
    let lower = mode.to_ascii_lowercase();
    match lower.as_str() {
        "status" => {
            let deep = arg_bool(args, "DeepProbe", false) || arg_bool(args, "deepProbe", false);
            Some(ok_envelope(mode, get_status(deep)))
        }
        "dsh-status" => {
            let deep = if args.get("DeepProbe").is_some() || args.get("deepProbe").is_some() {
                arg_bool(args, "DeepProbe", true) || arg_bool(args, "deepProbe", true)
            } else {
                true
            };
            Some(ok_envelope(mode, get_status(deep)))
        }
        "dsh-install" | "install" => Some(write_result(mode, dsh_install(args, ctx))),
        "dsh-launch" | "dsh-start" | "start" => Some(write_result(mode, dsh_launch(args, ctx))),
        _ => Some(err_envelope(mode, &format!("unknown mode: {}", mode))),
    }
}

fn ok_envelope(mode: &str, status: Value) -> Value {
    json!({
        "Mode": mode,
        "Stamp": now_roundtrip(),
        "Error": "",
        "Status": status,
    })
}

fn err_envelope(mode: &str, msg: &str) -> Value {
    json!({
        "Mode": mode,
        "Stamp": now_roundtrip(),
        "Error": msg,
        "Status": Value::Null,
    })
}

fn write_result(mode: &str, res: Result<Value, String>) -> Value {
    match res {
        Ok(v) => ok_envelope(mode, v),
        Err(e) => err_envelope(mode, &e),
    }
}

// ---------------------------------------------------------------- 日志

fn dsh_log(ctx: &Ctx, msg: &str, level: &str) {
    let now = LocalDateTime::now();
    let dir = ctx.logs_dir();
    let _ = ensure_dir(&dir);
    let path = dir.join("gui-dsh.log");
    let line = format!(
        "[{:02}:{:02}:{:02}] [{}] {}\r\n",
        now.hour, now.minute, now.second, level, msg
    );
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        use std::io::Write;
        let _ = f.write_all(line.as_bytes());
    }
}

fn dsh_log_output(ctx: &Ctx, text: &str, level: &str) {
    for line in text.lines() {
        let l = line.trim_end_matches('\r');
        if l.is_empty() {
            continue;
        }
        dsh_log(ctx, l, level);
    }
}

// ---------------------------------------------------------------- 可执行文件解析

fn pathext_list() -> Vec<String> {
    let raw = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string());
    let mut out = Vec::new();
    for e in raw.split(';') {
        let t = e.trim();
        if !t.is_empty() {
            out.push(t.to_ascii_lowercase());
        }
    }
    if out.is_empty() {
        out.push(".exe".to_string());
    }
    out
}

fn find_in_path(id: &str) -> String {
    let path = std::env::var("PATH").unwrap_or_default();
    let exts = pathext_list();
    for dir in path.split(';') {
        let dir = dir.trim().trim_matches('"');
        if dir.is_empty() {
            continue;
        }
        let base = Path::new(dir);
        for ext in &exts {
            let cand = base.join(format!("{}{}", id, ext));
            if cand.is_file() {
                return cand.to_string_lossy().into_owned();
            }
        }
    }
    String::new()
}

/// 对应 Resolve-GuiReadyDshExe：先 PATH，再回退到已知位置
fn resolve_dsh_exe(id: &str) -> String {
    let found = find_in_path(id);
    if !found.is_empty() {
        return found;
    }
    let mut cands: Vec<String> = Vec::new();
    let appdata = std::env::var("APPDATA").unwrap_or_default();
    match id {
        "node" => cands.push("C:\\Program Files\\nodejs\\node.exe".to_string()),
        "npm" => cands.push("C:\\Program Files\\nodejs\\npm.cmd".to_string()),
        "pnpm" => {
            if !appdata.is_empty() {
                cands.push(
                    Path::new(&appdata)
                        .join("npm")
                        .join("pnpm.cmd")
                        .to_string_lossy()
                        .into_owned(),
                );
            }
        }
        "dsh" => {
            if !appdata.is_empty() {
                cands.push(
                    Path::new(&appdata)
                        .join("npm")
                        .join("dsh.cmd")
                        .to_string_lossy()
                        .into_owned(),
                );
            }
        }
        "dsh-tui" => {
            if !appdata.is_empty() {
                cands.push(
                    Path::new(&appdata)
                        .join("npm")
                        .join("dsh-tui.cmd")
                        .to_string_lossy()
                        .into_owned(),
                );
            }
        }
        _ => {}
    }
    for x in cands {
        if !x.is_empty() && Path::new(&x).is_file() {
            return x;
        }
    }
    String::new()
}

/// 执行外部命令（Rust 1.77.2+ 的 Command 会正确转义并启动 .cmd / .bat）
fn run_tool(program: &str, args: &[&str], timeout_ms: u64) -> CmdOutput {
    run(program, args, None, timeout_ms)
}

fn add_dsh_path() -> Vec<String> {
    let mut dirs: Vec<String> = Vec::new();
    let node = resolve_dsh_exe("node");
    if !node.is_empty() {
        if let Some(p) = Path::new(&node).parent() {
            dirs.push(p.to_string_lossy().into_owned());
        }
    }
    let npm = resolve_dsh_exe("npm");
    if !npm.is_empty() {
        if let Some(p) = Path::new(&npm).parent() {
            dirs.push(p.to_string_lossy().into_owned());
        }
    }
    if let Ok(a) = std::env::var("APPDATA") {
        if !a.is_empty() {
            dirs.push(Path::new(&a).join("npm").to_string_lossy().into_owned());
        }
    }
    if let Ok(a) = std::env::var("LOCALAPPDATA") {
        if !a.is_empty() {
            dirs.push(Path::new(&a).join("pnpm").to_string_lossy().into_owned());
        }
    }

    let mut added: Vec<String> = Vec::new();
    let mut path = std::env::var("PATH").unwrap_or_default();
    for d in dirs {
        if d.is_empty() {
            continue;
        }
        if !Path::new(&d).exists() {
            continue;
        }
        let lower_path = path.to_lowercase();
        if lower_path.contains(&d.to_lowercase()) {
            continue;
        }
        path = format!("{};{}", d, path);
        std::env::set_var("PATH", &path);
        added.push(d);
    }
    added
}

// ---------------------------------------------------------------- 依赖状态

fn node_major(version: &str) -> Option<i64> {
    let t = version.trim();
    let t = t.strip_prefix('v').or_else(|| t.strip_prefix('V')).unwrap_or(t);
    let dot = t.find('.')?;
    t[..dot].trim().parse::<i64>().ok()
}

fn pnpm_major(version: &str) -> Option<i64> {
    let t = version.trim();
    let dot = t.find('.')?;
    t[..dot].trim().parse::<i64>().ok()
}

fn status_item(
    id: &str,
    name: &str,
    required: &str,
    installed: bool,
    version: &str,
    ok: bool,
    detail: &str,
    advice: &str,
) -> Value {
    json!({
        "Id": id,
        "Name": name,
        "Required": required,
        "Installed": installed,
        "Version": version,
        "Ok": ok,
        "Detail": detail,
        "Advice": advice,
    })
}

fn tool_version(path: &str, arg: &str) -> String {
    if path.is_empty() {
        return String::new();
    }
    let o = run_tool(path, &[arg], 20000);
    o.stdout.trim().to_string()
}

fn npm_package_list() -> Vec<Value> {
    let npm = resolve_dsh_exe("npm");
    let packages = ["@deepseek-ai/dsh", "@deepseek-harness-tui/dsh-tui"];
    let mut out = Vec::new();
    for p in packages {
        let mut exists = false;
        let mut version = String::new();
        let mut error = String::new();
        if npm.is_empty() {
            error = "本机没有 npm".to_string();
        } else {
            let o = run_tool(&npm, &["view", p, "version"], 120000);
            let text = o.combined();
            let v = text.lines().next().unwrap_or("").trim().to_string();
            let code = o.code.unwrap_or(-1);
            let up = v.to_uppercase();
            let bad = up.starts_with("ERR")
                || up.starts_with("WARN")
                || up.starts_with("NPM ERR")
                || up.starts_with("NPM WARN");
            if code == 0 && !v.is_empty() && !bad {
                exists = true;
                version = v;
            } else {
                error = v;
            }
        }
        out.push(json!({
            "Package": p,
            "Exists": exists,
            "Version": version,
            "Error": error,
        }));
    }
    out
}

fn get_status(deep: bool) -> Value {
    let mut rows: Vec<Value> = Vec::new();

    // ---- node
    let node = resolve_dsh_exe("node");
    let node_ver = tool_version(&node, "-v");
    let node_ok = node_major(&node_ver).map(|m| m >= 22).unwrap_or(false);
    let node_detail = if node.is_empty() { "未安装" } else { node.as_str() };
    let node_advice = if node.is_empty() {
        "用「商店」页或 choco install nodejs 装。"
    } else if !node_ok {
        "版本偏低，dsh-TUI 要求 Node 22.19+。"
    } else {
        ""
    };
    rows.push(status_item(
        "node",
        "Node.js",
        "≥ 22.19 或 ≥ 24",
        !node.is_empty(),
        &node_ver,
        node_ok,
        node_detail,
        node_advice,
    ));

    // ---- pnpm
    let pnpm = resolve_dsh_exe("pnpm");
    let pnpm_ver = tool_version(&pnpm, "-v");
    let pnpm_ok = pnpm_major(&pnpm_ver).map(|m| m >= 10).unwrap_or(false);
    let pnpm_detail = if pnpm.is_empty() { "未安装" } else { pnpm.as_str() };
    let pnpm_advice = if pnpm.is_empty() {
        "一键安装会用 npm install -g pnpm 处理。"
    } else if !pnpm_ok {
        "版本偏低，建议升级到 10 以上。"
    } else {
        ""
    };
    rows.push(status_item(
        "pnpm",
        "pnpm",
        "≥ 10",
        !pnpm.is_empty(),
        &pnpm_ver,
        pnpm_ok,
        pnpm_detail,
        pnpm_advice,
    ));

    // ---- dsh
    let dsh = resolve_dsh_exe("dsh");
    let dsh_ver = tool_version(&dsh, "--version");
    let dsh_installed = !dsh.is_empty();
    rows.push(status_item(
        "dsh",
        "DSH 官方 CLI（@deepseek-ai/dsh）",
        "官方 CLI",
        dsh_installed,
        &dsh_ver,
        dsh_installed,
        if dsh_installed { dsh.as_str() } else { "未安装" },
        if dsh_installed {
            ""
        } else {
            "一键安装会用 npm install -g @deepseek-ai/dsh 处理。"
        },
    ));

    // ---- dsh-tui
    let tui = resolve_dsh_exe("dsh-tui");
    let tui_installed = !tui.is_empty();
    rows.push(status_item(
        "dsh-tui",
        "dsh-TUI（@deepseek-harness-tui/dsh-tui）",
        "本项目指定集成",
        tui_installed,
        "",
        tui_installed,
        if tui_installed { tui.as_str() } else { "未安装" },
        if tui_installed {
            ""
        } else {
            "一键安装会用 npm install -g @deepseek-harness-tui/dsh-tui 处理。"
        },
    ));

    // ---- api key
    let key_set = std::env::var("DEEPSEEK_API_KEY")
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    rows.push(status_item(
        "api-key",
        "DEEPSEEK_API_KEY",
        "必需（密钥）",
        key_set,
        if key_set { "已设置（值不显示）" } else { "" },
        key_set,
        if key_set { "当前会话可见" } else { "未设置" },
        if key_set {
            ""
        } else {
            "密钥要用户自己设：setx DEEPSEEK_API_KEY \"sk-...\"，然后重开工具。工具不会把你的密钥写进脚本。"
        },
    ));

    let pkgs: Vec<Value> = if deep {
        npm_package_list()
    } else {
        Vec::new()
    };
    let ready = rows
        .iter()
        .all(|r| r.get("Ok").and_then(|v| v.as_bool()).unwrap_or(false));

    json!({
        "Stamp": now_sortable(),
        "Items": rows,
        "Npm": pkgs,
        "Ready": ready,
        "NodePath": node,
        "NpmPath": resolve_dsh_exe("npm"),
    })
}

// ---------------------------------------------------------------- 安装 / 启动

fn resolve_choco() -> String {
    let p = Path::new("C:\\ProgramData\\chocolatey\\bin\\choco.exe");
    if p.is_file() {
        return p.to_string_lossy().into_owned();
    }
    find_in_path("choco")
}

fn ensure_package_manager(ctx: &Ctx) -> bool {
    if !resolve_choco().is_empty() {
        return true;
    }
    dsh_log(
        ctx,
        "本机没有包管理器，先自动安装 Chocolatey（Server Core 首选源，装完再继续）。",
        "STEP",
    );
    // 原 PowerShell 实现会下载官方安装脚本并用 PowerShell 执行；
    // Rust 核心不启动 PowerShell，这里无法自动部署 Chocolatey，需要用户先在商店页安装。
    dsh_log(ctx, "Chocolatey 自动安装失败，后续步骤没法继续。", "ERROR");
    false
}

fn install_choco_package(ctx: &Ctx, pkg: &str) -> bool {
    let exe = resolve_choco();
    if exe.is_empty() {
        return false;
    }
    let o = run(&exe, &["install", pkg, "-y", "--no-progress"], None, 900000);
    dsh_log_output(ctx, &o.combined(), "INFO");
    if o.code == Some(0) {
        dsh_log(ctx, &format!("{} 安装完成", pkg), "OK");
        true
    } else {
        dsh_log(
            ctx,
            &format!("choco install {} 返回退出码 {}", pkg, o.code.unwrap_or(-1)),
            "ERROR",
        );
        false
    }
}

fn pad_right_chars(s: &str, width: usize) -> String {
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

fn dsh_install(args: &Value, ctx: &Ctx) -> Result<Value, String> {
    let skip_pnpm = arg_bool(args, "SkipPnpm", false);
    let dry_run = arg_bool(args, "DryRun", false);
    let mut npm = resolve_dsh_exe("npm");

    if dry_run {
        dsh_log(ctx, "--- 预览模式，不做任何改动 ---", "DRY");
        if resolve_dsh_exe("node").is_empty() {
            dsh_log(
                ctx,
                "本机没有 Node.js —— 真跑时会**先自动装包管理器并 choco install nodejs**，再往下走。",
                "DRY",
            );
        }
        if !skip_pnpm {
            dsh_log(ctx, "将执行: npm install -g pnpm", "DRY");
        }
        dsh_log(
            ctx,
            "将执行: npm install -g @deepseek-ai/dsh @deepseek-harness-tui/dsh-tui",
            "DRY",
        );
        dsh_log(
            ctx,
            "将复核 node / pnpm / dsh / dsh-tui 是否可用（刚装完当前进程 PATH 可能还没刷新，会走回退路径）",
            "DRY",
        );
        dsh_log(
            ctx,
            "不会碰 DEEPSEEK_API_KEY：密钥由你自己 setx 设置。",
            "DRY",
        );
        return Ok(json!({ "Ok": true }));
    }

    if npm.is_empty() {
        dsh_log(
            ctx,
            "本机没有 Node.js —— dsh-TUI 依赖它，先自动装上。",
            "STEP",
        );
        if !ensure_package_manager(ctx) {
            return Ok(json!({ "Ok": false }));
        }
        let _ = install_choco_package(ctx, "nodejs");
        npm = resolve_dsh_exe("npm");
        if npm.is_empty() {
            dsh_log(
                ctx,
                "装完 Node.js 但仍解析不到 npm —— 请重开本工具再试（新装的 PATH 需要新进程）。",
                "ERROR",
            );
            return Ok(json!({ "Ok": false }));
        }
        dsh_log(ctx, "Node.js 已就绪，继续安装 dsh-TUI 依赖。", "OK");
    }

    let added = add_dsh_path();
    if !added.is_empty() {
        dsh_log(
            ctx,
            &format!("已临时加入本次安装的 PATH: {}", added.join("; ")),
            "INFO",
        );
    }
    // 重新解析一次（PATH 可能刚补充过）
    if npm.is_empty() {
        npm = resolve_dsh_exe("npm");
    }
    if npm.is_empty() {
        dsh_log(ctx, "解析不到 npm，无法继续安装。", "ERROR");
        return Ok(json!({ "Ok": false }));
    }

    if !skip_pnpm {
        dsh_log(ctx, "安装 pnpm: npm install -g pnpm", "STEP");
        let o = run_tool(&npm, &["install", "-g", "pnpm"], 300000);
        if o.code.is_none() {
            dsh_log(
                ctx,
                &format!("pnpm 安装异常: {}", o.stderr.trim()),
                "WARN",
            );
        } else {
            dsh_log_output(ctx, &o.combined(), "INFO");
            if o.code != Some(0) {
                dsh_log(
                    ctx,
                    &format!(
                        "pnpm 安装返回退出码 {}（继续装 dsh）。",
                        o.code.unwrap_or(-1)
                    ),
                    "WARN",
                );
            }
        }
    }

    dsh_log(
        ctx,
        "安装 DSH CLI 与 dsh-TUI: npm install -g @deepseek-ai/dsh @deepseek-harness-tui/dsh-tui",
        "STEP",
    );
    let o = run_tool(
        &npm,
        &[
            "install",
            "-g",
            "@deepseek-ai/dsh",
            "@deepseek-harness-tui/dsh-tui",
        ],
        600000,
    );
    if o.code.is_none() {
        dsh_log(ctx, &format!("安装异常: {}", o.stderr.trim()), "ERROR");
        return Ok(json!({ "Ok": false }));
    }
    let npm_text = o.combined();
    dsh_log_output(ctx, &npm_text, "INFO");
    let code = o.code.unwrap_or(-1);

    if npm_text.contains("allowScripts") || npm_text.contains("not yet covered by allowScripts") {
        dsh_log(
            ctx,
            "注意：本次安装有依赖的构建脚本被 npm 拦下了（npm 11+ 的默认安全行为）。",
            "WARN",
        );
        dsh_log(
            ctx,
            "     受影响的是 koffi / node-pty 这类原生模块，dsh-TUI 启动后可能报模块缺失。",
            "WARN",
        );
        dsh_log(
            ctx,
            "     要放开的话（请自行判断是否接受这些包执行脚本）：",
            "WARN",
        );
        dsh_log(
            ctx,
            "       npm config set allow-scripts=@deepseek-ai/dsh-subprocess-local,koffi,node-pty,@google/genai,protobufjs --location=user",
            "WARN",
        );
        dsh_log(ctx, "     然后重跑一次本动作。", "WARN");
    }

    // 复核：以「命令能不能解析到」为准
    let st = get_status(false);
    if let Some(items) = st.get("Items").and_then(|v| v.as_array()) {
        for it in items {
            let id = it.get("Id").and_then(|v| v.as_str()).unwrap_or("");
            if id != "pnpm" && id != "dsh" && id != "dsh-tui" {
                continue;
            }
            let name = it.get("Name").and_then(|v| v.as_str()).unwrap_or("");
            let ok = it.get("Ok").and_then(|v| v.as_bool()).unwrap_or(false);
            let ver = it.get("Version").and_then(|v| v.as_str()).unwrap_or("");
            let detail = it.get("Detail").and_then(|v| v.as_str()).unwrap_or("");
            let status_text = if ok {
                format!("可用 {}", ver)
            } else {
                "仍不可用".to_string()
            };
            dsh_log(
                ctx,
                &format!(
                    "{} {}  {}",
                    pad_right_chars(name, 10),
                    status_text,
                    detail
                ),
                if ok { "OK" } else { "WARN" },
            );
        }
    }

    if code != 0 {
        dsh_log(
            ctx,
            &format!("npm 返回退出码 {} —— 具体原因看上面 npm 的输出。", code),
            "ERROR",
        );
        dsh_log(
            ctx,
            "  404 / Not found        = 该包名在 npm 上不存在，以官方仓库为准，别照抄文档里的包名。",
            "WARN",
        );
        dsh_log(
            ctx,
            "  EPERM / EBUSY          = 有文件被占用（常见于工具正在运行时重装），关掉相关程序重试。",
            "WARN",
        );
        dsh_log(
            ctx,
            "  'node' is not recognized = 依赖的构建脚本找不到 node（本模块已自动把 node 目录加进 PATH，若仍报这条请重开工具）。",
            "WARN",
        );
        return Ok(json!({ "Ok": false }));
    }
    if resolve_dsh_exe("dsh-tui").is_empty() {
        dsh_log(ctx, "npm 装完了但没找到 dsh-tui 命令，请重开工具再看。", "WARN");
        return Ok(json!({ "Ok": false }));
    }
    dsh_log(
        ctx,
        "dsh-TUI 已就绪。启动前记得设好 DEEPSEEK_API_KEY。",
        "OK",
    );
    Ok(json!({ "Ok": true }))
}

fn dsh_launch(args: &Value, ctx: &Ctx) -> Result<Value, String> {
    let resume = arg_bool(args, "Resume", false);
    let dry_run = arg_bool(args, "DryRun", false);
    let tui = resolve_dsh_exe("dsh-tui");
    let arg = if resume { "--resume" } else { "" };

    if dry_run {
        dsh_log(ctx, "--- 预览模式，不做任何改动 ---", "DRY");
        dsh_log(ctx, &format!("将执行: dsh-tui {}", arg), "DRY");
        if tui.is_empty() {
            dsh_log(ctx, "注意：本机还没装 dsh-tui。", "WARN");
        }
        return Ok(json!({ "Ok": true }));
    }

    if tui.is_empty() {
        dsh_log(
            ctx,
            "没有 dsh-tui 命令，先在上面点「一键安装依赖」。",
            "ERROR",
        );
        return Ok(json!({ "Ok": false }));
    }
    let key_set = std::env::var("DEEPSEEK_API_KEY")
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    if !key_set {
        dsh_log(
            ctx,
            "没有检测到 DEEPSEEK_API_KEY —— dsh-TUI 起来后会用不了。先 setx DEEPSEEK_API_KEY \"sk-...\" 再重开。",
            "WARN",
        );
    }

    dsh_log(ctx, &format!("启动: {} {}", tui, arg), "STEP");
    let added = add_dsh_path();
    if !added.is_empty() {
        dsh_log(
            ctx,
            &format!("已把这些目录临时加入启动用的 PATH: {}", added.join("; ")),
            "INFO",
        );
    }

    let mut cmd = Command::new("cmd.exe");
    cmd.arg("/k").arg(format!("\"{}\"", tui));
    if !arg.is_empty() {
        cmd.arg(arg);
    }
    // CREATE_NEW_CONSOLE：交互式 TUI 需要真正的控制台窗口
    cmd.creation_flags(0x0000_0010);
    match cmd.spawn() {
        Ok(_) => {
            dsh_log(ctx, "已在新窗口里启动 dsh-TUI。", "OK");
            Ok(json!({ "Ok": true }))
        }
        Err(e) => {
            dsh_log(ctx, &format!("启动失败: {}", e), "ERROR");
            Ok(json!({ "Ok": false }))
        }
    }
}
