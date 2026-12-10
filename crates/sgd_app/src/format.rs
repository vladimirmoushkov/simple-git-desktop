//! Relative and absolute dates for commit rows, with the buckets of `Workspace/Formatting/RelativeTimeFormatter`.

use chrono::{DateTime, Local, Utc};

/// "3 hours ago", "just now", "2 months ago" (under a minute, minutes, hours, days (under 30), months of 30 days,
/// years of 365).
pub fn relative(age: chrono::Duration) -> String {
    let age = age.max(chrono::Duration::zero());
    let plural = |value: i64, unit: &str| format!("{value} {unit}{} ago", if value == 1 { "" } else { "s" });
    if age.num_minutes() < 1 {
        "just now".to_string()
    } else if age.num_hours() < 1 {
        plural(age.num_minutes(), "minute")
    } else if age.num_days() < 1 {
        plural(age.num_hours(), "hour")
    } else if age.num_days() < 30 {
        plural(age.num_days(), "day")
    } else if age.num_days() < 365 {
        plural(age.num_days() / 30, "month")
    } else {
        plural(age.num_days() / 365, "year")
    }
}

/// `(relative, absolute)` for Git's `%aI` date; the text itself twice when it cannot be parsed.
pub fn dates(iso: &str, now: DateTime<Utc>) -> (String, String) {
    match DateTime::parse_from_rfc3339(iso) {
        Ok(date) => {
            let local = date.with_timezone(&Local);
            (relative(now.signed_duration_since(date)), local.format("%A, %-d %B %Y %H:%M").to_string())
        }
        Err(_) => (iso.to_string(), iso.to_string()),
    }
}
