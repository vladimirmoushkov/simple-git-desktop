//! The hook runner against real Git running the same hooks. The hooks are simple shell scripts that log their
//! arguments, standard input, working folder and `GIT_*` environment. A hook that runs `git` itself is the user's own
//! code and is only used here to make a competing change.

use super::support::*;
use sgd_core::native_write::{
    CommitRequest, commit, create_branch, delete_branch, hook_failed, rename_branch, switch_branch,
};
use sgd_core::{Cancel, Git};
use std::path::{Path, PathBuf};

const ALL: [&str; 8] = [
    "pre-commit",
    "prepare-commit-msg",
    "commit-msg",
    "post-commit",
    "post-checkout",
    "post-index-change",
    "reference-transaction",
    "post-rewrite",
];

fn forward(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

fn install(dir: &Path, name: &str, body: &str) {
    let folder = git_dir(dir).join("hooks");
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

fn logging_body(log: &Path) -> String {
    format!(
        r#"name=$(basename "$0")
{{
echo "== $name $*"
echo "pwd: $(pwd | sed 's#.*/##')"
if [ "$name" = reference-transaction ]; then while read -r line; do echo "stdin: $line"; done; fi
env | grep -E '^GIT_' | grep -v -E '^GIT_(AUTHOR_DATE|COMMITTER_DATE|EXEC_PATH|OPTIONAL_LOCKS|TERMINAL_PROMPT|CONFIG_NOSYSTEM|CONFIG_GLOBAL)=' | sort
}} >> "{}"
"#,
        forward(log)
    )
}

fn install_logging(dir: &Path, log: &Path) {
    for name in ALL {
        install(dir, name, &logging_body(log));
    }
}

/// The log without the hook runs about AUTO_MERGE, and how many there were.
fn without_auto_merge(log: &str) -> (String, usize) {
    let mut kept = String::new();
    let mut dropped = 0;
    let mut blocks: Vec<String> = Vec::new();
    for line in log.lines() {
        if line.starts_with("== ") || blocks.is_empty() {
            blocks.push(String::new());
        }
        let last = blocks.last_mut().unwrap();
        last.push_str(line);
        last.push('\n');
    }
    for block in blocks {
        if block.contains("AUTO_MERGE") {
            dropped += 1;
        } else {
            kept.push_str(&block);
        }
    }
    (kept, dropped)
}

fn take(log: &Path) -> String {
    let text = std::fs::read_to_string(log).unwrap_or_default();
    let _ = std::fs::remove_file(log);
    text.replace('\r', "").replace("pwd: git", "pwd: <repo>").replace("pwd: native", "pwd: <repo>")
}

/// Records both logs as evidence and returns a description of the difference, if any. The caller collects the
/// differences of every step before it fails, so one run shows all of them.
fn compare(what: &str, g: &str, n: &str) -> Option<String> {
    // Git also runs no-op transactions on AUTO_MERGE (zero to zero) around a commit or a switch. They change
    // nothing and are not emulated, so the comparison leaves them out and the evidence counts them.
    let (g, dropped) = without_auto_merge(g);
    let (n, _) = without_auto_merge(n);
    let (g, n) = (hook_view(&g), hook_view(&n));
    // DELIBERATE DEVIATION (G2 finding 8): a switch announces its ref updates (`reference-transaction prepared`)
    // before the files change, where Git announces them after the checkout, so that a refusing hook or a cancel
    // leaves the repository as it was. The same hook runs happen with the same arguments, input and environment;
    // only the order of the blocks differs, so the switch is compared as a sorted set of blocks.
    let canonical = |text: &str| -> String {
        if what != "switch" {
            return text.to_string();
        }
        let mut blocks: Vec<String> = Vec::new();
        for line in text.lines() {
            if line.starts_with("== ") || blocks.is_empty() {
                blocks.push(String::new());
            }
            let last = blocks.last_mut().unwrap();
            last.push_str(line);
            last.push('\n');
        }
        blocks.sort();
        blocks.concat()
    };
    let (g, n) = (canonical(&g), canonical(&n));
    let (g, n) = (g.as_str(), n.as_str());
    evidence(&format!("hooks {what} auto-merge blocks left out of the comparison"), dropped.to_string());
    evidence(&format!("hooks {what} git"), g.replace('\n', " | "));
    evidence(&format!("hooks {what} native"), n.replace('\n', " | "));
    (g != n).then(|| {
        let (gl, nl): (Vec<&str>, Vec<&str>) = (g.lines().collect(), n.lines().collect());
        let only_git: Vec<&&str> = gl.iter().filter(|l| !nl.contains(l)).collect();
        let only_native: Vec<&&str> = nl.iter().filter(|l| !gl.contains(l)).collect();
        format!("{what}: only under Git {only_git:?}; only native {only_native:?}; lengths {} / {}", gl.len(), nl.len())
    })
}

#[test]
fn hooks_see_what_they_see_under_git() {
    let sb = Sandbox::new("hooks_logging");
    let pair = Pair::new(&sb);
    let (log_g, log_n) = (sb.path("g.log"), sb.path("n.log"));
    install_logging(&pair.git, &log_g);
    install_logging(&pair.native, &log_n);
    let location = pair.location();

    // commit
    pair.both(|d| {
        write(d, "h.txt", "h\n");
        git_ok(d, &["add", "h.txt"]);
    });
    let oracle = git_dated_try(&pair.git, T0 + 3000, &["commit", "-q", "-m", "with hooks"]);
    assert!(oracle.ok(), "{}", oracle.text());
    let request = CommitRequest { message: "with hooks".into(), default_identity: None };
    let outcome = commit(&native_dated(T0 + 3000), &location, &request, &Cancel::new()).unwrap();
    assert_eq!(head_id(&pair.git), outcome.id);
    let mut differences: Vec<String> = Vec::new();
    differences.extend(compare("commit", &take(&log_g), &take(&log_n)));

    // create a branch
    let _ = git_try(&pair.git, &["switch", "-q", "-c", "hooked"]);
    create_branch(&native(), &location, "hooked", &Cancel::new()).unwrap();
    differences.extend(compare("create branch", &take(&log_g), &take(&log_n)));

    // switch (the files change)
    git_ok(&pair.git, &["switch", "-q", "other"]);
    switch_branch(&native(), &location, "other", &Cancel::new()).unwrap();
    differences.extend(compare("switch", &take(&log_g), &take(&log_n)));

    // delete
    // `hooked` holds the commit made above, which `other` lacks: only a forced delete accepts that
    git_ok(&pair.git, &["branch", "-D", "--", "hooked"]);
    delete_branch(&native(), &location, "hooked", true, &Cancel::new()).unwrap();
    differences.extend(compare("delete branch", &take(&log_g), &take(&log_n)));
    assert_same("after the hooked operations", &pair);
    assert!(differences.is_empty(), "hooks saw different things than under Git:\n{}", differences.join("\n"));
}

/// `git branch -m`: the hook is told of the new name and of the old one going away, and the old name goes with the id it
/// had (a `branch -d` announces zeros). The same hooks run under Git and under the engine on two copies; a branch that is
/// not checked out, the current one, and a rename that needs a temporary name (`x` to `x/y`) are compared.
#[test]
fn a_rename_tells_the_hook_the_old_name_with_the_id_it_had_as_git_does() {
    let mut differences: Vec<String> = Vec::new();
    for (case, from, to) in [
        ("another", "other", "renamed/other"),
        ("the_current", "main", "trunk"),
        ("into_a_folder", "other", "other/deeper"),
    ] {
        let sb = Sandbox::new(&format!("hooks_rename_{case}"));
        let pair = Pair::new(&sb);
        let (log_g, log_n) = (sb.path("g.log"), sb.path("n.log"));
        install_logging(&pair.git, &log_g);
        install_logging(&pair.native, &log_n);
        git_ok(&pair.git, &["branch", "-m", from, to]);
        rename_branch(&native(), &pair.location(), from, to, &Cancel::new()).unwrap();
        differences.extend(compare(&format!("rename {case}"), &take(&log_g), &take(&log_n)));
        assert_same(&format!("rename {case}"), &pair);
    }
    assert!(differences.is_empty(), "hooks saw different things than under Git:\n{}", differences.join("\n"));
}

/// A hook that refuses the HEAD move of a rename. Git renames the branch first (the old name goes, the new one is
/// there) and moves each HEAD afterwards, in a transaction of its own; a refusal in `preparing` or `prepared` stops there:
/// exit 128, HEAD still names the old (now missing) branch. A refusal in `committed` changes nothing (it cannot). The
/// engine ends in the same state, for the current branch and for a branch checked out in a linked worktree.
#[test]
fn a_hook_that_refuses_the_head_move_of_a_rename_leaves_what_git_leaves() {
    if !git_announces_preparing() {
        eprintln!("skipped: this Git does not run reference-transaction in its preparing state");
        return;
    }
    for state in ["preparing", "prepared", "committed"] {
        for (case, from, to, linked) in [("current", "main", "trunk", false), ("linked", "wt", "wt2", true)] {
            let sb = Sandbox::new(&format!("hooks_rename_refuse_{state}_{case}"));
            let pair = Pair::new(&sb);
            for (dir, tag) in [(&pair.git, "g"), (&pair.native, "n")] {
                if linked {
                    git_ok(dir, &["branch", "wt"]);
                    let folder = sb.path(&format!("{tag}_linked/wt"));
                    git_ok(dir, &["worktree", "add", "-q", &forward(&folder), "wt"]);
                }
                install(
                    dir,
                    "reference-transaction",
                    &format!(
                        "input=$(cat)\nif [ \"$1\" = {state} ]; then case \"$input\" in *' HEAD'*) echo 'hook says no' >&2; exit 1;; esac; fi\nexit 0"
                    ),
                );
            }
            let oracle = git_try(&pair.git, &["branch", "-m", from, to]);
            let ours = rename_branch(&native(), &pair.location(), from, to, &Cancel::new());
            let what = format!("rename {case} refused at {state}");
            assert_eq!(oracle.ok(), ours.is_ok(), "{what}: Git `{}`, engine {ours:?}", oracle.text());
            if let Err(error) = &ours {
                assert!(oracle.text().contains("hook says no"), "{what}: {}", oracle.text());
                assert!(format!("{error:#}").contains("hook says no"), "{what}: {error:#}");
                assert!(hook_failed(error).is_some(), "{what}: {error:#}");
            }
            assert_same(&what, &pair);
        }
    }
}

/// Git 2.56 runs `reference-transaction` in a `preparing` state before it locks anything, and a hook that refuses there
/// stops the update; the engine follows it. (Older Git has no such state, so there is nothing to compare with.)
#[test]
fn a_reference_transaction_hook_that_refuses_at_preparing_stops_the_update_like_git() {
    if !git_announces_preparing() {
        eprintln!("skipped: this Git does not run reference-transaction in its preparing state");
        return;
    }
    let sb = Sandbox::new("hooks_preparing");
    let pair = Pair::new(&sb);
    let (log_g, log_n) = (sb.path("g.log"), sb.path("n.log"));
    for (dir, log) in [(&pair.git, &log_g), (&pair.native, &log_n)] {
        install(
            dir,
            "reference-transaction",
            &format!("cat > /dev/null\necho \"$1\" >> \"{}\"\n[ \"$1\" = preparing ] && exit 1\nexit 0", forward(log)),
        );
    }
    let phases = |log: &Path| -> Vec<String> { take(log).lines().map(str::to_string).collect() };

    // a branch
    let before = (head_id(&pair.native), branch_id(&pair.native, "refused"));
    let oracle = git_try(&pair.git, &["branch", "refused"]);
    assert!(!oracle.ok(), "{}", oracle.text());
    let error = create_branch(&native(), &pair.location(), "refused", &Cancel::new()).expect_err("refused");
    assert_eq!(hook_failed(&error).expect("a hook failure").hook, "reference-transaction", "{error}");
    assert_eq!(phases(&log_g), ["preparing", "aborted"], "Git's announcements");
    assert_eq!(phases(&log_n), ["preparing", "aborted"], "the engine's announcements");
    assert_eq!((head_id(&pair.native), branch_id(&pair.native, "refused")), before);
    assert_eq!(branch_id(&pair.native, "refused"), None);

    // a commit
    pair.both(|d| {
        write(d, "p.txt", "p\n");
        git_ok(d, &["add", "p.txt"]);
    });
    let before = (head_id(&pair.native), staged(&pair.native));
    let oracle = git_dated_try(&pair.git, T0 + 3100, &["commit", "-q", "-m", "refused at preparing"]);
    assert!(!oracle.ok(), "{}", oracle.text());
    let request = CommitRequest { message: "refused at preparing".into(), default_identity: None };
    let error = commit(&native_dated(T0 + 3100), &pair.location(), &request, &Cancel::new()).expect_err("refused");
    assert_eq!(hook_failed(&error).expect("a hook failure").hook, "reference-transaction", "{error}");
    assert_eq!(phases(&log_g), ["preparing", "aborted"], "Git's announcements");
    assert_eq!(phases(&log_n), ["preparing", "aborted"], "the engine's announcements");
    assert_eq!((head_id(&pair.native), staged(&pair.native)), before, "nothing may move");
    assert_eq!(head_id(&pair.git), head_id(&pair.native));
    assert!(lock_files(&pair.native).is_empty(), "{:?}", lock_files(&pair.native));
}

#[test]
fn a_refusing_hook_stops_the_commit_with_its_output() {
    let sb = Sandbox::new("hooks_refuse");
    let pair = Pair::new(&sb);
    for name in ["pre-commit", "commit-msg", "prepare-commit-msg"] {
        pair.both(|d| {
            install(d, name, "echo \"policy says no\" >&2\necho \"to stdout\"\nexit 1");
            write(d, "r.txt", "r\n");
            git_ok(d, &["add", "r.txt"]);
        });
        let before = (head_id(&pair.native), staged(&pair.native));
        let oracle = git_dated_try(&pair.git, T0, &["commit", "-q", "-m", "refused"]);
        assert_eq!(oracle.code, 1, "{name}: {}", oracle.text());
        let request = CommitRequest { message: "refused".into(), default_identity: None };
        let error = commit(&native_dated(T0), &pair.location(), &request, &Cancel::new()).expect_err(name);
        let failed = hook_failed(&error).unwrap_or_else(|| panic!("{name}: not a hook failure: {error}"));
        assert_eq!(failed.hook, name);
        assert_eq!(failed.code, 1);
        assert!(failed.output.contains("policy says no") && failed.output.contains("to stdout"), "{}", failed.output);
        assert!(error.to_string().contains("policy says no"));
        assert_eq!((head_id(&pair.native), staged(&pair.native)), before, "{name}: nothing may change");
        assert_eq!(head_id(&pair.git), head_id(&pair.native));
        assert!(lock_files(&pair.native).is_empty(), "{:?}", lock_files(&pair.native));
        pair.both(|d| {
            std::fs::remove_file(git_dir(d).join("hooks").join(name)).unwrap();
            git_ok(d, &["reset", "-q"]);
        });
    }
}

#[test]
fn a_hook_may_rewrite_the_message() {
    let sb = Sandbox::new("hooks_rewrite");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        install(d, "commit-msg", "printf '\\nReviewed-by: Test <t@example.com>\\n' >> \"$1\"");
        install(d, "prepare-commit-msg", "printf 'prefix: ' | cat - \"$1\" > \"$1.new\" && mv \"$1.new\" \"$1\"");
        write(d, "w.txt", "w\n");
        git_ok(d, &["add", "w.txt"]);
    });
    let (oracle, native) = commit_pair(&pair, "rewritten", T0 + 3100);
    assert!(oracle.ok(), "{}", oracle.text());
    native.unwrap();
    assert_eq!(head_id(&pair.git), head_id(&pair.native));
    let body = git_ok(&pair.native, &["log", "-1", "--format=%B"]);
    assert!(body.starts_with("prefix: rewritten") && body.contains("Reviewed-by: Test"), "{body}");
}

#[test]
fn a_failing_post_commit_hook_is_reported_and_the_commit_stands() {
    let sb = Sandbox::new("hooks_post_commit");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        install(d, "post-commit", "echo after >&2\nexit 3");
        write(d, "p.txt", "p\n");
        git_ok(d, &["add", "p.txt"]);
    });
    let (oracle, native) = commit_pair(&pair, "stands", T0 + 3200);
    evidence("post-commit exit under git", oracle.text());
    let outcome = native.expect("the commit stands");
    assert_eq!(outcome.id, head_id(&pair.git));
    let run = outcome.hooks.iter().find(|h| h.hook == "post-commit").expect("reported");
    assert_eq!(run.code, 3);
    assert!(run.output.contains("after"));
}

#[test]
fn only_active_hooks_run() {
    let sb = Sandbox::new("hooks_discovery");
    let pair = Pair::new(&sb);
    let log = sb.path("d.log");
    // a sample is never active
    write(&git_dir(&pair.native), "hooks/pre-commit.sample", "#!/bin/sh\nexit 1\n");
    // core.hooksPath replaces the folder
    write(&pair.native, "myhooks/pre-commit", &format!("#!/bin/sh\necho custom >> \"{}\"\n", forward(&log)));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(pair.native.join("myhooks/pre-commit"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
    }
    install(&pair.native, "pre-commit", &format!("echo standard >> \"{}\"", forward(&log)));
    git_ok(&pair.native, &["config", "core.hooksPath", "myhooks"]);
    write(&pair.native, "d.txt", "d\n");
    git_ok(&pair.native, &["add", "d.txt"]);
    let request = CommitRequest { message: "discovery".into(), default_identity: None };
    commit(&native_dated(T0 + 3300), &pair.location(), &request, &Cancel::new()).unwrap();
    assert_eq!(std::fs::read_to_string(&log).unwrap().trim(), "custom");
}

#[cfg(windows)]
#[test]
fn an_active_hook_without_sh_is_refused_before_anything_is_written() {
    let sb = Sandbox::new("hooks_no_sh");
    let pair = Pair::new(&sb);
    install(&pair.native, "pre-commit", "exit 0");
    write(&pair.native, "n.txt", "n\n");
    git_ok(&pair.native, &["add", "n.txt"]);
    let nowhere = sb.path("nowhere");
    std::fs::create_dir_all(&nowhere).unwrap();
    let git = native_with(&[("ProgramFiles", nowhere.to_str().unwrap()), ("LOCALAPPDATA", nowhere.to_str().unwrap())]);
    let before = (snapshot(&pair.native), index_bytes(&pair.native), git_files(&pair.native));
    let request = CommitRequest { message: "no shell".into(), default_identity: None };
    let error = commit(&git, &pair.location(), &request, &Cancel::new()).expect_err("no sh");
    let unsupported = sgd_core::unsupported(&error).unwrap_or_else(|| panic!("{error}"));
    assert!(unsupported.requirement.contains("sh"), "{}", unsupported.requirement);
    assert_eq!((snapshot(&pair.native), index_bytes(&pair.native), git_files(&pair.native)), before);
    // without that hook nothing needs sh
    std::fs::remove_file(git_dir(&pair.native).join("hooks/pre-commit")).unwrap();
    commit(&git, &pair.location(), &request, &Cancel::new()).expect("no active hook, no sh needed");
}

#[test]
fn cancelling_kills_the_hook_and_everything_it_started() {
    let sb = Sandbox::new("hooks_cancel");
    let pair = Pair::new(&sb);
    let beat: PathBuf = sb.path("beat.txt");
    install(
        &pair.native,
        "pre-commit",
        &format!("i=0\nwhile [ $i -lt 300 ]; do i=$((i+1)); echo $i > \"{}\"; sleep 0.2; done\nexit 1", forward(&beat)),
    );
    write(&pair.native, "k.txt", "k\n");
    git_ok(&pair.native, &["add", "k.txt"]);
    let before = (head_id(&pair.native), staged(&pair.native));
    let cancel = Cancel::new();
    let trigger = cancel.clone();
    let location = pair.location();
    let started = std::time::Instant::now();
    let beat_for_thread = beat.clone();
    let canceller = std::thread::spawn(move || {
        // cancel once the hook has started beating
        let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !beat_for_thread.exists() && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        std::thread::sleep(std::time::Duration::from_millis(600));
        trigger.cancel();
    });
    let request = CommitRequest { message: "killed".into(), default_identity: None };
    let error = commit(&native_dated(T0), &location, &request, &cancel).expect_err("cancelled");
    canceller.join().unwrap();
    assert!(sgd_core::is_cancelled(&error), "{error}");
    assert!(started.elapsed() < std::time::Duration::from_secs(30));
    let first = std::fs::read_to_string(&beat).unwrap_or_default();
    std::thread::sleep(std::time::Duration::from_millis(1200));
    let second = std::fs::read_to_string(&beat).unwrap_or_default();
    assert_eq!(first, second, "the hook (or its sleep) is still running after the cancel");
    assert_eq!((head_id(&pair.native), staged(&pair.native)), before);
}

/// A hook that refuses deletions (a new value of zeros) is asked at both of its chances, whatever keeps the branch: a file,
/// `packed-refs`, or both. (Git tells it of a packed one in two more steps; the answer is the same.)
#[test]
fn a_hook_that_refuses_deletions_keeps_a_loose_and_a_packed_branch_as_with_git() {
    let zero = "0".repeat(40);
    for kept in ["loose", "packed", "both"] {
        for state in ["preparing", "prepared"] {
            for action in ["delete", "rename"] {
                let [ours, git] = [true, false].map(|is_ours| {
                    let sb = Sandbox::new("hook_refuses_deletions");
                    let dir = sb.path("repo");
                    std::fs::create_dir_all(&dir).unwrap();
                    git_ok(&dir, &["init", "-q", "--initial-branch=main"]);
                    git_ok(&dir, &["config", "user.name", COMMITTER.0]);
                    git_ok(&dir, &["config", "user.email", COMMITTER.1]);
                    git_dated_ok(&dir, T0, &["commit", "-q", "--allow-empty", "-m", "one"]);
                    git_dated_ok(&dir, T0 + 1, &["commit", "-q", "--allow-empty", "-m", "two"]);
                    git_ok(&dir, &["branch", "side", "main~1"]);
                    if kept != "loose" {
                        git_ok(&dir, &["pack-refs", "--all"]);
                    }
                    if kept == "both" {
                        git_ok(&dir, &["update-ref", "refs/heads/side", "main"]);
                    }
                    let before = git_ok(&dir, &["for-each-ref"]);
                    install(
                        &dir,
                        "reference-transaction",
                        &format!(
                            "[ \"$1\" = {state} ] || exit 0\nwhile read old new ref; do\n[ \"$new\" = {zero} ] && exit 1\ndone\nexit 0\n"
                        ),
                    );
                    let is_done = match (is_ours, action) {
                        (true, "delete") => delete_branch(&native(), &location(&dir), "side", true, &Cancel::new()).is_ok(),
                        (true, _) => rename_branch(&native(), &location(&dir), "side", "other", &Cancel::new()).is_ok(),
                        (false, "delete") => git_try(&dir, &["branch", "-D", "side"]).ok(),
                        (false, _) => git_try(&dir, &["branch", "-m", "side", "other"]).ok(),
                    };
                    (is_done, git_ok(&dir, &["for-each-ref"]) == before)
                });
                assert_eq!(
                    (ours, git),
                    ((false, true), (false, true)),
                    "{action}, {kept}, refused at {state}: ours, Git"
                );
            }
        }
    }
}

#[allow(dead_code)]
fn unused(_: &Git) {}
