//! Formatting shared by the views, as the web front end's `fmt` (static/js/ui.js).

/// 330_000 ms → "5:30" ("–" for none).
pub fn duration(ms: f64) -> String {
    if ms <= 0.0 || !ms.is_finite() {
        return "–".into();
    }
    let s = (ms / 1000.0).round() as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

/// 128.0 → "128", 127.5 → "127.5".
pub fn bpm(b: Option<f64>) -> String {
    match b {
        Some(b) if b > 0.0 => {
            if (b - b.round()).abs() < 0.05 { format!("{}", b.round() as i64) } else { format!("{b:.1}") }
        }
        _ => "–".into(),
    }
}

pub fn size(bytes: f64) -> String {
    if bytes <= 0.0 {
        return "–".into();
    }
    if bytes > 1e6 { format!("{:.1} MB", bytes / 1e6) } else { format!("{} KB", (bytes / 1e3).round() as i64) }
}

/// "/Users/name/Music/x" → "~/Music/x".
pub fn short_path(p: &str) -> String {
    let home = crate::server::home();
    let home = home.to_string_lossy();
    match p.strip_prefix(home.as_ref()) {
        Some(rest) if !home.is_empty() => format!("~{rest}"),
        _ => p.to_string(),
    }
}

#[repr(C)]
pub(crate) struct Tm {
    pub(crate) sec: i32,
    pub(crate) min: i32,
    pub(crate) hour: i32,
    pub(crate) mday: i32,
    pub(crate) mon: i32,
    pub(crate) year: i32,
    wday: i32,
    yday: i32,
    isdst: i32,
    /// Seconds east of UTC.
    pub(crate) gmtoff: i64,
    zone: *const i8,
}

unsafe extern "C" {
    fn localtime_r(time: *const i64, out: *mut Tm) -> *mut Tm;
}

/// Seconds since 1970 → the local date and time.
pub(crate) fn local(secs: i64) -> Tm {
    // SAFETY: Tm is plain old data (integers and a pointer); all zeros is a valid value.
    let mut tm: Tm = unsafe { std::mem::zeroed() };
    unsafe { localtime_r(&secs, &mut tm) };
    tm
}

/// Seconds since 1970 → "2026/12/15" (local).
pub fn date(secs: i64) -> String {
    if secs <= 0 {
        return "–".into();
    }
    let tm = local(secs);
    format!("{}/{:02}/{:02}", tm.year + 1900, tm.mon + 1, tm.mday)
}

/// Seconds since 1970 → "23:31" (local).
pub fn time(secs: i64) -> String {
    let tm = local(secs);
    format!("{:02}:{:02}", tm.hour, tm.min)
}

/// "2026-12-15T15:31:07.892198+00:00" → seconds since 1970.
pub fn parse_iso(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    let num = |a: usize, n: usize| -> Option<i64> { std::str::from_utf8(b.get(a..a + n)?).ok()?.parse().ok() };
    let (y, mo, d, h, mi, se) = (num(0, 4)?, num(5, 2)?, num(8, 2)?, num(11, 2)?, num(14, 2)?, num(17, 2)?);
    // days from civil (Howard Hinnant)
    let y2 = if mo <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let doy = (153 * (mo + if mo > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let mut secs = days * 86_400 + h * 3600 + mi * 60 + se;
    // the offset: Z, or ±HH:MM after the seconds (and any fraction)
    let rest = &s[19.min(s.len())..];
    let rest = rest.trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    if let Some(sign) = rest.chars().next().filter(|c| *c == '+' || *c == '-') {
        let off = rest[1..].replace(':', "");
        let (oh, om): (i64, i64) = (off.get(0..2)?.parse().ok()?, off.get(2..4).and_then(|m| m.parse().ok()).unwrap_or(0));
        let off = oh * 3600 + om * 60;
        secs -= if sign == '+' { off } else { -off };
    }
    Some(secs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_like_the_web_version() {
        assert_eq!(duration(330_000.0), "5:30");
        assert_eq!(duration(0.0), "–");
        assert_eq!(bpm(Some(128.02)), "128");
        assert_eq!(bpm(Some(127.5)), "127.5");
        assert_eq!(size(2_500_000.0), "2.5 MB");
        assert_eq!(parse_iso("1970-01-02T00:00:00+00:00"), Some(86_400));
        assert_eq!(parse_iso("2026-12-15T15:31:07.892198+00:00"), Some(1_797_348_667));
        assert_eq!(parse_iso("2026-12-15T23:31:07+08:00"), Some(1_797_348_667));
    }
}

/// A date and time, "2026/12/23 19:17".
pub fn date_time(secs: i64) -> String {
    if secs <= 0 {
        return "–".into();
    }
    format!("{} {}", date(secs), time(secs))
}
