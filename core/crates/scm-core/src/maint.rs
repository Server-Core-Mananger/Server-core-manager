//! Run-GuiReadyMaint.ps1：系统维护（证书 / 驱动与硬件健康 / 启动项 / 系统状态备份）
//!
//! 对应 lib\GuiReady.Maintenance.ps1、lib\GuiReady.TasksPlus.ps1 与 ui\MaintPage.cs。
//! 证书走 CryptoAPI（crypt32），驱动 / 硬件走 WMI COM，计划任务走 Task Scheduler COM，
//! 备份用 reg/pnputil/netsh + zip + 文件操作，不依赖 PowerShell。

use std::collections::HashMap;
use std::ffi::c_void;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use chrono::{NaiveDate, NaiveDateTime};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::ctx::{
    ensure_dir, now_roundtrip, read_json_file, write_text_utf8_no_bom, Ctx,
};
use crate::sys::firewall::com;
use scm_sys::process::run;
use scm_sys::time::{filetime_to_local, LocalDateTime};
use scm_sys::{from_wide, to_wide};

pub fn handle(mode: &str, args: &Value, ctx: &Ctx) -> Option<Value> {
    let res: Result<(Value, Vec<Value>), String> = match mode {
        "cert-list" => cert_list(mode, args),
        "cert-expiring" => cert_expiring(mode, args),
        "cert-import" => cert_import(mode, args, ctx),
        "cert-export" => cert_export(mode, args, ctx),
        "cert-remove" => cert_remove(mode, args, ctx),
        "cert-iis" => cert_iis(mode),
        "driver-list" => driver_list(mode),
        "driver-problems" => driver_problems(mode),
        "disk-health" => disk_health(mode),
        "driver-export" => driver_export(mode, args, ctx),
        "driver-import" => driver_import(mode, args, ctx),
        "startup-list" => startup_list(mode, ctx),
        "startup-toggle" => startup_toggle(mode, args, ctx),
        "backup-list" => backup_list(mode, ctx),
        "backup-create" => backup_create(mode, args, ctx),
        "backup-share" => backup_share(mode, args, ctx),
        "backup-task-install" => backup_task_install(mode, args, ctx),
        "backup-auto" => backup_auto(mode, ctx),
        "task-status" => task_status(mode),
        _ => Err(format!("未知模式：{}", mode)),
    };
    Some(match res {
        Ok((data, items)) => ok_envelope(mode, data, items),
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

// ---------------------------------------------------------------- 通用小工具

fn write_log(ctx: &Ctx, message: &str, level: &str) {
    let now = LocalDateTime::now();
    let dir = ctx.logs_dir();
    let _ = ensure_dir(&dir);
    let path = dir.join(format!(
        "maint-{:04}{:02}{:02}.log",
        now.year, now.month, now.day
    ));
    let line = format!(
        "[{:02}:{:02}:{:02}] [{}] {}\r\n",
        now.hour, now.minute, now.second, level, message
    );
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = f.write_all(line.as_bytes());
    }
}

fn opt_str(args: &Value, key: &str, default: &str) -> String {
    match args.get(key) {
        None | Some(Value::Null) => default.to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => {
            if *b {
                "True".to_string()
            } else {
                "False".to_string()
            }
        }
        Some(Value::Number(n)) => n.to_string(),
        Some(other) => other.to_string(),
    }
}

fn opt_int(args: &Value, key: &str, default: i64) -> i64 {
    match args.get(key) {
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().filter(|f| f.fract() == 0.0).map(|f| f as i64))
            .unwrap_or(default),
        Some(Value::String(s)) => s.trim().parse::<i64>().unwrap_or(default),
        Some(Value::Bool(b)) => {
            if *b {
                1
            } else {
                default
            }
        }
        _ => default,
    }
}

/// 对应 Maint runner 的 Get-OptBool：布尔直接返回，其余按 `^(1|true|yes|on)$` 匹配
fn opt_bool_maint(args: &Value, key: &str, default: bool) -> bool {
    match args.get(key) {
        None | Some(Value::Null) => default,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n
            .as_i64()
            .map(|x| x == 1)
            .unwrap_or_else(|| n.to_string().to_ascii_lowercase() == "1"),
        Some(Value::String(s)) => {
            let t = s.trim().to_ascii_lowercase();
            matches!(t.as_str(), "1" | "true" | "yes" | "on")
        }
        Some(_) => false,
    }
}

fn val_string(v: Option<&Value>, default: &str) -> String {
    match v {
        None | Some(Value::Null) => default.to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => {
            if *b {
                "True".to_string()
            } else {
                "False".to_string()
            }
        }
        Some(Value::Number(n)) => n.to_string(),
        Some(other) => other.to_string(),
    }
}

fn val_int(v: Option<&Value>, default: i64) -> i64 {
    match v {
        Some(Value::Number(n)) => n.as_i64().unwrap_or(default),
        Some(Value::String(s)) => s.trim().parse::<i64>().unwrap_or(default),
        Some(Value::Bool(b)) => {
            if *b {
                1
            } else {
                0
            }
        }
        _ => default,
    }
}

fn val_truthy(v: Option<&Value>, default: bool) -> bool {
    match v {
        None | Some(Value::Null) => default,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().map(|x| x != 0.0).unwrap_or(false),
        Some(Value::String(s)) => {
            let t = s.trim().to_ascii_lowercase();
            !t.is_empty() && t != "false" && t != "0"
        }
        Some(Value::Array(a)) => !a.is_empty(),
        Some(_) => true,
    }
}

fn expand_env(input: &str) -> String {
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

fn system_root() -> String {
    std::env::var("SystemRoot")
        .or_else(|_| std::env::var("windir"))
        .unwrap_or_else(|_| "C:\\Windows".to_string())
}

fn system32_tool(name: &str) -> String {
    let p = Path::new(&system_root()).join("System32").join(name);
    if p.exists() {
        p.to_string_lossy().into_owned()
    } else {
        name.to_string()
    }
}

fn computer_name() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_default()
}

fn now_stamp() -> String {
    let t = LocalDateTime::now();
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        t.year, t.month, t.day, t.hour, t.minute, t.second
    )
}

fn naivedt(t: &LocalDateTime) -> Option<NaiveDateTime> {
    NaiveDate::from_ymd_opt(t.year as i32, t.month as u32, t.day as u32)?
        .and_hms_opt(t.hour as u32, t.minute as u32, t.second as u32)
}

fn floor_div(a: i64, b: i64) -> i64 {
    if a >= 0 {
        a / b
    } else {
        -((-a + b - 1) / b)
    }
}

fn approx_with(v: f64, scale: f64) -> Value {
    let r = (v * scale).round() / scale;
    if r.fract() == 0.0 {
        json!(r as i64)
    } else {
        json!(r)
    }
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn random_hex(len: usize) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut x = nanos
        ^ ((std::process::id() as u64) << 32)
        ^ SEQ.fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed);
    let mut out = String::new();
    while out.len() < len {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        out.push_str(&format!("{:016x}", x));
    }
    out.truncate(len);
    out
}

fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut f = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = std::io::Read::read(&mut f, &mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

fn is_admin_safe() -> bool {
    scm_sys::is_admin()
}

// ---------------------------------------------------------------- CryptoAPI（证书）

mod crypt {
    use super::*;
    use windows_sys::Win32::Foundation::FILETIME;

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct CryptBlob {
        pub cb_data: u32,
        pub pb_data: *mut u8,
    }

    #[repr(C)]
    struct CryptAlgId {
        psz_obj_id: *mut u8,
        parameters: CryptBlob,
    }

    /// CERT_INFO 的前缀（到 Subject 为止），用于读取 NotBefore / NotAfter / Issuer / Subject
    #[repr(C)]
    pub struct CertInfoPrefix {
        dw_version: u32,
        serial_number: CryptBlob,
        signature_algorithm: CryptAlgId,
        pub issuer: CryptBlob,
        pub not_before: FILETIME,
        pub not_after: FILETIME,
        pub subject: CryptBlob,
    }

    #[repr(C)]
    pub struct CertContext {
        pub dw_cert_encoding_type: u32,
        pub pb_cert_encoded: *const u8,
        pub cb_cert_encoded: u32,
        pub p_cert_info: *const CertInfoPrefix,
        pub h_cert_store: *mut c_void,
    }

    pub const CERT_STORE_PROV_SYSTEM_W: *const u8 = 10usize as *const u8;
    pub const CERT_STORE_PROV_MEMORY: *const u8 = 2usize as *const u8;
    pub const CERT_STORE_READONLY_FLAG: u32 = 0x0000_8000;
    pub const CERT_SYSTEM_STORE_LOCAL_MACHINE: u32 = 0x0002_0000;
    pub const CERT_SHA1_HASH_PROP_ID: u32 = 3;
    pub const CERT_KEY_PROV_INFO_PROP_ID: u32 = 2;
    pub const CERT_KEY_CONTEXT_PROP_ID: u32 = 5;
    pub const CERT_FRIENDLY_NAME_PROP_ID: u32 = 11;
    pub const X509_ASN_ENCODING: u32 = 0x0000_0001;
    pub const PKCS_7_ASN_ENCODING: u32 = 0x0001_0000;
    pub const CERT_STORE_ADD_REPLACE_EXISTING: u32 = 3;
    pub const CERT_STORE_ADD_ALWAYS: u32 = 4;
    pub const CRYPT_EXPORTABLE: u32 = 0x0000_0001;
    pub const CRYPT_MACHINE_KEYSET: u32 = 0x0000_0020;
    pub const EXPORT_PRIVATE_KEYS: u32 = 0x0000_0004;

    #[link(name = "crypt32")]
    extern "system" {
        pub fn CertOpenStore(
            lpszStoreProvider: *const u8,
            dwEncodingType: u32,
            hCryptProv: usize,
            dwFlags: u32,
            pvPara: *const c_void,
        ) -> *mut c_void;
        pub fn CertCloseStore(hCertStore: *mut c_void, dwFlags: u32) -> i32;
        pub fn CertEnumCertificatesInStore(
            hCertStore: *mut c_void,
            pPrevCertContext: *const CertContext,
        ) -> *const CertContext;
        pub fn CertFreeCertificateContext(pCertContext: *const CertContext) -> i32;
        pub fn CertDuplicateCertificateContext(
            pCertContext: *const CertContext,
        ) -> *const CertContext;
        pub fn CertGetCertificateContextProperty(
            pCertContext: *const CertContext,
            dwPropId: u32,
            pvData: *mut c_void,
            pcbData: *mut u32,
        ) -> i32;
        pub fn CertAddEncodedCertificateToStore(
            hCertStore: *mut c_void,
            dwCertEncodingType: u32,
            pbCertEncoded: *const u8,
            cbCertEncoded: u32,
            dwAddDisposition: u32,
            ppCertContext: *mut *const CertContext,
        ) -> i32;
        pub fn CertAddCertificateContextToStore(
            hCertStore: *mut c_void,
            pCertContext: *const CertContext,
            dwAddDisposition: u32,
            ppStoreContext: *mut *const CertContext,
        ) -> i32;
        pub fn CertDeleteCertificateFromStore(pCertContext: *const CertContext) -> i32;
        pub fn PFXImportCertStore(
            pPFX: *const CryptBlob,
            szPassword: *const u16,
            dwFlags: u32,
        ) -> *mut c_void;
        pub fn PFXExportCertStore(
            hStore: *mut c_void,
            pPFX: *mut CryptBlob,
            szPassword: *const u16,
            dwFlags: u32,
        ) -> i32;
    }

    pub struct StoreHandle(pub *mut c_void);
    impl Drop for StoreHandle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    CertCloseStore(self.0, 0);
                }
            }
        }
    }

    pub fn last_err() -> String {
        scm_sys::last_error_message()
    }

    pub fn normalize_location(raw: &str, allow_trusted_root_ca: bool) -> Result<String, String> {
        let t = raw.trim();
        let lower = t.to_ascii_lowercase();
        let loc = match lower.as_str() {
            "my" | "1" => "My",
            "root" | "2" => "Root",
            "ca" | "3" => "CA",
            "trustedpeople" | "4" => "TrustedPeople",
            "trustedrootca" if allow_trusted_root_ca => "Root",
            _ => return Err(format!("不支持的位置：{}", raw)),
        };
        Ok(loc.to_string())
    }

    pub fn open_system_store(loc: &str, readonly: bool) -> Result<StoreHandle, String> {
        let wide = to_wide(loc);
        let mut flags = CERT_SYSTEM_STORE_LOCAL_MACHINE;
        if readonly {
            flags |= CERT_STORE_READONLY_FLAG;
        }
        let h = unsafe {
            CertOpenStore(
                CERT_STORE_PROV_SYSTEM_W,
                0,
                0,
                flags,
                wide.as_ptr() as *const c_void,
            )
        };
        if h.is_null() {
            Err(format!("读取证书失败：{}", last_err()))
        } else {
            Ok(StoreHandle(h))
        }
    }

    pub fn open_memory_store() -> Result<StoreHandle, String> {
        let h = unsafe {
            CertOpenStore(
                CERT_STORE_PROV_MEMORY,
                0,
                0,
                0,
                std::ptr::null(),
            )
        };
        if h.is_null() {
            Err(format!("创建临时证书存储失败：{}", last_err()))
        } else {
            Ok(StoreHandle(h))
        }
    }

    pub fn bstr_prop(ctx: *const CertContext, prop: u32) -> Option<Vec<u8>> {
        let mut len: u32 = 0;
        unsafe {
            if CertGetCertificateContextProperty(ctx, prop, std::ptr::null_mut(), &mut len) == 0
                || len == 0
            {
                return None;
            }
            let mut buf = vec![0u8; len as usize];
            let mut len2 = len;
            if CertGetCertificateContextProperty(
                ctx,
                prop,
                buf.as_mut_ptr() as *mut c_void,
                &mut len2,
            ) == 0
            {
                return None;
            }
            buf.truncate(len2 as usize);
            Some(buf)
        }
    }

    pub fn has_prop(ctx: *const CertContext, prop: u32) -> bool {
        let mut len: u32 = 0;
        unsafe { CertGetCertificateContextProperty(ctx, prop, std::ptr::null_mut(), &mut len) != 0 }
    }

    pub fn thumbprint(ctx: *const CertContext) -> String {
        match bstr_prop(ctx, CERT_SHA1_HASH_PROP_ID) {
            Some(b) => hex::encode_upper(b),
            None => String::new(),
        }
    }

    pub fn normalize_thumb(raw: &str) -> String {
        raw.chars()
            .filter(|c| !c.is_whitespace() && *c != ':' && *c != '-')
            .collect::<String>()
            .to_ascii_uppercase()
    }

    pub fn friendly_name(ctx: *const CertContext) -> String {
        match bstr_prop(ctx, CERT_FRIENDLY_NAME_PROP_ID) {
            Some(b) => {
                let mut u: Vec<u16> = b
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect();
                while u.last() == Some(&0) {
                    u.pop();
                }
                String::from_utf16_lossy(&u)
            }
            None => String::new(),
        }
    }

    fn der_tlv(data: &[u8], idx: usize) -> Option<(u8, usize, usize, usize)> {
        if idx >= data.len() {
            return None;
        }
        let tag = data[idx];
        let mut p = idx + 1;
        if p >= data.len() {
            return None;
        }
        let b = data[p];
        p += 1;
        let len: usize = if b & 0x80 == 0 {
            b as usize
        } else {
            let n = (b & 0x7f) as usize;
            if n == 0 || n > 4 || p + n > data.len() {
                return None;
            }
            let mut l = 0usize;
            for i in 0..n {
                l = (l << 8) | data[p + i] as usize;
            }
            p += n;
            l
        };
        if p + len > data.len() {
            return None;
        }
        Some((tag, p, len, p + len))
    }

    fn decode_oid(bytes: &[u8]) -> String {
        if bytes.is_empty() {
            return String::new();
        }
        let mut vals: Vec<u64> = Vec::new();
        let first = bytes[0] as u64;
        let a = (first / 40).min(2);
        let b = first - a * 40;
        vals.push(a);
        vals.push(b);
        let mut cur: u64 = 0;
        for &byte in &bytes[1..] {
            cur = (cur << 7) | ((byte & 0x7f) as u64);
            if byte & 0x80 == 0 {
                vals.push(cur);
                cur = 0;
            }
        }
        vals.iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join(".")
    }

    fn oid_short_name(oid: &str) -> String {
        let name = match oid {
            "2.5.4.3" => "CN",
            "2.5.4.4" => "SN",
            "2.5.4.5" => "SERIALNUMBER",
            "2.5.4.6" => "C",
            "2.5.4.7" => "L",
            "2.5.4.8" => "S",
            "2.5.4.9" => "STREET",
            "2.5.4.10" => "O",
            "2.5.4.11" => "OU",
            "2.5.4.12" => "T",
            "2.5.4.42" => "G",
            "1.2.840.113549.1.9.1" => "E",
            "0.9.2342.19200300.100.1.25" => "DC",
            "0.9.2342.19200300.100.1.1" => "UID",
            _ => oid,
        };
        name.to_string()
    }

    fn decode_asn1_string(tag: u8, bytes: &[u8]) -> String {
        match tag {
            0x1e => {
                // BMPString: UTF-16BE
                let mut u: Vec<u16> = Vec::with_capacity(bytes.len() / 2);
                let mut i = 0;
                while i + 1 < bytes.len() {
                    u.push(u16::from_be_bytes([bytes[i], bytes[i + 1]]));
                    i += 2;
                }
                String::from_utf16_lossy(&u)
            }
            0x1c => {
                // UniversalString: UTF-32BE
                let mut s = String::new();
                let mut i = 0;
                while i + 3 < bytes.len() {
                    let cp = u32::from_be_bytes([
                        bytes[i],
                        bytes[i + 1],
                        bytes[i + 2],
                        bytes[i + 3],
                    ]);
                    if let Some(ch) = char::from_u32(cp) {
                        s.push(ch);
                    }
                    i += 4;
                }
                s
            }
            0x0c | 0x13 | 0x12 | 0x16 | 0x1a => String::from_utf8_lossy(bytes).into_owned(),
            0x14 => {
                // TeletexString：多数为 ASCII，非 UTF-8 时按系统 ANSI 解码
                match std::str::from_utf8(bytes) {
                    Ok(s) => s.to_string(),
                    Err(_) => scm_sys::decode_ansi(bytes),
                }
            }
            _ => {
                if bytes.iter().all(|b| *b >= 0x20 && *b < 0x7f) {
                    String::from_utf8_lossy(bytes).into_owned()
                } else {
                    String::from_utf8_lossy(bytes).into_owned()
                }
            }
        }
    }

    fn escape_dn_value(v: &str) -> String {
        if v.contains(',')
            || v.contains('+')
            || v.contains('"')
            || v.contains('\\')
            || v.contains('<')
            || v.contains('>')
            || v.contains(';')
        {
            format!("\"{}\"", v.replace('"', "\"\""))
        } else {
            v.to_string()
        }
    }

    /// 解析 X509 Name（DER）为 `CN=..., O=..., C=...` 形式的字符串
    pub fn decode_name_der(data: &[u8]) -> String {
        let (tag, cstart, clen, _) = match der_tlv(data, 0) {
            Some(v) => v,
            None => return String::new(),
        };
        if tag != 0x30 {
            return String::new();
        }
        let end = cstart + clen;
        let mut p = cstart;
        let mut parts: Vec<String> = Vec::new();
        while p < end {
            let (t2, s2, l2, next2) = match der_tlv(data, p) {
                Some(v) => v,
                None => break,
            };
            p = next2;
            if t2 != 0x31 {
                continue;
            }
            let set_end = s2 + l2;
            let mut q = s2;
            while q < set_end {
                let (t3, s3, l3, next3) = match der_tlv(data, q) {
                    Some(v) => v,
                    None => break,
                };
                q = next3;
                if t3 != 0x30 {
                    continue;
                }
                let attr_end = s3 + l3;
                let mut r = s3;
                let (t4, s4, l4, next4) = match der_tlv(data, r) {
                    Some(v) => v,
                    None => continue,
                };
                r = next4;
                if t4 != 0x06 {
                    continue;
                }
                let oid = decode_oid(&data[s4..s4 + l4]);
                let key = oid_short_name(&oid);
                if r >= attr_end {
                    parts.push(format!("{}=", key));
                    continue;
                }
                let (t5, s5, l5, _next5) = match der_tlv(data, r) {
                    Some(v) => v,
                    None => continue,
                };
                let val = decode_asn1_string(t5, &data[s5..s5 + l5]);
                parts.push(format!("{}={}", key, escape_dn_value(&val)));
            }
        }
        parts.join(", ")
    }

    pub fn name_to_string(name: *const CryptBlob) -> String {
        unsafe {
            if name.is_null() {
                return String::new();
            }
            let cb = (*name).cb_data as usize;
            let p = (*name).pb_data;
            if p.is_null() || cb == 0 {
                return String::new();
            }
            let data = std::slice::from_raw_parts(p, cb);
            decode_name_der(data)
        }
    }

    pub fn dup(ctx: *const CertContext) -> *const CertContext {
        unsafe { CertDuplicateCertificateContext(ctx) }
    }

    pub fn free(ctx: *const CertContext) {
        if !ctx.is_null() {
            unsafe {
                CertFreeCertificateContext(ctx);
            }
        }
    }

    /// 在已打开的存储中按指纹找证书，返回独立（duplicate）的上下文，调用方负责 free
    pub fn find_by_thumb(
        store: *mut c_void,
        thumb: &str,
    ) -> *const CertContext {
        let want = normalize_thumb(thumb);
        if want.is_empty() {
            return std::ptr::null();
        }
        unsafe {
            let mut p = CertEnumCertificatesInStore(store, std::ptr::null());
            while !p.is_null() {
                let cur = thumbprint(p);
                if cur.eq_ignore_ascii_case(&want) {
                    let d = dup(p);
                    CertFreeCertificateContext(p);
                    return d;
                }
                p = CertEnumCertificatesInStore(store, p);
            }
        }
        std::ptr::null()
    }

    pub fn decode_certificates(bytes: &[u8]) -> Vec<Vec<u8>> {
        let text = String::from_utf8_lossy(bytes);
        let mut out = Vec::new();
        let mut rest = text.as_ref();
        let begin = "-----BEGIN CERTIFICATE-----";
        let end = "-----END CERTIFICATE-----";
        while let Some(s) = rest.find(begin) {
            let after = &rest[s + begin.len()..];
            let e = match after.find(end) {
                Some(i) => i,
                None => break,
            };
            let body: String = after[..e]
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect();
            if let Ok(decoded) =
                base64::Engine::decode(&base64::engine::general_purpose::STANDARD, &body)
            {
                if !decoded.is_empty() {
                    out.push(decoded);
                }
            }
            rest = &after[e + end.len()..];
        }
        if out.is_empty() {
            let mut raw = bytes.to_vec();
            if raw.starts_with(&[0xEF, 0xBB, 0xBF]) {
                raw.drain(0..3);
            }
            if !raw.is_empty() {
                out.push(raw);
            }
        }
        out
    }
}

use crypt::{
    CertContext, CryptBlob, StoreHandle, CERT_KEY_CONTEXT_PROP_ID, CERT_KEY_PROV_INFO_PROP_ID,
    CERT_STORE_ADD_ALWAYS, CERT_STORE_ADD_REPLACE_EXISTING, CRYPT_EXPORTABLE,
    CRYPT_MACHINE_KEYSET, EXPORT_PRIVATE_KEYS, PKCS_7_ASN_ENCODING, X509_ASN_ENCODING,
};

fn date_from_systemtime_local(dt: &scm_sys::time::LocalDateTime) -> String {
    format!("{:04}-{:02}-{:02}", dt.year, dt.month, dt.day)
}

fn cert_row(p: *const CertContext, loc: &str) -> Value {
    let (subject, issuer, not_before, not_after, days_left) = unsafe {
        let info = (*p).p_cert_info;
        if info.is_null() {
            (
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                0i64,
            )
        } else {
            let subject = crypt::name_to_string(&(*info).subject as *const CryptBlob);
            let issuer = crypt::name_to_string(&(*info).issuer as *const CryptBlob);
            let before_dt = filetime_to_local(&(*info).not_before);
            let after_dt = filetime_to_local(&(*info).not_after);
            let not_before = before_dt
                .as_ref()
                .map(date_from_systemtime_local)
                .unwrap_or_default();
            let not_after = after_dt
                .as_ref()
                .map(date_from_systemtime_local)
                .unwrap_or_default();
            let days = match (&after_dt, naivedt(&LocalDateTime::now())) {
                (Some(a), Some(now)) => match naivedt(a) {
                    Some(na) => floor_div((na - now).num_seconds(), 86400),
                    None => 0,
                },
                _ => 0,
            };
            (subject, issuer, not_before, not_after, days)
        }
    };
    let has_key = crypt::has_prop(p, CERT_KEY_PROV_INFO_PROP_ID)
        || crypt::has_prop(p, CERT_KEY_CONTEXT_PROP_ID);
    let friendly = crypt::friendly_name(p);
    let thumb = crypt::thumbprint(p);
    json!({
        "Subject": subject,
        "Issuer": issuer,
        "Thumbprint": thumb,
        "NotBefore": not_before,
        "NotAfter": not_after,
        "DaysLeft": days_left,
        "HasPrivateKey": has_key,
        "FriendlyName": friendly,
        "Location": loc,
        "Expired": days_left < 0,
        "Expiring": days_left >= 0 && days_left <= 30,
    })
}

fn collect_cert_rows(loc: &str, ctx: Option<&Ctx>) -> Vec<Value> {
    let store = match crypt::open_system_store(loc, true) {
        Ok(s) => s,
        Err(e) => {
            if let Some(c) = ctx {
                write_log(c, &format!("读取证书失败：{}", e), "WARN");
            }
            return Vec::new();
        }
    };
    let mut rows = Vec::new();
    unsafe {
        let mut p = crypt::CertEnumCertificatesInStore(store.0, std::ptr::null());
        while !p.is_null() {
            rows.push(cert_row(p, loc));
            p = crypt::CertEnumCertificatesInStore(store.0, p);
        }
    }
    rows.sort_by(|a, b| {
        let an = a.get("NotAfter").and_then(|v| v.as_str()).unwrap_or("");
        let bn = b.get("NotAfter").and_then(|v| v.as_str()).unwrap_or("");
        an.cmp(bn)
    });
    rows
}

fn cert_list(mode: &str, args: &Value) -> Result<(Value, Vec<Value>), String> {
    let raw_loc = opt_str(args, "Location", "My");
    let loc = crypt::normalize_location(&raw_loc, true)?;
    let items = collect_cert_rows(&loc, None);
    let data = json!({ "Location": loc, "Count": items.len() });
    Ok((data, items))
}

fn cert_expiring(mode: &str, args: &Value) -> Result<(Value, Vec<Value>), String> {
    let days = opt_int(args, "Days", 30);
    let mut rows: Vec<Value> = Vec::new();
    for loc in ["My", "Root", "CA", "TrustedPeople"] {
        for r in collect_cert_rows(loc, None) {
            let dl = r.get("DaysLeft").and_then(|v| v.as_i64()).unwrap_or(0);
            if dl <= days {
                rows.push(r);
            }
        }
    }
    rows.sort_by(|a, b| {
        let an = a.get("DaysLeft").and_then(|v| v.as_i64()).unwrap_or(0);
        let bn = b.get("DaysLeft").and_then(|v| v.as_i64()).unwrap_or(0);
        an.cmp(&bn)
    });
    let data = json!({ "Days": days, "Count": rows.len() });
    Ok((data, rows))
}

fn cert_import(mode: &str, args: &Value, ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let path = opt_str(args, "Path", "");
    let password = opt_str(args, "Password", "");
    let raw_loc = opt_str(args, "Location", "My");
    let dry_run = opt_bool_maint(args, "DryRun", false);
    let loc = crypt::normalize_location(&raw_loc, false)?;
    if !Path::new(&path).exists() {
        return Err(format!("证书文件不存在：{}", path));
    }
    if dry_run {
        write_log(
            ctx,
            &format!("[预览] 将导入证书 {} → LocalMachine\\{}", path, loc),
            "DRY",
        );
        return Ok((json!({ "Ok": true }), Vec::new()));
    }
    let bytes = fs::read(&path).map_err(|e| format!("读取证书文件失败：{}", e))?;
    let ext = Path::new(&path)
        .extension()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let store = crypt::open_system_store(&loc, false)?;
    if ext == "pfx" || ext == "p12" {
        let blob = CryptBlob {
            cb_data: bytes.len() as u32,
            pb_data: bytes.as_ptr() as *mut u8,
        };
        let pwd = to_wide(&password);
        let tmp = unsafe {
            crypt::PFXImportCertStore(&blob, pwd.as_ptr(), CRYPT_EXPORTABLE | CRYPT_MACHINE_KEYSET)
        };
        if tmp.is_null() {
            return Err(format!("导入 PFX 失败：{}", crypt::last_err()));
        }
        let tmp_store = StoreHandle(tmp);
        let mut err: Option<String> = None;
        unsafe {
            let mut p = crypt::CertEnumCertificatesInStore(tmp_store.0, std::ptr::null());
            while !p.is_null() {
                if crypt::CertAddCertificateContextToStore(
                    store.0,
                    p,
                    CERT_STORE_ADD_REPLACE_EXISTING,
                    std::ptr::null_mut(),
                ) == 0
                {
                    err = Some(format!("导入证书失败：{}", crypt::last_err()));
                }
                p = crypt::CertEnumCertificatesInStore(tmp_store.0, p);
            }
        }
        if let Some(e) = err {
            return Err(e);
        }
    } else {
        let ders = crypt::decode_certificates(&bytes);
        if ders.is_empty() {
            return Err(format!("证书文件格式无法识别：{}", path));
        }
        for der in ders {
            let ok = unsafe {
                crypt::CertAddEncodedCertificateToStore(
                    store.0,
                    X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
                    der.as_ptr(),
                    der.len() as u32,
                    CERT_STORE_ADD_REPLACE_EXISTING,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                return Err(format!("导入证书失败：{}", crypt::last_err()));
            }
        }
    }
    drop(store);
    write_log(
        ctx,
        &format!("已导入证书：{} → LocalMachine\\{}", path, loc),
        "OK",
    );
    Ok((json!({ "Ok": true }), Vec::new()))
}

fn cert_export(mode: &str, args: &Value, ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let thumb = opt_str(args, "Thumbprint", "");
    let path = opt_str(args, "Path", "");
    let fmt_raw = opt_str(args, "Format", "cer");
    let fmt = match fmt_raw.trim().to_ascii_lowercase().as_str() {
        "cer" | "1" => "cer".to_string(),
        "pfx" | "2" => "pfx".to_string(),
        _ => return Err(format!("不支持的导出格式：{}", fmt_raw)),
    };
    let password = opt_str(args, "Password", "");
    let raw_loc = opt_str(args, "Location", "My");
    let dry_run = opt_bool_maint(args, "DryRun", false);
    let loc = crypt::normalize_location(&raw_loc, false)?;

    let store = crypt::open_system_store(&loc, true)?;
    let p = crypt::find_by_thumb(store.0, &thumb);
    if p.is_null() {
        return Err(format!("找不到证书：{}", thumb));
    }
    if dry_run {
        crypt::free(p);
        write_log(
            ctx,
            &format!("[预览] 将导出证书 {} → {}", thumb, path),
            "DRY",
        );
        return Ok((json!({ "Ok": true, "Path": path }), Vec::new()));
    }
    if let Some(parent) = Path::new(&path).parent() {
        if !parent.as_os_str().is_empty() {
            ensure_dir(parent).map_err(|e| format!("创建目录失败：{}", e))?;
        }
    }
    if fmt == "pfx" {
        let mem = crypt::open_memory_store()?;
        let added = unsafe {
            crypt::CertAddCertificateContextToStore(
                mem.0,
                p,
                CERT_STORE_ADD_ALWAYS,
                std::ptr::null_mut(),
            )
        };
        if added == 0 {
            crypt::free(p);
            return Err(format!("导出证书失败：{}", crypt::last_err()));
        }
        let pwd = to_wide(&password);
        let mut blob = CryptBlob {
            cb_data: 0,
            pb_data: std::ptr::null_mut(),
        };
        let r1 = unsafe {
            crypt::PFXExportCertStore(mem.0, &mut blob, pwd.as_ptr(), EXPORT_PRIVATE_KEYS)
        };
        if r1 == 0 || blob.cb_data == 0 {
            crypt::free(p);
            return Err(format!("导出 PFX 失败：{}", crypt::last_err()));
        }
        let mut buf = vec![0u8; blob.cb_data as usize];
        blob.pb_data = buf.as_mut_ptr();
        let r2 = unsafe {
            crypt::PFXExportCertStore(mem.0, &mut blob, pwd.as_ptr(), EXPORT_PRIVATE_KEYS)
        };
        if r2 == 0 {
            crypt::free(p);
            return Err(format!("导出 PFX 失败：{}", crypt::last_err()));
        }
        buf.truncate(blob.cb_data as usize);
        fs::write(&path, &buf).map_err(|e| format!("写入证书文件失败：{}", e))?;
    } else {
        let der = unsafe {
            std::slice::from_raw_parts((*p).pb_cert_encoded, (*p).cb_cert_encoded as usize)
        };
        fs::write(&path, der).map_err(|e| format!("写入证书文件失败：{}", e))?;
    }
    crypt::free(p);
    write_log(ctx, &format!("已导出证书：{}", path), "OK");
    Ok((json!({ "Ok": true, "Path": path }), Vec::new()))
}

fn cert_remove(mode: &str, args: &Value, ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let thumb = opt_str(args, "Thumbprint", "");
    let raw_loc = opt_str(args, "Location", "My");
    let dry_run = opt_bool_maint(args, "DryRun", false);
    let loc = crypt::normalize_location(&raw_loc, false)?;

    let store = crypt::open_system_store(&loc, dry_run)?;
    let p = crypt::find_by_thumb(store.0, &thumb);
    if p.is_null() {
        return Err(format!("找不到证书：{}", thumb));
    }
    if dry_run {
        crypt::free(p);
        write_log(ctx, &format!("[预览] 将删除证书 {}", thumb), "DRY");
        return Ok((json!({ "Ok": true }), Vec::new()));
    }
    let ok = unsafe { crypt::CertDeleteCertificateFromStore(p) };
    if ok == 0 {
        // CertDeleteCertificateFromStore 失败时也可能已释放上下文，不再重复 free
        let msg = crypt::last_err();
        return Err(format!("删除证书失败：{}", msg));
    }
    write_log(ctx, &format!("已删除证书 {}", thumb), "OK");
    Ok((json!({ "Ok": true }), Vec::new()))
}

// ---------------------------------------------------------------- 简单 XML 属性解析（IIS）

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
    let mut i = 0usize;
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

fn xml_tag_blocks(xml: &str, tag: &str) -> Vec<(HashMap<String, String>, usize, usize)> {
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

fn cert_iis(mode: &str) -> Result<(Value, Vec<Value>), String> {
    let cfg_path = Path::new(&system_root())
        .join("System32")
        .join("inetsrv")
        .join("config")
        .join("applicationHost.config");
    let xml = match fs::read(&cfg_path) {
        Ok(b) => String::from_utf8_lossy(&b).trim_start_matches('\u{feff}').to_string(),
        Err(_) => {
            return Ok((json!({ "Count": 0 }), Vec::new()));
        }
    };
    let mut cert_subjects: HashMap<String, String> = HashMap::new();
    for r in collect_cert_rows("My", None) {
        if let (Some(t), Some(s)) = (
            r.get("Thumbprint").and_then(|v| v.as_str()),
            r.get("Subject").and_then(|v| v.as_str()),
        ) {
            cert_subjects.insert(t.to_ascii_uppercase(), s.to_string());
        }
    }
    let mut rows = Vec::new();
    let lower = xml.to_ascii_lowercase();
    for (attrs, _start, end) in xml_tag_blocks(&xml, "site") {
        let site = attrs.get("name").cloned().unwrap_or_default();
        let close = lower[end..].find("</site>").map(|i| end + i).unwrap_or(xml.len());
        let block = &xml[end..close];
        for (battrs, _, _) in xml_tag_blocks(block, "binding") {
            let binding = battrs.get("bindinginformation").cloned().unwrap_or_default();
            let protocol = battrs.get("protocol").cloned().unwrap_or_default();
            let hash = battrs.get("certificatehash").cloned().unwrap_or_default();
            let cert_name = if hash.is_empty() {
                String::new()
            } else {
                cert_subjects
                    .get(&hash.to_ascii_uppercase())
                    .cloned()
                    .unwrap_or_default()
            };
            rows.push(json!({
                "Site": site,
                "Binding": binding,
                "Protocol": protocol,
                "CertHash": hash,
                "CertName": cert_name,
            }));
        }
    }
    let data = json!({ "Count": rows.len() });
    Ok((data, rows))
}

// ---------------------------------------------------------------- WMI COM 封装

#[allow(dead_code)]
mod wmi {
    use std::ffi::c_void;

    use windows_sys::core::GUID;
    use windows_sys::Win32::Foundation::{SysAllocString, SysFreeString, SysStringLen};
    use windows_sys::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoInitializeSecurity, CoSetProxyBlanket, CoUninitialize,
        CLSCTX_INPROC_SERVER, COINIT_DISABLE_OLE1DDE, COINIT_MULTITHREADED, EOAC_NONE,
        RPC_C_AUTHN_LEVEL_DEFAULT, RPC_C_IMP_LEVEL_IMPERSONATE, SAFEARRAY,
    };
    use windows_sys::Win32::System::Ole::{
        SafeArrayGetElement, SafeArrayGetLBound, SafeArrayGetUBound,
    };
    use windows_sys::Win32::System::Variant::{
        VariantClear, VARIANT, VT_ARRAY, VT_BOOL, VT_BSTR, VT_DATE, VT_EMPTY, VT_I1, VT_I2,
        VT_I4, VT_I8, VT_INT, VT_NULL, VT_R4, VT_R8, VT_UI1, VT_UI2, VT_UI4, VT_UI8, VT_UINT,
        VT_UNKNOWN,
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
    const IID_IWBEM_CLASS_OBJECT: GUID =
        guid(0xDC12A681, 0x737F, 0x11CF, [0x88, 0x4D, 0x00, 0xAA, 0x00, 0x4B, 0x2E, 0x24]);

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

    fn bstr_from_union(v: &VARIANT) -> BstrPtr {
        unsafe { v.Anonymous.Anonymous.Anonymous.bstrVal }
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
                    let s = bstr_to_string(bstr_from_union(v));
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
        if raw_vt & VT_ARRAY != 0 {
            let items = var_array_i64(v);
            if !items.is_empty() {
                return items
                    .iter()
                    .map(|n| n.to_string())
                    .collect::<Vec<_>>()
                    .join(" ");
            }
            let list = var_array_strings(v);
            return list.join(" ");
        }
        let vt = raw_vt & 0x0FFF;
        unsafe {
            match vt {
                VT_BSTR => bstr_to_string(bstr_from_union(v)),
                VT_DATE => ole_date_to_string(v.Anonymous.Anonymous.Anonymous.date),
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

    fn var_to_bool(v: &VARIANT) -> bool {
        let vt = var_vt(v) & 0x0FFF;
        unsafe {
            match vt {
                VT_BOOL => v.Anonymous.Anonymous.Anonymous.boolVal != 0,
                VT_BSTR => {
                    let s = bstr_to_string(bstr_from_union(v));
                    let t = s.trim().to_ascii_lowercase();
                    t == "true" || t == "1"
                }
                VT_NULL | VT_EMPTY => false,
                _ => var_i64(v).map(|x| x != 0).unwrap_or(false),
            }
        }
    }

    fn array_bounds(psa: *const SAFEARRAY) -> Option<(i32, i32)> {
        if psa.is_null() {
            return None;
        }
        unsafe {
            let mut lb: i32 = 0;
            let mut ub: i32 = 0;
            if SafeArrayGetLBound(psa, 1, &mut lb) < 0 {
                return None;
            }
            if SafeArrayGetUBound(psa, 1, &mut ub) < 0 {
                return None;
            }
            Some((lb, ub))
        }
    }

    fn var_array_strings(v: &VARIANT) -> Vec<String> {
        if var_vt(v) & VT_ARRAY == 0 {
            return Vec::new();
        }
        let psa = unsafe { v.Anonymous.Anonymous.Anonymous.parray };
        let (lb, ub) = match array_bounds(psa) {
            Some(b) => b,
            None => return Vec::new(),
        };
        let mut out = Vec::new();
        if lb <= ub && ub - lb < 100000 {
            for idx in lb..=ub {
                let mut b: BstrPtr = std::ptr::null();
                let hr = unsafe {
                    SafeArrayGetElement(psa, &idx, &mut b as *mut _ as *mut c_void)
                };
                if hr >= 0 && !b.is_null() {
                    out.push(bstr_to_string(b));
                    unsafe {
                        SysFreeString(b);
                    }
                }
            }
        }
        out
    }

    fn var_array_i64(v: &VARIANT) -> Vec<i64> {
        let raw_vt = var_vt(v);
        if raw_vt & VT_ARRAY == 0 {
            return Vec::new();
        }
        let base = raw_vt & 0x0FFF;
        if base == VT_BSTR {
            return Vec::new();
        }
        let psa = unsafe { v.Anonymous.Anonymous.Anonymous.parray };
        let (lb, ub) = match array_bounds(psa) {
            Some(b) => b,
            None => return Vec::new(),
        };
        let mut out = Vec::new();
        if lb <= ub && ub - lb < 100000 {
            for idx in lb..=ub {
                let mut raw = [0u8; 8];
                let hr = unsafe {
                    SafeArrayGetElement(psa, &idx, raw.as_mut_ptr() as *mut c_void)
                };
                if hr >= 0 {
                    let n = match base {
                        VT_I1 => raw[0] as i8 as i64,
                        VT_UI1 => raw[0] as i64,
                        VT_I2 => i16::from_le_bytes([raw[0], raw[1]]) as i64,
                        VT_UI2 => u16::from_le_bytes([raw[0], raw[1]]) as i64,
                        VT_I4 | VT_INT => i32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]) as i64,
                        VT_UI4 | VT_UINT => u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]) as i64,
                        VT_I8 => i64::from_le_bytes(raw),
                        VT_UI8 => u64::from_le_bytes(raw) as i64,
                        VT_R4 => f32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]) as i64,
                        VT_R8 => f64::from_le_bytes(raw) as i64,
                        VT_BOOL => (u16::from_le_bytes([raw[0], raw[1]]) != 0) as i64,
                        _ => 0,
                    };
                    out.push(n);
                }
            }
        }
        out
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
                    namespace, hr as u32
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
            var_i64(&v.0).or_else(|| var_array_i64(&v.0).first().copied())
        }

        pub fn get_bool(&self, name: &str) -> bool {
            match self.get_var(name) {
                Some(v) => var_to_bool(&v.0),
                None => false,
            }
        }

        pub fn get_strings(&self, name: &str) -> Vec<String> {
            let v = match self.get_var(name) {
                Some(v) => v,
                None => return Vec::new(),
            };
            if var_vt(&v.0) & VT_ARRAY != 0 {
                var_array_strings(&v.0)
            } else {
                let s = var_string(&v.0);
                if s.is_empty() {
                    Vec::new()
                } else {
                    vec![s]
                }
            }
        }

        pub fn get_i64s(&self, name: &str) -> Vec<i64> {
            let v = match self.get_var(name) {
                Some(v) => v,
                None => return Vec::new(),
            };
            var_array_i64(&v.0)
        }
    }
}

use wmi::{Wmi, WmiObj};

// ---------------------------------------------------------------- 驱动与硬件健康

fn driver_date_to_ymd(raw: &str) -> String {
    let t = raw.trim();
    if t.is_empty() {
        return String::new();
    }
    let bytes = t.as_bytes();
    if bytes.len() >= 8 && bytes[..8].iter().all(|b| b.is_ascii_digit()) {
        return format!("{}-{}-{}", &t[0..4], &t[4..6], &t[6..8]);
    }
    if t.len() >= 10 {
        let head = &t[..10];
        if head.as_bytes()[4] == b'-' && head.as_bytes()[7] == b'-' {
            return head.to_string();
        }
        if head.as_bytes()[4] == b'/' && head.as_bytes()[7] == b'/' {
            return head.replace('/', "-");
        }
    }
    t.to_string()
}

fn wmi_fail_ld(code: i64) -> String {
    if code == 0 {
        "OK".to_string()
    } else {
        format!("问题代码 {}", code)
    }
}

fn query_pnp_error_codes(w: &Wmi) -> HashMap<String, i64> {
    let mut map = HashMap::new();
    if let Ok(objs) = w.query("SELECT DeviceID, ConfigManagerErrorCode FROM Win32_PnPEntity") {
        for o in objs {
            let id = o.get_string("DeviceID");
            if id.is_empty() {
                continue;
            }
            let code = o.get_i64("ConfigManagerErrorCode").unwrap_or(0);
            map.insert(id.to_ascii_lowercase(), code);
        }
    }
    map
}

fn driver_list(_mode: &str) -> Result<(Value, Vec<Value>), String> {
    let mut rows: Vec<(String, Value)> = Vec::new();
    {
        let _com = wmi::ComGuard::init();
        if let Ok(w) = Wmi::connect("root\\cimv2") {
            let codes = query_pnp_error_codes(&w);
            if let Ok(objs) = w.query(
                "SELECT DeviceName, DeviceClass, DriverVersion, DriverDate, DriverProviderName, InfName, IsSigned, DeviceID FROM Win32_PnPSignedDriver",
            ) {
                for d in objs {
                    let device = d.get_string("DeviceName");
                    if device.is_empty()
                        && d.get_string("DeviceID").is_empty()
                        && d.get_string("DriverVersion").is_empty()
                    {
                        continue;
                    }
                    let device_id = d.get_string("DeviceID");
                    let code = codes
                        .get(&device_id.to_ascii_lowercase())
                        .copied()
                        .unwrap_or(0);
                    let date_raw = d.get_string("DriverDate");
                    let row = json!({
                        "Device": device,
                        "Class": d.get_string("DeviceClass"),
                        "Version": d.get_string("DriverVersion"),
                        "Date": driver_date_to_ymd(&date_raw),
                        "Provider": d.get_string("DriverProviderName"),
                        "Inf": d.get_string("InfName"),
                        "Signed": d.get_bool("IsSigned"),
                        "Status": wmi_fail_ld(code),
                        "DeviceId": device_id,
                    });
                    rows.push((device.to_lowercase(), row));
                }
            }
        }
    }
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    let items: Vec<Value> = rows.into_iter().map(|(_, v)| v).collect();
    let data = json!({ "Count": items.len() });
    Ok((data, items))
}

fn driver_problems(_mode: &str) -> Result<(Value, Vec<Value>), String> {
    let mut rows = Vec::new();
    {
        let _com = wmi::ComGuard::init();
        if let Ok(w) = Wmi::connect("root\\cimv2") {
            if let Ok(objs) = w.query(
                "SELECT Name, PNPClass, ConfigManagerErrorCode, Status, DeviceID FROM Win32_PnPEntity",
            ) {
                for p in objs {
                    let code = p.get_i64("ConfigManagerErrorCode").unwrap_or(0);
                    if code == 0 {
                        continue;
                    }
                    rows.push(json!({
                        "Device": p.get_string("Name"),
                        "Class": p.get_string("PNPClass"),
                        "Code": code,
                        "Status": p.get_string("Status"),
                        "DeviceId": p.get_string("DeviceID"),
                    }));
                }
            }
        }
    }
    let data = json!({ "Count": rows.len() });
    Ok((data, rows))
}

fn media_type_name(v: Option<i64>) -> String {
    match v {
        Some(3) => "HDD".to_string(),
        Some(4) => "SSD".to_string(),
        Some(5) => "SCM".to_string(),
        Some(0) | None => "Unspecified".to_string(),
        Some(other) => other.to_string(),
    }
}

fn health_status_name(v: Option<i64>) -> String {
    match v {
        Some(0) => "Healthy".to_string(),
        Some(1) => "Warning".to_string(),
        Some(2) => "Unhealthy".to_string(),
        Some(5) => "Unknown".to_string(),
        Some(other) => other.to_string(),
        None => String::new(),
    }
}

fn operational_status_name(v: i64) -> String {
    match v {
        0 => "Unknown".to_string(),
        2 => "OK".to_string(),
        3 => "Degraded".to_string(),
        4 => "Stressed".to_string(),
        5 => "Predictive Failure".to_string(),
        6 => "Error".to_string(),
        7 => "Non-Recoverable Error".to_string(),
        8 => "Starting".to_string(),
        9 => "Stopping".to_string(),
        10 => "Stopped".to_string(),
        11 => "In Service".to_string(),
        12 => "No Contact".to_string(),
        13 => "Lost Communication".to_string(),
        14 => "Missing".to_string(),
        15 => "Dormant".to_string(),
        16 => "Requires Reset".to_string(),
        17 => "Requires Reset".to_string(),
        18 => "Media Backup".to_string(),
        other => other.to_string(),
    }
}

fn opt_num_or_empty(v: Option<i64>) -> Value {
    match v {
        Some(n) => json!(n),
        None => json!(""),
    }
}

fn disk_health_from_storage(w: &Wmi) -> Result<Vec<Value>, String> {
    let sw = Wmi::connect("root\\Microsoft\\Windows\\Storage")?;
    let disks = sw.query("SELECT FriendlyName, MediaType, Size, HealthStatus, OperationalStatus, DeviceId, UniqueId FROM MSFT_PhysicalDisk")?;
    // 可靠性计数器（部分系统没有此 WMI 类，失败就留空）
    let mut counters: HashMap<String, WmiObj> = HashMap::new();
    if let Ok(list) = sw.query("SELECT Temperature, Wear, PowerOnHours, ReadErrorsTotal, DeviceId FROM MSFT_StorageReliabilityCounter") {
        for c in list {
            let id = c.get_string("DeviceId");
            if !id.is_empty() {
                counters.insert(id.to_ascii_lowercase(), c);
            }
        }
    }
    let mut rows = Vec::new();
    for d in disks {
        let fname = d.get_string("FriendlyName");
        let media = media_type_name(d.get_i64("MediaType"));
        let size = d.get_i64("Size").unwrap_or(0) as f64;
        let size_gb = size / 1024.0 / 1024.0 / 1024.0;
        let health = health_status_name(d.get_i64("HealthStatus"));
        let op = {
            let ints = d.get_i64s("OperationalStatus");
            if let Some(first) = ints.first() {
                operational_status_name(*first)
            } else if let Some(n) = d.get_i64("OperationalStatus") {
                operational_status_name(n)
            } else {
                d.get_string("OperationalStatus")
            }
        };
        let mut temp: Option<i64> = None;
        let mut wear: Option<i64> = None;
        let mut hours: Option<i64> = None;
        let mut read_err: Option<i64> = None;
        let did = d.get_string("DeviceId");
        let uid = d.get_string("UniqueId");
        let c = counters
            .get(&did.to_ascii_lowercase())
            .or_else(|| counters.get(&uid.to_ascii_lowercase()));
        if let Some(c) = c {
            temp = c.get_i64("Temperature");
            wear = c.get_i64("Wear");
            hours = c.get_i64("PowerOnHours");
            read_err = c.get_i64("ReadErrorsTotal");
        }
        rows.push(json!({
            "Disk": fname,
            "Media": media,
            "SizeGB": approx_with(size_gb, 10.0),
            "Health": health,
            "Operational": op,
            "Temperature": opt_num_or_empty(temp),
            "Wear": opt_num_or_empty(wear),
            "PowerOnHours": opt_num_or_empty(hours),
            "ReadErrors": opt_num_or_empty(read_err),
        }));
    }
    let _ = w;
    Ok(rows)
}

fn disk_health(_mode: &str) -> Result<(Value, Vec<Value>), String> {
    let mut rows = Vec::new();
    let mut used_storage = false;
    {
        let _com = wmi::ComGuard::init();
        if let Ok(w) = Wmi::connect("root\\cimv2") {
            match disk_health_from_storage(&w) {
                Ok(r) => {
                    rows = r;
                    used_storage = true;
                }
                Err(_) => {}
            }
            if !used_storage {
                if let Ok(objs) = w.query("SELECT Model, MediaType, Size, Status FROM Win32_DiskDrive") {
                    for d in objs {
                        let size = d.get_i64("Size").unwrap_or(0) as f64;
                        rows.push(json!({
                            "Disk": d.get_string("Model"),
                            "Media": d.get_string("MediaType"),
                            "SizeGB": approx_with(size / 1024.0 / 1024.0 / 1024.0, 10.0),
                            "Health": d.get_string("Status"),
                            "Operational": "",
                            "Temperature": "",
                            "Wear": "",
                            "PowerOnHours": "",
                            "ReadErrors": "",
                        }));
                    }
                }
            }
        }
    }
    let data = json!({ "Count": rows.len() });
    Ok((data, rows))
}

fn count_inf_files(dir: &Path) -> usize {
    let mut count = 0usize;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        if let Ok(rd) = fs::read_dir(&cur) {
            for ent in rd.flatten() {
                let p = ent.path();
                if p.is_dir() {
                    stack.push(p);
                } else if p
                    .extension()
                    .map(|e| e.eq_ignore_ascii_case("inf"))
                    .unwrap_or(false)
                {
                    count += 1;
                }
            }
        }
    }
    count
}

fn driver_export(mode: &str, args: &Value, ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let path = opt_str(args, "Path", "");
    let dry_run = opt_bool_maint(args, "DryRun", false);
    if dry_run {
        write_log(ctx, &format!("[预览] 将导出驱动到 {}", path), "DRY");
        return Ok((Value::Null, Vec::new()));
    }
    let dir = Path::new(&path);
    if !dir.exists() {
        ensure_dir(dir).map_err(|e| format!("创建目录失败：{}", e))?;
    }
    let out = run(
        &system32_tool("pnputil.exe"),
        &["/export-driver", "*", &path],
        None,
        600000,
    );
    let inf_count = count_inf_files(dir);
    write_log(
        ctx,
        &format!("驱动已导出到 {}（{} 个 inf）", path, inf_count),
        "OK",
    );
    let text = out.combined();
    if !text.trim().is_empty() {
        let tail: Vec<&str> = text.lines().rev().take(3).collect::<Vec<_>>().into_iter().rev().collect();
        write_log(ctx, &tail.join(" "), "INFO");
    }
    Ok((json!({ "Path": path, "InfCount": inf_count }), Vec::new()))
}

fn driver_import(mode: &str, args: &Value, ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let path = opt_str(args, "Path", "");
    let dry_run = opt_bool_maint(args, "DryRun", false);
    if !Path::new(&path).exists() {
        return Err(format!("驱动目录不存在：{}", path));
    }
    if dry_run {
        write_log(ctx, &format!("[预览] 将从 {} 导入驱动", path), "DRY");
        return Ok((Value::Null, Vec::new()));
    }
    let pattern = format!("{}\\*.inf", path.trim_end_matches('\\'));
    let out = run(
        &system32_tool("pnputil.exe"),
        &["/add-driver", &pattern, "/subdirs", "/install"],
        None,
        600000,
    );
    let text = out.combined();
    let tail: Vec<&str> = text.lines().rev().take(5).collect::<Vec<_>>().into_iter().rev().collect();
    write_log(ctx, &tail.join(" "), "OK");
    Ok((json!({ "Path": path, "Output": text.trim() }), Vec::new()))
}

// ---------------------------------------------------------------- 启动项

fn startup_store_path(ctx: &Ctx) -> PathBuf {
    let dir = ctx.join("state\\maint");
    let _ = ensure_dir(&dir);
    dir.join("startup-disabled.json")
}

fn startup_store(ctx: &Ctx) -> Vec<Value> {
    let p = startup_store_path(ctx);
    match read_json_file(&p) {
        Some(Value::Array(a)) => a.into_iter().filter(|v| v.is_object()).collect(),
        Some(v @ Value::Object(_)) => vec![v],
        _ => Vec::new(),
    }
}

fn save_startup_store(ctx: &Ctx, items: &[Value]) -> Result<(), String> {
    let p = startup_store_path(ctx);
    let text = serde_json::to_string_pretty(&Value::Array(items.to_vec()))
        .map_err(|e| format!("保存启动项配置失败：{}", e))?;
    write_text_utf8_no_bom(&p, &text).map_err(|e| format!("保存启动项配置失败：{}", e))
}

fn reg_hive(hive: &str) -> Option<winreg::RegKey> {
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    use winreg::RegKey;
    if hive.eq_ignore_ascii_case("HKLM") {
        Some(RegKey::predef(HKEY_LOCAL_MACHINE))
    } else if hive.eq_ignore_ascii_case("HKCU") {
        Some(RegKey::predef(HKEY_CURRENT_USER))
    } else {
        None
    }
}

fn reg_value_to_string(v: &winreg::RegValue) -> String {
    use winreg::enums::RegType;
    match v.vtype {
        RegType::REG_SZ | RegType::REG_EXPAND_SZ => {
            let mut u: Vec<u16> = v
                .bytes
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            while u.last() == Some(&0) {
                u.pop();
            }
            let s = String::from_utf16_lossy(&u);
            if v.vtype == RegType::REG_EXPAND_SZ {
                expand_env(&s)
            } else {
                s
            }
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
        RegType::REG_MULTI_SZ => {
            let mut parts = Vec::new();
            let mut cur: Vec<u16> = Vec::new();
            let mut idx = 0usize;
            let bytes = &v.bytes;
            while idx + 1 < bytes.len() {
                let u = u16::from_le_bytes([bytes[idx], bytes[idx + 1]]);
                idx += 2;
                if u == 0 {
                    if cur.is_empty() {
                        break;
                    }
                    parts.push(String::from_utf16_lossy(&cur));
                    cur.clear();
                } else {
                    cur.push(u);
                }
            }
            if !cur.is_empty() {
                parts.push(String::from_utf16_lossy(&cur));
            }
            parts.join(" ")
        }
        _ => String::new(),
    }
}

fn define_startup_reg_keys() -> Vec<(&'static str, &'static str, &'static str)> {
    vec![
        (
            "HKLM",
            "Software\\Microsoft\\Windows\\CurrentVersion\\Run",
            "HKLM Run",
        ),
        (
            "HKLM",
            "Software\\Microsoft\\Windows\\CurrentVersion\\RunOnce",
            "HKLM RunOnce",
        ),
        (
            "HKLM",
            "Software\\Wow6432Node\\Microsoft\\Windows\\CurrentVersion\\Run",
            "HKLM Run (32)",
        ),
        (
            "HKLM",
            "Software\\Wow6432Node\\Microsoft\\Windows\\CurrentVersion\\RunOnce",
            "HKLM RunOnce (32)",
        ),
        (
            "HKCU",
            "Software\\Microsoft\\Windows\\CurrentVersion\\Run",
            "HKCU Run",
        ),
        (
            "HKCU",
            "Software\\Microsoft\\Windows\\CurrentVersion\\RunOnce",
            "HKCU RunOnce",
        ),
    ]
}

fn startup_folder_user() -> String {
    use windows_sys::Win32::UI::Shell::SHGetFolderPathW;
    let mut buf = [0u16; 260];
    let hr = unsafe { SHGetFolderPathW(0, 0x0007, 0, 0, buf.as_mut_ptr()) };
    if hr >= 0 {
        let s = from_wide(&buf);
        if !s.is_empty() {
            return s;
        }
    }
    match std::env::var("APPDATA") {
        Ok(v) if !v.is_empty() => format!("{}\\Microsoft\\Windows\\Start Menu\\Programs\\Startup", v),
        _ => String::new(),
    }
}

fn startup_folder_public() -> String {
    match std::env::var("ProgramData") {
        Ok(v) if !v.is_empty() => format!("{}\\Microsoft\\Windows\\Start Menu\\Programs\\Startup", v),
        _ => {
            use windows_sys::Win32::UI::Shell::SHGetFolderPathW;
            let mut buf = [0u16; 260];
            let hr = unsafe { SHGetFolderPathW(0, 0x0017, 0, 0, buf.as_mut_ptr()) };
            if hr >= 0 {
                from_wide(&buf)
            } else {
                String::new()
            }
        }
    }
}

// Task Scheduler COM 小工具
fn open_task_service() -> Result<com::Dispatch, String> {
    let svc = com::create_instance(&com::CLSID_SCHEDULE, &com::IID_IDISPATCH)?;
    if svc.call("Connect", Vec::new()).is_err() {
        svc.call(
            "Connect",
            vec![
                com::Var::missing(),
                com::Var::missing(),
                com::Var::missing(),
                com::Var::missing(),
            ],
        )?;
    }
    Ok(svc)
}

fn task_state_num_name(n: i32) -> &'static str {
    match n {
        1 => "Disabled",
        2 => "Queued",
        3 => "Ready",
        4 => "Running",
        _ => "Unknown",
    }
}

fn task_folder_path(folder: &com::Dispatch) -> String {
    let mut p = folder
        .get("Path")
        .map(|v| v.as_string())
        .unwrap_or_else(|_| "\\".to_string());
    if p.is_empty() {
        p = "\\".to_string();
    }
    if !p.ends_with('\\') {
        p.push('\\');
    }
    p
}

fn task_coll_count(coll: &com::Dispatch) -> i32 {
    coll.get("Count").and_then(|v| v.as_i32()).unwrap_or(0)
}

fn task_coll_item(coll: &com::Dispatch, idx: i32) -> Result<com::Dispatch, String> {
    coll.call("Item", vec![com::Var::i32(idx)])?.into_dispatch()
}

fn walk_startup_tasks(folder: &com::Dispatch, rows: &mut Vec<Value>, depth: usize) {
    if depth > 32 {
        return;
    }
    let folder_path = task_folder_path(folder);
    let lower = folder_path.to_ascii_lowercase();
    if lower.starts_with("\\microsoft\\") {
        return;
    }
    if let Ok(coll) = folder.call("GetTasks", vec![com::Var::i32(1)]).and_then(|v| v.into_dispatch()) {
        let count = task_coll_count(&coll);
        for i in 1..=count {
            let task = match task_coll_item(&coll, i) {
                Ok(v) => v,
                Err(_) => continue,
            };
            let name = task.get("Name").map(|v| v.as_string()).unwrap_or_default();
            let def = match task.get("Definition").and_then(|v| v.into_dispatch()) {
                Ok(d) => d,
                Err(_) => continue,
            };
            let mut has = false;
            if let Ok(trs) = def.get("Triggers").and_then(|v| v.into_dispatch()) {
                let tc = task_coll_count(&trs);
                for j in 1..=tc {
                    if let Ok(t) = task_coll_item(&trs, j) {
                        let ty = t.get("Type").and_then(|v| v.as_i32()).unwrap_or(-1);
                        if ty == 8 || ty == 9 {
                            has = true;
                            break;
                        }
                    }
                }
            }
            if !has {
                continue;
            }
            let state_num = task.get("State").and_then(|v| v.as_i32()).unwrap_or(0);
            rows.push(json!({
                "Type": "Task",
                "Name": name,
                "Command": folder_path,
                "Source": "计划任务",
                "Enabled": state_num != 1,
                "Id": format!("task::{}{}", folder_path, name),
            }));
        }
    }
    if let Ok(folders) = folder.call("GetFolders", vec![com::Var::i32(0)]).and_then(|v| v.into_dispatch()) {
        let count = task_coll_count(&folders);
        for i in 1..=count {
            if let Ok(sub) = task_coll_item(&folders, i) {
                walk_startup_tasks(&sub, rows, depth + 1);
            }
        }
    }
}

fn get_startup_items(ctx: &Ctx) -> Vec<Value> {
    let mut rows: Vec<Value> = Vec::new();

    // 1) 注册表 Run / RunOnce（含 32 位）
    for (hive, key, source) in define_startup_reg_keys() {
        let root = match reg_hive(hive) {
            Some(r) => r,
            None => continue,
        };
        let k = match root.open_subkey(key) {
            Ok(k) => k,
            Err(_) => continue,
        };
        for (name, val) in k.enum_values().flatten() {
            if name.to_ascii_lowercase().starts_with("ps") {
                continue;
            }
            let cmd = reg_value_to_string(&val);
            rows.push(json!({
                "Type": "Registry",
                "Name": name.clone(),
                "Command": cmd,
                "Source": source,
                "Enabled": true,
                "Id": format!("reg::{}::{}::{}", hive, key, name),
            }));
        }
    }

    // 2) 启动文件夹
    for (folder, source) in [
        (startup_folder_user(), "用户启动文件夹"),
        (startup_folder_public(), "公共启动文件夹"),
    ] {
        if folder.is_empty() {
            continue;
        }
        if let Ok(rd) = fs::read_dir(&folder) {
            let mut files: Vec<(String, String)> = Vec::new();
            for ent in rd.flatten() {
                let p = ent.path();
                if !p.is_file() {
                    continue;
                }
                // PowerShell Get-ChildItem 默认不列隐藏 / 系统文件（例如 desktop.ini）
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    if let Ok(md) = ent.metadata() {
                        if (md.file_attributes() & 0x2) != 0 || (md.file_attributes() & 0x4) != 0 {
                            continue;
                        }
                    }
                }
                let full = p.to_string_lossy().into_owned();
                let name = p
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                files.push((name, full));
            }
            files.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
            for (name, full) in files {
                rows.push(json!({
                    "Type": "File",
                    "Name": name,
                    "Command": full.clone(),
                    "Source": source,
                    "Enabled": true,
                    "Id": format!("file::{}", full),
                }));
            }
        }
    }

    // 3) 服务 + 4) 计划任务 + 5) 启动项排序
    {
        let _com = wmi::ComGuard::init();
        if let Ok(w) = Wmi::connect("root\\cimv2") {
            if let Ok(objs) = w.query("SELECT Name, PathName, StartMode FROM Win32_Service") {
                for s in objs {
                    let mode = s.get_string("StartMode");
                    let ml = mode.to_ascii_lowercase();
                    if ml != "auto" && ml != "automatic" && ml != "disabled" {
                        continue;
                    }
                    let name = s.get_string("Name");
                    rows.push(json!({
                        "Type": "Service",
                        "Name": name.clone(),
                        "Command": s.get_string("PathName"),
                        "Source": format!("服务（{}）", mode),
                        "Enabled": !mode.eq_ignore_ascii_case("disabled"),
                        "Id": format!("svc::{}", name),
                    }));
                }
            }
        }
        if let Ok(svc) = open_task_service() {
            if let Ok(root) = svc
                .call("GetFolder", vec![com::Var::bstr("\\")])
                .and_then(|v| v.into_dispatch())
            {
                walk_startup_tasks(&root, &mut rows, 0);
            }
        }
    }
    let _ = ctx;
    rows.sort_by(|a, b| {
        let at = a.get("Type").and_then(|v| v.as_str()).unwrap_or("");
        let bt = b.get("Type").and_then(|v| v.as_str()).unwrap_or("");
        let an = a.get("Name").and_then(|v| v.as_str()).unwrap_or("");
        let bn = b.get("Name").and_then(|v| v.as_str()).unwrap_or("");
        at.to_lowercase()
            .cmp(&bt.to_lowercase())
            .then(an.to_lowercase().cmp(&bn.to_lowercase()))
    });
    rows
}

fn path_leaf(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn startup_list(_mode: &str, ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let mut items = get_startup_items(ctx);
    let store = startup_store(ctx);
    let mut ids: HashMap<String, bool> = HashMap::new();
    for i in &items {
        if let Some(id) = i.get("Id").and_then(|v| v.as_str()) {
            ids.insert(id.to_string(), true);
        }
    }
    for s in &store {
        let id = val_string(s.get("Id"), "");
        if id.is_empty() || ids.contains_key(&id) {
            continue;
        }
        let ty_raw = val_string(s.get("Type"), "");
        let (ty, name, cmd, source) = match ty_raw.as_str() {
            "Registry" => (
                "Registry",
                val_string(s.get("Name"), ""),
                val_string(s.get("Value"), ""),
                "已禁用（注册表）",
            ),
            "File" => {
                let orig = val_string(s.get("OriginalPath"), "");
                let leaf = path_leaf(&orig);
                ("File", leaf, orig, "已禁用（启动文件夹）")
            }
            "Service" => (
                "Service",
                val_string(s.get("Name"), ""),
                String::new(),
                "已禁用（服务）",
            ),
            _ => {
                let n = val_string(s.get("Name"), "");
                let leaf = path_leaf(&n);
                ("Task", leaf, String::new(), "已禁用（计划任务）")
            }
        };
        items.push(json!({
            "Type": ty,
            "Name": name,
            "Command": cmd,
            "Source": source,
            "Enabled": false,
            "Id": id,
        }));
    }
    items.sort_by(|a, b| {
        let at = a.get("Type").and_then(|v| v.as_str()).unwrap_or("");
        let bt = b.get("Type").and_then(|v| v.as_str()).unwrap_or("");
        let an = a.get("Name").and_then(|v| v.as_str()).unwrap_or("");
        let bn = b.get("Name").and_then(|v| v.as_str()).unwrap_or("");
        at.to_lowercase()
            .cmp(&bt.to_lowercase())
            .then(an.to_lowercase().cmp(&bn.to_lowercase()))
    });
    let data = json!({ "Count": items.len() });
    Ok((data, items))
}

fn set_service_start_type(name: &str, start_type: u32) -> Result<(), String> {
    use windows_sys::Win32::System::Services::{
        ChangeServiceConfigW, CloseServiceHandle, OpenSCManagerW, OpenServiceW,
        SC_MANAGER_CONNECT, SERVICE_CHANGE_CONFIG, SERVICE_NO_CHANGE,
    };
    let wname = to_wide(name);
    unsafe {
        let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
        if scm == 0 {
            return Err(format!("打开服务管理器失败：{}", scm_sys::last_error_message()));
        }
        let svc = OpenServiceW(scm, wname.as_ptr(), SERVICE_CHANGE_CONFIG);
        if svc == 0 {
            let msg = scm_sys::last_error_message();
            CloseServiceHandle(scm);
            return Err(format!("打开服务失败：{}", msg));
        }
        let ok = ChangeServiceConfigW(
            svc,
            SERVICE_NO_CHANGE,
            start_type,
            SERVICE_NO_CHANGE,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
        );
        let msg = if ok == 0 {
            Some(scm_sys::last_error_message())
        } else {
            None
        };
        CloseServiceHandle(svc);
        CloseServiceHandle(scm);
        match msg {
            Some(m) => Err(format!("设置服务启动类型失败：{}", m)),
            None => Ok(()),
        }
    }
}

fn query_service_start_mode(name: &str) -> Result<String, String> {
    use windows_sys::Win32::System::Services::{
        CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceConfigW,
        QUERY_SERVICE_CONFIGW, SC_MANAGER_CONNECT, SERVICE_QUERY_CONFIG,
    };
    let wname = to_wide(name);
    unsafe {
        let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
        if scm == 0 {
            return Err(format!("打开服务管理器失败：{}", scm_sys::last_error_message()));
        }
        let svc = OpenServiceW(scm, wname.as_ptr(), SERVICE_QUERY_CONFIG);
        if svc == 0 {
            let msg = scm_sys::last_error_message();
            CloseServiceHandle(scm);
            return Err(format!("找不到服务：{}（{}）", name, msg));
        }
        let mut needed: u32 = 0;
        QueryServiceConfigW(svc, std::ptr::null_mut(), 0, &mut needed);
        let mut mode = String::new();
        let mut err: Option<String> = None;
        if needed > 0 {
            let words = (needed as usize + 7) / 8;
            let mut buf = vec![0u64; words];
            let mut needed2: u32 = 0;
            if QueryServiceConfigW(
                svc,
                buf.as_mut_ptr() as *mut QUERY_SERVICE_CONFIGW,
                (words * 8) as u32,
                &mut needed2,
            ) != 0
            {
                let cfg = &*(buf.as_ptr() as *const QUERY_SERVICE_CONFIGW);
                mode = match cfg.dwStartType {
                    0 => "Boot".to_string(),
                    1 => "System".to_string(),
                    2 => "Auto".to_string(),
                    3 => "Manual".to_string(),
                    4 => "Disabled".to_string(),
                    _ => "Manual".to_string(),
                };
            } else {
                err = Some(scm_sys::last_error_message());
            }
        } else {
            err = Some(scm_sys::last_error_message());
        }
        CloseServiceHandle(svc);
        CloseServiceHandle(scm);
        match err {
            Some(e) => Err(format!("读取服务配置失败：{}", e)),
            None => Ok(mode),
        }
    }
}

fn start_type_from_mode(mode: &str) -> Option<u32> {
    match mode.trim().to_ascii_lowercase().as_str() {
        "boot" => Some(0),
        "system" => Some(1),
        "auto" | "automatic" => Some(2),
        "manual" => Some(3),
        "disabled" => Some(4),
        _ => None,
    }
}

fn get_task_state_raw(task_name: &str) -> Option<String> {
    let svc = open_task_service().ok()?;
    let root = svc
        .call("GetFolder", vec![com::Var::bstr("\\")])
        .and_then(|v| v.into_dispatch())
        .ok()?;
    let task = root
        .call("GetTask", vec![com::Var::bstr(task_name)])
        .and_then(|v| v.into_dispatch())
        .ok()?;
    let n = task.get("State").and_then(|v| v.as_i32()).unwrap_or(0);
    Some(task_state_num_name(n).to_string())
}

fn set_scheduled_task_enabled(task_path: &str, task_name: &str, enabled: bool) -> Result<(), String> {
    let svc = open_task_service()?;
    let req = if task_path.is_empty() || task_path == "\\" {
        "\\".to_string()
    } else {
        task_path.trim_end_matches('\\').to_string()
    };
    let folder = svc
        .call("GetFolder", vec![com::Var::bstr(&req)])
        .and_then(|v| v.into_dispatch())?;
    let task = folder
        .call("GetTask", vec![com::Var::bstr(task_name)])
        .and_then(|v| v.into_dispatch())?;
    task.put("Enabled", com::Var::bool_(enabled))
}

fn startup_toggle(mode: &str, args: &Value, ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let id = opt_str(args, "Id", "");
    let enabled = opt_bool_maint(args, "Enabled", true);
    let dry_run = opt_bool_maint(args, "DryRun", false);
    if id.is_empty() {
        return Err("缺少参数：Id".to_string());
    }
    let parts: Vec<&str> = id.split("::").collect();
    if parts.is_empty() {
        return Err(format!("未知启动项类型：{}", id));
    }
    let ty = parts[0];
    let mut store = startup_store(ctx);
    let rest_join = |from: usize| -> String {
        if parts.len() > from {
            parts[from..].join("::")
        } else {
            String::new()
        }
    };
    match ty {
        "reg" => {
            if parts.len() < 4 {
                return Err(format!("启动项 Id 格式不正确：{}", id));
            }
            let hive = parts[1].to_string();
            let key = parts[2].to_string();
            let name = rest_join(3);
            let ps = format!("{}:\\{}", hive, key);
            if enabled {
                let entry = store
                    .iter()
                    .find(|e| val_string(e.get("Id"), "").eq_ignore_ascii_case(&id))
                    .cloned();
                let entry = match entry {
                    Some(e) => e,
                    None => return Err(format!("没有找到被禁用的启动项：{}", id)),
                };
                if dry_run {
                    write_log(ctx, &format!("[预览] 恢复注册表启动项 {}", name), "DRY");
                    return Ok((json!({ "Id": id, "Enabled": enabled }), Vec::new()));
                }
                let root = reg_hive(&hive)
                    .ok_or_else(|| format!("未知注册表根：{}", hive))?;
                let (k, _) = root
                    .create_subkey(&key)
                    .map_err(|e| format!("打开注册表键失败：{}", e))?;
                let value = val_string(entry.get("Value"), "");
                k.set_value(&name, &value)
                    .map_err(|e| format!("写入注册表启动项失败：{}", e))?;
                store.retain(|e| !val_string(e.get("Id"), "").eq_ignore_ascii_case(&id));
            } else {
                if dry_run {
                    write_log(ctx, &format!("[预览] 禁用注册表启动项 {}", name), "DRY");
                    return Ok((json!({ "Id": id, "Enabled": enabled }), Vec::new()));
                }
                let root = reg_hive(&hive)
                    .ok_or_else(|| format!("未知注册表根：{}", hive))?;
                let k = root
                    .open_subkey_with_flags(&key, winreg::enums::KEY_READ | winreg::enums::KEY_WRITE)
                    .map_err(|e| format!("打开注册表键失败：{}", e))?;
                let raw = k
                    .get_raw_value(&name)
                    .map_err(|e| format!("找不到注册表启动项：{}（{}）", name, e))?;
                let value = reg_value_to_string(&raw);
                store.push(json!({
                    "Id": id,
                    "Type": "Registry",
                    "Hive": hive,
                    "Key": key,
                    "Name": name,
                    "Value": value,
                }));
                k.delete_value(&name)
                    .map_err(|e| format!("删除注册表启动项失败：{}", e))?;
            }
            save_startup_store(ctx, &store)?;
            write_log(
                ctx,
                &format!("注册表启动项 {} → {}", name, if enabled { "启用" } else { "禁用" }),
                "OK",
            );
            Ok((json!({ "Id": id, "Enabled": enabled }), Vec::new()))
        }
        "file" => {
            if parts.len() < 2 {
                return Err(format!("启动项 Id 格式不正确：{}", id));
            }
            let path = rest_join(1);
            if enabled {
                let entry = store
                    .iter()
                    .find(|e| val_string(e.get("Id"), "").eq_ignore_ascii_case(&id))
                    .cloned();
                let entry = match entry {
                    Some(e) => e,
                    None => return Err(format!("没有找到被禁用的启动项：{}", id)),
                };
                if dry_run {
                    write_log(ctx, &format!("[预览] 恢复启动文件 {}", path), "DRY");
                    return Ok((json!({ "Id": id, "Enabled": enabled }), Vec::new()));
                }
                let orig = val_string(entry.get("OriginalPath"), "");
                let stored = val_string(entry.get("StoredPath"), "");
                if let Some(parent) = Path::new(&orig).parent() {
                    ensure_dir(parent).map_err(|e| format!("创建目录失败：{}", e))?;
                }
                if Path::new(&orig).exists() {
                    let _ = fs::remove_file(&orig);
                }
                if fs::rename(&stored, &orig).is_err() {
                    fs::copy(&stored, &orig).map_err(|e| format!("恢复启动文件失败：{}", e))?;
                    let _ = fs::remove_file(&stored);
                }
                store.retain(|e| !val_string(e.get("Id"), "").eq_ignore_ascii_case(&id));
            } else {
                if dry_run {
                    write_log(ctx, &format!("[预览] 禁用启动文件 {}", path), "DRY");
                    return Ok((json!({ "Id": id, "Enabled": enabled }), Vec::new()));
                }
                let base = ctx.join("state\\maint\\startup-disabled");
                let dir = base.join(random_hex(32));
                ensure_dir(&dir).map_err(|e| format!("创建目录失败：{}", e))?;
                let leaf = path_leaf(&path);
                let stored = dir.join(&leaf);
                if fs::rename(&path, &stored).is_err() {
                    fs::copy(&path, &stored)
                        .map_err(|e| format!("移动启动文件失败：{}", e))?;
                    fs::remove_file(&path)
                        .map_err(|e| format!("移动启动文件失败：{}", e))?;
                }
                store.push(json!({
                    "Id": id,
                    "Type": "File",
                    "OriginalPath": path,
                    "StoredPath": stored.to_string_lossy(),
                }));
            }
            save_startup_store(ctx, &store)?;
            write_log(
                ctx,
                &format!("启动文件 {} → {}", path, if enabled { "启用" } else { "禁用" }),
                "OK",
            );
            Ok((json!({ "Id": id, "Enabled": enabled }), Vec::new()))
        }
        "svc" => {
            if parts.len() < 2 {
                return Err(format!("启动项 Id 格式不正确：{}", id));
            }
            let name = rest_join(1);
            if dry_run {
                write_log(
                    ctx,
                    &format!(
                        "[预览] 服务启动类型 {} → {}",
                        name,
                        if enabled { "Auto" } else { "Disabled" }
                    ),
                    "DRY",
                );
                return Ok((json!({ "Id": id, "Enabled": enabled }), Vec::new()));
            }
            if enabled {
                let entry = store
                    .iter()
                    .find(|e| val_string(e.get("Id"), "").eq_ignore_ascii_case(&id))
                    .cloned();
                let mode = entry
                    .as_ref()
                    .map(|e| val_string(e.get("PreviousMode"), ""))
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "Automatic".to_string());
                let st = start_type_from_mode(&mode)
                    .ok_or_else(|| format!("不支持的服务启动类型：{}", mode))?;
                set_service_start_type(&name, st)?;
                store.retain(|e| !val_string(e.get("Id"), "").eq_ignore_ascii_case(&id));
            } else {
                let prev = query_service_start_mode(&name)?;
                store.push(json!({
                    "Id": id,
                    "Type": "Service",
                    "Name": name,
                    "PreviousMode": prev,
                }));
                set_service_start_type(&name, 4)?;
            }
            save_startup_store(ctx, &store)?;
            write_log(
                ctx,
                &format!(
                    "服务 {} → {}",
                    name,
                    if enabled { "启用" } else { "禁用" }
                ),
                "OK",
            );
            Ok((json!({ "Id": id, "Enabled": enabled }), Vec::new()))
        }
        "task" => {
            if parts.len() < 2 {
                return Err(format!("启动项 Id 格式不正确：{}", id));
            }
            let full = rest_join(1);
            let (task_path, task_name) = match full.rfind('\\') {
                Some(ix) => (full[..=ix].to_string(), full[ix + 1..].to_string()),
                None => ("\\".to_string(), full.clone()),
            };
            if dry_run {
                write_log(
                    ctx,
                    &format!("[预览] 计划任务 {} → {}", full, if enabled { "启用" } else { "禁用" }),
                    "DRY",
                );
                return Ok((json!({ "Id": id, "Enabled": enabled }), Vec::new()));
            }
            let _com = com::ComGuard::init();
            set_scheduled_task_enabled(&task_path, &task_name, enabled)?;
            write_log(
                ctx,
                &format!("计划任务 {} → {}", full, if enabled { "启用" } else { "禁用" }),
                "OK",
            );
            Ok((json!({ "Id": id, "Enabled": enabled }), Vec::new()))
        }
        other => Err(format!("未知启动项类型：{}", other)),
    }
}

// ---------------------------------------------------------------- 系统状态备份

fn sysbackup_root(ctx: &Ctx) -> PathBuf {
    let dir = ctx.join("backup\\sysbackup");
    let _ = ensure_dir(&dir);
    dir
}

fn sysbackup_config_path(ctx: &Ctx) -> PathBuf {
    let dir = ctx.join("state\\maint");
    let _ = ensure_dir(&dir);
    dir.join("sysbackup.json")
}

struct SysBackupConfig {
    share: String,
    keep: i64,
    with_drivers: bool,
    full_registry: bool,
}

fn load_sysbackup_config(ctx: &Ctx) -> SysBackupConfig {
    let mut cfg = SysBackupConfig {
        share: String::new(),
        keep: 5,
        with_drivers: false,
        full_registry: false,
    };
    if let Some(j) = read_json_file(&sysbackup_config_path(ctx)) {
        cfg.share = val_string(j.get("Share"), "");
        cfg.keep = val_int(j.get("Keep"), 5);
        cfg.with_drivers = val_truthy(j.get("WithDrivers"), false);
        cfg.full_registry = val_truthy(j.get("FullRegistry"), false);
    }
    cfg
}

fn save_sysbackup_config(ctx: &Ctx, cfg: &SysBackupConfig) -> Result<(), String> {
    let v = json!({
        "Share": cfg.share,
        "Keep": cfg.keep,
        "WithDrivers": cfg.with_drivers,
        "FullRegistry": cfg.full_registry,
    });
    let text = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?;
    write_text_utf8_no_bom(&sysbackup_config_path(ctx), &text).map_err(|e| e.to_string())
}

fn backup_list(_mode: &str, ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let root = sysbackup_root(ctx);
    let mut rows: Vec<(std::time::SystemTime, Value)> = Vec::new();
    if let Ok(rd) = fs::read_dir(&root) {
        for ent in rd.flatten() {
            let p = ent.path();
            let md = match fs::metadata(&p) {
                Ok(m) => m,
                Err(_) => continue,
            };
            if !md.is_file() {
                continue;
            }
            let name = p
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            if !name.to_ascii_lowercase().ends_with(".zip") {
                continue;
            }
            let modified = md.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            let time_text = {
                let dt: chrono::DateTime<chrono::Local> = modified.into();
                dt.format("%Y-%m-%d %H:%M:%S").to_string()
            };
            let size_mb = round2(md.len() as f64 / 1048576.0);
            let row = json!({
                "File": name,
                "Time": time_text,
                "SizeMB": approx_with(size_mb, 100.0),
                "Path": p.to_string_lossy(),
            });
            rows.push((modified, row));
        }
    }
    rows.sort_by(|a, b| b.0.cmp(&a.0));
    let items: Vec<Value> = rows.into_iter().map(|(_, v)| v).collect();
    let data = json!({
        "Count": items.len(),
        "Root": root.to_string_lossy(),
    });
    Ok((data, items))
}

fn write_zip_dir(src_dir: &Path, zip_path: &Path) -> Result<(), String> {
    let file = fs::File::create(zip_path).map_err(|e| format!("创建备份压缩包失败：{}", e))?;
    let mut zw = zip::ZipWriter::new(file);
    let opts = zip::write::FileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    let mut stack: Vec<(PathBuf, String)> = vec![(src_dir.to_path_buf(), String::new())];
    while let Some((cur, rel)) = stack.pop() {
        let rd = match fs::read_dir(&cur) {
            Ok(r) => r,
            Err(_) => continue,
        };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for ent in entries {
            let p = ent.path();
            let name = ent.file_name().to_string_lossy().into_owned();
            let child_rel = if rel.is_empty() {
                name
            } else {
                format!("{}/{}", rel, name)
            };
            if p.is_dir() {
                let _ = zw.add_directory(child_rel.clone(), opts);
                stack.push((p, child_rel));
            } else if p.is_file() {
                let data = match fs::read(&p) {
                    Ok(d) => d,
                    Err(_) => continue,
                };
                zw.start_file(child_rel, opts)
                    .map_err(|e| format!("写入压缩包失败：{}", e))?;
                zw.write_all(&data)
                    .map_err(|e| format!("写入压缩包失败：{}", e))?;
            }
        }
    }
    zw.finish().map_err(|e| format!("写入压缩包失败：{}", e))?;
    Ok(())
}

fn export_tasks_xml(work: &Path) -> usize {
    let task_dir = work.join("tasks");
    let _ = ensure_dir(&task_dir);
    let mut n = 0usize;
    let svc = match open_task_service() {
        Ok(s) => s,
        Err(_) => return 0,
    };
    let root = match svc
        .call("GetFolder", vec![com::Var::bstr("\\")])
        .and_then(|v| v.into_dispatch())
    {
        Ok(r) => r,
        Err(_) => return 0,
    };
    fn walk(folder: &com::Dispatch, task_dir: &Path, n: &mut usize, depth: usize) {
        if depth > 32 {
            return;
        }
        let fp = task_folder_path(folder);
        if fp.to_ascii_lowercase().starts_with("\\microsoft\\") {
            return;
        }
        if let Ok(coll) = folder.call("GetTasks", vec![com::Var::i32(1)]).and_then(|v| v.into_dispatch()) {
            let count = task_coll_count(&coll);
            for i in 1..=count {
                let task = match task_coll_item(&coll, i) {
                    Ok(t) => t,
                    Err(_) => continue,
                };
                let name = task.get("Name").map(|v| v.as_string()).unwrap_or_default();
                let xml = task.get("Xml").map(|v| v.as_string()).unwrap_or_default();
                if xml.is_empty() {
                    continue;
                }
                let full = format!("{}{}", fp, name);
                let safe: String = full
                    .chars()
                    .map(|c| match c {
                        '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
                        other => other,
                    })
                    .collect();
                let _ = fs::write(task_dir.join(format!("{}.xml", safe)), xml.as_bytes());
                *n += 1;
            }
        }
        if let Ok(folders) = folder.call("GetFolders", vec![com::Var::i32(0)]).and_then(|v| v.into_dispatch()) {
            let count = task_coll_count(&folders);
            for i in 1..=count {
                if let Ok(sub) = task_coll_item(&folders, i) {
                    walk(&sub, task_dir, n, depth + 1);
                }
            }
        }
    }
    walk(&root, &task_dir, &mut n, 0);
    n
}

fn installed_software() -> Vec<Value> {
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    use winreg::RegKey;
    let roots = [
        (
            "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
            false,
        ),
        (
            "Software\\Wow6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
            false,
        ),
        (
            "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
            true,
        ),
    ];
    let mut rows: Vec<(String, Value)> = Vec::new();
    for (path, hkcu) in roots {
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
            let name = k
                .get_value::<String, _>("DisplayName")
                .unwrap_or_default();
            if name.is_empty() {
                continue;
            }
            let row = json!({
                "Name": name,
                "Version": k.get_value::<String, _>("DisplayVersion").unwrap_or_default(),
                "Publisher": k.get_value::<String, _>("Publisher").unwrap_or_default(),
                "InstallDate": k.get_value::<String, _>("InstallDate").unwrap_or_default(),
            });
            rows.push((name.to_lowercase(), row));
        }
    }
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    rows.into_iter().map(|(_, v)| v).collect()
}

fn new_sys_backup(
    ctx: &Ctx,
    out_dir: &str,
    with_drivers: bool,
    full_registry: bool,
    dry_run: bool,
) -> Result<Value, String> {
    let out = if out_dir.trim().is_empty() {
        sysbackup_root(ctx)
    } else {
        PathBuf::from(out_dir)
    };
    ensure_dir(&out).map_err(|e| format!("创建备份目录失败：{}", e))?;
    let work = std::env::temp_dir().join(format!("scm-sysbackup-{}", random_hex(8)));
    ensure_dir(&work).map_err(|e| format!("创建临时目录失败：{}", e))?;
    let mut parts: Vec<String> = Vec::new();
    let result = (|| -> Result<Value, String> {
        for sub in [
            "registry", "drivers", "certs", "tasks", "firewall", "inventory",
        ] {
            ensure_dir(&work.join(sub)).map_err(|e| format!("创建临时目录失败：{}", e))?;
        }
        if !dry_run {
            let _com = wmi::ComGuard::init();
            let reg_keys: Vec<&str> = if full_registry {
                vec![
                    "HKLM\\SYSTEM",
                    "HKLM\\SOFTWARE",
                    "HKLM\\SAM",
                    "HKLM\\SECURITY",
                    "HKCU",
                ]
            } else {
                vec![
                    "HKLM\\SYSTEM\\CurrentControlSet\\Services",
                    "HKLM\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion",
                    "HKLM\\SOFTWARE\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion",
                    "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion",
                ]
            };
            for k in reg_keys {
                let safe = k.replace('\\', "_");
                let file = work.join("registry").join(format!("{}.reg", safe));
                let file_str = file.to_string_lossy().into_owned();
                let _ = run(
                    &system32_tool("reg.exe"),
                    &["export", k, &file_str, "/y"],
                    None,
                    120000,
                );
                if file.exists() {
                    parts.push(format!("registry/{}.reg", safe));
                }
            }

            if with_drivers {
                let drv = work.join("drivers");
                let drv_str = drv.to_string_lossy().into_owned();
                let _ = run(
                    &system32_tool("pnputil.exe"),
                    &["/export-driver", "*", &drv_str],
                    None,
                    600000,
                );
                let inf = count_inf_files(&drv);
                parts.push(format!("drivers（{} 个 inf）", inf));
            } else {
                parts.push("drivers（未包含，勾选「包含驱动」后导出）".to_string());
            }

            // 证书（LocalMachine\My）
            let cert_dir = work.join("certs");
            let mut cert_n = 0usize;
            if let Ok(store) = crypt::open_system_store("My", true) {
                unsafe {
                    let mut p = crypt::CertEnumCertificatesInStore(store.0, std::ptr::null());
                    while !p.is_null() {
                        let thumb = crypt::thumbprint(p);
                        if !thumb.is_empty() {
                            let der = std::slice::from_raw_parts(
                                (*p).pb_cert_encoded,
                                (*p).cb_cert_encoded as usize,
                            );
                            if fs::write(cert_dir.join(format!("{}.cer", thumb)), der).is_ok() {
                                cert_n += 1;
                            }
                        }
                        p = crypt::CertEnumCertificatesInStore(store.0, p);
                    }
                }
            }
            parts.push(format!("certs（{} 个证书）", cert_n));

            let task_n = export_tasks_xml(&work);
            parts.push(format!("tasks（{} 个计划任务）", task_n));

            let fw = work.join("firewall").join("firewall.wfw");
            let fw_str = fw.to_string_lossy().into_owned();
            let _ = run(
                &system32_tool("netsh.exe"),
                &["advfirewall", "export", &fw_str],
                None,
                120000,
            );
            parts.push("firewall/firewall.wfw".to_string());

            // 资产清单
            let mut os_caption = String::new();
            let mut os_version = String::new();
            let mut ips: Vec<String> = Vec::new();
            if let Ok(w) = Wmi::connect("root\\cimv2") {
                if let Ok(objs) = w.query("SELECT Caption, Version FROM Win32_OperatingSystem") {
                    if let Some(o) = objs.first() {
                        os_caption = o.get_string("Caption");
                        os_version = o.get_string("Version");
                    }
                }
                if let Ok(objs) = w.query("SELECT IPAddress FROM Win32_NetworkAdapterConfiguration WHERE IPEnabled = True") {
                    for o in objs {
                        for ip in o.get_strings("IPAddress") {
                            if ip != "127.0.0.1" && ip.contains('.') {
                                ips.push(ip);
                            }
                        }
                    }
                }
            }
            let inventory = json!({
                "Time": now_roundtrip(),
                "Computer": computer_name(),
                "OS": os_caption,
                "Version": os_version,
                "IP": ips,
                "Software": installed_software(),
            });
            let inv_text = serde_json::to_string_pretty(&inventory).unwrap_or_else(|_| "{}".to_string());
            let _ = write_text_utf8_no_bom(&work.join("inventory").join("inventory.json"), &inv_text);
            parts.push("inventory/inventory.json".to_string());
        }

        let zip = out.join(format!("scm-sysbackup-{}.zip", now_stamp()));
        if dry_run {
            write_log(
                ctx,
                &format!("[预览] 将创建系统状态备份 {}", zip.to_string_lossy()),
                "DRY",
            );
            return Ok(json!({
                "File": zip.to_string_lossy(),
                "DryRun": true,
                "Parts": parts,
            }));
        }
        write_zip_dir(&work, &zip)?;
        let sha = sha256_file(&zip).map_err(|e| format!("计算 SHA256 失败：{}", e))?;
        let len = fs::metadata(&zip).map(|m| m.len()).unwrap_or(0);
        let size_mb = round2(len as f64 / 1048576.0);
        write_log(
            ctx,
            &format!(
                "系统状态备份已生成：{}（{:.2} MB）",
                zip.to_string_lossy(),
                size_mb
            ),
            "OK",
        );
        Ok(json!({
            "File": zip.to_string_lossy(),
            "SizeMB": approx_with(size_mb, 100.0),
            "Sha256": sha,
            "Parts": parts,
        }))
    })();
    let _ = fs::remove_dir_all(&work);
    result
}

fn backup_create(mode: &str, args: &Value, ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let out_dir = opt_str(args, "OutDir", "");
    let with_drivers = opt_bool_maint(args, "WithDrivers", false);
    let full_registry = opt_bool_maint(args, "FullRegistry", false);
    let dry_run = opt_bool_maint(args, "DryRun", false);
    let r = new_sys_backup(ctx, &out_dir, with_drivers, full_registry, dry_run)?;
    Ok((r, Vec::new()))
}

fn copy_sys_backup_to_share(
    ctx: &Ctx,
    file: &str,
    share: &str,
    keep: i64,
    dry_run: bool,
) -> Result<Option<Value>, String> {
    if !Path::new(file).exists() {
        return Err(format!("备份文件不存在：{}", file));
    }
    if !Path::new(share).exists() {
        return Err(format!("共享目录不可访问：{}", share));
    }
    let name = path_leaf(file);
    let dest = Path::new(share).join(&name);
    if dry_run {
        write_log(
            ctx,
            &format!("[预览] 将复制 {} → {}", file, dest.to_string_lossy()),
            "DRY",
        );
        return Ok(None);
    }
    fs::copy(file, &dest).map_err(|e| format!("复制备份失败：{}", e))?;
    let src_sha = sha256_file(Path::new(file)).map_err(|e| format!("计算 SHA256 失败：{}", e))?;
    let dst_sha = sha256_file(&dest).map_err(|e| format!("计算 SHA256 失败：{}", e))?;
    if !src_sha.eq_ignore_ascii_case(&dst_sha) {
        return Err("复制后 SHA256 不一致，备份可能损坏。".to_string());
    }
    let mut olds: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    if let Ok(rd) = fs::read_dir(share) {
        for ent in rd.flatten() {
            let p = ent.path();
            if !p.is_file() {
                continue;
            }
            let n = p
                .file_name()
                .map(|s| s.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            if n.starts_with("scm-sysbackup-") && n.ends_with(".zip") {
                let md = ent.metadata().ok();
                let mtime = md
                    .as_ref()
                    .and_then(|m| m.modified().ok())
                    .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                olds.push((mtime, p));
            }
        }
    }
    olds.sort_by(|a, b| b.0.cmp(&a.0));
    let skip = std::cmp::max(1, keep) as usize;
    let mut removed = 0usize;
    for (_, p) in olds.into_iter().skip(skip) {
        let _ = fs::remove_file(&p);
        removed += 1;
    }
    write_log(
        ctx,
        &format!(
            "已复制到共享：{}（保留 {} 份，清理 {} 份）",
            dest.to_string_lossy(),
            keep,
            removed
        ),
        "OK",
    );
    Ok(Some(json!({
        "Dest": dest.to_string_lossy(),
        "Sha256": dst_sha,
        "Removed": removed,
    })))
}

fn backup_share(mode: &str, args: &Value, ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let file = opt_str(args, "File", "");
    let share = opt_str(args, "Share", "");
    let keep = opt_int(args, "Keep", 5);
    let dry_run = opt_bool_maint(args, "DryRun", false);
    let r = copy_sys_backup_to_share(ctx, &file, &share, keep, dry_run)?;
    Ok((r.unwrap_or(Value::Null), Vec::new()))
}

// Task Scheduler XML 注册（2008 R2 起可用，不依赖 ScheduledTasks 模块）

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn build_task_xml(
    description: &str,
    trigger_xml: &str,
    user: &str,
    logon_type: &str,
    command: &str,
    arguments: &str,
    limit_minutes: i64,
) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\r\n\
<Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\r\n\
  <RegistrationInfo><Author>SCM</Author><Description>{}</Description></RegistrationInfo>\r\n\
  <Triggers>{}</Triggers>\r\n\
  <Principals><Principal id=\"Author\"><UserId>{}</UserId><LogonType>{}</LogonType><RunLevel>HighestAvailable</RunLevel></Principal></Principals>\r\n\
  <Settings>\r\n\
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>\r\n\
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>\r\n\
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>\r\n\
    <AllowHardTerminate>true</AllowHardTerminate>\r\n\
    <StartWhenAvailable>true</StartWhenAvailable>\r\n\
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>\r\n\
    <IdleSettings><StopOnIdleEnd>false</StopOnIdleEnd><RestartOnIdle>false</RestartOnIdle></IdleSettings>\r\n\
    <AllowStartOnDemand>true</AllowStartOnDemand>\r\n\
    <Enabled>true</Enabled>\r\n\
    <Hidden>false</Hidden>\r\n\
    <RunOnlyIfIdle>false</RunOnlyIfIdle>\r\n\
    <WakeToRun>false</WakeToRun>\r\n\
    <ExecutionTimeLimit>PT{}M</ExecutionTimeLimit>\r\n\
    <Priority>7</Priority>\r\n\
  </Settings>\r\n\
  <Actions Context=\"Author\"><Exec><Command>{}</Command><Arguments>{}</Arguments></Exec></Actions>\r\n\
</Task>\r\n",
        xml_escape(description),
        trigger_xml,
        xml_escape(user),
        logon_type,
        limit_minutes.max(1),
        xml_escape(command),
        xml_escape(arguments),
    )
}

fn daily_trigger_xml(time: &str) -> String {
    let t = time.trim();
    let hm = if t.is_empty() { "03:00" } else { t };
    let boundary = format!("2020-01-01T{}:00", hm);
    format!(
        "<CalendarTrigger><StartBoundary>{}</StartBoundary><Enabled>true</Enabled><ScheduleByDay><DaysInterval>1</DaysInterval></ScheduleByDay></CalendarTrigger>",
        boundary
    )
}

fn register_task_via_xml(
    task_name: &str,
    xml: &str,
) -> Result<(), String> {
    let tmp = std::env::temp_dir().join(format!(
        "scm-task-{}-{}.xml",
        std::process::id(),
        random_hex(8)
    ));
    // Task Scheduler 导入使用 UTF-16LE BOM 的 XML 最稳妥
    let mut bytes = vec![0xFFu8, 0xFEu8];
    for u in xml.encode_utf16() {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    fs::write(&tmp, &bytes).map_err(|e| format!("写入任务 XML 失败：{}", e))?;
    let tmp_str = tmp.to_string_lossy().into_owned();
    let out = run(
        &system32_tool("schtasks.exe"),
        &["/Create", "/TN", task_name, "/XML", &tmp_str, "/F"],
        None,
        60000,
    );
    let _ = fs::remove_file(&tmp);
    if out.timed_out {
        return Err("注册计划任务超时".to_string());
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
            Err(format!("注册计划任务失败（退出码 {}）", code))
        } else {
            Err(msg.trim().to_string())
        }
    }
}

fn plus_task_state(task_name: &str) -> Value {
    let _com = com::ComGuard::init();
    match get_task_state_raw(task_name) {
        Some(state) => json!({
            "Name": task_name,
            "State": state,
            "Exists": true,
        }),
        None => json!({
            "Name": task_name,
            "State": "Missing",
            "Exists": false,
        }),
    }
}

fn install_sys_backup_task(
    ctx: &Ctx,
    share: &str,
    keep: i64,
    with_drivers: bool,
    full_registry: bool,
    time: &str,
    dry_run: bool,
) -> Result<Value, String> {
    if !dry_run {
        let cfg = SysBackupConfig {
            share: share.to_string(),
            keep,
            with_drivers,
            full_registry,
        };
        save_sysbackup_config(ctx, &cfg)?;
    }
    let scm = ctx.root.join("scm.exe");
    if !scm.is_file() {
        return Err(format!("找不到 scm.exe：{}", scm.to_string_lossy()));
    }
    let scm_str = scm.to_string_lossy().into_owned();
    let arg_line = "run-mode \"gui\\Run-GuiReadyMaint.ps1\" backup-auto".to_string();
    if dry_run {
        write_log(
            ctx,
            &format!(
                "[预览] 将注册计划任务 ScmPlus-SysBackup（daily）：\"{}\" {}",
                scm_str, arg_line
            ),
            "DRY",
        );
        return Ok(json!({
            "Name": "ScmPlus-SysBackup",
            "State": "DryRun",
            "Exists": false,
        }));
    }
    let xml = build_task_xml(
        "SCM 每日系统状态备份",
        &daily_trigger_xml(time),
        "S-1-5-18",
        "ServiceAccount",
        &scm_str,
        &arg_line,
        60,
    );
    if let Err(e) = register_task_via_xml("ScmPlus-SysBackup", &xml) {
        if e.to_ascii_lowercase().contains("access is denied") || e.contains("拒绝访问") {
            return Err(
                "注册计划任务失败：权限不足。创建「ScmPlus-SysBackup」需要管理员权限。"
                    .to_string(),
            );
        }
        return Err(format!("注册计划任务失败：{}", e));
    }
    let st = plus_task_state("ScmPlus-SysBackup");
    let exists = st.get("Exists").and_then(|v| v.as_bool()).unwrap_or(false);
    if !exists {
        return Err("计划任务 ScmPlus-SysBackup 没有注册成功（任务计划程序服务可能不可用）".to_string());
    }
    let _ = is_admin_safe();
    write_log(ctx, "已注册计划任务 ScmPlus-SysBackup", "OK");
    Ok(st)
}

fn backup_task_install(mode: &str, args: &Value, ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let share = opt_str(args, "Share", "");
    let keep = opt_int(args, "Keep", 5);
    let with_drivers = opt_bool_maint(args, "WithDrivers", false);
    let full_registry = opt_bool_maint(args, "FullRegistry", false);
    let time = opt_str(args, "Time", "03:00");
    let dry_run = opt_bool_maint(args, "DryRun", false);
    let r = install_sys_backup_task(
        ctx,
        &share,
        keep,
        with_drivers,
        full_registry,
        &time,
        dry_run,
    )?;
    Ok((r, Vec::new()))
}

fn backup_auto(_mode: &str, ctx: &Ctx) -> Result<(Value, Vec<Value>), String> {
    let cfg = load_sysbackup_config(ctx);
    let b = new_sys_backup(
        ctx,
        "",
        cfg.with_drivers,
        cfg.full_registry,
        false,
    )?;
    if !cfg.share.is_empty() {
        let file = b
            .get("File")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if let Err(e) = copy_sys_backup_to_share(ctx, &file, &cfg.share, cfg.keep, false) {
            write_log(ctx, &format!("复制到共享失败：{}", e), "WARN");
        }
    }
    Ok((b, Vec::new()))
}

fn task_status(mode: &str) -> Result<(Value, Vec<Value>), String> {
    let _com = com::ComGuard::init();
    let st = plus_task_state("ScmPlus-SysBackup");
    Ok((json!({ "Backup": st }), Vec::new()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maint_task_xml_uses_scm_command() {
        let xml = build_task_xml(
            "SCM 每日系统状态备份",
            &daily_trigger_xml("03:00"),
            "S-1-5-18",
            "ServiceAccount",
            "C:\\root\\scm.exe",
            "run-mode \"gui\\Run-GuiReadyMaint.ps1\" backup-auto",
            60,
        );
        assert!(xml.contains("<Command>C:\\root\\scm.exe</Command>"));
        assert!(xml.contains("backup-auto"));
        assert!(!xml.contains("powershell"));
    }
}
