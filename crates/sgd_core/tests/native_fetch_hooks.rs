//! The `reference-transaction` hook of a fetch without a Git program: every case makes two clones of one repository
//! with the same hook, lets the installed Git fetch in one and the engine in the other, and compares what the hook was
//! called with (its arguments and every line it read, in order), the references, FETCH_HEAD and whether the fetch
//! worked. Two routes are compared, each with the command it replaces:
//! - the Fetch button (`Git::fetch`) with `git fetch --atomic`: one transaction holds the pruned and the updated
//!   references (the calls of `packed-refs`' own transaction before it when a pruned one is packed), a refusing
//!   `prepared` writes nothing and leaves FETCH_HEAD empty;
//! - the fetch inside a pull (`Git::pull_with_progress`) with `git fetch`: each fetched reference is a transaction of its
//!   own, the pruned references one (with the calls of `packed-refs` inside it when one is packed), and the first hook
//!   that refuses a `prepared` stops the fetch after `aborted`, with the earlier references written. The pull's own
//!   moves of the branch are left out of the comparison.
//!
//! A refusing `committed` changes nothing.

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
    git_fetch_with(clone, &[])
}

fn git_fetch_with(clone: &Path, extra: &[&str]) -> (bool, String) {
    let temp = std::env::temp_dir();
    let output = common::command()
        .arg("-C")
        .arg(clone)
        .current_dir(clone)
        .arg("fetch")
        .args(extra)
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
/// holds the number of the `prepared` call that exits 1, `refuse_preparing_at` that of the `preparing` call; the file
/// `refuse_committed` makes every `committed` exit 1.
fn install_hook(clone: &Path) {
    let counted = |state: &str, file: &str, count: &str| {
        format!(
            "if [ \"$1\" = {state} ]; then\n\
             n=$(cat \"$d/{count}\" 2>/dev/null || echo 0); n=$((n+1)); echo $n > \"$d/{count}\"\n\
             if [ -f \"$d/{file}\" ] && [ \"$n\" = \"$(cat \"$d/{file}\")\" ]; then exit 1; fi\n\
             fi\n"
        )
    };
    let body = format!(
        "#!/bin/sh\n\
         d=\"$(dirname \"$0\")/..\"\n\
         printf 'reference-transaction %s\\n' \"$*\" >> \"$d/hooklog\"\n\
         cat >> \"$d/hooklog\"\n\
         {}{}\
         if [ \"$1\" = committed ] && [ -f \"$d/refuse_committed\" ]; then exit 1; fi\n",
        counted("prepared", "refuse_at", "count"),
        counted("preparing", "refuse_preparing_at", "count_preparing")
    );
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

#[allow(dead_code)] // the sandbox and the server's folder are kept until the case is dropped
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

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Route {
    /// `Git::fetch` against `git fetch --atomic`
    Fetch,
    /// `Git::pull_with_progress` against `git fetch`
    Pull,
}

const ROUTES: [Route; 2] = [Route::Fetch, Route::Pull];

/// What the comparison looks at: the pull also moves the branch and writes ORIG_HEAD, which only the pull twins
/// (`native_pull.rs`) compare.
fn only_fetched(route: Route, text: &str) -> bool {
    route == Route::Fetch
        || !(text.contains("refs/heads/")
            || text.contains(" HEAD")
            || text.contains("ORIG_HEAD")
            || text.contains("AUTO_MERGE")
            || text.contains("post-"))
}

/// Fetches with Git in one clone and the engine in the other and compares them. `stops(route)`: the fetch must stop at
/// the hook, in both.
fn compare(case: &Case, route: Route, stops: bool) {
    common::require_git_at_least(2, 56);
    let (worked, said) = match route {
        Route::Fetch => git_fetch_with(&case.oracle, &["--atomic"]),
        Route::Pull => git_fetch(&case.oracle),
    };
    assert_eq!(worked, !stops, "{route:?}: Git: {said}");
    let git = native();
    let location = git.open(&case.ours).expect("open the clone");
    let outcome = match route {
        Route::Fetch => git.fetch(&location, &Cancel::new(), None),
        Route::Pull => git.pull_with_progress(&location, None, &Cancel::new(), None),
    };
    if stops {
        let error = outcome.expect_err("the hook refuses, so the fetch stops");
        let failed = sgd_core::native_write::hook_failed(&error)
            .unwrap_or_else(|| panic!("{route:?}: not a hook failure: {error:#}"));
        assert_eq!(failed.hook, "reference-transaction");
    } else {
        outcome.unwrap_or_else(|error| panic!("{route:?}: the engine's fetch failed: {error:#}"));
    }
    let wanted = |events: Vec<String>| -> Vec<String> {
        events.into_iter().filter(|event| only_fetched(route, event)).collect()
    };
    let (oracle, ours) = (wanted(hook_events(&case.oracle)), wanted(hook_events(&case.ours)));
    assert!(!oracle.is_empty(), "{route:?}: Git ran no hook");
    assert_eq!(oracle, ours, "{route:?}: the hook calls differ");
    let kept = |clone: &Path| -> String {
        refs(clone).lines().filter(|line| only_fetched(route, line)).collect::<Vec<_>>().join("\n")
    };
    assert_eq!(kept(&case.oracle), kept(&case.ours), "{route:?}: the references differ");
    assert_eq!(fetch_head(&case.oracle), fetch_head(&case.ours), "{route:?}: FETCH_HEAD differs");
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

/// A test body for each route: `build` makes the case under a name of its own.
fn both(name: &str, stops: impl Fn(Route) -> bool, build: impl Fn(&str) -> Case) {
    for route in ROUTES {
        let c = build(&format!("{name}_{}", if route == Route::Fetch { "f" } else { "p" }));
        compare(&c, route, stops(route));
    }
}

#[test]
fn the_fetch_is_one_transaction_and_a_pull_s_fetch_one_for_each_reference_as_git_does() {
    both("fh_each", |_| false, |name| case(name, with_topic, |_, _| {}, |_| {}, moves, &[]));
}

#[test]
fn a_forced_update_and_a_pruned_loose_reference_are_announced_as_git_does() {
    both(
        "fh_prune_loose",
        |_| false,
        |name| {
            case(
                name,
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
            )
        },
    );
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
fn several_pruned_packed_references_are_announced_with_the_calls_of_packed_refs_as_git_has_them() {
    both("fh_prune_packed", |_| false, |name| case(name, many, |_, _| {}, prune_on, drop_many, &[]));
}

#[test]
fn pruned_packed_and_loose_references_together_are_announced_as_git_does() {
    both(
        "fh_prune_mixed",
        |_| false,
        |name| {
            case(
                name,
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
            )
        },
    );
}

#[test]
fn a_hook_that_refuses_the_first_prepared_stops_the_fetch_as_it_stops_git() {
    both("fh_refuse_first", |_| true, |name| case(name, with_topic, |_, _| {}, |_| {}, moves, &[("refuse_at", "1")]));
}

#[test]
fn a_hook_that_refuses_the_first_preparing_stops_the_fetch_as_it_stops_git() {
    both(
        "fh_refuse_preparing",
        |_| true,
        |name| case(name, with_topic, |_, _| {}, |_| {}, moves, &[("refuse_preparing_at", "1")]),
    );
}

/// The second `preparing` is the one of the remote's HEAD, which is the last thing a fetch does: its refusal stops the
/// fetch after the references and FETCH_HEAD were written (Git ends with exit code 128).
#[test]
fn a_hook_that_refuses_the_preparing_of_the_remote_head_leaves_the_fetch_written_as_in_git() {
    both(
        "fh_refuse_head",
        |_| true,
        |name| case(name, with_topic, |_, _| {}, |_| {}, moves, &[("refuse_preparing_at", "2")]),
    );
}

/// With nothing to write Git still announces one transaction, with no reference in it.
#[test]
fn a_fetch_with_nothing_to_write_announces_an_empty_transaction_as_git_does() {
    both("fh_up_to_date", |_| false, |name| case(name, with_topic, |_, _| {}, |_| {}, |_, _| {}, &[]));
}

fn without_remote_head(clone: &Path) {
    run(clone, &["symbolic-ref", "--delete", "refs/remotes/origin/HEAD"]);
}

#[test]
fn a_fetch_creates_the_missing_remote_head_and_announces_it_as_git_does() {
    both("fh_create_head", |_| false, |name| case(name, with_topic, |_, _| {}, without_remote_head, moves, &[]));
}

#[test]
fn a_hook_that_refuses_the_creation_of_the_remote_head_stops_the_fetch_as_it_stops_git() {
    both(
        "fh_refuse_create_head",
        |_| true,
        |name| case(name, with_topic, |_, _| {}, without_remote_head, moves, &[("refuse_at", "2")]),
    );
}

#[test]
fn follow_remote_head_never_leaves_the_remote_head_and_the_hook_alone_as_git_does() {
    both(
        "fh_follow_never",
        |_| false,
        |name| {
            case(
                name,
                with_topic,
                |_, _| {},
                |clone| {
                    without_remote_head(clone);
                    run(clone, &["config", "remote.origin.followRemoteHEAD", "never"]);
                },
                moves,
                &[],
            )
        },
    );
}

/// N11: `warn` creates a missing link as the default does (the same transaction), and a link that points elsewhere is left
/// alone with a word and no transaction at all.
#[test]
fn follow_remote_head_warn_announces_what_git_announces() {
    for (label, before) in [("missing", None), ("elsewhere", Some("refs/remotes/origin/topic"))] {
        both(
            &format!("fh_follow_warn_{label}"),
            |_| false,
            |name| {
                case(
                    name,
                    with_topic,
                    |_, _| {},
                    |clone| {
                        match before {
                            None => without_remote_head(clone),
                            Some(target) => {
                                run(clone, &["symbolic-ref", "refs/remotes/origin/HEAD", target]);
                            }
                        }
                        run(clone, &["config", "remote.origin.followRemoteHEAD", "warn"]);
                    },
                    moves,
                    &[],
                )
            },
        );
    }
}

/// `always` writes the link in every fetch, and announces it, also when it is right already.
#[test]
fn follow_remote_head_always_announces_the_link_in_every_fetch_as_git_does() {
    for (label, before) in [("right", "refs/remotes/origin/main"), ("elsewhere", "refs/remotes/origin/topic")] {
        both(
            &format!("fh_follow_always_{label}"),
            |_| false,
            |name| {
                case(
                    name,
                    with_topic,
                    |_, _| {},
                    |clone| {
                        run(clone, &["symbolic-ref", "refs/remotes/origin/HEAD", before]);
                        run(clone, &["config", "remote.origin.followRemoteHEAD", "always"]);
                    },
                    moves,
                    &[],
                )
            },
        );
    }
}

/// The hook of our clone, which waits in the call whose state and lines fit `at`, up to half a minute, until the test lets
/// it go on (`go`); `by_itself` says that it was not ended before.
fn waits_at(clone: &Path, at: &str) {
    let body = format!(
        "#!/bin/sh\nd=\"$(dirname \"$0\")/..\"\nlines=$(cat)\n\
         printf 'reference-transaction %s\\n%s\\n' \"$*\" \"$lines\" >> \"$d/hooklog\"\n\
         case \"$1 $lines\" in {at}) ;; *) exit 0 ;; esac\n\
         touch \"$d/waiting\"; n=0\n\
         while ! [ -e \"$d/go\" ] && [ $n -lt 300 ]; do sleep 0.1; n=$((n+1)); done\n\
         touch \"$d/by_itself\"\n"
    );
    common::write_hook(clone.join(".git/hooks/reference-transaction"), body).unwrap();
}

fn locks(folder: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            locks(&path, found);
        } else if path.extension().is_some_and(|end| end == "lock") {
            found.push(path);
        }
    }
}

/// Everything of the checkout that a pull would move: HEAD, its log, the index and the files.
fn checkout(clone: &Path) -> Vec<String> {
    let files =
        std::fs::read_dir(clone).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned());
    let mut files: Vec<String> = files.collect();
    files.sort();
    let mut all = vec![
        run(clone, &["rev-parse", "HEAD", "refs/heads/main"]),
        run(clone, &["ls-files", "--stage"]),
        run(clone, &["status", "--porcelain"]),
        std::fs::read_to_string(clone.join(".git/logs/HEAD")).unwrap(),
        format!("ORIG_HEAD {}", clone.join(".git/ORIG_HEAD").exists()),
    ];
    all.extend(files);
    all
}

/// A Cancel that comes when the branches are written, while the hook hears of them (`committed`) or of the link
/// `refs/remotes/<remote>/HEAD`, which is the last thing a fetch does. What was asked for is there, so the fetch is done and
/// says so; the link is as it was, and the next fetch makes it. The hook is ended where it can still refuse, and is not
/// started again to hear `aborted`; in `committed` it is waited for. A pull says that it was cancelled: its move of the
/// branch does not begin.
#[test]
fn a_cancel_after_the_branches_are_written_leaves_the_fetch_done_and_starts_no_merge() {
    let rows = [
        ("committed", "'committed '*refs/remotes/origin/main*", false),
        ("preparing", "'preparing '*refs/remotes/origin/HEAD*", true),
        ("prepared", "'prepared '*refs/remotes/origin/HEAD*", true),
    ];
    let mut wrong = Vec::new();
    for (row, at, is_ended) in rows {
        for route in ROUTES {
            let label = format!("{row} {route:?}");
            let name = format!("fh_late_{row}_{}", if route == Route::Fetch { "f" } else { "p" });
            let c = case(&name, with_topic, |_, _| {}, without_remote_head, moves, &[]);
            let git_folder = c.ours.join(".git");
            waits_at(&c.ours, at);
            let before = checkout(&c.ours);
            // Git's own fetch, to its end: what is written, and what the hook hears
            let (worked, said) = git_fetch_with(&c.oracle, if route == Route::Fetch { &["--atomic"] } else { &[] });
            assert!(worked, "{label}: {said}");
            let link = |line: &&str| !line.starts_with("refs/remotes/origin/HEAD ");
            let written: Vec<String> = refs(&c.oracle).lines().filter(link).map(str::to_string).collect();
            let heard = hook_events(&c.oracle);
            let until = heard.iter().position(|event| match row {
                "committed" => event.contains(" committed") && event.contains("refs/remotes/origin/main"),
                row => event.contains(&format!(" {row}")) && event.contains("refs/remotes/origin/HEAD"),
            });
            let until = until.unwrap_or_else(|| panic!("{label}: Git told its hook of no such call: {heard:#?}"));

            let git = native();
            let location = git.open(&c.ours).unwrap();
            let cancel = Cancel::new();
            let outcome = std::thread::scope(|scope| {
                scope.spawn(|| {
                    let begun = std::time::Instant::now();
                    while !git_folder.join("waiting").exists() && begun.elapsed().as_secs() < 60 {
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                    cancel.cancel();
                    if !is_ended {
                        std::fs::write(git_folder.join("go"), "").unwrap();
                    }
                });
                match route {
                    Route::Fetch => git.fetch(&location, &cancel, None),
                    Route::Pull => git.pull_with_progress(&location, None, &cancel, None).map(drop),
                }
            });
            assert!(git_folder.join("waiting").exists(), "{label}: the hook did not wait");
            assert_eq!(git_folder.join("by_itself").exists(), !is_ended, "{label}: how the hook ended");
            match (route, outcome) {
                (Route::Fetch, Ok(())) => {}
                (Route::Fetch, Err(error)) => wrong.push(format!("{label}: the fetch is done, but says: {error:#}")),
                (Route::Pull, Err(error)) if sgd_core::is_cancelled(&error) => {}
                (Route::Pull, other) => wrong.push(format!("{label}: not cancelled: {other:?}")),
            }
            assert_eq!(refs(&c.ours).lines().collect::<Vec<_>>(), written, "{label}: the references");
            assert_eq!(fetch_head(&c.ours), fetch_head(&c.oracle), "{label}: FETCH_HEAD");
            assert!(!git_folder.join("refs/remotes/origin/HEAD").exists(), "{label}: the link was made");
            assert_eq!(checkout(&c.ours), before, "{label}: the checkout changed");
            let mut left = Vec::new();
            locks(&git_folder, &mut left);
            assert!(left.is_empty(), "{label}: {left:?}");
            if hook_events(&c.ours) != heard[..=until] {
                wrong.push(format!(
                    "{label}: the hook heard {:#?}\nGit's {:#?}",
                    hook_events(&c.ours),
                    &heard[..=until]
                ));
            }
            // the next one does what is left
            std::fs::write(git_folder.join("go"), "").unwrap();
            match route {
                Route::Fetch => git.fetch(&location, &Cancel::new(), None),
                Route::Pull => git.pull_with_progress(&location, None, &Cancel::new(), None).map(drop),
            }
            .unwrap_or_else(|error| panic!("{label}: the next one: {error:#}"));
            assert_eq!(run(&c.ours, &["symbolic-ref", "refs/remotes/origin/HEAD"]).trim(), "refs/remotes/origin/main");
            if route == Route::Fetch {
                assert_eq!(checkout(&c.ours), before, "{label}: the checkout after the next one");
            } else {
                let tips = run(&c.ours, &["rev-parse", "HEAD", "refs/remotes/origin/main"]);
                let tips: Vec<&str> = tips.lines().collect();
                assert_eq!(tips[0], tips[1], "{label}: the next pull moves the branch");
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_committed_hook_that_exits_non_zero_changes_nothing() {
    both(
        "fh_refuse_committed",
        |_| false,
        |name| case(name, with_topic, |_, _| {}, |_| {}, moves, &[("refuse_committed", "1")]),
    );
}

fn loose_prune_case(name: &str, refuse: &[(&str, &str)]) -> Case {
    case(
        name,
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
        refuse,
    )
}

#[test]
fn a_hook_that_refuses_the_prune_of_a_loose_reference_stops_the_fetch_as_it_stops_git() {
    both("fh_refuse_prune_loose", |_| true, |name| loose_prune_case(name, &[("refuse_at", "1")]));
    both("fh_refuse_prune_loose_p", |_| true, |name| loose_prune_case(name, &[("refuse_preparing_at", "1")]));
}

/// The Fetch holds the prune and `main` in one transaction, so a refusal at the second `prepared` never comes; a pull's
/// fetch prunes first (its own transaction), and the update of `main` is the second.
#[test]
fn a_refusal_after_the_prune_stops_a_pull_s_fetch_and_never_comes_in_the_fetch_as_in_git() {
    both("fh_refuse_after_prune", |route| route == Route::Pull, |name| loose_prune_case(name, &[("refuse_at", "2")]));
}

#[test]
fn a_hook_that_refuses_the_prune_of_packed_references_stops_the_fetch_as_it_stops_git() {
    for (name, at) in [("fh_refuse_prune_packed_1", "1"), ("fh_refuse_prune_packed_2", "2")] {
        both(name, |_| true, |name| case(name, many, |_, _| {}, prune_on, drop_many, &[("refuse_at", at)]));
    }
    for (name, at) in [("fh_refuse_prune_packed_p1", "1"), ("fh_refuse_prune_packed_p2", "2")] {
        both(name, |_| true, |name| case(name, many, |_, _| {}, prune_on, drop_many, &[("refuse_preparing_at", at)]));
    }
    // the third `prepared` is a pull's update of `main`; the Fetch has two
    both(
        "fh_refuse_prune_packed_3",
        |route| route == Route::Pull,
        |name| case(name, many, |_, _| {}, prune_on, drop_many, &[("refuse_at", "3")]),
    );
}

/// A refusal of the one transaction of references: the Fetch (atomic) has written nothing and its FETCH_HEAD is empty; a
/// pull's fetch has pruned first and has all of FETCH_HEAD.
#[test]
fn a_refusal_writes_nothing_in_the_fetch_and_keeps_the_prune_in_a_pull_as_in_git() {
    both(
        "fh_refuse_pruned",
        |route| route == Route::Pull,
        |name| {
            case(
                name,
                many,
                |_, _| {},
                prune_on,
                |s, server| {
                    drop_many(s, server);
                    run(server, &["tag", "v1"]);
                    branch(s, server, "b2");
                },
                &[("refuse_at", "3")],
            )
        },
    );
}

/// Without a `+` a rewritten branch is refused: the Fetch (atomic) writes nothing and leaves FETCH_HEAD empty, with or
/// without a hook.
#[test]
fn a_rejected_non_fast_forward_leaves_fetch_head_empty_in_the_fetch_with_or_without_a_hook() {
    common::require_git_at_least(2, 56);
    for hook in [true, false] {
        let c = case(
            if hook { "fh_nonff_hook" } else { "fh_nonff_plain" },
            with_topic,
            |s, server| {
                // the clones get this `topic` first; the rewrite below is not a fast-forward of it
                run(server, &["checkout", "--quiet", "topic"]);
                s.write(server, "t.txt", "t\n");
                s.commit(server, "topic two");
                run(server, &["checkout", "--quiet", "main"]);
            },
            |clone| {
                run(clone, &["config", "remote.origin.fetch", "refs/heads/*:refs/remotes/origin/*"]);
                git_fetch(clone);
            },
            |s, server| {
                s.write(server, "m.txt", "m\n");
                s.commit(server, "main moves");
                run(server, &["checkout", "--quiet", "topic"]);
                run(server, &["reset", "--quiet", "--hard", "HEAD~1"]);
                s.write(server, "u.txt", "u\n");
                s.commit(server, "topic rewritten");
                run(server, &["checkout", "--quiet", "main"]);
                branch(s, server, "zz");
            },
            &[],
        );
        if !hook {
            for clone in [&c.oracle, &c.ours] {
                std::fs::remove_file(clone.join(".git/hooks/reference-transaction")).unwrap();
            }
        }
        let (worked, said) = git_fetch_with(&c.oracle, &["--atomic"]);
        assert!(!worked, "Git: {said}");
        let git = native();
        let location = git.open(&c.ours).expect("open the clone");
        let error = git.fetch(&location, &Cancel::new(), None).expect_err("the rewritten branch is refused");
        let _ = error;
        assert_eq!(refs(&c.oracle), refs(&c.ours), "hook={hook}: the references differ");
        assert_eq!(fetch_head(&c.oracle), fetch_head(&c.ours), "hook={hook}: FETCH_HEAD differs");
        assert_eq!(fetch_head(&c.ours), "", "hook={hook}: FETCH_HEAD is empty");
        if hook {
            assert_eq!(hook_events(&c.oracle), hook_events(&c.ours), "the hook calls differ");
        }
    }
}

/// A pull's fetch (plain) writes the references it can and fails for the rejected one, with all of FETCH_HEAD, with or
/// without a hook.
#[test]
fn a_rejected_non_fast_forward_in_a_pull_s_fetch_writes_the_others_as_git_does() {
    common::require_git_at_least(2, 56);
    for hook in [true, false] {
        let c = case(
            if hook { "fh_nonff_pull_hook" } else { "fh_nonff_pull_plain" },
            with_topic,
            |s, server| {
                run(server, &["checkout", "--quiet", "topic"]);
                s.write(server, "t.txt", "t\n");
                s.commit(server, "topic two");
                run(server, &["checkout", "--quiet", "main"]);
            },
            |clone| {
                run(clone, &["config", "remote.origin.fetch", "refs/heads/*:refs/remotes/origin/*"]);
                git_fetch(clone);
            },
            |s, server| {
                s.write(server, "m.txt", "m\n");
                s.commit(server, "main moves");
                run(server, &["checkout", "--quiet", "topic"]);
                run(server, &["reset", "--quiet", "--hard", "HEAD~1"]);
                s.write(server, "u.txt", "u\n");
                s.commit(server, "topic rewritten");
                run(server, &["checkout", "--quiet", "main"]);
                branch(s, server, "zz");
            },
            &[],
        );
        if !hook {
            for clone in [&c.oracle, &c.ours] {
                std::fs::remove_file(clone.join(".git/hooks/reference-transaction")).unwrap();
            }
        }
        let (worked, said) = git_fetch(&c.oracle);
        assert!(!worked, "Git: {said}");
        let git = native();
        let location = git.open(&c.ours).expect("open the clone");
        let error =
            git.pull_with_progress(&location, None, &Cancel::new(), None).expect_err("the rewritten branch is refused");
        assert!(format!("{error:#}").contains("rejected"), "{error:#}");
        let kept = |clone: &Path| -> String {
            refs(clone).lines().filter(|line| only_fetched(Route::Pull, line)).collect::<Vec<_>>().join("\n")
        };
        assert_eq!(kept(&c.oracle), kept(&c.ours), "hook={hook}: the references differ");
        assert_eq!(fetch_head(&c.oracle), fetch_head(&c.ours), "hook={hook}: FETCH_HEAD differs");
        if hook {
            let fetched = |events: Vec<String>| -> Vec<String> {
                events.into_iter().filter(|event| only_fetched(Route::Pull, event)).collect()
            };
            assert_eq!(fetched(hook_events(&c.oracle)), fetched(hook_events(&c.ours)), "the hook calls differ");
        }
    }
}

/// A tag as the upstream: Git announces `origin/main` (and the rest), and the tag last, as it is followed after them.
#[test]
fn a_tag_as_the_upstream_is_announced_after_the_branches_in_a_pull_as_in_git() {
    common::require_git_at_least(2, 56);
    for refuse in [None, Some("1")] {
        let c = case(
            if refuse.is_some() { "fh_tag_upstream_refused" } else { "fh_tag_upstream" },
            |s, server| {
                run(server, &["tag", "-a", "-m", "nine", "v9"]);
                let _ = s;
            },
            |_, _| {},
            |clone| {
                run(clone, &["config", "branch.main.merge", "refs/tags/v9"]);
                run(clone, &["config", "branch.main.remote", "origin"]);
            },
            |s, server| {
                s.write(server, "b.txt", "b\n");
                s.commit(server, "two");
                run(server, &["tag", "-a", "-f", "-m", "nine again", "v9"]);
            },
            &refuse.map(|at| ("refuse_at", at)).into_iter().collect::<Vec<_>>(),
        );
        let (_, _) = git_fetch(&c.oracle);
        let git = native();
        let location = git.open(&c.ours).expect("open the clone");
        let _ = git.pull_with_progress(&location, None, &Cancel::new(), None);
        let (oracle, ours) = (hook_events(&c.oracle), hook_events(&c.ours));
        let fetched = |events: Vec<String>| -> Vec<String> {
            events.into_iter().filter(|event| only_fetched(Route::Pull, event)).collect()
        };
        assert_eq!(fetched(oracle), fetched(ours), "the hook calls differ (refuse {refuse:?})");
        assert_eq!(fetch_head(&c.oracle), fetch_head(&c.ours), "FETCH_HEAD differs (refuse {refuse:?})");
    }
}

/// The same with SHA-256 names.
#[test]
fn with_sha256_names() {
    common::again_with_sha256_names(&[]);
}
