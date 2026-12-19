//! 本地时间 / 时区格式化（不引入 chrono，Win7 兼容）

use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows_sys::Win32::Storage::FileSystem::FileTimeToLocalFileTime;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::System::Time::{
    FileTimeToSystemTime, GetTimeZoneInformation, SystemTimeToFileTime, TIME_ZONE_INFORMATION,
};

pub struct LocalDateTime {
    pub year: u16,
    pub month: u16,
    pub day: u16,
    pub hour: u16,
    pub minute: u16,
    pub second: u16,
    pub millis: u16,
}

impl LocalDateTime {
    pub fn now() -> Self {
        let mut st: SYSTEMTIME = unsafe { std::mem::zeroed() };
        unsafe { GetLocalTime(&mut st) };
        Self {
            year: st.wYear,
            month: st.wMonth,
            day: st.wDay,
            hour: st.wHour,
            minute: st.wMinute,
            second: st.wSecond,
            millis: st.wMilliseconds,
        }
    }

    pub fn from_systemtime(st: &SYSTEMTIME) -> Self {
        Self {
            year: st.wYear,
            month: st.wMonth,
            day: st.wDay,
            hour: st.wHour,
            minute: st.wMinute,
            second: st.wSecond,
            millis: st.wMilliseconds,
        }
    }

    /// 2026-12-19T05:20:00（PowerShell (Get-Date).ToString('s')）
    pub fn to_sortable(&self) -> String {
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
            self.year, self.month, self.day, self.hour, self.minute, self.second
        )
    }

    /// 2026-12-19T05:20:00.1234567+08:00（PowerShell (Get-Date).ToString('o')）
    pub fn to_roundtrip(&self) -> String {
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:07}+{:02}:{:02}",
            self.year,
            self.month,
            self.day,
            self.hour,
            self.minute,
            self.second,
            self.millis as u32 * 10000,
            self.utc_offset_minutes().abs() / 60,
            self.utc_offset_minutes().abs() % 60
        )
    }

    /// 12-19 05:20:00（事件时间显示格式）
    pub fn to_short_time(&self) -> String {
        format!(
            "{:02}-{:02} {:02}:{:02}:{:02}",
            self.month, self.day, self.hour, self.minute, self.second
        )
    }

    fn utc_offset_minutes(&self) -> i32 {
        unsafe {
            let mut tz: TIME_ZONE_INFORMATION = std::mem::zeroed();
            let ret = GetTimeZoneInformation(&mut tz);
            let mut bias = tz.Bias;
            if ret == 2 {
                bias += tz.DaylightBias;
            } else if ret == 1 {
                bias += tz.StandardBias;
            }
            -bias
        }
    }
}

pub fn systemtime_to_local(st: &SYSTEMTIME) -> Option<LocalDateTime> {
    unsafe {
        let mut ft: FILETIME = std::mem::zeroed();
        if SystemTimeToFileTime(st, &mut ft) == 0 {
            return None;
        }
        let mut lft: FILETIME = std::mem::zeroed();
        if FileTimeToLocalFileTime(&ft, &mut lft) == 0 {
            return None;
        }
        let mut lst: SYSTEMTIME = std::mem::zeroed();
        if FileTimeToSystemTime(&lft, &mut lst) == 0 {
            return None;
        }
        Some(LocalDateTime::from_systemtime(&lst))
    }
}

pub fn filetime_to_local(ft: &FILETIME) -> Option<LocalDateTime> {
    unsafe {
        let mut lft: FILETIME = std::mem::zeroed();
        if FileTimeToLocalFileTime(ft, &mut lft) == 0 {
            return None;
        }
        let mut lst: SYSTEMTIME = std::mem::zeroed();
        if FileTimeToSystemTime(&lft, &mut lst) == 0 {
            return None;
        }
        Some(LocalDateTime::from_systemtime(&lst))
    }
}

/// 把事件的 SystemTime（ISO 8601 UTC，如 2026-12-18T21:20:00.1234567Z）转为本地时间
pub fn parse_utc_iso_to_local(s: &str) -> Option<LocalDateTime> {
    let s = s.trim();
    let bytes = s.as_bytes();
    if bytes.len() < 19 {
        return None;
    }
    let num = |a: usize, b: usize| -> Option<u16> { s.get(a..b)?.parse::<u16>().ok() };
    let frac = if bytes.len() > 20 && bytes[19] == b'.' {
        let end = s[20..].find(|c: char| c == 'Z' || c == '+' || c == '-').map(|i| 20 + i).unwrap_or(s.len());
        let frac_str = &s[20..end];
        let mut ms: u32 = 0;
        for (i, ch) in frac_str.chars().take(3).enumerate() {
            let d = ch.to_digit(10)?;
            ms += d * 10u32.pow(2 - i as u32);
        }
        ms as u16
    } else {
        0
    };
    let st = SYSTEMTIME {
        wYear: num(0, 4)?,
        wMonth: num(5, 7)?,
        wDay: num(8, 10)?,
        wHour: num(11, 13)?,
        wMinute: num(14, 16)?,
        wSecond: num(17, 19)?,
        wMilliseconds: frac,
        wDayOfWeek: 0,
    };
    systemtime_to_local(&st)
}
