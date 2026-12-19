//! Server Core Manager 安装器（Rust 版，行为对照 install.ps1）。
//! 兼容 Windows Server 2008 R2+（静态 CRT），不依赖 PowerShell 执行安装逻辑。

mod archive;
mod cli;
mod command;
mod console;
mod download;
mod out;
mod settings;
mod win;

use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    std::process::exit(run());
}

fn print_header() {
    out::blank();
    out::white("  ============================================================");
    out::white("    Server Core Manager  ·  命令行安装");
    out::gray("    Server-Core-Mananger/Server-core-manager");
    out::white("  ============================================================");
    out::blank();
}

fn validate_version(v: &str) -> Result<(), String> {
    if v.is_empty() {
        return Err("发布版本不能为空".to_string());
    }
    if v.chars()
        .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '/' | '\\' | '?' | '#' | '%'))
    {
        return Err(format!(
            "发布版本格式不正确: \"{}\"（不能包含空白、斜杠或 ? # %）",
            v
        ));
    }
    Ok(())
}

/// 返回 true 表示通过（校验一致或明确警告后放行）；false 表示哈希不一致必须中止
fn verify_hash(expected: &str, actual: &str) -> bool {
    if !expected.is_empty() {
        if actual != expected {
            out::err(&format!("发布包哈希不匹配！期望 {}，实际 {}", expected, actual));
            out::err("这通常意味着文件被篡改或下载损坏 —— 已中止安装（不会解压执行）。");
            out::err("请换网络重下，或从发布页核对 SHA256 后再试。");
            return false;
        }
        out::ok(&format!("哈希校验通过: {}", actual));
    } else {
        out::warn("本次没有可用的期望哈希（既没设 SCM_EXPECT_SHA256，也没取到 <包>.sha256），未校验发布包来源。");
        out::warn("要强校验：从发布页抄下 SHA256，然后  $env:SCM_EXPECT_SHA256 = '<哈希>'  再执行安装。");
        if !actual.is_empty() {
            out::gray(&format!("  本次下载的 SHA256: {}", actual));
        }
    }
    true
}

fn sanitize_display(s: &str, empty: &str) -> String {
    if s.is_empty() {
        empty.to_string()
    } else {
        s.to_string()
    }
}

struct Resolved {
    dest: String,
    version: String,
    tier: Option<String>,
    command_name: String,
    command_dir: PathBuf,
    no_prompt: bool,
    no_command: bool,
    no_console_prompt: bool,
    expect_sha256: Option<String>,
    local_zip: Option<PathBuf>,
}

fn dry_run_plan(
    r: &Resolved,
    lines: &[download::DownloadLine],
    gitee_base: &str,
    mirrors: &download::MirrorInfo,
    existing: Option<&settings::ExistingSettings>,
    os: &settings::OsInfo,
) -> i32 {
    out::step("预览模式（--dry-run）：不下载、不解压、不写文件、不改注册表或 PowerShell profile。");
    out::blank();
    if let Some(lz) = &r.local_zip {
        out::step(&format!("本地压缩包 : {}", lz.display()));
    } else {
        for line in lines {
            out::step(&format!("下载线路 : {}  {}", line.name, line.url));
        }
    }
    if mirrors.github.is_none() && mirrors.gitee.is_none() && mirrors.tuna.is_none() {
        out::step(&format!("Gitee 基址 : {}", gitee_base));
    }
    let tier = settings::choose_tier(r.tier.as_deref(), existing, os, true);
    out::step(&format!(
        "版本档位 : {}（{}）",
        settings::tier_text(&tier),
        tier
    ));
    let settings_path = Path::new(&r.dest).join("state").join("ui-settings.json");
    out::info(&format!("将写入设置文件 : {}", settings_path.display()));
    let legacy = existing
        .and_then(|e| e.legacy_tools_mode.clone())
        .unwrap_or_else(|| "auto".to_string());
    out::info(&format!(
        "  VersionTier={}, LegacyToolsMode={}{}",
        tier,
        legacy,
        if existing.is_some() {
            "（升级将保留原有 Update* 与 LegacyToolsMode 设置）"
        } else {
            ""
        }
    ));
    out::blank();

    if !r.no_command {
        out::step(&format!("将安装一行命令 {}", r.command_name));
        if let Err(e) = command::preview(Path::new(&r.dest), &r.command_name, &r.command_dir) {
            out::warn(&format!("一行命令预览失败（不影响主程序）: {}", e));
        }
        out::blank();
    }

    if !r.no_console_prompt {
        out::step("终端入口提示（预览）");
        console::preview(Path::new(&r.dest));
        out::blank();
    } else {
        out::step("已跳过终端入口提示（--no-console-prompt）");
        out::blank();
    }

    out::step("预览完成，未做任何更改。");
    0
}

// ---------------------------------------------------------------- 一行命令安装菜单（原 Install-GuiReadyCommand.ps1 -Interactive）

fn elevate_self() -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SHELLEXECUTEINFOW};
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(_) => return false,
    };
    let exe_w: Vec<u16> = exe.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut params: Vec<u16> = "--command-menu --elevated".encode_utf16().chain(std::iter::once(0)).collect();
    let verb: Vec<u16> = "runas".encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = 0x00000000; // SEE_MASK_NOCLOSEPROCESS 不设，等 Shell 接管即可
        info.lpVerb = verb.as_ptr();
        info.lpFile = exe_w.as_ptr();
        info.lpParameters = params.as_mut_ptr();
        info.nShow = SW_SHOWNORMAL;
        ShellExecuteExW(&mut info) != 0
    }
}

fn command_menu(_args: &[String]) -> i32 {
    print_header();
    if !scm_sys::is_admin() && std::env::var("SCM_NO_ELEVATE").ok().as_deref() != Some("1") {
        out::step("一行命令安装需要管理员权限，正在请求提权 ...");
        if elevate_self() {
            return 0;
        }
        out::err("提权失败或被取消。请右键「安装一行命令.bat」→ 以管理员身份运行。");
        return 1;
    }
    let default_dest = Path::new(&win::program_files()).join("ServerCoreManager");
    let cmd_dir = Path::new(&win::windir()).join("System32");
    let mut name = "scm".to_string();
    println!();
    out::step("  ================================================================");
    out::step("   一行命令启动：装完之后在任意目录输入一个词就能打开本工具");
    out::step("   （原理与 sconfig 相同：把一个 .cmd 放进 PATH 目录里）");
    out::step("  ================================================================");
    println!();
    out::gray(&format!("   默认命令名: {}     默认安装位置: {}", name, cmd_dir.display()));
    println!();
    loop {
        println!("   [1] 安装");
        println!("   [2] 卸载");
        println!("   [3] 查看状态");
        println!("   [4] 换一个命令名再安装");
        println!("   [0] 退出");
        println!();
        print!("  请选择: ");
        use std::io::Write;
        let _ = std::io::stdout().flush();
        let mut line = String::new();
        if std::io::stdin().read_line(&mut line).unwrap_or(0) == 0 {
            return 0;
        }
        match line.trim() {
            "1" => {
                if let Err(e) = command::install(&default_dest, &name, &cmd_dir) {
                    out::err(&e);
                }
            }
            "2" => {
                let target = cmd_dir.join(format!("{}.cmd", name));
                if target.is_file() {
                    let content = fs::read_to_string(&target).unwrap_or_default();
                    if content.contains("ServerCoreManager") || content.contains("Server Core GUI Readiness Tool") {
                        match fs::remove_file(&target) {
                            Ok(()) => out::ok(&format!("已卸载一行命令: {}", target.display())),
                            Err(e) => out::err(&format!("卸载失败: {}", e)),
                        }
                    } else {
                        out::warn(&format!("{} 不是本工具创建的命令，未删除。", target.display()));
                    }
                } else {
                    out::info(&format!("一行命令不存在: {}", target.display()));
                }
            }
            "3" => {
                let target = cmd_dir.join(format!("{}.cmd", name));
                if target.is_file() {
                    out::ok(&format!("已安装: {}", target.display()));
                    for l in fs::read_to_string(&target).unwrap_or_default().lines() {
                        if l.starts_with("set \"GRROOT=") || l.starts_with("set \"GENTRY=") {
                            out::gray(&format!("  {}", l));
                        }
                    }
                } else {
                    out::info(&format!("未安装: {}", target.display()));
                }
            }
            "4" => {
                print!("  新的命令名 [回车用 {}]: ", name);
                let _ = std::io::stdout().flush();
                let mut n = String::new();
                if std::io::stdin().read_line(&mut n).unwrap_or(0) > 0 {
                    let t = n.trim();
                    if !t.is_empty() {
                        name = t.to_string();
                    }
                }
                if let Err(e) = command::install(&default_dest, &name, &cmd_dir) {
                    out::err(&e);
                }
            }
            _ => {
                out::info("已退出。");
                return 0;
            }
        }
        println!();
    }
}

fn run() -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--command-menu" || a == "-Interactive" || a == "--interactive") {
        return command_menu(&args);
    }
    let opts = match cli::parse(&args) {
        cli::ParseResult::Help => {
            cli::print_help();
            return 0;
        }
        cli::ParseResult::Error(e) => {
            out::err(&e);
            return 2;
        }
        cli::ParseResult::Run(o) => o,
    };

    print_header();

    let admin = scm_sys::is_admin();
    if !admin && !opts.skip_admin_check {
        out::err("需要管理员权限。请用【以管理员身份运行】打开 PowerShell 后重试。");
        out::warn("提示：服务管理器（sconfig）里选 15 可以打开管理员 PowerShell。");
        if !opts.dry_run {
            return 1;
        }
        out::warn("（预览模式：当前不是管理员，仅打印计划，不做任何更改）");
    } else if !admin && opts.skip_admin_check {
        out::warn("已按 --skip-admin-check 绕过管理员检查（仅用于测试/离线到普通目录）。");
    }

    // ---------------------------------------------------------------- 2008 R2 前置
    let os = settings::os_info();
    if os.build > 0 && os.build <= 7601 {
        let (ps_major, ps_ver) = settings::powershell_version();
        let net_release = settings::net_framework_release();
        if ps_major < 5 || net_release < 379893 {
            out::warn("检测到 Windows Server 2008 R2：还需要 PowerShell 5.1（WMF 5.1）与 .NET Framework 4.5.2 以上。");
            if ps_major < 5 {
                out::warn(&format!(
                    "  当前 PowerShell：{}",
                    sanitize_display(&ps_ver, "未检测到")
                ));
            }
            if net_release < 379893 {
                out::warn(&format!("  当前 .NET Framework Release：{}", net_release));
            }
            out::step("请先以管理员身份运行安装包里的 Setup-LegacyPrereq.cmd（安装 .NET 4.x / WMF 5.1 前置），装完重启，再执行本安装器。");
            if !opts.dry_run {
                return 1;
            }
            out::warn("（预览模式：前置检查未通过，仅打印计划）");
        }
    }

    // ---------------------------------------------------------------- 解析参数 / 环境变量
    let dest = opts
        .dest
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| win::env_non_empty("SCM_DEST"))
        .unwrap_or_else(|| {
            Path::new(&win::program_files())
                .join("ServerCoreManager")
                .to_string_lossy()
                .into_owned()
        })
        .replace('/', "\\");
    let version = opts
        .version
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| win::env_non_empty("SCM_VERSION"))
        .unwrap_or_else(|| download::DEFAULT_VERSION.to_string());
    if let Err(e) = validate_version(&version) {
        out::err(&e);
        return 2;
    }

    let no_prompt = opts.no_prompt || win::env_truthy("SCM_NO_PROMPT");
    let no_command = opts.no_command
        || win::env_non_empty("SCM_NO_COMMAND")
            .map(|v| v == "1")
            .unwrap_or(false);
    let no_console_prompt = opts.no_console_prompt || win::env_truthy("SCM_NO_CONSOLE_PROMPT");
    let command_name = opts
        .command
        .clone()
        .unwrap_or_else(|| "scm".to_string());
    let command_dir = opts
        .command_dir
        .clone()
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(&win::windir()).join("System32"));

    let resolved = Resolved {
        dest,
        version,
        tier: opts.tier.clone(),
        command_name,
        command_dir,
        no_prompt,
        no_command,
        no_console_prompt,
        expect_sha256: opts.expect_sha256.clone(),
        local_zip: opts.local_zip.clone().map(PathBuf::from),
    };

    out::step(&format!("安装目录 : {}", resolved.dest));
    out::step(&format!("发布版本 : {}", resolved.version));
    out::blank();

    let (lines, gitee_base, mirrors) = download::release_lines(&resolved.version);
    if let Some(m) = &mirrors.github {
        out::step(&format!("已启用镜像: {}", m));
    }
    if let Some(m) = &mirrors.gitee {
        out::step(&format!("已启用 Gitee 镜像: {}", m));
    }
    if let Some(m) = &mirrors.tuna {
        out::step(&format!("已记录镜像配置: SCM_MIRROR_TUNA={}", m));
    }

    let dest_path = Path::new(&resolved.dest).to_path_buf();
    let existing_settings = settings::read_existing(&dest_path);

    if opts.dry_run {
        return dry_run_plan(
            &resolved,
            &lines,
            &gitee_base,
            &mirrors,
            existing_settings.as_ref(),
            &os,
        );
    }

    // ---------------------------------------------------------------- 下载 / 本地 zip
    let temp = match archive::TempDir::create() {
        Ok(t) => t,
        Err(e) => {
            out::err(&e);
            return 1;
        }
    };

    let zip_path: PathBuf;
    if let Some(lz) = &resolved.local_zip {
        out::step(&format!("使用本地压缩包 {}", lz.display()));
        if !lz.is_file() {
            out::err(&format!("本地压缩包不存在: {}", lz.display()));
            return 1;
        }
        if !download::is_zip_file(lz) {
            out::err("拿到的不是压缩包（文件头不是 zip 魔数）。");
            return 1;
        }
        let mut expected = download::expected_parameter(resolved.expect_sha256.as_deref());
        if expected.is_empty() {
            expected = download::local_sidecar_expected(lz);
        }
        let actual = download::sha256_file(lz).unwrap_or_default();
        if !verify_hash(&expected, &actual) {
            return 1;
        }
        out::blank();
        zip_path = lz.clone();
    } else {
        out::step("下载发布压缩包 ...");
        zip_path = temp.path().join("package.zip");
        let mut ok = false;
        let mut used: &str = "";
        for line in &lines {
            out::step(&format!("试 {}  {}", line.name, line.url));
            if !download::save_remote_file(&line.url, &zip_path) {
                out::warn("  下载失败，换下一条线路。");
                continue;
            }
            if !download::is_zip_file(&zip_path) {
                out::warn("  拿到的不是压缩包（服务端假 200），换下一条线路。");
                continue;
            }
            let mut expected = download::expected_parameter(resolved.expect_sha256.as_deref());
            if expected.is_empty() {
                expected = download::remote_sidecar_expected(&line.url, temp.path());
            }
            let actual = download::sha256_file(&zip_path).unwrap_or_default();
            if !verify_hash(&expected, &actual) {
                return 1;
            }
            ok = true;
            used = line.name;
            break;
        }
        if !ok {
            out::err("所有下载线路都失败。");
            out::warn("备选方案：用「压缩包安装」—— 手工下载 zip 解压后运行 一键运行.bat。");
            out::warn(&format!(
                "  GitHub : https://github.com/{}/{}/releases",
                download::OWNER,
                download::REPO
            ));
            out::warn(&format!("  Gitee  : {}/releases", gitee_base));
            return 1;
        }
        let size = fs::metadata(&zip_path).map(|m| m.len()).unwrap_or(0);
        out::ok(&format!(
            "已下载 {} KB（来源: {}）",
            (size as f64 / 1024.0).round() as u64,
            used
        ));
        out::blank();
    }

    // ---------------------------------------------------------------- 解压
    out::step("解压 ...");
    let stage = temp.path().join("stage");
    if let Err(e) = archive::extract_zip(&zip_path, &stage) {
        out::err(&format!("解压失败: {}", e));
        return 1;
    }
    let src_root = match archive::find_package_root(&stage) {
        Some(r) => r,
        None => {
            out::err("压缩包里没有找到 Start-GuiReadyApp.ps1（也没有找到 ui\\bin\\ScmUi.exe / scm.exe），文件可能不完整。");
            return 1;
        }
    };
    out::ok(&format!("包根目录: {}", src_root.display()));
    out::blank();

    // ---------------------------------------------------------------- 安装（覆盖复制）
    out::step(&format!("安装到 {} ...", resolved.dest));
    if let Err(e) = fs::create_dir_all(&dest_path) {
        out::err(&format!("复制文件失败: {}", e));
        return 1;
    }
    if let Err(e) = archive::copy_tree(&src_root, &dest_path) {
        out::err(&format!("复制文件失败: {}", e));
        out::warn("如果提示文件被占用，请先关闭正在运行的本工具窗口再重试。");
        return 1;
    }

    out::step("解除文件锁定标记 ...");
    let unblocked = archive::unblock_files(&dest_path);
    out::ok(&format!("已解除 {} 个文件", unblocked));

    drop(temp);
    out::blank();

    // ---------------------------------------------------------------- 版本档位
    out::step("选择当前服务器版本 ...");
    let tier_choice = settings::choose_tier(
        resolved.tier.as_deref(),
        existing_settings.as_ref(),
        &os,
        resolved.no_prompt,
    );
    if let Err(e) = settings::write_ui_settings(
        &dest_path,
        &tier_choice,
        existing_settings.as_ref(),
        &os,
    ) {
        out::err(&format!("保存版本档位失败: {}", e));
        return 1;
    }
    out::ok(&format!(
        "已记录版本档位：{}（{}）",
        settings::tier_text(&tier_choice),
        tier_choice
    ));
    out::blank();

    // ---------------------------------------------------------------- 一行命令
    if !resolved.no_command {
        out::step(&format!("安装一行命令 {} ...", resolved.command_name));
        if let Err(e) = command::install(&dest_path, &resolved.command_name, &resolved.command_dir) {
            out::warn(&format!("一行命令安装失败（不影响主程序）: {}", e));
        }
        out::blank();
    }

    // ---------------------------------------------------------------- 终端入口提示
    if !resolved.no_console_prompt {
        out::step("配置终端入口提示 ...");
        let ok = console::configure(&dest_path, false);
        if ok {
            out::ok("已启用：cmd / PowerShell / 美化终端 顶部都会显示入口提示");
        } else {
            out::warn("入口提示配置失败（不影响主程序）: 部分步骤未成功，详见上方警告。");
        }
        out::blank();
    } else {
        out::step("已跳过终端入口提示（--no-console-prompt）");
        out::blank();
    }

    // ---------------------------------------------------------------- 安全说明
    out::gray("    安全说明：本工具不会把安装目录加入 Defender 排除（服务器安全优先）。");
    out::gray("              首次启动稍慢属于 Defender 的正常扫描，之后会明显变快。");
    out::blank();

    // ---------------------------------------------------------------- 收尾
    out::line(out::Tone::Green, "  ============================================================");
    out::line(out::Tone::Green, "    安装完成");
    out::line(out::Tone::Green, "  ============================================================");
    out::blank();
    out::gray(&format!("    安装目录 : {}", resolved.dest));
    out::blank();
    out::white("    接下来：");
    if !resolved.no_command {
        out::white(&format!(
            "      1) 在任意目录输入  {}  回车，打开图形界面",
            resolved.command_name
        ));
        out::gray("         首次会弹一次提权确认（和 sconfig 一样）");
    } else {
        out::white(&format!(
            "      1) 运行  {}",
            dest_path.join("一键运行.bat").display()
        ));
    }
    out::white("      2) 在「环境」页点「一键补全」");
    out::gray("         这会装官方 App Compatibility FOD（需要重启）");
    out::white("      3) 重启后回到「软件」页添加你的程序");
    out::blank();
    out::white("    想美化命令行（Nerd Font + Oh My Posh + Fastfetch）：");
    out::gray("      「更多 → 终端美化 → 一键美化终端」，装好后输入 scm-term 打开");
    out::blank();
    out::gray("    作者 mmm    QQ群 1131093424");
    out::gray("    https://github.com/Server-Core-Mananger/Server-core-manager");
    out::gray(&format!("    {}", gitee_base));
    out::blank();

    0
}
