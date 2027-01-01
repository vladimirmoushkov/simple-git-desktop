//! What a commit, a Continue, a Skip and an Abort do when the merge or the cherry-pick is not the one the person looked at,
//! or not the one they began with; and the parents Git keeps of a merge.

use super::support::*;
use sgd_core::{Cancel, CherryPickOptions};
use std::path::Path;

/// `main` and `side` both changed a.txt; `git merge side` stopped, and a.txt is resolved and staged.
fn merging(name: &str) -> (Sandbox, Pair) {
    let sb = Sandbox::new(name);
    let pair = Pair::empty(&sb);
    pair.both(|d| {
        let commit = |text: &str, time: i64, message: &str| {
            write(d, "a.txt", text);
            git_ok(d, &["add", "-A"]);
            git_dated_ok(d, time, &["commit", "-q", "-m", message]);
        };
        commit("base\n", T0, "base");
        git_ok(d, &["tag", "base"]);
        git_ok(d, &["switch", "-q", "-c", "side"]);
        write(d, "new.txt", "new\n");
        commit("side\n", T0 + 10, "side");
        git_ok(d, &["switch", "-q", "main"]);
        commit("main\n", T0 + 20, "main");
        assert!(!git_dated_try(d, T0 + 30, &["merge", "-q", "side"]).ok());
        write(d, "a.txt", "both\n");
        git_ok(d, &["add", "a.txt"]);
    });
    (sb, pair)
}

fn hook(d: &Path, name: &str, body: &str) {
    let folder = git_dir(d).join("hooks");
    std::fs::create_dir_all(&folder).unwrap();
    crate::common::write_hook(folder.join(name), format!("#!/bin/sh\n{body}\n")).unwrap();
}

#[test]
fn a_hook_that_ends_the_merge_stops_its_commit_as_in_git() {
    for (name, hook_name, body) in [
        ("abort", "pre-commit", "merge --abort"),
        ("quit", "pre-commit", "merge --quit"),
        ("late", "commit-msg", "merge --quit"),
    ] {
        let (_sb, pair) = merging(&format!("seen_hook_{name}"));
        let script = format!("{} {body}", crate::common::git_in_sh());
        pair.both(|d| hook(d, hook_name, &script));
        let before = head_id(&pair.native);
        let (git, native) = commit_pair(&pair, "joined", T0 + 100);
        assert!(!git.ok(), "{name}: Git went on: {}", git.text());
        assert!(native.is_err(), "{name}: a commit was made: {native:?}");
        assert_eq!(head_id(&pair.native), before, "{name}: the branch moved");
        assert_same(name, &pair);
        assert!(lock_files(&pair.native).is_empty(), "{name}: {:?}", lock_files(&pair.native));
    }
}

/// `MERGE_HEAD` with a head twice, with one that another contains, and with one that HEAD has already.
#[test]
fn the_parents_of_a_merge_are_reduced_as_git_reduces_them() {
    let mut wrong = Vec::new();
    for mode in ["", "no-ff"] {
        for (name, heads) in [
            ("one", vec!["side"]),
            ("twice", vec!["side", "side"]),
            ("ancestor_last", vec!["side", "base"]),
            ("ancestor_first", vec!["base", "side"]),
            ("had", vec!["base"]),
            ("head_itself", vec!["main"]),
        ] {
            let (_sb, pair) = merging(&format!("seen_parents_{name}_{mode}"));
            pair.both(|d| {
                let ids: String =
                    heads.iter().map(|head| git_ok(d, &["rev-parse", head]).trim().to_string() + "\n").collect();
                std::fs::write(git_dir(d).join("MERGE_HEAD"), ids).unwrap();
                std::fs::write(git_dir(d).join("MERGE_MODE"), mode).unwrap();
            });
            let (git, native) = commit_pair(&pair, "joined", T0 + 100);
            assert!(git.ok(), "{name}: {}", git.text());
            native.unwrap_or_else(|error| panic!("{name}: {error}"));
            let shown =
                |d: &Path| (git_ok(d, &["cat-file", "-p", "HEAD"]), git_ok(d, &["log", "-g", "-1", "--format=%gs"]));
            if shown(&pair.git) != shown(&pair.native) {
                wrong.push(format!("{name} {mode}:\n{:?}\n{:?}", shown(&pair.git), shown(&pair.native)));
            }
        }
    }
    // the branch that is merged is ahead of HEAD (`--no-commit`, with the mode a fast-forward has)
    for mode in ["", "no-ff"] {
        let (_sb, pair) = merging(&format!("seen_parents_ahead_{mode}"));
        pair.both(|d| {
            git_ok(d, &["merge", "--abort"]);
            git_ok(d, &["reset", "-q", "--hard", "base"]);
            git_ok(d, &["merge", "-q", "--no-ff", "--no-commit", "side"]);
            std::fs::write(git_dir(d).join("MERGE_MODE"), mode).unwrap();
        });
        let (git, native) = commit_pair(&pair, "joined", T0 + 100);
        assert!(git.ok() && native.is_ok(), "{} {native:?}", git.text());
        if head_id(&pair.git) != head_id(&pair.native) {
            wrong.push(format!("ahead {mode}"));
        }
    }
    assert!(wrong.is_empty(), "{} differ:\n{}", wrong.len(), wrong.join("\n"));
}

/// Git makes an ordinary commit of it, and the side is not recorded: refused here.
#[test]
fn an_empty_merge_head_is_refused() {
    let (_sb, pair) = merging("seen_empty_head");
    std::fs::write(git_dir(&pair.native).join("MERGE_HEAD"), "").unwrap();
    let before = snapshot(&pair.native);
    let (_, native) = commit_pair(&pair, "joined", T0 + 100);
    let error = native.expect_err("an ordinary commit was made of a merge").to_string();
    assert!(error.contains("MERGE_HEAD is empty") && error.contains("Nothing was committed"), "{error}");
    assert_eq!(snapshot(&pair.native), before);
}

fn stage(d: &Path, text: &str) {
    write(d, "b.txt", text);
    git_ok(d, &["add", "b.txt"]);
}

fn nothing_in_progress(d: &Path) {
    git_ok(d, &["merge", "--abort"]);
    stage(d, "b\n");
}

fn conflicting_branch(d: &Path) {
    git_ok(d, &["switch", "-q", "-c", "other", "base"]);
    write(d, "a.txt", "other\n");
    git_dated_ok(d, T0 + 40, &["commit", "-q", "-am", "other"]);
    git_ok(d, &["switch", "-q", "main"]);
}

fn resolve(d: &Path) {
    write(d, "a.txt", "resolved\n");
    git_ok(d, &["add", "a.txt"]);
}

#[test]
fn a_commit_is_refused_when_the_operation_is_not_the_one_that_was_seen() {
    type Step = fn(&Path);
    let quit: Step = |d| {
        git_ok(d, &["merge", "--quit"]);
    };
    let aborted: Step = nothing_in_progress;
    let finished: Step = |d| {
        git_dated_ok(d, T0 + 50, &["commit", "-q", "-m", "in a terminal"]);
        stage(d, "b\n");
    };
    let another: Step = |d| {
        git_ok(d, &["merge", "--abort"]);
        conflicting_branch(d);
        assert!(!git_dated_try(d, T0 + 60, &["merge", "-q", "other"]).ok());
        resolve(d);
    };
    let begun: Step = |d| {
        git_ok(d, &["reset", "-q", "--hard"]);
        git_dated_try(d, T0 + 60, &["merge", "-q", "side"]);
        resolve(d);
    };
    let picked: Step = |d| {
        git_ok(d, &["reset", "-q", "--hard"]);
        assert!(!git_dated_try(d, T0 + 60, &["cherry-pick", "side"]).ok());
        resolve(d);
    };
    let switched: Step = |d| {
        git_ok(d, &["switch", "-q", "-c", "elsewhere"]);
    };
    let detached: Step = |d| {
        git_ok(d, &["switch", "-q", "--detach"]);
    };
    let same: Step = |_| {};
    let cases: [(&str, bool, Step, Option<&str>); 10] = [
        ("quit", true, quit, Some("The merge in progress has ended")),
        ("aborted", true, aborted, Some("The merge in progress has ended")),
        ("finished", true, finished, Some("The merge in progress has ended")),
        ("another", true, another, Some("is not the one that was shown")),
        ("begun", false, begun, Some("A merge has begun")),
        ("picked", false, picked, Some("before this began: Cherry-pick in progress")),
        ("switched", false, switched, Some("is on 'elsewhere' now, and was on 'main'")),
        ("detached", false, detached, Some("is on no branch now, and was on 'main'")),
        ("the merge", true, same, None),
        ("an ordinary commit", false, same, None),
    ];
    for (at, (name, merging_first, step, refusal)) in cases.into_iter().enumerate() {
        let git = native_dated(T0 + 100);
        let (_sb, pair) = merging(&format!("seen_commit_{at}"));
        let d = &pair.native;
        if !merging_first {
            nothing_in_progress(d);
        }
        let place = pair.location();
        let seen = git.status(&place).unwrap();
        let side = git_ok(d, &["rev-parse", "side"]).trim().to_string();
        assert_eq!(seen.merge_heads, if merging_first { vec![side] } else { Vec::new() }, "{name}");
        step(d);
        let before = snapshot(d);
        let tip = head_id(d);
        let made = git.commit_as_seen(&place, "joined", None, &seen, None, &Cancel::new());
        let Some(words) = refusal else {
            made.unwrap_or_else(|error| panic!("{name}: {error}"));
            let parents = git_ok(d, &["log", "-1", "--format=%P"]);
            assert_eq!(parents.split_whitespace().count(), 1 + usize::from(merging_first), "{name}");
            continue;
        };
        let error = made.expect_err(&format!("{name}: a commit was made")).to_string();
        assert!(error.contains(words) && error.contains("Nothing was committed. Refresh"), "{name}: {error}");
        assert_eq!(head_id(d), tip, "{name}");
        assert_eq!(snapshot(d), before, "{name}");
    }
}

#[test]
fn a_hook_that_begins_a_merge_stops_an_ordinary_commit() {
    let (_sb, pair) = merging("seen_hook_begins");
    let d = &pair.native;
    nothing_in_progress(d);
    hook(d, "commit-msg", &format!("{} rev-parse side > .git/MERGE_HEAD", crate::common::git_in_sh()));
    let tip = head_id(d);
    let error = native_dated(T0 + 100)
        .commit(&pair.location(), "ordinary", None, None, &Cancel::new())
        .expect_err("the merge that began was dropped")
        .to_string();
    assert!(error.contains("A merge has begun while the commit was made"), "{error}");
    assert_eq!(head_id(d), tip);
    assert!(git_dir(d).join("MERGE_HEAD").is_file());
}

/// Continue would commit another pick's resolution, Skip and Abort would throw it away.
#[test]
fn another_cherry_pick_than_the_one_seen_is_not_continued_skipped_or_aborted() {
    let single = ["cherry-pick", "side"];
    let several = ["cherry-pick", "side", "side2"];
    for (at, (first, then)) in [
        (&single[..], Some(&["cherry-pick", "other"][..])),
        (&single[..], Some(&several[..])),
        (&several[..], Some(&["cherry-pick", "side", "other"][..])),
        (&several[..], Some(&single[..])),
        (&single[..], None),
        (&several[..], None),
    ]
    .into_iter()
    .enumerate()
    {
        for what in ["continue", "skip", "abort"] {
            let git = native_dated(T0 + 100);
            let label = format!("{first:?} then {then:?}, {what}");
            let (_sb, pair) = merging(&format!("seen_pick_{at}_{what}"));
            let d = &pair.native;
            git_ok(d, &["merge", "--abort"]);
            conflicting_branch(d);
            git_ok(d, &["switch", "-q", "-c", "side2", "base"]);
            write(d, "later.txt", "later\n");
            git_ok(d, &["add", "later.txt"]);
            git_dated_ok(d, T0 + 45, &["commit", "-q", "-m", "later"]);
            git_ok(d, &["switch", "-q", "main"]);
            assert!(!git_dated_try(d, T0 + 60, first).ok());
            let place = pair.location();
            let seen = git.read_cherry_pick_state(&place).unwrap().expect("no cherry-pick is in progress");
            if let Some(then) = then {
                git_ok(d, &["cherry-pick", "--abort"]);
                assert!(!git_dated_try(d, T0 + 70, then).ok());
            }
            if what != "abort" {
                resolve(d);
            }
            // (Skip throws a resolution away, so it is asked of one that was seen)
            let seen = match what == "skip" && then.is_none() {
                true => git.read_cherry_pick_state(&place).unwrap().unwrap(),
                false => seen,
            };
            let before = snapshot(d);
            let cancel = Cancel::new();
            let done = match what {
                "continue" => git.continue_cherry_pick_as_seen(&place, &seen, None, &cancel).map(drop),
                "skip" => git.skip_cherry_pick_as_seen(&place, &seen, None, &cancel).map(drop),
                _ => git.abort_cherry_pick_as_seen(&place, &seen, None, &cancel).map(drop),
            };
            if then.is_none() {
                done.unwrap_or_else(|error| panic!("{label}: {error}"));
                assert!(git.read_cherry_pick_state(&place).unwrap().is_none(), "{label}: still in progress");
                continue;
            }
            let error = done.expect_err(&label).to_string();
            assert!(error.contains("not where it was when it was shown. Nothing was changed"), "{label}: {error}");
            assert_eq!(snapshot(d), before, "{label}");
        }
    }
}

// ----------------------------------------------------------------- a merge that is stopped when its files are staged

/// `main` and `side` went on without a conflict (or with one).
fn to_merge(name: &str, conflict: bool) -> (Sandbox, Pair) {
    let sb = Sandbox::new(name);
    let pair = Pair::empty(&sb);
    pair.both(|d| {
        let commit = |file: &str, text: &str, time: i64| {
            write(d, file, text);
            git_ok(d, &["add", "-A"]);
            git_dated_ok(d, time, &["commit", "-q", "-m", text.trim()]);
        };
        commit("a.txt", "base\n", T0);
        git_ok(d, &["switch", "-q", "-c", "side"]);
        commit("new.txt", "side\n", T0 + 10);
        if conflict {
            commit("a.txt", "theirs\n", T0 + 15);
        }
        git_ok(d, &["switch", "-q", "main"]);
        commit("a.txt", "main\n", T0 + 20);
    });
    (sb, pair)
}

/// `cancel` is asked for when the hook `name` runs in `d`.
fn cancel_in_hook(sb: &Sandbox, d: &Path, name: &str) -> (Cancel, std::thread::JoinHandle<()>) {
    let started = sb.path("started");
    // (it ends by itself when nobody stops it)
    hook(d, name, &format!(": > '{}'\nsleep 20", started.to_string_lossy().replace('\\', "/")));
    let cancel = Cancel::new();
    let stop = cancel.clone();
    let canceller = std::thread::spawn(move || {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !started.exists() && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        stop.cancel();
    });
    (cancel, canceller)
}

fn merge_files(d: &Path) -> Vec<(&'static str, Option<String>)> {
    ["MERGE_HEAD", "MERGE_MODE", "MERGE_MSG", "AUTO_MERGE"]
        .into_iter()
        .map(|name| (name, std::fs::read_to_string(git_dir(d).join(name)).ok()))
        .collect()
}

/// The merged files are staged by then: without `MERGE_HEAD` the next commit would be an ordinary one, and the side would
/// be lost. Git, interrupted at the same place, keeps the merge in progress once `pre-merge-commit` is through.
#[test]
fn a_merge_cancelled_in_a_hook_stays_in_progress() {
    for name in ["pre-merge-commit", "prepare-commit-msg", "commit-msg"] {
        let (sb, pair) = to_merge(&format!("seen_cancel_{name}"), false);
        let (cancel, canceller) = cancel_in_hook(&sb, &pair.native, name);
        let d = &pair.native;
        let tip = head_id(d);
        let error = native_dated(T0 + 100)
            .merge_branch(&pair.location(), "main", &tip, "side", None, &cancel)
            .expect_err("the merge went on")
            .to_string();
        canceller.join().unwrap();
        assert_eq!(head_id(d), tip, "{name}");
        assert!(git_ok(d, &["status", "--porcelain"]).contains("new.txt"), "{name}: the files are not staged");
        let side = git_ok(d, &["rev-parse", "side"]);
        assert_eq!(merge_files(d)[0].1.as_ref(), Some(&side), "{name}: the merge is not in progress: {error}");
        assert!(error.contains("the merge is in progress. Commit it, or abort it"), "{name}: {error}");
        assert!(lock_files(d).is_empty(), "{name}: {:?}", lock_files(d));

        // Git, interrupted by the hook itself
        #[cfg(unix)]
        if matches!(name, "prepare-commit-msg" | "commit-msg") {
            hook(&pair.git, name, "kill -TERM $PPID\nsleep 1");
            assert!(!git_dated_try(&pair.git, T0 + 100, &["merge", "-q", "--no-edit", "side"]).ok());
            assert_eq!(merge_files(d), merge_files(&pair.git), "{name}");
            assert_same(name, &pair);
        }

        std::fs::remove_file(git_dir(d).join("hooks").join(name)).unwrap();
        let git = native_dated(T0 + 200);
        let seen = git.status(&pair.location()).unwrap();
        git.commit_as_seen(&pair.location(), "joined", None, &seen, None, &Cancel::new()).unwrap();
        assert_eq!(git_ok(d, &["rev-parse", "HEAD^2"]), side, "{name}: the side is lost");
    }
}

/// What the merge has to write down when its files are written already cannot be written.
#[test]
fn a_merge_that_cannot_be_recorded_does_not_say_that_nothing_changed() {
    for (lock, recorded) in [("ORIG_HEAD.lock", true), ("AUTO_MERGE.lock", true), ("MERGE_HEAD.lock", false)] {
        let (_sb, pair) = to_merge(&format!("seen_record_{lock}"), true);
        let d = &pair.native;
        let merge =
            || native_dated(T0 + 100).merge_branch(&pair.location(), "main", &head_id(d), "side", None, &Cancel::new());
        let error = crate::held_locks::held_after_the_files(d, lock, merge).expect_err("a conflict").to_string();
        assert!(git_ok(d, &["status", "--porcelain"]).contains("UU a.txt"), "{lock}: the files are not written");
        assert!(!error.to_lowercase().contains("nothing was changed"), "{lock}: {error}");
        assert!(error.contains(lock), "{lock}: {error}");
        assert_eq!(git_dir(d).join("MERGE_HEAD").exists(), recorded, "{lock}");
        assert_eq!(error.contains("the merge is in progress"), recorded, "{lock}: {error}");
        assert_eq!(error.contains("would not join"), !recorded, "{lock}: {error}");
    }
}

/// The picked changes are staged by then, and the person is told that the pick waits for them.
#[test]
fn a_cherry_pick_cancelled_in_a_hook_says_that_it_is_in_progress() {
    for several in [false, true] {
        let (sb, pair) = to_merge(&format!("seen_cancel_pick_{several}"), false);
        pair.both(|d| {
            git_ok(d, &["switch", "-q", "side"]);
            write(d, "last.txt", "last\n");
            git_ok(d, &["add", "-A"]);
            git_dated_ok(d, T0 + 30, &["commit", "-q", "-m", "last"]);
            git_ok(d, &["switch", "-q", "main"]);
        });
        let d = &pair.native;
        let commits: Vec<String> = ["side~1", "side"][..1 + usize::from(several)]
            .iter()
            .map(|name| git_ok(d, &["rev-parse", name]).trim().to_string())
            .collect();
        let tip = head_id(d);
        let (cancel, canceller) = cancel_in_hook(&sb, d, "prepare-commit-msg");
        let options = CherryPickOptions { record_origin: false, no_commit: false, mainline: None };
        let stopped = native_dated(T0 + 100)
            .cherry_pick(&pair.location(), &commits, &options, None, &cancel)
            .unwrap_or_else(|error| panic!("{several}: it does not say that the cherry-pick stopped: {error:#}"));
        canceller.join().unwrap();
        assert!(stopped.message.contains("It was cancelled"), "{several}: {}", stopped.message);
        assert!(stopped.message.contains("The cherry-pick is in progress: Continue"), "{several}: {}", stopped.message);
        assert_eq!(head_id(d), tip, "{several}");

        // Git, terminated by the hook itself
        #[cfg(unix)]
        {
            hook(&pair.git, "prepare-commit-msg", "kill -TERM $PPID\nsleep 1");
            let pick = [&["cherry-pick"][..], &["side~1", "side"][..1 + usize::from(several)]].concat();
            assert!(!git_dated_try(&pair.git, T0 + 100, &pick).ok());
            let head = |d: &Path| std::fs::read_to_string(git_dir(d).join("CHERRY_PICK_HEAD")).ok();
            assert_eq!(head(d), head(&pair.git), "{several}");
            assert_eq!(snapshot(d), snapshot(&pair.git), "{several}");
        }

        let git = native_dated(T0 + 200);
        let seen = git.read_cherry_pick_state(&pair.location()).unwrap().expect("no cherry-pick is in progress");
        assert_eq!(seen.remaining.len(), usize::from(several));
        std::fs::remove_file(git_dir(d).join("hooks").join("prepare-commit-msg")).unwrap();
        assert!(git.continue_cherry_pick_as_seen(&pair.location(), &seen, None, &Cancel::new()).unwrap().completed());
        let made = git_ok(d, &["rev-list", "--count", &format!("{tip}..HEAD")]);
        assert_eq!(made.trim(), commits.len().to_string());
    }
}

// ------------------------------------------------- the same pick or merge again, on another HEAD or resolved otherwise

/// HEAD moves on, the same commit is picked (merged) again and resolved: `CHERRY_PICK_HEAD` and `MERGE_HEAD` are as before.
/// `None`: HEAD is where it was, and only the resolution is another.
fn begun_again(d: &Path, pick: bool, moved: Option<&str>, resolution: &str) {
    let what = if pick { "cherry-pick" } else { "merge" };
    git_ok(d, &[what, "--abort"]);
    match moved {
        Some("commit") => drop(git_dated_ok(d, T0 + 50, &["commit", "-q", "--allow-empty", "-m", "on"])),
        Some("branch") => drop(git_ok(d, &["switch", "-q", "-c", "elsewhere"])),
        Some("detached") => drop(git_ok(d, &["switch", "-q", "--detach"])),
        _ => {}
    }
    assert!(!git_dated_try(d, T0 + 60, &[what, "side"]).ok());
    write(d, "a.txt", resolution);
    git_ok(d, &["add", "a.txt"]);
}

#[test]
fn a_cherry_pick_begun_again_is_not_the_one_seen() {
    let git = native_dated(T0 + 100);
    for moved in [Some("commit"), Some("branch"), Some("detached"), None] {
        for what in ["continue", "skip", "abort"] {
            let label = format!("{moved:?}, {what}");
            let (_sb, pair) = merging(&format!("seen_again_{}_{what}", moved.unwrap_or("same")));
            let d = &pair.native;
            git_ok(d, &["merge", "--abort"]);
            assert!(!git_dated_try(d, T0 + 40, &["cherry-pick", "side"]).ok());
            write(d, "a.txt", "first\n");
            git_ok(d, &["add", "a.txt"]);
            let place = pair.location();
            let seen = git.read_cherry_pick_state(&place).unwrap().unwrap();
            begun_again(d, true, moved, "second\n");
            let before = snapshot(d);
            let cancel = Cancel::new();
            let done = match what {
                "continue" => git.continue_cherry_pick_as_seen(&place, &seen, None, &cancel).map(drop),
                "skip" => git.skip_cherry_pick_as_seen(&place, &seen, None, &cancel).map(drop),
                _ => git.abort_cherry_pick_as_seen(&place, &seen, None, &cancel).map(drop),
            };
            // Continue is what a person does after resolving: the files are theirs to change
            if moved.is_none() && what == "continue" {
                done.unwrap_or_else(|error| panic!("{label}: {error:#}"));
                continue;
            }
            let error = done.expect_err(&label).to_string();
            assert!(error.contains("not where it was when it was shown. Nothing was changed"), "{label}: {error}");
            assert_eq!(snapshot(d), before, "{label}");
            // looked at again, it goes on (the engine needs a branch)
            if moved == Some("detached") {
                continue;
            }
            let seen = git.read_cherry_pick_state(&place).unwrap().unwrap();
            git_ok(d, &["status"]);
            git.abort_cherry_pick_as_seen(&place, &seen, None, &cancel).unwrap_or_else(|e| panic!("{label}: {e:#}"));
        }
    }
}

/// The file of a conflict that is edited and not staged is lost by an abort, too.
#[test]
fn a_conflict_edited_since_it_was_seen_is_not_thrown_away() {
    let git = native_dated(T0 + 100);
    for what in ["skip", "abort"] {
        let (_sb, pair) = merging(&format!("seen_edited_{what}"));
        let d = &pair.native;
        git_ok(d, &["merge", "--abort"]);
        assert!(!git_dated_try(d, T0 + 40, &["cherry-pick", "side"]).ok());
        let place = pair.location();
        let seen = git.read_cherry_pick_state(&place).unwrap().unwrap();
        write(d, "a.txt", "worked on for an hour\n");
        let cancel = Cancel::new();
        let done = match what {
            "skip" => git.skip_cherry_pick_as_seen(&place, &seen, None, &cancel).map(drop),
            _ => git.abort_cherry_pick_as_seen(&place, &seen, None, &cancel).map(drop),
        };
        assert!(done.is_err(), "{what}");
        assert_eq!(read(d, "a.txt"), "worked on for an hour\n", "{what}");
    }
}

#[test]
fn a_merge_begun_again_is_not_the_one_seen() {
    let git = native_dated(T0 + 100);
    for moved in [Some("commit"), Some("branch"), Some("detached")] {
        let label = format!("{moved:?}");
        let (_sb, pair) = merging(&format!("seen_merge_again_{}", moved.unwrap()));
        let d = &pair.native;
        let place = pair.location();
        let seen = git.status(&place).unwrap();
        begun_again(d, false, moved, "second\n");
        let before = (snapshot(d), head_id(d));
        let error =
            git.commit_as_seen(&place, "joined", None, &seen, None, &Cancel::new()).expect_err(&label).to_string();
        assert!(error.contains("Nothing was committed. Refresh"), "{label}: {error}");
        assert_eq!((snapshot(d), head_id(d)), before, "{label}");
    }
    for moved in [Some("commit"), Some("branch"), Some("detached"), None] {
        let label = format!("abort, {moved:?}");
        let (_sb, pair) = merging(&format!("seen_merge_abort_{}", moved.unwrap_or("same")));
        let d = &pair.native;
        let place = pair.location();
        let seen = git.merge_to_abort(&place).unwrap();
        assert_eq!(seen.lost, ["a.txt"]);
        begun_again(d, false, moved, "second\n");
        let before = snapshot(d);
        let error = git.abort_merge_as_seen(&place, &seen, None, &Cancel::new()).expect_err(&label).to_string();
        assert!(error.contains("not as it was when it was shown. Nothing was changed"), "{label}: {error}");
        assert_eq!(snapshot(d), before, "{label}");
        let seen = git.merge_to_abort(&place).unwrap();
        git_ok(d, &["status"]);
        git.abort_merge_as_seen(&place, &seen, None, &Cancel::new()).unwrap_or_else(|e| panic!("{label}: {e:#}"));
        assert_eq!(read(d, "a.txt"), "main\n", "{label}");
    }
}

/// Skip and Abort of a cherry-pick take the file of a conflict away, with the work in it. Git says nothing; the list names it.
/// What the pick left there, HEAD's version and a file that is gone are no loss.
#[test]
fn an_edited_conflict_is_named_before_a_pick_is_given_up() {
    let git = native_dated(T0 + 100);
    let cancel = Cancel::new();
    for by_git in [true, false] {
        for what in ["skip", "abort"] {
            for (state, lost) in [
                ("as left", false),
                ("edited", true),
                ("resolved", true),
                ("as HEAD has it", false),
                ("deleted", false),
            ] {
                let label = format!("{what}, stopped by Git {by_git}, {state}");
                let (_sb, pair) = merging("seen_pick_lost");
                pair.both(|d| {
                    git_ok(d, &["merge", "--abort"]);
                    if by_git || d == pair.git {
                        assert!(!git_dated_try(d, T0 + 40, &["cherry-pick", "side"]).ok());
                    }
                });
                let (d, place) = (&pair.native, pair.location());
                if !by_git {
                    let side = [git_ok(d, &["rev-parse", "side"]).trim().to_string()];
                    let options = CherryPickOptions { record_origin: false, no_commit: false, mainline: None };
                    assert!(!git.cherry_pick(&place, &side, &options, None, &cancel).unwrap().completed(), "{label}");
                }
                pair.both(|d| match state {
                    "edited" => {
                        let marked = read(d, "a.txt");
                        write(d, "a.txt", &format!("{marked}my note\n"));
                    }
                    "resolved" => write(d, "a.txt", "worked on for an hour\n"),
                    "as HEAD has it" => write(d, "a.txt", "main\n"),
                    "deleted" => std::fs::remove_file(d.join("a.txt")).unwrap(),
                    _ => {}
                });
                let seen = git.read_cherry_pick_state(&place).unwrap().unwrap();
                let named = git.lost_with_pick(&place, &seen).unwrap();
                assert_eq!(named.in_conflict, if lost { vec!["a.txt"] } else { vec![] }, "{label}");
                assert!(named.staged.is_empty(), "{label}: {:?}", named.staged);
                match what {
                    "skip" => git.skip_cherry_pick_as_seen(&place, &seen, None, &cancel).map(drop),
                    _ => git.abort_cherry_pick_as_seen(&place, &seen, None, &cancel).map(drop),
                }
                .unwrap_or_else(|error| panic!("{label}: {error:#}"));
                assert!(git_dated_try(&pair.git, T0 + 100, &["cherry-pick", &format!("--{what}")]).ok(), "{label}");
                assert_same(&label, &pair);
                assert_eq!(read(&pair.git, "a.txt"), "main\n", "{label}: Git takes the work away");
            }
        }
    }
}

/// Work that is saved after the first look, while the index is locked already, is not thrown away either.
#[test]
fn a_conflict_edited_while_a_pick_is_given_up_stays() {
    let git = native_dated(T0 + 100);
    let cancel = Cancel::new();
    for what in ["skip", "abort"] {
        for several in [false, true] {
            let label = format!("{what}, several {several}");
            let (_sb, pair) = merging("seen_pick_meanwhile");
            let (d, place) = (&pair.native, pair.location());
            git_ok(d, &["merge", "--abort"]);
            let picks: &[&str] = if several { &["cherry-pick", "side", "side"] } else { &["cherry-pick", "side"] };
            assert!(!git_dated_try(d, T0 + 40, picks).ok());
            let seen = git.read_cherry_pick_state(&place).unwrap().unwrap();
            assert!(git.lost_with_pick(&place, &seen).unwrap().in_conflict.is_empty(), "{label}");
            let file = d.join("a.txt");
            let hits = std::rc::Rc::new(std::cell::Cell::new(0));
            let hit = hits.clone();
            sgd_core::native_write::set_failpoint(Some(Box::new(move |step: &str| {
                if step == "abort:locked" {
                    hit.set(hit.get() + 1);
                    std::fs::write(&file, "saved just now\n").unwrap();
                }
                None
            })));
            let done = match what {
                "skip" => git.skip_cherry_pick_as_seen(&place, &seen, None, &cancel).map(drop),
                _ => git.abort_cherry_pick_as_seen(&place, &seen, None, &cancel).map(drop),
            };
            sgd_core::native_write::set_failpoint(None);
            assert_eq!(hits.get(), 1, "{label}: the step was not met");
            let error = done.expect_err(&label).to_string();
            assert!(error.starts_with("The cherry-pick in progress is not where it was"), "{label}: {error}");
            assert!(!error.contains("fatal:"), "{label}: {error}");
            assert_eq!(read(d, "a.txt"), "saved just now\n", "{label}");
            assert!(lock_files(d).is_empty(), "{label}: {:?}", lock_files(d));
            let seen = git.read_cherry_pick_state(&place).unwrap().unwrap();
            assert_eq!(git.lost_with_pick(&place, &seen).unwrap().in_conflict, ["a.txt"], "{label}");
        }
    }
}

/// Nothing but its content tells that a file in conflict was changed after the person was asked: it has the size and the time
/// that it had. It was changed before the abort, or when the abort had taken it over already. The abort reads each of them
/// again.
#[test]
fn a_conflict_changed_in_its_old_size_and_time_is_not_thrown_away() {
    let git = native_dated(T0 + 100);
    let cancel = Cancel::new();
    let large = |last: u8| [vec![b'a'; 9 << 20], vec![last, b'\n']].concat();
    let rows = [
        ("written again", b"mine 1\n".to_vec(), b"mine 2\n".to_vec()),
        ("another file", b"mine 1\n".to_vec(), b"mine 2\n".to_vec()),
        ("converted", b"mine 1\r\n".to_vec(), b"mine 2\r\n".to_vec()),
        ("large", large(b'1'), large(b'2')),
    ];
    for what in ["merge", "skip", "abort"] {
        for (row, shown, changed) in &rows {
            for taken_over in [false, true] {
                let label = format!("{what}, {row}, taken over {taken_over}");
                let (_sb, pair) = merging("seen_same_size");
                let (d, place) = (&pair.native, pair.location());
                if *row == "converted" {
                    write(&git_dir(d), "info/attributes", "a.txt text eol=crlf\n");
                }
                git_ok(d, &["merge", "--abort"]);
                let begin: &[&str] = if what == "merge" { &["merge", "-q", "side"] } else { &["cherry-pick", "side"] };
                assert!(!git_dated_try(d, T0 + 40, begin).ok(), "{label}");
                let file = d.join("a.txt");
                std::fs::write(&file, shown).unwrap();

                let (content, aside) = (changed.clone(), git_dir(d).join("aside"));
                let (to, is_another) = (file.clone(), *row == "another file");
                let change = move || {
                    let time = std::fs::metadata(&to).unwrap().modified().unwrap();
                    let written = if is_another { &aside } else { &to };
                    std::fs::write(written, &content).unwrap();
                    std::fs::File::options().write(true).open(written).unwrap().set_modified(time).unwrap();
                    if is_another {
                        std::fs::rename(written, &to).unwrap();
                    }
                };
                let merge = (what == "merge").then(|| git.merge_to_abort(&place).unwrap());
                let pick = (what != "merge").then(|| git.read_cherry_pick_state(&place).unwrap().unwrap());
                let lost = match (&merge, &pick) {
                    (Some(merge), _) => merge.lost.clone(),
                    (_, pick) => git.lost_with_pick(&place, pick.as_ref().unwrap()).unwrap().in_conflict,
                };
                assert_eq!(lost, ["a.txt"], "{label}");
                let hits = std::rc::Rc::new(std::cell::Cell::new(0));
                if taken_over {
                    let hit = hits.clone();
                    sgd_core::native_write::set_failpoint(Some(Box::new(move |step: &str| {
                        if step == "abort:between" {
                            hit.set(hit.get() + 1);
                            change();
                        }
                        None
                    })));
                } else {
                    change();
                }
                let done = match (&merge, &pick) {
                    (Some(merge), _) => git.abort_merge_as_seen(&place, merge, None, &cancel).map(drop),
                    (_, Some(pick)) if what == "skip" => {
                        git.skip_cherry_pick_as_seen(&place, pick, None, &cancel).map(drop)
                    }
                    (_, pick) => git.abort_cherry_pick_as_seen(&place, pick.as_ref().unwrap(), None, &cancel).map(drop),
                };
                sgd_core::native_write::set_failpoint(None);
                assert_eq!(hits.get(), usize::from(taken_over), "{label}: the step was not met");
                let error = done.expect_err(&label).to_string();
                let words = match what {
                    "merge" => "error: the merge in progress is not as it was when it was shown. Nothing was changed",
                    _ => "The cherry-pick in progress is not where it was when it was shown. Nothing was changed",
                };
                assert!(error.starts_with(words), "{label}: {error}");
                assert!(std::fs::read(&file).unwrap() == *changed, "{label}: what was written is gone");
                assert!(lock_files(d).is_empty(), "{label}: {:?}", lock_files(d));
                let in_progress = if what == "merge" { "MERGE_HEAD" } else { "CHERRY_PICK_HEAD" };
                assert!(git_dir(d).join(in_progress).is_file(), "{label}");
            }
        }
    }
}

/// A file in conflict whose folder has the name of a file (or a link) in HEAD, and the other way round. With HEAD's file at the
/// folder's name Git does not give up the pick at all (`Entry 'f/a' not uptodate`, edited or not). This engine does, and asks
/// the person first: the edited file is named, a call that was made before the edit changes nothing, and one that names it
/// takes the file. A file that Git does not know, in the folder that has to make room, stays whatever was agreed to.
#[test]
fn an_edited_conflict_is_named_where_a_file_and_a_folder_have_one_name() {
    let git = native_dated(T0 + 100);
    let cancel = Cancel::new();
    let kinds: &[&str] =
        if cfg!(unix) { &["nothing", "file", "link", "folder"] } else { &["nothing", "file", "folder"] };
    let mut tried = std::collections::BTreeMap::<(&str, &str), usize>::new();
    for &head in kinds {
        for what in ["skip", "abort", "merge"] {
            for by_git in [true, false] {
                // (the built-in engine does not begin such a pick or merge, so the others were stopped by Git)
                if !by_git && head != "nothing" {
                    continue;
                }
                let begin = |d: &Path, place: &sgd_core::RepositoryLocation| {
                    let conflict = if head == "folder" { "f" } else { "f/a" };
                    write(d, conflict, "1\n2\n3\n4\n5\n");
                    write(d, "k", "k\n");
                    git_ok(d, &["add", "-A"]);
                    git_dated_ok(d, T0, &["commit", "-q", "-m", "base"]);
                    git_ok(d, &["switch", "-q", "-c", "side"]);
                    write(d, conflict, "1\n2\n3\n4\n5\npicked\n");
                    git_dated_ok(d, T0 + 10, &["commit", "-q", "-a", "-m", "side"]);
                    git_ok(d, &["switch", "-q", "main"]);
                    git_ok(d, &["rm", "-q", conflict]);
                    match head {
                        "file" => write(d, "f", "own\n"),
                        "folder" => write(d, "f/own", "own\n"),
                        #[cfg(unix)]
                        "link" => std::os::unix::fs::symlink("k", d.join("f")).unwrap(),
                        _ => {}
                    }
                    git_ok(d, &["add", "-A"]);
                    git_dated_ok(d, T0 + 20, &["commit", "-q", "-m", "main"]);
                    if by_git {
                        let verb = if what == "merge" { "merge" } else { "cherry-pick" };
                        assert!(!git_dated_try(d, T0 + 30, &[verb, "side"]).ok());
                    } else if what == "merge" {
                        git.merge_branch(place, "main", &head_id(d), "side", None, &cancel).unwrap_err();
                    } else {
                        let side = [git_ok(d, &["rev-parse", "side"]).trim().to_string()];
                        let options = CherryPickOptions { record_origin: false, no_commit: false, mainline: None };
                        assert!(!git.cherry_pick(place, &side, &options, None, &cancel).unwrap().completed());
                    }
                };
                // the files in conflict that are on the disk, each edited in a repository of its own
                let sb = Sandbox::new(&format!("seen_one_name_{head}_{what}_{by_git}"));
                let unmerged = |d: &Path| -> Vec<String> {
                    let mut names: Vec<String> =
                        git_ok(d, &["diff", "--name-only", "--diff-filter=U"]).lines().map(str::to_string).collect();
                    names.retain(|name| std::fs::symlink_metadata(d.join(name)).is_ok_and(|meta| meta.is_file()));
                    names.dedup();
                    names
                };
                let first = Pair::empty(&sb).native;
                begin(&first, &location(&first));
                for (at, edited) in unmerged(&first).iter().enumerate() {
                    let label = format!("HEAD has {head}, {what}, stopped by Git {by_git}, {edited}");
                    let sb = Sandbox::new(&format!("seen_one_name_{head}_{what}_{by_git}_{at}"));
                    let d = &Pair::empty(&sb).native;
                    let place = location(d);
                    begin(d, &place);
                    let start = snapshot(d);
                    // what is lost, and the call of a person who saw that
                    type Call<'a> = Box<dyn Fn() -> Result<(), String> + 'a>;
                    let look = || -> (Vec<String>, Call<'_>) {
                        let said = |error: anyhow::Error| format!("{error:#}");
                        if what == "merge" {
                            let seen = git.merge_to_abort(&place).unwrap();
                            let (git, place, cancel) = (&git, &place, &cancel);
                            let lost = seen.lost.clone();
                            let call =
                                move || git.abort_merge_as_seen(place, &seen, None, cancel).map(drop).map_err(said);
                            return (lost, Box::new(call));
                        }
                        let seen = git.read_cherry_pick_state(&place).unwrap().unwrap();
                        let lost = git.lost_with_pick(&place, &seen).unwrap();
                        assert!(lost.staged.is_empty(), "{label}: {:?}", lost.staged);
                        let (git, place, cancel) = (&git, &place, &cancel);
                        let call = move || match what {
                            "skip" => git.skip_cherry_pick_as_seen(place, &seen, None, cancel).map(drop).map_err(said),
                            _ => git.abort_cherry_pick_as_seen(place, &seen, None, cancel).map(drop).map_err(said),
                        };
                        (lost.in_conflict, Box::new(call))
                    };
                    let (lost, before_the_edit) = look();
                    assert!(lost.is_empty(), "{label}: {lost:?}");
                    write(d, edited, &format!("{}my edit\n", read(d, edited)));
                    let edit = snapshot(d);
                    before_the_edit().expect_err(&label);
                    assert_eq!(snapshot(d), edit, "{label}: refused, and something changed");
                    if what == "merge" {
                        git.abort_merge(&place, &[], None, &cancel).expect_err(&label);
                        assert_eq!(snapshot(d), edit, "{label}: refused, and something changed");
                    }
                    let (lost, _) = look();
                    assert_eq!(lost, std::slice::from_ref(edited), "{label}");

                    // the person's own file, in the folder that has to make room for HEAD's file, or that just goes
                    if head != "folder" {
                        write(d, "f/mine", "mine\n");
                        let mine = snapshot(d);
                        let (lost, agreed) = look();
                        assert_eq!(lost, std::slice::from_ref(edited), "{label}");
                        let done = agreed();
                        assert_eq!(done.is_ok(), head == "nothing", "{label}: {done:?}");
                        assert_eq!(read(d, "f/mine"), "mine\n", "{label}");
                        if done.is_err() {
                            assert_eq!(snapshot(d), mine, "{label}: refused, and something changed");
                            std::fs::remove_file(d.join("f/mine")).unwrap();
                        }
                    }
                    if head != "nothing" {
                        look().1().unwrap_or_else(|error| panic!("{label}: {error}"));
                        assert_eq!(git_ok(d, &["status", "--porcelain"]), "", "{label}");
                    }
                    assert_ne!(snapshot(d), start, "{label}");
                    assert!(lock_files(d).is_empty(), "{label}: {:?}", lock_files(d));
                    *tried.entry((head, what)).or_default() += 1;
                }
            }
        }
    }
    println!("tried: {tried:?}");
    assert_eq!(tried.len(), kinds.len() * 3, "{tried:?}");
}
