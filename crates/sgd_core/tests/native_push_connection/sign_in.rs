//! A push that is refused by its own request. A server, or a proxy, may be open for reading and ask for a sign-in only when
//! objects are sent. What Git 2.56.1 does there is in `artifacts/nogit/design/push-refused-behaviour.md`, from runs; this is
//! the same with the engine. A push up to `http.postBuffer` (1 MiB when it is not set) goes as one request, and the same bytes
//! go again with the sign-in; a larger one is preceded by a request of 4 bytes that settles it, and goes out once.

use super::*;
use sgd_core::{SignInReason, TimedOut, needs_sign_in};
use std::time::{Duration, Instant};

const WRONG: &str = "not-the-password";
pub(super) const ASKS: [&str; 5] = ["--user", USER, "--password", PASSWORD, "--open-list"];

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Sent {
    port: String,
    size: String,
    signed: bool,
    status: u16,
    digest: String,
}

impl Sent {
    /// The server gave a push to Git, whether or not it answered (0).
    pub(super) fn is_taken(&self) -> bool {
        self.size != "4" && matches!(self.status, 0 | 200)
    }
}

/// Commits a file of so many bytes that nothing makes smaller.
pub(super) fn commit_large(work: &Path, bytes: usize) {
    let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
    let content: Vec<u8> = (0..bytes)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 32) as u8
        })
        .collect();
    std::fs::write(work.join("big.bin"), content).unwrap();
    run_git(work, &["add", "big.bin"]);
    run_git(work, &["commit", "--quiet", "-m", "big"]);
}

/// How much the push has: less than a small request, most of the megabyte that is kept, or more.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Size {
    Small,
    Middle,
    Large,
}

impl Place {
    pub(super) fn with_size(name: &str, secure: bool, options: &[&str], size: Size) -> Place {
        let name = format!("ps-{name}-{size:?}");
        let bytes = match size {
            Size::Small => return Place::new(&name, secure, options),
            Size::Middle => 900_000,
            Size::Large => 3_000_000,
        };
        let small = Place::made();
        let made = made_once(&format!("place-{size:?}"), |folder| {
            copy_all(&small, folder);
            let work = folder.join("work");
            commit_large(&work, bytes);
        });
        Place::from(&made, &name, secure, options)
    }

    pub(super) fn sign_in(&self, password: &str) {
        let address = run_git(&self.work, &["remote", "get-url", "origin"]);
        self.git.set_session_credential(&address, USER, password);
    }

    pub(super) fn sent(&self) -> Vec<Sent> {
        let text = std::fs::read_to_string(format!("{}.pushes", self.server.log.display())).unwrap_or_default();
        text.lines()
            .map(|line| {
                let part: Vec<&str> = line.split(' ').collect();
                Sent {
                    port: part[0].into(),
                    size: part[1].into(),
                    signed: part[2] == "auth",
                    status: part[3].parse().unwrap(),
                    digest: part[4].into(),
                }
            })
            .collect()
    }

    /// `whole`, `ask` (4 bytes) or `chunked`, `+` with a sign-in, and the status.
    pub(super) fn story(&self) -> String {
        let one = |sent: &Sent| {
            let kind = match sent.size.as_str() {
                "4" => "ask",
                "chunked" => "chunked",
                _ => "whole",
            };
            format!("{kind}{} {}", if sent.signed { "+" } else { "" }, sent.status)
        };
        self.sent().iter().map(one).collect::<Vec<_>>().join(", ")
    }
}

/// The requests went as `wanted`. WinHTTP sends some by itself (for NTLM, or on a connection that was closed), so on Windows they
/// are shown only.
#[track_caller]
pub(super) fn went(place: &Place, wanted: &str, what: &str) {
    let story = place.story();
    if cfg!(windows) {
        println!("EVIDENCE|push requests|{what}|{}|{story}", if story == wanted { "as elsewhere" } else { wanted });
    } else {
        assert_eq!(story, wanted, "{what}");
    }
}

/// The push failed as an ordinary error: nothing says that it may have arrived, and it has not.
pub(super) fn is_no_push(place: &Place, error: &anyhow::Error) {
    assert!(push_unsure(error).is_none(), "{error:#}");
    assert!(!format!("{error:#}").contains("may have"), "{error:#}");
    assert!(!place.arrived());
}

/// Each way and each size, beside each other.
pub(super) fn both(run: impl Fn(bool, Size) + Sync) {
    side_by_side(&ways(), |&(secure, size)| run(secure, size));
}

pub(super) fn ways() -> Vec<(bool, Size)> {
    [false, true]
        .iter()
        .flat_map(|secure| [Size::Small, Size::Middle, Size::Large].map(|size| (*secure, size)))
        .collect()
}

#[test]
fn a_push_arrives_when_the_server_asks_only_there() {
    gated!();
    both(|secure, size| {
        for in_the_address in [false, true] {
            let place = Place::with_size(&format!("asks-{in_the_address}"), secure, &ASKS, size);
            if in_the_address {
                let address = run_git(&place.work, &["remote", "get-url", "origin"]);
                let signed = address.replace("://", &format!("://{USER}:{PASSWORD}@"));
                run_git(&place.work, &["remote", "set-url", "origin", &signed]);
            } else {
                place.sign_in(PASSWORD);
            }
            place.push().unwrap_or_else(|error| panic!("{size:?}, https {secure}: {error:#}"));
            assert!(place.arrived());
            let wanted = if size == Size::Large { "ask 401, ask+ 200, chunked+ 200" } else { "whole 401, whole+ 200" };
            went(&place, wanted, &format!("{size:?}, https {secure}"));
            if size != Size::Large {
                let sent = place.sent();
                let same = |one: &Sent| (&one.size, &one.digest) == (&sent[0].size, &sent[0].digest);
                assert!(sent.iter().all(same), "the same bytes again: {sent:?}");
            }
        }
    });
}

/// The 401 comes before the body was read, and the connection is closed: the answer is found all the same.
#[test]
fn a_push_arrives_when_the_server_asks_before_it_reads() {
    gated!();
    let mut options = ASKS.to_vec();
    options.extend(["--refuse-unread", "401"]);
    both(|secure, size| {
        let place = Place::with_size("unread", secure, &options, size);
        place.sign_in(PASSWORD);
        place.push().unwrap_or_else(|error| panic!("{size:?}, https {secure}: {error:#}"));
        assert!(place.arrived());
        let wanted = if size == Size::Large { "ask 401, ask+ 200, chunked+ 200" } else { "whole 401, whole+ 200" };
        went(&place, wanted, &format!("{size:?}, https {secure}"));
        let sent = place.sent();
        assert_ne!(sent[0].port, sent[sent.len() - 1].port, "a new connection");
    });
}

/// Without a sign-in, and with a wrong one: the person is asked, once, about the address that asked, and nothing more is sent.
#[test]
fn the_question_names_the_address_and_nothing_has_arrived() {
    gated!();
    both(|secure, size| {
        for wrong in [false, true] {
            let place = Place::with_size(&format!("question-{wrong}"), secure, &ASKS, size);
            if wrong {
                place.sign_in(WRONG);
            }
            let error = place.push().unwrap_err();
            let asked = needs_sign_in(&error).unwrap_or_else(|| panic!("{size:?}, https {secure}: {error:#}"));
            assert_eq!(asked.reason, if wrong { SignInReason::Rejected } else { SignInReason::NothingStored });
            assert!(asked.url.contains(&format!("127.0.0.1:{}", place.server.port)), "{}", asked.url);
            is_no_push(&place, &error);
            let way = if size == Size::Large { "ask" } else { "whole" };
            let wanted = if wrong { format!("{way} 401, {way}+ 401") } else { format!("{way} 401") };
            went(&place, &wanted, &format!("{size:?}, https {secure}"));
            // the answer to the question, and the push again
            place.sign_in(PASSWORD);
            place.push().unwrap_or_else(|error| panic!("{size:?}, https {secure}: {error:#}"));
            assert!(place.arrived());
        }
    });
}

/// 403: one request, and nobody is asked. Read or not, and also when it comes while a large pack is on its way.
#[test]
fn a_push_that_is_not_allowed_is_refused() {
    gated!();
    both(|secure, size| {
        for (name, options) in [
            ("read", &["--push-status", "403"][..]),
            ("unread", &["--refuse-unread", "403"]),
            ("in-the-pack", &["--refuse-in-pack", "403"]),
        ] {
            if name == "in-the-pack" && size != Size::Large {
                continue;
            }
            let place = Place::with_size(&format!("forbidden-{name}"), secure, options, size);
            place.sign_in(PASSWORD);
            let error = place.push().unwrap_err();
            let said = format!("{error:#}");
            // (Windows drops an answer that has come when the connection is reset. If WinHTTP was given all of the push before, a 403
            // to the small request doesn't say that the push was refused, and it is told as open.)
            if cfg!(windows) && name == "unread" && size != Size::Large && push_unsure(&error).is_some() {
                println!("EVIDENCE|push requests|403 is lost, {size:?}, https {secure}|{}|{said}", place.story());
                assert!(!place.arrived());
                continue;
            }
            is_no_push(&place, &error);
            // (Windows drops an answer that has come when the connection is reset, so in the middle of a pack the reason can be
            // lost there; what `is_no_push` asks for stays)
            if cfg!(windows) && name == "in-the-pack" {
                println!("EVIDENCE|push requests|403 in the pack, https {secure}|{said}");
            } else {
                assert!(said.contains("HTTP 403") && said.contains("The remote was not changed."), "{name}: {said}");
            }
            let wanted = match (name, size) {
                ("in-the-pack", _) => "ask 200, chunked 403",
                (_, Size::Large) => "ask 403",
                _ => "whole 403",
            };
            went(&place, wanted, &format!("{name}, {size:?}, https {secure}"));
        }
    });
}

/// The sign-in was settled, and the server asks again while the pack is on its way. That can't go again.
#[test]
fn a_question_in_the_middle_of_a_large_pack_is_a_refusal() {
    gated!();
    for secure in [false, true] {
        let place = Place::with_size("asks-late", secure, &["--refuse-in-pack", "401"], Size::Large);
        place.sign_in(PASSWORD);
        let error = place.push().unwrap_err();
        is_no_push(&place, &error);
        println!("asked in the pack, https {secure}: {error:#}");
        // (on Windows the connection ends with the answer, and the reason can be lost)
        let said = format!("{error:#}");
        assert!(cfg!(windows) || (said.contains("when the pack came") && said.contains("http.postBuffer")), "{said}");
        went(&place, "ask 200, chunked 401", &format!("asked in the pack, https {secure}"));
    }
}

/// A broken connection: ordinary while nothing of the pack is out, and open after that. One that was taken is never sent again.
#[test]
fn only_a_request_with_the_pack_can_have_arrived() {
    gated!();
    both(|secure, size| {
        let place = Place::with_size("dropped", secure, &["--drop-push"], size);
        let pushed = place.push();
        let posts = place.posts();
        if size == Size::Large {
            is_no_push(&place, &pushed.unwrap_err());
            println!("EVIDENCE|push requests|dropped, https {secure}|the small one went {posts} times");
            assert!(cfg!(windows) || posts <= 2, "the small request may go twice: {posts}");
        } else {
            // (on the connection of the list, the server's list says afterwards that it arrived: `once_more`)
            if cfg!(windows) || place.served()[1] != "0 POST" {
                let error = pushed.unwrap_err();
                assert!(push_unsure(&error).is_some(), "{error:#}");
            } else {
                assert!(pushed.is_ok(), "{pushed:?}");
            }
            assert!(place.arrived());
            // (WinHTTP's client asks once with the small request whether a sign-in was wanted, as there was none: `cut_off`. This
            // server drops that, too, and a small request that got no answer goes once more, on a new connection, as before a large
            // push.)
            let small = place.sent().iter().filter(|sent| sent.size == "4").count();
            assert_eq!(posts - small, 1);
            assert!(small == 0 || (cfg!(windows) && small <= 2), "the small request may go twice: {small}");
        }
    });
}

/// `http.postBuffer` says how much is kept in memory, never more than 16 MiB; a value Git refuses counts as not set.
#[test]
fn the_way_changes_at_http_post_buffer() {
    gated!();
    let place = Place::with_size("buffer", false, &ASKS, Size::Large);
    place.sign_in(PASSWORD);
    const WHOLE: &str = "whole 401, whole+ 200";
    const ASK: &str = "ask 401, ask+ 200, chunked+ 200";
    let mut seen = 0;
    let mut push = |value: Option<&str>, wanted: &str| {
        let log = PathBuf::from(format!("{}.pushes", place.server.log.display()));
        let _ = std::fs::remove_file(&log);
        run_git(&place.bare, &["update-ref", "refs/heads/main", &run_git(&place.work, &["rev-parse", "HEAD~2"])]);
        if let Some(value) = value {
            run_git(&place.work, &["config", "http.postBuffer", value]);
        }
        place.push().unwrap_or_else(|error| panic!("{value:?}: {error:#}"));
        assert!(place.arrived(), "{value:?}");
        went(&place, wanted, &format!("{value:?}"));
        seen += 1;
        place.sent()[0].size.parse::<usize>().unwrap()
    };
    push(None, ASK);
    let bytes = push(Some("5m"), WHOLE);
    push(Some(&bytes.to_string()), WHOLE);
    push(Some(&(bytes - 1).to_string()), ASK);
    push(Some("lots"), ASK);
    push(Some(""), ASK);
    push(Some("3g"), WHOLE);
    assert_eq!(seen, 7);
    // a push of some hundred bytes
    let small = Place::with_size("buffer", false, &ASKS, Size::Small);
    small.sign_in(PASSWORD);
    for value in ["0", "-1", "1", "100"] {
        let _ = std::fs::remove_file(format!("{}.pushes", small.server.log.display()));
        run_git(&small.bare, &["update-ref", "refs/heads/main", &run_git(&small.work, &["rev-parse", "HEAD~1"])]);
        run_git(&small.work, &["config", "http.postBuffer", value]);
        small.push().unwrap_or_else(|error| panic!("{value}: {error:#}"));
        went(&small, ASK, &format!("http.postBuffer = {value}"));
    }
}

#[test]
fn no_more_than_sixteen_megabytes_are_kept() {
    gated!();
    let place = Place::with_size("most", false, &ASKS, Size::Small);
    place.sign_in(PASSWORD);
    harness::commit_bulk(&place.work, "bulk", 20, 1_000_000, "much");
    run_git(&place.work, &["config", "http.postBuffer", "100m"]);
    place.push().unwrap_or_else(|error| panic!("{error:#}"));
    assert!(place.arrived());
    let story = place.story();
    println!("20 MB with http.postBuffer = 100m: {story}");
    let received = place
        .server
        .header_log()
        .iter()
        .filter_map(|line| line.split("body=").nth(1)?.split(' ').next()?.parse::<usize>().ok())
        .max();
    assert!(received.unwrap() > 16 * 1024 * 1024, "the content must not compress: {received:?}");
    went(&place, "ask 401, ask+ 200, chunked+ 200", "20 MB");
}

/// The answer to a push that leads elsewhere is not followed, and the sign-in does not go there.
#[test]
fn a_redirect_of_the_push_is_not_followed() {
    gated!();
    for size in [Size::Small, Size::Large] {
        let other = Place::with_size("redirect-to", false, &ASKS, Size::Small);
        let target = format!("http://127.0.0.1:{}", other.server.port);
        let options = [
            "--redirect-from",
            "/a.git/git-receive-pack",
            "--redirect-to",
            "/a.git/git-receive-pack",
            "--redirect-host",
            &target,
        ];
        let place = Place::with_size("redirect", false, &options, size);
        place.sign_in(PASSWORD);
        let error = place.push().unwrap_err();
        let said = format!("{error:#}");
        println!("redirected, {size:?}: {said}");
        assert!(said.contains(&format!("sent the push to {target}/a.git and did not report taking it")), "{said}");
        assert!(run_git(&place.work, &["for-each-ref", "refs/remotes"]).is_empty(), "no tracking branch");
        assert!(!place.arrived() && !other.arrived());
        assert_eq!(other.sent(), Vec::new(), "nothing goes to the other server");
        assert!(push_unsure(&error).is_none(), "{said}");
        assert_eq!(place.sent().len(), 1);

        // to another path of the same server
        let place = Place::with_size(
            "redirect-self",
            false,
            &[
                "--redirect-from",
                "/a.git/git-receive-pack",
                "--redirect-to",
                "/b.git/git-receive-pack",
                "--redirect-host",
                "self",
            ],
            size,
        );
        let error = place.push().unwrap_err();
        let said = format!("{error:#}");
        assert!(said.contains("sent the push to another address and did not report taking it"), "{said}");
        assert!(push_unsure(&error).is_none() && !place.arrived());
        assert_eq!(place.sent().len(), 1);
    }
}

/// A server may put a sign-in into the address it leads to. It is somebody's secret, and in no message.
/// (Two things see to that: libgit2 leaves the user part out of its own message, and `redirect_of_a_push` out of what it shows.
/// So this test doesn't notice when only one of the two is gone.)
#[test]
fn a_sign_in_in_the_address_of_a_redirect_is_not_shown() {
    gated!();
    for size in [Size::Small, Size::Large] {
        let other = Place::with_size("redirect-secret-to", false, &[], Size::Small);
        for (user, secrets) in [
            ("mallory:hidden-word@", &["mallory", "hidden-word"][..]),
            ("hidden-token@", &["hidden-token"]),
            ("mallory:hidden@word@", &["mallory", "hidden", "word@"]),
            ("mallory:hidden%40word@", &["mallory", "hidden", "word@"]),
        ] {
            let push = |port: u16| {
                let target = format!("http://{user}127.0.0.1:{port}");
                let from = "/a.git/git-receive-pack";
                let options = ["--redirect-from", from, "--redirect-to", from, "--redirect-host", &target];
                let place = Place::with_size("redirect-secret", false, &options, size);
                let error = place.push().unwrap_err();
                assert!(!place.arrived() && push_unsure(&error).is_none(), "{error:#}");
                format!("{error:#}\n{error:?}")
            };
            let said = push(other.server.port);
            assert!(
                said.contains(&format!("sent the push to http://127.0.0.1:{}/a.git and did not", other.server.port)),
                "{said}"
            );
            for secret in secrets {
                assert!(!said.contains(secret), "{user}, {size:?}: {said}");
            }
        }
        assert_eq!(other.sent(), Vec::new(), "nothing goes to the other server");
    }
}

/// (Windows goes to 127.0.0.1 without the proxy, so the server has a name here that the proxy alone knows.)
pub(super) fn through(place: &Place, proxy: &Server, user: Option<&str>) {
    let address = format!("http://git.example.test:{}/a.git", place.server.port);
    run_git(&place.work, &["remote", "set-url", "origin", &address]);
    let user = user.map(|user| format!("{user}@")).unwrap_or_default();
    run_git(&place.work, &["config", "http.proxy", &format!("http://{user}127.0.0.1:{}", proxy.port)]);
}

/// Whether the proxy's answer to a push with a wrong sign-in is lost. One that closes the connection and has not read the push resets
/// it, and Windows drops an answer that has come then. If WinHTTP was given all of the push before, nobody knows whether it arrived,
/// and the person reads that the push may have arrived. (One without a sign-in goes again when its question is lost: `cut_off`.)
/// Seen once, on Windows Server 2022, and in none of the 20 rounds after that (10 each on Server 2022 and 2025). The question before
/// it was lost in 16 of these 20, and the push went on each time.
fn is_answer_lost(error: &anyhow::Error, reads_the_push: bool, size: Size) -> bool {
    let unsure = push_unsure(error).is_some_and(|unsure| matches!(unsure.end, PushEnd::Interrupted(_)));
    cfg!(windows) && !reads_the_push && size != Size::Large && unsure
}

/// 407 from a proxy that asks only for a push: with the sign-in in the proxy's address it arrives, and after it the server may
/// ask for its own. Without one, or with a wrong one, the push is refused, and the proxy is what the message names.
#[test]
fn a_proxy_that_asks_at_the_push() {
    gated!();
    let right = format!("{USER}:{PASSWORD}");
    let auth = format!("basic:{right}");
    // (each has a proxy of its own, whose requests are counted)
    side_by_side(
        &[("keep", Some("--keep-alive")), ("close", None), ("silent", Some("--close-silently"))],
        |&(kind, more)| {
            let mut options = vec!["--auth", auth.as_str(), "--open-list", "--log-heads"];
            options.extend(more);
            let proxy = harness::proxy(&format!("ps-{kind}"), &options);
            for size in [Size::Small, Size::Middle, Size::Large] {
                for server_asks in [false, true] {
                    let ask = if server_asks { &ASKS[..] } else { &[] };
                    let place = Place::with_size(&format!("proxy-{kind}-{server_asks}"), false, ask, size);
                    through(&place, &proxy, Some(&right));
                    place.sign_in(PASSWORD);
                    let what = format!("{kind}, {size:?}, {server_asks}");
                    place.push().unwrap_or_else(|error| panic!("{what}: {error:#}: {:?}", at_the_proxy(&proxy)));
                    assert!(place.arrived());
                    let wanted = match (size, server_asks) {
                        (Size::Large, false) => "ask 200, chunked 200",
                        (Size::Large, true) => "ask 401, ask+ 200, chunked+ 200",
                        (_, false) => "whole 200",
                        (_, true) => "whole 401, whole+ 200",
                    };
                    went(&place, wanted, &format!("{kind}, {size:?}"));
                }
                let wrong = format!("{USER}:{WRONG}");
                for user in [None, Some(wrong.as_str())] {
                    let place = Place::with_size(&format!("proxy-{kind}-no"), false, &[], size);
                    through(&place, &proxy, user);
                    let before = at_the_proxy(&proxy).len();
                    let error = place.push().unwrap_err();
                    let said = format!("{error:#}");
                    assert!(needs_sign_in(&error).is_none(), "the server's sign-in is not asked for: {said}");
                    if user.is_some() && is_answer_lost(&error, kind == "keep", size) {
                        assert!(!place.arrived() && place.sent().is_empty(), "{kind}, {size:?}: {said}");
                        assert!(said.contains("it may have arrived. Fetch to check."), "{kind}, {size:?}: {said}");
                        let seen = at_the_proxy(&proxy).split_off(before);
                        println!("EVIDENCE|the proxy's answer is lost|{kind}, {size:?}, {user:?}|{seen:?}|{said}");
                        continue;
                    }
                    is_no_push(&place, &error);
                    assert!(said.contains("proxy") && said.contains("HTTP 407"), "{kind}, {size:?}: {said}");
                    assert_eq!(place.sent(), Vec::new());
                    let posts = at_the_proxy(&proxy)[before..].iter().filter(|(_, method)| method == "POST").count();
                    println!(
                        "EVIDENCE|push requests|a proxy that refuses: {kind}, {size:?}, {}|{posts}",
                        user.is_some()
                    );
                    assert!(cfg!(windows) || posts == if user.is_some() { 2 } else { 1 }, "{kind}, {size:?}: {posts}");
                }
            }
        },
    );
}

/// A server or a proxy may close the connection after any answer without saying so, and the end gets here a moment later than the
/// answer. The small request before a large push has its answer then, a look at the connection shows nothing, and the push would
/// go into it: some of it is out, and nobody knows whether it arrived. So it goes on a connection of its own.
/// (WinHTTP looks after its connections itself.)
#[cfg(not(windows))]
#[test]
fn a_large_push_does_not_meet_a_connection_that_is_about_to_end() {
    gated!();
    let rows: Vec<_> = ["0", "1", "10", "50", "300"]
        .iter()
        .flat_map(|late| [(false, false), (true, false), (false, true)].map(|(secure, proxy)| (*late, secure, proxy)))
        .flat_map(|(late, secure, proxy)| [false, true].map(|asks| (late, secure, proxy, asks)))
        .collect();
    side_by_side(&rows, |&(late, secure, by_proxy, asks)| {
        let what = format!("closed {late} ms after an answer, https {secure}, by a proxy {by_proxy}, sign-in {asks}");
        let closing = ["--close-silently", "--close-late", late];
        let mut options = if by_proxy { vec![] } else { closing.to_vec() };
        options.extend(if asks { &ASKS[..] } else { &[] });
        let place = Place::with_size("ends-late", secure, &options, Size::Large);
        let proxy = by_proxy.then(|| harness::proxy(&format!("ps-late-{late}"), &closing));
        if let Some(proxy) = &proxy {
            through(&place, proxy, None);
        }
        if asks {
            place.sign_in(PASSWORD);
        }
        let asked = || (place.served(), proxy.as_ref().map(Server::log_lines));
        place.push().unwrap_or_else(|error| panic!("{what}: {error:#}\n{:?}", asked()));
        assert!(place.arrived(), "{what}");
        let wanted = if asks { "ask 401, ask+ 200, chunked+ 200" } else { "ask 200, chunked 200" };
        assert_eq!(place.story(), wanted, "{what}");
        let sent = place.sent();
        assert_ne!(sent[sent.len() - 2].port, sent[sent.len() - 1].port, "{what}");
    });
}

/// A server that has answered another request on its connection keeps it open, so a large push pays for no connection. The small
/// request may wait for longer than a second on the one of the list, as it can go again.
#[cfg(not(windows))]
#[test]
fn a_large_push_stays_on_a_connection_that_is_kept_open() {
    gated!();
    for secure in [false, true] {
        for hook in ["0", "1.2"] {
            let place = Place::with_size(&format!("kept-{hook}"), secure, &[], Size::Large).slow_hook(hook);
            place.push().unwrap_or_else(|error| panic!("{error:#}"));
            assert!(place.arrived());
            assert_eq!(place.served(), ["0 GET", "0 POST", "0 POST"], "https {secure}, {hook} s after the list");
        }
        // (and where the list's connection has ended meanwhile, nothing shows that this server keeps one)
        let place = Place::with_size("kept-not", secure, &["--idle-ms", "100"], Size::Large).slow_hook("0.4");
        place.push().unwrap_or_else(|error| panic!("{error:#}"));
        assert!(place.arrived());
        assert_eq!(place.served(), ["0 GET", "1 POST", "2 POST"], "https {secure}");
    }
}

/// Cancel while the small request waits: nothing of the pack is out, and nothing goes out. While the whole push waits for its
/// answer: it may have arrived.
#[test]
fn a_cancel_before_the_pack_is_out_sends_nothing() {
    gated!();
    for size in [Size::Large, Size::Small] {
        let place = Place::with_size("cancel", false, &["--slow-push", "3"], size);
        let cancel = Cancel::new();
        let stop = cancel.clone();
        let log = place.server.log.clone();
        let waiting = std::thread::spawn(move || {
            let limit = Instant::now() + Duration::from_secs(60);
            while !served(&log).iter().any(|line| line.ends_with("POST")) && Instant::now() < limit {
                std::thread::sleep(Duration::from_millis(10));
            }
            std::thread::sleep(Duration::from_millis(200));
            stop.cancel();
        });
        let location = place.git.open(&place.work).unwrap();
        let error = place.git.push_with_progress(&location, "main", Some("origin"), None, &cancel, None).unwrap_err();
        waiting.join().unwrap();
        if size == Size::Large {
            assert!(sgd_core::is_cancelled(&error), "{error:#}");
            std::thread::sleep(Duration::from_secs(4));
            is_no_push(&place, &error);
            assert_eq!(place.posts(), 1);
        } else {
            let unsure = push_unsure(&error).unwrap_or_else(|| panic!("{error:#}"));
            assert!(matches!(unsure.end, PushEnd::Cancelled), "{unsure:?}");
        }
        assert!(error.downcast_ref::<TimedOut>().is_none());
    }
}

/// A server may say "go on", and send the head of its answer, before it has read the pack: the rest goes out all the same. When it
/// is slow, all of the pack is on its way by then, and "go on" is not taken for the answer.
#[test]
fn an_answer_that_begins_early_does_not_stop_the_push() {
    gated!();
    for secure in [false, true] {
        for late in ["0", "1.5"] {
            let options = ["--answer-first", "--answer-late", late];
            let place = Place::with_size(&format!("early-{late}"), secure, &options, Size::Large);
            place.push().unwrap_or_else(|error| panic!("https {secure}, {late} s late: {error:#}"));
            assert!(place.arrived());
            went(&place, "ask 200, chunked 200", "an early answer");
        }
    }
}
