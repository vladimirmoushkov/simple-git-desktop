//! A push without a sign-in, and the server's question for one is lost: the connection ends before anybody has read it. Whether the
//! server has the push is open then. WinHTTP's client finds out with the small request, which goes as the push did: who asks for a
//! sign-in there has not taken the push, and it goes again with one (patch 162 of third_party/libgit2-sys). Nothing else says so.
//! Elsewhere an answer that has come is read, and a lost one is told as it is.

use super::sign_in::{ASKS, Size};
use super::*;
#[cfg(windows)]
use sgd_core::{SignInReason, needs_sign_in};
use std::time::Duration;

const HOOKS: [&str; 4] = ["pre-receive", "update", "post-receive", "post-update"];

impl Place {
    /// Every hook of the server writes down that it ran.
    fn with_hooks(self) -> Place {
        for name in HOOKS {
            harness::write_hook(&self.bare, name, &format!("#!/bin/sh\necho {name} >> ran\n"));
        }
        self
    }

    /// How often each hook ran.
    fn ran(&self) -> [usize; 4] {
        let text = std::fs::read_to_string(self.bare.join("ran")).unwrap_or_default();
        HOOKS.map(|name| text.lines().filter(|line| *line == name).count())
    }

    /// Whether the server has what was pushed, whoever gave it to it.
    fn is_there(&self) -> bool {
        run_git(&self.bare, &["rev-parse", "main"]) == run_git(&self.work, &["rev-parse", "main"])
    }
}

/// Small pushes and those that are nearly as large as one request may be. The larger ones have a small request before them anyway.
fn rows<T: Copy>(how: &[T]) -> Vec<(T, Size, bool)> {
    let mut rows = Vec::new();
    for &how in how {
        for size in [Size::Small, Size::Middle] {
            rows.extend([(how, size, false), (how, size, true)]);
        }
    }
    rows
}

/// The question comes with the end of the connection, or not at all, when the server has read nothing of the push, most of it, or
/// everything.
#[test]
fn a_push_whose_question_is_lost_goes_again_with_the_sign_in() {
    gated!();
    let mut how = Vec::new();
    for lost in ["--refuse-hard", "--refuse-lost"] {
        how.extend(["0", "100000", "880000", "-1"].map(|read| (lost, read)));
    }
    side_by_side(&rows(&how), |&((lost, read), size, secure)| {
        if size == Size::Small && !matches!(read, "0" | "-1") {
            return;
        }
        let what = format!("{lost}, {read} read, {size:?}, https {secure}");
        let mut options = ASKS.to_vec();
        options.extend(["--refuse-unread", "401", "--refuse-at", read, "--small-window", lost]);
        let place = Place::with_size("cut", secure, &options, size).with_hooks();
        place.sign_in(PASSWORD);
        let pushed = place.push();
        let (story, ran) = (place.story(), place.ran());
        let said = pushed.as_ref().map_or_else(|error| format!("{error:#}"), |()| "arrived".into());
        println!("EVIDENCE|a lost question|{what}|{story}|hooks {ran:?}|{}", said.replace('\n', " / "));
        // (elsewhere an answer that has come is read; a lost one leaves the question open)
        if let Err(error) = &pushed
            && !cfg!(windows)
            && lost == "--refuse-lost"
        {
            assert!(push_unsure(error).is_some() && !place.arrived(), "{what}: {said}");
            assert_eq!(ran, [0; 4], "{what}: {story}");
            return;
        }
        assert!(pushed.is_ok() && place.arrived(), "{what}: {said}");
        assert_eq!(ran, [1; 4], "{what}: {story}");
        // (an answer that came with the end of the connection may have been read in time)
        let whole = "whole 401, whole+ 200";
        let asked = "whole 401, ask 401, ask+ 200, whole+ 200";
        let is_right = if lost == "--refuse-lost" { story == asked } else { story == asked || story == whole };
        assert!(!cfg!(windows) || is_right, "{what}: {story}");
    });
}

/// Without a sign-in, or with a wrong one, the person is asked, and it is known that nothing has arrived.
#[cfg(windows)]
#[test]
fn a_lost_question_is_asked_of_the_person() {
    gated!();
    side_by_side(&rows(&[false, true]), |&(wrong, size, secure)| {
        let what = format!("wrong {wrong}, {size:?}, https {secure}");
        let mut options = ASKS.to_vec();
        options.extend(["--refuse-unread", "401", "--refuse-at", "-1", "--refuse-lost"]);
        let place = Place::with_size("cut-question", secure, &options, size).with_hooks();
        if wrong {
            place.sign_in("not-the-password");
        }
        let error = place.push().unwrap_err();
        let asked = needs_sign_in(&error).unwrap_or_else(|| panic!("{what}: {error:#}"));
        assert_eq!(asked.reason, if wrong { SignInReason::Rejected } else { SignInReason::NothingStored }, "{what}");
        assert!(push_unsure(&error).is_none() && !place.arrived(), "{what}: {error:#}");
        assert_eq!(place.story(), if wrong { "whole 401, ask 401, ask+ 401" } else { "whole 401, ask 401" }, "{what}");
        assert_eq!(place.ran(), [0; 4], "{what}");
    });
}

/// A server whose answer to a push is lost in another way, and what is told is the same: the push may have arrived.
#[derive(Debug, Clone, Copy)]
struct Other {
    name: &'static str,
    options: &'static [&'static str],
    /// It asks for a sign-in: at the push, or for everything.
    asks: Option<bool>,
    /// The requests on Windows.
    story: &'static str,
}

const OTHERS: [Other; 5] = [
    Other {
        name: "the small one is not allowed",
        options: &["--refuse-unread", "403", "--refuse-at", "-1", "--refuse-lost"],
        asks: None,
        story: "whole 403, ask 403",
    },
    Other { name: "the small one is taken", options: &["--lose-push", "1"], asks: None, story: "whole 599, ask 200" },
    Other { name: "the push had a sign-in", options: &["--lose-push", "1"], asks: Some(false), story: "whole+ 599" },
    Other {
        name: "the second one is lost, too",
        options: &["--refuse-unread", "401", "--refuse-at", "-1", "--refuse-lost", "--lose-push", "1"],
        asks: Some(true),
        story: "whole 401, ask 401, ask+ 200, whole+ 599",
    },
    Other {
        name: "cancelled",
        options: &["--refuse-unread", "401", "--refuse-at", "-1", "--refuse-lost", "--refuse-late", "1"],
        asks: Some(true),
        story: "whole 401",
    },
];

/// What is no question for a sign-in says nothing of the push. Nor is there one when the push had a sign-in, or after a cancel; and
/// the one that went with the sign-in is the last.
#[test]
fn a_lost_answer_that_was_no_question_stays_open() {
    gated!();
    side_by_side(&rows(&OTHERS), |&(Other { name, options, asks, story: wanted }, size, secure)| {
        let what = format!("{name}, {size:?}, https {secure}");
        let mut all = if asks.is_some() { ASKS[..if asks == Some(true) { 5 } else { 4 }].to_vec() } else { Vec::new() };
        all.extend(options);
        let place = Place::with_size("cut-open", secure, &all, size).with_hooks();
        place.sign_in(PASSWORD);
        let cancel = Cancel::new();
        let pushed = std::thread::scope(|scope| {
            if name == "cancelled" {
                scope.spawn(|| {
                    std::thread::sleep(Duration::from_millis(500));
                    cancel.cancel();
                });
            }
            let at = place.git.open(&place.work).unwrap();
            place.git.push_with_progress(&at, "main", Some("origin"), None, &cancel, None)
        });
        if name == "cancelled" {
            // (the server is not done with it yet)
            std::thread::sleep(Duration::from_millis(1500));
        }
        let (story, ran) = (place.story(), place.ran());
        let said = pushed.as_ref().map_or_else(|error| format!("{error:#}"), |()| "arrived".into());
        println!("EVIDENCE|another lost answer|{what}|{story}|hooks {ran:?}|{}", said.replace('\n', " / "));
        // (elsewhere a push on the connection of the list goes once more if the server's list has not changed: `once_more`)
        if let Err(error) = &pushed {
            assert!(push_unsure(error).is_some() && !place.is_there(), "{what}: {said}");
            assert_eq!(ran, [0; 4], "{what}: {story}");
        } else {
            assert!(!cfg!(windows) && place.arrived() && ran == [1; 4], "{what}: {story}, {ran:?}");
        }
        assert!(!cfg!(windows) || story == wanted, "{what}: {story}");
    });
}

/// A server takes the push without a sign-in, its answer is lost, and from then on it wants one. The push goes again, and the server
/// refuses that, as the branch is no longer where it was: it is not taken twice. (Git compares after the hooks `pre-receive` and
/// `update`, so these two run again. What runs after a push does not.)
#[test]
fn a_push_that_was_taken_is_not_taken_again_when_the_server_asks_later() {
    gated!();
    side_by_side(&rows(&[()]), |&((), size, secure)| {
        let what = format!("{size:?}, https {secure}");
        let mut options = ASKS.to_vec();
        options.push("--asks-after-push");
        let place = Place::with_size("cut-later", secure, &options, size).with_hooks();
        place.sign_in(PASSWORD);
        let pushed = place.push();
        let (story, ran) = (place.story(), place.ran());
        let said = pushed.as_ref().map_or_else(|error| format!("{error:#}"), |()| "arrived".into());
        println!("EVIDENCE|asked later|{what}|{story}|hooks {ran:?}|{}", said.replace('\n', " / "));
        assert!(place.is_there(), "{what}: {said}");
        assert!(ran[2..] == [1, 1], "{what}: {ran:?}");
        assert!(ran == [1; 4] || (cfg!(windows) && ran[..2] == [2, 2]), "{what}: {ran:?}");
        assert!(!cfg!(windows) || said.contains("(incorrect old value provided)"), "{what}: {said}");
        assert!(!said.contains("was not changed"), "{what}: {said}");
    });
}
