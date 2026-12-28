//! What a branch follows can't be said while a setting of a remote or of the branch has no value. Git's `status --porcelain`,
//! `add` and `commit` work all the same, and so do ours; the status says what is wrong. Git's fetch stops, and so does ours.
#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::Cancel;
use support::*;

#[test]
fn a_checkout_whose_upstream_cannot_be_said_is_worked_in() {
    let cancel = Cancel::new();
    let mut wrong = Vec::new();
    for (setting, block) in [
        ("remote.origin.fetch", "[remote \"origin\"]\n\tfetch\n"),
        ("remote.origin.push", "[remote \"origin\"]\n\tpush\n"),
        ("remote.other.fetch", "[remote \"other\"]\n\tfetch\n"),
        ("branch.main.remote", "[branch \"main\"]\n\tremote\n"),
    ] {
        let sb = Sandbox::new("unclear-upstream");
        let pair = Pair::empty(&sb);
        pair.both(|d| {
            write(d, "a.txt", "one\n");
            git_ok(d, &["add", "-A"]);
            git_dated_ok(d, T0, &["commit", "-q", "-m", "one"]);
            git_ok(d, &["config", "remote.origin.url", "nowhere"]);
            git_ok(d, &["config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"]);
            git_ok(d, &["config", "branch.main.remote", "origin"]);
            git_ok(d, &["config", "branch.main.merge", "refs/heads/main"]);
            git_ok(d, &["update-ref", "refs/remotes/origin/main", "main"]);
            write(d, "a.txt", "two\n");
        });
        let (git, l) = (native_dated(T0 + 60), location(&pair.native));
        assert_eq!(git.status(&l).unwrap().upstream.as_deref(), Some("origin/main"));
        pair.both(|d| {
            let config = git_dir(d).join("config");
            std::fs::write(&config, std::fs::read_to_string(&config).unwrap() + block).unwrap();
        });
        let theirs = git_ok(&pair.git, &["status", "--porcelain"]);
        assert_eq!(theirs, " M a.txt\n");
        let done = (|| -> anyhow::Result<()> {
            let status = git.status(&l)?;
            let note = status.notes.concat();
            if status.upstream.is_some() || !note.contains(&format!("the setting {setting} has no value")) {
                wrong.push(format!("{setting}: {:?}, {note:?}", status.upstream));
            }
            git.read_sync_tips(&l)?;
            git.stage(&l, &status.changes)?;
            git.commit(&l, "two", None, None, &cancel)
        })();
        if let Err(error) = done {
            wrong.push(format!("{setting}: {error:#}"));
            continue;
        }
        git_ok(&pair.git, &["add", "-A"]);
        git_dated_ok(&pair.git, T0 + 60, &["commit", "-q", "-m", "two"]);
        assert_same(setting, &pair);
        assert!(!git_try(&pair.git, &["fetch"]).ok(), "{setting}: Git fetches");
        assert!(git.fetch(&l, &cancel, None).is_err(), "{setting}: ours fetches");
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
