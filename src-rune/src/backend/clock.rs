//! Local time as Python's time.strftime / datetime.now().strftime wrote it (trash log entries,
//! backup folder names).

use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// time.strftime("%Y-%m-%dT%H:%M:%S%z"): "2026-12-26T10:15:00+0800".
pub fn log_stamp() -> String {
    let t = crate::fmt::local(now_secs());
    let sign = if t.gmtoff < 0 { '-' } else { '+' };
    let off = t.gmtoff.abs();
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}{sign}{:02}{:02}", t.year + 1900, t.mon + 1, t.mday, t.hour, t.min, t.sec, off / 3600, off % 3600 / 60)
}

/// datetime.now().strftime("%Y-%m-%d %H%M%S"): "2026-12-26 101500".
pub fn folder_stamp() -> String {
    let t = crate::fmt::local(now_secs());
    format!("{:04}-{:02}-{:02} {:02}{:02}{:02}", t.year + 1900, t.mon + 1, t.mday, t.hour, t.min, t.sec)
}
