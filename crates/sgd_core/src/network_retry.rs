//! A server that limits requests answers with 429 and may say when to come back (`Retry-After`). With `http.maxRetries` Git
//! asks its first question again then, and so does the engine (what Git does: artifacts/nogit/design/http-retry-behaviour.md).
//!
//! Only the first question of a connection is repeated: the GET for the references, which changes nothing on the server. What
//! is sent after it, a pack above all, never is. libgit2 says so itself: the text of its error has an addition of ours
//! ([`ADDITION`], patch 52) for a 429 to that question and for nothing else, with what the server said. The addition is cut
//! off before anybody sees the text.
//!
//! The whole operation begins again ([`repeating`]), so nothing is open, locked or half made during the wait: a clone has
//! removed its folder, and another write to the repository goes ahead. Cancel ends the wait.

use crate::Git;
use crate::cancel::Cancel;
use crate::config_value::{Choose, Setting};
use crate::progress::Progress;
use anyhow::Result;
use std::cell::Cell;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// What libgit2 says of a status it does not expect, on Linux and macOS, and on Windows.
const TURNED_AWAY: [&str; 2] = ["unexpected http status code: 429", "request failed with status code: 429"];
/// What patch 52 puts behind it for the first question. The server's own text follows, at most 64 printable characters.
const ADDITION: &str = " [first question; Retry-After: ";

/// After this many tries at once the next ones are a second apart (Git: none, some thousand requests a second).
const TRIES_AT_ONCE: u32 = 3;

/// `http.maxRetries`, `http.retryAfter` and `http.maxRetryTime`, in seconds, as Git reads them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Retries {
    /// How often the question is asked in all; 0: once, as without the setting; below 0: without an end.
    tries: i32,
    /// The wait where the server names none; below 0: none is made up, and the answer stands.
    after: i32,
    longest: i32,
}

impl Default for Retries {
    fn default() -> Retries {
        Retries { tries: 0, after: 0, longest: 300 }
    }
}

impl Retries {
    /// `of` gives the values of `http.<key>` that count for the address, in order. A variable of the environment goes first; one
    /// that is no number does not count (Git warns), while a setting that is none stops the operation, whatever the variable says.
    pub(crate) fn read(git: &Git, of: impl Fn(&str) -> Result<Vec<Setting>>) -> Result<Retries> {
        let usual = Retries::default();
        let one = |key: &str, variable: &str, usual: i32| -> Result<i32> {
            let mut value = usual;
            for setting in of(key)? {
                value = setting.number().refused()?;
            }
            let Some(text) = git.variable_os(variable) else { return Ok(value) };
            Ok(text.to_str().and_then(number_of_a_variable).unwrap_or_else(|| {
                log::warn!("{variable} is no number and does not count");
                value
            }))
        };
        Ok(Retries {
            tries: one("maxRetries", "GIT_HTTP_MAX_RETRIES", usual.tries)?,
            after: one("retryAfter", "GIT_HTTP_RETRY_AFTER", usual.after)?,
            longest: one("maxRetryTime", "GIT_HTTP_MAX_RETRY_TIME", usual.longest)?,
        })
    }

    /// What follows a 429 to the first question, which was asked for the `tried`-th time; `server` is what the server said.
    fn next(&self, tried: u32, server: &str, now: SystemTime) -> Next {
        if self.tries == 0 {
            return Next::Stop;
        }
        let named = seconds_named(server, now);
        let wait = named.unwrap_or(self.after.into());
        if u32::try_from(self.tries).is_ok_and(|tries| tried >= tries) {
            Next::Enough(named)
        } else if wait < 0 {
            Next::Stop
        } else if wait > self.longest.into() {
            Next::TooLong { wait, longest: self.longest, by_the_server: named.is_some() }
        } else {
            let pause = u64::from(tried >= TRIES_AT_ONCE && self.longest > 0);
            let seconds = u64::try_from(wait).unwrap_or(0).max(pause);
            Next::Wait(ComeBack {
                seconds,
                by_the_server: named.is_some(),
                attempt: tried.saturating_add(1),
                tries: u32::try_from(self.tries).ok(),
            })
        }
    }

    /// The error of a connection to `address`; `None` when it is about something else than a 429 to the first question. Within
    /// [`repeating`] it can be a [`ComeBack`], which is handled there.
    pub(crate) fn error_of(&self, message: &str, address: &str) -> Option<anyhow::Error> {
        let (said, server) = first_question(message)?;
        let failed = |text: String| {
            let text = crate::config_value::without_sign_in(&text);
            crate::process::git_error(format!("fatal: unable to access '{address}': {text}"), 128)
        };
        let Some(tried) = TRIED.get() else { return Some(failed(said.to_string())) };
        Some(match self.next(tried, server, SystemTime::now()) {
            Next::Stop => failed(said.to_string()),
            Next::Enough(wait) => {
                let when = wait.map_or("later".to_string(), |wait| format!("in {wait} seconds"));
                crate::process::git_error(format!("fatal: rate limited by '{address}', please try again {when}"), 128)
            }
            Next::TooLong { wait, longest, by_the_server: true } => failed(format!(
                "the server limits requests and asks to wait {wait} s, longer than http.maxRetryTime allows ({longest} s)"
            )),
            Next::TooLong { wait, longest, by_the_server: false } => failed(format!(
                "the server limits requests, and http.retryAfter ({wait} s) is longer than http.maxRetryTime allows ({longest} s)"
            )),
            Next::Wait(back) => anyhow::Error::new(back),
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Next {
    /// The answer stands: no setting asks for another try.
    Stop,
    /// It was the last try. With the seconds after which the server would take another, if it says so.
    Enough(Option<i64>),
    TooLong {
        wait: i64,
        longest: i32,
        by_the_server: bool,
    },
    Wait(ComeBack),
}

thread_local! {
    /// How often the operation of this thread was begun; `None` outside of [`repeating`]. (libgit2 works on the thread that
    /// started the operation.)
    static TRIED: Cell<Option<u32>> = const { Cell::new(None) };
}

/// Runs a network operation, and again when the server wants its first question later. `operation` takes its locks itself and
/// reports to the progress it is given, which names the attempt from the second one on. No hook has run and nothing was asked of
/// the person when a first question fails: a push runs its hook after the answer, a fetch after its last connection.
pub(crate) fn repeating<T>(
    cancel: &Cancel,
    progress: Option<&dyn Fn(Progress)>,
    mut operation: impl FnMut(Option<&dyn Fn(Progress)>) -> Result<T>,
) -> Result<T> {
    struct Before(Option<u32>);
    impl Drop for Before {
        fn drop(&mut self) {
            TRIED.set(self.0);
        }
    }
    let _before = Before(TRIED.replace(Some(1)));
    let mut which = String::new();
    loop {
        let with_the_attempt = |mut value: Progress| {
            // (the phases with a meaning of their own, and a step that can't be cancelled, stay as they are)
            let own = [Progress::WAITING, Progress::CONNECTING, Progress::FINISHING, Progress::SIGNING];
            if value.can_cancel && !which.is_empty() && !own.contains(&value.phase.as_str()) {
                value.phase = format!("{}; {which}", value.phase);
            }
            if let Some(progress) = progress {
                progress(value);
            }
        };
        let error = match operation(progress.is_some().then_some(&with_the_attempt)) {
            Ok(done) => return Ok(done),
            Err(error) => error,
        };
        let Some(back) = error.downcast_ref::<ComeBack>() else { return Err(error) };
        back.wait(cancel, progress)?;
        TRIED.set(Some(back.attempt));
        which = back.which();
    }
}

/// The same question may be asked again after a while.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ComeBack {
    seconds: u64,
    by_the_server: bool,
    /// Which try comes next.
    attempt: u32,
    /// `None`: without an end.
    tries: Option<u32>,
}

impl std::fmt::Display for ComeBack {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "The server limits requests. Try again in {} s.", self.seconds)
    }
}

impl std::error::Error for ComeBack {}

impl ComeBack {
    fn which(&self) -> String {
        match self.tries {
            Some(tries) => format!("attempt {} of {tries}", self.attempt),
            None => format!("attempt {}", self.attempt),
        }
    }

    /// Waits, and says so. Cancel ends it at once.
    fn wait(&self, cancel: &Cancel, progress: Option<&dyn Fn(Progress)>) -> Result<()> {
        let report = |text: String| {
            if let Some(progress) = progress {
                progress(Progress::phase(&text, true));
            }
        };
        cancel.check()?;
        let who = if self.by_the_server { "The server asks to wait" } else { "The server limits requests, waiting" };
        if self.seconds > 0 {
            report(format!("{who} {} s; {}", self.seconds, self.which()));
        }
        // (by the clock that only goes forward: setting the system's time makes no wait longer)
        let (from, whole) = (Instant::now(), Duration::from_secs(self.seconds));
        while let Some(left) = whole.checked_sub(from.elapsed()).filter(|left| !left.is_zero()) {
            std::thread::sleep(left.min(Duration::from_millis(50)));
            cancel.check()?;
        }
        report(format!("Connecting; {}", self.which()));
        Ok(())
    }
}

/// The message without the addition, and what the server said; `None` when it is not about a 429 to the first question. The
/// status is at the very start, where no text of a server can stand.
fn first_question(message: &str) -> Option<(&str, &str)> {
    let status = TURNED_AWAY.iter().find(|status| message.starts_with(**status))?;
    let server = message[status.len()..].strip_prefix(ADDITION)?;
    Some((&message[..status.len()], server.strip_suffix(']').unwrap_or(server)))
}

/// The seconds a `Retry-After` names: a number at its start, or the time until its date. `None` when it names none, and when that
/// is no time at all (0, or a date that is past): the setting decides then, as with Git.
fn seconds_named(text: &str, now: SystemTime) -> Option<i64> {
    let text = text.trim_ascii();
    let digits = text.strip_prefix('+').unwrap_or(text);
    let end = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len());
    let seconds = if end > 0 {
        digits[..end].parse().ok()?
    } else {
        let now = i64::try_from(now.duration_since(UNIX_EPOCH).ok()?.as_secs()).ok()?;
        date(text)?.checked_sub(now)?
    };
    (seconds > 0).then_some(seconds)
}

/// The seconds since 1970 of a date as HTTP writes it: `Sun, 06 Nov 1994 08:49:37 GMT`, `Sunday, 06-Nov-94 08:49:37 GMT` or
/// `Sun Nov  6 08:49:37 1994`. Another zone as `+0100`; without one it is GMT.
fn date(text: &str) -> Option<i64> {
    const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    const DAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];
    let (mut day, mut month, mut year, mut time, mut zone) = (None, None, None, None, None);
    let words = text.split([' ', ',']).filter(|word| !word.is_empty());
    let words = words.flat_map(|word| {
        // (`06-Nov-94` is three words, `-0100` is one)
        let parts = if word.starts_with('-') { 1 } else { 3 };
        word.splitn(parts, '-')
    });
    for word in words {
        let small = word.to_ascii_lowercase();
        let start = small.get(..3).unwrap_or(&small);
        let only_digits = word.bytes().all(|c| c.is_ascii_digit());
        if let Some(at) = MONTHS.iter().position(|name| *name == small) {
            if month.replace(at as i64 + 1).is_some() {
                return None;
            }
        } else if DAYS.contains(&start) || small == "gmt" || small == "utc" {
        } else if word.contains(':') {
            let mut parts = word.split(':').map(|part| part.parse::<u8>().ok().map(i64::from));
            let (hours, minutes, seconds) = (parts.next()??, parts.next()??, parts.next()??);
            if parts.next().is_some() || hours > 23 || minutes > 59 || seconds > 60 || time.is_some() {
                return None;
            }
            time = Some(hours * 3600 + minutes * 60 + seconds);
        } else if word.len() == 5 && word.starts_with(['+', '-']) && word[1..].bytes().all(|c| c.is_ascii_digit()) {
            let (hours, minutes): (i64, i64) = (word[1..3].parse().ok()?, word[3..].parse().ok()?);
            let away = hours * 3600 + minutes * 60;
            zone = Some(if word.starts_with('-') { -away } else { away });
        } else if only_digits && word.len() <= 2 && day.is_none() {
            day = Some(word.parse::<i64>().ok()?);
        } else if only_digits && (word.len() == 2 || word.len() == 4) && year.is_none() {
            let number: i64 = word.parse().ok()?;
            year = Some(if word.len() == 4 { number } else { number + if number < 70 { 2000 } else { 1900 } });
        } else {
            return None;
        }
    }
    let (day, month, year) = (day?, month?, year?);
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let lengths = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    // (30 February is a day in March, as for Git)
    if year < 1970 || !(1..=31).contains(&day) {
        return None;
    }
    let leap_years = |before: i64| (before - 1) / 4 - (before - 1) / 100 + (before - 1) / 400;
    let days = (year - 1970) * 365 + leap_years(year) - leap_years(1970)
        + lengths[..month as usize - 1].iter().sum::<i64>()
        + (day - 1);
    Some(days * 86_400 + time? - zone.unwrap_or(0))
}

/// A variable is a plain number, blanks and a sign in front of it allowed. Git keeps its lower 32 bits.
fn number_of_a_variable(text: &str) -> Option<i32> {
    text.trim_ascii_start().parse::<i64>().ok().map(|number| number as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(seconds: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(seconds)
    }

    /// 6 November 1994, 08:49:37 GMT
    const THEN: u64 = 784_111_777;

    #[test]
    fn a_server_names_seconds_or_a_date() {
        for (text, seconds) in [
            ("1", Some(1)),
            (" +7 ", Some(7)),
            ("1.5", Some(1)),
            ("1s", Some(1)),
            ("1, 2", Some(1)),
            ("99999999999", Some(99_999_999_999)),
            ("2026-01-02", Some(2026)),
            ("Sun, 06 Nov 1994 08:49:39 GMT", Some(2)),
            ("Sunday, 06-Nov-94 08:49:39 GMT", Some(2)),
            ("Sun Nov  6 08:49:39 1994", Some(2)),
            ("Sun, 06 Nov 1994 09:49:39 +0100", Some(2)),
            ("Sun, 06 Nov 1994 07:49:39 -0100", Some(2)),
            ("Sun, 06 Nov 1994 08:49:39 gmt", Some(2)),
            ("Sun, 06 Nov 1994 08:49:39", Some(2)),
            ("Tue, 29 Feb 2000 00:00:00 GMT", Some(951_782_400 - THEN as i64)),
            // no time to wait: the setting decides
            ("0", None),
            ("-5", None),
            ("0x1", None),
            ("", None),
            ("+", None),
            ("tomorrow", None),
            ("Xyz, 06 Nov 1994 08:49:39 GMT", None),
            ("Sun, 06 Nov 1994 GMT", None),
            ("Sun, 06 Nov 1994 25:49:39 GMT", None),
            ("Sun, 00 Nov 1994 08:49:39 GMT", None),
            ("Sun, 06 Nov 1994 08:49:37 GMT", None),
            ("Mon, 01 Jan 1900 00:00:00 GMT", None),
            ("Thu, 01 Jan 1970 00:00:00 GMT", None),
            ("99999999999999999999", None),
        ] {
            assert_eq!(seconds_named(text, at(THEN)), seconds, "{text:?}");
        }
        // a clock before 1970, and dates at the end of the calendar
        assert_eq!(seconds_named("Sun, 06 Nov 1994 08:49:37 GMT", UNIX_EPOCH - Duration::from_secs(1)), None);
        assert_eq!(date("Fri, 31 Dec 9999 23:59:59 GMT"), Some(253_402_300_799));
        assert_eq!(date("Thu, 01 Jan 1970 00:00:00 GMT"), Some(0));
        assert_eq!(date("Mon, 30 Feb 2099 00:00:00 GMT"), date("Mon, 02 Mar 2099 00:00:00 GMT"));
    }

    fn next(tries: i32, after: i32, longest: i32, tried: u32, server: &str) -> Next {
        Retries { tries, after, longest }.next(tried, server, at(THEN))
    }

    fn seconds(next: Next) -> u64 {
        match next {
            Next::Wait(back) => back.seconds,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_settings_decide_whether_and_when() {
        assert_eq!(next(0, 0, 300, 1, "1"), Next::Stop);
        assert_eq!(seconds(next(3, 0, 300, 1, "2")), 2);
        assert_eq!(seconds(next(3, 5, 300, 2, "")), 5);
        assert_eq!(seconds(next(3, 5, 300, 2, "0")), 5);
        // the last one, whatever the wait would be
        assert_eq!(next(3, 5, 300, 3, ""), Next::Enough(None));
        assert_eq!(next(1, 0, 300, 1, "601"), Next::Enough(Some(601)));
        assert_eq!(next(1, -1, 300, 1, ""), Next::Enough(None));
        // none is made up; one that the server names counts all the same
        assert_eq!(next(3, -1, 300, 1, ""), Next::Stop);
        assert_eq!(seconds(next(3, -1, 300, 1, "1")), 1);
        // the longest wait is allowed, a second more is not
        assert_eq!(seconds(next(3, 0, 300, 1, "300")), 300);
        assert_eq!(next(3, 0, 300, 1, "301"), Next::TooLong { wait: 301, longest: 300, by_the_server: true });
        assert_eq!(next(3, 10, 2, 1, ""), Next::TooLong { wait: 10, longest: 2, by_the_server: false });
        assert_eq!(seconds(next(3, 0, 0, 1, "")), 0);
        assert_eq!(next(3, 0, -1, 1, ""), Next::TooLong { wait: 0, longest: -1, by_the_server: false });
        let far = next(3, 0, i32::MAX, 1, "Fri, 31 Dec 9999 23:59:59 GMT");
        assert!(matches!(far, Next::TooLong { .. }), "{far:?}");
        // without an end: a second apart after the first few, unless not even that is allowed
        assert_eq!(seconds(next(-1, 0, 300, 2, "")), 0);
        assert_eq!(seconds(next(-1, 0, 300, 3, "")), 1);
        assert_eq!(seconds(next(-1, 0, 300, u32::MAX, "")), 1);
        assert_eq!(seconds(next(-1, 0, 0, 9, "")), 0);
    }

    #[test]
    fn a_servers_text_is_never_shown_and_forges_nothing() {
        let retries = Retries { tries: 3, after: 0, longest: 300 };
        let addition = |text: &str| format!("{}{ADDITION}{text}]", TURNED_AWAY[0]);
        for text in ["", "1", &addition("1"), &format!("go away{ADDITION}1]"), "]]]", &"x".repeat(64)] {
            for status in TURNED_AWAY {
                let message = format!("{status}{ADDITION}{text}]");
                assert_eq!(first_question(&message), Some((status, text)));
                // (outside of `repeating`: nobody would wait)
                let said = retries.error_of(&message, "http://h/r").unwrap();
                assert!(said.downcast_ref::<ComeBack>().is_none());
                assert_eq!(said.to_string(), format!("fatal: unable to access 'http://h/r': {status}"));
            }
        }
        assert_eq!(seconds_named(&format!("go away{ADDITION}1"), at(THEN)), None);
        // cut in the middle, it is cut off all the same
        assert_eq!(first_question(&format!("{}{ADDITION}12", TURNED_AWAY[1])), Some((TURNED_AWAY[1], "12")));
        // another status, a question after the first one, and a text that only holds the addition
        for message in [
            TURNED_AWAY[0].to_string(),
            format!("unexpected http status code: 503{ADDITION}1]"),
            format!("unexpected http status code: 4290{ADDITION}1]"),
            format!("remote: {}", addition("1")),
        ] {
            assert_eq!(first_question(&message), None, "{message}");
        }
    }

    #[test]
    fn an_operation_begins_again_and_cancel_ends_the_wait() {
        let limited = format!("{}{ADDITION}]", TURNED_AWAY[0]);
        let retries = Retries { tries: 3, after: 0, longest: 300 };
        let mut begun = 0;
        let done = repeating(&Cancel::new(), None, |_| {
            begun += 1;
            if begun < 3 { Err(retries.error_of(&limited, "http://h/r").unwrap()) } else { Ok(begun) }
        });
        assert_eq!(done.unwrap(), 3);
        let mut begun = 0;
        let ended = repeating(&Cancel::new(), None, |_| -> Result<()> {
            begun += 1;
            Err(retries.error_of(&limited, "http://h/r").unwrap())
        });
        assert_eq!(ended.unwrap_err().to_string(), "fatal: rate limited by 'http://h/r', please try again later");
        assert_eq!((begun, TRIED.get()), (3, None));

        let retries = Retries { after: 300, ..retries };
        let (cancel, said) = (Cancel::new(), std::cell::RefCell::new(Vec::new()));
        let report = |progress: Progress| {
            assert!(progress.can_cancel);
            said.borrow_mut().push(progress.phase);
            cancel.cancel();
        };
        let ended = repeating(&cancel, Some(&report), |_| -> Result<()> {
            Err(retries.error_of(&limited, "http://h/r").unwrap())
        });
        assert!(crate::cancel::is_cancelled(&ended.unwrap_err()));
        assert_eq!(*said.borrow(), ["The server limits requests, waiting 300 s; attempt 2 of 3"]);
    }

    #[test]
    fn a_variable_is_a_plain_number() {
        for (text, number) in [
            ("2", Some(2)),
            (" +2", Some(2)),
            ("-1", Some(-1)),
            ("4294967298", Some(2)),
            ("2 ", None),
            ("2k", None),
            ("0x2", None),
            ("1.5", None),
            ("", None),
        ] {
            assert_eq!(number_of_a_variable(text), number, "{text:?}");
        }
    }
}
