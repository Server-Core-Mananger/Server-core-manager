//! 下载：GitHub Releases → Gitee Releases；优先系统 curl.exe，回退 WinHTTP（动态加载）。
//! 同时提供 zip 魔数检查与 SHA256 辅助。

use std::ffi::c_void;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use scm_sys::dynamic::{sym_as, Module};
use sha2::{Digest, Sha256};

use crate::win;

pub const DEFAULT_VERSION: &str = "v3.0";
pub const OWNER: &str = "Server-Core-Mananger";
pub const REPO: &str = "Server-core-manager";
pub const ASSET_NAME: &str = "ServerCoreManager.zip";
const GITEE_OWNER: &str = "orangearc655743";
const GITEE_REPO: &str = "server-core-manager";

#[derive(Debug, Clone)]
pub struct DownloadLine {
    pub name: &'static str,
    pub url: String,
}

#[derive(Debug, Clone, Default)]
pub struct MirrorInfo {
    pub github: Option<String>,
    pub gitee: Option<String>,
    pub tuna: Option<String>,
}

pub fn release_lines(version: &str) -> (Vec<DownloadLine>, String, MirrorInfo) {
    let mut info = MirrorInfo::default();
    let mut release_url = format!(
        "https://github.com/{}/{}/releases/download/{}/{}",
        OWNER, REPO, version, ASSET_NAME
    );
    if let Some(m) = win::env_non_empty("SCM_MIRROR_GITHUB") {
        let m = m.trim_end_matches('/').to_string();
        if !m.is_empty() {
            if let Some(rest) = release_url.strip_prefix("https://github.com") {
                release_url = format!("{}{}", m, rest);
            }
            info.github = Some(m);
        }
    }
    let mut gitee_base = format!("https://gitee.com/{}/{}", GITEE_OWNER, GITEE_REPO);
    if let Some(m) = win::env_non_empty("SCM_MIRROR_GITEE") {
        let m = m.trim_end_matches('/').to_string();
        if !m.is_empty() {
            gitee_base = m.clone();
            info.gitee = Some(m);
        }
    }
    if let Some(m) = win::env_non_empty("SCM_MIRROR_TUNA") {
        let m = m.trim().to_string();
        if !m.is_empty() {
            info.tuna = Some(m);
        }
    }
    let gitee_url = format!("{}/releases/download/{}/{}", gitee_base, version, ASSET_NAME);
    let lines = vec![
        DownloadLine { name: "GitHub Releases", url: release_url },
        DownloadLine { name: "Gitee Releases", url: gitee_url },
    ];
    (lines, gitee_base, info)
}

// ---------------------------------------------------------------- 校验辅助

/// zip 魔数：PK 0304 普通 / 0506 空归档 / 0708 分卷
pub fn is_zip_file(path: &Path) -> bool {
    let mut f = match File::open(path) {
        Ok(f) => f,
        Err(_) => return false,
    };
    let mut b = [0u8; 4];
    if f.read_exact(&mut b).is_err() {
        return false;
    }
    if b[0] != 0x50 || b[1] != 0x4B {
        return false;
    }
    (b[2] == 0x03 && b[3] == 0x04)
        || (b[2] == 0x05 && b[3] == 0x06)
        || (b[2] == 0x07 && b[3] == 0x08)
}

pub fn sha256_file(path: &Path) -> Result<String, String> {
    let mut f = File::open(path).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode_upper(hasher.finalize()))
}

pub fn normalize_hex(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_hexdigit())
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

pub fn sidecar_expected_from_text(text: &str) -> String {
    let hex = normalize_hex(text);
    if hex.len() >= 64 {
        hex[..64].to_string()
    } else {
        String::new()
    }
}

/// 期望哈希优先级：--expect-sha256 参数 > SCM_EXPECT_SHA256 环境变量
pub fn expected_parameter(arg: Option<&str>) -> String {
    if let Some(a) = arg {
        let t = a.trim();
        if !t.is_empty() {
            return normalize_hex(t);
        }
    }
    if let Ok(e) = std::env::var("SCM_EXPECT_SHA256") {
        let t = e.trim();
        if !t.is_empty() {
            return normalize_hex(t);
        }
    }
    String::new()
}

fn unique_side_path(tmp_dir: &Path) -> PathBuf {
    let n = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    tmp_dir.join(format!("side-{}-{}.sha256", std::process::id(), n))
}

pub fn remote_sidecar_expected(url: &str, tmp_dir: &Path) -> String {
    let side = unique_side_path(tmp_dir);
    let side_url = format!("{}.sha256", url);
    let mut out = String::new();
    if save_remote_file(&side_url, &side) {
        if let Ok(bytes) = fs::read(&side) {
            out = sidecar_expected_from_text(&String::from_utf8_lossy(&bytes));
        }
    }
    let _ = fs::remove_file(&side);
    out
}

pub fn local_sidecar_expected(local_zip: &Path) -> String {
    let p = PathBuf::from(format!("{}.sha256", local_zip.to_string_lossy()));
    match fs::read(&p) {
        Ok(bytes) => sidecar_expected_from_text(&String::from_utf8_lossy(&bytes)),
        Err(_) => String::new(),
    }
}

// ---------------------------------------------------------------- 下载入口

fn file_ok(path: &Path) -> bool {
    fs::metadata(path).map(|m| m.len() > 0).unwrap_or(false)
}

/// 下载单个文件：优先 %SystemRoot%\System32\curl.exe，失败或不存在时回退 WinHTTP。
pub fn save_remote_file(url: &str, path: &Path) -> bool {
    let _ = fs::remove_file(path);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }

    let curl = Path::new(&win::windir()).join("System32").join("curl.exe");
    if curl.is_file() {
        let curl_s = curl.to_string_lossy().into_owned();
        let path_s = path.to_string_lossy().into_owned();
        let args = [
            "-L",
            "--fail",
            "--connect-timeout",
            "15",
            "--retry",
            "3",
            "--retry-delay",
            "3",
            "--ssl-no-revoke",
            "-s",
            "-S",
            "-o",
            path_s.as_str(),
            url,
        ];
        let r = scm_sys::process::run(&curl_s, &args, None, 900_000);
        if r.code == Some(0) && file_ok(path) {
            return true;
        }
        let _ = fs::remove_file(path);
    }

    match winhttp_download(url, path) {
        Ok(()) if file_ok(path) => true,
        Ok(()) => {
            let _ = fs::remove_file(path);
            false
        }
        Err(_) => {
            let _ = fs::remove_file(path);
            false
        }
    }
}

// ---------------------------------------------------------------- WinHTTP（动态加载）

static WINHTTP: Module = Module::new("winhttp.dll");

type FnOpen = unsafe extern "system" fn(*const u16, u32, *const u16, *const u16, u32) -> *mut c_void;
type FnConnect = unsafe extern "system" fn(*mut c_void, *const u16, u16, u32) -> *mut c_void;
type FnOpenRequest = unsafe extern "system" fn(
    *mut c_void,
    *const u16,
    *const u16,
    *const u16,
    *const u16,
    *const *const u16,
    u32,
) -> *mut c_void;
type FnSetTimeouts = unsafe extern "system" fn(*mut c_void, i32, i32, i32, i32) -> i32;
type FnSetOption = unsafe extern "system" fn(*const c_void, u32, *const c_void, u32) -> i32;
type FnSendRequest = unsafe extern "system" fn(
    *mut c_void,
    *const u16,
    u32,
    *const c_void,
    u32,
    u32,
    usize,
) -> i32;
type FnReceiveResponse = unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32;
type FnQueryHeaders = unsafe extern "system" fn(
    *mut c_void,
    u32,
    *const u16,
    *mut c_void,
    *mut u32,
    *mut u32,
) -> i32;
type FnReadData = unsafe extern "system" fn(*mut c_void, *mut c_void, u32, *mut u32) -> i32;
type FnCloseHandle = unsafe extern "system" fn(*mut c_void) -> i32;

fn load_fn<T: Copy>(name: &str) -> Result<T, String> {
    unsafe { sym_as::<T>(&WINHTTP, name) }.ok_or_else(|| format!("WinHTTP 不可用（缺少 {}）", name))
}

struct WinHandle(*mut c_void);
impl Drop for WinHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            if let Ok(close) = load_fn::<FnCloseHandle>("WinHttpCloseHandle") {
                unsafe {
                    close(self.0);
                }
            }
        }
    }
}

const WINHTTP_ACCESS_TYPE_DEFAULT_PROXY: u32 = 0;
const WINHTTP_FLAG_SECURE: u32 = 0x0080_0000;
const WINHTTP_OPTION_SECURE_PROTOCOLS: u32 = 84;
const WINHTTP_OPTION_REDIRECT_POLICY: u32 = 88;
const WINHTTP_OPTION_REDIRECT_POLICY_NEVER: u32 = 0;
const WINHTTP_QUERY_LOCATION: u32 = 33;
const WINHTTP_QUERY_STATUS_CODE: u32 = 19;
const WINHTTP_QUERY_FLAG_NUMBER: u32 = 0x2000_0000;

#[derive(Debug, Clone, PartialEq)]
struct UrlParts {
    secure: bool,
    host: String,
    port: u16,
    path: String,
}

fn parse_url(url: &str) -> Result<UrlParts, String> {
    let u = url.trim();
    if u.is_empty() {
        return Err("URL 为空".to_string());
    }
    let scheme_end = u
        .find("://")
        .ok_or_else(|| format!("不支持的 URL：{}", url))?;
    let scheme = u[..scheme_end].to_ascii_lowercase();
    let secure = match scheme.as_str() {
        "https" => true,
        "http" => false,
        _ => return Err(format!("不支持的 URL：{}", url)),
    };
    let rest = &u[scheme_end + 3..];
    let rest = match rest.find('#') {
        Some(i) => &rest[..i],
        None => rest,
    };
    let (authority, path) = match rest.find(|c| c == '/' || c == '?') {
        Some(idx) => {
            let (a, p) = rest.split_at(idx);
            let p = if p.starts_with('?') {
                format!("/{}", p)
            } else {
                p.to_string()
            };
            (a, p)
        }
        None => (rest, "/".to_string()),
    };
    let authority = match authority.rfind('@') {
        Some(idx) => &authority[idx + 1..],
        None => authority,
    };
    if authority.is_empty() {
        return Err(format!("URL 缺少主机名：{}", url));
    }
    let (host, port) = if authority.starts_with('[') {
        match authority.find(']') {
            Some(idx) => {
                let h = &authority[1..idx];
                let p = if authority[idx + 1..].starts_with(':') {
                    authority[idx + 2..].parse::<u16>().ok()
                } else {
                    None
                };
                (h.to_string(), p)
            }
            None => return Err(format!("URL 格式不正确：{}", url)),
        }
    } else {
        match authority.rfind(':') {
            Some(idx) if authority[idx + 1..].chars().all(|c| c.is_ascii_digit()) => {
                let h = authority[..idx].to_string();
                let p = authority[idx + 1..].parse::<u16>().ok();
                (h, p)
            }
            _ => (authority.to_string(), None),
        }
    };
    if host.is_empty() {
        return Err(format!("URL 缺少主机名：{}", url));
    }
    let port = port.unwrap_or(if secure { 443 } else { 80 });
    Ok(UrlParts { secure, host, port, path })
}

fn resolve_redirect(base: &str, location: &str) -> String {
    let loc = location.trim();
    if loc.starts_with("http://") || loc.starts_with("https://") {
        return loc.to_string();
    }
    let bp = match parse_url(base) {
        Ok(p) => p,
        Err(_) => return loc.to_string(),
    };
    let scheme = if bp.secure { "https" } else { "http" };
    if let Some(rest) = loc.strip_prefix("//") {
        return format!("{}://{}", scheme, rest);
    }
    let host_port = if (bp.secure && bp.port == 443) || (!bp.secure && bp.port == 80) {
        bp.host.clone()
    } else {
        format!("{}:{}", bp.host, bp.port)
    };
    if loc.starts_with('/') {
        return format!("{}://{}{}", scheme, host_port, loc);
    }
    let base_path = match bp.path.find('?') {
        Some(i) => &bp.path[..i],
        None => &bp.path,
    };
    let dir = match base_path.rfind('/') {
        Some(i) => &base_path[..=i],
        None => "/",
    };
    format!("{}://{}{}{}", scheme, host_port, dir, loc)
}

enum FetchOutcome {
    Done,
    Redirect(String),
}

fn query_status(
    query_headers: FnQueryHeaders,
    req: *mut c_void,
) -> Result<u32, String> {
    let mut status: u32 = 0;
    let mut len: u32 = std::mem::size_of::<u32>() as u32;
    let ok = unsafe {
        query_headers(
            req,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            std::ptr::null(),
            &mut status as *mut u32 as *mut c_void,
            &mut len,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(format!("读取 HTTP 状态码失败：{}", scm_sys::last_error_message()));
    }
    Ok(status)
}

fn query_location(
    query_headers: FnQueryHeaders,
    req: *mut c_void,
) -> Option<String> {
    let mut len: u32 = 0;
    let ok = unsafe {
        query_headers(
            req,
            WINHTTP_QUERY_LOCATION,
            std::ptr::null(),
            std::ptr::null_mut(),
            &mut len,
            std::ptr::null_mut(),
        )
    };
    if ok != 0 || len == 0 {
        return None;
    }
    let mut buf = vec![0u16; (len as usize + 1) / 2 + 1];
    let mut len2: u32 = (buf.len() * 2) as u32;
    let ok2 = unsafe {
        query_headers(
            req,
            WINHTTP_QUERY_LOCATION,
            std::ptr::null(),
            buf.as_mut_ptr() as *mut c_void,
            &mut len2,
            std::ptr::null_mut(),
        )
    };
    if ok2 == 0 {
        return None;
    }
    let s = scm_sys::from_wide(&buf);
    let s = s.trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

fn winhttp_fetch(url: &str, path: &Path) -> Result<FetchOutcome, String> {
    let parsed = parse_url(url)?;

    let open = load_fn::<FnOpen>("WinHttpOpen")?;
    let connect = load_fn::<FnConnect>("WinHttpConnect")?;
    let open_request = load_fn::<FnOpenRequest>("WinHttpOpenRequest")?;
    let set_timeouts = load_fn::<FnSetTimeouts>("WinHttpSetTimeouts")?;
    let set_option = load_fn::<FnSetOption>("WinHttpSetOption")?;
    let send_request = load_fn::<FnSendRequest>("WinHttpSendRequest")?;
    let receive_response = load_fn::<FnReceiveResponse>("WinHttpReceiveResponse")?;
    let query_headers = load_fn::<FnQueryHeaders>("WinHttpQueryHeaders")?;
    let read_data = load_fn::<FnReadData>("WinHttpReadData")?;

    let agent = win::wide("SCM-Install/1.0");
    let session_raw = unsafe {
        open(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
            std::ptr::null(),
            std::ptr::null(),
            0,
        )
    };
    if session_raw.is_null() {
        return Err(format!("无法初始化 HTTP 会话：{}", scm_sys::last_error_message()));
    }
    let session = WinHandle(session_raw);
    unsafe {
        set_timeouts(session.0, 15_000, 15_000, 30_000, 120_000);
    }

    let host_w = win::wide(&parsed.host);
    let conn_raw = unsafe { connect(session.0, host_w.as_ptr(), parsed.port, 0) };
    if conn_raw.is_null() {
        return Err(format!("无法连接主机 {}：{}", parsed.host, scm_sys::last_error_message()));
    }
    let conn = WinHandle(conn_raw);

    let verb_w = win::wide("GET");
    let path_w = win::wide(&parsed.path);
    let flags = if parsed.secure { WINHTTP_FLAG_SECURE } else { 0 };
    let req_raw = unsafe {
        open_request(
            conn.0,
            verb_w.as_ptr(),
            path_w.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            flags,
        )
    };
    if req_raw.is_null() {
        return Err(format!("无法创建 HTTP 请求：{}", scm_sys::last_error_message()));
    }
    let req = WinHandle(req_raw);

    // 手动处理重定向（不依赖 WinHTTP 自动跟随），并尽量启用 TLS 1.2（失败则沿用系统默认）
    let policy: u32 = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
    unsafe {
        set_option(
            req.0,
            WINHTTP_OPTION_REDIRECT_POLICY,
            &policy as *const u32 as *const c_void,
            std::mem::size_of::<u32>() as u32,
        );
    }
    if parsed.secure {
        let protos: u32 = 0x80 | 0x200 | 0x800; // TLS 1.0 | 1.1 | 1.2
        unsafe {
            set_option(
                req.0,
                WINHTTP_OPTION_SECURE_PROTOCOLS,
                &protos as *const u32 as *const c_void,
                std::mem::size_of::<u32>() as u32,
            );
        }
    }

    let ok = unsafe { send_request(req.0, std::ptr::null(), 0, std::ptr::null(), 0, 0, 0) };
    if ok == 0 {
        return Err(format!("发送 HTTP 请求失败：{}", scm_sys::last_error_message()));
    }
    let ok = unsafe { receive_response(req.0, std::ptr::null_mut()) };
    if ok == 0 {
        return Err(format!("接收 HTTP 响应失败：{}", scm_sys::last_error_message()));
    }

    let status = query_status(query_headers, req.0)?;
    if matches!(status, 301 | 302 | 303 | 307 | 308) {
        if let Some(loc) = query_location(query_headers, req.0) {
            return Ok(FetchOutcome::Redirect(loc));
        }
    }
    if !(200..300).contains(&status) {
        return Err(format!("远程服务器返回错误: ({})", status));
    }

    let result = (|| -> Result<(), String> {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let mut file = File::create(path).map_err(|e| format!("创建文件失败：{}", e))?;
        let mut buf = [0u8; 65536];
        loop {
            let mut read: u32 = 0;
            let ok = unsafe {
                read_data(
                    req.0,
                    buf.as_mut_ptr() as *mut c_void,
                    buf.len() as u32,
                    &mut read,
                )
            };
            if ok == 0 {
                return Err(format!("读取 HTTP 响应失败：{}", scm_sys::last_error_message()));
            }
            if read == 0 {
                break;
            }
            file.write_all(&buf[..read as usize])
                .map_err(|e| format!("写入下载文件失败：{}", e))?;
        }
        file.flush().map_err(|e| format!("写入下载文件失败：{}", e))?;
        Ok(())
    })();

    if result.is_err() {
        let _ = fs::remove_file(path);
    }
    result.map(|_| FetchOutcome::Done)
}

pub fn winhttp_download(url: &str, path: &Path) -> Result<(), String> {
    let mut current = url.trim().to_string();
    for _hop in 0..6 {
        match winhttp_fetch(&current, path)? {
            FetchOutcome::Done => return Ok(()),
            FetchOutcome::Redirect(loc) => {
                let _ = fs::remove_file(path);
                current = resolve_redirect(&current, &loc);
            }
        }
    }
    Err("重定向次数过多".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_url_basic() {
        let p = parse_url("https://github.com/a/b/releases/download/v2.6/x.zip").unwrap();
        assert!(p.secure);
        assert_eq!(p.host, "github.com");
        assert_eq!(p.port, 443);
        assert_eq!(p.path, "/a/b/releases/download/v2.6/x.zip");

        let p2 = parse_url("http://127.0.0.1:8080/file?x=1").unwrap();
        assert!(!p2.secure);
        assert_eq!(p2.host, "127.0.0.1");
        assert_eq!(p2.port, 8080);
        assert_eq!(p2.path, "/file?x=1");

        assert!(parse_url("ftp://x/y").is_err());
        assert!(parse_url("not a url").is_err());
    }

    #[test]
    fn hex_and_sidecar() {
        assert_eq!(normalize_hex("ab cd-EF"), "ABCDEF");
        assert_eq!(sidecar_expected_from_text("abc"), "");
        let h = "0123456789abcdef".repeat(4);
        assert_eq!(sidecar_expected_from_text(&format!("{}  file.zip\r\n", h)), h.to_ascii_uppercase());
    }

    #[test]
    fn winhttp_download_from_localhost() {
        use std::io::{Read as _, Write as _};
        use std::net::TcpListener;
        use std::thread;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf);
                let body = b"PK\x03\x04hello-winhttp";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.write_all(body);
                let _ = stream.flush();
            }
        });
        let base = crate::archive::TempDir::create().unwrap();
        let out = base.path().join("dl.bin");
        let url = format!("http://127.0.0.1:{}/test.zip", addr.port());
        let res = winhttp_download(&url, &out);
        let _ = server.join();
        res.unwrap();
        assert_eq!(fs::read(&out).unwrap(), b"PK\x03\x04hello-winhttp");
    }

    #[test]
    fn redirect_resolution() {
        assert_eq!(
            resolve_redirect("https://github.com/a/b", "https://c.d/e.zip"),
            "https://c.d/e.zip"
        );
        assert_eq!(
            resolve_redirect("https://github.com/a/b", "/new/path"),
            "https://github.com/new/path"
        );
    }
}
