//! SCM 附属工具（对应 gui\Run-GuiReadyPlugins.ps1 与 lib\GuiReady.Plugins.ps1）
//!
//! 模式：list / install
//! 安装位置 payload\plugins\<id>，下载走 WinHTTP（动态加载 winhttp.dll，兼容 2008 R2）。

use std::ffi::c_void;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Number, Value};
use sha2::{Digest, Sha256};
use zip::ZipArchive;

use crate::ctx::{ensure_dir, now_roundtrip, Ctx};
use scm_sys::dynamic::{sym_as, Module};
use scm_sys::time::LocalDateTime;
use scm_sys::{last_error_message, to_wide};

pub fn handle(mode: &str, args: &Value, ctx: &Ctx) -> Option<Value> {
    match mode {
        "list" => Some(do_list(ctx)),
        "install" => Some(do_install(args, ctx)),
        _ => Some(plugin_err(mode, &format!("未知模式：{}", mode))),
    }
}

fn plugin_ok(mode: &str, data: Value, items: Value) -> Value {
    json!({
        "Mode": mode,
        "Stamp": now_roundtrip(),
        "Error": "",
        "Data": data,
        "Items": items,
    })
}

/// 原 runner 的 catch 分支没有传 -Items，PowerShell 里 `@($null)` 会序列化成 [null]
fn plugin_err(mode: &str, msg: &str) -> Value {
    json!({
        "Mode": mode,
        "Stamp": now_roundtrip(),
        "Error": msg,
        "Data": Value::Null,
        "Items": [Value::Null],
    })
}

// ---------------------------------------------------------------- 工具清单

struct PluginDef {
    id: &'static str,
    title: &'static str,
    kind: &'static str,
    branch: &'static str,
    desc: &'static str,
    github_zip: &'static str,
    gitee_zip: &'static str,
    branch_page: &'static str,
    gitee_page: &'static str,
}

fn plugin_catalog() -> Vec<PluginDef> {
    vec![
        PluginDef {
            id: "scterm",
            title: "scterm",
            kind: "终端",
            branch: "tool/scterm",
            desc: "Rust 单文件终端多路复用，Server Core 可直接运行（发行包内含 scterm.exe）。",
            github_zip: "https://github.com/Server-Core-Mananger/Server-core-manager/releases/download/scterm-v0.1.0/scterm-v0.1.0-win-x64.zip",
            gitee_zip: "https://gitee.com/orangearc655743/server-core-manager/releases/download/scterm-v0.1.0/scterm-v0.1.0-win-x64.zip",
            branch_page: "https://github.com/Server-Core-Mananger/Server-core-manager/releases/tag/scterm-v0.1.0",
            gitee_page: "https://gitee.com/orangearc655743/server-core-manager/releases/tag/scterm-v0.1.0",
        },
        PluginDef {
            id: "tuimonitor",
            title: "scm-top",
            kind: "TUI 监控",
            branch: "tool/tuimonitor",
            desc: "零依赖 TUI 监控（Get-Counter / CIM），离线可用；发行包内含 scm-top.ps1 / .cmd。",
            github_zip: "https://github.com/Server-Core-Mananger/Server-core-manager/releases/download/scm-top-v0.1.0/scm-top-v0.1.0.zip",
            gitee_zip: "https://gitee.com/orangearc655743/server-core-manager/releases/download/scm-top-v0.1.0/scm-top-v0.1.0.zip",
            branch_page: "https://github.com/Server-Core-Mananger/Server-core-manager/releases/tag/scm-top-v0.1.0",
            gitee_page: "https://gitee.com/orangearc655743/server-core-manager/releases/tag/scm-top-v0.1.0",
        },
        PluginDef {
            id: "textm",
            title: "Textm",
            kind: "文本 / 代码编辑",
            branch: "tool/textm",
            desc: "终端 / 图形双模式编辑器（Rust，单文件）；发行包内含 textm.exe、使用说明与技术文档。",
            github_zip: "https://github.com/Server-Core-Mananger/Server-core-manager/releases/download/textm-v2.0.0/textm-v2.0.0-win-x64.zip",
            gitee_zip: "https://gitee.com/orangearc655743/server-core-manager/releases/download/textm-v2.0.0/textm-v2.0.0-win-x64.zip",
            branch_page: "https://github.com/Server-Core-Mananger/Server-core-manager/releases/tag/textm-v2.0.0",
            gitee_page: "https://gitee.com/orangearc655743/server-core-manager/releases/tag/textm-v2.0.0",
        },
    ]
}

fn plugin_root(ctx: &Ctx) -> PathBuf {
    ctx.join("payload\\plugins")
}

// ---------------------------------------------------------------- 本地状态

fn ps_string(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => {
            if *b {
                "True".to_string()
            } else {
                "False".to_string()
            }
        }
        Value::Number(n) => n.to_string(),
        other => other.to_string(),
    }
}

fn field_str(v: &Value, key: &str) -> String {
    v.get(key).map(ps_string).unwrap_or_default()
}

fn ps_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|x| x != 0.0).unwrap_or(false),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(_) => true,
    }
}

struct LocalState {
    path: String,
    installed: bool,
    file_count: i64,
    size_mb: f64,
    installed_at: String,
    source: String,
    sha256: String,
}

fn read_json_bom(path: &Path) -> Option<Value> {
    let bytes = fs::read(path).ok()?;
    let bytes = if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        &bytes[3..]
    } else {
        &bytes[..]
    };
    let text = String::from_utf8_lossy(bytes);
    serde_json::from_str(&text).ok()
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) {
    if let Ok(rd) = fs::read_dir(dir) {
        for ent in rd.flatten() {
            let p = ent.path();
            let ft = match ent.file_type() {
                Ok(t) => t,
                Err(_) => continue,
            };
            if ft.is_dir() {
                collect_files(&p, out);
            } else if ft.is_file() {
                out.push(p);
            }
        }
    }
}

fn round2(x: f64) -> f64 {
    let scaled = x * 100.0;
    let floor = scaled.floor();
    let diff = scaled - floor;
    let r = if (diff - 0.5).abs() < 1e-9 {
        if (floor as i64) % 2 == 0 {
            floor
        } else {
            floor + 1.0
        }
    } else {
        scaled.round()
    };
    r / 100.0
}

fn local_state(root: &Path, id: &str) -> LocalState {
    let dir = root.join(id);
    let marker_path = dir.join(".scm-plugin.json");
    let marker: Option<Value> = if marker_path.exists() {
        read_json_bom(&marker_path)
    } else {
        None
    };

    let mut files: Vec<PathBuf> = Vec::new();
    if dir.is_dir() {
        collect_files(&dir, &mut files);
    }
    let count = files.len() as i64;
    let mut bytes: u64 = 0;
    for f in &files {
        if let Ok(m) = fs::metadata(f) {
            bytes = bytes.saturating_add(m.len());
        }
    }
    let size_mb = round2(bytes as f64 / 1048576.0);
    let installed = count > 0;
    let (installed_at, source, sha256) = match &marker {
        Some(m) => (
            field_str(m, "InstalledAt"),
            field_str(m, "Source"),
            field_str(m, "Sha256"),
        ),
        None => (String::new(), String::new(), String::new()),
    };
    LocalState {
        path: dir.to_string_lossy().into_owned(),
        installed,
        file_count: count,
        size_mb,
        installed_at,
        source,
        sha256,
    }
}

fn size_value(mb: f64) -> Value {
    if mb == 0.0 {
        json!(0)
    } else {
        Number::from_f64(mb)
            .map(Value::Number)
            .unwrap_or_else(|| json!(0))
    }
}

fn do_list(ctx: &Ctx) -> Value {
    let root = plugin_root(ctx);
    let mut items: Vec<Value> = Vec::new();
    for it in plugin_catalog() {
        let s = local_state(&root, it.id);
        items.push(json!({
            "Id": it.id,
            "Name": it.title,
            "Kind": it.kind,
            "Desc": it.desc,
            "Branch": it.branch,
            "GitHubZip": it.github_zip,
            "GiteeZip": it.gitee_zip,
            "BranchPage": it.branch_page,
            "GiteePage": it.gitee_page,
            "LocalPath": s.path,
            "LocalState": if s.installed { "已下载" } else { "未下载" },
            "LocalSizeMB": size_value(s.size_mb),
            "FileCount": s.file_count,
            "InstalledAt": s.installed_at,
            "Source": s.source,
            "Sha256": s.sha256,
        }));
    }
    let count = items.len();
    plugin_ok(
        "list",
        json!({
            "Root": root.to_string_lossy(),
            "Count": count,
        }),
        Value::Array(items),
    )
}

// ---------------------------------------------------------------- 日志

fn log_path(ctx: &Ctx) -> PathBuf {
    let now = LocalDateTime::now();
    ctx.logs_dir()
        .join(format!("plugins-{:04}{:02}{:02}.log", now.year, now.month, now.day))
}

fn write_log(ctx: &Ctx, message: &str, level: &str) {
    let now = LocalDateTime::now();
    let _ = ensure_dir(&ctx.logs_dir());
    let path = log_path(ctx);
    let line = format!(
        "[{:02}:{:02}:{:02}] [{}] {}\r\n",
        now.hour, now.minute, now.second, level, message
    );
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = f.write_all(line.as_bytes());
    }
}

// ---------------------------------------------------------------- 安装

fn do_install(args: &Value, ctx: &Ctx) -> Value {
    let id = match args.get("Id") {
        Some(v) if !v.is_null() => ps_string(v),
        _ => String::new(),
    };
    if id.is_empty() {
        write_log(ctx, "runner 失败：缺少参数 Id", "ERROR");
        return plugin_err("install", "缺少参数 Id");
    }

    let mut source = match args.get("Source") {
        Some(v) if !v.is_null() => ps_string(v),
        _ => "github".to_string(),
    };
    if !source.eq_ignore_ascii_case("gitee") {
        source = "github".to_string();
    }

    let dry = match args.get("DryRun") {
        Some(v) if !v.is_null() => ps_truthy(v),
        _ => false,
    };

    let catalog = plugin_catalog();
    let def = catalog.iter().find(|d| d.id.eq_ignore_ascii_case(&id));
    let def = match def {
        Some(d) => d,
        None => {
            let msg = format!("未知附属工具：{}", id);
            write_log(ctx, &format!("runner 失败：{}", msg), "ERROR");
            return plugin_err("install", &msg);
        }
    };

    let url = if source.eq_ignore_ascii_case("gitee") {
        def.gitee_zip.to_string()
    } else {
        def.github_zip.to_string()
    };
    let root = plugin_root(ctx);
    let target = root.join(&id);
    let target_str = target.to_string_lossy().into_owned();

    write_log(
        ctx,
        &format!("附属工具 {}（{} 线路）", def.title, source),
        "STEP",
    );
    write_log(ctx, &format!("下载地址：{}", url), "INFO");
    write_log(ctx, &format!("安装目录：{}", target_str), "INFO");

    if dry {
        write_log(
            ctx,
            &format!(
                "[预览] 将下载并解压到 {}（已安装时整体替换，失败保留旧版本）",
                target_str
            ),
            "DRY",
        );
        return plugin_ok(
            "install",
            json!({
                "Id": id,
                "Source": source,
                "Url": url,
                "Path": target_str,
                "DryRun": true,
                "Ok": true,
            }),
            json!([]),
        );
    }

    match install_plugin(
        ctx,
        &id,
        def.branch,
        &source,
        &url,
        &root,
        &target,
    ) {
        Ok(data) => plugin_ok("install", data, json!([])),
        Err(e) => {
            write_log(ctx, &format!("runner 失败：{}", e), "ERROR");
            plugin_err("install", &e)
        }
    }
}

fn install_plugin(
    ctx: &Ctx,
    id: &str,
    branch: &str,
    source: &str,
    url: &str,
    root: &Path,
    target: &Path,
) -> Result<Value, String> {
    let work = std::env::temp_dir().join(format!("scm-plugin-{}-{}", id, rand8()));
    let zip = work.join(format!("{}.zip", id));
    let extract = work.join("extract");
    fs::create_dir_all(&work).map_err(|e| e.to_string())?;

    let inner = (|| -> Result<Value, String> {
        let sw = Instant::now();
        write_log(ctx, &format!("开始下载（{}）…", source), "INFO");
        http_download(url, &zip)?;
        let elapsed = sw.elapsed().as_secs_f64();

        if !zip.exists() {
            return Err("下载失败：没有生成文件".to_string());
        }
        let len = fs::metadata(&zip).map_err(|e| e.to_string())?.len();
        if len < 1024 {
            return Err(format!(
                "下载内容异常（只有 {} 字节，可能是不存在分支的错误页）",
                len
            ));
        }

        let mut head = [0u8; 2];
        {
            use std::io::Read;
            let mut f = fs::File::open(&zip).map_err(|e| e.to_string())?;
            let n = f.read(&mut head).map_err(|e| e.to_string())?;
            if n < 2 || head[0] != 0x50 || head[1] != 0x4B {
                return Err(
                    "下载到的不是 zip（文件头不是 PK），可能被登录页或代理拦截了".to_string(),
                );
            }
        }

        let bytes = fs::read(&zip).map_err(|e| e.to_string())?;
        let mut hasher = Sha256::new();
        hasher.update(&bytes);
        let sha = hex::encode(hasher.finalize());
        let size_text = if len >= 1048576 {
            format!("{:.2} MB", len as f64 / 1048576.0)
        } else {
            format!("{:.0} KB", len as f64 / 1024.0)
        };
        write_log(
            ctx,
            &format!(
                "下载完成：{}，用时 {:.1} 秒，SHA256 {}",
                size_text, elapsed, sha
            ),
            "OK",
        );

        if extract.exists() {
            let _ = fs::remove_dir_all(&extract);
        }
        fs::create_dir_all(&extract).map_err(|e| e.to_string())?;
        {
            let f = fs::File::open(&zip).map_err(|e| format!("解压失败: {}", e))?;
            let mut archive =
                ZipArchive::new(f).map_err(|e| format!("解压失败: {}", e))?;
            for i in 0..archive.len() {
                let mut entry = archive
                    .by_index(i)
                    .map_err(|e| format!("解压失败: {}", e))?;
                let name = match entry.enclosed_name() {
                    Some(n) => n.to_path_buf(),
                    None => return Err("解压失败: 压缩包内路径非法".to_string()),
                };
                let out_path = extract.join(&name);
                if entry.is_dir() {
                    fs::create_dir_all(&out_path).map_err(|e| e.to_string())?;
                } else {
                    if let Some(parent) = out_path.parent() {
                        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                    }
                    let mut out = fs::File::create(&out_path).map_err(|e| e.to_string())?;
                    std::io::copy(&mut entry, &mut out).map_err(|e| e.to_string())?;
                }
            }
        }

        let mut top: Vec<PathBuf> = Vec::new();
        if let Ok(rd) = fs::read_dir(&extract) {
            for ent in rd.flatten() {
                top.push(ent.path());
            }
        }
        let src = if top.len() == 1 && top[0].is_dir() {
            top[0].clone()
        } else {
            extract.clone()
        };

        let mut files: Vec<PathBuf> = Vec::new();
        collect_files(&src, &mut files);
        if files.is_empty() {
            return Err("压缩包里没有文件".to_string());
        }

        let stage = work.join("stage");
        fs::create_dir_all(&stage).map_err(|e| e.to_string())?;
        if let Ok(rd) = fs::read_dir(&src) {
            for ent in rd.flatten() {
                let from = ent.path();
                let to = stage.join(ent.file_name());
                copy_any(&from, &to)?;
            }
        }

        let marker = json!({
            "Id": id,
            "Branch": branch,
            "Source": source,
            "Url": url,
            "Sha256": sha,
            "InstalledAt": now_roundtrip(),
            "FileCount": files.len(),
        });
        let marker_text = serde_json::to_string_pretty(&marker)
            .map_err(|e| e.to_string())?
            .replace('\n', "\r\n");
        let mut marker_bytes: Vec<u8> = Vec::with_capacity(marker_text.len() + 3);
        marker_bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
        marker_bytes.extend_from_slice(marker_text.as_bytes());
        fs::write(stage.join(".scm-plugin.json"), &marker_bytes).map_err(|e| e.to_string())?;

        if !root.exists() {
            fs::create_dir_all(root).map_err(|e| e.to_string())?;
        }

        let mut backup: Option<PathBuf> = None;
        if target.exists() {
            let now = LocalDateTime::now();
            let b = PathBuf::from(format!(
                "{}.old-{:04}{:02}{:02}{:02}{:02}{:02}",
                target.to_string_lossy(),
                now.year,
                now.month,
                now.day,
                now.hour,
                now.minute,
                now.second
            ));
            if b.exists() {
                let _ = remove_any(&b);
            }
            move_path(target, &b)?;
            backup = Some(b);
        }
        if let Err(e) = move_path(&stage, target) {
            if let Some(b) = &backup {
                if b.exists() {
                    if target.exists() {
                        let _ = remove_any(target);
                    }
                    let _ = move_path(b, target);
                    write_log(ctx, "新版本落位失败，已恢复旧版本", "WARN");
                }
            }
            return Err(e);
        }
        if let Some(b) = &backup {
            if b.exists() {
                let _ = remove_any(b);
            }
        }

        write_log(
            ctx,
            &format!("已安装到 {}（{} 个文件）", target.to_string_lossy(), files.len()),
            "OK",
        );
        Ok(json!({
            "Id": id,
            "Source": source,
            "Url": url,
            "Path": target.to_string_lossy(),
            "DryRun": false,
            "Ok": true,
            "FileCount": files.len(),
            "Sha256": sha,
        }))
    })();

    let _ = remove_any(&work);
    inner
}

fn copy_any(src: &Path, dst: &Path) -> Result<(), String> {
    let meta = fs::metadata(src).map_err(|e| e.to_string())?;
    if meta.is_dir() {
        fs::create_dir_all(dst).map_err(|e| e.to_string())?;
        let rd = fs::read_dir(src).map_err(|e| e.to_string())?;
        for ent in rd {
            let ent = ent.map_err(|e| e.to_string())?;
            copy_any(&ent.path(), &dst.join(ent.file_name()))?;
        }
    } else {
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        fs::copy(src, dst).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn remove_any(p: &Path) -> Result<(), String> {
    if !p.exists() {
        return Ok(());
    }
    let meta = fs::metadata(p).map_err(|e| e.to_string())?;
    if meta.is_dir() {
        fs::remove_dir_all(p).map_err(|e| e.to_string())
    } else {
        fs::remove_file(p).map_err(|e| e.to_string())
    }
}

fn move_path(src: &Path, dst: &Path) -> Result<(), String> {
    if fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    // 跨卷时 rename 会失败（TEMP 与安装目录不在同一盘），退化为复制后删除
    copy_any(src, dst)?;
    remove_any(src)
}

fn rand8() -> String {
    let mut x = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    x ^= (std::process::id() as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    x ^= x >> 33;
    format!("{:08x}", (x & 0xffff_ffff) as u32)
}

// ---------------------------------------------------------------- HTTP (WinHTTP 动态加载)

type WinHttpOpenFn = unsafe extern "system" fn(
    *const u16,
    u32,
    *const u16,
    *const u16,
    u32,
) -> *mut c_void;
type WinHttpConnectFn =
    unsafe extern "system" fn(*mut c_void, *const u16, u16, u32) -> *mut c_void;
type WinHttpOpenRequestFn = unsafe extern "system" fn(
    *mut c_void,
    *const u16,
    *const u16,
    *const u16,
    *const u16,
    *const *const u16,
    u32,
) -> *mut c_void;
type WinHttpSetTimeoutsFn =
    unsafe extern "system" fn(*mut c_void, i32, i32, i32, i32) -> i32;
type WinHttpSetOptionFn = unsafe extern "system" fn(*mut c_void, u32, *mut c_void, u32) -> i32;
type WinHttpSendRequestFn = unsafe extern "system" fn(
    *mut c_void,
    *const u16,
    u32,
    *const c_void,
    u32,
    u32,
    usize,
) -> i32;
type WinHttpReceiveResponseFn = unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32;
type WinHttpQueryHeadersFn = unsafe extern "system" fn(
    *mut c_void,
    u32,
    *const u16,
    *mut c_void,
    *mut u32,
    *mut u32,
) -> i32;
type WinHttpReadDataFn =
    unsafe extern "system" fn(*mut c_void, *mut c_void, u32, *mut u32) -> i32;
type WinHttpCloseHandleFn = unsafe extern "system" fn(*mut c_void) -> i32;

static WINHTTP: Module = Module::new("winhttp.dll");

struct WinHttpHandle {
    raw: *mut c_void,
    close: WinHttpCloseHandleFn,
}

impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe {
                (self.close)(self.raw);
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

fn http_download(url: &str, dest: &Path) -> Result<(), String> {
    let parsed = parse_url(url)?;

    let open: WinHttpOpenFn = unsafe { sym_as(&WINHTTP, "WinHttpOpen") }
        .ok_or_else(|| "无法加载 winhttp.dll".to_string())?;
    let connect: WinHttpConnectFn = unsafe { sym_as(&WINHTTP, "WinHttpConnect") }
        .ok_or_else(|| "无法加载 winhttp.dll".to_string())?;
    let open_request: WinHttpOpenRequestFn = unsafe { sym_as(&WINHTTP, "WinHttpOpenRequest") }
        .ok_or_else(|| "无法加载 winhttp.dll".to_string())?;
    let set_timeouts: WinHttpSetTimeoutsFn = unsafe { sym_as(&WINHTTP, "WinHttpSetTimeouts") }
        .ok_or_else(|| "无法加载 winhttp.dll".to_string())?;
    let set_option: Option<WinHttpSetOptionFn> = unsafe { sym_as(&WINHTTP, "WinHttpSetOption") };
    let send: WinHttpSendRequestFn = unsafe { sym_as(&WINHTTP, "WinHttpSendRequest") }
        .ok_or_else(|| "无法加载 winhttp.dll".to_string())?;
    let receive: WinHttpReceiveResponseFn =
        unsafe { sym_as(&WINHTTP, "WinHttpReceiveResponse") }
            .ok_or_else(|| "无法加载 winhttp.dll".to_string())?;
    let query_headers: WinHttpQueryHeadersFn =
        unsafe { sym_as(&WINHTTP, "WinHttpQueryHeaders") }
            .ok_or_else(|| "无法加载 winhttp.dll".to_string())?;
    let read_data: WinHttpReadDataFn = unsafe { sym_as(&WINHTTP, "WinHttpReadData") }
        .ok_or_else(|| "无法加载 winhttp.dll".to_string())?;
    let close: WinHttpCloseHandleFn = unsafe { sym_as(&WINHTTP, "WinHttpCloseHandle") }
        .ok_or_else(|| "无法加载 winhttp.dll".to_string())?;

    let agent = to_wide("Mozilla/5.0 (Windows NT 6.1; Win64; x64) SCM-Plugin/1.0");
    let session_raw = unsafe {
        open(
            agent.as_ptr(),
            0,
            std::ptr::null(),
            std::ptr::null(),
            0,
        )
    };
    if session_raw.is_null() {
        return Err(format!(
            "无法初始化 HTTP 会话：{}",
            last_error_message()
        ));
    }
    let session = WinHttpHandle {
        raw: session_raw,
        close,
    };
    unsafe {
        set_timeouts(session.raw, 60000, 60000, 60000, 60000);
    }

    let host_w = to_wide(&parsed.host);
    let conn_raw = unsafe { connect(session.raw, host_w.as_ptr(), parsed.port, 0) };
    if conn_raw.is_null() {
        return Err(format!(
            "无法连接主机 {}：{}",
            parsed.host,
            last_error_message()
        ));
    }
    let conn = WinHttpHandle {
        raw: conn_raw,
        close,
    };

    let verb_w = to_wide("GET");
    let path_w = to_wide(&parsed.path);
    let flags = if parsed.secure { 0x0080_0000 } else { 0 };
    let req_raw = unsafe {
        open_request(
            conn.raw,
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
            last_error_message()
        ));
    }
    let req = WinHttpHandle { raw: req_raw, close };

    // WINHTTP_OPTION_REDIRECT_POLICY = 88, ALWAYS = 2（GitHub Release 会重定向到 CDN）
    if let Some(opt) = set_option {
        let mut policy: u32 = 2;
        unsafe {
            opt(req.raw, 88, &mut policy as *mut u32 as *mut c_void, 4);
        }
    }

    let ok = unsafe {
        send(
            req.raw,
            std::ptr::null(),
            0,
            std::ptr::null(),
            0,
            0,
            0,
        )
    };
    if ok == 0 {
        return Err(format!(
            "发送 HTTP 请求失败：{}",
            last_error_message()
        ));
    }
    let ok = unsafe { receive(req.raw, std::ptr::null_mut()) };
    if ok == 0 {
        return Err(format!(
            "接收 HTTP 响应失败：{}",
            last_error_message()
        ));
    }

    let mut status: u32 = 0;
    let mut status_len: u32 = std::mem::size_of::<u32>() as u32;
    let ok = unsafe {
        query_headers(
            req.raw,
            0x2000_0000 | 19, // WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER
            std::ptr::null(),
            &mut status as *mut u32 as *mut c_void,
            &mut status_len,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(format!(
            "读取 HTTP 状态码失败：{}",
            last_error_message()
        ));
    }

    let mut data: Vec<u8> = Vec::new();
    let mut buf = [0u8; 16384];
    loop {
        let mut read: u32 = 0;
        let ok = unsafe {
            read_data(
                req.raw,
                buf.as_mut_ptr() as *mut c_void,
                buf.len() as u32,
                &mut read,
            )
        };
        if ok == 0 {
            return Err(format!(
                "读取 HTTP 响应失败：{}",
                last_error_message()
            ));
        }
        if read == 0 {
            break;
        }
        data.extend_from_slice(&buf[..read as usize]);
    }

    if !(200..300).contains(&status) {
        return Err(format!("远程服务器返回错误: ({})", status));
    }

    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(dest, &data).map_err(|e| e.to_string())?;
    Ok(())
}
