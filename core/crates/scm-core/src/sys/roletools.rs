//! Run-GuiReadySys.ps1 子模块：roletools
//!
//! 对应 lib\GuiReady.RoleTools.ps1 + Common.Get-GuiReadySmbShares：
//!   Hyper-V（Hyper-V WMI v2）、IIS（appcmd / applicationHost.config）、
//!   打印（winspool）、SMB 共享（root/Microsoft/Windows/SMB WMI）。
//! 不启动 PowerShell。

use std::collections::HashMap;
use std::ffi::c_void;
use std::path::Path;
use std::time::Duration;

use serde_json::{json, Value};

use crate::ctx::{arg_bool, arg_str, ensure_dir, now_roundtrip, Ctx};
use scm_sys::process::run;
use scm_sys::time::LocalDateTime;
use scm_sys::{is_admin, to_wide};

pub fn handle(mode: &str, args: &Value, ctx: &Ctx) -> Option<Value> {
    match mode {
        "role-tools" => Some(role_tools(mode)),
        "hyperv-list" => Some(hyperv_list(mode, ctx)),
        "hyperv-action" => Some(hyperv_action(mode, args, ctx)),
        "hyperv-snapshot" => Some(hyperv_snapshot(mode, args, ctx)),
        "iis-list" => Some(iis_list(mode, ctx)),
        "iis-action" => Some(iis_action(mode, args, ctx)),
        "print-list" => Some(print_list(mode, ctx)),
        "print-action" => Some(print_action(mode, args, ctx)),
        "share-list" => Some(share_list(mode, ctx)),
        "share-add" => Some(share_add(mode, args, ctx)),
        "share-remove" => Some(share_remove(mode, args, ctx)),
        "share-close" => Some(share_close(mode, args, ctx)),
        _ if mode.starts_with("role-")
            || mode.starts_with("roletools")
            || mode.starts_with("hyperv-")
            || mode.starts_with("iis-")
            || mode.starts_with("print-")
            || mode.starts_with("share-") =>
        {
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

fn write_log(ctx: &Ctx, message: &str, level: &str) {
    let now = LocalDateTime::now();
    let dir = ctx.logs_dir();
    let _ = ensure_dir(&dir);
    let path = dir.join(format!(
        "sys-{:04}{:02}{:02}.log",
        now.year, now.month, now.day
    ));
    let line = format!(
        "[{:02}:{:02}:{:02}] [{}] {}\r\n",
        now.hour, now.minute, now.second, level, message
    );
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        use std::io::Write;
        let _ = f.write_all(line.as_bytes());
    }
}

// ---------------------------------------------------------------- 角色可用性

fn system_root() -> String {
    std::env::var("SystemRoot")
        .or_else(|_| std::env::var("windir"))
        .unwrap_or_else(|_| "C:\\Windows".to_string())
}

fn ps_module_present(name: &str) -> bool {
    let p = format!(
        "{}\\System32\\WindowsPowerShell\\v1.0\\Modules\\{}",
        system_root(),
        name
    );
    Path::new(&p).exists()
}

fn hyperv_available() -> bool {
    ps_module_present("Hyper-V")
}

fn iis_appcmd_path() -> String {
    format!("{}\\System32\\inetsrv\\appcmd.exe", system_root())
}

fn iis_config_path() -> String {
    format!(
        "{}\\System32\\inetsrv\\config\\applicationHost.config",
        system_root()
    )
}

fn iis_available() -> bool {
    Path::new(&iis_appcmd_path()).is_file() || Path::new(&iis_config_path()).is_file()
}

fn print_available() -> bool {
    ps_module_present("PrintManagement")
}

fn smb_available() -> bool {
    ps_module_present("SmbShare")
}

fn role_tools(mode: &str) -> Value {
    let data = json!({
        "HyperV": hyperv_available(),
        "IIS": iis_available(),
        "Print": print_available(),
        "Smb": smb_available(),
    });
    ok_envelope(mode, data, Vec::new())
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
        SafeArrayAccessData, SafeArrayCreateVector, SafeArrayUnaccessData,
    };
    use windows_sys::Win32::System::Variant::{
        VariantClear, VARIANT, VT_ARRAY, VT_BOOL, VT_BSTR, VT_EMPTY, VT_I1, VT_I2, VT_I4, VT_I8,
        VT_INT, VT_NULL, VT_R4, VT_R8, VT_UI1, VT_UI2, VT_UI4, VT_UI8, VT_UINT, VT_UNKNOWN,
        VT_DATE,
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
    const IID_IWBEM_CLASS_OBJECT: GUID =
        guid(0xDC12A681, 0x737F, 0x11CF, [0x88, 0x4D, 0x00, 0xAA, 0x00, 0x4B, 0x2E, 0x24]);

    const CIM_STRING: i32 = 8;
    const CIM_BOOLEAN: i32 = 11;
    const CIM_UINT16: i32 = 18;
    const CIM_REFERENCE: i32 = 102;
    const CIM_FLAG_ARRAY: i32 = 0x2000;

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
        if raw_vt == VT_ARRAY {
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
        use chrono::{Duration as ChronoDuration, NaiveDate};
        if !d.is_finite() {
            return String::new();
        }
        let secs = (d * 86400.0).round() as i64;
        let base = match NaiveDate::from_ymd_opt(1899, 12, 30).and_then(|x| x.and_hms_opt(0, 0, 0))
        {
            Some(b) => b,
            None => return String::new(),
        };
        let dt = base + ChronoDuration::seconds(secs);
        dt.format("%Y-%m-%d %H:%M").to_string()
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

    fn set_bstr(v: &mut VARIANT, s: &str) {
        let w = to_wide(s);
        unsafe {
            v.Anonymous.Anonymous.vt = VT_BSTR;
            v.Anonymous.Anonymous.Anonymous.bstrVal = SysAllocString(w.as_ptr());
        }
    }

    fn set_bstr_array(v: &mut VARIANT, items: &[String]) {
        unsafe {
            let psa = SafeArrayCreateVector(VT_BSTR, 0, items.len() as u32);
            if !psa.is_null() {
                let mut data: *mut c_void = std::ptr::null_mut();
                if SafeArrayAccessData(psa, &mut data) >= 0 && !data.is_null() {
                    let arr = data as *mut BstrPtr;
                    for (i, s) in items.iter().enumerate() {
                        let w = to_wide(s);
                        *arr.add(i) = SysAllocString(w.as_ptr());
                    }
                    SafeArrayUnaccessData(psa);
                }
                v.Anonymous.Anonymous.vt = VT_ARRAY | VT_BSTR;
                v.Anonymous.Anonymous.Anonymous.parray = psa;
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
                let f: unsafe extern "system" fn(Ptr, BstrPtr, BstrPtr, BstrPtr, BstrPtr, i32, BstrPtr, Ptr, *mut Ptr) -> i32 =
                    func_at(locator_guard.0, 3);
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
                return Err(format!("删除 WMI 实例失败（0x{:08X}）", hr as u32));
            }
            Ok(())
        }

        pub fn exec_method(
            &self,
            class_name: &str,
            object_path: &str,
            method: &str,
            params: &[Param],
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
            if !params.is_empty() {
                for p in params {
                    p.put_into(in_inst_guard.0)?;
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

    pub enum Param {
        Str(&'static str, String),
        Ref(&'static str, String),
        U16(&'static str, i64),
        Bool(&'static str, bool),
        StrArray(&'static str, Vec<String>),
    }

    impl Param {
        fn put_into(&self, inst: Ptr) -> Result<(), String> {
            let (name, cim_type) = match self {
                Param::Str(n, _) => (*n, CIM_STRING),
                Param::Ref(n, _) => (*n, CIM_REFERENCE),
                Param::U16(n, _) => (*n, CIM_UINT16),
                Param::Bool(n, _) => (*n, CIM_BOOLEAN),
                Param::StrArray(n, _) => (*n, CIM_STRING | CIM_FLAG_ARRAY),
            };
            let mut var = Var::empty();
            match self {
                Param::Str(_, s) | Param::Ref(_, s) => set_bstr(&mut var.0, s),
                Param::U16(_, v) => {
                    var.0.Anonymous.Anonymous.vt = VT_UI2;
                    var.0.Anonymous.Anonymous.Anonymous.uiVal = *v as u16;
                }
                Param::Bool(_, b) => {
                    var.0.Anonymous.Anonymous.vt = VT_BOOL;
                    var.0.Anonymous.Anonymous.Anonymous.boolVal = if *b { -1 } else { 0 };
                }
                Param::StrArray(_, items) => set_bstr_array(&mut var.0, items),
            }
            let nw = to_wide(name);
            let hr = unsafe {
                let f: unsafe extern "system" fn(Ptr, *const u16, i32, *mut VARIANT, i32) -> i32 =
                    func_at(inst, 5);
                f(inst, nw.as_ptr(), 0, &mut var.0, cim_type)
            };
            if hr < 0 {
                return Err(format!(
                    "设置 WMI 方法参数 {} 失败（0x{:08X}）",
                    name, hr as u32
                ));
            }
            Ok(())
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

        pub fn get_bool(&self, name: &str) -> bool {
            match self.get_var(name) {
                Some(v) => var_to_bool(&v.0),
                None => false,
            }
        }

        pub fn get_obj(&self, name: &str) -> Option<WmiObj> {
            let v = self.get_var(name)?;
            if var_vt(&v.0) & 0x0FFF != VT_UNKNOWN {
                return None;
            }
            let unk = unsafe { v.0.Anonymous.Anonymous.Anonymous.punkVal };
            if unk.is_null() {
                return None;
            }
            let mut out: Ptr = std::ptr::null_mut();
            let hr = unsafe {
                let f: unsafe extern "system" fn(Ptr, *const GUID, *mut Ptr) -> i32 =
                    func_at(unk, 0);
                f(unk, &IID_IWBEM_CLASS_OBJECT, &mut out)
            };
            if hr < 0 || out.is_null() {
                None
            } else {
                Some(WmiObj { ptr: out })
            }
        }

        pub fn path(&self) -> String {
            self.get_string("__PATH")
        }
    }

    pub struct MethodOut {
        obj: Option<WmiObj>,
    }

    impl MethodOut {
        pub fn get_string(&self, name: &str) -> String {
            match &self.obj {
                Some(o) => o.get_string(name),
                None => String::new(),
            }
        }
        pub fn get_i64(&self, name: &str) -> Option<i64> {
            match &self.obj {
                Some(o) => o.get_i64(name),
                None => None,
            }
        }
        pub fn get_obj(&self, name: &str) -> Option<WmiObj> {
            match &self.obj {
                Some(o) => o.get_obj(name),
                None => None,
            }
        }
        pub fn return_value(&self) -> i64 {
            self.get_i64("ReturnValue").unwrap_or(0)
        }
    }
}

use wmi::{Param, Wmi, WmiObj};

// ---------------------------------------------------------------- Hyper-V

fn host_name() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_default()
}

fn vm_state_name(v: i64) -> &'static str {
    match v {
        0 => "Unknown",
        1 => "Other",
        2 => "Running",
        3 => "Off",
        4 => "Stopping",
        5 => "Other",
        6 => "Offline",
        9 => "Paused",
        10 => "Starting",
        11 => "Reset",
        12 => "Saving",
        13 => "Pausing",
        14 => "Resuming",
        15 => "FastSaved",
        16 => "FastSaving",
        32768 => "Paused",
        32769 => "Saved",
        32770 => "Starting",
        32771 => "Running",
        32772 => "Running",
        32773 => "Saving",
        32774 => "Stopping",
        32775 => "Saved",
        32776 => "Pausing",
        32777 => "Resuming",
        32779 => "Saved",
        32780 => "Saving",
        _ => "Other",
    }
}

fn format_uptime(ms: i64) -> String {
    let mut ms = ms;
    if ms < 0 {
        return String::new();
    }
    // 极少数版本 UpTime 以 100ns 为单位
    if ms > 100_000_000_000_000 {
        ms /= 10000;
    }
    let total_minutes = ms / 60000;
    let days = total_minutes / 1440;
    let hours = (total_minutes % 1440) / 60;
    let minutes = total_minutes % 60;
    format!("{}.{:02}:{:02}", days, hours, minutes)
}

fn generation_from_subtype(subtype: &str) -> i64 {
    let s = subtype.trim();
    if let Some(idx) = s.rfind(':') {
        if let Ok(n) = s[idx + 1..].trim().parse::<i64>() {
            return n;
        }
    }
    if s.ends_with("SubType:2") {
        2
    } else {
        1
    }
}

fn format_cim_datetime(s: &str) -> String {
    let t = s.trim();
    if t.is_empty() {
        return String::new();
    }
    if t.len() >= 12 && t.as_bytes()[..12].iter().all(|b| b.is_ascii_digit()) {
        return format!(
            "{}-{}-{} {}:{}",
            &t[0..4],
            &t[4..6],
            &t[6..8],
            &t[8..10],
            &t[10..12]
        );
    }
    // 已经是 yyyy-MM-dd HH:mm 或 ISO
    if t.len() >= 16 {
        return t[..16].replace('T', " ");
    }
    t.to_string()
}

struct VmRow {
    name: String,
    state: String,
    cpu: i64,
    memory_mb: i64,
    uptime: String,
    generation: i64,
    version: String,
}

fn hyperv_connect() -> Result<Wmi, String> {
    Wmi::connect("root\\virtualization\\v2")
}

fn hv_vm_rows(w: &Wmi, ctx: &Ctx) -> Vec<Value> {
    let objs = match w.query("SELECT * FROM Msvm_SummaryInformation") {
        Ok(v) => v,
        Err(e) => {
            write_log(ctx, &format!("读取虚拟机失败：{}", e), "WARN");
            Vec::new()
        }
    };
    // 运行时长优先取 Msvm_ComputerSystem.OnTimeInMilliseconds（明确为毫秒）
    let mut uptime_map: HashMap<String, i64> = HashMap::new();
    if let Ok(vms) = vm_computer_systems(w) {
        for v in vms {
            if let Some(ms) = v.get_i64("OnTimeInMilliseconds") {
                let key = v.get_string("ElementName").to_lowercase();
                if !key.is_empty() {
                    uptime_map.insert(key, ms);
                }
            }
        }
    }
    let mut rows: Vec<VmRow> = Vec::new();
    for o in objs.iter() {
        let mut name = o.get_string("Name");
        if name.is_empty() {
            name = o.get_string("ElementName");
        }
        if name.is_empty() {
            continue;
        }
        let enabled = o.get_i64("EnabledState").unwrap_or(0);
        let cpu = o.get_i64("ProcessorLoad").unwrap_or(0);
        let memory_mb = o.get_i64("MemoryUsage").unwrap_or(0);
        let uptime = match uptime_map.get(&name.to_lowercase()).copied().or_else(|| o.get_i64("UpTime")) {
            Some(ms) => format_uptime(ms),
            None => String::new(),
        };
        let generation = generation_from_subtype(&o.get_string("VirtualSystemSubType"));
        let version = o.get_string("Version");
        rows.push(VmRow {
            name,
            state: vm_state_name(enabled).to_string(),
            cpu,
            memory_mb,
            uptime,
            generation,
            version,
        });
    }
    if rows.is_empty() {
        rows = hv_fallback_vm_rows(w);
    }
    rows.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.name.cmp(&b.name))
    });
    rows.into_iter()
        .map(|r| {
            json!({
                "Name": r.name,
                "State": r.state,
                "CPU": r.cpu,
                "MemoryMB": r.memory_mb,
                "Uptime": r.uptime,
                "Generation": r.generation,
                "Version": r.version,
            })
        })
        .collect()
}

/// SummaryInformation 枚举不可用时，退回 ComputerSystem + SettingData 基本信息
fn hv_fallback_vm_rows(w: &Wmi) -> Vec<VmRow> {
    let vms = match vm_computer_systems(w) {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };
    if vms.is_empty() {
        return Vec::new();
    }
    let mut settings: HashMap<String, (String, i64)> = HashMap::new();
    if let Ok(sds) = w.query("SELECT * FROM Msvm_VirtualSystemSettingData") {
        for s in sds {
            let t = s.get_string("VirtualSystemType");
            if t.eq_ignore_ascii_case("Microsoft:Hyper-V:System:Realized") {
                let guid = s.get_string("VirtualSystemIdentifier");
                if !guid.is_empty() {
                    let version = s.get_string("Version");
                    let generation =
                        generation_from_subtype(&s.get_string("VirtualSystemSubType"));
                    settings.insert(guid.to_lowercase(), (version, generation));
                }
            }
        }
    }
    vms.into_iter()
        .map(|v| {
            let guid = v.get_string("Name");
            let mut name = v.get_string("ElementName");
            if name.is_empty() {
                name = guid.clone();
            }
            let (version, generation) = settings
                .get(&guid.to_lowercase())
                .cloned()
                .unwrap_or((String::new(), 1));
            let uptime = match v.get_i64("OnTimeInMilliseconds") {
                Some(ms) => format_uptime(ms),
                None => String::new(),
            };
            VmRow {
                name,
                state: vm_state_name(v.get_i64("EnabledState").unwrap_or(0)).to_string(),
                cpu: 0,
                memory_mb: 0,
                uptime,
                generation,
                version,
            }
        })
        .collect()
}

fn vm_computer_systems(w: &Wmi) -> Result<Vec<WmiObj>, String> {
    let objs = w.query("SELECT * FROM Msvm_ComputerSystem")?;
    let host = host_name();
    let mut out = Vec::new();
    for o in objs {
        let name = o.get_string("Name");
        let elem = o.get_string("ElementName");
        // 宿主实例的 Name 和 ElementName 都是本机名；虚拟机 Name 是 GUID
        if !host.is_empty()
            && name.eq_ignore_ascii_case(&host)
            && elem.eq_ignore_ascii_case(&host)
        {
            continue;
        }
        out.push(o);
    }
    Ok(out)
}

fn find_vm(w: &Wmi, name: &str) -> Result<WmiObj, String> {
    let vms = vm_computer_systems(w)?;
    for o in vms {
        let elem = o.get_string("ElementName");
        let nm = o.get_string("Name");
        if elem.eq_ignore_ascii_case(name) || nm.eq_ignore_ascii_case(name) {
            return Ok(o);
        }
    }
    Err(format!("找不到虚拟机：{}", name))
}

fn hv_vm_guid_names(w: &Wmi) -> Vec<(String, String)> {
    match vm_computer_systems(w) {
        Ok(vms) => {
            let mut out = Vec::new();
            for o in vms {
                let guid = o.get_string("Name");
                let mut name = o.get_string("ElementName");
                if name.is_empty() {
                    name = guid.clone();
                }
                if !guid.is_empty() {
                    out.push((guid, name));
                }
            }
            out
        }
        Err(_) => Vec::new(),
    }
}

fn snapshot_setting_objects(w: &Wmi) -> Vec<WmiObj> {
    match w.query("SELECT * FROM Msvm_VirtualSystemSettingData") {
        Ok(v) => v
            .into_iter()
            .filter(|o| {
                let t = o.get_string("VirtualSystemType");
                t.eq_ignore_ascii_case("Microsoft:Hyper-V:Snapshot:Realized")
            })
            .collect(),
        Err(_) => Vec::new(),
    }
}

fn hv_snapshots(w: &Wmi, vm_name_filter: &str) -> Vec<Value> {
    let vm_list = hv_vm_guid_names(w);
    if vm_list.is_empty() {
        return Vec::new();
    }
    let mut allowed: HashMap<String, String> = HashMap::new();
    if vm_name_filter.is_empty() {
        for (guid, name) in &vm_list {
            allowed.insert(guid.to_lowercase(), name.clone());
        }
    } else {
        for (guid, name) in &vm_list {
            if name.eq_ignore_ascii_case(vm_name_filter) {
                allowed.insert(guid.to_lowercase(), name.clone());
            }
        }
        if allowed.is_empty() {
            return Vec::new();
        }
    }

    let snaps = snapshot_setting_objects(w);
    let mut inst_ids: Vec<(String, String)> = Vec::new();
    for s in &snaps {
        let inst = s.get_string("InstanceID");
        let name = s.get_string("ElementName");
        if !inst.is_empty() {
            inst_ids.push((inst, name));
        }
    }

    let mut rows: Vec<(String, Value)> = Vec::new();
    for s in &snaps {
        let guid = s.get_string("VirtualSystemIdentifier");
        let vm_name = match allowed.get(&guid.to_lowercase()) {
            Some(n) => n.clone(),
            None => continue,
        };
        let name = s.get_string("ElementName");
        let created_raw = s.get_string("CreationTime");
        let created = format_cim_datetime(&created_raw);
        let parent_raw = s.get_string("Parent");
        let mut parent_name = String::new();
        if !parent_raw.is_empty() {
            for (inst, iname) in &inst_ids {
                if parent_raw.contains(inst.as_str()) {
                    parent_name = iname.clone();
                    break;
                }
            }
        }
        let sort_key = if created_raw.len() >= 14 {
            created_raw[..14].to_string()
        } else {
            created.clone()
        };
        rows.push((
            sort_key,
            json!({
                "Name": name,
                "VM": vm_name,
                "Created": created,
                "Parent": parent_name,
            }),
        ));
    }
    rows.sort_by(|a, b| b.0.cmp(&a.0));
    rows.into_iter().map(|(_, v)| v).collect()
}

fn hyperv_list(mode: &str, ctx: &Ctx) -> Value {
    let available = hyperv_available();
    let mut items = Vec::new();
    let mut snapshots = Vec::new();
    if available {
        let _com = wmi::ComGuard::init();
        match hyperv_connect() {
            Ok(w) => {
                items = hv_vm_rows(&w, ctx);
                snapshots = hv_snapshots(&w, "");
            }
            Err(e) => {
                write_log(ctx, &format!("读取虚拟机失败：{}", e), "WARN");
            }
        }
    }
    let data = json!({
        "Count": items.len(),
        "Snapshots": snapshots,
        "Available": available,
    });
    ok_envelope(mode, data, items)
}

fn hv_rc_text(rc: i64) -> &'static str {
    match rc {
        0 => "成功",
        1 => "不支持",
        2 => "失败",
        3 => "超时",
        4 => "参数无效",
        5 => "状态无效",
        6 => "类型无效",
        4096 => "作业已启动",
        32768 => "失败",
        32769 => "拒绝访问",
        32770 => "不支持",
        32771 => "状态未知",
        32772 => "超时",
        32773 => "参数无效",
        32774 => "系统正在使用",
        32775 => "当前状态不允许该操作",
        32776 => "数据类型不正确",
        32777 => "系统不可用",
        32778 => "内存不足",
        32779 => "文件未找到",
        _ => "未知错误",
    }
}

fn wait_job(w: &Wmi, out: &wmi::MethodOut) -> Result<(), String> {
    let rc = out.return_value();
    if rc == 0 {
        return Ok(());
    }
    if rc != 4096 {
        return Err(format!("操作失败：{}（返回码 {}）", hv_rc_text(rc), rc));
    }
    let mut job_path = out.get_string("Job");
    if job_path.is_empty() {
        if let Some(job_obj) = out.get_obj("Job") {
            job_path = job_obj.path();
        }
    }
    if job_path.is_empty() {
        return Err("异步操作未返回作业对象".to_string());
    }
    let start = std::time::Instant::now();
    loop {
        match w.get_object(&job_path) {
            Ok(job) => {
                let state = job.get_i64("JobState").unwrap_or(0);
                if state == 7 {
                    return Ok(());
                }
                if state >= 8 {
                    let err_code = job.get_i64("ErrorCode").unwrap_or(0);
                    return Err(format!(
                        "Hyper-V 作业失败（JobState={}，错误码={}）",
                        state, err_code
                    ));
                }
            }
            Err(e) => {
                if start.elapsed() > Duration::from_secs(10) {
                    return Err(format!("无法读取 Hyper-V 作业状态：{}", e));
                }
            }
        }
        if start.elapsed() > Duration::from_secs(180) {
            return Err("等待 Hyper-V 作业超时".to_string());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn request_state_change(w: &Wmi, vm_path: &str, state: i64) -> Result<i64, String> {
    let out = w.exec_method(
        "Msvm_ComputerSystem",
        vm_path,
        "RequestStateChange",
        &[Param::U16("RequestedState", state)],
    )?;
    let rc = out.return_value();
    if rc == 0 || rc == 4096 {
        wait_job(w, &out)?;
    }
    Ok(rc)
}

fn hyperv_action(mode: &str, args: &Value, ctx: &Ctx) -> Value {
    let name = arg_str(args, "Name", "");
    let action = arg_str(args, "VmAction", "start");
    let dry_run = arg_bool(args, "DryRun", false);
    let action_l = action.to_ascii_lowercase();
    let allowed = [
        "start",
        "stop",
        "shutdown",
        "save",
        "restart",
        "pause",
        "resume",
    ];
    if !allowed.contains(&action_l.as_str()) {
        return err_envelope(
            mode,
            &format!(
                "VmAction 必须是 start/stop/shutdown/save/restart/pause/resume：{}",
                action
            ),
        );
    }
    if name.is_empty() {
        return err_envelope(mode, "Name 不能为空");
    }
    if !hyperv_available() {
        return err_envelope(mode, "本机没有 Hyper-V（先在「角色与功能」里装 Hyper-V）");
    }
    if !dry_run && !is_admin() {
        return err_envelope(
            mode,
            "当前不是管理员权限，该操作无法进行。请用“以管理员身份运行”重开。",
        );
    }
    let _com = wmi::ComGuard::init();
    let w = match hyperv_connect() {
        Ok(w) => w,
        Err(e) => return err_envelope(mode, &e),
    };
    let vm = match find_vm(&w, &name) {
        Ok(v) => v,
        Err(e) => return err_envelope(mode, &e),
    };
    let state_num = vm.get_i64("EnabledState").unwrap_or(0);
    let state_name = vm_state_name(state_num);
    if dry_run {
        write_log(
            ctx,
            &format!("[预览] 虚拟机 {}（{}）→ {}", name, state_name, action_l),
            "DRY",
        );
        return ok_only(mode);
    }
    let vm_path = vm.path();
    if vm_path.is_empty() {
        return err_envelope(mode, "无法获取虚拟机的 WMI 路径");
    }
    let result: Result<(), String> = match action_l.as_str() {
        "start" => request_state_change(&w, &vm_path, 2).and_then(|rc| {
            if rc == 0 || rc == 4096 {
                Ok(())
            } else {
                Err(format!("操作失败：{}（返回码 {}）", hv_rc_text(rc), rc))
            }
        }),
        "stop" => request_state_change(&w, &vm_path, 3).and_then(|rc| {
            if rc == 0 || rc == 4096 {
                Ok(())
            } else {
                Err(format!("操作失败：{}（返回码 {}）", hv_rc_text(rc), rc))
            }
        }),
        "save" => request_state_change(&w, &vm_path, 32769).and_then(|rc| {
            if rc == 0 || rc == 4096 {
                Ok(())
            } else {
                Err(format!("操作失败：{}（返回码 {}）", hv_rc_text(rc), rc))
            }
        }),
        "restart" => request_state_change(&w, &vm_path, 11).and_then(|rc| {
            if rc == 0 || rc == 4096 {
                Ok(())
            } else {
                Err(format!("操作失败：{}（返回码 {}）", hv_rc_text(rc), rc))
            }
        }),
        "pause" => request_state_change(&w, &vm_path, 32768).and_then(|rc| {
            if rc == 0 || rc == 4096 {
                Ok(())
            } else {
                Err(format!("操作失败：{}（返回码 {}）", hv_rc_text(rc), rc))
            }
        }),
        "resume" => {
            let rc = request_state_change(&w, &vm_path, 2);
            match rc {
                Ok(0) | Ok(4096) => Ok(()),
                Ok(other) => {
                    // 部分版本用 Resuming 请求码
                    match request_state_change(&w, &vm_path, 32777) {
                        Ok(0) | Ok(4096) => Ok(()),
                        Ok(rc2) => Err(format!(
                            "操作失败：{}（返回码 {}）",
                            hv_rc_text(rc2),
                            rc2
                        )),
                        Err(e) => Err(e),
                    }
                    .map_err(|e| {
                        if e.contains("操作失败") {
                            e
                        } else {
                            format!("{}（首次返回码 {}）", e, other)
                        }
                    })
                }
                Err(e) => Err(e),
            }
        }
        "shutdown" => shutdown_vm(&w, &vm.get_string("Name")),
        _ => Err("不支持的虚拟机操作".to_string()),
    };
    if let Err(e) = result {
        return err_envelope(mode, &e);
    }
    std::thread::sleep(Duration::from_millis(600));
    let now_state = find_vm(&w, &name)
        .ok()
        .map(|v| vm_state_name(v.get_i64("EnabledState").unwrap_or(0)).to_string())
        .unwrap_or_else(|| "未知".to_string());
    write_log(
        ctx,
        &format!("虚拟机 {} 现在：{}", name, now_state),
        "OK",
    );
    ok_only(mode)
}

fn shutdown_vm(w: &Wmi, vm_guid: &str) -> Result<(), String> {
    let query = format!(
        "SELECT * FROM Msvm_ShutdownComponent WHERE SystemName='{}'",
        vm_guid.replace('\'', "\\'")
    );
    let comps = match w.query(&query) {
        Ok(c) => c,
        Err(e) => return Err(format!("找不到虚拟机的关闭组件：{}", e)),
    };
    let comp = match comps.first() {
        Some(c) => c,
        None => return Err("找不到虚拟机的关闭组件".to_string()),
    };
    let comp_path = comp.path();
    if comp_path.is_empty() {
        return Err("无法获取关闭组件的 WMI 路径".to_string());
    }
    let out = w.exec_method(
        "Msvm_ShutdownComponent",
        &comp_path,
        "InitiateShutdown",
        &[
            Param::Bool("Force", true),
            Param::Str("Reason", "SCM shutdown".to_string()),
        ],
    )?;
    let rc = out.return_value();
    if rc == 0 || rc == 4096 {
        wait_job(w, &out)?;
        Ok(())
    } else {
        Err(format!("关机失败：{}（返回码 {}）", hv_rc_text(rc), rc))
    }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn snapshot_service_path(w: &Wmi) -> Result<String, String> {
    let objs = w.query("SELECT * FROM Msvm_VirtualSystemSnapshotService")?;
    match objs.first() {
        Some(o) => {
            let p = o.path();
            if p.is_empty() {
                Err("无法获取快照服务的 WMI 路径".to_string())
            } else {
                Ok(p)
            }
        }
        None => Err("找不到 Msvm_VirtualSystemSnapshotService".to_string()),
    }
}

fn hyperv_snapshot(mode: &str, args: &Value, ctx: &Ctx) -> Value {
    let action = arg_str(args, "SnapshotAction", "create");
    let vm_name = arg_str(args, "VmName", "");
    let snap_name = arg_str(args, "SnapshotName", "");
    let dry_run = arg_bool(args, "DryRun", false);
    let action_l = action.to_ascii_lowercase();
    if !["create", "apply", "remove"].contains(&action_l.as_str()) {
        return err_envelope(
            mode,
            &format!("SnapshotAction 必须是 create/apply/remove：{}", action),
        );
    }
    if vm_name.is_empty() {
        return err_envelope(mode, "VmName 不能为空");
    }
    if snap_name.is_empty() {
        return err_envelope(mode, "SnapshotName 不能为空");
    }
    if !hyperv_available() {
        return err_envelope(mode, "本机没有 Hyper-V");
    }
    if dry_run {
        write_log(
            ctx,
            &format!(
                "[预览] 虚拟机 {} 快照「{}」→ {}",
                vm_name, snap_name, action_l
            ),
            "DRY",
        );
        return ok_only(mode);
    }
    if !is_admin() {
        return err_envelope(
            mode,
            "当前不是管理员权限，该操作无法进行。请用“以管理员身份运行”重开。",
        );
    }
    let _com = wmi::ComGuard::init();
    let w = match hyperv_connect() {
        Ok(w) => w,
        Err(e) => return err_envelope(mode, &e),
    };
    let vm = match find_vm(&w, &vm_name) {
        Ok(v) => v,
        Err(e) => return err_envelope(mode, &e),
    };
    let vm_guid = vm.get_string("Name");
    let vm_path = vm.path();
    if vm_path.is_empty() {
        return err_envelope(mode, "无法获取虚拟机的 WMI 路径");
    }
    let svc_path = match snapshot_service_path(&w) {
        Ok(p) => p,
        Err(e) => return err_envelope(mode, &e),
    };
    let result: Result<(), String> = if action_l == "create" {
        let settings = format!(
            "<INSTANCE CLASSNAME=\"Msvm_VirtualSystemSnapshotSettingData\"><PROPERTY NAME=\"ElementName\" TYPE=\"string\"><VALUE>{}</VALUE></PROPERTY></INSTANCE>",
            xml_escape(&snap_name)
        );
        let out = w.exec_method(
            "Msvm_VirtualSystemSnapshotService",
            &svc_path,
            "CreateSnapshot",
            &[
                Param::Ref("AffectedSystem", vm_path.clone()),
                Param::Str("SnapshotSettings", settings),
                Param::U16("SnapshotType", 2),
            ],
        );
        match out {
            Ok(o) => wait_job(&w, &o),
            Err(e) => Err(e),
        }
    } else {
        let snaps = snapshot_setting_objects(&w);
        let mut target: Option<WmiObj> = None;
        for s in snaps {
            let guid = s.get_string("VirtualSystemIdentifier");
            let name = s.get_string("ElementName");
            if guid.eq_ignore_ascii_case(&vm_guid) && name.eq_ignore_ascii_case(&snap_name) {
                target = Some(s);
                break;
            }
        }
        let snap = match target {
            Some(s) => s,
            None => {
                return err_envelope(
                    mode,
                    &format!("找不到快照：{}（虚拟机 {}）", snap_name, vm_name),
                )
            }
        };
        let snap_path = snap.path();
        if snap_path.is_empty() {
            return err_envelope(mode, "无法获取快照的 WMI 路径");
        }
        if action_l == "apply" {
            match w.exec_method(
                "Msvm_VirtualSystemSnapshotService",
                &svc_path,
                "ApplySnapshot",
                &[Param::Ref("Snapshot", snap_path)],
            ) {
                Ok(o) => wait_job(&w, &o),
                Err(e) => Err(e),
            }
        } else {
            match w.exec_method(
                "Msvm_VirtualSystemSnapshotService",
                &svc_path,
                "DestroySnapshot",
                &[Param::Ref("AffectedSnapshot", snap_path)],
            ) {
                Ok(o) => wait_job(&w, &o),
                Err(e) => Err(e),
            }
        }
    };
    if let Err(e) = result {
        return err_envelope(mode, &e);
    }
    write_log(
        ctx,
        &format!("快照「{}」{} 完成", snap_name, action_l),
        "OK",
    );
    ok_only(mode)
}

// ---------------------------------------------------------------- IIS

fn xml_unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

fn parse_xml_attrs(text: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'>'
            && bytes[i] != b'/'
        {
            i += 1;
        }
        if i == start {
            i += 1;
            continue;
        }
        let name = text[start..i].to_ascii_lowercase();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let quote = bytes[i];
        if quote != b'"' && quote != b'\'' {
            continue;
        }
        i += 1;
        let vstart = i;
        while i < bytes.len() && bytes[i] != quote {
            i += 1;
        }
        let val = xml_unescape(&text[vstart..i.min(text.len())]);
        map.insert(name, val);
        if i < bytes.len() {
            i += 1;
        }
    }
    map
}

/// 解析 XML 中指定标签的属性列表（按出现顺序）
fn xml_tag_attrs(xml: &str, tag: &str) -> Vec<(HashMap<String, String>, usize, usize)> {
    let mut out = Vec::new();
    let lower = xml.to_ascii_lowercase();
    let needle = format!("<{}", tag.to_ascii_lowercase());
    let bytes = xml.as_bytes();
    let mut search_from = 0usize;
    while let Some(rel) = lower[search_from..].find(&needle) {
        let start = search_from + rel;
        let name_end = start + needle.len();
        if name_end < bytes.len() {
            let c = bytes[name_end];
            if !(c.is_ascii_whitespace() || c == b'>' || c == b'/') {
                search_from = name_end;
                continue;
            }
        }
        // 找到标签结束的 '>'（跳过引号里的内容）
        let mut i = name_end;
        let mut quote: u8 = 0;
        while i < bytes.len() {
            let c = bytes[i];
            if quote != 0 {
                if c == quote {
                    quote = 0;
                }
            } else if c == b'"' || c == b'\'' {
                quote = c;
            } else if c == b'>' {
                break;
            }
            i += 1;
        }
        let attr_text = &xml[name_end..i.min(xml.len())];
        let attrs = parse_xml_attrs(attr_text);
        out.push((attrs, start, (i + 1).min(xml.len())));
        search_from = (i + 1).max(start + 1);
    }
    out
}

fn attr_get<'a>(attrs: &'a HashMap<String, String>, keys: &[&str]) -> &'a str {
    for k in keys {
        if let Some(v) = attrs.get(*k) {
            return v;
        }
    }
    ""
}

fn format_iis_bindings(raw: &str) -> String {
    let mut parts = Vec::new();
    for token in raw.split(',') {
        let t = token.trim();
        if t.is_empty() {
            continue;
        }
        if let Some(slash) = t.find('/') {
            let proto = &t[..slash];
            let rest = &t[slash + 1..];
            let pieces: Vec<&str> = rest.splitn(3, ':').collect();
            if pieces.len() == 3 {
                let ip = pieces[0];
                let port = pieces[1];
                let host = pieces[2];
                parts.push(format!("{}://{}:{}/{}", proto, ip, port, host));
                continue;
            }
        }
        parts.push(t.to_string());
    }
    parts.join(" ; ")
}

fn iis_runtime_for_pool(pool: &str, config_xml: &str) -> Option<String> {
    let tags = xml_tag_attrs(config_xml, "add");
    for (attrs, _, _) in tags {
        let name = attr_get(&attrs, &["name"]);
        if name.eq_ignore_ascii_case(pool) {
            let rv = attr_get(&attrs, &["managedruntimeversion", "runtimeversion"]);
            if !rv.is_empty() {
                return Some(rv.to_string());
            }
        }
    }
    None
}

fn strip_xml_tag_pretty(xml: &str) -> String {
    xml.trim().trim_start_matches('\u{feff}').to_string()
}

fn iis_list(mode: &str, ctx: &Ctx) -> Value {
    let available = iis_available();
    if !available {
        return ok_envelope(
            mode,
            json!({ "Pools": [], "Available": false }),
            Vec::new(),
        );
    }
    let appcmd = iis_appcmd_path();
    let mut sites: Vec<(String, String, String)> = Vec::new();
    let mut pools: Vec<(String, String, String)> = Vec::new();

    // 站点（appcmd /xml 提供 name / state / bindings）
    let out = run(&appcmd, &["list", "site", "/xml"], None, 30000);
    if out.ok() {
        let xml = strip_xml_tag_pretty(&out.stdout);
        for (attrs, _, _) in xml_tag_attrs(&xml, "SITE") {
            let name = attr_get(&attrs, &["site.name", "name"]).to_string();
            let state = attr_get(&attrs, &["state"]).to_string();
            let bindings = format_iis_bindings(attr_get(&attrs, &["bindings"]));
            sites.push((name, state, bindings));
        }
    } else {
        write_log(
            ctx,
            &format!("读取 IIS 站点失败：{}", out.combined().trim()),
            "WARN",
        );
    }

    // 应用池
    let out = run(&appcmd, &["list", "apppool", "/xml"], None, 30000);
    if out.ok() {
        let xml = strip_xml_tag_pretty(&out.stdout);
        for (attrs, _, _) in xml_tag_attrs(&xml, "APPPOOL") {
            let name = attr_get(&attrs, &["apppool.name", "name"]).to_string();
            let state = attr_get(&attrs, &["state"]).to_string();
            let runtime = attr_get(
                &attrs,
                &["runtimeversion", "managedruntimeversion", "mgdversion"],
            )
            .to_string();
            pools.push((name, state, runtime));
        }
    }

    // 物理路径来自 applicationHost.config
    let config_xml = std::fs::read(&iis_config_path())
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    let mut site_paths: HashMap<String, String> = HashMap::new();
    if !config_xml.is_empty() {
        for (attrs, _start, end) in xml_tag_attrs(&config_xml, "site") {
            let name = attr_get(&attrs, &["name"]).to_string();
            if name.is_empty() {
                continue;
            }
            let close = config_xml[end..].to_ascii_lowercase().find("</site>");
            let block_end = match close {
                Some(idx) => end + idx,
                None => config_xml.len(),
            };
            let block = &config_xml[end..block_end];
            let mut path = String::new();
            for (vattrs, _, _) in xml_tag_attrs(block, "virtualDirectory") {
                let vpath = attr_get(&vattrs, &["path"]);
                let pp = attr_get(&vattrs, &["physicalpath"]);
                if !pp.is_empty() && (vpath == "/" || path.is_empty()) {
                    path = pp.to_string();
                    if vpath == "/" {
                        break;
                    }
                }
            }
            if !path.is_empty() {
                site_paths.insert(name.to_lowercase(), path);
            }
        }
    } else {
        // 倒退：从 appcmd list vdir 读取
    }

    let mut pool_values = Vec::new();
    for (name, state, runtime) in pools {
        let runtime2 = if runtime.is_empty() {
            iis_runtime_for_pool(&name, &config_xml).unwrap_or_default()
        } else {
            runtime
        };
        pool_values.push(json!({
            "Name": name,
            "State": state,
            "Runtime": runtime2,
        }));
    }

    let mut site_values = Vec::new();
    for (name, state, bindings) in sites {
        let path = site_paths.get(&name.to_lowercase()).cloned().unwrap_or_default();
        site_values.push(json!({
            "Name": name,
            "State": state,
            "Path": path,
            "Bindings": bindings,
        }));
    }

    let data = json!({
        "Pools": pool_values,
        "Available": true,
    });
    ok_envelope(mode, data, site_values)
}

fn iis_action(mode: &str, args: &Value, ctx: &Ctx) -> Value {
    let action = arg_str(args, "IisAction", "site-restart");
    let name = arg_str(args, "Name", "");
    let dry_run = arg_bool(args, "DryRun", false);
    let action_l = action.to_ascii_lowercase();
    let allowed = [
        "site-start",
        "site-stop",
        "site-restart",
        "pool-recycle",
        "pool-start",
        "pool-stop",
    ];
    if !allowed.contains(&action_l.as_str()) {
        return err_envelope(mode, &format!("不支持的 IIS 操作：{}", action));
    }
    if name.is_empty() {
        return err_envelope(mode, "Name 不能为空");
    }
    if dry_run {
        write_log(ctx, &format!("[预览] IIS {}：{}", action_l, name), "DRY");
        return ok_only(mode);
    }
    if !is_admin() {
        return err_envelope(
            mode,
            "当前不是管理员权限，该操作无法进行。请用“以管理员身份运行”重开。",
        );
    }
    let appcmd = iis_appcmd_path();
    if !Path::new(&appcmd).is_file() {
        return err_envelope(mode, "本机没有 IIS（未找到 appcmd.exe）");
    }
    let run_cmd = |args: &[&str]| -> Result<(), String> {
        let out = run(&appcmd, args, None, 30000);
        if out.ok() {
            Ok(())
        } else if out.timed_out {
            Err("appcmd 执行超时".to_string())
        } else {
            let msg = out.combined();
            let msg = msg.trim();
            if msg.is_empty() {
                Err(format!("appcmd 执行失败（退出码 {:?}）", out.code))
            } else {
                Err(msg.to_string())
            }
        }
    };
    let result: Result<(), String> = match action_l.as_str() {
        "site-start" => run_cmd(&["start", "site", &format!("/site.name:{}", name)]),
        "site-stop" => run_cmd(&["stop", "site", &format!("/site.name:{}", name)]),
        "site-restart" => {
            let r = run_cmd(&["stop", "site", &format!("/site.name:{}", name)]);
            if let Err(e) = r {
                Err(e)
            } else {
                std::thread::sleep(Duration::from_millis(500));
                run_cmd(&["start", "site", &format!("/site.name:{}", name)])
            }
        }
        "pool-recycle" => run_cmd(&["recycle", "apppool", &format!("/apppool.name:{}", name)]),
        "pool-start" => run_cmd(&["start", "apppool", &format!("/apppool.name:{}", name)]),
        "pool-stop" => run_cmd(&["stop", "apppool", &format!("/apppool.name:{}", name)]),
        _ => Err("不支持的 IIS 操作".to_string()),
    };
    if let Err(e) = result {
        return err_envelope(mode, &format!("IIS {} 失败：{}", action_l, e));
    }
    write_log(ctx, &format!("IIS {} 完成：{}", action_l, name), "OK");
    ok_only(mode)
}

// ---------------------------------------------------------------- 打印（winspool）

#[repr(C)]
#[derive(Clone, Copy)]
struct PrinterInfo2W {
    p_server_name: *const u16,
    p_printer_name: *const u16,
    p_share_name: *const u16,
    p_port_name: *const u16,
    p_driver_name: *const u16,
    p_comment: *const u16,
    p_location: *const u16,
    p_dev_mode: *const c_void,
    p_sep_file: *const u16,
    p_print_processor: *const u16,
    p_datatype: *const u16,
    p_parameters: *const u16,
    p_security_descriptor: *const c_void,
    attributes: u32,
    priority: u32,
    default_priority: u32,
    start_time: u32,
    until_time: u32,
    status: u32,
    c_jobs: u32,
    average_ppm: u32,
}

#[repr(C)]
struct PrinterDefaultsW {
    p_datatype: *const u16,
    p_dev_mode: *const c_void,
    desired_access: u32,
}

#[allow(non_snake_case)]
mod winspool_ffi {
    use std::ffi::c_void;

    use super::PrinterDefaultsW;

    #[link(name = "winspool")]
    extern "system" {
        pub fn EnumPrintersW(
            Flags: u32,
            Name: *const u16,
            Level: u32,
            pPrinterEnum: *mut u8,
            cbBuf: u32,
            pcbNeeded: *mut u32,
            pcReturned: *mut u32,
        ) -> i32;
        pub fn OpenPrinterW(
            pPrinterName: *const u16,
            phPrinter: *mut isize,
            pDefault: *const PrinterDefaultsW,
        ) -> i32;
        pub fn ClosePrinter(hPrinter: isize) -> i32;
        pub fn SetPrinterW(
            hPrinter: isize,
            Level: u32,
            pPrinter: *const c_void,
            Command: u32,
        ) -> i32;
    }
}

fn wide_ptr_to_string(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    unsafe {
        while *p.add(len) != 0 && len < 32768 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
    }
}

fn printer_status_text(status: u32) -> String {
    if status == 0 {
        return "Normal".to_string();
    }
    // 与 PrintManagement 的 PrinterStatus 位标志一致
    if status & 0x0000_0080 != 0 || status & 0x0080_0000 != 0 {
        return "Offline".to_string();
    }
    if status & 0x0000_0001 != 0 {
        return "Paused".to_string();
    }
    if status & 0x0000_0010 != 0 {
        return "PaperOut".to_string();
    }
    if status & 0x0000_0008 != 0 {
        return "PaperJam".to_string();
    }
    if status & 0x0000_0020 != 0 {
        return "ManualFeed".to_string();
    }
    if status & 0x0000_0002 != 0 || status & 0x0000_4000 != 0 {
        return "Error".to_string();
    }
    if status & 0x0000_1000 != 0 {
        return "NotAvailable".to_string();
    }
    if status & 0x0000_0400 != 0 {
        return "Printing".to_string();
    }
    if status & 0x0000_0200 != 0 {
        return "Busy".to_string();
    }
    if status & 0x0000_0040 != 0 {
        return "PaperProblem".to_string();
    }
    "Normal".to_string()
}

fn printer_status_from_wmi() -> HashMap<String, String> {
    let mut map = HashMap::new();
    let _com = wmi::ComGuard::init();
    let w = match Wmi::connect("root\\StandardCimv2") {
        Ok(w) => w,
        Err(_) => return map,
    };
    let objs = match w.query("SELECT Name, PrinterStatus FROM MSFT_Printer") {
        Ok(v) => v,
        Err(_) => return map,
    };
    for o in objs {
        let name = o.get_string("Name");
        if name.is_empty() {
            continue;
        }
        let status = o.get_i64("PrinterStatus").unwrap_or(0) as u32;
        map.insert(name.to_lowercase(), printer_status_text(status));
    }
    map
}

fn enum_printers() -> Result<Vec<Value>, String> {
    let flags: u32 = 0x2 | 0x4; // PRINTER_ENUM_LOCAL | PRINTER_ENUM_CONNECTIONS
    let mut needed: u32 = 0;
    let mut count: u32 = 0;
    let ok = unsafe {
        winspool_ffi::EnumPrintersW(
            flags,
            std::ptr::null(),
            2,
            std::ptr::null_mut(),
            0,
            &mut needed,
            &mut count,
        )
    };
    if ok == 0 && needed == 0 {
        let err = scm_sys::last_error_message();
        if err.is_empty() {
            return Ok(Vec::new());
        }
        return Err(err);
    }
    let mut buf: Vec<u64> = vec![0u64; ((needed as usize) + 7) / 8];
    let mut needed2: u32 = 0;
    let mut count2: u32 = 0;
    let ok = unsafe {
        winspool_ffi::EnumPrintersW(
            flags,
            std::ptr::null(),
            2,
            buf.as_mut_ptr() as *mut u8,
            (buf.len() * 8) as u32,
            &mut needed2,
            &mut count2,
        )
    };
    if ok == 0 {
        return Err(scm_sys::last_error_message());
    }
    let base = buf.as_ptr() as *const PrinterInfo2W;
    let mut rows = Vec::new();
    for i in 0..count2 as usize {
        let info = unsafe { base.add(i).read() };
        let name = wide_ptr_to_string(info.p_printer_name);
        let driver = wide_ptr_to_string(info.p_driver_name);
        let port = wide_ptr_to_string(info.p_port_name);
        let shared = (info.attributes & 0x0000_0008) != 0;
        let share_name = wide_ptr_to_string(info.p_share_name);
        rows.push(json!({
            "Name": name,
            "Driver": driver,
            "Port": port,
            "Status": printer_status_text(info.status),
            "Shared": shared,
            "ShareName": share_name,
            "Jobs": info.c_jobs as i64,
        }));
    }
    rows.sort_by(|a, b| {
        let an = a.get("Name").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
        let bn = b.get("Name").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
        an.cmp(&bn)
    });
    Ok(rows)
}

fn print_list(mode: &str, ctx: &Ctx) -> Value {
    let available = print_available();
    if !available {
        return ok_envelope(
            mode,
            json!({ "Count": 0, "Available": false }),
            Vec::new(),
        );
    }
    let mut rows = match enum_printers() {
        Ok(r) => r,
        Err(e) => {
            write_log(ctx, &format!("读取打印机失败：{}", e), "WARN");
            Vec::new()
        }
    };
    let wmi_status = printer_status_from_wmi();
    if !wmi_status.is_empty() {
        for row in rows.iter_mut() {
            let name = row
                .get("Name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_lowercase();
            if let Some(st) = wmi_status.get(&name) {
                if let Some(obj) = row.as_object_mut() {
                    obj.insert("Status".to_string(), Value::String(st.clone()));
                }
            }
        }
    }
    let data = json!({
        "Count": rows.len(),
        "Available": true,
    });
    ok_envelope(mode, data, rows)
}

fn print_action(mode: &str, args: &Value, ctx: &Ctx) -> Value {
    let name = arg_str(args, "Name", "");
    let action = arg_str(args, "PrintAction", "clear-jobs");
    let dry_run = arg_bool(args, "DryRun", false);
    let action_l = action.to_ascii_lowercase();
    if !["pause", "resume", "clear-jobs"].contains(&action_l.as_str()) {
        return err_envelope(mode, &format!("不支持的打印机操作：{}", action));
    }
    if name.is_empty() {
        return err_envelope(mode, "Name 不能为空");
    }
    // 先确认打印机存在
    let exists = match enum_printers() {
        Ok(rows) => rows.iter().any(|r| {
            r.get("Name")
                .and_then(|v| v.as_str())
                .map(|n| n.eq_ignore_ascii_case(&name))
                .unwrap_or(false)
        }),
        Err(_) => false,
    };
    if !exists {
        return err_envelope(mode, &format!("找不到打印机：{}", name));
    }
    if dry_run {
        write_log(ctx, &format!("[预览] 打印机 {} → {}", name, action_l), "DRY");
        return ok_only(mode);
    }
    if !is_admin() {
        return err_envelope(
            mode,
            "当前不是管理员权限，该操作无法进行。请用“以管理员身份运行”重开。",
        );
    }
    let name_w = to_wide(&name);
    let defaults = PrinterDefaultsW {
        p_datatype: std::ptr::null(),
        p_dev_mode: std::ptr::null(),
        desired_access: 0x000F_000C, // PRINTER_ALL_ACCESS
    };
    let mut handle: isize = 0;
    let ok = unsafe { winspool_ffi::OpenPrinterW(name_w.as_ptr(), &mut handle, &defaults) };
    if ok == 0 || handle == 0 {
        return err_envelope(
            mode,
            &format!("打开打印机失败：{}", scm_sys::last_error_message()),
        );
    }
    let control: u32 = match action_l.as_str() {
        "pause" => 1,
        "resume" => 2,
        _ => 3,
    };
    let ok = unsafe {
        winspool_ffi::SetPrinterW(
            handle,
            0,
            &control as *const u32 as *const c_void,
            0,
        )
    };
    let last_err = if ok == 0 {
        Some(scm_sys::last_error_message())
    } else {
        None
    };
    unsafe {
        winspool_ffi::ClosePrinter(handle);
    }
    if let Some(e) = last_err {
        return err_envelope(mode, &format!("打印机 {} 失败：{}", action_l, e));
    }
    write_log(ctx, &format!("打印机 {}：{} 完成", name, action_l), "OK");
    ok_only(mode)
}

// ---------------------------------------------------------------- SMB 共享

const SMB_NAMESPACE: &str = "root\\Microsoft\\Windows\\SMB";

fn smb_connect() -> Result<Wmi, String> {
    match Wmi::connect(SMB_NAMESPACE) {
        Ok(w) => Ok(w),
        Err(_) => Wmi::connect("root/Microsoft/Windows/SMB"),
    }
}

mod advapi_ffi {
    use std::ffi::c_void;

    #[link(name = "advapi32")]
    extern "system" {
        pub fn ConvertStringSidToSidW(StringSid: *const u16, Sid: *mut *mut c_void) -> i32;
    }
}

fn sid_string_to_name(sid: &str) -> Option<String> {
    let w = to_wide(sid);
    let mut psid: *mut c_void = std::ptr::null_mut();
    let ok = unsafe { advapi_ffi::ConvertStringSidToSidW(w.as_ptr(), &mut psid) };
    if ok == 0 || psid.is_null() {
        return None;
    }
    let mut name = [0u16; 512];
    let mut name_len: u32 = 512;
    let mut domain = [0u16; 512];
    let mut domain_len: u32 = 512;
    let mut sid_use: i32 = 0;
    let ok = unsafe {
        windows_sys::Win32::Security::LookupAccountSidW(
            std::ptr::null(),
            psid,
            name.as_mut_ptr(),
            &mut name_len,
            domain.as_mut_ptr(),
            &mut domain_len,
            &mut sid_use,
        )
    };
    unsafe {
        windows_sys::Win32::Foundation::LocalFree(psid);
    }
    if ok == 0 {
        return None;
    }
    let n = String::from_utf16_lossy(&name[..name_len as usize]);
    let d = String::from_utf16_lossy(&domain[..domain_len as usize]);
    if d.is_empty() {
        Some(n)
    } else {
        Some(format!("{}\\{}", d, n))
    }
}

fn sddl_sid_to_name(sid: &str) -> String {
    let s = sid.trim();
    match s {
        "BA" => "BUILTIN\\Administrators".to_string(),
        "BO" => "BUILTIN\\Backup Operators".to_string(),
        "BU" => "BUILTIN\\Users".to_string(),
        "WD" => "Everyone".to_string(),
        "SY" => "NT AUTHORITY\\SYSTEM".to_string(),
        "IU" => "NT AUTHORITY\\INTERACTIVE".to_string(),
        "AU" => "NT AUTHORITY\\Authenticated Users".to_string(),
        "SU" => "NT AUTHORITY\\SERVICE".to_string(),
        "LS" => "NT AUTHORITY\\LOCAL SERVICE".to_string(),
        "NS" => "NT AUTHORITY\\NETWORK SERVICE".to_string(),
        "CO" => "CREATOR OWNER".to_string(),
        "OW" => "OWNER RIGHTS".to_string(),
        "AC" => "NT AUTHORITY\\ALL APPLICATION PACKAGES".to_string(),
        "AN" => "NT AUTHORITY\\ANONYMOUS LOGON".to_string(),
        "BG" => "BUILTIN\\Guests".to_string(),
        "PU" => "BUILTIN\\Power Users".to_string(),
        "RD" => "NT AUTHORITY\\REMOTE INTERACTIVE LOGON".to_string(),
        "NO" => "NT AUTHORITY\\NETWORK".to_string(),
        _ => {
            if s.starts_with("S-") || s.starts_with("s-") {
                sid_string_to_name(s).unwrap_or_else(|| s.to_string())
            } else {
                s.to_string()
            }
        }
    }
}

fn sddl_rights_to_access(rights: &str) -> &'static str {
    let u = rights.trim().to_ascii_uppercase();
    if u == "GA" || u == "FA" || u == "KA" {
        return "Full";
    }
    if let Some(hex) = u.strip_prefix("0X") {
        if let Ok(mask) = u32::from_str_radix(hex, 16) {
            let m = mask & 0x001F_01FF;
            if m == 0x001F_01FF {
                return "Full";
            }
            if m == 0x0013_01BF {
                return "Change";
            }
            if m == 0x0012_0089 {
                return "Read";
            }
            if (m & 0x0000_0002) != 0 || (m & 0x0000_0004) != 0 || (m & 0x0001_0000) != 0 {
                return "Change";
            }
            return "Read";
        }
    }
    let mut read = false;
    let mut write = false;
    let chars: Vec<char> = u.chars().collect();
    let mut i = 0usize;
    while i + 1 < chars.len() {
        let pair: String = chars[i..i + 2].iter().collect();
        match pair.as_str() {
            "GA" | "FA" => return "Full",
            "GR" | "FR" | "GE" | "FX" | "BR" => read = true,
            "GW" | "FW" | "CW" | "WD" | "WO" | "SD" | "DC" => write = true,
            _ => {}
        }
        i += 2;
    }
    if write && read {
        "Change"
    } else if write {
        "Change"
    } else if read {
        "Read"
    } else {
        "Read"
    }
}

fn parse_share_sddl(sddl: &str) -> String {
    let mut entries: Vec<String> = Vec::new();
    let s = sddl.trim();
    if s.is_empty() {
        return String::new();
    }
    let dacl_start = match s.find("D:") {
        Some(i) => i + 2,
        None => return String::new(),
    };
    let bytes = s.as_bytes();
    let mut i = dacl_start;
    while i < bytes.len() {
        if bytes[i] != b'(' {
            i += 1;
            continue;
        }
        let start = i + 1;
        let mut j = start;
        while j < bytes.len() && bytes[j] != b')' {
            j += 1;
        }
        if j >= bytes.len() {
            break;
        }
        let ace = &s[start..j];
        let fields: Vec<&str> = ace.split(';').collect();
        if fields.len() >= 6 {
            let ace_type = fields[0].trim();
            let rights = fields[2].trim();
            let sid = fields[5].trim();
            if (ace_type.eq_ignore_ascii_case("A") || ace_type.eq_ignore_ascii_case("D"))
                && !sid.is_empty()
            {
                let access = sddl_rights_to_access(rights);
                let account = sddl_sid_to_name(sid);
                entries.push(format!("{}:{}", account, access));
            }
        }
        i = j + 1;
    }
    entries.join("; ")
}

fn smb_share_rows(w: &Wmi) -> Result<Vec<Value>, String> {
    let objs = w.query("SELECT * FROM MSFT_SmbShare")?;
    let mut rows: Vec<(String, Value)> = Vec::new();
    for o in objs.iter() {
        let name = o.get_string("Name");
        let path = o.get_string("Path");
        let desc = o.get_string("Description");
        let special = o.get_bool("Special");
        let users = o.get_i64("CurrentUsers").unwrap_or(0);
        let sddl = o.get_string("SecurityDescriptor");
        let access = parse_share_sddl(&sddl);
        let key = name.to_lowercase();
        rows.push((
            key,
            json!({
                "Name": name,
                "Share": name,
                "Path": path,
                "Description": desc,
                "Special": special,
                "Users": users,
                "Account": access,
                "Access": access,
            }),
        ));
    }
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(rows.into_iter().map(|(_, v)| v).collect())
}

fn smb_sessions(w: &Wmi) -> Vec<Value> {
    let objs = match w.query("SELECT * FROM MSFT_SmbSession") {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };
    objs.iter()
        .map(|o| {
            json!({
                "Client": o.get_string("ClientComputerName"),
                "User": o.get_string("ClientUserName"),
                "Opens": o.get_i64("NumOpens").unwrap_or(0),
                "Dialect": o.get_string("Dialect"),
            })
        })
        .collect()
}

fn smb_open_files(w: &Wmi) -> Vec<Value> {
    let objs = match w.query("SELECT * FROM MSFT_SmbOpenFile") {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };
    objs.iter()
        .map(|o| {
            json!({
                "FileId": o.get_string("FileId"),
                "Client": o.get_string("ClientComputerName"),
                "User": o.get_string("ClientUserName"),
                "Path": o.get_string("Path"),
            })
        })
        .collect()
}

fn share_list(mode: &str, ctx: &Ctx) -> Value {
    let available = smb_available();
    if !available {
        return ok_envelope(
            mode,
            json!({ "Sessions": [], "OpenFiles": [], "Available": false }),
            Vec::new(),
        );
    }
    let _com = wmi::ComGuard::init();
    let w = match smb_connect() {
        Ok(w) => w,
        Err(e) => {
            write_log(ctx, &format!("读取 SMB 共享失败：{}", e), "WARN");
            return ok_envelope(
                mode,
                json!({ "Sessions": [], "OpenFiles": [], "Available": true }),
                Vec::new(),
            );
        }
    };
    let rows = match smb_share_rows(&w) {
        Ok(r) => r,
        Err(e) => {
            write_log(ctx, &format!("读取 SMB 共享失败：{}", e), "WARN");
            Vec::new()
        }
    };
    let sessions = smb_sessions(&w);
    let files = smb_open_files(&w);
    let data = json!({
        "Sessions": sessions,
        "OpenFiles": files,
        "Available": true,
    });
    ok_envelope(mode, data, rows)
}

fn find_share(w: &Wmi, name: &str) -> Result<WmiObj, String> {
    let objs = w.query("SELECT * FROM MSFT_SmbShare")?;
    for o in objs {
        let n = o.get_string("Name");
        if n.eq_ignore_ascii_case(name) {
            return Ok(o);
        }
    }
    Err(format!("找不到共享：{}", name))
}

fn share_add(mode: &str, args: &Value, ctx: &Ctx) -> Value {
    let name = arg_str(args, "Name", "");
    let path = arg_str(args, "Path", "");
    let description = arg_str(args, "Description", "");
    let full_access_raw = arg_str(args, "FullAccess", "Administrators");
    let dry_run = arg_bool(args, "DryRun", false);
    if name.is_empty() {
        return err_envelope(mode, "Name 不能为空");
    }
    if path.is_empty() {
        return err_envelope(mode, "Path 不能为空");
    }
    if !Path::new(&path).exists() {
        return err_envelope(mode, &format!("目录不存在：{}", path));
    }
    if !smb_available() {
        return err_envelope(mode, "本机没有 SMB 共享功能");
    }
    let _com = wmi::ComGuard::init();
    let w = match smb_connect() {
        Ok(w) => w,
        Err(e) => return err_envelope(mode, &e),
    };
    if find_share(&w, &name).is_ok() {
        return err_envelope(mode, &format!("同名共享已存在：{}", name));
    }
    let full_access = if full_access_raw.is_empty() {
        "Administrators".to_string()
    } else {
        full_access_raw
    };
    if dry_run {
        write_log(
            ctx,
            &format!(
                "[预览] 将共享 {} → {}（完全控制：{}）",
                name, path, full_access
            ),
            "DRY",
        );
        return ok_only(mode);
    }
    if !is_admin() {
        return err_envelope(
            mode,
            "当前不是管理员权限，该操作无法进行。请用“以管理员身份运行”重开。",
        );
    }
    let mut params = vec![
        Param::Str("Name", name.clone()),
        Param::Str("Path", path.clone()),
    ];
    if !description.is_empty() {
        params.push(Param::Str("Description", description));
    }
    params.push(Param::StrArray("FullAccess", vec![full_access]));
    let out = match w.exec_method("MSFT_SmbShare", "MSFT_SmbShare", "CreateShare", &params) {
        Ok(o) => o,
        Err(e) => return err_envelope(mode, &format!("创建共享失败：{}", e)),
    };
    let rc = out.return_value();
    if rc != 0 {
        return err_envelope(mode, &format!("创建共享失败（返回码 {}）", rc));
    }
    write_log(ctx, &format!("已创建共享：{} → {}", name, path), "OK");
    ok_only(mode)
}

fn share_remove(mode: &str, args: &Value, ctx: &Ctx) -> Value {
    let name = arg_str(args, "Name", "");
    let dry_run = arg_bool(args, "DryRun", false);
    if name.is_empty() {
        return err_envelope(mode, "Name 不能为空");
    }
    if !smb_available() {
        return err_envelope(mode, "本机没有 SMB 共享功能");
    }
    let _com = wmi::ComGuard::init();
    let w = match smb_connect() {
        Ok(w) => w,
        Err(e) => return err_envelope(mode, &e),
    };
    let share = match find_share(&w, &name) {
        Ok(s) => s,
        Err(e) => return err_envelope(mode, &e),
    };
    if share.get_bool("Special") {
        return err_envelope(mode, "这是系统特殊共享（如 C$ / IPC$），不能删除");
    }
    if dry_run {
        write_log(ctx, &format!("[预览] 将删除共享 {}", name), "DRY");
        return ok_only(mode);
    }
    if !is_admin() {
        return err_envelope(
            mode,
            "当前不是管理员权限，该操作无法进行。请用“以管理员身份运行”重开。",
        );
    }
    let p = share.path();
    if p.is_empty() {
        return err_envelope(mode, "无法获取共享的 WMI 路径");
    }
    if let Err(e) = w.delete_instance(&p) {
        return err_envelope(mode, &format!("删除共享失败：{}", e));
    }
    write_log(ctx, &format!("已删除共享：{}", name), "OK");
    ok_only(mode)
}

fn share_close(mode: &str, args: &Value, ctx: &Ctx) -> Value {
    let file_id = arg_str(args, "FileId", "");
    let dry_run = arg_bool(args, "DryRun", false);
    if file_id.is_empty() {
        return err_envelope(mode, "FileId 不能为空");
    }
    if dry_run {
        write_log(
            ctx,
            &format!("[预览] 将断开打开的文件句柄 {}", file_id),
            "DRY",
        );
        return ok_only(mode);
    }
    if !is_admin() {
        return err_envelope(
            mode,
            "当前不是管理员权限，该操作无法进行。请用“以管理员身份运行”重开。",
        );
    }
    if !smb_available() {
        return err_envelope(mode, "本机没有 SMB 共享功能");
    }
    let _com = wmi::ComGuard::init();
    let w = match smb_connect() {
        Ok(w) => w,
        Err(e) => return err_envelope(mode, &e),
    };
    let objs = match w.query("SELECT * FROM MSFT_SmbOpenFile") {
        Ok(v) => v,
        Err(e) => return err_envelope(mode, &format!("读取 SMB 打开文件失败：{}", e)),
    };
    let mut target: Option<WmiObj> = None;
    for o in objs {
        let id = o.get_string("FileId");
        if id.eq_ignore_ascii_case(&file_id) || id.trim() == file_id.trim() {
            target = Some(o);
            break;
        }
    }
    let inst = match target {
        Some(i) => i,
        None => {
            return err_envelope(mode, &format!("找不到打开的文件句柄：{}", file_id));
        }
    };
    let p = inst.path();
    if p.is_empty() {
        return err_envelope(mode, "无法获取打开文件的 WMI 路径");
    }
    match w.exec_method("MSFT_SmbOpenFile", &p, "ForceClose", &[]) {
        Ok(out) => {
            let rc = out.return_value();
            if rc != 0 {
                return err_envelope(mode, &format!("断开句柄失败（返回码 {}）", rc));
            }
        }
        Err(e) => return err_envelope(mode, &format!("断开句柄失败：{}", e)),
    }
    write_log(ctx, &format!("已断开句柄：{}", file_id), "OK");
    ok_only(mode)
}


