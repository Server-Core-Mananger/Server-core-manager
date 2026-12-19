//! 运行库管理（对应 gui\Run-GuiReadyRuntime.ps1 与 lib\GuiReady.Runtime.ps1）
//!
//! 模式：list / probe / install / switch / remove / path
//! 不启动 PowerShell / curl：
//!   - 版本清单、目录布局、机器 PATH 与 PowerShell 版保持一致；
//!   - junction 通过 FSCTL_SET_REPARSE_POINT 直接创建；
//!   - 下载 / 联网校验走 WinHTTP；
//!   - 解压走 zip crate，版本探测调用目标 exe（scm_sys::process::run）。

use std::collections::HashSet;
use std::ffi::c_void;
use std::fs;
use std::io::Write;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use regex::Regex;
use serde_json::{json, Value};

use crate::ctx::{
    arg_bool, ensure_dir, now_roundtrip, write_text_utf8_no_bom, Ctx,
};
use scm_sys::process::run;
use scm_sys::time::LocalDateTime;
use scm_sys::{from_wide, to_wide};

// ---------------------------------------------------------------- 清单

struct VersionMeta {
    version: &'static str,
    size: &'static str,
    url: &'static str,
    mirrors: &'static [&'static str],
}

struct RuntimeEntry {
    id: &'static str,
    name: &'static str,
    category: &'static str,
    exe: &'static str,
    probe: &'static str,
    path_sub: &'static str,
    note: &'static str,
    versions: &'static [VersionMeta],
}

const CATALOG: &[RuntimeEntry] = &[
    RuntimeEntry {
        id: "node",
        name: "Node.js",
        category: "语言运行时",
        exe: "node.exe",
        probe: "-v",
        path_sub: "",
        note: "前端 / 脚本工具链的底座；装完直接 node -v、npm -v。",
        versions: &[
            VersionMeta {
                version: "22.11.0",
                size: "约 30 MB",
                url: "https://nodejs.org/dist/v22.11.0/node-v22.11.0-win-x64.zip",
                mirrors: &["https://npmmirror.com/mirrors/node/v22.11.0/node-v22.11.0-win-x64.zip"],
            },
            VersionMeta {
                version: "20.18.1",
                size: "约 28 MB",
                url: "https://nodejs.org/dist/v20.18.1/node-v20.18.1-win-x64.zip",
                mirrors: &["https://npmmirror.com/mirrors/node/v20.18.1/node-v20.18.1-win-x64.zip"],
            },
        ],
    },
    RuntimeEntry {
        id: "python",
        name: "Python",
        category: "语言运行时",
        exe: "python.exe",
        probe: "--version",
        path_sub: "",
        note: "官方 embed 版（不带 pip / Tcl）；site-packages 已打开，装包用 get-pip.py 或改用完整安装包。",
        versions: &[
            VersionMeta {
                version: "3.12.7",
                size: "约 11 MB",
                url: "https://www.python.org/ftp/python/3.12.7/python-3.12.7-embed-amd64.zip",
                mirrors: &["https://mirrors.huaweicloud.com/python/3.12.7/python-3.12.7-embed-amd64.zip"],
            },
            VersionMeta {
                version: "3.11.9",
                size: "约 10 MB",
                url: "https://www.python.org/ftp/python/3.11.9/python-3.11.9-embed-amd64.zip",
                mirrors: &["https://mirrors.huaweicloud.com/python/3.11.9/python-3.11.9-embed-amd64.zip"],
            },
        ],
    },
    RuntimeEntry {
        id: "go",
        name: "Go",
        category: "语言运行时",
        exe: "go.exe",
        probe: "version",
        path_sub: "bin",
        note: "解压即用；GOPATH 默认在用户目录，无需额外配置。",
        versions: &[
            VersionMeta {
                version: "1.23.4",
                size: "约 70 MB",
                url: "https://go.dev/dl/go1.23.4.windows-amd64.zip",
                mirrors: &["https://mirrors.aliyun.com/golang/go1.23.4.windows-amd64.zip"],
            },
            VersionMeta {
                version: "1.22.10",
                size: "约 68 MB",
                url: "https://go.dev/dl/go1.22.10.windows-amd64.zip",
                mirrors: &["https://mirrors.aliyun.com/golang/go1.22.10.windows-amd64.zip"],
            },
        ],
    },
    RuntimeEntry {
        id: "java",
        name: "Java (Temurin)",
        category: "语言运行时",
        exe: "java.exe",
        probe: "-version",
        path_sub: "bin",
        note: "Eclipse Temurin JDK；java -version 输出在 stderr，属正常现象。",
        versions: &[
            VersionMeta {
                version: "21.0.5",
                size: "约 190 MB",
                url: "https://github.com/adoptium/temurin21-binaries/releases/download/jdk-21.0.5%2B11/OpenJDK21U-jdk_x64_windows_hotspot_21.0.5_11.zip",
                mirrors: &[],
            },
            VersionMeta {
                version: "17.0.13",
                size: "约 180 MB",
                url: "https://github.com/adoptium/temurin17-binaries/releases/download/jdk-17.0.13%2B11/OpenJDK17U-jdk_x64_windows_hotspot_17.0.13_11.zip",
                mirrors: &[],
            },
        ],
    },
    RuntimeEntry {
        id: "php",
        name: "PHP",
        category: "语言运行时",
        exe: "php.exe",
        probe: "-v",
        path_sub: "",
        note: "NTS 线程安全版；依赖 VC++ 2015-2022 x64 运行库（环境补全页可装）。",
        versions: &[VersionMeta {
            version: "8.1.34",
            size: "约 30 MB",
            url: "https://windows.php.net/downloads/releases/php-8.1.34-nts-Win32-vs16-x64.zip",
            mirrors: &[],
        }],
    },
    RuntimeEntry {
        id: "bun",
        name: "Bun",
        category: "语言运行时",
        exe: "bun.exe",
        probe: "-v",
        path_sub: "",
        note: "单文件 JS 运行时（含包管理器）；Server Core 上无需额外依赖。",
        versions: &[VersionMeta {
            version: "1.1.38",
            size: "约 90 MB",
            url: "https://github.com/oven-sh/bun/releases/download/bun-v1.1.38/bun-windows-x64.zip",
            mirrors: &[],
        }],
    },
];

// ---------------------------------------------------------------- 入口与封套

pub fn handle(mode: &str, args: &Value, ctx: &Ctx) -> Option<Value> {
    let lower = mode.to_ascii_lowercase();
    let res: Result<Value, String> = match lower.as_str() {
        "list" => runtime_list_mode(mode, args, ctx, false),
        "probe" => runtime_list_mode(mode, args, ctx, true),
        "install" => runtime_install_mode(mode, args, ctx),
        "switch" => runtime_switch_mode(mode, args, ctx),
        "remove" => runtime_remove_mode(mode, args, ctx),
        "path" => runtime_path_mode(mode, ctx),
        _ => Err(format!("unknown mode: {}", mode)),
    };
    Some(match res {
        Ok(v) => v,
        Err(msg) => err_envelope(mode, &msg),
    })
}

fn ok_envelope(mode: &str, data: Value, items: Vec<Value>) -> Value {
    json!({
        "Mode": mode,
        "Stamp": now_roundtrip(),
        "Error": "",
        "Data": data,
        "Items": items,
    })
}

fn err_envelope(mode: &str, msg: &str) -> Value {
    json!({
        "Mode": mode,
        "Stamp": now_roundtrip(),
        "Error": msg,
        "Data": Value::Null,
        "Items": [],
    })
}

fn write_log(ctx: &Ctx, message: &str, level: &str) {
    let now = LocalDateTime::now();
    let dir = ctx.logs_dir();
    let _ = ensure_dir(&dir);
    let path = dir.join("gui-runtime.log");
    let line = format!(
        "[{:02}:{:02}:{:02}] [{}] {}\r\n",
        now.hour, now.minute, now.second, level, message
    );
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = f.write_all(line.as_bytes());
    }
}

// ---------------------------------------------------------------- 路径与小工具

fn system_root() -> String {
    std::env::var("SystemRoot")
        .or_else(|_| std::env::var("windir"))
        .unwrap_or_else(|_| "C:\\Windows".to_string())
}

fn get_full_path_name(input: &str) -> Option<String> {
    use windows_sys::Win32::Storage::FileSystem::GetFullPathNameW;
    let w = to_wide(&input.replace('/', "\\"));
    unsafe {
        let needed = GetFullPathNameW(w.as_ptr(), 0, std::ptr::null_mut(), std::ptr::null_mut());
        if needed == 0 {
            return None;
        }
        let mut buf = vec![0u16; needed as usize + 1];
        let n = GetFullPathNameW(
            w.as_ptr(),
            buf.len() as u32,
            buf.as_mut_ptr(),
            std::ptr::null_mut(),
        );
        if n == 0 {
            return None;
        }
        Some(from_wide(&buf))
    }
}

fn runtime_root(ctx: &Ctx) -> PathBuf {
    if let Ok(v) = std::env::var("SCM_RUNTIME_ROOT") {
        if !v.is_empty() {
            return match get_full_path_name(&v) {
                Some(full) => PathBuf::from(full),
                None => PathBuf::from(v),
            };
        }
    }
    ctx.root.join("runtimes")
}

fn ps_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Bool(b) => {
            if *b {
                "True".to_string()
            } else {
                "False".to_string()
            }
        }
        Value::Number(n) => n.to_string(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// PowerShell 的真值判断 + [string] 转换（ArgsFile 里的 Id / Lang / Version / Url）
fn ps_truthy_string(v: Option<&Value>) -> Option<String> {
    match v {
        None | Some(Value::Null) => None,
        Some(Value::Bool(b)) => {
            if *b {
                Some("True".to_string())
            } else {
                None
            }
        }
        Some(Value::Number(n)) => {
            let f = n.as_f64().unwrap_or(0.0);
            if f == 0.0 {
                None
            } else {
                Some(ps_string(v.unwrap()))
            }
        }
        Some(Value::String(s)) => {
            if s.is_empty() {
                None
            } else {
                Some(s.clone())
            }
        }
        Some(Value::Array(a)) => {
            if a.is_empty() {
                None
            } else {
                Some(
                    a.iter()
                        .map(ps_string)
                        .collect::<Vec<String>>()
                        .join(" "),
                )
            }
        }
        Some(Value::Object(o)) => {
            if o.is_empty() {
                None
            } else {
                Some("@{}".to_string())
            }
        }
    }
}

// ---------------------------------------------------------------- 版本目录与 junction

fn version_sort_key(v: &str) -> String {
    let re = Regex::new(r"^(\d+)(?:\.(\d+))?(?:\.(\d+))?").unwrap();
    match re.captures(v) {
        Some(c) => {
            let g = |i: usize| -> i64 {
                c.get(i)
                    .map(|m| m.as_str().parse::<i64>().unwrap_or(0))
                    .unwrap_or(0)
            };
            format!("{:04}{:04}{:04}", g(1), g(2), g(3))
        }
        None => "000000000".to_string(),
    }
}

fn installed_versions(root: &Path, id: &str) -> Vec<String> {
    let dir = root.join(id);
    let mut list: Vec<String> = Vec::new();
    if let Ok(rd) = fs::read_dir(&dir) {
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().into_owned();
            if name.eq_ignore_ascii_case("current") {
                continue;
            }
            let md = match ent.metadata() {
                Ok(m) => m,
                Err(_) => continue,
            };
            if !md.is_dir() {
                continue;
            }
            if (md.file_attributes() & 0x400) != 0 {
                continue; // ReparsePoint
            }
            list.push(name);
        }
    }
    list.sort_by(|a, b| version_sort_key(b).cmp(&version_sort_key(a)));
    list
}

fn normalize_link_target(raw: &str) -> String {
    let mut s = raw.to_string();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        s = format!(r"\\{}", rest);
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        s = rest.to_string();
    } else if let Some(rest) = s.strip_prefix(r"\??\") {
        s = rest.to_string();
    }
    s
}

fn link_target(link: &Path) -> String {
    match fs::read_link(link) {
        Ok(p) => normalize_link_target(&p.to_string_lossy()),
        Err(_) => String::new(),
    }
}

fn current_version(root: &Path, id: &str) -> String {
    let link = root.join(id).join("current");
    if !link.exists() {
        return String::new();
    }
    let target = link_target(&link);
    if target.is_empty() {
        return String::new();
    }
    let trimmed = target.trim_end_matches('\\');
    match trimmed.rsplit(|c| c == '\\' || c == '/').next() {
        Some(leaf) => leaf.to_string(),
        None => String::new(),
    }
}

fn path_entry(entry: &RuntimeEntry, root: &Path) -> PathBuf {
    let link = root.join(entry.id).join("current");
    if entry.path_sub.is_empty() {
        link
    } else {
        link.join(entry.path_sub)
    }
}

fn expand_env_vars(input: &str) -> String {
    use windows_sys::Win32::System::Environment::ExpandEnvironmentStringsW;
    if !input.contains('%') {
        return input.to_string();
    }
    let w = to_wide(input);
    unsafe {
        let n = ExpandEnvironmentStringsW(w.as_ptr(), std::ptr::null_mut(), 0);
        if n == 0 {
            return input.to_string();
        }
        let mut buf = vec![0u16; n as usize + 1];
        let n2 = ExpandEnvironmentStringsW(w.as_ptr(), buf.as_mut_ptr(), buf.len() as u32);
        if n2 == 0 {
            return input.to_string();
        }
        from_wide(&buf)
    }
}

fn read_machine_path() -> String {
    use winreg::enums::{HKEY_LOCAL_MACHINE, REG_EXPAND_SZ};
    use winreg::RegKey;
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let key = match hklm.open_subkey("SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Environment") {
        Ok(k) => k,
        Err(_) => return String::new(),
    };
    let raw = match key.get_raw_value("Path") {
        Ok(v) => v,
        Err(_) => return String::new(),
    };
    let wide: Vec<u16> = raw
        .bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let s = from_wide(&wide);
    if raw.vtype == REG_EXPAND_SZ {
        expand_env_vars(&s)
    } else {
        s
    }
}

fn write_machine_path(new_value: &str) -> Result<(), String> {
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_SET_VALUE, REG_EXPAND_SZ, REG_SZ};
    use winreg::RegKey;
    use winreg::RegValue;
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let key = hklm
        .open_subkey_with_flags(
            "SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Environment",
            KEY_SET_VALUE,
        )
        .map_err(|e| e.to_string())?;
    let vtype = match key.get_raw_value("Path") {
        Ok(v) if v.vtype == REG_SZ || v.vtype == REG_EXPAND_SZ => v.vtype,
        _ => {
            if new_value.contains('%') {
                REG_EXPAND_SZ
            } else {
                REG_SZ
            }
        }
    };
    let mut w: Vec<u16> = new_value.encode_utf16().collect();
    w.push(0);
    let mut bytes = Vec::with_capacity(w.len() * 2);
    for u in w {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    key.set_raw_value("Path", &RegValue { bytes, vtype })
        .map_err(|e| e.to_string())?;
    drop(key);

    // 广播 WM_SETTINGCHANGE（与 .NET SetEnvironmentVariable 一致）
    use windows_sys::Win32::UI::WindowsAndMessaging::SendMessageTimeoutW;
    let env_w = to_wide("Environment");
    let mut result: usize = 0;
    unsafe {
        SendMessageTimeoutW(
            0xFFFFusize as isize, // HWND_BROADCAST
            0x001A,               // WM_SETTINGCHANGE
            0,
            env_w.as_ptr() as isize,
            0x0002, // SMTO_ABORTIFHUNG
            5000,
            &mut result,
        );
    }
    Ok(())
}

// junction 创建 / 删除

fn create_junction(link: &Path, target: &Path) -> Result<(), String> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateDirectoryW, CreateFileW, RemoveDirectoryW,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;

    const FSCTL_SET_REPARSE_POINT: u32 = 0x000900A4;
    const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA0000003;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const OPEN_EXISTING: u32 = 3;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

    let target_str = target.to_string_lossy().into_owned();
    if let Some(parent) = link.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let link_w = to_wide(&link.to_string_lossy());
    let created = unsafe { CreateDirectoryW(link_w.as_ptr(), std::ptr::null()) };
    if created == 0 {
        return Err(format!("创建 junction 失败：{}", link.display()));
    }
    let cleanup = || {
        unsafe {
            RemoveDirectoryW(link_w.as_ptr());
        }
    };
    let handle = unsafe {
        CreateFileW(
            link_w.as_ptr(),
            GENERIC_WRITE,
            0,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            0,
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        cleanup();
        return Err(format!("创建 junction 失败：{}", link.display()));
    }

    let sub: Vec<u16> = format!(r"\??\{}", target_str).encode_utf16().collect();
    let print: Vec<u16> = target_str.encode_utf16().collect();
    let sub_bytes = sub.len() * 2;
    let print_bytes = print.len() * 2;
    let data_len = 8 + sub_bytes + 2 + print_bytes + 2;
    let mut buf: Vec<u8> = Vec::with_capacity(8 + data_len);
    buf.extend_from_slice(&IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());
    buf.extend_from_slice(&(data_len as u16).to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes()); // Reserved
    buf.extend_from_slice(&0u16.to_le_bytes()); // SubstituteNameOffset
    buf.extend_from_slice(&(sub_bytes as u16).to_le_bytes());
    buf.extend_from_slice(&((sub_bytes + 2) as u16).to_le_bytes()); // PrintNameOffset
    buf.extend_from_slice(&(print_bytes as u16).to_le_bytes());
    for u in sub {
        buf.extend_from_slice(&u.to_le_bytes());
    }
    buf.extend_from_slice(&0u16.to_le_bytes());
    for u in print {
        buf.extend_from_slice(&u.to_le_bytes());
    }
    buf.extend_from_slice(&0u16.to_le_bytes());

    let mut returned: u32 = 0;
    let ok = unsafe {
        DeviceIoControl(
            handle,
            FSCTL_SET_REPARSE_POINT,
            buf.as_ptr() as *const c_void,
            buf.len() as u32,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    unsafe {
        CloseHandle(handle);
    }
    if ok == 0 {
        cleanup();
        return Err(format!("创建 junction 失败：{}", link.display()));
    }
    Ok(())
}

fn link_exists(link: &Path) -> bool {
    use windows_sys::Win32::Storage::FileSystem::{GetFileAttributesW, INVALID_FILE_ATTRIBUTES};
    let w = to_wide(&link.to_string_lossy());
    unsafe { GetFileAttributesW(w.as_ptr()) != INVALID_FILE_ATTRIBUTES }
}

fn remove_link(link: &Path) -> Result<(), String> {
    use windows_sys::Win32::Storage::FileSystem::RemoveDirectoryW;
    if !link_exists(link) {
        return Ok(());
    }
    let w = to_wide(&link.to_string_lossy());
    // RemoveDirectoryW 对目录 junction 只摘链接本身，不跟入目标目录
    let ok = unsafe { RemoveDirectoryW(w.as_ptr()) };
    if ok != 0 {
        return Ok(());
    }
    let md = fs::symlink_metadata(link).map_err(|e| e.to_string())?;
    let is_reparse = (md.file_attributes() & 0x400) != 0;
    if is_reparse {
        // 再试一次普通 remove_dir（同样不递归）
        fs::remove_dir(link).map_err(|e| e.to_string())?;
        return Ok(());
    }
    if md.is_dir() {
        remove_tree(link)?;
    } else {
        fs::remove_file(link).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn new_link(link: &Path, target: &Path) -> Result<(), String> {
    remove_link(link)?;
    if let Some(parent) = link.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    create_junction(link, target).map_err(|_| format!("创建 junction 失败：{}", link.display()))
}

fn clear_readonly(path: &Path) {
    use windows_sys::Win32::Storage::FileSystem::{GetFileAttributesW, SetFileAttributesW};
    let w = to_wide(&path.to_string_lossy());
    unsafe {
        let attrs = GetFileAttributesW(w.as_ptr());
        if attrs != 0xFFFF_FFFF && (attrs & 0x1) != 0 {
            SetFileAttributesW(w.as_ptr(), attrs & !0x1);
        }
    }
}

fn remove_tree(path: &Path) -> Result<(), String> {
    if !path.exists() {
        return Ok(());
    }
    let md = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) => return Err(e.to_string()),
    };
    if md.is_dir() && (md.file_attributes() & 0x400) != 0 {
        return remove_link(path);
    }
    clear_readonly(path);
    if let Ok(rd) = fs::read_dir(path) {
        for ent in rd.flatten() {
            let p = ent.path();
            let cm = match fs::symlink_metadata(&p) {
                Ok(m) => m,
                Err(_) => continue,
            };
            if cm.is_dir() && (cm.file_attributes() & 0x400) == 0 {
                let _ = remove_tree(&p);
            } else {
                clear_readonly(&p);
                let _ = fs::remove_file(&p);
            }
        }
    }
    fs::remove_dir(path).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------- 探测 exe / PATH

fn invoke_exe(exe_path: &str, probe_args: &str) -> String {
    if exe_path.is_empty() || !Path::new(exe_path).exists() {
        return String::new();
    }
    let out = run(exe_path, &[probe_args], None, 8000);
    if out.timed_out || out.code.is_none() {
        return String::new();
    }
    let text = if !out.stdout.is_empty() {
        out.stdout
    } else {
        out.stderr
    };
    for raw in text.split('\n') {
        let line = raw.trim_end_matches('\r');
        if !line.trim().is_empty() {
            return line.trim().to_string();
        }
    }
    String::new()
}

fn find_in_path(exe: &str) -> Option<String> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let p = dir.join(exe);
        if p.is_file() {
            return Some(p.to_string_lossy().into_owned());
        }
    }
    None
}

fn detect_runtime(entry: &RuntimeEntry, root: &Path) -> String {
    let cur = root.join(entry.id).join("current");
    let cand = if entry.path_sub.is_empty() {
        cur
    } else {
        cur.join(entry.path_sub)
    };
    let probe_path = cand.join(entry.exe);
    if probe_path.exists() {
        return invoke_exe(&probe_path.to_string_lossy(), entry.probe);
    }
    if let Some(found) = find_in_path(entry.exe) {
        return invoke_exe(&found, entry.probe);
    }
    String::new()
}

fn on_machine_path(entry: &RuntimeEntry, root: &Path) -> bool {
    let want = path_entry(entry, root)
        .to_string_lossy()
        .trim_end_matches('\\')
        .to_lowercase();
    let machine = read_machine_path();
    for p in machine.split(';') {
        if p.trim().trim_end_matches('\\').to_lowercase() == want {
            return true;
        }
    }
    false
}

// ---------------------------------------------------------------- WinHTTP（探测 / 下载）

#[allow(non_snake_case)]
mod winhttp_ffi {
    use std::ffi::c_void;

    #[link(name = "winhttp")]
    extern "system" {
        pub fn WinHttpOpen(
            pszAgentW: *const u16,
            dwAccessType: u32,
            pszProxyW: *const u16,
            pszProxyBypassW: *const u16,
            dwFlags: u32,
        ) -> *mut c_void;
        pub fn WinHttpConnect(
            hSession: *mut c_void,
            pswzServerName: *const u16,
            nServerPort: u16,
            dwReserved: u32,
        ) -> *mut c_void;
        pub fn WinHttpOpenRequest(
            hConnect: *mut c_void,
            pwszVerb: *const u16,
            pwszObjectName: *const u16,
            pwszVersion: *const u16,
            pwszReferrer: *const u16,
            ppwszAcceptTypes: *const *const u16,
            dwFlags: u32,
        ) -> *mut c_void;
        pub fn WinHttpSetTimeouts(
            hInternet: *mut c_void,
            nResolveTimeout: i32,
            nConnectTimeout: i32,
            nSendTimeout: i32,
            nReceiveTimeout: i32,
        ) -> i32;
        pub fn WinHttpSendRequest(
            hRequest: *mut c_void,
            lpszHeaders: *const u16,
            dwHeadersLength: u32,
            lpOptional: *const c_void,
            dwOptionalLength: u32,
            dwTotalLength: u32,
            dwContext: usize,
        ) -> i32;
        pub fn WinHttpReceiveResponse(hRequest: *mut c_void, lpReserved: *mut c_void) -> i32;
        pub fn WinHttpQueryHeaders(
            hRequest: *mut c_void,
            dwInfoLevel: u32,
            pwszName: *const u16,
            lpBuffer: *mut c_void,
            lpdwBufferLength: *mut u32,
            lpdwIndex: *mut u32,
        ) -> i32;
        pub fn WinHttpReadData(
            hRequest: *mut c_void,
            lpBuffer: *mut c_void,
            dwNumberOfBytesToRead: u32,
            lpdwNumberOfBytesRead: *mut u32,
        ) -> i32;
        pub fn WinHttpCloseHandle(hInternet: *mut c_void) -> i32;
    }
}

struct WinHttpHandle(*mut c_void);
impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                winhttp_ffi::WinHttpCloseHandle(self.0);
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

fn resolve_location(current: &str, loc: &str) -> String {
    let loc = loc.trim();
    if loc.starts_with("http://") || loc.starts_with("https://") {
        return loc.to_string();
    }
    let secure = current.to_ascii_lowercase().starts_with("https://");
    let scheme = if secure { "https" } else { "http" };
    let no_scheme = current.splitn(2, "://").nth(1).unwrap_or("");
    let authority = no_scheme.split('/').next().unwrap_or("");
    if let Some(rest) = loc.strip_prefix("//") {
        return format!("{}://{}", scheme, rest);
    }
    if loc.starts_with('/') {
        return format!("{}://{}{}", scheme, authority, loc);
    }
    let base_path = match no_scheme.find('/') {
        Some(idx) => &no_scheme[idx..],
        None => "/",
    };
    let dir = match base_path.rfind('/') {
        Some(idx) => &base_path[..=idx],
        None => "/",
    };
    format!("{}://{}{}{}", scheme, authority, dir, loc)
}

fn query_header_string(req: *mut c_void, level: u32) -> String {
    let mut len: u32 = 0;
    unsafe {
        winhttp_ffi::WinHttpQueryHeaders(
            req,
            level,
            std::ptr::null(),
            std::ptr::null_mut(),
            &mut len,
            std::ptr::null_mut(),
        );
    }
    if len == 0 {
        return String::new();
    }
    let mut buf = vec![0u16; (len as usize) / 2 + 2];
    let mut len2 = (buf.len() * 2) as u32;
    let ok = unsafe {
        winhttp_ffi::WinHttpQueryHeaders(
            req,
            level,
            std::ptr::null(),
            buf.as_mut_ptr() as *mut c_void,
            &mut len2,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return String::new();
    }
    from_wide(&buf)
}

fn query_status_code(req: *mut c_void) -> u32 {
    let mut status: u32 = 0;
    let mut len: u32 = std::mem::size_of::<u32>() as u32;
    let ok = unsafe {
        winhttp_ffi::WinHttpQueryHeaders(
            req,
            0x2000_0000 | 19, // WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER
            std::ptr::null(),
            &mut status as *mut u32 as *mut c_void,
            &mut len,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        0
    } else {
        status
    }
}

fn open_http_request(url: &str, verb: &str, receive_timeout_ms: i32) -> Result<(WinHttpHandle, WinHttpHandle, WinHttpHandle), String> {
    let parsed = parse_url(url)?;
    let agent = to_wide("SCM-Runtime/1.0");
    let session_raw = unsafe {
        winhttp_ffi::WinHttpOpen(agent.as_ptr(), 0, std::ptr::null(), std::ptr::null(), 0)
    };
    if session_raw.is_null() {
        return Err(format!("无法初始化 HTTP 会话：{}", scm_sys::last_error_message()));
    }
    let session = WinHttpHandle(session_raw);
    unsafe {
        winhttp_ffi::WinHttpSetTimeouts(session.0, 20000, 20000, 20000, receive_timeout_ms);
    }
    let host_w = to_wide(&parsed.host);
    let conn_raw = unsafe {
        winhttp_ffi::WinHttpConnect(session.0, host_w.as_ptr(), parsed.port, 0)
    };
    if conn_raw.is_null() {
        return Err(format!("无法连接主机 {}：{}", parsed.host, scm_sys::last_error_message()));
    }
    let conn = WinHttpHandle(conn_raw);
    let verb_w = to_wide(verb);
    let path_w = to_wide(&parsed.path);
    let flags = if parsed.secure { 0x0080_0000 } else { 0 };
    let req_raw = unsafe {
        winhttp_ffi::WinHttpOpenRequest(
            conn.0,
            verb_w.as_ptr(),
            path_w.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            flags,
        )
    };
    if req_raw.is_null() {
        return Err(format!("无法创建 HTTP 请求：{}", scm_sys::last_error_message()));
    }
    let req = WinHttpHandle(req_raw);
    let ok = unsafe {
        winhttp_ffi::WinHttpSendRequest(
            req.0,
            std::ptr::null(),
            0,
            std::ptr::null(),
            0,
            0,
            0,
        )
    };
    if ok == 0 {
        return Err(format!("发送 HTTP 请求失败：{}", scm_sys::last_error_message()));
    }
    let ok = unsafe { winhttp_ffi::WinHttpReceiveResponse(req.0, std::ptr::null_mut()) };
    if ok == 0 {
        return Err(format!("接收 HTTP 响应失败：{}", scm_sys::last_error_message()));
    }
    Ok((session, conn, req))
}

fn http_head_once(url: &str) -> Result<u32, ()> {
    let mut current = url.to_string();
    for _ in 0..10 {
        let (session, conn, req) = open_http_request(&current, "HEAD", 20000).map_err(|_| ())?;
        let status = query_status_code(req.0);
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let loc = query_header_string(req.0, 33); // WINHTTP_QUERY_LOCATION
            drop(req);
            drop(conn);
            drop(session);
            if loc.is_empty() {
                return Ok(status);
            }
            current = resolve_location(&current, &loc);
            continue;
        }
        return Ok(status);
    }
    Ok(0)
}

fn http_head_status(url: &str) -> u32 {
    match http_head_once(url) {
        Ok(code) => code,
        Err(_) => 0,
    }
}

fn download_url(url: &str) -> String {
    let tuna = std::env::var("SCM_MIRROR_TUNA")
        .unwrap_or_else(|_| "https://mirrors.tuna.tsinghua.edu.cn".to_string())
        .trim_end_matches('/')
        .to_string();
    if let Some(rest) =
        url.strip_prefix("https://github.com/PowerShell/PowerShell/releases/download/")
    {
        if let Some(idx) = rest.find('/') {
            let tag = &rest[..idx];
            let file = &rest[idx + 1..];
            if !tag.is_empty() && !file.is_empty() {
                return format!(
                    "{}/github-release/PowerShell/PowerShell/{}/{}",
                    tuna, tag, file
                );
            }
        }
    }
    let gh = std::env::var("SCM_MIRROR_GITHUB")
        .unwrap_or_default()
        .trim_end_matches('/')
        .to_string();
    if !gh.is_empty() && url.starts_with("https://github.com/") {
        return format!("{}{}", gh, &url["https://github.com".len()..]);
    }
    let dotnet = std::env::var("SCM_MIRROR_DOTNET")
        .unwrap_or_default()
        .trim_end_matches('/')
        .to_string();
    if !dotnet.is_empty() && url.starts_with("https://builds.dotnet.microsoft.com/dotnet") {
        return format!(
            "{}{}",
            dotnet,
            &url["https://builds.dotnet.microsoft.com/dotnet".len()..]
        );
    }
    url.to_string()
}

fn system_curl_path() -> Option<String> {
    let p = Path::new(&system_root())
        .join("System32")
        .join("curl.exe");
    if p.exists() {
        Some(p.to_string_lossy().into_owned())
    } else {
        None
    }
}

fn probe_with_curl(curl: &str, uri: &str) -> u32 {
    let out = run(
        curl,
        &[
            "-sIL",
            "--ssl-no-revoke",
            "--max-time",
            "20",
            "-o",
            "NUL",
            "-w",
            "%{http_code}",
            uri,
        ],
        None,
        30000,
    );
    out.stdout.trim().parse::<i32>().unwrap_or(0).max(0) as u32
}

fn probe_url(url: &str) -> String {
    let uri = download_url(url);
    let code = match system_curl_path() {
        Some(c) => probe_with_curl(&c, &uri),
        None => http_head_status(&uri),
    };
    if (200..300).contains(&code) {
        "ok".to_string()
    } else {
        format!("http {}", code)
    }
}

fn http_download(url: &str, out_file: &Path) -> Result<u64, String> {
    let mut current = url.to_string();
    for _ in 0..10 {
        let (session, conn, req) = open_http_request(&current, "GET", 600000)?;
        let status = query_status_code(req.0);
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let loc = query_header_string(req.0, 33);
            drop(req);
            drop(conn);
            drop(session);
            if loc.is_empty() {
                return Err(format!("HTTP {}", status));
            }
            current = resolve_location(&current, &loc);
            continue;
        }
        if !(200..300).contains(&status) {
            return Err(format!("HTTP {}", status));
        }
        if let Some(parent) = out_file.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut f = fs::File::create(out_file).map_err(|e| e.to_string())?;
        let mut total: u64 = 0;
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let mut read: u32 = 0;
            let ok = unsafe {
                winhttp_ffi::WinHttpReadData(
                    req.0,
                    buf.as_mut_ptr() as *mut c_void,
                    buf.len() as u32,
                    &mut read,
                )
            };
            if ok == 0 {
                return Err(format!("读取 HTTP 响应失败：{}", scm_sys::last_error_message()));
            }
            if read == 0 {
                break;
            }
            f.write_all(&buf[..read as usize]).map_err(|e| e.to_string())?;
            total += read as u64;
        }
        let _ = f.flush();
        return Ok(total);
    }
    Err("重定向次数过多".to_string())
}

// ---------------------------------------------------------------- 状态读取

fn status_item(entry: &RuntimeEntry, root: &Path, deep: bool) -> Value {
    let installed = installed_versions(root, entry.id);
    let current = current_version(root, entry.id);
    let on_path = on_machine_path(entry, root);
    let detected = detect_runtime(entry, root);

    let mut versions: Vec<Value> = Vec::new();
    for v in entry.versions {
        let probe = if deep { probe_url(v.url) } else { String::new() };
        versions.push(json!({
            "Version": v.version,
            "Url": v.url,
            "Size": v.size,
            "Installed": installed.iter().any(|x| x.eq_ignore_ascii_case(v.version)),
            "Current": current.eq_ignore_ascii_case(v.version),
            "Probe": probe,
        }));
    }
    for inst in &installed {
        let known = versions.iter().any(|k| {
            k.get("Version")
                .and_then(|v| v.as_str())
                .map(|s| s.eq_ignore_ascii_case(inst))
                .unwrap_or(false)
        });
        if known {
            continue;
        }
        versions.push(json!({
            "Version": inst,
            "Url": "",
            "Size": "",
            "Installed": true,
            "Current": current.eq_ignore_ascii_case(inst),
            "Probe": "",
        }));
    }

    let lang_root = root.join(entry.id);
    let item = json!({
        "Id": entry.id,
        "Name": entry.name,
        "Category": entry.category,
        "Exe": entry.exe,
        "PathSub": entry.path_sub,
        "Note": entry.note,
        "Root": lang_root.to_string_lossy(),
        "Installed": installed,
        "Current": current,
        "OnPath": on_path,
        "Detected": detected,
        "Versions": versions,
    });
    item
}

fn collect_status(root: &Path, deep: bool) -> Vec<Value> {
    let mut items: Vec<Value> = Vec::new();
    for e in CATALOG {
        items.push(status_item(e, root, deep));
    }
    items
}

fn runtime_list_mode(mode: &str, _args: &Value, ctx: &Ctx, deep: bool) -> Result<Value, String> {
    let root = runtime_root(ctx);
    let items = collect_status(&root, deep);
    let data = json!({
        "Root": root.to_string_lossy(),
        "Exists": root.exists(),
        "DeepProbe": deep,
        "Items": items.clone(),
    });
    Ok(ok_envelope(mode, data, items))
}

// ---------------------------------------------------------------- PATH

struct PathUpdateResult {
    changed: bool,
    added: Vec<String>,
    removed: Vec<String>,
    error: String,
}

fn update_runtime_path(ctx: &Ctx) -> PathUpdateResult {
    let root_path = runtime_root(ctx);
    let root = root_path.to_string_lossy().trim_end_matches('\\').to_string();
    let prefix = format!("{}\\", root);
    let machine = read_machine_path();

    let mut keep: Vec<String> = Vec::new();
    let mut removed: Vec<String> = Vec::new();
    for p in machine.split(';') {
        let t = p.trim();
        if t.is_empty() {
            continue;
        }
        let tl = t.trim_end_matches('\\').to_lowercase();
        if tl == root.to_lowercase() || t.to_lowercase().starts_with(&prefix.to_lowercase()) {
            removed.push(t.to_string());
        } else {
            keep.push(t.to_string());
        }
    }

    let mut added: Vec<String> = Vec::new();
    for e in CATALOG {
        let entry_path = path_entry(e, &root_path);
        if entry_path.exists() {
            added.push(entry_path.to_string_lossy().into_owned());
        }
    }

    let mut seen: HashSet<String> = HashSet::new();
    let mut all: Vec<String> = Vec::new();
    for p in keep.iter().chain(added.iter()) {
        let trimmed = p.trim();
        let key = trimmed.trim_end_matches('\\').to_lowercase();
        if !key.is_empty() && seen.insert(key) {
            all.push(trimmed.to_string());
        }
    }
    let new_value = all.join(";");
    let changed = new_value.to_lowercase() != machine.to_lowercase();
    let mut result = PathUpdateResult {
        changed,
        added,
        removed,
        error: String::new(),
    };
    if !changed {
        return result;
    }

    if let Err(msg) = write_machine_path(&new_value) {
        result.error = msg.clone();
        result.changed = false;
        write_log(ctx, &format!("写机器 PATH 失败（需要管理员）：{}", msg), "WARN");
        return result;
    }

    // 当前进程同步一份
    let proc_path = std::env::var("PATH").unwrap_or_default();
    let mut proc_keep: Vec<String> = Vec::new();
    for p in proc_path.split(';') {
        let t = p.trim();
        if t.is_empty() {
            continue;
        }
        let tl = t.trim_end_matches('\\').to_lowercase();
        if tl == root.to_lowercase() || t.to_lowercase().starts_with(&prefix.to_lowercase()) {
            continue;
        }
        proc_keep.push(t.to_string());
    }
    let mut proc_all = proc_keep;
    proc_all.extend(result.added.iter().cloned());
    std::env::set_var("PATH", proc_all.join(";"));
    result
}

fn runtime_path_mode(mode: &str, ctx: &Ctx) -> Result<Value, String> {
    let p = update_runtime_path(ctx);
    let data = json!({
        "Root": runtime_root(ctx).to_string_lossy(),
        "Changed": p.changed,
        "Added": p.added,
        "Removed": p.removed,
        "Error": p.error,
    });
    Ok(ok_envelope(mode, data, Vec::new()))
}

// ---------------------------------------------------------------- 安装 / 切换 / 卸载

fn entry_by_id(id: &str) -> Option<&'static RuntimeEntry> {
    CATALOG.iter().find(|e| e.id.eq_ignore_ascii_case(id))
}

fn version_meta<'a>(entry: &'a RuntimeEntry, version: &str) -> Option<&'a VersionMeta> {
    entry
        .versions
        .iter()
        .find(|v| v.version.eq_ignore_ascii_case(version))
}

fn version_url(entry: &RuntimeEntry, version: &str) -> String {
    version_meta(entry, version)
        .map(|m| m.url.to_string())
        .unwrap_or_default()
}

fn random_suffix() -> String {
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id() as u128;
    format!("{:08x}", ((nanos ^ (pid << 17)) & 0xFFFF_FFFF) as u32)
}

fn move_path(src: &Path, dst: &Path) -> Result<(), String> {
    if fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    let md = fs::symlink_metadata(src).map_err(|e| e.to_string())?;
    if md.is_dir() {
        fs::create_dir_all(dst).map_err(|e| e.to_string())?;
        for ent in fs::read_dir(src).map_err(|e| e.to_string())?.flatten() {
            let child_dst = dst.join(ent.file_name());
            move_path(&ent.path(), &child_dst)?;
        }
        fs::remove_dir(src).map_err(|e| e.to_string())?;
    } else {
        if let Some(p) = dst.parent() {
            fs::create_dir_all(p).map_err(|e| e.to_string())?;
        }
        fs::copy(src, dst).map_err(|e| e.to_string())?;
        fs::remove_file(src).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn expand_zip(zip_path: &Path, target_dir: &Path) -> Result<(), String> {
    let file = fs::File::open(zip_path).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    let stage = std::env::temp_dir().join(format!("scm-rt-{}", random_suffix()));
    fs::create_dir_all(&stage).map_err(|e| e.to_string())?;
    let res = (|| -> Result<(), String> {
        archive.extract(&stage).map_err(|e| e.to_string())?;
        let mut top_dirs: Vec<PathBuf> = Vec::new();
        let mut top_files = 0usize;
        if let Ok(rd) = fs::read_dir(&stage) {
            for ent in rd.flatten() {
                if ent.path().is_dir() {
                    top_dirs.push(ent.path());
                } else {
                    top_files += 1;
                }
            }
        }
        let src = if top_dirs.len() == 1 && top_files == 0 {
            top_dirs[0].clone()
        } else {
            stage.clone()
        };
        fs::create_dir_all(target_dir).map_err(|e| e.to_string())?;
        for ent in fs::read_dir(&src).map_err(|e| e.to_string())?.flatten() {
            let dest = target_dir.join(ent.file_name());
            move_path(&ent.path(), &dest)?;
        }
        Ok(())
    })();
    let _ = fs::remove_dir_all(&stage);
    res
}

fn enable_python_site(dir: &Path) {
    let re = Regex::new(r"(?m)^\s*#\s*import site\s*$").unwrap();
    let mut files: Vec<PathBuf> = Vec::new();
    if let Ok(rd) = fs::read_dir(dir) {
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().into_owned();
            if name.to_lowercase().starts_with("python") && name.to_lowercase().ends_with("._pth") {
                files.push(ent.path());
            }
        }
    }
    for f in files {
        let txt = match fs::read(&f) {
            Ok(b) => String::from_utf8_lossy(&b).into_owned(),
            Err(_) => continue,
        };
        let new_txt = re.replace_all(&txt, "import site").into_owned();
        if new_txt != txt {
            let _ = write_text_utf8_no_bom(&f, &new_txt);
        }
    }
}

fn save_runtime_file(ctx: &Ctx, url: &str, mirrors: &[String], out_file: &Path) -> Result<String, String> {
    if let Some(parent) = out_file.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let mut list: Vec<String> = Vec::new();
    for m in mirrors {
        if !m.is_empty() {
            list.push(m.clone());
        }
    }
    if !url.is_empty() {
        list.push(url.to_string());
    }
    let mut last = String::new();
    for raw in list {
        let uri = download_url(&raw);
        let _ = fs::remove_file(out_file);
        write_log(ctx, &format!("下载 {}", uri), "STEP");
        let out_str = out_file.to_string_lossy().into_owned();
        let ok = match system_curl_path() {
            Some(curl) => {
                let out = run(
                    &curl,
                    &[
                        "-L",
                        "--ssl-no-revoke",
                        "--fail",
                        "--retry",
                        "1",
                        "--retry-delay",
                        "2",
                        "--connect-timeout",
                        "20",
                        "--max-time",
                        "1800",
                        "-sS",
                        "-o",
                        &out_str,
                        &uri,
                    ],
                    None,
                    1_860_000,
                );
                let code = out.code;
                if code == Some(0) && out_file.exists() {
                    true
                } else {
                    last = format!("curl 退出码 {}", code.unwrap_or(-1));
                    false
                }
            }
            None => {
                let mut done = false;
                for attempt in 0..2 {
                    match http_download(&uri, out_file) {
                        Ok(_) => {
                            done = true;
                            break;
                        }
                        Err(e) => {
                            last = format!("下载失败：{}", e);
                            if attempt == 0 {
                                std::thread::sleep(Duration::from_secs(2));
                            }
                        }
                    }
                }
                done
            }
        };
        if ok {
            let len = fs::metadata(out_file).map(|m| m.len()).unwrap_or(0);
            if len >= 1024 {
                write_log(
                    ctx,
                    &format!("下载完成 {:.1} MB", len as f64 / 1048576.0),
                    "OK",
                );
                return Ok(uri);
            }
            last = format!("文件只有 {} 字节", len);
        }
        write_log(ctx, &format!("这个源不可用（{}），换下一个", last), "WARN");
    }
    let _ = fs::remove_file(out_file);
    Err(format!("下载失败：{}", last))
}

fn install_runtime_impl(
    ctx: &Ctx,
    id: &str,
    version: &str,
    url_in: &str,
    dry_run: bool,
) -> Result<Value, String> {
    let e = entry_by_id(id).ok_or_else(|| format!("未知运行时：{}", id))?;
    let id = e.id;
    let mut url = url_in.to_string();
    if url.is_empty() {
        url = version_url(e, version);
    }
    if url.is_empty() {
        return Err(format!(
            "清单里没有 {} {} 的下载地址；可手动用 -Url 指定。",
            e.name, version
        ));
    }
    let root = runtime_root(ctx);
    let target = root.join(id).join(version);
    let already = target.exists();
    if already {
        write_log(
            ctx,
            &format!("{} {} 已存在，跳过下载；如需重装先卸载。", e.name, version),
            "WARN",
        );
    } else {
        if dry_run {
            write_log(
                ctx,
                &format!("[试运行] 将下载 {} {}：{}", e.name, version, url),
                "DRY",
            );
            write_log(ctx, &format!("[试运行] 解压到 {}", target.display()), "DRY");
            return Ok(json!({
                "Id": id,
                "Version": version,
                "Installed": false,
                "DryRun": true,
                "Url": url,
            }));
        }
        let zip = std::env::temp_dir()
            .join("scm-runtime")
            .join(format!("{}-{}.zip", id, version));
        let meta = version_meta(e, version);
        let mirrors: Vec<String> = meta
            .map(|m| m.mirrors.iter().map(|s| s.to_string()).collect())
            .unwrap_or_default();
        save_runtime_file(ctx, &url, &mirrors, &zip)?;
        write_log(ctx, &format!("解压到 {}", target.display()), "STEP");
        if let Err(err) = expand_zip(&zip, &target) {
            let _ = fs::remove_file(&zip);
            return Err(err);
        }
        let _ = fs::remove_file(&zip);
        if id.eq_ignore_ascii_case("python") {
            enable_python_site(&target);
        }
    }

    let cur = current_version(&root, id);
    if cur.is_empty() {
        let link = root.join(id).join("current");
        new_link(&link, &target)?;
        write_log(
            ctx,
            &format!("已把 {} current 指向 {}", e.name, version),
            "OK",
        );
    }
    let p = update_runtime_path(ctx);
    if p.changed {
        write_log(ctx, "已更新机器 PATH（新开的命令行才生效）", "OK");
    }

    let exe = {
        let cur_link = root.join(id).join("current");
        let base = if e.path_sub.is_empty() {
            cur_link
        } else {
            cur_link.join(e.path_sub)
        };
        base.join(e.exe)
    };
    let ver = invoke_exe(&exe.to_string_lossy(), e.probe);
    if !ver.is_empty() {
        write_log(ctx, &format!("版本探测：{}", ver), "OK");
    } else {
        write_log(
            ctx,
            &format!("装好了，但探测版本失败：{}", exe.display()),
            "WARN",
        );
    }

    Ok(json!({
        "Id": id,
        "Version": version,
        "Installed": true,
        "DryRun": false,
        "Current": current_version(&root, id),
        "Detected": ver,
        "PathChanged": p.changed,
        "PathError": p.error,
    }))
}

fn switch_runtime_impl(ctx: &Ctx, id: &str, version: &str) -> Result<Value, String> {
    let e = entry_by_id(id).ok_or_else(|| format!("未知运行时：{}", id))?;
    let root = runtime_root(ctx);
    let target = root.join(e.id).join(version);
    if !target.exists() {
        return Err(format!("还没装 {} {}", e.name, version));
    }
    let link = root.join(e.id).join("current");
    new_link(&link, &target)?;
    write_log(ctx, &format!("{} current -> {}", e.name, version), "OK");
    let p = update_runtime_path(ctx);
    if p.changed {
        write_log(ctx, "已更新机器 PATH（新开的命令行才生效）", "OK");
    }
    let base = if e.path_sub.is_empty() {
        link.clone()
    } else {
        link.join(e.path_sub)
    };
    let ver = invoke_exe(&base.join(e.exe).to_string_lossy(), e.probe);
    if !ver.is_empty() {
        write_log(ctx, &format!("版本探测：{}", ver), "OK");
    }
    Ok(json!({
        "Id": e.id,
        "Version": version,
        "Current": version,
        "Detected": ver,
        "PathChanged": p.changed,
        "PathError": p.error,
    }))
}

fn uninstall_runtime_impl(
    ctx: &Ctx,
    id_in: &str,
    version_in: &str,
    dry_run: bool,
) -> Result<Value, String> {
    let e = entry_by_id(id_in).ok_or_else(|| format!("未知运行时：{}", id_in))?;
    let id = e.id;
    let root = runtime_root(ctx);
    let installed = installed_versions(&root, id);
    if installed.is_empty() {
        return Err(format!("{} 没有装任何版本", e.name));
    }
    let mut version = version_in.to_string();
    if version.is_empty() {
        version = current_version(&root, id);
    }
    if version.is_empty() {
        version = installed[0].clone();
    }

    let cur = current_version(&root, id);
    if dry_run {
        write_log(
            ctx,
            &format!("[试运行] 将卸载 {} {}", e.name, version),
            "DRY",
        );
        return Ok(json!({
            "Id": id,
            "Version": version,
            "Removed": false,
            "DryRun": true,
        }));
    }

    if !cur.is_empty() && cur.eq_ignore_ascii_case(&version) {
        remove_link(&root.join(id).join("current"))?;
        write_log(
            ctx,
            &format!("已摘掉 current 链接（原指向 {}）", cur),
            "INFO",
        );
    }
    let dir = root.join(id).join(&version);
    if dir.exists() {
        remove_tree(&dir)?;
        write_log(ctx, &format!("已删除 {}", dir.display()), "OK");
    }

    let left = installed_versions(&root, id);
    if !left.is_empty() {
        let target = root.join(id).join(&left[0]);
        new_link(&root.join(id).join("current"), &target)?;
        write_log(ctx, &format!("current 改指向 {}", left[0]), "INFO");
    }
    let p = update_runtime_path(ctx);
    if p.changed {
        write_log(ctx, "已更新机器 PATH（新开的命令行才生效）", "OK");
    }

    Ok(json!({
        "Id": id,
        "Version": version,
        "Removed": true,
        "Current": current_version(&root, id),
        "Left": left,
        "PathChanged": p.changed,
        "PathError": p.error,
    }))
}

fn parse_id_version(args: &Value) -> (String, String, String, bool) {
    let mut id = ps_truthy_string(args.get("Id")).unwrap_or_default();
    if let Some(lang) = ps_truthy_string(args.get("Lang")) {
        id = lang;
    }
    let version = ps_truthy_string(args.get("Version")).unwrap_or_default();
    let url = ps_truthy_string(args.get("Url")).unwrap_or_default();
    let dry_run = arg_bool(args, "DryRun", false);
    (id, version, url, dry_run)
}

fn runtime_install_mode(mode: &str, args: &Value, ctx: &Ctx) -> Result<Value, String> {
    let (id, version, url, dry_run) = parse_id_version(args);
    if id.is_empty() {
        return Err("缺少参数：Id".to_string());
    }
    if version.is_empty() {
        return Err("缺少参数：Version".to_string());
    }
    let r = install_runtime_impl(ctx, &id, &version, &url, dry_run)?;
    let root = runtime_root(ctx);
    let items = collect_status(&root, false);
    let data = json!({
        "Root": root.to_string_lossy(),
        "Items": items,
    });
    Ok(ok_envelope(mode, data, vec![r]))
}

fn runtime_switch_mode(mode: &str, args: &Value, ctx: &Ctx) -> Result<Value, String> {
    let (id, version, _url, _dry_run) = parse_id_version(args);
    if id.is_empty() {
        return Err("缺少参数：Id".to_string());
    }
    if version.is_empty() {
        return Err("缺少参数：Version".to_string());
    }
    let r = switch_runtime_impl(ctx, &id, &version)?;
    let root = runtime_root(ctx);
    let items = collect_status(&root, false);
    let data = json!({
        "Root": root.to_string_lossy(),
        "Items": items,
    });
    Ok(ok_envelope(mode, data, vec![r]))
}

fn runtime_remove_mode(mode: &str, args: &Value, ctx: &Ctx) -> Result<Value, String> {
    let (id, version, _url, dry_run) = parse_id_version(args);
    if id.is_empty() {
        return Err("缺少参数：Id".to_string());
    }
    let r = uninstall_runtime_impl(ctx, &id, &version, dry_run)?;
    let root = runtime_root(ctx);
    let items = collect_status(&root, false);
    let data = json!({
        "Root": root.to_string_lossy(),
        "Items": items,
    });
    Ok(ok_envelope(mode, data, vec![r]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn junction_roundtrip() {
        let base = std::env::temp_dir().join(format!("scm-rt-test-{}", random_suffix()));
        let lang = base.join("node");
        let v1 = lang.join("1.0.0");
        let v2 = lang.join("2.0.0");
        fs::create_dir_all(&v1).unwrap();
        fs::create_dir_all(&v2).unwrap();
        let link = lang.join("current");
        create_junction(&link, &v1).unwrap();
        assert!(link.exists());
        assert_eq!(current_version(&base, "node"), "1.0.0");
        new_link(&link, &v2).unwrap();
        assert_eq!(current_version(&base, "node"), "2.0.0");
        remove_link(&link).unwrap();
        assert!(!link_exists(&link));
        assert!(v2.exists());
        fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn sort_and_zip() {
        assert_eq!(version_sort_key("22.11.0"), "002200110000");
        assert_eq!(version_sort_key("9"), "000900000000");
        let base = std::env::temp_dir().join(format!("scm-zip-test-{}", random_suffix()));
        let zip_path = base.join("a.zip");
        fs::create_dir_all(&base).unwrap();
        {
            let f = fs::File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opt = zip::write::FileOptions::default();
            zw.start_file("top/x.txt", opt).unwrap();
            zw.write_all(b"hello").unwrap();
            zw.finish().unwrap();
        }
        let target = base.join("out");
        expand_zip(&zip_path, &target).unwrap();
        assert_eq!(fs::read_to_string(target.join("x.txt")).unwrap(), "hello");
        fs::remove_dir_all(&base).ok();
    }
}
