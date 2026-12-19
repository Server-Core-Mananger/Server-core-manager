//! 老版本工具箱（对应 gui\Run-GuiReadyLegacy.ps1 与 lib\GuiReady.Legacy.ps1）
//!
//! 只读模式（runner 原有）：
//!   quick / prereq / asset / tune
//! 写操作（lib 能力，供动作层调用，均支持 DryRun）：
//!   legacy-hostname / legacy-timezone / legacy-rdp / legacy-winrm /
//!   legacy-prereq / legacy-tune / legacy-fw-port
//!
//! 读一律走 WMI（COM）/ 注册表 / 系统自带工具（tzutil / bcdedit / powercfg / sc / netsh），
//! 不依赖 PowerShell 与 2019+ 模块。

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use chrono::{Duration as ChronoDuration, NaiveDate, NaiveDateTime};
use regex::Regex;
use serde_json::{json, Value};
use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_SET_VALUE};
use winreg::RegKey;

use scm_sys::process::run;
use scm_sys::time::LocalDateTime;
use scm_sys::{is_admin, to_wide};

use crate::ctx::{
    arg_bool, arg_i64, arg_str, ensure_dir, now_roundtrip, Ctx,
};

// ---------------------------------------------------------------- 入口与封套

pub fn handle(mode: &str, args: &Value, ctx: &Ctx) -> Option<Value> {
    let lower = mode.to_ascii_lowercase();
    match lower.as_str() {
        "quick" => Some(ok_envelope(mode, quick_mode())),
        "prereq" => Some(ok_envelope(mode, prereq_mode())),
        "asset" => Some(ok_envelope(mode, asset_mode())),
        "tune" => Some(ok_envelope(mode, tune_mode())),
        "legacy-hostname" => Some(write_result(mode, legacy_hostname(args, ctx))),
        "legacy-timezone" => Some(write_result(mode, legacy_timezone(args, ctx))),
        "legacy-rdp" => Some(write_result(mode, legacy_rdp(args, ctx))),
        "legacy-winrm" => Some(write_result(mode, legacy_winrm(args, ctx))),
        "legacy-fw-port" => Some(legacy_fw_port(mode, args, ctx)),
        "legacy-prereq" => Some(write_result(mode, legacy_prereq_install(args, ctx))),
        "legacy-tune" => Some(write_result(mode, legacy_tune(args, ctx))),
        _ => Some(err_envelope(mode, &format!("unknown mode: {}", mode))),
    }
}

fn ok_envelope(mode: &str, (data, items): (Value, Vec<Value>)) -> Value {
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

fn write_result(mode: &str, res: Result<Value, String>) -> Value {
    match res {
        Ok(data) => ok_envelope(mode, (data, Vec::new())),
        Err(e) => err_envelope(mode, &e),
    }
}

fn row(item: &str, value: &str, state: &str, hint: &str, key: &str) -> Value {
    json!({
        "Key": key,
        "Item": item,
        "Value": value,
        "State": state,
        "Hint": hint,
    })
}

fn asset_row(group: &str, item: &str, value: &str) -> Value {
    json!({
        "Group": group,
        "Item": item,
        "Value": value,
    })
}

// ---------------------------------------------------------------- 日志

fn legacy_log_path(ctx: &Ctx) -> PathBuf {
    let now = LocalDateTime::now();
    ctx.logs_dir()
        .join(format!("legacy-{:04}{:02}{:02}.log", now.year, now.month, now.day))
}

fn legacy_log(ctx: &Ctx, msg: &str, level: &str) {
    let now = LocalDateTime::now();
    let dir = ctx.logs_dir();
    let _ = ensure_dir(&dir);
    let path = legacy_log_path(ctx);
    let line = format!(
        "[{:02}:{:02}:{:02}] [{}] {}\r\n",
        now.hour, now.minute, now.second, level, msg
    );
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = f.write_all(line.as_bytes());
    }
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
        VariantClear, VARIANT, VT_ARRAY, VT_BOOL, VT_BSTR, VT_DATE, VT_EMPTY, VT_I1, VT_I2, VT_I4,
        VT_I8, VT_INT, VT_NULL, VT_R4, VT_R8, VT_UI1, VT_UI2, VT_UI4, VT_UI8, VT_UINT, VT_UNKNOWN,
    };

    use scm_sys::to_wide;

    pub type Ptr = *mut c_void;
    pub type BstrPtr = *const u16;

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

    const CIM_STRING: i32 = 8;
    const CIM_BOOLEAN: i32 = 11;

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

    fn var_string(v: &VARIANT) -> String {
        let raw_vt = var_vt(v);
        if raw_vt & VT_ARRAY != 0 {
            return String::new();
        }
        let vt = raw_vt & 0x0FFF;
        unsafe {
            match vt {
                VT_BSTR => bstr_to_string(v.Anonymous.Anonymous.Anonymous.bstrVal),
                VT_DATE => {
                    let d = v.Anonymous.Anonymous.Anonymous.date;
                    ole_date_to_string(d)
                }
                VT_UNKNOWN => String::new(),
                VT_NULL | VT_EMPTY => String::new(),
                _ => match var_i64(v) {
                    Some(n) => n.to_string(),
                    None => {
                        if vt == VT_R4 || vt == VT_R8 {
                            let d = v.Anonymous.Anonymous.Anonymous.dblVal;
                            if d.is_finite() && d != 0.0 {
                                d.to_string()
                            } else {
                                String::new()
                            }
                        } else {
                            String::new()
                        }
                    }
                },
            }
        }
    }

    fn ole_date_to_string(d: f64) -> String {
        if !d.is_finite() {
            return String::new();
        }
        let secs = (d * 86400.0).round() as i64;
        let base = match NaiveDate::from_ymd_opt(1899, 12, 30).and_then(|x| x.and_hms_opt(0, 0, 0))
        {
            Some(b) => b,
            None => return String::new(),
        };
        let dt = base + Duration::seconds(secs);
        dt.format("%Y-%m-%d %H:%M").to_string()
    }

    use chrono::{Duration, NaiveDate};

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

    fn var_string_array(v: &VARIANT) -> Vec<String> {
        let raw_vt = var_vt(v);
        if raw_vt & VT_ARRAY == 0 {
            return Vec::new();
        }
        if (raw_vt & 0x0FFF) != VT_BSTR {
            return Vec::new();
        }
        let psa = unsafe { v.Anonymous.Anonymous.Anonymous.parray };
        if psa.is_null() {
            return Vec::new();
        }
        let mut out = Vec::new();
        unsafe {
            let mut lb: i32 = 0;
            let mut ub: i32 = 0;
            if SafeArrayGetLBound(psa, 1, &mut lb) < 0 || SafeArrayGetUBound(psa, 1, &mut ub) < 0 {
                return Vec::new();
            }
            let mut data: *mut c_void = std::ptr::null_mut();
            if SafeArrayAccessData(psa, &mut data) >= 0 && !data.is_null() {
                let arr = data as *const BstrPtr;
                let count = (ub - lb + 1).max(0) as usize;
                for i in 0..count {
                    out.push(bstr_to_string(*arr.add(i)));
                }
                SafeArrayUnaccessData(psa);
            }
        }
        out
    }

    fn set_bstr(v: &mut VARIANT, s: &str) {
        let w = to_wide(s);
        unsafe {
            v.Anonymous.Anonymous.vt = VT_BSTR;
            v.Anonymous.Anonymous.Anonymous.bstrVal = SysAllocString(w.as_ptr());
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

        pub fn get_object(&self, path: &str) -> Result<WmiObj, String> {
            let b = Bstr::new(path);
            let mut obj: Ptr = std::ptr::null_mut();
            let hr = unsafe {
                let f: unsafe extern "system" fn(
                    Ptr,
                    BstrPtr,
                    i32,
                    Ptr,
                    *mut Ptr,
                    *mut Ptr,
                ) -> i32 = func_at(self.services, 6);
                f(
                    self.services,
                    b.0,
                    0,
                    std::ptr::null_mut(),
                    &mut obj,
                    std::ptr::null_mut(),
                )
            };
            if hr < 0 || obj.is_null() {
                return Err(format!("WMI 对象不存在（0x{:08X}）：{}", hr as u32, path));
            }
            Ok(WmiObj { ptr: obj })
        }

        pub fn put_instance(&self, obj: &WmiObj) -> Result<(), String> {
            let hr = unsafe {
                let f: unsafe extern "system" fn(Ptr, Ptr, i32, Ptr, *mut Ptr) -> i32 =
                    func_at(self.services, 14);
                f(
                    self.services,
                    obj.ptr,
                    3,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            if hr < 0 {
                Err(format!("保存 WMI 实例失败（0x{:08X}）", hr as u32))
            } else {
                Ok(())
            }
        }

        pub fn delete_instance(&self, path: &str) -> Result<(), String> {
            let b = Bstr::new(path);
            let hr = unsafe {
                let f: unsafe extern "system" fn(Ptr, BstrPtr, i32, Ptr, *mut Ptr) -> i32 =
                    func_at(self.services, 16);
                f(
                    self.services,
                    b.0,
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            if hr < 0 {
                Err(format!("删除 WMI 实例失败（0x{:08X}）", hr as u32))
            } else {
                Ok(())
            }
        }

        pub fn exec_method_str(
            &self,
            class_name: &str,
            object_path: &str,
            method: &str,
            params: &[(&str, &str)],
        ) -> Result<MethodOut, String> {
            let class_obj = self.get_object(class_name)?;
            let mut in_inst: Ptr = std::ptr::null_mut();
            if !params.is_empty() {
                let mw = to_wide(method);
                let mut in_sig: Ptr = std::ptr::null_mut();
                let mut out_sig: Ptr = std::ptr::null_mut();
                let hr = unsafe {
                    let f: unsafe extern "system" fn(
                        Ptr,
                        *const u16,
                        i32,
                        *mut Ptr,
                        *mut Ptr,
                    ) -> i32 = func_at(class_obj.ptr, 19);
                    f(
                        class_obj.ptr,
                        mw.as_ptr(),
                        0,
                        &mut in_sig,
                        &mut out_sig,
                    )
                };
                let _in_sig_guard = ComPtr(in_sig);
                let _out_sig_guard = ComPtr(out_sig);
                if hr < 0 || in_sig.is_null() {
                    return Err(format!(
                        "无法读取 WMI 方法 {} 的参数定义（0x{:08X}）",
                        method, hr as u32
                    ));
                }
                let hr = unsafe {
                    let f: unsafe extern "system" fn(Ptr, i32, *mut Ptr) -> i32 =
                        func_at(in_sig, 15);
                    f(in_sig, 0, &mut in_inst)
                };
                if hr < 0 || in_inst.is_null() {
                    return Err(format!(
                        "无法创建 WMI 方法 {} 的输入参数（0x{:08X}）",
                        method, hr as u32
                    ));
                }
            }
            let in_inst_guard = ComPtr(in_inst);
            for (name, value) in params {
                let mut var = Var::empty();
                set_bstr(&mut var.0, value);
                let nw = to_wide(name);
                let hr = unsafe {
                    let f: unsafe extern "system" fn(Ptr, *const u16, i32, *mut VARIANT, i32) -> i32 =
                        func_at(in_inst_guard.0, 5);
                    f(in_inst_guard.0, nw.as_ptr(), 0, &mut var.0, CIM_STRING)
                };
                if hr < 0 {
                    return Err(format!(
                        "设置 WMI 方法参数 {} 失败（0x{:08X}）",
                        name, hr as u32
                    ));
                }
            }
            let path = Bstr::new(if object_path.is_empty() {
                class_name
            } else {
                object_path
            });
            let method_b = Bstr::new(method);
            let mut out_params: Ptr = std::ptr::null_mut();
            let hr = unsafe {
                let f: unsafe extern "system" fn(
                    Ptr,
                    BstrPtr,
                    BstrPtr,
                    i32,
                    Ptr,
                    Ptr,
                    *mut Ptr,
                    *mut Ptr,
                ) -> i32 = func_at(self.services, 24);
                f(
                    self.services,
                    path.0,
                    method_b.0,
                    0,
                    std::ptr::null_mut(),
                    in_inst_guard.0,
                    &mut out_params,
                    std::ptr::null_mut(),
                )
            };
            if hr < 0 {
                return Err(format!("调用 WMI 方法 {} 失败（0x{:08X}）", method, hr as u32));
            }
            Ok(MethodOut {
                obj: if out_params.is_null() {
                    None
                } else {
                    Some(WmiObj { ptr: out_params })
                },
            })
        }
    }

    pub struct MethodOut {
        obj: Option<WmiObj>,
    }

    impl MethodOut {
        pub fn return_value(&self) -> i64 {
            match &self.obj {
                Some(o) => o.get_i64("ReturnValue").unwrap_or(0),
                None => 0,
            }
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

        pub fn get_string_array(&self, name: &str) -> Vec<String> {
            match self.get_var(name) {
                Some(v) => var_string_array(&v.0),
                None => Vec::new(),
            }
        }

        pub fn get_i64(&self, name: &str) -> Option<i64> {
            let v = self.get_var(name)?;
            var_i64(&v.0)
        }

        pub fn get_u64(&self, name: &str) -> Option<u64> {
            let var = self.get_var(name)?;
            let v = &var.0;
            let vt = var_vt(v) & 0x0FFF;
            unsafe {
                match vt {
                    VT_UI8 => Some(v.Anonymous.Anonymous.Anonymous.ullVal),
                    VT_I8 => {
                        let x = v.Anonymous.Anonymous.Anonymous.llVal;
                        if x >= 0 {
                            Some(x as u64)
                        } else {
                            None
                        }
                    }
                    VT_UI4 => Some(v.Anonymous.Anonymous.Anonymous.ulVal as u64),
                    VT_I4 => {
                        let x = v.Anonymous.Anonymous.Anonymous.lVal;
                        if x >= 0 {
                            Some(x as u64)
                        } else {
                            None
                        }
                    }
                    VT_BSTR => {
                        let s = bstr_to_string(v.Anonymous.Anonymous.Anonymous.bstrVal);
                        s.trim().parse::<u64>().ok()
                    }
                    _ => var_i64(v).and_then(|x| if x >= 0 { Some(x as u64) } else { None }),
                }
            }
        }

        pub fn get_bool(&self, name: &str) -> Option<bool> {
            let v = self.get_var(name)?;
            let vt = var_vt(&v.0) & 0x0FFF;
            if vt == VT_NULL || vt == VT_EMPTY {
                return None;
            }
            Some(var_to_bool(&v.0))
        }

        pub fn put_bool(&self, name: &str, value: bool) -> Result<(), String> {
            let mut var = Var::empty();
            var.0.Anonymous.Anonymous.vt = VT_BOOL;
            var.0.Anonymous.Anonymous.Anonymous.boolVal = if value { -1 } else { 0 };
            let nw = to_wide(name);
            let hr = unsafe {
                let f: unsafe extern "system" fn(
                    Ptr,
                    *const u16,
                    i32,
                    *mut VARIANT,
                    i32,
                ) -> i32 = func_at(self.ptr, 5);
                f(self.ptr, nw.as_ptr(), 0, &mut var.0, CIM_BOOLEAN)
            };
            if hr < 0 {
                Err(format!("设置 WMI 属性 {} 失败（0x{:08X}）", name, hr as u32))
            } else {
                Ok(())
            }
        }

        pub fn path(&self) -> String {
            self.get_string("__PATH")
        }
    }
}

use wmi::{Wmi, WmiObj};

// ---------------------------------------------------------------- 注册表小工具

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

#[derive(Clone)]
enum RegVal {
    S(String),
    D(u32),
    Q(u64),
    Other,
}

fn reg_get(path: &str, name: &str) -> Option<RegVal> {
    let hk = RegKey::predef(HKEY_LOCAL_MACHINE);
    let key = hk.open_subkey(path).ok()?;
    let raw = key.get_raw_value(name).ok()?;
    let bytes = raw.bytes;
    Some(match raw.vtype {
        winreg::enums::REG_SZ | winreg::enums::REG_EXPAND_SZ => {
            RegVal::S(decode_reg_utf16(&bytes))
        }
        winreg::enums::REG_MULTI_SZ => RegVal::S(decode_reg_multi(&bytes)),
        winreg::enums::REG_DWORD => {
            let mut b = [0u8; 4];
            let n = bytes.len().min(4);
            b[..n].copy_from_slice(&bytes[..n]);
            RegVal::D(u32::from_le_bytes(b))
        }
        winreg::enums::REG_QWORD => {
            let mut b = [0u8; 8];
            let n = bytes.len().min(8);
            b[..n].copy_from_slice(&bytes[..n]);
            RegVal::Q(u64::from_le_bytes(b))
        }
        _ => RegVal::Other,
    })
}

fn reg_val_string(v: &RegVal) -> String {
    match v {
        RegVal::S(s) => s.clone(),
        RegVal::D(d) => d.to_string(),
        RegVal::Q(q) => q.to_string(),
        RegVal::Other => String::new(),
    }
}

fn reg_int(path: &str, name: &str) -> Option<i64> {
    match reg_get(path, name)? {
        RegVal::D(d) => Some(d as i64),
        RegVal::Q(q) => Some(q as i64),
        RegVal::S(s) => s.trim().parse::<i64>().ok(),
        RegVal::Other => None,
    }
}

fn reg_string(path: &str, name: &str) -> Option<String> {
    reg_get(path, name).map(|v| reg_val_string(&v))
}

fn reg_key_exists(path: &str) -> bool {
    let hk = RegKey::predef(HKEY_LOCAL_MACHINE);
    hk.open_subkey(path).is_ok()
}

fn reg_set_dword(path: &str, name: &str, value: u32) -> Result<(), String> {
    let hk = RegKey::predef(HKEY_LOCAL_MACHINE);
    let key = hk
        .open_subkey_with_flags(path, KEY_SET_VALUE)
        .map_err(|e| format!("打开注册表失败（{}）：{}", path, e))?;
    key.set_value(name, &value)
        .map_err(|e| format!("写入注册表失败（{}\\{}）：{}", path, name, e))
}

fn reg_set_dword_create(path: &str, name: &str, value: u32) -> Result<(), String> {
    let hk = RegKey::predef(HKEY_LOCAL_MACHINE);
    let (key, _) = hk
        .create_subkey(path)
        .map_err(|e| format!("创建注册表项失败（{}）：{}", path, e))?;
    key.set_value(name, &value)
        .map_err(|e| format!("写入注册表失败（{}\\{}）：{}", path, name, e))
}

// ---------------------------------------------------------------- 通用小工具

fn env_computer_name() -> String {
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
            return String::from_utf16_lossy(&buf[..n as usize]);
        }
    }
    String::new()
}

fn get_legacy_tz() -> String {
    let out = run("tzutil.exe", &["/g"], None, 15000);
    out.stdout.trim().to_string()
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

fn validate_service_state_name(state: u32) -> &'static str {
    match state {
        1 => "Stopped",
        2 => "StartPending",
        3 => "StopPending",
        4 => "Running",
        5 => "ContinuePending",
        6 => "PausePending",
        7 => "Paused",
        _ => "Unknown",
    }
}

fn service_start_type_name(t: u32) -> &'static str {
    match t {
        0 => "Boot",
        1 => "System",
        2 => "Automatic",
        3 => "Manual",
        4 => "Disabled",
        _ => "Unknown",
    }
}

struct SvcInfo {
    status: String,
    start_type: String,
}

/// 相当于 Get-Service -Name <name>（读 Status 与 StartType）
fn service_info(name: &str) -> Option<SvcInfo> {
    use windows_sys::Win32::System::Services::{
        CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceConfigW,
        QueryServiceStatusEx, QUERY_SERVICE_CONFIGW, SC_MANAGER_CONNECT,
        SC_STATUS_PROCESS_INFO, SERVICE_QUERY_CONFIG, SERVICE_QUERY_STATUS,
        SERVICE_STATUS_PROCESS,
    };
    unsafe {
        let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
        if scm == 0 {
            return None;
        }
        let nw = to_wide(name);
        let svc = OpenServiceW(scm, nw.as_ptr(), SERVICE_QUERY_STATUS | SERVICE_QUERY_CONFIG);
        if svc == 0 {
            CloseServiceHandle(scm);
            return None;
        }
        let mut status: SERVICE_STATUS_PROCESS = std::mem::zeroed();
        let mut needed: u32 = 0;
        let mut state = 0u32;
        if QueryServiceStatusEx(
            svc,
            SC_STATUS_PROCESS_INFO,
            &mut status as *mut _ as *mut u8,
            std::mem::size_of::<SERVICE_STATUS_PROCESS>() as u32,
            &mut needed,
        ) != 0
        {
            state = status.dwCurrentState;
        }

        let mut start_type = 999u32;
        let mut cneed: u32 = 0;
        QueryServiceConfigW(svc, std::ptr::null_mut(), 0, &mut cneed);
        if cneed > 0 {
            let words = (cneed as usize + 7) / 8;
            let mut buf = vec![0u64; words];
            let mut cneed2: u32 = 0;
            if QueryServiceConfigW(
                svc,
                buf.as_mut_ptr() as *mut QUERY_SERVICE_CONFIGW,
                (words * 8) as u32,
                &mut cneed2,
            ) != 0
            {
                let cfg = &*(buf.as_ptr() as *const QUERY_SERVICE_CONFIGW);
                start_type = cfg.dwStartType;
            }
        }
        CloseServiceHandle(svc);
        CloseServiceHandle(scm);
        Some(SvcInfo {
            status: validate_service_state_name(state).to_string(),
            start_type: if start_type == 999 {
                String::new()
            } else {
                service_start_type_name(start_type).to_string()
            },
        })
    }
}

fn query_first(w: &Option<Wmi>, wql: &str) -> Option<WmiObj> {
    let w = w.as_ref()?;
    let mut rows = w.query(wql).ok()?;
    if rows.is_empty() {
        None
    } else {
        Some(rows.remove(0))
    }
}

fn query_all(w: &Option<Wmi>, wql: &str) -> Result<Vec<WmiObj>, String> {
    match w.as_ref() {
        Some(w) => w.query(wql),
        None => Err("WMI 不可用".to_string()),
    }
}

fn ps_round(x: f64, digits: i32) -> f64 {
    let factor = 10f64.powi(digits);
    let y = x * factor;
    let fl = y.floor();
    let frac = y - fl;
    let rounded = if (frac - 0.5).abs() < 1e-9 {
        if (fl as i64) % 2 == 0 {
            fl
        } else {
            fl + 1.0
        }
    } else {
        y.round()
    };
    rounded / factor
}

fn fmt_double(v: f64) -> String {
    if (v - v.round()).abs() < 1e-9 {
        format!("{}", v.round() as i64)
    } else {
        format!("{}", v)
    }
}

fn format_legacy_size(bytes: f64) -> String {
    let n = bytes;
    if !n.is_finite() || n <= 0.0 {
        return String::new();
    }
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    if n >= GB {
        format!("{} GB", fmt_double(ps_round(n / GB, 1)))
    } else if n >= MB {
        format!("{} MB", fmt_double(ps_round(n / MB, 0)))
    } else {
        format!("{} KB", fmt_double(ps_round(n / 1024.0, 0)))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Dt {
    y: i32,
    mo: u32,
    d: u32,
    h: u32,
    mi: u32,
    s: u32,
}

fn utc_naive_to_local(utc: NaiveDateTime) -> Option<NaiveDateTime> {
    use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows_sys::Win32::Storage::FileSystem::FileTimeToLocalFileTime;
    use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToFileTime};

    let nd = utc.date();
    let nt = utc.time();
    let st_utc = SYSTEMTIME {
        wYear: chrono::Datelike::year(&nd) as u16,
        wMonth: chrono::Datelike::month(&nd) as u16,
        wDay: chrono::Datelike::day(&nd) as u16,
        wHour: chrono::Timelike::hour(&nt) as u16,
        wMinute: chrono::Timelike::minute(&nt) as u16,
        wSecond: chrono::Timelike::second(&nt) as u16,
        wMilliseconds: 0,
        wDayOfWeek: 0,
    };
    unsafe {
        let mut ft: FILETIME = std::mem::zeroed();
        if SystemTimeToFileTime(&st_utc, &mut ft) == 0 {
            return None;
        }
        let mut lft: FILETIME = std::mem::zeroed();
        if FileTimeToLocalFileTime(&ft, &mut lft) == 0 {
            return None;
        }
        let mut lst: SYSTEMTIME = std::mem::zeroed();
        if FileTimeToSystemTime(&lft, &mut lst) == 0 {
            return None;
        }
        NaiveDate::from_ymd_opt(lst.wYear as i32, lst.wMonth as u32, lst.wDay as u32)?
            .and_hms_opt(lst.wHour as u32, lst.wMinute as u32, lst.wSecond as u32)
    }
}

/// 解析 WMI 的 CIM 日期时间（yyyyMMddHHmmss.ffffff+UUU），也兼容普通日期文本
fn parse_wmi_dt(s: &str) -> Option<Dt> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    let b = t.as_bytes();
    if b.len() >= 14 && b[..14].iter().all(|c| c.is_ascii_digit()) {
        let num = |a: usize, n: usize| -> Option<u32> { t.get(a..a + n)?.parse::<u32>().ok() };
        let y = num(0, 4)? as i32;
        let mo = num(4, 2)?;
        let d = num(6, 2)?;
        let h = num(8, 2)?;
        let mi = num(10, 2)?;
        let se = num(12, 2)?;
        let naive = NaiveDate::from_ymd_opt(y, mo, d)?.and_hms_opt(h, mi, se)?;
        let mut local = naive;
        if b.len() >= 25 && b[14] == b'.' && (b[21] == b'+' || b[21] == b'-') {
            if let Ok(off) = t[22..25].parse::<i64>() {
                let offset = if b[21] == b'-' { -off } else { off };
                let utc = naive - ChronoDuration::minutes(offset);
                if let Some(lt) = utc_naive_to_local(utc) {
                    local = lt;
                }
            }
        }
        return Some(Dt {
            y: chrono::Datelike::year(&local),
            mo: chrono::Datelike::month(&local),
            d: chrono::Datelike::day(&local),
            h: chrono::Timelike::hour(&local),
            mi: chrono::Timelike::minute(&local),
            s: chrono::Timelike::second(&local),
        });
    }
    // 兼容 yyyy-MM-dd[ HH:mm]
    let date_part = t.split(|c: char| c == ' ' || c == 'T').next().unwrap_or("");
    let parts: Vec<i64> = date_part
        .split(|c: char| c == '-' || c == '/' || c == '.')
        .filter_map(|x| x.trim().parse::<i64>().ok())
        .collect();
    if parts.len() >= 3 {
        let (y, mo, d) = (parts[0] as i32, parts[1] as u32, parts[2] as u32);
        if NaiveDate::from_ymd_opt(y, mo, d).is_some() {
            return Some(Dt {
                y,
                mo,
                d,
                h: 0,
                mi: 0,
                s: 0,
            });
        }
    }
    None
}

fn dt_format_minute(d: &Dt) -> String {
    format!("{:04}-{:02}-{:02} {:02}:{:02}", d.y, d.mo, d.d, d.h, d.mi)
}

fn dt_to_naive(d: &Dt) -> Option<NaiveDateTime> {
    NaiveDate::from_ymd_opt(d.y, d.mo, d.d)?.and_hms_opt(d.h, d.mi, d.s)
}

fn uptime_text(boot: &Dt) -> String {
    let b = match dt_to_naive(boot) {
        Some(x) => x,
        None => return String::new(),
    };
    let now = chrono::Local::now().naive_local();
    let secs = (now - b).num_seconds().max(0);
    let days = secs / 86400;
    let hours = (secs % 86400) / 3600;
    let mins = (secs % 3600) / 60;
    format!("{}天{:02}:{:02}", days, hours, mins)
}

fn get_legacy_firewall_state(profile: &str) -> String {
    let base = "SYSTEM\\CurrentControlSet\\Services\\SharedAccess\\Parameters\\FirewallPolicy";
    let path = format!("{}\\{}Profile", base, profile);
    match reg_int(&path, "EnableFirewall") {
        None => "未知".to_string(),
        Some(v) if v == 1 => "启用".to_string(),
        Some(_) => "关闭".to_string(),
    }
}

fn get_legacy_auto_update() -> String {
    let pol = "SOFTWARE\\Policies\\Microsoft\\Windows\\WindowsUpdate\\AU";
    let no_auto = reg_int(pol, "NoAutoUpdate");
    let au = reg_int(
        "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\WindowsUpdate\\Auto Update",
        "AUOptions",
    );
    if no_auto == Some(1) {
        return "已关闭（策略）".to_string();
    }
    let au = match au {
        Some(v) => v,
        None => return "未配置（系统默认）".to_string(),
    };
    match au {
        1 => "已关闭（从不检查）".to_string(),
        2 => "仅通知，由管理员安装".to_string(),
        3 => "自动下载，手动安装".to_string(),
        4 => "自动下载并安装".to_string(),
        other => format!("AUOptions={}", other),
    }
}

fn dep_mode() -> String {
    let out = run("bcdedit.exe", &["/enum", "{current}"], None, 20000);
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"(?i)^\s*nx\s+(\S+)").unwrap());
    for line in out.stdout.lines() {
        if let Some(c) = re.captures(line) {
            if let Some(m) = c.get(1) {
                return m.as_str().to_string();
            }
        }
    }
    String::new()
}

fn power_scheme() -> (String, String) {
    let out = run("powercfg.exe", &["/getactivescheme"], None, 15000);
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12})")
            .unwrap()
    });
    let mut guid = String::new();
    if let Some(c) = re.captures(&out.stdout) {
        if let Some(m) = c.get(1) {
            guid = m.as_str().to_lowercase();
        }
    }
    let name = match guid.as_str() {
        "381b4222-f694-41f0-9685-ff5bb260df2e" => "平衡",
        "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c" => "高性能",
        "a1841308-3541-4fab-bc81-f71556f20b4a" => "节能",
        _ => "",
    };
    let name = if !guid.is_empty() && name.is_empty() {
        "自定义".to_string()
    } else {
        name.to_string()
    };
    (guid, name)
}

// ---------------------------------------------------------------- 视图 1：快速配置

fn quick_mode() -> (Value, Vec<Value>) {
    let mut rows: Vec<Value> = Vec::new();

    let _com = wmi::ComGuard::init();
    let w = Wmi::connect("root\\CIMV2").ok();
    let cs = query_first(&w, "SELECT * FROM Win32_ComputerSystem");

    let mut name = env_computer_name();
    let mut domain = String::new();
    let mut part_of_domain = false;
    if let Some(cso) = &cs {
        let n = cso.get_string("Name");
        if !n.is_empty() {
            name = n;
        }
        domain = cso.get_string("Domain");
        part_of_domain = cso.get_bool("PartOfDomain").unwrap_or(false);
    }
    rows.push(row("计算机名", &name, "Info", "改完需要重启", ""));

    if part_of_domain {
        rows.push(row("成员关系", &format!("域：{}", domain), "OK", "", ""));
    } else {
        rows.push(row(
            "成员关系",
            &format!("工作组：{}", domain),
            "Info",
            "",
            "",
        ));
    }

    let tz = get_legacy_tz();
    let tz = if tz.is_empty() {
        "读取失败".to_string()
    } else {
        tz
    };
    rows.push(row("时区", &tz, "Info", "", ""));

    // ---- 远程桌面
    let ts_path = "SYSTEM\\CurrentControlSet\\Control\\Terminal Server";
    let rdp_path = format!("{}\\WinStations\\RDP-Tcp", ts_path);
    let deny = reg_int(ts_path, "fDenyTSConnections");
    let rdp_on = deny == Some(0);
    rows.push(row(
        "远程桌面",
        if rdp_on { "已允许连接" } else { "已禁止连接" },
        if rdp_on { "OK" } else { "Warn" },
        "",
        "",
    ));

    let nla = reg_int(&rdp_path, "UserAuthentication");
    let nla_text = match nla {
        None => "未读取",
        Some(1) => "已强制（NLA）",
        Some(_) => "未强制（允许旧客户端）",
    };
    rows.push(row(
        "RDP 网络级身份验证",
        nla_text,
        "Info",
        "老客户端连不上时一般是这里",
        "",
    ));

    let port = reg_int(&rdp_path, "PortNumber").unwrap_or(3389);
    rows.push(row(
        "RDP 端口",
        &port.to_string(),
        "Info",
        "改端口后要同步放行防火墙",
        "",
    ));

    // ---- WinRM
    let mut winrm_text = "未安装".to_string();
    let mut winrm_state = "Warn".to_string();
    if let Some(svc) = service_info("WinRM") {
        winrm_text = svc.status.clone();
        if !svc.start_type.is_empty() {
            winrm_text = format!("{} / {}", winrm_text, svc.start_type);
        }
        if svc.status == "Running" {
            winrm_state = "OK".to_string();
        }
    }
    rows.push(row(
        "WinRM 服务",
        &winrm_text,
        &winrm_state,
        "远程 PowerShell 依赖它",
        "",
    ));

    // ---- 防火墙
    let fw_domain = get_legacy_firewall_state("Domain");
    let fw_standard = get_legacy_firewall_state("Standard");
    let fw_public = get_legacy_firewall_state("Public");
    let fw = format!(
        "域 {} / 专用 {} / 公用 {}",
        fw_domain, fw_standard, fw_public
    );
    let fw_on = fw_domain == "启用" || fw_standard == "启用" || fw_public == "启用";
    rows.push(row(
        "防火墙",
        &fw,
        if fw_on { "Warn" } else { "Info" },
        "开着的档位需要放行端口",
        "",
    ));

    // ---- 网络
    let mut ip_text = "未读取".to_string();
    let mut ip_addr = String::new();
    let mut gw_text = String::new();
    let mut adapter_name = String::new();
    let mut dns_text = String::new();
    if let Ok(cfgs) = query_all(&w, "SELECT * FROM Win32_NetworkAdapterConfiguration WHERE IPEnabled=True") {
        if let Some(c) = cfgs.first() {
            let desc = c.get_string("Description");
            if !desc.is_empty() {
                adapter_name = desc;
            }
            let ips = c.get_string_array("IPAddress");
            if let Some(first) = ips.first() {
                ip_addr = first.clone();
            }
            let gws = c.get_string_array("DefaultIPGateway");
            if let Some(first) = gws.first() {
                gw_text = first.clone();
            }
            let dns = c.get_string_array("DNSServerSearchOrder");
            if !dns.is_empty() {
                dns_text = dns.join(",");
            }
            ip_text = ip_addr.clone();
            if !adapter_name.is_empty() {
                ip_text = format!("{}（{}）", ip_text, adapter_name);
            }
        } else {
            ip_text = "没有已启用的网卡".to_string();
        }
    }
    let ip_hint = if !gw_text.is_empty() {
        format!("网关 {}", gw_text)
    } else {
        String::new()
    };
    rows.push(row("IP 地址", &ip_text, "Info", &ip_hint, ""));

    // ---- 自动更新与重启状态
    rows.push(row("自动更新", &get_legacy_auto_update(), "Info", "", ""));

    let pending = test_pending_reboot();
    rows.push(row(
        "待重启",
        if pending { "有挂起的重启" } else { "无" },
        if pending { "Warn" } else { "OK" },
        "装完补丁 / 改完计算机名后需要重启",
        "",
    ));

    let count = rows.len();
    let data = json!({
        "Computer": name,
        "Adapter": adapter_name,
        "Ip": ip_text,
        "IpAddress": ip_addr,
        "Gateway": gw_text,
        "Dns": dns_text,
        "Pending": pending,
        "Rdp": rdp_on,
        "WinRm": winrm_state,
        "Count": count,
    });
    (data, rows)
}

// ---------------------------------------------------------------- 视图 2：运行库与补丁

fn dotnet_text(release: i64) -> String {
    if release <= 0 {
        return String::new();
    }
    const MAP: &[(i64, &str)] = &[
        (533325, ".NET Framework 4.8.1"),
        (533320, ".NET Framework 4.8.1"),
        (528449, ".NET Framework 4.8"),
        (528372, ".NET Framework 4.8"),
        (528209, ".NET Framework 4.8"),
        (528049, ".NET Framework 4.8"),
        (528040, ".NET Framework 4.8"),
        (461814, ".NET Framework 4.7.2"),
        (461808, ".NET Framework 4.7.2"),
        (460805, ".NET Framework 4.7"),
        (460798, ".NET Framework 4.7"),
        (394806, ".NET Framework 4.6.2"),
        (394802, ".NET Framework 4.6.2"),
        (394271, ".NET Framework 4.6.1"),
        (394254, ".NET Framework 4.6.1"),
        (393297, ".NET Framework 4.6"),
        (393295, ".NET Framework 4.6"),
        (379893, ".NET Framework 4.5.2"),
        (378758, ".NET Framework 4.5.1"),
        (378675, ".NET Framework 4.5.1"),
        (378389, ".NET Framework 4.5"),
    ];
    for (rel, ver) in MAP {
        if release >= *rel {
            return ver.to_string();
        }
    }
    format!("低于 4.5（Release {}）", release)
}

struct VcDef {
    ver: &'static str,
    arc: &'static str,
    keys: &'static [&'static str],
}

const VC_DEFS: &[VcDef] = &[
    VcDef {
        ver: "2015-2022",
        arc: "x64",
        keys: &["SOFTWARE\\Microsoft\\VisualStudio\\14.0\\VC\\Runtimes\\x64"],
    },
    VcDef {
        ver: "2015-2022",
        arc: "x86",
        keys: &[
            "SOFTWARE\\WOW6432Node\\Microsoft\\VisualStudio\\14.0\\VC\\Runtimes\\x86",
            "SOFTWARE\\Microsoft\\VisualStudio\\14.0\\VC\\Runtimes\\x86",
        ],
    },
    VcDef {
        ver: "2013",
        arc: "x64",
        keys: &["SOFTWARE\\Microsoft\\VisualStudio\\12.0\\VC\\Runtimes\\x64"],
    },
    VcDef {
        ver: "2013",
        arc: "x86",
        keys: &[
            "SOFTWARE\\WOW6432Node\\Microsoft\\VisualStudio\\12.0\\VC\\Runtimes\\x86",
            "SOFTWARE\\Microsoft\\VisualStudio\\12.0\\VC\\Runtimes\\x86",
        ],
    },
    VcDef {
        ver: "2012",
        arc: "x64",
        keys: &["SOFTWARE\\Microsoft\\VisualStudio\\11.0\\VC\\Runtimes\\x64"],
    },
    VcDef {
        ver: "2012",
        arc: "x86",
        keys: &[
            "SOFTWARE\\WOW6432Node\\Microsoft\\VisualStudio\\11.0\\VC\\Runtimes\\x86",
            "SOFTWARE\\Microsoft\\VisualStudio\\11.0\\VC\\Runtimes\\x86",
        ],
    },
    VcDef {
        ver: "2010",
        arc: "x64",
        keys: &["SOFTWARE\\Microsoft\\VisualStudio\\10.0\\VC\\Runtimes\\x64"],
    },
    VcDef {
        ver: "2010",
        arc: "x86",
        keys: &[
            "SOFTWARE\\WOW6432Node\\Microsoft\\VisualStudio\\10.0\\VC\\Runtimes\\x86",
            "SOFTWARE\\Microsoft\\VisualStudio\\10.0\\VC\\Runtimes\\x86",
        ],
    },
    VcDef {
        ver: "2008",
        arc: "x64",
        keys: &["SOFTWARE\\Microsoft\\VisualStudio\\9.0\\VC\\Runtimes\\x64"],
    },
    VcDef {
        ver: "2008",
        arc: "x86",
        keys: &[
            "SOFTWARE\\WOW6432Node\\Microsoft\\VisualStudio\\9.0\\VC\\Runtimes\\x86",
            "SOFTWARE\\Microsoft\\VisualStudio\\9.0\\VC\\Runtimes\\x86",
        ],
    },
];

struct VcInstalled {
    component: String,
    arch: String,
    version: String,
}

fn vc_runtime() -> Vec<VcInstalled> {
    let mut rows = Vec::new();
    for d in VC_DEFS {
        for k in d.keys {
            let installed = reg_int(k, "Installed");
            if installed != Some(1) {
                continue;
            }
            let ver = reg_string(k, "Version").unwrap_or_default();
            rows.push(VcInstalled {
                component: format!("VC++ {}", d.ver),
                arch: d.arc.to_string(),
                version: ver,
            });
            break;
        }
    }
    rows
}

fn prereq_mode() -> (Value, Vec<Value>) {
    let mut rows: Vec<Value> = Vec::new();

    let _com = wmi::ComGuard::init();
    let w = Wmi::connect("root\\CIMV2").ok();
    let os = query_first(&w, "SELECT * FROM Win32_OperatingSystem");

    // ---- 系统本身
    if let Some(oso) = &os {
        let sp = oso
            .get_i64("ServicePackMajorVersion")
            .map(|v| v.to_string())
            .unwrap_or_default();
        let csd = {
            let s = oso.get_string("CSDVersion");
            if s.trim().is_empty() {
                String::new()
            } else {
                s
            }
        };
        let sp_text = if !csd.is_empty() {
            csd
        } else if !sp.is_empty() && sp != "0" {
            format!("SP{}", sp)
        } else {
            "无".to_string()
        };
        rows.push(row(
            "操作系统",
            &format!(
                "{} · build {}",
                oso.get_string("Caption"),
                oso.get_string("BuildNumber")
            ),
            "Info",
            &format!("Service Pack：{}", sp_text),
            "",
        ));
    }

    // ---- .NET Framework 4.x
    let rel = reg_int("SOFTWARE\\Microsoft\\NET Framework Setup\\NDP\\v4\\Full", "Release")
        .unwrap_or(0);
    let mut dn_text = dotnet_text(rel);
    if dn_text.is_empty() {
        dn_text = "未安装 4.x".to_string();
    }
    let dn_state = if rel >= 528040 {
        "OK"
    } else if rel >= 379893 {
        "Warn"
    } else {
        "Danger"
    };
    rows.push(row(
        ".NET Framework",
        &dn_text,
        dn_state,
        "4.8 以上才稳妥；老系统建议装 4.8",
        "",
    ));

    // ---- .NET 3.5
    let n35_on = reg_int("SOFTWARE\\Microsoft\\NET Framework Setup\\NDP\\v3.5", "Install") == Some(1);
    rows.push(row(
        ".NET Framework 3.5",
        if n35_on { "已安装" } else { "未安装" },
        if n35_on { "OK" } else { "Info" },
        "只有老程序需要，按需装",
        "",
    ));

    // ---- PowerShell / WMF
    let wmf = reg_string(
        "SOFTWARE\\Microsoft\\PowerShell\\3\\PowerShellEngine",
        "PowerShellVersion",
    )
    .unwrap_or_default();
    let wmf = wmf.trim().to_string();
    let mut ps_ver = wmf.clone();
    if ps_ver.is_empty() {
        ps_ver = reg_string(
            "SOFTWARE\\Microsoft\\PowerShell\\1\\PowerShellEngine",
            "PowerShellVersion",
        )
        .unwrap_or_default()
        .trim()
        .to_string();
    }
    let ps_major = ps_ver
        .split('.')
        .next()
        .and_then(|s| s.trim().parse::<i64>().ok())
        .unwrap_or(0);
    let ps_state = if ps_major >= 5 { "OK" } else { "Warn" };
    rows.push(row(
        "PowerShell",
        &ps_ver,
        ps_state,
        "WMF 5.1 = PowerShell 5.1",
        "",
    ));

    if !wmf.is_empty() {
        rows.push(row("WMF 引擎版本", &wmf, "Info", "", ""));
    }

    // ---- VC++ 运行时
    let vc = vc_runtime();
    if vc.is_empty() {
        rows.push(row(
            "VC++ 运行时",
            "未检测到任何版本",
            "Warn",
            "很多安装包和老软件依赖它",
            "",
        ));
    } else {
        let mut order: Vec<String> = Vec::new();
        let mut groups: HashMap<String, Vec<String>> = HashMap::new();
        for item in &vc {
            if !groups.contains_key(&item.component) {
                order.push(item.component.clone());
            }
            groups
                .entry(item.component.clone())
                .or_default()
                .push(format!("{} {}", item.arch, item.version));
        }
        for name in &order {
            let vers = groups.get(name).cloned().unwrap_or_default();
            rows.push(row(name, &vers.join(" / "), "OK", "", ""));
        }
        let has_new = vc.iter().any(|x| x.component.starts_with("VC++ 2015-2022"));
        if !has_new {
            rows.push(row(
                "VC++ 2015-2022",
                "未安装",
                "Warn",
                "建议补装 x64/x86 运行库",
                "",
            ));
        }
    }

    // ---- 待重启
    let pending = test_pending_reboot();
    rows.push(row(
        "待重启",
        if pending { "有挂起的重启" } else { "无" },
        if pending { "Warn" } else { "OK" },
        "装运行库 / 补丁后需要重启",
        "",
    ));

    let count = rows.len();
    let data = json!({
        "DotNetRelease": rel,
        "DotNetText": dn_text,
        "PowerShell": ps_ver,
        "Pending": pending,
        "Count": count,
    });
    (data, rows)
}

// ---------------------------------------------------------------- 视图 3：系统信息与资产

fn hotfix_info(w: &Option<Wmi>) -> (usize, String) {
    let objs = match query_all(
        w,
        "SELECT HotFixID, InstalledOn FROM Win32_QuickFixEngineering",
    ) {
        Ok(v) => v,
        Err(_) => return (0, String::new()),
    };
    let mut list: Vec<(Option<Dt>, String)> = Vec::new();
    for o in &objs {
        let id = o.get_string("HotFixID").trim().to_string();
        let dt = parse_wmi_dt(&o.get_string("InstalledOn"));
        list.push((dt, id));
    }
    let count = list.len();
    list.sort_by(|a, b| match (a.0, b.0) {
        (Some(x), Some(y)) => y.cmp(&x),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    });
    let latest = list
        .iter()
        .map(|x| x.1.clone())
        .find(|x| !x.is_empty())
        .unwrap_or_default();
    (count, latest)
}

fn activation_text(w: &Option<Wmi>) -> String {
    let w = match w {
        Some(w) => w,
        None => return "读取失败（部分老系统不支持）".to_string(),
    };
    let objs = match w.query(
        "SELECT LicenseStatus, PartialProductKey FROM SoftwareLicensingProduct WHERE PartialProductKey IS NOT NULL",
    ) {
        Ok(v) => v,
        Err(_) => return "读取失败（部分老系统不支持）".to_string(),
    };
    let lic = objs
        .iter()
        .find(|o| !o.get_string("PartialProductKey").is_empty());
    match lic {
        None => "未读取".to_string(),
        Some(o) => {
            let st = o.get_i64("LicenseStatus").unwrap_or(0);
            let base = match st {
                0 => "未授权".to_string(),
                1 => "已激活".to_string(),
                2 => "宽限期".to_string(),
                3 => "额外宽限期".to_string(),
                4 => "非正版".to_string(),
                5 => "未激活".to_string(),
                6 => "不可用".to_string(),
                other => format!("状态 {}", other),
            };
            let key = o.get_string("PartialProductKey");
            if !key.is_empty() {
                format!("{}（{}）", base, key)
            } else {
                base
            }
        }
    }
}

fn asset_mode() -> (Value, Vec<Value>) {
    let mut rows: Vec<Value> = Vec::new();

    let _com = wmi::ComGuard::init();
    let w = Wmi::connect("root\\CIMV2").ok();

    // ---- 操作系统
    if let Some(os) = query_first(&w, "SELECT * FROM Win32_OperatingSystem") {
        rows.push(asset_row("操作系统", "名称", &os.get_string("Caption")));
        rows.push(asset_row("操作系统", "版本", &os.get_string("Version")));
        rows.push(asset_row("操作系统", "Build", &os.get_string("BuildNumber")));
        rows.push(asset_row("操作系统", "架构", &os.get_string("OSArchitecture")));
        if let Some(inst) = parse_wmi_dt(&os.get_string("InstallDate")) {
            rows.push(asset_row(
                "操作系统",
                "安装时间",
                &dt_format_minute(&inst),
            ));
        }
        if let Some(boot) = parse_wmi_dt(&os.get_string("LastBootUpTime")) {
            rows.push(asset_row(
                "操作系统",
                "上次启动",
                &dt_format_minute(&boot),
            ));
            rows.push(asset_row("操作系统", "运行时长", &uptime_text(&boot)));
        }
        rows.push(asset_row(
            "操作系统",
            "OS 序列号",
            &os.get_string("SerialNumber"),
        ));
        rows.push(asset_row("操作系统", "时区", &get_legacy_tz()));
    }

    // ---- 主机
    if let Some(cs) = query_first(&w, "SELECT * FROM Win32_ComputerSystem") {
        rows.push(asset_row("主机", "计算机名", &cs.get_string("Name")));
        rows.push(asset_row("主机", "制造商", &cs.get_string("Manufacturer")));
        rows.push(asset_row("主机", "型号", &cs.get_string("Model")));
        rows.push(asset_row("主机", "域 / 工作组", &cs.get_string("Domain")));
        let mem = cs.get_u64("TotalPhysicalMemory").unwrap_or(0) as f64;
        let cpus = cs
            .get_i64("NumberOfLogicalProcessors")
            .map(|v| v.to_string())
            .unwrap_or_default();
        rows.push(asset_row(
            "主机",
            "物理内存",
            &format!("{}（{} 逻辑处理器）", format_legacy_size(mem), cpus),
        ));
    }

    if let Some(bios) = query_first(&w, "SELECT * FROM Win32_BIOS") {
        rows.push(asset_row(
            "主机",
            "BIOS 序列号",
            &bios.get_string("SerialNumber"),
        ));
        rows.push(asset_row(
            "主机",
            "BIOS 版本",
            &format!(
                "{} {}",
                bios.get_string("Manufacturer"),
                bios.get_string("SMBIOSBIOSVersion")
            ),
        ));
    }

    // ---- 处理器
    if let Ok(cpus) = query_all(&w, "SELECT * FROM Win32_Processor") {
        for cpu in &cpus {
            rows.push(asset_row(
                "处理器",
                &cpu.get_string("Name"),
                &format!(
                    "{} 核 / {} 线程 / {} MHz",
                    cpu.get_i64("NumberOfCores")
                        .map(|v| v.to_string())
                        .unwrap_or_default(),
                    cpu.get_i64("NumberOfLogicalProcessors")
                        .map(|v| v.to_string())
                        .unwrap_or_default(),
                    cpu.get_i64("MaxClockSpeed")
                        .map(|v| v.to_string())
                        .unwrap_or_default()
                ),
            ));
        }
    }

    // ---- 内存
    if let Ok(mems) = query_all(&w, "SELECT * FROM Win32_PhysicalMemory") {
        if !mems.is_empty() {
            let mut total = 0.0f64;
            for m in &mems {
                total += m.get_u64("Capacity").unwrap_or(0) as f64;
            }
            let first = &mems[0];
            rows.push(asset_row(
                "内存",
                &format!("{} 条 · {}", mems.len(), format_legacy_size(total)),
                &format!(
                    "{} MHz / {}",
                    first
                        .get_i64("Speed")
                        .map(|v| v.to_string())
                        .unwrap_or_default(),
                    first.get_string("Manufacturer")
                ),
            ));
        }
    }

    // ---- 物理磁盘
    if let Ok(disks) = query_all(&w, "SELECT * FROM Win32_DiskDrive") {
        for d in &disks {
            let size = d.get_u64("Size").unwrap_or(0) as f64;
            rows.push(asset_row(
                "物理磁盘",
                &d.get_string("Model"),
                &format!(
                    "{} · {}",
                    format_legacy_size(size),
                    d.get_string("InterfaceType")
                ),
            ));
        }
    }

    // ---- 逻辑卷
    if let Ok(vols) = query_all(&w, "SELECT * FROM Win32_LogicalDisk WHERE DriveType=3") {
        for v in &vols {
            let size = v.get_u64("Size").unwrap_or(0) as f64;
            let free = v.get_u64("FreeSpace").unwrap_or(0) as f64;
            let val = format!(
                "{}，可用 {}（{}）",
                format_legacy_size(size),
                format_legacy_size(free),
                v.get_string("FileSystem")
            );
            rows.push(asset_row("逻辑卷", &v.get_string("DeviceID"), &val));
        }
    }

    // ---- 网卡
    if let Ok(nics) = query_all(
        &w,
        "SELECT * FROM Win32_NetworkAdapterConfiguration WHERE IPEnabled=True",
    ) {
        for c in &nics {
            let ip = c.get_string_array("IPAddress").join(", ");
            let dns = c.get_string_array("DNSServerSearchOrder").join(", ");
            let mut val = format!("IP {}", ip);
            if !dns.is_empty() {
                val.push_str(&format!(" · DNS {}", dns));
            }
            val.push_str(&format!(" · MAC {}", c.get_string("MACAddress")));
            rows.push(asset_row("网卡", &c.get_string("Description"), &val));
        }
    }

    // ---- 补丁
    let (hotfix_count, latest) = hotfix_info(&w);
    let hf_val = format!(
        "{} 个{}",
        hotfix_count,
        if latest.is_empty() {
            String::new()
        } else {
            format!("，最近 {}", latest)
        }
    );
    rows.push(asset_row("补丁", "已安装补丁", &hf_val));

    // ---- 授权
    rows.push(asset_row("授权", "激活状态", &activation_text(&w)));

    let count = rows.len();
    (json!({ "Count": count }), rows)
}

// ---------------------------------------------------------------- 视图 4：系统调优

fn tune_mode() -> (Value, Vec<Value>) {
    let mut rows: Vec<Value> = Vec::new();

    // UAC
    let lua = reg_int(
        "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Policies\\System",
        "EnableLUA",
    );
    let uac_on = match lua {
        None => true,
        Some(v) => v == 1,
    };
    rows.push(row(
        "用户账户控制（UAC）",
        if uac_on { "已启用" } else { "已禁用" },
        if uac_on { "OK" } else { "Warn" },
        "关闭后不再弹提权提示，需重启",
        "uac",
    ));

    // DEP
    let dep = dep_mode();
    let dep_text = if dep.is_empty() {
        "未读取（需要管理员权限）".to_string()
    } else {
        match dep.to_lowercase().as_str() {
            "optin" => "OptIn（仅保护系统程序，默认）".to_string(),
            "optout" => "OptOut（保护所有程序）".to_string(),
            "alwayson" => "AlwaysOn（强制开启）".to_string(),
            "alwaysoff" => "AlwaysOff（已关闭）".to_string(),
            _ => dep.clone(),
        }
    };
    rows.push(row(
        "数据执行保护（DEP）",
        &dep_text,
        "Info",
        "改完需重启",
        "dep",
    ));

    // 休眠
    let hib_on = reg_int("SYSTEM\\CurrentControlSet\\Control\\Power", "HibernateEnabled")
        == Some(1);
    rows.push(row(
        "休眠 / 快速启动",
        if hib_on { "已启用" } else { "已关闭" },
        "Info",
        "关闭后 C 盘会多出 hiberfil.sys 的空间",
        "hibernate",
    ));

    // 页面文件
    let _com = wmi::ComGuard::init();
    let w = Wmi::connect("root\\CIMV2").ok();
    let auto = query_first(&w, "SELECT * FROM Win32_ComputerSystem")
        .and_then(|cs| cs.get_bool("AutomaticManagedPagefile"));
    let pf_text = if auto == Some(true) {
        "由系统自动管理".to_string()
    } else {
        let pfs = query_all(&w, "SELECT * FROM Win32_PageFileSetting").unwrap_or_default();
        if pfs.is_empty() {
            "已禁用（没有页面文件）".to_string()
        } else {
            let parts: Vec<String> = pfs
                .iter()
                .map(|pf| {
                    format!(
                        "{} 初始 {} / 最大 {} MB",
                        pf.get_string("Name"),
                        pf.get_i64("InitialSize")
                            .map(|v| v.to_string())
                            .unwrap_or_default(),
                        pf.get_i64("MaximumSize")
                            .map(|v| v.to_string())
                            .unwrap_or_default()
                    )
                })
                .collect();
            parts.join("；")
        }
    };
    rows.push(row(
        "页面文件",
        &pf_text,
        "Info",
        "老机器内存小就别关",
        "pagefile",
    ));

    // 电源计划
    let (ps_guid, ps_name) = power_scheme();
    let ps_text = if !ps_name.is_empty() {
        ps_name.clone()
    } else if !ps_guid.is_empty() {
        ps_guid
    } else {
        "未读取".to_string()
    };
    rows.push(row(
        "电源计划",
        &ps_text,
        "Info",
        "服务器一般用「高性能」",
        "power",
    ));

    // 时间同步
    let (w32_status, w32_start) = match service_info("W32Time") {
        Some(svc) => (svc.status, svc.start_type),
        None => ("未安装".to_string(), String::new()),
    };
    let w32_type = reg_string(
        "SYSTEM\\CurrentControlSet\\Services\\W32Time\\Parameters",
        "Type",
    )
    .unwrap_or_default()
    .trim()
    .to_string();
    let ts_hint = format!(
        "服务 {}{}{}",
        w32_status,
        if !w32_start.is_empty() {
            format!(" / {}", w32_start)
        } else {
            String::new()
        },
        if !w32_type.is_empty() {
            format!("，类型 {}", w32_type)
        } else {
            String::new()
        }
    );
    let w32_running = w32_status == "Running";
    rows.push(row(
        "时间同步（W32Time）",
        if w32_running { "运行中" } else { w32_status.as_str() },
        if w32_running { "OK" } else { "Warn" },
        &ts_hint,
        "timesync",
    ));

    // IPv6
    let dc = reg_int(
        "SYSTEM\\CurrentControlSet\\Services\\Tcpip6\\Parameters",
        "DisabledComponents",
    );
    let ipv6_text = match dc {
        None => "已启用（默认）".to_string(),
        Some(v) => {
            let n = (v as u32) & 0xFFFF_FFFF;
            if n == 0 {
                "已启用".to_string()
            } else if (n & 0xFF) == 0xFF {
                "已禁用（全部禁用）".to_string()
            } else {
                format!("部分禁用（DisabledComponents={}）", n)
            }
        }
    };
    rows.push(row(
        "IPv6",
        &ipv6_text,
        "Info",
        "禁用后需重启网卡或重启系统",
        "ipv6",
    ));

    let count = rows.len();
    let data = json!({
        "Count": count,
        "PowerScheme": ps_name,
    });
    (data, rows)
}

// ================================================================ 写操作

fn require_admin(ctx: &Ctx) -> Result<(), String> {
    if is_admin() {
        return Ok(());
    }
    legacy_log(
        ctx,
        "当前不是管理员权限，该操作无法进行。请用“以管理员身份运行”重开。",
        "ERROR",
    );
    Err("需要管理员权限".to_string())
}

fn combo_bool(args: &Value, key: &str, default: bool) -> bool {
    match args.get(key) {
        None | Some(Value::Null) => default,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64().map(|x| x != 2).unwrap_or(default),
        Some(Value::String(s)) => {
            let t = s.trim().to_ascii_lowercase();
            if t == "true" {
                true
            } else if t == "false" {
                false
            } else if let Ok(n) = t.parse::<i64>() {
                n != 2
            } else {
                default
            }
        }
        _ => default,
    }
}

fn legacy_hostname(args: &Value, ctx: &Ctx) -> Result<Value, String> {
    require_admin(ctx)?;
    let name = arg_str(args, "Name", "").trim().to_string();
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9-]{0,14}$").unwrap());
    if !re.is_match(&name) {
        return Err("计算机名只能是 1–15 个字母 / 数字 / 连字符，且不能以连字符开头".to_string());
    }
    let dry_run = arg_bool(args, "DryRun", false);
    if dry_run {
        let cur = std::env::var("COMPUTERNAME").unwrap_or_default();
        legacy_log(
            ctx,
            &format!("[预览] 计算机名：{} → {}", cur, name),
            "DRY",
        );
        return Ok(json!({ "Ok": true }));
    }

    let _com = wmi::ComGuard::init();
    let w = Wmi::connect("root\\CIMV2")?;
    let cs = w
        .query("SELECT * FROM Win32_ComputerSystem")
        .ok()
        .and_then(|mut v| if v.is_empty() { None } else { Some(v.remove(0)) })
        .ok_or_else(|| "读取 Win32_ComputerSystem 失败".to_string())?;
    let old = cs.get_string("Name");
    if old.eq_ignore_ascii_case(&name) {
        legacy_log(
            ctx,
            &format!("计算机名已经是 {}，无需修改", name),
            "INFO",
        );
        return Ok(json!({ "Ok": true }));
    }
    let path = cs.path();
    let out = w
        .exec_method_str("Win32_ComputerSystem", &path, "Rename", &[("Name", &name)])
        .map_err(|e| e)?;
    let rv = out.return_value();
    if rv != 0 {
        return Err(format!("改计算机名失败，WMI 返回 {}", rv));
    }
    legacy_log(
        ctx,
        &format!("计算机名：{} → {}，重启后生效", old, name),
        "OK",
    );
    Ok(json!({ "Ok": true }))
}

fn legacy_timezone(args: &Value, ctx: &Ctx) -> Result<Value, String> {
    require_admin(ctx)?;
    let zone = arg_str(args, "Zone", "").trim().to_string();
    if zone.is_empty() {
        return Err("时区 Id 不能为空，例如 China Standard Time".to_string());
    }
    let dry_run = arg_bool(args, "DryRun", false);
    if dry_run {
        legacy_log(ctx, &format!("[预览] 时区将设为：{}", zone), "DRY");
        return Ok(json!({ "Ok": true }));
    }
    let before = get_legacy_tz();
    let out = run("tzutil.exe", &["/s", &zone], None, 30000);
    let out_text = out.combined().trim().to_string();
    let after = get_legacy_tz();
    if !after.eq_ignore_ascii_case(&zone) {
        return Err(format!(
            "设置时区失败{}",
            if !out_text.is_empty() {
                format!("：{}", out_text)
            } else {
                "，请确认时区 Id 正确（tzutil /l 可列出）".to_string()
            }
        ));
    }
    legacy_log(ctx, &format!("时区：{} → {}", before, after), "OK");
    Ok(json!({ "Ok": true }))
}

fn legacy_rdp(args: &Value, ctx: &Ctx) -> Result<Value, String> {
    require_admin(ctx)?;
    let enabled = combo_bool(args, "Enable", true);
    let nla = combo_bool(args, "Nla", true);
    let port = arg_i64(args, "Port", 0);

    let ts = "SYSTEM\\CurrentControlSet\\Control\\Terminal Server";
    let rdp = format!("{}\\WinStations\\RDP-Tcp", ts);
    let deny = reg_int(ts, "fDenyTSConnections");
    let nla_now = reg_string(&rdp, "UserAuthentication").unwrap_or_default();
    let port_now = reg_int(&rdp, "PortNumber").unwrap_or(3389);

    legacy_log(
        ctx,
        &format!(
            "当前：允许连接={}  NLA={}  端口={}",
            if deny == Some(0) { "是" } else { "否" },
            nla_now,
            port_now
        ),
        "INFO",
    );

    let dry_run = arg_bool(args, "DryRun", false);
    if dry_run {
        legacy_log(
            ctx,
            &format!(
                "[预览] 将设置：允许连接={}  NLA={}  端口={}",
                if enabled { "是" } else { "否" },
                if nla { "是" } else { "否" },
                if port > 0 {
                    port.to_string()
                } else {
                    "不变".to_string()
                }
            ),
            "DRY",
        );
        return Ok(json!({ "Ok": true }));
    }

    reg_set_dword(
        ts,
        "fDenyTSConnections",
        if enabled { 0 } else { 1 },
    )?;
    reg_set_dword(&rdp, "UserAuthentication", if nla { 1 } else { 0 })?;
    let mut use_port = port_now;
    if port > 0 && port != port_now {
        reg_set_dword(&rdp, "PortNumber", port as u32)?;
        use_port = port;
    }

    if enabled {
        let rule_name = format!("SCM-RemoteDesktop-{}", use_port);
        let name_arg = format!("name={}", rule_name);
        let _ = run(
            "netsh.exe",
            &[
                "advfirewall",
                "firewall",
                "delete",
                "rule",
                &name_arg,
            ],
            None,
            30000,
        );
        let port_arg = format!("localport={}", use_port);
        let r = run(
            "netsh.exe",
            &[
                "advfirewall",
                "firewall",
                "add",
                "rule",
                &name_arg,
                "dir=in",
                "action=allow",
                "protocol=TCP",
                &port_arg,
            ],
            None,
            30000,
        );
        if r.code != Some(0) {
            legacy_log(
                ctx,
                &format!("放行 TCP {} 失败：{}", use_port, r.combined().trim()),
                "WARN",
            );
        } else {
            legacy_log(
                ctx,
                &format!(
                    "已放行防火墙 TCP {}（规则 {}）",
                    use_port, rule_name
                ),
                "OK",
            );
        }
    }

    legacy_log(ctx, "远程桌面设置已写入（立即生效，不需要重启）", "OK");
    if !enabled {
        legacy_log(ctx, "注意：关掉远程桌面后，远程会话无法再建立", "WARN");
    }
    Ok(json!({ "Ok": true }))
}

fn legacy_winrm(args: &Value, ctx: &Ctx) -> Result<Value, String> {
    require_admin(ctx)?;
    let enable = combo_bool(args, "Enable", true);
    let dry_run = arg_bool(args, "DryRun", false);
    if dry_run {
        legacy_log(
            ctx,
            &format!(
                "[预览] WinRM 将{}",
                if enable {
                    "启用（服务自启 + quickconfig）"
                } else {
                    "停止并禁用"
                }
            ),
            "DRY",
        );
        return Ok(json!({ "Ok": true }));
    }
    if enable {
        let r = run(
            "sc.exe",
            &["config", "WinRM", "start=", "auto"],
            None,
            30000,
        );
        if r.code != Some(0) {
            return Err(format!("设置 WinRM 自启失败：{}", r.combined().trim()));
        }
        let r = run("sc.exe", &["start", "WinRM"], None, 60000);
        if r.code != Some(0) && !r.combined().contains("1056") {
            legacy_log(
                ctx,
                &format!(
                    "启动 WinRM 返回 {}：{}",
                    r.code.unwrap_or(-1),
                    r.combined().trim()
                ),
                "WARN",
            );
        }
        let q = run("winrm.exe", &["quickconfig", "-q"], None, 120000);
        if q.code != Some(0) {
            legacy_log(
                ctx,
                &format!(
                    "winrm quickconfig 返回 {}（通常表示已经配置过）：{}",
                    q.code.unwrap_or(-1),
                    q.combined().trim()
                ),
                "WARN",
            );
        }
        match service_info("WinRM") {
            Some(svc) => legacy_log(ctx, &format!("WinRM 现在：{}", svc.status), "OK"),
            None => legacy_log(ctx, "WinRM 服务状态读取失败", "WARN"),
        }
    } else {
        let _ = run("sc.exe", &["stop", "WinRM"], None, 60000);
        let r = run(
            "sc.exe",
            &["config", "WinRM", "start=", "disabled"],
            None,
            30000,
        );
        if r.code != Some(0) {
            return Err(format!("禁用 WinRM 失败：{}", r.combined().trim()));
        }
        legacy_log(ctx, "WinRM 已停止并设为禁用", "OK");
    }
    Ok(json!({ "Ok": true }))
}

fn legacy_fw_port(mode: &str, args: &Value, ctx: &Ctx) -> Value {
    let proto_raw = args
        .get("Protocol")
        .map(|v| match v {
            Value::Number(n) => n.as_i64().map(|x| x.to_string()).unwrap_or_default(),
            Value::String(s) => s.clone(),
            _ => String::new(),
        })
        .unwrap_or_else(|| "TCP".to_string());
    let proto = if proto_raw.trim() == "2" || proto_raw.eq_ignore_ascii_case("udp") {
        "UDP"
    } else {
        "TCP"
    };
    let mut mapped = args.clone();
    if let Value::Object(ref mut m) = mapped {
        m.insert("Protocol".to_string(), json!(proto));
    }
    match crate::sys::firewall::handle("firewall-port", &mapped, ctx) {
        Some(mut v) => {
            if let Value::Object(ref mut m) = v {
                m.insert("Mode".to_string(), json!(mode));
            }
            v
        }
        None => err_envelope(mode, "防火墙模块不可用"),
    }
}

struct PrereqPlan {
    id: &'static str,
    name: &'static str,
    url: &'static str,
}

const PREREQ_PLANS: &[PrereqPlan] = &[
    PrereqPlan {
        id: "dotnet48",
        name: ".NET Framework 4.8",
        url: "https://go.microsoft.com/fwlink/?LinkId=2088631",
    },
    PrereqPlan {
        id: "wmf51",
        name: "Windows Management Framework 5.1",
        url: "https://go.microsoft.com/fwlink/?linkid=839516",
    },
    PrereqPlan {
        id: "vcpp",
        name: "VC++ 2015-2019 运行库",
        url: "https://aka.ms/vs/16/release/vc_redist.x64.exe",
    },
];

fn prereq_component(args: &Value) -> Result<&'static str, String> {
    match args.get("Component") {
        Some(Value::Number(n)) => {
            let i = n.as_i64().unwrap_or(1);
            Ok(match i {
                2 => "wmf51",
                3 => "vcpp",
                _ => "dotnet48",
            })
        }
        Some(Value::String(s)) => {
            let t = s.trim().to_ascii_lowercase();
            match t.as_str() {
                "1" | "dotnet48" => Ok("dotnet48"),
                "2" | "wmf51" => Ok("wmf51"),
                "3" | "vcpp" => Ok("vcpp"),
                _ => Err(format!("不支持的组件：{}", s)),
            }
        }
        _ => Ok("dotnet48"),
    }
}

fn download_file(url: &str, dest: &Path) -> Result<(), String> {
    type UrlDownloadToFileWFn =
        unsafe extern "system" fn(*mut std::ffi::c_void, *const u16, *const u16, u32, *mut std::ffi::c_void) -> i32;
    static URLMON: scm_sys::dynamic::Module = scm_sys::dynamic::Module::new("urlmon.dll");
    let f: UrlDownloadToFileWFn = unsafe { scm_sys::dynamic::sym_as(&URLMON, "URLDownloadToFileW") }
        .ok_or_else(|| "系统缺少 urlmon.dll".to_string())?;
    let url_w = to_wide(url);
    let file_str = dest.to_string_lossy().into_owned();
    let file_w = to_wide(&file_str);
    let hr = unsafe {
        f(
            std::ptr::null_mut(),
            url_w.as_ptr(),
            file_w.as_ptr(),
            0,
            std::ptr::null_mut(),
        )
    };
    if hr < 0 {
        return Err(format!("HRESULT 0x{:08X}", hr as u32));
    }
    Ok(())
}

fn extract_msu_from_zip(zip_path: &Path, out_dir: &Path) -> Result<PathBuf, String> {
    let file = std::fs::File::open(zip_path).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(out_dir).map_err(|e| e.to_string())?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().replace('/', "\\");
        let rel = name.trim_start_matches('\\').to_string();
        if rel.is_empty() || rel.contains("..") || rel.contains(':') {
            continue;
        }
        let dest = out_dir.join(&rel);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut f = std::fs::File::create(&dest).map_err(|e| e.to_string())?;
        std::io::copy(&mut entry, &mut f).map_err(|e| e.to_string())?;
    }
    // 递归找第一个 .msu（按路径排序，保证确定性）
    fn find_msu(dir: &Path, out: &mut Vec<PathBuf>) {
        if let Ok(rd) = std::fs::read_dir(dir) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    find_msu(&p, out);
                } else if p
                    .extension()
                    .map(|x| x.to_string_lossy().eq_ignore_ascii_case("msu"))
                    .unwrap_or(false)
                {
                    out.push(p);
                }
            }
        }
    }
    let mut found = Vec::new();
    find_msu(out_dir, &mut found);
    found.sort();
    found
        .into_iter()
        .next()
        .ok_or_else(|| "WMF 压缩包里没有找到 .msu，请手动安装".to_string())
}

fn legacy_prereq_install(args: &Value, ctx: &Ctx) -> Result<Value, String> {
    require_admin(ctx)?;
    let component = prereq_component(args)?;
    let plan = PREREQ_PLANS
        .iter()
        .find(|p| p.id == component)
        .ok_or_else(|| format!("不支持的组件：{}", component))?;

    let dir = std::env::temp_dir().join("scm-legacy");
    if !dir.exists() {
        let _ = std::fs::create_dir_all(&dir);
    }

    if arg_bool(args, "DryRun", false) {
        legacy_log(
            ctx,
            &format!("[预览] 将下载并静默安装：{}（{}）", plan.name, plan.url),
            "DRY",
        );
        return Ok(json!({ "Ok": true }));
    }

    let _com = wmi::ComGuard::init();
    let w = Wmi::connect("root\\CIMV2").ok();
    let build = query_first(&w, "SELECT * FROM Win32_OperatingSystem")
        .and_then(|os| os.get_i64("BuildNumber"))
        .unwrap_or(0);

    if component == "wmf51" && build > 7601 {
        legacy_log(
            ctx,
            &format!(
                "当前系统 build {} 不是 2008 R2：WMF 5.1 请用对应版本的系统补丁包手动安装",
                build
            ),
            "WARN",
        );
        legacy_log(
            ctx,
            "官方入口：https://learn.microsoft.com/powershell/scripting/windows-powershell/wmf/setup/install-configure",
            "INFO",
        );
        return Ok(json!({ "Ok": true }));
    }

    let ext = if component == "wmf51" { ".bin" } else { ".exe" };
    let file = dir.join(format!("{}{}", component, ext));
    if file.exists() {
        let _ = std::fs::remove_file(&file);
    }

    legacy_log(ctx, &format!("下载：{}", plan.url), "STEP");
    if let Err(e) = download_file(plan.url, &file) {
        return Err(format!(
            "下载失败：{}。可以在服务器上手动下载：{}",
            e, plan.url
        ));
    }
    if !file.exists() {
        return Err("下载没有产生文件，请检查网络或代理".to_string());
    }
    let size = std::fs::metadata(&file).map(|m| m.len()).unwrap_or(0);
    if size < 102400 {
        return Err(format!(
            "下载到的文件只有 {} 字节，可能是错误页：{}",
            size, plan.url
        ));
    }
    legacy_log(
        ctx,
        &format!(
            "已下载 {}：{}",
            format_legacy_size(size as f64),
            file.to_string_lossy()
        ),
        "OK",
    );

    let mut reboot = false;
    if component == "wmf51" {
        let is_zip = {
            let bytes = std::fs::read(&file).unwrap_or_default();
            bytes.len() > 2 && bytes[0] == 0x50 && bytes[1] == 0x4B
        };
        let code: i32;
        if is_zip {
            let unzip = dir.join("wmf51");
            if unzip.exists() {
                let _ = std::fs::remove_dir_all(&unzip);
            }
            let msu = extract_msu_from_zip(&file, &unzip)?;
            let msu_name = msu
                .file_name()
                .map(|x| x.to_string_lossy().into_owned())
                .unwrap_or_default();
            legacy_log(
                ctx,
                &format!("安装 {}（静默，可能几分钟）…", msu_name),
                "STEP",
            );
            let msu_s = msu.to_string_lossy().into_owned();
            let r = run("wusa.exe", &[&msu_s, "/quiet", "/norestart"], None, 0);
            code = r.code.unwrap_or(-1);
        } else {
            legacy_log(ctx, "安装 WMF 5.1（静默）…", "STEP");
            let file_s = file.to_string_lossy().into_owned();
            let r = run("wusa.exe", &[&file_s, "/quiet", "/norestart"], None, 0);
            code = r.code.unwrap_or(-1);
        }
        if code == 3010 || code == 2359302 {
            reboot = true;
        } else if code != 0 {
            return Err(format!(
                "WMF 安装返回 {}，请手动运行下载到的安装包",
                code
            ));
        }
    } else if component == "dotnet48" {
        legacy_log(ctx, "安装 .NET Framework 4.8（静默，几分钟）…", "STEP");
        let file_s = file.to_string_lossy().into_owned();
        let r = run(&file_s, &["/quiet", "/norestart"], None, 0);
        let code = r.code.unwrap_or(-1);
        if code == 3010 {
            reboot = true;
        } else if code != 0 && code != 1641 {
            return Err(format!(
                "安装返回 {}，可以手动运行：{}",
                code,
                file.to_string_lossy()
            ));
        }
    } else {
        legacy_log(ctx, "安装 VC++ 运行库（静默）…", "STEP");
        let file_s = file.to_string_lossy().into_owned();
        let r = run(&file_s, &["/install", "/quiet", "/norestart"], None, 0);
        let code = r.code.unwrap_or(-1);
        if code == 3010 {
            reboot = true;
        } else if code != 0 && code != 1638 {
            return Err(format!(
                "安装返回 {}，可以手动运行：{}",
                code,
                file.to_string_lossy()
            ));
        }
    }

    if reboot {
        legacy_log(
            ctx,
            &format!("{} 已安装，需要重启才能完成", plan.name),
            "OK",
        );
    } else {
        legacy_log(ctx, &format!("{} 安装完成", plan.name), "OK");
    }
    Ok(json!({ "Ok": true }))
}

fn legacy_tune(args: &Value, ctx: &Ctx) -> Result<Value, String> {
    require_admin(ctx)?;
    let raw_key = {
        let k = arg_str(args, "Key", "");
        if !k.trim().is_empty() {
            k.trim().to_string()
        } else {
            match arg_i64(args, "Item", 1) {
                2 => "dep".to_string(),
                3 => "hibernate".to_string(),
                4 => "pagefile".to_string(),
                5 => "power".to_string(),
                6 => "timesync".to_string(),
                7 => "ipv6".to_string(),
                _ => "uac".to_string(),
            }
        }
    };
    let key = raw_key.to_ascii_lowercase();
    let value = arg_str(args, "Value", "").trim().to_ascii_lowercase();
    let dry_run = arg_bool(args, "DryRun", false);
    let preview = "[预览] ";

    match key.as_str() {
        "uac" => {
            let on = value == "on";
            if dry_run {
                legacy_log(
                    ctx,
                    &format!(
                        "{}UAC 将设为：{}",
                        preview,
                        if on { "启用" } else { "禁用" }
                    ),
                    "DRY",
                );
                return Ok(json!({ "Ok": true }));
            }
            reg_set_dword(
                "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Policies\\System",
                "EnableLUA",
                if on { 1 } else { 0 },
            )?;
            legacy_log(
                ctx,
                &format!(
                    "UAC 已设为 {}，重启后生效",
                    if on { "启用" } else { "禁用" }
                ),
                "OK",
            );
        }
        "dep" => {
            let mode = if value == "off" {
                "AlwaysOff"
            } else if value == "on" {
                "AlwaysOn"
            } else {
                "OptIn"
            };
            if dry_run {
                legacy_log(ctx, &format!("{}DEP 将设为：{}", preview, mode), "DRY");
                return Ok(json!({ "Ok": true }));
            }
            let r = run("bcdedit.exe", &["/set", "{current}", "nx", mode], None, 30000);
            if r.code != Some(0) {
                return Err(format!("设置 DEP 失败：{}", r.combined().trim()));
            }
            legacy_log(ctx, &format!("DEP 已设为 {}，重启后生效", mode), "OK");
        }
        "hibernate" => {
            let on = value == "on";
            if dry_run {
                legacy_log(
                    ctx,
                    &format!("{}休眠将{}", preview, if on { "启用" } else { "关闭" }),
                    "DRY",
                );
                return Ok(json!({ "Ok": true }));
            }
            let arg = if on { "on" } else { "off" };
            let r = run("powercfg.exe", &["/hibernate", arg], None, 30000);
            if r.code != Some(0) {
                return Err(format!("设置休眠失败：{}", r.combined().trim()));
            }
            legacy_log(
                ctx,
                &format!("休眠已{}", if on { "启用" } else { "关闭" }),
                "OK",
            );
        }
        "pagefile" => {
            let auto_mode = value == "auto";
            if dry_run {
                legacy_log(
                    ctx,
                    &format!(
                        "{}页面文件将{}",
                        preview,
                        if auto_mode {
                            "交回系统自动管理"
                        } else {
                            "禁用"
                        }
                    ),
                    "DRY",
                );
                return Ok(json!({ "Ok": true }));
            }
            let _com = wmi::ComGuard::init();
            let w = Wmi::connect("root\\CIMV2")?;
            if auto_mode {
                let cs = w
                    .query("SELECT * FROM Win32_ComputerSystem")
                    .ok()
                    .and_then(|mut v| if v.is_empty() { None } else { Some(v.remove(0)) })
                    .ok_or_else(|| "读取 Win32_ComputerSystem 失败".to_string())?;
                cs.put_bool("AutomaticManagedPagefile", true)?;
                w.put_instance(&cs)?;
                legacy_log(ctx, "页面文件已交回系统自动管理（重启后生效）", "OK");
            } else {
                let cs = w
                    .query("SELECT * FROM Win32_ComputerSystem")
                    .ok()
                    .and_then(|mut v| if v.is_empty() { None } else { Some(v.remove(0)) })
                    .ok_or_else(|| "读取 Win32_ComputerSystem 失败".to_string())?;
                cs.put_bool("AutomaticManagedPagefile", false)?;
                w.put_instance(&cs)?;
                if let Ok(pfs) = w.query("SELECT * FROM Win32_PageFileSetting") {
                    for pf in &pfs {
                        let p = pf.path();
                        if !p.is_empty() {
                            let _ = w.delete_instance(&p);
                        }
                    }
                }
                legacy_log(
                    ctx,
                    "页面文件已禁用（重启后生效；内存小的机器不建议关）",
                    "OK",
                );
            }
        }
        "power" => {
            let guid = match value.as_str() {
                "high" => "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c",
                "balanced" => "381b4222-f694-41f0-9685-ff5bb260df2e",
                "saver" => "a1841308-3541-4fab-bc81-f71556f20b4a",
                _ => return Err("电源计划只能是 high / balanced / saver".to_string()),
            };
            if dry_run {
                legacy_log(
                    ctx,
                    &format!("{}电源计划将设为：{}", preview, value),
                    "DRY",
                );
                return Ok(json!({ "Ok": true }));
            }
            let r = run("powercfg.exe", &["/setactive", guid], None, 30000);
            if r.code != Some(0) {
                return Err(format!("切换电源计划失败：{}", r.combined().trim()));
            }
            legacy_log(ctx, &format!("电源计划已切换为 {}", value), "OK");
        }
        "timesync" => {
            let on = value == "on";
            if dry_run {
                legacy_log(
                    ctx,
                    &format!(
                        "{}W32Time 将{}",
                        preview,
                        if on {
                            "启用并立即同步"
                        } else {
                            "停止并设为手动"
                        }
                    ),
                    "DRY",
                );
                return Ok(json!({ "Ok": true }));
            }
            if on {
                let r = run(
                    "sc.exe",
                    &["config", "W32Time", "start=", "auto"],
                    None,
                    30000,
                );
                if r.code != Some(0) {
                    return Err(format!("设置 W32Time 自启失败：{}", r.combined().trim()));
                }
                let _ = run("net.exe", &["start", "w32time"], None, 60000);
                let r = run("w32tm.exe", &["/resync"], None, 60000);
                if r.code != Some(0) {
                    legacy_log(
                        ctx,
                        &format!(
                            "立即同步没有成功（{}），服务已设为自启",
                            r.combined().trim()
                        ),
                        "WARN",
                    );
                } else {
                    legacy_log(ctx, "W32Time 已启用并完成一次同步", "OK");
                }
            } else {
                let _ = run("net.exe", &["stop", "w32time"], None, 60000);
                let r = run(
                    "sc.exe",
                    &["config", "W32Time", "start=", "demand"],
                    None,
                    30000,
                );
                if r.code != Some(0) {
                    return Err(format!("停止 W32Time 失败：{}", r.combined().trim()));
                }
                legacy_log(ctx, "W32Time 已停止并设为手动", "OK");
            }
        }
        "ipv6" => {
            let on = value == "on";
            if dry_run {
                legacy_log(
                    ctx,
                    &format!(
                        "{}IPv6 将{}",
                        preview,
                        if on { "启用" } else { "全部禁用" }
                    ),
                    "DRY",
                );
                return Ok(json!({ "Ok": true }));
            }
            reg_set_dword_create(
                "SYSTEM\\CurrentControlSet\\Services\\Tcpip6\\Parameters",
                "DisabledComponents",
                if on { 0 } else { 255 },
            )?;
            legacy_log(
                ctx,
                &format!("IPv6 已{}，重启后生效", if on { "启用" } else { "禁用" }),
                "OK",
            );
        }
        _ => return Err(format!("不支持的调优项：{}", raw_key)),
    }
    Ok(json!({ "Ok": true }))
}


