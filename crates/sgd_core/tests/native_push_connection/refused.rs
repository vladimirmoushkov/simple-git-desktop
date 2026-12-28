//! An HTTP status is an answer, however it was read: after all of the push, in the middle of it, or when sending failed because
//! the server had answered and closed the connection. A 4xx says that the push was not taken. A 5xx leaves that open, as the
//! server behind a gateway may have taken it. After any of them the push does not go again.

use super::sign_in::{ASKS, Size, ways, went};
use super::*;
use sgd_core::SignInReason;

/// How the server closes: after it read `at` bytes of the push (below zero: all of it), and how the rest of the push is stopped.
/// With `stuck` the client can't send all of it before the answer, so sending fails for certain.
#[derive(Debug, Clone, Copy)]
struct Close {
    at: i32,
    stuck: bool,
}

const ALL: Close = Close { at: -1, stuck: false };
const STUCK: Close = Close { at: 0, stuck: true };

fn refusing(name: &str, status: &str, close: Close, secure: bool, size: Size, more: &[&str]) -> Place {
    let at = close.at.to_string();
    let how = if size == Size::Large { "--refuse-in-pack" } else { "--refuse-unread" };
    let mut options = vec![how, status, "--refuse-at", &at];
    if close.stuck {
        options.extend(["--small-window", "--refuse-late", "0.3"]);
    }
    options.extend(more);
    Place::with_size(&format!("rf-{name}"), secure, &options, size)
}

fn once(size: Size, status: &str) -> String {
    if size == Size::Large { format!("ask 200, chunked {status}") } else { format!("whole {status}") }
}

/// Windows drops an answer that has come when the connection is reset, so there the reason can be lost when not all was read.
fn can_be_lost(close: Close) -> bool {
    cfg!(windows) && close.at >= 0
}

#[cfg(not(windows))]
fn on_the_lists_connection(place: &Place) -> bool {
    let served = place.served();
    let at = served.iter().position(|line| line.ends_with("POST")).unwrap();
    served[at].split(' ').next() == served[0].split(' ').next()
}

#[test]
fn a_status_that_was_read_is_the_answer_to_the_push() {
    gated!();
    let mut rows = Vec::new();
    for (secure, size) in ways() {
        let closes = [Close { at: 0, stuck: false }, Close { at: 200, stuck: false }, ALL].into_iter();
        for close in closes.chain((size != Size::Small).then_some(STUCK)) {
            rows.extend(
                ["400", "401", "403", "404", "413", "429", "500", "502", "503", "504"]
                    .map(|status| (status, close, secure, size)),
            );
        }
    }
    side_by_side(&rows, |&(status, close, secure, size)| {
        let what = format!("{status}, {close:?}, {size:?}, https {secure}");
        // (only a server with a user asks before a push that goes as one request)
        let asks = if status == "401" && size != Size::Large { &ASKS[..] } else { &[] };
        let place = refusing("status", status, close, secure, size, asks);
        let error = place.push().unwrap_err();
        let said = format!("{error:#}");
        assert!(!place.arrived(), "{what}");
        went(&place, &once(size, status), &what);
        if can_be_lost(close) {
            println!("EVIDENCE|push status|{what}|{said}");
        } else if status.starts_with('4') {
            assert!(push_unsure(&error).is_none() && !said.contains("may have"), "{what}: {said}");
            match sgd_core::needs_sign_in(&error) {
                Some(asked) => assert_eq!((status, asked.reason), ("401", SignInReason::NothingStored), "{what}"),
                None => {
                    let named = said.contains("refused the push") && said.contains(&format!("(HTTP {status})"));
                    assert!(named && said.contains("The remote was not changed."), "{what}: {said}");
                }
            }
        } else {
            let unsure = push_unsure(&error).unwrap_or_else(|| panic!("{what}: {said}"));
            assert!(
                matches!(&unsure.end, PushEnd::Status(number, _) if number.to_string() == status),
                "{what}: {said}"
            );
            assert!(
                said.starts_with(&format!("The server answered the push with HTTP {status}; it may have")),
                "{said}"
            );
            assert!(said.contains("Fetch to see where refs/heads/main is now."), "{what}: {said}");
            assert!(!said.contains("did not arrive") && !said.contains("not changed"), "{what}: {said}");
        }
        if close.at < 0 && !secure && size == Size::Small {
            println!("EVIDENCE|what a person reads|{status}|{said}");
        }
    });
}

/// 408 says that the server waited too long for the request. Some send it before they close a connection that is idle, so on one
/// that was used before it can have been on its way when the push went out. It is a refusal only when it can't be that, or when
/// not all of the push is out.
#[test]
fn a_408_on_a_used_connection_does_not_answer_a_push_that_is_all_out() {
    gated!();
    let mut rows = Vec::new();
    for (secure, size) in ways() {
        rows.extend([(ALL, "", secure, size), (ALL, "--say-close", secure, size)]);
        if size != Size::Small {
            rows.extend([(STUCK, "", secure, size), (STUCK, "--say-close", secure, size)]);
        }
    }
    side_by_side(&rows, |&(close, more, secure, size)| {
        let what = format!("{close:?}, {more}, {size:?}, https {secure}");
        let more: Vec<&str> = (!more.is_empty()).then_some(more).into_iter().collect();
        let place = refusing("408", "408", close, secure, size, &more);
        let error = place.push().unwrap_err();
        let said = format!("{error:#}");
        assert!(!place.arrived(), "{what}");
        went(&place, &once(size, "408"), &what);
        let served = place.served();
        let last = |at: usize| served[served.len() - at].split(' ').next();
        let used = last(1) == last(2);
        if cfg!(windows) {
            println!("EVIDENCE|push status 408|{what}|{said}");
        } else if used && !close.stuck {
            let unsure = push_unsure(&error).unwrap_or_else(|| panic!("{what}: {said}"));
            assert!(matches!(unsure.end, PushEnd::Status(408, _)), "{what}: {said}");
        } else {
            assert!(push_unsure(&error).is_none() && said.contains("(HTTP 408)"), "{what}: {said}");
            assert!(said.contains("The remote was not changed."), "{what}: {said}");
        }
        assert!(more.is_empty() || !used, "{what}: {served:?}");
    });
}

/// What came on the connection after the list, and before the push, is not the answer to the push: that goes on another one.
#[cfg(not(windows))]
#[test]
fn an_answer_that_came_before_the_push_is_not_its_answer() {
    gated!();
    let mut rows = Vec::new();
    for (secure, size) in ways().into_iter().filter(|(_, size)| *size != Size::Large) {
        rows.extend(["403", "408", "500"].map(|status| (status, secure, size)));
    }
    side_by_side(&rows, |&(status, secure, size)| {
        let what = format!("{status}, {size:?}, https {secure}");
        let place = Place::with_size("rf-stray", secure, &["--stray-status", status], size).slow_hook("0.4");
        place.push().unwrap_or_else(|error| panic!("{what}: {error:#}"));
        assert!(place.arrived(), "{what}");
        went(&place, &once(size, "200"), &what);
        assert!(!on_the_lists_connection(&place), "{what}: {:?}", place.served());
    });
}

/// Without a whole head there is no status. A part of one says that the server had the request, so the push does not go again.
/// (WinHTTP says how much of a push it was given. When that was not all, the server can't have it, and the push did not arrive.)
#[test]
fn a_part_of_a_status_is_no_answer() {
    gated!();
    let mut rows = Vec::new();
    for (secure, size) in ways() {
        for close in [Some(ALL), (size != Size::Small).then_some(STUCK)].into_iter().flatten() {
            rows.extend(["3", "11", "12", "20", "35"].map(|cut| (cut, close, secure, size)));
        }
    }
    side_by_side(&rows, |&(cut, close, secure, size)| {
        let what = format!("{cut} bytes, {close:?}, {size:?}, https {secure}");
        let place = refusing("cut", "403", close, secure, size, &["--refuse-cut", cut]);
        let error = place.push().unwrap_err();
        let said = format!("{error:#}");
        assert!(!place.arrived(), "{what}");
        if cfg!(windows) && close.stuck {
            assert!(push_unsure(&error).is_none() && !said.contains("may have"), "{what}: {said}");
            return;
        }
        let unsure = push_unsure(&error).unwrap_or_else(|| panic!("{what}: {said}"));
        assert!(matches!(unsure.end, PushEnd::Interrupted(_)), "{what}: {said}");
        if !can_be_lost(close) {
            went(&place, &once(size, "403"), &what);
        }
    });
}

/// A fetch and a clone name the status too. The question for objects changes nothing, so it may go again on a new connection.
#[test]
fn a_fetch_and_a_clone_name_the_status() {
    gated!();
    let mut rows = Vec::new();
    for secure in [false, true] {
        for at in ["0", "10", "-1"] {
            rows.extend(["401", "403", "404", "408", "413", "500", "502"].map(|status| (status, at, secure)));
        }
    }
    side_by_side(&rows, |&(status, at, secure)| {
        let what = format!("{status} after {at} bytes, https {secure}");
        let place = Place::new("rf-fetch", secure, &["--refuse-fetch", status, "--refuse-at", at]);
        let address = run_git(&place.work, &["remote", "get-url", "origin"]);
        run_git(&place.bare, &["branch", "more", "main"]);
        let into = place.work.with_file_name("cloned");
        let cloned = place.git.clone_repository(&address, &into, &Cancel::new(), None).unwrap_err();
        // (something that is not here: another commit on the server)
        let other = place.work.with_file_name("other");
        run_git(&place.bare, &["worktree", "add", "--quiet", other.to_str().unwrap(), "more"]);
        harness::commit(&other, "there.txt", "there", "only there");
        let location = place.git.open(&place.work).unwrap();
        let fetched = place.git.fetch(&location, &Cancel::new(), None).unwrap_err();
        for (which, error) in [("clone", cloned), ("fetch", fetched)] {
            let said = format!("{error:#}");
            let named = said.contains(&format!("status code: {status}")) || said.contains(&format!("HTTP {status}"));
            let asked = status == "401" && sgd_core::needs_sign_in(&error).is_some();
            if cfg!(windows) && at != "-1" {
                println!("EVIDENCE|{which} status|{what}|{said}");
            } else {
                assert!(named || asked, "{which}, {what}: {said}");
            }
        }
    });
}
