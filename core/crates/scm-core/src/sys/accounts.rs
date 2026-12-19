//! Run-GuiReadySys.ps1 子模块：accounts
//!
//! 对应 lib\GuiReady.Accounts.ps1：
//!   account-list / account-groups / account-add / account-update / account-remove / session-list
//!
//! 账户读写统一走 netapi32（2008 R2 起可用），不依赖 LocalAccounts 模块或 wmic。

use std::collections::HashMap;
use std::ffi::c_void;

use regex::Regex;
use serde_json::{json, Value};

use scm_sys::process::run_shell;
use scm_sys::{format_error, to_wide};

use windows_sys::Win32::System::RemoteDesktop::{
    WTSEnumerateSessionsW, WTSFreeMemory, WTSQuerySessionInformationW, WTS_SESSION_INFOW, WTSActive,
    WTSUserName,
};

const MAX_PREFERRED_LENGTH: u32 = 0xFFFF_FFFF;
const ERROR_MORE_DATA: u32 = 234;

const UF_SCRIPT: u32 = 0x0001;
const UF_ACCOUNTDISABLE: u32 = 0x0002;
const UF_LOCKOUT: u32 = 0x0010;
const UF_NORMAL_ACCOUNT: u32 = 0x0200;
const UF_DONT_EXPIRE_PASSWD: u32 = 0x10000;
const USER_PRIV_USER: u32 = 1;

#[repr(C)]
struct USER_INFO_1 {
    usri1_name: *mut u16,
    usri1_password: *mut u16,
    usri1_password_age: u32,
    usri1_priv: u32,
    usri1_home_dir: *mut u16,
    usri1_comment: *mut u16,
    usri1_flags: u32,
    usri1_script_path: *mut u16,
}

#[repr(C)]
struct USER_INFO_3 {
    usri3_name: *mut u16,
    usri3_password: *mut u16,
    usri3_password_age: u32,
    usri3_priv: u32,
    usri3_home_dir: *mut u16,
    usri3_comment: *mut u16,
    usri3_flags: u32,
    usri3_script_path: *mut u16,
    usri3_auth_flags: u32,
    usri3_full_name: *mut u16,
    usri3_usr_comment: *mut u16,
    usri3_parms: *mut u16,
    usri3_workstations: *mut u16,
    usri3_last_logon: u32,
    usri3_last_logoff: u32,
    usri3_acct_expires: u32,
    usri3_max_storage: u32,
    usri3_units_per_week: u32,
    usri3_logon_hours: *mut u8,
    usri3_bad_pw_count: u32,
    usri3_num_logons: u32,
    usri3_logon_server: *mut u16,
    usri3_country_code: u32,
    usri3_code_page: u32,
    usri3_user_id: u32,
    usri3_primary_group_id: u32,
    usri3_profile: *mut u16,
    usri3_home_dir_drive: *mut u16,
    usri3_password_expired: u32,
}

#[repr(C)]
struct USER_INFO_1003 {
    usri1003_password: *mut u16,
}

#[repr(C)]
struct USER_INFO_1007 {
    usri1007_comment: *mut u16,
}

#[repr(C)]
struct USER_INFO_1008 {
    usri1008_flags: u32,
}

#[repr(C)]
struct LOCALGROUP_INFO_1 {
    lgrpi1_name: *mut u16,
    lgrpi1_comment: *mut u16,
}

#[repr(C)]
struct LOCALGROUP_MEMBERS_INFO_3 {
    lgrmi3_domainandname: *mut u16,
}

#[link(name = "netapi32")]
extern "system" {
    fn NetApiBufferFree(buffer: *const c_void) -> u32;
    fn NetUserEnum(
        servername: *const u16,
        level: u32,
        filter: u32,
        bufptr: *mut *mut u8,
        prefmaxlen: u32,
        entriesread: *mut u32,
        totalentries: *mut u32,
        resume_handle: *mut u32,
    ) -> u32;
    fn NetUserGetInfo(
        servername: *const u16,
        username: *const u16,
        level: u32,
        bufptr: *mut *mut u8,
    ) -> u32;
    fn NetUserAdd(
        servername: *const u16,
        level: u32,
        buf: *const u8,
        parm_err: *mut u32,
    ) -> u32;
    fn NetUserSetInfo(
        servername: *const u16,
        username: *const u16,
        level: u32,
        buf: *const u8,
        parm_err: *mut u32,
    ) -> u32;
    fn NetUserDel(servername: *const u16, username: *const u16) -> u32;
    fn NetLocalGroupEnum(
        servername: *const u16,
        level: u32,
        bufptr: *mut *mut u8,
        prefmaxlen: u32,
        entriesread: *mut u32,
        totalentries: *mut u32,
        resumehandle: *mut usize,
    ) -> u32;
    fn NetLocalGroupGetMembers(
        servername: *const u16,
        localgroupname: *const u16,
        level: u32,
        bufptr: *mut *mut u8,
        prefmaxlen: u32,
        entriesread: *mut u32,
        totalentries: *mut u32,
        resumehandle: *mut usize,
    ) -> u32;
    fn NetLocalGroupAddMembers(
        servername: *const u16,
        groupname: *const u16,
        level: u32,
        buf: *const u8,
        totalentries: u32,
    ) -> u32;
    fn NetLocalGroupDelMembers(
        servername: *const u16,
        groupname: *const u16,
        level: u32,
        buf: *const u8,
        totalentries: u32,
    ) -> u32;
}

// ---------------------------------------------------------------- 封套与通用

fn ok_env(mode: &str, data: Value, items: Vec<Value>) -> Value {
    let mut v = crate::ctx::envelope_data(mode, data);
    if let Value::Object(ref mut m) = v {
        m.insert("Items".to_string(), Value::Array(items));
    }
    v
}

fn err_env(mode: &str, msg: &str) -> Value {
    let mut v = crate::ctx::envelope_error(mode, msg);
    if let Value::Object(ref mut m) = v {
        m.insert("Data".to_string(), Value::Null);
        m.insert("Items".to_string(), Value::Array(Vec::new()));
    }
    v
}

unsafe fn pstr(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while *p.add(len) != 0 {
        len += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
}

fn net_err(code: u32) -> String {
    match code {
        5 => format_error(5),
        2224 => "用户已存在".to_string(),
        2221 => "用户不存在".to_string(),
        2220 => "组不存在".to_string(),
        2245 => "密码不满足密码策略的要求".to_string(),
        2246 => "密码太新，无法更改".to_string(),
        _ => {
            let s = format_error(code);
            if !s.is_empty() && !s.starts_with("Win32 error") {
                s
            } else {
                format!("错误码 {}", code)
            }
        }
    }
}

fn split_names(raw: &str) -> Vec<String> {
    raw.split(|c| c == ';' || c == ',')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect()
}

fn valid_username(name: &str) -> bool {
    if name.is_empty() || name.len() > 20 {
        return false;
    }
    name.chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-')
}

fn computer_name() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_default()
}

fn unix_to_local_fmt(secs: i64, fmt: &str) -> String {
    use chrono::{Local, TimeZone};
    Local
        .timestamp_opt(secs, 0)
        .single()
        .map(|d| d.format(fmt).to_string())
        .unwrap_or_default()
}

// ---------------------------------------------------------------- 读取本地账户

struct GroupRow {
    name: String,
    description: String,
    members: Vec<String>,
}

struct UserRow {
    name: String,
    full_name: String,
    description: String,
    enabled: bool,
    last_logon: String,
    locked_out: bool,
    password_set: String,
    groups: Vec<String>,
}

struct Snapshot {
    users: Vec<UserRow>,
    groups: Vec<GroupRow>,
    admins: Vec<String>,
    rdp_users: Vec<String>,
    computer: String,
}

fn group_members(group: &str) -> Vec<String> {
    let mut out = Vec::new();
    unsafe {
        let wg = to_wide(group);
        let mut resume: usize = 0;
        loop {
            let mut buf: *mut u8 = std::ptr::null_mut();
            let mut read: u32 = 0;
            let mut total: u32 = 0;
            let st = NetLocalGroupGetMembers(
                std::ptr::null(),
                wg.as_ptr(),
                3,
                &mut buf,
                MAX_PREFERRED_LENGTH,
                &mut read,
                &mut total,
                &mut resume,
            );
            if st != 0 && st != ERROR_MORE_DATA {
                break;
            }
            if buf.is_null() {
                break;
            }
            let stride = std::mem::size_of::<LOCALGROUP_MEMBERS_INFO_3>();
            for i in 0..read as usize {
                let m = &*(buf.add(i * stride) as *const LOCALGROUP_MEMBERS_INFO_3);
                let name = pstr(m.lgrmi3_domainandname);
                if !name.is_empty() {
                    out.push(name);
                }
            }
            NetApiBufferFree(buf as *const c_void);
            if st != ERROR_MORE_DATA {
                break;
            }
        }
    }
    out
}

fn enumerate_groups() -> Vec<GroupRow> {
    let mut groups = Vec::new();
    unsafe {
        let mut resume: usize = 0;
        loop {
            let mut buf: *mut u8 = std::ptr::null_mut();
            let mut read: u32 = 0;
            let mut total: u32 = 0;
            let st = NetLocalGroupEnum(
                std::ptr::null(),
                1,
                &mut buf,
                MAX_PREFERRED_LENGTH,
                &mut read,
                &mut total,
                &mut resume,
            );
            if st != 0 && st != ERROR_MORE_DATA {
                break;
            }
            if buf.is_null() {
                break;
            }
            let stride = std::mem::size_of::<LOCALGROUP_INFO_1>();
            let mut names: Vec<(String, String)> = Vec::new();
            for i in 0..read as usize {
                let g = &*(buf.add(i * stride) as *const LOCALGROUP_INFO_1);
                names.push((pstr(g.lgrpi1_name), pstr(g.lgrpi1_comment)));
            }
            NetApiBufferFree(buf as *const c_void);
            for (name, description) in names {
                if name.is_empty() {
                    continue;
                }
                let mut members = group_members(&name);
                members.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()));
                groups.push(GroupRow {
                    name,
                    description,
                    members,
                });
            }
            if st != ERROR_MORE_DATA {
                break;
            }
        }
    }
    groups
}

fn enumerate_users() -> Vec<UserRow> {
    let mut users = Vec::new();
    let now = chrono::Local::now().timestamp();
    unsafe {
        let mut resume: u32 = 0;
        loop {
            let mut buf: *mut u8 = std::ptr::null_mut();
            let mut read: u32 = 0;
            let mut total: u32 = 0;
            // FILTER_NORMAL_ACCOUNT = 0x0002，只取本地普通用户账户
            let st = NetUserEnum(
                std::ptr::null(),
                3,
                0x0002,
                &mut buf,
                MAX_PREFERRED_LENGTH,
                &mut read,
                &mut total,
                &mut resume,
            );
            if st != 0 && st != ERROR_MORE_DATA {
                break;
            }
            if buf.is_null() {
                break;
            }
            let stride = std::mem::size_of::<USER_INFO_3>();
            for i in 0..read as usize {
                let u = &*(buf.add(i * stride) as *const USER_INFO_3);
                let name = pstr(u.usri3_name);
                if name.is_empty() {
                    continue;
                }
                let last_logon = if u.usri3_last_logon == 0 {
                    "从未登录".to_string()
                } else {
                    unix_to_local_fmt(u.usri3_last_logon as i64, "%Y-%m-%d %H:%M")
                };
                let password_set = if u.usri3_password_age == 0 {
                    String::new()
                } else {
                    unix_to_local_fmt(now - u.usri3_password_age as i64, "%Y-%m-%d")
                };
                users.push(UserRow {
                    name,
                    full_name: pstr(u.usri3_full_name),
                    description: pstr(u.usri3_comment),
                    enabled: (u.usri3_flags & UF_ACCOUNTDISABLE) == 0,
                    last_logon,
                    locked_out: (u.usri3_flags & UF_LOCKOUT) != 0,
                    password_set,
                    groups: Vec::new(),
                });
            }
            NetApiBufferFree(buf as *const c_void);
            if st != ERROR_MORE_DATA {
                break;
            }
        }
    }
    users
}

fn take_snapshot() -> Snapshot {
    let mut groups = enumerate_groups();
    groups.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));

    let mut member_map: HashMap<String, Vec<String>> = HashMap::new();
    for g in &groups {
        for m in &g.members {
            let short = m.rsplit('\\').next().unwrap_or(m).to_lowercase();
            member_map
                .entry(short)
                .or_insert_with(Vec::new)
                .push(g.name.clone());
        }
    }

    let mut users = enumerate_users();
    for u in &mut users {
        if let Some(gs) = member_map.get(&u.name.to_lowercase()) {
            u.groups = gs.clone();
        }
    }
    users.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));

    let admins = groups
        .iter()
        .find(|g| g.name.eq_ignore_ascii_case("Administrators"))
        .map(|g| g.members.clone())
        .unwrap_or_default();
    let rdp_users = groups
        .iter()
        .find(|g| g.name.eq_ignore_ascii_case("Remote Desktop Users"))
        .map(|g| g.members.clone())
        .unwrap_or_default();

    Snapshot {
        users,
        groups,
        admins,
        rdp_users,
        computer: computer_name(),
    }
}

fn groups_json(snap: &Snapshot) -> Vec<Value> {
    snap.groups
        .iter()
        .map(|g| {
            json!({
                "Name": g.name,
                "Description": g.description,
                "Count": g.members.len(),
                "Members": g.members.join(","),
            })
        })
        .collect()
}

fn users_json(snap: &Snapshot) -> Vec<Value> {
    snap.users
        .iter()
        .map(|u| {
            json!({
                "Name": u.name,
                "FullName": u.full_name,
                "Description": u.description,
                "Enabled": u.enabled,
                "LastLogon": u.last_logon,
                "LockedOut": u.locked_out,
                "PasswordSet": u.password_set,
                "Groups": u.groups.join(","),
            })
        })
        .collect()
}

// ---------------------------------------------------------------- 读取 / 写入单个用户

fn user_flags(name: &str) -> Option<u32> {
    unsafe {
        let w = to_wide(name);
        let mut buf: *mut u8 = std::ptr::null_mut();
        let st = NetUserGetInfo(std::ptr::null(), w.as_ptr(), 1, &mut buf);
        if st != 0 || buf.is_null() {
            return None;
        }
        let info = &*(buf as *const USER_INFO_1);
        let flags = info.usri1_flags;
        NetApiBufferFree(buf as *const c_void);
        Some(flags)
    }
}

fn set_user_flags(name: &str, flags: u32) -> Result<(), u32> {
    unsafe {
        let w = to_wide(name);
        let info = USER_INFO_1008 {
            usri1008_flags: flags,
        };
        let st = NetUserSetInfo(
            std::ptr::null(),
            w.as_ptr(),
            1008,
            &info as *const _ as *const u8,
            std::ptr::null_mut(),
        );
        if st == 0 {
            Ok(())
        } else {
            Err(st)
        }
    }
}

fn set_user_password(name: &str, password: &str) -> Result<(), u32> {
    unsafe {
        let w = to_wide(name);
        let wp = to_wide(password);
        let info = USER_INFO_1003 {
            usri1003_password: wp.as_ptr() as *mut u16,
        };
        let st = NetUserSetInfo(
            std::ptr::null(),
            w.as_ptr(),
            1003,
            &info as *const _ as *const u8,
            std::ptr::null_mut(),
        );
        if st == 0 {
            Ok(())
        } else {
            Err(st)
        }
    }
}

fn set_user_description(name: &str, description: &str) -> Result<(), u32> {
    unsafe {
        let w = to_wide(name);
        let wd = to_wide(description);
        let info = USER_INFO_1007 {
            usri1007_comment: wd.as_ptr() as *mut u16,
        };
        let st = NetUserSetInfo(
            std::ptr::null(),
            w.as_ptr(),
            1007,
            &info as *const _ as *const u8,
            std::ptr::null_mut(),
        );
        if st == 0 {
            Ok(())
        } else {
            Err(st)
        }
    }
}

fn group_add_member(group: &str, user: &str) -> Result<(), u32> {
    unsafe {
        let wg = to_wide(group);
        let wu = to_wide(user);
        let info = LOCALGROUP_MEMBERS_INFO_3 {
            lgrmi3_domainandname: wu.as_ptr() as *mut u16,
        };
        let st = NetLocalGroupAddMembers(
            std::ptr::null(),
            wg.as_ptr(),
            3,
            &info as *const _ as *const u8,
            1,
        );
        if st == 0 {
            Ok(())
        } else {
            Err(st)
        }
    }
}

fn group_del_member(group: &str, user: &str) -> Result<(), u32> {
    unsafe {
        let wg = to_wide(group);
        let wu = to_wide(user);
        let info = LOCALGROUP_MEMBERS_INFO_3 {
            lgrmi3_domainandname: wu.as_ptr() as *mut u16,
        };
        let st = NetLocalGroupDelMembers(
            std::ptr::null(),
            wg.as_ptr(),
            3,
            &info as *const _ as *const u8,
            1,
        );
        if st == 0 {
            Ok(())
        } else {
            Err(st)
        }
    }
}

// ---------------------------------------------------------------- 各模式

fn handle_account_list(_mode: &str) -> Value {
    let snap = take_snapshot();
    let data = json!({
        "Computer": snap.computer,
        "Admins": snap.admins,
        "RdpUsers": snap.rdp_users,
        "Groups": groups_json(&snap),
    });
    ok_env("account-list", data, users_json(&snap))
}

fn handle_account_groups(_mode: &str) -> Value {
    let snap = take_snapshot();
    let data = json!({
        "Admins": snap.admins,
        "RdpUsers": snap.rdp_users,
    });
    ok_env("account-groups", data, groups_json(&snap))
}

fn handle_account_add(_mode: &str, args: &Value) -> Value {
    let name = crate::ctx::arg_str(args, "Name", "");
    let password = crate::ctx::arg_str(args, "Password", "");
    let description = crate::ctx::arg_str(args, "Description", "");
    let groups = crate::ctx::arg_str(args, "Groups", "");
    let dry_run = crate::ctx::arg_bool(args, "DryRun", false);

    if name.is_empty() {
        return err_env(
            "account-add",
            "Cannot bind argument to parameter 'Name' because it is an empty string.",
        );
    }
    if password.is_empty() {
        return err_env(
            "account-add",
            "Cannot bind argument to parameter 'Password' because it is an empty string.",
        );
    }
    if !valid_username(&name) {
        return err_env(
            "account-add",
            "用户名只允许字母 / 数字 / . _ -，且不超过 20 个字符",
        );
    }
    if password.chars().count() < 6 {
        return err_env("account-add", "密码至少 6 位");
    }
    if !dry_run && user_flags(&name).is_some() {
        return err_env("account-add", &format!("用户已存在：{}", name));
    }
    let group_list = split_names(&groups);

    if dry_run {
        return ok_env("account-add", json!({ "Ok": true }), Vec::new());
    }

    unsafe {
        let wname = to_wide(&name);
        let wpass = to_wide(&password);
        let wcomment = if description.is_empty() {
            None
        } else {
            Some(to_wide(&description))
        };
        let info = USER_INFO_1 {
            usri1_name: wname.as_ptr() as *mut u16,
            usri1_password: wpass.as_ptr() as *mut u16,
            usri1_password_age: 0,
            usri1_priv: USER_PRIV_USER,
            usri1_home_dir: std::ptr::null_mut(),
            usri1_comment: wcomment
                .as_ref()
                .map(|w| w.as_ptr() as *mut u16)
                .unwrap_or(std::ptr::null_mut()),
            usri1_flags: UF_SCRIPT | UF_NORMAL_ACCOUNT | UF_DONT_EXPIRE_PASSWD,
            usri1_script_path: std::ptr::null_mut(),
        };
        let st = NetUserAdd(
            std::ptr::null(),
            1,
            &info as *const _ as *const u8,
            std::ptr::null_mut(),
        );
        if st != 0 {
            return err_env("account-add", &format!("创建用户失败：{}", net_err(st)));
        }
    }
    for g in group_list {
        let _ = group_add_member(&g, &name);
    }
    ok_env("account-add", json!({ "Ok": true }), Vec::new())
}

fn handle_account_update(_mode: &str, args: &Value) -> Value {
    let name = crate::ctx::arg_str(args, "Name", "");
    let enabled = crate::ctx::arg_str(args, "Enabled", "");
    let password = crate::ctx::arg_str(args, "Password", "");
    let description = crate::ctx::arg_str(args, "Description", "");
    let groups = crate::ctx::arg_str(args, "Groups", "");
    let dry_run = crate::ctx::arg_bool(args, "DryRun", false);

    if name.is_empty() {
        return err_env(
            "account-update",
            "Cannot bind argument to parameter 'Name' because it is an empty string.",
        );
    }
    let flags = match user_flags(&name) {
        Some(f) => f,
        None => return err_env("account-update", &format!("用户不存在：{}", name)),
    };
    if !password.is_empty() && password.chars().count() < 6 {
        return err_env("account-update", "密码至少 6 位");
    }
    if dry_run {
        return ok_env("account-update", json!({ "Ok": true }), Vec::new());
    }

    if !enabled.is_empty() {
        let enable = enabled.eq_ignore_ascii_case("true");
        let new_flags = if enable {
            flags & !UF_ACCOUNTDISABLE
        } else {
            flags | UF_ACCOUNTDISABLE
        };
        if let Err(c) = set_user_flags(&name, new_flags) {
            return err_env(
                "account-update",
                &format!("修改启用状态失败：{}", net_err(c)),
            );
        }
    }
    if !password.is_empty() {
        if let Err(c) = set_user_password(&name, &password) {
            return err_env("account-update", &format!("重设密码失败：{}", net_err(c)));
        }
    }
    if !description.is_empty() {
        if let Err(c) = set_user_description(&name, &description) {
            return err_env("account-update", &format!("更新描述失败：{}", net_err(c)));
        }
    }
    if !groups.is_empty() {
        let want = split_names(&groups);
        let snap = take_snapshot();
        let current: Vec<String> = snap
            .users
            .iter()
            .find(|u| u.name.eq_ignore_ascii_case(&name))
            .map(|u| u.groups.clone())
            .unwrap_or_default();
        for g in &current {
            if !want.iter().any(|w| w.eq_ignore_ascii_case(g)) {
                let _ = group_del_member(g, &name);
            }
        }
        for g in &want {
            if !current.iter().any(|c| c.eq_ignore_ascii_case(g)) {
                let _ = group_add_member(g, &name);
            }
        }
    }
    ok_env("account-update", json!({ "Ok": true }), Vec::new())
}

fn handle_account_remove(_mode: &str, args: &Value) -> Value {
    let name = crate::ctx::arg_str(args, "Name", "");
    let dry_run = crate::ctx::arg_bool(args, "DryRun", false);

    if name.is_empty() {
        return err_env(
            "account-remove",
            "Cannot bind argument to parameter 'Name' because it is an empty string.",
        );
    }
    if user_flags(&name).is_none() {
        return err_env("account-remove", &format!("用户不存在：{}", name));
    }
    let current_user = std::env::var("USERNAME").unwrap_or_default();
    if current_user.eq_ignore_ascii_case(&name) {
        return err_env("account-remove", "不能删除当前正在使用的账户");
    }
    let snap = take_snapshot();
    let is_admin = snap
        .admins
        .iter()
        .any(|a| a.rsplit('\\').next().unwrap_or(a).eq_ignore_ascii_case(&name));
    if is_admin {
        let mut enabled_admins = 0;
        for a in &snap.admins {
            let short = a.rsplit('\\').next().unwrap_or(a);
            if let Some(flags) = user_flags(short) {
                if (flags & UF_ACCOUNTDISABLE) == 0 {
                    enabled_admins += 1;
                }
            }
        }
        if enabled_admins <= 1 {
            return err_env(
                "account-remove",
                "这是他唯一的可用管理员账户，删除后就再也登不进来",
            );
        }
    }
    if dry_run {
        return ok_env("account-remove", json!({ "Ok": true }), Vec::new());
    }
    unsafe {
        let w = to_wide(&name);
        let st = NetUserDel(std::ptr::null(), w.as_ptr());
        if st != 0 {
            return err_env("account-remove", &format!("删除失败：{}", net_err(st)));
        }
    }
    ok_env("account-remove", json!({ "Ok": true }), Vec::new())
}

// ---------------------------------------------------------------- 登录会话

fn parse_quser(text: &str) -> Vec<Value> {
    let re = Regex::new(r"^\s*>?\s*(\S+)\s+(\S*)\s+(\d+)\s+(\S+)\s+(.*)$").unwrap();
    let sep = Regex::new(r"\s{2,}").unwrap();
    let mut rows = Vec::new();
    let mut started = false;
    for raw in text.lines() {
        let s = raw.strip_suffix('\r').unwrap_or(raw);
        if !started {
            if s.contains("用户名") || s.to_uppercase().contains("USERNAME") {
                started = true;
            }
            continue;
        }
        if s.trim().is_empty() {
            continue;
        }
        let c = match re.captures(s) {
            Some(c) => c,
            None => continue,
        };
        let user = c.get(1).map(|m| m.as_str()).unwrap_or("");
        let session = c.get(2).map(|m| m.as_str()).unwrap_or("");
        let id: i64 = c
            .get(3)
            .and_then(|m| m.as_str().parse::<i64>().ok())
            .unwrap_or(0);
        let state = c.get(4).map(|m| m.as_str()).unwrap_or("");
        let rest = c.get(5).map(|m| m.as_str()).unwrap_or("");
        let idle = sep.split(rest).next().unwrap_or("").trim();
        let current = s.trim_start().starts_with('>');
        rows.push(json!({
            "User": user,
            "Session": session,
            "Id": id,
            "State": state,
            "Idle": idle,
            "Current": current,
        }));
    }
    rows
}

fn wts_session_user(session_id: u32) -> String {
    unsafe {
        let mut buf: *mut u16 = std::ptr::null_mut();
        let mut bytes: u32 = 0;
        if WTSQuerySessionInformationW(
            0,
            session_id,
            WTSUserName,
            &mut buf,
            &mut bytes,
        ) == 0
            || buf.is_null()
        {
            return String::new();
        }
        let name = pstr(buf);
        WTSFreeMemory(buf as *mut c_void);
        name
    }
}

fn console_session_user() -> Option<String> {
    unsafe {
        let mut info: *mut WTS_SESSION_INFOW = std::ptr::null_mut();
        let mut count: u32 = 0;
        if WTSEnumerateSessionsW(0, 0, 1, &mut info, &mut count) == 0 || info.is_null() {
            return None;
        }
        let sessions = std::slice::from_raw_parts(info, count as usize);
        let mut console: Option<String> = None;
        let mut active: Option<String> = None;
        let mut any: Option<String> = None;
        for s in sessions {
            let user = wts_session_user(s.SessionId);
            if user.is_empty() {
                continue;
            }
            let station = pstr(s.pWinStationName);
            if station.eq_ignore_ascii_case("console") {
                console = Some(user);
                break;
            }
            if s.State == WTSActive && active.is_none() {
                active = Some(user.clone());
            }
            if any.is_none() {
                any = Some(user);
            }
        }
        WTSFreeMemory(info as *mut c_void);
        console.or(active).or(any)
    }
}

fn handle_session_list(_mode: &str) -> Value {
    // 与 PowerShell runner（[Console]::OutputEncoding = UTF8）保持一致：让 quser 输出英文列
    let out = run_shell("chcp 65001 >nul & quser.exe", None, 15000);
    let mut combined = String::new();
    combined.push_str(&out.stdout);
    if !combined.is_empty() && !combined.ends_with('\n') {
        combined.push('\n');
    }
    combined.push_str(&out.stderr);
    let mut rows = parse_quser(&combined);
    if rows.is_empty() {
        if let Some(user) = console_session_user() {
            rows.push(json!({
                "User": user,
                "Session": "console",
                "Id": 0,
                "State": "Active",
                "Idle": "",
                "Current": true,
            }));
        }
    }
    let count = rows.len();
    ok_env("session-list", json!({ "Count": count }), rows)
}

// ---------------------------------------------------------------- 对外入口

pub fn handle(mode: &str, args: &Value, _ctx: &crate::ctx::Ctx) -> Option<Value> {
    match mode {
        "account-list" => Some(handle_account_list(mode)),
        "account-groups" => Some(handle_account_groups(mode)),
        "account-add" => Some(handle_account_add(mode, args)),
        "account-update" => Some(handle_account_update(mode, args)),
        "account-remove" => Some(handle_account_remove(mode, args)),
        "session-list" => Some(handle_session_list(mode)),
        _ => None,
    }
}
