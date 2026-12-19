//! 完整性校验（对应 gui\Run-GuiReadyIntegrity.ps1 与 lib\GuiReady.Integrity.ps1 的 Test-GuiReadyManifest）
//!
//! 只读核对 manifest.sha256：返回 { ManifestExists, Count, Ok, Modified, Missing, Extra }。
//! 封套与原 runner 一致：{ Mode, Stamp, Error, Data, Items }。

use std::fs;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::ctx::{ensure_dir, now_roundtrip, Ctx};

const EXTENSIONS: &[&str] = &[
    ".ps1", ".psm1", ".psd1", ".cmd", ".bat", ".json", ".md", ".txt",
];
const EXTRA_FILES: &[&str] = &["ui/bin/scmui.exe"];
const SKIP_DIRS: &[&str] = &[
    ".git",
    "logs",
    "reports",
    "state",
    "backup",
    "payload",
    "bin",
    "dist",
    "site",
    "node_modules",
    "runtimes",
    "databases",
    "data",
    "docs/reference",
    "签名",
];
const SKIP_FILES: &[&str] = &[
    "ui/bin/startup-ms.txt",
    "ui/bin/error.txt",
    "ui/bin/last-metrics.txt",
];

/// 生成 manifest.sha256（SHA256<TAB>相对路径），返回写入的文件数
pub fn create_manifest(root: &Path, out: &Path) -> Result<usize, String> {
    let mut candidates: Vec<String> = Vec::new();
    collect_integrity_files(root, root, "", 0, &mut candidates);
    sort_paths(&mut candidates);
    let mut lines: Vec<String> = Vec::new();
    lines.push("# ServerCoreManager 文件完整性清单（SHA256<TAB>相对路径）".to_string());
    lines.push(format!(
        "# 生成时间: {}",
        crate::ctx::LocalDateTimeCompat::now_text()
    ));
    lines.push("# 校验: scm.exe manifest verify <目录>".to_string());
    let mut n = 0usize;
    for rel in candidates {
        let full = join_manifest_path(root, &rel);
        if let Some(h) = sha256_file_upper(&full) {
            lines.push(format!("{}\t{}", h, rel));
            n += 1;
        }
    }
    if let Some(parent) = out.parent() {
        let _ = ensure_dir(parent);
    }
    std::fs::write(out, (lines.join("\r\n") + "\r\n").as_bytes()).map_err(|e| e.to_string())?;
    Ok(n)
}

/// 校验清单并返回 Data 对象
pub fn verify_data(root: &Path) -> Value {
    match test_manifest(root) {
        Ok(v) => v,
        Err(e) => json!({ "ManifestExists": false, "Count": 0, "Ok": false, "Error": e }),
    }
}

pub fn handle(mode: &str, _args: &Value, ctx: &Ctx) -> Option<Value> {
    // 原脚本没有模式分支（-Mode 默认 status，任意值都执行同一核对）
    let effective = if mode.trim().is_empty() { "status" } else { mode };
    Some(integrity_status(effective, ctx))
}

fn ok_envelope(mode: &str, data: Value) -> Value {
    json!({
        "Mode": mode,
        "Stamp": now_roundtrip(),
        "Error": "",
        "Data": data,
        "Items": [],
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

fn integrity_status(mode: &str, ctx: &Ctx) -> Value {
    let root = ctx.root.clone();
    let _ = ensure_dir(&root);
    match test_manifest(&root) {
        Ok(data) => ok_envelope(mode, data),
        Err(e) => err_envelope(mode, &e),
    }
}

fn test_manifest(root: &Path) -> Result<Value, String> {
    let manifest_path = root.join("manifest.sha256");
    let exists = manifest_path.exists();
    let mut modified: Vec<String> = Vec::new();
    let mut missing: Vec<String> = Vec::new();
    let mut extra: Vec<String> = Vec::new();

    if !exists {
        return Ok(json!({
            "ManifestExists": false,
            "Count": 0,
            "Ok": false,
            "Modified": modified,
            "Missing": missing,
            "Extra": extra,
        }));
    }

    let map = read_manifest(&manifest_path);
    let count = map.len();

    for (rel, expect) in &map {
        let full = join_manifest_path(root, rel);
        match sha256_file_upper(&full) {
            Some(h) => {
                if &h != expect {
                    modified.push(rel.clone());
                }
            }
            None => missing.push(rel.clone()),
        }
    }

    let known_lower: Vec<String> = map.iter().map(|(k, _)| k.to_lowercase()).collect();
    let mut candidates: Vec<String> = Vec::new();
    collect_integrity_files(root, root, "", 0, &mut candidates);
    sort_paths(&mut candidates);
    for rel in candidates {
        let lower = rel.to_lowercase();
        if !known_lower.iter().any(|k| k == &lower) {
            extra.push(rel);
        }
    }

    let ok = modified.is_empty() && missing.is_empty() && extra.is_empty();
    Ok(json!({
        "ManifestExists": true,
        "Count": count,
        "Ok": ok,
        "Modified": modified,
        "Missing": missing,
        "Extra": extra,
    }))
}

fn join_manifest_path(root: &Path, rel: &str) -> PathBuf {
    root.join(rel.replace('/', "\\"))
}

fn read_manifest(path: &Path) -> Vec<(String, String)> {
    let mut map: Vec<(String, String)> = Vec::new();
    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(_) => return map,
    };
    let text = String::from_utf8_lossy(&bytes);
    let text = text.trim_start_matches('\u{feff}');
    for line in text.lines() {
        let t = line.trim_end_matches('\r');
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = t.split('\t').collect();
        if parts.len() < 2 {
            continue;
        }
        let key = parts[1].trim().to_string();
        let val = parts[0].trim().to_uppercase();
        if let Some(slot) = map.iter_mut().find(|(k, _)| k.eq_ignore_ascii_case(&key)) {
            slot.1 = val;
        } else {
            map.push((key, val));
        }
    }
    map
}

fn sha256_file_upper(path: &Path) -> Option<String> {
    let md = fs::metadata(path).ok()?;
    if md.is_dir() {
        return None;
    }
    let data = fs::read(path).ok()?;
    let mut hasher = Sha256::new();
    hasher.update(&data);
    let digest = hasher.finalize();
    Some(hex::encode(digest).to_uppercase())
}

fn is_skipped_dir(rel_lower: &str) -> bool {
    SKIP_DIRS
        .iter()
        .any(|d| rel_lower == *d || rel_lower.starts_with(&format!("{}/", d)))
}

fn collect_integrity_files(
    root: &Path,
    dir: &Path,
    rel_prefix: &str,
    depth: usize,
    out: &mut Vec<String>,
) {
    if depth > 64 {
        return;
    }
    let rd = match fs::read_dir(dir) {
        Ok(r) => r,
        Err(_) => return,
    };
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().into_owned();
        let rel = if rel_prefix.is_empty() {
            name.clone()
        } else {
            format!("{}/{}", rel_prefix, name)
        };
        let md = match ent.metadata() {
            Ok(m) => m,
            Err(_) => continue,
        };
        let attrs = md.file_attributes();
        // PowerShell Get-ChildItem 默认不显示隐藏/系统项
        if attrs & 0x6 != 0 {
            continue;
        }
        if md.is_dir() {
            // 不跟随重解析点，避免目录联接循环
            if attrs & 0x400 != 0 {
                continue;
            }
            let rel_lower = rel.to_lowercase();
            if is_skipped_dir(&rel_lower) {
                continue;
            }
            collect_integrity_files(root, &ent.path(), &rel, depth + 1, out);
        } else {
            let rel_lower = rel.to_lowercase();
            if is_skipped_dir(&rel_lower) {
                continue;
            }
            if SKIP_FILES.iter().any(|f| *f == rel_lower) {
                continue;
            }
            // 根目录下 <命令名>.cmd 是安装产物，不纳入清单
            if !rel.contains('/') && rel_lower.ends_with(".cmd") {
                continue;
            }
            let is_extra = EXTRA_FILES.iter().any(|f| *f == rel_lower);
            if !is_extra {
                let ext = Path::new(&name)
                    .extension()
                    .map(|e| format!(".{}", e.to_string_lossy().to_lowercase()))
                    .unwrap_or_default();
                if !EXTENSIONS.iter().any(|e| *e == ext) {
                    continue;
                }
            }
            out.push(rel);
        }
    }
    let _ = root;
}

fn sort_paths(paths: &mut [String]) {
    paths.sort_by(|a, b| {
        a.to_lowercase()
            .cmp(&b.to_lowercase())
            .then_with(|| a.cmp(b))
    });
}
