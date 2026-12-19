//! 应用商店（对应 gui\Run-GuiReadyStore.ps1 与 lib\GuiReady.Store.ps1 / Package.ps1）
//!
//! 模式：status / search / searchall / local / outdated / info / curated / precheck / queue-state

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use regex::Regex;
use serde_json::{json, Value};

use crate::ctx::{now_roundtrip, Ctx};
use scm_sys::process::run;
use scm_sys::time::LocalDateTime;

pub fn handle(mode: &str, args: &Value, ctx: &Ctx) -> Option<Value> {
    let source = arg_ps_override(args, "Source", "choco");
    let query = arg_ps_override(args, "Query", "");
    let package = arg_ps_override(args, "Package", "");
    let app_id = arg_ps_override(args, "AppId", "");

    let result: Result<Vec<Value>, String> = match mode {
        "status" => Ok(package_sources()),
        "search" => Ok(search_package(ctx, &source, &query, 40)),
        "searchall" => Ok(search_all(ctx, &query)),
        "local" => Ok(installed_packages(ctx, &source)),
        "outdated" => Ok(outdated_packages(ctx, &source)),
        "info" => Ok(vec![package_info(&source, &package)]),
        "curated" => Ok(curated_items(ctx)),
        "precheck" => precheck(ctx, &app_id).map(|v| vec![v]),
        "queue-state" => Ok(queue_state(ctx)),
        _ => {
            return Some(store_envelope(
                mode,
                &source,
                &query,
                &package,
                &format!("unknown mode: {}", mode),
                Vec::new(),
            ))
        }
    };

    match result {
        Ok(items) => Some(store_envelope(mode, &source, &query, &package, "", items)),
        Err(e) => Some(store_envelope(mode, &source, &query, &package, &e, Vec::new())),
    }
}

fn store_envelope(
    mode: &str,
    source: &str,
    query: &str,
    package: &str,
    error: &str,
    items: Vec<Value>,
) -> Value {
    json!({
        "Mode": mode,
        "Source": source,
        "Query": query,
        "Package": package,
        "Stamp": now_roundtrip(),
        "Error": error,
        "Items": items,
    })
}

// ---------------------------------------------------------------- PowerShell 兼容小工具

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

/// 对应 runner 的 ArgsFile 覆盖：只有真值才覆盖默认值
fn arg_ps_override(args: &Value, key: &str, default: &str) -> String {
    match args.get(key) {
        Some(v) if ps_truthy(v) => ps_string(v),
        _ => default.to_string(),
    }
}

fn field_str(v: &Value, key: &str) -> String {
    v.get(key).map(ps_string).unwrap_or_default()
}

fn nested_str(v: &Value, a: &str, b: &str) -> String {
    v.get(a)
        .and_then(|x| x.get(b))
        .map(ps_string)
        .unwrap_or_default()
}

fn field_int(v: &Value, key: &str) -> i64 {
    match v.get(key) {
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|f| f.round() as i64))
            .unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse::<i64>().unwrap_or(0),
        Some(Value::Bool(b)) => {
            if *b {
                1
            } else {
                0
            }
        }
        _ => 0,
    }
}

/// PowerShell `@($x)`：null 也会变成单元素数组 [null]
fn ps_array(v: Option<&Value>) -> Vec<Value> {
    match v {
        None | Some(Value::Null) => vec![Value::Null],
        Some(Value::Array(a)) => a.clone(),
        Some(other) => vec![other.clone()],
    }
}

/// `@($x | Where-Object { $_ })`
fn truthy_array(v: Option<&Value>) -> Vec<Value> {
    match v {
        Some(Value::Array(a)) => a.iter().filter(|x| ps_truthy(x)).cloned().collect(),
        Some(x) if ps_truthy(x) => vec![x.clone()],
        _ => Vec::new(),
    }
}

fn log_path(ctx: &Ctx) -> std::path::PathBuf {
    ctx.logs_dir().join("gui-store.log")
}

fn write_log(ctx: &Ctx, message: &str, level: &str) {
    let now = LocalDateTime::now();
    let dir = ctx.logs_dir();
    let _ = fs::create_dir_all(&dir);
    let path = log_path(ctx);
    let line = format!(
        "[{:02}:{:02}:{:02}] [{}] {}\r\n",
        now.hour, now.minute, now.second, level, message
    );
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = f.write_all(line.as_bytes());
    }
}

// ---------------------------------------------------------------- 包管理器解析

fn path_extensions() -> Vec<String> {
    let raw = std::env::var("PATHEXT").unwrap_or_else(|_| {
        ".COM;.EXE;.BAT;.CMD;.VBS;.VBE;.JS;.JSE;.WSF;.WSH;.MSC".to_string()
    });
    raw.split(';')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// 在目录里按不区分大小写查找文件，返回磁盘上的真实文件名（Get-Command 返回真实大小写）
fn find_file_ci(dir: &Path, name: &str) -> Option<PathBuf> {
    if let Ok(rd) = fs::read_dir(dir) {
        for ent in rd.flatten() {
            if ent.file_name().to_string_lossy().eq_ignore_ascii_case(name) {
                let p = ent.path();
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    let direct = dir.join(name);
    if direct.is_file() {
        return Some(direct);
    }
    None
}

fn resolve_on_path(id: &str) -> Option<String> {
    let path_var = std::env::var("PATH").ok()?;
    let exts = path_extensions();
    for raw_dir in path_var.split(';') {
        let mut dir = raw_dir.trim();
        if dir.is_empty() {
            continue;
        }
        if dir.starts_with('"') && dir.ends_with('"') && dir.len() >= 2 {
            dir = &dir[1..dir.len() - 1];
        }
        let base = Path::new(dir);
        // PowerShell 的 ExternalScript（.ps1）优先级高于 Application
        if let Some(p) = find_file_ci(base, &format!("{}.ps1", id)) {
            return Some(p.to_string_lossy().into_owned());
        }
        for ext in &exts {
            if let Some(p) = find_file_ci(base, &format!("{}{}", id, ext)) {
                return Some(p.to_string_lossy().into_owned());
            }
        }
        if let Some(p) = find_file_ci(base, id) {
            return Some(p.to_string_lossy().into_owned());
        }
    }
    None
}

fn resolve_pkg_exe(id: &str) -> String {
    if let Some(p) = resolve_on_path(id) {
        return p;
    }
    let mut cands: Vec<String> = Vec::new();
    match id {
        "choco" => {
            if let Ok(pd) = std::env::var("ProgramData") {
                if !pd.is_empty() {
                    cands.push(
                        Path::new(&pd)
                            .join("chocolatey\\bin\\choco.exe")
                            .to_string_lossy()
                            .into_owned(),
                    );
                }
            }
            cands.push("C:\\ProgramData\\chocolatey\\bin\\choco.exe".to_string());
        }
        "scoop" => {
            if let Ok(s) = std::env::var("SCOOP") {
                if !s.is_empty() {
                    cands.push(
                        Path::new(&s)
                            .join("shims\\scoop.cmd")
                            .to_string_lossy()
                            .into_owned(),
                    );
                }
            }
            if let Ok(up) = std::env::var("USERPROFILE") {
                if !up.is_empty() {
                    cands.push(
                        Path::new(&up)
                            .join("scoop\\shims\\scoop.cmd")
                            .to_string_lossy()
                            .into_owned(),
                    );
                }
            }
            cands.push("C:\\ProgramData\\scoop\\shims\\scoop.cmd".to_string());
        }
        _ => {}
    }
    for c in cands {
        if Path::new(&c).is_file() {
            return c;
        }
    }
    String::new()
}

/// 解析出来的显示路径如果是 .ps1（PowerShell 会选它），实际执行时换成同目录的 .cmd/.exe
fn runnable_path(path: &str, id: &str) -> String {
    let p = Path::new(path);
    let ext = p
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ext == "ps1" {
        if let Some(dir) = p.parent() {
            for e in ["cmd", "exe", "bat", "com"] {
                let c = dir.join(format!("{}.{}", id, e));
                if c.is_file() {
                    return c.to_string_lossy().into_owned();
                }
            }
            let bare = dir.join(id);
            if bare.is_file() {
                return bare.to_string_lossy().into_owned();
            }
        }
    }
    path.to_string()
}

fn package_sources() -> Vec<Value> {
    struct Def {
        id: &'static str,
        name: &'static str,
        exe: &'static str,
        search: bool,
        install: bool,
        note: &'static str,
    }
    let defs = [
        Def {
            id: "choco",
            name: "Chocolatey",
            exe: "choco",
            search: true,
            install: true,
            note: "主线：搜索 / 安装 / 卸载。装它需要管理员与联网",
        },
        Def {
            id: "scoop",
            name: "Scoop",
            exe: "scoop",
            search: false,
            install: true,
            note: "安装 / 卸载 / 列表可用；搜索未接入（输出格式随版本变化）",
        },
        Def {
            id: "npm",
            name: "npm",
            exe: "npm",
            search: true,
            install: true,
            note: "搜索 npm registry / 全局安装（-g）。结果大多是 JS 包，按需选择",
        },
        Def {
            id: "pip",
            name: "pip",
            exe: "pip",
            search: false,
            install: false,
            note: "语言生态，本轮只做检测",
        },
    ];

    let mut out = Vec::new();
    for d in defs.iter() {
        let path = resolve_pkg_exe(d.id);
        let installed = !path.is_empty();
        let mut ver = String::new();
        if installed {
            let exe = runnable_path(&path, d.id);
            let o = run(&exe, &["--version"], None, 30000);
            if !o.timed_out {
                if let Some(line) = o.stdout.lines().next() {
                    let t = line.trim();
                    if !t.is_empty() {
                        ver = t.to_string();
                    }
                }
            }
        }
        out.push(json!({
            "Id": d.id,
            "Name": d.name,
            "Exe": d.exe,
            "Installed": installed,
            "Version": ver,
            "Path": path,
            "CanSearch": installed && d.search,
            "CanInstall": installed && d.install,
            "Note": d.note,
        }));
    }
    out
}

// ---------------------------------------------------------------- 搜索 / 本地 / 升级 / 详情

fn parse_pipe_list(text: &str, source: &str) -> Vec<Value> {
    let mut out = Vec::new();
    for l in text.lines() {
        let t = l.trim();
        if t.is_empty() || !t.contains('|') {
            continue;
        }
        let parts: Vec<&str> = t.split('|').collect();
        if parts.len() < 2 {
            continue;
        }
        let n = parts[0].trim();
        if n.is_empty() {
            continue;
        }
        out.push(json!({
            "Id": n,
            "Version": parts[1].trim(),
            "Source": source,
        }));
    }
    out
}

fn search_package(ctx: &Ctx, source: &str, query: &str, limit: i64) -> Vec<Value> {
    if query.trim().is_empty() {
        return Vec::new();
    }
    if query.starts_with('-') || query.contains('\r') || query.contains('\n') {
        write_log(ctx, "搜索词不能以 - 开头，也不能含换行。", "ERROR");
        return Vec::new();
    }
    if !source.eq_ignore_ascii_case("choco") {
        write_log(
            ctx,
            &format!(
                "源 {} 的搜索暂未接入（输出格式随版本变化，解析不可靠）。",
                source
            ),
            "WARN",
        );
        return Vec::new();
    }
    let exe = resolve_pkg_exe("choco");
    if exe.is_empty() {
        write_log(
            ctx,
            "本机没有 choco 命令，先安装 Chocolatey（商店页有入口）。",
            "ERROR",
        );
        return Vec::new();
    }

    write_log(
        ctx,
        &format!("搜索: choco search {} --limit-output", query),
        "STEP",
    );
    let run_exe = runnable_path(&exe, "choco");
    let o = run(&run_exe, &["search", query, "--limit-output"], None, 180000);
    if o.code.is_none() && !o.timed_out {
        write_log(
            ctx,
            &format!("搜索失败: {}", o.stderr.trim()),
            "ERROR",
        );
        return Vec::new();
    }

    let mut items = parse_pipe_list(&o.stdout, "choco");
    if items.is_empty() {
        write_log(
            ctx,
            "没有匹配的包，或者源不可达（内网环境常见）。",
            "WARN",
        );
        return items;
    }
    write_log(ctx, &format!("命中 {} 个包。", items.len()), "OK");
    if limit > 0 && items.len() > limit as usize {
        items.truncate(limit as usize);
    }
    items
}

fn search_npm(ctx: &Ctx, query: &str, limit: i64) -> Vec<Value> {
    if query.trim().is_empty() {
        return Vec::new();
    }
    if query.starts_with('-') || query.contains('\r') || query.contains('\n') {
        return Vec::new();
    }
    let exe = resolve_pkg_exe("npm");
    if exe.is_empty() {
        return Vec::new();
    }

    write_log(ctx, &format!("搜索: npm search {} --json", query), "STEP");
    let run_exe = runnable_path(&exe, "npm");
    let arg_limit = format!("--searchlimit={}", limit);
    let o = run(
        &run_exe,
        &["search", query, "--json", &arg_limit],
        None,
        180000,
    );
    if o.code.is_none() && !o.timed_out {
        return Vec::new();
    }

    let text = o.stdout.trim().to_string();
    if text.is_empty() {
        return Vec::new();
    }
    let i = match text.find('[') {
        Some(v) => v,
        None => return Vec::new(),
    };
    let j = match text.rfind(']') {
        Some(v) => v,
        None => return Vec::new(),
    };
    if j <= i {
        return Vec::new();
    }
    let slice = &text[i..=j];
    let parsed: Value = match serde_json::from_str(slice) {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };

    let mut out: Vec<Value> = Vec::new();
    let mut push_pkg = |p: &Value| {
        let n = field_str(p, "name");
        if n.is_empty() {
            return;
        }
        out.push(json!({
            "Id": n,
            "Version": field_str(p, "version"),
            "Source": "npm",
            "Description": field_str(p, "description"),
        }));
    };
    match &parsed {
        Value::Array(a) => {
            for p in a {
                push_pkg(p);
            }
        }
        other => push_pkg(other),
    }
    if limit > 0 && out.len() > limit as usize {
        out.truncate(limit as usize);
    }
    out
}

fn search_all(ctx: &Ctx, query: &str) -> Vec<Value> {
    if query.trim().is_empty() {
        return Vec::new();
    }
    let mut out = search_package(ctx, "choco", query, 40);
    out.extend(search_npm(ctx, query, 10));
    out
}

fn installed_packages(ctx: &Ctx, source: &str) -> Vec<Value> {
    if !source.eq_ignore_ascii_case("choco") {
        write_log(
            ctx,
            &format!("源 {} 的本地列表暂未接入。", source),
            "WARN",
        );
        return Vec::new();
    }
    let exe = resolve_pkg_exe("choco");
    if exe.is_empty() {
        return Vec::new();
    }
    let run_exe = runnable_path(&exe, "choco");
    let tries: [&[&str]; 2] = [
        &["list", "--limit-output"],
        &["list", "--local-only", "--limit-output"],
    ];
    for argv in tries.iter() {
        let o = run(&run_exe, argv, None, 180000);
        if o.code.is_none() && !o.timed_out {
            continue;
        }
        let items = parse_pipe_list(&o.stdout, "choco");
        if !items.is_empty() {
            return items;
        }
    }
    Vec::new()
}

fn parse_outdated(text: &str) -> Vec<Value> {
    let mut out = Vec::new();
    for l in text.lines() {
        let t = l.trim();
        if t.is_empty() || !t.contains('|') {
            continue;
        }
        let parts: Vec<&str> = t.split('|').collect();
        if parts.len() < 3 {
            continue;
        }
        let n = parts[0].trim();
        if n.is_empty() {
            continue;
        }
        let pinned = if parts.len() >= 4 {
            let pv = parts[3].trim();
            pv.eq_ignore_ascii_case("true") || pv == "1"
        } else {
            false
        };
        out.push(json!({
            "Id": n,
            "Current": parts[1].trim(),
            "Available": parts[2].trim(),
            "Pinned": pinned,
            "Source": "choco",
        }));
    }
    out
}

fn outdated_packages(ctx: &Ctx, source: &str) -> Vec<Value> {
    if !source.eq_ignore_ascii_case("choco") {
        write_log(
            ctx,
            &format!("源 {} 的更新检测暂未接入。", source),
            "WARN",
        );
        return Vec::new();
    }
    let exe = resolve_pkg_exe("choco");
    if exe.is_empty() {
        return Vec::new();
    }
    let run_exe = runnable_path(&exe, "choco");
    let o = run(&run_exe, &["outdated", "--limit-output"], None, 180000);
    if o.code.is_none() && !o.timed_out {
        return Vec::new();
    }
    parse_outdated(&o.stdout)
}

fn test_package_id(id: &str) -> bool {
    let re = Regex::new(r"^[A-Za-z0-9][A-Za-z0-9\._\+\-]{0,63}$").unwrap();
    re.is_match(id)
}

fn package_info(source: &str, package: &str) -> Value {
    let mut out_id = package.to_string();
    let mut version = String::new();
    let mut title = String::new();
    let mut published = String::new();
    let mut summary = String::new();
    let mut tags = String::new();
    let mut site = String::new();
    let mut license = String::new();
    let mut url = String::new();
    let mut downloads = String::new();
    let mut description = String::new();
    let mut error = String::new();

    let finish = |out_id: &str,
                  version: &str,
                  title: &str,
                  published: &str,
                  summary: &str,
                  description: &str,
                  tags: &str,
                  site: &str,
                  license: &str,
                  url: &str,
                  downloads: &str,
                  error: &str| {
        json!({
            "Id": out_id,
            "Version": version,
            "Title": title,
            "Published": published,
            "Summary": summary,
            "Description": description,
            "Tags": tags,
            "Site": site,
            "License": license,
            "Url": url,
            "Downloads": downloads,
            "Source": source,
            "Error": error,
        })
    };

    if package.trim().is_empty() {
        error = "包名为空".to_string();
        return finish(
            &out_id, &version, &title, &published, &summary, &description, &tags, &site,
            &license, &url, &downloads, &error,
        );
    }
    if !test_package_id(package) {
        error = "包名含非法字符（只允许字母数字与 . _ + -）".to_string();
        return finish(
            &out_id, &version, &title, &published, &summary, &description, &tags, &site,
            &license, &url, &downloads, &error,
        );
    }
    if !source.eq_ignore_ascii_case("choco") {
        error = "目前只有 Chocolatey 支持详情查询".to_string();
        return finish(
            &out_id, &version, &title, &published, &summary, &description, &tags, &site,
            &license, &url, &downloads, &error,
        );
    }
    let exe = resolve_pkg_exe("choco");
    if exe.is_empty() {
        error = "本机没有 choco，先在商店页装 Chocolatey".to_string();
        return finish(
            &out_id, &version, &title, &published, &summary, &description, &tags, &site,
            &license, &url, &downloads, &error,
        );
    }
    let run_exe = runnable_path(&exe, "choco");
    let o = run(&run_exe, &["info", package, "--no-color"], None, 120000);
    if !o.timed_out && o.code.is_none() && o.stdout.is_empty() {
        error = o.stderr.trim().to_string();
        return finish(
            &out_id, &version, &title, &published, &summary, &description, &tags, &site,
            &license, &url, &downloads, &error,
        );
    }

    let mut raw_lines: Vec<String> = o.stdout.lines().map(|s| s.to_string()).collect();
    if !o.stderr.is_empty() {
        raw_lines.extend(o.stderr.lines().map(|s| s.to_string()));
    }
    if raw_lines.is_empty() {
        error = "choco info 没有输出".to_string();
        return finish(
            &out_id, &version, &title, &published, &summary, &description, &tags, &site,
            &license, &url, &downloads, &error,
        );
    }

    let known = [
        "Title",
        "Published",
        "Summary",
        "Description",
        "Tags",
        "Software Site",
        "Software License",
        "Package url",
        "Number of Downloads",
        "Author",
        "Owners",
        "Release Notes",
        "Package Checksum",
        "Chocolatey Package Source",
        "Documentation",
        "Mailing List",
        "Issues",
    ];
    let re_header = Regex::new(r"^(\S+)\s+([0-9][^\s\[]*)\s*(.*)$").unwrap();
    let re_pkgurl = Regex::new(r"(?i)^\s+Package url\s+(https?://\S+)\s*$").unwrap();
    let re_indent = Regex::new(r"^\s+[A-Za-z]").unwrap();
    let re_key = Regex::new(r"^([A-Za-z][A-Za-z0-9 ./_\-]{1,40}?)\s*:\s*(.*)$").unwrap();

    let mut map: HashMap<String, String> = HashMap::new();
    let mut desc: Vec<String> = Vec::new();
    let mut in_desc = false;
    let mut header_done = false;
    let mut cur_key: Option<String> = None;

    for line in &raw_lines {
        let t = line.trim_end();
        if t.trim().is_empty() {
            if in_desc {
                desc.push(String::new());
            }
            continue;
        }
        if t.to_ascii_lowercase().starts_with("chocolatey v") {
            continue;
        }

        if !header_done
            && !t
                .chars()
                .next()
                .map(|c| c.is_whitespace())
                .unwrap_or(false)
        {
            header_done = true;
            if let Some(mh) = re_header.captures(t) {
                out_id = mh[1].to_string();
                version = mh[2].to_string();
            }
            continue;
        }

        if let Some(mu) = re_pkgurl.captures(t) {
            let v = mu[1].to_string();
            map.insert("Package url".to_string(), v);
            cur_key = Some("Package url".to_string());
            in_desc = false;
            continue;
        }

        if re_indent.is_match(t) {
            let trimmed = t.trim().to_string();
            for (pos, seg) in trimmed.split(" | ").enumerate() {
                let idx = pos + 1;
                let s2 = seg.trim();
                if s2.is_empty() {
                    continue;
                }
                let mut canonical: Option<String> = None;
                let mut value = String::new();
                if let Some(mk) = re_key.captures(s2) {
                    let cand = mk[1].trim();
                    if let Some(k) = known.iter().find(|k| k.eq_ignore_ascii_case(cand)) {
                        canonical = Some((*k).to_string());
                        value = mk[2].trim().to_string();
                    }
                }
                if let Some(k) = canonical {
                    if k.eq_ignore_ascii_case("Description") {
                        in_desc = true;
                        if !value.is_empty() {
                            desc.push(value);
                        }
                    } else {
                        in_desc = false;
                        map.insert(k.clone(), value);
                    }
                    cur_key = Some(k);
                    continue;
                }
                if idx > 1 {
                    if in_desc {
                        desc.push(s2.to_string());
                    } else if let Some(ck) = &cur_key {
                        if !ck.eq_ignore_ascii_case("Description") {
                            let cur = map.get(ck).cloned().unwrap_or_default();
                            map.insert(ck.clone(), format!("{} | {}", cur, s2));
                        }
                    }
                } else if in_desc {
                    desc.push(s2.to_string());
                }
            }
            continue;
        }

        if in_desc {
            desc.push(t.trim().to_string());
        }
    }

    title = map.get("Title").cloned().unwrap_or_default();
    published = map.get("Published").cloned().unwrap_or_default();
    summary = map.get("Summary").cloned().unwrap_or_default();
    tags = map.get("Tags").cloned().unwrap_or_default();
    site = map.get("Software Site").cloned().unwrap_or_default();
    license = map.get("Software License").cloned().unwrap_or_default();
    url = map.get("Package url").cloned().unwrap_or_default();
    downloads = map.get("Number of Downloads").cloned().unwrap_or_default();
    description = desc.join("\n").trim().to_string();

    if title.is_empty() && summary.is_empty() && description.is_empty() {
        error = format!(
            "没找到包 {}（choco info 没返回可解析内容）。确认包名拼写，或换个源试试。",
            package
        );
    }

    finish(
        &out_id, &version, &title, &published, &summary, &description, &tags, &site,
        &license, &url, &downloads, &error,
    )
}

// ---------------------------------------------------------------- 精选库

struct Catalog {
    apps: Vec<Value>,
    categories: Vec<Value>,
    by_id: HashMap<String, usize>,
}

fn read_catalog(ctx: &Ctx) -> Result<Catalog, String> {
    let path = ctx.join("store\\catalog.json");
    if !path.exists() {
        return Err(format!("找不到数据文件: {}", path.to_string_lossy()));
    }
    let raw = fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let raw_str = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    let json: Value = serde_json::from_str(raw_str).map_err(|e| e.to_string())?;
    let apps = match json.get("apps") {
        Some(Value::Array(a)) => a.clone(),
        _ => Vec::new(),
    };
    let categories = match json.get("categories") {
        Some(Value::Array(a)) => a.clone(),
        _ => Vec::new(),
    };
    let mut by_id = HashMap::new();
    for (i, a) in apps.iter().enumerate() {
        let id = field_str(a, "id").trim().to_lowercase();
        if !id.is_empty() {
            by_id.insert(id, i);
        }
    }
    Ok(Catalog {
        apps,
        categories,
        by_id,
    })
}

fn curated_items(ctx: &Ctx) -> Vec<Value> {
    let cat = match read_catalog(ctx) {
        Ok(c) => c,
        Err(_) => return Vec::new(),
    };
    let mut cat_name: HashMap<String, String> = HashMap::new();
    for c in &cat.categories {
        let id = field_str(c, "id").to_lowercase();
        let nm = field_str(c, "name");
        cat_name.insert(id, nm);
    }

    let mut entries: Vec<&Value> = cat.apps.iter().collect();
    entries.sort_by(|a, b| {
        let pa = field_int(a, "popularity");
        let pb = field_int(b, "popularity");
        pb.cmp(&pa).then_with(|| {
            field_str(a, "id")
                .to_lowercase()
                .cmp(&field_str(b, "id").to_lowercase())
        })
    });

    let mut items = Vec::new();
    for a in entries {
        let install_id = nested_str(a, "install", "id");
        let name = match a.get("name_zh") {
            Some(v) if ps_truthy(v) => ps_string(v),
            _ => field_str(a, "name"),
        };
        let source = match a.get("source") {
            Some(v) if ps_truthy(v) => ps_string(v),
            _ => "choco".to_string(),
        };
        let category = field_str(a, "category");
        let category_name = cat_name
            .get(&category.to_lowercase())
            .cloned()
            .unwrap_or_else(|| category.clone());
        items.push(json!({
            "Id": install_id,
            "CatalogId": field_str(a, "id"),
            "Name": name,
            "NameEn": field_str(a, "name"),
            "Version": "",
            "Source": source,
            "Category": category,
            "CategoryName": category_name,
            "Ui": field_str(a, "ui"),
            "Compat": field_str(a, "compatibility"),
            "CompatNote": field_str(a, "compatibility_note"),
            "Popularity": field_int(a, "popularity"),
            "Tags": ps_array(a.get("tags")),
            "KnownIssues": ps_array(a.get("known_issues")),
            "Fod": ps_array(a.get("fod_required")),
            "RuntimeDeps": ps_array(a.get("runtime_deps")),
            "Alternatives": ps_array(a.get("alternatives")),
            "TestedOn": ps_array(a.get("tested_on")),
            "InstallType": nested_str(a, "install", "type"),
            "InstallId": install_id,
            "InstallArgs": nested_str(a, "install", "silent_args"),
            "LaunchExe": nested_str(a, "launch", "exe"),
            "LaunchArgs": nested_str(a, "launch", "args"),
        }));
    }
    items
}

// ---------------------------------------------------------------- 预检

/// 原 runner 只 dot-source 了 Common/Package/Store，没有加载 GuiReady.Fod.ps1；
/// 遇到需要 FOD 的条目（fod_required 非空）时调用 Get-FodState 会抛命令不存在，
/// 被外层 catch 转成 Error 封套。这里保持与原 PowerShell 输出一致。
const GET_FODSTATE_ERR: &str = "The term 'Get-FodState' is not recognized as the name of a cmdlet, function, script file, or operable program. Check the spelling of the name, or if a path was included, verify that the path is correct and try again.";

fn precheck(ctx: &Ctx, app_id: &str) -> Result<Value, String> {
    let cat = read_catalog(ctx).map_err(|e| format!("精选库读取失败：{}", e))?;
    let key = app_id.trim().to_lowercase();
    let app: Option<&Value> = if !key.is_empty() {
        cat.by_id.get(&key).map(|idx| &cat.apps[*idx])
    } else {
        None
    };
    let app = match app {
        Some(a) => a,
        None => return Err(format!("精选库里没有这个条目：{}", app_id)),
    };

    let install_id = nested_str(app, "install", "id");
    let install_type = nested_str(app, "install", "type");

    let mut choco_ready = false;
    let mut choco_version = String::new();
    let mut npm_ready = false;
    let mut npm_version = String::new();
    for s in package_sources() {
        if field_str(&s, "Id") == "choco" {
            choco_ready = s.get("Installed").map(ps_truthy).unwrap_or(false);
            choco_version = field_str(&s, "Version");
        } else if field_str(&s, "Id") == "npm" {
            npm_ready = s.get("Installed").map(ps_truthy).unwrap_or(false);
            npm_version = field_str(&s, "Version");
        }
    }

    let mut installed = false;
    let mut installed_version = String::new();
    if choco_ready {
        for p in installed_packages(ctx, "choco") {
            let pkg_id = field_str(&p, "Id");
            let pkg_name = field_str(&p, "Name");
            if pkg_id.eq_ignore_ascii_case(&install_id)
                || pkg_name.eq_ignore_ascii_case(&install_id)
            {
                installed = true;
                installed_version = field_str(&p, "Version");
                break;
            }
        }
    }
    if !installed && npm_ready && install_type.eq_ignore_ascii_case("npm") {
        let exe = resolve_pkg_exe("npm");
        if !exe.is_empty() {
            let run_exe = runnable_path(&exe, "npm");
            let o = run(&run_exe, &["ls", "-g", "--depth=0"], None, 60000);
            if o.code.is_some() || o.timed_out {
                if let Ok(pat) = Regex::new(&format!(
                    "{}@([0-9][\\w.\\-+]*)",
                    regex::escape(&install_id)
                )) {
                    for l in o.stdout.lines() {
                        if let Some(m) = pat.captures(l) {
                            installed = true;
                            installed_version = m[1].to_string();
                            break;
                        }
                    }
                }
            }
        }
    }

    let fod = truthy_array(app.get("fod_required"));
    let fod_state = String::new();
    if !fod.is_empty() {
        return Err(GET_FODSTATE_ERR.to_string());
    }

    let mut notes: Vec<String> = Vec::new();
    if installed {
        notes.push(format!(
            "已经安装（{}）——再点安装会走升级/重装",
            installed_version
        ));
    }
    if install_type.eq_ignore_ascii_case("npm") {
        if !npm_ready {
            notes.push("本机没有 npm，装不了这个 npm 包；先在「运行库」页装 Node.js".to_string());
        }
    } else if !choco_ready {
        notes.push("本机没有 Chocolatey，安装会失败；先点「装 Chocolatey」".to_string());
    }
    if !fod.is_empty() && !fod_state.to_lowercase().contains("installed") {
        notes.push(format!(
            "需要 App Compatibility FOD（当前 {}）；「环境补全」页可一键补",
            fod_state
        ));
    }
    let compat = field_str(app, "compatibility");
    if compat.eq_ignore_ascii_case("unsupported") {
        notes.push("精选库标记为『不支持』，请确认真的要在 Server Core 上装".to_string());
    }
    if compat.eq_ignore_ascii_case("unverified") {
        notes.push("尚未实测；装完建议先跑一次命令验证".to_string());
    }
    let runtime_deps = truthy_array(app.get("runtime_deps"));
    for dep in &runtime_deps {
        let d = ps_string(dep);
        let lower = d.to_lowercase();
        if d.contains("环境变量") || lower.contains("api_key") {
            notes.push(format!("需要设置 {}", d));
        } else if lower.contains("pnpm") {
            notes.push(format!("依赖 {}：可用 npm i -g pnpm 安装", d));
        } else {
            notes.push(format!("运行库依赖：{}（运行库页可装）", d));
        }
    }

    let name = match app.get("name_zh") {
        Some(v) if ps_truthy(v) => ps_string(v),
        _ => field_str(app, "name"),
    };

    Ok(json!({
        "CatalogId": field_str(app, "id"),
        "Name": name,
        "InstallId": install_id,
        "InstallType": install_type,
        "Installed": installed,
        "InstalledVersion": installed_version,
        "ChocoReady": choco_ready,
        "ChocoVersion": choco_version,
        "NpmReady": npm_ready,
        "NpmVersion": npm_version,
        "Compat": compat,
        "Fod": fod,
        "FodState": fod_state,
        "RuntimeDeps": runtime_deps,
        "Notes": notes,
    }))
}

// ---------------------------------------------------------------- 队列状态

fn queue_state(ctx: &Ctx) -> Vec<Value> {
    let p = ctx.join("state\\store-queue.json");
    if !p.exists() {
        return Vec::new();
    }
    let raw = match fs::read_to_string(&p) {
        Ok(t) => t,
        Err(_) => return Vec::new(),
    };
    let raw_str = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    let s: Value = match serde_json::from_str(raw_str) {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };
    let updated = field_str(&s, "Updated");
    let total = field_int(&s, "Total");

    let failed: Vec<Value> = match s.get("Failed") {
        Some(Value::Array(a)) => a
            .iter()
            .map(|x| {
                let id = match x {
                    Value::Object(_) => field_str(x, "Id"),
                    _ => String::new(),
                };
                Value::String(id)
            })
            .collect(),
        Some(v) if !v.is_null() => {
            let id = match v {
                Value::Object(_) => field_str(v, "Id"),
                _ => String::new(),
            };
            vec![Value::String(id)]
        }
        // $null | ForEach-Object { ... } 会执行一次，$_ 为 null，得到 [""]
        _ => vec![Value::String(String::new())],
    };
    let succeeded: Vec<Value> = match s.get("Succeeded") {
        Some(Value::Array(a)) => a.iter().map(|x| Value::String(ps_string(x))).collect(),
        Some(v) if !v.is_null() => vec![Value::String(ps_string(v))],
        _ => vec![Value::String(String::new())],
    };

    vec![json!({
        "Updated": updated,
        "Total": total,
        "Failed": failed,
        "Succeeded": succeeded,
    })]
}
