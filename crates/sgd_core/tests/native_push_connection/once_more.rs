//! A push that went as one request on the connection of the list, and that connection ended without a byte of an answer. It may
//! have ended before the push came, or after the server took it. Git sends the push again. The engine reads the server's list
//! first: everything as before, the same push goes once more, on a connection of its own; everything as pushed, it has arrived;
//! anything else stays "may have arrived". The server compares the old values, so it never takes both. (Not with WinHTTP, which
//! looks after its connections itself.)

use super::sign_in::{Size, through};
use super::*;
use harness::try_git;
use std::time::{Duration, Instant};

/// Pushes to such a server until one push went on the connection of the list (on a busy machine more than a second can pass
/// before it), and looks at that one.
fn on_the_lists_connection(
    name: &str,
    secure: bool,
    options: &[&str],
    ready: impl Fn(&Place),
    look: impl Fn(&Place, anyhow::Result<()>),
) {
    for round in 0..5 {
        let place = watched(&format!("om-{name}-{round}"), secure, options);
        ready(&place);
        let pushed = place.push();
        if went_with_the_list(&place) {
            return look(&place, pushed);
        }
    }
    panic!("five pushes, and each opened a connection of its own");
}

fn went_with_the_list(place: &Place) -> bool {
    let served = place.served();
    let at = served.iter().position(|line| line.ends_with("POST")).unwrap();
    served[at].split(' ').next() == served[at - 1].split(' ').next()
}

/// The server's repository writes a reflog, and a line for each run of post-receive.
fn watched(name: &str, secure: bool, options: &[&str]) -> Place {
    let place = Place::new(name, secure, options);
    run_git(&place.bare, &["config", "core.logAllRefUpdates", "always"]);
    harness::write_hook(&place.bare, "post-receive", "#!/bin/sh\ncat > /dev/null\necho ran >> post-receive.log\n");
    place
}

/// How often the server's branch was changed, and how often post-receive ran.
fn updates(place: &Place) -> (usize, usize) {
    let lines = |path: PathBuf| std::fs::read_to_string(path).unwrap_or_default().lines().count();
    (lines(place.bare.join("logs/refs/heads/main")), lines(place.bare.join("post-receive.log")))
}

fn has_it(place: &Place) -> bool {
    run_git(&place.bare, &["rev-parse", "main"]) == run_git(&place.work, &["rev-parse", "main"])
}

fn is_unsure(pushed: anyhow::Result<()>) -> PushEnd {
    let error = pushed.unwrap_err();
    push_unsure(&error).unwrap_or_else(|| panic!("{error:#}")).end.clone()
}

#[test]
fn a_push_that_arrived_without_an_answer_is_done() {
    gated!();
    for secure in [false, true] {
        on_the_lists_connection(
            "taken",
            secure,
            &["--drop-push"],
            |_| (),
            |place, pushed| {
                pushed.unwrap_or_else(|error| panic!("{error:#}"));
                assert!(has_it(place));
                assert_eq!((updates(place), place.posts()), ((1, 1), 1), "https {secure}");
                let ours = run_git(&place.work, &["rev-parse", "refs/remotes/origin/main"]);
                assert_eq!(ours, run_git(&place.work, &["rev-parse", "main"]), "the branch that follows it");
            },
        );
    }
}

#[test]
fn a_push_that_did_not_arrive_goes_once_more() {
    gated!();
    let asks = ["--user", USER, "--password", PASSWORD];
    for secure in [false, true] {
        for sign_in in [false, true] {
            let mut options = vec!["--lose-push", "1"];
            options.extend(if sign_in { &asks[..] } else { &[] });
            let ready = |place: &Place| {
                if sign_in {
                    place.sign_in(PASSWORD);
                }
                // (the hook has seen the push once)
                harness::write_hook(
                    &place.work.join(".git"),
                    "pre-push",
                    "#!/bin/sh\ncat > /dev/null\necho ran >> ran.log\n",
                );
            };
            on_the_lists_connection("lost", secure, &options, ready, |place, pushed| {
                pushed.unwrap_or_else(|error| panic!("{error:#}"));
                assert!(has_it(place));
                assert_eq!((updates(place), place.posts()), ((1, 1), 2), "https {secure}, sign-in {sign_in}");
                assert_eq!(std::fs::read_to_string(place.work.join("ran.log")).unwrap(), "ran\n");
                let served = place.served();
                let on = |line: &String| line.split(' ').next().unwrap().to_string();
                assert_ne!(on(&served[served.len() - 1]), on(&served[served.len() - 2]), "{served:?}");
            });
        }
        on_the_lists_connection(
            "lost-twice",
            secure,
            &["--lose-push", "9"],
            |_| (),
            |place, pushed| {
                assert!(matches!(is_unsure(pushed), PushEnd::Interrupted(_)));
                assert_eq!((updates(place), place.posts()), ((0, 0), 2), "once more, and no more than that");
            },
        );
    }
}

/// The server gets to the first push after its list was read: it takes one of the two, whichever comes first.
#[test]
fn a_server_that_is_late_takes_one_of_two_pushes() {
    gated!();
    on_the_lists_connection(
        "late-first",
        false,
        &["--late-push", "0.5", "--next-push-waits", "2"],
        |_| (),
        |place, pushed| {
            let PushEnd::Interrupted(why) = is_unsure(pushed) else { panic!("interrupted") };
            assert!(why.contains("sent once more") && why.contains("refused"), "{why}");
            assert!(has_it(place));
            assert_eq!((updates(place), place.posts()), ((1, 1), 2));
        },
    );
    on_the_lists_connection(
        "late-second",
        false,
        &["--late-push", "2"],
        |_| (),
        |place, pushed| {
            pushed.unwrap_or_else(|error| panic!("{error:#}"));
            // (the first one gets to Git now, and is refused)
            let limit = Instant::now() + Duration::from_secs(30);
            while place.sent().len() < 2 && Instant::now() < limit {
                std::thread::sleep(Duration::from_millis(50));
            }
            assert_eq!(place.sent().len(), 2);
            assert!(has_it(place));
            assert_eq!((updates(place), place.posts()), ((1, 1), 2));
        },
    );
}

/// One of two references was taken; another branch value is there; the answer had begun: nothing is sent again.
#[test]
fn what_is_not_clear_is_not_sent_again() {
    gated!();
    let ready = |place: &Place| {
        run_git(&place.work, &["tag", "-a", "-m", "a tag", "v1"]);
        run_git(&place.work, &["config", "push.followTags", "true"]);
        let refuses = "#!/bin/sh\ncase \"$1\" in refs/tags/*) exit 1;; esac\n";
        harness::write_hook(&place.bare, "update", refuses);
    };
    on_the_lists_connection("part", false, &["--drop-push"], ready, |place, pushed| {
        assert!(matches!(is_unsure(pushed), PushEnd::Interrupted(_)));
        assert!(has_it(place) && run_git(&place.bare, &["tag"]).is_empty());
        assert_eq!((updates(place), place.posts()), ((1, 1), 1));
    });
    // (post-receive, as somebody else would, moves the branch on before the list is read)
    let moves = |place: &Place| {
        let git = init().git.to_string_lossy().replace('\\', "/");
        let script = format!("#!/bin/sh\ncat > /dev/null\n'{git}' update-ref refs/heads/main main~1\n");
        harness::write_hook(&place.bare, "post-receive", &script);
        run_git(&place.work, &["commit", "--quiet", "--allow-empty", "-m", "one more"]);
    };
    on_the_lists_connection("moved", false, &["--drop-push"], moves, |place, pushed| {
        assert!(matches!(is_unsure(pushed), PushEnd::Interrupted(_)));
        assert_eq!(place.posts(), 1);
    });
    on_the_lists_connection(
        "one-byte",
        false,
        &["--one-byte"],
        |_| (),
        |place, pushed| {
            assert!(matches!(is_unsure(pushed), PushEnd::Interrupted(_)));
            assert_eq!((updates(place), place.posts()), ((1, 1), 1));
        },
    );
}

#[test]
fn a_cancel_after_the_connection_ended_sends_nothing_again() {
    gated!();
    for round in 0..5 {
        let place = watched(&format!("om-cancel-{round}"), false, &["--lose-push", "1", "--next-list-waits", "3"]);
        let cancel = Cancel::new();
        let (stop, log) = (cancel.clone(), place.server.log.clone());
        let waiting = std::thread::spawn(move || {
            let limit = Instant::now() + Duration::from_secs(60);
            // (the list after the push has been asked for)
            let asked = || served(&log).iter().skip_while(|line| !line.ends_with("POST")).count() > 1;
            while !asked() && Instant::now() < limit {
                std::thread::sleep(Duration::from_millis(10));
            }
            stop.cancel();
        });
        let location = place.git.open(&place.work).unwrap();
        let begun = Instant::now();
        let pushed = place.git.push_with_progress(&location, "main", Some("origin"), None, &cancel, None);
        let took = begun.elapsed();
        cancel.cancel();
        if !went_with_the_list(&place) {
            continue; // (a new connection, and no list after it: the waiting thread ends with its limit)
        }
        waiting.join().unwrap();
        assert!(matches!(is_unsure(pushed), PushEnd::Cancelled));
        assert!(took < Duration::from_secs(3), "{took:?}");
        std::thread::sleep(Duration::from_secs(3));
        assert_eq!((updates(&place), place.posts()), ((0, 0), 1));
        return;
    }
    panic!("five pushes, and each opened a connection of its own");
}

/// The end comes at any moment after the answer: the push arrives, as with Git, which is asked the same. (Of a push of most of a
/// megabyte Git's own fails now and then, when the end comes while it is sent: "Send failure: Broken pipe".)
#[test]
fn a_small_push_arrives_whenever_the_connection_ends() {
    gated!();
    let rows: Vec<_> = ["0", "1", "10", "50"]
        .iter()
        .flat_map(|late| [(false, false), (true, false), (false, true)].map(|(secure, proxy)| (*late, secure, proxy)))
        .flat_map(|(late, secure, proxy)| [Size::Small, Size::Middle].map(|size| (late, secure, proxy, size)))
        .collect();
    side_by_side(&rows, |&(late, secure, by_proxy, size)| {
        for git in [false, true] {
            let what =
                format!("closed {late} ms after an answer, https {secure}, by a proxy {by_proxy}, {size:?}, Git {git}");
            let closing = ["--close-silently", "--close-late", late];
            let place = Place::with_size("om-ends", secure, if by_proxy { &[] } else { &closing }, size);
            let proxy = by_proxy.then(|| harness::proxy(&format!("om-late-{late}"), &closing));
            if let Some(proxy) = &proxy {
                through(&place, proxy, None);
            }
            if git {
                let (worked, said) = try_git(&place.work, &["-c", "http.sslVerify=false", "push", "origin", "main"]);
                if !worked {
                    println!("EVIDENCE|Git's push failed|{what}|{}", said.replace('\n', " / "));
                    continue;
                }
            } else {
                let asked = || (place.served(), proxy.as_ref().map(Server::log_lines));
                place.push().unwrap_or_else(|error| panic!("{what}: {error:#}\n{:?}", asked()));
            }
            assert!(place.arrived(), "{what}");
            assert_eq!(place.sent().len(), 1, "{what}: the server got it once");
        }
    });
}
