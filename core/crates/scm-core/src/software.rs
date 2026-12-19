//! 软件清单 / 静默卸载 / SMB 共享与 NTFS 权限
//! 对应 gui\Run-GuiReadySoftware.ps1 + lib\GuiReady.Software.ps1 + lib\GuiReady.Perms.ps1
//! + lib\GuiReady.Common.ps1 的 Get-GuiReadySmbShares。
//!
//! 模式：list / uninstall / export / share-list / share-grant / share-revoke /
//!       acl-list / acl-set / effective

use std::ffi::c_void;
use std::mem::size_of;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;

use regex::Regex;
use serde_json::{json, Value};

use crate::ctx::{arg_str, now_roundtrip, Ctx};
use scm_sys::{format_error, from_wide, to_wide};

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, HANDLE,
};
use windows_sys::Win32::Security::{
    AddAccessAllowedAceEx, AddAccessDeniedAceEx, AddAce, EqualSid, GetAce, GetAclInformation,
    GetLengthSid, GetSecurityDescriptorControl, GetSecurityDescriptorDacl,
    GetSecurityDescriptorGroup, GetSecurityDescriptorOwner, GetTokenInformation, InitializeAcl,
    InitializeSecurityDescriptor, IsValidSid, LookupAccountNameW, LookupAccountSidW,
    MakeSelfRelativeSD, SetSecurityDescriptorDacl, SetSecurityDescriptorGroup,
    SetSecurityDescriptorOwner, ACL, ACE_HEADER, ACL_REVISION, ACL_SIZE_INFORMATION,
    AclSizeInformation, INHERITED_ACE, SE_DACL_PROTECTED, TokenGroups, TOKEN_GROUPS, TOKEN_QUERY,
};
use windows_sys::Win32::Globalization::{CompareStringW, GetUserDefaultLCID};
use windows_sys::Win32::Storage::FileSystem::GetFullPathNameW;
use windows_sys::Win32::System::SystemServices::SE_GROUP_USE_FOR_DENY_ONLY;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

const SE_FILE_OBJECT: i32 = 1;
const DACL_SECURITY_INFORMATION: u32 = 4;
const PROTECTED_DACL_SECURITY_INFORMATION: u32 = 0x8000_0000;
const UNPROTECTED_DACL_SECURITY_INFORMATION: u32 = 0x2000_0000;

const OBJECT_INHERIT_ACE: u32 = 0x1;
const CONTAINER_INHERIT_ACE: u32 = 0x2;

#[repr(C)]
struct SHARE_INFO_502 {
    shi502_netname: *mut u16,
    shi502_type: u32,
    shi502_remark: *mut u16,
    shi502_permissions: u32,
    shi502_max_uses: u32,
    shi502_current_uses: u32,
    shi502_path: *mut u16,
    shi502_passwd: *mut u16,
    shi502_reserved: u32,
    shi502_security_descriptor: *mut c_void,
}

#[link(name = "advapi32")]
extern "system" {
    fn GetNamedSecurityInfoW(
        pobjectname: *const u16,
        objecttype: i32,
        securityinfo: u32,
        ppsidowner: *mut *mut c_void,
        ppsidgroup: *mut *mut c_void,
        ppdacl: *mut *mut ACL,
        ppsacl: *mut *mut ACL,
        ppsecuritydescriptor: *mut *mut c_void,
    ) -> u32;
    fn SetNamedSecurityInfoW(
        pobjectname: *mut u16,
        objecttype: i32,
        securityinfo: u32,
        psidowner: *mut c_void,
        psidgroup: *mut c_void,
        pdacl: *const ACL,
        psacl: *const ACL,
    ) -> u32;
}

#[link(name = "netapi32")]
extern "system" {
    fn NetApiBufferFree(buffer: *const c_void) -> u32;
    fn NetShareGetInfo(
        servername: *const u16,
        netname: *const u16,
        level: u32,
        bufptr: *mut *mut u8,
    ) -> u32;
    fn NetShareSetInfo(
        servername: *const u16,
        netname: *const u16,
        level: u32,
        buf: *const u8,
        parm_err: *mut u32,
    ) -> u32;
}

// ---------------------------------------------------------------- 封套与参数

fn ok_env(mode: &str, data: Value, items: Vec<Value>) -> Value {
    json!({
        "Mode": mode,
        "Stamp": now_roundtrip(),
        "Error": "",
        "Data": data,
        "Items": items,
    })
}

fn err_env(mode: &str, msg: &str) -> Value {
    // PowerShell: Write-SoftResult -ErrorText ... 时 Data=$null、Items=@($null) -> [null]
    json!({
        "Mode": mode,
        "Stamp": now_roundtrip(),
        "Error": msg,
        "Data": Value::Null,
        "Items": [Value::Null],
    })
}

/// 对应 PowerShell 的 Mandatory 参数绑定：空字符串直接报错
fn require_str(args: &Value, key: &str) -> Result<String, String> {
    let v = arg_str(args, key, "");
    if v.is_empty() {
        return Err(format!(
            "无法将参数绑定到参数“{}”，因为该参数为空字符串。",
            key
        ));
    }
    Ok(v)
}

/// 对应 runner 里的 Get-OptBool：bool 原样；否则 [string]$v -match '^(1|true|yes|on)$'
fn opt_bool(args: &Value, key: &str, default: bool) -> bool {
    match args.get(key) {
        None | Some(Value::Null) => default,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => match n.as_i64() {
            Some(1) => true,
            _ => false,
        },
        Some(Value::String(s)) => {
            let t = s.to_ascii_lowercase();
            matches!(t.as_str(), "1" | "true" | "yes" | "on")
        }
        Some(other) => {
            let t = other.to_string().to_ascii_lowercase();
            matches!(t.as_str(), "1" | "true" | "yes" | "on")
        }
    }
}

// ---------------------------------------------------------------- 1. 软件清单

use winreg::enums::{RegType, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
use winreg::RegKey;

#[derive(Clone)]
struct SwItem {
    name: String,
    version: String,
    publisher: String,
    install_date: String,
    install_location: String,
    uninstall_string: String,
    quiet_uninstall_string: String,
    source: String,
    key: String,
}

// ---- 复刻 Windows PowerShell 5.1 Sort-Object（List<T>.Sort 的 DepthLimitedQuickSort，不稳定的挖坑快排）
//      比较规则：当前用户区域、忽略大小写（CompareStringW + NORM_IGNORECASE）

fn compare_item_names(a: &str, b: &str) -> i32 {
    let wa = to_wide(a);
    let wb = to_wide(b);
    let lcid = unsafe { GetUserDefaultLCID() };
    let r = unsafe {
        CompareStringW(
            lcid,
            1, // NORM_IGNORECASE
            wa.as_ptr(),
            wa.len() as i32 - 1,
            wb.as_ptr(),
            wb.len() as i32 - 1,
        )
    };
    if r == 0 {
        // 极少数失败时退回不区分大小写的字节序比较
        return match a.to_lowercase().cmp(&b.to_lowercase()) {
            std::cmp::Ordering::Less => -1,
            std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Greater => 1,
        };
    }
    r - 2
}

fn sw_swap_if_greater(a: &mut Vec<SwItem>, i: isize, j: isize) {
    if i != j {
        let c = compare_item_names(&a[i as usize].name, &a[j as usize].name);
        if c > 0 {
            a.swap(i as usize, j as usize);
        }
    }
}

fn sw_down_heap(a: &mut Vec<SwItem>, i: isize, n: isize, lo: isize) {
    let d = a[(lo + i - 1) as usize].clone();
    let mut i = i;
    while i <= n / 2 {
        let mut child = 2 * i;
        if child < n
            && compare_item_names(
                &a[(lo + child - 1) as usize].name,
                &a[(lo + child) as usize].name,
            ) < 0
        {
            child += 1;
        }
        if !(compare_item_names(&d.name, &a[(lo + child - 1) as usize].name) < 0) {
            break;
        }
        a[(lo + i - 1) as usize] = a[(lo + child - 1) as usize].clone();
        i = child;
    }
    a[(lo + i - 1) as usize] = d;
}

fn sw_heapsort(a: &mut Vec<SwItem>, lo: isize, hi: isize) {
    let n = hi - lo + 1;
    let mut i = n / 2;
    while i >= 1 {
        sw_down_heap(a, i, n, lo);
        i -= 1;
    }
    let mut i = n;
    while i > 1 {
        a.swap(lo as usize, (lo + i - 1) as usize);
        sw_down_heap(a, 1, i - 1, lo);
        i -= 1;
    }
}

fn sw_quick_sort(a: &mut Vec<SwItem>, left_in: isize, right_in: isize, mut depth: isize) {
    let mut left = left_in;
    let mut right = right_in;
    loop {
        if depth == 0 {
            sw_heapsort(a, left, right);
            return;
        }
        let mut i = left;
        let mut j = right;
        let mid = i + ((j - i) >> 1);
        sw_swap_if_greater(a, i, mid);
        sw_swap_if_greater(a, i, j);
        sw_swap_if_greater(a, mid, j);
        let pivot = a[mid as usize].name.clone();
        loop {
            while compare_item_names(&a[i as usize].name, &pivot) < 0 {
                i += 1;
            }
            while compare_item_names(&pivot, &a[j as usize].name) < 0 {
                j -= 1;
            }
            if i > j {
                break;
            }
            if i < j {
                a.swap(i as usize, j as usize);
            }
            i += 1;
            j -= 1;
            if i > j {
                break;
            }
        }
        depth -= 1;
        if (j - left) <= (right - i) {
            if left < j {
                sw_quick_sort(a, left, j, depth);
            }
            left = i;
        } else {
            if i < right {
                sw_quick_sort(a, i, right, depth);
            }
            right = j;
        }
        if !(left < right) {
            return;
        }
    }
}

fn reg_text(k: &RegKey, name: &str) -> String {
    match k.get_raw_value(name) {
        Ok(v) => match v.vtype {
            RegType::REG_SZ | RegType::REG_EXPAND_SZ => {
                let mut u16s = Vec::with_capacity(v.bytes.len() / 2);
                for ch in v.bytes.chunks_exact(2) {
                    u16s.push(u16::from_le_bytes([ch[0], ch[1]]));
                }
                while u16s.last() == Some(&0) {
                    u16s.pop();
                }
                String::from_utf16_lossy(&u16s)
            }
            RegType::REG_DWORD => {
                if v.bytes.len() >= 4 {
                    u32::from_le_bytes([v.bytes[0], v.bytes[1], v.bytes[2], v.bytes[3]]).to_string()
                } else {
                    String::new()
                }
            }
            RegType::REG_QWORD => {
                if v.bytes.len() >= 8 {
                    let mut b = [0u8; 8];
                    b.copy_from_slice(&v.bytes[..8]);
                    u64::from_le_bytes(b).to_string()
                } else {
                    String::new()
                }
            }
            _ => String::new(),
        },
        Err(_) => String::new(),
    }
}

fn software_items() -> Vec<SwItem> {
    // (注册表子键路径, Source, PSPath 前缀)，顺序与 PowerShell 的 $roots 一致
    let roots = [
        (
            "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
            "HKLM",
            "HKEY_LOCAL_MACHINE\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
            false,
        ),
        (
            "Software\\Wow6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
            "HKLM32",
            "HKEY_LOCAL_MACHINE\\Software\\Wow6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
            false,
        ),
        (
            "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
            "HKCU",
            "HKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
            true,
        ),
    ];
    let mut rows: Vec<SwItem> = Vec::new();
    for (path, source, display, hkcu) in roots {
        let predef = if hkcu {
            RegKey::predef(HKEY_CURRENT_USER)
        } else {
            RegKey::predef(HKEY_LOCAL_MACHINE)
        };
        let parent = match predef.open_subkey(path) {
            Ok(k) => k,
            Err(_) => continue,
        };
        for sub in parent.enum_keys().flatten() {
            let k = match parent.open_subkey(&sub) {
                Ok(k) => k,
                Err(_) => continue,
            };
            let name = reg_text(&k, "DisplayName");
            if name.is_empty() {
                continue;
            }
            rows.push(SwItem {
                name,
                version: reg_text(&k, "DisplayVersion"),
                publisher: reg_text(&k, "Publisher"),
                install_date: reg_text(&k, "InstallDate"),
                install_location: reg_text(&k, "InstallLocation"),
                uninstall_string: reg_text(&k, "UninstallString"),
                quiet_uninstall_string: reg_text(&k, "QuietUninstallString"),
                source: source.to_string(),
                key: format!("Microsoft.PowerShell.Core\\Registry::{}\\{}", display, sub),
            });
        }
    }
    // PowerShell Sort-Object Name 的实际行为（不稳定的 DepthLimitedQuickSort）
    if rows.len() > 1 {
        let hi = rows.len() as isize - 1;
        sw_quick_sort(&mut rows, 0, hi, 32);
    }
    rows
}

fn item_json(it: &SwItem) -> Value {
    json!({
        "Name": it.name,
        "Version": it.version,
        "Publisher": it.publisher,
        "InstallDate": it.install_date,
        "InstallLocation": it.install_location,
        "UninstallString": it.uninstall_string,
        "QuietUninstallString": it.quiet_uninstall_string,
        "Source": it.source,
        "Key": it.key,
    })
}

fn cmd_list() -> Value {
    let items = software_items();
    let count = items.len();
    let arr: Vec<Value> = items.iter().map(item_json).collect();
    ok_env("list", json!({ "Count": count }), arr)
}

// ---------------------------------------------------------------- 2. 静默卸载

fn cmd_uninstall(args: &Value) -> Result<Value, String> {
    let key = require_str(args, "Key")?;
    let dry_run = opt_bool(args, "DryRun", false);
    let items = software_items();
    let item = match items
        .into_iter()
        .find(|i| i.key.eq_ignore_ascii_case(&key))
    {
        Some(i) => i,
        None => return Err(format!("软件清单里没有这个条目：{}", key)),
    };

    let cmd = if !item.quiet_uninstall_string.is_empty() {
        item.quiet_uninstall_string.clone()
    } else {
        let raw = &item.uninstall_string;
        let re_guid = Regex::new(r"\{[0-9A-Fa-f\-]{36}\}").unwrap();
        if let Some(m) = re_guid.find(raw) {
            format!("msiexec.exe /x {} /qn /norestart", m.as_str())
        } else if !raw.is_empty() {
            return Err(format!(
                "「{}」没有静默卸载命令，请手动卸载。原命令：{}",
                item.name, raw
            ));
        } else {
            return Err(format!("「{}」没有卸载命令。", item.name));
        }
    };

    if dry_run {
        return Ok(ok_env(
            "uninstall",
            json!({ "Name": item.name, "Command": cmd, "DryRun": true }),
            Vec::new(),
        ));
    }

    let mut exe = "msiexec.exe".to_string();
    let mut exe_args = cmd.clone();
    let re_quoted = Regex::new(r#"^\s*"([^"]+)"\s*(.*)$"#).unwrap();
    let re_plain = Regex::new(r"^\s*(\S+)\s+(.*)$").unwrap();
    if let Some(c) = re_quoted.captures(&cmd) {
        exe = c[1].to_string();
        exe_args = c[2].to_string();
    } else if let Some(c) = re_plain.captures(&cmd) {
        exe = c[1].to_string();
        exe_args = c[2].to_string();
    }

    let status = {
        let mut c = Command::new(&exe);
        if !exe_args.is_empty() {
            c.raw_arg(&exe_args);
        }
        c.status().map_err(|e| e.to_string())?
    };
    let code = status.code().unwrap_or(-1);
    Ok(ok_env(
        "uninstall",
        json!({ "Name": item.name, "ExitCode": code, "Command": cmd }),
        Vec::new(),
    ))
}

// ---------------------------------------------------------------- 3. 导出 CSV

fn csv_quote(s: &str) -> String {
    // PowerShell 5.1 Export-Csv：所有字段都加引号，内部引号翻倍
    format!("\"{}\"", s.replace('"', "\"\""))
}

fn cmd_export(args: &Value) -> Result<Value, String> {
    let path = require_str(args, "Path")?;
    let p = Path::new(&path);
    let parent = p.parent().map(|d| d.to_path_buf()).unwrap_or_default();
    if !parent.as_os_str().is_empty() && !parent.exists() {
        std::fs::create_dir_all(&parent).map_err(|e| e.to_string())?;
    }
    let items = software_items();
    let mut out = String::new();
    out.push_str("\"Name\",\"Version\",\"Publisher\",\"InstallDate\",\"InstallLocation\",\"Source\"\r\n");
    for it in &items {
        let cells = [
            csv_quote(&it.name),
            csv_quote(&it.version),
            csv_quote(&it.publisher),
            csv_quote(&it.install_date),
            csv_quote(&it.install_location),
            csv_quote(&it.source),
        ];
        out.push_str(&cells.join(","));
        out.push_str("\r\n");
    }
    // PowerShell 5.1 的 Export-Csv -Encoding UTF8 会写 BOM
    let mut bytes: Vec<u8> = vec![0xEF, 0xBB, 0xBF];
    bytes.extend_from_slice(out.as_bytes());
    std::fs::write(&path, &bytes).map_err(|e| e.to_string())?;
    Ok(ok_env("export", json!({ "Path": path }), Vec::new()))
}

// ---------------------------------------------------------------- 4. SMB 共享清单

fn cmd_share_list(ctx: &Ctx) -> Value {
    // 复用已迁移的 RoleTools / Common.Get-GuiReadySmbShares 实现（WMI root/Microsoft/Windows/SMB）
    let inner = crate::sys::roletools::handle("share-list", &json!({}), ctx);
    let items: Vec<Value> = inner
        .as_ref()
        .and_then(|v| v.get("Items"))
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let count = items.len();
    ok_env("share-list", json!({ "Count": count }), items)
}

// ---------------------------------------------------------------- 5. SMB 共享授权 / 收回

fn net_err(code: u32) -> String {
    let s = format_error(code);
    if s.is_empty() || s.starts_with("Win32 error") {
        format!("错误码 {}", code)
    } else {
        s
    }
}

fn share_rights_mask(access: &str) -> u32 {
    match access.to_ascii_lowercase().as_str() {
        "full" => 0x001F_01FF,
        "change" => 0x0013_01BF,
        _ => 0x0012_00A9, // Read
    }
}

/// Grant：把账户的允许 ACE 权限并集上 mask；Revoke：删除该账户的所有 ACE
fn modify_share_acl(share: &str, sid: &SidBuf, grant: Option<u32>) -> Result<(), String> {
    unsafe {
        let name_w = to_wide(share);
        let mut buf: *mut u8 = std::ptr::null_mut();
        let st = NetShareGetInfo(std::ptr::null(), name_w.as_ptr(), 502, &mut buf);
        if st != 0 {
            if st == 2310 {
                return Err(format!("找不到共享：{}", share));
            }
            return Err(net_err(st));
        }
        let info = &*(buf as *const SHARE_INFO_502);
        let sd = info.shi502_security_descriptor;
        if sd.is_null() {
            NetApiBufferFree(buf as *const c_void);
            return Err("共享没有安全描述符".to_string());
        }

        let mut present: i32 = 0;
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut defaulted: i32 = 0;
        if GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted) == 0 {
            let msg = format!("读取共享安全描述符失败：{}", format_error(GetLastError()));
            NetApiBufferFree(buf as *const c_void);
            return Err(msg);
        }
        let (ace_count, old_bytes) = if present != 0 && !dacl.is_null() {
            match acl_stats(dacl) {
                Ok(v) => v,
                Err(e) => {
                    NetApiBufferFree(buf as *const c_void);
                    return Err(e);
                }
            }
        } else {
            (0, size_of::<ACL>() as u32)
        };

        let new_ace_size = (8 + sid.bytes().len()) as u32;
        let cap = old_bytes as usize + new_ace_size as usize + size_of::<ACL>() + 32;
        let mut builder = match AclBuilder::new(cap) {
            Ok(b) => b,
            Err(e) => {
                NetApiBufferFree(buf as *const c_void);
                return Err(e);
            }
        };

        let mut merged = false;
        for i in 0..ace_count {
            let mut pace: *mut c_void = std::ptr::null_mut();
            if GetAce(dacl, i, &mut pace) == 0 || pace.is_null() {
                continue;
            }
            let hdr = &*(pace as *const ACE_HEADER);
            let size = hdr.AceSize as usize;
            if size < 8 {
                continue;
            }
            let is_allow = hdr.AceType == 0;
            let is_deny = hdr.AceType == 1;
            let mut is_target = false;
            if is_allow || is_deny {
                let ace_sid = (pace as *mut u8).add(8) as *mut c_void;
                is_target = EqualSid(ace_sid, sid.as_psid()) != 0;
            }
            match grant {
                Some(mask) => {
                    if is_allow && is_target {
                        if merged {
                            continue;
                        }
                        merged = true;
                        let mut copy =
                            std::slice::from_raw_parts(pace as *const u8, size).to_vec();
                        let old_mask = u32::from_le_bytes([copy[4], copy[5], copy[6], copy[7]]);
                        copy[4..8].copy_from_slice(&(old_mask | mask).to_le_bytes());
                        if let Err(e) = builder.append_existing(copy.as_ptr(), size) {
                            NetApiBufferFree(buf as *const c_void);
                            return Err(e);
                        }
                    } else if let Err(e) = builder.append_existing(pace as *const u8, size) {
                        NetApiBufferFree(buf as *const c_void);
                        return Err(e);
                    }
                }
                None => {
                    if is_target {
                        continue;
                    }
                    if let Err(e) = builder.append_existing(pace as *const u8, size) {
                        NetApiBufferFree(buf as *const c_void);
                        return Err(e);
                    }
                }
            }
        }
        if let Some(mask) = grant {
            if !merged {
                if let Err(e) = builder.append_new(false, 0, mask, sid.as_psid()) {
                    NetApiBufferFree(buf as *const c_void);
                    return Err(e);
                }
            }
        }

        // 用新 DACL 重建自相对安全描述符（保留原有的 Owner / Group）
        let mut abs_sd: windows_sys::Win32::Security::SECURITY_DESCRIPTOR =
            std::mem::zeroed();
        let abs_ptr = &mut abs_sd as *mut _ as *mut c_void;
        if InitializeSecurityDescriptor(abs_ptr, 1) == 0
            || SetSecurityDescriptorDacl(abs_ptr, 1, builder.as_acl(), 0) == 0
        {
            let msg = format!("构造安全描述符失败：{}", format_error(GetLastError()));
            NetApiBufferFree(buf as *const c_void);
            return Err(msg);
        }
        let mut owner: *mut c_void = std::ptr::null_mut();
        let mut group: *mut c_void = std::ptr::null_mut();
        let mut def: i32 = 0;
        if GetSecurityDescriptorOwner(sd, &mut owner, &mut def) != 0 && !owner.is_null() {
            let mut d2: i32 = 0;
            GetSecurityDescriptorOwner(sd, &mut owner, &mut d2);
            SetSecurityDescriptorOwner(abs_ptr, owner, d2);
        }
        if GetSecurityDescriptorGroup(sd, &mut group, &mut def) != 0 && !group.is_null() {
            let mut d2: i32 = 0;
            GetSecurityDescriptorGroup(sd, &mut group, &mut d2);
            SetSecurityDescriptorGroup(abs_ptr, group, d2);
        }
        let mut sr_len: u32 = 0;
        MakeSelfRelativeSD(abs_ptr, std::ptr::null_mut(), &mut sr_len);
        let mut sr = vec![0u8; sr_len as usize];
        if MakeSelfRelativeSD(abs_ptr, sr.as_mut_ptr() as *mut c_void, &mut sr_len) == 0 {
            let msg = format!("构造安全描述符失败：{}", format_error(GetLastError()));
            NetApiBufferFree(buf as *const c_void);
            return Err(msg);
        }

        let set_info = SHARE_INFO_502 {
            shi502_netname: name_w.as_ptr() as *mut u16,
            shi502_type: 0,
            shi502_remark: std::ptr::null_mut(),
            shi502_permissions: 0,
            shi502_max_uses: 0,
            shi502_current_uses: 0,
            shi502_path: std::ptr::null_mut(),
            shi502_passwd: std::ptr::null_mut(),
            shi502_reserved: 0,
            shi502_security_descriptor: sr.as_mut_ptr() as *mut c_void,
        };
        let st = NetShareSetInfo(
            std::ptr::null(),
            name_w.as_ptr(),
            502,
            &set_info as *const _ as *const u8,
            std::ptr::null_mut(),
        );
        NetApiBufferFree(buf as *const c_void);
        if st != 0 {
            return Err(net_err(st));
        }
        Ok(())
    }
}

fn cmd_share_access(mode: &str, args: &Value, grant: bool) -> Result<Value, String> {
    let name = require_str(args, "Name")?;
    let account = require_str(args, "Account")?;
    let access = arg_str(args, "Access", "Read");
    let access_lc = access.to_ascii_lowercase();
    if !matches!(access_lc.as_str(), "full" | "change" | "read") {
        return Err(format!(
            "无法验证参数“Access”的参数值。参数值“{}”不属于集合“Full,Change,Read”。请指定属于集合的值，然后重试该命令。",
            access
        ));
    }
    let dry_run = opt_bool(args, "DryRun", false);
    if dry_run {
        return Ok(ok_env(mode, json!({ "Ok": true }), Vec::new()));
    }
    let sid = account_to_sid(&account)?;
    let grant_mask = if grant {
        Some(share_rights_mask(&access_lc))
    } else {
        None
    };
    modify_share_acl(&name, &sid, grant_mask)?;
    Ok(ok_env(mode, json!({ "Ok": true }), Vec::new()))
}

// ---------------------------------------------------------------- ACL 公共部分

struct SidBuf {
    words: Vec<u32>,
    len: usize,
}

impl SidBuf {
    fn as_psid(&self) -> *mut c_void {
        self.words.as_ptr() as *mut c_void
    }
    fn bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.words.as_ptr() as *const u8, self.len) }
    }
}

fn sid_to_string(bytes: &[u8]) -> String {
    if bytes.len() < 8 {
        return String::new();
    }
    let rev = bytes[0];
    let count = bytes[1] as usize;
    let mut auth: u64 = 0;
    for i in 0..6 {
        auth = (auth << 8) | bytes[2 + i] as u64;
    }
    let mut s = format!("S-{}-{}", rev, auth);
    for i in 0..count {
        let off = 8 + i * 4;
        if off + 4 > bytes.len() {
            break;
        }
        let v = u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]]);
        s.push_str(&format!("-{}", v));
    }
    s
}

fn sid_to_account(sid: *mut c_void) -> String {
    if sid.is_null() {
        return String::new();
    }
    unsafe {
        if IsValidSid(sid) == 0 {
            return String::new();
        }
        let mut name_len: u32 = 0;
        let mut dom_len: u32 = 0;
        let mut sid_use: i32 = 0;
        LookupAccountSidW(
            std::ptr::null(),
            sid,
            std::ptr::null_mut(),
            &mut name_len,
            std::ptr::null_mut(),
            &mut dom_len,
            &mut sid_use,
        );
        if name_len > 0 {
            let mut name = vec![0u16; name_len as usize + 1];
            let mut dom = vec![0u16; dom_len as usize + 1];
            let mut name_len2 = name.len() as u32;
            let mut dom_len2 = dom.len() as u32;
            let ok = LookupAccountSidW(
                std::ptr::null(),
                sid,
                name.as_mut_ptr(),
                &mut name_len2,
                dom.as_mut_ptr(),
                &mut dom_len2,
                &mut sid_use,
            );
            if ok != 0 {
                let n = String::from_utf16_lossy(&name[..name_len2 as usize]);
                let d = String::from_utf16_lossy(&dom[..dom_len2 as usize]);
                return if d.is_empty() {
                    n
                } else {
                    format!("{}\\{}", d, n)
                };
            }
        }
        let len = GetLengthSid(sid) as usize;
        let bytes = std::slice::from_raw_parts(sid as *const u8, len);
        sid_to_string(bytes)
    }
}

fn account_to_sid(account: &str) -> Result<SidBuf, String> {
    let w = to_wide(account);
    unsafe {
        let mut sid_len: u32 = 0;
        let mut dom_len: u32 = 0;
        let mut sid_use: i32 = 0;
        LookupAccountNameW(
            std::ptr::null(),
            w.as_ptr(),
            std::ptr::null_mut(),
            &mut sid_len,
            std::ptr::null_mut(),
            &mut dom_len,
            &mut sid_use,
        );
        if sid_len == 0 {
            return Err(format!("找不到账户：{}", account));
        }
        let mut words: Vec<u32> = vec![0; (sid_len as usize + 3) / 4];
        let mut dom: Vec<u16> = vec![0; dom_len as usize + 1];
        let mut sid_len2 = (words.len() * 4) as u32;
        let mut dom_len2 = dom.len() as u32;
        let ok = LookupAccountNameW(
            std::ptr::null(),
            w.as_ptr(),
            words.as_mut_ptr() as *mut c_void,
            &mut sid_len2,
            dom.as_mut_ptr(),
            &mut dom_len2,
            &mut sid_use,
        );
        if ok == 0 {
            return Err(format!("找不到账户：{}", account));
        }
        Ok(SidBuf {
            words,
            len: sid_len2 as usize,
        })
    }
}

fn current_group_accounts() -> Vec<String> {
    let mut out = Vec::new();
    unsafe {
        let mut token: HANDLE = 0;
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return out;
        }
        let mut len: u32 = 0;
        GetTokenInformation(
            token,
            TokenGroups,
            std::ptr::null_mut(),
            0,
            &mut len,
        );
        if len > 0 {
            let mut buf = vec![0u8; len as usize];
            let mut len2 = len;
            let ok = GetTokenInformation(
                token,
                TokenGroups,
                buf.as_mut_ptr() as *mut c_void,
                len,
                &mut len2,
            );
            if ok != 0 {
                let tg = buf.as_ptr() as *const TOKEN_GROUPS;
                let count = (*tg).GroupCount as usize;
                let groups = (*tg).Groups.as_ptr();
                for i in 0..count {
                    let ga = &*groups.add(i);
                    if (ga.Attributes as i32 & SE_GROUP_FOR_DENY_ONLY) != 0 {
                        continue;
                    }
                    let name = sid_to_account(ga.Sid);
                    if !name.is_empty() {
                        out.push(name);
                    }
                }
            }
        }
        CloseHandle(token);
    }
    out
}

const SE_GROUP_FOR_DENY_ONLY: i32 = SE_GROUP_USE_FOR_DENY_ONLY;

/// .NET FileSystemRights.ToString()（按 .NET Framework InternalFlagsFormat 的行为）
fn format_rights(mask: u32) -> String {
    if mask == 0 {
        return "0".to_string();
    }
    // 按数值升序排列；重复值保留 .NET GetNames 的顺序（降序扫描时取到观察到的名称）
    const RIGHTS: &[(u32, &str)] = &[
        (1, "ListDirectory"),
        (1, "ReadData"),
        (2, "WriteData"),
        (2, "CreateFiles"),
        (4, "CreateDirectories"),
        (4, "AppendData"),
        (8, "ReadExtendedAttributes"),
        (16, "WriteExtendedAttributes"),
        (32, "Traverse"),
        (32, "ExecuteFile"),
        (64, "DeleteSubdirectoriesAndFiles"),
        (128, "ReadAttributes"),
        (256, "WriteAttributes"),
        (278, "Write"),
        (65536, "Delete"),
        (131072, "ReadPermissions"),
        (131209, "Read"),
        (131241, "ReadAndExecute"),
        (197055, "Modify"),
        (262144, "ChangePermissions"),
        (524288, "TakeOwnership"),
        (1048576, "Synchronize"),
        (2032127, "FullControl"),
    ];
    let mut rest = mask;
    let mut names: Vec<&str> = Vec::new();
    for (val, name) in RIGHTS.iter().rev() {
        if (rest & *val) == *val {
            rest -= *val;
            names.insert(0, name);
        }
    }
    if rest != 0 {
        return (mask as i32).to_string();
    }
    names.join(", ")
}

fn format_inherit_flags(ace_flags: u32) -> String {
    let mut names: Vec<&str> = Vec::new();
    if ace_flags & CONTAINER_INHERIT_ACE != 0 {
        names.push("ContainerInherit");
    }
    if ace_flags & OBJECT_INHERIT_ACE != 0 {
        names.push("ObjectInherit");
    }
    if names.is_empty() {
        "None".to_string()
    } else {
        names.join(", ")
    }
}

fn format_propagation(ace_flags: u32) -> String {
    let mut names: Vec<&str> = Vec::new();
    if ace_flags & 0x4 != 0 {
        names.push("NoPropagateInherit");
    }
    if ace_flags & 0x8 != 0 {
        names.push("InheritOnly");
    }
    if names.is_empty() {
        "None".to_string()
    } else {
        names.join(", ")
    }
}

fn win_path(p: &str) -> String {
    let replaced = p.replace('/', "\\");
    let w = to_wide(&replaced);
    unsafe {
        let needed = GetFullPathNameW(w.as_ptr(), 0, std::ptr::null_mut(), std::ptr::null_mut());
        if needed == 0 {
            return replaced;
        }
        let mut buf = vec![0u16; needed as usize + 1];
        let n = GetFullPathNameW(
            w.as_ptr(),
            buf.len() as u32,
            buf.as_mut_ptr(),
            std::ptr::null_mut(),
        );
        if n == 0 {
            return replaced;
        }
        from_wide(&buf[..n as usize])
    }
}

struct FileSd {
    ptr: *mut c_void,
}

impl Drop for FileSd {
    fn drop(&mut self) {
        unsafe {
            if !self.ptr.is_null() {
                LocalFree(self.ptr);
            }
        }
    }
}

fn get_file_sd(full: &str) -> Result<FileSd, String> {
    let w = to_wide(full);
    let mut psd: *mut c_void = std::ptr::null_mut();
    let code = unsafe {
        GetNamedSecurityInfoW(
            w.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut psd,
        )
    };
    if code != 0 {
        return Err(format!("读取 NTFS 权限失败：{}", format_error(code)));
    }
    if psd.is_null() {
        return Err("读取 NTFS 权限失败：安全描述符为空".to_string());
    }
    Ok(FileSd { ptr: psd })
}

#[derive(Clone)]
struct SidKey {
    revision: u8,
    authority: u64,
    sub_count: u8,
    subs: Vec<u32>,
}

fn sid_key_from_ptr(sid: *const c_void) -> SidKey {
    unsafe {
        let len = GetLengthSid(sid as *mut c_void) as usize;
        let bytes = if len == 0 {
            &[][..]
        } else {
            std::slice::from_raw_parts(sid as *const u8, len)
        };
        let revision = if bytes.len() > 0 { bytes[0] } else { 0 };
        let sub_count = if bytes.len() > 1 { bytes[1] } else { 0 };
        let mut authority: u64 = 0;
        if bytes.len() >= 8 {
            for i in 0..6 {
                authority = (authority << 8) | bytes[2 + i] as u64;
            }
        }
        let mut subs = Vec::with_capacity(sub_count as usize);
        for i in 0..sub_count as usize {
            let off = 8 + i * 4;
            if off + 4 <= bytes.len() {
                subs.push(u32::from_le_bytes([
                    bytes[off],
                    bytes[off + 1],
                    bytes[off + 2],
                    bytes[off + 3],
                ]));
            }
        }
        SidKey {
            revision,
            authority,
            sub_count,
            subs,
        }
    }
}

/// SecurityIdentifier.CompareTo 的排序规则
fn cmp_sid(a: &SidKey, b: &SidKey) -> i32 {
    if a.revision != b.revision {
        return if a.revision < b.revision { -1 } else { 1 };
    }
    if a.authority != b.authority {
        return if a.authority < b.authority { -1 } else { 1 };
    }
    if a.sub_count != b.sub_count {
        return if a.sub_count < b.sub_count { -1 } else { 1 };
    }
    for i in 0..a.subs.len().min(b.subs.len()) {
        if a.subs[i] != b.subs[i] {
            return if a.subs[i] < b.subs[i] { -1 } else { 1 };
        }
    }
    0
}

#[derive(Clone)]
struct AclEntry {
    ace_type: u8,
    ace_flags: u8,
    rights: u32,
    account: String,
    sid: Option<SidKey>,
    orig_index: i32,
}

impl AclEntry {
    fn inherited(&self) -> bool {
        (self.ace_flags as u32 & INHERITED_ACE) != 0
    }
    fn deny(&self) -> bool {
        self.ace_type == 1
    }
}

/// CommonAcl.DaclAcePriority
fn ace_priority(e: &AclEntry) -> i32 {
    if e.inherited() {
        return 0x1FFFE + e.orig_index;
    }
    match e.ace_type {
        1 | 10 => 0,
        6 | 12 => 1,
        0 | 9 => 2,
        5 | 11 => 3,
        _ => 0xFFFF + e.orig_index,
    }
}

/// CommonAcl.CompareAces：0=Less, 1=Equal, 2=Greater
fn compare_aces(a: &AclEntry, b: &AclEntry) -> i32 {
    let pa = ace_priority(a);
    let pb = ace_priority(b);
    if pa < pb {
        return 0;
    }
    if pa > pb {
        return 2;
    }
    if let (Some(sa), Some(sb)) = (&a.sid, &b.sid) {
        let c = cmp_sid(sa, sb);
        if c < 0 {
            return 0;
        }
        if c > 0 {
            return 2;
        }
    }
    1
}

/// 与 .NET CommonAcl.QuickSort(Int32, Int32, Boolean) 完全一致的挖坑快排
fn acl_quick_sort(acl: &mut Vec<AclEntry>, lo_in: i32, hi_in: i32) {
    if lo_in >= hi_in {
        return;
    }
    let l1 = lo_in;
    let l2 = hi_in;
    let mut lo = lo_in;
    let mut hi = hi_in;
    let pivot = acl[lo as usize].clone();
    'outer: loop {
        if lo < hi {
            // 右侧扫描：停在不小于 pivot 的相反侧（严格小于）
            loop {
                if compare_aces(&acl[hi as usize], &pivot) != 0 {
                    if lo < hi {
                        hi -= 1;
                        continue;
                    }
                }
                break;
            }
            if lo != hi {
                acl[lo as usize] = acl[hi as usize].clone();
                lo += 1;
            }
            // 左侧扫描：停在严格大于 pivot 的位置
            loop {
                if compare_aces(&acl[lo as usize], &pivot) == 2 {
                    break;
                }
                if lo < hi {
                    lo += 1;
                    continue;
                }
                break;
            }
            if lo != hi {
                acl[hi as usize] = acl[lo as usize].clone();
                hi -= 1;
                continue 'outer;
            }
            continue 'outer;
        }
        break;
    }
    acl[lo as usize] = pivot;
    let p = lo;
    if l1 < p {
        acl_quick_sort(acl, l1, p - 1);
    }
    if l2 > p {
        acl_quick_sort(acl, p + 1, l2);
    }
}

fn read_acl_entries(sd: *mut c_void) -> Result<Vec<AclEntry>, String> {
    unsafe {
        let mut present: i32 = 0;
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut defaulted: i32 = 0;
        if GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted) == 0 {
            return Err(format!(
                "读取安全描述符失败：{}",
                format_error(GetLastError())
            ));
        }
        let mut entries = Vec::new();
        if present == 0 || dacl.is_null() {
            return Ok(entries);
        }
        let (ace_count, _) = acl_stats(dacl)?;
        for i in 0..ace_count {
            let mut pace: *mut c_void = std::ptr::null_mut();
            if GetAce(dacl, i, &mut pace) == 0 || pace.is_null() {
                continue;
            }
            let hdr = &*(pace as *const ACE_HEADER);
            if hdr.AceSize < 8 {
                continue;
            }
            let mask = u32::from_le_bytes([
                *(pace as *const u8).add(4),
                *(pace as *const u8).add(5),
                *(pace as *const u8).add(6),
                *(pace as *const u8).add(7),
            ]);
            let is_common = hdr.AceType == 0 || hdr.AceType == 1;
            let (account, sid) = if is_common {
                let ace_sid = (pace as *mut u8).add(8) as *mut c_void;
                (sid_to_account(ace_sid), Some(sid_key_from_ptr(ace_sid)))
            } else {
                (String::new(), None)
            };
            entries.push(AclEntry {
                ace_type: hdr.AceType,
                ace_flags: hdr.AceFlags,
                rights: mask,
                account,
                sid,
                orig_index: i as i32,
            });
        }
        if entries.len() > 1 {
            let hi = entries.len() as i32 - 1;
            acl_quick_sort(&mut entries, 0, hi);
        }
        // Get-Acl 的 Access 只暴露允许/拒绝 ACE
        entries.retain(|e| e.ace_type == 0 || e.ace_type == 1);
        Ok(entries)
    }
}

fn acl_stats(dacl: *const ACL) -> Result<(u32, u32), String> {
    unsafe {
        let mut si: ACL_SIZE_INFORMATION = std::mem::zeroed();
        if GetAclInformation(
            dacl,
            &mut si as *mut _ as *mut c_void,
            size_of::<ACL_SIZE_INFORMATION>() as u32,
            AclSizeInformation,
        ) == 0
        {
            return Err(format!(
                "读取 ACL 信息失败：{}",
                format_error(GetLastError())
            ));
        }
        Ok((si.AceCount, si.AclBytesInUse))
    }
}

struct AclBuilder {
    buf: Vec<u8>,
    count: u32,
}

impl AclBuilder {
    fn new(capacity: usize) -> Result<Self, String> {
        let cap = capacity.max(size_of::<ACL>()).min(65535);
        let mut buf = vec![0u8; cap];
        let ok = unsafe {
            InitializeAcl(
                buf.as_mut_ptr() as *mut ACL,
                cap as u32,
                ACL_REVISION,
            )
        };
        if ok == 0 {
            return Err(format!("初始化 ACL 失败：{}", format_error(unsafe { GetLastError() })));
        }
        Ok(AclBuilder { buf, count: 0 })
    }

    fn as_acl(&mut self) -> *mut ACL {
        self.buf.as_mut_ptr() as *mut ACL
    }

    fn append_existing(&mut self, ace: *const u8, size: usize) -> Result<(), String> {
        let ok = unsafe {
            AddAce(
                self.as_acl(),
                ACL_REVISION,
                self.count,
                ace as *const c_void,
                size as u32,
            )
        };
        if ok == 0 {
            return Err(format!("写入 ACL 失败：{}", format_error(unsafe { GetLastError() })));
        }
        self.count += 1;
        Ok(())
    }

    fn append_new(
        &mut self,
        is_deny: bool,
        ace_flags: u32,
        mask: u32,
        sid: *mut c_void,
    ) -> Result<(), String> {
        let ok = unsafe {
            if is_deny {
                AddAccessDeniedAceEx(self.as_acl(), ACL_REVISION, ace_flags, mask, sid)
            } else {
                AddAccessAllowedAceEx(self.as_acl(), ACL_REVISION, ace_flags, mask, sid)
            }
        };
        if ok == 0 {
            return Err(format!("写入 ACL 失败：{}", format_error(unsafe { GetLastError() })));
        }
        self.count += 1;
        Ok(())
    }
}

// ---------------------------------------------------------------- 6. NTFS ACL 查询

fn acl_row_json(path: &str, e: &AclEntry) -> Value {
    json!({
        "Path": path,
        "Account": e.account,
        "Rights": format_rights(e.rights),
        "Type": if e.deny() { "Deny" } else { "Allow" },
        "Inherited": e.inherited(),
        "InheritFlags": format_inherit_flags(e.ace_flags as u32),
        "Propagation": format_propagation(e.ace_flags as u32),
    })
}

fn cmd_acl_list(args: &Value) -> Result<Value, String> {
    let path = require_str(args, "Path")?;
    if !Path::new(&path).exists() {
        return Err(format!("路径不存在：{}", path));
    }
    let sd = get_file_sd(&win_path(&path))?;
    let entries = read_acl_entries(sd.ptr)?;
    let rows: Vec<Value> = entries.iter().map(|e| acl_row_json(&path, e)).collect();
    let count = rows.len();
    Ok(ok_env(
        "acl-list",
        json!({ "Count": count, "Path": path }),
        rows,
    ))
}

// ---------------------------------------------------------------- 7. NTFS ACL 设置

fn parse_rights(s: &str) -> Result<u32, String> {
    match s.to_ascii_lowercase().as_str() {
        "fullcontrol" => Ok(0x001F_01FF),
        "modify" => Ok(0x0003_01BF),
        "readandexecute" => Ok(0x0002_00A9),
        "read" => Ok(0x0002_0089),
        "write" => Ok(0x0000_0116),
        _ => Err(format!(
            "无法验证参数“Rights”的参数值。参数值“{}”不属于集合“FullControl,Modify,ReadAndExecute,Read,Write”。请指定属于集合的值，然后重试该命令。",
            s
        )),
    }
}

fn parse_type(s: &str) -> Result<bool, String> {
    match s.to_ascii_lowercase().as_str() {
        "allow" => Ok(false),
        "deny" => Ok(true),
        _ => Err(format!(
            "无法验证参数“Type”的参数值。参数值“{}”不属于集合“Allow,Deny”。请指定属于集合的值，然后重试该命令。",
            s
        )),
    }
}

fn parse_inherit(s: &str) -> Result<u32, String> {
    match s.to_ascii_lowercase().as_str() {
        "none" => Ok(0),
        "containerinherit" => Ok(CONTAINER_INHERIT_ACE),
        "objectinherit" => Ok(OBJECT_INHERIT_ACE),
        "containerinherit,objectinherit" => Ok(CONTAINER_INHERIT_ACE | OBJECT_INHERIT_ACE),
        _ => Err(format!(
            "无法验证参数“Inherit”的参数值。参数值“{}”不属于集合“None,ContainerInherit,ObjectInherit,ContainerInherit,ObjectInherit”。请指定属于集合的值，然后重试该命令。",
            s
        )),
    }
}

fn set_file_acl(
    full: &str,
    sid: &SidBuf,
    is_deny: bool,
    rights_mask: u32,
    inherit_flags: u32,
) -> Result<(), String> {
    let sd = get_file_sd(full)?;
    unsafe {
        let mut present: i32 = 0;
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut defaulted: i32 = 0;
        if GetSecurityDescriptorDacl(sd.ptr, &mut present, &mut dacl, &mut defaulted) == 0 {
            return Err(format!(
                "读取安全描述符失败：{}",
                format_error(GetLastError())
            ));
        }
        let (ace_count, old_bytes) = if present != 0 && !dacl.is_null() {
            acl_stats(dacl)?
        } else {
            (0, size_of::<ACL>() as u32)
        };
        let new_ace_size = (8 + sid.bytes().len()) as u32;
        let cap = old_bytes as usize + new_ace_size as usize + size_of::<ACL>() + 32;
        let mut builder = AclBuilder::new(cap)?;

        let mut merged = false;
        for i in 0..ace_count {
            let mut pace: *mut c_void = std::ptr::null_mut();
            if GetAce(dacl, i, &mut pace) == 0 || pace.is_null() {
                continue;
            }
            let hdr = &*(pace as *const ACE_HEADER);
            let size = hdr.AceSize as usize;
            if size < 8 {
                continue;
            }
            let is_allow_ace = hdr.AceType == 0;
            let is_deny_ace = hdr.AceType == 1;
            let mut same = false;
            if (is_allow_ace || is_deny_ace) && is_deny_ace == is_deny {
                let ace_sid = (pace as *mut u8).add(8) as *mut c_void;
                let flags = hdr.AceFlags as u32;
                let explicit_ = (flags & INHERITED_ACE) == 0;
                same = explicit_
                    && EqualSid(ace_sid, sid.as_psid()) != 0
                    && (flags & !INHERITED_ACE) == inherit_flags;
            }
            if same {
                if merged {
                    continue;
                }
                merged = true;
                let mut copy = std::slice::from_raw_parts(pace as *const u8, size).to_vec();
                let old_mask = u32::from_le_bytes([copy[4], copy[5], copy[6], copy[7]]);
                copy[4..8].copy_from_slice(&(old_mask | rights_mask).to_le_bytes());
                builder.append_existing(copy.as_ptr(), size)?;
            } else {
                builder.append_existing(pace as *const u8, size)?;
            }
        }
        if !merged {
            builder.append_new(is_deny, inherit_flags, rights_mask, sid.as_psid())?;
        }

        let mut control: u16 = 0;
        let mut rev: u32 = 0;
        GetSecurityDescriptorControl(sd.ptr, &mut control, &mut rev);
        let protect = if (control & SE_DACL_PROTECTED) != 0 {
            PROTECTED_DACL_SECURITY_INFORMATION
        } else {
            UNPROTECTED_DACL_SECURITY_INFORMATION
        };
        let mut full_w = to_wide(full);
        let code = SetNamedSecurityInfoW(
            full_w.as_mut_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | protect,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            builder.as_acl() as *const ACL,
            std::ptr::null(),
        );
        if code != 0 {
            return Err(format!("设置 NTFS 权限失败：{}", format_error(code)));
        }
    }
    Ok(())
}

fn cmd_acl_set(args: &Value) -> Result<Value, String> {
    let path = require_str(args, "Path")?;
    let account = require_str(args, "Account")?;
    let rights = arg_str(args, "Rights", "Read");
    let typ = arg_str(args, "Type", "Allow");
    let inherit = arg_str(args, "Inherit", "ContainerInherit,ObjectInherit");
    let dry_run = opt_bool(args, "DryRun", false);

    let rights_mask = parse_rights(&rights)?;
    let is_deny = parse_type(&typ)?;
    let inherit_flags = parse_inherit(&inherit)?;

    if !Path::new(&path).exists() {
        return Err(format!("路径不存在：{}", path));
    }
    if dry_run {
        return Ok(ok_env("acl-set", json!({ "Ok": true }), Vec::new()));
    }
    let sid = account_to_sid(&account)?;
    set_file_acl(&win_path(&path), &sid, is_deny, rights_mask, inherit_flags)?;
    Ok(ok_env("acl-set", json!({ "Ok": true }), Vec::new()))
}

// ---------------------------------------------------------------- 8. 有效权限

fn cmd_effective(args: &Value) -> Result<Value, String> {
    let path = require_str(args, "Path")?;
    let account = require_str(args, "Account")?;
    if !Path::new(&path).exists() {
        return Err(format!("路径不存在：{}", path));
    }
    let sd = get_file_sd(&win_path(&path))?;
    let entries = read_acl_entries(sd.ptr)?;

    let mut names: Vec<String> = vec![account];
    names.extend(current_group_accounts());
    names.push("Everyone".to_string());
    names.push("BUILTIN\\Users".to_string());

    let mut rows = Vec::new();
    for e in &entries {
        let id_lower = e.account.to_lowercase();
        let matched = names.iter().any(|n| {
            let nl = n.to_lowercase();
            id_lower == nl || id_lower.ends_with(&format!("\\{}", nl))
        });
        if !matched {
            continue;
        }
        rows.push(json!({
            "Account": e.account,
            "Rights": format_rights(e.rights),
            "Type": if e.deny() { "Deny" } else { "Allow" },
            "Inherited": e.inherited(),
        }));
    }
    let count = rows.len();
    Ok(ok_env("effective", json!({ "Count": count }), rows))
}

// ---------------------------------------------------------------- 入口

pub fn handle(mode: &str, args: &Value, ctx: &Ctx) -> Option<Value> {
    let result: Result<Value, String> = match mode {
        "list" => Ok(cmd_list()),
        "uninstall" => cmd_uninstall(args),
        "export" => cmd_export(args),
        "share-list" => Ok(cmd_share_list(ctx)),
        "share-grant" => cmd_share_access(mode, args, true),
        "share-revoke" => cmd_share_access(mode, args, false),
        "acl-list" => cmd_acl_list(args),
        "acl-set" => cmd_acl_set(args),
        "effective" => cmd_effective(args),
        other => Err(format!("未知模式：{}", other)),
    };
    Some(match result {
        Ok(v) => v,
        Err(e) => err_env(mode, &e),
    })
}
