//! 命令行参数解析（对照 install.ps1 的参数与环境变量）。

#[derive(Debug, Clone, Default)]
pub struct CliOptions {
    pub dest: Option<String>,
    pub version: Option<String>,
    pub command: Option<String>,
    pub tier: Option<String>,
    pub no_prompt: bool,
    pub no_command: bool,
    pub expect_sha256: Option<String>,
    pub local_zip: Option<String>,
    pub dry_run: bool,
    pub no_console_prompt: bool,
    pub command_dir: Option<String>,
    pub skip_admin_check: bool,
    pub help: bool,
}

pub enum ParseResult {
    Run(CliOptions),
    Help,
    Error(String),
}

fn take_value(args: &[String], i: &mut usize, name: &str, inline: Option<&str>) -> Result<String, String> {
    if let Some(v) = inline {
        return Ok(v.to_string());
    }
    if *i + 1 >= args.len() {
        return Err(format!("参数 {} 缺少值", name));
    }
    let next = &args[*i + 1];
    if next.starts_with("--") {
        return Err(format!("参数 {} 缺少值", name));
    }
    *i += 1;
    Ok(next.clone())
}

pub fn parse(args: &[String]) -> ParseResult {
    let mut o = CliOptions::default();
    let mut i = 0usize;
    while i < args.len() {
        let raw = &args[i];
        let (name, inline) = match raw.find('=') {
            Some(pos) if raw.starts_with("--") => (&raw[..pos], Some(&raw[pos + 1..])),
            _ => (raw.as_str(), None),
        };
        match name {
            "--help" | "-h" | "/?" => return ParseResult::Help,
            "--dest" => match take_value(args, &mut i, name, inline) {
                Ok(v) => o.dest = Some(v),
                Err(e) => return ParseResult::Error(e),
            },
            "--version" => match take_value(args, &mut i, name, inline) {
                Ok(v) => o.version = Some(v),
                Err(e) => return ParseResult::Error(e),
            },
            "--command" => match take_value(args, &mut i, name, inline) {
                Ok(v) => o.command = Some(v),
                Err(e) => return ParseResult::Error(e),
            },
            "--tier" => match take_value(args, &mut i, name, inline) {
                Ok(v) => o.tier = Some(v),
                Err(e) => return ParseResult::Error(e),
            },
            "--expect-sha256" => match take_value(args, &mut i, name, inline) {
                Ok(v) => o.expect_sha256 = Some(v),
                Err(e) => return ParseResult::Error(e),
            },
            "--local-zip" | "--from-file" => match take_value(args, &mut i, name, inline) {
                Ok(v) => o.local_zip = Some(v),
                Err(e) => return ParseResult::Error(e),
            },
            "--command-dir" => match take_value(args, &mut i, name, inline) {
                Ok(v) => o.command_dir = Some(v),
                Err(e) => return ParseResult::Error(e),
            },
            "--no-prompt" => o.no_prompt = true,
            "--no-command" => o.no_command = true,
            "--no-console-prompt" => o.no_console_prompt = true,
            "--dry-run" => o.dry_run = true,
            "--skip-admin-check" | "--test-skip-admin" => o.skip_admin_check = true,
            other => {
                return ParseResult::Error(format!("未知参数: {}（用 --help 查看用法）", other));
            }
        }
        i += 1;
    }
    ParseResult::Run(o)
}

pub fn print_help() {
    println!("scm-install {}", env!("CARGO_PKG_VERSION"));
    println!("Server Core Manager 命令行安装器（Rust 版，行为对照 install.ps1）");
    println!();
    println!("用法:");
    println!("  scm-install.exe [选项]");
    println!();
    println!("选项:");
    println!("  --dest <目录>            指定安装目录（默认 %ProgramFiles%\\ServerCoreManager）");
    println!("  --version <版本>         指定发布版本，如 v3.0（默认 v3.0）");
    println!("  --command <名称>         一行命令名称（默认 scm）");
    println!("  --tier <档位>            modern / legacy / old / auto（跳过交互选择）");
    println!("  --no-prompt              非交互模式（不询问版本档位）");
    println!("  --no-command             不安装一行命令");
    println!("  --expect-sha256 <哈希>   指定发布包期望 SHA256（优先于 .sha256 侧车文件）");
    println!("  --dry-run                仅预览安装计划，不下载、不写文件、不改注册表/profile");
    println!("  --no-console-prompt      跳过终端入口提示（cmd AutoRun / PowerShell profile）");
    println!("  --help                   显示本帮助");
    println!();
    println!("离线 / 测试选项:");
    println!("  --local-zip <zip>        使用本地 zip 安装（别名 --from-file），不联网下载");
    println!("  --command-dir <目录>     一行命令写入目录（默认 %SystemRoot%\\System32）");
    println!("  --skip-admin-check       仅用于测试：绕过管理员检查（系统权限仍由 Windows 控制）");
    println!();
    println!("环境变量（与 install.ps1 对应，命令行参数优先）:");
    println!("  SCM_DEST                 安装目录");
    println!("  SCM_VERSION              发布版本（默认 v3.0）");
    println!("  SCM_TIER                 版本档位 auto / modern / legacy / old");
    println!("  SCM_NO_PROMPT=1          非交互模式");
    println!("  SCM_NO_COMMAND=1         不安装一行命令");
    println!("  SCM_EXPECT_SHA256        期望 SHA256 哈希");
    println!("  SCM_MIRROR_GITHUB        把 https://github.com 前缀替换为你的镜像/内网源");
    println!("  SCM_MIRROR_GITEE         替换 Gitee 仓库基址（默认 https://gitee.com/orangearc655743/server-core-manager）");
    println!("  SCM_MIRROR_TUNA          清华镜像基址（记录并透传给后续工具）");
    println!("  SCM_NO_CONSOLE_PROMPT=1  跳过终端入口提示");
}
