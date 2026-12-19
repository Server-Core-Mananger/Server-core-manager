//! scm-sys：Windows Server 2008 R2 (NT 6.1) 及以上兼容的 Win32 辅助封装。
//!
//! 约定：
//!   - 目标平台固定 `x86_64-pc-windows-msvc`，静态 CRT；
//!   - 只直接链接 Windows 7 就存在的 API；Win8+ 才有的 API 走 `dynamic` 模块的 GetProcAddress；
//!   - 字符串转换统一 UTF-16（Win32 W 版接口）。

use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};

pub mod dynamic;
pub mod process;
pub mod time;

/// 按系统 ANSI 代码页（CP_ACP）把字节转为字符串
pub fn decode_ansi(bytes: &[u8]) -> String {
    use windows_sys::Win32::Globalization::MultiByteToWideChar;
    if bytes.is_empty() {
        return String::new();
    }
    unsafe {
        let n = MultiByteToWideChar(0, 0, bytes.as_ptr(), bytes.len() as i32, std::ptr::null_mut(), 0);
        if n <= 0 {
            return String::from_utf8_lossy(bytes).into_owned();
        }
        let mut w = vec![0u16; n as usize];
        let n2 = MultiByteToWideChar(0, 0, bytes.as_ptr(), bytes.len() as i32, w.as_mut_ptr(), n);
        if n2 <= 0 {
            return String::from_utf8_lossy(bytes).into_owned();
        }
        String::from_utf16_lossy(&w[..n2 as usize])
    }
}

/// 当前进程是否以管理员权限运行（实际检查 Administrators 组成员，与 PowerShell IsInRole 一致）
pub fn is_admin() -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{
        AllocateAndInitializeSid, CheckTokenMembership, FreeSid, IsValidSid, SECURITY_NT_AUTHORITY,
        TOKEN_QUERY,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut token: HANDLE = 0;
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut sid = std::ptr::null_mut();
        let ok = AllocateAndInitializeSid(
            &SECURITY_NT_AUTHORITY,
            2,
            0x20, // SECURITY_BUILTIN_DOMAIN_RID
            0x220, // DOMAIN_ALIAS_RID_ADMINS
            0, 0, 0, 0, 0, 0,
            &mut sid,
        );
        let mut result = false;
        if ok != 0 && !sid.is_null() && IsValidSid(sid) != 0 {
            let mut member: i32 = 0;
            if CheckTokenMembership(0, sid, &mut member) != 0 && member != 0 {
                result = true;
            }
            FreeSid(sid);
        }
        CloseHandle(token);
        result
    }
}

pub fn to_wide(s: &str) -> Vec<u16> {
    OsString::from(s)
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

pub fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

pub fn from_wide_vec(buf: Vec<u16>) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    OsString::from_wide(&buf[..end]).to_string_lossy().into_owned()
}

/// 读取 Win32 错误码并格式化为字符串（FormatMessageW）
pub fn format_error(code: u32) -> String {
    use windows_sys::Win32::System::Diagnostics::Debug::{FormatMessageW, FORMAT_MESSAGE_FROM_SYSTEM, FORMAT_MESSAGE_IGNORE_INSERTS};

    if code == 0 {
        return String::new();
    }
    let mut buf = [0u16; 512];
    let n = unsafe {
        FormatMessageW(
            FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS,
            std::ptr::null(),
            code,
            0,
            buf.as_mut_ptr(),
            buf.len() as u32,
            std::ptr::null(),
        )
    };
    if n == 0 {
        return format!("Win32 error {}", code);
    }
    let s = String::from_utf16_lossy(&buf[..n as usize]);
    s.trim().to_string()
}

pub fn last_error_message() -> String {
    format_error(unsafe { windows_sys::Win32::Foundation::GetLastError() })
}
