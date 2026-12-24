//! T5d item 3: the state files and messages of a merge and of a cherry-pick, against the real commands.

use super::support::*;
use git2::Repository;
use sgd_core::native_write::merge_compute::{Algorithm, compute};
use sgd_core::native_write::merge_state::{
    Labels, MergeStop, Style, cherry_pick_message, conflicts_hint, merge_message, refuse_conflict_settings,
    refuse_message_settings, refuse_settings_of_every_merge, render_conflict, write_merge_stop,
};
use std::path::Path;

/// What a merge that conflicts asks for, one after the other.
fn refuse_settings(repo: &Repository) -> anyhow::Result<()> {
    refuse_settings_of_every_merge(repo, "merge", Some("main"))?;
    refuse_message_settings(repo, "merge")?;
    refuse_conflict_settings(repo, "merge")
}

fn setup(sb: &Sandbox, name: &str, base: &str, ours: &str, theirs: &str) -> std::path::PathBuf {
    let d = sb.path(name);
    std::fs::create_dir_all(&d).unwrap();
    git_ok(&d, &["init", "-q", "--initial-branch=main"]);
    git_ok(&d, &["config", "user.name", COMMITTER.0]);
    git_ok(&d, &["config", "user.email", COMMITTER.1]);
    git_ok(&d, &["config", "core.autocrlf", "false"]);
    write(&d, "f", base);
    write(&d, "g", "g\n");
    git_ok(&d, &["add", "."]);
    git_dated_ok(&d, T0, &["commit", "-q", "-m", "base"]);
    git_ok(&d, &["switch", "-q", "-c", "feature"]);
    write(&d, "f", theirs);
    git_dated_ok(&d, T0 + 10, &["commit", "-q", "-a", "--allow-empty", "-m", "feature change\n\nwith a body"]);
    git_ok(&d, &["switch", "-q", "main"]);
    write(&d, "f", ours);
    git_dated_ok(&d, T0 + 20, &["commit", "-q", "-a", "--allow-empty", "-m", "main change"]);
    d
}

fn merge_in(d: &Path, source: &str) -> Out {
    git_dated_try(d, T0 + 100, &["merge", "--ff", "--no-edit", "--", &format!("refs/heads/{source}")])
}

fn file(d: &Path, name: &str) -> Option<String> {
    std::fs::read_to_string(git_dir(d).join(name)).ok()
}

#[test]
fn merge_messages_match_git_for_every_kind_of_branch() {
    for branch in ["main", "master", "dev", "release/1.0", "feature-x"] {
        let sb = Sandbox::new("t5d_msg");
        let d = sb.path("r");
        std::fs::create_dir_all(&d).unwrap();
        git_ok(&d, &["init", "-q", "--initial-branch=main"]);
        git_ok(&d, &["config", "user.name", COMMITTER.0]);
        git_ok(&d, &["config", "user.email", COMMITTER.1]);
        write(&d, "a", "a\n");
        git_ok(&d, &["add", "."]);
        git_dated_ok(&d, T0, &["commit", "-q", "-m", "base"]);
        git_ok(&d, &["switch", "-q", "-c", "topic"]);
        write(&d, "t", "t\n");
        git_ok(&d, &["add", "."]);
        git_dated_ok(&d, T0 + 1, &["commit", "-q", "-m", "topic"]);
        if branch == "main" {
            git_ok(&d, &["switch", "-q", "main"]);
        } else {
            git_ok(&d, &["switch", "-q", "-c", branch, "main"]);
        }
        write(&d, "m", "m\n");
        git_ok(&d, &["add", "."]);
        git_dated_ok(&d, T0 + 2, &["commit", "-q", "-m", "other"]);
        let out = merge_in(&d, "topic");
        assert!(out.ok(), "{}", out.text());
        let message = git_ok(&d, &["log", "-1", "--format=%B"]);
        let ours = merge_message("topic", Some(branch));
        assert_eq!(message.trim_end(), ours.trim_end(), "branch {branch}");
        // the reflog line of the merge
        let log = reflogs(&d);
        assert!(
            log["logs/HEAD"].last().unwrap().ends_with("merge refs/heads/topic: Merge made by the 'ort' strategy.")
        );
    }
    // a detached HEAD
    let sb = Sandbox::new("t5d_msg_detached");
    let d = setup(&sb, "r", "a\nb\nc\n", "a\nb\nc\nours\n", "a\nb\nc\n");
    write(&d, "x", "x\n");
    git_ok(&d, &["switch", "-q", "--detach", "main"]);
    git_ok(&d, &["switch", "-q", "-c", "unused", "feature"]);
    git_ok(&d, &["switch", "-q", "--detach", "main"]);
    git_ok(&d, &["branch", "-qD", "unused"]);
    git_ok(&d, &["switch", "-q", "-c", "other", "feature"]);
    write(&d, "o", "o\n");
    git_ok(&d, &["add", "o"]);
    git_dated_ok(&d, T0 + 30, &["commit", "-q", "-m", "o"]);
    git_ok(&d, &["switch", "-q", "--detach", "main"]);
    write(&d, "o2", "o2\n");
    git_ok(&d, &["add", "o2"]);
    git_dated_ok(&d, T0 + 31, &["commit", "-q", "-m", "o2"]);
    let out = merge_in(&d, "other");
    assert!(out.ok(), "{}", out.text());
    assert_eq!(git_ok(&d, &["log", "-1", "--format=%B"]).trim_end(), merge_message("other", None).trim_end());
}

#[test]
fn the_files_of_a_stopped_merge_match_git() {
    let sb = Sandbox::new("t5d_stop");
    let oracle = setup(&sb, "oracle", "a\nb\nc\n", "a\nM\nc\n", "a\nX\nc\n");
    let native = setup(&sb, "native", "a\nb\nc\n", "a\nM\nc\n", "a\nX\nc\n");
    let out = merge_in(&oracle, "feature");
    assert_eq!(out.code, 1, "{}", out.text());
    // the same stop, written from what the engine computes
    let repo = Repository::open(&native).unwrap();
    let ours = repo.refname_to_id("refs/heads/main").unwrap();
    let theirs = repo.refname_to_id("refs/heads/feature").unwrap();
    let computed = compute(&repo, ours, theirs).unwrap().unwrap();
    let paths: Vec<String> = computed.conflicts.iter().map(|p| String::from_utf8_lossy(p).into_owned()).collect();
    refuse_settings(&repo).unwrap();
    let message = conflicts_hint(&merge_message("feature", Some("main")), &paths, b'#', false);
    write_merge_stop(&repo, &MergeStop { head: ours, merge_heads: vec![theirs], message, auto_merge: None }).unwrap();
    for name in ["MERGE_HEAD", "MERGE_MSG", "MERGE_MODE", "ORIG_HEAD"] {
        assert_eq!(file(&oracle, name), file(&native, name), "{name}");
    }
    assert!(lock_files(&native).is_empty());
}

#[test]
fn conflict_markers_and_labels_match_git() {
    type Case<'a> = (&'a str, &'a str, &'a str, &'a str, &'a [(&'a str, &'a str)]);
    let cases: Vec<Case> = vec![
        ("one hunk", "a\nb\nc\n", "a\nM\nc\n", "a\nX\nc\n", &[]),
        ("two hunks", "1\n2\n3\n4\n5\n6\n7\n8\n9\n", "1\nA\n3\n4\n5\n6\n7\nB\n9\n", "1\nX\n3\n4\n5\n6\n7\nY\n9\n", &[]),
        ("no final newline", "a\nb", "a\nM", "a\nX", &[]),
        ("crlf", "a\r\nb\r\nc\r\n", "a\r\nM\r\nc\r\n", "a\r\nX\r\nc\r\n", &[]),
        ("diff3", "a\nb\nc\n", "a\nM\nc\n", "a\nX\nc\n", &[("merge.conflictStyle", "diff3")]),
        ("zdiff3", "a\nb\nc\nd\ne\n", "a\nM\nc\nd\ne\n", "a\nX\nc\nd\ne\n", &[("merge.conflictStyle", "zdiff3")]),
        ("empty lines", "\n\nx\n\n", "\n\nM\n\n", "\n\nX\n\n", &[]),
    ];
    for (name, base, ours, theirs, settings) in cases {
        let sb = Sandbox::new("t5d_markers");
        let d = setup(&sb, "r", base, ours, theirs);
        for (key, value) in settings {
            git_ok(&d, &["config", key, value]);
        }
        let out = merge_in(&d, "feature");
        assert_eq!(out.code, 1, "{name}: {}", out.text());
        let repo = Repository::open(&d).unwrap();
        let index = repo.index().unwrap();
        let conflict = index.conflicts().unwrap().next().unwrap().unwrap();
        let ours_id = repo.refname_to_id("refs/heads/main").unwrap();
        let _ = ours_id;
        let base_commit = git_ok(&d, &["merge-base", "main", "feature"]).trim().to_string();
        let base_id = repo.revparse_single(&base_commit).unwrap().id();
        let labels = Labels::for_merge("refs/heads/feature", Some(base_id), false, 7);
        let style = sgd_core::native_write::merge_state::conflict_style(&repo);
        let rendered = render_conflict(
            &repo,
            conflict.ancestor.as_ref(),
            conflict.our.as_ref(),
            conflict.their.as_ref(),
            &labels,
            style,
            Algorithm::Histogram,
        )
        .unwrap()
        .expect("a text conflict is rendered");
        let on_disk = std::fs::read(d.join("f")).unwrap();
        assert_eq!(String::from_utf8_lossy(&rendered), String::from_utf8_lossy(&on_disk), "{name}: the conflict file");
    }
}

#[test]
fn pick_labels_and_the_origin_line_match_git() {
    let messages = [
        "subject\n",
        "subject\n\nbody\n",
        "subject\n\nbody\n\nSigned-off-by: A <a@example.com>\n",
        "subject\n\nbody\n\nReviewed-by: A <a@example.com>\nAcked-by: B <b@example.com>\n",
        "subject\n\nnot: a trailer really\njust text\n",
        "subject\n\nKey: value\n",
        "subject\n\n(cherry picked from commit 0123456789abcdef0123456789abcdef01234567)\n",
        "subject\n\nbody\n\n\n",
        "subject\n\nSee https://example.com/x for more\n",
        "subject\n\nFixes: #12\n  continued here\nCloses: #13\n",
        "subject",
        "subject\n\n\n",
        "subject\n\nbody  \n",
        "subject\n\nSigned-off-by: A <a@example.com>\n\n\n",
        "subject  \n\nbody\n\n# comment line\n",
        "subject\n\nbody\nSigned-off-by: A <a@example.com>\n",
    ];
    for (i, message) in messages.iter().enumerate() {
        let sb = Sandbox::new(&format!("t5d_pick_{i}"));
        let d = sb.path("r");
        std::fs::create_dir_all(&d).unwrap();
        git_ok(&d, &["init", "-q", "--initial-branch=main"]);
        git_ok(&d, &["config", "user.name", COMMITTER.0]);
        git_ok(&d, &["config", "user.email", COMMITTER.1]);
        write(&d, "a", "a\n");
        git_ok(&d, &["add", "."]);
        git_dated_ok(&d, T0, &["commit", "-q", "-m", "base"]);
        git_ok(&d, &["switch", "-q", "-c", "side"]);
        write(&d, "s", "s\n");
        git_ok(&d, &["add", "."]);
        std::fs::write(d.join("msg.txt"), message).unwrap();
        git_dated_ok(&d, T0 + 1, &["commit", "-q", "--cleanup=verbatim", "-F", "msg.txt"]);
        std::fs::remove_file(d.join("msg.txt")).unwrap();
        let picked = git_ok(&d, &["rev-parse", "HEAD"]).trim().to_string();
        let original = git_ok(&d, &["cat-file", "commit", "HEAD"]);
        let original = original.split_once("\n\n").unwrap().1.to_string();
        git_ok(&d, &["switch", "-q", "main"]);
        // (what is recorded is the text before it is cleaned; tests/native_pick_message.rs has the other settings)
        git_ok(&d, &["config", "commit.cleanup", "verbatim"]);
        let out = git_dated_try(&d, T0 + 2, &["cherry-pick", "-x", &picked]);
        assert!(out.ok(), "{}", out.text());
        let result = git_ok(&d, &["cat-file", "commit", "HEAD"]);
        let result = result.split_once("\n\n").unwrap().1.to_string();
        assert_eq!(cherry_pick_message(&original, &picked, true, b'#'), result, "message {i}: {message:?}");
    }
}

#[test]
fn pick_conflict_files_and_state_match_git() {
    let sb = Sandbox::new("t5d_pick_conflict");
    let oracle = setup(&sb, "oracle", "a\nb\nc\n", "a\nM\nc\n", "a\nX\nc\n");
    let out = git_dated_try(&oracle, T0 + 100, &["cherry-pick", "-x", "feature"]);
    assert_eq!(out.code, 1, "{}", out.text());
    let repo = Repository::open(&oracle).unwrap();
    let index = repo.index().unwrap();
    let conflict = index.conflicts().unwrap().next().unwrap().unwrap();
    let picked = repo.find_commit(repo.refname_to_id("refs/heads/feature").unwrap()).unwrap();
    let labels = Labels::for_pick(&picked, 7);
    let rendered = render_conflict(
        &repo,
        conflict.ancestor.as_ref(),
        conflict.our.as_ref(),
        conflict.their.as_ref(),
        &labels,
        Style::Merge,
        Algorithm::Histogram,
    )
    .unwrap()
    .unwrap();
    assert_eq!(String::from_utf8_lossy(&rendered), String::from_utf8_lossy(&std::fs::read(oracle.join("f")).unwrap()));
    // the message file
    let original = String::from_utf8_lossy(picked.message_bytes()).into_owned();
    let message = conflicts_hint(
        &cherry_pick_message(&original, &picked.id().to_string(), true, b'#'),
        &["f".to_string()],
        b'#',
        false,
    );
    assert_eq!(file(&oracle, "MERGE_MSG").unwrap(), message);
    assert_eq!(file(&oracle, "CHERRY_PICK_HEAD").unwrap(), format!("{}\n", picked.id()));
    // diff3: the base label
    git_ok(&oracle, &["cherry-pick", "--abort"]);
    git_ok(&oracle, &["config", "merge.conflictStyle", "diff3"]);
    let out = git_dated_try(&oracle, T0 + 101, &["cherry-pick", "feature"]);
    assert_eq!(out.code, 1, "{}", out.text());
    let repo = Repository::open(&oracle).unwrap();
    let index = repo.index().unwrap();
    let conflict = index.conflicts().unwrap().next().unwrap().unwrap();
    let rendered = render_conflict(
        &repo,
        conflict.ancestor.as_ref(),
        conflict.our.as_ref(),
        conflict.their.as_ref(),
        &labels,
        Style::Diff3,
        Algorithm::Histogram,
    )
    .unwrap()
    .unwrap();
    assert_eq!(String::from_utf8_lossy(&rendered), String::from_utf8_lossy(&std::fs::read(oracle.join("f")).unwrap()));
}

#[test]
fn settings_that_change_the_texts_are_refused_by_name() {
    let sb = Sandbox::new("t5d_settings");
    let d = setup(&sb, "r", "a\nb\nc\n", "a\nM\nc\n", "a\nX\nc\n");
    let repo = Repository::open(&d).unwrap();
    refuse_settings(&repo).expect("the defaults are accepted");
    for (key, value, named) in [
        ("rerere.enabled", "true", "rerere"),
        ("merge.suppressDest", "x*", "suppressDest"),
        ("merge.branchDesc", "true", "branchDesc"),
        ("merge.verifySignatures", "true", "verifySignatures"),
        ("commit.gpgsign", "perhaps", "gpgSign"),
        ("branch.main.mergeoptions", "--no-ff", "mergeOptions"),
        ("merge.conflictStyle", "weird", "conflictStyle"),
    ] {
        git_ok(&d, &["config", key, value]);
        let repo = Repository::open(&d).unwrap();
        let error = refuse_settings(&repo).unwrap_err();
        assert!(error.to_string().to_lowercase().contains(&named.to_lowercase()), "{key}: {error}");
        git_ok(&d, &["config", "--unset", key]);
    }
    // rerere false is fine, an rr-cache folder with no setting is not
    git_ok(&d, &["config", "rerere.enabled", "false"]);
    refuse_settings(&Repository::open(&d).unwrap()).unwrap();
    git_ok(&d, &["config", "--unset", "rerere.enabled"]);
    std::fs::create_dir_all(git_dir(&d).join("rr-cache")).unwrap();
    let error = refuse_settings(&Repository::open(&d).unwrap()).unwrap_err();
    assert!(error.to_string().contains("rerere"), "{error}");
}

/// Found by the generator (merge seed 8303, round 138): a folder moved on one side whose files rename detection does
/// not pair (binary files), a file added to it on the other. Git moves the file into the new folder and reports it.
#[test]
fn a_folder_moved_with_unpaired_files_and_a_file_added_to_it_is_refused() {
    let sb = Sandbox::new("t5d_directory_rename");
    let d = sb.path("r");
    std::fs::create_dir_all(&d).unwrap();
    git_ok(&d, &["init", "-q", "--initial-branch=main"]);
    git_ok(&d, &["config", "user.name", COMMITTER.0]);
    git_ok(&d, &["config", "user.email", COMMITTER.1]);
    std::fs::create_dir_all(d.join("d")).unwrap();
    std::fs::write(d.join("d/one.bin"), (0u8..200).collect::<Vec<u8>>()).unwrap();
    write(&d, "keep", "k\n");
    git_ok(&d, &["add", "."]);
    git_dated_ok(&d, T0, &["commit", "-q", "-m", "base"]);
    git_ok(&d, &["switch", "-q", "-c", "theirs"]);
    write(&d, "d/b.txt", "added\n");
    git_ok(&d, &["add", "."]);
    git_dated_ok(&d, T0 + 10, &["commit", "-q", "-m", "add to d"]);
    git_ok(&d, &["switch", "-q", "main"]);
    git_ok(&d, &["mv", "d", "e"]);
    // the moved file is a little changed, so that only a similarity (not an exact match) pairs it with the old one
    let mut changed: Vec<u8> = (0u8..200).collect();
    changed[..20].fill(7);
    std::fs::write(d.join("e/one.bin"), changed).unwrap();
    git_ok(&d, &["add", "."]);
    git_dated_ok(&d, T0 + 20, &["commit", "-q", "-m", "move d to e"]);
    let oracle = git_try(&d, &["merge-tree", "--write-tree", "--no-messages", "main", "theirs"]);
    assert_eq!(oracle.code, 1, "Git reports a conflict here: {}", oracle.text());
    let repo = Repository::open(&d).unwrap();
    let ours = repo.revparse_single("main").unwrap().id();
    let theirs = repo.revparse_single("theirs").unwrap().id();
    let computed = compute(&repo, ours, theirs).unwrap();
    let refusal = computed.err().expect("refused by name, not merged clean");
    assert_eq!(refusal.reason, "directory rename", "{refusal}");
}
