//! 临时目录、zip 解压、定位包根、覆盖复制、解除 NTFS Zone.Identifier。

use std::fs::{self, File};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::Storage::FileSystem::DeleteFileW;

use crate::win;

/// 临时目录守卫：离开作用域自动清理
pub struct TempDir {
    path: PathBuf,
}

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

impl TempDir {
    pub fn create() -> Result<Self, String> {
        let base = temp_root();
        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let base_name = format!("scm-install-{}-{}-{}", stamp, std::process::id(), seq);
        let mut path = base.join(&base_name);
        let mut extra = 0u32;
        while path.exists() {
            extra += 1;
            path = base.join(format!("{}-{}", base_name, extra));
        }
        fs::create_dir_all(&path).map_err(|e| format!("创建临时目录失败: {}", e))?;
        Ok(Self { path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn temp_root() -> PathBuf {
    let t = std::env::temp_dir();
    let has_prefix = t
        .components()
        .any(|c| matches!(c, Component::Prefix(_)));
    if t.is_absolute() && has_prefix {
        return t;
    }
    // Git Bash 等环境里 TMP/TEMP 可能是 MSYS 风格的 /tmp
    if let Some(p) = win::env_non_empty("LOCALAPPDATA") {
        return PathBuf::from(p).join("Temp");
    }
    if let Some(p) = win::env_non_empty("USERPROFILE") {
        return PathBuf::from(p).join("AppData").join("Local").join("Temp");
    }
    PathBuf::from("C:\\Windows\\Temp")
}

// ---------------------------------------------------------------- zip

fn safe_rel(name: &str) -> Option<PathBuf> {
    let norm = name.replace('\\', "/");
    let mut out = PathBuf::new();
    for seg in norm.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." || seg.contains(':') {
            return None;
        }
        out.push(seg);
    }
    if out.as_os_str().is_empty() {
        None
    } else {
        Some(out)
    }
}

pub fn extract_zip(zip_path: &Path, stage_dir: &Path) -> Result<(), String> {
    let file = File::open(zip_path).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    fs::create_dir_all(stage_dir).map_err(|e| e.to_string())?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let rel = match safe_rel(entry.name()) {
            Some(r) => r,
            None => continue,
        };
        let out = stage_dir.join(rel);
        if entry.is_dir() {
            fs::create_dir_all(&out).map_err(|e| e.to_string())?;
        } else {
            if let Some(parent) = out.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let mut f = File::create(&out).map_err(|e| e.to_string())?;
            std::io::copy(&mut entry, &mut f).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn walk_files(dir: &Path, f: &mut impl FnMut(&Path)) {
    let rd = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(_) => return,
    };
    for e in rd.flatten() {
        let p = e.path();
        match e.file_type() {
            Ok(ft) if ft.is_dir() => walk_files(&p, f),
            Ok(ft) if ft.is_file() => f(&p),
            _ => {}
        }
    }
}

fn file_name_is(p: &Path, name: &str) -> bool {
    p.file_name()
        .and_then(|s| s.to_str())
        .map(|s| s.eq_ignore_ascii_case(name))
        .unwrap_or(false)
}

/// 定位压缩包根目录：
/// 1) 同原脚本：递归找 Start-GuiReadyApp.ps1（路径最短优先），其父目录即包根；
/// 2) 未找到时找 ui\bin\ScmUi.exe，其前三层为包根；
/// 3) 再找不到时找 scm.exe（bin\scm.exe 取 bin 的父目录，否则取所在目录）。
pub fn find_package_root(stage: &Path) -> Option<PathBuf> {
    let mut markers: Vec<PathBuf> = Vec::new();
    walk_files(stage, &mut |p| {
        if file_name_is(p, "Start-GuiReadyApp.ps1") {
            markers.push(p.to_path_buf());
        }
    });
    markers.sort_by_key(|p| p.to_string_lossy().len());
    if let Some(m) = markers.first() {
        if let Some(d) = m.parent() {
            return Some(d.to_path_buf());
        }
    }

    let mut ui_roots: Vec<PathBuf> = Vec::new();
    walk_files(stage, &mut |p| {
        if !file_name_is(p, "ScmUi.exe") {
            return;
        }
        let bin = match p.parent() {
            Some(x) => x,
            None => return,
        };
        if !file_name_is(bin, "bin") {
            return;
        }
        let ui = match bin.parent() {
            Some(x) => x,
            None => return,
        };
        if !file_name_is(ui, "ui") {
            return;
        }
        if let Some(root) = ui.parent() {
            ui_roots.push(root.to_path_buf());
        }
    });
    ui_roots.sort_by_key(|p| p.to_string_lossy().len());
    if let Some(r) = ui_roots.first() {
        return Some(r.clone());
    }

    let mut exe_roots: Vec<PathBuf> = Vec::new();
    walk_files(stage, &mut |p| {
        if !file_name_is(p, "scm.exe") {
            return;
        }
        let parent = match p.parent() {
            Some(x) => x,
            None => return,
        };
        let root = if file_name_is(parent, "bin") {
            parent.parent().unwrap_or(parent)
        } else {
            parent
        };
        exe_roots.push(root.to_path_buf());
    });
    exe_roots.sort_by_key(|p| p.to_string_lossy().len());
    exe_roots.first().cloned()
}

// ---------------------------------------------------------------- 复制安装

const PROTECTED_TOP_DIRS: [&str; 3] = ["state", "logs", "reports"];

fn rel_components(rel: &Path) -> Vec<String> {
    rel.components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().to_ascii_lowercase()),
            _ => None,
        })
        .collect()
}

fn is_protected_top(rel: &Path) -> bool {
    let comps = rel_components(rel);
    comps
        .first()
        .map(|c| PROTECTED_TOP_DIRS.contains(&c.as_str()))
        .unwrap_or(false)
}

fn is_protected_file(rel: &Path) -> bool {
    if is_protected_top(rel) {
        return true;
    }
    rel_components(rel)
        .last()
        .map(|c| c == "programs.json")
        .unwrap_or(false)
}

fn copy_file(src: &Path, dst: &Path) -> Result<(), String> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    if dst.is_dir() {
        fs::remove_dir_all(dst).map_err(|e| e.to_string())?;
    }
    if dst.exists() {
        if let Ok(meta) = fs::metadata(dst) {
            let mut perms = meta.permissions();
            if perms.readonly() {
                perms.set_readonly(false);
                let _ = fs::set_permissions(dst, perms);
            }
        }
    }
    match fs::copy(src, dst) {
        Ok(_) => Ok(()),
        Err(_) => {
            let _ = fs::remove_file(dst);
            fs::copy(src, dst)
                .map(|_| ())
                .map_err(|e| format!("{}: {}", dst.display(), e))
        }
    }
}

fn copy_dir(src: &Path, dst: &Path, rel_prefix: &Path) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| format!("{}: {}", dst.display(), e))?;
    let mut entries: Vec<_> = fs::read_dir(src)
        .map_err(|e| format!("{}: {}", src.display(), e))?
        .flatten()
        .collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name();
        let rel = rel_prefix.join(&name);
        let sp = e.path();
        let dp = dst.join(&name);
        let ft = e.file_type().map_err(|e| e.to_string())?;
        if ft.is_dir() {
            if dp.exists() && is_protected_top(&rel) {
                continue;
            }
            copy_dir(&sp, &dp, &rel)?;
        } else if ft.is_file() {
            if dp.exists() && is_protected_file(&rel) {
                continue;
            }
            copy_file(&sp, &dp)?;
        }
    }
    Ok(())
}

/// 覆盖复制：只覆盖不删除；保留已存在的 programs.json 与 state/logs/reports。
pub fn copy_tree(src_root: &Path, dest: &Path) -> Result<(), String> {
    fs::create_dir_all(dest).map_err(|e| format!("{}: {}", dest.display(), e))?;
    copy_dir(src_root, dest, Path::new(""))
}

// ---------------------------------------------------------------- 解除锁定

fn is_script_or_executable(p: &Path) -> bool {
    let ext = match p.extension().and_then(|s| s.to_str()) {
        Some(s) => s.to_ascii_lowercase(),
        None => return false,
    };
    matches!(
        ext.as_str(),
        "ps1" | "psm1" | "psd1" | "bat" | "cmd" | "exe" | "dll" | "com" | "vbs" | "vbe"
            | "js" | "jse" | "wsf" | "wsh" | "msi" | "scr" | "cpl" | "hta"
    )
}

/// 删除 NTFS 附加流 Zone.Identifier；返回是否处理成功（流本就不存在也算成功）
fn remove_zone_identifier(path: &Path) -> bool {
    if let Ok(meta) = fs::metadata(path) {
        let mut perms = meta.permissions();
        if perms.readonly() {
            perms.set_readonly(false);
            let _ = fs::set_permissions(path, perms);
        }
    }
    let ads = format!("{}:Zone.Identifier", path.to_string_lossy());
    let w = win::wide(&ads);
    unsafe {
        let ok = DeleteFileW(w.as_ptr());
        if ok != 0 {
            return true;
        }
        let err = GetLastError();
        // ERROR_FILE_NOT_FOUND / ERROR_PATH_NOT_FOUND：流不存在，视为已解锁
        err == 2 || err == 3
    }
}

/// 递归解除 Dest 下脚本/可执行文件的锁定标记，返回成功处理文件数
pub fn unblock_files(dest: &Path) -> usize {
    let mut count = 0usize;
    walk_files(dest, &mut |p| {
        if is_script_or_executable(p) && remove_zone_identifier(p) {
            count += 1;
        }
    });
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_rel_rejects_traversal() {
        assert!(safe_rel("../evil.txt").is_none());
        assert!(safe_rel("a/../../evil.txt").is_none());
        assert!(safe_rel("C:/evil.txt").is_none());
        assert_eq!(safe_rel("a\\b/c.txt").unwrap(), PathBuf::from("a").join("b").join("c.txt"));
    }

    #[test]
    fn copy_preserves_user_data() {
        let base = TempDir::create().unwrap();
        let src = base.path().join("src");
        let dst = base.path().join("dst");
        fs::create_dir_all(src.join("launcher")).unwrap();
        fs::create_dir_all(src.join("state")).unwrap();
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::write(src.join("launcher").join("programs.json"), b"[]").unwrap();
        fs::write(src.join("state").join("ui-settings.json"), b"{}").unwrap();
        fs::write(src.join("sub").join("a.txt"), b"new").unwrap();
        fs::write(src.join("tool.txt"), b"newtool").unwrap();

        fs::create_dir_all(dst.join("launcher")).unwrap();
        fs::create_dir_all(dst.join("state")).unwrap();
        fs::create_dir_all(dst.join("sub")).unwrap();
        fs::write(dst.join("launcher").join("programs.json"), b"user-programs").unwrap();
        fs::write(dst.join("state").join("ui-settings.json"), b"user-state").unwrap();
        fs::write(dst.join("sub").join("a.txt"), b"old").unwrap();
        fs::write(dst.join("tool.txt"), b"oldtool").unwrap();

        copy_tree(&src, &dst).unwrap();
        assert_eq!(fs::read(dst.join("launcher").join("programs.json")).unwrap(), b"user-programs");
        assert_eq!(fs::read(dst.join("state").join("ui-settings.json")).unwrap(), b"user-state");
        assert_eq!(fs::read(dst.join("sub").join("a.txt")).unwrap(), b"new");
        assert_eq!(fs::read(dst.join("tool.txt")).unwrap(), b"newtool");
    }

    #[test]
    fn unblock_removes_zone_identifier() {
        let base = TempDir::create().unwrap();
        let f = base.path().join("a.ps1");
        fs::write(&f, b"Write-Host 1").unwrap();
        let ads = format!("{}:Zone.Identifier", f.to_string_lossy());
        fs::write(&ads, b"[ZoneTransfer]\r\nZoneId=3\r\n").unwrap();
        assert!(File::open(&ads).is_ok(), "ADS should exist before unblock");
        let n = unblock_files(base.path());
        assert_eq!(n, 1);
        assert!(File::open(&ads).is_err(), "ADS should be removed");
        // 流已不存在时再次处理仍算成功
        assert_eq!(unblock_files(base.path()), 1);
    }

    #[test]
    fn find_root_prefers_marker_then_ui_bin() {
        let base = TempDir::create().unwrap();
        let stage = base.path().join("stage");
        fs::create_dir_all(stage.join("wrap").join("ui").join("bin")).unwrap();
        fs::write(stage.join("wrap").join("ui").join("bin").join("ScmUi.exe"), b"MZ").unwrap();
        let root = find_package_root(&stage).unwrap();
        assert_eq!(root, stage.join("wrap"));

        fs::write(stage.join("wrap").join("Start-GuiReadyApp.ps1"), b"#").unwrap();
        let root2 = find_package_root(&stage).unwrap();
        assert_eq!(root2, stage.join("wrap"));
    }
}
