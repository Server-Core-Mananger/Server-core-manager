//! 角色与功能（对应 gui\Run-GuiReadyRole.ps1 与 lib\GuiReady.Role.ps1）
//!
//! 只读模式（runner 原有）：
//!   support / list -> { Mode, Stamp, Error, Support, Summary, Items }
//! 写操作（lib 能力，供动作或后续模块调用）：
//!   install / batch-install / remove / batch-remove（支持 DryRun）
//!
//! 不启动 PowerShell：
//!   - ServerManager / Dism 模块探测看 PSModulePath 与系统模块目录；
//!   - 角色列表优先 WMI（MSFT_ServerManagerServerComponent），
//!     退到动态加载 DismApi.dll，再退到 dism.exe（Windows Server 2008 R2）；
//!   - 安装 / 移除走 dism.exe /Online /Enable-Feature / Disable-Feature。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde_json::{json, Value};

use crate::ctx::{arg_bool, ensure_dir, now_roundtrip, write_text_utf8_no_bom, Ctx};
use scm_sys::time::LocalDateTime;
use scm_sys::{from_wide, is_admin, process::run};

// ---------------------------------------------------------------- 入口与封套

pub fn handle(mode: &str, args: &Value, ctx: &Ctx) -> Option<Value> {
    let lower = mode.to_ascii_lowercase();
    match lower.as_str() {
        "support" | "list" => Some(role_query(mode, ctx)),
        "install" | "batch-install" | "install-batch" => {
            let names = collect_role_names(args);
            let with_mgmt = arg_bool(args, "WithManagementTools", false);
            let dry = arg_bool(args, "DryRun", false);
            let outcome = role_install_batch(ctx, &names, with_mgmt, dry);
            Some(role_write_envelope(mode, &outcome))
        }
        "remove" | "batch-remove" | "remove-batch" => {
            let names = collect_role_names(args);
            let dry = arg_bool(args, "DryRun", false);
            let outcome = role_remove_batch(ctx, &names, dry);
            Some(role_write_envelope(mode, &outcome))
        }
        _ => Some(role_error_envelope(mode, &format!("unknown mode: {}", mode))),
    }
}

fn role_error_envelope(mode: &str, msg: &str) -> Value {
    json!({
        "Mode": mode,
        "Stamp": now_roundtrip(),
        "Error": msg,
        "Support": Value::Null,
        "Summary": Value::Null,
        "Items": [],
    })
}

fn role_write_envelope(mode: &str, outcome: &RoleBatchOutcome) -> Value {
    json!({
        "Mode": mode,
        "Stamp": now_roundtrip(),
        "Error": "",
        "Data": {
            "Ok": outcome.ok,
            "Succeeded": outcome.succeeded,
            "Failed": outcome.failed,
            "Skipped": outcome.skipped,
            "RestartItems": outcome.restart_items,
            "RestartNeeded": outcome.restart_needed,
        },
        "Items": [],
    })
}

fn arg_str_list(args: &Value, key: &str) -> Vec<String> {
    crate::ctx::arg_str_list(args, key)
}

fn collect_role_names(args: &Value) -> Vec<String> {
    let mut raw = arg_str_list(args, "Name");
    raw.extend(arg_str_list(args, "Names"));
    convert_role_names(&raw)
}

fn write_log(ctx: &Ctx, message: &str, level: &str) {
    let now = LocalDateTime::now();
    let dir = ctx.logs_dir();
    let _ = ensure_dir(&dir);
    let path = dir.join("gui-role.log");
    let line = format!(
        "[{:02}:{:02}:{:02}] [{}] {}\r\n",
        now.hour, now.minute, now.second, level, message
    );
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&path) {
        use std::io::Write;
        let _ = f.write_all(line.as_bytes());
    }
}

fn format_bool(v: bool) -> &'static str {
    if v {
        "是"
    } else {
        "否"
    }
}

// ---------------------------------------------------------------- 注册表 / 模块探测

fn system_root() -> String {
    std::env::var("SystemRoot")
        .or_else(|_| std::env::var("windir"))
        .unwrap_or_else(|_| "C:\\Windows".to_string())
}

fn reg_get_string(key: &winreg::RegKey, name: &str) -> Option<String> {
    let raw = key.get_raw_value(name).ok()?;
    let wide: Vec<u16> = raw
        .bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    Some(from_wide(&wide))
}

fn read_product_type() -> String {
    use winreg::enums::HKEY_LOCAL_MACHINE;
    use winreg::RegKey;
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    hklm.open_subkey("SYSTEM\\CurrentControlSet\\Control\\ProductOptions")
        .ok()
        .and_then(|k| reg_get_string(&k, "ProductType"))
        .unwrap_or_else(|| "Unknown".to_string())
}

fn ps_module_available(name: &str) -> bool {
    let home = Path::new(&system_root())
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("Modules")
        .join(name);
    if home.exists() {
        return true;
    }
    if let Ok(pmp) = std::env::var("PSModulePath") {
        for part in pmp.split(';') {
            let t = part.trim();
            if t.is_empty() {
                continue;
            }
            if Path::new(t).join(name).exists() {
                return true;
            }
        }
    }
    false
}

struct RoleSupport {
    server_manager: bool,
    dism: bool,
    administrator: bool,
    product_type: String,
    server_os: bool,
    can_manage: bool,
    note: String,
}

fn role_support() -> RoleSupport {
    let server_mgr = ps_module_available("ServerManager");
    let dism = ps_module_available("Dism");
    let admin = is_admin();
    let product_type = read_product_type();
    let server_os =
        product_type.eq_ignore_ascii_case("ServerNT") || product_type.eq_ignore_ascii_case("LanmanNT");
    let note = if !server_os {
        "当前是客户端 Windows，没有 ServerManager，角色/功能不适用；按需功能（FOD）检测可用。".to_string()
    } else if !server_mgr {
        "是 Server 系系统，但找不到 ServerManager 模块（可能被精简）。可用 DISM 直接查按需功能。".to_string()
    } else if !admin {
        "有 ServerManager，但当前不是管理员，只能看不能装。".to_string()
    } else {
        String::new()
    };
    RoleSupport {
        server_manager: server_mgr,
        dism,
        administrator: admin,
        product_type,
        server_os,
        can_manage: server_mgr && admin,
        note,
    }
}

fn role_support_json(s: &RoleSupport) -> Value {
    json!({
        "ServerManager": s.server_manager,
        "Dism": s.dism,
        "Administrator": s.administrator,
        "ProductType": s.product_type,
        "ServerOs": s.server_os,
        "CanManage": s.can_manage,
        "Note": s.note,
    })
}

fn role_summary(items: &[Value]) -> Value {
    let total = items.len();
    let installed = items
        .iter()
        .filter(|i| i.get("Installed").and_then(|v| v.as_bool()).unwrap_or(false))
        .count();
    let roles = items
        .iter()
        .filter(|i| {
            i.get("FeatureType")
                .and_then(|v| v.as_str())
                .map(|s| s.eq_ignore_ascii_case("Role"))
                .unwrap_or(false)
        })
        .count();
    json!({
        "Total": total,
        "Installed": installed,
        "Roles": roles,
        "Available": total - installed,
    })
}

fn role_query(mode: &str, ctx: &Ctx) -> Value {
    let sup = role_support();
    let support = role_support_json(&sup);
    let mut items: Vec<Value> = Vec::new();
    if sup.server_manager {
        items = get_role_list(ctx, false, false);
    }
    let summary = role_summary(&items);
    let env = json!({
        "Mode": mode,
        "Stamp": now_roundtrip(),
        "Error": "",
        "Support": support,
        "Summary": summary,
        "Items": items,
    });
    if mode.eq_ignore_ascii_case("list") {
        let cache = ctx.state_dir().join("role-cache.json");
        let _ = write_text_utf8_no_bom(&cache, &env.to_string());
    }
    env
}

// ---------------------------------------------------------------- 角色清单（缓存 + WMI / DISM）

fn role_list_cache_file(ctx: &Ctx) -> PathBuf {
    ctx.state_dir().join("roles-cache.json")
}

fn read_role_cache(ctx: &Ctx, installed_only: bool) -> Option<Vec<Value>> {
    let file = role_list_cache_file(ctx);
    let md = fs::metadata(&file).ok()?;
    let modified = md.modified().ok()?;
    let age = match SystemTime::now().duration_since(modified) {
        Ok(d) => d,
        Err(_) => Duration::from_secs(0),
    };
    if age >= Duration::from_secs(6 * 3600) {
        return None;
    }
    let raw = fs::read_to_string(&file).ok()?;
    let parsed: Value = serde_json::from_str(&raw).ok()?;
    let mut cached: Vec<Value> = match parsed {
        Value::Array(a) => a,
        other => vec![other],
    };
    if cached.is_empty() {
        return None;
    }
    if installed_only {
        cached.retain(|i| i.get("Installed").and_then(|v| v.as_bool()).unwrap_or(false));
    }
    Some(cached)
}

fn write_role_cache(ctx: &Ctx, items: &[Value]) {
    let file = role_list_cache_file(ctx);
    let _ = write_text_utf8_no_bom(&file, &serde_json::to_string(&Value::Array(items.to_vec())).unwrap_or_default());
}

fn clear_role_list_cache(ctx: &Ctx) {
    let _ = fs::remove_file(role_list_cache_file(ctx));
}

fn get_role_list(ctx: &Ctx, installed_only: bool, force: bool) -> Vec<Value> {
    if !ps_module_available("ServerManager") {
        return Vec::new();
    }
    if !force {
        if let Some(cached) = read_role_cache(ctx, installed_only) {
            return cached;
        }
    }
    let items = match enumerate_role_items() {
        Ok(v) => v,
        Err(msg) => {
            write_log(ctx, &format!("读取角色列表失败: {}", msg), "ERROR");
            Vec::new()
        }
    };
    if !items.is_empty() && !installed_only {
        write_role_cache(ctx, &items);
    }
    items
}

fn enumerate_role_items() -> Result<Vec<Value>, String> {
    if let Some(items) = role_items_from_wmi() {
        return Ok(items);
    }
    if let Some(items) = role_items_from_dism_api() {
        if !items.is_empty() {
            return Ok(items);
        }
    }
    role_items_from_dism_exe()
}

// ---------------------------------------------------------------- WMI COM 封装

mod wmi {
    use std::ffi::c_void;

    use windows_sys::core::GUID;
    use windows_sys::Win32::Foundation::{SysAllocString, SysFreeString, SysStringLen};
    use windows_sys::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoInitializeSecurity, CoSetProxyBlanket, CoUninitialize,
        CLSCTX_INPROC_SERVER, COINIT_DISABLE_OLE1DDE, COINIT_MULTITHREADED, EOAC_NONE,
        RPC_C_AUTHN_LEVEL_DEFAULT, RPC_C_IMP_LEVEL_IMPERSONATE,
    };
    use windows_sys::Win32::System::Ole::{
        SafeArrayAccessData, SafeArrayGetLBound, SafeArrayGetUBound, SafeArrayUnaccessData,
    };
    use windows_sys::Win32::System::Variant::{
        VariantClear, VARIANT, VT_ARRAY, VT_BOOL, VT_BSTR, VT_EMPTY, VT_I1, VT_I2, VT_I4, VT_I8,
        VT_INT, VT_NULL, VT_R4, VT_R8, VT_UI1, VT_UI2, VT_UI4, VT_UI8, VT_UINT,
    };

    use scm_sys::to_wide;

    pub type Ptr = *mut c_void;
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
            unsafe {
                com_release(self.0);
            }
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
                unsafe {
                    SysFreeString(self.0);
                }
            }
        }
    }

    fn bstr_to_string(b: BstrPtr) -> String {
        if b.is_null() {
            return String::new();
        }
        unsafe {
            let len = SysStringLen(b) as usize;
            let slice = std::slice::from_raw_parts(b, len);
            String::from_utf16_lossy(slice)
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
            unsafe {
                VariantClear(&mut self.0);
            }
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

    fn var_string(v: &VARIANT) -> String {
        let raw_vt = var_vt(v);
        if (raw_vt & VT_ARRAY) != 0 {
            return String::new();
        }
        let vt = raw_vt & 0x0FFF;
        unsafe {
            match vt {
                VT_BSTR => bstr_to_string(v.Anonymous.Anonymous.Anonymous.bstrVal),
                VT_NULL | VT_EMPTY => String::new(),
                _ => match var_i64(v) {
                    Some(n) => n.to_string(),
                    None => String::new(),
                },
            }
        }
    }

    fn var_string_array(v: &VARIANT) -> Vec<String> {
        let raw_vt = var_vt(v);
        if (raw_vt & VT_ARRAY) == 0 || (raw_vt & 0x0FFF) != VT_BSTR {
            return Vec::new();
        }
        let psa = unsafe { v.Anonymous.Anonymous.Anonymous.parray };
        if psa.is_null() {
            return Vec::new();
        }
        let mut out = Vec::new();
        unsafe {
            let mut lb: i32 = 0;
            let mut ub: i32 = -1;
            if SafeArrayGetLBound(psa, 1, &mut lb) < 0 || SafeArrayGetUBound(psa, 1, &mut ub) < 0 {
                return out;
            }
            let mut data: *mut c_void = std::ptr::null_mut();
            if SafeArrayAccessData(psa, &mut data) < 0 || data.is_null() {
                return out;
            }
            let arr = data as *const BstrPtr;
            let mut i = lb;
            while i <= ub {
                let b = *arr.offset((i - lb) as isize);
                out.push(bstr_to_string(b));
                i += 1;
            }
            SafeArrayUnaccessData(psa);
        }
        out
    }

    struct ComGuard {
        uninit: bool,
    }
    impl ComGuard {
        fn new() -> Self {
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
                unsafe {
                    CoUninitialize();
                }
            }
        }
    }

    pub struct Wmi {
        services: Ptr,
    }

    impl Drop for Wmi {
        fn drop(&mut self) {
            unsafe {
                com_release(self.services);
            }
        }
    }

    impl Wmi {
        pub fn connect(namespace: &str) -> Result<Self, String> {
            let _com = ComGuard::new();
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
                f(
                    self.services,
                    lang.0,
                    q.0,
                    0x30,
                    std::ptr::null_mut(),
                    &mut en,
                )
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
                    f(
                        self.services,
                        lang.0,
                        q.0,
                        0,
                        std::ptr::null_mut(),
                        &mut en,
                    )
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
            unsafe {
                com_release(self.ptr);
            }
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

        pub fn get_string(&self, name: &str) -> String {
            match self.get_var(name) {
                Some(v) => var_string(&v.0),
                None => String::new(),
            }
        }

        pub fn get_i64(&self, name: &str) -> Option<i64> {
            let v = self.get_var(name)?;
            var_i64(&v.0)
        }

        pub fn get_string_array(&self, name: &str) -> Vec<String> {
            match self.get_var(name) {
                Some(v) => var_string_array(&v.0),
                None => Vec::new(),
            }
        }
    }
}

fn role_items_from_wmi() -> Option<Vec<Value>> {
    let namespaces = ["root/Microsoft/Windows/ServerManager", "root/StandardCimv2"];
    for ns in namespaces {
        let w = match wmi::Wmi::connect(ns) {
            Ok(w) => w,
            Err(_) => continue,
        };
        let rows = match w.query("SELECT * FROM MSFT_ServerManagerServerComponent") {
            Ok(r) => r,
            Err(_) => continue,
        };
        if rows.is_empty() {
            continue;
        }
        let mut items = Vec::new();
        for r in rows {
            let name = r.get_string("UniqueName");
            if name.trim().is_empty() {
                continue;
            }
            let display = r.get_string("DisplayName");
            let desc = r.get_string("Description");
            let inst_val = r.get_i64("Installed").unwrap_or(0);
            let installed = inst_val == 1;
            let install_state = match inst_val {
                0 => "Available",
                1 => "Installed",
                2 => "UninstallPending",
                3 => "InstallPending",
                4 => "NotPresent",
                5 => "Removed",
                _ => "Unknown",
            };
            let ft_val = r.get_i64("FeatureType").unwrap_or(2);
            let feature_type = match ft_val {
                0 => "Role",
                1 => "Role Service",
                _ => "Feature",
            };
            let parent = r.get_string("ParentName");
            let mut deps: Vec<String> = Vec::new();
            if !parent.trim().is_empty() {
                deps.push(parent.trim().to_string());
            }
            for d in r.get_string_array("NonAncestorDependencies") {
                let t = d.trim();
                if !t.is_empty() && !deps.iter().any(|x| x.eq_ignore_ascii_case(t)) {
                    deps.push(t.to_string());
                }
            }
            items.push(json!({
                "Name": name,
                "DisplayName": display,
                "Installed": installed,
                "InstallState": install_state,
                "FeatureType": feature_type,
                "Parent": parent,
                "DependsOn": deps,
                "Note": desc,
            }));
        }
        if !items.is_empty() {
            return Some(items);
        }
    }
    None
}

// ---------------------------------------------------------------- DismApi 动态加载（Win8+）

mod dism_api {
    use std::ffi::c_void;

    use scm_sys::dynamic::{sym_as, DISMAPI};
    use scm_sys::to_wide;

    #[repr(C)]
    struct DismFeature {
        name: *const u16,
        state: i32,
    }

    #[repr(C)]
    struct DismFeatureInfo {
        feature_name: *const u16,
        feature_state: i32,
        display_name: *const u16,
        description: *const u16,
        restart_required: i32,
        custom_property: *mut c_void,
        custom_property_count: u32,
    }

    type FnInit = unsafe extern "system" fn(i32, *const u16, *const u16) -> i32;
    type FnOpen = unsafe extern "system" fn(*const u16, *const u16, *const u16, *mut u32) -> i32;
    type FnGetFeatures =
        unsafe extern "system" fn(u32, *const u16, i32, *mut *mut DismFeature, *mut u32) -> i32;
    type FnGetInfo =
        unsafe extern "system" fn(u32, *const u16, *const u16, i32, *mut *mut DismFeatureInfo) -> i32;
    type FnGetParent = unsafe extern "system" fn(
        u32,
        *const u16,
        *const u16,
        i32,
        *mut *mut DismFeature,
        *mut u32,
    ) -> i32;
    type FnDelete = unsafe extern "system" fn(*mut c_void) -> i32;
    type FnClose = unsafe extern "system" fn(u32) -> i32;
    type FnShutdown = unsafe extern "system" fn() -> i32;

    fn wide_ptr_to_string(p: *const u16) -> String {
        if p.is_null() {
            return String::new();
        }
        let mut len = 0usize;
        unsafe {
            while *p.add(len) != 0 {
                len += 1;
                if len > 65536 {
                    return String::new();
                }
            }
            let slice = std::slice::from_raw_parts(p, len);
            String::from_utf16_lossy(slice)
        }
    }

    pub fn features() -> Option<Vec<serde_json::Value>> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = LOCK.lock().ok()?;
        unsafe {
            let init: FnInit = sym_as(&DISMAPI, "DismInitialize")?;
            let open: FnOpen = sym_as(&DISMAPI, "DismOpenSession")?;
            let get_features: FnGetFeatures = sym_as(&DISMAPI, "DismGetFeatures")?;
            let get_info: FnGetInfo = sym_as(&DISMAPI, "DismGetFeatureInfo")?;
            let get_parent: FnGetParent = sym_as(&DISMAPI, "DismGetFeatureParent")?;
            let delete: FnDelete = sym_as(&DISMAPI, "DismDelete")?;
            let close: FnClose = sym_as(&DISMAPI, "DismCloseSession")?;
            let shutdown: FnShutdown = sym_as(&DISMAPI, "DismShutdown")?;

            let init_hr = init(2, std::ptr::null(), std::ptr::null());
            let did_init = init_hr >= 0;

            let online = to_wide("DISM_{53BFAE52-B167-4E2F-A258-0A37B57FF845}");
            let mut session: u32 = 0;
            let hr = open(
                online.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                &mut session,
            );
            if hr < 0 {
                if did_init {
                    let _ = shutdown();
                }
                return None;
            }

            let mut feats: *mut DismFeature = std::ptr::null_mut();
            let mut count: u32 = 0;
            let hr = get_features(session, std::ptr::null(), 0, &mut feats, &mut count);
            if hr < 0 || feats.is_null() {
                let _ = close(session);
                if did_init {
                    let _ = shutdown();
                }
                return None;
            }

            let mut items = Vec::new();
            for i in 0..count {
                let f = &*feats.add(i as usize);
                let name = wide_ptr_to_string(f.name);
                if name.is_empty() {
                    continue;
                }
                let mut state = f.state;
                let mut display = name.clone();
                let mut desc = String::new();
                let name_w = to_wide(&name);
                let mut info_ptr: *mut DismFeatureInfo = std::ptr::null_mut();
                if get_info(session, name_w.as_ptr(), std::ptr::null(), 0, &mut info_ptr) >= 0
                    && !info_ptr.is_null()
                {
                    let info = &*info_ptr;
                    state = info.feature_state;
                    let d = wide_ptr_to_string(info.display_name);
                    if !d.is_empty() {
                        display = d;
                    }
                    desc = wide_ptr_to_string(info.description);
                    let _ = delete(info_ptr as *mut c_void);
                }
                let mut parents: *mut DismFeature = std::ptr::null_mut();
                let mut pcount: u32 = 0;
                let mut deps: Vec<String> = Vec::new();
                if get_parent(
                    session,
                    name_w.as_ptr(),
                    std::ptr::null(),
                    0,
                    &mut parents,
                    &mut pcount,
                ) >= 0
                    && !parents.is_null()
                {
                    for j in 0..pcount {
                        let p = &*parents.add(j as usize);
                        let pn = wide_ptr_to_string(p.name);
                        if !pn.is_empty() && !deps.iter().any(|x| x.eq_ignore_ascii_case(&pn)) {
                            deps.push(pn);
                        }
                    }
                    let _ = delete(parents as *mut c_void);
                }
                let (installed, install_state) = match state {
                    7 => (true, "Installed"),
                    3 => (false, "Removed"),
                    1 => (false, "UninstallPending"),
                    4 => (false, "InstallPending"),
                    8 => (false, "InstallFailed"),
                    _ => (false, "Available"),
                };
                items.push(serde_json::json!({
                    "Name": name,
                    "DisplayName": display,
                    "Installed": installed,
                    "InstallState": install_state,
                    "FeatureType": "Feature",
                    "Parent": "",
                    "DependsOn": deps,
                    "Note": desc,
                }));
            }
            let _ = delete(feats as *mut c_void);
            let _ = close(session);
            if did_init {
                let _ = shutdown();
            }
            Some(items)
        }
    }
}

fn role_items_from_dism_api() -> Option<Vec<Value>> {
    dism_api::features()
}

// ---------------------------------------------------------------- dism.exe（Windows Server 2008 R2 兼容）

fn dism_exe() -> String {
    let p = Path::new(&system_root()).join("System32").join("dism.exe");
    if p.exists() {
        p.to_string_lossy().into_owned()
    } else {
        "dism.exe".to_string()
    }
}

fn parse_dism_state(state_raw: &str) -> (bool, &'static str) {
    let low = state_raw.to_lowercase();
    if low.contains("pending") || state_raw.contains("挂起") {
        if low.contains("enable") || state_raw.contains("启用挂起") {
            (false, "InstallPending")
        } else {
            (false, "UninstallPending")
        }
    } else if low.contains("enabled") || state_raw.contains("已启用") {
        (true, "Installed")
    } else if low.contains("removed") || state_raw.contains("已删除") {
        (false, "Removed")
    } else if low.contains("disabled") || state_raw.contains("已禁用") {
        (false, "Available")
    } else {
        (false, "Available")
    }
}

fn role_items_from_dism_exe() -> Result<Vec<Value>, String> {
    let out = run(
        &dism_exe(),
        &["/Online", "/Get-Features", "/Format:Table"],
        None,
        180000,
    );
    if out.timed_out {
        return Err("dism.exe 超时".to_string());
    }
    if out.code != Some(0) {
        let msg = out.combined();
        return Err(if msg.trim().is_empty() {
            format!("dism.exe 退出码 {}", out.code.unwrap_or(-1))
        } else {
            msg.trim().to_string()
        });
    }
    let mut items = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut push_item = |name: &str, state_raw: &str| {
        if name.is_empty() || name.starts_with('-') || state_raw.is_empty() || state_raw.starts_with('-') {
            return;
        }
        let (installed, state) = parse_dism_state(state_raw);
        if !seen.insert(name.to_lowercase()) {
            return;
        }
        items.push(json!({
            "Name": name,
            "DisplayName": name,
            "Installed": installed,
            "InstallState": state,
            "FeatureType": "Feature",
            "Parent": "",
            "DependsOn": [],
            "Note": "",
        }));
    };
    let mut cur_name = String::new();
    for raw in out.stdout.lines() {
        let line = raw.trim_end_matches('\r');
        if line.contains('|') {
            let mut parts = line.split('|');
            let name = parts.next().unwrap_or("").trim();
            let state_raw = parts.next().unwrap_or("").trim();
            if name.is_empty() || name.starts_with('-') {
                continue;
            }
            if name.eq_ignore_ascii_case("Feature Name")
                || name.contains("功能名称")
                || state_raw.is_empty()
                || state_raw.starts_with('-')
            {
                continue;
            }
            push_item(name, state_raw);
            continue;
        }
        let trimmed = line.trim();
        let sep = trimmed.find(':').or_else(|| trimmed.find('：'));
        if let Some(idx) = sep {
            let sep_len = if trimmed[idx..].starts_with('：') { '：'.len_utf8() } else { 1 };
            let key = trimmed[..idx].trim();
            let val = trimmed[idx + sep_len..].trim();
            if key.eq_ignore_ascii_case("Feature Name") || key.contains("功能名称") {
                cur_name = val.to_string();
            } else if (key.eq_ignore_ascii_case("State") || key.contains("状态"))
                && !cur_name.is_empty()
            {
                push_item(&cur_name.clone(), val);
                cur_name.clear();
            }
        }
    }
    Ok(items)
}

// ---------------------------------------------------------------- 名称规范化 / 依赖展开

fn convert_role_names(raw: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in raw {
        for one in item.split(',') {
            let n = one.trim();
            if n.is_empty() {
                continue;
            }
            let valid = !n.is_empty()
                && n.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-');
            if !valid {
                // 调用方没有上下文时不写日志；由上层记录
                continue;
            }
            if !out.iter().any(|x| x.eq_ignore_ascii_case(n)) {
                out.push(n.to_string());
            }
        }
    }
    out
}

fn value_to_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn visit_role_closure(
    name: &str,
    map: &HashMap<String, Value>,
    seen: &mut HashSet<String>,
    missing: &mut Vec<String>,
    order: &mut Vec<String>,
) {
    let key = name.to_lowercase();
    if !seen.insert(key.clone()) {
        return;
    }
    if !map.contains_key(&key) {
        missing.push(name.to_string());
        order.push(name.to_string());
        return;
    }
    if let Some(deps) = map
        .get(&key)
        .and_then(|i| i.get("DependsOn"))
        .and_then(|v| v.as_array())
    {
        for d in deps {
            let dn = value_to_string(d).trim().to_string();
            if !dn.is_empty() {
                visit_role_closure(&dn, map, seen, missing, order);
            }
        }
    }
    order.push(name.to_string());
}

// ---------------------------------------------------------------- 进度文件

fn write_role_progress(
    ctx: &Ctx,
    stage: &str,
    total: usize,
    current: usize,
    current_name: &str,
    succeeded: &[String],
    failed: &[String],
    restart_items: &[String],
    restart_needed: bool,
    note: &str,
) {
    let p = ctx.state_dir().join("role-progress.json");
    let o = json!({
        "Updated": now_roundtrip(),
        "Stage": stage,
        "Total": total,
        "Current": current,
        "CurrentName": current_name,
        "Succeeded": succeeded,
        "Failed": failed,
        "RestartItems": restart_items,
        "RestartNeeded": restart_needed,
        "Note": note,
    });
    let tmp = ctx.state_dir().join("role-progress.json.tmp");
    if write_text_utf8_no_bom(&tmp, &o.to_string()).is_ok() {
        let _ = fs::rename(&tmp, &p);
    }
}

// ---------------------------------------------------------------- 安装 / 移除实现

pub struct RoleBatchOutcome {
    pub ok: bool,
    pub succeeded: Vec<String>,
    pub failed: Vec<String>,
    pub skipped: Vec<String>,
    pub restart_items: Vec<String>,
    pub restart_needed: bool,
}

fn dism_enable_feature(name: &str, with_mgmt: bool) -> Result<(bool, bool), String> {
    let feature_arg = format!("/FeatureName:{}", name);
    let out = run(
        &dism_exe(),
        &[
            "/Online",
            "/Enable-Feature",
            &feature_arg,
            "/All",
            "/NoRestart",
        ],
        None,
        3600000,
    );
    if out.timed_out {
        return Err("dism.exe 超时".to_string());
    }
    let code = out.code.unwrap_or(-1);
    let ok = code == 0 || code == 3010;
    let restart = code == 3010;
    if with_mgmt {
        // DISM 路线没有 -IncludeManagementTools 的等价开关
    }
    if !ok {
        let msg = out.combined();
        if msg.trim().is_empty() {
            return Ok((false, restart));
        }
        return Err(msg.trim().to_string());
    }
    Ok((ok, restart))
}

fn dism_disable_feature(name: &str) -> Result<(bool, bool), String> {
    let feature_arg = format!("/FeatureName:{}", name);
    let out = run(
        &dism_exe(),
        &["/Online", "/Disable-Feature", &feature_arg, "/NoRestart"],
        None,
        3600000,
    );
    if out.timed_out {
        return Err("dism.exe 超时".to_string());
    }
    let code = out.code.unwrap_or(-1);
    let ok = code == 0 || code == 3010;
    let restart = code == 3010;
    if !ok {
        let msg = out.combined();
        if msg.trim().is_empty() {
            return Ok((false, restart));
        }
        return Err(msg.trim().to_string());
    }
    Ok((ok, restart))
}

fn role_install_one(ctx: &Ctx, name: &str, with_mgmt: bool, dry_run: bool) -> (bool, bool) {
    let sup = role_support();
    let cmd_ok = sup.server_manager;
    if dry_run {
        write_log(ctx, "--- 预览模式，不做任何改动 ---", "DRY");
        write_log(
            ctx,
            &format!(
                "将执行: Install-WindowsFeature -Name {}{}",
                name,
                if with_mgmt {
                    " -IncludeManagementTools"
                } else {
                    ""
                }
            ),
            "DRY",
        );
        write_log(
            ctx,
            "角色安装可能需要重启，安装完我会把「是否需要重启」报给你。",
            "DRY",
        );
        if !sup.server_manager {
            write_log(
                ctx,
                "注意：本机没有 ServerManager 模块，这里只是给你看命令。",
                "WARN",
            );
        } else if !cmd_ok {
            write_log(
                ctx,
                "注意：本机找不到 Install-WindowsFeature，这里只是给你看命令。",
                "WARN",
            );
        }
        return (true, false);
    }
    if !sup.server_manager {
        write_log(
            ctx,
            "本机没有 ServerManager 模块，装不了 Server 角色/功能。",
            "ERROR",
        );
        return (false, false);
    }
    if !cmd_ok {
        write_log(ctx, "找不到 Install-WindowsFeature。", "ERROR");
        return (false, false);
    }
    if !is_admin() {
        write_log(ctx, "安装角色需要管理员权限。", "ERROR");
        return (false, false);
    }
    write_log(ctx, &format!("安装角色/功能: {}", name), "STEP");
    match dism_enable_feature(name, with_mgmt) {
        Ok((ok, restart)) => {
            write_log(
                ctx,
                &format!(
                    "结果: 成功={}  需要重启={}",
                    format_bool(ok),
                    format_bool(restart)
                ),
                if ok { "OK" } else { "ERROR" },
            );
            if restart {
                write_log(ctx, "这次安装需要重启才会生效。", "WARN");
            }
            if ok {
                clear_role_list_cache(ctx);
            }
            (ok, restart)
        }
        Err(msg) => {
            write_log(ctx, &format!("安装失败: {}", msg), "ERROR");
            (false, false)
        }
    }
}

fn role_remove_one(ctx: &Ctx, name: &str, dry_run: bool) -> (bool, bool) {
    let sup = role_support();
    let cmd_ok = sup.server_manager;
    if dry_run {
        write_log(ctx, "--- 预览模式，不做任何改动 ---", "DRY");
        write_log(
            ctx,
            &format!(
                "将执行: Uninstall-WindowsFeature -Name {}（不带 -Restart，是否重启由你决定）",
                name
            ),
            "DRY",
        );
        if !sup.server_manager {
            write_log(
                ctx,
                "注意：本机没有 ServerManager 模块，这里只是给你看命令。",
                "WARN",
            );
        } else if !cmd_ok {
            write_log(
                ctx,
                "注意：本机找不到 Uninstall-WindowsFeature，这里只是给你看命令。",
                "WARN",
            );
        }
        return (true, false);
    }
    if !sup.server_manager {
        write_log(
            ctx,
            "本机没有 ServerManager 模块，管不了 Server 角色/功能。",
            "ERROR",
        );
        return (false, false);
    }
    if !cmd_ok {
        write_log(ctx, "找不到 Uninstall-WindowsFeature。", "ERROR");
        return (false, false);
    }
    if !is_admin() {
        write_log(ctx, "移除角色需要管理员权限。", "ERROR");
        return (false, false);
    }
    write_log(ctx, &format!("移除角色/功能: {}", name), "STEP");
    match dism_disable_feature(name) {
        Ok((ok, restart)) => {
            write_log(
                ctx,
                &format!(
                    "结果: 成功={}  需要重启={}",
                    format_bool(ok),
                    format_bool(restart)
                ),
                if ok { "OK" } else { "ERROR" },
            );
            if restart {
                write_log(ctx, "移除需要重启才会彻底生效。", "WARN");
            }
            if ok {
                clear_role_list_cache(ctx);
            }
            (ok, restart)
        }
        Err(msg) => {
            write_log(ctx, &format!("移除失败: {}", msg), "ERROR");
            (false, false)
        }
    }
}

fn role_install_batch(
    ctx: &Ctx,
    names: &[String],
    with_mgmt: bool,
    dry_run: bool,
) -> RoleBatchOutcome {
    let mut outcome = RoleBatchOutcome {
        ok: false,
        succeeded: Vec::new(),
        failed: Vec::new(),
        skipped: Vec::new(),
        restart_items: Vec::new(),
        restart_needed: false,
    };
    if names.is_empty() {
        write_log(ctx, "没有要安装的角色/功能（名称是空的）。", "ERROR");
        return outcome;
    }
    let all = get_role_list(ctx, false, false);
    let mut map: HashMap<String, Value> = HashMap::new();
    for i in &all {
        let n = i.get("Name").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
        if !n.is_empty() {
            map.insert(n, i.clone());
        }
    }
    let mut order: Vec<String> = Vec::new();
    let mut missing: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for n in names {
        let t = n.trim();
        if !t.is_empty() {
            visit_role_closure(t, &map, &mut seen, &mut missing, &mut order);
        }
    }
    let mut todo: Vec<String> = Vec::new();
    for n in &order {
        let k = n.to_lowercase();
        let installed = map
            .get(&k)
            .and_then(|i| i.get("Installed"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if installed {
            outcome.skipped.push(n.clone());
        } else {
            todo.push(n.clone());
        }
    }
    for m in &missing {
        write_log(
            ctx,
            &format!("注意：本机角色清单里没有 {}，仍会尝试安装。", m),
            "WARN",
        );
    }
    write_log(
        ctx,
        &format!("安装角色/功能: {}（依赖已自动展开）", names.join(", ")),
        "HEAD",
    );
    if !outcome.skipped.is_empty() {
        write_log(
            ctx,
            &format!("已安装，跳过: {}", outcome.skipped.join(", ")),
            "INFO",
        );
    }
    if todo.is_empty() {
        write_log(ctx, "这些角色/功能都已安装，无需操作。", "OK");
        if !dry_run {
            write_role_progress(ctx, "done", 0, 0, "", &[], &[], &[], false, "全部已安装");
        }
        outcome.ok = true;
        return outcome;
    }
    write_log(
        ctx,
        &format!(
            "将依次安装 {} 项（依赖在前）: {}",
            todo.len(),
            todo.join(", ")
        ),
        "INFO",
    );
    if dry_run {
        write_log(ctx, "--- 预览模式，不做任何改动 ---", "DRY");
        for (idx, n) in todo.iter().enumerate() {
            write_log(
                ctx,
                &format!(
                    "  [{}/{}] Install-WindowsFeature -Name {}{}",
                    idx + 1,
                    todo.len(),
                    n,
                    if with_mgmt {
                        " -IncludeManagementTools"
                    } else {
                        ""
                    }
                ),
                "DRY",
            );
        }
        outcome.ok = true;
        return outcome;
    }

    write_role_progress(
        ctx,
        "install",
        todo.len(),
        0,
        "",
        &[],
        &[],
        &[],
        false,
        &names.join(","),
    );
    let mut i = 0usize;
    for n in &todo {
        i += 1;
        write_role_progress(
            ctx,
            "install",
            todo.len(),
            i,
            n,
            &outcome.succeeded,
            &outcome.failed,
            &outcome.restart_items,
            outcome.restart_needed,
            "",
        );
        write_log(ctx, &format!("[{}/{}] {}", i, todo.len(), n), "STEP");
        let (ok, restart) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            role_install_one(ctx, n, with_mgmt, false)
        }))
        .unwrap_or_else(|_| {
            write_log(ctx, "安装异常", "ERROR");
            (false, false)
        });
        if ok {
            outcome.succeeded.push(n.clone());
            if restart {
                outcome.restart_needed = true;
                outcome.restart_items.push(n.clone());
            }
        } else {
            outcome.failed.push(n.clone());
        }
        write_role_progress(
            ctx,
            "install",
            todo.len(),
            i,
            n,
            &outcome.succeeded,
            &outcome.failed,
            &outcome.restart_items,
            outcome.restart_needed,
            "",
        );
    }
    write_log(ctx, "安装结果", "HEAD");
    write_log(
        ctx,
        &format!(
            "成功 {} 项，失败 {} 项。",
            outcome.succeeded.len(),
            outcome.failed.len()
        ),
        if outcome.failed.is_empty() { "OK" } else { "ERROR" },
    );
    for f in &outcome.failed {
        write_log(ctx, &format!("  失败: {}", f), "ERROR");
    }
    if outcome.restart_needed {
        write_log(
            ctx,
            &format!(
                "需要重启才能生效（{} 项）: {}",
                outcome.restart_items.len(),
                outcome.restart_items.join(", ")
            ),
            "WARN",
        );
    }
    write_role_progress(
        ctx,
        "done",
        todo.len(),
        todo.len(),
        "",
        &outcome.succeeded,
        &outcome.failed,
        &outcome.restart_items,
        outcome.restart_needed,
        "",
    );
    outcome.ok = outcome.failed.is_empty();
    outcome
}

fn role_remove_batch(ctx: &Ctx, names: &[String], dry_run: bool) -> RoleBatchOutcome {
    let mut outcome = RoleBatchOutcome {
        ok: false,
        succeeded: Vec::new(),
        failed: Vec::new(),
        skipped: Vec::new(),
        restart_items: Vec::new(),
        restart_needed: false,
    };
    if names.is_empty() {
        write_log(ctx, "没有要移除的角色/功能（名称是空的）。", "ERROR");
        return outcome;
    }
    if dry_run {
        write_log(ctx, "--- 预览模式，不做任何改动 ---", "DRY");
        for n in names {
            write_log(ctx, &format!("将执行: Uninstall-WindowsFeature -Name {}", n), "DRY");
        }
        outcome.ok = true;
        return outcome;
    }
    write_role_progress(
        ctx,
        "remove",
        names.len(),
        0,
        "",
        &[],
        &[],
        &[],
        false,
        &names.join(","),
    );
    let mut i = 0usize;
    for n in names {
        i += 1;
        write_role_progress(
            ctx,
            "remove",
            names.len(),
            i,
            n,
            &outcome.succeeded,
            &outcome.failed,
            &outcome.restart_items,
            outcome.restart_needed,
            "",
        );
        write_log(ctx, &format!("[{}/{}] {}", i, names.len(), n), "STEP");
        let (ok, restart) = role_remove_one(ctx, n, false);
        if ok {
            outcome.succeeded.push(n.clone());
            if restart {
                outcome.restart_needed = true;
                outcome.restart_items.push(n.clone());
            }
        } else {
            outcome.failed.push(n.clone());
        }
        write_role_progress(
            ctx,
            "remove",
            names.len(),
            i,
            n,
            &outcome.succeeded,
            &outcome.failed,
            &outcome.restart_items,
            outcome.restart_needed,
            "",
        );
    }
    write_log(ctx, "移除结果", "HEAD");
    write_log(
        ctx,
        &format!(
            "成功 {} 项，失败 {} 项。",
            outcome.succeeded.len(),
            outcome.failed.len()
        ),
        if outcome.failed.is_empty() { "OK" } else { "ERROR" },
    );
    for f in &outcome.failed {
        write_log(ctx, &format!("  失败: {}", f), "ERROR");
    }
    if outcome.restart_needed {
        write_log(
            ctx,
            &format!(
                "需要重启才能彻底生效（{} 项）: {}",
                outcome.restart_items.len(),
                outcome.restart_items.join(", ")
            ),
            "WARN",
        );
    }
    write_role_progress(
        ctx,
        "done",
        names.len(),
        names.len(),
        "",
        &outcome.succeeded,
        &outcome.failed,
        &outcome.restart_items,
        outcome.restart_needed,
        "",
    );
    outcome.ok = outcome.failed.is_empty();
    outcome
}
