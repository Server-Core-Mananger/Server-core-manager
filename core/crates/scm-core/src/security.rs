//! 安全基线审计（对应 gui\Run-GuiReadySecurity.ps1 与 lib\GuiReady.Security.ps1 的 audit）
//!
//! 模式：
//!   audit -> 10 项本地可验证的安全基线 + Summary
//!
//! 与原 PowerShell 保持一致：不调用 PowerShell，改用 Win32 / COM / 注册表 / secedit / wevtapi。

use std::collections::HashMap;
use std::ffi::c_void;

use regex::Regex;
use serde_json::{json, Value};

use crate::ctx::{now_roundtrip, Ctx};
use crate::sys::firewall::com;
use scm_sys::time::LocalDateTime;
use scm_sys::{format_error, is_admin, to_wide};

use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::Security::{LookupAccountNameW, LookupAccountSidW};
use windows_sys::Win32::System::EventLog::{
    EvtClose, EvtNext, EvtQuery, EVT_HANDLE, EvtQueryChannelPath, EvtQueryReverseDirection,
};
const MAX_PREFERRED_LENGTH: u32 = 0xFFFF_FFFF;
const ERROR_MORE_DATA: u32 = 234;
const UF_ACCOUNTDISABLE: u32 = 0x0002;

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
struct LOCALGROUP_MEMBERS_INFO_3 {
    lgrmi3_domainandname: *mut u16,
}

#[repr(C)]
struct SHARE_INFO_2 {
    shi2_netname: *mut u16,
    shi2_type: u32,
    shi2_remark: *mut u16,
    shi2_permissions: u32,
    shi2_max_uses: u32,
    shi2_current_uses: u32,
    shi2_path: *mut u16,
    shi2_passwd: *mut u16,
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
    fn NetShareEnum(
        servername: *const u16,
        level: u32,
        bufptr: *mut *mut u8,
        prefmaxlen: u32,
        entriesread: *mut u32,
        totalentries: *mut u32,
        resume_handle: *mut u32,
    ) -> u32;
}

// ---------------------------------------------------------------- 封套 / 通用

fn ps_bool(b: bool) -> &'static str {
    if b {
        "True"
    } else {
        "False"
    }
}

fn mk_item(
    id: &str,
    title: &str,
    category: &str,
    status: &str,
    detail: &str,
    advice: &str,
    fix: &str,
) -> Value {
    json!({
        "Id": id,
        "Title": title,
        "Category": category,
        "Status": status,
        "Detail": detail,
        "Advice": advice,
        "Fix": fix,
    })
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
    let s = format_error(code);
    if s.is_empty() || s.starts_with("Win32 error") {
        format!("错误码 {}", code)
    } else {
        s
    }
}

// ---------------------------------------------------------------- 注册表 / 系统版本

fn reg_dword(path: &str, name: &str) -> Result<u32, String> {
    use winreg::enums::HKEY_LOCAL_MACHINE;
    use winreg::RegKey;
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let key = hklm.open_subkey(path).map_err(|_| {
        format!(
            "在 HKEY_LOCAL_MACHINE\\{} 找不到注册表项。",
            path
        )
    })?;
    key.get_value::<u32, _>(name).map_err(|_| {
        format!(
            "在 HKEY_LOCAL_MACHINE\\{} 找不到属性 {}。",
            path, name
        )
    })
}

fn os_version() -> (u32, u32) {
    #[repr(C)]
    struct RtlOsVersionInfo {
        size: u32,
        major: u32,
        minor: u32,
        build: u32,
        platform: u32,
        csd: [u16; 128],
    }
    unsafe {
        let f: Option<unsafe extern "system" fn(*mut RtlOsVersionInfo) -> i32> =
            scm_sys::dynamic::sym_as(&scm_sys::dynamic::NTDLL, "RtlGetVersion");
        if let Some(f) = f {
            let mut info: RtlOsVersionInfo = std::mem::zeroed();
            info.size = std::mem::size_of::<RtlOsVersionInfo>() as u32;
            if f(&mut info) == 0 {
                return (info.major, info.minor);
            }
        }
    }
    (10, 0)
}

// ---------------------------------------------------------------- SID 小工具

struct SidBuf {
    words: Vec<u32>,
    len: usize,
}

impl SidBuf {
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

fn lookup_account_name(name: &str) -> Option<SidBuf> {
    let w = to_wide(name);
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
            return None;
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
            return None;
        }
        Some(SidBuf {
            words,
            len: sid_len2 as usize,
        })
    }
}

// ---------------------------------------------------------------- 1. 防火墙

fn firewall_profiles() -> Result<Vec<(&'static str, bool)>, String> {
    let _com = com::ComGuard::init();
    let fw = com::create_instance(&com::CLSID_FW_POLICY2, &com::IID_IDISPATCH)?;
    let mut out = Vec::new();
    for (mask, name) in [(1i32, "Domain"), (2i32, "Private"), (4i32, "Public")] {
        let v = fw.call("FirewallEnabled", vec![com::Var::i32(mask)])?;
        out.push((name, v.as_bool()));
    }
    Ok(out)
}

fn firewall_item() -> Value {
    let title = "Windows 防火墙（三个配置文件都开着）";
    match firewall_profiles() {
        Ok(list) => {
            let detail = list
                .iter()
                .map(|(n, e)| format!("{}={}", n, if *e { "启用" } else { "关闭" }))
                .collect::<Vec<_>>()
                .join("  ");
            if list.iter().all(|(_, e)| *e) {
                mk_item("firewall", title, "网络", "OK", &detail, "", "")
            } else {
                mk_item(
                    "firewall",
                    title,
                    "网络",
                    "Fail",
                    &detail,
                    "有配置文件被关闭，入站连接不再被默认拦截。",
                    "firewall",
                )
            }
        }
        Err(e) => mk_item(
            "firewall",
            title,
            "网络",
            "Unknown",
            &e,
            "读不到防火墙状态，可能缺 NetSecurity 模块（Server Core 上装 FOD 后才有）。",
            "",
        ),
    }
}

// ---------------------------------------------------------------- 2. Defender（WMI）

mod wmi {
    use std::ffi::c_void;

    use windows_sys::core::GUID;
    use windows_sys::Win32::Foundation::{SysAllocString, SysFreeString, SysStringLen};
    use windows_sys::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoInitializeSecurity, CoSetProxyBlanket, CoUninitialize,
        CLSCTX_INPROC_SERVER, COINIT_DISABLE_OLE1DDE, COINIT_MULTITHREADED, EOAC_NONE,
        RPC_C_AUTHN_LEVEL_DEFAULT, RPC_C_IMP_LEVEL_IMPERSONATE,
    };
    use windows_sys::Win32::System::Variant::{
        VariantClear, VARIANT, VT_BOOL, VT_BSTR, VT_EMPTY, VT_I1, VT_I2, VT_I4, VT_I8, VT_INT,
        VT_NULL, VT_R4, VT_R8, VT_UI1, VT_UI2, VT_UI4, VT_UI8, VT_UINT,
    };

    use scm_sys::to_wide;

    type Ptr = *mut c_void;
    type BstrPtr = *const u16;

    const fn guid(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> GUID {
        GUID {
            data1: d1,
            data2: d2,
            data3: d3,
            data4: d4,
        }
    }

    const CLSID_WBEM_LOCATOR: GUID =
        guid(0x4590F811, 0x1D3A, 0x11D0, [0x89, 0x1F, 0x00, 0xAA, 0x00, 0x4B, 0x2E, 0x24]);
    const IID_IWBEM_LOCATOR: GUID =
        guid(0xDC12A687, 0x737F, 0x11CF, [0x88, 0x4D, 0x00, 0xAA, 0x00, 0x4B, 0x2E, 0x24]);

    unsafe fn func_at<F: Copy>(ptr: Ptr, idx: usize) -> F {
        let vtbl = *(ptr as *const *const Ptr);
        let fp = *vtbl.add(idx);
        std::mem::transmute_copy(&fp)
    }

    unsafe fn com_release(ptr: Ptr) {
        if !ptr.is_null() {
            let f: unsafe extern "system" fn(Ptr) -> u32 = func_at(ptr, 2);
            let _ = f(ptr);
        }
    }

    struct ComPtr(Ptr);
    impl Drop for ComPtr {
        fn drop(&mut self) {
            unsafe { com_release(self.0) };
        }
    }

    struct Bstr(BstrPtr);
    impl Bstr {
        fn new(s: &str) -> Self {
            let w = to_wide(s);
            Bstr(unsafe { SysAllocString(w.as_ptr()) })
        }
    }
    impl Drop for Bstr {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { SysFreeString(self.0) };
            }
        }
    }

    fn bstr_to_string(b: BstrPtr) -> String {
        if b.is_null() {
            return String::new();
        }
        unsafe {
            let len = SysStringLen(b) as usize;
            if len == 0 {
                return String::new();
            }
            String::from_utf16_lossy(std::slice::from_raw_parts(b, len))
        }
    }

    struct Var(VARIANT);
    impl Var {
        fn empty() -> Self {
            Var(unsafe { std::mem::zeroed() })
        }
    }
    impl Drop for Var {
        fn drop(&mut self) {
            unsafe { VariantClear(&mut self.0) };
        }
    }

    fn var_vt(v: &VARIANT) -> u16 {
        unsafe { v.Anonymous.Anonymous.vt }
    }

    fn var_i64(v: &VARIANT) -> Option<i64> {
        let vt = var_vt(v) & 0x0FFF;
        unsafe {
            match vt {
                VT_I1 => Some(v.Anonymous.Anonymous.Anonymous.bVal as i8 as i64),
                VT_I2 => Some(v.Anonymous.Anonymous.Anonymous.iVal as i64),
                VT_I4 => Some(v.Anonymous.Anonymous.Anonymous.lVal as i64),
                VT_I8 => Some(v.Anonymous.Anonymous.Anonymous.llVal),
                VT_UI1 => Some(v.Anonymous.Anonymous.Anonymous.bVal as i64),
                VT_UI2 => Some(v.Anonymous.Anonymous.Anonymous.uiVal as i64),
                VT_UI4 => Some(v.Anonymous.Anonymous.Anonymous.ulVal as i64),
                VT_UI8 => Some(v.Anonymous.Anonymous.Anonymous.ullVal as i64),
                VT_INT => Some(v.Anonymous.Anonymous.Anonymous.intVal as i64),
                VT_UINT => Some(v.Anonymous.Anonymous.Anonymous.uintVal as i64),
                VT_BOOL => Some(if v.Anonymous.Anonymous.Anonymous.boolVal != 0 {
                    1
                } else {
                    0
                }),
                VT_R4 => Some(v.Anonymous.Anonymous.Anonymous.fltVal.round() as i64),
                VT_R8 => Some(v.Anonymous.Anonymous.Anonymous.dblVal.round() as i64),
                VT_BSTR => {
                    let s = bstr_to_string(v.Anonymous.Anonymous.Anonymous.bstrVal);
                    let t = s.trim();
                    if t.is_empty() {
                        None
                    } else {
                        t.parse::<i64>().ok()
                    }
                }
                _ => None,
            }
        }
    }

    fn var_to_bool(v: &VARIANT) -> bool {
        let vt = var_vt(v) & 0x0FFF;
        unsafe {
            match vt {
                VT_BOOL => v.Anonymous.Anonymous.Anonymous.boolVal != 0,
                VT_BSTR => {
                    let s = bstr_to_string(v.Anonymous.Anonymous.Anonymous.bstrVal);
                    let t = s.trim();
                    t.eq_ignore_ascii_case("true") || t == "1"
                }
                VT_NULL | VT_EMPTY => false,
                _ => var_i64(v).map(|x| x != 0).unwrap_or(false),
            }
        }
    }

    pub struct ComGuard {
        uninit: bool,
    }
    impl ComGuard {
        pub fn init() -> Self {
            let hr = unsafe {
                CoInitializeEx(
                    std::ptr::null(),
                    (COINIT_MULTITHREADED | COINIT_DISABLE_OLE1DDE) as u32,
                )
            };
            let uninit = hr == 0 || hr == 1;
            use std::sync::Once;
            static ONCE: Once = Once::new();
            ONCE.call_once(|| unsafe {
                let _ = CoInitializeSecurity(
                    std::ptr::null_mut(),
                    -1,
                    std::ptr::null(),
                    std::ptr::null(),
                    RPC_C_AUTHN_LEVEL_DEFAULT,
                    RPC_C_IMP_LEVEL_IMPERSONATE,
                    std::ptr::null(),
                    EOAC_NONE as u32,
                    std::ptr::null(),
                );
            });
            ComGuard { uninit }
        }
    }
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.uninit {
                unsafe { CoUninitialize() };
            }
        }
    }

    pub struct Wmi {
        services: Ptr,
    }
    impl Drop for Wmi {
        fn drop(&mut self) {
            unsafe { com_release(self.services) };
        }
    }

    impl Wmi {
        pub fn connect(namespace: &str) -> Result<Self, String> {
            let mut locator: Ptr = std::ptr::null_mut();
            let hr = unsafe {
                CoCreateInstance(
                    &CLSID_WBEM_LOCATOR,
                    std::ptr::null_mut(),
                    CLSCTX_INPROC_SERVER,
                    &IID_IWBEM_LOCATOR,
                    &mut locator,
                )
            };
            if hr < 0 || locator.is_null() {
                return Err(format!("无法创建 WMI 定位器（0x{:08X}）", hr as u32));
            }
            let locator_guard = ComPtr(locator);
            let ns = Bstr::new(namespace);
            let mut services: Ptr = std::ptr::null_mut();
            let hr = unsafe {
                let f: unsafe extern "system" fn(
                    Ptr,
                    BstrPtr,
                    BstrPtr,
                    BstrPtr,
                    BstrPtr,
                    i32,
                    BstrPtr,
                    Ptr,
                    *mut Ptr,
                ) -> i32 = func_at(locator_guard.0, 3);
                f(
                    locator_guard.0,
                    ns.0,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    &mut services,
                )
            };
            if hr < 0 || services.is_null() {
                return Err(format!(
                    "无法连接 WMI 命名空间 {}（0x{:08X}）",
                    namespace,
                    hr as u32
                ));
            }
            unsafe {
                let _ = CoSetProxyBlanket(
                    services,
                    10,
                    1,
                    std::ptr::null(),
                    3,
                    3,
                    std::ptr::null(),
                    0,
                );
            }
            Ok(Wmi { services })
        }

        pub fn query(&self, wql: &str) -> Result<Vec<WmiObj>, String> {
            let lang = Bstr::new("WQL");
            let q = Bstr::new(wql);
            let mut en: Ptr = std::ptr::null_mut();
            let mut hr = unsafe {
                let f: unsafe extern "system" fn(Ptr, BstrPtr, BstrPtr, i32, Ptr, *mut Ptr) -> i32 =
                    func_at(self.services, 20);
                f(self.services, lang.0, q.0, 0x30, std::ptr::null_mut(), &mut en)
            };
            if hr < 0 {
                en = std::ptr::null_mut();
                hr = unsafe {
                    let f: unsafe extern "system" fn(
                        Ptr,
                        BstrPtr,
                        BstrPtr,
                        i32,
                        Ptr,
                        *mut Ptr,
                    ) -> i32 = func_at(self.services, 20);
                    f(self.services, lang.0, q.0, 0, std::ptr::null_mut(), &mut en)
                };
            }
            if hr < 0 || en.is_null() {
                return Err(format!("WMI 查询失败（0x{:08X}）：{}", hr as u32, wql));
            }
            let en_guard = ComPtr(en);
            let mut rows = Vec::new();
            loop {
                let mut obj: Ptr = std::ptr::null_mut();
                let mut returned: u32 = 0;
                let hr = unsafe {
                    let f: unsafe extern "system" fn(Ptr, i32, u32, *mut Ptr, *mut u32) -> i32 =
                        func_at(en_guard.0, 4);
                    f(en_guard.0, -1, 1, &mut obj, &mut returned)
                };
                if returned == 0 || obj.is_null() {
                    break;
                }
                rows.push(WmiObj { ptr: obj });
                if hr < 0 {
                    break;
                }
            }
            Ok(rows)
        }
    }

    pub struct WmiObj {
        ptr: Ptr,
    }
    impl Drop for WmiObj {
        fn drop(&mut self) {
            unsafe { com_release(self.ptr) };
        }
    }

    impl WmiObj {
        fn get_var(&self, name: &str) -> Option<Var> {
            let nw = to_wide(name);
            let mut var = Var::empty();
            let hr = unsafe {
                let f: unsafe extern "system" fn(
                    Ptr,
                    *const u16,
                    i32,
                    *mut VARIANT,
                    *mut i32,
                    *mut i32,
                ) -> i32 = func_at(self.ptr, 4);
                f(
                    self.ptr,
                    nw.as_ptr(),
                    0,
                    &mut var.0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            if hr < 0 {
                None
            } else {
                Some(var)
            }
        }

        pub fn get_bool(&self, name: &str) -> Option<bool> {
            self.get_var(name).map(|v| var_to_bool(&v.0))
        }
    }
}

fn defender_status() -> Result<(bool, bool), String> {
    let _com = wmi::ComGuard::init();
    let w = wmi::Wmi::connect("root\\Microsoft\\Windows\\Defender")?;
    let objs = w.query("SELECT RealTimeProtectionEnabled, AntivirusEnabled FROM MSFT_MpComputerStatus")?;
    let o = objs
        .first()
        .ok_or_else(|| "MSFT_MpComputerStatus 没有返回结果".to_string())?;
    let rt = o
        .get_bool("RealTimeProtectionEnabled")
        .ok_or_else(|| "取不到 RealTimeProtectionEnabled".to_string())?;
    let av = o
        .get_bool("AntivirusEnabled")
        .ok_or_else(|| "取不到 AntivirusEnabled".to_string())?;
    Ok((rt, av))
}

fn defender_item() -> Value {
    let title = "Defender 实时保护";
    let res = std::thread::spawn(defender_status)
        .join()
        .unwrap_or_else(|_| Err("查询 Defender 状态失败".to_string()));
    match res {
        Ok((rt, av)) => {
            let detail = format!(
                "RealTimeProtectionEnabled={}  AntivirusEnabled={}",
                ps_bool(rt),
                ps_bool(av)
            );
            if rt && av {
                mk_item("defender-rt", title, "恶意软件", "OK", &detail, "", "")
            } else {
                mk_item(
                    "defender-rt",
                    title,
                    "恶意软件",
                    "Fail",
                    &detail,
                    "实时保护没开。如果本机用的是第三方杀软，这条可以忽略。",
                    "defender-rt",
                )
            }
        }
        Err(_) => mk_item(
            "defender-rt",
            title,
            "恶意软件",
            "Unknown",
            "取不到 Defender 状态（本机可能没装 Defender 组件）",
            "Server Core 上 Defender 通常随 FOD/角色一起装；没装就用第三方防护或按需安装。",
            "",
        ),
    }
}

// ---------------------------------------------------------------- 3. UAC

fn uac_item() -> Value {
    let title = "UAC 提权确认";
    let path = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Policies\\System";
    let res = (|| -> Result<(u32, u32, u32), String> {
        let lua = reg_dword(path, "EnableLUA")?;
        let cba = reg_dword(path, "ConsentPromptBehaviorAdmin")?;
        let desk = reg_dword(path, "PromptOnSecureDesktop")?;
        Ok((lua, cba, desk))
    })();
    match res {
        Ok((lua, cba, desk)) => {
            let detail = format!(
                "EnableLUA={}  ConsentPromptBehaviorAdmin={}  PromptOnSecureDesktop={}",
                lua, cba, desk
            );
            if lua == 1 {
                if cba == 0 {
                    mk_item(
                        "uac",
                        title,
                        "提权",
                        "Warn",
                        &detail,
                        "UAC 开着但管理员提权不弹确认（ConsentPromptBehaviorAdmin=0），等于形同虚设。",
                        "",
                    )
                } else {
                    mk_item("uac", title, "提权", "OK", &detail, "", "")
                }
            } else {
                mk_item(
                    "uac",
                    title,
                    "提权",
                    "Fail",
                    &detail,
                    "UAC 被整个关掉了。**不建议在本工具里自动打开** —— 远程会话下改这项可能重启后进不去，请用 sconfig 或组策略在能碰到机器的前提下改。",
                    "",
                )
            }
        }
        Err(e) => mk_item("uac", title, "提权", "Unknown", &e, "", ""),
    }
}

// ---------------------------------------------------------------- 4. SMBv1

fn smbv1_item() -> Value {
    let title = "SMBv1 协议";
    let res = (|| -> Result<bool, String> {
        let path = "SYSTEM\\CurrentControlSet\\Services\\LanmanServer\\Parameters";
        match reg_dword(path, "SMB1") {
            Ok(v) => Ok(v != 0),
            Err(_) => {
                // 值缺失时按系统默认：Win8+ 默认关闭，2008 R2 / Win7 默认开启
                let (major, minor) = os_version();
                if major > 6 || (major == 6 && minor >= 2) {
                    Ok(false)
                } else {
                    Ok(true)
                }
            }
        }
    })();
    match res {
        Ok(v1) => {
            let detail = format!("EnableSMB1Protocol={}", ps_bool(v1));
            if v1 {
                mk_item(
                    "smbv1",
                    title,
                    "网络",
                    "Fail",
                    &detail,
                    "SMBv1 是已废弃的协议（EternalBlue 那批漏洞的入口），除非有老设备必须用，应该关掉。",
                    "smbv1",
                )
            } else {
                mk_item("smbv1", title, "网络", "OK", &detail, "", "")
            }
        }
        Err(e) => mk_item("smbv1", title, "网络", "Unknown", &e, "", ""),
    }
}

// ---------------------------------------------------------------- 5. 来宾账户

fn guest_account() -> Result<Option<(String, bool)>, String> {
    unsafe {
        let mut resume: u32 = 0;
        let mut found: Option<(String, bool)> = None;
        loop {
            let mut buf: *mut u8 = std::ptr::null_mut();
            let mut read: u32 = 0;
            let mut total: u32 = 0;
            // FILTER_NORMAL_ACCOUNT = 0x0002
            let st = NetUserEnum(
                std::ptr::null(),
                1,
                0x0002,
                &mut buf,
                MAX_PREFERRED_LENGTH,
                &mut read,
                &mut total,
                &mut resume,
            );
            if st != 0 && st != ERROR_MORE_DATA {
                return Err(net_err(st));
            }
            if buf.is_null() {
                break;
            }
            let stride = std::mem::size_of::<USER_INFO_1>();
            for i in 0..read as usize {
                let u = &*(buf.add(i * stride) as *const USER_INFO_1);
                let name = pstr(u.usri1_name);
                if name.is_empty() {
                    continue;
                }
                if let Some(sid) = lookup_account_name(&name) {
                    if sid_to_string(sid.bytes()).ends_with("-501") {
                        let enabled = (u.usri1_flags & UF_ACCOUNTDISABLE) == 0;
                        found = Some((name, enabled));
                        break;
                    }
                }
            }
            NetApiBufferFree(buf as *const c_void);
            if found.is_some() || st != ERROR_MORE_DATA {
                break;
            }
        }
        Ok(found)
    }
}

fn guest_item() -> Value {
    let title = "来宾账户（Guest）";
    match guest_account() {
        Ok(None) => mk_item(
            "guest",
            title,
            "账户",
            "OK",
            "本机没有 Guest 账户",
            "",
            "",
        ),
        Ok(Some((name, enabled))) => {
            let detail = format!("{} 已启用={}", name, ps_bool(enabled));
            if enabled {
                mk_item(
                    "guest",
                    title,
                    "账户",
                    "Fail",
                    &detail,
                    "来宾账户能无密码登录，应该禁用。",
                    "guest",
                )
            } else {
                mk_item("guest", title, "账户", "OK", &detail, "", "")
            }
        }
        Err(e) => mk_item("guest", title, "账户", "Unknown", &e, "", ""),
    }
}

// ---------------------------------------------------------------- 6. 管理员组成员

fn admin_group_members() -> Result<Vec<String>, String> {
    // SID S-1-5-32-544（BUILTIN\Administrators），用固定 SID 避免本地化组名差异
    const ADMIN_SID: [u8; 16] = [
        1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 0x20, 0x02, 0, 0,
    ];
    let mut name_buf = [0u16; 256];
    let mut name_len: u32 = name_buf.len() as u32;
    let mut dom_buf = [0u16; 256];
    let mut dom_len: u32 = dom_buf.len() as u32;
    let mut sid_use: i32 = 0;
    let ok = unsafe {
        LookupAccountSidW(
            std::ptr::null(),
            ADMIN_SID.as_ptr() as *mut c_void,
            name_buf.as_mut_ptr(),
            &mut name_len,
            dom_buf.as_mut_ptr(),
            &mut dom_len,
            &mut sid_use,
        )
    };
    if ok == 0 {
        return Err(format!(
            "无法解析管理员组 SID：{}",
            format_error(unsafe { GetLastError() })
        ));
    }
    let group = String::from_utf16_lossy(&name_buf[..name_len as usize]);
    let mut members = Vec::new();
    unsafe {
        let wg = to_wide(&group);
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
                return Err(net_err(st));
            }
            if buf.is_null() {
                break;
            }
            let stride = std::mem::size_of::<LOCALGROUP_MEMBERS_INFO_3>();
            for i in 0..read as usize {
                let m = &*(buf.add(i * stride) as *const LOCALGROUP_MEMBERS_INFO_3);
                let n = pstr(m.lgrmi3_domainandname);
                if !n.is_empty() {
                    members.push(n);
                }
            }
            NetApiBufferFree(buf as *const c_void);
            if st != ERROR_MORE_DATA {
                break;
            }
        }
    }
    Ok(members)
}

fn admin_count_item() -> Value {
    let title = "本地管理员组成员";
    match admin_group_members() {
        Ok(members) => {
            let detail = format!("共 {} 个: {}", members.len(), members.join("、"));
            if members.len() <= 2 {
                mk_item("admin-count", title, "账户", "OK", &detail, "", "")
            } else {
                mk_item(
                    "admin-count",
                    title,
                    "账户",
                    "Warn",
                    &detail,
                    "管理员越多，被横向移动的风险越大 —— 保留必要的最小集合。",
                    "",
                )
            }
        }
        Err(e) => mk_item("admin-count", title, "账户", "Unknown", &e, "", ""),
    }
}

// ---------------------------------------------------------------- 7. 共享文件夹

fn list_shares() -> Result<Vec<(String, String)>, String> {
    let mut rows = Vec::new();
    unsafe {
        let mut resume: u32 = 0;
        loop {
            let mut buf: *mut u8 = std::ptr::null_mut();
            let mut read: u32 = 0;
            let mut total: u32 = 0;
            let st = NetShareEnum(
                std::ptr::null(),
                2,
                &mut buf,
                MAX_PREFERRED_LENGTH,
                &mut read,
                &mut total,
                &mut resume,
            );
            if st != 0 && st != ERROR_MORE_DATA {
                return Err(net_err(st));
            }
            if buf.is_null() {
                break;
            }
            let stride = std::mem::size_of::<SHARE_INFO_2>();
            for i in 0..read as usize {
                let s = &*(buf.add(i * stride) as *const SHARE_INFO_2);
                let name = pstr(s.shi2_netname);
                let path = pstr(s.shi2_path);
                if !name.is_empty() {
                    rows.push((name, path));
                }
            }
            NetApiBufferFree(buf as *const c_void);
            if st != ERROR_MORE_DATA {
                break;
            }
        }
    }
    rows.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
    Ok(rows)
}

fn shares_item() -> Value {
    let title = "网络共享（不含默认管理共享）";
    match list_shares() {
        Ok(all) => {
            let shares: Vec<&(String, String)> =
                all.iter().filter(|(n, _)| !n.ends_with('$')).collect();
            if shares.is_empty() {
                mk_item(
                    "shares",
                    title,
                    "网络",
                    "OK",
                    "没有额外的共享",
                    "",
                    "",
                )
            } else {
                let text = shares
                    .iter()
                    .map(|(n, p)| format!("{} → {}", n, p))
                    .collect::<Vec<_>>()
                    .join("；");
                let detail = format!("共 {} 个: {}", shares.len(), text);
                mk_item(
                    "shares",
                    title,
                    "网络",
                    "Warn",
                    &detail,
                    "确认每个共享的权限都收敛过（共享权限 + NTFS 权限是叠加的）。",
                    "",
                )
            }
        }
        Err(e) => mk_item("shares", title, "网络", "Unknown", &e, "", ""),
    }
}

// ---------------------------------------------------------------- 8. 远程桌面

fn rdp_item() -> Value {
    let title = "远程桌面";
    let ts = "SYSTEM\\CurrentControlSet\\Control\\Terminal Server";
    let deny = match reg_dword(ts, "fDenyTSConnections") {
        Ok(v) => v,
        Err(e) => return mk_item("rdp", title, "远程访问", "Unknown", &e, "", ""),
    };
    let nla = reg_dword(
        "SYSTEM\\CurrentControlSet\\Control\\Terminal Server\\WinStations\\RDP-Tcp",
        "UserAuthentication",
    )
    .ok();
    let detail = format!(
        "fDenyTSConnections={}  UserAuthentication(NLA)={}",
        deny,
        nla.map(|v| v.to_string()).unwrap_or_default()
    );
    if deny == 1 {
        mk_item(
            "rdp",
            title,
            "远程访问",
            "OK",
            &detail,
            "RDP 已关闭。",
            "",
        )
    } else if nla == Some(1) {
        mk_item(
            "rdp",
            title,
            "远程访问",
            "OK",
            &detail,
            "RDP 开着且启用了 NLA。",
            "",
        )
    } else {
        mk_item(
            "rdp",
            title,
            "远程访问",
            "Warn",
            &detail,
            "RDP 开着但没强制 NLA，连接阶段不会先要求认证。",
            "rdp-nla",
        )
    }
}

// ---------------------------------------------------------------- 9. 密码策略

fn temp_dir() -> String {
    std::env::var("TEMP")
        .or_else(|_| std::env::var("TMP"))
        .unwrap_or_else(|_| std::env::temp_dir().to_string_lossy().into_owned())
}

fn decode_policy_file(bytes: &[u8]) -> String {
    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        encoding_rs::UTF_16LE
            .decode_without_bom_handling(&bytes[2..])
            .0
            .into_owned()
    } else if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
        encoding_rs::UTF_16BE
            .decode_without_bom_handling(&bytes[2..])
            .0
            .into_owned()
    } else if bytes.len() >= 3 && bytes[0] == 0xEF && bytes[1] == 0xBB && bytes[2] == 0xBF {
        String::from_utf8_lossy(&bytes[3..]).into_owned()
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    }
}

fn read_security_policy() -> HashMap<String, String> {
    let now = LocalDateTime::now();
    let tmp = format!(
        "{}\\scm-secpol-{:04}{:02}{:02}{:02}{:02}{:02}{:03}.inf",
        temp_dir(),
        now.year,
        now.month,
        now.day,
        now.hour,
        now.minute,
        now.second,
        now.millis
    );
    let _ = std::fs::remove_file(&tmp);
    let _ = scm_sys::process::run(
        "secedit",
        &["/export", "/cfg", &tmp, "/quiet"],
        None,
        30000,
    );
    let mut map = HashMap::new();
    if let Ok(bytes) = std::fs::read(&tmp) {
        let text = decode_policy_file(&bytes);
        if let Ok(re) = Regex::new(r"(?m)^\s*([A-Za-z_][A-Za-z0-9_]*)\s*=\s*(.*?)\s*$") {
            for cap in re.captures_iter(&text) {
                let k = cap[1].to_string();
                let v = cap[2].trim().trim_matches('"').to_string();
                if !k.is_empty() {
                    map.insert(k, v);
                }
            }
        }
        let _ = std::fs::remove_file(&tmp);
    }
    map
}

fn password_policy_item() -> Value {
    let title = "本地密码与锁定策略";
    let pol = read_security_policy();
    if pol.is_empty() {
        return mk_item(
            "password-policy",
            title,
            "账户",
            "Unknown",
            "secedit 没导出内容（需要管理员权限）",
            "",
            "",
        );
    }
    let get_int = |key: &str| -> Result<i64, String> {
        match pol.get(key) {
            None => Ok(-1),
            Some(s) => {
                let t = s.trim();
                if t.is_empty() {
                    Ok(0)
                } else {
                    t.parse::<i64>()
                        .map_err(|_| format!("无法将值“{}”转换为类型“System.Int32”。", s))
                }
            }
        }
    };
    let parsed = (|| -> Result<(i64, i64, i64), String> {
        Ok((
            get_int("MinimumPasswordLength")?,
            get_int("PasswordComplexity")?,
            get_int("LockoutBadCount")?,
        ))
    })();
    let (min_len, cx, lockout) = match parsed {
        Ok(v) => v,
        Err(e) => return mk_item("password-policy", title, "账户", "Unknown", &e, "", ""),
    };
    let detail = format!(
        "MinimumPasswordLength={}  PasswordComplexity={}  LockoutBadCount={}",
        min_len, cx, lockout
    );
    let mut bad: Vec<String> = Vec::new();
    if min_len < 8 {
        bad.push(format!("最小长度 {} 小于 8", min_len));
    }
    if cx != 1 {
        bad.push("未启用复杂度要求".to_string());
    }
    if lockout <= 0 {
        bad.push("没有账户锁定阈值（可无限猜密码）".to_string());
    }
    if bad.is_empty() {
        mk_item("password-policy", title, "账户", "OK", &detail, "", "")
    } else {
        let advice = format!(
            "{}。（域机器上这条会被域策略覆盖，改了也没用。）",
            bad.join("；")
        );
        mk_item(
            "password-policy",
            title,
            "账户",
            "Fail",
            &detail,
            &advice,
            "password-policy",
        )
    }
}

// ---------------------------------------------------------------- 10. 最近 24 小时登录失败

fn logon_failures_count() -> Option<u32> {
    if !is_admin() {
        return None;
    }
    // 与 Get-WinEvent -FilterHashtable @{ LogName='Security'; Id=4625; StartTime=(Get-Date).AddDays(-1) } 等价
    let query = "*[System[(EventID=4625) and TimeCreated[timediff(@SystemTime) <= 86400000]]]";
    unsafe {
        let channel = to_wide("Security");
        let q = to_wide(query);
        let set = EvtQuery(
            0,
            channel.as_ptr(),
            q.as_ptr(),
            EvtQueryChannelPath | EvtQueryReverseDirection,
        );
        if set == 0 {
            return None;
        }
        let mut count: u32 = 0;
        while count < 50 {
            let mut ev: EVT_HANDLE = 0;
            let mut returned: u32 = 0;
            let ok = EvtNext(set, 1, &mut ev, 0, 0, &mut returned);
            if ok == 0 || returned == 0 {
                if ev != 0 {
                    EvtClose(ev);
                }
                break;
            }
            EvtClose(ev);
            count += 1;
        }
        EvtClose(set);
        // 原 PowerShell 在没有任何匹配事件时 Get-WinEvent 会抛异常，同样走「读不到安全日志」
        if count == 0 {
            None
        } else {
            Some(count)
        }
    }
}

fn logon_failures_item() -> Value {
    let title = "最近 24 小时登录失败";
    match logon_failures_count() {
        Some(n) => mk_item(
            "logon-failures",
            title,
            "审计",
            "Warn",
            &format!("事件 4625 共 {} 条（最多取 {} 条）", n, 50),
            "失败的登录可能是暴力破解，也可能只是有人敲错密码；结合来源 IP 看。",
            "",
        ),
        None => mk_item(
            "logon-failures",
            title,
            "审计",
            "Unknown",
            "读不到安全日志（需要管理员，且审核登录事件要开着）",
            "如果审核策略没开，安全日志里不会有 4625 这类事件 —— 这是审计本身的缺口。",
            "",
        ),
    }
}

// ---------------------------------------------------------------- 组装

fn audit_items() -> Vec<Value> {
    // Defender 的 WMI 查询放到独立线程（在防火墙 COM 初始化之前启动，保证先设置好 COM 安全级别）
    let defender = defender_item();
    let firewall = firewall_item();
    let uac = uac_item();
    let smbv1 = smbv1_item();
    let guest = guest_item();
    let admin_count = admin_count_item();
    let shares = shares_item();
    let rdp = rdp_item();
    let password_policy = password_policy_item();
    let logon = logon_failures_item();
    vec![
        firewall,
        defender,
        uac,
        smbv1,
        guest,
        admin_count,
        shares,
        rdp,
        password_policy,
        logon,
    ]
}

fn run_audit(mode: &str) -> Value {
    let items = audit_items();
    let mut ok = 0usize;
    let mut warn = 0usize;
    let mut fail = 0usize;
    let mut unknown = 0usize;
    let mut fixable = 0usize;
    for it in &items {
        match it.get("Status").and_then(|v| v.as_str()).unwrap_or("") {
            "OK" => ok += 1,
            "Warn" => warn += 1,
            "Fail" => fail += 1,
            "Unknown" => unknown += 1,
            _ => {}
        }
        if let Some(f) = it.get("Fix").and_then(|v| v.as_str()) {
            if !f.is_empty() {
                fixable += 1;
            }
        }
    }
    json!({
        "Mode": mode,
        "Stamp": now_roundtrip(),
        "Error": "",
        "Summary": {
            "Total": items.len(),
            "Ok": ok,
            "Warn": warn,
            "Fail": fail,
            "Unknown": unknown,
            "Fixable": fixable,
        },
        "Items": items,
    })
}

pub fn handle(mode: &str, _args: &Value, _ctx: &Ctx) -> Option<Value> {
    match mode {
        "audit" => Some(run_audit(mode)),
        other => Some(json!({
            "Mode": other,
            "Stamp": now_roundtrip(),
            "Error": format!("unknown mode: {}", other),
            "Summary": Value::Null,
            "Items": [],
        })),
    }
}
