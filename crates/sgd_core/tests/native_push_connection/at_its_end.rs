//! An answer ends where its head says, and each request has the answer that the server gave to it: a transfer has what the server
//! has, over a new connection where the old one is not at the end of its answer. Behind a proxy the connection is the server's
//! after the answer to CONNECT: where that is not at its end, the transfer ends with an error, and nothing is changed.

use super::sign_in::Size;
use super::*;

pub(super) const WHAT: [&str; 3] = ["clone", "fetch", "push"];

/// A server, and the file for its option `--behind`: the list of another repository, which has the branch `other`.
struct Ends {
    place: Place,
    list: PathBuf,
}

impl Ends {
    fn new(name: &str, secure: bool, what: &str, options: &[&str]) -> Ends {
        // (the name is known before the server runs: the file is written after that, and read with each answer)
        let list = init().root.join(format!("ends-{name}-{what}-{secure}"));
        let mut all = vec!["--behind", list.to_str().unwrap()];
        all.extend(options);
        let place = Place::with_size(&format!("bh-{name}-{what}"), secure, &all, Size::Small);
        std::fs::write(&list, other_list(&place, what)).unwrap();
        something_to_fetch(&place);
        Ends { place, list }
    }

    /// Clones, fetches or pushes, and gives the repository.
    fn run(&self, what: &str) -> (anyhow::Result<()>, PathBuf) {
        run(&self.place, what)
    }
}

/// A branch `more` with a commit that is not here.
pub(super) fn something_to_fetch(place: &Place) {
    let tree = run_git(&place.bare, &["rev-parse", "main^{tree}"]);
    let more = run_git(&place.bare, &["commit-tree", &tree, "-p", "main", "-m", "more"]);
    run_git(&place.bare, &["update-ref", "refs/heads/more", &more]);
}

/// The list of a repository with `main` and `other`, as a whole answer.
fn other_list(place: &Place, what: &str) -> Vec<u8> {
    let service = if what == "push" { "receive-pack" } else { "upload-pack" };
    let other = place.bare.with_file_name(format!("other-{what}.git"));
    copy_all(&place.bare, &other);
    run_git(&other, &["branch", "other", "main"]);
    let list = harness::oracle_command(&other).args([service, "--stateless-rpc", "--advertise-refs", "."]).output();
    let list = list.unwrap().stdout;
    assert!(String::from_utf8_lossy(&list).contains("refs/heads/other"));
    let first = format!("# service=git-{service}\n");
    let mut body = format!("{:04x}{first}0000", first.len() + 4).into_bytes();
    body.extend(list);
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/x-git-{service}-advertisement\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    [head.into_bytes(), body].concat()
}

pub(super) fn run(place: &Place, what: &str) -> (anyhow::Result<()>, PathBuf) {
    let into = place.work.with_file_name("cloned");
    let done = match what {
        "clone" => {
            let address = run_git(&place.work, &["remote", "get-url", "origin"]);
            place.git.clone_repository(&address, &into, &Cancel::new(), None).map(|_| ())
        }
        "fetch" => place.git.open(&place.work).and_then(|at| place.git.fetch(&at, &Cancel::new(), None).map(|_| ())),
        _ => place.push(),
    };
    (done, if what == "clone" { into } else { place.work.clone() })
}

/// The transfer did what the server has, and no more.
pub(super) fn went_well(place: &Place, what: &str, (done, folder): (anyhow::Result<()>, PathBuf), row: &str) {
    done.unwrap_or_else(|error| panic!("{row}: {error:#}"));
    let has = run_git(&folder, &["for-each-ref", "--format=%(refname)"]);
    assert!(!has.contains("other"), "{row}: {has}");
    match what {
        "push" => assert!(place.arrived() && place.sent().len() == 1, "{row}: {:?}", place.sent()),
        _ => assert!(has.contains("refs/remotes/origin/more"), "{row}: {has}"),
    }
}

/// The number of connections, and of requests.
fn used(place: &Place) -> (usize, usize) {
    let served = place.served();
    let ports = served.iter().map(|line| line.split(' ').next().unwrap()).collect::<std::collections::BTreeSet<_>>();
    (ports.len(), served.len())
}

/// The list (also after "not yet"), the objects or the report, and answers without a body: a question for a sign-in, a
/// redirect. One of them, and all.
#[test]
fn an_answer_ends_where_its_head_says() {
    gated!();
    let mut rows = Vec::new();
    for secure in [false, true] {
        for what in WHAT {
            rows.extend(["list", "103", "post", "401", "301", "all"].map(|to| (to, what, secure)));
            // (a list for everybody, and the question for a sign-in only when objects are asked for)
            rows.extend((what != "push").then_some(("401 to a POST", what, secure)));
        }
    }
    // (on Windows the answers are read by the system's own client; to be cured with our own client)
    let is_run = |to: &str, what: &str| {
        !cfg!(windows) || (!matches!(to, "401" | "301" | "all") && (what != "push" || to == "post"))
    };
    rows.retain(|&(to, what, _)| is_run(to, what));
    side_by_side(&rows, |&(to, what, secure)| {
        let row = format!("{to}, {what}, https {secure}");
        let asks = ["--user", USER, "--password", PASSWORD];
        let mut options = if matches!(to, "401" | "401 to a POST" | "all") { asks.to_vec() } else { Vec::new() };
        let only = match to {
            "103" => "list",
            "401 to a POST" => "401",
            _ => to,
        };
        options.extend(["--behind-to", only]);
        options.extend((to == "401 to a POST").then_some("--open-list"));
        options.extend(if to == "103" { &["--interim", "103 Early Hints|Link: </a>"][..] } else { &[] });
        options.extend(if to == "301" { &["--redirect-from", "/old.git", "--redirect-to", "/a.git"][..] } else { &[] });
        let ends = Ends::new(&to.replace(' ', "-"), secure, what, &options);
        if to == "301" {
            let address = run_git(&ends.place.work, &["remote", "get-url", "origin"]).replace("/a.git", "/old.git");
            run_git(&ends.place.work, &["remote", "set-url", "origin", &address]);
        }
        if options.contains(&"--user") {
            ends.place.sign_in(PASSWORD);
        }
        went_well(&ends.place, what, ends.run(what), &row);
        let (connections, requests) = used(&ends.place);
        println!("EVIDENCE|the end of an answer|{row}|{connections} connections, {requests} requests");
        // (no request goes twice, so there is an end to it)
        if cfg!(not(windows)) {
            let wanted = match to {
                "list" | "103" => (2, 2),
                "post" => (1, 2),
                "401" | "401 to a POST" | "301" => (2, 3),
                _ => (3, 3),
            };
            assert_eq!((connections, requests), wanted, "{row}: {:?}", ends.place.served());
        }
    });
}

/// The next transfer has its own answers, whatever came behind the last one of the transfer before.
#[test]
fn the_next_transfer_begins_anew() {
    gated!();
    let rows: Vec<_> = [false, true].iter().flat_map(|secure| ["list", "post"].map(|to| (to, *secure))).collect();
    side_by_side(&rows, |&(to, secure)| {
        let ends = Ends::new(&format!("next-{to}"), secure, "fetch", &["--behind-to", to]);
        for turn in 0..8 {
            let row = format!("after {to}, https {secure}, turn {turn}");
            went_well(&ends.place, "fetch", ends.run("fetch"), &row);
            // (something to fetch each time)
            let last = run_git(&ends.place.bare, &["rev-parse", "more"]);
            let tree = run_git(&ends.place.bare, &["rev-parse", "main^{tree}"]);
            let next = run_git(&ends.place.bare, &["commit-tree", &tree, "-p", &last, "-m", &format!("turn {turn}")]);
            run_git(&ends.place.bare, &["update-ref", "refs/heads/more", &next]);
        }
    });
}

/// A sign-in in two steps needs one connection for both, and works.
#[cfg(windows)]
#[test]
fn a_sign_in_in_two_steps_works() {
    gated!();
    let mut rows = Vec::new();
    for secure in [false, true] {
        rows.extend([("clone", Size::Small), ("fetch", Size::Small)].map(|(what, size)| (what, size, secure)));
        rows.extend([Size::Small, Size::Middle, Size::Large].map(|size| ("push", size, secure)));
    }
    side_by_side(&rows, |&(what, size, secure)| {
        let row = format!("two steps, {what} {size:?}, https {secure}");
        let place = Place::with_size(&format!("two-steps-{what}"), secure, &["--two-steps"], size);
        something_to_fetch(&place);
        place.sign_in(PASSWORD);
        let (done, folder) = run(&place, what);
        done.unwrap_or_else(|error| panic!("{row}: {error:#}"));
        let has = run_git(&folder, &["for-each-ref", "--format=%(refname)"]);
        assert!(
            if what == "push" { place.arrived() } else { has.contains("refs/remotes/origin/more") },
            "{row}: {has}"
        );
        let (connections, requests) = used(&place);
        println!("EVIDENCE|a sign-in in two steps|{row}|{connections} connections, {requests} requests");
    });
}

/// An answer without a body that ends the transfer: the person is told that one.
#[test]
fn an_error_ends_where_its_head_says() {
    gated!();
    let rows: Vec<_> = ["204", "304", "404"].iter().flat_map(|status| WHAT.map(|what| (what, *status))).collect();
    side_by_side(&rows, |&(what, status)| {
        let row = format!("{status}, {what}");
        let ends = Ends::new(status, false, what, &["--list-status", status]);
        let refs = || (run_git(&ends.place.work, &["for-each-ref"]), run_git(&ends.place.bare, &["for-each-ref"]));
        let before = refs();
        let (done, folder) = ends.run(what);
        let said = format!("{:#}", done.unwrap_err());
        assert!(said.contains(status), "{row}: {said}");
        assert!(before == refs() && (what != "clone" || !folder.join(".git").exists()), "{row}");
        if cfg!(not(windows)) {
            assert_eq!(used(&ends.place), (1, 1), "{row}: {:?}", ends.place.served());
        }
    });
}

/// A large push, whose small request comes first: it goes once.
#[cfg(not(windows))]
#[test]
fn a_large_push_goes_once() {
    gated!();
    let list = init().root.join("ends-large");
    std::fs::write(&list, "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n").unwrap();
    let same_piece = |to: &'static str| vec!["--behind", list.to_str().unwrap(), "--behind-to", to];
    let mut rows = Vec::new();
    for secure in [false, true] {
        for options in [same_piece("list"), same_piece("post"), same_piece("all"), vec!["--stray-status", "403"]] {
            rows.push((options, secure));
        }
    }
    side_by_side(&rows, |(options, secure)| {
        let row = format!("{options:?}, https {secure}");
        let place = Place::with_size("bh-large", *secure, options, Size::Large);
        let place = if options[0] == "--stray-status" { place.slow_hook("0.4") } else { place };
        place.push().unwrap_or_else(|error| panic!("{row}: {error:#}"));
        assert!(place.arrived(), "{row}");
        super::sign_in::went(&place, "ask 200, chunked 200", &row);
        assert!(used(&place).0 >= 2, "{row}: {:?}", place.served());
    });
}

/// An empty line after an answer, as some servers send one: everything as without it.
#[test]
fn an_empty_line_after_an_answer_changes_nothing() {
    gated!();
    let rows: Vec<_> = [false, true].iter().flat_map(|secure| WHAT.map(|what| (what, *secure))).collect();
    side_by_side(&rows, |&(what, secure)| {
        let ends = Ends::new("line", secure, what, &[]);
        std::fs::write(&ends.list, "\r\n").unwrap();
        went_well(&ends.place, what, ends.run(what), &format!("a line, {what}, https {secure}"));
    });
}

/// A page behind an answer, as a server sends one that says that its answer has no body: everything as without it.
#[test]
fn a_page_after_an_answer_changes_nothing() {
    gated!();
    let mut rows = Vec::new();
    for secure in [false, true] {
        for what in WHAT {
            rows.extend(["list", "401", "301"].map(|to| (to, what, secure)));
        }
    }
    // (as above: the system's own client)
    rows.retain(|&(to, what, _)| !cfg!(windows) || what != "push" || to != "list");
    side_by_side(&rows, |&(to, what, secure)| {
        let row = format!("a page behind {to}, {what}, https {secure}");
        let mut options = vec!["--behind-to", to];
        options.extend(if to == "401" { &["--user", USER, "--password", PASSWORD][..] } else { &[] });
        options.extend(if to == "301" { &["--redirect-from", "/old.git", "--redirect-to", "/a.git"][..] } else { &[] });
        let ends = Ends::new(&format!("page-{to}"), secure, what, &options);
        let page = "<html>Moved, or not for everybody.</html>";
        let head = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\r\n", page.len());
        std::fs::write(&ends.list, format!("{head}{page}")).unwrap();
        if to == "301" {
            let address = run_git(&ends.place.work, &["remote", "get-url", "origin"]).replace("/a.git", "/old.git");
            run_git(&ends.place.work, &["remote", "set-url", "origin", &address]);
        }
        if to == "401" {
            ends.place.sign_in(PASSWORD);
        }
        went_well(&ends.place, what, ends.run(what), &row);
        let (connections, requests) = used(&ends.place);
        println!("EVIDENCE|a page behind an answer|{row}|{connections} connections, {requests} requests");
    });
}

/// A server that always answers with something else: the person is told, and it is not asked over and over.
#[test]
fn an_answer_of_another_kind_is_told() {
    gated!();
    let mut rows = Vec::new();
    for secure in [false, true] {
        rows.extend(WHAT.map(|what| (what, "--list-type", secure)));
        rows.extend([("clone", "--objects-type", secure), ("fetch", "--objects-type", secure)]);
        rows.push(("push", "--push-type", secure));
    }
    side_by_side(&rows, |&(what, option, secure)| {
        let row = format!("{what}, {option}, https {secure}");
        let place = Place::with_size(&format!("bh-kind-{what}"), secure, &[option, "text/html"], Size::Small);
        something_to_fetch(&place);
        let said = format!("{:#}", run(&place, what).0.expect_err(&row));
        assert!(said.contains("content-type") || (cfg!(windows) && option == "--push-type"), "{row}: {said}");
        if option == "--push-type" {
            assert_eq!(place.posts(), 1, "{row}: {:?}", place.served());
            return;
        }
        // (WinHTTP: a question on a connection that was kept goes once more, on a new one)
        let wanted = match option {
            "--list-type" => (1, 1),
            _ if cfg!(windows) => (2, 3),
            _ => (1, 2),
        };
        assert_eq!(used(&place), wanted, "{row}: {:?}", place.served());
    });
}

/// A cancel ends a question on a connection that is kept, and the question does not go again.
#[test]
fn a_cancel_is_no_reason_to_ask_again() {
    gated!();
    side_by_side(&[false, true], |&secure| {
        let row = format!("https {secure}");
        let place = Place::new("bh-cancel", secure, &["--hang-post"]);
        something_to_fetch(&place);
        let posts = || place.served().iter().filter(|line| line.ends_with(" POST")).count();
        let (cancel, at) = (Cancel::new(), place.git.open(&place.work).unwrap());
        let ended = std::thread::scope(|scope| {
            scope.spawn(|| {
                let begun = std::time::Instant::now();
                while posts() == 0 && begun.elapsed().as_secs() < 20 {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                std::thread::sleep(std::time::Duration::from_millis(200));
                cancel.cancel();
            });
            place.git.fetch(&at, &cancel, None)
        });
        let error = ended.expect_err(&row);
        assert!(error.chain().any(|cause| cause.is::<sgd_core::Cancelled>()), "{row}: {error:#}");
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert_eq!((posts(), used(&place).0), (1, 1), "{row}: {:?}", place.served());
    });
}

/// Two fields after the last chunk belong to the answer, and nothing here needs them.
#[test]
fn fields_after_the_last_chunk_are_passed_over() {
    gated!();
    let rows: Vec<_> = [false, true].iter().flat_map(|secure| WHAT.map(|what| (what, *secure))).collect();
    side_by_side(&rows, |&(what, secure)| {
        let row = format!("fields, {what}, https {secure}");
        let place = Place::new(&format!("bh-fields-{what}"), secure, &["--trailers"]);
        something_to_fetch(&place);
        went_well(&place, what, run(&place, what), &row);
        if cfg!(not(windows)) {
            assert_eq!(used(&place).0, 1, "{row}: {:?}", place.served());
        }
    });
}

/// What needs one connection still needs one: the list and the rest, and a question for a sign-in that has a text.
#[cfg(not(windows))]
#[test]
fn an_ordinary_transfer_needs_one_connection() {
    gated!();
    let mut rows = Vec::new();
    for secure in [false, true] {
        for what in WHAT {
            rows.extend([(what, secure, false), (what, secure, true)]);
        }
    }
    side_by_side(&rows, |&(what, secure, asks)| {
        let row = format!("{what}, https {secure}, asks {asks}");
        let options = ["--user", USER, "--password", PASSWORD, "--question-text", "300"];
        let place = Place::new(&format!("bh-one-{what}"), secure, if asks { &options } else { &[] });
        something_to_fetch(&place);
        if asks {
            place.sign_in(PASSWORD);
        }
        went_well(&place, what, run(&place, what), &row);
        let (connections, requests) = used(&place);
        assert_eq!((connections, requests), (1, if asks { 3 } else { 2 }), "{row}: {:?}", place.served());
    });
}

/// TLS begins when the proxy's answer to CONNECT is at its end. Otherwise the server gets no request, the person is told, and
/// nothing is changed. The next transfer, with another proxy, goes.
#[cfg(not(windows))]
#[test]
fn a_proxys_answer_ends_before_tls_begins() {
    gated!();
    let mut rows = Vec::new();
    for what in WHAT {
        rows.extend([(what, None, false), (what, None, true), (what, Some("60"), false)]);
    }
    side_by_side(&rows, |&(what, late, not_yet)| {
        let row = format!("{what}, late {late:?}, not yet {not_yet}");
        let name = format!("{what}-{}-{not_yet}", late.unwrap_or("0"));
        let place = Place::with_size(&format!("bh-proxy-{what}"), true, &[], Size::Small);
        something_to_fetch(&place);
        let list = init().root.join(format!("ends-proxy-{name}"));
        std::fs::write(&list, other_list(&place, what)).unwrap();
        let mut options = vec!["--behind", list.to_str().unwrap()];
        options.extend(late.iter().flat_map(|late| ["--behind-late", late]));
        options.extend(not_yet.then_some("--interim"));
        let proxy = harness::proxy(&format!("bh-{name}"), &options);
        let refs = |folder: &Path| run_git(folder, &["for-each-ref"]);
        let before = (refs(&place.work), refs(&place.bare));
        let through = |port: u16| {
            // (a clone has no repository yet: the variable is for all three)
            let mut variables = harness::engine_variables();
            variables.push(("https_proxy".into(), format!("http://127.0.0.1:{port}")));
            let git = harness::git(variables);
            git.trust_certificate("127.0.0.1", place.server.port, &harness::der_of(&init().root.join("tls/cert.pem")));
            let into = place.work.with_file_name("cloned");
            let done = match what {
                "clone" => {
                    let address = run_git(&place.work, &["remote", "get-url", "origin"]);
                    git.clone_repository(&address, &into, &Cancel::new(), None).map(|_| ())
                }
                "fetch" => git.open(&place.work).and_then(|at| git.fetch(&at, &Cancel::new(), None).map(|_| ())),
                _ => {
                    let at = git.open(&place.work).unwrap();
                    git.push_with_progress(&at, "main", Some("origin"), None, &Cancel::new(), None)
                }
            };
            (done, if what == "clone" { into } else { place.work.clone() })
        };
        let (done, folder) = through(proxy.port);
        let error = done.unwrap_err();
        let said = format!("{error:#}");
        println!("EVIDENCE|the end of the answer to CONNECT|{row}|{said}");
        assert!(push_unsure(&error).is_none(), "{row}: {said}");
        if late.is_none() {
            assert!(said.contains("the proxy sent") && said.contains("Nothing was changed."), "{row}: {said}");
        }
        assert_eq!(before, (refs(&place.work), refs(&place.bare)), "{row}");
        assert!(what != "clone" || !folder.join(".git").exists(), "{row}");
        assert!(place.served().is_empty(), "{row}: {:?}", place.served());

        let good = harness::proxy(&format!("bh-good-{name}"), &[]);
        went_well(&place, what, through(good.port), &row);
        assert!(good.log_lines().iter().any(|line| line.starts_with("CONNECT ")), "{row}");
        assert_eq!(used(&place).0, 1, "{row}: {:?}", place.served());
    });
}
