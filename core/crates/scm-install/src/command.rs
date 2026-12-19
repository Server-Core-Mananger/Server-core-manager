//! 安装一行命令：%SystemRoot%\System32\<name>.cmd
//! 纯 Rust 方案：工具目录有 scm.exe / bin\scm.exe / ui\bin\ScmUi.exe 时直接调用它们；
//! 只有找不到任何 exe 的旧包才回退到 Start-GuiReadyApp.ps1。

use std::fs;
use std::path::{Path, PathBuf};

use crate::out;
use crate::win;

const RESERVED: [&str; 21] = [
    "sconfig", "cmd", "powershell", "pwsh", "exit", "start", "call", "echo", "set", "rem",
    "type", "copy", "del", "dir", "cd", "md", "rd", "path", "title", "pause", "cls",
];

pub fn validate_name(name: &str) -> Result<String, String> {
    let a = name.trim();
    if a.is_empty() {
        return Err("命令名为空".to_string());
    }
    if a.chars().count() > 32 {
        return Err("命令名太长（最多 32 个字符）".to_string());
    }
    if !a
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
    {
        return Err(format!("命令名 \"{}\" 含非法字符（只允许 A-Za-z0-9._+-）", a));
    }
    let lower = a.to_ascii_lowercase();
    if RESERVED.contains(&lower.as_str()) {
        return Err(format!("命令名 \"{}\" 与系统命令冲突，请换一个名字", a));
    }
    Ok(a.to_string())
}

fn relative_entry(dest: &Path) -> Option<&'static str> {
    let candidates = ["scm.exe", "bin\\scm.exe", "ui\\bin\\ScmUi.exe"];
    for rel in candidates {
        if dest.join(rel).is_file() {
            return Some(rel);
        }
    }
    None
}

fn normalized_root(dest: &Path) -> String {
    let s = dest.to_string_lossy().replace('/', "\\");
    if s.len() > 3 {
        s.trim_end_matches('\\').to_string()
    } else {
        s
    }
}

fn build_exe_wrapper(tool_root: &str, name: &str, rel_entry: &str) -> String {
    let root_esc = tool_root.replace('%', "%%");
    let lines = [
        "@echo off".to_string(),
        "rem Server Core GUI Readiness Tool".to_string(),
        "rem ServerCoreManager: one-word command (managed by ServerCoreManager)".to_string(),
        "setlocal EnableExtensions".to_string(),
        format!("title Server Core GUI Readiness Tool ({})", name),
        format!("set \"GRROOT={}\"", root_esc),
        format!("set \"GENTRY=%GRROOT%\\{}\"", rel_entry),
        "if not exist \"%GENTRY%\" (".to_string(),
        "  echo.".to_string(),
        "  echo [ERROR] Tool entry not found: %GENTRY%".to_string(),
        "  echo         The tool folder may have been moved or renamed.".to_string(),
        "  echo         Re-install by running the installer again.".to_string(),
        "  echo.".to_string(),
        "  pause".to_string(),
        "  exit /b 1".to_string(),
        ")".to_string(),
        "rem Same idea as sconfig: needs admin, so re-launch itself elevated".to_string(),
        "fltmc >nul 2>&1".to_string(),
        "if %errorlevel% NEQ 0 (".to_string(),
        "  echo Requesting administrator privileges...".to_string(),
        "  powershell -NoProfile -ExecutionPolicy Bypass -Command \"Start-Process -FilePath $env:ComSpec -ArgumentList '/c',[char]34+''%~f0''+[char]34 -Verb RunAs\"".to_string(),
        "  exit /b".to_string(),
        ")".to_string(),
        "\"%GENTRY%\" %*".to_string(),
        "exit /b %errorlevel%".to_string(),
    ];
    lines.join("\r\n") + "\r\n"
}

fn build_ps_wrapper(tool_root: &str, name: &str) -> String {
    let root_esc = tool_root.replace('%', "%%");
    let lines = [
        "@echo off".to_string(),
        "rem Server Core GUI Readiness Tool".to_string(),
        "setlocal EnableExtensions".to_string(),
        format!("title Server Core GUI Readiness Tool ({})", name),
        format!("set \"GRROOT={}\"", root_esc),
        "set \"GENTRY=%GRROOT%\\Start-GuiReadyApp.ps1\"".to_string(),
        "if not exist \"%GENTRY%\" set \"GENTRY=%GRROOT%\\Start-GuiReady.ps1\"".to_string(),
        "if not exist \"%GENTRY%\" (".to_string(),
        "  echo.".to_string(),
        "  echo [ERROR] Tool entry not found: %GENTRY%".to_string(),
        "  echo         The tool folder may have been moved or renamed.".to_string(),
        "  echo         Re-install by running the installer again.".to_string(),
        "  echo.".to_string(),
        "  pause".to_string(),
        "  exit /b 1".to_string(),
        ")".to_string(),
        "rem Same idea as sconfig: needs admin, so re-launch itself elevated".to_string(),
        "fltmc >nul 2>&1".to_string(),
        "if %errorlevel% NEQ 0 (".to_string(),
        "  echo Requesting administrator privileges...".to_string(),
        "  powershell -NoProfile -ExecutionPolicy Bypass -Command \"Start-Process -FilePath $env:ComSpec -ArgumentList '/c',[char]34+''%~f0''+[char]34 -Verb RunAs\"".to_string(),
        "  exit /b".to_string(),
        ")".to_string(),
        "powershell -NoProfile -ExecutionPolicy Bypass -NoLogo -File \"%GENTRY%\" %*".to_string(),
        "exit /b %errorlevel%".to_string(),
    ];
    lines.join("\r\n") + "\r\n"
}

#[derive(Debug, Clone)]
pub struct WrapperPlan {
    pub target: PathBuf,
    pub content: String,
    pub entry: String,
    pub in_path: bool,
    pub replaced_ours: bool,
}

fn path_contains_dir(dir: &Path) -> bool {
    let want = dir
        .to_string_lossy()
        .trim_end_matches('\\')
        .to_ascii_lowercase();
    if let Ok(path) = std::env::var("PATH") {
        for p in path.split(';') {
            if p.trim().trim_end_matches('\\').to_ascii_lowercase() == want {
                return true;
            }
        }
    }
    false
}

pub fn plan(dest: &Path, name: &str, command_dir: &Path) -> Result<WrapperPlan, String> {
    let name = validate_name(name)?;
    if !dest.is_dir() {
        return Err(format!("工具目录不存在: {}", dest.display()));
    }
    let target = command_dir.join(format!("{}.cmd", name));
    let replaced_ours = target.exists();
    if target.exists() {
        let cur = win::read_text_lossy(&target);
        let ours = cur.contains("Server Core GUI Readiness Tool")
            || cur.contains("ServerCoreManager: one-word command");
        if !ours {
            return Err(format!(
                "目标文件已存在且不是本工具安装的，未覆盖: {}",
                target.display()
            ));
        }
    }

    let tool_root = normalized_root(dest);
    let (content, entry) = if let Some(rel) = relative_entry(dest) {
        (
            build_exe_wrapper(&tool_root, &name, rel),
            format!("{}\\{}", tool_root, rel),
        )
    } else if dest.join("Start-GuiReadyApp.ps1").is_file() || dest.join("Start-GuiReady.ps1").is_file() {
        let ps = if dest.join("Start-GuiReadyApp.ps1").is_file() {
            "Start-GuiReadyApp.ps1"
        } else {
            "Start-GuiReady.ps1"
        };
        (
            build_ps_wrapper(&tool_root, &name),
            format!("{}\\{}", tool_root, ps),
        )
    } else {
        return Err(format!(
            "工具入口不存在: {}\\Start-GuiReady.ps1（也没有 scm.exe / ui\\bin\\ScmUi.exe）",
            tool_root
        ));
    };

    Ok(WrapperPlan {
        target,
        content,
        entry,
        in_path: path_contains_dir(command_dir),
        replaced_ours,
    })
}

pub fn write(plan: &WrapperPlan) -> Result<(), String> {
    if let Some(parent) = plan.target.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("创建目录失败: {}", e))?;
        }
    }
    let bytes = win::encode_ansi(&plan.content);
    win::write_bytes(&plan.target, &bytes)
}

/// 安装并输出与原脚本类似的信息；失败由调用方转成警告（不影响主程序）
pub fn install(dest: &Path, name: &str, command_dir: &Path) -> Result<WrapperPlan, String> {
    let plan = plan(dest, name, command_dir)?;
    write(&plan)?;
    out::info(&format!("工具目录 : {}", dest.display()));
    out::info(&format!("命令文件 : {}", plan.target.display()));
    out::info(&format!("在 PATH  : {}", plan.in_path));
    if !plan.in_path {
        out::warn(&format!(
            "注意: {} 不在 PATH 里，装完可能无法直接输命令调用",
            command_dir.display()
        ));
    }
    out::ok(&format!("已写入命令文件: {}", plan.target.display()));
    Ok(plan)
}

/// --dry-run 预览：不落盘
pub fn preview(dest: &Path, name: &str, command_dir: &Path) -> Result<(), String> {
    let name = validate_name(name)?;
    let target = command_dir.join(format!("{}.cmd", name));
    out::info(&format!("将写入命令文件: {}", target.display()));
    if dest.is_dir() {
        let p = plan(dest, &name, command_dir)?;
        out::info(&format!("将调用入口: {}", p.entry));
        out::info(&format!("在 PATH  : {}", p.in_path));
        out::gray("    将写入以下内容（不实际落盘）:");
        for l in p.content.lines() {
            out::gray(&format!("      {}", l));
        }
    } else {
        out::info("工具目录尚未创建，安装时按 scm.exe / bin\\scm.exe / ui\\bin\\ScmUi.exe 优先选择入口；都没有时回退 Start-GuiReadyApp.ps1");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_validation() {
        assert_eq!(validate_name("scm").unwrap(), "scm");
        assert!(validate_name("").is_err());
        assert!(validate_name("a b").is_err());
        assert!(validate_name("../x").is_err());
        assert!(validate_name("cmd").is_err());
        assert!(validate_name(&"a".repeat(33)).is_err());
    }

    #[test]
    fn wrapper_prefers_rust_exe() {
        let base = crate::archive::TempDir::create().unwrap();
        let dest = base.path().join("dest");
        fs::create_dir_all(dest.join("ui").join("bin")).unwrap();
        fs::write(dest.join("ui").join("bin").join("ScmUi.exe"), b"MZ").unwrap();
        let cmd_dir = base.path().join("cmddir");
        let p = plan(&dest, "scm", &cmd_dir).unwrap();
        assert!(p.entry.ends_with("ui\\bin\\ScmUi.exe"));
        assert!(p.content.contains("set \"GENTRY=%GRROOT%\\ui\\bin\\ScmUi.exe\""));
        assert!(p.content.contains("Server Core GUI Readiness Tool"));
        assert!(p.content.contains("\"%GENTRY%\" %*"));
        assert!(!p.content.contains("Start-GuiReadyApp.ps1"));

        fs::write(dest.join("scm.exe"), b"MZ").unwrap();
        let p2 = plan(&dest, "scm", &cmd_dir).unwrap();
        assert!(p2.entry.ends_with("\\scm.exe"));
        assert!(p2.content.contains("set \"GENTRY=%GRROOT%\\scm.exe\""));
    }
}
