use crate::utils::format_time;
use gtk::glib;

pub const HOUR: i64 = 3600;
pub const DAY: f64 = 86400.0;

pub fn hour_of(time: f64) -> i64 {
    (time as i64).div_euclid(HOUR)
}

pub fn day_of(time: f64) -> String {
    format_time(time, "%Y-%m-%d")
}

/// The start of a day, `later` days after the one of `time`. Days have 23 or
/// 25 hours when the clocks change.
pub fn midnight(time: f64, later: i32) -> f64 {
    let start = || {
        let day = glib::DateTime::from_unix_local(time as i64)
            .and_then(|at| {
                glib::DateTime::from_local(at.year(), at.month(), at.day_of_month(), 12, 0, 0.0)
            })
            .ok()?
            .add_days(later)
            .ok()?;
        glib::DateTime::from_local(day.year(), day.month(), day.day_of_month(), 0, 0, 0.0).ok()
    };
    start().map_or(time, |start| start.to_unix() as f64)
}

pub fn format_size(mut bytes: f64) -> String {
    for unit in ["B", "kB", "MB", "GB"] {
        if bytes < 999.5 {
            return if unit == "B" || unit == "kB" || bytes >= 99.95 {
                format!("{bytes:.0} {unit}")
            } else {
                format!("{bytes:.1} {unit}")
            };
        }
        bytes /= 1000.0;
    }
    format!("{bytes:.1} TB")
}

pub fn format_duration(seconds: f64) -> String {
    if seconds > 0.0 && seconds < 1.0 {
        return "under 1 s".into();
    }
    if seconds < 59.5 {
        return format!("{seconds:.0} s");
    }
    match (seconds / 60.0).round() as u64 {
        minutes @ ..60 => format!("{minutes} min"),
        minutes if minutes.is_multiple_of(60) => format!("{} h", minutes / 60),
        minutes => format!("{} h {} min", minutes / 60, minutes % 60),
    }
}

/// `today 14:05`, `yesterday 9:00`, `3 December, 14:05`.
pub fn format_moment(when: f64, now: f64) -> String {
    let clock = format_time(when, "%H:%M");
    let day = midnight(when, 0);
    if day == midnight(now, 0) {
        format!("today {clock}")
    } else if day == midnight(now, -1) {
        format!("yesterday {clock}")
    } else {
        format!("{}, {clock}", format_time(when, "%-d %B"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::now;

    #[test]
    fn formats() {
        assert_eq!(
            [0.0, 0.2, 59.4, 59.6, 3599.0, 7200.0, 7260.0].map(format_duration),
            [
                "0 s",
                "under 1 s",
                "59 s",
                "1 min",
                "1 h",
                "2 h",
                "2 h 1 min"
            ]
        );
        assert_eq!(
            [0.0, 999.7, 1.5e6, 99.97e6, 2.0e12].map(format_size),
            ["0 B", "1 kB", "1.5 MB", "100 MB", "2.0 TB"]
        );
        let noon = midnight(now(), 0) + 12.0 * HOUR as f64;
        assert_eq!(
            (
                format_moment(noon, noon + 60.0),
                format_moment(midnight(noon, -1), noon)
            ),
            ("today 12:00".into(), "yesterday 00:00".into())
        );
        assert!(format_moment(midnight(noon, -9), noon).ends_with(", 00:00"));
    }
}
