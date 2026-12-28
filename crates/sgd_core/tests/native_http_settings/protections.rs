//! The settings by which people protect themselves: `push.gpgSign`, `http.pinnedPubkey`, `http.sslVersion`,
//! `transfer.credentialsInUrl` and `http.followRedirects`, with Git 2.56.1 as the twin. What is counted is what a server was asked.

use super::*;
use sgd_core::NetworkRefused;

const SECRET: &str = "made-up-password";

/// The refusal by the name of `setting`, which has no password in it, or what it was instead.
fn refused_by<'a>(error: &'a anyhow::Error, setting: &str, case: &str) -> &'a NetworkRefused {
    assert!(!format!("{error:#} {error:?}").contains(SECRET), "{case}: a password is shown");
    let refused = network_refused(error).unwrap_or_else(|| panic!("{case}: not refused by name: {error:#}"));
    assert_eq!(refused.setting, setting, "{case}: {}", refused.message);
    refused
}

fn fetch(work: &std::path::Path) -> anyhow::Result<Vec<String>> {
    let git = engine(&[]);
    git.fetch_noticing(&git.open(work).unwrap(), None, &Cancel::new(), None)
}

fn push(work: &std::path::Path) -> anyhow::Result<Vec<String>> {
    let git = engine(&[]);
    git.push_noticing(&git.open(work).unwrap(), "main", Some("origin"), None, &Cancel::new(), None)
}

/// Runs `body` with `settings` at the end of the person's own file (that of this run; the tests run one by one).
fn with_own_settings<T>(settings: &str, body: impl FnOnce() -> T) -> T {
    struct Before(PathBuf, String);
    impl Drop for Before {
        fn drop(&mut self) {
            std::fs::write(&self.0, &self.1).unwrap();
        }
    }
    let file = harness::init().root.join("home").join(".gitconfig");
    let before = Before(file.clone(), std::fs::read_to_string(&file).unwrap());
    std::fs::write(&file, format!("{}{settings}", before.1)).unwrap();
    body()
}

/// A person who wants signed pushes only gets no other. Git ends where the server takes no signed push, and so does the engine,
/// before the server is asked; with `if-asked` both push into a folder that does not ask for a signature.
#[test]
fn a_push_that_has_to_be_signed_is_not_made_without() {
    gated!();
    let scratch = Scratch::new("http_signed_push");
    for (index, (settings, goes)) in [
        ("", true),
        ("gpgSign = true", false),
        ("gpgSign = yes", false),
        ("gpgSign = 1", false),
        ("gpgSign", false),
        ("gpgSign = if-asked", true),
        ("gpgSign = If-Asked", true),
        ("gpgSign = no", true),
        ("gpgSign =", true),
        ("gpgSign = perhaps", false),
        ("gpgSign = true\ngpgSign = false", true),
        ("gpgSign = false\ngpgSign = true", false),
        ("gpgSign = perhaps\ngpgSign = false", false),
    ]
    .into_iter()
    .enumerate()
    {
        for side in ["git", "ours"] {
            let case = format!("{settings:?}, {side}");
            let bare = scratch.path(&format!("{side}-{index}.git"));
            run_git(&scratch.dir, &["init", "--quiet", "--bare", "--initial-branch=main", bare.to_str().unwrap()]);
            let settings = format!("[push]\n{settings}\n");
            let work = repository(&scratch, &format!("{side}-{index}"), bare.to_str().unwrap(), &settings);
            if side == "git" {
                let (went, said) = harness::try_git(&work, &["push", "origin", "main"]);
                assert_eq!(went, goes, "{case}: {said}");
            } else if goes {
                push(&work).unwrap_or_else(|error| panic!("{case}: {error:#}"));
            } else {
                refused_by(&push(&work).unwrap_err(), "push.gpgSign", &case);
            }
            assert_eq!(harness::try_git(&bare, &["rev-parse", "--verify", "main"]).0, goes, "{case}");
        }
    }
    // (over http Git has asked the server once by then; a fetch is not concerned)
    let (port, asked) = repository_server(None);
    let work = repository(&scratch, "http", &format!("http://127.0.0.1:{port}/a.git"), "[push]\ngpgSign = true\n");
    let error = push(&work).unwrap_err();
    assert!(refused_by(&error, "push.gpgSign", "http").message.contains("nothing was sent"), "{error:#}");
    assert_eq!(*asked.lock().unwrap(), []);
    assert!(network_refused(&fetch(&work).unwrap_err()).is_none());
    assert!(!asked.lock().unwrap().is_empty());
}

/// A server is asked only when it has the key that `http.pinnedPubkey` names. The engine can't look at the key, so it asks no
/// server that the setting is for. (Known difference: Git goes on where the address has no encryption.)
#[test]
fn a_server_whose_key_is_pinned_is_not_asked() {
    gated!();
    let scratch = Scratch::new("http_pinned_key");
    let (cert, key, _) = harness::certificate("http-settings");
    let text = |path: &PathBuf| path.to_str().unwrap().replace('\\', "/");
    let wrong = format!("sha256//{}=", "A".repeat(43));
    for (index, (settings, setting)) in [
        (format!("[http]\npinnedPubkey = {wrong}\n"), "http.pinnedPubkey"),
        ("[http]\npinnedPubkey =\n".to_string(), "http.pinnedPubkey"),
        ("[http]\npinnedPubkey\n".to_string(), "http.pinnedPubkey"),
        (format!("[http \"{{server}}\"]\npinnedPubkey = {wrong}\n"), "http.{server}.pinnedPubkey"),
        (format!("[http \"https://other.example/\"]\npinnedPubkey = {wrong}\n"), ""),
        // (Git goes by the address of the remote: a pin for a place below it, or beside it, does not count)
        (format!("[http \"{{server}}/a.git/info/\"]\npinnedPubkey = {wrong}\n"), ""),
        (format!("[http \"{{server}}/a.git/info/refs\"]\npinnedPubkey = {wrong}\n"), ""),
        (format!("[http \"{{server}}/b.git\"]\npinnedPubkey = {wrong}\n"), ""),
        (format!("[http \"https://{OWN_HOST}:1/\"]\npinnedPubkey = {wrong}\n"), ""),
    ]
    .into_iter()
    .enumerate()
    {
        let server = harness::fixture(
            &format!("pinned-{index}"),
            &["--mode", "certswap", "--cert", &text(&cert), "--key", &text(&key)],
        );
        let address = format!("https://{OWN_HOST}:{}", server.port);
        let fill = |text: &str| text.replace("{server}", &address);
        let work = repository(&scratch, &format!("work-{index}"), &format!("{address}/a.git"), &fill(&settings));
        let trusted = format!("http.sslCAInfo={}", text(&cert));
        // (Git for Windows would look for the certificate in the system's store)
        if cfg!(not(windows)) {
            harness::try_git(&work, &["-c", &trusted, "-c", "credential.helper=", "fetch"]);
            assert_eq!(requests(&server).is_empty(), !setting.is_empty(), "{settings:?}: what Git does");
        }
        let before = requests(&server).len();
        let git = engine(&[]);
        let check = git.check_remote(&git.open(&work).unwrap(), "origin", &Cancel::new(), None).unwrap_err();
        for error in [fetch(&work).unwrap_err(), push(&work).unwrap_err(), check] {
            if setting.is_empty() {
                assert!(untrusted_certificate(&error).is_some(), "{settings:?}: {error:#}");
            } else {
                refused_by(&error, &fill(setting), &settings);
            }
        }
        assert_eq!(requests(&server).len(), before, "{settings:?}: a request was sent");
    }
    // (without encryption: the server may lead to its https address)
    let (port, asked) = repository_server(None);
    let settings = format!("[http]\npinnedPubkey = {wrong}\n");
    let work = repository(&scratch, "http", &format!("http://127.0.0.1:{port}/a.git"), &settings);
    refused_by(&fetch(&work).unwrap_err(), "http.pinnedPubkey", "http");
    assert_eq!(*asked.lock().unwrap(), []);
}

/// The oldest version of TLS that a person allows: the server speaks TLS 1.2 only, so there is no connection to it where the
/// limit is 1.3, and the message names the setting. (All versions: `native_tls_versions`.)
#[test]
fn an_older_tls_that_is_not_allowed_is_not_used() {
    gated!();
    let scratch = Scratch::new("http_tls_version");
    let (cert, key, _) = harness::certificate("http-settings");
    let text = |path: &PathBuf| path.to_str().unwrap().replace('\\', "/");
    let server = harness::backend(
        "http-tls-1.2",
        &["--tls-cert", &text(&cert), "--tls-key", &text(&key), "--tls-version", "1.2"],
    );
    run_git(&scratch.work("first"), &["push", "-q", server.bare("a").to_str().unwrap(), "main"]);
    let address = format!("https://{OWN_HOST}:{}", server.port);
    let fill = |text: &str| text.replace("{server}", &address);
    const OWN: &str = "http.{server}.sslVersion";
    const PLAIN: &str = "http.sslVersion";
    const VARIABLE: &str = "GIT_SSL_VERSION";
    let general = |value: &str| format!("[http]\nsslVersion = {value}\n");
    let at = |place: &str, value: &str| format!("[http \"{place}\"]\nsslVersion = {value}\n");
    // (the settings, the variable, the one that counts, the oldest 1.x that it allows; None: a word that Git doesn't know)
    let rows: Vec<(String, Option<&str>, &str, Option<u8>)> = vec![
        (String::new(), None, PLAIN, Some(0)),
        (general(""), None, PLAIN, Some(0)),
        (general("sslv3"), None, PLAIN, Some(0)),
        (general("tlsv1"), None, PLAIN, Some(0)),
        (general("tlsv1.0"), None, PLAIN, Some(0)),
        (general("tlsv1.1"), None, PLAIN, Some(1)),
        (general("tlsv1.2"), None, PLAIN, Some(2)),
        (general("tlsv1.3"), None, PLAIN, Some(3)),
        (general("TLSv1.3"), None, PLAIN, None),
        (general("tlsv1.4"), None, PLAIN, None),
        (general("tlsv1.3") + &general(""), None, PLAIN, Some(0)),
        (general("tlsv1.3") + &general("tlsv1.0"), None, PLAIN, Some(0)),
        (at("{server}", "tlsv1.3") + &general("tlsv1.0"), None, OWN, Some(3)),
        (at("{server}", "tlsv1.0") + &general("tlsv1.3"), None, OWN, Some(0)),
        (at("https://other.example", "tlsv1.3"), None, PLAIN, Some(0)),
        (at("{server}/b.git", "tlsv1.3"), None, PLAIN, Some(0)),
        (String::new(), Some("tlsv1.3"), VARIABLE, Some(3)),
        (general("tlsv1.0"), Some("tlsv1.3"), VARIABLE, Some(3)),
        (at("{server}", "tlsv1.3"), Some("tlsv1.0"), VARIABLE, Some(0)),
        (at("{server}", "tlsv1.3"), Some(""), VARIABLE, Some(0)),
        (general("tlsv1.3"), Some("nonsense"), VARIABLE, None),
    ];
    for (index, (settings, variable, setting, least)) in rows.into_iter().enumerate() {
        let (settings, setting) = (fill(&settings), fill(setting));
        let work = repository(&scratch, &format!("work-{index}"), &format!("{address}/a.git"), &settings);
        let case = format!("{settings:?}, {variable:?}");
        if cfg!(not(windows)) {
            let trusted = format!("http.sslCAInfo={}", text(&cert));
            let mut git = harness::oracle_command(&work);
            git.args(["-c", &trusted, "ls-remote", "origin"]);
            if let Some(value) = variable {
                git.env(VARIABLE, value);
            }
            let done = git.output().unwrap();
            let said = String::from_utf8_lossy(&done.stderr);
            assert_eq!(done.status.success(), least != Some(3), "{case}: Git: {said}");
            assert_eq!(said.contains("unsupported ssl version"), least.is_none(), "{case}: Git: {said}");
        }
        let variables: Vec<(&str, &str)> = variable.map(|value| (VARIABLE, value)).into_iter().collect();
        let git = engine(&variables);
        let at = git.open(&work).unwrap();
        let errors = [
            git.fetch_noticing(&at, None, &Cancel::new(), None).unwrap_err(),
            git.push_noticing(&at, "main", Some("origin"), None, &Cancel::new(), None).unwrap_err(),
            git.check_remote(&at, "origin", &Cancel::new(), None).unwrap_err(),
        ];
        for error in errors {
            if least == Some(3) {
                let said = format!("{error:#}");
                println!("EVIDENCE|{said}");
                assert!(untrusted_certificate(&error).is_none(), "{case}: {said}");
                assert!(said.contains(&format!("{setting} allows no version of TLS before 1.3")), "{case}: {said}");
            } else {
                assert!(untrusted_certificate(&error).is_some(), "{case}: {error:#}");
            }
        }
    }

    // One without a value stops Git too, and a word that Git doesn't know is told beside the result. (Without encryption, so
    // that the certificate of the tests is not in the way.)
    let server = harness::backend("http-tls-none", &[]);
    run_git(&scratch.path("first"), &["push", "-q", server.bare("a").to_str().unwrap(), "main"]);
    let address = format!("http://127.0.0.1:{}/a.git", server.port);
    let work = repository(&scratch, "no-value", &address, "[http]\nsslVersion\n");
    assert!(!harness::try_git(&work, &["fetch"]).0);
    assert!(format!("{:#}", fetch(&work).unwrap_err()).contains(PLAIN));
    let work = repository(&scratch, "unknown", &address, &general("TLSv1.3"));
    let (went, said) = harness::try_git(&work, &["fetch"]);
    assert!(went && said.contains("unsupported ssl version TLSv1.3"), "{said}");
    run_git(&work, &["reset", "-q", "--hard", "refs/remotes/origin/main"]);
    run_git(&work, &["commit", "-q", "--allow-empty", "-m", "more"]);
    for notices in [fetch(&work).unwrap(), push(&work).unwrap()] {
        assert!(
            notices.iter().any(|line| line.contains("http.sslVersion has a value that Git does not know")),
            "{notices:?}"
        );
    }
    let work = repository(&scratch, "limited", &address, &general("tlsv1.3"));
    assert!(harness::try_git(&work, &["fetch"]).0);
    assert_eq!(fetch(&work).unwrap(), Vec::<String>::new());

    // A server that is not there, one that takes no connection and one that ends it: none of them is for want of a version.
    let closed = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port();
    let ends = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let ended = ends.local_addr().unwrap().port();
    std::thread::spawn(move || ends.incoming().for_each(drop));
    for (name, host) in [
        ("no-host", "no-such-host.invalid".to_string()),
        ("closed-port", format!("127.0.0.1:{closed}")),
        ("ends", format!("127.0.0.1:{ended}")),
    ] {
        let work = repository(&scratch, name, &format!("https://{host}/a.git"), &general("tlsv1.3"));
        let said = format!("{:#}", fetch(&work).unwrap_err());
        println!("EVIDENCE|{name}|{said}");
        assert!(!said.contains("version of TLS") && !said.contains(PLAIN), "{name}: {said}");
    }
}

/// Which addresses `transfer.credentialsInUrl` looks at. Git lets a `pushurl` and what `pushInsteadOf` makes pass; the engine
/// does not (known difference).
#[test]
fn an_address_with_a_password_is_used_as_the_setting_says() {
    gated!();
    let scratch = Scratch::new("http_password_in_address");
    const URL: &str = "[remote \"origin\"]\nurl = {bad}/a.git\n";
    const IN_URL: &str = "The address in remote.origin.url";
    // the word; more settings; a push; whether Git and the engine refuse; what the engine says of the place
    let cases: &[(&str, &str, bool, bool, bool, &str)] = &[
        ("", URL, false, false, false, ""),
        ("allow", URL, false, false, false, ""),
        ("warn", URL, false, false, false, ""),
        ("die", URL, false, true, true, IN_URL),
        ("die", URL, true, true, true, IN_URL),
        ("die", "", false, false, false, ""),
        ("DIE", "", false, true, true, "a value that is not known"),
        ("perhaps", URL, true, true, true, "a value that is not known"),
        ("die", "[remote \"origin\"]\nurl = http://ann:@127.0.0.1:{port}/a.git\n", false, true, true, IN_URL),
        (
            "die",
            "[remote \"origin\"]\nurl = http://:made-up-password@127.0.0.1:{port}/a.git\n",
            false,
            true,
            true,
            IN_URL,
        ),
        ("die", "[remote \"origin\"]\nurl = http://ann@127.0.0.1:{port}/a.git\n", false, false, false, ""),
        ("die", "[remote \"origin\"]\nurl = {good}/a:b@c.git\n", false, false, false, ""),
        ("die", "[remote \"origin\"]\nurl = ssh://ann:made-up-password@127.0.0.1:1/a.git\n", false, true, true, IN_URL),
        (
            "die",
            "[remote \"origin\"]\nurl = file://ann:made-up-password@localhost/none.git\n",
            false,
            true,
            true,
            IN_URL,
        ),
        // (the second address of a fetch is not used, and Git looks at it all the same)
        ("die", "url = {bad}/b.git\n", false, true, true, IN_URL),
        (
            "die",
            "[url \"{good}/\"]\ninsteadOf = {bad}/\n[remote \"origin\"]\nurl = {bad}/a.git\n",
            false,
            false,
            false,
            "",
        ),
        ("die", "[url \"{bad}/\"]\ninsteadOf = {good}/\n", false, true, true, "insteadOf makes of remote.origin.url"),
        ("die", "pushurl = {good}/b.git\n[remote \"origin\"]\nurl = {bad}/a.git\n", true, true, true, IN_URL),
        ("die", "pushurl = {bad}/b.git\n", false, false, false, ""),
        ("die", "pushurl = {bad}/b.git\n", true, false, true, "The address in remote.origin.pushurl"),
        (
            "die",
            "[url \"{bad}/\"]\npushInsteadOf = {good}/\n",
            true,
            false,
            true,
            "pushInsteadOf makes of remote.origin.url",
        ),
    ];
    for (index, (word, more, pushes, gits, ours, place)) in cases.iter().enumerate() {
        for side in ["git", "ours"] {
            let (port, asked) = repository_server(None);
            let good = format!("http://127.0.0.1:{port}");
            let bad = format!("http://ann:{SECRET}@127.0.0.1:{port}");
            let settings = match *word {
                "" => more.to_string(),
                word => format!("{more}[transfer]\ncredentialsInUrl = {word}\n"),
            };
            let settings =
                settings.replace("{good}", &good).replace("{bad}", &bad).replace("{port}", &port.to_string());
            let work = repository(&scratch, &format!("{side}-{index}"), &format!("{good}/a.git"), "");
            // (a `url` of its own takes the place of the first one)
            if settings.contains("[remote \"origin\"]\nurl = ") {
                run_git(&work, &["config", "--unset", "remote.origin.url"]);
            }
            let file = work.join(".git").join("config");
            std::fs::write(&file, std::fs::read_to_string(&file).unwrap() + &settings).unwrap();
            let case = format!("case {index}, {word:?}, {more:?}, push: {pushes}, {side}");
            let is_refused = if side == "git" {
                let command = if *pushes { &["push", "origin", "main"][..] } else { &["fetch", "origin"] };
                let (_, said) = harness::try_git(&work, &[&["-c", "credential.helper="], command].concat());
                let is_refused = said.contains("fatal: URL '") || said.contains("unrecognized value");
                assert_eq!(is_refused, *gits, "{case}: {said}");
                is_refused
            } else {
                let error = if *pushes { push(&work) } else { fetch(&work) }.unwrap_err();
                if *ours {
                    let refused = refused_by(&error, "transfer.credentialsInUrl", &case);
                    assert!(refused.message.contains(place), "{case}: {}", refused.message);
                    assert!(refused.message.contains("Nothing was sent"), "{case}: {}", refused.message);
                } else {
                    let said = format!("{error:#}");
                    assert!(network_refused(&error).is_none() && !said.contains(SECRET), "{case}: {said}");
                }
                *ours
            };
            assert_eq!(asked.lock().unwrap().is_empty(), is_refused, "{case}");
        }
    }
}

/// With `warn` the operation goes on, and the person is told once where the password stands, not what it is.
#[test]
fn a_password_in_an_address_is_told_where_the_setting_wants_it() {
    gated!();
    let scratch = Scratch::new("http_password_told");
    let server = harness::backend("password-told", &["--user", "ann", "--password", SECRET]);
    server.bare("a");
    let address = |sign_in: &str| format!("http://{sign_in}127.0.0.1:{}/a.git", server.port);
    let bad = address(&format!("ann:{SECRET}@"));
    let work = repository(&scratch, "work", &bad, "[transfer]\ncredentialsInUrl = warn\n");
    let told = |lines: Vec<String>, case: &str| {
        let [line] = &lines[..] else { panic!("{case}: {lines:?}") };
        assert!(line.starts_with("The address in remote.origin.url has a password in it."), "{case}: {line}");
        assert!(!line.contains(SECRET), "{case}: a password is shown");
    };
    told(push(&work).unwrap(), "push");
    told(fetch(&work).unwrap(), "fetch");
    run_git(&work, &["config", "transfer.credentialsInUrl", "allow"]);
    assert_eq!(fetch(&work).unwrap(), Vec::<String>::new());
    // the connection check, and an address that no setting names
    run_git(&work, &["config", "transfer.credentialsInUrl", "die"]);
    let git = engine(&[]);
    let location = git.open(&work).unwrap();
    let before = server.log_lines().len();
    for (name, place) in [("origin", "The address in remote.origin.url"), (bad.as_str(), "The address of the remote")] {
        let error = git.check_remote(&location, name, &Cancel::new(), None).unwrap_err();
        let refused = refused_by(&error, "transfer.credentialsInUrl", place);
        assert!(refused.message.starts_with(place), "{}", refused.message);
    }
    // a clone, where a rule of the person puts the password in (one that is typed is refused in any case)
    let rule = format!("[url \"{bad}\"]\ninsteadOf = {}\n", address(""));
    let clone = |word: &str| {
        let target = scratch.path(&format!("clone-{word}"));
        let settings = format!("{rule}[transfer]\ncredentialsInUrl = {word}\n");
        let made = with_own_settings(&settings, || {
            engine(&[]).clone_repository_noticing(&address(""), &target, None, &Cancel::new(), None)
        });
        (made.map(|(_, lines)| lines), target)
    };
    let (made, target) = clone("die");
    let refused = refused_by(&made.unwrap_err(), "transfer.credentialsInUrl", "clone").message.clone();
    assert!(refused.starts_with("The address to clone") && !target.exists(), "{refused}");
    assert_eq!(server.log_lines().len(), before, "a request was sent");
    let (made, target) = clone("warn");
    let lines = made.unwrap();
    assert!(target.join("a.txt").is_file());
    assert!(lines.len() == 1 && lines[0].contains("insteadOf makes of remote.origin.url"), "{lines:?}");
    assert!(!lines[0].contains(SECRET));
}

/// The address of a submodule goes by the settings of the repository it is in as well. (Known difference: Git's clone reads the
/// person's own ones only.)
#[test]
fn a_submodule_whose_address_has_a_password_is_not_asked_for() {
    gated!();
    let scratch = Scratch::new("http_password_submodule");
    for (index, (own, repositorys, git_asks)) in [(true, false, false), (false, true, true)].into_iter().enumerate() {
        for side in ["git", "ours"] {
            let (port, asked) = repository_server(None);
            let word = "[transfer]\ncredentialsInUrl = die\n";
            let here = if repositorys { word } else { "" };
            let work = repository(&scratch, &format!("{side}-{index}"), "nowhere", here);
            let modules =
                format!("[submodule \"s\"]\n\tpath = s\n\turl = http://ann:{SECRET}@127.0.0.1:{port}/s.git\n");
            std::fs::write(work.join(".gitmodules"), modules).unwrap();
            run_git(&work, &["add", ".gitmodules"]);
            let link = format!("160000,{},s", "1".repeat(harness::id_digits()));
            run_git(&work, &["update-index", "--add", "--cacheinfo", &link]);
            run_git(&work, &["commit", "--quiet", "-m", "a submodule"]);
            with_own_settings(if own { word } else { "" }, || {
                if side == "git" {
                    assert!(!harness::try_git(&work, &["submodule", "update", "--init"]).0);
                    return;
                }
                let git = engine(&[]);
                let paths = ["s".to_string()];
                let error =
                    git.initialize_submodules(&git.open(&work).unwrap(), &paths, None, &Cancel::new()).unwrap_err();
                let refused = refused_by(&error, "transfer.credentialsInUrl", side);
                assert!(refused.message.starts_with("The address of the submodule"), "{}", refused.message);
            });
            assert_eq!(!asked.lock().unwrap().is_empty(), side == "git" && git_asks, "{index}, {side}");
        }
    }
}

/// No redirect is followed against `http.followRedirects`: not the first one, not one after a sign-in, and not of a push. The
/// one difference: with `true` Git follows a redirect of the later requests too, and the engine never does.
#[test]
fn a_redirect_is_followed_only_where_the_setting_allows_it() {
    gated!();
    let scratch = Scratch::new("http_follow_redirects");
    const FOLLOW: &str = "followRedirects";
    // the settings; whether the first redirect is followed (None: the value is an error)
    let cases: &[(&str, Option<bool>)] = &[
        ("", Some(true)),
        ("[http]\n{f} = initial\n", Some(true)),
        ("[http]\n{f} = true\n", Some(true)),
        ("[http]\n{f}\n", Some(true)),
        ("[http]\n{f} = false\n", Some(false)),
        ("[http]\n{f} = 0\n", Some(false)),
        ("[http]\n{f} =\n", Some(false)),
        ("[http]\n{f} = Initial\n", None),
        ("[http]\n{f} = perhaps\n", None),
        ("[http \"{server}\"]\n{f} = false\n[http]\n{f} = true\n", Some(false)),
        ("[http]\n{f} = false\n[http \"{server}\"]\n{f} = initial\n", Some(true)),
        ("[http \"http://other.example/\"]\n{f} = false\n", Some(true)),
    ];
    let get = |place: &str| (format!("GET {place}/a.git/info/refs"), false);
    for (index, (settings, follows)) in cases.iter().enumerate() {
        for pushes in [false, true] {
            let mut seen = Vec::new();
            for side in ["git", "ours"] {
                let (port, asked) = repository_server(Some(("GET", "/".to_string())));
                let server = format!("http://127.0.0.1:{port}");
                let fill = settings.replace("{f}", FOLLOW).replace("{server}", &server);
                let work = repository(&scratch, &format!("{side}-{index}-{pushes}"), &format!("{server}/a.git"), &fill);
                let case = format!("{settings:?}, push: {pushes}, {side}");
                if side == "git" {
                    let command = if pushes { &["push", "origin", "main"][..] } else { &["fetch"] };
                    assert!(!harness::try_git(&work, command).0, "{case}");
                } else {
                    let error = if pushes { push(&work) } else { fetch(&work) }.unwrap_err();
                    if *follows == Some(true) {
                        assert!(network_refused(&error).is_none(), "{case}: {error:#}");
                    } else {
                        let own = settings.starts_with("[http \"{server}\"]");
                        let setting = if own { format!("http.{server}.{FOLLOW}") } else { format!("http.{FOLLOW}") };
                        let said = &refused_by(&error, &setting, &case).message;
                        assert!(follows.is_none() || said.contains("/moved/a.git"), "{case}: {said}");
                    }
                }
                seen.push(asked.lock().unwrap().clone());
            }
            let case = format!("{settings:?}, push: {pushes}: {seen:?}");
            match follows {
                None => assert_eq!(seen, [[], []] as [[(String, bool); 0]; 2], "{case}"),
                Some(false) => assert_eq!(seen, [[get("")], [get("")]], "{case}"),
                Some(true) => {
                    assert!(seen.iter().all(|asked| asked.starts_with(&[get(""), get("/moved")])), "{case}");
                }
            }
        }
    }
    // after a sign-in
    for (settings, requests) in [("", 3), ("[http]\nfollowRedirects = false\n", 2)] {
        for side in ["git", "ours"] {
            let (port, asked) = repository_server_that(Some(("GET", "/".to_string())), true);
            let address = format!("http://127.0.0.1:{port}/a.git");
            let work = repository(&scratch, &format!("{side}-sign-in-{requests}"), &address, settings);
            if side == "git" {
                let helper = "credential.helper=!f() { echo username=alice; echo password=saved; }; f";
                assert!(!harness::try_git(&work, &["-c", helper, "fetch"]).0);
            } else {
                let git = engine(&[]);
                git.set_credential_store(Arc::new(Saved));
                let error = git.fetch(&git.open(&work).unwrap(), &Cancel::new(), None).unwrap_err();
                assert_eq!(network_refused(&error).is_some(), requests == 2, "{settings:?}: {error:#}");
            }
            let asked = asked.lock().unwrap().clone();
            let first = [get(""), (get("").0, true), (get("/moved").0, true)];
            assert_eq!(asked[..requests.min(asked.len())], first[..requests], "{settings:?}, {side}");
            assert!(requests == 3 || asked.len() == 2, "{settings:?}, {side}: {asked:?}");
        }
    }
    // a later request, which only Git's `true` sends on
    for (word, gits) in [("true", 3), ("initial", 2), ("false", 2)] {
        for side in ["git", "ours"] {
            let (port, asked) = repository_server(Some(("POST", "/".to_string())));
            let settings = format!("[http]\nfollowRedirects = {word}\n");
            let address = format!("http://127.0.0.1:{port}/a.git");
            let work = repository(&scratch, &format!("{side}-later-{word}"), &address, &settings);
            if side == "git" {
                assert!(!harness::try_git(&work, &["fetch"]).0);
            } else {
                fetch(&work).unwrap_err();
            }
            let asked = asked.lock().unwrap().clone();
            assert_eq!(asked.len(), if side == "git" { gits } else { 2 }, "{word}, {side}: {asked:?}");
        }
    }
}
