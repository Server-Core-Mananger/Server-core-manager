//! Win32 / 注册表 / 文件小工具。

use std::fs;
use std::path::{Path, PathBuf};

use scm_sys::{from_wide, to_wide};
use winreg::enums::*;
use winreg::RegKey;

pub fn windir() -> String {
    std::env::var("SystemRoot")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "C:\\Windows".to_string())
}

pub fn program_files() -> String {
    std::env::var("ProgramFiles")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "C:\\Program Files".to_string())
}

pub fn user_documents() -> PathBuf {
    if let Ok(p) = std::env::var("USERPROFILE") {
        if !p.trim().is_empty() {
            return PathBuf::from(p).join("Documents");
        }
    }
    let drive = std::env::var("HOMEDRIVE").unwrap_or_else(|_| "C:".to_string());
    let path = std::env::var("HOMEPATH").unwrap_or_default();
    PathBuf::from(format!("{}{}", drive, path)).join("Documents")
}

pub fn env_non_empty(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

pub fn env_truthy(name: &str) -> bool {
    match std::env::var(name) {
        Ok(v) => {
            let t = v.trim().to_ascii_lowercase();
            matches!(t.as_str(), "1" | "true" | "yes" | "on")
        }
        Err(_) => false,
    }
}

// ---------------------------------------------------------------- 注册表

pub fn reg_key(root: winreg::HKEY, path: &str) -> Option<RegKey> {
    RegKey::predef(root).open_subkey(path).ok()
}

fn raw_to_string(raw: &winreg::RegValue) -> String {
    match raw.vtype {
        REG_SZ | REG_EXPAND_SZ => {
            let words: Vec<u16> = raw
                .bytes
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            from_wide(&words)
        }
        REG_DWORD => {
            if raw.bytes.len() >= 4 {
                u32::from_le_bytes([raw.bytes[0], raw.bytes[1], raw.bytes[2], raw.bytes[3]])
                    .to_string()
            } else {
                String::new()
            }
        }
        REG_QWORD => {
            if raw.bytes.len() >= 8 {
                let mut b = [0u8; 8];
                b.copy_from_slice(&raw.bytes[..8]);
                u64::from_le_bytes(b).to_string()
            } else {
                String::new()
            }
        }
        REG_MULTI_SZ => {
            let words: Vec<u16> = raw
                .bytes
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            from_wide(&words).replace('\0', "\n")
        }
        _ => {
            if raw.bytes.len() >= 4 {
                u32::from_le_bytes([raw.bytes[0], raw.bytes[1], raw.bytes[2], raw.bytes[3]])
                    .to_string()
            } else {
                String::new()
            }
        }
    }
}

pub fn reg_str(root: winreg::HKEY, path: &str, name: &str) -> Option<String> {
    let k = reg_key(root, path)?;
    let raw = k.get_raw_value(name).ok()?;
    Some(raw_to_string(&raw))
}

pub fn reg_set_str(root: winreg::HKEY, path: &str, name: &str, val: &str) -> Result<(), String> {
    let (k, _) = RegKey::predef(root)
        .create_subkey(path)
        .map_err(|e| e.to_string())?;
    k.set_value(name, &val).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------- 编码 / 文本

/// 按系统 ANSI 代码页（CP_ACP）编码（与 PowerShell [Text.Encoding]::Default 一致）
pub fn encode_ansi(s: &str) -> Vec<u8> {
    use windows_sys::Win32::Globalization::WideCharToMultiByte;
    let w: Vec<u16> = s.encode_utf16().collect();
    if w.is_empty() {
        return Vec::new();
    }
    unsafe {
        let n = WideCharToMultiByte(0, 0, w.as_ptr(), w.len() as i32, std::ptr::null_mut(), 0, std::ptr::null(), std::ptr::null_mut());
        if n <= 0 {
            return s.as_bytes().to_vec();
        }
        let mut buf = vec![0u8; n as usize];
        let n2 = WideCharToMultiByte(0, 0, w.as_ptr(), w.len() as i32, buf.as_mut_ptr(), n, std::ptr::null(), std::ptr::null_mut());
        if n2 <= 0 {
            return s.as_bytes().to_vec();
        }
        buf.truncate(n2 as usize);
        buf
    }
}

pub fn read_text_lossy(path: &Path) -> String {
    match fs::read(path) {
        Ok(b) => {
            let b = if b.starts_with(&[0xEF, 0xBB, 0xBF]) { &b[3..] } else { &b[..] };
            match std::str::from_utf8(b) {
                Ok(s) => s.to_string(),
                Err(_) => scm_sys::decode_ansi(b),
            }
        }
        Err(_) => String::new(),
    }
}

pub fn write_bytes(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }
    fs::write(path, bytes).map_err(|e| e.to_string())
}

pub fn write_text_utf8(path: &Path, text: &str) -> Result<(), String> {
    write_bytes(path, text.as_bytes())
}

pub fn write_text_utf8_bom(path: &Path, text: &str) -> Result<(), String> {
    let mut b = vec![0xEF, 0xBB, 0xBF];
    b.extend_from_slice(text.as_bytes());
    write_bytes(path, &b)
}

pub fn stamp_compact() -> String {
    chrono::Local::now().format("%Y%m%d-%H%M%S").to_string()
}

pub fn stamp_ymd_hms() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

/// 把路径转成宽字符串（供 win32 调用）
pub fn wide(s: &str) -> Vec<u16> {
    to_wide(s)
}
