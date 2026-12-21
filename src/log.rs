//! The log: lines with the local time, on the error output (a service's
//! log: WinSW keeps it), by the level (config: log_level): "error" only
//! errors, "info" (the default) what happens too, "debug" what goes on all
//! the time too (searches on the network, YouTube's messages).
//! CAST_RELAY_DEBUG set makes it "debug".

use std::sync::atomic::{AtomicU8, Ordering};

const ERROR: u8 = 0;
const INFO: u8 = 1;
const DEBUG: u8 = 2;

static LEVEL: AtomicU8 = AtomicU8::new(INFO);

/// The levels config.json takes (the window picks them).
#[cfg_attr(not(windows), allow(dead_code))]
pub const LEVELS: [&str; 3] = ["error", "info", "debug"];

pub fn set_level(level: &str) {
    let debug_env = std::env::var_os("CAST_RELAY_DEBUG").is_some_and(|v| !v.is_empty() && v != "0");
    let l = if debug_env {
        DEBUG
    } else {
        match level.trim().to_ascii_lowercase().as_str() {
            "error" => ERROR,
            "debug" => DEBUG,
            _ => INFO,
        }
    };
    LEVEL.store(l, Ordering::Relaxed);
}

pub fn debugging() -> bool {
    LEVEL.load(Ordering::Relaxed) >= DEBUG
}

pub fn informing() -> bool {
    LEVEL.load(Ordering::Relaxed) >= INFO
}

/// The local time, "2026-12-21 17:30:05".
pub fn now() -> String {
    #[cfg(windows)]
    {
        #[repr(C)]
        #[derive(Default)]
        struct SystemTime {
            year: u16,
            month: u16,
            day_of_week: u16,
            day: u16,
            hour: u16,
            minute: u16,
            second: u16,
            milliseconds: u16,
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetLocalTime(t: *mut SystemTime);
        }
        let mut t = SystemTime::default();
        unsafe { GetLocalTime(&mut t) };
        format!("{}-{:02}-{:02} {:02}:{:02}:{:02}", t.year, t.month, t.day, t.hour, t.minute, t.second)
    }
    #[cfg(not(windows))]
    {
        // UTC (no local time without a crate); a journal adds its own
        let s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let (days, rest) = (s / 86400, s % 86400);
        // the civil date from days since 1970 (Howard Hinnant's algorithm)
        let z = days as i64 + 719468;
        let era = z.div_euclid(146097);
        let doe = z - era * 146097;
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let y = yoe + era * 400 + i64::from(m <= 2);
        format!("{y}-{m:02}-{d:02} {:02}:{:02}:{:02} UTC", rest / 3600, rest % 3600 / 60, rest % 60)
    }
}

/// An error: always in the log.
#[macro_export]
macro_rules! error {
    ($($arg:tt)*) => {
        eprintln!("{} error: {}", $crate::log::now(), format_args!($($arg)*))
    };
}

/// What happens: in the log unless only errors are wanted.
#[macro_export]
macro_rules! info {
    ($($arg:tt)*) => {
        if $crate::log::informing() {
            eprintln!("{} {}", $crate::log::now(), format_args!($($arg)*))
        }
    };
}

/// What goes on all the time: in the log only when debugging.
#[macro_export]
macro_rules! debug {
    ($($arg:tt)*) => {
        if $crate::log::debugging() {
            eprintln!("{} {}", $crate::log::now(), format_args!($($arg)*))
        }
    };
}
