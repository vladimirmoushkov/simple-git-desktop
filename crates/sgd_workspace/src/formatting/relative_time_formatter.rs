//! Port of `Formatting/RelativeTimeFormatter.cs`.
//!
//! Relative dates for rows ("3 months ago") and the absolute local date for their tooltips. The buckets match the
//! commit row's: under a minute, minutes, hours, days (under 30), months of 30 days, years of 365.
//!
//! Deviation: `absolute` has no culture argument. It writes the long date and short time as .NET's "f" format does in
//! en-US ("Saturday, March 14, 2026 3:09 PM"), because the app has no localisation yet and no ICU data.

use chrono::{DateTime, Local, TimeDelta, TimeZone};

/// C#: `RelativeTimeFormatter`.
pub struct RelativeTimeFormatter;

const NANOS_PER_SECOND: i128 = 1_000_000_000;
const NANOS_PER_MINUTE: i128 = 60 * NANOS_PER_SECOND;
const NANOS_PER_HOUR: i128 = 60 * NANOS_PER_MINUTE;
const NANOS_PER_DAY: i128 = 24 * NANOS_PER_HOUR;

fn nanos(age: TimeDelta) -> i128 {
    age.num_seconds() as i128 * NANOS_PER_SECOND + age.subsec_nanos() as i128
}

fn clamp(age: TimeDelta) -> TimeDelta {
    age.max(TimeDelta::zero())
}

impl RelativeTimeFormatter {
    /// "3 months ago" for `value` as of `now`.
    pub fn relative_at<Tz: TimeZone, Tz2: TimeZone>(value: &DateTime<Tz>, now: &DateTime<Tz2>) -> String {
        Self::relative(now.clone().signed_duration_since(value))
    }

    /// "just now", "1 minute ago", "5 minutes ago", "1 hour ago", ... A negative age (a date in the future) reads as
    /// "just now".
    pub fn relative(age: TimeDelta) -> String {
        let age = nanos(clamp(age));
        let plural = |value: i128, unit: &str| format!("{value} {unit}{} ago", if value == 1 { "" } else { "s" });
        if age < NANOS_PER_MINUTE {
            "just now".to_string()
        } else if age < NANOS_PER_HOUR {
            plural(age / NANOS_PER_MINUTE, "minute")
        } else if age < NANOS_PER_DAY {
            plural(age / NANOS_PER_HOUR, "hour")
        } else if age < 30 * NANOS_PER_DAY {
            plural(age / NANOS_PER_DAY, "day")
        } else if age < 365 * NANOS_PER_DAY {
            plural(age / (30 * NANOS_PER_DAY), "month")
        } else {
            plural(age / (365 * NANOS_PER_DAY), "year")
        }
    }

    /// The compact form for captions where space is short (the sync button's commits card): "just now", "12 min",
    /// "3 h", "5 d", "4 mo", "2 y", with the same buckets as `relative`.
    pub fn short(age: TimeDelta) -> String {
        let age = nanos(clamp(age));
        if age < NANOS_PER_MINUTE {
            "just now".to_string()
        } else if age < NANOS_PER_HOUR {
            format!("{} min", age / NANOS_PER_MINUTE)
        } else if age < NANOS_PER_DAY {
            format!("{} h", age / NANOS_PER_HOUR)
        } else if age < 30 * NANOS_PER_DAY {
            format!("{} d", age / NANOS_PER_DAY)
        } else if age < 365 * NANOS_PER_DAY {
            format!("{} mo", age / (30 * NANOS_PER_DAY))
        } else {
            format!("{} y", age / (365 * NANOS_PER_DAY))
        }
    }

    /// The long local date and short time, e.g. "Saturday, March 14, 2026 3:09 PM".
    pub fn absolute<Tz: TimeZone>(value: &DateTime<Tz>) -> String {
        Self::long_date(&value.with_timezone(&Local))
    }

    /// The same text for a date that is already in the zone to show.
    pub fn long_date<Tz: TimeZone>(local: &DateTime<Tz>) -> String
    where
        Tz::Offset: std::fmt::Display,
    {
        local.format("%A, %B %-d, %Y %-I:%M %p").to_string()
    }

    /// How long until `relative` can change for this age (for refresh scheduling).
    pub fn next_change(age: TimeDelta) -> TimeDelta {
        if age < TimeDelta::zero() {
            return -age;
        }
        let ticks = nanos(age);
        let remainder = |unit: i128| unit - ticks % unit;
        let left = if ticks < NANOS_PER_HOUR {
            remainder(NANOS_PER_MINUTE)
        } else if ticks < NANOS_PER_DAY {
            remainder(NANOS_PER_HOUR)
        } else {
            remainder(NANOS_PER_DAY)
        };
        TimeDelta::seconds((left / NANOS_PER_SECOND) as i64) + TimeDelta::nanoseconds((left % NANOS_PER_SECOND) as i64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{FixedOffset, Utc};

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 5, 12, 0, 0).unwrap()
    }

    // C#: FormattingTests.Relative_uses_the_commit_row_buckets.
    #[test]
    fn relative_uses_the_commit_row_buckets() {
        let day = 86_400;
        let cases: [(i64, &str); 13] = [
            (0, "just now"),
            (59, "just now"),
            (60, "1 minute ago"),
            (5 * 60 + 30, "5 minutes ago"),
            (3600, "1 hour ago"),
            (23 * 3600, "23 hours ago"),
            (day, "1 day ago"),
            (29 * day, "29 days ago"),
            (30 * day, "1 month ago"),
            (95 * day, "3 months ago"),
            (364 * day, "12 months ago"),
            (365 * day, "1 year ago"),
            (3 * 365 * day, "3 years ago"),
        ];
        for (seconds, expected) in cases {
            let value = now() - TimeDelta::seconds(seconds);
            assert_eq!(RelativeTimeFormatter::relative_at(&value, &now()), expected, "{seconds} s");
            // Identical to the commit row's formatter.
            assert_eq!(
                crate::workflow::CommitItem::relative(now() - value),
                RelativeTimeFormatter::relative_at(&value, &now())
            );
        }
    }

    #[test]
    fn future_dates_read_as_just_now() {
        let future = now() + TimeDelta::hours(2);
        assert_eq!(RelativeTimeFormatter::relative_at(&future, &now()), "just now");
    }

    // Not in the C# tests: the compact form, with the same buckets.
    #[test]
    fn the_short_form_uses_the_same_buckets() {
        let cases: [(i64, &str); 7] = [
            (30, "just now"),
            (12 * 60, "12 min"),
            (3 * 3600, "3 h"),
            (5 * 86_400, "5 d"),
            (4 * 30 * 86_400, "4 mo"),
            (2 * 365 * 86_400, "2 y"),
            (-5, "just now"),
        ];
        for (seconds, expected) in cases {
            assert_eq!(RelativeTimeFormatter::short(TimeDelta::seconds(seconds)), expected);
        }
    }

    // C#: Absolute_is_the_long_local_date_in_the_culture. The date is checked in a fixed zone, the local one only for
    // its year.
    #[test]
    fn absolute_is_the_long_local_date() {
        let value = Utc.with_ymd_and_hms(2026, 3, 14, 15, 9, 0).unwrap();
        let utc = FixedOffset::east_opt(0).unwrap();
        assert_eq!(RelativeTimeFormatter::long_date(&value.with_timezone(&utc)), "Saturday, March 14, 2026 3:09 PM");
        assert!(RelativeTimeFormatter::absolute(&value).contains("2026"));
    }

    #[test]
    fn next_change_is_the_end_of_the_current_bucket() {
        assert_eq!(RelativeTimeFormatter::next_change(TimeDelta::seconds(40)), TimeDelta::seconds(20));
        assert_eq!(RelativeTimeFormatter::next_change(TimeDelta::minutes(90)), TimeDelta::minutes(30));
        assert_eq!(RelativeTimeFormatter::next_change(TimeDelta::seconds(-7)), TimeDelta::seconds(7));
    }
}
