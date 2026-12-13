//! Port of `Settings/ReleaseVersion.cs`.
//!
//! A semantic version (`MAJOR.MINOR.PATCH`, an optional `-pre.release`, build metadata after `+` ignored), as release
//! tags (`v0.35.0`) and the app's own version are written. Ordered as Semantic Versioning 2.0 orders them: a
//! pre-release comes before its release.
//!
//! Deviation: C# reads the running version from the entry assembly (`ReleaseVersion.Running`); a library crate cannot
//! see the binary's version, so `sgd_app` parses its own `CARGO_PKG_VERSION` and hands it to `UpdateCheck::new`.

use std::cmp::Ordering;
use std::fmt;

/// C#: `ReleaseVersion`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseVersion {
    pub major: i32,
    pub minor: i32,
    pub patch: i32,
    pub pre_release: Option<String>,
}

impl ReleaseVersion {
    pub fn new(major: i32, minor: i32, patch: i32, pre_release: Option<&str>) -> Self {
        Self { major, minor, patch, pre_release: pre_release.map(str::to_string) }
    }

    pub fn is_pre_release(&self) -> bool {
        self.pre_release.is_some()
    }

    /// Parses `0.35.0`, `v0.35.0`, `0.35.0-beta.1` and `0.35.0+4e5c8b6`; `None` for anything else (two or four
    /// parts, letters in a number, an empty pre-release part, leading zeros).
    pub fn parse(text: &str) -> Option<ReleaseVersion> {
        let mut value = text.trim();
        if value.is_empty() {
            return None;
        }
        if value.starts_with(['v', 'V']) {
            value = &value[1..];
        }
        if let Some(plus) = value.find('+') {
            if !Self::identifiers(&value[plus + 1..], false) {
                return None;
            }
            value = &value[..plus];
        }
        let mut pre_release = None;
        if let Some(dash) = value.find('-') {
            let pre = &value[dash + 1..];
            if !Self::identifiers(pre, true) {
                return None;
            }
            pre_release = Some(pre.to_string());
            value = &value[..dash];
        }
        let parts: Vec<&str> = value.split('.').collect();
        if parts.len() != 3 {
            return None;
        }
        Some(ReleaseVersion {
            major: Self::number(parts[0])?,
            minor: Self::number(parts[1])?,
            patch: Self::number(parts[2])?,
            pre_release,
        })
    }

    fn number(text: &str) -> Option<i32> {
        if text.is_empty()
            || !text.bytes().all(|byte| byte.is_ascii_digit())
            || (text.len() > 1 && text.starts_with('0'))
        {
            return None;
        }
        text.parse().ok()
    }

    /// Dot-separated, non-empty identifiers of ASCII letters, digits and hyphens (numeric ones without leading
    /// zeros when `numeric_rules`).
    fn identifiers(text: &str, numeric_rules: bool) -> bool {
        !text.is_empty()
            && text.split('.').all(|part| {
                !part.is_empty()
                    && part.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
                    && (!numeric_rules
                        || !part.bytes().all(|byte| byte.is_ascii_digit())
                        || part.len() == 1
                        || !part.starts_with('0'))
            })
    }
}

impl Ord for ReleaseVersion {
    fn cmp(&self, other: &Self) -> Ordering {
        let core = (self.major, self.minor, self.patch).cmp(&(other.major, other.minor, other.patch));
        if core != Ordering::Equal {
            return core;
        }
        let (left, right) = match (&self.pre_release, &other.pre_release) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Greater,
            (Some(_), None) => return Ordering::Less,
            (Some(left), Some(right)) => (left, right),
        };
        let left: Vec<&str> = left.split('.').collect();
        let right: Vec<&str> = right.split('.').collect();
        for (a, b) in left.iter().zip(right.iter()) {
            // A number that does not fit a long counts as text, as in C#.
            let number =
                |part: &str| part.bytes().all(|byte| byte.is_ascii_digit()).then(|| part.parse::<i64>().ok()).flatten();
            let order = match (number(a), number(b)) {
                (Some(a), Some(b)) => a.cmp(&b),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => a.cmp(b),
            };
            if order != Ordering::Equal {
                return order;
            }
        }
        left.len().cmp(&right.len())
    }
}

impl PartialOrd for ReleaseVersion {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for ReleaseVersion {
    /// "0.35.0" or "0.35.0-beta.1" (no "v", no build metadata).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if let Some(pre) = &self.pre_release {
            write!(f, "-{pre}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(text: &str) -> ReleaseVersion {
        ReleaseVersion::parse(text).unwrap_or_else(|| panic!("{text} should parse"))
    }

    // C#: ReleaseVersionTests.Newer_versions_compare_greater
    #[test]
    fn newer_versions_compare_greater() {
        for (newer, older) in [
            ("0.35.0", "0.34.0"),
            ("v0.35.0", "0.34.9"),
            ("0.34.1", "0.34.0"),
            ("1.0.0", "0.99.99"),
            ("0.10.0", "0.9.0"),
            ("0.35.0", "0.35.0-beta.1"),
            ("0.35.0-beta.2", "0.35.0-beta.1"),
            ("0.35.0-beta.10", "0.35.0-beta.9"),
            ("0.35.0-beta", "0.35.0-alpha"),
            ("0.35.0-rc.1", "0.35.0-1"),
            ("0.35.0-beta.1.1", "0.35.0-beta.1"),
            ("1.0.0-rc.1.build.1", "1.0.0-rc.1"),
            ("1.0.0-rc.1.build.10", "1.0.0-rc.1.build.2"),
            ("1.0.0-rc.2", "1.0.0-rc.1.build.10"),
        ] {
            let (high, low) = (version(newer), version(older));
            assert!(high > low, "{newer} > {older}");
            assert!(!(low > high), "{older} > {newer}");
            assert_eq!((high.cmp(&low), low.cmp(&high)), (Ordering::Greater, Ordering::Less));
        }
    }

    // C#: ReleaseVersionTests.Equal_versions_are_equal
    #[test]
    fn equal_versions_are_equal() {
        for (left, right) in [
            ("0.34.0", "0.34.0"),
            ("v0.34.0", "0.34.0"),
            ("V0.34.0", "0.34.0+4e5c8b6"),
            ("0.34.0+build.7", "0.34.0+other"),
        ] {
            let (a, b) = (version(left), version(right));
            assert_eq!(a.cmp(&b), Ordering::Equal);
            assert!(!(a > b) && !(b > a));
            assert_eq!(a, b);
        }
    }

    // C#: ReleaseVersionTests.Garbage_is_not_a_version
    #[test]
    fn garbage_is_not_a_version() {
        for text in [
            "",
            "   ",
            "latest",
            "v",
            "1",
            "1.2",
            "1.2.3.4",
            "1.2.x",
            "01.2.3",
            "1.2.3-",
            "1.2.3-beta..1",
            "1.2.3-01",
            "1.2.3+",
            "1.2.3-beta_1",
            "-1.2.3",
            "1.2.99999999999",
            "release-0.35.0",
            "<script>",
        ] {
            assert_eq!(ReleaseVersion::parse(text), None, "{text:?}");
        }
    }

    // C#: ReleaseVersionTests.Parts_and_text_round_trip_without_v_or_build_metadata
    #[test]
    fn parts_and_text_round_trip_without_v_or_build_metadata() {
        assert_eq!(version("v0.35.0-beta.1+abc"), ReleaseVersion::new(0, 35, 0, Some("beta.1")));
        assert_eq!(version("v0.35.0-beta.1+abc").to_string(), "0.35.0-beta.1");
        assert_eq!(version("0.34.0+4e5c8b6").to_string(), "0.34.0");
        assert!(version("0.35.0-rc.1").is_pre_release());
        assert!(!version("0.35.0").is_pre_release());
    }

    #[test]
    fn a_pre_release_number_too_large_for_a_long_compares_as_text() {
        assert!(version("1.0.0-99999999999999999999") < version("1.0.0-a"));
        assert!(version("1.0.0-99999999999999999999") > version("1.0.0-1"));
    }
}
