//! 执行系统自带工具（sc / netsh / dism / schtasks / choco 等），不经过 PowerShell。

use std::io::Read;
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone)]
pub struct CmdOutput {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
}

impl CmdOutput {
    pub fn ok(&self) -> bool {
        !self.timed_out && self.code == Some(0)
    }
    pub fn combined(&self) -> String {
        let mut s = String::new();
        if !self.stdout.trim().is_empty() {
            s.push_str(self.stdout.trim_end());
        }
        if !self.stderr.trim().is_empty() {
            if !s.is_empty() {
                s.push('\n');
            }
            s.push_str(self.stderr.trim_end());
        }
        s
    }
}

fn decode_bytes(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    // 先按 UTF-8 严格解码；失败则按系统 ANSI 代码页（中文系统为 GBK）
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    crate::decode_ansi(bytes)
}

/// 执行程序并等待退出（带超时；超时会杀掉进程）
pub fn run(program: &str, args: &[&str], cwd: Option<&str>, timeout_ms: u64) -> CmdOutput {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW);
    if let Some(d) = cwd {
        cmd.current_dir(d);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return CmdOutput {
                code: None,
                stdout: String::new(),
                stderr: e.to_string(),
                timed_out: false,
            }
        }
    };

    let mut out_pipe = child.stdout.take();
    let mut err_pipe = child.stderr.take();
    let out_thread = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(p) = out_pipe.as_mut() {
            let _ = p.read_to_end(&mut buf);
        }
        buf
    });
    let err_thread = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(p) = err_pipe.as_mut() {
            let _ = p.read_to_end(&mut buf);
        }
        buf
    });

    let start = Instant::now();
    let mut timed_out = false;
    let mut code = None;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                code = status.code();
                break;
            }
            Ok(None) => {
                if timeout_ms > 0 && start.elapsed() >= Duration::from_millis(timeout_ms) {
                    let _ = child.kill();
                    let _ = child.wait();
                    timed_out = true;
                    break;
                }
                thread::sleep(Duration::from_millis(25));
            }
            Err(_) => break,
        }
    }
    let out = out_thread.join().unwrap_or_default();
    let err = err_thread.join().unwrap_or_default();
    CmdOutput {
        code,
        stdout: decode_bytes(&out),
        stderr: decode_bytes(&err),
        timed_out,
    }
}

/// 通过 cmd.exe /c 执行单条命令字符串（用于需要 shell 重定向的场景；尽量少用）
pub fn run_shell(command_line: &str, cwd: Option<&str>, timeout_ms: u64) -> CmdOutput {
    run("cmd.exe", &["/d", "/s", "/c", command_line], cwd, timeout_ms)
}

/// 解码系统 ANSI 代码页字节（CP_ACP）
pub fn decode_ansi_bytes(bytes: &[u8]) -> String {
    crate::decode_ansi(bytes)
}
