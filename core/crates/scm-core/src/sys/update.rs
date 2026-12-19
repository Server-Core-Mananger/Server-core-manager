//! Run-GuiReadySys.ps1 子模块：update
//!
//! 对应 lib\GuiReady.Update.ps1 的：
//!   update-list / update-install / update-history / update-auto
//!
//! Windows Update 走系统自带 WUA COM（wuapi.dll，Windows 自带，不依赖第三方模块）；
//! 已安装补丁历史走 wmic qfe（与 Get-HotFix 同源，Win32_QuickFixEngineering）；
//! 自动更新策略读写注册表。不启动 PowerShell。

use std::ffi::c_void;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::ctx::{arg_bool, arg_i64, arg_str, now_roundtrip};
use crate::util::approx1;
use scm_sys::process::run;
use scm_sys::to_wide;
use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ};
use winreg::RegKey;
use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::{SysAllocStringLen, SysFreeString, SysStringLen};
use windows_sys::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
};
use windows_sys::Win32::System::Services::{
    CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatusEx, SC_MANAGER_CONNECT,
    SC_STATUS_PROCESS_INFO, SERVICE_QUERY_STATUS, SERVICE_STATUS_PROCESS,
};

const POLICY_AU: &str = "SOFTWARE\\Policies\\Microsoft\\Windows\\WindowsUpdate\\AU";
const WU_AUTO: &str = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\WindowsUpdate\\Auto Update";
const WU_DETECT: &str =
    "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\WindowsUpdate\\Auto Update\\Results\\Detect";
const POLICY_AU_PS: &str = "HKLM:\\SOFTWARE\\Policies\\Microsoft\\Windows\\WindowsUpdate\\AU";

const CLSID_UPDATE_SESSION: GUID =
    GUID::from_u128(0x4cb43d7f7eee4906869860da1c38f2fe);
const CLSID_UPDATE_COLLECTION: GUID =
    GUID::from_u128(0x1363946300db4646803d528026140d88);
const IID_UPDATE_SESSION: GUID = GUID::from_u128(0x816858a4260d4260933a2585f1abc76b);
const IID_UPDATE_COLLECTION: GUID = GUID::from_u128(0x07f7438c77094ca5b51891279288134e);
const IID_UPDATE2: GUID = GUID::from_u128(0x144fe9b0d23d4a8b8634fb4457533b7a);

fn result(mode: &str, data: Value, items: Vec<Value>, err: &str) -> Value {
    json!({
        "Mode": mode,
        "Stamp": now_roundtrip(),
        "Error": err,
        "Data": data,
        "Items": items,
    })
}

fn fail(mode: &str, msg: &str) -> Value {
    result(mode, Value::Null, Vec::new(), msg)
}

pub fn handle(mode: &str, args: &Value, _ctx: &crate::ctx::Ctx) -> Option<Value> {
    let r: Result<(Value, Vec<Value>), String> = match mode {
        "update-list" => cmd_update_list(),
        "update-install" => cmd_update_install(args),
        "update-history" => cmd_update_history(args),
        "update-auto" => cmd_update_auto(args),
        _ => {
            if mode.starts_with("update-") {
                return Some(fail(mode, &format!("unknown mode: {}", mode)));
            }
            return None;
        }
    };
    Some(match r {
        Ok((data, items)) => result(mode, data, items, ""),
        Err(e) => fail(mode, &e),
    })
}

// ---------------------------------------------------------------- COM 基础

struct ComPtr(*mut c_void);

impl ComPtr {
    fn as_ptr(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for ComPtr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let f: unsafe extern "system" fn(*mut c_void) -> u32 = vcall(self.0, 2);
                f(self.0);
            }
        }
    }
}

struct ComInit {
    uninit: bool,
}

impl ComInit {
    fn new() -> Self {
        // COINIT_APARTMENTTHREADED = 2
        let hr = unsafe { CoInitializeEx(std::ptr::null(), 2) };
        ComInit { uninit: hr >= 0 }
    }
}

impl Drop for ComInit {
    fn drop(&mut self) {
        if self.uninit {
            unsafe { CoUninitialize() };
        }
    }
}

unsafe fn vcall<F: Copy>(this: *mut c_void, slot: usize) -> F {
    let vtbl = *(this as *const *const usize);
    let f = *vtbl.add(slot);
    std::mem::transmute_copy::<usize, F>(&f)
}

fn hr_err(hr: i32) -> String {
    format!("Exception from HRESULT: 0x{:08X}", hr as u32)
}

unsafe fn create_instance(clsid: &GUID, iid: &GUID) -> Result<ComPtr, i32> {
    let mut p: *mut c_void = std::ptr::null_mut();
    let hr = CoCreateInstance(
        clsid,
        std::ptr::null_mut(),
        CLSCTX_INPROC_SERVER,
        iid,
        &mut p,
    );
    if hr < 0 || p.is_null() {
        Err(hr)
    } else {
        Ok(ComPtr(p))
    }
}

unsafe fn query_interface(this: *mut c_void, iid: &GUID) -> Result<ComPtr, i32> {
    let f: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32 =
        vcall(this, 0);
    let mut out: *mut c_void = std::ptr::null_mut();
    let hr = f(this, iid, &mut out);
    if hr < 0 || out.is_null() {
        Err(hr)
    } else {
        Ok(ComPtr(out))
    }
}

struct Bstr(*const u16);

impl Bstr {
    fn new(s: &str) -> Self {
        let w: Vec<u16> = s.encode_utf16().collect();
        let p = unsafe {
            SysAllocStringLen(
                if w.is_empty() {
                    std::ptr::null()
                } else {
                    w.as_ptr()
                },
                w.len() as u32,
            )
        };
        Bstr(p)
    }
    fn as_ptr(&self) -> *const u16 {
        self.0
    }
}

impl Drop for Bstr {
    fn drop(&mut self) {
        unsafe { SysFreeString(self.0) };
    }
}

unsafe fn take_bstr(b: *const u16) -> String {
    if b.is_null() {
        return String::new();
    }
    let len = SysStringLen(b) as usize;
    let s = String::from_utf16_lossy(std::slice::from_raw_parts(b, len));
    SysFreeString(b);
    s
}

unsafe fn get_bstr_prop(this: *mut c_void, slot: usize) -> Result<String, i32> {
    let f: unsafe extern "system" fn(*mut c_void, *mut *const u16) -> i32 = vcall(this, slot);
    let mut b: *const u16 = std::ptr::null();
    let hr = f(this, &mut b);
    if hr < 0 {
        if !b.is_null() {
            SysFreeString(b);
        }
        return Err(hr);
    }
    Ok(take_bstr(b))
}

unsafe fn get_bstr_item(this: *mut c_void, slot: usize, idx: i32) -> Result<String, i32> {
    let f: unsafe extern "system" fn(*mut c_void, i32, *mut *const u16) -> i32 = vcall(this, slot);
    let mut b: *const u16 = std::ptr::null();
    let hr = f(this, idx, &mut b);
    if hr < 0 {
        if !b.is_null() {
            SysFreeString(b);
        }
        return Err(hr);
    }
    Ok(take_bstr(b))
}

unsafe fn get_i32_prop(this: *mut c_void, slot: usize) -> Result<i32, i32> {
    let f: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32 = vcall(this, slot);
    let mut v: i32 = 0;
    let hr = f(this, &mut v);
    if hr < 0 {
        Err(hr)
    } else {
        Ok(v)
    }
}

unsafe fn get_bool_prop(this: *mut c_void, slot: usize) -> Result<bool, i32> {
    let f: unsafe extern "system" fn(*mut c_void, *mut i16) -> i32 = vcall(this, slot);
    let mut v: i16 = 0;
    let hr = f(this, &mut v);
    if hr < 0 {
        Err(hr)
    } else {
        Ok(v != 0)
    }
}

#[repr(C)]
struct Decimal {
    w_reserved: u16,
    scale: u8,
    sign: u8,
    hi32: u32,
    lo64: u64,
}

fn decimal_to_f64(d: &Decimal) -> f64 {
    let v = (d.hi32 as f64) * 4294967296.0 * 4294967296.0 + (d.lo64 as f64);
    let scaled = v / 10f64.powi(d.scale as i32);
    if d.sign != 0 {
        -scaled
    } else {
        scaled
    }
}

unsafe fn get_decimal_prop(this: *mut c_void, slot: usize) -> Result<Decimal, i32> {
    let f: unsafe extern "system" fn(*mut c_void, *mut Decimal) -> i32 = vcall(this, slot);
    let mut d = Decimal {
        w_reserved: 0,
        scale: 0,
        sign: 0,
        hi32: 0,
        lo64: 0,
    };
    let hr = f(this, &mut d);
    if hr < 0 {
        Err(hr)
    } else {
        Ok(d)
    }
}

unsafe fn call_out_ptr(this: *mut c_void, slot: usize) -> Result<ComPtr, i32> {
    let f: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 = vcall(this, slot);
    let mut out: *mut c_void = std::ptr::null_mut();
    let hr = f(this, &mut out);
    if hr < 0 || out.is_null() {
        Err(hr)
    } else {
        Ok(ComPtr(out))
    }
}

unsafe fn call_out_idx(this: *mut c_void, slot: usize, idx: i32) -> Result<ComPtr, i32> {
    let f: unsafe extern "system" fn(*mut c_void, i32, *mut *mut c_void) -> i32 =
        vcall(this, slot);
    let mut out: *mut c_void = std::ptr::null_mut();
    let hr = f(this, idx, &mut out);
    if hr < 0 || out.is_null() {
        Err(hr)
    } else {
        Ok(ComPtr(out))
    }
}

unsafe fn call_with_bstr_out(
    this: *mut c_void,
    slot: usize,
    arg: *const u16,
) -> Result<ComPtr, i32> {
    let f: unsafe extern "system" fn(*mut c_void, *const u16, *mut *mut c_void) -> i32 =
        vcall(this, slot);
    let mut out: *mut c_void = std::ptr::null_mut();
    let hr = f(this, arg, &mut out);
    if hr < 0 || out.is_null() {
        Err(hr)
    } else {
        Ok(ComPtr(out))
    }
}

unsafe fn put_interface(this: *mut c_void, slot: usize, val: *mut c_void) -> Result<(), i32> {
    let f: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32 = vcall(this, slot);
    let hr = f(this, val);
    if hr < 0 {
        Err(hr)
    } else {
        Ok(())
    }
}

unsafe fn collection_add(coll: *mut c_void, item: *mut c_void) -> Result<(), i32> {
    let f: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut i32) -> i32 =
        vcall(coll, 12);
    let mut idx: i32 = 0;
    let hr = f(coll, item, &mut idx);
    if hr < 0 {
        Err(hr)
    } else {
        Ok(())
    }
}

unsafe fn accept_eula(u: *mut c_void) {
    let f: unsafe extern "system" fn(*mut c_void) -> i32 = vcall(u, 47);
    let _ = f(u);
}

// ---------------------------------------------------------------- 更新列表

struct UpdateInfo {
    index: i32,
    title: String,
    kb: String,
    size_mb: f64,
    downloaded: bool,
    reboot: bool,
    severity: String,
    categories: String,
}

impl UpdateInfo {
    fn to_json(&self) -> Value {
        json!({
            "Index": self.index,
            "Title": self.title,
            "Kb": self.kb,
            "SizeMB": approx1(self.size_mb),
            "Downloaded": self.downloaded,
            "Reboot": self.reboot,
            "Severity": self.severity,
            "Categories": self.categories,
        })
    }
}

unsafe fn read_update(u: *mut c_void, index: i32) -> UpdateInfo {
    let title = get_bstr_prop(u, 7).unwrap_or_default();

    let mut kbs: Vec<String> = Vec::new();
    if let Ok(coll) = call_out_ptr(u, 46) {
        if let Ok(count) = get_i32_prop(coll.as_ptr(), 10) {
            for j in 0..count.max(0) {
                if let Ok(k) = get_bstr_item(coll.as_ptr(), 7, j) {
                    kbs.push(format!("KB{}", k));
                }
            }
        }
    }

    let mut cats: Vec<String> = Vec::new();
    if let Ok(coll) = call_out_ptr(u, 11) {
        if let Ok(count) = get_i32_prop(coll.as_ptr(), 9) {
            for j in 0..count.max(0) {
                if let Ok(cat) = call_out_idx(coll.as_ptr(), 7, j) {
                    if let Ok(name) = get_bstr_prop(cat.as_ptr(), 7) {
                        if !name.is_empty() {
                            cats.push(name);
                        }
                    }
                }
            }
        }
    }

    let severity = get_bstr_prop(u, 34).unwrap_or_default();
    let size_bytes = get_decimal_prop(u, 31)
        .map(|d| decimal_to_f64(&d))
        .unwrap_or(0.0);
    let size_mb = crate::util::round1(size_bytes / 1024.0 / 1024.0);
    let downloaded = get_bool_prop(u, 23).unwrap_or(false);
    let reboot = match query_interface(u, &IID_UPDATE2) {
        Ok(u2) => get_bool_prop(u2.as_ptr(), 52).unwrap_or(false),
        Err(_) => false,
    };

    UpdateInfo {
        index,
        title,
        kb: kbs.join(","),
        size_mb,
        downloaded,
        reboot,
        severity,
        categories: cats.join(","),
    }
}

fn search_pending_updates() -> Result<Vec<UpdateInfo>, String> {
    let _com = ComInit::new();
    let session = unsafe { create_instance(&CLSID_UPDATE_SESSION, &IID_UPDATE_SESSION) }
        .map_err(hr_err)?;
    let searcher = unsafe { call_out_ptr(session.as_ptr(), 12) }.map_err(hr_err)?;
    let criteria = Bstr::new("IsInstalled=0 and IsHidden=0");
    let result = unsafe { call_with_bstr_out(searcher.as_ptr(), 19, criteria.as_ptr()) }
        .map_err(hr_err)?;
    drop(criteria);
    let updates = unsafe { call_out_ptr(result.as_ptr(), 9) }.map_err(hr_err)?;
    let count = unsafe { get_i32_prop(updates.as_ptr(), 10) }.map_err(hr_err)?;

    let mut list = Vec::new();
    for i in 0..count.max(0) {
        let u = unsafe { call_out_idx(updates.as_ptr(), 7, i) }.map_err(hr_err)?;
        let info = unsafe { read_update(u.as_ptr(), i) };
        list.push(info);
    }
    Ok(list)
}

fn pending_updates(timeout_min: i64) -> (Vec<UpdateInfo>, String) {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let r = search_pending_updates();
        let _ = tx.send(r);
    });
    let tmin = if timeout_min <= 0 { 8 } else { timeout_min };
    match rx.recv_timeout(Duration::from_secs(tmin as u64 * 60)) {
        Ok(Ok(list)) => (list, String::new()),
        Ok(Err(e)) => (Vec::new(), format!("检查更新失败：{}", e)),
        Err(mpsc::RecvTimeoutError::Timeout) => (
            Vec::new(),
            format!("检查更新超时（超过 {} 分钟），已停止本次查询", tmin),
        ),
        Err(mpsc::RecvTimeoutError::Disconnected) => (
            Vec::new(),
            "检查更新失败：后台查询异常退出".to_string(),
        ),
    }
}

// ---------------------------------------------------------------- 自动更新状态

fn reg_dword(path: &str, name: &str) -> i64 {
    let hk = RegKey::predef(HKEY_LOCAL_MACHINE);
    match hk.open_subkey_with_flags(path, KEY_READ) {
        Ok(k) => match k.get_value::<u32, _>(name) {
            Ok(v) => v as i64,
            Err(_) => match k.get_value::<String, _>(name) {
                Ok(s) => s.trim().parse::<i64>().unwrap_or(0),
                Err(_) => 0,
            },
        },
        Err(_) => 0,
    }
}

fn service_status(name: &str) -> String {
    unsafe {
        let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
        if scm == 0 {
            return String::new();
        }
        let svc = OpenServiceW(scm, to_wide(name).as_ptr(), SERVICE_QUERY_STATUS);
        if svc == 0 {
            CloseServiceHandle(scm);
            return String::new();
        }
        let mut st: SERVICE_STATUS_PROCESS = std::mem::zeroed();
        let mut needed: u32 = 0;
        let ok = QueryServiceStatusEx(
            svc,
            SC_STATUS_PROCESS_INFO,
            &mut st as *mut _ as *mut u8,
            std::mem::size_of::<SERVICE_STATUS_PROCESS>() as u32,
            &mut needed,
        ) != 0;
        CloseServiceHandle(svc);
        CloseServiceHandle(scm);
        if !ok {
            return String::new();
        }
        match st.dwCurrentState {
            1 => "Stopped",
            2 => "StartPending",
            3 => "StopPending",
            4 => "Running",
            5 => "ContinuePending",
            6 => "PausePending",
            7 => "Paused",
            _ => "Unknown",
        }
        .to_string()
    }
}

fn auto_state_json() -> Value {
    let no_auto = reg_dword(POLICY_AU, "NoAutoUpdate");
    let au_options = reg_dword(WU_AUTO, "AUOptions");
    let mut text = match au_options {
        1 => "已关闭（从不检查）",
        2 => "仅通知，由管理员安装",
        3 => "自动下载，手动安装",
        4 => "自动下载并安装",
        _ => "未配置（系统默认）",
    }
    .to_string();
    if no_auto == 1 {
        text = "已关闭（策略）".to_string();
    }
    json!({
        "NoAutoUpdate": no_auto,
        "AUOptions": au_options,
        "Text": text,
        "Service": service_status("wuauserv"),
        "PolicyPath": POLICY_AU_PS,
    })
}

fn update_last_change() -> String {
    let hk = RegKey::predef(HKEY_LOCAL_MACHINE);
    match hk
        .open_subkey_with_flags(WU_DETECT, KEY_READ)
        .and_then(|k| k.get_value::<String, _>("LastSuccessTime"))
    {
        Ok(s) => s,
        Err(_) => String::new(),
    }
}

fn set_update_auto(mode: &str, dry_run: bool) -> Result<(), String> {
    let (no_auto, au_options): (u32, u32) = match mode {
        "auto" => (0, 4),
        "notify" => (0, 2),
        "manual" => (0, 3),
        "off" => (1, 1),
        other => {
            return Err(format!(
                "无法验证参数“Mode”的参数“{}”。请指定以下参数之一，然后重试该命令：auto, notify, manual, off。",
                other
            ))
        }
    };
    if dry_run {
        return Ok(());
    }
    let hk = RegKey::predef(HKEY_LOCAL_MACHINE);
    let (key, _disp) = hk.create_subkey(POLICY_AU).map_err(|e| e.to_string())?;
    key.set_value("NoAutoUpdate", &no_auto)
        .map_err(|e| e.to_string())?;
    key.set_value("AUOptions", &au_options)
        .map_err(|e| e.to_string())?;
    Ok(())
}

// ---------------------------------------------------------------- 已安装更新历史

fn parse_csv_line(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    cur.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                cur.push(c);
            }
        } else if c == '"' {
            in_quotes = true;
        } else if c == ',' {
            fields.push(cur.clone());
            cur.clear();
        } else {
            cur.push(c);
        }
    }
    fields.push(cur);
    fields
}

fn parse_date(s: &str) -> Option<(i32, u32, u32)> {
    let parts: Vec<i64> = s
        .trim()
        .split(|c| c == '/' || c == '-' || c == '.')
        .filter_map(|x| x.trim().parse::<i64>().ok())
        .collect();
    if parts.len() < 3 {
        return None;
    }
    let (a, b, c) = (parts[0], parts[1], parts[2]);
    let (y, m, d) = if a > 31 {
        (a, b, c)
    } else if c > 31 {
        if a > 12 {
            (c, b, a)
        } else {
            (c, a, b)
        }
    } else {
        return None;
    };
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    Some((y as i32, m as u32, d as u32))
}

fn history_rows(max: i64) -> Vec<Value> {
    let out = run(
        "wmic",
        &[
            "qfe",
            "get",
            "HotFixID,Description,InstalledOn,InstalledBy",
            "/format:csv",
        ],
        None,
        60000,
    );
    if out.stdout.trim().is_empty() {
        return Vec::new();
    }
    let mut header: Option<Vec<String>> = None;
    let mut rows: Vec<(Option<(i32, u32, u32)>, Value)> = Vec::new();
    for line in out.stdout.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let fields = parse_csv_line(line);
        if header.is_none() {
            let lower: Vec<String> = fields.iter().map(|f| f.trim().to_lowercase()).collect();
            if lower.iter().any(|f| f == "hotfixid") {
                header = Some(lower);
            }
            continue;
        }
        let h = header.as_ref().unwrap();
        let get = |name: &str| -> String {
            h.iter()
                .position(|x| x == name)
                .and_then(|i| fields.get(i))
                .cloned()
                .unwrap_or_default()
                .trim()
                .to_string()
        };
        let kb = get("hotfixid");
        if kb.is_empty() {
            continue;
        }
        let description = get("description");
        let installed_by = get("installedby");
        let raw_date = get("installedon");
        let parsed = parse_date(&raw_date);
        let installed_on = match parsed {
            Some((y, m, d)) => format!("{:04}-{:02}-{:02}", y, m, d),
            None => String::new(),
        };
        rows.push((
            parsed,
            json!({
                "Kb": kb,
                "Description": description,
                "InstalledOn": installed_on,
                "InstalledBy": installed_by,
            }),
        ));
    }
    rows.sort_by(|a, b| match (a.0, b.0) {
        (Some(x), Some(y)) => y.cmp(&x),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    });
    if max >= 0 {
        let m = max as usize;
        if rows.len() > m {
            rows.truncate(m);
        }
    }
    rows.into_iter().map(|(_, v)| v).collect()
}

// ---------------------------------------------------------------- 模式实现

fn cmd_update_list() -> Result<(Value, Vec<Value>), String> {
    let sw = Instant::now();
    let (list, err) = pending_updates(8);
    let seconds = sw.elapsed().as_secs_f64();
    let auto = auto_state_json();
    let last_change = update_last_change();
    let items: Vec<Value> = list.iter().map(|u| u.to_json()).collect();
    let data = json!({
        "Auto": auto,
        "Error": err,
        "Seconds": approx1(seconds),
        "Count": items.len(),
        "LastChange": last_change,
    });
    Ok((data, items))
}

fn install_update(indexes: &[i32], dry_run: bool) -> Result<Vec<Value>, String> {
    let _com = ComInit::new();
    let session = unsafe { create_instance(&CLSID_UPDATE_SESSION, &IID_UPDATE_SESSION) }
        .map_err(hr_err)?;
    let searcher = unsafe { call_out_ptr(session.as_ptr(), 12) }.map_err(hr_err)?;
    let criteria = Bstr::new("IsInstalled=0 and IsHidden=0");
    let result = unsafe { call_with_bstr_out(searcher.as_ptr(), 19, criteria.as_ptr()) }
        .map_err(hr_err)?;
    drop(criteria);
    let updates = unsafe { call_out_ptr(result.as_ptr(), 9) }.map_err(hr_err)?;
    let count = unsafe { get_i32_prop(updates.as_ptr(), 10) }.map_err(hr_err)?;
    if count <= 0 {
        return Ok(Vec::new());
    }

    let coll = unsafe { create_instance(&CLSID_UPDATE_COLLECTION, &IID_UPDATE_COLLECTION) }
        .map_err(hr_err)?;
    let mut picked: Vec<(ComPtr, String)> = Vec::new();
    for i in 0..count {
        if !indexes.is_empty() && !indexes.contains(&i) {
            continue;
        }
        let u = unsafe { call_out_idx(updates.as_ptr(), 7, i) }.map_err(hr_err)?;
        let title = unsafe { get_bstr_prop(u.as_ptr(), 7) }.unwrap_or_default();
        if !dry_run {
            unsafe { accept_eula(u.as_ptr()) };
        }
        let _ = unsafe { collection_add(coll.as_ptr(), u.as_ptr()) };
        picked.push((u, title));
    }
    if picked.is_empty() {
        return Err("选中的更新编号都不存在（先重新检查一次）".to_string());
    }
    if dry_run {
        return Ok(Vec::new());
    }

    let downloader = unsafe { call_out_ptr(session.as_ptr(), 13) }.map_err(hr_err)?;
    unsafe { put_interface(downloader.as_ptr(), 14, coll.as_ptr()) }.map_err(hr_err)?;
    let dl_result = unsafe { call_out_ptr(downloader.as_ptr(), 16) }.map_err(hr_err)?;
    let _dl_code = unsafe { get_i32_prop(dl_result.as_ptr(), 8) }.unwrap_or(0);

    let need_coll = unsafe { create_instance(&CLSID_UPDATE_COLLECTION, &IID_UPDATE_COLLECTION) }
        .map_err(hr_err)?;
    let mut need: Vec<usize> = Vec::new();
    for (idx, (u, _)) in picked.iter().enumerate() {
        let downloaded = unsafe { get_bool_prop(u.as_ptr(), 23) }.unwrap_or(false);
        if downloaded {
            let _ = unsafe { collection_add(need_coll.as_ptr(), u.as_ptr()) };
            need.push(idx);
        }
    }
    if need.is_empty() {
        return Err("下载没有成功，未进入安装阶段".to_string());
    }

    let installer = unsafe { call_out_ptr(session.as_ptr(), 14) }.map_err(hr_err)?;
    unsafe { put_interface(installer.as_ptr(), 16, need_coll.as_ptr()) }.map_err(hr_err)?;
    let ir = unsafe { call_out_ptr(installer.as_ptr(), 21) }.map_err(hr_err)?;
    let _reboot_required = unsafe { get_bool_prop(ir.as_ptr(), 8) }.unwrap_or(false);

    let mut rows: Vec<Value> = Vec::new();
    for (order, &pi) in need.iter().enumerate() {
        let (code, hr_val) = match unsafe { call_out_idx(ir.as_ptr(), 10, order as i32) } {
            Ok(per) => {
                let code = unsafe { get_i32_prop(per.as_ptr(), 9) }.unwrap_or(0);
                let hr = unsafe { get_i32_prop(per.as_ptr(), 7) }.unwrap_or(0);
                (code, hr)
            }
            Err(_) => (0, 0),
        };
        let text = match code {
            2 => "成功".to_string(),
            3 => "成功（需重启）".to_string(),
            4 => "失败".to_string(),
            5 => "已取消".to_string(),
            other => format!("结果码 {}", other),
        };
        rows.push(json!({
            "Title": picked[pi].1,
            "ResultCode": code,
            "Text": text,
            "HResult": hr_val.to_string(),
        }));
    }
    Ok(rows)
}

fn cmd_update_install(args: &Value) -> Result<(Value, Vec<Value>), String> {
    let raw = arg_str(args, "Indexes", "");
    let mut indexes: Vec<i32> = Vec::new();
    for part in raw.split(|c: char| c == ';' || c == ',' || c.is_whitespace()) {
        let t = part.trim();
        if t.is_empty() {
            continue;
        }
        match t.parse::<i32>() {
            Ok(v) => indexes.push(v),
            Err(_) => return Err(format!("输入字符串的格式不正确：{}", t)),
        }
    }
    let all = arg_bool(args, "All", false);
    if indexes.is_empty() && !all {
        return Err("没有选中更新；要全部安装请把 All 设为 true".to_string());
    }
    let dry_run = arg_bool(args, "DryRun", false);
    let rows = install_update(&indexes, dry_run)?;
    let count = rows.len();
    Ok((json!({ "Count": count }), rows))
}

fn cmd_update_history(args: &Value) -> Result<(Value, Vec<Value>), String> {
    let max = arg_i64(args, "Max", 30);
    let rows = history_rows(max);
    let count = rows.len();
    Ok((json!({ "Count": count }), rows))
}

fn cmd_update_auto(args: &Value) -> Result<(Value, Vec<Value>), String> {
    let mode = if args.get("AutoMode").is_some() && !args.get("AutoMode").unwrap().is_null() {
        arg_str(args, "AutoMode", "manual")
    } else if let Some(v) = args.get("Mode") {
        // 兼容界面里直接传数字 1..4（auto/manual/notify/off）的调用
        let s = match v {
            Value::Number(n) => n.as_i64().unwrap_or(0),
            Value::String(s) => s.trim().parse::<i64>().unwrap_or(0),
            _ => 0,
        };
        match s {
            1 => "auto".to_string(),
            2 => "manual".to_string(),
            3 => "notify".to_string(),
            4 => "off".to_string(),
            _ => arg_str(args, "AutoMode", "manual"),
        }
    } else {
        "manual".to_string()
    };
    let dry_run = arg_bool(args, "DryRun", false);
    set_update_auto(&mode, dry_run)?;
    let state = auto_state_json();
    Ok((state, Vec::new()))
}
