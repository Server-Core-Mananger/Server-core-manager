//! 程序清单与终端命令绑定（对应 gui\Run-GuiReadyPrograms.ps1）
//!
//! 模式：
//!   list    -> 程序清单（附带文件是否存在与兼容档案结论）
//!   add     -> 按 Path 添加程序（去重；Name/Args 可选，Args 空时带入档案推荐值）
//!   update  -> 按 Path 修改 Name/Args/Cmd（传了哪个字段改哪个）
//!   remove  -> 按 Path 移除程序，并解绑它占用的终端命令
//!   bind    -> 绑定/解绑终端命令（Alias 为空表示解绑）
//!   catalog -> 查询单个 exe 命中的兼容档案条目与上下文

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::catalog::{
    arg_ps_string, build_context, ci_eq, file_name_without_ext, find_entry, get_full_path,
    is_leaf, load_catalog, path_exists, ps_cast_string, read_text_utf8, write_json_bom,
};

fn programs_store(root: &Path) -> PathBuf {
    root.join("launcher").join("programs.json")
}

fn envelope_fail(mode: &str, msg: &str) -> Value {
    json!({
        "Mode": mode,
        "Stamp": crate::ctx::now_roundtrip(),
        "Error": msg,
        "Data": Value::Null,
    })
}

#[derive(Clone)]
struct ProgramItem {
    name: String,
    path: String,
    args: String,
    cmd: String,
}

fn get_ci<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    let m = v.as_object()?;
    if let Some(x) = m.get(key) {
        return Some(x);
    }
    for (k, val) in m {
        if k.eq_ignore_ascii_case(key) {
            return Some(val);
        }
    }
    None
}

fn field_string(v: &Value, key: &str) -> String {
    if v.is_object() {
        ps_cast_string(get_ci(v, key))
    } else {
        String::new()
    }
}

fn ps_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|x| x != 0.0).unwrap_or(true),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(_) => true,
    }
}

fn read_programs(root: &Path) -> Vec<ProgramItem> {
    let store = programs_store(root);
    if !store.exists() {
        return Vec::new();
    }
    let text = match read_text_utf8(&store) {
        Ok(t) => t,
        Err(_) => return Vec::new(),
    };
    if text.trim().is_empty() {
        return Vec::new();
    }
    let val: Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };
    let raw: Vec<&Value> = match &val {
        Value::Array(a) => a.iter().collect(),
        other => vec![other],
    };
    let mut out = Vec::new();
    for p in raw {
        if !ps_truthy(p) {
            continue;
        }
        out.push(ProgramItem {
            name: field_string(p, "Name"),
            path: field_string(p, "Path"),
            args: field_string(p, "Args"),
            cmd: field_string(p, "Cmd"),
        });
    }
    out
}

fn save_programs(root: &Path, items: &[ProgramItem]) -> Result<(), String> {
    let arr: Vec<Value> = items
        .iter()
        .map(|it| {
            json!({
                "Name": it.name,
                "Path": it.path,
                "Args": it.args,
                "Cmd": it.cmd,
            })
        })
        .collect();
    write_json_bom(&programs_store(root), &Value::Array(arr))
}

fn items_value(items: &[ProgramItem]) -> Value {
    Value::Array(
        items
            .iter()
            .map(|it| {
                json!({
                    "Name": it.name,
                    "Path": it.path,
                    "Args": it.args,
                    "Cmd": it.cmd,
                })
            })
            .collect(),
    )
}

fn arg_present(args: &Value, key: &str) -> bool {
    match args.as_object() {
        Some(m) => m.contains_key(key) || m.keys().any(|k| k.eq_ignore_ascii_case(key)),
        None => false,
    }
}

fn arg_raw_string(args: &Value, key: &str) -> String {
    match args.as_object() {
        Some(m) => {
            if let Some(v) = m.get(key) {
                return ps_cast_string(Some(v));
            }
            for (k, v) in m {
                if k.eq_ignore_ascii_case(key) {
                    return ps_cast_string(Some(v));
                }
            }
            String::new()
        }
        None => String::new(),
    }
}

// ---------------------------------------------------------------- 终端命令垫片

struct InstallResult {
    ok: bool,
    code: String,
    target: String,
}

fn windows_dir() -> PathBuf {
    if let Some(v) = std::env::var_os("windir") {
        let s = v.to_string_lossy().into_owned();
        if !s.is_empty() {
            return PathBuf::from(s);
        }
    }
    if let Some(v) = std::env::var_os("SystemRoot") {
        let s = v.to_string_lossy().into_owned();
        if !s.is_empty() {
            return PathBuf::from(s);
        }
    }
    PathBuf::from("C:\\Windows")
}

fn command_path(alias: &str) -> PathBuf {
    windows_dir()
        .join("System32")
        .join(format!("{}.cmd", alias))
}

const RESERVED_ALIASES: &[&str] = &[
    "scm", "scm-term", "sconfig", "cmd", "powershell", "pwsh", "exit", "start", "call", "echo",
    "set", "rem", "type", "copy", "del", "dir", "cd", "md", "rd", "path", "title", "pause", "cls",
    "ver", "vol",
];

fn validate_alias(alias: &str) -> &'static str {
    if alias.trim().is_empty() {
        return "AliasEmpty";
    }
    let a = alias.trim();
    if a.encode_utf16().count() > 32 {
        return "AliasTooLong";
    }
    if !a
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'+' | b'-'))
    {
        return "AliasBadChar";
    }
    let lower = a.to_ascii_lowercase();
    if RESERVED_ALIASES.iter().any(|r| *r == lower) {
        return "AliasReserved";
    }
    "OK"
}

fn encode_ansi(s: &str) -> Option<Vec<u8>> {
    use windows_sys::Win32::Globalization::WideCharToMultiByte;
    let wide: Vec<u16> = s.encode_utf16().collect();
    if wide.is_empty() {
        return Some(Vec::new());
    }
    unsafe {
        let n = WideCharToMultiByte(
            0,
            0,
            wide.as_ptr(),
            wide.len() as i32,
            std::ptr::null_mut(),
            0,
            std::ptr::null(),
            std::ptr::null_mut(),
        );
        if n <= 0 {
            return None;
        }
        let mut out = vec![0u8; n as usize];
        let n2 = WideCharToMultiByte(
            0,
            0,
            wide.as_ptr(),
            wide.len() as i32,
            out.as_mut_ptr(),
            n,
            std::ptr::null(),
            std::ptr::null_mut(),
        );
        if n2 <= 0 {
            return None;
        }
        out.truncate(n2 as usize);
        Some(out)
    }
}

fn contains_marker(content: &str) -> bool {
    content
        .to_lowercase()
        .contains("servercoremanager: program command")
}

fn install_program_command(alias: &str, exe_path: &str, arguments: &str) -> InstallResult {
    let code = validate_alias(alias);
    if code != "OK" {
        return InstallResult {
            ok: false,
            code: code.to_string(),
            target: String::new(),
        };
    }
    if !path_exists(exe_path) {
        return InstallResult {
            ok: false,
            code: "ExeMissing".to_string(),
            target: String::new(),
        };
    }

    let name = alias.trim();
    let target_path = command_path(name);
    let target = target_path.to_string_lossy().into_owned();

    if target_path.exists() {
        let cur = std::fs::read(&target_path)
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default();
        if !contains_marker(&cur) {
            return InstallResult {
                ok: false,
                code: "Occupied".to_string(),
                target,
            };
        }
    }

    let mut cmd = format!("start \"\" \"{}\"", exe_path);
    if !arguments.is_empty() {
        cmd.push(' ');
        cmd.push_str(arguments);
    }
    let lines = [
        "@echo off".to_string(),
        "rem ServerCoreManager: program command (managed by ServerCoreManager)".to_string(),
        format!("rem bound-to: {}", exe_path),
        cmd,
    ];
    let content = format!("{}\r\n", lines.join("\r\n"));

    let bytes = match encode_ansi(&content) {
        Some(b) => b,
        None => {
            return InstallResult {
                ok: false,
                code: "WriteFailed".to_string(),
                target,
            }
        }
    };
    match std::fs::write(&target_path, bytes) {
        Ok(_) => InstallResult {
            ok: true,
            code: "OK".to_string(),
            target,
        },
        Err(_) => InstallResult {
            ok: false,
            code: "WriteFailed".to_string(),
            target,
        },
    }
}

fn remove_program_command(alias: &str) -> bool {
    let name = alias.trim();
    if name.is_empty() {
        return true;
    }
    // 手工改坏的 programs.json 也不能借 ..\ 之类把删除带到 System32 之外
    if name.contains('/') || name.contains('\\') || name.contains(':') || name.contains('\0') {
        return false;
    }
    let target = command_path(name);
    if !target.exists() {
        return true;
    }
    let bytes = match std::fs::read(&target) {
        Ok(b) => b,
        Err(_) => return false,
    };
    let cur = String::from_utf8_lossy(&bytes);
    if !contains_marker(&cur) {
        return false;
    }
    std::fs::remove_file(&target).is_ok()
}

// ---------------------------------------------------------------- 入口

pub fn handle(mode: &str, args: &Value, ctx: &crate::ctx::Ctx) -> Option<Value> {
    let root = &ctx.root;
    let stamp = crate::ctx::now_roundtrip();
    match mode {
        "list" => {
            let items = read_programs(root);
            let catalog = load_catalog(root, Some("gui-programs.log"));
            let mut out = Vec::new();
            for it in items.iter() {
                let exists = is_leaf(&it.path);
                let mut verdict = String::new();
                if !exists {
                    verdict = "文件不存在".to_string();
                } else {
                    let cctx = build_context(&it.path);
                    if let Some(e) = find_entry(&catalog, &cctx) {
                        verdict = e.verdict.clone();
                    }
                }
                out.push(json!({
                    "Name": it.name,
                    "Path": it.path,
                    "Args": it.args,
                    "Cmd": it.cmd,
                    "Verdict": verdict,
                    "Exists": exists,
                }));
            }
            let data = json!({
                "Items": out,
                "Store": programs_store(root).to_string_lossy(),
            });
            Some(json!({
                "Mode": "list",
                "Stamp": stamp,
                "Error": "",
                "Data": data,
            }))
        }
        "add" => {
            let path = arg_ps_string(args, "Path", "");
            if path.is_empty() {
                return Some(envelope_fail("add", "Path is required"));
            }
            if !is_leaf(&path) {
                return Some(envelope_fail("add", &format!("文件不存在：{}", path)));
            }
            let full = match get_full_path(&path) {
                Ok(f) => f,
                Err(e) => return Some(envelope_fail("add", &e)),
            };
            let mut name = arg_ps_string(args, "Name", "");
            if name.is_empty() {
                let (_, file) = split_file_name(&full);
                name = file_name_without_ext(&file);
            }
            let mut prog_args = arg_ps_string(args, "Args", "");

            let mut items = read_programs(root);
            if prog_args.is_empty() {
                let catalog = load_catalog(root, Some("gui-programs.log"));
                let cctx = build_context(&full);
                if let Some(e) = find_entry(&catalog, &cctx) {
                    if !e.launch_args.is_empty() {
                        prog_args = e.launch_args.clone();
                    }
                }
            }

            let exists = items.iter().any(|it| ci_eq(&it.path, &full));
            if !exists {
                items.push(ProgramItem {
                    name,
                    path: full,
                    args: prog_args.clone(),
                    cmd: String::new(),
                });
                if let Err(e) = save_programs(root, &items) {
                    return Some(envelope_fail("add", &e));
                }
            }
            let data = json!({
                "Items": items_value(&read_programs(root)),
                "Added": !exists,
                "Args": prog_args,
            });
            Some(json!({
                "Mode": "add",
                "Stamp": stamp,
                "Error": "",
                "Data": data,
            }))
        }
        "update" => {
            let path = arg_ps_string(args, "Path", "");
            if path.is_empty() {
                return Some(envelope_fail("update", "Path is required"));
            }
            let mut items = read_programs(root);
            let mut hit = false;
            for it in items.iter_mut() {
                if !ci_eq(&it.path, &path) {
                    continue;
                }
                if arg_present(args, "Name") {
                    it.name = arg_raw_string(args, "Name");
                }
                if arg_present(args, "Args") {
                    it.args = arg_raw_string(args, "Args");
                }
                if arg_present(args, "Cmd") {
                    it.cmd = arg_raw_string(args, "Cmd");
                }
                hit = true;
                break;
            }
            if !hit {
                return Some(envelope_fail("update", &format!("找不到程序：{}", path)));
            }
            if let Err(e) = save_programs(root, &items) {
                return Some(envelope_fail("update", &e));
            }
            let data = json!({ "Items": items_value(&read_programs(root)) });
            Some(json!({
                "Mode": "update",
                "Stamp": stamp,
                "Error": "",
                "Data": data,
            }))
        }
        "remove" => {
            let path = arg_ps_string(args, "Path", "");
            if path.is_empty() {
                return Some(envelope_fail("remove", "Path is required"));
            }
            let items = read_programs(root);
            let keep: Vec<ProgramItem> = items
                .iter()
                .filter(|it| !ci_eq(&it.path, &path))
                .cloned()
                .collect();
            if keep.len() == items.len() {
                return Some(envelope_fail("remove", &format!("找不到程序：{}", path)));
            }
            for it in items.iter() {
                if !ci_eq(&it.path, &path) {
                    continue;
                }
                if !it.cmd.is_empty() {
                    let _ = remove_program_command(&it.cmd);
                }
            }
            if let Err(e) = save_programs(root, &keep) {
                return Some(envelope_fail("remove", &e));
            }
            let data = json!({ "Items": items_value(&read_programs(root)) });
            Some(json!({
                "Mode": "remove",
                "Stamp": stamp,
                "Error": "",
                "Data": data,
            }))
        }
        "bind" => {
            let path = arg_ps_string(args, "Path", "");
            let alias = arg_ps_string(args, "Alias", "");
            let alias = alias.trim().to_string();
            if path.is_empty() {
                return Some(envelope_fail("bind", "Path is required"));
            }
            let mut items = read_programs(root);
            let idx = items.iter().position(|it| ci_eq(&it.path, &path));
            let target_idx = match idx {
                Some(i) => i,
                None => return Some(envelope_fail("bind", &format!("找不到程序：{}", path))),
            };

            if alias.is_empty() {
                let old = items[target_idx].cmd.clone();
                if !old.is_empty() {
                    let _ = remove_program_command(&old);
                }
                items[target_idx].cmd = String::new();
                if let Err(e) = save_programs(root, &items) {
                    return Some(envelope_fail("bind", &e));
                }
                let data = json!({ "Ok": true, "Cmd": "" });
                return Some(json!({
                    "Mode": "bind",
                    "Stamp": stamp,
                    "Error": "",
                    "Data": data,
                }));
            }

            let old = items[target_idx].cmd.clone();
            if !old.is_empty() && !ci_eq(&old, &alias) {
                let _ = remove_program_command(&old);
            }
            let r = install_program_command(
                &alias,
                &items[target_idx].path,
                &items[target_idx].args,
            );
            if !r.ok {
                let data = json!({ "Ok": false, "Code": r.code });
                return Some(json!({
                    "Mode": "bind",
                    "Stamp": stamp,
                    "Error": "",
                    "Data": data,
                }));
            }
            items[target_idx].cmd = alias.clone();
            if let Err(e) = save_programs(root, &items) {
                return Some(envelope_fail("bind", &e));
            }
            let data = json!({ "Ok": true, "Cmd": alias, "Target": r.target });
            Some(json!({
                "Mode": "bind",
                "Stamp": stamp,
                "Error": "",
                "Data": data,
            }))
        }
        "catalog" => {
            let path = arg_ps_string(args, "Path", "");
            if path.is_empty() {
                return Some(envelope_fail("catalog", "Path is required"));
            }
            if !is_leaf(&path) {
                return Some(envelope_fail("catalog", &format!("文件不存在：{}", path)));
            }
            let cctx = build_context(&path);
            let (entry, context) = if !cctx.exists {
                (Value::Null, Value::Null)
            } else {
                let catalog = load_catalog(root, Some("gui-programs.log"));
                let entry = match find_entry(&catalog, &cctx) {
                    Some(e) => json!({
                        "Id": e.id,
                        "Name": e.name,
                        "Verdict": e.verdict,
                        "Type": e.type_,
                        "LaunchArgs": e.launch_args,
                        "Notes": e.notes,
                        "Evidence": e.evidence,
                        "IsUserEntry": e.is_user,
                    }),
                    None => Value::Null,
                };
                let context = json!({
                    "Subsystem": cctx.subsystem,
                    "IsDotNet": cctx.is_dotnet,
                    "KindTag": cctx.kind_tag,
                    "ProductName": cctx.product_name,
                });
                (entry, context)
            };
            let data = json!({ "Entry": entry, "Context": context });
            Some(json!({
                "Mode": "catalog",
                "Stamp": stamp,
                "Error": "",
                "Data": data,
            }))
        }
        _ => Some(envelope_fail(mode, &format!("unknown mode: {}", mode))),
    }
}

fn split_file_name(full: &str) -> (String, String) {
    match full.rfind('\\') {
        Some(idx) => (full[..idx].to_string(), full[idx + 1..].to_string()),
        None => (String::new(), full.to_string()),
    }
}
