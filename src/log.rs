//! The log: lines with the local time, on the error output (a service's
//! log: WinSW keeps it). `debug!` lines only with CAST_RELAY_DEBUG set: what
//! goes on all the time (searches on the network, YouTube's messages).

use std::sync::OnceLock;

pub fn debugging() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("CAST_RELAY_DEBUG").is_some_and(|v| !v.is_empty() && v != "0"))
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

/// A line of the log.
#[macro_export]
macro_rules! info {
    ($($arg:tt)*) => {
        eprintln!("{} {}", $crate::log::now(), format_args!($($arg)*))
    };
}

/// A line of the log only when debugging (CAST_RELAY_DEBUG).
#[macro_export]
macro_rules! debug {
    ($($arg:tt)*) => {
        if $crate::log::debugging() {
            eprintln!("{} {}", $crate::log::now(), format_args!($($arg)*))
        }
    };
}
