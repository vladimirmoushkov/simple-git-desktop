//! Progress of long Git operations. Port of `GitProgress.cs`: the `GitProgress` record (here [`Progress`]), Git's
//! progress line parser and the tracker that decides, phase by phase, whether a cancellation may still stop Git.

use std::sync::Mutex;
use std::sync::mpsc::Sender;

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

/// The long operations whose cancellation rules differ (C#: `TrackedOperation`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TrackedOperation {
    /// Cancellable until the remote has sent the whole pack, the received pack is complete or ref updates are reported.
    Fetch,
    /// Fetch rules, then the merge or checkout runs to completion.
    Pull,
    /// Cancellable until every object is written; then the remote decides and local tracking refs update.
    Push,
    /// The transfer to a private folder is cancellable throughout. The final checkout is a separate local write.
    Clone,
    /// switch, merge, worktree add and other local writes: never cancellable once started.
    Local,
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

/// Parses Git's progress output (progress.c: "Phase:  45% (450/1000), 1.20 MiB | 2.00 MiB/s" or "Phase: 1234").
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

/// Tracks phase and cancellability from Git's diagnostic lines (C#: `ProgressTracker`). A phase change and a
/// cancellation decision are made under one lock, so a request either stops Git while it is still cancellable or is
/// ignored. Reports go through a channel, in the order they were made, to whoever calls the sink (the thread that runs
/// the operation); none is lost or reordered, and the sink is never called with the lock held.
pub(crate) struct ProgressTracker {
    operation: TrackedOperation,
    sink: Option<Mutex<Sender<Progress>>>,
    state: Mutex<State>,
}

struct State {
    can_cancel: bool,
    phase: String,
}

impl ProgressTracker {
    pub fn new(operation: TrackedOperation, sink: Option<Sender<Progress>>) -> ProgressTracker {
        ProgressTracker {
            operation,
            sink: sink.map(Mutex::new),
            state: Mutex::new(State {
                can_cancel: operation != TrackedOperation::Local,
                phase: if operation == TrackedOperation::Local { Progress::FINISHING } else { Progress::CONNECTING }
                    .to_string(),
            }),
        }
    }

    fn report(&self, progress: Progress) {
        if let Some(sink) = &self.sink {
            let _ = sink.lock().unwrap().send(progress);
        }
    }

    #[cfg(test)]
    pub fn can_cancel(&self) -> bool {
        self.state.lock().unwrap().can_cancel
    }

    /// C#: `Start`.
    pub fn start(&self) {
        let state = self.state.lock().unwrap();
        self.report(Progress::phase(&state.phase, state.can_cancel));
    }

    /// Feeds one line (split at CR or LF). Returns true when it was a progress line (not an error message).
    /// C#: `Observe`.
    pub fn observe(&self, line: &str) -> bool {
        let parsed = parse_progress(line);
        let mut state = self.state.lock().unwrap();
        if state.can_cancel && self.ends_cancellable_work(line, parsed.as_ref()) {
            state.can_cancel = false;
        }
        let report = match &parsed {
            Some(value) => {
                state.phase = value.phase.clone();
                Progress {
                    phase: if value.remote { format!("remote: {}", value.phase) } else { value.phase.clone() },
                    percent: value.percent,
                    completed: value.completed,
                    total: value.total,
                    can_cancel: state.can_cancel,
                    is_remote: value.remote,
                    detail: None,
                }
            }
            None => {
                if !state.can_cancel {
                    state.phase = Progress::FINISHING.to_string();
                }
                Progress {
                    detail: Some(line.to_string()),
                    ..Progress::phase(
                        if state.can_cancel { &state.phase } else { Progress::FINISHING },
                        state.can_cancel,
                    )
                }
            }
        };
        self.report(report);
        drop(state);
        parsed.is_some() || line.starts_with("remote: ") && line.trim_end().ends_with("done.")
    }

    /// A cancellation request. Under the lock that orders it with `observe`: when the operation can still be
    /// cancelled, `stop` runs (it must only start the stop, not wait for it) and the result is true; otherwise
    /// "Finishing" is reported and the request is ignored. (C#: the callback registered on the token in `RunTrackedAsync`.)
    pub fn request_cancel(&self, stop: impl FnOnce()) -> bool {
        let state = self.state.lock().unwrap();
        if !state.can_cancel {
            self.report(Progress::phase(Progress::FINISHING, false));
            return false;
        }
        stop();
        true
    }

    fn ends_cancellable_work(&self, line: &str, parsed: Option<&ParsedProgress>) -> bool {
        match self.operation {
            TrackedOperation::Clone => false,
            TrackedOperation::Push => {
                // Every object is on its way to the remote, or the remote has answered: let it finish.
                parsed.is_some_and(|p| p.phase == "Writing objects" && !p.remote && (p.done || p.percent == Some(100)))
                    || line.starts_with("To ")
                    || line.starts_with("Total ")
            }
            _ => {
                // The pack is complete (only local work remains) or reference updates are being reported. "remote: Total"
                // comes after the remote's last pack byte; Git 2.56 with --atomic prints "From" and the reference lines
                // only after the reference transaction, so for a small pack (no delayed local progress) it is the last
                // line before Git locks the references.
                line.starts_with("remote: Total ")
                    || parsed.is_some_and(|p| {
                        !p.remote
                            && (matches!(p.phase.as_str(), "Receiving objects" | "Unpacking objects")
                                && (p.done || p.percent == Some(100))
                                || matches!(
                                    p.phase.as_str(),
                                    "Resolving deltas"
                                        | "Checking connectivity"
                                        | "Updating files"
                                        | "Checking out files"
                                ))
                    })
                    || ["From ", "Auto packing", "Updating ", "Fast-forward", " * ", "   ", " + ", " - ", " t ", " ! "]
                        .iter()
                        .any(|prefix| line.starts_with(prefix))
            }
        }
    }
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

    fn collect(operation: TrackedOperation) -> (ProgressTracker, std::sync::mpsc::Receiver<Progress>) {
        let (sender, receiver) = std::sync::mpsc::channel();
        (ProgressTracker::new(operation, Some(sender)), receiver)
    }

    #[test]
    fn a_fetch_stays_cancellable_until_the_pack_is_complete() {
        let (tracker, receiver) = collect(TrackedOperation::Fetch);
        tracker.start();
        assert!(tracker.observe("remote: Counting objects: 100% (5/5), done."));
        assert!(tracker.observe("Receiving objects:  50% (5/10), 1 MiB | 1 MiB/s"));
        assert!(tracker.can_cancel());
        assert!(tracker.observe("Receiving objects: 100% (10/10), 2 MiB | 1 MiB/s, done."));
        assert!(!tracker.can_cancel());
        let reports: Vec<Progress> = receiver.try_iter().collect();
        assert_eq!(reports[0], Progress::phase(Progress::CONNECTING, true));
        assert!(reports[1].is_remote && reports[1].phase == "remote: Counting objects" && reports[1].can_cancel);
        assert!(reports[2].can_cancel && reports[2].percent == Some(50));
        assert!(!reports[3].can_cancel);
    }

    #[test]
    fn git_2_56_atomic_fetch_ends_the_cancellable_phase_at_remote_total() {
        let (tracker, _receiver) = collect(TrackedOperation::Fetch);
        assert!(tracker.observe("remote: Enumerating objects: 5, done."));
        assert!(tracker.can_cancel());
        assert!(!tracker.observe("remote: Total 3 (delta 0), reused 0 (delta 0), pack-reused 0 (from 0)"));
        assert!(!tracker.can_cancel());
    }

    #[test]
    fn a_push_ends_when_every_object_is_written() {
        let (tracker, receiver) = collect(TrackedOperation::Push);
        tracker.observe("Writing objects:  40% (4/10), 1 MiB | 1 MiB/s");
        assert!(tracker.can_cancel());
        tracker.observe("Writing objects: 100% (10/10), 2 MiB | 1 MiB/s, done.");
        assert!(!tracker.can_cancel());
        assert!(!receiver.try_iter().last().unwrap().can_cancel);
        let (tracker, _) = collect(TrackedOperation::Push);
        tracker.observe("To ../remote.git");
        assert!(!tracker.can_cancel());
    }

    #[test]
    fn a_clone_transfer_is_always_cancellable_and_a_local_write_never() {
        let (clone, _) = collect(TrackedOperation::Clone);
        clone.observe("Receiving objects: 100% (10/10), done.");
        assert!(clone.can_cancel());
        let (local, receiver) = collect(TrackedOperation::Local);
        local.start();
        assert!(!local.can_cancel());
        assert_eq!(receiver.try_recv().unwrap(), Progress::phase(Progress::FINISHING, false));
    }

    #[test]
    fn a_cancel_request_is_decided_under_the_phase_lock() {
        let (tracker, receiver) = collect(TrackedOperation::Fetch);
        let mut stopped = false;
        assert!(tracker.request_cancel(|| stopped = true));
        assert!(stopped);
        tracker.observe("From ../remote");
        let mut again = false;
        assert!(!tracker.request_cancel(|| again = true));
        assert!(!again);
        assert_eq!(receiver.try_iter().last().unwrap(), Progress::phase(Progress::FINISHING, false));
    }

    #[test]
    fn messages_that_are_not_progress_are_kept_as_detail() {
        let (tracker, receiver) = collect(TrackedOperation::Fetch);
        assert!(!tracker.observe("fatal: the remote end hung up unexpectedly"));
        let report = receiver.try_recv().unwrap();
        assert_eq!(report.detail.as_deref(), Some("fatal: the remote end hung up unexpectedly"));
        assert_eq!(report.phase, Progress::CONNECTING);
        assert!(tracker.observe("remote: Resolving deltas: 100% (1/1), done."));
    }
}
