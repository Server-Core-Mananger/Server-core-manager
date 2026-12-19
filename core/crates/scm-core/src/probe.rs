//! 环境探测（对应 gui\Run-GuiReadyProbe.ps1 及其依赖的只读探测函数）
//!
//! 原 runner 分两次写结果（fast / full）；这里一次性返回完整（full）探测对象，
//! 顶层直接是探测对象：Stage / Stamp / Error / Static / Profile / Cap / DllScan /
//! DotNet / Sessions / AutoLogon / Uac / Wac。
//! 只读探测，不修改系统，也不启动 PowerShell。

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use regex::Regex;
use serde_json::{json, Value};

use scm_sys::process::{run_shell, CmdOutput};
use scm_sys::{format_error, from_wide, is_admin, to_wide};
use winreg::enums::*;
use winreg::RegKey;

use crate::ctx::{arg_str, now_roundtrip, write_text_utf8_no_bom};

pub fn handle(_mode: &str, args: &Value, _ctx: &crate::ctx::Ctx) -> Option<Value> {
    let static_v = get_static();
    let profile = get_profile(&static_v);
    let dll_scan = get_dll_scan();
    let dotnet = get_dotnet_status_fast();
    let sessions = get_session_info();
    let auto_logon = get_auto_logon();
    let uac = get_uac();
    let cap = get_capability();
    let wac = get_wac_status();

    let result = json!({
        "Stage": "full",
        "Stamp": now_roundtrip(),
        "Error": "",
        "Static": static_v,
        "Profile": profile,
        "Cap": cap,
        "DllScan": dll_scan,
        "DotNet": dotnet,
        "Sessions": sessions,
        "AutoLogon": auto_logon,
        "Uac": uac,
        "Wac": wac,
    });

    let text = serde_json::to_string(&result).unwrap_or_default();
    let out_file = arg_str(args, "OutFile", "");
    if !out_file.is_empty() {
        let tmp = format!("{}.tmp", out_file);
        if write_text_utf8_no_bom(Path::new(&tmp), &text).is_ok() {
            let _ = std::fs::rename(&tmp, &out_file);
        }
    }
    let cache_file = arg_str(args, "CacheFile", "");
    if !cache_file.is_empty() {
        let _ = write_text_utf8_no_bom(Path::new(&cache_file), &text);
    }

    Some(result)
}

// ============================================================ 注册表小工具

#[derive(Clone)]
enum RegVal {
    S(String),
    D(u32),
    Q(u64),
    Other,
}

fn expand_env(s: &str) -> String {
    if !s.contains('%') {
        return s.to_string();
    }
    let w = to_wide(s);
    unsafe {
        let n = windows_sys::Win32::System::Environment::ExpandEnvironmentStringsW(
            w.as_ptr(),
            std::ptr::null_mut(),
            0,
        );
        if n == 0 {
            return s.to_string();
        }
        let mut buf = vec![0u16; n as usize];
        let n2 = windows_sys::Win32::System::Environment::ExpandEnvironmentStringsW(
            w.as_ptr(),
            buf.as_mut_ptr(),
            n,
        );
        if n2 == 0 || n2 > n {
            return s.to_string();
        }
        from_wide(&buf)
    }
}

fn decode_reg_utf16(bytes: &[u8]) -> String {
    let mut words: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    while words.last() == Some(&0) {
        words.pop();
    }
    String::from_utf16_lossy(&words)
}

fn decode_reg_multi(bytes: &[u8]) -> String {
    let mut words: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    while words.last() == Some(&0) {
        words.pop();
    }
    let s = String::from_utf16_lossy(&words);
    s.split('\u{0}').collect::<Vec<_>>().join(" ")
}

fn reg_val_key(key: &RegKey, name: &str) -> Option<RegVal> {
    let raw = key.get_raw_value(name).ok()?;
    let bytes = raw.bytes;
    Some(match raw.vtype {
        REG_SZ => RegVal::S(decode_reg_utf16(&bytes)),
        REG_EXPAND_SZ => RegVal::S(expand_env(&decode_reg_utf16(&bytes))),
        REG_MULTI_SZ => RegVal::S(decode_reg_multi(&bytes)),
        REG_DWORD => {
            let mut b = [0u8; 4];
            let n = bytes.len().min(4);
            b[..n].copy_from_slice(&bytes[..n]);
            RegVal::D(u32::from_le_bytes(b))
        }
        REG_QWORD => {
            let mut b = [0u8; 8];
            let n = bytes.len().min(8);
            b[..n].copy_from_slice(&bytes[..n]);
            RegVal::Q(u64::from_le_bytes(b))
        }
        _ => {
            let _ = bytes;
            RegVal::Other
        }
    })
}

fn reg_val_path(path: &str, name: &str) -> Option<RegVal> {
    let hk = RegKey::predef(HKEY_LOCAL_MACHINE);
    let k = hk.open_subkey(path).ok()?;
    reg_val_key(&k, name)
}

fn reg_val_string(v: &RegVal) -> String {
    match v {
        RegVal::S(s) => s.clone(),
        RegVal::D(d) => d.to_string(),
        RegVal::Q(q) => q.to_string(),
        RegVal::Other => "System.Byte[]".to_string(),
    }
}

fn reg_val_json(v: &RegVal) -> Value {
    match v {
        RegVal::S(s) => json!(s),
        RegVal::D(d) => json!(d),
        RegVal::Q(q) => json!(q),
        RegVal::Other => Value::Null,
    }
}

fn reg_string(path: &str, name: &str) -> String {
    reg_val_path(path, name)
        .map(|v| reg_val_string(&v))
        .unwrap_or_default()
}

fn reg_key_exists(path: &str) -> bool {
    let hk = RegKey::predef(HKEY_LOCAL_MACHINE);
    hk.open_subkey(path).is_ok()
}

fn reg_is_zero(v: &RegVal) -> bool {
    match v {
        RegVal::D(d) => *d == 0,
        RegVal::Q(q) => *q == 0,
        RegVal::S(s) => s.trim().parse::<i64>().map(|n| n == 0).unwrap_or(false),
        RegVal::Other => false,
    }
}

fn computer_name() -> String {
    if let Ok(v) = std::env::var("COMPUTERNAME") {
        if !v.is_empty() {
            return v;
        }
    }
    let mut buf = [0u16; 256];
    let mut n = buf.len() as u32;
    unsafe {
        if windows_sys::Win32::System::WindowsProgramming::GetComputerNameW(buf.as_mut_ptr(), &mut n)
            != 0
        {
            return from_wide(&buf[..n as usize]);
        }
    }
    String::new()
}

fn windir() -> String {
    if let Ok(v) = std::env::var("windir") {
        if !v.is_empty() {
            return v;
        }
    }
    "C:\\Windows".to_string()
}

// ============================================================ Static / Profile

#[repr(C)]
struct RtlOsVersionInfo {
    dw_os_version_info_size: u32,
    dw_major_version: u32,
    dw_minor_version: u32,
    dw_build_number: u32,
    dw_platform_id: u32,
    sz_csd_version: [u16; 128],
}

fn os_version_numbers() -> (u32, u32, u32) {
    let mut info = RtlOsVersionInfo {
        dw_os_version_info_size: std::mem::size_of::<RtlOsVersionInfo>() as u32,
        dw_major_version: 0,
        dw_minor_version: 0,
        dw_build_number: 0,
        dw_platform_id: 0,
        sz_csd_version: [0u16; 128],
    };
    type RtlGetVersionFn = unsafe extern "system" fn(*mut RtlOsVersionInfo) -> i32;
    if let Some(f) = unsafe {
        scm_sys::dynamic::sym_as::<RtlGetVersionFn>(&scm_sys::dynamic::NTDLL, "RtlGetVersion")
    } {
        let st = unsafe { f(&mut info) };
        if st == 0 && info.dw_build_number != 0 {
            return (
                info.dw_major_version,
                info.dw_minor_version,
                info.dw_build_number,
            );
        }
    }
    let cv = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion";
    let major = reg_val_path(cv, "CurrentMajorVersionNumber")
        .map(|v| reg_val_string(&v).parse::<u32>().unwrap_or(0))
        .unwrap_or(6);
    let minor = reg_val_path(cv, "CurrentMinorVersionNumber")
        .map(|v| reg_val_string(&v).parse::<u32>().unwrap_or(0))
        .unwrap_or(1);
    let build = reg_string(cv, "CurrentBuildNumber")
        .trim()
        .parse::<u32>()
        .unwrap_or(0);
    (major, minor, build)
}

fn build_friendly_name(build: &str) -> String {
    match build {
        "14393" => "Windows Server 2016".to_string(),
        "17763" => "Windows Server 2019".to_string(),
        "20348" => "Windows Server 2022".to_string(),
        "26100" => "Windows Server 2025".to_string(),
        "20349" => "Windows Server 2022 (21H2)".to_string(),
        _ => format!("未识别的版本 (Build {})", build),
    }
}

fn test_pending_reboot() -> bool {
    for key in [
        "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Component Based Servicing\\RebootPending",
        "SOFTWARE\\Microsoft\\Windows\\WindowsUpdate\\Auto Update\\RebootRequired",
        "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Component Based Servicing\\PackagesPending",
    ] {
        if reg_key_exists(key) {
            return true;
        }
    }
    false
}

fn get_static() -> Value {
    let cv = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion";
    let product_name = reg_string(cv, "ProductName");
    let edition_id = reg_string(cv, "EditionID");
    let display_version = reg_string(cv, "DisplayVersion");
    let build = reg_string(cv, "CurrentBuildNumber");
    let ubr = reg_string(cv, "UBR");
    let installation_type = reg_string(cv, "InstallationType");
    let (major, minor, build_num) = os_version_numbers();
    let os_version = format!("{}.{}.{}.0", major, minor, build_num);
    let friendly_name = build_friendly_name(&build);
    let is_server_core = installation_type.eq_ignore_ascii_case("Server Core");
    let pending_reboot = test_pending_reboot();
    let admin = is_admin();
    let machine_name = computer_name();

    let wl = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Winlogon";
    let mut shell = reg_string(wl, "Shell");
    let userinit = reg_string(wl, "Userinit");
    if shell.trim().is_empty() {
        shell = "(未设置，默认 cmd.exe)".to_string();
    }

    json!({
        "ProductName": product_name,
        "EditionID": edition_id,
        "DisplayVersion": display_version,
        "Build": build,
        "UBR": ubr,
        "InstallationType": installation_type,
        "OSVersion": os_version,
        "FriendlyName": friendly_name,
        "IsServerCore": is_server_core,
        "PendingReboot": pending_reboot,
        "IsAdministrator": admin,
        "MachineName": machine_name,
        "WinlogonShell": shell,
        "Userinit": userinit,
    })
}

struct MatrixEntry {
    name: &'static str,
    short: &'static str,
    verified: bool,
    fod_offline_sub_path: &'static str,
    fod_offline_note: &'static str,
    fod_provides: &'static str,
    fod_missing: &'static str,
    extra_note: &'static str,
}

fn matrix_entry(build: i64) -> Option<MatrixEntry> {
    match build {
        14393 => Some(MatrixEntry {
            name: "Windows Server 2016",
            short: "2016",
            verified: false,
            fod_offline_sub_path: "",
            fod_offline_note: "离线源用 FOD 光盘根目录",
            fod_provides: "设备管理器/磁盘管理/事件查看器/故障转移群集管理器/文件资源管理器/MMC/性能监视器/资源监视器/PowerShell ISE",
            fod_missing: "任务计划程序、Hyper-V 管理器自 2022 起才随 FOD 提供",
            extra_note: "IddCx 版本需在目标机上用 IddCxGetVersion 运行时探测",
        }),
        17763 => Some(MatrixEntry {
            name: "Windows Server 2019",
            short: "2019",
            verified: false,
            fod_offline_sub_path: "",
            fod_offline_note: "离线源用 FOD 光盘根目录",
            fod_provides: "设备管理器/磁盘管理/事件查看器/故障转移群集管理器/文件资源管理器/MMC/性能监视器/资源监视器/PowerShell ISE",
            fod_missing: "任务计划程序、Hyper-V 管理器自 2022 起才随 FOD 提供",
            extra_note: "Server Core 首次发布 App Compatibility FOD 的版本",
        }),
        20348 => Some(MatrixEntry {
            name: "Windows Server 2022",
            short: "2022",
            verified: true,
            fod_offline_sub_path: "LanguagesAndOptionalFeatures",
            fod_offline_note: "离线源需要 Languages and Optional Features ISO 的 \\LanguagesAndOptionalFeatures\\ 目录",
            fod_provides: "设备管理器/磁盘管理/事件查看器/故障转移群集管理器/文件资源管理器/MMC/性能监视器/资源监视器/PowerShell ISE/任务计划程序/Hyper-V 管理器",
            fod_missing: "twinui.dll（UWP/XAML）、themeservice.dll、themeui.dll、DispBroker.dll 不随 FOD 提供",
            extra_note: "需 2022-01 累积更新 KB5009608 或更高，否则 RDP 连接可能黑屏；IddCx 版本为 0x1700(IDDCX_VERSION_IRON)",
        }),
        26100 => Some(MatrixEntry {
            name: "Windows Server 2025",
            short: "2025",
            verified: false,
            fod_offline_sub_path: "LanguagesAndOptionalFeatures",
            fod_offline_note: "与 2022 相同，用 Languages and Optional Features ISO",
            fod_provides: "同 2022 的可选功能清单（MMC/事件查看器/磁盘管理/性能监视器/资源监视器/任务计划程序/Hyper-V 管理器/explorer/ISE）",
            fod_missing: "需在实际机器上确认（预期与 2022 类似，UWP/XAML 与主题组件不在 FOD 内）",
            extra_note: "默认自带 OpenSSH 服务端；Server Core 同样需要 FOD 才有 MMC 等图形管理工具",
        }),
        _ => None,
    }
}

fn get_profile(static_v: &Value) -> Value {
    let build_str = static_v
        .get("Build")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let build: i64 = build_str.trim().parse().unwrap_or(0);
    let is_server_core = static_v
        .get("IsServerCore")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let installation_type = static_v
        .get("InstallationType")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let hit = matrix_entry(build);
    let name: String;
    let short: String;
    let mut verified = false;
    let mut fod_sub = String::new();
    let mut fod_note = String::new();
    let mut fod_provides = String::new();
    let mut fod_missing = String::new();
    let mut extra_note = String::new();
    let mut apply_note = String::new();

    if let Some(ref h) = hit {
        name = h.name.to_string();
        short = h.short.to_string();
        verified = h.verified;
        fod_sub = h.fod_offline_sub_path.to_string();
        fod_note = h.fod_offline_note.to_string();
        fod_provides = h.fod_provides.to_string();
        fod_missing = h.fod_missing.to_string();
        extra_note = h.extra_note.to_string();
    } else {
        name = format!("未收录的版本 (Build {})", build);
        short = build.to_string();
        apply_note = "该 build 不在内置矩阵里，工具会按“通用规则”处理：FOD 能力名用 ServerCore.AppCompatibility，离线源优先找 LanguagesAndOptionalFeatures 目录，找不到再退回 ISO 根目录。".to_string();
    }
    if !is_server_core {
        apply_note = "当前是带桌面体验（或客户端）系统，不需要装 FOD；请直接用菜单第 3 项做 GUI 能力自检确认 GUI 可用性。".to_string();
    }
    if verified {
        apply_note = "本版本的结论已在真实机器上实测验证过。".to_string();
    }

    json!({
        "Build": build,
        "Known": hit.is_some(),
        "Name": name,
        "Short": short,
        "Verified": verified,
        "IsServerCore": is_server_core,
        "InstallationType": installation_type,
        "FodOfflineSubPath": fod_sub,
        "FodOfflineNote": fod_note,
        "FodProvides": fod_provides,
        "FodMissing": fod_missing,
        "ExtraNote": extra_note,
        "ApplyNote": apply_note,
    })
}

// ============================================================ DllScan / 文件版本

const DLL_GROUPS: &[(&str, &[&str])] = &[
    (
        "Core基线",
        &[
            "user32.dll",
            "gdi32.dll",
            "gdi32full.dll",
            "msvcrt.dll",
            "advapi32.dll",
            "shell32.dll",
            "shlwapi.dll",
            "ole32.dll",
            "oleaut32.dll",
            "combase.dll",
            "comctl32.dll",
            "comdlg32.dll",
            "uxtheme.dll",
            "shcore.dll",
            "version.dll",
            "imm32.dll",
            "msimg32.dll",
            "winspool.drv",
            "winmm.dll",
            "msftedit.dll",
            "riched20.dll",
        ],
    ),
    (
        "FOD提供",
        &[
            "mmc.exe",
            "mmcbase.dll",
            "mmcndmgr.dll",
            "explorer.exe",
            "perfmon.exe",
            "resmon.exe",
            "eventvwr.exe",
        ],
    ),
    (
        "桌面体验专属",
        &[
            "dwm.exe",
            "uDWM.dll",
            "dwmcore.dll",
            "dwmredir.dll",
            "dwmapi.dll",
            "dcomp.dll",
            "dwrite.dll",
            "d2d1.dll",
            "d3d11.dll",
            "dxgi.dll",
            "d3d10warp.dll",
            "D3DCompiler_47.dll",
            "DXCore.dll",
            "themeui.dll",
            "themeservice.dll",
            "twinui.dll",
            "twinapi.appcore.dll",
            "Windows.UI.Immersive.dll",
            "CoreMessaging.dll",
            "CoreUIComponents.dll",
            "DispBroker.dll",
            "UIAnimation.dll",
            "wuceffects.dll",
        ],
    ),
];

fn file_version(path: &Path) -> String {
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, VS_FIXEDFILEINFO,
    };
    let w = to_wide(&path.to_string_lossy());
    unsafe {
        let mut handle: u32 = 0;
        let size = GetFileVersionInfoSizeW(w.as_ptr(), &mut handle);
        if size == 0 {
            return String::new();
        }
        let mut buf = vec![0u8; size as usize];
        if GetFileVersionInfoW(w.as_ptr(), 0, size, buf.as_mut_ptr() as *mut c_void) == 0 {
            return String::new();
        }

        let mut translations: Vec<(u16, u16)> = Vec::new();
        let trans_w = to_wide("\\VarFileInfo\\Translation");
        let mut ptr: *mut c_void = std::ptr::null_mut();
        let mut len: u32 = 0;
        if VerQueryValueW(
            buf.as_ptr() as *const c_void,
            trans_w.as_ptr(),
            &mut ptr,
            &mut len,
        ) != 0
            && !ptr.is_null()
            && len >= 4
        {
            let count = len as usize / 4;
            let p = ptr as *const u16;
            for i in 0..count {
                let lang = *p.add(i * 2);
                let cp = *p.add(i * 2 + 1);
                if !translations.contains(&(lang, cp)) {
                    translations.push((lang, cp));
                }
            }
        }
        if translations.is_empty() {
            translations.push((0x0409, 0x04B0));
        }
        // 原 runner 把控制台输出编码设为 UTF8 后，.NET FileVersionInfo 取英文资源；
        // 优先选英文（0x0409 / 其它英文区域），再退回中性语言与原始顺序。
        translations.sort_by_key(|&(lang, _)| {
            if lang == 0x0409 {
                0
            } else if (lang & 0x03FF) == 0x0009 {
                1
            } else if lang == 0x0000 {
                2
            } else {
                3
            }
        });

        for (lang, cp) in translations {
            let sub = format!("\\StringFileInfo\\{:04X}{:04X}\\FileVersion", lang, cp);
            let sw = to_wide(&sub);
            let mut sptr: *mut c_void = std::ptr::null_mut();
            let mut slen: u32 = 0;
            if VerQueryValueW(
                buf.as_ptr() as *const c_void,
                sw.as_ptr(),
                &mut sptr,
                &mut slen,
            ) != 0
                && !sptr.is_null()
                && slen > 0
            {
                let slice = std::slice::from_raw_parts(sptr as *const u16, slen as usize);
                let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
                let s = String::from_utf16_lossy(&slice[..end]).trim().to_string();
                if !s.is_empty() {
                    return s;
                }
            }
        }

        let root_w = to_wide("\\");
        let mut fptr: *mut c_void = std::ptr::null_mut();
        let mut flen: u32 = 0;
        if VerQueryValueW(
            buf.as_ptr() as *const c_void,
            root_w.as_ptr(),
            &mut fptr,
            &mut flen,
        ) != 0
            && !fptr.is_null()
            && flen as usize >= std::mem::size_of::<VS_FIXEDFILEINFO>()
        {
            let fi = &*(fptr as *const VS_FIXEDFILEINFO);
            if fi.dwSignature == 0xFEEF04BD {
                let a = (fi.dwFileVersionMS >> 16) & 0xFFFF;
                let b = fi.dwFileVersionMS & 0xFFFF;
                let c = (fi.dwFileVersionLS >> 16) & 0xFFFF;
                let d = fi.dwFileVersionLS & 0xFFFF;
                return format!("{}.{}.{}.{}", a, b, c, d);
            }
        }
    }
    String::new()
}

fn get_dll_scan() -> Value {
    let win = windir();
    let win_path = Path::new(&win);
    let sys32 = win_path.join("System32");
    let sys64 = win_path.join("SysWOW64");
    let mut items: Vec<Value> = Vec::new();
    for (group, names) in DLL_GROUPS {
        for name in *names {
            let p32 = sys32.join(name);
            let proot = win_path.join(name);
            let p64 = sys64.join(name);
            let found: Option<PathBuf> = if p32.exists() {
                Some(p32)
            } else if proot.exists() {
                Some(proot)
            } else {
                None
            };
            let exists = found.is_some();
            let mut size: u64 = 0;
            let mut ver = String::new();
            if let Some(p) = &found {
                if let Ok(md) = std::fs::metadata(p) {
                    size = md.len();
                }
                // 原 runner 把 Console.OutputEncoding 设为 UTF8 后，.NET FileVersionInfo
                // 会命中 en-US 的 MUI 版本资源（如 user32.dll / comdlg32.dll）；这里同样优先取它。
                if let (Some(dir), Some(fname)) = (p.parent(), p.file_name()) {
                    let mut mui_name = fname.to_os_string();
                    mui_name.push(".mui");
                    let mui = dir.join("en-US").join(mui_name);
                    if mui.exists() {
                        ver = file_version(&mui);
                    }
                }
                if ver.is_empty() {
                    ver = file_version(p);
                }
            }
            items.push(json!({
                "Name": name,
                "Group": group,
                "Exists": exists,
                "SizeBytes": size,
                "FileVersion": ver,
                "ExistsWow64": p64.exists(),
            }));
        }
    }
    Value::Array(items)
}

// ============================================================ DotNet（-Fast）

fn dotnet_in_path() -> bool {
    if let Ok(path) = std::env::var("PATH") {
        for p in path.split(';') {
            let p = p.trim();
            if p.is_empty() {
                continue;
            }
            if Path::new(p).join("dotnet.exe").exists() {
                return true;
            }
        }
    }
    false
}

fn get_dotnet_status_fast() -> Value {
    let root = "C:\\Program Files\\dotnet";
    let root_path = Path::new(root);
    let root_exists = root_path.exists();
    let dotnet_exe = root_path.join("dotnet.exe").exists();

    let mut frameworks: Vec<Value> = Vec::new();
    let shared = root_path.join("shared");
    if shared.exists() {
        let mut fw_dirs: Vec<(String, PathBuf)> = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&shared) {
            for e in rd.flatten() {
                let is_dir = e.metadata().map(|m| m.is_dir()).unwrap_or(false);
                if !is_dir {
                    continue;
                }
                fw_dirs.push((e.file_name().to_string_lossy().into_owned(), e.path()));
            }
        }
        fw_dirs.sort_by(|a, b| a.0.cmp(&b.0));
        for (fw_name, fw_path) in fw_dirs {
            let mut versions: Vec<String> = Vec::new();
            if let Ok(rd) = std::fs::read_dir(&fw_path) {
                for e in rd.flatten() {
                    let is_dir = e.metadata().map(|m| m.is_dir()).unwrap_or(false);
                    if !is_dir {
                        continue;
                    }
                    versions.push(e.file_name().to_string_lossy().into_owned());
                }
            }
            versions.sort();
            for ver in versions {
                let major = ver
                    .split('.')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .parse::<i64>()
                    .unwrap_or(0);
                frameworks.push(json!({
                    "Name": fw_name,
                    "Version": ver,
                    "Major": major,
                }));
            }
        }
    }

    json!({
        "Root": root,
        "RootExists": root_exists,
        "DotNetExe": dotnet_exe,
        "Frameworks": frameworks,
        "ListOutput": "",
        "InPath": dotnet_in_path(),
        "DotNetRoot": std::env::var("DOTNET_ROOT").unwrap_or_default(),
        "RegistryInstallLocation": reg_string("SOFTWARE\\dotnet\\Setup\\InstalledVersions\\x64", "InstallLocation"),
    })
}

// ============================================================ Sessions

fn split_multi_space(s: &str) -> Vec<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"\s{2,}").unwrap());
    re.split(s)
        .filter(|x| !x.is_empty())
        .map(|x| x.to_string())
        .collect()
}

fn find_sub_chars(hay: &[char], needle: &str) -> Option<usize> {
    let n: Vec<char> = needle.chars().collect();
    if n.is_empty() {
        return Some(0);
    }
    if hay.len() < n.len() {
        return None;
    }
    for i in 0..=(hay.len() - n.len()) {
        if hay[i..i + n.len()] == n[..] {
            return Some(i);
        }
    }
    None
}

fn parse_int_tryparse(s: &str) -> i64 {
    // [int]::TryParse 失败时把 out 参数置 0
    match s.trim().parse::<i32>() {
        Ok(v) => v as i64,
        Err(_) => 0,
    }
}

fn run_query_session() -> String {
    // 原 runner 先设置 [Console]::OutputEncoding = UTF8，query.exe 在该控制台代码页下
    // 输出英文列头；这里同样用 chcp 65001 启动，保证列位置与解析口径一致。
    let cmd = format!(
        "chcp 65001>nul & {}\\System32\\query.exe session",
        windir()
    );
    let out: CmdOutput = run_shell(&cmd, None, 20000);
    let mut text = String::new();
    if !out.stdout.trim().is_empty() {
        text.push_str(&out.stdout);
    }
    if !out.stderr.trim().is_empty() {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&out.stderr);
    }
    text
}

fn get_session_info() -> Value {
    let text = run_query_session();
    let mut lines: Vec<String> = text
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l).to_string())
        .collect();
    while lines.last().map(|s| s.is_empty()).unwrap_or(false) {
        lines.pop();
    }

    let header_line = lines
        .iter()
        .find(|l| !l.trim().is_empty())
        .cloned()
        .unwrap_or_default();
    let header_chars: Vec<char> = header_line.chars().collect();
    let user_col: i64 = match find_sub_chars(&header_chars, "用户名") {
        Some(i) => i as i64,
        None => find_sub_chars(&header_chars, "USERNAME")
            .map(|i| i as i64)
            .unwrap_or(-1),
    };
    let id_col: i64 = find_sub_chars(&header_chars, "ID")
        .map(|i| i as i64)
        .unwrap_or(-1);

    struct Row {
        name: String,
        user: String,
        id: i64,
        state: String,
        is_active: bool,
        is_listening: bool,
        has_user: bool,
        is_current: bool,
    }

    impl Row {
        fn to_json(&self) -> Value {
            json!({
                "SessionName": self.name,
                "User": self.user,
                "Id": self.id,
                "State": self.state,
                "IsActive": self.is_active,
                "IsListening": self.is_listening,
                "HasUser": self.has_user,
                "IsCurrent": self.is_current,
            })
        }
    }

    let mut rows: Vec<Row> = Vec::new();
    for line in &lines {
        let mut t: Vec<char> = line.trim_end().chars().collect();
        if t.iter().all(|c| c.is_whitespace()) {
            continue;
        }
        let ts: String = t.iter().collect();
        let lower = ts.to_lowercase();
        if ts.contains("会话名") || lower.contains("sessionname") {
            continue;
        }
        let ttrim = ts.trim_start();
        if ttrim.starts_with("用户名") || ttrim.to_lowercase().starts_with("username") {
            continue;
        }

        let mut cur = false;
        if t.first() == Some(&'>') {
            cur = true;
            let mut nt: Vec<char> = Vec::with_capacity(t.len());
            nt.push(' ');
            nt.extend_from_slice(&t[1..]);
            t = nt;
        }

        let mut name = String::new();
        let mut user = String::new();
        let mut sid: i64 = -1;
        let mut state = String::new();

        if user_col >= 0 && id_col > user_col && (t.len() as i64) > user_col {
            let uc = user_col as usize;
            let ic = id_col as usize;
            let nend = uc.min(t.len());
            name = t[..nend].iter().collect::<String>().trim().to_string();
            let uend = ic.min(t.len());
            if uend > uc {
                user = t[uc..uend].iter().collect::<String>().trim().to_string();
            }
            if t.len() > ic {
                let rest_str: String = t[ic..].iter().collect();
                let rest = split_multi_space(rest_str.trim());
                if !rest.is_empty() {
                    sid = parse_int_tryparse(&rest[0]);
                }
                if rest.len() >= 2 {
                    state = rest[1].clone();
                }
            }
        }

        if sid < 0 {
            let tt: String = t.iter().collect();
            let parts = split_multi_space(tt.trim());
            if parts.len() < 3 {
                continue;
            }
            if parts.len() >= 4 {
                name = parts[0].clone();
                user = parts[1].clone();
                sid = parse_int_tryparse(&parts[2]);
                state = parts[3].clone();
            } else {
                name = parts[0].clone();
                sid = parse_int_tryparse(&parts[1]);
                state = parts[2].clone();
            }
        }
        if sid < 0 {
            continue;
        }

        let state_lower = state.to_lowercase();
        let is_active = state.contains("运行中") || state_lower.contains("active");
        let is_listening = state.contains("侦听") || state_lower.contains("listen");

        let mut plausible_user = false;
        if !user.trim().is_empty() && !is_listening {
            let has_letter = user.chars().any(|c| c.is_alphabetic());
            let only_dot_digits = user.chars().all(|c| c == '.' || c.is_numeric());
            plausible_user = has_letter && !only_dot_digits;
        }

        rows.push(Row {
            name,
            user,
            id: sid,
            state,
            is_active,
            is_listening,
            has_user: plausible_user,
            is_current: cur,
        });
    }

    let rows_json: Vec<Value> = rows.iter().map(|r| r.to_json()).collect();
    let logged_on: Vec<&Row> = rows
        .iter()
        .filter(|r| r.has_user && r.id > 0)
        .collect();
    let logged_on_json: Vec<Value> = logged_on.iter().map(|r| r.to_json()).collect();
    let active_json: Vec<Value> = logged_on
        .iter()
        .filter(|r| r.is_active)
        .map(|r| r.to_json())
        .collect();

    json!({
        "Rows": rows_json,
        "Raw": lines.join("\n"),
        "ColumnUser": user_col,
        "ColumnId": id_col,
        "LoggedOnCount": logged_on_json.len(),
        "LoggedOn": logged_on_json,
        "ActiveWithUser": active_json,
    })
}

// ============================================================ AutoLogon

fn lsa_default_password_status() -> (bool, String) {
    use windows_sys::Win32::Security::Authentication::Identity::{
        LsaClose, LsaFreeMemory, LsaNtStatusToWinError, LsaOpenPolicy, LsaRetrievePrivateData,
        LSA_HANDLE, LSA_OBJECT_ATTRIBUTES, LSA_UNICODE_STRING,
    };

    let key: Vec<u16> = "DefaultPassword".encode_utf16().collect();
    let mut buf = key.clone();
    buf.push(0);
    let lsa_key = LSA_UNICODE_STRING {
        Length: (key.len() * 2) as u16,
        MaximumLength: ((key.len() + 1) * 2) as u16,
        Buffer: buf.as_mut_ptr(),
    };
    let mut oa: LSA_OBJECT_ATTRIBUTES = unsafe { std::mem::zeroed() };
    oa.Length = std::mem::size_of::<LSA_OBJECT_ATTRIBUTES>() as u32;
    let mut policy: LSA_HANDLE = 0;
    let st_open = unsafe { LsaOpenPolicy(std::ptr::null(), &oa, 0x000F_0FFF, &mut policy) };
    let st = if st_open != 0 {
        st_open
    } else {
        let mut data: *mut LSA_UNICODE_STRING = std::ptr::null_mut();
        let st2 = unsafe { LsaRetrievePrivateData(policy, &lsa_key, &mut data) };
        if !data.is_null() {
            unsafe {
                LsaFreeMemory(data as *const c_void);
            }
        }
        unsafe {
            LsaClose(policy);
        }
        st2
    };
    let win = unsafe { LsaNtStatusToWinError(st) };
    (
        st == 0,
        format!("NTSTATUS=0x{:08X} Win32={}", st as u32, win),
    )
}

fn get_auto_logon() -> Value {
    let k = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Winlogon";

    let auto_admin_logon = reg_val_path(k, "AutoAdminLogon")
        .map(|v| reg_val_string(&v))
        .unwrap_or_default();
    let default_user_name = reg_val_path(k, "DefaultUserName")
        .map(|v| reg_val_string(&v))
        .unwrap_or_default();
    let default_domain_name = reg_val_path(k, "DefaultDomainName")
        .map(|v| reg_val_string(&v))
        .unwrap_or_default();
    let force_auto_logon = reg_val_path(k, "ForceAutoLogon")
        .map(|v| reg_val_string(&v))
        .unwrap_or_default();

    let has_reg_plaintext = reg_val_path(k, "DefaultPassword")
        .map(|v| !reg_val_string(&v).is_empty())
        .unwrap_or(false);

    let mut auto_logon_count = Value::Null;
    let auto_logon_count_state;
    let mut must_fix = String::new();
    match reg_val_path(k, "AutoLogonCount") {
        Some(v) => {
            let n: i64 = match &v {
                RegVal::D(d) => *d as i64,
                RegVal::Q(q) => *q as i64,
                RegVal::S(s) => s.trim().parse::<i64>().unwrap_or(0),
                RegVal::Other => 0,
            };
            let disp = match &v {
                RegVal::S(s) => s.clone(),
                _ => n.to_string(),
            };
            auto_logon_count = json!(n);
            if n == 0 {
                auto_logon_count_state = "DWORD=0（危险：下次重启 Windows 会删除密码并把 AutoAdminLogon 置 0）".to_string();
                must_fix = "注册表里存在 AutoLogonCount=0，会破坏自动登录。请把它删除或设为大于 0 的值。".to_string();
            } else {
                auto_logon_count_state = format!(
                    "DWORD={}（只自动登录 {} 次，用完后 Windows 会自己清掉密码）",
                    disp, disp
                );
            }
        }
        None => {
            auto_logon_count_state = "不存在（等于每次重启都会自动登录，这是想要的状态）".to_string();
        }
    }

    let (has_lsa_secret, lsa_secret_status) = lsa_default_password_status();

    let enabled = auto_admin_logon == "1";
    let method = if has_lsa_secret {
        "LsaSecret"
    } else if has_reg_plaintext {
        "RegistryPlaintext"
    } else {
        ""
    };

    let verdict = if !enabled {
        "未启用自动登录：开机后需要人工登录，才会出现用户会话".to_string()
    } else if has_lsa_secret {
        format!(
            "已启用：开机自动登录 {}\\{}，密码存于 LSA 机密（不在注册表明文）",
            default_domain_name, default_user_name
        )
    } else if has_reg_plaintext {
        format!(
            "已启用：开机自动登录 {}\\{}，但密码以明文存在注册表 DefaultPassword（Authenticated Users 可远程读取）",
            default_domain_name, default_user_name
        )
    } else {
        "AutoAdminLogon=1 但既没有 LSA 机密也没有 DefaultPassword 明文 —— 这样 Windows 会在下次登录时把 AutoAdminLogon 改回 0，等于没配对".to_string()
    };

    json!({
        "Enabled": enabled,
        "AutoAdminLogon": auto_admin_logon,
        "DefaultUserName": default_user_name,
        "DefaultDomainName": default_domain_name,
        "HasRegPlaintext": has_reg_plaintext,
        "HasLsaSecret": has_lsa_secret,
        "LsaSecretStatus": lsa_secret_status,
        "AutoLogonCount": auto_logon_count,
        "AutoLogonCountState": auto_logon_count_state,
        "ForceAutoLogon": force_auto_logon,
        "Method": method,
        "Verdict": verdict,
        "MustFix": must_fix,
    })
}

// ============================================================ UAC

fn get_uac() -> Value {
    let k = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Policies\\System";
    let enable_lua_raw = reg_val_path(k, "EnableLUA");
    let consent_raw = reg_val_path(k, "ConsentPromptBehaviorAdmin");
    let secure_desktop_raw = reg_val_path(k, "PromptOnSecureDesktop");
    let filter_admin_raw = reg_val_path(k, "FilterAdministratorToken");

    let enable_lua_json = enable_lua_raw
        .as_ref()
        .map(reg_val_json)
        .unwrap_or_else(|| json!(1));
    let consent_json = consent_raw
        .as_ref()
        .map(reg_val_json)
        .unwrap_or_else(|| json!(5));
    let secure_desktop_json = secure_desktop_raw
        .as_ref()
        .map(reg_val_json)
        .unwrap_or_else(|| json!(1));
    let filter_admin_json = filter_admin_raw
        .as_ref()
        .map(reg_val_json)
        .unwrap_or(Value::Null);

    let enable_zero = enable_lua_raw.as_ref().map(reg_is_zero).unwrap_or(false);
    let consent_zero = consent_raw.as_ref().map(reg_is_zero).unwrap_or(false);

    let consent_display = consent_raw
        .as_ref()
        .map(reg_val_string)
        .unwrap_or_else(|| "5".to_string());
    let secure_desktop_display = secure_desktop_raw
        .as_ref()
        .map(reg_val_string)
        .unwrap_or_else(|| "1".to_string());

    let (prompts_will_block, note) = if enable_zero {
        (
            false,
            "UAC 已完全关闭：带 requireAdministrator 清单的程序会直接以完整令牌启动，不会弹窗"
                .to_string(),
        )
    } else if consent_zero {
        (
            false,
            "ConsentPromptBehaviorAdmin=0：管理员会静默提权，不弹窗（这是为自动化临时改过的常见状态，注意安全影响）"
                .to_string(),
        )
    } else {
        (
            true,
            format!(
                "UAC 会弹提权确认窗（ConsentPromptBehaviorAdmin={}, PromptOnSecureDesktop={}）。远程/无人值守下无法点确认，带 requireAdministrator 的安装器会报“操作已被用户取消”",
                consent_display, secure_desktop_display
            ),
        )
    };

    json!({
        "EnableLUA": enable_lua_json,
        "ConsentPromptBehaviorAdmin": consent_json,
        "PromptOnSecureDesktop": secure_desktop_json,
        "FilterAdministratorToken": filter_admin_json,
        "PendingReboot": false,
        "PromptsWillBlock": prompts_will_block,
        "Note": note,
    })
}

// ============================================================ Capability（DISM API）

#[repr(C)]
struct DismCapabilityInfo {
    name: *const u16,
    state: i32,
}

fn capability_state_name(state: i32) -> String {
    match state {
        0 => "NotPresent".to_string(),
        1 => "UninstallPending".to_string(),
        2 => "Staged".to_string(),
        3 => "Removed".to_string(),
        4 => "Installed".to_string(),
        5 => "InstallPending".to_string(),
        6 => "Superseded".to_string(),
        7 => "PartiallyInstalled".to_string(),
        other => other.to_string(),
    }
}

fn dism_hr_message(hr: i32) -> String {
    let u = hr as u32;
    if u == 0x8007_02E4 {
        return "The requested operation requires elevation.\r\n".to_string();
    }
    if u == 0x8007_0005 {
        return "Access is denied.\r\n".to_string();
    }
    let code = if (u & 0xFFFF_0000) == 0x8007_0000 {
        u & 0xFFFF
    } else {
        u
    };
    let mut msg = format_error(code);
    if msg.is_empty() {
        msg = format!("Exception from HRESULT: 0x{:08X}", u);
    }
    if !msg.ends_with('\n') {
        msg.push_str("\r\n");
    }
    msg
}

unsafe fn pstr_wide(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while *p.add(len) != 0 {
        len += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
}

fn get_capability() -> Value {
    let mut items: Vec<Value> = Vec::new();
    let mut error = String::new();

    type DismInitializeFn = unsafe extern "system" fn(i32, *const u16, *const u16) -> i32;
    type DismOpenSessionFn =
        unsafe extern "system" fn(*const u16, *const u16, *const u16, *mut u32) -> i32;
    type DismGetCapabilityInfoFn = unsafe extern "system" fn(
        u32,
        *const u16,
        *mut *mut DismCapabilityInfo,
        *mut u32,
    ) -> i32;
    type DismCloseSessionFn = unsafe extern "system" fn(u32) -> i32;
    type DismShutdownFn = unsafe extern "system" fn() -> i32;
    type DismDeleteFn = unsafe extern "system" fn(*mut c_void);

    let module = &scm_sys::dynamic::DISMAPI;
    if module.handle() == 0 {
        error = "The term 'Get-WindowsCapability' is not recognized as the name of a cmdlet, function, script file, or operable program.\r\n".to_string();
        return json!({
            "Queried": true,
            "Inferred": false,
            "Error": error,
            "Items": items,
        });
    }

    let init: Option<DismInitializeFn> =
        unsafe { scm_sys::dynamic::sym_as(module, "DismInitialize") };
    let open: Option<DismOpenSessionFn> =
        unsafe { scm_sys::dynamic::sym_as(module, "DismOpenSession") };
    let get_info: Option<DismGetCapabilityInfoFn> =
        unsafe { scm_sys::dynamic::sym_as(module, "DismGetCapabilityInfo") };
    let close_session: Option<DismCloseSessionFn> =
        unsafe { scm_sys::dynamic::sym_as(module, "DismCloseSession") };
    let shutdown: Option<DismShutdownFn> =
        unsafe { scm_sys::dynamic::sym_as(module, "DismShutdown") };
    let delete: Option<DismDeleteFn> =
        unsafe { scm_sys::dynamic::sym_as(module, "DismDelete") };

    if init.is_none() || open.is_none() || get_info.is_none() {
        error = "DISM API 不可用\r\n".to_string();
        return json!({
            "Queried": true,
            "Inferred": false,
            "Error": error,
            "Items": items,
        });
    }

    unsafe {
        let hr = init.unwrap()(0, std::ptr::null(), std::ptr::null());
        if hr < 0 {
            error = dism_hr_message(hr);
        } else {
            let online = to_wide("DISM_{53BFAE52-7480-4C8D-B9C4-0B0BBF0A1C4E}");
            let mut session: u32 = 0;
            let hr_open = open.unwrap()(
                online.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                &mut session,
            );
            if hr_open < 0 {
                error = dism_hr_message(hr_open);
            } else {
                let name_w = to_wide("ServerCore.AppCompatibility~~~~0.0.1.0");
                let mut ptr: *mut DismCapabilityInfo = std::ptr::null_mut();
                let mut count: u32 = 0;
                let hr_get =
                    get_info.unwrap()(session, name_w.as_ptr(), &mut ptr, &mut count);
                if hr_get < 0 {
                    error = dism_hr_message(hr_get);
                } else if !ptr.is_null() && count > 0 {
                    for i in 0..count as usize {
                        let info = &*ptr.add(i);
                        let n = pstr_wide(info.name);
                        if !n.is_empty() {
                            items.push(json!({
                                "Name": n,
                                "State": capability_state_name(info.state),
                            }));
                        }
                    }
                }
                if !ptr.is_null() {
                    if let Some(del) = delete {
                        del(ptr as *mut c_void);
                    }
                }
                if let Some(close) = close_session {
                    close(session);
                }
            }
            if let Some(sd) = shutdown {
                sd();
            }
        }
    }

    json!({
        "Queried": true,
        "Inferred": false,
        "Error": error,
        "Items": items,
    })
}

// ============================================================ WAC（-SkipProbe -Lite）

#[derive(Default, Clone)]
struct WacRegInfo {
    display_name: String,
    version: String,
    install_location: String,
    uninstall: String,
    installer_kind: String,
    inno_setup_version: String,
    inno_language: String,
    inno_mode: String,
}

fn get_wac_registry_info() -> WacRegInfo {
    let mut out = WacRegInfo::default();
    let bases = [
        "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
        "SOFTWARE\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
    ];
    let hk = RegKey::predef(HKEY_LOCAL_MACHINE);
    'outer: for base in bases {
        let root = match hk.open_subkey(base) {
            Ok(r) => r,
            Err(_) => continue,
        };
        for name in root.enum_keys().flatten() {
            let sub = match root.open_subkey(&name) {
                Ok(s) => s,
                Err(_) => continue,
            };
            let display = reg_val_key(&sub, "DisplayName")
                .map(|v| reg_val_string(&v))
                .unwrap_or_default();
            if display.is_empty() || !display.to_lowercase().contains("admin center") {
                continue;
            }
            out.display_name = display;
            out.version = reg_val_key(&sub, "DisplayVersion")
                .map(|v| reg_val_string(&v))
                .unwrap_or_default();
            out.install_location = reg_val_key(&sub, "InstallLocation")
                .map(|v| reg_val_string(&v))
                .unwrap_or_default();
            out.uninstall = reg_val_key(&sub, "UninstallString")
                .map(|v| reg_val_string(&v))
                .unwrap_or_default();
            if let Some(v) = reg_val_key(&sub, "Inno Setup: Setup Version") {
                out.inno_setup_version = reg_val_string(&v);
                out.installer_kind = "Inno".to_string();
            } else {
                out.installer_kind = "Msi".to_string();
            }
            if let Some(v) = reg_val_key(&sub, "Inno Setup: Language") {
                out.inno_language = reg_val_string(&v);
            }
            if let Some(v) = reg_val_key(&sub, "Inno Setup CodeFile: InstallationMode") {
                out.inno_mode = reg_val_string(&v);
            }
            break 'outer;
        }
    }
    out
}

struct WacService {
    name: String,
    state: String,
    value: Value,
}

unsafe fn service_type_text(t: u32) -> &'static str {
    if t & 0x10 != 0 {
        "Own Process"
    } else if t & 0x20 != 0 {
        "Share Process"
    } else if t & 0x1 != 0 {
        "Kernel Driver"
    } else if t & 0x2 != 0 {
        "File System Driver"
    } else if t & 0x4 != 0 {
        "Adapter"
    } else if t & 0x8 != 0 {
        "Recognizer Driver"
    } else {
        "Unknown"
    }
}

fn service_start_mode(t: u32) -> &'static str {
    match t {
        0 => "Boot",
        1 => "System",
        2 => "Auto",
        3 => "Manual",
        4 => "Disabled",
        _ => "Unknown",
    }
}

fn service_error_control(t: u32) -> &'static str {
    match t {
        0 => "Ignore",
        1 => "Normal",
        2 => "Severe",
        3 => "Critical",
        _ => "Unknown",
    }
}

fn service_state_text(t: u32) -> &'static str {
    match t {
        1 => "Stopped",
        2 => "Start Pending",
        3 => "Stop Pending",
        4 => "Running",
        5 => "Continue Pending",
        6 => "Pause Pending",
        7 => "Paused",
        _ => "Unknown",
    }
}

fn list_wac_services() -> Vec<WacService> {
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_MORE_DATA};
    use windows_sys::Win32::System::Services::{
        CloseServiceHandle, EnumServicesStatusExW, OpenSCManagerW, OpenServiceW,
        QueryServiceConfig2W, QueryServiceConfigW, ENUM_SERVICE_STATUS_PROCESSW,
        QUERY_SERVICE_CONFIGW, SC_ENUM_PROCESS_INFO, SC_MANAGER_CONNECT,
        SC_MANAGER_ENUMERATE_SERVICE, SERVICE_CONFIG_DELAYED_AUTO_START_INFO,
        SERVICE_CONFIG_DESCRIPTION, SERVICE_DELAYED_AUTO_START_INFO, SERVICE_DESCRIPTIONW,
        SERVICE_QUERY_CONFIG, SERVICE_QUERY_STATUS, SERVICE_STATE_ALL,
    };

    let mut rows: Vec<WacService> = Vec::new();
    unsafe {
        let scm = OpenSCManagerW(
            std::ptr::null(),
            std::ptr::null(),
            SC_MANAGER_CONNECT | SC_MANAGER_ENUMERATE_SERVICE,
        );
        if scm == 0 {
            return rows;
        }
        let mut resume: u32 = 0;
        loop {
            let mut probe_resume = resume;
            let mut needed: u32 = 0;
            let mut dummy: u32 = 0;
            EnumServicesStatusExW(
                scm,
                SC_ENUM_PROCESS_INFO,
                0x3F,
                SERVICE_STATE_ALL,
                std::ptr::null_mut(),
                0,
                &mut needed,
                &mut dummy,
                &mut probe_resume,
                std::ptr::null(),
            );
            if needed == 0 {
                break;
            }
            let words = (needed as usize + 7) / 8;
            let mut buf = vec![0u64; words];
            let mut needed2: u32 = 0;
            let mut count: u32 = 0;
            let ok = EnumServicesStatusExW(
                scm,
                SC_ENUM_PROCESS_INFO,
                0x3F,
                SERVICE_STATE_ALL,
                buf.as_mut_ptr() as *mut u8,
                (words * 8) as u32,
                &mut needed2,
                &mut count,
                &mut resume,
                std::ptr::null(),
            );
            let err = if ok == 0 { GetLastError() } else { 0 };
            let stride = std::mem::size_of::<ENUM_SERVICE_STATUS_PROCESSW>();
            let base = buf.as_ptr() as *const u8;
            for i in 0..count as usize {
                let e = &*(base.add(i * stride) as *const ENUM_SERVICE_STATUS_PROCESSW);
                let name = pstr_wide(e.lpServiceName);
                if !name.to_lowercase().starts_with("windowsadmincenter") {
                    continue;
                }
                let display = pstr_wide(e.lpDisplayName);
                let st = &e.ServiceStatusProcess;
                let state_num = st.dwCurrentState;
                let state_text = service_state_text(state_num);

                let mut start_type: u32 = 3;
                let mut error_control: u32 = 1;
                let mut service_type: u32 = st.dwServiceType;
                let mut binary_path = String::new();
                let mut start_name = String::new();
                let mut tag_id: u32 = 0;
                let mut description = String::new();
                let mut delayed_auto = false;

                let svc = OpenServiceW(scm, e.lpServiceName, SERVICE_QUERY_CONFIG | SERVICE_QUERY_STATUS);
                if svc != 0 {
                    let mut cneed: u32 = 0;
                    QueryServiceConfigW(svc, std::ptr::null_mut(), 0, &mut cneed);
                    if cneed > 0 {
                        let cwords = (cneed as usize + 7) / 8;
                        let mut cbuf = vec![0u64; cwords];
                        let mut cneed2: u32 = 0;
                        if QueryServiceConfigW(
                            svc,
                            cbuf.as_mut_ptr() as *mut QUERY_SERVICE_CONFIGW,
                            (cwords * 8) as u32,
                            &mut cneed2,
                        ) != 0
                        {
                            let cfg = &*(cbuf.as_ptr() as *const QUERY_SERVICE_CONFIGW);
                            start_type = cfg.dwStartType;
                            error_control = cfg.dwErrorControl;
                            service_type = cfg.dwServiceType;
                            binary_path = pstr_wide(cfg.lpBinaryPathName);
                            start_name = pstr_wide(cfg.lpServiceStartName);
                            tag_id = cfg.dwTagId;
                        }
                    }

                    let mut dneed: u32 = 0;
                    QueryServiceConfig2W(
                        svc,
                        SERVICE_CONFIG_DESCRIPTION,
                        std::ptr::null_mut(),
                        0,
                        &mut dneed,
                    );
                    if dneed > 0 {
                        let dwords = (dneed as usize + 7) / 8;
                        let mut dbuf = vec![0u64; dwords];
                        let mut dneed2: u32 = 0;
                        if QueryServiceConfig2W(
                            svc,
                            SERVICE_CONFIG_DESCRIPTION,
                            dbuf.as_mut_ptr() as *mut u8,
                            (dwords * 8) as u32,
                            &mut dneed2,
                        ) != 0
                        {
                            let desc = &*(dbuf.as_ptr() as *const SERVICE_DESCRIPTIONW);
                            description = pstr_wide(desc.lpDescription);
                        }
                    }

                    let mut delayed_info: SERVICE_DELAYED_AUTO_START_INFO =
                        std::mem::zeroed();
                    let mut info_needed: u32 = 0;
                    if QueryServiceConfig2W(
                        svc,
                        SERVICE_CONFIG_DELAYED_AUTO_START_INFO,
                        &mut delayed_info as *mut _ as *mut u8,
                        std::mem::size_of::<SERVICE_DELAYED_AUTO_START_INFO>() as u32,
                        &mut info_needed,
                    ) != 0
                    {
                        delayed_auto = delayed_info.fDelayedAutostart != 0;
                    }
                    CloseServiceHandle(svc);
                }

                let started = state_num == 4;
                let accept_stop = (st.dwControlsAccepted & 1) != 0;
                let accept_pause = (st.dwControlsAccepted & 2) != 0;
                let desktop_interact = (service_type & 0x100) != 0;

                let value = json!({
                    "Caption": display,
                    "Description": description,
                    "InstallDate": Value::Null,
                    "Name": name,
                    "Status": "OK",
                    "CreationClassName": "Win32_Service",
                    "Started": started,
                    "StartMode": service_start_mode(start_type),
                    "SystemCreationClassName": "Win32_ComputerSystem",
                    "SystemName": computer_name(),
                    "AcceptPause": accept_pause,
                    "AcceptStop": accept_stop,
                    "DesktopInteract": desktop_interact,
                    "DisplayName": display,
                    "ErrorControl": service_error_control(error_control),
                    "ExitCode": st.dwWin32ExitCode,
                    "PathName": binary_path,
                    "ServiceSpecificExitCode": st.dwServiceSpecificExitCode,
                    "ServiceType": service_type_text(service_type),
                    "StartName": start_name,
                    "State": state_text,
                    "TagId": tag_id,
                    "CheckPoint": st.dwCheckPoint,
                    "DelayedAutoStart": delayed_auto,
                    "ProcessId": st.dwProcessId,
                    "WaitHint": st.dwWaitHint,
                    "PSComputerName": Value::Null,
                });
                rows.push(WacService {
                    name,
                    state: state_text.to_string(),
                    value,
                });
            }
            if ok != 0 {
                break;
            }
            if err == ERROR_MORE_DATA {
                continue;
            }
            break;
        }
        CloseServiceHandle(scm);
    }
    rows
}

fn read_wac_appsettings() -> Option<Value> {
    let pf = std::env::var("ProgramFiles").unwrap_or_else(|_| "C:\\Program Files".to_string());
    let p = Path::new(&pf)
        .join("WindowsAdminCenter")
        .join("Service")
        .join("appsettings.json");
    let bytes = std::fs::read(p).ok()?;
    let bytes = if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        &bytes[3..]
    } else {
        &bytes[..]
    };
    let text = String::from_utf8_lossy(bytes);
    serde_json::from_str::<Value>(&text).ok()
}

fn json_truthy_string(v: &Value) -> String {
    match v {
        Value::String(s) => {
            if s.is_empty() {
                String::new()
            } else {
                s.clone()
            }
        }
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        _ => String::new(),
    }
}

fn parse_port_from_url(u: &str) -> Option<i32> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r":(\d+)").unwrap());
    let caps = re.captures(u)?;
    caps.get(1)?.as_str().parse::<i32>().ok()
}

fn wac_port_from_config(cfg: &Option<Value>) -> i32 {
    let mut port = 443;
    if let Some(j) = cfg {
        let mut u = String::new();
        if let Some(eps) = j
            .get("Kestrel")
            .and_then(|k| k.get("Endpoints"))
            .and_then(|e| e.as_object())
        {
            for (_key, ep) in eps {
                if let Some(url) = ep.get("Url") {
                    let s = json_truthy_string(url);
                    if !s.is_empty() {
                        u = s;
                        break;
                    }
                }
            }
        }
        if u.is_empty() {
            if let Some(first) = j
                .get("WindowsAdminCenter")
                .and_then(|w| w.get("Http"))
                .and_then(|h| h.get("HttpSysUrls"))
                .and_then(|a| a.as_array())
                .and_then(|a| a.first())
            {
                u = json_truthy_string(first);
            }
        }
        if !u.is_empty() {
            if let Some(p) = parse_port_from_url(&u) {
                port = p;
            }
        }
    }
    port
}

fn wac_fqdn_from_config(cfg: &Option<Value>) -> String {
    if let Some(j) = cfg {
        if let Some(v) = j
            .get("WindowsAdminCenter")
            .and_then(|w| w.get("Http"))
            .and_then(|h| h.get("EndpointFqdn"))
        {
            let s = json_truthy_string(v);
            if !s.is_empty() {
                return s;
            }
        }
    }
    computer_name()
}

fn get_wac_status() -> Value {
    let reg = get_wac_registry_info();
    let services = list_wac_services();
    let main = services
        .iter()
        .find(|s| s.name.eq_ignore_ascii_case("WindowsAdminCenter"));
    let service_name = main.map(|s| s.name.clone()).unwrap_or_default();
    let service_state = main.map(|s| s.state.clone()).unwrap_or_default();
    let servicing = service_state == "Running";

    let cfg = read_wac_appsettings();
    let port = wac_port_from_config(&cfg);
    let fqdn = wac_fqdn_from_config(&cfg);

    let services_json: Vec<Value> = services.into_iter().map(|s| s.value).collect();
    let url_local = format!("https://127.0.0.1:{}/shell/", port);
    let url_host = format!("https://{}:{}/shell/", fqdn, port);

    json!({
        "Installed": !reg.display_name.is_empty(),
        "Version": reg.version,
        "InstallerKind": reg.installer_kind,
        "InnoVersion": reg.inno_setup_version,
        "InstallMode": reg.inno_mode,
        "Language": reg.inno_language,
        "InstallPath": reg.install_location,
        "Uninstall": reg.uninstall,
        "Services": services_json,
        "ServiceName": service_name,
        "ServiceState": service_state,
        "Servicing": servicing,
        "Port": port,
        "PortOwner": "",
        "EndpointFqdn": fqdn,
        "CertSubject": "",
        "CertThumb": "",
        "CertNotAfter": Value::Null,
        "FirewallRules": [],
        "Probe": Value::Null,
        "UrlLocal": url_local,
        "UrlIp": "",
        "UrlHost": url_host,
    })
}
