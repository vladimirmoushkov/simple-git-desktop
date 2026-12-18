//! The `reference-transaction` hook of a fetch without a Git program: every case makes two clones of one repository
//! with the same hook, lets the installed Git fetch in one and the engine in the other, and compares what the hook was
//! called with (its arguments and every line it read, in order), the references, FETCH_HEAD and whether the fetch
//! worked. Git announces each fetched reference as a transaction of its own, the references it prunes as one (with the
//! calls of `packed-refs`' own transaction inside it when one of them is packed), and stops at the first hook that
//! refuses a `prepared`, after announcing `aborted`; a refusing `committed` changes nothing.

mod common;

use common::{Sandbox, run, run_with};
use sgd_core::{Cancel, Git};
use std::path::{Path, PathBuf};

const NO_SYSTEM: [(&str, &str); 1] = [("GIT_CONFIG_NOSYSTEM", "1")];

fn native() -> Git {
    common::git_executable();
    let mut variables = vec![("GIT_CONFIG_NOSYSTEM".to_string(), "1".to_string())];
    for name in ["ProgramFiles", "LOCALAPPDATA"] {
        if let Ok(value) = std::env::var(name) {
            variables.push((name.to_string(), value));
        }
    }
    common::native(variables)
}

fn text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Git's fetch in `clone`: whether it worked, and what it printed.
fn git_fetch(clone: &Path) -> (bool, String) {
    let temp = std::env::temp_dir();
    let output = std::process::Command::new(common::git_executable())
        .arg("-C")
        .arg(clone)
        .current_dir(clone)
        .args(["fetch"])
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove("GIT_CONFIG_GLOBAL")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CEILING_DIRECTORIES", temp.parent().unwrap_or(&temp))
        .output()
        .expect("run git fetch");
    let said = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    (output.status.success(), said.replace("\r\n", "\n").trim().to_string())
}

/// A hook that logs what it was called with and read into `hooklog`, and refuses on request: the file `refuse_at`
/// holds the number of the `prepared` call that exits 1; the file `refuse_committed` makes every `committed` exit 1.
fn install_hook(clone: &Path) {
    let body = "#!/bin/sh\n\
        d=\"$(dirname \"$0\")/..\"\n\
        printf 'reference-transaction %s\\n' \"$*\" >> \"$d/hooklog\"\n\
        cat >> \"$d/hooklog\"\n\
        if [ \"$1\" = prepared ]; then\n\
        n=$(cat \"$d/count\" 2>/dev/null || echo 0); n=$((n+1)); echo $n > \"$d/count\"\n\
        if [ -f \"$d/refuse_at\" ] && [ \"$n\" = \"$(cat \"$d/refuse_at\")\" ]; then exit 1; fi\n\
        fi\n\
        if [ \"$1\" = committed ] && [ -f \"$d/refuse_committed\" ]; then exit 1; fi\n";
    let path = clone.join(".git/hooks/reference-transaction");
    std::fs::write(&path, body).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

fn hook_events(clone: &Path) -> Vec<String> {
    let log = std::fs::read_to_string(clone.join(".git/hooklog")).unwrap_or_default();
    let mut events: Vec<String> = Vec::new();
    for line in log.lines().map(str::trim) {
        if line.starts_with("reference-transaction ") {
            events.push(line.to_string());
        } else if let Some(last) = events.last_mut() {
            last.push_str(&format!(" | {line}"));
        }
    }
    events
}

struct Case {
    sandbox: Sandbox,
    server: PathBuf,
    oracle: PathBuf,
    ours: PathBuf,
}

/// Two clones of a server made by `before`; then `middle` changes the server once and `prepare` both clones (with no
/// hook yet); then the hook goes in, `refuse` files are written, and `after` changes the server.
fn case(
    name: &str,
    before: impl Fn(&Sandbox, &Path),
    middle: impl Fn(&Sandbox, &Path),
    prepare: impl Fn(&Path),
    after: impl Fn(&Sandbox, &Path),
    refuse: &[(&str, &str)],
) -> Case {
    let sandbox = Sandbox::new(name);
    let server = sandbox.init("server");
    sandbox.write(&server, "a.txt", "a\n");
    sandbox.commit(&server, "one");
    before(&sandbox, &server);
    let oracle = sandbox.path(&["oracle"]);
    let ours = sandbox.path(&["ours"]);
    for clone in [&oracle, &ours] {
        run_with(&NO_SYSTEM, &sandbox.root, &["clone", "--quiet", "--no-hardlinks", &text(&server), &text(clone)]);
    }
    middle(&sandbox, &server);
    for clone in [&oracle, &ours] {
        prepare(clone);
    }
    for clone in [&oracle, &ours] {
        install_hook(clone);
        for (file, content) in refuse {
            std::fs::write(clone.join(".git").join(file), content).unwrap();
        }
    }
    after(&sandbox, &server);
    Case { sandbox, server, oracle, ours }
}

fn refs(clone: &Path) -> String {
    run(clone, &["for-each-ref", "--format=%(refname) %(objectname)"])
}

fn fetch_head(clone: &Path) -> String {
    std::fs::read_to_string(clone.join(".git/FETCH_HEAD")).unwrap_or_default()
}

/// Fetches with Git in one clone and the engine in the other and compares them. `hook_refuses`: the fetch must stop
/// at the hook, in both.
fn compare(case: &Case, hook_refuses: bool) {
    let (worked, said) = git_fetch(&case.oracle);
    assert_eq!(worked, !hook_refuses, "Git: {said}");
    let git = native();
    let location = git.open(&case.ours).expect("open the clone");
    let outcome = git.fetch(&location, &Cancel::new(), None);
    if hook_refuses {
        let error = outcome.expect_err("the hook refuses, so the fetch stops");
        let failed =
            sgd_core::native_write::hook_failed(&error).unwrap_or_else(|| panic!("not a hook failure: {error:#}"));
        assert_eq!(failed.hook, "reference-transaction");
    } else {
        outcome.unwrap_or_else(|error| panic!("the engine's fetch failed: {error:#}"));
        assert!(!fetch_head(&case.oracle).is_empty(), "Git wrote no FETCH_HEAD, so the comparison says nothing");
    }
    let (oracle, ours) = (hook_events(&case.oracle), hook_events(&case.ours));
    assert!(!oracle.is_empty(), "Git ran no hook");
    assert_eq!(oracle, ours, "the hook calls differ");
    assert_eq!(refs(&case.oracle), refs(&case.ours), "the references differ");
    assert_eq!(fetch_head(&case.oracle), fetch_head(&case.ours), "FETCH_HEAD differs");
}

fn branch(sandbox: &Sandbox, server: &Path, name: &str) {
    let _ = sandbox;
    run(server, &["branch", name]);
}

/// The server moves: `main` ahead, a new branch, `topic` ahead, a new tag.
fn moves(sandbox: &Sandbox, server: &Path) {
    sandbox.write(server, "b.txt", "b\n");
    sandbox.commit(server, "two");
    branch(sandbox, server, "b2");
    run(server, &["tag", "v1"]);
    run(server, &["checkout", "--quiet", "topic"]);
    sandbox.write(server, "t.txt", "t\n");
    sandbox.commit(server, "topic two");
    run(server, &["checkout", "--quiet", "main"]);
}

fn with_topic(sandbox: &Sandbox, server: &Path) {
    branch(sandbox, server, "topic");
}

#[test]
fn each_fetched_reference_is_announced_as_a_transaction_of_its_own_as_git_does() {
    let c = case("fh_each", with_topic, |_, _| {}, |_| {}, moves, &[]);
    compare(&c, false);
    drop((c.server, c.sandbox));
}

#[test]
fn a_forced_update_and_a_pruned_loose_reference_are_announced_as_git_does() {
    let c = case(
        "fh_prune_loose",
        with_topic,
        |s, server| branch(s, server, "b2"),
        |clone| {
            run(clone, &["config", "fetch.prune", "true"]);
            run(clone, &["config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"]);
            // b2 is a loose reference in the clone from here on
            git_fetch(clone);
        },
        |s, server| {
            run(server, &["branch", "-D", "b2"]);
            run(server, &["checkout", "--quiet", "topic"]);
            run(server, &["reset", "--quiet", "--hard", "HEAD~0"]);
            s.write(server, "forced.txt", "f\n");
            run(server, &["commit", "--quiet", "--amend", "--allow-empty", "-a", "-m", "forced"]);
            run(server, &["add", "-A"]);
            run(server, &["commit", "--quiet", "--allow-empty", "-m", "forced two"]);
            run(server, &["checkout", "--quiet", "main"]);
        },
        &[],
    );
    compare(&c, false);
}

fn many(sandbox: &Sandbox, server: &Path) {
    for name in ["x1", "x2", "x3"] {
        branch(sandbox, server, name);
    }
}

fn drop_many(sandbox: &Sandbox, server: &Path) {
    for name in ["x1", "x2", "x3"] {
        run(server, &["branch", "-D", name]);
    }
    sandbox.write(server, "m.txt", "m\n");
    sandbox.commit(server, "main moves");
}

fn prune_on(clone: &Path) {
    run(clone, &["config", "fetch.prune", "true"]);
}

#[test]
fn several_pruned_packed_references_are_one_transaction_with_the_calls_of_packed_refs_as_git_has_them() {
    let c = case("fh_prune_packed", many, |_, _| {}, prune_on, drop_many, &[]);
    compare(&c, false);
}

#[test]
fn pruned_packed_and_loose_references_together_are_announced_as_git_does() {
    let c = case(
        "fh_prune_mixed",
        many,
        |s, server| branch(s, server, "z1"),
        |clone| {
            prune_on(clone);
            git_fetch(clone);
        },
        |s, server| {
            run(server, &["branch", "-D", "x1"]);
            run(server, &["branch", "-D", "z1"]);
            s.write(server, "m.txt", "m\n");
            s.commit(server, "main moves");
        },
        &[],
    );
    compare(&c, false);
}

#[test]
fn a_hook_that_refuses_the_first_reference_stops_the_fetch_as_it_stops_git() {
    let c = case("fh_refuse_first", with_topic, |_, _| {}, |_| {}, moves, &[("refuse_at", "1")]);
    compare(&c, true);
}

#[test]
fn a_hook_that_refuses_a_later_reference_leaves_the_earlier_ones_written_as_in_git() {
    let c = case("fh_refuse_later", with_topic, |_, _| {}, |_| {}, moves, &[("refuse_at", "3")]);
    compare(&c, true);
}

#[test]
fn a_committed_hook_that_exits_non_zero_changes_nothing() {
    let c = case("fh_refuse_committed", with_topic, |_, _| {}, |_| {}, moves, &[("refuse_committed", "1")]);
    compare(&c, false);
}

#[test]
fn a_hook_that_refuses_the_prune_of_a_loose_reference_stops_the_fetch_as_it_stops_git() {
    let c = case(
        "fh_refuse_prune_loose",
        with_topic,
        |s, server| branch(s, server, "b2"),
        |clone| {
            prune_on(clone);
            git_fetch(clone);
        },
        |s, server| {
            run(server, &["branch", "-D", "b2"]);
            s.write(server, "m.txt", "m\n");
            s.commit(server, "main moves");
        },
        &[("refuse_at", "1")],
    );
    compare(&c, true);
}

#[test]
fn a_hook_that_refuses_the_prune_of_packed_references_stops_the_fetch_as_it_stops_git() {
    for (name, at) in [("fh_refuse_prune_packed_1", "1"), ("fh_refuse_prune_packed_2", "2")] {
        let c = case(name, many, |_, _| {}, prune_on, drop_many, &[("refuse_at", at)]);
        compare(&c, true);
    }
}
