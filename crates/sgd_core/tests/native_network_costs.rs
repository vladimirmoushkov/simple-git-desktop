//! What a fetch with nothing new and a push of one commit cost in a repository with many references, next to Git, over the
//! fixtures' http server (`git http-backend` on 127.0.0.1). A measurement, not a check: `#[ignore]`, run through the build
//! slot with `SGD_MEASURE=1 SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1` and `--ignored --nocapture`.
//!
//! `SGD_COST_REFS` (20,000; the second measurement: 200 and 20,000; the third: 200) references, half branches and half tags, packed on both sides; `SGD_COST_ROUNDS` (15) rounds, in
//! which every variant runs once, in a rotated order. Git runs as it is and once more without the `git maintenance` it
//! starts after a fetch. Each result is an `EVIDENCE|` line with the median and the quartiles in milliseconds; the load of
//! the machine is written before and after.

#[path = "native_transport/harness.rs"]
mod harness;

use harness::{Scratch, engine_variables, init, oracle_command, run_git, serial, timed_command};
use sgd_core::{Cancel, Git, GitAuthentication, GitAuthenticationKind, untrusted_certificate};
use std::io::Write;
use std::path::Path;
use std::process::Stdio;
use std::time::Instant;

fn number(name: &str, default: usize) -> usize {
    std::env::var(name).ok().and_then(|text| text.parse().ok()).unwrap_or(default)
}

fn load() -> String {
    std::fs::read_to_string("/proc/loadavg").unwrap_or_else(|_| "unknown".into()).trim().to_string()
}

fn timed(what: impl FnOnce()) -> f64 {
    let start = Instant::now();
    what();
    start.elapsed().as_secs_f64() * 1000.0
}

/// The value at `part` (0 to 1) of the sorted times.
fn at(times: &[f64], part: f64) -> f64 {
    let mut sorted = times.to_vec();
    sorted.sort_by(f64::total_cmp);
    sorted[((sorted.len() - 1) as f64 * part).round() as usize]
}

/// A name, and what runs once and says how long it took.
type Variant<'a> = (&'a str, Box<dyn FnMut() -> f64 + 'a>);

/// Runs each variant once a round, a different one first each time, and says what they took. `prepare` runs before each
/// round and is not counted.
fn turns(what: &str, rounds: usize, prepare: &mut dyn FnMut(), variants: &mut [Variant<'_>]) {
    println!("EVIDENCE|{what}: load before {}", load());
    let mut times = vec![Vec::new(); variants.len()];
    for round in 0..=rounds {
        prepare();
        for step in 0..variants.len() {
            let which = (round + step) % variants.len();
            let took = variants[which].1();
            // (the first round fills the caches)
            if round > 0 {
                times[which].push(took);
            }
        }
    }
    println!("EVIDENCE|{what}: load after {}", load());
    let git = at(&times[0], 0.5);
    for ((name, _), times) in variants.iter().zip(&times) {
        let (low, middle, high) = (at(times, 0.25), at(times, 0.5), at(times, 0.75));
        println!("EVIDENCE|{what}: {name}: {middle:.1} ms ({low:.1} to {high:.1}), {:.2} of Git", middle / git);
    }
}

fn git(folder: &Path, arguments: &[&str]) {
    let output = timed_command(folder).args(arguments).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}

/// Makes the server's repository `name`: a history of 500 commits on `main`, and the references spread over it, half
/// `refs/heads/topic/<even number>` and half tags, packed.
fn fill(bare: &Path, references: usize) {
    let mut import =
        oracle_command(bare).args(["fast-import", "--quiet"]).stdin(Stdio::piped()).spawn().expect("fast-import");
    let mut input = Vec::new();
    for commit in 1..=500 {
        write!(
            input,
            "commit refs/heads/main\nmark :{commit}\ncommitter T <t@example.com> {} +0000\ndata 2\nm\nM 100644 inline f{}\n\
             data 4\n{commit:04}\n",
            1_700_000_000 + commit,
            commit % 50
        )
        .unwrap();
    }
    add_references(&mut input, references);
    import.stdin.take().unwrap().write_all(&input).unwrap();
    assert!(import.wait().unwrap().success());
    run_git(bare, &["pack-refs", "--all"]);
    run_git(bare, &["repack", "-adq"]);
}

fn add_references(input: &mut Vec<u8>, references: usize) {
    for number in 0..references {
        let kind = if number % 2 == 0 { "heads" } else { "tags" };
        write!(input, "reset refs/{kind}/topic/{number:06}\nfrom :{}\n\n", number % 500 + 1).unwrap();
    }
}

#[test]
#[ignore = "a measurement"]
fn a_fetch_with_nothing_new_and_a_push_of_one_commit_with_many_references() {
    assert!(harness::enabled(), "set {} = 1", harness::GATE);
    let _serial = serial();
    let (references, rounds) = (number("SGD_COST_REFS", 20_000), number("SGD_COST_ROUNDS", 15));
    let scratch = Scratch::new("network_costs");
    let server = &init().servers.http;
    let bare = server.bare("costs");
    fill(&bare, references);

    let address = format!("http://127.0.0.1:{}/costs.git", server.port);
    let clone = |name: &str| {
        let folder = scratch.path(name);
        run_git(&scratch.dir, &["clone", "--quiet", &address, folder.to_str().unwrap()]);
        run_git(&folder, &["switch", "--quiet", "-c", name]);
        run_git(&folder, &["pack-refs", "--all"]);
        assert!(run_git(&folder, &["for-each-ref", "--count=1", "refs/remotes/origin/topic"]).contains("topic"));
        folder
    };
    let (theirs, ours) = (clone("theirs"), clone("ours"));
    let engine = Git::native(engine_variables());
    let location = engine.open(&ours).unwrap();
    let (git_clone, engine_clone) = (scratch.path("git_clone"), scratch.path("engine_clone"));
    turns(
        &format!("clone, {references} references"),
        rounds,
        &mut || {
            for folder in [&git_clone, &engine_clone] {
                let _ = std::fs::remove_dir_all(folder);
            }
        },
        &mut [
            (
                "Git",
                Box::new(|| timed(|| git(&scratch.dir, &["clone", "--quiet", &address, git_clone.to_str().unwrap()]))),
            ),
            (
                "the engine",
                Box::new(|| {
                    timed(|| {
                        engine.clone_repository(&address, &engine_clone, &Cancel::new(), None).map(|_| ()).unwrap()
                    })
                }),
            ),
        ],
    );
    turns(
        &format!("fetch with nothing new, {references} references"),
        rounds,
        &mut || {},
        &mut [
            ("Git", Box::new(|| timed(|| git(&theirs, &["fetch", "--quiet", "origin"])))),
            (
                "Git without maintenance",
                Box::new(|| timed(|| git(&theirs, &["-c", "maintenance.auto=false", "fetch", "--quiet", "origin"]))),
            ),
            ("the engine", Box::new(|| timed(|| engine.fetch(&location, &Cancel::new(), None).unwrap()))),
        ],
    );
    let commit = |folder: &Path| {
        run_git(folder, &["commit", "--quiet", "--allow-empty", "-m", "one more"]);
    };
    turns(
        &format!("push of one commit, {references} references"),
        rounds,
        &mut || {},
        &mut [
            (
                "Git",
                Box::new(|| {
                    commit(&theirs);
                    timed(|| git(&theirs, &["push", "--quiet", "origin", "theirs"]))
                }),
            ),
            (
                "the engine",
                Box::new(|| {
                    commit(&ours);
                    timed(|| engine.push(&location, "ours", Some("origin"), None).unwrap())
                }),
            ),
        ],
    );
    for (folder, name) in [(&theirs, "theirs"), (&ours, "ours")] {
        assert_eq!(run_git(folder, &["rev-parse", name]), run_git(&bare, &["rev-parse", name]), "{name} arrived");
    }
}

/// The first fetch of `SGD_COST_REFS` new references (half branches, half tags) into a clone that has `main` only and every
/// commit. Each round has new copies of that clone.
#[test]
#[ignore = "a measurement"]
fn a_fetch_of_many_new_references() {
    assert!(harness::enabled(), "set {} = 1", harness::GATE);
    let _serial = serial();
    let (references, rounds) = (number("SGD_COST_REFS", 20_000), number("SGD_COST_ROUNDS", 31));
    let scratch = Scratch::new("network_costs_new");
    let server = &init().servers.http;
    let bare = server.bare("new");
    fill(&bare, 0);
    let address = format!("http://127.0.0.1:{}/new.git", server.port);
    let small = scratch.path("small");
    run_git(&scratch.dir, &["clone", "--quiet", &address, small.to_str().unwrap()]);
    let commits = run_git(&bare, &["rev-list", "--reverse", "main"]);
    let commits: Vec<&str> = commits.lines().collect();
    let mut text = String::new();
    for number in 0..references {
        let kind = if number % 2 == 0 { "heads" } else { "tags" };
        text.push_str(&format!("create refs/{kind}/topic/{number:06} {}\n", commits[number % commits.len()]));
    }
    let mut update = oracle_command(&bare).args(["update-ref", "--stdin"]).stdin(Stdio::piped()).spawn().unwrap();
    update.stdin.take().unwrap().write_all(text.as_bytes()).unwrap();
    assert!(update.wait().unwrap().success());
    run_git(&bare, &["pack-refs", "--all"]);
    let (theirs, ours) = (scratch.path("theirs"), scratch.path("ours"));
    let engine = Git::native(engine_variables());
    turns(
        &format!("fetch of {references} new references"),
        rounds,
        &mut || {
            for folder in [&theirs, &ours] {
                let _ = std::fs::remove_dir_all(folder);
                let copied = std::process::Command::new("cp").arg("-a").arg(&small).arg(folder).status().unwrap();
                assert!(copied.success());
            }
        },
        &mut [
            (
                "Git",
                Box::new(|| {
                    timed(|| git(&theirs, &["-c", "maintenance.auto=false", "fetch", "--quiet", "--atomic", "origin"]))
                }),
            ),
            (
                "the engine",
                Box::new(|| timed(|| engine.fetch(&engine.open(&ours).unwrap(), &Cancel::new(), None).unwrap())),
            ),
        ],
    );
    let listed = |folder: &Path| run_git(folder, &["for-each-ref", "refs/remotes", "refs/tags"]);
    assert_eq!(listed(&theirs).lines().count(), references + 2);
    assert!(listed(&theirs) == listed(&ours), "both have the same references");
}

/// A fetch of 0, 1 and 1,000 changed branches (at most every branch there is) and a pull with nothing new, among 200 and
/// 20,000 references. `packed-refs` is up to date before each round, in all repositories.
#[test]
#[ignore = "a measurement"]
fn a_fetch_of_changed_references_and_a_pull_with_nothing_new() {
    assert!(harness::enabled(), "set {} = 1", harness::GATE);
    let _serial = serial();
    let rounds = number("SGD_COST_ROUNDS", 31);
    let scratch = Scratch::new("network_costs_changed");
    let server = &init().servers.http;
    let sizes = match number("SGD_COST_REFS", 0) {
        0 => vec![200, 20_000],
        one => vec![one],
    };
    for references in sizes {
        let bare = server.bare(&format!("changed{references}"));
        fill(&bare, references);
        let address = format!("http://127.0.0.1:{}/changed{references}.git", server.port);
        let clone = |name: &str| {
            let folder = scratch.path(&format!("{name}{references}"));
            run_git(&scratch.dir, &["clone", "--quiet", &address, folder.to_str().unwrap()]);
            folder
        };
        let (theirs, quiet, ours) = (clone("theirs"), clone("quiet"), clone("ours"));
        let engine = Git::native(engine_variables());
        let location = engine.open(&ours).unwrap();
        for changed in [0, 1, 1000.min(references / 2)] {
            let mut prepare = || {
                if changed > 0 {
                    // a commit after all others: every branch moves forward to it
                    let tip = run_git(&bare, &["rev-parse", "refs/heads/topic/000000"]);
                    let last = if tip == run_git(&bare, &["rev-parse", "main~499"]) { "main" } else { tip.trim() };
                    let tree = format!("{last}^{{tree}}");
                    let next = run_git(&bare, &["commit-tree", "-p", last, "-m", "next", &tree]);
                    let text: String = (0..changed)
                        .map(|n| format!("update refs/heads/topic/{:06} {}\n", 2 * n, next.trim()))
                        .collect();
                    let mut update =
                        oracle_command(&bare).args(["update-ref", "--stdin"]).stdin(Stdio::piped()).spawn().unwrap();
                    update.stdin.take().unwrap().write_all(text.as_bytes()).unwrap();
                    assert!(update.wait().unwrap().success());
                }
                for folder in [&bare, &theirs, &quiet, &ours] {
                    run_git(folder, &["pack-refs", "--all"]);
                }
            };
            turns(
                &format!("fetch, {changed} of {references} references changed"),
                rounds,
                &mut prepare,
                &mut [
                    ("Git", Box::new(|| timed(|| git(&theirs, &["fetch", "--quiet", "--atomic", "origin"])))),
                    (
                        "Git without maintenance",
                        Box::new(|| {
                            timed(|| {
                                git(&quiet, &["-c", "maintenance.auto=false", "fetch", "--quiet", "--atomic", "origin"])
                            })
                        }),
                    ),
                    ("the engine", Box::new(|| timed(|| engine.fetch(&location, &Cancel::new(), None).unwrap()))),
                ],
            );
            let listed = |folder: &Path| run_git(folder, &["for-each-ref", "refs/remotes", "refs/tags"]);
            assert!(listed(&theirs) == listed(&ours), "both have the same references");
            assert_eq!(
                run_git(&ours, &["rev-parse", "origin/topic/000000"]),
                run_git(&bare, &["rev-parse", "topic/000000"])
            );
        }
        turns(
            &format!("pull with nothing new, {references} references"),
            rounds,
            &mut || {},
            &mut [
                ("Git", Box::new(|| timed(|| git(&theirs, &["pull", "--quiet", "--ff-only"])))),
                (
                    "Git without maintenance",
                    Box::new(|| {
                        timed(|| git(&quiet, &["-c", "maintenance.auto=false", "pull", "--quiet", "--ff-only"]))
                    }),
                ),
                (
                    "the engine",
                    Box::new(|| timed(|| engine.pull_with_progress(&location, None, &Cancel::new(), None).unwrap())),
                ),
            ],
        );
    }
}

/// A clone, a fetch of 0 and 1 changed branches and a push of one commit over HTTPS and SSH. The servers are the fixtures'
/// own (Python's TLS and paramiko), the same for both; Git's SSH is OpenSSH with the test's key and hosts only.
#[test]
#[ignore = "a measurement"]
fn a_clone_a_fetch_and_a_push_over_https_and_ssh() {
    assert!(harness::enabled(), "set {} = 1", harness::GATE);
    let _serial = serial();
    let (references, rounds) = (number("SGD_COST_REFS", 200), number("SGD_COST_ROUNDS", 31));
    let init = init();
    let (certificate, key, _) = harness::certificate("costs-tls");
    let https = harness::backend(
        "costs-tls",
        &["--tls-cert", certificate.to_str().unwrap(), "--tls-key", key.to_str().unwrap()],
    );
    let ssh = &init.servers.ssh_ed25519;
    let host = init.servers.host_public_key(false);
    let line = format!("[127.0.0.1]:{} {}\n", ssh.port, host.split_whitespace().take(2).collect::<Vec<_>>().join(" "));
    let known = init.root.join("home").join(".ssh");
    std::fs::create_dir_all(&known).unwrap();
    let known = known.join("known_hosts");
    std::fs::write(&known, line).unwrap();
    let user_key = &init.servers.keys.ed25519;
    let command = format!(
        "\"{}\" -F none -o BatchMode=yes -o IdentityAgent=none -o IdentitiesOnly=yes -o UserKnownHostsFile=\"{}\" \
         -o GlobalKnownHostsFile=/dev/null -o StrictHostKeyChecking=yes -i \"{}\"",
        init.ssh.as_ref().expect("ssh").display(),
        known.display(),
        user_key.display()
    );
    let authority = certificate.with_file_name("ca.pem");
    let by_key = GitAuthentication {
        kind: GitAuthenticationKind::OpenSshKey,
        client_path: None,
        key_path: Some(user_key.to_string_lossy().into_owned()),
    };
    for (what, server, address) in [
        ("HTTPS", &https, format!("https://localhost:{}/costs.git", https.port)),
        ("SSH", &**ssh, format!("ssh://git@127.0.0.1:{}/costs.git", ssh.port)),
    ] {
        let scratch = Scratch::new(&format!("network_costs_{what}"));
        let bare = server.bare("costs");
        fill(&bare, references);
        let theirs_does = |folder: &Path, arguments: &[&str]| {
            let output = timed_command(folder)
                .args(arguments)
                .env("GIT_SSH_COMMAND", &command)
                .env("GIT_SSL_CAINFO", &authority)
                .output()
                .unwrap();
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        };
        let engine = Git::native(engine_variables());
        let profile = (what == "SSH").then_some(&by_key);
        let profiles = profile.map(|own| std::collections::HashMap::from([("origin".to_string(), own.clone())]));
        let (theirs, ours) = (scratch.path("theirs"), scratch.path("ours"));
        if what == "HTTPS" {
            let error = engine.clone_repository(&address, &ours, &Cancel::new(), None).unwrap_err();
            let untrusted = untrusted_certificate(&error).unwrap_or_else(|| panic!("{error:#}"));
            engine.trust_certificate(&untrusted.host, untrusted.port, &untrusted.der);
        }
        turns(
            &format!("{what}: clone, {references} references"),
            rounds,
            &mut || {
                for folder in [&theirs, &ours] {
                    let _ = std::fs::remove_dir_all(folder);
                }
            },
            &mut [
                (
                    "Git",
                    Box::new(|| {
                        timed(|| theirs_does(&scratch.dir, &["clone", "--quiet", &address, theirs.to_str().unwrap()]))
                    }),
                ),
                (
                    "the engine",
                    Box::new(|| {
                        timed(|| _ = engine.clone_repository(&address, &ours, &Cancel::new(), profile).unwrap())
                    }),
                ),
            ],
        );
        let location = engine.open(&ours).unwrap();
        for changed in [0, 1] {
            turns(
                &format!("{what}: fetch, {changed} of {references} references changed"),
                rounds,
                &mut || {
                    if changed == 1 {
                        let tip = "refs/heads/topic/000000";
                        let next =
                            run_git(&bare, &["commit-tree", "-p", tip, "-m", "next", &format!("{tip}^{{tree}}")]);
                        run_git(&bare, &["update-ref", tip, next.trim()]);
                    }
                },
                &mut [
                    ("Git", Box::new(|| timed(|| theirs_does(&theirs, &["fetch", "--quiet", "--atomic", "origin"])))),
                    (
                        "the engine",
                        Box::new(|| timed(|| engine.fetch(&location, &Cancel::new(), profiles.as_ref()).unwrap())),
                    ),
                ],
            );
            for folder in [&theirs, &ours] {
                let have = run_git(folder, &["rev-parse", "origin/topic/000000"]);
                assert_eq!(have, run_git(&bare, &["rev-parse", "topic/000000"]));
            }
        }
        for (folder, name) in [(&theirs, "theirs"), (&ours, "ours")] {
            run_git(folder, &["switch", "--quiet", "-c", name]);
        }
        let commit = |folder: &Path| _ = run_git(folder, &["commit", "--quiet", "--allow-empty", "-m", "one more"]);
        turns(
            &format!("{what}: push of one commit, {references} references"),
            rounds,
            &mut || [&theirs, &ours].into_iter().for_each(|folder| commit(folder)),
            &mut [
                ("Git", Box::new(|| timed(|| theirs_does(&theirs, &["push", "--quiet", "origin", "theirs"])))),
                (
                    "the engine",
                    Box::new(|| timed(|| engine.push(&location, "ours", Some("origin"), profiles.as_ref()).unwrap())),
                ),
            ],
        );
        for (folder, name) in [(&theirs, "theirs"), (&ours, "ours")] {
            assert_eq!(run_git(folder, &["rev-parse", name]), run_git(&bare, &["rev-parse", name]), "{name} arrived");
        }
    }
}
