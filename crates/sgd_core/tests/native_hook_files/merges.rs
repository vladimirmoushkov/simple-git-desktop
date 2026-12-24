//! `reference-transaction` for merges and cherry-picks, with what goes on with them and what takes them back: what the
//! hook hears, and what a no or a Cancel at each question leaves. (A Cancel at the last one, the end of `CHERRY_PICK_HEAD` or
//! `AUTO_MERGE`, only ends the hook.)

use super::*;
use sgd_core::CherryPickOptions;
use sgd_core::native_write::CommitRequest;
use std::sync::atomic::Ordering::Relaxed;

/// `side` adds a file, `clash` changes the same line as `main`, `ahead` is `main` and two commits.
fn branches(work: &Path) {
    let commit = |branch: &str, file: &str, text: &str| {
        write(work, file, text);
        git_ok(work, &["add", file]);
        git_dated_ok(work, T0 + 10, &["commit", "-q", "-m", &format!("{branch}: {file}")]);
    };
    git_ok(work, &["switch", "-q", "-c", "side"]);
    commit("side", "s", "side\n");
    git_ok(work, &["switch", "-q", "-c", "clash", "main"]);
    commit("clash", "a", "clash\n");
    git_ok(work, &["switch", "-q", "main"]);
    commit("main", "a", "main\n");
    git_ok(work, &["switch", "-q", "-c", "ahead"]);
    commit("ahead", "one", "1\n");
    commit("ahead", "two", "2\n");
    git_ok(work, &["switch", "-q", "main"]);
}

fn merging(work: &Path) {
    branches(work);
    assert!(!git_try(work, &["merge", "-q", "clash"]).ok());
}

fn merge_resolved(work: &Path) {
    merging(work);
    resolved(work);
}

/// With changes of the person's put aside, which come back.
fn merging_aside(work: &Path) {
    branches(work);
    write(work, "b", "mine\n");
    assert!(!git_try(work, &["merge", "-q", "--autostash", "clash"]).ok());
    assert!(work.join(".git/MERGE_AUTOSTASH").exists());
}

/// The same, and they cannot come back: they go to the stash list.
fn merging_aside_in_the_way(work: &Path) {
    merging_aside(work);
    write(work, "b", "in the way\n");
}

fn picking(work: &Path) {
    branches(work);
    assert!(!git_try(work, &["cherry-pick", "clash"]).ok());
}

fn pick_resolved(work: &Path) {
    picking(work);
    resolved(work);
}

/// `side` is picked, `clash` stopped, `ahead` is still to do.
fn picking_three(work: &Path) {
    branches(work);
    assert!(!git_try(work, &["cherry-pick", "side", "clash", "ahead"]).ok());
}

fn three_resolved(work: &Path) {
    picking_three(work);
    resolved(work);
}

fn resolved(work: &Path) {
    write(work, "a", "resolved\n");
    git_ok(work, &["add", "a"]);
}

fn id(work: &Path, name: &str) -> String {
    git_ok(work, &["rev-parse", "--verify", "-q", name]).trim().to_string()
}

/// What is run on the engine's side; an operation that stops says so in an error, as Git does.
type Run = fn(&Git, &RepositoryLocation, &Path, &Cancel) -> anyhow::Result<()>;

fn merge(git: &Git, location: &RepositoryLocation, work: &Path, source: &str, cancel: &Cancel) -> anyhow::Result<()> {
    let notices = sgd_core::native_write::merge_branch_with_notices(
        git,
        location,
        "main",
        &id(work, "main"),
        source,
        None,
        cancel,
    )?;
    if notices.is_empty() { Ok(()) } else { Err(anyhow::anyhow!("notices: {}", notices.join("\n"))) }
}

fn ended(result: anyhow::Result<sgd_core::CherryPickResult>) -> anyhow::Result<()> {
    let result = result?;
    match result.stop {
        Some(_) => Err(anyhow::anyhow!("stopped: {}", result.message)),
        None => Ok(()),
    }
}

fn pick(
    git: &Git,
    location: &RepositoryLocation,
    work: &Path,
    names: &[&str],
    no_commit: bool,
    cancel: &Cancel,
) -> anyhow::Result<()> {
    let ids: Vec<String> = names.iter().map(|name| id(work, name)).collect();
    let options = CherryPickOptions { no_commit, ..CherryPickOptions::default() };
    ended(git.cherry_pick(location, &ids, &options, None, cancel))
}

const MERGE: Run = |git, location, work, cancel| merge(git, location, work, "side", cancel);
const MERGE_CLASH: Run = |git, location, work, cancel| merge(git, location, work, "clash", cancel);
const FORWARD: Run = |git, location, work, cancel| merge(git, location, work, "ahead", cancel);
const PICK: Run = |git, location, work, cancel| pick(git, location, work, &["side"], false, cancel);
const PICK_TWO: Run = |git, location, work, cancel| pick(git, location, work, &["side", "ahead"], false, cancel);
const PICK_CLASH: Run = |git, location, work, cancel| pick(git, location, work, &["clash"], false, cancel);
const PICK_EMPTY: Run = |git, location, work, cancel| pick(git, location, work, &["main"], false, cancel);
const PICK_STAGE: Run = |git, location, work, cancel| pick(git, location, work, &["side"], true, cancel);
const CONTINUE: Run = |git, location, _, cancel| ended(git.continue_cherry_pick(location, None, cancel));
const SKIP: Run = |git, location, _, cancel| ended(git.skip_cherry_pick(location, None, cancel));
const ABORT_PICK: Run = |git, location, _, cancel| git.abort_cherry_pick(location, None, cancel).map(drop);
const ABORT_MERGE: Run = |git, location, _, cancel| {
    let notices = git.abort_merge(location, &git.count_lost_with_merge(location)?, None, cancel)?;
    if notices.is_empty() { Ok(()) } else { Err(anyhow::anyhow!("notices: {}", notices.join("\n"))) }
};
const ABORT_ASIDE: Run =
    |git, location, _, cancel| git.abort_merge(location, &git.count_lost_with_merge(location)?, None, cancel).map(drop);
const COMMIT: Run = |git, location, _, cancel| {
    let request = CommitRequest { message: "ended".into(), default_identity: None };
    sgd_core::native_write::commit(git, location, &request, cancel).map(drop)
};

/// What was told of references, without the ids, and without Git's updates that change nothing: a branch that stays where
/// it is, and the end of an `AUTO_MERGE` that is not there (`auto_merge`: it was at the start).
fn told_of_work(side: &Side, mut auto_merge: bool) -> Vec<String> {
    let mut found = Vec::new();
    for line in side.of("reference-transaction") {
        let words: Vec<&str> = line.split(' ').collect();
        let (state, old, new, name) = (words[1], words[2], words[3], words[4]);
        let none = |id: &str| id.bytes().all(|byte| byte == b'0');
        // (the engine does not tell of `MERGE_AUTOSTASH`)
        if name == "MERGE_AUTOSTASH" || (name == "HEAD" || name.starts_with("refs/")) && old == new {
            continue;
        }
        if name == "AUTO_MERGE" {
            if none(new) && !auto_merge {
                continue;
            }
            if state == "committed" {
                auto_merge = !none(new);
            }
        }
        let shown = |id: &str| if none(id) { "none" } else { "id" };
        found.push(format!("{state} {} {} {name}", shown(old), shown(new)));
    }
    found
}

#[test]
fn merges_and_picks_tell_what_git_tells() {
    let t = Told::new("hookfiles_merges");
    const ABORT: &[&str] = &["cherry-pick", "--abort"];
    const EDITED: &[&str] = &["-c", "core.editor=true", "cherry-pick", "--continue"];
    let cases: [(&str, Prepare, &[&str], Run); 20] = [
        ("merge", branches, &["merge", "-q", "--no-edit", "side"], MERGE),
        ("merge-clash", branches, &["merge", "-q", "--no-edit", "clash"], MERGE_CLASH),
        ("forward", branches, &["merge", "-q", "ahead"], FORWARD),
        ("pick", branches, &["cherry-pick", "side"], PICK),
        ("pick-two", branches, &["cherry-pick", "side", "ahead"], PICK_TWO),
        ("pick-clash", branches, &["cherry-pick", "clash"], PICK_CLASH),
        ("pick-empty", branches, &["cherry-pick", "main"], PICK_EMPTY),
        ("pick-stage", branches, &["cherry-pick", "-n", "side"], PICK_STAGE),
        ("continue", pick_resolved, EDITED, CONTINUE),
        ("continue-three", three_resolved, EDITED, CONTINUE),
        ("skip", picking, &["cherry-pick", "--skip"], SKIP),
        ("skip-three", picking_three, &["cherry-pick", "--skip"], SKIP),
        ("abort", picking, ABORT, ABORT_PICK),
        ("abort-three", picking_three, ABORT, ABORT_PICK),
        ("abort-merge", merging, &["merge", "--abort"], ABORT_MERGE),
        ("abort-resolved", merge_resolved, &["merge", "--abort"], ABORT_MERGE),
        ("abort-aside", merging_aside, &["merge", "--abort"], ABORT_ASIDE),
        ("abort-aside-kept", merging_aside_in_the_way, &["merge", "--abort"], ABORT_ASIDE),
        ("commit-merge", merge_resolved, &["commit", "-q", "-m", "ended"], COMMIT),
        ("commit-pick", pick_resolved, &["commit", "-q", "-m", "ended"], COMMIT),
    ];
    let mut wrong = Vec::new();
    for (name, prepare, command, run) in cases {
        // (a plain function, which `both` takes, cannot carry `run`)
        let git = t.side(&format!("{name}-git"), prepare, None, |work| {
            let out = git_try(work, command);
            if out.ok() { Ok(()) } else { Err(anyhow::anyhow!(out.text())) }
        });
        let engine = t.side(&format!("{name}-engine"), prepare, None, |work| {
            run(&native(), &location(work), work, &Cancel::new())
        });
        let before = !matches!(name, "merge" | "merge-clash" | "forward") && !name.starts_with("pick");
        let (theirs, ours) = (told_of_work(&git, before), told_of_work(&engine, before));
        if git.error.is_some() != engine.error.is_some() || theirs != ours || ours.is_empty() {
            wrong.push(format!(
                "{name}\n Git {:?}\n  {}\n engine {:?}\n  {}",
                git.error,
                theirs.join("\n  "),
                engine.error,
                ours.join("\n  ")
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}

/// Where a no leaves the repository, and what ends it.
#[derive(Clone, Copy)]
enum Left {
    /// Everything but `ORIG_HEAD` (where Git has written it by then) is as it was; the same again goes through.
    AsItWas,
    /// The files are written and staged, nothing is committed, and the operation is in progress: both of these end it.
    Open { go_on: Run, back: Run },
    /// The files are written and staged, and no pick shows.
    Staged,
    /// The commit is made and the pick shows as in progress; this ends it.
    Committed { end: Run },
    /// It is done; only `AUTO_MERGE` stays.
    Done,
    /// The files are back; the same again ends it.
    HalfBack,
}

type Question = (&'static str, Prepare, Run, &'static str, Left);

const ID: &str = "[0-9a-f]*[1-9a-f]*";
const NONE: &str = "0000000000000000000000000000000000000000";

/// Every question: the operation, and the update that is refused, as the hook is told of it.
fn questions() -> Vec<Question> {
    let open_merge = Left::Open { go_on: COMMIT, back: ABORT_MERGE };
    let open_pick = Left::Open { go_on: CONTINUE, back: ABORT_PICK };
    vec![
        ("merge", branches, MERGE, "NONE ID ORIG_HEAD", Left::AsItWas),
        ("merge", branches, MERGE, "NONE ID AUTO_MERGE", Left::AsItWas),
        ("merge", branches, MERGE, "ID ID refs/heads/main", open_merge),
        ("merge", branches, MERGE, "NONE NONE AUTO_MERGE", Left::Done),
        ("merge with a conflict", branches, MERGE_CLASH, "NONE ID AUTO_MERGE", Left::AsItWas),
        ("fast-forward", branches, FORWARD, "NONE ID ORIG_HEAD", Left::AsItWas),
        ("fast-forward", branches, FORWARD, "ID ID refs/heads/main", Left::AsItWas),
        ("pick", branches, PICK, "NONE ID AUTO_MERGE", Left::AsItWas),
        ("pick", branches, PICK, "NONE ID CHERRY_PICK_HEAD", Left::Staged),
        ("pick", branches, PICK, "ID ID refs/heads/main", open_pick),
        ("pick", branches, PICK, "NONE NONE CHERRY_PICK_HEAD", Left::Committed { end: SKIP }),
        ("pick two", branches, PICK_TWO, "NONE NONE CHERRY_PICK_HEAD", Left::Committed { end: SKIP }),
        ("pick two", branches, PICK_TWO, "ID ID refs/heads/main", open_pick),
        ("continue", pick_resolved, CONTINUE, "NONE NONE CHERRY_PICK_HEAD", Left::Committed { end: SKIP }),
        ("continue three", three_resolved, CONTINUE, "NONE NONE CHERRY_PICK_HEAD", Left::Committed { end: SKIP }),
        ("skip", picking, SKIP, "* ID ORIG_HEAD", Left::HalfBack),
        ("skip three", picking_three, SKIP, "NONE NONE CHERRY_PICK_HEAD", Left::HalfBack),
        ("abort", picking, ABORT_PICK, "NONE NONE CHERRY_PICK_HEAD", Left::HalfBack),
        ("abort three", picking_three, ABORT_PICK, "ID ID refs/heads/main", Left::HalfBack),
        ("abort a merge", merging, ABORT_MERGE, "ID ID ORIG_HEAD", Left::HalfBack),
        ("abort a merge", merging, ABORT_MERGE, "NONE NONE AUTO_MERGE", Left::Done),
    ]
}

fn has(work: &Path, name: &str) -> bool {
    work.join(".git").join(name).exists()
}

fn status(work: &Path) -> String {
    git_ok(work, &["status", "--porcelain"])
}

fn subject(work: &Path) -> String {
    git_ok(work, &["log", "-1", "--format=%s %p"]).trim().to_string()
}

/// `ORIG_HEAD` of these is as Git leaves it, and the objects stay.
fn without_orig_head(all: &str) -> Vec<&str> {
    all.lines().filter(|line| !line.replace('\\', "/").contains("/ORIG_HEAD ")).collect()
}

fn each_question(name: &str, hangs: bool) {
    let t = Told::new(name);
    let hang = t.refuse.with_file_name("hang");
    let mut wrong = Vec::new();
    for (number, (name, prepare, run, about, left)) in questions().into_iter().enumerate() {
        for state in ["preparing", "prepared"] {
            // (`preparing` names HEAD for the branch it points at)
            let about = if state == "preparing" { about.replace("refs/heads/main", "HEAD") } else { about.to_string() };
            // (what follows an open one is tried in a repository of its own)
            let ways: &[bool] = if matches!(left, Left::Open { .. }) { &[true, false] } else { &[true] };
            for first in ways {
                let what = format!("{name}, {state} {about}, {first}");
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let work = t.repository(&format!("{number}-{state}-{first}"));
                    prepare(&work);
                    let hooks = t.sandbox.path("hooks").display().to_string();
                    let (location, root) = (location(&work), work.parent().unwrap().to_path_buf());
                    let (before, was) = (everything(&root), subject(&work));
                    git_ok(&work, &["config", "core.hooksPath", &hooks]);
                    let word = format!("{state} {about}").replace("NONE", NONE).replace("ID", ID);
                    let _ = std::fs::remove_file(&t.log);
                    std::fs::write(if hangs { &hang } else { &t.refuse }, word).unwrap();
                    let cancel = Cancel::new();
                    let done = std::sync::atomic::AtomicBool::new(false);
                    let error = std::thread::scope(|scope| {
                        if hangs {
                            scope.spawn(|| {
                                for _ in 0..3000 {
                                    if t.refuse.with_file_name("hanging").exists() || done.load(Relaxed) {
                                        break;
                                    }
                                    std::thread::sleep(std::time::Duration::from_millis(10));
                                }
                                cancel.cancel();
                            });
                        }
                        let ended = run(&native(), &location, &work, &cancel);
                        done.store(true, Relaxed);
                        ended
                    });
                    let asked = !hangs || t.refuse.with_file_name("hanging").exists();
                    for file in [&hang, &t.refuse, &t.refuse.with_file_name("hanging")] {
                        let _ = std::fs::remove_file(file);
                    }
                    let told = std::fs::read_to_string(&t.log).unwrap_or_default();
                    assert!(asked, "the question was not asked: {told}");
                    git_ok(&work, &["config", "--unset", "core.hooksPath"]);
                    if hangs && about.starts_with("NONE NONE") {
                        // it was all done: a Cancel ends the hook, and nothing goes on showing as in progress
                        assert!(!has(&work, "MERGE_HEAD") && !has(&work, "CHERRY_PICK_HEAD"));
                        assert!(name.starts_with("pick") || !has(&work, "AUTO_MERGE"));
                        assert_eq!(status(&work), "");
                        assert_eq!(subject(&work) != was, !name.starts_with("abort") && !name.starts_with("skip"));
                        // (what is still to pick is not begun)
                        assert_eq!(
                            has(&work, "sequencer"),
                            matches!(name, "pick two" | "continue three" | "skip three")
                        );
                        match error {
                            Ok(()) => assert!(!has(&work, "sequencer")),
                            Err(error) => {
                                assert!(format!("{error:#}").contains("cancelled before the next pick"), "{error:#}")
                            }
                        }
                        return;
                    }
                    let error = format!("{:#}", error.expect_err("it is said"));
                    if hangs {
                        assert!(error.to_lowercase().contains("cancel"), "{error}");
                    } else {
                        assert!(error.contains("told-no"), "{error}");
                    }
                    let again = |run: Run| run(&native(), &location, &work, &Cancel::new());
                    match left {
                        Left::AsItWas => {
                            let after = everything(&root);
                            assert_eq!(without_orig_head(&after), without_orig_head(&before));
                            assert_eq!(again(run).is_ok(), name != "merge with a conflict");
                        }
                        Left::Open { go_on, back } => {
                            assert!(error.contains("in progress") && error.to_lowercase().contains("abort"), "{error}");
                            assert_eq!((subject(&work), status(&work)), (was.clone(), "A  s\n".to_string()));
                            assert!(has(&work, "MERGE_HEAD") || has(&work, "CHERRY_PICK_HEAD"));
                            if *first {
                                again(go_on).unwrap();
                                assert_ne!(subject(&work), was);
                                let parents = git_ok(&work, &["log", "-1", "--format=%p"]);
                                assert_eq!(parents.split_whitespace().count(), if name == "merge" { 2 } else { 1 });
                            } else {
                                again(back).unwrap();
                                assert_eq!(subject(&work), was);
                            }
                            assert_eq!(status(&work), "");
                            assert!(
                                !has(&work, "MERGE_HEAD")
                                    && !has(&work, "CHERRY_PICK_HEAD")
                                    && !has(&work, "sequencer")
                            );
                        }
                        Left::Staged => {
                            assert_eq!((subject(&work), status(&work)), (was, "A  s\n".to_string()));
                            assert!(!has(&work, "CHERRY_PICK_HEAD") && has(&work, "MERGE_MSG"));
                            assert!(error.contains("do not show as a cherry-pick"), "{error}");
                        }
                        Left::Committed { end } => {
                            assert!(error.contains("The commit was made") && error.contains("Skip"), "{error}");
                            let made = subject(&work);
                            assert_ne!(made, was);
                            assert_eq!(status(&work), "");
                            assert!(has(&work, "CHERRY_PICK_HEAD"));
                            again(end).unwrap();
                            // the commit is still there, with those that were still to pick
                            let subjects = git_ok(&work, &["log", "-4", "--format=%s %p"]);
                            assert!(subjects.contains(&made), "{made}: {subjects}");
                            assert_eq!(
                                subject(&work) != made,
                                matches!(name, "pick two" | "continue three"),
                                "{subjects}"
                            );
                            assert!(!has(&work, "CHERRY_PICK_HEAD") && !has(&work, "sequencer"));
                        }
                        Left::Done => {
                            assert!(error.contains("AUTO_MERGE stays"), "{error}");
                            assert_eq!(status(&work), "");
                            assert!(has(&work, "AUTO_MERGE") && !has(&work, "MERGE_HEAD"));
                            assert_eq!(subject(&work) != was, name == "merge");
                        }
                        Left::HalfBack => {
                            assert!(error.contains("still shows as in progress"), "{error}");
                            assert!(has(&work, "MERGE_HEAD") || has(&work, "CHERRY_PICK_HEAD"));
                            again(run).unwrap();
                            assert_eq!(status(&work), "");
                            assert!(
                                !has(&work, "MERGE_HEAD")
                                    && !has(&work, "CHERRY_PICK_HEAD")
                                    && !has(&work, "sequencer")
                            );
                        }
                    }
                }));
                if let Err(cause) = result {
                    let text = cause.downcast_ref::<String>().cloned();
                    wrong.push(format!("{what}: {}", text.unwrap_or_else(|| "?".into())));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{} wrong\n{}", wrong.len(), wrong.join("\n\n"));
}

#[test]
fn a_no_at_each_question_of_a_merge_or_a_pick_leaves_what_can_be_ended() {
    each_question("hookfiles_merges_no", false);
}

#[test]
fn cancel_at_each_question_of_a_merge_or_a_pick_leaves_what_can_be_ended() {
    each_question("hookfiles_merges_cancel", true);
}

/// A no to `refs/stash` when the changes put aside cannot come back: they stay where they are, and it is said.
#[test]
fn changes_put_aside_are_not_lost_when_the_hook_refuses_the_stash_list() {
    let t = Told::new("hookfiles_aside");
    let work = t.repository("aside");
    merging_aside_in_the_way(&work);
    let stash = std::fs::read_to_string(work.join(".git/MERGE_AUTOSTASH")).unwrap();
    git_ok(&work, &["config", "core.hooksPath", &t.sandbox.path("hooks").display().to_string()]);
    std::fs::write(&t.refuse, "prepared*refs/stash").unwrap();
    let (git, location) = (native(), location(&work));
    let lost = git.count_lost_with_merge(&location).unwrap();
    let said = git.abort_merge(&location, &lost, None, &Cancel::new()).unwrap().join("\n");
    assert!(said.contains(stash.trim()), "{said}");
    assert_eq!(std::fs::read_to_string(work.join(".git/MERGE_AUTOSTASH")).unwrap(), stash);
    assert_eq!(git_ok(&work, &["stash", "list"]), "");
}
