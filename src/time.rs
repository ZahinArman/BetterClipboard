//! Short, readable times.

use std::time::{SystemTime, UNIX_EPOCH};
use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};

/// Seconds since 1970.
pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// "now", "5 min", "3 h", "Tue", "18 Dec", "18 Dec 2025"
pub fn ago(time: i64) -> String {
    let seconds = now() - time;
    match seconds {
        ..60 => "now".into(),
        60..3600 => format!("{} min", seconds / 60),
        3600..86400 => format!("{} h", seconds / 3600),
        _ => {
            let (then, today) = (local(time), local(now()));
            const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
            const MONTHS: [&str; 12] =
                ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
            let month = MONTHS[(then.wMonth as usize + 11) % 12];
            if seconds < 6 * 86400 {
                DAYS[then.wDayOfWeek as usize % 7].into()
            } else if then.wYear == today.wYear {
                format!("{} {month}", then.wDay)
            } else {
                format!("{} {month} {}", then.wDay, then.wYear)
            }
        }
    }
}

/// The same, fitting after "copied".
pub fn copied(time: i64) -> String {
    let short = ago(time);
    match short.as_str() {
        "now" => "just now".into(),
        s if s.ends_with("min") || s.ends_with(" h") => format!("{s} ago"),
        s if s.len() == 3 => format!("on {s}"),
        _ => short,
    }
}

fn local(time: i64) -> SYSTEMTIME {
    let ticks = ((time + 11_644_473_600) * 10_000_000) as u64;
    let file = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        let _ = FileTimeToSystemTime(&file, &mut utc);
        let _ = SystemTimeToTzSpecificLocalTime(None, &utc, &mut local);
    }
    local
}
