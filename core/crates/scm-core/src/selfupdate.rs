//! 程序自更新（对应 gui\Run-GuiReadySelfUpdate.ps1 与 lib\GuiReady.SelfUpdate.ps1）
//!
//! 模式：check / install
//! 封套与原 runner 一致（注意没有 Data/Items，字段直接平铺在顶层）：
//!   { Mode, Stamp, Error, Current, Latest, Tag, Available, Source, ZipUrl, ShaUrl, ReleasePage }
//!   { Mode, Stamp, Error, Ok, Failure, Message, Version }

use std::ffi::c_void;
use std::fs;
use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};

use regex::Regex;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::ctx::{arg_i64, ensure_dir, now_roundtrip, Ctx};
use scm_sys::process::{run, CREATE_NO_WINDOW};
use scm_sys::time::LocalDateTime;
use scm_sys::to_wide;

const REPO_GITHUB: &str = "Server-Core-Mananger/Server-core-manager";
const REPO_GITEE: &str = "orangearc655743/server-core-manager";
const ASSET: &str = "ServerCoreManager.zip";
const USER_AGENT: &str =
    "SCM-Updater/2.4 (+https://github.com/Server-Core-Mananger/Server-core-manager)";

// ---------------------------------------------------------------- 入口与封套

pub fn handle(mode: &str, args: &Value, ctx: &Ctx) -> Option<Value> {
    let lower = mode.to_ascii_lowercase();
    Some(match lower.as_str() {
        "check" => check_mode(mode, args, ctx),
        "install" => install_mode(mode, args, ctx),
        _ => update_envelope(mode, vec![("Error", json!(format!("unknown mode: {}", mode)))]),
    })
}

fn update_envelope(mode: &str, fields: Vec<(&str, Value)>) -> Value {
    let mut map = serde_json::Map::new();
    map.insert("Mode".to_string(), json!(mode));
    map.insert("Stamp".to_string(), json!(now_roundtrip()));
    map.insert("Error".to_string(), json!(""));
    for (k, v) in fields {
        map.insert(k.to_string(), v);
    }
    Value::Object(map)
}

fn ps_truthy_string(v: Option<&Value>) -> Option<String> {
    match v {
        None | Some(Value::Null) => None,
        Some(Value::Bool(b)) => {
            if *b {
                Some("True".to_string())
            } else {
                None
            }
        }
        Some(Value::Number(n)) => {
            let f = n.as_f64().unwrap_or(0.0);
            if f == 0.0 {
                None
            } else {
                Some(n.to_string())
            }
        }
        Some(Value::String(s)) => {
            if s.is_empty() {
                None
            } else {
                Some(s.clone())
            }
        }
        Some(other) => Some(other.to_string()),
    }
}

fn write_update_log(ctx: &Ctx, message: &str, level: &str) {
    let now = LocalDateTime::now();
    let dir = ctx.logs_dir();
    let _ = ensure_dir(&dir);
    let path = dir.join("self-update.log");
    let line = format!(
        "[{:02}:{:02}:{:02}] [{}] {}\r\n",
        now.hour, now.minute, now.second, level, message
    );
    if let Ok(mut f) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = f.write_all(line.as_bytes());
    }
}

// ---------------------------------------------------------------- 版本与 tag

fn local_version(root: &Path) -> String {
    let p = root.join("install.ps1");
    if let Ok(data) = fs::read(&p) {
        let text = String::from_utf8_lossy(&data);
        let re = Regex::new(r"\$ScmVer\s*=\s*'(v[0-9][0-9.]*)'").unwrap();
        if let Some(c) = re.captures(&text) {
            if let Some(m) = c.get(1) {
                return m.as_str().to_string();
            }
        }
    }
    "v0.0.0".to_string()
}

fn parse_version(tag: &str) -> (i64, i64, i64) {
    let t = tag.trim();
    let t = t
        .strip_prefix('v')
        .or_else(|| t.strip_prefix('V'))
        .unwrap_or(t);
    let parts: Vec<&str> = t.split('.').collect();
    let mut nums = [0i64; 3];
    for (i, slot) in nums.iter_mut().enumerate() {
        let raw = parts.get(i).copied().unwrap_or("0");
        match raw.parse::<i64>() {
            Ok(n) if n >= 0 => *slot = n,
            _ => return (0, 0, 0),
        }
    }
    (nums[0], nums[1], nums[2])
}

fn select_main_tag(tags: &[String]) -> String {
    let re = Regex::new(r"(?i)^v\d+\.\d+(\.\d+)?$").unwrap();
    let mut main: Vec<&String> = tags.iter().filter(|t| re.is_match(t)).collect();
    main.sort_by(|a, b| parse_version(b).cmp(&parse_version(a)));
    main.first().map(|s| (*s).clone()).unwrap_or_default()
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0usize;
    let hexval = |c: u8| -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    };
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hexval(b[i + 1]), hexval(b[i + 2])) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn extract_tags_from_html(html: &str) -> Vec<String> {
    let re = Regex::new(r#"/releases/tag/([^"/?#]+)"#).unwrap();
    re.captures_iter(html)
        .filter_map(|c| c.get(1).map(|m| percent_decode(m.as_str())))
        .collect()
}

fn sort_unique_tags(mut tags: Vec<String>) -> Vec<String> {
    tags.sort_by(|a, b| {
        a.to_lowercase()
            .cmp(&b.to_lowercase())
            .then_with(|| a.cmp(b))
    });
    let mut seen: Vec<String> = Vec::new();
    let mut out: Vec<String> = Vec::new();
    for t in tags {
        let key = t.to_lowercase();
        if seen.iter().any(|k| *k == key) {
            continue;
        }
        seen.push(key);
        out.push(t);
    }
    out
}

struct TagResult {
    ok: bool,
    tags: Vec<String>,
    error: String,
}

fn get_update_tags(source: &str) -> TagResult {
    let mut tags: Vec<String> = Vec::new();
    let mut err = String::new();

    if source.eq_ignore_ascii_case("github") {
        let url = format!("https://github.com/{}/releases", REPO_GITHUB);
        match http_get(&url, None, 30) {
            Ok(body) => {
                let html = String::from_utf8_lossy(&body);
                tags = extract_tags_from_html(&html);
            }
            Err(e) => err = e,
        }
    } else {
        let api = format!(
            "https://gitee.com/api/v5/repos/{}/releases?per_page=100",
            REPO_GITEE
        );
        match http_get(&api, Some("application/json"), 30) {
            Ok(body) => match serde_json::from_slice::<Value>(&body) {
                Ok(v) => {
                    let items: Vec<&Value> = match &v {
                        Value::Array(a) => a.iter().collect(),
                        other => vec![other],
                    };
                    for r in items {
                        if let Some(tag) = r.get("tag_name") {
                            let s = match tag {
                                Value::String(s) => s.clone(),
                                Value::Number(n) => n.to_string(),
                                Value::Bool(b) => {
                                    if *b {
                                        "True".to_string()
                                    } else {
                                        String::new()
                                    }
                                }
                                _ => String::new(),
                            };
                            if !s.is_empty() {
                                tags.push(s);
                            }
                        }
                    }
                }
                Err(e) => err = e.to_string(),
            },
            Err(e) => err = e,
        }
        if tags.is_empty() {
            let url = format!("https://gitee.com/{}/releases", REPO_GITEE);
            match http_get(&url, None, 30) {
                Ok(body) => {
                    let html = String::from_utf8_lossy(&body);
                    tags = extract_tags_from_html(&html);
                }
                Err(e) => err = e,
            }
        }
    }

    TagResult {
        ok: !tags.is_empty(),
        tags: sort_unique_tags(tags),
        error: err,
    }
}

#[derive(Clone, Debug)]
struct CheckInfo {
    ok: bool,
    available: bool,
    current: String,
    latest: String,
    tag: String,
    source: String,
    zip_url: String,
    sha_url: String,
    release_page: String,
    error: String,
}

fn check_info(root: &Path, source: &str) -> CheckInfo {
    let order: Vec<&str> = if source.eq_ignore_ascii_case("gitee") {
        vec!["gitee", "github"]
    } else {
        vec!["github", "gitee"]
    };
    let current = local_version(root);
    let mut errors: Vec<String> = Vec::new();

    for src in order {
        let r = get_update_tags(src);
        if !r.ok {
            if !r.error.is_empty() {
                errors.push(format!("{}: {}", src, r.error));
            }
            continue;
        }
        let tag = select_main_tag(&r.tags);
        if tag.is_empty() {
            continue;
        }
        let repo = if src == "github" {
            REPO_GITHUB
        } else {
            REPO_GITEE
        };
        let base = if src == "github" {
            format!("https://github.com/{}", repo)
        } else {
            format!("https://gitee.com/{}", repo)
        };
        let available = parse_version(&tag) > parse_version(&current);
        return CheckInfo {
            ok: true,
            available,
            current: current.clone(),
            latest: tag.clone(),
            tag: tag.clone(),
            source: src.to_string(),
            zip_url: format!("{}/releases/download/{}/{}", base, tag, ASSET),
            sha_url: format!("{}/releases/download/{}/{}.sha256", base, tag, ASSET),
            release_page: format!("{}/releases/tag/{}", base, tag),
            error: String::new(),
        };
    }

    CheckInfo {
        ok: false,
        available: false,
        current: current.clone(),
        latest: String::new(),
        tag: String::new(),
        source: String::new(),
        zip_url: String::new(),
        sha_url: String::new(),
        release_page: String::new(),
        error: errors.join(" | "),
    }
}

// ---------------------------------------------------------------- check / install 模式

fn check_mode(mode: &str, args: &Value, ctx: &Ctx) -> Value {
    let source =
        ps_truthy_string(args.get("Source")).unwrap_or_else(|| "auto".to_string());
    let r = check_info(&ctx.root, &source);
    if !r.ok {
        return update_envelope(
            mode,
            vec![
                ("Error", json!(format!("check failed: {}", r.error))),
                ("Current", json!(r.current)),
            ],
        );
    }
    update_envelope(
        mode,
        vec![
            ("Current", json!(r.current)),
            ("Latest", json!(r.latest)),
            ("Tag", json!(r.tag)),
            ("Available", json!(r.available)),
            ("Source", json!(r.source)),
            ("ZipUrl", json!(r.zip_url)),
            ("ShaUrl", json!(r.sha_url)),
            ("ReleasePage", json!(r.release_page)),
        ],
    )
}

struct InstallResult {
    ok: bool,
    error: String,
    message: String,
    version: String,
}

fn install_mode(mode: &str, args: &Value, ctx: &Ctx) -> Value {
    let source =
        ps_truthy_string(args.get("Source")).unwrap_or_else(|| "auto".to_string());
    let mut wait_pid = arg_i64(args, "WaitPid", 0);

    let r = check_info(&ctx.root, &source);
    if !r.ok {
        return update_envelope(
            mode,
            vec![
                ("Ok", json!(false)),
                ("Failure", json!("check")),
                ("Message", json!(r.error)),
            ],
        );
    }
    if !r.available {
        return update_envelope(
            mode,
            vec![
                ("Ok", json!(false)),
                ("Failure", json!("no-update")),
                ("Message", json!(r.current)),
            ],
        );
    }
    if wait_pid <= 0 {
        wait_pid = std::process::id() as i64;
    }
    let i = install_impl(ctx, &r, wait_pid);
    update_envelope(
        mode,
        vec![
            ("Ok", json!(i.ok)),
            ("Failure", json!(i.error)),
            ("Message", json!(i.message)),
            ("Version", json!(i.version)),
        ],
    )
}

fn sha256_file_upper(path: &Path) -> Result<String, String> {
    let mut f = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()).to_uppercase())
}

fn install_impl(ctx: &Ctx, info: &CheckInfo, wait_pid: i64) -> InstallResult {
    if !scm_sys::is_admin() {
        return InstallResult {
            ok: false,
            error: "elevation-required".to_string(),
            message: String::new(),
            version: String::new(),
        };
    }
    if info.tag.is_empty() || info.zip_url.is_empty() {
        return InstallResult {
            ok: false,
            error: "no-update-info".to_string(),
            message: String::new(),
            version: String::new(),
        };
    }

    let work = ctx.root.join("state").join("update");
    let new_dir = work.join("new");
    let zip = work.join(format!("ServerCoreManager-{}.zip", info.tag));
    let marker = work.join("failed.txt");

    let result: Result<InstallResult, String> = (|| {
        if work.exists() {
            let _ = fs::remove_file(&zip);
            let _ = fs::remove_file(work.join(format!(
                "ServerCoreManager-{}.zip.sha256",
                info.tag
            )));
            if new_dir.exists() {
                let _ = fs::remove_dir_all(&new_dir);
            }
        }
        ensure_dir(&work).map_err(|e| format!("创建更新目录失败：{}", e))?;
        if marker.exists() {
            let _ = fs::remove_file(&marker);
        }

        write_update_log(ctx, &format!("下载更新包: {}", info.zip_url), "INFO");
        http_download_file(&info.zip_url, &zip, 600)?;

        // 侧车哈希必须存在且一致；对不上就中止，绝不解压
        let sha_check: Result<(), String> = (|| {
            let body = http_get(&info.sha_url, None, 60)?;
            let txt = String::from_utf8_lossy(&body).into_owned();
            let txt = txt.trim_start_matches('\u{feff}');
            let expect = txt.split_whitespace().next().unwrap_or("").to_string();
            let re = Regex::new(r"^[0-9A-Fa-f]{64}$").unwrap();
            if !re.is_match(&expect) {
                return Err("sha256 sidecar has unexpected content".to_string());
            }
            let actual = sha256_file_upper(&zip)?;
            if actual.eq_ignore_ascii_case(&expect) {
                Ok(())
            } else {
                Err(format!(
                    "hash mismatch: expected {}, actual {}",
                    expect, actual
                ))
            }
        })();
        if let Err(msg) = sha_check {
            let _ = fs::remove_file(&zip);
            return Ok(InstallResult {
                ok: false,
                error: "hash".to_string(),
                version: info.tag.clone(),
                message: msg,
            });
        }
        write_update_log(ctx, "更新包哈希校验通过", "OK");

        ensure_dir(&new_dir).map_err(|e| format!("创建解压目录失败：{}", e))?;
        {
            let file = fs::File::open(&zip).map_err(|e| e.to_string())?;
            let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
            archive.extract(&new_dir).map_err(|e| e.to_string())?;
        }
        for need in [
            "install.ps1",
            "ui\\bin\\ScmUi.exe",
            "scm.exe",
            "ui\\bin\\scm_core.dll",
        ] {
            if !new_dir.join(need).is_file() {
                return Ok(InstallResult {
                    ok: false,
                    error: "package".to_string(),
                    version: info.tag.clone(),
                    message: format!("missing {}", need),
                });
            }
        }

        // 用更新包里的新 scm.exe 做“替换执行器”：复制到 work 目录再启动，
        // 避免自锁待替换的 <root>\scm.exe（运行中的 exe 无法被覆盖）。
        let scm_exe_path = work.join("selfupdate-apply.exe");
        fs::copy(new_dir.join("scm.exe"), &scm_exe_path)
            .map_err(|e| format!("准备自更新执行器失败：{}", e))?;
        let restart = ctx.root.join("scm.exe");
        let mut cmd = Command::new(&scm_exe_path);
        cmd.arg("selfupdate-apply")
            .arg("--root")
            .arg(&ctx.root)
            .arg("--newdir")
            .arg(&new_dir)
            .arg("--wait-pid")
            .arg(wait_pid.to_string())
            .arg("--restart")
            .arg(&restart)
            .arg("--marker")
            .arg(&marker)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW);
        cmd.spawn()
            .map_err(|e| format!("启动自更新进程失败：{}", e))?;

        write_update_log(
            ctx,
            &format!(
                "已交棒给 Rust 自更新进程，等待主进程退出: {}",
                scm_exe_path.to_string_lossy()
            ),
            "INFO",
        );
        Ok(InstallResult {
            ok: true,
            error: String::new(),
            version: info.tag.clone(),
            message: String::new(),
        })
    })();

    match result {
        Ok(r) => r,
        Err(e) => InstallResult {
            ok: false,
            error: "download".to_string(),
            version: info.tag.clone(),
            message: e,
        },
    }
}

// ---------------------------------------------------------------- HTTP（系统 curl 优先，WinHTTP 兜底）

fn system_root() -> String {
    std::env::var("SystemRoot")
        .or_else(|_| std::env::var("windir"))
        .unwrap_or_else(|_| "C:\\Windows".to_string())
}

fn system_curl_path() -> Option<String> {
    let p = Path::new(&system_root())
        .join("System32")
        .join("curl.exe");
    if p.exists() {
        Some(p.to_string_lossy().into_owned())
    } else {
        None
    }
}

fn http_get(url: &str, accept: Option<&str>, timeout_sec: u64) -> Result<Vec<u8>, String> {
    if let Some(curl) = system_curl_path() {
        let mut args: Vec<String> = vec![
            "-sS".to_string(),
            "-L".to_string(),
            "--fail".to_string(),
            "--ssl-no-revoke".to_string(),
            "--connect-timeout".to_string(),
            "15".to_string(),
            "--max-time".to_string(),
            timeout_sec.to_string(),
            "-A".to_string(),
            USER_AGENT.to_string(),
        ];
        if let Some(a) = accept {
            args.push("-H".to_string());
            args.push(format!("Accept: {}", a));
        }
        args.push(url.to_string());
        let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
        let out = run(&curl, &refs, None, (timeout_sec + 15) * 1000);
        if out.ok() {
            return Ok(out.stdout.into_bytes());
        }
        let msg = out.stderr.trim().to_string();
        return Err(if !msg.is_empty() {
            msg
        } else {
            format!("curl 退出码 {}", out.code.unwrap_or(-1))
        });
    }
    let timeout_ms = (timeout_sec.saturating_mul(1000)).min(i32::MAX as u64) as i32;
    winhttp_get(url, accept, timeout_ms)
}

fn http_download_file(url: &str, out_file: &Path, timeout_sec: u64) -> Result<u64, String> {
    if let Some(parent) = out_file.parent() {
        ensure_dir(parent).map_err(|e| e.to_string())?;
    }
    if let Some(curl) = system_curl_path() {
        let _ = fs::remove_file(out_file);
        let out_s = out_file.to_string_lossy().into_owned();
        let args = [
            "-L".to_string(),
            "--ssl-no-revoke".to_string(),
            "--fail".to_string(),
            "--retry".to_string(),
            "1".to_string(),
            "--retry-delay".to_string(),
            "2".to_string(),
            "--connect-timeout".to_string(),
            "20".to_string(),
            "--max-time".to_string(),
            timeout_sec.to_string(),
            "-A".to_string(),
            USER_AGENT.to_string(),
            "-sS".to_string(),
            "-o".to_string(),
            out_s,
            url.to_string(),
        ];
        let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
        let out = run(&curl, &refs, None, (timeout_sec + 30) * 1000);
        if out.ok() && out_file.exists() {
            let len = fs::metadata(out_file).map(|m| m.len()).unwrap_or(0);
            return Ok(len);
        }
        let _ = fs::remove_file(out_file);
        let msg = out.stderr.trim().to_string();
        return Err(if !msg.is_empty() {
            msg
        } else {
            format!("curl 退出码 {}", out.code.unwrap_or(-1))
        });
    }
    let timeout_ms = (timeout_sec.saturating_mul(1000)).min(i32::MAX as u64) as i32;
    winhttp_download(url, out_file, timeout_ms)
}

#[allow(non_snake_case)]
mod winhttp_ffi {
    use std::ffi::c_void;

    #[link(name = "winhttp")]
    extern "system" {
        pub fn WinHttpOpen(
            pszAgentW: *const u16,
            dwAccessType: u32,
            pszProxyW: *const u16,
            pszProxyBypassW: *const u16,
            dwFlags: u32,
        ) -> *mut c_void;
        pub fn WinHttpConnect(
            hSession: *mut c_void,
            pswzServerName: *const u16,
            nServerPort: u16,
            dwReserved: u32,
        ) -> *mut c_void;
        pub fn WinHttpOpenRequest(
            hConnect: *mut c_void,
            pwszVerb: *const u16,
            pwszObjectName: *const u16,
            pwszVersion: *const u16,
            pwszReferrer: *const u16,
            ppwszAcceptTypes: *const *const u16,
            dwFlags: u32,
        ) -> *mut c_void;
        pub fn WinHttpSetTimeouts(
            hInternet: *mut c_void,
            nResolveTimeout: i32,
            nConnectTimeout: i32,
            nSendTimeout: i32,
            nReceiveTimeout: i32,
        ) -> i32;
        pub fn WinHttpSetOption(
            hInternet: *mut c_void,
            dwOption: u32,
            lpBuffer: *const c_void,
            dwBufferLength: u32,
        ) -> i32;
        pub fn WinHttpSendRequest(
            hRequest: *mut c_void,
            lpszHeaders: *const u16,
            dwHeadersLength: u32,
            lpOptional: *const c_void,
            dwOptionalLength: u32,
            dwTotalLength: u32,
            dwContext: usize,
        ) -> i32;
        pub fn WinHttpReceiveResponse(hRequest: *mut c_void, lpReserved: *mut c_void) -> i32;
        pub fn WinHttpQueryHeaders(
            hRequest: *mut c_void,
            dwInfoLevel: u32,
            pwszName: *const u16,
            lpBuffer: *mut c_void,
            lpdwBufferLength: *mut u32,
            lpdwIndex: *mut u32,
        ) -> i32;
        pub fn WinHttpReadData(
            hRequest: *mut c_void,
            lpBuffer: *mut c_void,
            dwNumberOfBytesToRead: u32,
            lpdwNumberOfBytesRead: *mut u32,
        ) -> i32;
        pub fn WinHttpCloseHandle(hInternet: *mut c_void) -> i32;
    }
}

struct WinHttpHandle(*mut c_void);
impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                winhttp_ffi::WinHttpCloseHandle(self.0);
            }
        }
    }
}

struct ParsedUrl {
    secure: bool,
    host: String,
    port: u16,
    path: String,
}

fn parse_url(url: &str) -> Result<ParsedUrl, String> {
    let u = url.trim();
    let (secure, rest) = if let Some(r) = u.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = u.strip_prefix("http://") {
        (false, r)
    } else if let Some(r) = u.strip_prefix("HTTPS://") {
        (true, r)
    } else if let Some(r) = u.strip_prefix("HTTP://") {
        (false, r)
    } else {
        return Err(format!("不支持的 URL：{}", url));
    };
    let (authority, path) = match rest.find(|c| c == '/' || c == '?' || c == '#') {
        Some(idx) => {
            let (a, p) = rest.split_at(idx);
            let p = if p.starts_with('?') {
                format!("/{}", p)
            } else if p.starts_with('#') {
                "/".to_string()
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
    let port = port.unwrap_or(if secure { 443 } else { 80 });
    Ok(ParsedUrl {
        secure,
        host,
        port,
        path,
    })
}

fn resolve_location(current: &str, loc: &str) -> String {
    let loc = loc.trim();
    if loc.starts_with("http://") || loc.starts_with("https://") {
        return loc.to_string();
    }
    let secure = current.to_ascii_lowercase().starts_with("https://");
    let scheme = if secure { "https" } else { "http" };
    let no_scheme = current.splitn(2, "://").nth(1).unwrap_or("");
    let authority = no_scheme.split('/').next().unwrap_or("");
    if let Some(rest) = loc.strip_prefix("//") {
        return format!("{}://{}", scheme, rest);
    }
    if loc.starts_with('/') {
        return format!("{}://{}{}", scheme, authority, loc);
    }
    let base_path = match no_scheme.find('/') {
        Some(idx) => &no_scheme[idx..],
        None => "/",
    };
    let dir = match base_path.rfind('/') {
        Some(idx) => &base_path[..=idx],
        None => "/",
    };
    format!("{}://{}{}{}", scheme, authority, dir, loc)
}

fn query_header_string(req: *mut c_void, level: u32) -> String {
    let mut len: u32 = 0;
    unsafe {
        winhttp_ffi::WinHttpQueryHeaders(
            req,
            level,
            std::ptr::null(),
            std::ptr::null_mut(),
            &mut len,
            std::ptr::null_mut(),
        );
    }
    if len == 0 {
        return String::new();
    }
    let mut buf = vec![0u16; (len as usize) / 2 + 2];
    let mut len2 = (buf.len() * 2) as u32;
    let ok = unsafe {
        winhttp_ffi::WinHttpQueryHeaders(
            req,
            level,
            std::ptr::null(),
            buf.as_mut_ptr() as *mut c_void,
            &mut len2,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return String::new();
    }
    scm_sys::from_wide(&buf)
}

fn query_status_code(req: *mut c_void) -> u32 {
    let mut status: u32 = 0;
    let mut len: u32 = std::mem::size_of::<u32>() as u32;
    let ok = unsafe {
        winhttp_ffi::WinHttpQueryHeaders(
            req,
            0x2000_0000 | 19,
            std::ptr::null(),
            &mut status as *mut u32 as *mut c_void,
            &mut len,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        0
    } else {
        status
    }
}

fn open_http_request(
    url: &str,
    verb: &str,
    accept: Option<&str>,
    receive_timeout_ms: i32,
) -> Result<(WinHttpHandle, WinHttpHandle, WinHttpHandle), String> {
    let parsed = parse_url(url)?;
    let agent = to_wide(USER_AGENT);
    let session_raw = unsafe {
        winhttp_ffi::WinHttpOpen(agent.as_ptr(), 0, std::ptr::null(), std::ptr::null(), 0)
    };
    if session_raw.is_null() {
        return Err(format!(
            "无法初始化 HTTP 会话：{}",
            scm_sys::last_error_message()
        ));
    }
    let session = WinHttpHandle(session_raw);
    unsafe {
        winhttp_ffi::WinHttpSetTimeouts(session.0, 20000, 20000, 20000, receive_timeout_ms);
        // TLS 1.0 / 1.1 / 1.2（Server 2008 R2 起可用）
        let protos: u32 = 0x80 | 0x200 | 0x800;
        let _ = winhttp_ffi::WinHttpSetOption(
            session.0,
            84, // WINHTTP_OPTION_SECURE_PROTOCOLS
            &protos as *const u32 as *const c_void,
            4,
        );
    }
    let host_w = to_wide(&parsed.host);
    let conn_raw = unsafe { winhttp_ffi::WinHttpConnect(session.0, host_w.as_ptr(), parsed.port, 0) };
    if conn_raw.is_null() {
        return Err(format!(
            "无法连接主机 {}：{}",
            parsed.host,
            scm_sys::last_error_message()
        ));
    }
    let conn = WinHttpHandle(conn_raw);
    let verb_w = to_wide(verb);
    let path_w = to_wide(&parsed.path);
    let flags = if parsed.secure { 0x0080_0000 } else { 0 };
    let req_raw = unsafe {
        winhttp_ffi::WinHttpOpenRequest(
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
        return Err(format!(
            "无法创建 HTTP 请求：{}",
            scm_sys::last_error_message()
        ));
    }
    let req = WinHttpHandle(req_raw);
    let headers_w = accept.map(|a| to_wide(&format!("Accept: {}\r\n", a)));
    let (hdr_ptr, hdr_len) = match &headers_w {
        Some(h) => (h.as_ptr(), u32::MAX),
        None => (std::ptr::null(), 0),
    };
    let ok = unsafe {
        winhttp_ffi::WinHttpSendRequest(
            req.0,
            hdr_ptr,
            hdr_len,
            std::ptr::null(),
            0,
            0,
            0,
        )
    };
    if ok == 0 {
        return Err(format!(
            "发送 HTTP 请求失败：{}",
            scm_sys::last_error_message()
        ));
    }
    let ok = unsafe { winhttp_ffi::WinHttpReceiveResponse(req.0, std::ptr::null_mut()) };
    if ok == 0 {
        return Err(format!(
            "接收 HTTP 响应失败：{}",
            scm_sys::last_error_message()
        ));
    }
    Ok((session, conn, req))
}

fn winhttp_get(url: &str, accept: Option<&str>, receive_timeout_ms: i32) -> Result<Vec<u8>, String> {
    let mut current = url.to_string();
    for _ in 0..10 {
        let (session, conn, req) = open_http_request(&current, "GET", accept, receive_timeout_ms.max(30000))?;
        let status = query_status_code(req.0);
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let loc = query_header_string(req.0, 33);
            drop(req);
            drop(conn);
            drop(session);
            if loc.is_empty() {
                return Err(format!("远程服务器返回错误: ({})", status));
            }
            current = resolve_location(&current, &loc);
            continue;
        }
        if !(200..300).contains(&status) {
            return Err(format!("远程服务器返回错误: ({})", status));
        }
        let mut body: Vec<u8> = Vec::new();
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let mut read: u32 = 0;
            let ok = unsafe {
                winhttp_ffi::WinHttpReadData(
                    req.0,
                    buf.as_mut_ptr() as *mut c_void,
                    buf.len() as u32,
                    &mut read,
                )
            };
            if ok == 0 {
                return Err(format!(
                    "读取 HTTP 响应失败：{}",
                    scm_sys::last_error_message()
                ));
            }
            if read == 0 {
                break;
            }
            body.extend_from_slice(&buf[..read as usize]);
        }
        return Ok(body);
    }
    Err("重定向次数过多".to_string())
}

fn winhttp_download(url: &str, out_file: &Path, receive_timeout_ms: i32) -> Result<u64, String> {
    let mut current = url.to_string();
    for _ in 0..10 {
        let (session, conn, req) =
            open_http_request(&current, "GET", None, receive_timeout_ms.max(600000))?;
        let status = query_status_code(req.0);
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let loc = query_header_string(req.0, 33);
            drop(req);
            drop(conn);
            drop(session);
            if loc.is_empty() {
                return Err(format!("远程服务器返回错误: ({})", status));
            }
            current = resolve_location(&current, &loc);
            continue;
        }
        if !(200..300).contains(&status) {
            return Err(format!("远程服务器返回错误: ({})", status));
        }
        if let Some(parent) = out_file.parent() {
            ensure_dir(parent).map_err(|e| e.to_string())?;
        }
        let mut f = fs::File::create(out_file).map_err(|e| e.to_string())?;
        let mut total: u64 = 0;
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let mut read: u32 = 0;
            let ok = unsafe {
                winhttp_ffi::WinHttpReadData(
                    req.0,
                    buf.as_mut_ptr() as *mut c_void,
                    buf.len() as u32,
                    &mut read,
                )
            };
            if ok == 0 {
                return Err(format!(
                    "读取 HTTP 响应失败：{}",
                    scm_sys::last_error_message()
                ));
            }
            if read == 0 {
                break;
            }
            f.write_all(&buf[..read as usize]).map_err(|e| e.to_string())?;
            total += read as u64;
        }
        let _ = f.flush();
        return Ok(total);
    }
    Err("重定向次数过多".to_string())
}
