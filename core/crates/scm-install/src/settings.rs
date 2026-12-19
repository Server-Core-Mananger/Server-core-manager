//! 系统信息、2008 R2 前置检查、版本档位与 state\ui-settings.json。

use std::fs;
use std::io::{self, BufRead, Write};
use std::path::Path;

use serde::Serialize;
use serde_json::Value;

use crate::out;
use crate::win;

pub const TIERS: [&str; 3] = ["modern", "legacy", "old"];

#[derive(Debug, Clone)]
pub struct OsInfo {
    pub build: u32,
    pub name: String,
}

#[derive(Debug, Default, Clone)]
pub struct ExistingSettings {
    pub first_run_done: bool,
    pub version_tier: String,
    pub update_check_on_startup: Option<bool>,
    pub update_source: Option<String>,
    pub last_update_check: Option<String>,
    pub legacy_tools_mode: Option<String>,
}

pub fn reg_build_number() -> u32 {
    win::reg_str(
        winreg::enums::HKEY_LOCAL_MACHINE,
        r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
        "CurrentBuildNumber",
    )
    .and_then(|s| s.trim().parse::<u32>().ok())
    .unwrap_or(0)
}

pub fn os_info() -> OsInfo {
    let build = reg_build_number();
    let name = win::reg_str(
        winreg::enums::HKEY_LOCAL_MACHINE,
        r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
        "ProductName",
    )
    .map(|s| s.trim().to_string())
    .filter(|s| !s.is_empty())
    .unwrap_or_else(|| "Windows".to_string());
    OsInfo { build, name }
}

pub fn net_framework_release() -> u32 {
    win::reg_str(
        winreg::enums::HKEY_LOCAL_MACHINE,
        r"SOFTWARE\Microsoft\NET Framework Setup\NDP\v4\Full",
        "Release",
    )
    .and_then(|s| s.trim().parse::<u32>().ok())
    .unwrap_or(0)
}

/// 返回 (主版本号, 原始版本字符串)。读 HKLM 的 PowerShellEngine 注册表项。
pub fn powershell_version() -> (u32, String) {
    let keys = [
        r"SOFTWARE\Microsoft\PowerShell\3\PowerShellEngine",
        r"SOFTWARE\Microsoft\PowerShell\1\PowerShellEngine",
    ];
    let mut best = (0u32, String::new());
    for k in keys {
        if let Some(v) = win::reg_str(winreg::enums::HKEY_LOCAL_MACHINE, k, "PowerShellVersion") {
            let v = v.trim().to_string();
            if v.is_empty() {
                continue;
            }
            let major = v
                .split('.')
                .next()
                .and_then(|s| s.trim().parse::<u32>().ok())
                .unwrap_or(0);
            if major > best.0 || (major == best.0 && best.1.is_empty()) {
                best = (major, v);
            }
        }
    }
    best
}

// ---------------------------------------------------------------- 交互检测

fn stdin_redirected() -> bool {
    use windows_sys::Win32::System::Console::{GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE};
    unsafe {
        let h = GetStdHandle(STD_INPUT_HANDLE);
        if h == 0 || h == -1 {
            return true;
        }
        let mut mode: u32 = 0;
        GetConsoleMode(h, &mut mode) == 0
    }
}

fn user_interactive() -> bool {
    use windows_sys::Win32::System::Console::GetConsoleWindow;
    unsafe { GetConsoleWindow() != 0 }
}

// ---------------------------------------------------------------- ui-settings.json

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
        other => other.to_string(),
    }
}

pub fn read_existing(dest: &Path) -> Option<ExistingSettings> {
    let path = dest.join("state").join("ui-settings.json");
    if !path.is_file() {
        return None;
    }
    let text = win::read_text_lossy(&path);
    let j: Value = serde_json::from_str(&text).ok()?;
    let obj = j.as_object()?;
    let mut s = ExistingSettings::default();
    if let Some(v) = obj.get("FirstRunDone") {
        s.first_run_done = ps_truthy(v);
    }
    if let Some(v) = obj.get("VersionTier") {
        s.version_tier = ps_string(v);
    }
    if let Some(v) = obj.get("UpdateCheckOnStartup") {
        if !v.is_null() {
            s.update_check_on_startup = Some(ps_truthy(v));
        }
    }
    if let Some(v) = obj.get("UpdateSource") {
        if ps_truthy(v) {
            s.update_source = Some(ps_string(v));
        }
    }
    if let Some(v) = obj.get("LastUpdateCheck") {
        if ps_truthy(v) {
            s.last_update_check = Some(ps_string(v));
        }
    }
    if let Some(v) = obj.get("LegacyToolsMode") {
        if ps_truthy(v) {
            s.legacy_tools_mode = Some(ps_string(v));
        } else if let Some(show) = obj.get("ShowLegacyTools") {
            if !show.is_null() {
                s.legacy_tools_mode = Some(if ps_truthy(show) { "on" } else { "off" }.to_string());
            }
        }
    } else if let Some(show) = obj.get("ShowLegacyTools") {
        if !show.is_null() {
            s.legacy_tools_mode = Some(if ps_truthy(show) { "on" } else { "off" }.to_string());
        }
    }
    Some(s)
}

pub fn tier_text(tier: &str) -> &'static str {
    match tier {
        "modern" => "2019 及以上",
        "legacy" => "2012 R2 – 2016",
        "old" => "2008 R2",
        _ => "自动判断",
    }
}

/// 优先级：--tier 参数 > SCM_TIER 环境变量 > 升级时沿用上次选择；
/// 非交互/NoPrompt/管道时直接 auto；交互时用标准输入/控制台询问。
pub fn choose_tier(
    arg_tier: Option<&str>,
    existing: Option<&ExistingSettings>,
    os: &OsInfo,
    no_prompt: bool,
) -> String {
    let mut tier_choice = String::new();
    if let Some(t) = arg_tier {
        if !t.is_empty() {
            tier_choice = t.to_ascii_lowercase();
        }
    } else if let Some(t) = win::env_non_empty("SCM_TIER") {
        tier_choice = t.to_ascii_lowercase();
    } else if let Some(ex) = existing {
        if ex.first_run_done && !ex.version_tier.is_empty() {
            tier_choice = ex.version_tier.to_ascii_lowercase();
        }
    }

    if !tier_choice.is_empty() && tier_choice != "auto" && !TIERS.contains(&tier_choice.as_str()) {
        out::warn(&format!("无效的版本档位 \"{}\"，改为自动判断", tier_choice));
        tier_choice.clear();
    }

    if tier_choice.is_empty() {
        if no_prompt || !user_interactive() || stdin_redirected() {
            tier_choice = "auto".to_string();
        } else {
            let default_pick = if os.build >= 17763 {
                "1"
            } else if os.build <= 7601 {
                "3"
            } else {
                "2"
            };
            out::line(
                out::Tone::Gray,
                &format!("    当前系统 : {}（build {}）", os.name, os.build),
            );
            out::blank();
            out::white("    1) Windows Server 2019 及以上");
            out::gray("       保留 FOD / Windows Admin Center 页面，隐藏与之重复的 8 个系统页");
            out::white("    2) Windows Server 2012 R2 / 2016");
            out::gray("       隐藏 FOD / WAC 相关页面，保留其余系统页");
            out::white("    3) Windows Server 2008 R2");
            out::gray("       在上一档基础上把存储写操作设为只读");
            out::blank();
            print!("    请选择 [1-3]，直接回车使用 {}: ", default_pick);
            let _ = io::stdout().flush();
            let mut line = String::new();
            let _ = io::stdin().lock().read_line(&mut line);
            let pick = line.trim();
            let pick = if pick.is_empty() { default_pick } else { pick };
            tier_choice = match pick {
                "1" => "modern".to_string(),
                "2" => "legacy".to_string(),
                "3" => "old".to_string(),
                _ => {
                    out::warn("输入无效，已按自动判断处理");
                    "auto".to_string()
                }
            };
        }
    }

    if tier_choice.is_empty() {
        tier_choice = "auto".to_string();
    }
    tier_choice
}

#[derive(Serialize)]
struct UiSettingsOut {
    #[serde(rename = "VersionTier")]
    version_tier: String,
    #[serde(rename = "HideWacDuplicates")]
    hide_wac_duplicates: bool,
    #[serde(rename = "HideUnsupported")]
    hide_unsupported: bool,
    #[serde(rename = "LegacyToolsMode")]
    legacy_tools_mode: String,
    #[serde(rename = "FirstRunDone")]
    first_run_done: bool,
    #[serde(rename = "UpdateCheckOnStartup")]
    update_check_on_startup: bool,
    #[serde(rename = "UpdateSource")]
    update_source: String,
    #[serde(rename = "LastUpdateCheck")]
    last_update_check: String,
    #[serde(rename = "DetectedBuild")]
    detected_build: String,
    #[serde(rename = "DetectedName")]
    detected_name: String,
    #[serde(rename = "SavedAt")]
    saved_at: String,
}

pub fn build_ui_settings_json(
    tier: &str,
    existing: Option<&ExistingSettings>,
    os: &OsInfo,
) -> Result<String, String> {
    let out = UiSettingsOut {
        version_tier: tier.to_string(),
        hide_wac_duplicates: true,
        hide_unsupported: true,
        legacy_tools_mode: existing
            .and_then(|e| e.legacy_tools_mode.clone())
            .unwrap_or_else(|| "auto".to_string()),
        first_run_done: true,
        update_check_on_startup: existing
            .and_then(|e| e.update_check_on_startup)
            .unwrap_or(true),
        update_source: existing
            .and_then(|e| e.update_source.clone())
            .unwrap_or_else(|| "auto".to_string()),
        last_update_check: existing
            .and_then(|e| e.last_update_check.clone())
            .unwrap_or_default(),
        detected_build: os.build.to_string(),
        detected_name: os.name.clone(),
        saved_at: win::stamp_ymd_hms(),
    };
    serde_json::to_string_pretty(&out).map_err(|e| e.to_string())
}

pub fn write_ui_settings(
    dest: &Path,
    tier: &str,
    existing: Option<&ExistingSettings>,
    os: &OsInfo,
) -> Result<(), String> {
    let state_dir = dest.join("state");
    fs::create_dir_all(&state_dir).map_err(|e| e.to_string())?;
    let text = build_ui_settings_json(tier, existing, os)?;
    fs::write(state_dir.join("ui-settings.json"), text).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn existing_preserves_update_and_legacy() {
        let base = crate::archive::TempDir::create().unwrap();
        let state = base.path().join("state");
        fs::create_dir_all(&state).unwrap();
        let j = json!({
            "VersionTier": "old",
            "LegacyToolsMode": "off",
            "FirstRunDone": true,
            "UpdateCheckOnStartup": false,
            "UpdateSource": "github",
            "LastUpdateCheck": "2026-12-19 04:54:25"
        });
        fs::write(state.join("ui-settings.json"), j.to_string()).unwrap();
        let ex = read_existing(base.path()).unwrap();
        assert_eq!(ex.version_tier, "old");
        assert_eq!(ex.legacy_tools_mode.as_deref(), Some("off"));
        assert_eq!(ex.update_check_on_startup, Some(false));
        assert_eq!(ex.update_source.as_deref(), Some("github"));
        let os = OsInfo { build: 19044, name: "Test".into() };
        let out_json = build_ui_settings_json("legacy", Some(&ex), &os).unwrap();
        let v: Value = serde_json::from_str(&out_json).unwrap();
        assert_eq!(v["VersionTier"], "legacy");
        assert_eq!(v["LegacyToolsMode"], "off");
        assert_eq!(v["UpdateCheckOnStartup"], false);
        assert_eq!(v["UpdateSource"], "github");
        assert_eq!(v["LastUpdateCheck"], "2026-12-19 04:54:25");
        assert_eq!(v["DetectedBuild"], "19044");
        assert_eq!(v["HideWacDuplicates"], true);
    }

    #[test]
    fn legacy_show_tools_fallback() {
        let base = crate::archive::TempDir::create().unwrap();
        let state = base.path().join("state");
        fs::create_dir_all(&state).unwrap();
        let j = json!({ "ShowLegacyTools": true, "FirstRunDone": true, "VersionTier": "modern" });
        fs::write(state.join("ui-settings.json"), j.to_string()).unwrap();
        let ex = read_existing(base.path()).unwrap();
        assert_eq!(ex.legacy_tools_mode.as_deref(), Some("on"));
        let os = OsInfo { build: 26100, name: "Test".into() };
        let tier = choose_tier(None, Some(&ex), &os, true);
        assert_eq!(tier, "modern");
    }
}
