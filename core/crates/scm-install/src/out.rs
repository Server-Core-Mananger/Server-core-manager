//! 终端输出：中文步骤提示与可选彩色（SetConsoleTextAttribute，2008 R2 可用）。

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::Console::{
    GetConsoleMode, GetStdHandle, SetConsoleTextAttribute, CONSOLE_CHARACTER_ATTRIBUTES,
    STD_OUTPUT_HANDLE,
};

#[derive(Clone, Copy, PartialEq)]
pub enum Tone {
    Default,
    Cyan,
    Green,
    Yellow,
    Red,
    Gray,
    White,
}

fn stdout_handle() -> Option<HANDLE> {
    let h = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
    if h == 0 || h == -1 {
        None
    } else {
        Some(h)
    }
}

fn color_enabled() -> bool {
    if std::env::var_os("NO_COLOR").map(|v| !v.is_empty()).unwrap_or(false) {
        return false;
    }
    match stdout_handle() {
        Some(h) => {
            let mut mode: u32 = 0;
            unsafe { GetConsoleMode(h, &mut mode) != 0 }
        }
        None => false,
    }
}

fn attribute(tone: Tone) -> CONSOLE_CHARACTER_ATTRIBUTES {
    match tone {
        Tone::Default => 0x07,
        Tone::Cyan => 0x0B,
        Tone::Green => 0x0A,
        Tone::Yellow => 0x0E,
        Tone::Red => 0x0C,
        Tone::Gray => 0x08,
        Tone::White => 0x0F,
    }
}

fn set_tone(tone: Tone) {
    if let Some(h) = stdout_handle() {
        unsafe {
            SetConsoleTextAttribute(h, attribute(tone));
        }
    }
}

pub fn line(tone: Tone, text: &str) {
    let enabled = color_enabled();
    if enabled {
        set_tone(tone);
    }
    println!("{}", text);
    if enabled {
        set_tone(Tone::Default);
    }
}

pub fn blank() {
    println!();
}

pub fn step(text: &str) {
    line(Tone::Cyan, &format!("  {}", text));
}

pub fn ok(text: &str) {
    line(Tone::Green, &format!("  {}", text));
}

pub fn warn(text: &str) {
    line(Tone::Yellow, &format!("  {}", text));
}

pub fn err(text: &str) {
    line(Tone::Red, &format!("  {}", text));
}

pub fn gray(text: &str) {
    line(Tone::Gray, text);
}

pub fn white(text: &str) {
    line(Tone::White, text);
}

pub fn info(text: &str) {
    line(Tone::Default, &format!("  {}", text));
}
