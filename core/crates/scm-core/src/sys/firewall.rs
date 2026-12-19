//! Run-GuiReadySys.ps1 子模块：firewall
//!
//! 使用 Windows 防火墙 COM（HNetCfg.FwPolicy2）实现，Win7 / Server 2008 R2 起可用，
//! 不依赖 PowerShell / NetSecurity 模块，也不解析 netsh 的本地化文本。

use serde_json::{json, Value};

use crate::ctx::{arg_bool, arg_str, now_roundtrip};
use scm_sys::is_admin;

pub fn handle(mode: &str, args: &Value, _ctx: &crate::ctx::Ctx) -> Option<Value> {
    match mode {
        "firewall-list" => Some(firewall_list(mode, args)),
        "firewall-port" => Some(firewall_port(mode, args)),
        "firewall-toggle" => Some(firewall_toggle(mode, args)),
        "firewall-remove" => Some(firewall_remove(mode, args)),
        _ if mode.starts_with("firewall-") => Some(err_envelope(mode, &format!("unknown mode: {}", mode))),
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

// ---------------------------------------------------------------- 防火墙业务

fn firewall_list(mode: &str, args: &Value) -> Value {
    let direction = arg_str(args, "Direction", "Inbound");
    let filter = arg_str(args, "Filter", "");
    let filter_lower = filter.to_lowercase();
    let max = 300usize;

    let _com = com::ComGuard::init();
    let rows = match list_rules(&direction, &filter_lower, max) {
        Ok(v) => v,
        Err(e) => {
            return err_envelope(mode, &format!("读取防火墙规则失败（需要管理员权限）：{}", e));
        }
    };
    let profiles = list_profiles().unwrap_or_default();
    let data = json!({
        "Count": rows.len(),
        "Profiles": profiles,
    });
    ok_envelope(mode, data, rows)
}

fn list_rules(direction: &str, filter_lower: &str, max: usize) -> Result<Vec<Value>, String> {
    let fw = com::create_instance(&com::CLSID_FW_POLICY2, &com::IID_IDISPATCH)?;
    let rules = fw.get("Rules")?.into_dispatch()?;
    let items = com::enum_dispatch(&rules)?;
    let mut rows: Vec<(String, Value)> = Vec::new();
    for r in items {
        let name = r.get("Name").map(|v| v.as_string()).unwrap_or_default();
        let disp = r
            .get("DisplayName")
            .map(|v| v.as_string())
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| name.clone());
        let dir_num = r.get("Direction").and_then(|v| v.as_i32()).unwrap_or(0);
        let dir = if dir_num == 1 { "Inbound" } else { "Outbound" };
        if direction != "All" && dir != direction {
            continue;
        }
        if !filter_lower.is_empty()
            && !disp.to_lowercase().contains(filter_lower)
            && !name.to_lowercase().contains(filter_lower)
        {
            continue;
        }
        let enabled = r.get("Enabled").map(|v| v.as_bool()).unwrap_or(false);
        let action_num = r.get("Action").and_then(|v| v.as_i32()).unwrap_or(0);
        let action = if action_num == 1 { "Allow" } else { "Block" };
        let profiles = r.get("Profiles").and_then(|v| v.as_i32()).unwrap_or(0);
        let protocol = r.get("Protocol").and_then(|v| v.as_i32()).unwrap_or(0);
        let local_port = r.get("LocalPorts").map(|v| v.as_string()).unwrap_or_default();
        let description = r.get("Description").map(|v| v.as_string()).unwrap_or_default();
        let row = json!({
            "Name": name,
            "DisplayName": disp,
            "Enabled": enabled,
            "Direction": dir,
            "Action": action,
            "Profile": profiles_to_text(profiles),
            "Protocol": protocol_to_text(protocol),
            "LocalPort": local_port,
            "Description": description,
        });
        rows.push((disp.to_lowercase(), row));
        if rows.len() >= 100000 {
            break;
        }
    }
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    rows.truncate(max);
    Ok(rows.into_iter().map(|(_, v)| v).collect())
}

fn list_profiles() -> Result<Vec<Value>, String> {
    let fw = com::create_instance(&com::CLSID_FW_POLICY2, &com::IID_IDISPATCH)?;
    let mut rows = Vec::new();
    for (mask, name, reg_name) in [
        (1i32, "Domain", "DomainProfile"),
        (2, "Private", "PrivateProfile"),
        (4, "Public", "PublicProfile"),
    ] {
        let enabled = fw
            .call("FirewallEnabled", vec![com::Var::i32(mask)])
            .map(|v| v.as_bool())
            .unwrap_or(false);
        let (inbound, outbound) = profile_default_actions(reg_name);
        rows.push(json!({
            "Name": name,
            "Enabled": enabled,
            "Inbound": inbound,
            "Outbound": outbound,
        }));
    }
    Ok(rows)
}

fn profile_default_actions(profile_key: &str) -> (String, String) {
    use winreg::enums::HKEY_LOCAL_MACHINE;
    use winreg::RegKey;
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let path = format!(
        "SYSTEM\\CurrentControlSet\\Services\\SharedAccess\\Parameters\\FirewallPolicy\\{}",
        profile_key
    );
    match hklm.open_subkey(path) {
        Ok(k) => {
            let map = |v: std::io::Result<u32>| match v {
                Ok(0) => "Block".to_string(),
                Ok(1) => "Allow".to_string(),
                _ => "NotConfigured".to_string(),
            };
            (
                map(k.get_value::<u32, _>("DefaultInboundAction")),
                map(k.get_value::<u32, _>("DefaultOutboundAction")),
            )
        }
        Err(_) => ("NotConfigured".to_string(), "NotConfigured".to_string()),
    }
}

fn profiles_to_text(mask: i32) -> String {
    if mask == 0x7FFF_FFFF || mask == -1 || mask == 0 {
        return "Any".to_string();
    }
    let mut names = Vec::new();
    if mask & 1 != 0 {
        names.push("Domain");
    }
    if mask & 2 != 0 {
        names.push("Private");
    }
    if mask & 4 != 0 {
        names.push("Public");
    }
    if names.is_empty() {
        "Any".to_string()
    } else {
        names.join(",")
    }
}

fn protocol_to_text(proto: i32) -> String {
    match proto {
        1 => "ICMPv4".to_string(),
        6 => "TCP".to_string(),
        17 => "UDP".to_string(),
        58 => "ICMPv6".to_string(),
        256 => "Any".to_string(),
        other => other.to_string(),
    }
}

fn parse_ports(raw: &str) -> Result<Vec<i32>, String> {
    let mut ports = Vec::new();
    for part in raw.split(|c: char| c == ';' || c == ',' || c.is_whitespace()) {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        match p.parse::<i32>() {
            Ok(n) if (1..=65535).contains(&n) => ports.push(n),
            _ => return Err(format!("端口不合法：{}", p)),
        }
    }
    if ports.is_empty() {
        return Err("至少填一个端口".to_string());
    }
    Ok(ports)
}

fn find_rule(fw: &com::Dispatch, target: &str) -> Result<Option<com::Dispatch>, String> {
    let rules = fw.get("Rules")?.into_dispatch()?;
    let items = com::enum_dispatch(&rules)?;
    let needle = target.to_lowercase();
    for r in items {
        let name = r.get("Name").map(|v| v.as_string()).unwrap_or_default();
        if name.to_lowercase() == needle {
            return Ok(Some(r));
        }
        if let Ok(dn) = r.get("DisplayName") {
            let dn = dn.as_string();
            if !dn.is_empty() && dn.to_lowercase() == needle {
                return Ok(Some(r));
            }
        }
    }
    Ok(None)
}

fn firewall_port(mode: &str, args: &Value) -> Value {
    let mut name = arg_str(args, "Name", "");
    let port_raw = arg_str(args, "Port", "");
    let protocol = arg_str(args, "Protocol", "TCP");
    let action = arg_str(args, "RuleAction", "Allow");
    let profile = arg_str(args, "Profile", "Any");
    let remote = arg_str(args, "RemoteAddress", "Any");
    let dry_run = arg_bool(args, "DryRun", false);

    let ports = match parse_ports(&port_raw) {
        Ok(p) => p,
        Err(e) => return err_envelope(mode, &e),
    };
    let protocol_upper = protocol.to_uppercase();
    if protocol_upper != "TCP" && protocol_upper != "UDP" {
        return err_envelope(mode, &format!("不支持的协议：{}", protocol));
    }
    let action_norm = if action.eq_ignore_ascii_case("block") {
        "Block"
    } else if action.eq_ignore_ascii_case("allow") || action.is_empty() {
        "Allow"
    } else {
        return err_envelope(mode, &format!("不支持的动作：{}", action));
    };
    if name.trim().is_empty() {
        let joined = ports
            .iter()
            .map(|p| p.to_string())
            .collect::<Vec<_>>()
            .join("-");
        name = format!("SCM-Port-{}-{}", joined, protocol_upper);
    }

    if dry_run {
        return ok_only(mode);
    }
    if !is_admin() {
        return err_envelope(
            mode,
            "当前不是管理员权限，该操作无法进行。请用“以管理员身份运行”重开。",
        );
    }
    let _com = com::ComGuard::init();
    match add_rule(
        &name,
        &ports,
        &protocol_upper,
        action_norm,
        &profile,
        &remote,
    ) {
        Ok(()) => ok_only(mode),
        Err(e) => err_envelope(mode, &format!("新建防火墙规则失败：{}", e)),
    }
}

fn add_rule(
    name: &str,
    ports: &[i32],
    protocol: &str,
    action: &str,
    profile: &str,
    remote: &str,
) -> Result<(), String> {
    let fw = com::create_instance(&com::CLSID_FW_POLICY2, &com::IID_IDISPATCH)?;
    let rules = fw.get("Rules")?.into_dispatch()?;

    // 与旧版兼容路径一致：先删除同名规则，避免重复执行叠加条目
    let _ = rules.call("Remove", vec![com::Var::bstr(name)]);

    let rule = rules
        .call("Add", vec![com::Var::bstr(name)])?
        .into_dispatch()?;
    let proto_num = if protocol == "UDP" { 17 } else { 6 };
    let ports_text = ports
        .iter()
        .map(|p| p.to_string())
        .collect::<Vec<_>>()
        .join(",");
    let profiles_mask = match profile.to_lowercase().as_str() {
        "domain" => 1,
        "private" => 2,
        "public" => 4,
        _ => 0x7FFF_FFFF,
    };
    let remote_norm = {
        let t = remote.trim();
        if t.is_empty() || t.eq_ignore_ascii_case("any") {
            "*".to_string()
        } else {
            t.to_string()
        }
    };
    let action_num = if action == "Block" { 0 } else { 1 };

    let set_prop = |key: &str, val: com::Var| -> Result<(), String> {
        rule.put(key, val).map_err(|e| {
            let _ = rules.call("Remove", vec![com::Var::bstr(name)]);
            e
        })
    };

    let result = (|| -> Result<(), String> {
        set_prop("Protocol", com::Var::i32(proto_num))?;
        set_prop("LocalPorts", com::Var::bstr(&ports_text))?;
        set_prop("RemoteAddresses", com::Var::bstr(&remote_norm))?;
        set_prop("Direction", com::Var::i32(1))?;
        set_prop("Action", com::Var::i32(action_num))?;
        set_prop("Profiles", com::Var::i32(profiles_mask))?;
        set_prop("Enabled", com::Var::bool_(true))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = rules.call("Remove", vec![com::Var::bstr(name)]);
    }
    result
}

fn firewall_toggle(mode: &str, args: &Value) -> Value {
    let name = arg_str(args, "Name", "");
    let enabled = arg_bool(args, "Enabled", true);
    let dry_run = arg_bool(args, "DryRun", false);

    let _com = com::ComGuard::init();
    let fw = match com::create_instance(&com::CLSID_FW_POLICY2, &com::IID_IDISPATCH) {
        Ok(v) => v,
        Err(e) => return err_envelope(mode, &e),
    };
    let rule = match find_rule(&fw, &name) {
        Ok(Some(r)) => r,
        Ok(None) => return err_envelope(mode, &format!("找不到规则：{}", name)),
        Err(e) => return err_envelope(mode, &e),
    };
    if dry_run {
        return ok_only(mode);
    }
    if !is_admin() {
        return err_envelope(
            mode,
            "当前不是管理员权限，该操作无法进行。请用“以管理员身份运行”重开。",
        );
    }
    match rule.put("Enabled", com::Var::bool_(enabled)) {
        Ok(()) => ok_only(mode),
        Err(e) => err_envelope(mode, &e),
    }
}

fn firewall_remove(mode: &str, args: &Value) -> Value {
    let name = arg_str(args, "Name", "");
    let dry_run = arg_bool(args, "DryRun", false);

    let _com = com::ComGuard::init();
    let fw = match com::create_instance(&com::CLSID_FW_POLICY2, &com::IID_IDISPATCH) {
        Ok(v) => v,
        Err(e) => return err_envelope(mode, &e),
    };
    let rule = match find_rule(&fw, &name) {
        Ok(Some(r)) => r,
        Ok(None) => return err_envelope(mode, &format!("找不到规则：{}", name)),
        Err(e) => return err_envelope(mode, &e),
    };
    if dry_run {
        return ok_only(mode);
    }
    if !is_admin() {
        return err_envelope(
            mode,
            "当前不是管理员权限，该操作无法进行。请用“以管理员身份运行”重开。",
        );
    }
    let internal_name = rule.get("Name").map(|v| v.as_string()).unwrap_or_default();
    let rules = match fw.get("Rules").and_then(|v| v.into_dispatch()) {
        Ok(v) => v,
        Err(e) => return err_envelope(mode, &e),
    };
    match rules.call("Remove", vec![com::Var::bstr(&internal_name)]) {
        Ok(_) => ok_only(mode),
        Err(e) => err_envelope(mode, &e),
    }
}

// ---------------------------------------------------------------- 通用 COM / IDispatch 小工具
// 供本模块与 systasks.rs 复用。

pub(crate) mod com {
    use std::ffi::c_void;

    use windows_sys::core::GUID;
    use windows_sys::Win32::Foundation::{SysAllocString, SysStringLen, DISP_E_PARAMNOTFOUND};
    use windows_sys::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, DISPPARAMS,
        DISPATCH_METHOD, DISPATCH_PROPERTYGET, DISPATCH_PROPERTYPUT,
    };
    use windows_sys::Win32::System::Ole::DISPID_PROPERTYPUT;
    use windows_sys::Win32::System::Variant::{
        VariantClear, VARIANT, VT_BOOL, VT_BSTR, VT_DATE, VT_DISPATCH, VT_EMPTY, VT_ERROR, VT_I1,
        VT_I2, VT_I4, VT_I8, VT_INT, VT_NULL, VT_R4, VT_R8, VT_UI1, VT_UI2, VT_UI4, VT_UNKNOWN,
    };

    pub const IID_IDISPATCH: GUID = GUID {
        data1: 0x0002_0400,
        data2: 0,
        data3: 0,
        data4: [0xC0, 0, 0, 0, 0, 0, 0, 0x46],
    };
    const IID_IUNKNOWN: GUID = GUID {
        data1: 0,
        data2: 0,
        data3: 0,
        data4: [0xC0, 0, 0, 0, 0, 0, 0, 0x46],
    };
    const IID_IENUMVARIANT: GUID = GUID {
        data1: 0x0002_0404,
        data2: 0,
        data3: 0,
        data4: [0xC0, 0, 0, 0, 0, 0, 0, 0x46],
    };
    pub const CLSID_FW_POLICY2: GUID = GUID {
        data1: 0xE2B3_C97F,
        data2: 0x6AE1,
        data3: 0x41AC,
        data4: [0x81, 0x7A, 0xF6, 0xF9, 0x21, 0x66, 0xD7, 0xDD],
    };
    pub const CLSID_SCHEDULE: GUID = GUID {
        data1: 0x0F87_369F,
        data2: 0xA4E5,
        data3: 0x4CFC,
        data4: [0xBD, 0x3E, 0x73, 0xE6, 0x15, 0x45, 0x72, 0xDD],
    };

    #[repr(C)]
    struct IUnknownVtbl {
        query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32,
        add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
    }

    #[repr(C)]
    struct IDispatchVtbl {
        query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32,
        add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
        get_type_info_count: unsafe extern "system" fn(*mut c_void, *mut u32) -> i32,
        get_type_info: unsafe extern "system" fn(*mut c_void, u32, u32, *mut *mut c_void) -> i32,
        get_ids_of_names: unsafe extern "system" fn(
            *mut c_void,
            *const GUID,
            *const *const u16,
            u32,
            u32,
            *mut i32,
        ) -> i32,
        invoke: unsafe extern "system" fn(
            *mut c_void,
            i32,
            *const GUID,
            u32,
            u16,
            *mut DISPPARAMS,
            *mut VARIANT,
            *mut c_void,
            *mut u32,
        ) -> i32,
    }

    #[repr(C)]
    struct IEnumVariantVtbl {
        query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32,
        add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
        next: unsafe extern "system" fn(*mut c_void, u32, *mut VARIANT, *mut u32) -> i32,
        skip: unsafe extern "system" fn(*mut c_void, u32) -> i32,
        reset: unsafe extern "system" fn(*mut c_void) -> i32,
        clone: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32,
    }

    pub struct ComGuard {
        uninit: bool,
    }

    impl ComGuard {
        pub fn init() -> Self {
            // COINIT_APARTMENTTHREADED (2) | COINIT_DISABLE_OLE1DDE (4)
            let hr = unsafe { CoInitializeEx(std::ptr::null(), 2 | 4) };
            ComGuard { uninit: hr >= 0 }
        }
    }

    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.uninit {
                unsafe { CoUninitialize() };
            }
        }
    }

    pub fn hr_message(hr: i32) -> String {
        let s = scm_sys::format_error(hr as u32);
        if s.trim().is_empty() {
            format!("COM 错误 0x{:08X}", hr as u32)
        } else {
            s
        }
    }

    unsafe fn release_ptr(p: *mut c_void) {
        if p.is_null() {
            return;
        }
        let vtbl = *(p as *const *const IUnknownVtbl);
        ((*vtbl).release)(p);
    }

    unsafe fn query_interface_ptr(p: *mut c_void, iid: &GUID) -> Result<*mut c_void, String> {
        let vtbl = *(p as *const *const IUnknownVtbl);
        let mut out: *mut c_void = std::ptr::null_mut();
        let hr = ((*vtbl).query_interface)(p, iid, &mut out);
        if hr < 0 {
            return Err(hr_message(hr));
        }
        if out.is_null() {
            return Err("QueryInterface 返回空指针".to_string());
        }
        Ok(out)
    }

    pub fn create_instance(clsid: &GUID, iid: &GUID) -> Result<Dispatch, String> {
        let mut ptr: *mut c_void = std::ptr::null_mut();
        let hr = unsafe {
            CoCreateInstance(
                clsid,
                std::ptr::null_mut(),
                CLSCTX_INPROC_SERVER,
                iid,
                &mut ptr,
            )
        };
        if hr < 0 {
            return Err(hr_message(hr));
        }
        if ptr.is_null() {
            return Err("CoCreateInstance 返回空指针".to_string());
        }
        Ok(Dispatch { ptr })
    }

    pub struct Dispatch {
        ptr: *mut c_void,
    }

    impl Drop for Dispatch {
        fn drop(&mut self) {
            unsafe { release_ptr(self.ptr) };
            self.ptr = std::ptr::null_mut();
        }
    }

    impl Dispatch {
        fn vtbl(&self) -> *const IDispatchVtbl {
            unsafe { *(self.ptr as *const *const IDispatchVtbl) }
        }

        pub fn dispid(&self, name: &str) -> Result<i32, String> {
            let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
            let names: [*const u16; 1] = [wide.as_ptr()];
            let mut id: i32 = 0;
            let iid_null = GUID {
                data1: 0,
                data2: 0,
                data3: 0,
                data4: [0; 8],
            };
            let hr = unsafe {
                ((*self.vtbl()).get_ids_of_names)(
                    self.ptr,
                    &iid_null,
                    names.as_ptr(),
                    1,
                    0x0409,
                    &mut id,
                )
            };
            if hr < 0 {
                return Err(format!("{}（{}）", name, hr_message(hr)));
            }
            Ok(id)
        }

        fn invoke(
            &self,
            dispid: i32,
            flags: u16,
            args: Vec<Var>,
            named_put: bool,
        ) -> Result<Var, String> {
            let mut raw: Vec<VARIANT> = args.iter().rev().map(|a| a.v).collect();
            let mut named = DISPID_PROPERTYPUT;
            let mut dp = DISPPARAMS {
                rgvarg: if raw.is_empty() {
                    std::ptr::null_mut()
                } else {
                    raw.as_mut_ptr()
                },
                rgdispidNamedArgs: if named_put {
                    &mut named
                } else {
                    std::ptr::null_mut()
                },
                cArgs: raw.len() as u32,
                cNamedArgs: if named_put { 1 } else { 0 },
            };
            let iid_null = GUID {
                data1: 0,
                data2: 0,
                data3: 0,
                data4: [0; 8],
            };
            let mut result = Var::zero();
            let mut arg_err: u32 = 0;
            let hr = unsafe {
                ((*self.vtbl()).invoke)(
                    self.ptr,
                    dispid,
                    &iid_null,
                    0x0409,
                    flags,
                    &mut dp,
                    &mut result.v,
                    std::ptr::null_mut(),
                    &mut arg_err,
                )
            };
            if hr < 0 {
                return Err(hr_message(hr));
            }
            Ok(result)
        }

        pub fn get(&self, name: &str) -> Result<Var, String> {
            let id = self.dispid(name)?;
            self.invoke(id, DISPATCH_PROPERTYGET, Vec::new(), false)
        }

        pub fn get_opt(&self, name: &str) -> Option<Var> {
            let id = self.dispid(name).ok()?;
            self.invoke(id, DISPATCH_PROPERTYGET, Vec::new(), false).ok()
        }

        pub fn put(&self, name: &str, val: Var) -> Result<(), String> {
            let id = self.dispid(name)?;
            self.invoke(id, DISPATCH_PROPERTYPUT, vec![val], true)
                .map(|_| ())
        }

        pub fn call(&self, name: &str, args: Vec<Var>) -> Result<Var, String> {
            let id = self.dispid(name)?;
            self.invoke(id, DISPATCH_METHOD | DISPATCH_PROPERTYGET, args, false)
        }
    }

    pub struct Var {
        v: VARIANT,
    }

    impl Var {
        fn zero() -> Self {
            let v: VARIANT = unsafe { std::mem::zeroed() };
            Var { v }
        }

        fn set_vt(&mut self, vt: u16) {
            unsafe {
                self.v.Anonymous.Anonymous.vt = vt;
            }
        }

        pub fn vt(&self) -> u16 {
            unsafe { self.v.Anonymous.Anonymous.vt }
        }

        pub fn null() -> Self {
            let mut x = Self::zero();
            x.set_vt(VT_NULL);
            x
        }

        pub fn missing() -> Self {
            let mut x = Self::zero();
            x.set_vt(VT_ERROR);
            unsafe {
                x.v.Anonymous.Anonymous.Anonymous.scode = DISP_E_PARAMNOTFOUND;
            }
            x
        }

        pub fn i32(x: i32) -> Self {
            let mut v = Self::zero();
            v.set_vt(VT_I4);
            unsafe {
                v.v.Anonymous.Anonymous.Anonymous.lVal = x;
            }
            v
        }

        pub fn bool_(b: bool) -> Self {
            let mut v = Self::zero();
            v.set_vt(VT_BOOL);
            unsafe {
                v.v.Anonymous.Anonymous.Anonymous.boolVal = if b { -1 } else { 0 };
            }
            v
        }

        pub fn bstr(s: &str) -> Self {
            let wide: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
            let mut v = Self::zero();
            v.set_vt(VT_BSTR);
            let b = unsafe { SysAllocString(wide.as_ptr()) };
            unsafe {
                v.v.Anonymous.Anonymous.Anonymous.bstrVal = b;
            }
            v
        }

        pub fn as_string(&self) -> String {
            let vt = self.vt();
            unsafe {
                match vt {
                    VT_BSTR => {
                        let b = self.v.Anonymous.Anonymous.Anonymous.bstrVal;
                        bstr_to_string(b)
                    }
                    VT_EMPTY | VT_NULL => String::new(),
                    VT_BOOL => {
                        if self.v.Anonymous.Anonymous.Anonymous.boolVal != 0 {
                            "True".to_string()
                        } else {
                            "False".to_string()
                        }
                    }
                    VT_I4 | VT_INT => self.v.Anonymous.Anonymous.Anonymous.lVal.to_string(),
                    VT_I2 => self.v.Anonymous.Anonymous.Anonymous.iVal.to_string(),
                    VT_UI2 => self.v.Anonymous.Anonymous.Anonymous.uiVal.to_string(),
                    VT_UI4 => self.v.Anonymous.Anonymous.Anonymous.ulVal.to_string(),
                    VT_I8 => self.v.Anonymous.Anonymous.Anonymous.llVal.to_string(),
                    _ => String::new(),
                }
            }
        }

        pub fn as_i32(&self) -> Result<i32, String> {
            let vt = self.vt();
            unsafe {
                match vt {
                    VT_I4 | VT_INT => Ok(self.v.Anonymous.Anonymous.Anonymous.lVal),
                    VT_I2 => Ok(self.v.Anonymous.Anonymous.Anonymous.iVal as i32),
                    VT_I1 => Ok(self.v.Anonymous.Anonymous.Anonymous.bVal as i8 as i32),
                    VT_UI2 => Ok(self.v.Anonymous.Anonymous.Anonymous.uiVal as i32),
                    VT_UI4 => Ok(self.v.Anonymous.Anonymous.Anonymous.ulVal as i32),
                    VT_UI1 => Ok(self.v.Anonymous.Anonymous.Anonymous.bVal as i32),
                    VT_I8 => Ok(self.v.Anonymous.Anonymous.Anonymous.llVal as i32),
                    VT_BOOL => Ok(if self.v.Anonymous.Anonymous.Anonymous.boolVal != 0 {
                        1
                    } else {
                        0
                    }),
                    VT_BSTR => {
                        let s = bstr_to_string(self.v.Anonymous.Anonymous.Anonymous.bstrVal);
                        s.trim()
                            .parse::<i32>()
                            .map_err(|_| format!("不是整数：{}", s))
                    }
                    other => Err(format!("VARIANT 类型 {} 不能转整数", other)),
                }
            }
        }

        pub fn as_i64(&self) -> Result<i64, String> {
            let vt = self.vt();
            unsafe {
                match vt {
                    VT_I8 => Ok(self.v.Anonymous.Anonymous.Anonymous.llVal),
                    VT_UI4 => Ok(self.v.Anonymous.Anonymous.Anonymous.ulVal as i64),
                    VT_I4 | VT_INT => Ok(self.v.Anonymous.Anonymous.Anonymous.lVal as i64),
                    _ => self.as_i32().map(|x| x as i64),
                }
            }
        }

        pub fn as_bool(&self) -> bool {
            let vt = self.vt();
            unsafe {
                match vt {
                    VT_BOOL => self.v.Anonymous.Anonymous.Anonymous.boolVal != 0,
                    VT_I4 | VT_INT => self.v.Anonymous.Anonymous.Anonymous.lVal != 0,
                    VT_I2 => self.v.Anonymous.Anonymous.Anonymous.iVal != 0,
                    VT_UI4 => self.v.Anonymous.Anonymous.Anonymous.ulVal != 0,
                    VT_I1 | VT_UI1 => self.v.Anonymous.Anonymous.Anonymous.bVal != 0,
                    _ => false,
                }
            }
        }

        pub fn as_f64(&self) -> Result<f64, String> {
            let vt = self.vt();
            unsafe {
                match vt {
                    VT_DATE | VT_R8 => Ok(self.v.Anonymous.Anonymous.Anonymous.dblVal),
                    VT_R4 => Ok(self.v.Anonymous.Anonymous.Anonymous.fltVal as f64),
                    VT_I4 | VT_INT => Ok(self.v.Anonymous.Anonymous.Anonymous.lVal as f64),
                    VT_I8 => Ok(self.v.Anonymous.Anonymous.Anonymous.llVal as f64),
                    _ => Ok(0.0),
                }
            }
        }

        pub fn into_dispatch(mut self) -> Result<Dispatch, String> {
            let vt = self.vt();
            unsafe {
                match vt {
                    VT_DISPATCH => {
                        let p = self.v.Anonymous.Anonymous.Anonymous.pdispVal;
                        if p.is_null() {
                            return Err("COM 对象为空".to_string());
                        }
                        self.set_vt(VT_EMPTY);
                        Ok(Dispatch { ptr: p })
                    }
                    VT_UNKNOWN => {
                        let p = self.v.Anonymous.Anonymous.Anonymous.punkVal;
                        if p.is_null() {
                            return Err("COM 对象为空".to_string());
                        }
                        self.set_vt(VT_EMPTY);
                        let disp = query_interface_ptr(p, &IID_IDISPATCH);
                        release_ptr(p);
                        disp.map(|ptr| Dispatch { ptr })
                    }
                    other => Err(format!("期望 COM 对象，实际类型 {}", other)),
                }
            }
        }
    }

    impl Drop for Var {
        fn drop(&mut self) {
            unsafe {
                VariantClear(&mut self.v);
            }
        }
    }

    unsafe fn bstr_to_string(b: *const u16) -> String {
        if b.is_null() {
            return String::new();
        }
        let len = SysStringLen(b) as usize;
        if len == 0 {
            return String::new();
        }
        let slice = std::slice::from_raw_parts(b, len);
        String::from_utf16_lossy(slice)
    }

    /// 遍历支持 `_NewEnum` 的 COM 集合
    pub fn enum_dispatch(collection: &Dispatch) -> Result<Vec<Dispatch>, String> {
        let e = match collection.get("_NewEnum") {
            Ok(v) => v,
            Err(_) => {
                // DISPID_NEWENUM = -4
                collection.invoke(-4, DISPATCH_PROPERTYGET, Vec::new(), false)?
            }
        };
        let vt = e.vt();
        let unk: *mut c_void = unsafe {
            if vt == VT_UNKNOWN {
                e.v.Anonymous.Anonymous.Anonymous.punkVal
            } else if vt == VT_DISPATCH {
                e.v.Anonymous.Anonymous.Anonymous.pdispVal
            } else {
                return Err(format!("_NewEnum 返回类型 {} 不是对象", vt));
            }
        };
        if unk.is_null() {
            return Err("_NewEnum 返回空对象".to_string());
        }
        let enum_ptr = unsafe { query_interface_ptr(unk, &IID_IENUMVARIANT)? };

        let mut list = Vec::new();
        loop {
            let mut item: VARIANT = unsafe { std::mem::zeroed() };
            let mut fetched: u32 = 0;
            let hr = unsafe {
                let vtbl = *(enum_ptr as *const *const IEnumVariantVtbl);
                ((*vtbl).next)(enum_ptr, 1, &mut item, &mut fetched)
            };
            if hr < 0 {
                unsafe { release_ptr(enum_ptr) };
                return Err(hr_message(hr));
            }
            if fetched == 0 {
                break;
            }
            let var = Var { v: item };
            match var.into_dispatch() {
                Ok(d) => list.push(d),
                Err(_) => continue,
            }
            if hr != 0 {
                break;
            }
        }
        unsafe { release_ptr(enum_ptr) };
        Ok(list)
    }

    // 让类型检查用上常量（部分系统上可能存在别名）
    #[allow(dead_code)]
    const _: GUID = IID_IUNKNOWN;
}
