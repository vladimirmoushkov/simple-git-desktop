//! T5d: `Git::merge_branch` in native mode against the command line (`git merge --ff --no-edit`), both through the
//! public call on two copies of one history: the answer (its text and exit code), the refs, the index with its stages,
//! the files, the reflogs, the state files and the commit's bytes must be the same.

use super::support::*;
use sgd_core::{Cancel, Git};
use std::path::Path;

fn oracle(time: i64) -> Git {
    let mut variables = base_variables();
    variables.extend(dated(time));
    let git = Git::with_environment(super::common::git_executable(), variables);
    git.locations().confirmed();
    git
}

const STATE: [&str; 8] = [
    "ORIG_HEAD",
    "MERGE_HEAD",
    "MERGE_MODE",
    "MERGE_MSG",
    "AUTO_MERGE",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
    "SQUASH_MSG",
];

fn state_files(dir: &Path) -> String {
    let mut out = String::new();
    for name in STATE {
        if let Ok(text) = std::fs::read(git_dir(dir).join(name)) {
            out.push_str(&format!("[{name}] {}\n", String::from_utf8_lossy(&text)));
        }
    }
    out
}

fn head_commit_text(dir: &Path) -> String {
    git_ok(dir, &["cat-file", "-p", "HEAD"])
}

fn tip(dir: &Path) -> String {
    head_id(dir)
}

/// Runs the merge of `source` into `main` in both copies.
fn merge_both(pair: &Pair, source: &str, time: i64) -> (anyhow::Result<()>, anyhow::Result<()>) {
    let (git_tip, native_tip) = (tip(&pair.git), tip(&pair.native));
    let cancel = Cancel::new();
    let oracle_result = oracle(time).merge_branch(&location(&pair.git), "main", &git_tip, source, None, &cancel);
    let native_result = native_dated(time).merge_branch(&pair.location(), "main", &native_tip, source, None, &cancel);
    (oracle_result, native_result)
}

fn same_text(what: &str, pair: &Pair, oracle: &anyhow::Result<()>, native: &anyhow::Result<()>) {
    match (oracle, native) {
        (Ok(()), Ok(())) => {}
        (Err(a), Err(b)) => assert_eq!(a.to_string(), b.to_string(), "{what}: the refusals differ"),
        (a, b) => panic!("{what}: git {a:?}, native {b:?}"),
    }
    assert_eq!(head_commit_text(&pair.git), head_commit_text(&pair.native), "{what}: the commit differs");
    assert_same(what, pair);
    // the tree of the AUTO_MERGE a merge leaves when it is refused for local changes is not Git's (see `land_changes`):
    // only that it is there is compared
    let hide_tree = |text: String| {
        text.lines()
            .map(|l| if l.starts_with("[AUTO_MERGE]") { "[AUTO_MERGE]" } else { l })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let refused_for_changes = matches!(oracle, Err(e) if e.to_string().contains("Your local changes"));
    let (git_state, native_state) = (state_files(&pair.git), state_files(&pair.native));
    if refused_for_changes {
        assert_eq!(hide_tree(git_state), hide_tree(native_state), "{what}: the state files differ");
    } else {
        assert_eq!(git_state, native_state, "{what}: the state files differ");
    }
    assert_eq!(head_commit_text(&pair.git), head_commit_text(&pair.native), "{what}: the commit differs");
    assert!(lock_files(&pair.native).is_empty(), "{what}: lock files left: {:?}", lock_files(&pair.native));
}

/// Both copies: `a.txt` of eight lines, `b.txt`, a `side` branch and `main` that went on.
fn history(sb: &Sandbox, side: impl Fn(&Path), main: impl Fn(&Path)) -> Pair {
    let pair = Pair::empty(sb);
    pair.both(|d| {
        let lines: String = (1..=8).map(|n| format!("line {n}\n")).collect();
        write(d, "a.txt", &lines);
        write(d, "b.txt", "b\n");
        git_ok(d, &["add", "."]);
        git_dated_ok(d, T0, &["commit", "-q", "-m", "base"]);
        git_ok(d, &["switch", "-q", "-c", "side"]);
        side(d);
        git_ok(d, &["switch", "-q", "main"]);
        main(d);
    });
    pair
}

fn commit_all(d: &Path, time: i64, message: &str) {
    git_ok(d, &["add", "-A"]);
    git_dated_ok(d, time, &["commit", "-q", "-m", message]);
}

fn replace_line(d: &Path, name: &str, from: &str, to: &str) {
    let text = read(d, name).replace(from, to);
    write(d, name, &text);
}

#[test]
fn a_fast_forward_up_to_date_and_a_clean_merge_are_git_s() {
    for (name, side_only, main_edits) in
        [("fast_forward", true, false), ("clean_merge", true, true), ("already_up_to_date", false, true)]
    {
        let sb = Sandbox::new(&format!("t5dm_{name}"));
        let pair = history(
            &sb,
            |d| {
                if side_only {
                    write(d, "c.txt", "c\n");
                    replace_line(d, "a.txt", "line 2", "line two");
                    commit_all(d, T0 + 100, "side work\n\nwith a body");
                }
            },
            |d| {
                if main_edits {
                    write(d, "b.txt", "b changed on main\n");
                    commit_all(d, T0 + 200, "main work");
                }
            },
        );
        let (o, n) = merge_both(&pair, "side", T0 + 300);
        same_text(name, &pair, &o, &n);
        assert!(o.is_ok(), "{o:?}");
    }
}

#[test]
fn conflicts_stop_the_merge_like_gits() {
    for (name, side, main) in [
        ("content", ("a.txt", "line 2", "side two"), ("a.txt", "line 2", "main two")),
        ("two_files", ("a.txt", "line 3", "side three"), ("a.txt", "line 3", "main three")),
    ] {
        let sb = Sandbox::new(&format!("t5dm_conflict_{name}"));
        let pair = history(
            &sb,
            |d| {
                replace_line(d, side.0, side.1, side.2);
                if name == "two_files" {
                    write(d, "b.txt", "b from side\n");
                    write(d, "n.txt", "new on side\n");
                }
                commit_all(d, T0 + 100, "side work");
            },
            |d| {
                replace_line(d, main.0, main.1, main.2);
                if name == "two_files" {
                    write(d, "b.txt", "b from main\n");
                    write(d, "n.txt", "new on main\n");
                }
                commit_all(d, T0 + 200, "main work");
            },
        );
        let (o, n) = merge_both(&pair, "side", T0 + 300);
        assert!(o.is_err(), "{name}: git must stop on the conflicts");
        same_text(name, &pair, &o, &n);
    }
}

/// The list of conflicts in `MERGE_MSG` is written with the comment setting Git reads last.
#[test]
fn a_stopped_merge_uses_the_comment_setting_that_was_set_last() {
    for (name, first, second) in [
        ("string_then_char", ("core.commentString", ";"), ("core.commentChar", "%")),
        ("char_then_string", ("core.commentChar", ";"), ("core.commentString", "%")),
    ] {
        let sb = Sandbox::new(&format!("t5dm_comment_{name}"));
        let pair = history(
            &sb,
            |d| {
                replace_line(d, "a.txt", "line 2", "side two");
                commit_all(d, T0 + 100, "side work");
            },
            |d| {
                replace_line(d, "a.txt", "line 2", "main two");
                commit_all(d, T0 + 200, "main work");
            },
        );
        pair.both(|d| {
            git_ok(d, &["config", first.0, first.1]);
            git_ok(d, &["config", second.0, second.1]);
        });
        let (o, n) = merge_both(&pair, "side", T0 + 300);
        assert!(o.is_err(), "{name}: git must stop on the conflicts");
        same_text(name, &pair, &o, &n);
    }
}

#[test]
fn modify_delete_and_add_add_conflicts_are_git_s() {
    for (name, side_deletes) in [("main_deletes", false), ("side_deletes", true)] {
        let sb = Sandbox::new(&format!("t5dm_moddel_{name}"));
        let pair = history(
            &sb,
            |d| {
                if side_deletes {
                    git_ok(d, &["rm", "-q", "b.txt"]);
                } else {
                    write(d, "b.txt", "b edited on side\n");
                }
                commit_all(d, T0 + 100, "side work");
            },
            |d| {
                if side_deletes {
                    write(d, "b.txt", "b edited on main\n");
                } else {
                    git_ok(d, &["rm", "-q", "b.txt"]);
                }
                commit_all(d, T0 + 200, "main work");
            },
        );
        let (o, n) = merge_both(&pair, "side", T0 + 300);
        assert!(o.is_err(), "{name}: git must stop");
        same_text(name, &pair, &o, &n);
    }
}

/// What stops a merge before it starts: the words and the exit code are Git's, and nothing changes.
#[test]
fn what_stops_a_merge_is_said_in_gits_words() {
    for (name, ff) in [("true_merge", false), ("fast_forward", true)] {
        for (case, prepare) in [
            ("dirty_overlap", 0),
            ("staged_overlap", 1),
            ("staged_unrelated", 2),
            ("untracked_in_the_way", 3),
            ("dirty_unrelated_is_fine", 4),
        ] {
            let sb = Sandbox::new(&format!("t5dm_stop_{name}_{case}"));
            let pair = history(
                &sb,
                |d| {
                    write(d, "c.txt", "c from side\n");
                    replace_line(d, "a.txt", "line 5", "side five");
                    commit_all(d, T0 + 100, "side work");
                },
                |d| {
                    if !ff {
                        write(d, "b.txt", "b on main\n");
                        commit_all(d, T0 + 200, "main work");
                    }
                },
            );
            pair.both(|d| match prepare {
                0 => replace_line(d, "a.txt", "line 1", "dirty one"),
                1 => {
                    replace_line(d, "a.txt", "line 1", "staged one");
                    git_ok(d, &["add", "a.txt"]);
                }
                2 => {
                    write(d, "q.txt", "q\n");
                    git_ok(d, &["add", "q.txt"]);
                }
                3 => write(d, "c.txt", "untracked c\n"),
                _ => replace_line(d, "b.txt", "b", "b dirty"),
            });
            let (o, n) = merge_both(&pair, "side", T0 + 300);
            same_text(&format!("{name} {case}"), &pair, &o, &n);
        }
    }
}

#[test]
fn a_missing_branch_unrelated_histories_and_a_moved_head_are_refused_like_git() {
    let sb = Sandbox::new("t5dm_refusals");
    let pair = history(
        &sb,
        |d| {
            write(d, "c.txt", "c\n");
            commit_all(d, T0 + 100, "side work");
        },
        |d| {
            write(d, "b.txt", "b on main\n");
            commit_all(d, T0 + 200, "main work");
            git_ok(d, &["switch", "-q", "--orphan", "island"]);
            write(d, "z.txt", "z\n");
            git_ok(d, &["add", "z.txt"]);
            git_dated_ok(d, T0 + 250, &["commit", "-q", "-m", "island"]);
            git_ok(d, &["switch", "-q", "main"]);
        },
    );
    for source in ["nope", "island"] {
        let (o, n) = merge_both(&pair, source, T0 + 300);
        assert!(o.is_err());
        same_text(source, &pair, &o, &n);
    }
    // a head that is not the one the caller saw
    let cancel = Cancel::new();
    let stale = &"0123456789".repeat(7)[..crate::common::id_digits()];
    let o = oracle(T0 + 300).merge_branch(&location(&pair.git), "main", stale, "side", None, &cancel).unwrap_err();
    let n = native_dated(T0 + 300).merge_branch(&pair.location(), "main", stale, "side", None, &cancel).unwrap_err();
    assert_eq!(o.to_string(), n.to_string());
    assert_same("moved head", &pair);
}

#[test]
fn the_hooks_a_merge_runs_are_gits_and_in_its_order() {
    for (name, ff) in [("true_merge", false), ("fast_forward", true), ("conflict", false)] {
        let sb = Sandbox::new(&format!("t5dm_hooks_{name}"));
        let pair = history(
            &sb,
            |d| {
                write(d, "c.txt", "c\n");
                replace_line(d, "a.txt", "line 2", "side two");
                commit_all(d, T0 + 100, "side work");
            },
            |d| {
                if !ff {
                    write(d, "b.txt", "b on main\n");
                    if name == "conflict" {
                        replace_line(d, "a.txt", "line 2", "main two");
                    }
                    commit_all(d, T0 + 200, "main work");
                }
            },
        );
        pair.both(|d| {
            let folder = git_dir(d).join("hooks");
            std::fs::create_dir_all(&folder).unwrap();
            for hook in [
                "pre-merge-commit",
                "prepare-commit-msg",
                "commit-msg",
                "post-merge",
                "post-index-change",
                "pre-commit",
                "post-commit",
                "post-checkout",
            ] {
                let body = format!(
                    "#!/bin/sh\necho \"== {hook} $* [$(ls .git | grep -E '^(MERGE_HEAD|MERGE_MODE|MERGE_MSG|ORIG_HEAD|AUTO_MERGE)$' | tr '\\n' ' ')] $(head -1 .git/MERGE_MSG 2>/dev/null)\" >> .git/hooklog\n"
                );
                crate::common::write_hook(folder.join(hook), body).unwrap();
            }
        });
        let (o, n) = merge_both(&pair, "side", T0 + 300);
        same_text(name, &pair, &o, &n);
        // Git also refreshes the stat data of the index first and tells `post-index-change 0 0` when that rewrote it,
        // which depends on the clock and which the engine does not do (the index it leaves is what Git's would hold)
        let log = |d: &Path| {
            read(&git_dir(d), "hooklog")
                .lines()
                .filter(|line| !line.starts_with("== post-index-change 0 0"))
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert_eq!(log(&pair.git), log(&pair.native), "{name}: the hooks differ");
    }
}

// ------------------------------------------------------------------------------- the review of T5d (M1, L1, L2)

fn clean_merge_history(sb: &Sandbox) -> Pair {
    history(
        sb,
        |d| {
            write(d, "c.txt", "c\n");
            commit_all(d, T0 + 100, "side work");
        },
        |d| {
            write(d, "b.txt", "b on main\n");
            commit_all(d, T0 + 200, "main work");
        },
    )
}

fn install_hook(pair: &Pair, name: &str, body: &str) {
    pair.both(|d| {
        let folder = git_dir(d).join("hooks");
        std::fs::create_dir_all(&folder).unwrap();
        crate::common::write_hook(folder.join(name), format!("#!/bin/sh\n{body}\n")).unwrap();
    });
}

#[test]
fn a_hook_or_an_empty_message_that_stops_a_merge_leaves_it_in_progress_like_git() {
    for (name, hook, body) in [
        (
            "pre_merge_commit",
            "pre-merge-commit",
            "echo \"[$(ls .git | grep -E '^(MERGE_HEAD|MERGE_MSG|AUTO_MERGE)$' | tr '\\n' ' ')]\"\necho 'not now'\nexit 1",
        ),
        ("prepare_commit_msg", "prepare-commit-msg", "echo '# edited by the hook' >> \"$1\"\necho 'no pcm'\nexit 1"),
        ("commit_msg", "commit-msg", "echo '# edited by the hook' >> \"$1\"\necho 'no commit-msg' >&2\nexit 3"),
        ("empty_message", "commit-msg", ": > \"$1\""),
        ("quiet_failure", "commit-msg", "exit 1"),
    ] {
        let sb = Sandbox::new(&format!("t5dm_m1_{name}"));
        let pair = clean_merge_history(&sb);
        install_hook(&pair, hook, body);
        let (o, n) = merge_both(&pair, "side", T0 + 300);
        assert!(o.is_err(), "{name}: git must stop: {o:?}");
        same_text(name, &pair, &o, &n);
        for d in [&pair.git, &pair.native] {
            for kept in ["MERGE_HEAD", "MERGE_MODE", "MERGE_MSG", "AUTO_MERGE"] {
                assert!(git_dir(d).join(kept).exists(), "{name}: {kept} must stay");
            }
        }
        // the commit the person makes next has both parents (git's own commit, in both copies)
        pair.both(|d| {
            let out = git_dated_try(d, T0 + 400, &["-c", "core.hooksPath=/nonexistent", "commit", "-q", "--no-edit"]);
            assert!(out.ok(), "{name}: {}", out.text());
            assert_eq!(git_ok(d, &["rev-list", "--parents", "-n1", "HEAD"]).split_whitespace().count(), 3);
        });
        assert_eq!(head_id(&pair.git), head_id(&pair.native), "{name}: the commits differ");
    }
}

#[test]
fn the_message_a_hook_is_handed_is_gits_bytes_and_what_it_leaves_is_cleaned_as_the_setting_says() {
    // the file has no last line feed when the hooks read it; what they add is cleaned like Git cleans it
    let sb = Sandbox::new("t5dm_l1_bytes");
    let pair = clean_merge_history(&sb);
    install_hook(
        &pair,
        "prepare-commit-msg",
        "od -c \"$1\" | tail -3 >> .git/hooklog\nprintf 'extra line\\n' >> \"$1\"",
    );
    let (o, n) = merge_both(&pair, "side", T0 + 300);
    assert!(o.is_ok(), "{o:?}");
    same_text("hook bytes", &pair, &o, &n);
    assert_eq!(read(&git_dir(&pair.git), "hooklog"), read(&git_dir(&pair.native), "hooklog"), "the file a hook reads");

    for value in ["strip", "scissors", "verbatim", "whitespace"] {
        for (what, body) in [
            ("left", "od -c \"$1\" >> .git/hooklog"),
            (
                "added",
                "printf '\\n\\n# comment  \\n# ------------------------ >8 ------------------------\\nextra line   \\n\\n\\n' >> \"$1\"",
            ),
        ] {
            let sb = Sandbox::new(&format!("t5dm_l1_cleanup_{value}_{what}"));
            let pair = clean_merge_history(&sb);
            pair.both(|d| git_ok(d, &["config", "commit.cleanup", value]));
            install_hook(&pair, "commit-msg", body);
            let (o, n) = merge_both(&pair, "side", T0 + 300);
            assert!(o.is_ok(), "{value}: {o:?}");
            same_text(&format!("{value}, {what}"), &pair, &o, &n);
            if what == "left" {
                let logs = [&pair.git, &pair.native].map(|d| read(&git_dir(d), "hooklog"));
                assert_eq!(logs[0], logs[1], "{value}: the file a hook reads");
            }
        }
    }
}

/// With `scissors` the list of conflicts stands below the line that a commit cuts at. What the message box offers of it, given
/// back as it is, is what Git's editor would have left.
#[test]
fn a_stopped_merge_with_scissors_is_committed_as_by_gits_editor() {
    for comment in ["#", ";"] {
        let sb = Sandbox::new(&format!("t5dm_scissors_{}", comment == ";"));
        let edit = |d: &Path, time: i64, text: &str| {
            replace_line(d, "a.txt", "line 2", text);
            commit_all(d, time, text);
        };
        let pair = history(&sb, |d| edit(d, T0 + 100, "side two"), |d| edit(d, T0 + 200, "main two"));
        pair.both(|d| {
            git_ok(d, &["config", "commit.cleanup", "scissors"]);
            git_ok(d, &["config", "core.commentChar", comment]);
        });
        let (o, n) = merge_both(&pair, "side", T0 + 300);
        assert!(o.is_err(), "git must stop on the conflicts");
        same_text(comment, &pair, &o, &n);
        assert!(read(&git_dir(&pair.native), "MERGE_MSG").contains(">8 ---"));
        pair.both(|d| {
            write(d, "a.txt", "both\n");
            git_ok(d, &["add", "a.txt"]);
        });
        let out = git_dated_try(&pair.git, T0 + 400, &["-c", "core.editor=true", "commit", "-q"]);
        assert!(out.ok(), "{}", out.text());
        let git = native_dated(T0 + 400);
        let offered = git.read_merge_message(&pair.location()).unwrap().unwrap();
        assert_eq!(offered, "Merge branch 'side'");
        git.commit(&pair.location(), &offered, None, None, &Cancel::new()).unwrap();
        same_text("committed", &pair, &Ok(()), &Ok(()));
    }
}

#[test]
fn a_merge_refused_for_local_changes_leaves_auto_merge_like_git_and_an_untracked_file_leaves_none() {
    for (name, prepare) in [("unstaged", 0), ("staged", 1), ("untracked", 2)] {
        let sb = Sandbox::new(&format!("t5dm_l2_{name}"));
        let pair = history(
            &sb,
            |d| {
                write(d, "c.txt", "c\n");
                replace_line(d, "a.txt", "line 2", "side two");
                commit_all(d, T0 + 100, "side work");
            },
            |d| {
                write(d, "b.txt", "b on main\n");
                commit_all(d, T0 + 200, "main work");
            },
        );
        pair.both(|d| match prepare {
            0 => write(d, "a.txt", "my own a\n"),
            1 => {
                write(d, "a.txt", "my own a\n");
                git_ok(d, &["add", "a.txt"]);
            }
            _ => write(d, "c.txt", "mine\n"),
        });
        let (o, n) = merge_both(&pair, "side", T0 + 300);
        assert!(o.is_err(), "{name}: git must refuse: {o:?}");
        same_text(name, &pair, &o, &n);
    }
}

// ---------------------------------------------------------------------------------------- the recheck of T5d (N5)

/// Git's own answer depends on time: when the writes of its merge were 3 to 30 ms late, it left `AUTO_MERGE` in 3 of 75 merges
/// of the case "f text, changed o, staged", and in none of 890 others. So its usual answers are written down here, and Git is
/// asked again when it gives another one; ours has to be the usual one every time.
#[test]
fn a_file_committed_with_crlf_under_a_text_rule_leaves_no_auto_merge_when_it_stops_the_merge() {
    const TRIES: usize = 6;
    // (the rules that take the line ends of `f` as they are)
    for (rule, leaves_f) in
        [("f text", false), ("* text", false), ("f eol=crlf", false), ("f text=auto", true), ("g text", true)]
    {
        for (own, staged) in [("nothing", false), ("f", false), ("k", false), ("o", false), ("o", true)] {
            let in_the_way = matches!(own, "f" | "o");
            let usual = (leaves_f && !in_the_way, leaves_f && in_the_way);
            let what = format!("{rule}, changed {own}, staged {staged}: (merged, AUTO_MERGE is there)");
            let as_usual = (0..TRIES).any(|_| {
                let (git, ours) = merge_with_crlf(rule, own, staged);
                assert_eq!(ours, usual, "{what}");
                git == usual
            });
            assert!(as_usual, "{what}: Git never gave the answer {usual:?} in {TRIES} merges");
        }
    }
}

/// A merge of a change to `f`, which is committed with CRLF, under the attributes `rule` and with `own` changed: whether it was
/// made and whether `AUTO_MERGE` is there after it, for Git and for us.
fn merge_with_crlf(rule: &str, own: &str, staged: bool) -> ((bool, bool), (bool, bool)) {
    let sb = Sandbox::new("t5d_merge_crlf_text");
    let pair = Pair::empty(&sb);
    pair.both(|d| {
        for (name, text) in [("f", "1\r\n2\r\n"), ("k", "1\r\n2\r\n"), ("o", "o\n"), ("m", "m\n")] {
            write(d, name, text);
        }
        commit_all(d, T0, "base");
        write(d, ".gitattributes", &format!("{rule}\n"));
        git_ok(d, &["add", ".gitattributes"]);
        git_dated_ok(d, T0 + 10, &["commit", "-q", "-m", "rule"]);
        git_ok(d, &["switch", "-q", "-c", "side"]);
        write(d, "o", "side\n");
        write(&git_dir(d), "new-f", "1\r\n2\r\nside\r\n");
        let id = git_ok(d, &["hash-object", "-w", "--no-filters", ".git/new-f"]);
        git_ok(d, &["update-index", "--cacheinfo", &format!("100644,{},f", id.trim())]);
        git_ok(d, &["add", "o"]);
        git_dated_ok(d, T0 + 20, &["commit", "-q", "-m", "side"]);
        git_ok(d, &["switch", "-q", "-f", "main"]);
        write(d, "m", "main\n");
        git_ok(d, &["add", "m"]);
        git_dated_ok(d, T0 + 30, &["commit", "-q", "-m", "main"]);
        // (written again, so that the index cannot take them as unchanged by their times)
        for name in ["f", "k"] {
            let text = std::fs::read(d.join(name)).unwrap();
            std::fs::remove_file(d.join(name)).unwrap();
            std::fs::write(d.join(name), text).unwrap();
        }
        if own != "nothing" {
            write(d, own, "1\r\n2\r\nmine\r\n");
            if staged {
                git_ok(d, &["add", own]);
            }
        }
    });
    let (oracle, native) = merge_both(&pair, "side", T0 + 100);
    let there = |d: &Path| git_dir(d).join("AUTO_MERGE").exists();
    ((oracle.is_ok(), there(&pair.git)), (native.is_ok(), there(&pair.native)))
}

/// A known difference: `git merge` puts the person's change aside before it tries, and here cannot bring it back.
#[test]
fn a_refused_merge_keeps_an_unstaged_change_that_git_loses_over_the_modes_of_an_early_git() {
    // the mode of a file in HEAD's tree, and whether the index remembers the trees it was read from
    for (mode, remembered, git_loses) in
        [("100664", false, true), ("100664", true, false), ("100644", false, false), ("100644", true, false)]
    {
        let what = format!("mode {mode}, trees remembered: {remembered}");
        let sb = Sandbox::new("t5d_merge_early_modes");
        let pair = Pair::empty(&sb);
        pair.both(|d| {
            let repo = git2::Repository::open(d).unwrap();
            // (written as it is given: neither Git nor libgit2 would make a tree with the mode of an early Git)
            let commit = |files: &[(&str, &str, &str)], parent: Option<git2::Oid>, when: i64| {
                let mut tree = Vec::new();
                for (mode, name, text) in files {
                    tree.extend_from_slice(format!("{mode} {name}\0").as_bytes());
                    tree.extend_from_slice(repo.blob(text.as_bytes()).unwrap().as_bytes());
                }
                let tree = repo.odb().unwrap().write(git2::ObjectType::Tree, &tree).unwrap();
                let who = git2::Signature::new("Robin Example", "robin@example.com", &git2::Time::new(T0 + when, 0));
                let (who, tree) = (who.unwrap(), repo.find_tree(tree).unwrap());
                let parents: Vec<_> = parent.map(|id| repo.find_commit(id).unwrap()).into_iter().collect();
                repo.commit(None, &who, &who, "change", &tree, &parents.iter().collect::<Vec<_>>()).unwrap()
            };
            let base = commit(&[("100644", "f", "f\n"), (mode, "old", "old\n")], None, 0);
            let main = [("100644", "f", "f\n"), ("100644", "m", "m\n"), (mode, "old", "old\n")];
            let main = commit(&main, Some(base), 10);
            let side = commit(&[("100644", "f", "side\n"), (mode, "old", "old\n")], Some(base), 20);
            git_ok(d, &["update-ref", "refs/heads/main", &main.to_string()]);
            git_ok(d, &["update-ref", "refs/heads/side", &side.to_string()]);
            git_ok(d, &["reset", "-q", "--hard"]);
            if !remembered {
                for name in ["f", "m", "old"] {
                    git_ok(d, &["update-index", "--force-remove", name]);
                }
                git_ok(d, &["update-index", "--add", "f", "m", "old"]);
            }
            assert_eq!(git_ok(d, &["status", "--porcelain"]), "", "{what}: nothing is staged");
            write(d, "f", "f\nmine\n");
        });
        let (oracle, native) = merge_both(&pair, "side", T0 + 100);
        for (who, answer) in [("git", &oracle), ("native", &native)] {
            let text = answer.as_ref().expect_err(&what).to_string();
            assert!(
                text.contains("Your local changes to the following files would be overwritten"),
                "{what}, {who}: {text}"
            );
        }
        assert_eq!(std::fs::read_to_string(pair.native.join("f")).unwrap(), "f\nmine\n", "{what}: kept");
        assert_eq!(git_ok(&pair.native, &["status", "--porcelain"]), " M f\n", "{what}: kept, and not staged");
        let gits = std::fs::read_to_string(pair.git.join("f")).unwrap();
        assert_eq!(gits, if git_loses { "f\n" } else { "f\nmine\n" }, "{what}: Git's file");
        assert_eq!(git_ok(&pair.git, &["stash", "list"]), "", "{what}: and Git lists no stash");
        let there = [&pair.git, &pair.native].map(|d| git_dir(d).join("AUTO_MERGE").exists());
        assert_eq!(there, [!git_loses; 2], "{what}: AUTO_MERGE");
    }
}

#[test]
fn a_cleanup_changes_nothing_where_no_message_is_made() {
    // (a fast-forward and an up-to-date branch)
    for value in ["strip", "scissors", "verbatim", "default", "whitespace"] {
        for (name, side_only, main_edits) in [("fast_forward", true, false), ("up_to_date", false, true)] {
            let sb = Sandbox::new(&format!("t5dm_n5_{name}_{value}"));
            let pair = history(
                &sb,
                |d| {
                    if side_only {
                        write(d, "c.txt", "c\n");
                        commit_all(d, T0 + 100, "side work");
                    }
                },
                |d| {
                    if main_edits {
                        write(d, "b.txt", "b changed on main\n");
                        commit_all(d, T0 + 200, "main work");
                    }
                },
            );
            pair.both(|d| git_ok(d, &["config", "commit.cleanup", value]));
            let (o, n) = merge_both(&pair, "side", T0 + 300);
            assert!(o.is_ok(), "{name} {value}: {o:?}");
            same_text(&format!("{name} with {value}"), &pair, &o, &n);
        }
    }
    // `default` is what a merge without an editor does anyway: white space only
    let sb = Sandbox::new("t5dm_n5_default_true_merge");
    let pair = clean_merge_history(&sb);
    pair.both(|d| git_ok(d, &["config", "commit.cleanup", "default"]));
    install_hook(&pair, "prepare-commit-msg", "printf '\\n\\n# comment\\nextra line   \\n\\n\\n' >> \"$1\"");
    let (o, n) = merge_both(&pair, "side", T0 + 300);
    assert!(o.is_ok(), "{o:?}");
    same_text("a true merge with commit.cleanup=default", &pair, &o, &n);
}

/// What a hook adds to a merge's message is tidied as Git tidies it: a vertical tab or a form feed is no white space.
#[test]
fn a_hooks_vertical_tab_and_form_feed_stay_in_a_merges_message() {
    let sb = Sandbox::new("t5dm_vertical_tab");
    let pair = clean_merge_history(&sb);
    install_hook(&pair, "commit-msg", "printf '\\n\\n\\n\\013\\nadded\\014\\n\\n\\014 \\t\\n\\n' >> \"$1\"");
    let (o, n) = merge_both(&pair, "side", T0 + 300);
    assert!(o.is_ok(), "{o:?}");
    assert!(head_commit_text(&pair.git).contains("\u{b}\nadded\u{c}\n\n\u{c}\n"), "Git keeps them");
    same_text("a merge whose hook adds a vertical tab", &pair, &o, &n);
}

// ---------------------------------------------------------------------------------------- L4 of the second recheck

/// Git reads `commit.cleanup` before it looks at the branches, and takes only `default`, `whitespace`, `strip`,
/// `scissors` and `verbatim`, spelled exactly: any other value is `fatal: Invalid cleanup mode <value>` for a
/// fast-forward, an up-to-date branch and a true merge alike, and nothing is changed (not even ORIG_HEAD).
#[test]
fn an_invalid_cleanup_value_stops_every_merge_before_anything_changes() {
    for value in ["Whitespace", "DEFAULT", "Strip", "Verbatim", "bogus", "Scissors"] {
        for (name, side_only, main_edits) in
            [("fast_forward", true, false), ("up_to_date", false, true), ("true_merge", true, true)]
        {
            let sb = Sandbox::new(&format!("t5dm_l4_{name}_{}", value.trim().to_lowercase()));
            let pair = history(
                &sb,
                |d| {
                    if side_only {
                        write(d, "c.txt", "c\n");
                        commit_all(d, T0 + 100, "side work");
                    }
                },
                |d| {
                    if main_edits {
                        write(d, "b.txt", "b changed on main\n");
                        commit_all(d, T0 + 200, "main work");
                    }
                },
            );
            pair.both(|d| git_ok(d, &["config", "commit.cleanup", value]));
            let (o, n) = merge_both(&pair, "side", T0 + 300);
            let what = format!("{name} with commit.cleanup={value:?}");
            let refusal = o.as_ref().expect_err(&format!("{what}: Git refuses")).to_string();
            assert!(refusal.contains("Invalid cleanup mode"), "{what}: {refusal}");
            same_text(&what, &pair, &o, &n);
        }
    }
}

/// A diverged history whose two sides touch different files: a true merge, which needs an identity for its commit (G3 H1).
fn diverged(sb: &Sandbox, name: &str) -> Pair {
    let _ = name;
    history(
        sb,
        |d| {
            replace_line(d, "a.txt", "line 2", "line 2 side");
            commit_all(d, T0 + 60, "side");
        },
        |d| {
            write(d, "b.txt", "b main\n");
            commit_all(d, T0 + 120, "main");
        },
    )
}

/// G3 H1: with no identity Git refuses a true merge before it merges: the files, the index, the state files and the locks stay as they
/// were. The engine looked for the identity after it had written the merged files and staged them.
#[test]
fn a_merge_without_an_identity_changes_nothing_like_git() {
    let sb = Sandbox::new("t5d_merge_noident");
    let pair = diverged(&sb, "noident");
    pair.both(|d| {
        git_ok(d, &["config", "--unset", "user.name"]);
        git_ok(d, &["config", "--unset", "user.email"]);
        git_ok(d, &["config", "user.useConfigOnly", "true"]);
    });
    let before = snapshot(&pair.native);
    let cancel = Cancel::new();
    let (git_tip, native_tip) = (tip(&pair.git), tip(&pair.native));
    let mut plain = base_variables();
    let git = Git::with_environment(super::common::git_executable(), std::mem::take(&mut plain));
    git.locations().confirmed();
    let o = git.merge_branch(&location(&pair.git), "main", &git_tip, "side", None, &cancel);
    let n = native().merge_branch(&pair.location(), "main", &native_tip, "side", None, &cancel);
    let (o, n) = (o.expect_err("git refuses"), n.expect_err("the engine refuses"));
    assert!(o.to_string().contains("identity unknown"), "{o}");
    assert!(n.to_string().contains("identity unknown"), "{n}");
    assert_eq!(read(&pair.native, "a.txt"), read(&pair.git, "a.txt"), "the file");
    assert_same("a merge without an identity", &pair);
    assert_eq!(state_files(&pair.git), state_files(&pair.native), "the state files");
    assert!(lock_files(&pair.native).is_empty(), "{:?}", lock_files(&pair.native));
    // nothing but ORIG_HEAD (which Git writes first) differs from before
    let after = snapshot(&pair.native);
    assert_eq!(before, after, "the repository is as it was (ORIG_HEAD is not in the snapshot)");
    assert!(!state_files(&pair.native).contains("[MERGE_HEAD]") && !state_files(&pair.native).contains("[AUTO_MERGE]"));
}

/// G3 H1: a committer date Git reads and the engine does not (ISO, no zone) is declined by name before anything is written; Git merges.
#[test]
fn a_merge_with_a_date_the_engine_does_not_read_is_declined_before_it_writes() {
    let sb = Sandbox::new("t5d_merge_isodate");
    let pair = diverged(&sb, "isodate");
    let before_snapshot = snapshot(&pair.native);
    let before_state = state_files(&pair.native);
    let cancel = Cancel::new();
    let native_tip = tip(&pair.native);
    let n = native_with(&[("GIT_COMMITTER_DATE", "2023-11-14T22:13:20")]).merge_branch(
        &pair.location(),
        "main",
        &native_tip,
        "side",
        None,
        &cancel,
    );
    let error = n.expect_err("declined");
    assert!(sgd_core::unsupported(&error).is_some(), "{error:#}");
    assert_eq!(snapshot(&pair.native), before_snapshot, "files, index, refs and reflogs");
    assert_eq!(state_files(&pair.native), before_state, "no ORIG_HEAD, MERGE_HEAD or AUTO_MERGE appeared");
    assert!(lock_files(&pair.native).is_empty(), "{:?}", lock_files(&pair.native));
    // the same date with a raw form: the merge is made
    let again = native_with(&[("GIT_COMMITTER_DATE", "1700000300 +0000")]).merge_branch(
        &pair.location(),
        "main",
        &native_tip,
        "side",
        None,
        &cancel,
    );
    assert!(again.is_ok(), "{again:?}");
}

/// A folder whose files cannot be removed while this lives (its rights are taken away). `None` where rights stop
/// nothing (Windows, or a superuser).
struct Kept(#[cfg_attr(not(unix), allow(dead_code))] Vec<std::path::PathBuf>);

impl Kept {
    fn folder(pair: &Pair, name: &str) -> Option<Kept> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let folders = vec![pair.git.join(name), pair.native.join(name)];
            for folder in &folders {
                std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o555)).unwrap();
            }
            let kept = Kept(folders);
            if std::fs::write(kept.0[0].join("probe"), "").is_err() {
                return Some(kept);
            }
            std::fs::remove_file(kept.0[0].join("probe")).unwrap();
        }
        let _ = (pair, name);
        evidence("merge notices", "not run: a folder's rights stop nothing here");
        None
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        #[cfg(unix)]
        for folder in &self.0 {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o755));
        }
    }
}

/// The objects of a merge that conflicts are written before a file or the index is touched: when they cannot be (as with
/// a full disk), nothing has changed. Then every object the conflict's entries name is there.
#[cfg(unix)]
#[test]
fn a_conflict_whose_objects_cannot_be_written_changes_nothing() {
    use std::os::unix::fs::PermissionsExt;
    let sb = Sandbox::new("t5dm_objects_read_only");
    let pair = history(
        &sb,
        |d| {
            replace_line(d, "a.txt", "line 2", "side two");
            commit_all(d, T0 + 100, "side work");
        },
        |d| {
            replace_line(d, "a.txt", "line 2", "main two");
            commit_all(d, T0 + 200, "main work");
        },
    );
    let d = &pair.native;
    let objects = git_dir(d).join("objects");
    let rights = |mode: u32| {
        let folders = std::fs::read_dir(&objects).unwrap().map(|entry| entry.unwrap().path());
        for folder in folders.filter(|path| path.is_dir()).chain([objects.clone()]) {
            std::fs::set_permissions(folder, std::fs::Permissions::from_mode(mode)).unwrap();
        }
    };
    let state = || (std::fs::read(git_dir(d).join("index")).unwrap(), read(d, "a.txt"), head_id(d));
    let before = state();
    let merge = || {
        let head = head_id(d);
        native_dated(T0 + 300).merge_branch(&pair.location(), "main", &head, "side", None, &sgd_core::Cancel::new())
    };
    rights(0o555);
    if std::fs::write(objects.join("probe"), "").is_ok() {
        rights(0o755);
        evidence("merge objects", "not run: a folder's rights stop nothing here");
        return;
    }
    let stopped = merge();
    rights(0o755);
    let error = stopped.expect_err("nothing can be written").to_string();
    assert!(!error.contains("CONFLICT"), "{error}");
    assert!(state() == before, "nothing changed: {error}");
    assert!(lock_files(d).is_empty(), "{:?}", lock_files(d));
    let error = merge().expect_err("the conflict").to_string();
    assert!(error.contains("CONFLICT (content): Merge conflict in a.txt"), "{error}");
    let stages = git_ok(d, &["ls-files", "-u"]);
    assert_eq!(stages.lines().count(), 3, "{stages}");
    for line in stages.lines() {
        git_ok(d, &["cat-file", "-e", line.split(' ').nth(1).unwrap()]);
    }
}

/// A file the merge removes and cannot (its folder may not be written): Git warns, leaves it and goes on. The engine
/// does the same, and names the file: with the result when the merge is done, in the error when it stops.
#[test]
fn a_file_a_merge_cannot_remove_is_left_and_named_as_git_does() {
    for (name, main_edit) in
        [("fast_forward", None), ("clean", Some(("b.txt", "b main\n"))), ("conflict", Some(("a.txt", "main\n")))]
    {
        let sb = Sandbox::new(&format!("t5dm_kept_{name}"));
        let pair = Pair::empty(&sb);
        pair.both(|d| {
            write(d, "a.txt", "a\n");
            write(d, "b.txt", "b\n");
            write(d, "held/x.txt", "x\n");
            commit_all(d, T0, "base");
            git_ok(d, &["switch", "-q", "-c", "side"]);
            std::fs::remove_file(d.join("held/x.txt")).unwrap();
            write(d, "a.txt", "side\n");
            commit_all(d, T0 + 100, "side work");
            git_ok(d, &["switch", "-q", "main"]);
            if let Some((file, text)) = main_edit {
                write(d, file, text);
                commit_all(d, T0 + 200, "main work");
            }
        });
        let Some(kept) = Kept::folder(&pair, "held") else { return };
        let cancel = Cancel::new();
        let (git_tip, native_tip) = (tip(&pair.git), tip(&pair.native));
        let o = git_dated_try(&pair.git, T0 + 300, &["merge", "--ff", "--no-edit", "--", "side"]);
        assert_ne!(git_tip, "", "{name}");
        let n = sgd_core::native_write::integrate::merge_branch_with_notices(
            &native_dated(T0 + 300),
            &pair.location(),
            "main",
            &native_tip,
            "side",
            None,
            &cancel,
        );
        drop(kept);
        assert!(o.text().contains("unable to unlink 'held/x.txt'"), "{name}: {}", o.text());
        assert_eq!(o.ok(), n.is_ok(), "{name}: git {}, native {n:?}", o.text());
        let said = match &n {
            Ok(notices) => notices.join("\n"),
            Err(error) => error.to_string(),
        };
        assert_eq!(said.matches("held/x.txt could not be removed").count(), 1, "{name}: {said}");
        assert!(pair.native.join("held/x.txt").exists(), "{name}");
        assert_eq!(head_commit_text(&pair.git), head_commit_text(&pair.native), "{name}: the commit differs");
        assert_same(name, &pair);
        assert_eq!(state_files(&pair.git), state_files(&pair.native), "{name}: the state files differ");
    }
}

/// Git runs a merge driver of the user's own; the engine declines the merge by name and leaves everything as it was.
#[test]
fn a_merge_a_custom_driver_would_make_is_declined_and_changes_nothing() {
    for (name, attributes) in [("default", ""), ("attribute", "a.txt merge=mine\n")] {
        let sb = Sandbox::new(&format!("t5dm_driver_{name}"));
        let pair = history(
            &sb,
            |d| {
                replace_line(d, "a.txt", "line 2", "line two");
                commit_all(d, T0 + 100, "side");
            },
            |d| {
                replace_line(d, "a.txt", "line 7", "line seven");
                commit_all(d, T0 + 200, "main");
            },
        );
        pair.both(|d| {
            git_ok(d, &["config", "merge.mine.driver", "echo DRIVER > %A"]);
            if attributes.is_empty() {
                git_ok(d, &["config", "merge.default", "mine"]);
            } else {
                write(d, ".gitattributes", attributes);
            }
        });
        let before = (snapshot(&pair.native), state_files(&pair.native));
        let (o, n) = merge_both(&pair, "side", T0 + 300);
        assert!(o.is_ok(), "{name}: {o:?}");
        assert_eq!(read(&pair.git, "a.txt"), "DRIVER\n", "{name}: Git runs the driver");
        let error = n.expect_err("declined");
        assert!(sgd_core::unsupported(&error).is_some(), "{name}: {error:#}");
        let said = error.to_string();
        assert!(said.contains("a.txt") && said.contains("mine"), "{name}: {said}");
        assert_eq!((snapshot(&pair.native), state_files(&pair.native)), before, "{name}: something changed");
        assert!(lock_files(&pair.native).is_empty(), "{name}: {:?}", lock_files(&pair.native));
    }
}

/// A file whose content one side changed and whose mode the other did is not merged by content: Git takes the content
/// and the mode, and does not say `Auto-merging` for it. (Its report shows when another file conflicts.)
#[test]
fn a_mode_change_beside_an_edit_is_not_reported_as_merged() {
    for (name, on_side) in [("mode_ours", false), ("mode_theirs", true)] {
        let sb = Sandbox::new(&format!("t5dm_{name}"));
        let edit = |d: &Path, whose: &str, mode: bool| {
            replace_line(d, "a.txt", "line 2", &format!("line {whose}"));
            if mode {
                git_ok(d, &["update-index", "--chmod=+x", "b.txt"]);
                crate::common::make_executable(&d.join("b.txt")).unwrap();
            } else {
                write(d, "b.txt", "b edited\n");
            }
        };
        let pair = history(
            &sb,
            |d| {
                edit(d, "side", on_side);
                commit_all(d, T0 + 100, "side");
            },
            |d| {
                edit(d, "main", !on_side);
                commit_all(d, T0 + 200, "main");
            },
        );
        let (o, n) = merge_both(&pair, "side", T0 + 300);
        let said = o.as_ref().unwrap_err().to_string();
        assert!(said.contains("Auto-merging a.txt") && !said.contains("Auto-merging b.txt"), "{name}: {said}");
        same_text(name, &pair, &o, &n);
        assert!(git_ok(&pair.native, &["ls-files", "-s", "b.txt"]).starts_with("100755"), "{name}");
    }
}

/// A fast-forward this engine declines by name has changed nothing: `ORIG_HEAD` holds what it held, or is not there.
#[test]
fn a_fast_forward_declined_by_name_leaves_orig_head_alone() {
    for held in [None, Some("held before\n")] {
        let sb = Sandbox::new("t5dm_ff_declined");
        let pair = history(
            &sb,
            |d| {
                git_ok(d, &["config", "filter.up.clean", "cat"]);
                git_ok(d, &["config", "filter.up.smudge", "cat"]);
                write(d, ".gitattributes", "*.up filter=up\n");
                write(d, "new.up", "up\n");
                commit_all(d, T0 + 100, "side");
            },
            |_| {},
        );
        let file = git_dir(&pair.native).join("ORIG_HEAD");
        match held {
            Some(text) => std::fs::write(&file, text).unwrap(),
            None => {
                let _ = std::fs::remove_file(&file);
            }
        }
        let git = native_dated(T0 + 300);
        let head = head_id(&pair.native);
        let error = git.merge_branch(&pair.location(), "main", &head, "side", None, &Cancel::new()).unwrap_err();
        assert!(sgd_core::unsupported(&error).is_some(), "{error:#}");
        assert_eq!(std::fs::read_to_string(&file).ok().as_deref(), held, "ORIG_HEAD after: {error:#}");
        assert_eq!(head_id(&pair.native), head);
    }
}

/// The branch is called by its short name where Git takes that for the branch, as a person types it, and else by its
/// whole name: in the message, the reflog, the conflict marker and the list `merge.log` adds.
#[test]
fn the_merged_branch_is_named_as_git_merge_takes_it() {
    let digits = "0123456789abcdef".repeat(4)[..crate::common::id_digits()].to_string();
    // (what it is about, the branch, another reference or file, whether Git takes the short name for the branch)
    let cases: [(&str, &str, Option<String>, bool); 14] = [
        ("alone", "side", None, true),
        ("a slash", "feature/x", None, true),
        ("a note of another name", "side", Some("refs/remotes/side/elsewhere".into()), true),
        ("a tag", "side", Some("refs/tags/side".into()), false),
        ("a tag, with a slash", "feature/x", Some("refs/tags/feature/x".into()), false),
        ("a remote-tracking branch", "origin/x", Some("refs/remotes/origin/x".into()), false),
        ("a remote's HEAD", "side", Some("refs/remotes/side/HEAD".into()), false),
        ("a reference under refs", "side", Some("refs/side".into()), false),
        ("called ORIG_HEAD", "ORIG_HEAD", None, true),
        ("called ORIG_HEAD beside the file", "ORIG_HEAD", Some("ORIG_HEAD".into()), false),
        ("called like an object id", &digits, None, false),
        ("called like a short object id", "beef123", None, true),
        ("called config, as a file of the Git folder is", "config", None, true),
        ("called stash while there is a stash", "stash", Some("refs/stash".into()), false),
    ];
    for (about, branch, other, short) in cases {
        let called = if short { branch.to_string() } else { format!("refs/heads/{branch}") };
        for conflicting in [false, true] {
            let what = format!("{about}, conflicting: {conflicting}");
            let sb = Sandbox::new("t5dm_name");
            let pair = history(
                &sb,
                |d| {
                    replace_line(d, "a.txt", "line 2", "line two");
                    commit_all(d, T0 + 100, "side");
                },
                |d| {
                    let (line, text) = if conflicting { ("line 2", "line deux") } else { ("line 7", "line seven") };
                    replace_line(d, "a.txt", line, text);
                    commit_all(d, T0 + 200, "main");
                },
            );
            pair.both(|d| {
                git_ok(d, &["config", "merge.log", "true"]);
                if branch != "side" {
                    git_ok(d, &["update-ref", &format!("refs/heads/{branch}"), "refs/heads/side"]);
                    git_ok(d, &["update-ref", "-d", "refs/heads/side"]);
                }
                match &other {
                    Some(file) if !file.starts_with("refs/") => {
                        std::fs::write(git_dir(d).join(file), format!("{}\n", head_id(d))).unwrap()
                    }
                    Some(name) => drop(git_ok(d, &["update-ref", name, "main"])),
                    None => {}
                }
            });
            let tip = tip(&pair.native);
            let by_git = git_dated_try(&pair.git, T0 + 300, &["merge", "--ff", "--no-edit", "--", &called]);
            let ours = sgd_core::native_write::integrate::merge_branch_with_notices(
                &native_dated(T0 + 300),
                &pair.location(),
                "main",
                &tip,
                branch,
                None,
                &Cancel::new(),
            );
            assert_eq!(by_git.ok(), !conflicting, "{what}: {}", by_git.text());
            assert_eq!(by_git.ok(), ours.is_ok(), "{what}: {ours:?}");
            assert_eq!(state_files(&pair.git), state_files(&pair.native), "{what}: the state files");
            assert_eq!(head_commit_text(&pair.git), head_commit_text(&pair.native), "{what}: the commit");
            assert_same(&what, &pair);
        }
    }
}
