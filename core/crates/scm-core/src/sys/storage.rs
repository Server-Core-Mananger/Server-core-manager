//! Run-GuiReadySys.ps1 子模块：storage
//!
//! 磁盘 / 卷 / 临时空间 / 卷影副本 / Windows Server Backup。
//! 只读路径走 Win32 API + wmic / vssadmin / wbadmin，不依赖 PowerShell 模块；
//! 写操作先用参数校验，DryRun 时不做任何改动，实际执行走 diskpart / vssadmin / schtasks / dism。

use std::collections::HashMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::ctx::{arg_bool, arg_i64, arg_str, now_roundtrip};
use scm_sys::process::{run, CmdOutput};
use scm_sys::{is_admin, to_wide};

pub fn handle(mode: &str, args: &Value, _ctx: &crate::ctx::Ctx) -> Option<Value> {
    match mode {
        "storage-list" => Some(storage_list(mode)),
        "storage-volume" => Some(storage_volume(mode, args)),
        "storage-cleanup" => Some(storage_cleanup(mode, args)),
        "vss-list" => Some(vss_list(mode)),
        "vss-create" => Some(vss_create(mode, args)),
        "vss-remove" => Some(vss_remove(mode, args)),
        "wb-status" => Some(wb_status(mode)),
        "wb-start" => Some(wb_start(mode, args)),
        "wb-history" => Some(wb_history(mode, args)),
        "wb-install" => Some(wb_install(mode, args)),
        _ if mode.starts_with("storage-") || mode.starts_with("vss-") || mode.starts_with("wb-") => {
            Some(err_envelope(mode, &format!("unknown mode: {}", mode)))
        }
        _ => None,
    }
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

fn ok_only(mode: &str) -> Value {
    ok_envelope(mode, json!({ "Ok": true }), Vec::new())
}

fn admin_error() -> String {
    "当前不是管理员权限，该操作无法进行。请用“以管理员身份运行”重开。".to_string()
}

// ---------------------------------------------------------------- 基础工具

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn approx1(v: f64) -> Value {
    let r = round1(v);
    if r.fract() == 0.0 {
        json!(r as i64)
    } else {
        json!(r)
    }
}

fn system_root() -> String {
    std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_string())
}

fn system32_tool(name: &str) -> String {
    let p = Path::new(&system_root()).join("System32").join(name);
    if p.exists() {
        p.to_string_lossy().into_owned()
    } else {
        name.to_string()
    }
}

fn wmic_exe() -> String {
    let p = Path::new(&system_root())
        .join("System32")
        .join("wbem")
        .join("WMIC.exe");
    if p.exists() {
        p.to_string_lossy().into_owned()
    } else {
        "wmic.exe".to_string()
    }
}

/// Windows 8 / Server 2012 起才有 Storage 模块（build >= 9200）；更低版本走 2008 R2 兼容字段。
fn is_legacy_windows() -> bool {
    use winreg::enums::HKEY_LOCAL_MACHINE;
    use winreg::RegKey;
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    if let Ok(k) = hklm.open_subkey("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion") {
        if let Ok(s) = k.get_value::<String, _>("CurrentBuildNumber") {
            if let Ok(n) = s.trim().parse::<u32>() {
                return n < 9200;
            }
        }
        if let Ok(s) = k.get_value::<String, _>("CurrentBuild") {
            if let Ok(n) = s.trim().parse::<u32>() {
                return n < 9200;
            }
        }
    }
    false
}

fn parse_list_output(out: &str) -> Vec<HashMap<String, String>> {
    let mut rows = Vec::new();
    let mut cur: HashMap<String, String> = HashMap::new();
    for raw in out.lines() {
        let line = raw.trim_end_matches('\r');
        if line.trim().is_empty() {
            if !cur.is_empty() {
                rows.push(cur);
                cur = HashMap::new();
            }
            continue;
        }
        if let Some(eq) = line.find('=') {
            let key = line[..eq].trim();
            let val = line[eq + 1..].trim();
            if !key.is_empty() {
                cur.insert(key.to_string(), val.to_string());
            }
        }
    }
    if !cur.is_empty() {
        rows.push(cur);
    }
    rows
}

fn wmic_list(class: &str, props: &str) -> Option<Vec<HashMap<String, String>>> {
    let exe = wmic_exe();
    let out = run(
        &exe,
        &["path", class, "get", props, "/format:list"],
        None,
        30000,
    );
    if out.timed_out || out.code != Some(0) {
        return None;
    }
    let rows = parse_list_output(&out.stdout);
    if rows.is_empty() {
        let text = out.combined();
        let low = text.to_lowercase();
        if text.contains("错误")
            || text.contains("无效")
            || low.contains("error")
            || low.contains("invalid")
        {
            return None;
        }
    }
    Some(rows)
}

// ---------------------------------------------------------------- 磁盘与卷

struct VolumeRow {
    letter: String,
    row: Value,
}

fn drive_type_name(t: u32) -> &'static str {
    match t {
        2 => "Removable",
        3 => "Fixed",
        4 => "Network",
        5 => "CD-ROM",
        6 => "RAM Disk",
        _ => "Unknown",
    }
}

fn list_volumes(legacy: bool) -> Vec<Value> {
    let mut rows: Vec<VolumeRow> = Vec::new();
    unsafe {
        let mut buf = [0u16; 512];
        let n = windows_sys::Win32::Storage::FileSystem::GetLogicalDriveStringsW(
            buf.len() as u32,
            buf.as_mut_ptr(),
        );
        if n == 0 {
            return Vec::new();
        }
        let mut start = 0usize;
        while start < n as usize {
            let end = buf[start..]
                .iter()
                .position(|&c| c == 0)
                .map(|i| start + i)
                .unwrap_or(n as usize);
            if end == start {
                break;
            }
            let root = scm_sys::from_wide(&buf[start..end]);
            start = end + 1;
            if root.len() < 2 {
                continue;
            }
            let wide_root = to_wide(&root);
            let dt = windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(wide_root.as_ptr());
            if legacy {
                if dt != 2 && dt != 3 {
                    continue;
                }
            } else if dt < 2 || dt > 6 {
                continue;
            }
            let mut avail: u64 = 0;
            let mut total: u64 = 0;
            let mut free: u64 = 0;
            let ok_space = windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
                wide_root.as_ptr(),
                &mut avail,
                &mut total,
                &mut free,
            ) != 0;
            let mut vol_name = [0u16; 261];
            let mut fs_name = [0u16; 261];
            let _ = windows_sys::Win32::Storage::FileSystem::GetVolumeInformationW(
                wide_root.as_ptr(),
                vol_name.as_mut_ptr(),
                vol_name.len() as u32,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                fs_name.as_mut_ptr(),
                fs_name.len() as u32,
            );
            let label = scm_sys::from_wide(&vol_name);
            let fs = scm_sys::from_wide(&fs_name);
            let size_bytes = if ok_space { total } else { 0 };
            let free_bytes = if ok_space { free } else { 0 };
            let size_gb = round1(size_bytes as f64 / 1024.0 / 1024.0 / 1024.0);
            let free_gb = round1(free_bytes as f64 / 1024.0 / 1024.0 / 1024.0);
            let pct = if size_gb > 0.0 {
                (free_gb * 100.0 / size_gb).round() as i64
            } else {
                0
            };
            let letter = root
                .chars()
                .next()
                .map(|c| c.to_ascii_uppercase().to_string())
                .unwrap_or_default();
            let row = json!({
                "DriveLetter": letter,
                "Label": label,
                "FileSystem": fs,
                "DriveType": drive_type_name(dt),
                "SizeGB": approx1(size_gb),
                "FreeGB": approx1(free_gb),
                "FreePercent": pct,
                "Health": if legacy { "" } else { "Healthy" },
            });
            rows.push(VolumeRow { letter, row });
        }
    }
    rows.sort_by(|a, b| a.letter.cmp(&b.letter));
    rows.into_iter().map(|r| r.row).collect()
}

fn volume_exists(letter: &str) -> bool {
    let root = format!("{}:\\", letter);
    let wide = to_wide(&root);
    let dt = unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(wide.as_ptr()) };
    (2..=6).contains(&dt)
}

fn system_disk_number() -> Option<i64> {
    let sd = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_string());
    let letter = sd.trim_end_matches(':').trim();
    if letter.is_empty() {
        return None;
    }
    disk_number_for_letter(letter)
}

fn disk_number_for_letter(letter: &str) -> Option<i64> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::CreateFileW;
    use windows_sys::Win32::System::IO::DeviceIoControl;
    const IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS: u32 = 0x0056_0000;
    let path = format!("\\\\.\\{}:", letter.trim_end_matches(':'));
    let wide = to_wide(&path);
    unsafe {
        let h = CreateFileW(
            wide.as_ptr(),
            0,
            3,
            std::ptr::null(),
            3,
            0,
            0,
        );
        if h == INVALID_HANDLE_VALUE || h == 0 {
            return None;
        }
        let mut buf = [0u8; 64];
        let mut bytes: u32 = 0;
        let ok = DeviceIoControl(
            h,
            IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
            std::ptr::null(),
            0,
            buf.as_mut_ptr() as *mut c_void,
            buf.len() as u32,
            &mut bytes,
            std::ptr::null_mut(),
        );
        CloseHandle(h);
        if ok == 0 || bytes < 32 {
            return None;
        }
        let count = u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]);
        if count == 0 {
            return None;
        }
        let disk = u32::from_ne_bytes([buf[8], buf[9], buf[10], buf[11]]);
        Some(disk as i64)
    }
}

fn bus_type_from_ioctl(disk: i64) -> Option<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::CreateFileW;
    use windows_sys::Win32::System::IO::DeviceIoControl;
    const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
    let path = format!("\\\\.\\PhysicalDrive{}", disk);
    let wide = to_wide(&path);
    let input = [0u8; 12]; // STORAGE_PROPERTY_QUERY: StorageDeviceProperty(0), PropertyStandardQuery(0)
    unsafe {
        let h = CreateFileW(
            wide.as_ptr(),
            0,
            3,
            std::ptr::null(),
            3,
            0,
            0,
        );
        if h == INVALID_HANDLE_VALUE || h == 0 {
            return None;
        }
        let mut buf = [0u8; 1024];
        let mut bytes: u32 = 0;
        let ok = DeviceIoControl(
            h,
            IOCTL_STORAGE_QUERY_PROPERTY,
            input.as_ptr() as *const c_void,
            input.len() as u32,
            buf.as_mut_ptr() as *mut c_void,
            buf.len() as u32,
            &mut bytes,
            std::ptr::null_mut(),
        );
        CloseHandle(h);
        if ok == 0 || bytes < 32 {
            return None;
        }
        let bus = u32::from_ne_bytes([buf[28], buf[29], buf[30], buf[31]]);
        let name = match bus {
            1 => "SCSI",
            2 => "ATAPI",
            3 => "ATA",
            4 => "1394",
            6 => "Fibre",
            7 => "USB",
            8 => "RAID",
            9 => "iSCSI",
            10 => "SAS",
            11 => "SATA",
            12 => "SD",
            13 => "MMC",
            14 => "Virtual",
            15 => "FileBackedVirtual",
            17 => "NVMe",
            _ => return None,
        };
        Some(name.to_string())
    }
}

fn partition_styles() -> Option<HashMap<i64, Vec<String>>> {
    let rows = wmic_list("Win32_DiskPartition", "DiskIndex,Type")?;
    let mut map: HashMap<i64, Vec<String>> = HashMap::new();
    for r in rows {
        let idx = match r.get("DiskIndex").and_then(|s| s.trim().parse::<i64>().ok()) {
            Some(v) => v,
            None => continue,
        };
        let ty = r.get("Type").cloned().unwrap_or_default();
        map.entry(idx).or_default().push(ty);
    }
    Some(map)
}

fn list_disks(legacy: bool) -> Vec<Value> {
    let rows = match wmic_list(
        "Win32_DiskDrive",
        "Index,Model,Size,InterfaceType,Status,Partitions",
    ) {
        Some(r) => r,
        None => return Vec::new(),
    };
    let styles = if legacy { None } else { partition_styles() };
    let sys_disk = if legacy { None } else { system_disk_number() };
    let mut out: Vec<(i64, Value)> = Vec::new();
    for r in rows {
        let index = match r.get("Index").and_then(|s| s.trim().parse::<i64>().ok()) {
            Some(v) => v,
            None => continue,
        };
        let model = r.get("Model").cloned().unwrap_or_default();
        let size: f64 = r
            .get("Size")
            .and_then(|s| s.trim().parse::<f64>().ok())
            .unwrap_or(0.0);
        let size_gb = round1(size / 1024.0 / 1024.0 / 1024.0);
        let status = r.get("Status").cloned().unwrap_or_default();
        let interface = r.get("InterfaceType").cloned().unwrap_or_default();
        let http = r.get("Partitions").cloned().unwrap_or_default();

        let partition_style = if legacy {
            String::new()
        } else {
            match &styles {
                None => String::new(),
                Some(map) => {
                    let parts = map.get(&index);
                    let has_parts = match parts {
                        Some(v) => !v.is_empty(),
                        None => {
                            // 有些系统不返回空盘条目，用 Partitions 字段兜底
                            !http.trim().is_empty() && http.trim() != "0"
                        }
                    };
                    if !has_parts {
                        "RAW".to_string()
                    } else {
                        let is_gpt = parts
                            .map(|v| {
                                v.iter()
                                    .any(|t| t.to_lowercase().contains("gpt"))
                            })
                            .unwrap_or(false);
                        if is_gpt {
                            "GPT".to_string()
                        } else {
                            "MBR".to_string()
                        }
                    }
                }
            }
        };
        let health = if status.eq_ignore_ascii_case("OK") {
            "Healthy".to_string()
        } else {
            status.clone()
        };
        let operational = if legacy {
            status.clone()
        } else if status.eq_ignore_ascii_case("OK") {
            "Online".to_string()
        } else {
            status.clone()
        };
        let bus_type = if legacy {
            interface.clone()
        } else {
            bus_type_from_ioctl(index).unwrap_or_else(|| match interface.to_uppercase().as_str() {
                "IDE" => "SATA".to_string(),
                _ => interface.clone(),
            })
        };
        let is_sys = match sys_disk {
            Some(sd) => sd == index,
            None => false,
        };
        let row = json!({
            "Number": index,
            "FriendlyName": model,
            "SizeGB": approx1(size_gb),
            "PartitionStyle": partition_style,
            "OperationalStatus": operational,
            "HealthStatus": health,
            "BusType": bus_type,
            "IsBoot": if legacy { false } else { is_sys },
            "IsSystem": if legacy { false } else { is_sys },
        });
        out.push((index, row));
    }
    out.sort_by_key(|(n, _)| *n);
    out.into_iter().map(|(_, v)| v).collect()
}

fn storage_list(mode: &str) -> Value {
    let legacy = is_legacy_windows();
    let disks = list_disks(legacy);
    let volumes = list_volumes(legacy);
    let snapshots = shadow_rows().len();
    let computer = std::env::var("COMPUTERNAME").unwrap_or_default();
    let data = json!({
        "Computer": computer,
        "Volumes": volumes,
        "Snapshots": snapshots,
    });
    ok_envelope(mode, data, disks)
}

// ---------------------------------------------------------------- 卷操作

fn write_utf16le_bom(path: &Path, text: &str) -> std::io::Result<()> {
    let mut bytes = vec![0xFFu8, 0xFEu8];
    for u in text.encode_utf16() {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    std::fs::write(path, bytes)
}

fn run_diskpart(script: &str) -> Result<(), String> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let path = std::env::temp_dir().join(format!(
        "scm-diskpart-{}-{}.txt",
        std::process::id(),
        stamp
    ));
    if let Err(e) = write_utf16le_bom(&path, script) {
        return Err(format!("写入 diskpart 脚本失败：{}", e));
    }
    let exe = system32_tool("diskpart.exe");
    let path_str = path.to_string_lossy().into_owned();
    let out = run(&exe, &["/s", &path_str], None, 600000);
    let _ = std::fs::remove_file(&path);
    diskpart_result(&out)
}

fn diskpart_result(out: &CmdOutput) -> Result<(), String> {
    if out.timed_out {
        return Err("diskpart 执行超时".to_string());
    }
    if out.code == Some(0) {
        Ok(())
    } else {
        let msg = out.combined();
        let code = out
            .code
            .map(|c| c.to_string())
            .unwrap_or_else(|| "未知".to_string());
        if msg.trim().is_empty() {
            Err(format!("diskpart 失败，退出码 {}", code))
        } else {
            Err(format!("diskpart 失败（退出码 {}）：{}", code, msg.trim()))
        }
    }
}

fn normalize_letter(raw: &str) -> String {
    raw.trim()
        .trim_end_matches(':')
        .trim()
        .to_uppercase()
}

fn storage_volume(mode: &str, args: &Value) -> Value {
    let action = arg_str(args, "VolumeAction", "extend");
    let drive_letter = arg_str(args, "DriveLetter", "");
    let disk_number = arg_i64(args, "DiskNumber", -1);
    let file_system = arg_str(args, "FileSystem", "NTFS");
    let label = arg_str(args, "Label", "");
    let dry_run = arg_bool(args, "DryRun", false);

    if is_legacy_windows() {
        return err_envelope(
            mode,
            "Windows Server 2008 R2 没有 Storage 模块：存储页只能只读查看，不支持扩展 / 格式化 / 初始化。",
        );
    }

    match action.as_str() {
        "extend" => {
            let letter = normalize_letter(&drive_letter);
            if letter.is_empty() {
                return err_envelope(mode, "扩展卷需要盘符（例如 D）");
            }
            if !volume_exists(&letter) {
                return err_envelope(mode, &format!("找不到卷：{}", letter));
            }
            if dry_run {
                return ok_only(mode);
            }
            if !is_admin() {
                return err_envelope(mode, &admin_error());
            }
            let script = format!("select volume {}\r\nextend\r\nexit\r\n", letter);
            match run_diskpart(&script) {
                Ok(()) => ok_only(mode),
                Err(e) => err_envelope(mode, &e),
            }
        }
        "format" => {
            let letter = normalize_letter(&drive_letter);
            if letter.is_empty() {
                return err_envelope(mode, "格式化需要盘符（例如 D）");
            }
            if !volume_exists(&letter) {
                return err_envelope(mode, &format!("找不到卷：{}", letter));
            }
            if dry_run {
                return ok_only(mode);
            }
            if !is_admin() {
                return err_envelope(mode, &admin_error());
            }
            let fs = if file_system.trim().is_empty() {
                "NTFS".to_string()
            } else {
                file_system.trim().to_lowercase()
            };
            let label_part = if label.trim().is_empty() {
                String::new()
            } else {
                format!(" label=\"{}\"", label.trim().replace('"', "'"))
            };
            let script = format!(
                "select volume {}\r\nformat fs={} quick{}\r\nexit\r\n",
                letter, fs, label_part
            );
            match run_diskpart(&script) {
                Ok(()) => ok_only(mode),
                Err(e) => err_envelope(mode, &e),
            }
        }
        "initialize" => {
            if disk_number < 0 {
                return err_envelope(mode, "初始化磁盘需要磁盘编号（在「磁盘」列表里看）");
            }
            let disks = list_disks(false);
            let found = disks.iter().find(|d| {
                d.get("Number").and_then(|v| v.as_i64()) == Some(disk_number)
            });
            let disk = match found {
                Some(d) => d,
                None => return err_envelope(mode, &format!("找不到磁盘 {}", disk_number)),
            };
            let style = disk
                .get("PartitionStyle")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if style != "RAW" {
                let shown = if style.is_empty() { "未知" } else { style };
                return err_envelope(
                    mode,
                    &format!("磁盘 {} 已经是 {}，不需要初始化", disk_number, shown),
                );
            }
            if dry_run {
                return ok_only(mode);
            }
            if !is_admin() {
                return err_envelope(mode, &admin_error());
            }
            let script = format!("select disk {}\r\nconvert gpt\r\nexit\r\n", disk_number);
            match run_diskpart(&script) {
                Ok(()) => ok_only(mode),
                Err(e) => err_envelope(mode, &e),
            }
        }
        other => err_envelope(mode, &format!("不支持的操作：{}", other)),
    }
}

// ---------------------------------------------------------------- 临时文件清理

fn walk_temp_files(dir: &Path, cutoff: SystemTime, dry_run: bool, removed: &mut i64, freed: &mut u64) {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let rd = match std::fs::read_dir(&cur) {
            Ok(r) => r,
            Err(_) => continue,
        };
        for ent in rd.flatten() {
            let p = ent.path();
            let meta = match std::fs::symlink_metadata(&p) {
                Ok(m) => m,
                Err(_) => continue,
            };
            let ft = meta.file_type();
            if ft.is_dir() {
                stack.push(p);
            } else if ft.is_file() {
                let modified = match meta.modified() {
                    Ok(m) => m,
                    Err(_) => continue,
                };
                if modified < cutoff {
                    let len = meta.len();
                    if dry_run {
                        *removed += 1;
                        *freed += len;
                    } else if std::fs::remove_file(&p).is_ok() {
                        *removed += 1;
                        *freed += len;
                    }
                }
            }
        }
    }
}

fn storage_cleanup(mode: &str, args: &Value) -> Value {
    let older_days = arg_i64(args, "OlderThanDays", 1).max(1) as u64;
    let dry_run = arg_bool(args, "DryRun", false);
    let now = SystemTime::now();
    let cutoff = match now.checked_sub(Duration::from_secs(older_days.saturating_mul(86400))) {
        Some(t) => t,
        None => {
            return ok_envelope(mode, json!({ "Removed": 0, "MB": 0 }), Vec::new());
        }
    };

    let mut targets: Vec<PathBuf> = Vec::new();
    if let Ok(t) = std::env::var("TEMP") {
        if !t.trim().is_empty() {
            targets.push(PathBuf::from(t));
        }
    }
    let win = system_root();
    targets.push(Path::new(&win).join("Temp"));
    targets.push(
        Path::new(&win)
            .join("SoftwareDistribution")
            .join("Download"),
    );

    let mut removed: i64 = 0;
    let mut freed: u64 = 0;
    for dir in targets {
        if !dir.exists() {
            continue;
        }
        walk_temp_files(&dir, cutoff, dry_run, &mut removed, &mut freed);
    }
    let mb = round1(freed as f64 / 1024.0 / 1024.0);
    ok_envelope(
        mode,
        json!({ "Removed": removed, "MB": approx1(mb) }),
        Vec::new(),
    )
}

// ---------------------------------------------------------------- 卷影副本（VSS）

fn format_dmtf(s: &str) -> String {
    let t = s.trim();
    let bytes = t.as_bytes();
    if bytes.len() >= 14 && bytes[..14].iter().all(|b| b.is_ascii_digit()) {
        format!(
            "{}-{}-{} {}:{}:{}",
            &t[0..4],
            &t[4..6],
            &t[6..8],
            &t[8..10],
            &t[10..12],
            &t[12..14]
        )
    } else {
        t.to_string()
    }
}

fn shadow_rows() -> Vec<Value> {
    let rows = match wmic_list(
        "Win32_ShadowCopy",
        "ID,VolumeName,InstallDate,DeviceObject,ProviderName",
    ) {
        Some(r) => r,
        None => return Vec::new(),
    };
    let mut out = Vec::new();
    for r in rows {
        if !r.contains_key("ID") && !r.contains_key("VolumeName") {
            continue;
        }
        let id = r.get("ID").cloned().unwrap_or_default();
        let volume = r.get("VolumeName").cloned().unwrap_or_default();
        let created_raw = r.get("InstallDate").cloned().unwrap_or_default();
        let device = r.get("DeviceObject").cloned().unwrap_or_default();
        let provider = r.get("ProviderName").cloned().unwrap_or_default();
        out.push(json!({
            "Id": id,
            "Volume": volume,
            "Created": format_dmtf(&created_raw),
            "Device": device,
            "Provider": provider,
        }));
    }
    out
}

fn vss_list(mode: &str) -> Value {
    let rows = shadow_rows();
    let data = json!({ "Count": rows.len() });
    ok_envelope(mode, data, rows)
}

fn shadow_id_matches(a: &str, b: &str) -> bool {
    let norm = |s: &str| s.trim().trim_matches(|c| c == '{' || c == '}').to_lowercase();
    let na = norm(a);
    let nb = norm(b);
    !na.is_empty() && na == nb
}

fn vss_create(mode: &str, args: &Value) -> Value {
    let volume = arg_str(args, "Volume", "C:\\");
    let dry_run = arg_bool(args, "DryRun", false);
    if dry_run {
        return ok_only(mode);
    }
    if !is_admin() {
        return err_envelope(mode, &admin_error());
    }
    let mut v = volume.trim().to_string();
    if v.is_empty() {
        v = "C:".to_string();
    }
    if v.ends_with('\\') && v.len() > 2 {
        v.pop();
    }
    let exe = system32_tool("vssadmin.exe");
    let arg = format!("/for={}", v);
    let out = run(&exe, &["create", "shadow", &arg], None, 180000);
    if out.timed_out {
        return err_envelope(mode, "vssadmin 执行超时");
    }
    if out.code == Some(0) {
        ok_only(mode)
    } else {
        let msg = out.combined();
        let code = out
            .code
            .map(|c| c.to_string())
            .unwrap_or_else(|| "未知".to_string());
        err_envelope(
            mode,
            &format!("创建卷影副本失败（退出码 {}）：{}", code, msg.trim()),
        )
    }
}

fn vss_remove(mode: &str, args: &Value) -> Value {
    let mut id = arg_str(args, "ShadowId", "");
    if id.trim().is_empty() {
        id = arg_str(args, "Id", "");
    }
    let dry_run = arg_bool(args, "DryRun", false);
    let rows = shadow_rows();
    let found = rows.iter().any(|r| {
        r.get("Id")
            .and_then(|v| v.as_str())
            .map(|s| shadow_id_matches(s, &id))
            .unwrap_or(false)
    });
    if !found {
        return err_envelope(mode, "找不到这个卷影副本");
    }
    if dry_run {
        return ok_only(mode);
    }
    if !is_admin() {
        return err_envelope(mode, &admin_error());
    }
    let exe = system32_tool("vssadmin.exe");
    let arg = format!("/shadow={}", id.trim());
    let out = run(&exe, &["delete", "shadows", &arg, "/quiet"], None, 180000);
    if out.timed_out {
        return err_envelope(mode, "vssadmin 执行超时");
    }
    if out.code == Some(0) {
        ok_only(mode)
    } else {
        let msg = out.combined();
        let code = out
            .code
            .map(|c| c.to_string())
            .unwrap_or_else(|| "未知".to_string());
        err_envelope(
            mode,
            &format!("删除卷影副本失败（退出码 {}）：{}", code, msg.trim()),
        )
    }
}

// ---------------------------------------------------------------- Windows Server Backup

fn wb_module_installed() -> bool {
    let win = system_root();
    let mut candidates = vec![
        Path::new(&win)
            .join("System32")
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("Modules")
            .join("WindowsServerBackup"),
        Path::new(&win)
            .join("System32")
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("Modules")
            .join("WindowsServerBackup")
            .join("WindowsServerBackup.psd1"),
        Path::new(&win).join("System32").join("WindowsServerBackup"),
    ];
    if let Ok(pf) = std::env::var("ProgramFiles") {
        candidates.push(
            Path::new(&pf)
                .join("WindowsPowerShell")
                .join("Modules")
                .join("WindowsServerBackup"),
        );
    }
    candidates.iter().any(|p| p.exists())
}

fn wb_exe() -> String {
    system32_tool("wbadmin.exe")
}

struct WbRow {
    time: String,
    target: String,
    version: String,
    result: String,
}

fn normalize_wb_time(s: &str) -> String {
    let t = s.trim();
    if t.is_empty() {
        return String::new();
    }
    let patterns: [&str; 4] = [
        r"(\d{4})[-/](\d{1,2})[-/](\d{1,2})[ T](\d{1,2}):(\d{2})",
        r"(\d{1,2})/(\d{1,2})/(\d{4})[ T](\d{1,2}):(\d{2})",
        r"(\d{4})[-/](\d{1,2})[-/](\d{1,2})-(\d{1,2}):(\d{2})",
        r"(\d{1,2})/(\d{1,2})/(\d{4})-(\d{1,2}):(\d{2})",
    ];
    for (idx, pat) in patterns.iter().enumerate() {
        if let Ok(re) = regex::Regex::new(pat) {
            if let Some(caps) = re.captures(t) {
                let nums: Vec<u32> = (1..=5)
                    .map(|i| {
                        caps.get(i)
                            .and_then(|m| m.as_str().parse::<u32>().ok())
                            .unwrap_or(0)
                    })
                    .collect();
                let (y, mo, d, h, mi) = if idx == 0 || idx == 2 {
                    (nums[0], nums[1], nums[2], nums[3], nums[4])
                } else {
                    (nums[2], nums[0], nums[1], nums[3], nums[4])
                };
                if y > 0 && mo >= 1 && mo <= 12 && d >= 1 && d <= 31 {
                    return format!("{:04}-{:02}-{:02} {:02}:{:02}", y, mo, d, h, mi);
                }
            }
        }
    }
    t.to_string()
}

fn parse_wb_versions(out: &str) -> Vec<WbRow> {
    let mut blocks: Vec<Vec<&str>> = Vec::new();
    let mut cur: Vec<&str> = Vec::new();
    for line in out.lines() {
        let l = line.trim_end_matches('\r');
        if l.trim().is_empty() {
            if !cur.is_empty() {
                blocks.push(cur);
                cur = Vec::new();
            }
        } else {
            cur.push(l);
        }
    }
    if !cur.is_empty() {
        blocks.push(cur);
    }

    let mut rows = Vec::new();
    for block in blocks {
        let mut time = String::new();
        let mut target = String::new();
        let mut version = String::new();
        let mut result = String::new();
        for line in &block {
            let pos = match line.char_indices().find(|(_, c)| *c == ':' || *c == '：') {
                Some(v) => v,
                None => continue,
            };
            let key_raw = line[..pos.0].trim();
            let key = key_raw.to_lowercase();
            let val = line[pos.0 + pos.1.len_utf8()..].trim();
            if key.contains("backup time")
                || key_raw.contains("备份时间")
                || key_raw.contains("備份時間")
            {
                time = val.to_string();
            } else if key.contains("version identifier")
                || key.contains("version id")
                || key_raw.contains("版本标识")
                || key_raw.contains("版本標識")
            {
                version = val.to_string();
            } else if key.contains("backup target")
                || key.contains("target")
                || key_raw.contains("备份目标")
                || key_raw.contains("備份目標")
                || key_raw.contains("备份位置")
                || key_raw.contains("備份位置")
            {
                target = val.to_string();
            } else if key.contains("backup result")
                || key.contains("result")
                || key_raw.contains("备份结果")
                || key_raw.contains("備份結果")
            {
                result = val.to_string();
            }
        }
        if time.is_empty() && !version.is_empty() {
            time = normalize_wb_time(&version);
        }
        if time.is_empty() {
            // 语言不认识时退化为：块里第一处日期时间
            for line in &block {
                if let Ok(re) = regex::Regex::new(
                    r"(\d{4}[-/]\d{1,2}[-/]\d{1,2}|\d{1,2}/\d{1,2}/\d{4})[- T](\d{1,2}:\d{2})",
                ) {
                    if let Some(m) = re.find(line) {
                        time = normalize_wb_time(m.as_str());
                        break;
                    }
                }
            }
        }
        if time.is_empty() && version.is_empty() {
            continue;
        }
        rows.push(WbRow {
            time: normalize_wb_time(&time),
            target,
            version,
            result,
        });
    }
    rows.sort_by(|a, b| b.time.cmp(&a.time));
    rows
}

fn wb_all_versions() -> Vec<WbRow> {
    let out = run(&wb_exe(), &["get", "versions"], None, 60000);
    if out.timed_out || out.code != Some(0) {
        return Vec::new();
    }
    parse_wb_versions(&out.stdout)
}

fn wb_status(mode: &str) -> Value {
    let installed = wb_module_installed();
    let mut last_time = String::new();
    let mut last_result = String::new();
    let next_time = String::new();
    let mut versions: i64 = 0;
    let mut target = String::new();
    let schedule = String::new();
    if installed {
        let rows = wb_all_versions();
        versions = rows.len() as i64;
        if let Some(first) = rows.first() {
            last_time = first.time.clone();
            last_result = first.result.clone();
            target = first.target.clone();
        }
    }
    let data = json!({
        "Installed": installed,
        "LastTime": last_time,
        "LastResult": last_result,
        "NextTime": next_time,
        "Versions": versions,
        "Target": target,
        "Schedule": schedule,
    });
    ok_envelope(mode, data, Vec::new())
}

fn csv_first_field(line: &str) -> String {
    let t = line.trim();
    if let Some(rest) = t.strip_prefix('"') {
        let mut out = String::new();
        let mut chars = rest.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    out.push('"');
                } else {
                    break;
                }
            } else {
                out.push(c);
            }
        }
        out
    } else {
        t.split(',').next().unwrap_or("").to_string()
    }
}

fn find_wb_policy_task() -> Option<String> {
    let out = run(
        &system32_tool("schtasks.exe"),
        &["/query", "/fo", "csv", "/nh"],
        None,
        30000,
    );
    if out.timed_out || out.code != Some(0) {
        return None;
    }
    for line in out.stdout.lines() {
        let name = csv_first_field(line);
        if name
            .to_lowercase()
            .starts_with("\\microsoft\\windows\\windowsbackup\\")
        {
            return Some(name);
        }
    }
    None
}

fn wb_start(mode: &str, args: &Value) -> Value {
    let dry_run = arg_bool(args, "DryRun", false);
    if !wb_module_installed() {
        return err_envelope(mode, "本机没有安装 Windows Server Backup（可点「安装备份功能」）");
    }
    let task = match find_wb_policy_task() {
        Some(t) => t,
        None => {
            return err_envelope(
                mode,
                "还没有备份策略：请先安装备份功能并在服务器管理里配置一次，或改用「系统备份（wbadmin）」参数目标盘",
            );
        }
    };
    if dry_run {
        return ok_only(mode);
    }
    if !is_admin() {
        return err_envelope(mode, &admin_error());
    }
    let out = run(
        &system32_tool("schtasks.exe"),
        &["/run", "/tn", &task],
        None,
        60000,
    );
    if out.timed_out {
        return err_envelope(mode, "启动备份任务超时");
    }
    if out.code == Some(0) {
        ok_only(mode)
    } else {
        let msg = out.combined();
        let code = out
            .code
            .map(|c| c.to_string())
            .unwrap_or_else(|| "未知".to_string());
        err_envelope(
            mode,
            &format!("启动备份失败（退出码 {}）：{}", code, msg.trim()),
        )
    }
}

fn wb_history(mode: &str, args: &Value) -> Value {
    let max = arg_i64(args, "Max", 20).max(0) as usize;
    let mut rows = if wb_module_installed() {
        wb_all_versions()
    } else {
        Vec::new()
    };
    rows.truncate(max);
    let items: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            json!({
                "Time": r.time,
                "Target": r.target,
                "Version": r.version,
                "Result": r.result,
            })
        })
        .collect();
    let data = json!({ "Count": items.len() });
    ok_envelope(mode, data, items)
}

fn wb_install(mode: &str, args: &Value) -> Value {
    let dry_run = arg_bool(args, "DryRun", false);
    if dry_run {
        return ok_only(mode);
    }
    if !is_admin() {
        return err_envelope(mode, &admin_error());
    }
    let out = run(
        &system32_tool("Dism.exe"),
        &[
            "/online",
            "/enable-feature",
            "/featurename:Windows-Server-Backup",
            "/all",
            "/norestart",
        ],
        None,
        900000,
    );
    if out.timed_out {
        return err_envelope(mode, "DISM 安装 Windows-Server-Backup 超时");
    }
    match out.code {
        Some(0) | Some(3010) => ok_only(mode),
        other => {
            let msg = out.combined();
            let code = other
                .map(|c| c.to_string())
                .unwrap_or_else(|| "未知".to_string());
            err_envelope(
                mode,
                &format!(
                    "安装 Windows-Server-Backup 失败（退出码 {}）：{}",
                    code,
                    msg.trim()
                ),
            )
        }
    }
}
