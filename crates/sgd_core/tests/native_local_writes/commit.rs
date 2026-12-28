//! Commit: the objects, the ref, the reflog and the refusals, against `git commit -m`.

use super::support::*;
use sgd_core::native_write::{CommitRequest, commit};
use sgd_core::{Cancel, Identity};

fn stage_both(pair: &Pair, name: &str, text: &str) {
    pair.both(|d| {
        write(d, name, text);
        git_ok(d, &["add", name]);
    });
}

fn assert_commit_equal(what: &str, pair: &Pair, message: &str, time: i64) {
    let (oracle, native) = commit_pair(pair, message, time);
    assert!(oracle.ok(), "{what}: git failed: {}", oracle.text());
    let outcome = native.unwrap_or_else(|e| panic!("{what}: native commit failed: {e}"));
    assert_eq!(head_id(&pair.git), head_id(&pair.native), "{what}: the commit objects must be identical");
    assert_eq!(outcome.id, head_id(&pair.native));
    assert_same(what, pair);
    assert_eq!(git_ok(&pair.git, &["cat-file", "-p", "HEAD"]), git_ok(&pair.native, &["cat-file", "-p", "HEAD"]));
    assert!(git_try(&pair.native, &["fsck", "--no-dangling"]).ok());
}

#[test]
fn commit_matches_git() {
    let sb = Sandbox::new("commit_basic");
    let pair = Pair::new(&sb);
    stage_both(&pair, "d.txt", "d\n");
    assert_commit_equal("commit", &pair, "add d", T0 + 300);
    assert_eq!(read(&git_dir(&pair.native), "COMMIT_EDITMSG"), "add d\n");
}

#[test]
fn the_first_commit_matches_git() {
    let sb = Sandbox::new("commit_initial");
    let pair = Pair::empty(&sb);
    stage_both(&pair, "a.txt", "a\n");
    assert_commit_equal("initial commit", &pair, "root", T0);
    let log = reflogs(&pair.native);
    assert!(log["logs/refs/heads/main"][0].ends_with("commit (initial): root"), "{log:?}");
}

#[test]
fn messages_are_cleaned_up_like_git() {
    let messages = [
        "subject\n\nbody with trailing space   \n\n\n\nsecond paragraph\n\n\n",
        "\n\n  leading blank lines\n",
        "# kept: a comment line stays with whitespace cleanup\nbody",
        "one\ntwo\nthree",
        "tab\tseparated  \t\n",
    ];
    for (i, message) in messages.iter().enumerate() {
        let sb = Sandbox::new(&format!("commit_message_{i}"));
        let pair = Pair::new(&sb);
        stage_both(&pair, "m.txt", "m\n");
        assert_commit_equal(&format!("message {i}"), &pair, message, T0 + 400 + i as i64);
    }
}

#[test]
fn commit_cleanup_settings_follow_git() {
    for (setting, message) in [
        ("strip", "subject\n# a comment\nbody\n"),
        ("verbatim", "subject  \n\n\n\nbody  "),
        ("whitespace", "subject  \n\n\n\nbody  "),
        ("default", "subject  \n\n\n\nbody  "),
        ("scissors", "subject  \n\n\n\nbody  "),
    ] {
        let sb = Sandbox::new(&format!("commit_cleanup_{setting}"));
        let pair = Pair::new(&sb);
        pair.both(|d| git_ok(d, &["config", "commit.cleanup", setting]));
        stage_both(&pair, "m.txt", "m\n");
        assert_commit_equal(&format!("cleanup {setting}"), &pair, message, T0 + 500);
    }
    // a different comment character is honoured by strip
    let sb = Sandbox::new("commit_cleanup_char");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        git_ok(d, &["config", "commit.cleanup", "strip"]);
        git_ok(d, &["config", "core.commentChar", ";"]);
    });
    stage_both(&pair, "m.txt", "m\n");
    assert_commit_equal("strip with ;", &pair, "subject\n; gone\n# kept\n", T0 + 510);
}

#[test]
fn detached_commit_matches_git() {
    let sb = Sandbox::new("commit_detached");
    let pair = Pair::new(&sb);
    pair.both(|d| git_ok(d, &["switch", "-q", "--detach", "other"]));
    stage_both(&pair, "e.txt", "e\n");
    assert_commit_equal("detached commit", &pair, "on a detached HEAD", T0 + 600);
}

#[test]
fn a_commit_that_concludes_a_merge_matches_git() {
    let sb = Sandbox::new("commit_merge");
    let pair = Pair::new(&sb);
    pair.both(|d| git_ok(d, &["merge", "--no-commit", "--no-ff", "-q", "other"]));
    assert!(pair.git.join(".git/MERGE_HEAD").exists());
    // the oracle's -m replaces the prepared message; so does ours
    assert_commit_equal("merge commit", &pair, "Merge other", T0 + 700);
    assert_eq!(git_ok(&pair.native, &["rev-list", "--parents", "-n1", "HEAD"]).split_whitespace().count(), 3);
    assert!(!git_dir(&pair.native).join("MERGE_HEAD").exists(), "the merge state must be cleared");
    assert!(!git_dir(&pair.native).join("MERGE_MSG").exists());
}

/// Each line of `MERGE_HEAD` is a parent. One that is not a commit's id stops the commit with Git's words; one that Git
/// would resolve (a shortened id, a branch) is refused by name. Neither changes anything, and the merge can still be made.
#[test]
fn a_merge_head_that_is_not_understood_never_costs_a_parent() {
    let sb = Sandbox::new("commit_merge_head");
    let pair = Pair::new(&sb);
    pair.both(|d| git_ok(d, &["merge", "--no-commit", "--no-ff", "-q", "other"]));
    let right = read(&git_dir(&pair.native), "MERGE_HEAD");
    let set = |text: &str| pair.both(|d| std::fs::write(git_dir(d).join("MERGE_HEAD"), text).unwrap());
    let (head, id) = (head_id(&pair.native), right.trim());
    let before = snapshot(&pair.native);

    for wrong in ["not an id".to_string(), format!("{id} and more"), "1".repeat(id.len())] {
        set(&format!("{right}{wrong}\n"));
        let (oracle, native) = commit_pair(&pair, "Merge other", T0 + 710);
        let native = native.expect_err("a line of MERGE_HEAD is no commit").to_string();
        let corrupt = format!("fatal: Corrupt MERGE_HEAD file ({wrong})");
        assert!(!oracle.ok() && oracle.text().contains(&corrupt), "Git: {}", oracle.text());
        assert!(native.contains(&corrupt), "{native}");
        assert_eq!(head_id(&pair.git), head, "Git commits nothing");
        set(&right);
        assert_eq!(snapshot(&pair.native), before, "{wrong}: nothing changed");
    }
    for resolved in [&id[..12], "other", &format!("{id}0")] {
        set(&format!("{resolved}\n"));
        let request = CommitRequest { message: "Merge other".into(), default_identity: None };
        let error = commit(&native(), &pair.location(), &request, &Cancel::new()).expect_err("not a full id");
        assert!(sgd_core::unsupported(&error).is_some_and(|why| why.to_string().contains(resolved)), "{error}");
        set(&right);
        assert_eq!(snapshot(&pair.native), before, "{resolved}: nothing changed");
    }
    // Git resolves a shortened id: the merge has both parents
    set(&format!("{}\n", &id[..12]));
    assert!(git_dated_try(&pair.git, T0 + 720, &["commit", "-q", "-m", "Merge other"]).ok());
    assert_eq!(git_ok(&pair.git, &["rev-parse", "HEAD^2"]).trim(), id);
    set(&right);
    let request = CommitRequest { message: "Merge other".into(), default_identity: None };
    commit(&native_dated(T0 + 720), &pair.location(), &request, &Cancel::new()).expect("the merge is made after all");
    assert_eq!(head_id(&pair.native), head_id(&pair.git));
}

#[test]
fn the_identity_of_the_app_overrides_everything() {
    let sb = Sandbox::new("commit_identity");
    let pair = Pair::new(&sb);
    stage_both(&pair, "i.txt", "i\n");
    let who = [
        ("GIT_AUTHOR_NAME", "Picked Person"),
        ("GIT_AUTHOR_EMAIL", "picked@example.com"),
        ("GIT_COMMITTER_NAME", "Picked Person"),
        ("GIT_COMMITTER_EMAIL", "picked@example.com"),
        ("GIT_AUTHOR_DATE", "1700000900 +0000"),
        ("GIT_COMMITTER_DATE", "1700000900 +0000"),
    ];
    let env: Vec<(String, String)> = who.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    assert!(git_try_env(&pair.git, &env, &["commit", "-q", "-m", "picked"]).ok());
    // the native call gets only the dates through its environment: the identity comes from the request
    let git = native_with(&[("GIT_AUTHOR_DATE", "1700000900 +0000"), ("GIT_COMMITTER_DATE", "1700000900 +0000")]);
    let request = CommitRequest {
        message: "picked".into(),
        default_identity: Some(Identity { name: "Picked Person".into(), email: "picked@example.com".into() }),
    };
    commit(&git, &pair.location(), &request, &Cancel::new()).unwrap();
    assert_eq!(head_id(&pair.git), head_id(&pair.native));
    assert_same("identity from the app", &pair);
}

#[test]
fn author_and_committer_settings_follow_git() {
    let sb = Sandbox::new("commit_author_config");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        git_ok(d, &["config", "author.name", "Configured Author"]);
        git_ok(d, &["config", "author.email", "configured.author@example.com"]);
        git_ok(d, &["config", "committer.name", "Configured Committer"]);
        git_ok(d, &["config", "committer.email", "configured.committer@example.com"]);
    });
    stage_both(&pair, "i.txt", "i\n");
    let oracle = git_try_env(
        &pair.git,
        &[
            ("GIT_AUTHOR_DATE".into(), "1700000950 +0100".into()),
            ("GIT_COMMITTER_DATE".into(), "1700000950 +0100".into()),
        ],
        &["commit", "-q", "-m", "configured"],
    );
    assert!(oracle.ok(), "{}", oracle.text());
    let git = native_with(&[("GIT_AUTHOR_DATE", "1700000950 +0100"), ("GIT_COMMITTER_DATE", "1700000950 +0100")]);
    let request = CommitRequest { message: "configured".into(), default_identity: None };
    commit(&git, &pair.location(), &request, &Cancel::new()).unwrap();
    assert_eq!(head_id(&pair.git), head_id(&pair.native));
    assert_same("author and committer configuration", &pair);
}

#[test]
fn an_unreadable_identity_is_refused_before_anything_is_written() {
    let sb = Sandbox::new("commit_no_identity");
    let pair = Pair::new(&sb);
    for d in [&pair.git, &pair.native] {
        git_ok(d, &["config", "--unset", "user.name"]);
        git_ok(d, &["config", "--unset", "user.email"]);
    }
    stage_both(&pair, "i.txt", "i\n");
    let before = (snapshot(&pair.native), index_bytes(&pair.native), git_files(&pair.native));
    let request = CommitRequest { message: "no one".into(), default_identity: None };
    let error = commit(&native(), &pair.location(), &request, &Cancel::new()).expect_err("no identity");
    assert!(error.to_string().contains("identity unknown"), "{error}");
    assert_eq!((snapshot(&pair.native), index_bytes(&pair.native), git_files(&pair.native)), before);
    assert!(!lock_files(&pair.native).iter().any(|f| f.contains("index")), "{:?}", lock_files(&pair.native));
}

#[test]
fn nothing_to_commit_and_a_blank_message_change_nothing() {
    let sb = Sandbox::new("commit_nothing");
    let pair = Pair::new(&sb);
    let (oracle, native) = commit_pair(&pair, "nothing", T0 + 800);
    assert_eq!(oracle.code, 1, "{}", oracle.text());
    let error = native.expect_err("nothing to commit");
    let git_error = error.downcast_ref::<sgd_core::GitError>().expect("a Git error");
    assert_eq!(git_error.exit_code, 1);
    assert!(git_error.message.contains("nothing to commit"));
    assert_same("nothing to commit", &pair);
    let request = CommitRequest { message: "  \n".into(), default_identity: None };
    let blank = commit(&native_dated(T0), &pair.location(), &request, &Cancel::new()).expect_err("blank");
    assert_eq!(blank.to_string(), "A commit message is required.");
    // an empty message after cleanup is Git's abort
    stage_both(&pair, "x.txt", "x\n");
    let request = CommitRequest { message: "# only a comment\n".into(), default_identity: None };
    pair.both(|d| git_ok(d, &["config", "commit.cleanup", "strip"]));
    let aborted =
        commit(&native_dated(T0), &pair.location(), &request, &Cancel::new()).expect_err("empty after cleanup");
    assert!(aborted.to_string().contains("Aborting commit due to empty commit message"), "{aborted}");
    let oracle = git_dated_try(&pair.git, T0, &["commit", "-q", "-m", "# only a comment\n"]);
    assert_eq!(oracle.code, 1, "{}", oracle.text());
}

#[test]
fn unmerged_files_are_refused_like_git() {
    let sb = Sandbox::new("commit_unmerged");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        git_ok(d, &["switch", "-q", "-c", "left"]);
        write(d, "conflict.txt", "left\n");
        git_ok(d, &["add", "conflict.txt"]);
        git_dated_ok(d, T0 + 900, &["commit", "-q", "-m", "left"]);
        git_ok(d, &["switch", "-q", "main"]);
        write(d, "conflict.txt", "main\n");
        git_ok(d, &["add", "conflict.txt"]);
        git_dated_ok(d, T0 + 901, &["commit", "-q", "-m", "main side"]);
        let merge = git_try(d, &["merge", "left"]);
        assert_eq!(merge.code, 1, "{}", merge.text());
    });
    let (oracle, native) = commit_pair(&pair, "try", T0 + 950);
    assert_eq!(oracle.code, 128, "{}", oracle.text());
    let error = native.expect_err("unmerged");
    let git_error = error.downcast_ref::<sgd_core::GitError>().expect("a Git error");
    assert_eq!(git_error.exit_code, 128);
    assert!(git_error.message.contains("unmerged"));
    assert_same("unmerged commit", &pair);
}

#[test]
fn unsupported_settings_are_refused_naming_the_setting_and_nothing_changes() {
    let cases: [(&str, &str, &str); 3] = [
        ("commit.gpgSign", "perhaps", "commit.gpgSign"),
        ("i18n.commitEncoding", "ISO-8859-1", "i18n.commitEncoding"),
        ("user.signingKey", "", ""),
    ];
    for (i, (key, value, named)) in cases.iter().enumerate() {
        let sb = Sandbox::new(&format!("commit_refused_{i}"));
        let pair = Pair::new(&sb);
        stage_both(&pair, "r.txt", "r\n");
        git_ok(&pair.native, &["config", key, value]);
        let before = (snapshot(&pair.native), index_bytes(&pair.native), git_files(&pair.native));
        let request = CommitRequest { message: "refused".into(), default_identity: None };
        let result = commit(&native_dated(T0 + 1000), &pair.location(), &request, &Cancel::new());
        if named.is_empty() {
            // a signing key alone does not sign: the commit is made
            result.expect("user.signingKey without gpgSign is not a refusal");
            continue;
        }
        let error = result.expect_err(key);
        let unsupported = sgd_core::unsupported(&error).unwrap_or_else(|| panic!("{key}: not Unsupported: {error}"));
        assert!(unsupported.requirement.contains(named), "{key}: {}", unsupported.requirement);
        assert_eq!((snapshot(&pair.native), index_bytes(&pair.native), git_files(&pair.native)), before, "{key}");
        evidence("commit refusal", format!("{key}={value}: {error}"));
    }
}

#[test]
fn a_rebase_or_cherry_pick_in_progress_is_refused() {
    let sb = Sandbox::new("commit_state");
    let pair = Pair::new(&sb);
    stage_both(&pair, "s.txt", "s\n");
    let sha = git_ok(&pair.native, &["rev-parse", "HEAD"]).trim().to_string();
    // (a cherry-pick of several commits that stopped on one is committed like a single one: see t5d_pick)
    write(&git_dir(&pair.native), "REVERT_HEAD", &format!("{sha}\n"));
    std::fs::create_dir_all(git_dir(&pair.native).join("sequencer")).unwrap();
    write(&git_dir(&pair.native).join("sequencer"), "todo", "revert 0123456 later\n");
    let before = snapshot(&pair.native);
    let request = CommitRequest { message: "x".into(), default_identity: None };
    let error = commit(&native_dated(T0), &pair.location(), &request, &Cancel::new()).expect_err("cherry-pick");
    assert!(sgd_core::unsupported(&error).is_some(), "{error}");
    assert_eq!(snapshot(&pair.native), before);
}

#[test]
fn a_cancelled_commit_leaves_nothing() {
    let sb = Sandbox::new("commit_cancelled");
    let pair = Pair::new(&sb);
    stage_both(&pair, "c2.txt", "c2\n");
    let before = (snapshot(&pair.native), index_bytes(&pair.native), git_files(&pair.native));
    let cancel = Cancel::new();
    cancel.cancel();
    let request = CommitRequest { message: "never".into(), default_identity: None };
    let error = commit(&native_dated(T0), &pair.location(), &request, &cancel).expect_err("cancelled");
    assert!(sgd_core::is_cancelled(&error), "{error}");
    assert_eq!((snapshot(&pair.native), index_bytes(&pair.native), git_files(&pair.native)), before);
}

#[test]
fn dates_in_the_environment_are_read_in_git_forms() {
    // a date without a zone gets the local zone's offset from Git: declined here, never guessed
    let sb = Sandbox::new("commit_dates_no_zone");
    let pair = Pair::new(&sb);
    stage_both(&pair, "z.txt", "z\n");
    let before = snapshot(&pair.native);
    let git = native_with(&[("GIT_AUTHOR_DATE", "@1700001100"), ("GIT_COMMITTER_DATE", "@1700001100")]);
    let request = CommitRequest { message: "zoneless".into(), default_identity: None };
    let error = commit(&git, &pair.location(), &request, &Cancel::new()).expect_err("no zone");
    assert!(sgd_core::unsupported(&error).is_some(), "{error}");
    assert_eq!(snapshot(&pair.native), before);
    for (i, date) in ["1700001000 +0200", "@1700001100 +0000", "2023-11-14T22:30:00+01:00", "2023-11-14 22:31:00Z"]
        .iter()
        .enumerate()
    {
        let sb = Sandbox::new(&format!("commit_dates_{i}"));
        let pair = Pair::new(&sb);
        stage_both(&pair, "d.txt", "d\n");
        let env: Vec<(String, String)> = dated(T0)
            .into_iter()
            .map(|(k, v)| if k.ends_with("_DATE") { (k, date.to_string()) } else { (k, v) })
            .collect();
        let oracle = git_try_env(&pair.git, &env, &["commit", "-q", "-m", "dated"]);
        assert!(oracle.ok(), "{date}: {}", oracle.text());
        let refs: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let request = CommitRequest { message: "dated".into(), default_identity: None };
        let outcome = commit(&native_with(&refs), &pair.location(), &request, &Cancel::new())
            .unwrap_or_else(|e| panic!("{date}: {e}"));
        assert_eq!(head_id(&pair.git), outcome.id, "{date}");
    }
}

/// With nothing staged `git commit` lists what it sees (new files, changes not staged) and ends with the sentence for that
/// case; the engine says the same, word for word.
#[test]
fn nothing_staged_lists_what_git_lists() {
    let sb = Sandbox::new("commit_nothing_staged");
    let pair = Pair::new(&sb);
    let check = |what: &str| {
        let (oracle, native) = commit_pair(&pair, "nothing", T0 + 810);
        assert_eq!(oracle.code, 1, "{what}: {}", oracle.text());
        let error = native.expect_err("nothing to commit");
        let git_error = error.downcast_ref::<sgd_core::GitError>().expect("a Git error");
        assert_eq!(git_error.exit_code, 1, "{what}");
        assert_eq!(git_error.message.trim_end(), oracle.stdout.trim_end().replace("\r\n", "\n"), "{what}");
        assert_same(what, &pair);
    };
    pair.both(|d| {
        write(d, "u.txt", "untracked\n");
        write(d, "dd/q.txt", "in a folder\n");
    });
    check("untracked files only");
    pair.both(|d| write(d, "tracked.txt", "tracked\n"));
    pair.both(|d| {
        git_ok(d, &["add", "tracked.txt"]);
        git_dated_ok(d, T0 + 805, &["commit", "-q", "-m", "tracked"]);
    });
    pair.both(|d| write(d, "tracked.txt", "tracked, edited\n"));
    check("a modified file and untracked files");
    pair.both(|d| {
        std::fs::remove_file(d.join("u.txt")).unwrap();
        std::fs::remove_dir_all(d.join("dd")).unwrap();
    });
    check("a modified file only");
    pair.both(|d| std::fs::remove_file(d.join("tracked.txt")).unwrap());
    check("a deleted file");
}

/// White space, comments and the scissors line, in every mode: the commit and `COMMIT_EDITMSG` are Git's. A vertical tab
/// or a form feed is no white space here, the comment text can have several bytes, and a scissors line cuts nothing off
/// a message that is not edited.
#[test]
fn the_message_is_recorded_as_git_records_it() {
    let messages = [
        "one\n\u{b}\ntwo\u{c}\n\n\n\u{c}\nthree \t\r\n",
        "after\n\n\u{b}\n \u{c} \n",
        "subject\n\n# hash\n\n; semicolon\n\n\u{a7} paragraph\n // indented\n\n// slashes\n/ one\nend",
        "subject\n# ------------------------ >8 ------------------------\nbelow\n",
        "subject\n\u{a7} ------------------------ >8 ------------------------\nbelow\n",
    ];
    for (c, comment) in ["", "\u{a7}", "//", "x y", ";"].iter().enumerate() {
        for cleanup in ["default", "whitespace", "strip", "verbatim", "scissors"] {
            let sb = Sandbox::new(&format!("commit_recorded_{cleanup}_{c}"));
            let pair = Pair::new(&sb);
            pair.both(|d| {
                git_ok(d, &["config", "commit.cleanup", cleanup]);
                if !comment.is_empty() {
                    git_ok(d, &["config", "core.commentString", comment]);
                }
            });
            for (i, message) in messages.iter().enumerate() {
                let what = format!("{cleanup}, comment {comment:?}, message {i}");
                stage_both(&pair, "m.txt", &format!("{i}\n"));
                assert_commit_equal(&what, &pair, message, T0 + 500 + i as i64);
                let left = |d: &std::path::Path| read(&git_dir(d), "COMMIT_EDITMSG");
                assert_eq!(left(&pair.native), left(&pair.git), "{what}: the file Git leaves");
            }
        }
    }
}

/// With `strip` a message of comments only is empty, whatever the comment text is; one of a form feed only is judged as
/// Git judges it.
#[test]
fn a_message_with_nothing_left_is_refused_where_git_refuses_it() {
    for (i, (comment, message)) in
        [("//", "// only\n//\n"), ("\u{a7}", "\u{a7} only\n"), ("//", "\u{c}\n"), ("//", "\u{b}\n \n")]
            .iter()
            .enumerate()
    {
        let sb = Sandbox::new(&format!("commit_nothing_left_{i}"));
        let pair = Pair::new(&sb);
        pair.both(|d| {
            git_ok(d, &["config", "commit.cleanup", "strip"]);
            git_ok(d, &["config", "core.commentString", comment]);
        });
        stage_both(&pair, "m.txt", "m\n");
        let (oracle, native) = commit_pair(&pair, message, T0 + 520);
        assert_eq!(oracle.ok(), native.is_ok(), "{message:?}: git {}, native {native:?}", oracle.text());
        // (the commit; the reflog has a subject that begins with a form feed without it, unlike Git's)
        assert_eq!(head_id(&pair.git), head_id(&pair.native), "{message:?}");
    }
}

/// Git writes the message to `COMMIT_EDITMSG` after its whitespace cleanup (and before the hooks), not as it was given;
/// with `verbatim` it is as given.
#[test]
fn the_message_file_holds_the_cleaned_message_like_git_does() {
    let messages = [
        "subject   \n\n\n\nbody with trailing space   \n\n\n",
        "\n\n  leading blank lines\n",
        "# a comment line stays in the file\nbody  ",
        "one\ntwo\nthree",
        "tab\tseparated  \t\n",
    ];
    for cleanup in ["default", "strip", "verbatim", "scissors"] {
        for (i, message) in messages.iter().enumerate() {
            let sb = Sandbox::new(&format!("commit_editmsg_{cleanup}_{i}"));
            let pair = Pair::new(&sb);
            pair.both(|d| {
                git_ok(d, &["config", "commit.cleanup", cleanup]);
            });
            stage_both(&pair, "m.txt", "m\n");
            let (oracle, native) = commit_pair(&pair, message, T0 + 500 + i as i64);
            assert!(oracle.ok(), "{cleanup} {i}: {}", oracle.text());
            native.unwrap_or_else(|e| panic!("{cleanup} {i}: {e}"));
            assert_eq!(
                read(&git_dir(&pair.native), "COMMIT_EDITMSG"),
                read(&git_dir(&pair.git), "COMMIT_EDITMSG"),
                "cleanup {cleanup}, message {i}: the file Git leaves"
            );
        }
    }
}

/// The refusal of a commit that changes nothing names where HEAD is as Git does: "HEAD detached at <name>" while it is
/// where the last checkout put it (an abbreviated id, a tag, a branch), "HEAD detached from <name>" once it moved.
#[test]
fn a_refusal_on_a_detached_head_names_it_like_git_does() {
    let cases: [(&str, &[&str]); 6] = [
        ("id", &["switch", "-q", "--detach", "HEAD"]),
        ("tag", &["checkout", "-q", "v1"]),
        ("branch", &["checkout", "-q", "--detach", "side"]),
        ("remote", &["checkout", "-q", "--detach", "origin/main"]),
        ("moved", &["checkout", "-q", "v1"]),
        // a symbolic reference (`origin` is `refs/remotes/origin/HEAD`): Git names the one it leads to, origin/main
        ("symbolic", &["checkout", "-q", "origin"]),
    ];
    for (name, checkout) in cases {
        let sb = Sandbox::new(&format!("commit_detached_{name}"));
        let pair = Pair::new(&sb);
        pair.both(|d| {
            git_ok(d, &["tag", "v1"]);
            git_ok(d, &["branch", "side"]);
            git_ok(d, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
            if name == "symbolic" {
                git_ok(d, &["symbolic-ref", "refs/remotes/origin/HEAD", "refs/remotes/origin/main"]);
            }
            git_ok(d, checkout);
            if name == "moved" {
                git_dated_ok(d, T0 + 700, &["commit", "-q", "--allow-empty", "-m", "moved on"]);
            }
        });
        let oracle = git_dated_try(&pair.git, T0 + 800, &["commit", "-q", "-m", "nothing"]);
        let native = commit(
            &native_dated(T0 + 800),
            &pair.location(),
            &CommitRequest { message: "nothing".into(), default_identity: None },
            &Cancel::new(),
        )
        .expect_err("nothing to commit");
        let git_first = oracle.text().lines().find(|l| l.contains("HEAD detached")).unwrap_or_default().to_string();
        let native_text = format!("{native}");
        let native_first = native_text.lines().find(|l| l.contains("HEAD detached")).unwrap_or_default();
        assert!(!git_first.is_empty(), "{name}: Git says {}", oracle.text());
        assert_eq!(native_first.trim(), git_first.trim().trim_start_matches("exit 1:").trim(), "{name}");
    }
}
