//! How an answer begins, what it says, and how it ends. A server or a proxy may say something before its answer (100, 103), at
//! any time and more than once; the status of the answer counts however the push was sent; an answer that is cut short is never
//! a success. Git 2.56.1 is asked beside the engine, with the same server.

use super::sign_in::{ASKS, Size, both, is_no_push, ways, went};
use super::*;
use std::sync::Mutex;

/// "Not yet", and one with fields that would spoil the answer if they were taken for its own.
const GO_ON: &str = "100 Continue";
const HINTS: &str = "103 Early Hints|Link: </a>; rel=preload|Content-Type: text/html|Content-Length: 7|\
                     Location: http://127.0.0.1:1/|WWW-Authenticate: Basic realm=\"early\"|Retry-After: 100|Connection: close";
const WAYS: [(&str, &[&str]); 3] = [
    ("one", &["--interim", GO_ON]),
    ("two", &["--interim", GO_ON, "--interim-times", "2"]),
    ("hints", &["--interim", HINTS]),
];

impl Place {
    /// Git's own push of the same commits, to a branch of its own.
    fn push_as_git(&self) -> (bool, String) {
        harness::try_git(&self.work, &["-c", "http.sslVerify=false", "push", "origin", "main:refs/heads/by-git"])
    }

    fn arrived_from_git(&self) -> bool {
        harness::try_git(&self.bare, &["rev-parse", "--verify", "--quiet", "refs/heads/by-git"]).1
            == run_git(&self.work, &["rev-parse", "main"])
    }
}

#[test]
fn what_a_server_says_before_its_answer_is_not_the_answer() {
    gated!();
    for (name, options) in WAYS {
        both(|secure, size| {
            let mut options = options.to_vec();
            options.extend(ASKS);
            let place = Place::with_size(&format!("pa-{name}"), secure, &options, size);
            place.sign_in(PASSWORD);
            place.push().unwrap_or_else(|error| panic!("{name}, {size:?}, https {secure}: {error:#}"));
            assert!(place.arrived());
            let wanted = if size == Size::Large { "ask 401, ask+ 200, chunked+ 200" } else { "whole 401, whole+ 200" };
            went(&place, wanted, &format!("{name}, {size:?}, https {secure}"));
        });
        for secure in [false, true] {
            let place = Place::with_size(&format!("pa-git-{name}"), secure, options, Size::Large);
            let (ok, said) = place.push_as_git();
            assert!(ok && place.arrived_from_git(), "Git, {name}, https {secure}: {said}");
        }
    }
}

/// A proxy speaks for itself too: before its question, and before it opens a tunnel.
#[cfg(not(windows))]
#[test]
fn what_a_proxy_says_before_its_answer_is_not_the_answer() {
    gated!();
    let user = format!("{USER}:{PASSWORD}");
    let auth = format!("basic:{user}");
    for (kind, options) in [("open", &["--interim"][..]), ("asks", &["--interim", "--auth", &auth])] {
        let proxy = harness::proxy(&format!("pa-{kind}"), options);
        both(|secure, size| {
            let place = Place::with_size(&format!("pa-proxy-{kind}"), secure, &[], size);
            run_git(&place.work, &["config", "http.proxy", &format!("http://{user}@127.0.0.1:{}", proxy.port)]);
            place.push().unwrap_or_else(|error| panic!("{kind}, {size:?}, https {secure}: {error:#}"));
            assert!(place.arrived());
            let (ok, said) = place.push_as_git();
            println!("EVIDENCE|a proxy says not yet|{kind}, {size:?}, https {secure}|Git {ok}: {said}");
            // (Git takes "not yet" for the proxy's answer when it asks for a tunnel, and gives up)
            assert!(secure || (ok && place.arrived_from_git()), "Git, {kind}, {size:?}: {said}");
        });
    }
}

/// The status is read after a push in chunks as after a small one. Whoever answers 4xx has not taken it; after the others it is
/// open, and the message says why. It goes out once.
#[test]
fn the_status_counts_however_the_push_was_sent() {
    gated!();
    let mut rows = Vec::new();
    for before in [None, Some(GO_ON)] {
        for (secure, size) in ways() {
            rows.extend(["403", "413", "429", "500", "502", "503"].map(|status| (before, secure, size, status)));
        }
    }
    side_by_side(&rows, |&(before, secure, size, status)| {
        let what = format!("{status} after {before:?}, {size:?}, https {secure}");
        let mut options = vec!["--pack-status", status];
        options.extend(before.iter().flat_map(|line| ["--interim", line]));
        let place = Place::with_size("pa-status", secure, &options, size);
        let error = place.push().unwrap_err();
        let said = format!("{error:#}");
        if status.starts_with('4') {
            is_no_push(&place, &error);
            assert!(
                said.contains(&format!("HTTP {status}")) && said.contains("The remote was not changed."),
                "{what}: {said}"
            );
        } else {
            assert!(push_unsure(&error).is_some() && said.contains("may have arrived"), "{what}: {said}");
            assert!(said.contains(&format!("status code: {status}")), "{what}: {said}");
        }
        let once = if size == Size::Large { format!("ask 200, chunked {status}") } else { format!("whole {status}") };
        went(&place, &once, &what);
        if size == Size::Large {
            let (ok, git) = place.push_as_git();
            assert!(!ok && git.contains(status), "Git, {what}: {git}");
        }
    });
}

#[test]
fn an_answer_of_another_type_is_not_a_report() {
    gated!();
    both(|secure, size| {
        let place = Place::with_size("pa-type", secure, &["--push-type", "text/html"], size);
        let error = place.push().unwrap_err();
        let said = format!("{error:#}");
        assert!(push_unsure(&error).is_some(), "{size:?}: {said}");
        assert!(said.contains("content-type") || cfg!(windows), "{size:?}: {said}");
        let (ok, git) = place.push_as_git();
        println!("EVIDENCE|another type|{size:?}, https {secure}|{said}|Git {ok}: {git}");
    });
}

/// 101 is an answer: the server wants to speak something else. And one that is never done with "not yet" does not hold us.
#[test]
fn another_protocol_and_no_end_of_not_yet_are_refused() {
    gated!();
    both(|secure, size| {
        for (name, options) in [
            ("101", &["--interim", "101 Switching Protocols|Upgrade: other|Connection: Upgrade"][..]),
            ("much", &["--interim", GO_ON, "--interim-times", "20000"]),
        ] {
            let place = Place::with_size(&format!("pa-{name}"), secure, options, size);
            let location = place.git.open(&place.work).unwrap();
            let pushed = place.push();
            let fetched = place.git.fetch(&location, &Cancel::new(), None).map(drop);
            for (what, result) in [("push", pushed), ("fetch", fetched)] {
                if cfg!(windows) {
                    println!("EVIDENCE|{name}|{what}, {size:?}, https {secure}|{result:?}");
                    continue;
                }
                let said = format!("{:#}", result.unwrap_err());
                let wanted = if name == "101" { "101" } else { "too many interim answers" };
                assert!(said.contains(wanted), "{name}, {what}, https {secure}: {said}");
            }
        }
    });
}

/// Between one "not yet" and the next a Cancel is heard, as in any other wait.
#[test]
fn a_cancel_is_heard_between_interim_answers() {
    gated!();
    for secure in [false, true] {
        let options = ["--interim", GO_ON, "--interim-times", "90", "--interim-every", "0.3"];
        let place = Place::with_size("pa-cancel", secure, &options, Size::Small);
        let cancel = Cancel::new();
        let stop = cancel.clone();
        let begun = std::time::Instant::now();
        let waiting = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(2));
            stop.cancel();
        });
        let location = place.git.open(&place.work).unwrap();
        let error = place.git.fetch(&location, &cancel, None).unwrap_err();
        waiting.join().unwrap();
        assert!(sgd_core::is_cancelled(&error), "https {secure}: {error:#}");
        // (the server would go on for 27 seconds)
        assert!(begun.elapsed().as_secs() < 15, "https {secure}");
    }
}

/// A report may end with its connection. Without its last bytes it is no report, and the push is open.
/// (Git isn't asked beside that: 2.56.1 waits for ever after some of these cuts.)
#[test]
fn a_report_that_is_cut_short_leaves_the_push_open() {
    gated!();
    let wrong = Mutex::new(Vec::new());
    let ways = [(false, Size::Small), (false, Size::Large), (true, Size::Small), (true, Size::Large)];
    let ends = [("close", "4")].into_iter().chain(
        ["cut-length", "cut-chunk", "cut-close"].into_iter().flat_map(|end| ["4", "8", "30"].map(|cut| (end, cut))),
    );
    let rows: Vec<_> = ends.flat_map(|(end, cut)| ways.map(|(secure, size)| (end, cut, secure, size))).collect();
    side_by_side(&rows, |&(end, cut, secure, size)| {
        let what = format!("{end} {cut}, {size:?}, https {secure}");
        let is_whole = end == "close";
        let mut options = vec!["--end", end, "--cut", cut];
        if !is_whole {
            options.extend(["--end-of", "rest"]);
        }
        let place = Place::with_size("pa-end", secure, &options, size);
        let result = place.push();
        let arrived = place.arrived();
        println!("EVIDENCE|a report cut short|{what}|{result:?}");
        let right = match &result {
            Ok(()) => is_whole,
            Err(error) => !is_whole && push_unsure(error).is_some(),
        };
        if !right || !arrived {
            wrong.lock().unwrap().push(format!("{what}: {result:?}"));
        }
        if is_whole {
            let (git, said) = place.push_as_git();
            assert!(git && place.arrived_from_git(), "Git, {what}: {said}");
        }
    });
    let wrong = wrong.into_inner().unwrap();
    assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
}

/// Fetch and clone: what comes before the answer is passed over, an answer may end with its connection, and one that is cut
/// short is an error that leaves nothing behind, wherever the cut is.
#[test]
fn a_fetch_and_a_clone_read_the_whole_answer() {
    gated!();
    let all = Mutex::new(Vec::new());
    let mut cases: Vec<(String, Vec<&str>)> =
        WAYS.iter().map(|(name, options)| (name.to_string(), options.to_vec())).collect();
    cases.push(("close".into(), vec!["--end", "close"]));
    for (of, cuts) in [("list", &["4", "10"][..]), ("rest", &["4", "10", "5000"])] {
        for end in ["cut-length", "cut-chunk", "cut-close"] {
            for cut in cuts {
                cases.push((format!("{end}-{of}-{cut}"), vec!["--end", end, "--end-of", of, "--cut", cut]));
            }
        }
    }
    let rows: Vec<_> = cases.iter().flat_map(|case| [(false, case), (true, case)]).collect();
    side_by_side(&rows, |&(secure, (name, options))| {
        let mut wrong = Vec::new();
        let what = format!("{name}, https {secure}");
        let place = Place::with_size(&format!("pa-read-{name}"), secure, options, Size::Large);
        // what is there to fetch, put there beside the server
        run_git(&place.work, &["push", "--quiet", place.bare.to_str().unwrap(), "main"]);
        let address = run_git(&place.work, &["remote", "get-url", "origin"]);
        let tip = run_git(&place.work, &["rev-parse", "main"]);
        let folder = place.work.parent().unwrap();
        let (reader, target) = (folder.join("reader"), folder.join("cloned"));
        run_git(folder, &["init", "--quiet", "reader"]);
        run_git(&reader, &["remote", "add", "origin", &address]);
        let fetched = place.git.fetch(&place.git.open(&reader).unwrap(), &Cancel::new(), None).map(drop);
        let got = harness::try_git(&reader, &["rev-parse", "--verify", "--quiet", "refs/remotes/origin/main"]).1;
        let cloned = place.git.clone_repository(&address, &target, &Cancel::new(), None).map(drop);
        let (git, said) =
            harness::try_git(folder, &["-c", "http.sslVerify=false", "clone", "--quiet", &address, "by-git"]);
        if name.starts_with("cut") {
            println!("EVIDENCE|cut short|{what}|{fetched:?}|{:?}|Git {git}: {said}", cloned.as_ref().err());
            if fetched.is_ok() || !got.is_empty() {
                wrong.push(format!("fetch, {what}: {fetched:?} {got}"));
            }
            if cloned.is_ok() || target.exists() {
                wrong.push(format!("clone, {what}: {cloned:?} {}", target.exists()));
            }
        } else {
            if fetched.is_err() || got != tip {
                wrong.push(format!("fetch, {what}: {fetched:?} {got}"));
            }
            if cloned.is_err() || run_git(&target, &["rev-parse", "HEAD"]) != tip {
                wrong.push(format!("clone, {what}: {cloned:?}"));
            }
            if !git {
                wrong.push(format!("Git, {what}: {said}"));
            }
        }
        all.lock().unwrap().extend(wrong);
    });
    let wrong = all.into_inner().unwrap();
    assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
}
