//! Small text formatters shared by the UI and the command line.

/// "71.1 GB", "409 MB", "0 B". Uses decimal units, like Steam does.
pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "kB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else if value >= 100.0 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// Unix seconds to (year, month, day, hour, minute) in UTC.
fn civil(unix: u64) -> (i64, u32, u32, u32, u32) {
    let days = (unix / 86_400) as i64;
    let secs = unix % 86_400;
    // Howard Hinnant's days-to-civil algorithm.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day, (secs / 3600) as u32, (secs % 3600 / 60) as u32)
}

/// "2026-12-08" (UTC).
pub fn date(unix: u64) -> String {
    let (y, m, d, _, _) = civil(unix);
    format!("{y:04}-{m:02}-{d:02}")
}

/// "today", "yesterday", "5 days ago", then the date.
pub fn ago(unix: u64, now: u64) -> String {
    if unix == 0 {
        return "never".to_owned();
    }
    match (now / 86_400).saturating_sub(unix / 86_400) {
        0 => "today".to_owned(),
        1 => "yesterday".to_owned(),
        days @ 2..=13 => format!("{days} days ago"),
        _ => date(unix),
    }
}

/// Play time: "45 min", "31 h".
pub fn play_time(minutes: u64) -> String {
    if minutes < 60 {
        format!("{minutes} min")
    } else {
        format!("{} h", (minutes + 30) / 60)
    }
}

/// "20261208-183705" (UTC): sortable, and safe as a folder name.
pub fn stamp(unix: u64) -> String {
    let (y, m, d, h, min) = civil(unix);
    format!("{y:04}{m:02}{d:02}-{h:02}{min:02}{:02}", unix % 60)
}

/// "1:05" or "12:40" for a running timer.
pub fn elapsed(seconds: u64) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// A length of time in its largest unit: "40 s", "3 min", "5 h", "12 days".
pub fn span(seconds: u64) -> String {
    match seconds {
        0..60 => format!("{seconds} s"),
        60..3_600 => format!("{} min", seconds / 60),
        3_600..172_800 => format!("{} h", seconds / 3_600),
        _ => format!("{} days", seconds / 86_400),
    }
}

/// "2026-12-08 18:37 UTC".
pub fn date_time(unix: u64) -> String {
    let (y, m, d, h, min) = civil(unix);
    format!("{y:04}-{m:02}-{d:02} {h:02}:{min:02} UTC")
}

/// "13 Dec 17:22 UTC": a moment, for reading rather than sorting.
pub fn when(unix: u64) -> String {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let (_, m, d, h, min) = civil(unix);
    let month = MONTHS.get(m.saturating_sub(1) as usize).copied().unwrap_or("");
    format!("{d} {month} {h:02}:{min:02} UTC")
}

/// 239.97 -> "240 Hz", 143.86 -> "143.86 Hz": whole numbers when the
/// rate is within rounding distance of one.
pub fn refresh(hz: f64) -> String {
    if (hz - hz.round()).abs() < 0.06 {
        format!("{hz:.0} Hz")
    } else {
        format!("{hz:.2} Hz")
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn relative_days_and_play_time() {
        let now = 20_000 * 86_400 + 3_600;
        assert_eq!(ago(0, now), "never");
        assert_eq!(ago(now - 600, now), "today");
        assert_eq!(ago(now - 86_400, now), "yesterday");
        assert_eq!(ago(now - 5 * 86_400, now), "5 days ago");
        assert_eq!(ago(now - 40 * 86_400, now), date(now - 40 * 86_400));
        assert_eq!(play_time(45), "45 min");
        assert_eq!(play_time(1860), "31 h");
    }

    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(size(0), "0 B");
        assert_eq!(size(999), "999 B");
        assert_eq!(size(1_500), "1.5 kB");
        assert_eq!(size(409_122_840), "409 MB");
        assert_eq!(size(71_088_487_154), "71.1 GB");
        assert_eq!(size(143_375_590_854), "143 GB");
        assert_eq!(size(u64::MAX), "18446744 TB");
    }

    #[test]
    fn dates() {
        assert_eq!(date(0), "1970-01-01");
        assert_eq!(date_time(951_782_399), "2000-02-28 23:59 UTC");
        assert_eq!(date(951_782_400), "2000-02-29");
        assert_eq!(date(1_709_251_200), "2024-03-01");
        assert_eq!(date_time(1_796_147_639), "2026-12-01 17:53 UTC");
    }

    #[test]
    fn stamps_and_timers() {
        assert_eq!(stamp(0), "19700101-000000");
        assert_eq!(stamp(1_796_147_639), "20261201-175359");
        assert_eq!(elapsed(5), "0:05");
        assert_eq!(elapsed(760), "12:40");
    }

    #[test]
    fn refresh_rates() {
        assert_eq!(refresh(239.97), "240 Hz");
        assert_eq!(refresh(60.0), "60 Hz");
        assert_eq!(refresh(59.95), "60 Hz");
        assert_eq!(refresh(143.86), "143.86 Hz");
    }
}
