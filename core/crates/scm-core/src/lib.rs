//! SCM 主程序 Rust 核心（最终替换 PowerShell runner / lib / 动作执行器）
//!
//! C# 界面通过 `scm_invoke` 传入 JSON 请求：
//!   { "script": "gui\\Run-GuiReadyXxx.ps1", "mode": "list", "args": {...}, "switches": "", "root": "<安装目录>" }
//! 返回各 runner 原有封套结构；未迁移的 script/mode 返回 {"__unimplemented":true}。

pub mod actions;
pub mod actions_catalog;
pub mod batch;
pub mod catalog;
pub mod cli;
pub mod ctx;
pub mod database;
pub mod diag;
pub mod dsh;
pub mod files;
pub mod integrity;
pub mod launcher;
pub mod legacy;
pub mod logs;
pub mod maint;
pub mod metrics;
pub mod monitor;
pub mod ops;
pub mod plugins;
pub mod probe;
pub mod programs;
pub mod remote;
pub mod reports;
pub mod role;
pub mod runtime;
pub mod scripts;
pub mod security;
pub mod selfupdate;
pub mod software;
pub mod store;
pub mod sys;
pub mod tasks;
pub mod util;

use ctx::Ctx;
use serde_json::{json, Value};

fn normalize_script(s: &str) -> String {
    let s = s.trim().replace('/', "\\");
    let lower = s.to_ascii_lowercase();
    match lower.rfind("run-guiready") {
        Some(idx) => s[idx..].to_string(),
        None => s,
    }
}

pub fn dispatch(req: &Value) -> Value {
    let script = normalize_script(req.get("script").and_then(|v| v.as_str()).unwrap_or(""));
    let mode = req.get("mode").and_then(|v| v.as_str()).unwrap_or("");
    let args = req.get("args").cloned().unwrap_or_else(|| json!({}));
    let ctx = Ctx::new(req.get("root").and_then(|v| v.as_str()).unwrap_or(""));
    let script_lower = script.to_ascii_lowercase();

    let result: Option<Value> = match script_lower.as_str() {
        "run-guireadymonitor.ps1" => monitor::handle(mode, &args, &ctx),
        "run-guireadylogs.ps1" => logs::handle(mode, &args, &ctx),
        "run-guireadyfiles.ps1" => files::handle(mode, &args, &ctx),
        "run-guireadyprobe.ps1" => probe::handle(mode, &args, &ctx),
        "run-guireadysys.ps1" => sys::handle(mode, &args, &ctx),
        "run-guireadysecurity.ps1" => security::handle(mode, &args, &ctx),
        "run-guireadysoftware.ps1" => software::handle(mode, &args, &ctx),
        "run-guireadyrole.ps1" => role::handle(mode, &args, &ctx),
        "run-guireadyruntime.ps1" => runtime::handle(mode, &args, &ctx),
        "run-guireadylegacy.ps1" => legacy::handle(mode, &args, &ctx),
        "run-guireadystore.ps1" => store::handle(mode, &args, &ctx),
        "run-guireadyprograms.ps1" => programs::handle(mode, &args, &ctx),
        "run-guireadycatalog.ps1" => catalog::handle(mode, &args, &ctx),
        "run-guireadyplugins.ps1" => plugins::handle(mode, &args, &ctx),
        "run-guireadyactions.ps1" => actions::handle(mode, &args, &ctx),
        "run-guireadydatabase.ps1" => database::handle(mode, &args, &ctx),
        "run-guireadyscripts.ps1" => scripts::handle(mode, &args, &ctx),
        "run-guireadyreports.ps1" => reports::handle(mode, &args, &ctx),
        "run-guireadyintegrity.ps1" => integrity::handle(mode, &args, &ctx),
        "run-guireadyselfupdate.ps1" => selfupdate::handle(mode, &args, &ctx),
        "run-guireadydsh.ps1" => dsh::handle(mode, &args, &ctx),
        "run-guireadymetrics.ps1" => metrics::handle(mode, &args, &ctx),
        "run-guireadymaint.ps1" => maint::handle(mode, &args, &ctx),
        "run-guireadyops.ps1" => ops::handle(mode, &args, &ctx),
        "run-guireadytasks.ps1" => tasks::handle(mode, &args, &ctx),
        "run-guireadyremote.ps1" => remote::handle(mode, &args, &ctx),
        "run-guireadybatch.ps1" => batch::handle(mode, &args, &ctx),
        "run-guireadydiag.ps1" => diag::handle(mode, &args, &ctx),
        _ => None,
    };

    match result {
        Some(v) => v,
        None => json!({
            "__unimplemented": true,
            "Script": script,
            "Mode": mode,
        }),
    }
}

pub fn invoke_json(req_json: &str) -> String {
    let req: Value = match serde_json::from_str(req_json) {
        Ok(v) => v,
        Err(e) => return json!({ "Error": format!("请求不是合法 JSON: {}", e) }).to_string(),
    };
    let resp = dispatch(&req);
    resp.to_string()
}

/// 把字节缓冲交给 C#，由调用方通过 scm_free 释放
fn into_c_buffer(mut data: Vec<u8>, out_len: *mut usize) -> *mut u8 {
    data.shrink_to_fit();
    let len = data.len();
    let ptr = data.as_mut_ptr();
    std::mem::forget(data);
    if !out_len.is_null() {
        unsafe { *out_len = len };
    }
    ptr
}

/// C ABI：执行一条请求，返回 UTF-8 JSON（以长度区分，不依赖结尾 NUL）
#[no_mangle]
pub extern "C" fn scm_invoke(req_ptr: *const u8, req_len: usize, out_len: *mut usize) -> *mut u8 {
    let result = std::panic::catch_unwind(|| {
        let req = if req_ptr.is_null() || req_len == 0 {
            ""
        } else {
            std::str::from_utf8(unsafe { std::slice::from_raw_parts(req_ptr, req_len) }).unwrap_or("")
        };
        let resp = if req.is_empty() {
            json!({ "Error": "空请求" }).to_string()
        } else {
            invoke_json(req)
        };
        resp.into_bytes()
    });
    let bytes = match result {
        Ok(b) => b,
        Err(_) => json!({ "Error": "Rust 核心内部 panic（已拦截）" }).to_string().into_bytes(),
    };
    into_c_buffer(bytes, out_len)
}

fn read_utf8(ptr: *const u8, len: usize) -> &'static str {
    if ptr.is_null() || len == 0 {
        return "";
    }
    std::str::from_utf8(unsafe { std::slice::from_raw_parts(ptr, len) }).unwrap_or("")
}

#[no_mangle]
pub extern "C" fn scm_action_start(req_ptr: *const u8, req_len: usize, out_len: *mut usize) -> *mut u8 {
    let result = std::panic::catch_unwind(|| actions::start_action_json(read_utf8(req_ptr, req_len)).into_bytes());
    let bytes = result.unwrap_or_else(|_| json!({ "ok": false, "message": "Rust 核心内部 panic（已拦截）" }).to_string().into_bytes());
    into_c_buffer(bytes, out_len)
}

#[no_mangle]
pub extern "C" fn scm_action_status(run_ptr: *const u8, run_len: usize, out_len: *mut usize) -> *mut u8 {
    let result = std::panic::catch_unwind(|| actions::status_action(read_utf8(run_ptr, run_len)).to_string().into_bytes());
    let bytes = result.unwrap_or_else(|_| json!({ "ok": false, "message": "Rust 核心内部 panic（已拦截）" }).to_string().into_bytes());
    into_c_buffer(bytes, out_len)
}

#[no_mangle]
pub extern "C" fn scm_action_cancel(run_ptr: *const u8, run_len: usize, out_len: *mut usize) -> *mut u8 {
    let result = std::panic::catch_unwind(|| actions::cancel_action(read_utf8(run_ptr, run_len)).to_string().into_bytes());
    let bytes = result.unwrap_or_else(|_| json!({ "ok": false, "message": "Rust 核心内部 panic（已拦截）" }).to_string().into_bytes());
    into_c_buffer(bytes, out_len)
}

/// 释放 scm_invoke 返回的缓冲区
#[no_mangle]
pub extern "C" fn scm_free(ptr: *mut u8, len: usize) {
    if ptr.is_null() || len == 0 {
        return;
    }
    unsafe {
        let _ = Vec::from_raw_parts(ptr, len, len);
    }
}
