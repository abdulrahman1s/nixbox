use std::time::{SystemTime, UNIX_EPOCH};

use gtk::glib;

pub fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |time| time.as_secs_f64())
}

/// A time as people here read it, such as `%d %b %Y`.
pub fn format_time(time: f64, format: &str) -> String {
    let shown = glib::DateTime::from_unix_local(time as i64).and_then(|time| time.format(format));
    shown.map_or(String::new(), Into::into)
}

/// `Today, 18:18` or `15 Dec, 12:16`.
pub fn format_day(moment: f64) -> String {
    format_day_at(moment, now())
}

fn format_day_at(moment: f64, now: f64) -> String {
    let local = |time: f64| glib::DateTime::from_unix_local(time as i64);
    let (Ok(then), Ok(today)) = (local(moment), local(now)) else {
        return String::new();
    };
    let same = |day: &glib::DateTime| day.ymd() == then.ymd();
    let format = if same(&today) {
        "Today, %H:%M"
    } else if today.add_days(-1).is_ok_and(|day| same(&day)) {
        "Yesterday, %H:%M"
    } else if then.year() == today.year() {
        "%-d %b, %H:%M"
    } else {
        "%-d %b %Y, %H:%M"
    };
    then.format(format).map_or(String::new(), Into::into)
}

pub fn format_age(since: f64) -> String {
    match ((now() - since) / 86400.0).floor() {
        ..1.0 => "today".into(),
        1.0 => "yesterday".into(),
        days => format!("{days} days ago"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days() {
        let now = glib::DateTime::from_local(2026, 1, 1, 12, 0, 0.0)
            .unwrap()
            .to_unix() as f64;
        assert_eq!(
            [3600.0, 86400.0, 3.0 * 86400.0].map(|ago| format_day_at(now - ago, now)),
            ["Today, 11:00", "Yesterday, 12:00", "29 Dec 2025, 12:00"]
        );
    }
}
