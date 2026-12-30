//! Progress of long Git operations. Port of `GitProgress.cs`: the `GitProgress` record (here [`Progress`]), Git's
//! progress line parser and the tracker that decides, phase by phase, whether a cancellation may still stop Git.

/// Progress of a long Git operation (C#: `GitProgress`). `phase` is Git's own phase name ("Receiving objects",
/// "Writing objects", "Updating files", ...; a "remote: " prefix marks the remote's phases, see `is_remote`) or one of
/// this library's: [`Progress::WAITING`] (for another write to the same repository), [`Progress::CONNECTING`] (before
/// Git reports anything), [`Progress::FINISHING`] (local updates after the transfer), [`Progress::SIGNING`]. `can_cancel` is false once the
/// operation has reached a step that must run to completion; the UI shows "Finishing..." instead of a Cancel button,
/// and a cancellation request is ignored (the operation completes normally).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progress {
    pub phase: String,
    pub percent: Option<i32>,
    pub completed: Option<i64>,
    pub total: Option<i64>,
    pub can_cancel: bool,
    pub is_remote: bool,
    /// The diagnostic line that was not a progress line (Git's own message).
    pub detail: Option<String>,
}

impl Progress {
    pub const WAITING: &'static str = "Waiting";
    pub const CONNECTING: &'static str = "Connecting";
    pub const FINISHING: &'static str = "Finishing";
    /// The person's own signing program runs, and may be asking them something. It can be cancelled then, in an operation
    /// that cannot be otherwise.
    pub const SIGNING: &'static str = "Waiting for your signing program";

    /// Git LFS files come from the server, before anything is changed. `detail` has the megabytes.
    pub const LARGE_FILES: &'static str = "Downloading large files";
    /// They go to the server before a push. `detail` as above. The phase goes on with " to <host>" where only the repository's
    /// `.lfsconfig` names that server.
    pub const UPLOADING_LARGE_FILES: &'static str = "Uploading large files";
    /// Their contents are copied into the store on this computer, before anything is changed. `detail` as above.
    pub const STORING_LARGE_FILES: &'static str = "Storing large files";

    /// A report with a phase only (C#: `new GitProgress(phase, null, null, null, canCancel)`).
    pub fn phase(phase: &str, can_cancel: bool) -> Progress {
        Progress {
            phase: phase.to_string(),
            percent: None,
            completed: None,
            total: None,
            can_cancel,
            is_remote: false,
            detail: None,
        }
    }
}

/// One parsed progress line (C#: the tuple `GitProgressParser.Parse` returns).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedProgress {
    pub phase: String,
    pub percent: Option<i32>,
    pub completed: Option<i64>,
    pub total: Option<i64>,
    pub remote: bool,
    pub done: bool,
}

/// Parses Git's progress output ("Phase:  45% (450/1000), 1.20 MiB | 2.00 MiB/s" or "Phase: 1234").
/// C#: `GitProgressParser.Parse`, the regex
/// `^(?<remote>remote: )?(?<phase>[A-Z][A-Za-z ]+?):\s+(?:(?<percent>\d{1,3})% \((?<done>\d+)/(?<total>\d+)\)|(?<done>\d+))(?:,|\s|$)`.
pub(crate) fn parse_progress(line: &str) -> Option<ParsedProgress> {
    let (remote, rest) = match line.strip_prefix("remote: ") {
        Some(rest) => (true, rest),
        None => (false, line),
    };
    // The phase: an upper-case letter then letters and spaces up to the first colon (the lazy quantifier can only stop
    // at a colon, which is not in the class).
    let first = rest.chars().next()?;
    if !first.is_ascii_uppercase() {
        return None;
    }
    let colon = rest.find(|c: char| !(c.is_ascii_alphabetic() || c == ' '))?;
    if colon < 2 || !rest[colon..].starts_with(':') {
        return None;
    }
    let phase = &rest[..colon];
    let after = &rest[colon + 1..];
    let numbers = after.trim_start_matches(char::is_whitespace);
    if numbers.len() == after.len() {
        return None; // `\s+` needs at least one space
    }
    let done = line.ends_with(", done.") || line.ends_with(" done.");
    let build = |percent: Option<i32>, completed: i64, total: Option<i64>| ParsedProgress {
        phase: phase.to_string(),
        percent,
        completed: Some(completed),
        total,
        remote,
        done,
    };
    if let Some((percent, completed, total, tail)) = percent_form(numbers)
        && ends_field(tail)
    {
        return Some(build(Some(percent), completed, Some(total)));
    }
    let digits = numbers.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0 && ends_field(&numbers[digits..]) {
        return Some(build(None, numbers[..digits].parse().ok()?, None));
    }
    None
}

/// `(\d{1,3})% \((\d+)/(\d+)\)`: the percent, the two counts and the text after the closing parenthesis.
fn percent_form(text: &str) -> Option<(i32, i64, i64, &str)> {
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    // `\d{1,3}` backtracks to fewer digits, but a digit would then have to follow, so only the whole run can match.
    if !(1..=3).contains(&digits) {
        return None;
    }
    let rest = text[digits..].strip_prefix("% (")?;
    let completed_digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let rest_after = rest[completed_digits..].strip_prefix('/')?;
    if completed_digits == 0 {
        return None;
    }
    let total_digits = rest_after.bytes().take_while(u8::is_ascii_digit).count();
    let tail = rest_after[total_digits..].strip_prefix(')')?;
    if total_digits == 0 {
        return None;
    }
    Some((
        text[..digits].parse().ok()?,
        rest[..completed_digits].parse().ok()?,
        rest_after[..total_digits].parse().ok()?,
        tail,
    ))
}

/// `(?:,|\s|$)`.
fn ends_field(tail: &str) -> bool {
    tail.chars().next().is_none_or(|c| c == ',' || c.is_whitespace())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(line: &str) -> (String, Option<i32>, Option<i64>, Option<i64>, bool, bool) {
        let p = parse_progress(line).unwrap_or_else(|| panic!("not a progress line: {line}"));
        (p.phase, p.percent, p.completed, p.total, p.remote, p.done)
    }

    #[test]
    fn progress_lines_are_parsed() {
        let s = |t: &str| t.to_string();
        assert_eq!(
            parsed("Receiving objects:  45% (450/1000), 1.20 MiB | 2.00 MiB/s"),
            (s("Receiving objects"), Some(45), Some(450), Some(1000), false, false)
        );
        assert_eq!(
            parsed("Receiving objects: 100% (1000/1000), 2.40 MiB | 3.00 MiB/s, done."),
            (s("Receiving objects"), Some(100), Some(1000), Some(1000), false, true)
        );
        assert_eq!(
            parsed("remote: Counting objects: 100% (5/5), done."),
            (s("Counting objects"), Some(100), Some(5), Some(5), true, true)
        );
        assert_eq!(
            parsed("Enumerating objects: 1234"),
            (s("Enumerating objects"), None, Some(1234), None, false, false)
        );
        assert_eq!(
            parsed("Updating files:  12% (12/100)"),
            (s("Updating files"), Some(12), Some(12), Some(100), false, false)
        );
        assert!(parse_progress("fatal: unable to access 'https://example.invalid/': Could not resolve host").is_none());
        assert!(parse_progress("From C:/remote").is_none());
    }

    #[test]
    fn lines_that_only_look_like_progress_are_not() {
        for line in [
            "",
            "remote:",
            "receiving objects: 5",                   // the phase starts upper case
            "X: 5",                                   // at least two letters
            "Phase:5",                                // a space after the colon
            "Phase: 45% 450/1000",                    // the percent form needs its parentheses
            "Phase: 1000% (1/2)",                     // at most three digits
            "Phase: 12abc",                           // the number must end at a comma or a space
            "Phase 2: 5",                             // digits are not part of a phase
            "error: Phase: 5 is not a progress line", // the prefix is not "remote: "
        ] {
            assert!(parse_progress(line).is_none(), "{line}");
        }
        assert!(parse_progress("Phase: 5, and more").is_some());
        assert!(parse_progress("Phase: 5 and more").is_some());
    }
}
