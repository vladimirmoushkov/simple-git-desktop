//! The G2 review's findings about the network engine, as tests against odd servers (`native_transport/fixture_server.py`),
//! local repositories and the installed Git as the oracle. Same rules as `native_transport.rs`: gated by
//! `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`, every engine call under `no_launch`, a fake credential store, nothing of the
//! owner's credentials, SSH setup or certificate store.
//!
//! One test per finding (the review's numbers in the names' comments): each was written so that it fails on the code
//! the review looked at (`06599d1`) and passes on the fix.
#![cfg(any(windows, target_os = "linux", target_os = "macos"))]

#[path = "native_transport/harness.rs"]
mod harness;

use harness::{PASSWORD, Scratch, USER, commit, count_launches, init, run_git, serial};
use sgd_core::{
    Cancel, CredentialStore, Git, SignInReason, StoredCredential, certificate_changed, needs_sign_in, network_refused,
    redirect_refused, timed_out, untrusted_certificate,
};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

macro_rules! gated {
    () => {
        if !harness::enabled() {
            println!("SKIPPED: set {} = 1 to run the transport tests", harness::GATE);
            return;
        }
        let _serial = serial();
    };
}

fn engine() -> Git {
    init();
    harness::git(harness::engine_variables())
}

/// Runs the engine's `body`: no process may start meanwhile.
fn no_launch<T>(body: impl FnOnce() -> T) -> T {
    let (value, launched) = count_launches(body);
    assert_eq!(launched, 0, "the engine started a process");
    value
}

fn rev(dir: &Path, name: &str) -> String {
    run_git(dir, &["rev-parse", name])
}

#[derive(Debug, Default)]
struct FakeStore {
    entries: Mutex<Vec<(String, StoredCredential)>>,
}

impl FakeStore {
    fn with(service: &str, username: &str, secret: &str) -> Arc<FakeStore> {
        let store = FakeStore::default();
        store.entries.lock().unwrap().push((
            service.to_string(),
            StoredCredential { username: username.to_string(), secret: secret.to_string() },
        ));
        Arc::new(store)
    }
}

impl CredentialStore for FakeStore {
    fn find(&self, service: &str) -> Result<Option<StoredCredential>, String> {
        Ok(self.entries.lock().unwrap().iter().find(|(known, _)| known == service).map(|(_, c)| c.clone()))
    }

    fn names(&self, prefix: &str) -> Result<Vec<(String, String)>, String> {
        let entries = self.entries.lock().unwrap();
        let fitting = entries.iter().filter(|(known, _)| known.starts_with(prefix));
        Ok(fitting.map(|(known, c)| (known.clone(), c.username.clone())).collect())
    }

    fn read(&self, service: &str, username: &str) -> Result<Option<StoredCredential>, String> {
        let entries = self.entries.lock().unwrap();
        Ok(entries.iter().find(|(known, c)| known == service && c.username == username).map(|(_, c)| c.clone()))
    }
}

/// The `auth=` values of the requests a fixture server saw.
fn requests(server: &harness::Server) -> Vec<String> {
    server.log_lines().into_iter().filter(|line| line.starts_with("REQ ")).collect()
}

// ---- 1: the Windows account goes to approved hosts only --------------------------------------------------------------

/// Finding 1. An address with an empty user and password (`%00:%00@`) made WinHTTP use the signed-in Windows account for
/// any server that asked for Negotiate. Now the account is sent only after the person approved that host. (The clone
/// dialog refuses such an address; a remote that already has it in its configuration does not go through that check.)
/// Since libgit2 1.9.8 such an address is refused before anything is sent ("contains control characters"), so the
/// approval is checked with the plain address of the same server.
#[test]
fn a_server_that_asks_for_negotiate_gets_no_windows_account_before_it_is_approved() {
    gated!();
    let scratch = Scratch::new("g2_negotiate");
    let server = harness::fixture("negotiate", &["--mode", "negotiate"]);
    let empty_user = format!("http://%00:%00@127.0.0.1:{}/a.git", server.port);
    let work = scratch.work("work");
    run_git(&work, &["remote", "add", "origin", &empty_user]);
    let git = engine();
    git.set_credential_store(Arc::new(FakeStore::default()));
    let location = git.open(&work).unwrap();

    let error = no_launch(|| git.fetch(&location, &Cancel::new(), None)).unwrap_err();
    assert!(network_refused(&error).is_some_and(|refused| refused.message.contains("control character")), "{error:#}");
    assert!(requests(&server).is_empty(), "a request left for an address with %00 in it: {:?}", requests(&server));

    run_git(&work, &["remote", "set-url", "origin", &format!("http://127.0.0.1:{}/a.git", server.port)]);
    let error = no_launch(|| git.fetch(&location, &Cancel::new(), None)).unwrap_err();
    if cfg!(windows) {
        let needed = needs_sign_in(&error).unwrap_or_else(|| panic!("not a sign-in error: {error:#}"));
        assert_eq!(needed.reason, SignInReason::WindowsAccountNotApproved, "{needed:?}");
    } else {
        // there is no account to approve: refused by name (native_challenges.rs)
        assert!(network_refused(&error).is_some_and(|refused| refused.setting == "sign-in"), "{error:#}");
    }
    let seen = requests(&server);
    // Nothing of the account leaves before the approval: WinHTTP's own authentication is off while no credential is
    // set, so not even the first NTLM message (type 1) is sent.
    let negotiate = |seen: &[String]| seen.iter().filter(|line| line.ends_with("auth=Negotiate")).count();
    assert!(!seen.is_empty() && negotiate(&seen) == 0, "a Negotiate message left: {seen:?}");

    // after the person approved the host, the account is applied and the request is replayed with it
    assert!(git.approve_windows_sign_in(&format!("http://127.0.0.1:{}", server.port)));
    let _ = no_launch(|| git.fetch(&location, &Cancel::new(), None));
    let seen = requests(&server);
    if cfg!(windows) {
        assert!(negotiate(&seen) >= 2, "the approved host was not offered the Windows account: {seen:?}");
    } else {
        // libgit2 is built without Kerberos and NTLM here: there is no account to offer
        assert_eq!(negotiate(&seen), 0, "{seen:?}");
    }
}

// ---- 2: a redirect stays on the server the person chose --------------------------------------------------------------

/// Finding 2. A server that redirects to another host or port got that other server the saved sign-in (and, on Windows,
/// the account). Now the redirect is refused with a typed error naming the new address, and nothing is sent there.
#[test]
fn a_redirect_to_another_server_is_refused_and_nothing_is_sent_there() {
    gated!();
    let scratch = Scratch::new("g2_redirect");
    let other = harness::fixture("redirect-target", &["--mode", "basic"]);
    let target_address = format!("http://127.0.0.1:{}{{path}}", other.port);
    let first = harness::fixture("redirect-source", &["--mode", "redirect", "--to", &target_address]);
    let address = format!("http://127.0.0.1:{}/a.git", first.port);
    let git = engine();
    // a sign-in is saved for both servers: neither may be used for the second one
    let store = FakeStore::with(&format!("http://127.0.0.1:{}", first.port), USER, PASSWORD);
    store.entries.lock().unwrap().push((
        format!("http://127.0.0.1:{}", other.port),
        StoredCredential { username: USER.to_string(), secret: PASSWORD.to_string() },
    ));
    git.set_credential_store(store);

    let target = scratch.path("clone");
    let error = no_launch(|| git.clone_repository(&address, &target, &Cancel::new(), None)).unwrap_err();
    let refused = redirect_refused(&error).unwrap_or_else(|| panic!("not a redirect error: {error:#}"));
    assert!(refused.to.starts_with(&format!("http://127.0.0.1:{}", other.port)), "{refused:?}");
    assert!(refused.from.contains(&first.port.to_string()), "{refused:?}");
    assert!(!refused.to.contains('@') && !refused.to.contains(PASSWORD), "{refused:?}");
    assert!(requests(&other).is_empty(), "the other server was contacted: {:?}", requests(&other));
    assert!(!target.exists());
}

// ---- 3 and 4: a trusted certificate is trusted for one server, and one certificate per operation ---------------------

fn tls_server(name: &str, pairs: &[&(PathBuf, PathBuf, PathBuf)]) -> harness::Server {
    let mut args: Vec<String> = vec!["--mode".into(), "certswap".into()];
    for (cert, key, _) in pairs {
        args.extend(["--cert".into(), cert.display().to_string(), "--key".into(), key.display().to_string()]);
    }
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    harness::fixture(name, &args)
}

/// Finding 3. A certificate the person trusted was trusted for every host and port. Now it is trusted for the host and
/// port that showed it.
#[test]
fn a_trusted_certificate_is_trusted_for_its_own_host_and_port_only() {
    gated!();
    let scratch = Scratch::new("g2_trust_scope");
    let pair = harness::certificate("g2-cert-a");
    let first = tls_server("tls-one", &[&pair]);
    let second = tls_server("tls-two", &[&pair]);
    let git = engine();
    git.set_credential_store(Arc::new(FakeStore::default()));

    let work = scratch.work("work");
    let one = format!("https://localhost:{}/a.git", first.port);
    let two = format!("https://localhost:{}/a.git", second.port);
    let der = std::fs::read(&pair.2).unwrap();
    git.trust_certificate("localhost", first.port, &der);

    run_git(&work, &["remote", "add", "origin", &one]);
    let location = git.open(&work).unwrap();
    // the trusted server gets past TLS (and then asks for a sign-in, which the store does not have)
    let error = no_launch(|| git.fetch(&location, &Cancel::new(), None)).unwrap_err();
    assert!(needs_sign_in(&error).is_some(), "the trusted server was refused: {error:#}");

    run_git(&work, &["remote", "set-url", "origin", &two]);
    let error = no_launch(|| git.fetch(&location, &Cancel::new(), None)).unwrap_err();
    let untrusted = untrusted_certificate(&error).unwrap_or_else(|| panic!("another port was trusted: {error:#}"));
    assert_eq!(untrusted.port, second.port, "{untrusted:?}");
    assert!(requests(&second).is_empty(), "something was sent to the other port: {:?}", requests(&second));
}

/// Finding 4. After one accepted certificate a connection accepted any other the person had trusted; and the
/// credentials went to whichever server answered. Now the second certificate fails the operation before any sign-in is
/// sent.
#[test]
fn a_second_certificate_in_one_operation_is_refused_and_gets_no_credentials() {
    gated!();
    let scratch = Scratch::new("g2_cert_swap");
    let a = harness::certificate("g2-cert-swap-a");
    let b = harness::certificate("g2-cert-swap-b");
    let server = tls_server("tls-swap", &[&a, &b]);
    let service = format!("https://localhost:{}", server.port);
    let git = engine();
    git.set_credential_store(FakeStore::with(&service, USER, PASSWORD));
    // only one certificate is trusted per server (trusting another replaces it): the first one the server shows. The rule
    // about the second certificate is the engine's own, not the trust list's.
    git.trust_certificate("localhost", server.port, &std::fs::read(&a.2).unwrap());

    let target = scratch.path("clone");
    let error = no_launch(|| {
        git.clone_repository(&format!("https://localhost:{}/a.git", server.port), &target, &Cancel::new(), None)
    })
    .unwrap_err();
    let changed = certificate_changed(&error).unwrap_or_else(|| panic!("not a certificate-changed error: {error:#}"));
    assert_ne!(changed.accepted, changed.presented, "{changed:?}");
    let seen = requests(&server);
    assert!(!seen.is_empty() && seen.iter().all(|line| line.ends_with("auth=none")), "credentials were sent: {seen:?}");
}

/// The first request is answered under the accepted certificate, and the connection is closed. The next connection shows another
/// certificate: nothing of the next request goes there, neither the address nor a header. The operation ends: it isn't begun again
/// as one that has accepted nothing. The next operation does that, and the person sees the other certificate, before
/// anything is sent. Once it is accepted, the first connection is used.
#[test]
fn each_connection_shows_its_certificate_before_anything_is_sent() {
    gated!();
    let scratch = Scratch::new("g2_each_connection");
    let (a, b) = (harness::certificate("g2-each-a"), harness::certificate("g2-each-b"));
    let server = tls_server("tls-each", &[&a, &b]);
    let address = format!("https://localhost:{}", server.port);
    let git = engine();
    git.set_credential_store(FakeStore::with(&address, USER, PASSWORD));
    git.trust_certificate("localhost", server.port, &std::fs::read(&a.2).unwrap());
    let work = scratch.work("work");
    run_git(&work, &["remote", "add", "origin", &format!("{address}/a.git")]);
    run_git(&work, &["config", "http.extraHeader", "X-Sgd-Secret: for-the-accepted-server-only"]);
    let location = git.open(&work).unwrap();
    let fetch = || no_launch(|| git.fetch(&location, &Cancel::new(), None)).unwrap_err();

    let error = fetch();
    let first = connections(&server);
    println!("EVIDENCE|another certificate at the second connection|{first:?}");
    assert_eq!(first.iter().map(|one| (one.0, one.1 > 0)).collect::<Vec<_>>(), [(0, true), (1, false)], "{first:?}");
    assert!(certificate_changed(&error).is_some(), "not a certificate-changed error: {error:#}");

    for nth in ["the next operation", "one more"] {
        let before = connections(&server).len();
        let error = fetch();
        let came = connections(&server).split_off(before);
        println!("EVIDENCE|another certificate at the first connection, {nth}|{came:?}");
        assert!(!came.is_empty() && came.iter().all(|one| *one == (1, 0)), "{nth}: {came:?}");
        let shown = untrusted_certificate(&error).unwrap_or_else(|| panic!("{nth}: not asked about: {error:#}"));
        assert_eq!(shown.der, std::fs::read(&b.2).unwrap(), "{nth}");
        // (the first one begins with the accepted certificate, and once more without; the next one knows)
        assert!(came.len() == 1 || nth == "the next operation", "{nth}: {came:?}");
    }

    git.trust_certificate("localhost", server.port, &std::fs::read(&b.2).unwrap());
    let before = connections(&server).len();
    let error = fetch();
    let came = connections(&server).split_off(before);
    println!("EVIDENCE|the other one is accepted|{came:?}");
    assert!(!came.is_empty() && came.iter().all(|one| *one == (1, 1)), "{came:?}: {error:#}");
    assert!(needs_sign_in(&error).is_some(), "{error:#}");
}

/// For each connection the certificate that was shown, and how many requests came on it.
fn connections(server: &harness::Server) -> Vec<(usize, usize)> {
    let mut all = Vec::new();
    for line in server.log_lines() {
        match line.split(' ').collect::<Vec<_>>()[..] {
            ["CONN", _, certificate] => all.push((certificate.strip_prefix("cert=").unwrap().parse().unwrap(), 0)),
            ["REQ", nth, ..] => all[nth.parse::<usize>().unwrap()].1 += 1,
            _ => {}
        }
    }
    all
}

/// A certificate that the person has accepted counts whatever the system says of it: one that has expired since, one for another
/// name, and one that the system trusts by now (`SGD_TEST_AUTHORITY`: a folder with an authority that this computer trusts). The
/// request goes on the first connection.
#[test]
fn an_accepted_certificate_counts_at_the_first_connection() {
    gated!();
    let scratch = Scratch::new("g2_accepted");
    let here = "DNS:localhost,IP:127.0.0.1";
    let mut rows = vec![
        ("by itself", harness::certificate("g2-accepted")),
        ("expired", harness::certificate_as("g2-accepted-old", here, true)),
        ("another name", harness::certificate_as("g2-accepted-name", "DNS:other.example", false)),
    ];
    if let Some(trusted) = std::env::var_os("SGD_TEST_AUTHORITY").map(PathBuf::from) {
        let (cert, der) = (trusted.join("cert.pem"), scratch.path("trusted.der"));
        std::fs::write(&der, harness::der_of(&cert)).unwrap();
        rows.push(("trusted by the system, too", (cert, trusted.join("key.pem"), der)));
    }
    for (what, pair) in &rows {
        let server = tls_server("tls-accepted", &[pair]);
        let git = engine();
        git.set_credential_store(Arc::new(FakeStore::default()));
        let work = scratch.work(&what.replace([' ', ','], "-"));
        run_git(&work, &["remote", "add", "origin", &format!("https://localhost:{}/a.git", server.port)]);
        let location = git.open(&work).unwrap();
        let fetch = || no_launch(|| git.fetch(&location, &Cancel::new(), None)).unwrap_err();
        let is_trusted = what.starts_with("trusted");
        let error = fetch();
        assert_eq!(untrusted_certificate(&error).is_some(), !is_trusted, "{what}, not accepted yet: {error:#}");
        assert_eq!(!requests(&server).is_empty(), is_trusted, "{what}, not accepted yet: {:?}", requests(&server));

        git.trust_certificate("localhost", server.port, &std::fs::read(&pair.2).unwrap());
        let before = connections(&server).len();
        let error = fetch();
        let came = connections(&server).split_off(before);
        println!("EVIDENCE|an accepted certificate, {what}|{came:?}");
        assert!(needs_sign_in(&error).is_some(), "{what}: {error:#}");
        assert_eq!(came, [(0, 1)], "{what}");
    }
}

/// A server with an accepted certificate leads to another one: there is no connection to it, whatever it would show.
#[test]
fn an_accepted_certificate_does_not_count_at_another_server() {
    gated!();
    let scratch = Scratch::new("g2_accepted_redirect");
    let pair = harness::certificate("g2-accepted-redirect");
    let other = tls_server("tls-redirect-target", &[&pair]);
    let (cert, key) = (pair.0.display().to_string(), pair.1.display().to_string());
    for host in ["localhost", "127.0.0.1"] {
        let target = format!("https://{host}:{}{{path}}", other.port);
        let options = ["--mode", "redirect", "--to", &target, "--cert", &cert, "--key", &key];
        let first = harness::fixture(&format!("tls-redirect-{host}"), &options);
        let git = engine();
        git.set_credential_store(Arc::new(FakeStore::default()));
        git.trust_certificate("localhost", first.port, &std::fs::read(&pair.2).unwrap());
        let work = scratch.work(&format!("to-{host}"));
        run_git(&work, &["remote", "add", "origin", &format!("https://localhost:{}/a.git", first.port)]);
        let error = no_launch(|| git.fetch(&git.open(&work).unwrap(), &Cancel::new(), None)).unwrap_err();
        assert!(redirect_refused(&error).is_some(), "{host}: not a redirect error: {error:#}");
        assert!(!requests(&first).is_empty(), "{host}: the first server was not asked");
        assert_eq!(connections(&other), [], "{host}");
    }
}

/// Behind a proxy it is the same. So it is when a server leads from http to https, the one other address that is followed (from port
/// 80 to 443, which the proxy has elsewhere): the engine is asked again there.
#[test]
fn an_accepted_certificate_counts_behind_a_proxy_and_when_http_leads_to_https() {
    gated!();
    let scratch = Scratch::new("g2_accepted_proxy");
    let (a, b) = (harness::certificate("g2-proxy-a"), harness::certificate("g2-proxy-b"));
    let target = "https://git.example.test/a.git/info/refs?service=git-upload-pack";
    let plain = harness::fixture("proxy-http", &["--mode", "redirect", "--to", target]);
    for scheme in ["https", "http"] {
        for (what, shown) in [("the accepted one", &a), ("another one", &b)] {
            let row = format!("{scheme}, {what}");
            let secure = tls_server("proxy-https", &[shown]);
            let (http, https) = (format!("80:{}", plain.port), format!("443:{}", secure.port));
            let proxy = harness::proxy("accepted", &["--map-port", &http, "--map-port", &https]);
            let git = engine();
            git.set_credential_store(Arc::new(FakeStore::default()));
            let work = scratch.work(&row.replace([' ', ','], "-"));
            run_git(&work, &["remote", "add", "origin", &format!("{scheme}://git.example.test/a.git")]);
            run_git(&work, &["config", "http.proxy", &format!("http://127.0.0.1:{}", proxy.port)]);
            let location = git.open(&work).unwrap();
            let fetch = || no_launch(|| git.fetch(&location, &Cancel::new(), None)).unwrap_err();
            let error = fetch();
            let asked = untrusted_certificate(&error).unwrap_or_else(|| panic!("{row}: not asked about: {error:#}"));
            assert!(requests(&secure).is_empty(), "{row}: {:?}", requests(&secure));

            git.trust_certificate(&asked.host, asked.port, &std::fs::read(&a.2).unwrap());
            let before = connections(&secure).len();
            let error = fetch();
            let came = connections(&secure).split_off(before);
            println!("EVIDENCE|an accepted certificate behind a proxy, {row}|{came:?}");
            if what == "the accepted one" {
                assert!(needs_sign_in(&error).is_some(), "{row}: {error:#}");
                assert_eq!(came, [(0, 1)], "{row}");
            } else {
                assert!(untrusted_certificate(&error).is_some(), "{row}: not asked about: {error:#}");
                assert!(!came.is_empty() && came.iter().all(|one| *one == (0, 0)), "{row}: {came:?}");
            }
        }
    }
}

// ---- 7: what a push reports ------------------------------------------------------------------------------------------

/// Finding 7. A request to cancel that arrives once the objects are on their way was not ignored: the remote's own
/// messages (`remote: ...`, here from a post-receive hook) were answered with "stop", so a push the server had applied
/// was reported as cancelled. Now such a push completes and says so, or, when the cancel ended it on the way (a person need
/// not wait for a server that takes long), says that it may have reached the server; it is never called just cancelled.
/// Before the first bytes of the pack it is just that, and the server has nothing. (A small push over http is collected whole
/// before any of it goes out, so a cancel before that is of this kind, too, also when every object is written already:
/// libgit2 patch 71 looks for it there. `http.postBuffer = 1` sends it in pieces.)
#[test]
fn a_cancel_after_the_point_of_no_return_does_not_turn_a_finished_push_into_a_cancelled_one() {
    gated!();
    let scratch = Scratch::new("g2_cancel_push");
    let servers = &init().servers;
    // the first report comes before anything is sent and has no numbers, the next one is "0 of N", the last one "N of N"
    let (no_numbers, first, all_written) = ("no-numbers", "first", "all-written");
    for (at, in_pieces) in
        [(no_numbers, false), (first, false), (all_written, false), (first, true), (all_written, true)]
    {
        let name = format!("g2-cancel-{at}-{in_pieces}");
        let bare = servers.http.bare(&name);
        let seed = scratch.work(&format!("seed-{at}-{in_pieces}"));
        run_git(&seed, &["push", "--quiet", bare.to_str().unwrap(), "main"]);
        // the server says something after it received the pack
        harness::write_hook(&bare, "post-receive", "#!/bin/sh\necho stored >&2\nexit 0\n");
        let git = engine();
        let target = scratch.path(&name);
        let address = format!("http://127.0.0.1:{}/{name}.git", servers.http.port);
        let location = no_launch(|| git.clone_repository(&address, &target, &Cancel::new(), None)).unwrap();
        let before = rev(&bare, "main");
        commit(&target, "pushed.txt", "p\n", "to push");
        run_git(&target, &["branch", "--set-upstream-to=origin/main"]);
        if in_pieces {
            run_git(&target, &["config", "http.postBuffer", "1"]);
        }

        let cancel = Cancel::new();
        let stop = cancel.clone();
        let progress = |report: sgd_core::Progress| {
            let is_it = match (report.completed, report.total) {
                (Some(0), Some(_)) => at == first,
                (Some(done), Some(all)) => at == all_written && done == all,
                _ => at == no_numbers,
            };
            if report.phase == "Writing objects" && is_it {
                stop.cancel();
            }
        };
        let result = no_launch(|| git.push_with_progress(&location, "main", None, Some(&progress), &cancel, None));
        assert!(cancel.is_cancelled(), "{name}: the push never got there");
        match result {
            // (in pieces the last one may be out)
            Ok(()) => assert!(in_pieces && at == all_written && rev(&bare, "main") == rev(&target, "main"), "{name}"),
            // (WinHTTP's client holds the first 4 KB back, so that nothing of this small push is out yet: just cancelled is right
            // then, and is looked at below)
            Err(error) if in_pieces && !(cfg!(windows) && sgd_core::is_cancelled(&error)) => {
                assert!(!sgd_core::is_cancelled(&error), "{name}: called just cancelled: {error:#}");
                let end = sgd_core::push_unsure(&error).map(|unsure| &unsure.end);
                assert_eq!(end, Some(&sgd_core::PushEnd::Cancelled), "{error:#}");
            }
            Err(error) => {
                assert!(sgd_core::is_cancelled(&error), "{name}: {error:#}");
                // (nor does it get there later)
                std::thread::sleep(std::time::Duration::from_millis(500));
                assert_eq!(rev(&bare, "main"), before, "{name}");
            }
        }
    }
}

// ---- 10: a silent server -----------------------------------------------------------------------------------------------

/// Finding 10. A server that accepts the connection and never answers made the operation wait for ever (and Cancel
/// could not reach it). Now the wait ends with the typed `TimedOut` after the read timeout.
#[test]
fn a_server_that_never_answers_ends_the_operation_with_a_timeout() {
    gated!();
    let scratch = Scratch::new("g2_silent");
    let server = harness::fixture("silent", &["--mode", "silent"]);
    let git = engine();
    git.set_credential_store(Arc::new(FakeStore::default()));
    git.set_network_timeouts(std::time::Duration::from_secs(3), std::time::Duration::from_secs(3));
    let work = scratch.work("work");
    run_git(&work, &["remote", "add", "origin", &format!("http://127.0.0.1:{}/a.git", server.port)]);
    let location = git.open(&work).unwrap();
    let started = std::time::Instant::now();
    let error = no_launch(|| git.fetch(&location, &Cancel::new(), None)).unwrap_err();
    let waited = started.elapsed();
    assert!(timed_out(&error).is_some(), "not a timeout: {error:#}");
    assert!(waited < std::time::Duration::from_secs(30), "waited {waited:?}");

    // the same server under an https address: the handshake is what is never answered
    run_git(&work, &["remote", "set-url", "origin", &format!("https://127.0.0.1:{}/a.git", server.port)]);
    let error = no_launch(|| git.fetch(&location, &Cancel::new(), None)).unwrap_err();
    assert!(timed_out(&error).is_some(), "not a timeout: {error:#}");
}

/// A server that keeps the connection after its first answer and never answers the POST. That is a timeout, with http and with
/// https; it is not a connection that was closed, so the request is sent once.
#[test]
fn a_request_that_is_never_answered_is_a_timeout_and_is_sent_once() {
    gated!();
    let tls = init().root.join("tls");
    let (cert, key) = (tls.join("cert.pem"), tls.join("key.pem"));
    for secure in [false, true] {
        let scratch = Scratch::new("g2_hang_post");
        let mut options = vec!["--hang-post"];
        if secure {
            options.extend(["--tls-cert", cert.to_str().unwrap(), "--tls-key", key.to_str().unwrap()]);
        }
        let server = harness::backend(if secure { "hang-post-tls" } else { "hang-post" }, &options);
        let bare = server.bare("a");
        let seed = scratch.work("seed");
        harness::commit(&seed, "served.txt", "served", "served");
        run_git(&seed, &["push", "--quiet", bare.to_str().unwrap(), "main"]);
        let work = scratch.work("work");
        let scheme = if secure { "https" } else { "http" };
        run_git(&work, &["remote", "add", "origin", &format!("{scheme}://127.0.0.1:{}/a.git", server.port)]);
        let git = engine();
        git.set_credential_store(Arc::new(FakeStore::default()));
        git.trust_certificate("127.0.0.1", server.port, &harness::der_of(&cert));
        git.set_network_timeouts(std::time::Duration::from_secs(5), std::time::Duration::from_secs(2));
        // (the server could be counting: without this limit the wait has no end)
        git.set_server_work_limit(Some(std::time::Duration::from_secs(2)));
        let location = git.open(&work).unwrap();
        let error = no_launch(|| git.fetch(&location, &Cancel::new(), None)).unwrap_err();
        let log = server.header_log();
        let posts = log.iter().filter(|line| line.starts_with("POST ")).count();
        assert_eq!(posts, 1, "{scheme}: {error:#}: {log:?}");
        assert!(timed_out(&error).is_some(), "{scheme}: not a timeout: {error:#}");
    }
}
