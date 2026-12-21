//! Times as UPnP writes them: H:MM:SS, with optional fractions.

use std::time::Duration;

/// "H:MM:SS" (hours without padding, as AVTransport's REL_TIME).
pub fn format_hms(d: Duration) -> String {
    let s = d.as_secs();
    format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// A time as "H:MM:SS[.fff]", "MM:SS" or seconds; None for one that isn't
/// known ("NOT_IMPLEMENTED", empty).
pub fn parse_hms(s: &str) -> Option<Duration> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let mut secs = 0f64;
    for part in s.split(':') {
        let v: f64 = part.parse().ok()?;
        if !(v >= 0.0) {
            return None;
        }
        secs = secs * 60.0 + v;
    }
    Some(Duration::from_secs_f64(secs))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        assert_eq!(format_hms(Duration::from_secs(0)), "0:00:00");
        assert_eq!(format_hms(Duration::from_secs(3723)), "1:02:03");
        assert_eq!(format_hms(Duration::from_millis(59_900)), "0:00:59");
    }

    #[test]
    fn parses() {
        assert_eq!(parse_hms("1:02:03"), Some(Duration::from_secs(3723)));
        assert_eq!(parse_hms("00:00:05.500"), Some(Duration::from_millis(5500)));
        assert_eq!(parse_hms("2:30"), Some(Duration::from_secs(150)));
        assert_eq!(parse_hms("90"), Some(Duration::from_secs(90)));
        assert_eq!(parse_hms("NOT_IMPLEMENTED"), None);
        assert_eq!(parse_hms(""), None);
    }
}
