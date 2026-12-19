//! 终端入口提示（对照 lib\GuiReady.Console.ps1）：
//! - cmd: HKCU/HKLM AutoRun → setup\console\scm-welcome.cmd
//! - PowerShell: 当前用户 profile（oh-my-posh 托管块）+ AllUsersAllHosts profile（入口提示托管块）
//! 全部幂等；失败只警告不阻断。

use std::fs;
use std::path::{Path, PathBuf};

use regex::Regex;
use winreg::enums::*;
use winreg::RegKey;

use crate::out;
use crate::win;

pub const CONSOLE_TAG: &str = "ServerCoreManager console theme";

pub fn configure(dest: &Path, dry_run: bool) -> bool {
    if dry_run {
        preview(dest);
        return true;
    }
    let mut ok = true;
    if !set_console_welcome(dest) {
        ok = false;
    }
    if !set_all_users_welcome(dest) {
        ok = false;
    }
    if !write_console_profile_hook(dest) {
        ok = false;
    }
    ok
}

// ---------------------------------------------------------------- cmd AutoRun

fn welcome_cmd_text() -> String {
    let esc = '\u{1b}';
    format!(
        "@echo off\r\n\
rem ServerCoreManager: welcome note for interactive cmd (managed by ServerCoreManager)\r\n\
rem --force: called by the \"cls\" doskey macro - always print, skip the guards below\r\n\
if \"%~1\"==\"--force\" goto :show\r\n\
rem guard: AutoRun runs for every new cmd instance - this flag makes sure it runs only once\r\n\
if defined SCM_WELCOME_DONE exit /b 0\r\n\
set SCM_WELCOME_DONE=1\r\n\
rem stay silent for non-interactive calls (cmd /c ...) - no pipes, no external commands\r\n\
set \"SCM_CL=%CMDCMDLINE:\"=%\"\r\n\
if not \"%SCM_CL:/c=%\"==\"%SCM_CL%\" exit /b 0\r\n\
rem make \"cls\" print the note again: doskey macros are per-process, so register on every start\r\n\
rem (must stay freestanding - no pipe, no external command, or AutoRun recursion comes back)\r\n\
doskey cls=cls `$T \"%~f0\" --force >nul 2>&1\r\n\
:show\r\n\
echo.\r\n\
rem 两个入口各自独立判断，有几个提示几个 —— 与 PowerShell 侧的 profile 用的是同一套规则。\r\n\
rem 一律用 if exist 这个 cmd 内建判断 —— 不能用 where/find 之类的**外部命令或管道**，\r\n\
rem 否则 AutoRun 会拉起子进程（历史上踩过 cmd 递归把机器拖死）。\r\n\
if exist \"%SystemRoot%\\System32\\sconfig.cmd\"  echo   {esc}[93m输入 \"Sconfig\" 返回服务器菜单{esc}[0m\r\n\
rem \"scm\" 默认装在 System32（由「一行命令安装」写入）。\r\n\
if exist \"%SystemRoot%\\System32\\scm.cmd\"      echo   {esc}[93m输入 \"scm\" 打开 GUI 工具{esc}[0m\r\n\
echo.\r\n",
        esc = esc
    )
}

fn set_console_welcome(dest: &Path) -> bool {
    let setup_dir = dest.join("setup").join("console");
    let welcome = setup_dir.join("scm-welcome.cmd");
    let cp_path = "Software\\Microsoft\\Command Processor";
    let mut ok = true;

    if let Err(e) = fs::create_dir_all(&setup_dir) {
        out::warn(&format!("写 cmd 启动提示失败: {}", e));
        return false;
    }

    let old = win::reg_str(HKEY_CURRENT_USER, cp_path, "AutoRun").unwrap_or_default();
    if !old.is_empty() && !old.to_lowercase().contains("scm-welcome.cmd") {
        let bk_dir = dest.join("backup").join(format!("cmdAutoRun-{}", win::stamp_compact()));
        if fs::create_dir_all(&bk_dir).is_ok() {
            let _ = win::write_text_utf8_bom(&bk_dir.join("AutoRun.txt"), &old);
        }
    }

    if !welcome.exists() {
        let bat = welcome_cmd_text();
        if let Err(e) = win::write_bytes(&welcome, &win::encode_ansi(&bat)) {
            out::warn(&format!("生成 cmd 提示脚本失败: {}", e));
            ok = false;
        }
    }

    let chk = fs::read(&welcome).unwrap_or_default();
    let has_crlf = chk.windows(2).any(|w| w[0] == 13 && w[1] == 10);
    if !has_crlf {
        let _ = fs::remove_file(&welcome);
        out::err("生成的 cmd 提示脚本缺少 CRLF（cmd 会解析错乱），已取消设置 AutoRun。");
        return false;
    }

    let want = format!("\"{}\"", welcome.to_string_lossy());
    if let Err(e) = win::reg_set_str(HKEY_CURRENT_USER, cp_path, "AutoRun", &want) {
        ok = false;
        out::warn(&format!("写 cmd 启动提示失败: {}", e));
    }

    // 机器级兜底：只在 HKLM 原本没有 AutoRun（或已指向本工具）时写
    let old_m = win::reg_str(HKEY_LOCAL_MACHINE, cp_path, "AutoRun").unwrap_or_default();
    if old_m.trim().is_empty() {
        if let Err(e) = win::reg_set_str(HKEY_LOCAL_MACHINE, cp_path, "AutoRun", &want) {
            out::warn(&format!("机器级 cmd 提示写入失败（不影响当前用户）: {}", e));
        }
    } else if old_m.to_lowercase().contains("scm-welcome.cmd") {
        if old_m != want {
            if let Err(e) = win::reg_set_str(HKEY_LOCAL_MACHINE, cp_path, "AutoRun", &want) {
                out::warn(&format!("修正机器级 cmd 提示失败: {}", e));
            }
        }
    } else {
        out::warn(&format!("HKLM AutoRun 已被其他程序占用，未覆盖: {}", old_m));
    }

    // 其它已加载用户 hive：只纠正指向旧目录的本工具路径
    for hive in RegKey::predef(HKEY_USERS).enum_keys().flatten() {
        let p2 = format!("{}\\{}", hive, cp_path);
        if let Some(cur2) = win::reg_str(HKEY_USERS, &p2, "AutoRun") {
            if cur2.to_lowercase().contains("scm-welcome.cmd") && cur2 != want {
                if let Err(e) = win::reg_set_str(HKEY_USERS, &p2, "AutoRun", &want) {
                    out::warn(&format!("修正其它用户的 cmd 提示路径失败（{}）: {}", hive, e));
                }
            }
        }
    }

    ok
}

// ---------------------------------------------------------------- PowerShell profile

fn user_profile_paths() -> Vec<PathBuf> {
    let docs = win::user_documents();
    vec![
        docs.join("WindowsPowerShell").join("profile.ps1"),
        docs.join("PowerShell").join("profile.ps1"),
    ]
}

fn ps7_dir() -> Option<PathBuf> {
    let mut cands: Vec<PathBuf> = Vec::new();
    cands.push(Path::new(&win::program_files()).join("PowerShell\\7\\pwsh.exe"));
    if let Some(pf86) = win::env_non_empty("ProgramFiles(x86)") {
        cands.push(Path::new(&pf86).join("PowerShell\\7\\pwsh.exe"));
    }
    if let Ok(path) = std::env::var("PATH") {
        for d in path.split(';') {
            let d = d.trim();
            if d.is_empty() {
                continue;
            }
            let p = Path::new(d).join("pwsh.exe");
            if p.is_file() {
                cands.push(p);
                break;
            }
        }
    }
    for c in cands {
        if c.is_file() {
            return c.parent().map(|p| p.to_path_buf());
        }
    }
    None
}

fn all_users_profile_paths() -> Vec<PathBuf> {
    let mut out_paths = Vec::new();
    let ps51 = Path::new(&win::windir())
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("profile.ps1");
    out_paths.push(ps51);
    if let Some(dir) = ps7_dir() {
        let p = dir.join("profile.ps1");
        if !out_paths.iter().any(|x| x == &p) {
            out_paths.push(p);
        }
    }
    out_paths
}

fn console_profile_block(dest: &Path) -> String {
    let bin = dest.join("bin");
    let omp_cache = bin
        .join("omp-init.ps1")
        .to_string_lossy()
        .replace('\'', "''");
    let posh = bin
        .join("oh-my-posh.exe")
        .to_string_lossy()
        .replace('\'', "''");
    let theme = bin
        .join("theme.omp.json")
        .to_string_lossy()
        .replace('\'', "''");
    let block = r#"
# --- __TAG__ (managed block) ---
# 入口提示统一由 AllUsersAllHosts profile 显示（见 Set-GuiReadyConsoleAllUsersWelcome）。
# 这里只放 oh-my-posh 初始化 —— 两个 profile 各显示一遍会造成提示重复（实测被用户抓到）。
# 优先用安装时缓存好的 omp-init.ps1：省掉每次启动都调一次 oh-my-posh.exe（实测 0.3~0.6s）。
if (Test-Path '__OMPINIT__') {
    try { . '__OMPINIT__' } catch {
        Write-Host ('[scm] oh-my-posh 初始化失败，已回退默认提示符: ' + $_.Exception.Message) -ForegroundColor Yellow
    }
} elseif (Test-Path '__POSH__') {
    try {
        $ompInit = & '__POSH__' init pwsh --config '__THEME__' 2>$null
        if ($ompInit) { $ompInit | Invoke-Expression }
    } catch {
        Write-Host ('[scm] oh-my-posh 初始化失败，已回退默认提示符: ' + $_.Exception.Message) -ForegroundColor Yellow
    }
}
# --- end managed block ---

"#;
    block
        .replace("__TAG__", CONSOLE_TAG)
        .replace("__OMPINIT__", &omp_cache)
        .replace("__POSH__", &posh)
        .replace("__THEME__", &theme)
}

fn all_users_welcome_block() -> String {
    let tag = format!("{} (all users welcome)", CONSOLE_TAG);
    let block = r#"

# --- __TAG__ (managed block) ---
# 入口提示：所有用户生效；只在真终端里显示，输出被重定向时保持安静。
function global:Show-ScmWelcomeAllUsers {
    if ([Console]::IsOutputRedirected) { return }
    if (Test-Path "$env:SystemRoot\System32\sconfig.cmd")  { Write-Host '  输入 "Sconfig" 返回服务器菜单' -ForegroundColor Yellow }
    if (Test-Path "$env:SystemRoot\System32\scm.cmd")      { Write-Host '  输入 "scm" 打开 GUI 工具' -ForegroundColor Yellow }
}

# Sconfig 是一个全屏 PowerShell 菜单（sconfig.cmd 执行 powershell -Command Invoke-Sconfig）。
# 在那个会话里【不能在 profile 加载时打印】：菜单自己会重画屏幕，
# 结果就是「进 sconfig → 退出」后提示出现两遍（实测被用户抓到）。
# 这里只在退出菜单后由包装函数打印一次。其它 PowerShell 会话照常启动就打印。
$__scmInSconfig = (([Environment]::GetCommandLineArgs() -join ' ') -match 'Invoke-Sconfig')
if (-not $__scmInSconfig -and -not [Console]::IsOutputRedirected) { Show-ScmWelcomeAllUsers }

# 清屏后把提示重新打到最上面（cls / clear 都是 Clear-Host 的别名）。
# sconfig 会话里菜单会频繁清屏，那里不重打，否则提示会跟着菜单反复刷。
function global:Clear-Host {
    try { [Console]::Clear() } catch { }
    if (-not $__scmInSconfig -and -not [Console]::IsOutputRedirected) { try { Show-ScmWelcomeAllUsers } catch { } }
}

# 给 Invoke-Sconfig 包一层：菜单退出（例如选 15）后重新打印一次提示。
# 这里【不预先 Import-Module】—— 那个模块在导入时会打一行 WARNING（"若要再次启动服务器配置工具…"），
# 用户会误以为是我们报的。改用模块限定名调用，让 PowerShell 自己按需加载。
if ($__scmInSconfig) {
    function global:Invoke-Sconfig {
        try {
            & 'Microsoft.ServerCore.SConfig\Invoke-Sconfig' @args
        } catch {
            try {
                Import-Module Microsoft.ServerCore.SConfig -ErrorAction SilentlyContinue
                & (Get-Command Invoke-Sconfig -CommandType Function -ErrorAction SilentlyContinue) @args
            } catch { }
        } finally {
            try { Show-ScmWelcomeAllUsers } catch { }
        }
    }
}

# 从普通 PowerShell 里敲 sconfig（cfg 是外部 .cmd）时，退出菜单后也补一次提示。
# 函数优先级高于外部命令，所以这会接管 "sconfig" 这个名字。
function global:sconfig {
    & "$env:SystemRoot\System32\sconfig.cmd" @args
    try { Show-ScmWelcomeAllUsers } catch { }
}
# --- end managed block ---

"#;
    block.replace("__TAG__", &tag)
}

fn exec_policy_blocked() -> bool {
    let sources: [(winreg::HKEY, &str); 4] = [
        (
            HKEY_LOCAL_MACHINE,
            "SOFTWARE\\Policies\\Microsoft\\Windows\\PowerShell\\ExecutionPolicy",
        ),
        (
            HKEY_CURRENT_USER,
            "SOFTWARE\\Policies\\Microsoft\\Windows\\PowerShell\\ExecutionPolicy",
        ),
        (
            HKEY_CURRENT_USER,
            "Software\\Microsoft\\PowerShell\\1\\ShellIds\\Microsoft.PowerShell",
        ),
        (
            HKEY_LOCAL_MACHINE,
            "Software\\Microsoft\\PowerShell\\1\\ShellIds\\Microsoft.PowerShell",
        ),
    ];
    for (root, path) in sources {
        if let Some(v) = win::reg_str(root, path, "ExecutionPolicy") {
            let t = v.trim();
            if t.eq_ignore_ascii_case("Restricted") || t.eq_ignore_ascii_case("AllSigned") {
                return true;
            }
            if !t.is_empty() && !t.eq_ignore_ascii_case("Undefined") {
                return false;
            }
        }
    }
    true
}

fn enable_profile_loading(dest: &Path) -> bool {
    if !exec_policy_blocked() {
        return true;
    }
    let cur = "Software\\Microsoft\\PowerShell\\1\\ShellIds\\Microsoft.PowerShell";
    out::warn("当前执行策略会拒绝加载 PowerShell profile（生效值 Restricted / AllSigned），美化提示符不会生效。");
    let old = win::reg_str(HKEY_CURRENT_USER, cur, "ExecutionPolicy")
        .unwrap_or_else(|| "Undefined".to_string());
    let rec = dest.join("backup").join("console-executionpolicy.txt");
    if !rec.exists() {
        let _ = win::write_text_utf8(&rec, &old);
    }
    match win::reg_set_str(HKEY_CURRENT_USER, cur, "ExecutionPolicy", "RemoteSigned") {
        Ok(()) => {
            out::line(
                out::Tone::Gray,
                &format!(
                    "  已把「当前用户」执行策略设为 RemoteSigned（原值: {}；只影响当前用户、不需要管理员）。",
                    old
                ),
            );
            true
        }
        Err(e) => {
            if !exec_policy_blocked() {
                out::line(
                    out::Tone::Gray,
                    &format!(
                        "  已把「当前用户」执行策略设为 RemoteSigned（原值: {}；只影响当前用户、不需要管理员）。",
                        old
                    ),
                );
                true
            } else {
                out::warn(&format!(
                    "设置执行策略失败，请手动执行：Set-ExecutionPolicy -Scope CurrentUser RemoteSigned（原因: {}）",
                    e
                ));
                false
            }
        }
    }
}

fn profile_filter_lines(cur: &str, tag: &str, filter_orphans: bool) -> Vec<String> {
    let orphan_re = Regex::new(r"^\s*\.Exception\.Message\).*ForegroundColor\s+Yellow\s*$").ok();
    let mut keep = Vec::new();
    let mut in_block = false;
    for ln in cur.split('\n') {
        let line = ln.trim_end_matches('\r');
        if line.contains(tag) {
            in_block = true;
            continue;
        }
        if in_block {
            if line.contains("# --- end managed block ---") {
                in_block = false;
            }
            continue;
        }
        if filter_orphans
            && (line.contains("[Console]::IsOutputRedirected")
                || line.contains("[scm] oh-my-posh 初始化失败")
                || line.contains("init pwsh --config")
                || line.contains("# --- end managed block ---")
                || orphan_re.as_ref().map(|r| r.is_match(line)).unwrap_or(false))
        {
            continue;
        }
        keep.push(line.to_string());
    }
    keep
}

fn write_managed_block(
    p: &Path,
    tag: &str,
    block: &str,
    filter_orphans: bool,
    label: &str,
) -> Result<(), String> {
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("{}: {}", p.display(), e))?;
    }
    let cur = if p.exists() {
        win::read_text_lossy(p)
    } else {
        String::new()
    };
    let keep = profile_filter_lines(&cur, tag, filter_orphans);
    let joined = keep
        .join("\r\n")
        .trim_end_matches(&['\r', '\n'][..])
        .to_string();
    let trimmed_block = block.trim_end_matches(&['\r', '\n'][..]);
    let new = format!("{}\r\n{}\r\n", joined, trimmed_block);
    if new != cur {
        win::write_text_utf8_bom(p, &new).map_err(|e| format!("{}: {}", p.display(), e))?;
    }
    let _ = label;
    Ok(())
}

fn write_console_profile_hook(dest: &Path) -> bool {
    let _ = enable_profile_loading(dest);
    let block = console_profile_block(dest);
    let mut ok = true;
    for p in user_profile_paths() {
        if let Err(e) = write_managed_block(&p, CONSOLE_TAG, &block, true, "profile") {
            ok = false;
            out::warn(&format!("写入 PowerShell profile 失败: {}", e));
        }
    }
    ok
}

fn set_all_users_welcome(dest: &Path) -> bool {
    let _ = dest;
    let tag = format!("{} (all users welcome)", CONSOLE_TAG);
    let block = all_users_welcome_block();
    let mut ok = true;
    for p in all_users_profile_paths() {
        if let Err(e) = write_managed_block(&p, &tag, &block, false, "all-users profile") {
            ok = false;
            out::warn(&format!("写入所有用户 PowerShell profile 失败: {}", e));
        }
    }
    ok
}

// ---------------------------------------------------------------- 预览

pub fn preview(dest: &Path) {
    let setup_dir = dest.join("setup").join("console");
    let welcome = setup_dir.join("scm-welcome.cmd");
    out::info(&format!("[预览] cmd 入口提示脚本 : {}", welcome.display()));
    if welcome.exists() {
        out::info("        （已随包存在，将保留）");
    } else {
        out::info("        （不存在，将按系统 ANSI 编码生成）");
    }
    let want = format!("\"{}\"", welcome.to_string_lossy());
    let cp_path = "Software\\Microsoft\\Command Processor";
    let old = win::reg_str(HKEY_CURRENT_USER, cp_path, "AutoRun").unwrap_or_default();
    out::info(&format!(
        "[预览] HKCU AutoRun : {}（当前: {}）",
        want,
        if old.is_empty() { "<空>" } else { old.as_str() }
    ));
    let old_m = win::reg_str(HKEY_LOCAL_MACHINE, cp_path, "AutoRun").unwrap_or_default();
    out::info(&format!(
        "[预览] HKLM AutoRun : 仅当为空或已指向 scm-welcome.cmd 时设为 {}（当前: {}）",
        want,
        if old_m.is_empty() { "<空>" } else { old_m.as_str() }
    ));
    for p in user_profile_paths() {
        out::info(&format!("[预览] 用户 PowerShell profile : {}", p.display()));
    }
    for p in all_users_profile_paths() {
        out::info(&format!("[预览] 所有用户 profile : {}", p.display()));
    }
    if exec_policy_blocked() {
        out::info("[预览] 当前执行策略会阻止 profile，将把 HKCU 执行策略设为 RemoteSigned");
    }
}
