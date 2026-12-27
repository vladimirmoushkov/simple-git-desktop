//! What an operation asks of the settings comes from one state of them, also while another program writes them: never the remote
//! of the old text with the branch of the new one. And who commits, and how a commit is signed, is what was set before the first
//! hook, as with Git 2.56.
#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use std::sync::atomic::{AtomicBool, Ordering};
use support::*;

/// The upstream of `topic` is changed again and again between two that do not have its commit. The branch that the one's remote
/// and the other's name would give has it: with a mixture `topic` counts as merged and is deleted. (That took about a hundred
/// turns before the settings were read at once.)
#[test]
fn a_branch_is_never_compared_with_an_upstream_that_was_never_set() {
    let sb = Sandbox::new("one-state-delete");
    let pair = Pair::empty(&sb);
    let d = &*pair.native;
    write(d, "a.txt", "one\n");
    git_ok(d, &["add", "-A"]);
    git_dated_ok(d, T0, &["commit", "-q", "-m", "one"]);
    git_ok(d, &["switch", "-q", "-c", "topic"]);
    write(d, "a.txt", "two\n");
    git_dated_ok(d, T0 + 1, &["commit", "-q", "-a", "-m", "two"]);
    git_ok(d, &["switch", "-q", "main"]);
    for (name, at) in [("one/x", "main"), ("two/y", "main"), ("one/y", "topic"), ("two/x", "topic")] {
        git_ok(d, &["update-ref", &format!("refs/remotes/{name}"), at]);
    }
    for remote in ["one", "two"] {
        git_ok(d, &["config", &format!("remote.{remote}.url"), "nowhere"]);
        git_ok(d, &["config", &format!("remote.{remote}.fetch"), &format!("+refs/heads/*:refs/remotes/{remote}/*")]);
    }
    let config = git_dir(d).join("config");
    let rest = std::fs::read_to_string(&config).unwrap();
    let of = |remote: &str, name: &str| {
        format!("{rest}[branch \"topic\"]\n\tremote = {remote}\n\tmerge = refs/heads/{name}\n")
    };
    let texts = [of("one", "x"), of("two", "y")];
    std::fs::write(&config, &texts[0]).unwrap();
    let (git, l) = (native_dated(T0 + 100), location(d));
    let stop = AtomicBool::new(false);
    let mut wrong = Vec::new();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let new = config.with_extension("new");
            for text in texts.iter().cycle() {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                std::fs::write(&new, text).unwrap();
                // (on Windows a reader can hold the file)
                let _ = std::fs::rename(&new, &config);
            }
        });
        for turn in 0..800 {
            let answer = git.delete_branch(&l, "topic");
            let there = git_dir(d).join("refs/heads/topic").exists();
            let said = answer.map(drop).map_err(|error| format!("{error:#}"));
            if !there || !said.as_ref().is_err_and(|text| text.contains("not fully merged")) {
                wrong.push(format!("{turn}: {said:?}, the branch is there: {there}"));
                break;
            }
        }
        stop.store(true, Ordering::Relaxed);
    });
    assert!(wrong.is_empty(), "{wrong:?}");
}

#[cfg(unix)]
mod hooks {
    use super::*;
    use sgd_core::{Cancel, CherryPickOptions, Git};
    use std::path::{Path, PathBuf};

    /// A program that signs nothing and notes what it is asked for.
    fn program(path: &Path, log: &Path, ssh: bool) {
        let log = log.display();
        let text = match ssh {
            false => format!(
                "#!/bin/sh\necho \"gpg $*\" >> '{log}'\ncat > /dev/null\necho '[GNUPG:] SIG_CREATED D 1 8 00 1700000000 X' >&2\n\
                 printf -- '-----BEGIN PGP SIGNATURE-----\\nx\\n-----END PGP SIGNATURE-----\\n'\n"
            ),
            true => format!(
                "#!/bin/sh\necho \"ssh $1 $2 $3 $4 $(cat \"$6\")\" >> '{log}'\nfor last; do :; done\n\
                 printf -- '-----BEGIN SSH SIGNATURE-----\\nx\\n-----END SSH SIGNATURE-----\\n' > \"$last.sig\"\n"
            ),
        };
        common::write_hook(path, text).unwrap();
    }

    /// `main` and `side` part, `side` by two commits; a change of `a.txt` is staged on `main` for a commit.
    fn prepared(d: &Path, staged: bool) {
        let commit = |at: i64, file: &str, text: &str| {
            write(d, file, text);
            git_ok(d, &["add", "-A"]);
            git_dated_ok(d, T0 + at, &["commit", "-q", "-m", &format!("work {at}")]);
        };
        commit(1, "a.txt", "one\n");
        git_ok(d, &["switch", "-q", "-c", "side"]);
        commit(2, "b.txt", "two\n");
        commit(3, "b.txt", "three\n");
        git_ok(d, &["switch", "-q", "main"]);
        commit(4, "c.txt", "four\n");
        if staged {
            write(d, "a.txt", "changed\n");
            git_ok(d, &["add", "a.txt"]);
        }
    }

    fn run(what: &str, git: &Git, d: &Path) -> anyhow::Result<()> {
        let (l, c) = (location(d), Cancel::new());
        match what {
            "commit" => git.commit(&l, "work", None, None, &c),
            "merge" => git.merge_branch(&l, "main", &head_id(d), "side", None, &c).map(drop),
            _ => {
                let ids: Vec<String> =
                    git_ok(d, &["rev-list", "--reverse", "main..side"]).lines().map(String::from).collect();
                git.cherry_pick(&l, &ids, &CherryPickOptions::default(), None, &c).map(drop)
            }
        }
    }

    const ON: &[(&str, &str)] = &[("commit.gpgSign", "true"), ("user.signingKey", "KEY1")];
    const SSH: &[(&str, &str)] = &[("commit.gpgSign", "true"), ("user.signingKey", "key::one"), ("gpg.format", "ssh")];

    #[test]
    fn who_commits_and_how_it_is_signed_is_what_was_set_before_the_first_hook() {
        common::require_git_at_least(2, 56);
        type Case<'a> = (&'a [(&'a str, &'a str)], &'a str, &'a str);
        let cases: [Case<'_>; 7] = [
            (ON, "user.signingKey", "KEY2"),
            (ON, "gpg.format", "ssh"),
            (SSH, "gpg.format", "openpgp"),
            (ON, "commit.gpgSign", "false"),
            (&[("user.signingKey", "KEY1")], "commit.gpgSign", "true"),
            (&[], "user.name", "Second Name"),
            (&[], "user.email", "second@example.com"),
        ];
        let operations: [(&str, &[&str], &[&str]); 3] = [
            ("commit", &["commit", "-q", "-m", "work"], &["pre-commit", "prepare-commit-msg", "commit-msg"]),
            ("merge", &["merge", "-q", "--no-edit", "side"], &["pre-merge-commit", "prepare-commit-msg", "commit-msg"]),
            ("cherry-pick", &["cherry-pick", "main..side"], &["prepare-commit-msg", "post-commit"]),
        ];
        let env: Vec<(String, String)> =
            dated(T0 + 100).into_iter().filter(|(name, _)| name.ends_with("_DATE")).collect();
        let refs: Vec<(&str, &str)> = env.iter().map(|(name, value)| (name.as_str(), value.as_str())).collect();
        let program_of_git = common::git_executable().display().to_string();
        let mut different = Vec::new();
        for (what, command, events) in operations {
            for event in events.iter().chain(&["reference-transaction"]) {
                for (settings, key, value) in cases {
                    let sb = Sandbox::new("one-state");
                    let pair = Pair::empty(&sb);
                    let log = |d: &Path| -> PathBuf { git_dir(d).join("signed") };
                    pair.both(|d| {
                        prepared(d, what == "commit");
                        git_ok(d, &["config", "user.name", "First Name"]);
                        git_ok(d, &["config", "user.email", "first@example.com"]);
                        for (name, ssh) in [("gpg", false), ("ssh", true)] {
                            let path = git_dir(d).join(name);
                            program(&path, &log(d), ssh);
                            let setting = if ssh { "gpg.ssh.program" } else { "gpg.program" };
                            git_ok(d, &["config", setting, path.to_str().unwrap()]);
                        }
                        for (name, value) in settings {
                            git_ok(d, &["config", name, value]);
                        }
                        let hook = git_dir(d).join("hooks").join(event);
                        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
                        common::write_hook(hook, format!("#!/bin/sh\n'{program_of_git}' config {key} '{value}'\n"))
                            .unwrap();
                    });
                    let theirs = git_try_env(&pair.git, &env, command);
                    let ours = run(what, &native_with(&refs), &pair.native);
                    let found = |d: &Path| {
                        let signed = std::fs::read_to_string(log(d)).unwrap_or_default();
                        let signed: Vec<String> =
                            signed.lines().map(|line| line.replace(d.to_str().unwrap(), "")).collect();
                        assert_eq!(git_ok(d, &["config", key]).trim(), value, "{what}, {event}: the hook did not run");
                        let log = git_ok(d, &["log", "-2", "--format=%an %ae %cn %ce %s"]);
                        format!("{signed:?}\n{log}{}", git_ok(d, &["reflog", "-2", "--format=%gn %ge %gs"]))
                    };
                    let (git, mine) = (found(&pair.git), found(&pair.native));
                    if !theirs.ok() || ours.is_err() || git != mine {
                        let said = theirs.text();
                        different.push(format!(
                            "{what}, {event}, {key} = {value}\n--- git {said}\n{git}\n--- ours {ours:?}\n{mine}"
                        ));
                    }
                }
            }
        }
        assert!(different.is_empty(), "{} differ:\n{}", different.len(), different.join("\n==========\n"));
    }
}
