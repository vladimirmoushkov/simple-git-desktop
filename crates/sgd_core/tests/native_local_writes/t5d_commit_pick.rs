//! Commit during a cherry-pick that stopped: the picked commit's author, the message Git kept (with the `-x` line), the
//! state removed afterwards, and the refusal of a pick that came out empty, each against Git's own `git commit`.

use super::support::*;
use sgd_core::native_write::{CommitRequest, commit};
use sgd_core::{Cancel, Identity};

/// A pick of `side` (by another author, with a body and `-x`) that stops on a conflict in `f`, in both checkouts.
fn stopped_pick(sb: &Sandbox, name: &str) -> Pair {
    let pair = Pair::empty(sb);
    let _ = name;
    pair.both(|d| {
        write(d, "f", "base\n");
        write(d, "g", "g\n");
        git_ok(d, &["add", "."]);
        git_dated_ok(d, T0, &["commit", "-q", "-m", "base"]);
        git_ok(d, &["switch", "-q", "-c", "side"]);
        write(d, "f", "side\n");
        git_dated_ok(
            d,
            T0 + 100,
            &["commit", "-q", "-a", "--author", "Pat Picked <pat@example.com>", "-m", "side change\n\nwith a body"],
        );
        git_ok(d, &["switch", "-q", "main"]);
        write(d, "f", "main\n");
        git_dated_ok(d, T0 + 200, &["commit", "-q", "-a", "-m", "main change"]);
        let out = git_dated_try(d, T0 + 300, &["cherry-pick", "-x", "side"]);
        assert_eq!(out.code, 1, "{}", out.text());
        assert!(git_dir(d).join("CHERRY_PICK_HEAD").exists());
    });
    pair
}

fn git_commit_in_pick(dir: &std::path::Path, time: i64, extra: &[&str]) -> Out {
    let mut args = vec!["-c", "core.editor=true", "commit", "-q"];
    args.extend_from_slice(extra);
    git_dated_try(dir, time, &args)
}

fn state_files(dir: &std::path::Path) -> Vec<String> {
    ["CHERRY_PICK_HEAD", "MERGE_MSG", "AUTO_MERGE", "MERGE_HEAD", "MERGE_MODE"]
        .iter()
        .filter(|name| git_dir(dir).join(name).exists())
        .map(|name| name.to_string())
        .collect()
}

#[test]
fn a_resolved_pick_is_committed_with_the_picked_author_and_the_kept_message() {
    for (case, message) in [("kept message", ""), ("own message", "my words\n")] {
        let sb = Sandbox::new(&format!("pickcommit_{}", case.replace(' ', "_")));
        let pair = stopped_pick(&sb, case);
        pair.both(|d| {
            write(d, "f", "resolved\n");
            git_ok(d, &["add", "f"]);
        });
        let oracle = if message.is_empty() {
            git_commit_in_pick(&pair.git, T0 + 900, &[])
        } else {
            git_commit_in_pick(&pair.git, T0 + 900, &["-m", message])
        };
        assert!(oracle.ok(), "{case}: git: {}", oracle.text());
        // the identity the app uses for the committer; the author is the picked commit's
        let identity = Identity { name: COMMITTER.0.into(), email: COMMITTER.1.into() };
        let request = CommitRequest { message: message.into(), default_identity: Some(identity) };
        let outcome = commit(&native_dated(T0 + 900), &pair.location(), &request, &Cancel::new())
            .unwrap_or_else(|e| panic!("{case}: ours: {e}"));
        let (git_head, our_head) = (head_id(&pair.git), head_id(&pair.native));
        assert_eq!(
            git_ok(&pair.git, &["cat-file", "-p", "HEAD"]),
            git_ok(&pair.native, &["cat-file", "-p", "HEAD"]),
            "{case}"
        );
        assert_eq!(git_head, our_head, "{case}");
        assert_eq!(outcome.id, our_head);
        let author = git_ok(&pair.native, &["log", "-1", "--format=%an <%ae> %at"]);
        assert_eq!(author.trim(), format!("Pat Picked <pat@example.com> {}", T0 + 100), "{case}");
        if message.is_empty() {
            let text = git_ok(&pair.native, &["log", "-1", "--format=%B"]);
            assert!(text.contains("(cherry picked from commit "), "{case}: {text}");
            assert!(!text.contains("# Conflicts"), "{case}: {text}");
        }
        assert!(state_files(&pair.native).is_empty(), "{case}: {:?}", state_files(&pair.native));
        assert_eq!(state_files(&pair.git), state_files(&pair.native), "{case}");
        let (git_log, our_log) = (reflogs(&pair.git), reflogs(&pair.native));
        assert_eq!(git_log["logs/HEAD"].last(), our_log["logs/HEAD"].last(), "{case}");
        assert!(our_log["logs/refs/heads/main"].last().unwrap().contains("commit (cherry-pick): "), "{case}");
        assert_eq!(
            git_ok(&pair.git, &["status", "--porcelain"]),
            git_ok(&pair.native, &["status", "--porcelain"]),
            "{case}"
        );
        assert!(git_try(&pair.native, &["fsck", "--no-dangling"]).ok(), "{case}");
        evidence("commit in a cherry-pick", format!("{case}: identical to git's commit {our_head}"));
    }
}

#[test]
fn a_pick_resolved_to_no_changes_is_refused_like_git_and_nothing_changes() {
    let sb = Sandbox::new("pickcommit_empty");
    let pair = stopped_pick(&sb, "empty");
    pair.both(|d| {
        write(d, "f", "main\n");
        git_ok(d, &["add", "f"]);
    });
    let before = (snapshot(&pair.native), state_files(&pair.native));
    let oracle = git_commit_in_pick(&pair.git, T0 + 900, &[]);
    assert_eq!(oracle.code, 1, "{}", oracle.text());
    // with a message of the caller's, Git writes it to COMMIT_EDITMSG before it finds that there is nothing to commit
    let oracle_with_message = git_commit_in_pick(&pair.git, T0 + 900, &["-m", "words"]);
    assert_eq!(oracle_with_message.code, 1, "{}", oracle_with_message.text());
    let git_message = std::fs::read(git_dir(&pair.git).join("COMMIT_EDITMSG")).unwrap();
    for message in ["", "words"] {
        let request = CommitRequest { message: message.into(), default_identity: None };
        let error = commit(&native_dated(T0 + 900), &pair.location(), &request, &Cancel::new()).expect_err("empty");
        let text = format!("{error}");
        assert!(text.contains("nothing to commit") && text.contains("git commit --allow-empty"), "{text}");
        // the whole refusal is Git's: the status sentence ("nothing to commit, working tree clean") included
        // (the oracle's text is its exit code and both of its streams, joined by a blank)
        let words = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        assert_eq!(
            words(&text),
            words(oracle.text().trim_start_matches("exit 1:")),
            "the refusal of the pick that came out empty"
        );
        if message == "words" {
            assert_eq!(std::fs::read(git_dir(&pair.native).join("COMMIT_EDITMSG")).unwrap(), git_message);
        }
        assert!(oracle.text().contains("The previous cherry-pick is now empty"), "{}", oracle.text());
        assert!(
            oracle.text().contains("--allow-empty") && oracle.text().contains("cherry-pick --skip"),
            "{}",
            oracle.text()
        );
        assert_eq!((snapshot(&pair.native), state_files(&pair.native)), before);
    }
    assert_eq!(state_files(&pair.git), state_files(&pair.native));
    evidence("commit in a cherry-pick", "resolved to no changes: both refuse, the state stays".to_string());
}

#[test]
fn a_pick_with_unresolved_conflicts_and_a_pick_of_several_commits_are_refused() {
    let sb = Sandbox::new("pickcommit_refused");
    let pair = stopped_pick(&sb, "refused");
    let request = CommitRequest { message: "x".into(), default_identity: None };
    // the conflict is still in the index: Git's error for unmerged files
    let error = commit(&native_dated(T0 + 900), &pair.location(), &request, &Cancel::new()).expect_err("unmerged");
    assert!(format!("{error}").contains("unmerged files"), "{error}");
    // a pick of several commits that stopped on one is committed like a single one (t5d_pick); a revert sequence has
    // its own rules and is refused, by name
    pair.both(|d| {
        write(d, "f", "resolved\n");
        git_ok(d, &["add", "f"]);
        std::fs::remove_file(git_dir(d).join("CHERRY_PICK_HEAD")).unwrap();
        std::fs::write(git_dir(d).join("REVERT_HEAD"), git_ok(d, &["rev-parse", "HEAD"])).unwrap();
        std::fs::create_dir_all(git_dir(d).join("sequencer")).unwrap();
        std::fs::write(git_dir(d).join("sequencer").join("todo"), "revert 0123456 later\n").unwrap();
    });
    let before = snapshot(&pair.native);
    let error = commit(&native_dated(T0 + 900), &pair.location(), &request, &Cancel::new()).expect_err("sequence");
    assert!(sgd_core::unsupported(&error).is_some(), "{error}");
    assert_eq!(snapshot(&pair.native), before);
}
