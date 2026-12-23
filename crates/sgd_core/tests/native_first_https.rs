//! The very first thing a process does over HTTPS. The certificates of the system are read when the first connection needs
//! them, not when the first repository is opened, so the check has to be complete there: in a new process, in a clone and
//! in a fetch, and with several connections started together. Each case is a process of its own.
//!
//! Gated by `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`, on 127.0.0.1 only, like `native_transport.rs`.

#[path = "native_transport/harness.rs"]
mod harness;

use harness::{Scratch, Server, run_git, serial};
use sgd_core::{Cancel, Git, untrusted_certificate};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Barrier;
use std::time::Instant;

macro_rules! gated {
    () => {
        if !harness::enabled() {
            println!("SKIPPED: set {} = 1 to run the transport tests", harness::GATE);
            return;
        }
        let _serial = serial();
    };
}

/// The child: `SGD_FIRST` says what it does, `SGD_FIRST_URL` where, `SGD_FIRST_AT` in which folder. It says `RESULT` and how
/// each connection ended.
#[test]
fn first_child_runner() {
    let Ok(what) = std::env::var("SGD_FIRST") else { return };
    let at = PathBuf::from(std::env::var("SGD_FIRST_AT").unwrap());
    if what == "open" {
        let start = Instant::now();
        let git = Git::native(Vec::new());
        git.open(&at).unwrap();
        println!("\nOPENED {}", start.elapsed().as_secs_f64() * 1000.0);
        return;
    }
    let url = std::env::var("SGD_FIRST_URL").unwrap();
    let git = Git::native(Vec::new());
    if let Ok(authority) = std::env::var("SGD_FIRST_AUTHORITY") {
        // a repository is open; only then the file with the authorities gets its content
        git.open(&at.join("fetching")).unwrap();
        std::fs::copy(authority, std::env::var("SSL_CERT_FILE").unwrap()).unwrap();
    }
    let ended = |result: anyhow::Result<()>| match result {
        Ok(()) => "worked".to_string(),
        Err(error) if untrusted_certificate(&error).is_some() => "untrusted".to_string(),
        Err(error) => format!("other: {error:#}").replace('\n', " / "),
    };
    let clone = |name: &str| ended(git.clone_repository(&url, &at.join(name), &Cancel::new(), None).map(|_| ()));
    let fetch =
        || ended(git.open(&at.join("fetching")).and_then(|place| git.fetch(&place, &Cancel::new(), None)).map(|_| ()));
    let results = match what.as_str() {
        "clone" => vec![clone("cloned")],
        "fetch" => vec![fetch()],
        _ => {
            let start = Barrier::new(6);
            std::thread::scope(|scope| {
                let threads: Vec<_> = (0..6)
                    .map(|index| {
                        let (start, clone, fetch) = (&start, &clone, &fetch);
                        scope.spawn(move || {
                            start.wait();
                            if index == 0 { fetch() } else { clone(&format!("cloned-{index}")) }
                        })
                    })
                    .collect();
                threads.into_iter().map(|thread| thread.join().unwrap()).collect()
            })
        }
    };
    println!("\nRESULT {}", results.join("|"));
}

struct Site {
    server: Server,
    url: String,
    /// (WinHTTP and the system of macOS read no file)
    #[cfg_attr(any(windows, target_os = "macos"), expect(dead_code))]
    authority: PathBuf,
}

fn site(name: &str) -> Site {
    let (certificate, key, _) = harness::certificate(name);
    let server =
        harness::backend(name, &["--tls-cert", certificate.to_str().unwrap(), "--tls-key", key.to_str().unwrap()]);
    let bare = server.bare("a");
    let scratch = Scratch::new(&format!("{name}_seed"));
    let seed = scratch.work("seed");
    run_git(&seed, &["push", "--quiet", bare.to_str().unwrap(), "HEAD:refs/heads/main"]);
    let url = format!("https://localhost:{}/a.git", server.port);
    Site { server, url, authority: certificate.with_file_name("ca.pem") }
}

/// Runs the child in the new folder `at`, with `variables`, and gives back how its connections ended.
fn first(site: &Site, at: &Path, what: &str, variables: &[(&str, &Path)]) -> Vec<String> {
    std::fs::create_dir_all(at.join("fetching")).unwrap();
    run_git(&at.join("fetching"), &["init", "--quiet"]);
    run_git(&at.join("fetching"), &["remote", "add", "origin", &site.url]);
    let empty = at.join("empty.gitconfig");
    std::fs::write(&empty, "").unwrap();
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "first_child_runner", "--nocapture", "--test-threads=1"])
        .env("SGD_FIRST", what)
        .env("SGD_FIRST_AT", at)
        .env("SGD_FIRST_URL", &site.url)
        .env("GIT_CONFIG_GLOBAL", &empty)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .envs(variables.iter().copied())
        .output()
        .expect("run the child");
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(output.status.success(), "{what}: {text}\n{}", String::from_utf8_lossy(&output.stderr));
    let result = text.lines().find_map(|line| line.strip_prefix("RESULT ")).unwrap_or_else(|| panic!("{what}: {text}"));
    result.split('|').map(str::to_string).collect()
}

/// A server nobody vouches for gets no request, whatever comes first and however many come at once.
#[test]
fn an_untrusted_server_is_refused_by_the_first_connection_of_a_process() {
    gated!();
    let scratch = Scratch::new("first_untrusted");
    let site = site("first-untrusted");
    for round in 0..5 {
        for what in ["clone", "fetch", "together"] {
            let results = first(&site, &scratch.path(&format!("{what}-{round}")), what, &[]);
            assert!(results.iter().all(|result| result == "untrusted"), "{what}, {round}: {results:?}");
        }
    }
    let asked: Vec<String> = site.server.log_lines().into_iter().filter(|line| line.contains("a.git")).collect();
    assert!(asked.is_empty(), "the server was asked: {asked:?}");
}

/// The authorities of `SSL_CERT_FILE` and `SSL_CERT_DIR` count for the first connection of a process and for several at
/// once. They are read there: a file that got its content after a repository was opened counts as well. One that is damaged
/// or empty makes nothing trusted.
#[cfg(all(unix, not(target_os = "macos")))]
#[test]
fn the_authorities_are_read_by_the_first_connection_of_a_process() {
    gated!();
    let scratch = Scratch::new("first_trusted");
    let site = site("first-trusted");
    let nothing = scratch.path("nothing");
    std::fs::create_dir_all(&nothing).unwrap();
    for round in 0..5 {
        for what in ["clone", "fetch", "together"] {
            let variables = [("SSL_CERT_FILE", site.authority.as_path()), ("SSL_CERT_DIR", nothing.as_path())];
            let results = first(&site, &scratch.path(&format!("{what}-{round}")), what, &variables);
            assert!(results.iter().all(|result| result == "worked"), "{what}, {round}: {results:?}");
        }
    }
    for (name, content) in
        [("damaged", "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n"), ("empty", "")]
    {
        let file = scratch.path(&format!("{name}.pem"));
        for what in ["clone", "fetch", "together"] {
            std::fs::write(&file, content).unwrap();
            let mut variables = vec![("SSL_CERT_FILE", file.as_path()), ("SSL_CERT_DIR", nothing.as_path())];
            let results = first(&site, &scratch.path(&format!("{name}-{what}")), what, &variables);
            assert!(results.iter().all(|result| result == "untrusted"), "{name}, {what}: {results:?}");
            variables.push(("SGD_FIRST_AUTHORITY", site.authority.as_path()));
            let results = first(&site, &scratch.path(&format!("{name}-{what}-later")), what, &variables);
            assert!(results.iter().all(|result| result == "worked"), "{name}, {what}, filled later: {results:?}");
        }
    }
}

/// What the first repository a process opens costs, beside `git rev-parse`. `SGD_FIRST_ROUNDS` new processes of each, in
/// turns.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "a measurement"]
fn the_first_repository_a_process_opens() {
    gated!();
    let rounds: usize = std::env::var("SGD_FIRST_ROUNDS").ok().and_then(|text| text.parse().ok()).unwrap_or(31);
    let load = || std::fs::read_to_string("/proc/loadavg").unwrap().trim().to_string();
    let scratch = Scratch::new("first_open");
    let work = scratch.work("work");
    println!("EVIDENCE|load before {}", load());
    let (mut inside, mut whole, mut git, mut nothing) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let child = |what: Option<&str>| {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(["--exact", "first_child_runner", "--nocapture", "--test-threads=1"]).env("SGD_FIRST_AT", &work);
        if let Some(what) = what {
            command.env("SGD_FIRST", what);
        }
        let start = Instant::now();
        let output = command.output().unwrap();
        let took = start.elapsed().as_secs_f64() * 1000.0;
        assert!(output.status.success());
        (took, String::from_utf8_lossy(&output.stdout).into_owned())
    };
    for round in 0..=rounds {
        for step in 0..3 {
            match (round + step) % 3 {
                0 => {
                    let (took, text) = child(Some("open"));
                    whole.push(took);
                    let opened = text.lines().find_map(|line| line.strip_prefix("OPENED ")).unwrap();
                    inside.push(opened.parse::<f64>().unwrap());
                }
                1 => nothing.push(child(None).0),
                _ => {
                    let start = Instant::now();
                    run_git(&work, &["rev-parse", "--git-dir"]);
                    git.push(start.elapsed().as_secs_f64() * 1000.0);
                }
            }
        }
    }
    for (what, mut times) in [
        ("the open alone, in the process", inside),
        ("the whole process with it", whole),
        ("the same process without it", nothing),
        ("git rev-parse", git),
    ] {
        // (the first round fills the caches)
        times.remove(0);
        times.sort_by(f64::total_cmp);
        let at = |part: f64| times[((times.len() - 1) as f64 * part).round() as usize];
        println!(
            "EVIDENCE|{what}: median {:.2} ms, 10% {:.2}, 90% {:.2} ({} runs)",
            at(0.5),
            at(0.1),
            at(0.9),
            times.len()
        );
    }
    println!("EVIDENCE|load after {}", load());
}
