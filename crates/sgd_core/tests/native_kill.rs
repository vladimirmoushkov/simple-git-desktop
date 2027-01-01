//! Every write of the engine, in a process of its own that is killed (SIGKILL) at each of the write's steps: Git still reads
//! the repository, nothing that a person had is gone, and the same write can be made again, or says what is in its way.

#![cfg(unix)]

mod common;
#[path = "common/formats.rs"]
mod formats;
#[path = "common/stands.rs"]
mod stands;
#[path = "common/writes.rs"]
mod writes;

use common::every_step::{EveryStep, Run};
use common::{native, run};
use formats::Kind;
use sgd_core::Cancel;
use sgd_core::native_write::set_failpoint;
use stands::{ask, copy, difference, files, lines_of, locks, newest_stash_is_there_twice};
use std::collections::BTreeSet;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::Output;
use writes::{Row, Scene, after, dated, done, writes};

/// The write, the step it is killed at (none: it only says its steps), and the folder of the scene.
const TASK: &str = "SGD_KILL_TASK";

/// Other names of a write that is in the table, or no write of a repository.
const THE_SAME: &[&str] = &[
    "stage_cancellable",
    "stage_agreed",
    "stage_with_progress",
    "unstage_cancellable",
    "take_conflict_side_noticing",
    "take_conflict_side_with_progress",
    "commit_as_seen",
    "switch_noticing",
    "bring_large_files_for_switch",
    "check_switch_before_stash",
    "merge_branch_noticing",
    "undo_commit_with_placement",
    "undo_commit_agreed",
    "squash_commits_with",
    "continue_cherry_pick_as_seen",
    "skip_cherry_pick_as_seen",
    "abort_cherry_pick_as_seen",
    "abort_cherry_pick_noticing",
    "abort_merge_as_seen",
    "stash_with_progress",
    "apply_stash_with_progress",
    "remove_worktree_with",
    "remove_worktree_with_cancel",
    "fetch_with_progress",
    "fetch_noticing",
    "pull_with_progress",
    "pull_noticing",
    "push_with_progress",
];

fn large_files(scene: &Scene) {
    let (sandbox, repo) = (&scene.fixture.sandbox, &scene.fixture.repo);
    sandbox.write(repo, ".gitattributes", "one.bin filter=lfs -text\ntwo.bin filter=lfs -text\n");
    run(repo, &["add", ".gitattributes"]);
    run(repo, &["commit", "--quiet", "-m", "rules"]);
    for (key, value) in
        [("clean", "git-lfs clean -- %f"), ("smudge", "git-lfs smudge -- %f"), ("process", "git-lfs filter-process")]
    {
        run(repo, &["config", &format!("filter.lfs.{key}"), value]);
    }
    run(repo, &["config", "filter.lfs.required", "true"]);
    sandbox.write(repo, "one.bin", &"one\n".repeat(50_000));
    sandbox.write(repo, "two.bin", &"two\n".repeat(50_000));
}

fn sparse_with_settings(scene: &Scene) {
    let repo = &scene.fixture.repo;
    run(repo, &["config", "extensions.worktreeConfig", "true"]);
    run(repo, &["config", "--worktree", "core.sparseCheckout", "true"]);
    let info = PathBuf::from(ask(repo, &["rev-parse", "--path-format=absolute", "--git-path", "info"]).trim());
    std::fs::create_dir_all(&info).unwrap();
    std::fs::write(info.join("sparse-checkout"), "/*\n!/docs/\n").unwrap();
}

/// A new file, one that is gone, one that is staged and changed further, and one whose line ends a checkout would change.
const EVERY_KIND: &[(&str, char, char)] =
    &[("gone.txt", '.', 'D'), ("lines.txt", '.', 'M'), ("new/one.txt", '?', '?'), ("twice.txt", 'M', 'M')];

fn files_of_every_kind(scene: &Scene) {
    let (sandbox, repo) = (&scene.fixture.sandbox, &scene.fixture.repo);
    for name in ["gone.txt", "lines.txt", "twice.txt"] {
        sandbox.write(repo, name, "one\ntwo\n");
    }
    run(repo, &["add", "gone.txt", "lines.txt", "twice.txt"]);
    run(repo, &["commit", "--quiet", "-m", "more files"]);
    run(repo, &["config", "core.autocrlf", "input"]);
    std::fs::remove_file(repo.join("gone.txt")).unwrap();
    sandbox.write(repo, "lines.txt", "one\r\nchanged\n");
    sandbox.write(repo, "twice.txt", "one\nstaged\n");
    run(repo, &["add", "twice.txt"]);
    sandbox.write(repo, "twice.txt", "one\nand changed\n");
    sandbox.write(repo, "new/one.txt", "only here\n");
}

fn every_kind_discarded(git: &sgd_core::Git, on: &Scene) -> anyhow::Result<sgd_core::Discarded> {
    let files: Vec<sgd_core::Change> = EVERY_KIND
        .iter()
        .map(|(path, index, worktree)| sgd_core::Change {
            is_untracked: *index == '?',
            ..writes::change(path, *index, *worktree)
        })
        .collect();
    let seen = git.discard_preview(&on.repo, &files, sgd_core::DiscardList::Unstaged)?;
    git.discard(&on.repo, &seen, &sgd_core::Keep::AsStash("Discarded: 4 files".to_string()), None, &Cancel::new())
}

/// The first relative path of the repository is written, and before it the settings that say so.
fn relative_paths(scene: &Scene) {
    run(&scene.fixture.repo, &["config", "worktree.useRelativePaths", "true"]);
}

/// The worktree has relative paths already, which lead elsewhere from the new place.
fn relative_side(scene: &Scene) {
    relative_paths(scene);
    run(&scene.fixture.repo, &["worktree", "repair", &scene.fixture.side.to_string_lossy()]);
    assert!(std::fs::read_to_string(scene.fixture.side.join(".git")).unwrap().starts_with("gitdir: ../"));
}

/// A file with LF where the rules of the repository ask for CR LF: Undo of its discard writes the bytes it had itself,
/// after the writer of the working files.
fn a_file_without_crs(scene: &Scene) {
    let (sandbox, repo) = (&scene.fixture.sandbox, &scene.fixture.repo);
    sandbox.write(repo, "lines.txt", "one\ntwo\n");
    run(repo, &["add", "lines.txt"]);
    run(repo, &["commit", "--quiet", "-m", "lines"]);
    run(repo, &["config", "core.autocrlf", "true"]);
    sandbox.write(repo, "lines.txt", "one\nchanged\n");
}

/// The branch `links` has a link where there is another one, where there is a file, and where there is nothing.
fn links_on_a_branch(scene: &Scene) {
    let (sandbox, repo) = (&scene.fixture.sandbox, &scene.fixture.repo);
    let link = |target: &str, name: &str| {
        let _ = std::fs::remove_file(repo.join(name));
        std::os::unix::fs::symlink(target, repo.join(name)).unwrap();
    };
    sandbox.write(repo, "a-file", "a file\n");
    link("a-file", "another-link");
    run(repo, &["add", "a-file", "another-link"]);
    run(repo, &["commit", "--quiet", "-m", "a file and a link"]);
    run(repo, &["switch", "--quiet", "-c", "links"]);
    for name in ["a-file", "another-link", "nothing"] {
        link("elsewhere", name);
    }
    run(repo, &["add", "a-file", "another-link", "nothing"]);
    run(repo, &["commit", "--quiet", "-m", "links"]);
    run(repo, &["switch", "--quiet", "-"]);
}

// (a name that ends in "discard": a kill inside its discard leaves one more copy in the stash list, as for the others)
const BYTES_BACK: &str = "bytes written by undo_discard";

/// So many that their contents go into one pack.
fn many_files(scene: &Scene) {
    for number in 0..120 {
        scene.fixture.sandbox.write(
            &scene.fixture.repo,
            &format!("many/{number}.txt"),
            &format!("one of many: {number}\n"),
        );
    }
}

fn rows() -> Vec<Row> {
    let mut rows = writes();
    rows.retain(|row| !THE_SAME.contains(&row.name));
    rows.push(after(large_files, "stash of large files", |git, on| {
        done(git.stash(&on.repo, Some("a stash"), true, &Cancel::new()))
    }));
    rows.push(after(large_files, "stage of large files", |git, on| {
        let paths = ["one.bin", "two.bin"].map(|path| writes::change(path, '.', 'M'));
        done(git.stage(&on.repo, &paths))
    }));
    rows.push(after(many_files, "stage of many files", |git, on| {
        let paths: Vec<sgd_core::Change> =
            (0..120).map(|number| writes::change(&format!("many/{number}.txt"), '?', '?')).collect();
        done(git.stage(&on.repo, &paths))
    }));
    rows.push(after(links_on_a_branch, "switch to links", |git, on| {
        git.switch(&on.repo, "links", None, &Cancel::new())
    }));
    rows.push(after(sparse_with_settings, "add_worktree beside a sparse checkout", |git, on| {
        let path = on.fixture.sandbox.path(&["added"]);
        git.add_worktree(&on.repo, &path, "added", Some("main"), None, &Cancel::new())
    }));
    rows.push(after(relative_paths, "add_worktree with relative paths", |git, on| {
        let path = on.fixture.sandbox.path(&["added"]);
        git.add_worktree(&on.repo, &path, "added", Some("main"), None, &Cancel::new())
    }));
    rows.push(after(relative_paths, "move_worktree to relative paths", |git, on| {
        git.move_worktree(&on.repo, &on.worktree(&on.fixture.side), &on.fixture.sandbox.path(&["moved"]))
    }));
    rows.push(after(relative_side, "move_worktree with relative paths", |git, on| {
        git.move_worktree(&on.repo, &on.worktree(&on.fixture.side), &on.fixture.sandbox.path(&["moved"]))
    }));
    rows.push(after(files_of_every_kind, "every kind: discard", |git, on| done(every_kind_discarded(git, on))));
    rows.push(after(a_file_without_crs, BYTES_BACK, |git, on| {
        let seen =
            git.discard_preview(&on.repo, &[writes::change("lines.txt", '.', 'M')], sgd_core::DiscardList::Unstaged)?;
        let keep = sgd_core::Keep::AsStash("Discarded: 1 file".to_string());
        let discarded = git.discard(&on.repo, &seen, &keep, None, &Cancel::new())?;
        writes::all_done(git.undo_discard(&on.repo, &discarded, None, &Cancel::new()))
    }));
    rows.push(after(files_of_every_kind, "every kind: undo_discard", |git, on| {
        let discarded = every_kind_discarded(git, on)?;
        writes::all_done(git.undo_discard(&on.repo, &discarded, None, &Cancel::new()))
    }));
    for row in &mut rows {
        if row.name.ends_with("_interrupted_merge") {
            row.before = killed_merge;
        }
    }
    rows
}

/// A merge in `side` whose process was killed.
fn killed_merge(scene: &Scene) {
    let output = in_a_process("merge_branch", "merge:index-saved", &scene.fixture.sandbox.root);
    assert_eq!(output.status.signal(), Some(libc::SIGKILL), "{output:?}");
}

/// The other process.
#[test]
fn does_one_write() {
    let Ok(task) = std::env::var(TASK) else { return };
    let parts: Vec<&str> = task.split('\n').collect();
    let (name, this, folder) = (parts[0], Run::of(parts[1]), Path::new(parts[2]));
    let scene = std::mem::ManuallyDrop::new(Scene::there(Kind::FilesSha1, folder));
    let row = rows().into_iter().find(|row| row.name == name).unwrap();
    let hook = move |step: &str| {
        println!("STEP|{step}");
        if this.is_at(step) {
            // SAFETY: a signal to this process
            unsafe { libc::kill(libc::getpid(), libc::SIGKILL) };
            unreachable!("killed");
        }
        None
    };
    let git = native(dated());
    set_failpoint(Some(Box::new(hook)));
    let result = (row.call)(&git, &scene);
    set_failpoint(None);
    println!("ANSWER|{}", said(&result));
}

fn said(result: &anyhow::Result<()>) -> String {
    match result {
        Ok(()) => "done".to_string(),
        Err(error) => format!("{error:#}").replace('\n', " / "),
    }
}

/// `at`: the step it is killed at, the first one with this name or [`Run::text`].
fn in_a_process(name: &str, at: &str, folder: &Path) -> Output {
    stands::in_a_process("does_one_write", TASK, &format!("{name}\n{at}\n{}", folder.display()))
}

fn checkouts(scene: &Scene) -> [PathBuf; 3] {
    [&scene.fixture.repo, &scene.fixture.side, &scene.fixture.stopped].map(PathBuf::clone)
}

fn belongings(scene: &Scene) -> BTreeSet<String> {
    stands::belongings(&scene.fixture.repo, &checkouts(scene))
}

fn standing(scene: &Scene) -> String {
    stands::standing(&scene.fixture.repo, &checkouts(scene))
}

/// What is wrong with a killed making of a worktree: `git gc` has to work in the repository, the other checkouts are as they
/// were, and the half-made one can be removed, by Git and by the engine. The folder is as the kill left it afterwards.
fn half_made_worktree_that_stays(scene: &Scene, folder: &Path, before: &str) -> Vec<String> {
    let repo = &scene.fixture.repo;
    let git = |args: &[&str]| tried(repo, args);
    let killed = common::Sandbox::new("half");
    let killed = killed.path(&["scene"]);
    copy(folder, &killed);
    let mut wrong = Vec::new();
    let others = || {
        let of = |checkout: &PathBuf| ask(checkout, &["status", "--porcelain=v2", "--untracked-files=all"]);
        [repo, &scene.fixture.side].map(of)
    };
    let now = others();
    for by_git in [true, false] {
        let who = if by_git { "Git" } else { "ours" };
        copy(&killed, folder);
        // (the locks of the program that is gone are the person's to remove, as with Git)
        for lock in locks(folder) {
            std::fs::remove_file(folder.join(lock)).unwrap();
        }
        if let Err(error) = git(&["gc", "--quiet"]) {
            wrong.push(format!("git gc: {error}"));
        }
        let added = scene.fixture.sandbox.path(&["added"]);
        let admin =
            PathBuf::from(ask(repo, &["rev-parse", "--path-format=absolute", "--git-path", "worktrees/added"]).trim());
        if admin.exists() {
            let removed = match by_git {
                true => git(&["worktree", "remove", "--force", "--force", &added.to_string_lossy()]),
                false => (|| {
                    let engine = native(dated());
                    let left = engine.half_made_worktrees(&scene.repo).map_err(|error| format!("{error:#}"))?;
                    if let [half] = &left[..] {
                        assert!(half.is_abandoned && half.folder.as_deref() == Some(added.as_path()), "{half:?}");
                        // (what the kill cut off is named, and nothing but files of the checkout)
                        let lost = engine.lost_with_half_made_worktree(&scene.repo, &half.id);
                        let lost = lost.map_err(|error| format!("{error:#}"))?;
                        let done = engine.remove_half_made_worktree(&scene.repo, &half.id, &lost, false);
                        let stays = done.map(|_| added.exists()).map_err(|error| error.to_string());
                        if stays != Ok(false) {
                            wrong.push(format!("the removal of what is left: {stays:?}"));
                        }
                        return Ok(());
                    }
                    assert!(left.is_empty(), "{left:?}");
                    let listed = engine.worktrees(&scene.repo).map_err(|error| format!("{error:#}"))?;
                    let half =
                        listed.into_iter().find(|worktree| worktree.path.ends_with("added")).ok_or("not listed")?;
                    engine.remove_worktree_with(&scene.repo, &half, 2).map_err(|error| format!("{error:#}"))
                })(),
            };
            // (where there is no whole worktree yet, it goes as one whose folder is gone)
            if let Err(error) = removed {
                println!("  half-made, not removed by {who}: {error}");
                let _ = std::fs::remove_dir_all(&added);
                let _ = std::fs::remove_file(admin.join("locked"));
                if let Err(error) = git(&["worktree", "prune", "--expire", "now"]) {
                    wrong.push(format!("{who}, prune: {error}"));
                }
            }
            if admin.exists() {
                wrong.push(format!("{who}: {} is still there", admin.display()));
            }
        }
        let _ = git(&["branch", "-D", "added"]);
        if others() != now {
            wrong.push(format!("{who}: another checkout changed"));
        }
        // (the extension stays when a making fails, as with Git: `native_relative_worktrees`)
        const STAYS: &str =
            "-core.repositoryformatversion=0 ; +core.repositoryformatversion=1 ; +extensions.relativeworktrees=true";
        let other = difference(before, &standing(scene));
        if !added.exists() && standing(scene) != before && other != STAYS {
            wrong.push(format!("{who}: {other}"));
        }
    }
    copy(&killed, folder);
    wrong
}

fn tried(folder: &Path, args: &[&str]) -> Result<(), String> {
    let output = common::command().current_dir(folder).args(args).output().unwrap();
    if output.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&output.stderr).replace('\n', " / ")) }
}

/// What is wrong with the folders that a killed removal of a submodule or of a half-made worktree leaves in the Git folder: each
/// is in the list, and what a finished removal left goes. `is_final`: the removal was, so that nothing may stay.
fn folders_that_stay(scene: &Scene, is_final: bool) -> Vec<String> {
    let engine = native(dated());
    let mut wrong = Vec::new();
    for left in engine.half_made_worktrees(&scene.repo).unwrap() {
        if left.kind == sgd_core::HalfMadeKind::Leftover {
            match engine.remove_half_made_worktree(&scene.repo, &left.id, &Default::default(), false) {
                Ok(notes) if notes.is_empty() => {}
                other => wrong.push(format!("{left:?}: {other:?}")),
            }
        }
    }
    let listed = engine.half_made_worktrees(&scene.repo).unwrap();
    for entry in std::fs::read_dir(&scene.repo.common_directory).unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        if name.starts_with("sgd-") && (is_final || !listed.iter().any(|left| left.id == name)) {
            wrong.push(format!("{name} is still there"));
        }
    }
    wrong
}

/// One line for each step of one write; each begins with `!` where something is wrong.
fn killed_at_each_step(row: &Row) -> Vec<String> {
    let name = row.name;
    let scene = Scene::new(Kind::FilesSha1, "killed");
    (row.before)(&scene);
    let folder = scene.fixture.sandbox.root.clone();
    let kept = common::Sandbox::new("kept");
    let kept = kept.path(&["scene"]);
    copy(&folder, &kept);
    let (had, before) = (belongings(&scene), standing(&scene));
    let whole = in_a_process(name, "", &folder);
    let steps = lines_of(&whole, "STEP|");
    let mut every = match std::env::var_os("SGD_KILL_ALL") {
        Some(_) => EveryStep::default(),
        None => EveryStep::of_each_kind(),
    };
    let first = every.next().unwrap();
    steps.iter().for_each(|step| assert!(!first.is_at(step)));
    let mut report = Vec::new();
    if lines_of(&whole, "ANSWER|") != ["done"] {
        return vec![format!("! {name}: the write itself: {whole:?}")];
    }
    let (after, left) = (standing(&scene), belongings(&scene));
    // (a write without steps is killed nowhere: that must be known, and still be so)
    let is_known = NO_STEPS.iter().any(|(write, _)| *write == name);
    if steps.is_empty() || is_known {
        let mark = if steps.is_empty() == is_known { " " } else { "!" };
        report.push(format!("{mark} {name}: {} steps, and in the list of those without any: {is_known}", steps.len()));
    }
    if steps.is_empty() {
        return report;
    }
    for run in every {
        copy(&kept, &folder);
        let output = in_a_process(name, &run.text(), &folder);
        for step in lines_of(&output, "STEP|") {
            run.is_at(&step);
        }
        let Some(step) = run.reached().map(|step| step.name) else {
            assert_eq!(lines_of(&output, "ANSWER|"), ["done"], "{name}: {output:?}");
            continue;
        };
        assert_eq!(output.status.signal(), Some(libc::SIGKILL), "{name} at {step}: {output:?}");
        let locked = locks(&folder);
        let now = standing(&scene);
        let now = match () {
            _ if now == before => "as before",
            _ if now == after => "as after",
            _ => "between",
        };
        let checked = ask(&scene.fixture.repo, &["fsck", "--connectivity-only", "--no-dangling", "--no-progress"]);
        let holds = belongings(&scene);
        // (what the write itself lets go is not missed)
        let lost: Vec<&String> = had.intersection(&left).filter(|id| !holds.contains(*id)).collect();
        let mut stays_in_the_way = match name.starts_with("add_worktree") {
            true => half_made_worktree_that_stays(&scene, &folder, &before),
            false => Vec::new(),
        };
        // (in a process of its own again, as after a crash: nothing is remembered of the folder that stood here before)
        let try_again = || {
            let output = in_a_process(name, "", &folder);
            lines_of(&output, "ANSWER|").pop().unwrap_or_else(|| format!("no answer: {output:?}"))
        };
        let mut again = try_again();
        // The person does what the message says: the folder of a submodule that was half written is removed.
        if again.contains("remove the folder, and") {
            let named = again.split('\'').find(|part| scene.fixture.repo.join(part).join(".git").exists()).unwrap();
            std::fs::remove_dir_all(scene.fixture.repo.join(named)).unwrap();
            again = format!("{} THEN {}", again.chars().take(60).collect::<String>(), try_again());
        }
        // And the locks of a program that is gone are removed.
        if !again.ends_with("done") && !locked.is_empty() {
            for lock in locks(&folder) {
                std::fs::remove_file(folder.join(lock)).unwrap();
            }
            again = format!("{} THEN {}", again.chars().take(60).collect::<String>(), try_again());
        }
        if matches!(name, "remove_submodule" | "remove_half_made_worktree") {
            // (between the index and the new name nothing proves that the folder of a submodule is of no use)
            let is_final = name == "remove_half_made_worktree" || step.starts_with("remove-untracked:");
            stays_in_the_way = folders_that_stay(&scene, is_final);
        }
        let stands = standing(&scene);
        let then = match () {
            _ if stands == after => "as after".to_string(),
            _ if stands == before => "as before".to_string(),
            _ => format!("other: {}", difference(&after, &stands)),
        };
        // (the ones of a submodule's own Git folder stay, as with Git, and those that a second try with nothing left to do did
        // not meet)
        let mut still = locks(&folder);
        still.retain(|lock| !lock.contains("/.git/modules/") && again != "done");
        let at_the_end = belongings(&scene);
        let mut lost: Vec<&String> =
            lost.into_iter().chain(had.intersection(&left).filter(|id| !at_the_end.contains(*id))).collect();
        // (a stash has the text of a file, as Git's has, and not the line ends that Git converts: those bytes are an object
        // for Undo, which nothing names)
        if name == "every kind: undo_discard" || name == BYTES_BACK {
            lost.retain(|id| tried(&scene.fixture.repo, &["cat-file", "-e", id]).is_err());
        }
        let last = again.rsplit(" THEN ").next().unwrap();
        let is_whole = now == "as after" || last == "done" && then == "as after";
        let is_copied_twice = name.ends_with("discard") && last == "done" && one_copy_more(&after, &stands);
        // (killed after the stash was made and before its record: the second try makes the same stash again)
        let is_twice = name.starts_with("stash") && last == "done" && newest_stash_is_there_twice(&scene.fixture.repo);
        // (the merge is made: the prepared message alone stays, as with Git, and the second try has nothing to do)
        let is_only_its_message = name == "merge_branch"
            && step == "state-file:MERGE_MSG"
            && last == "done"
            && then == "other: +MERGE_MSG of side";
        let is_told = TOLD.iter().any(|(write, words)| *write == name && last.contains(words));
        let wrong = !stays_in_the_way.is_empty()
            || !lost.is_empty()
            || !checked.trim().is_empty()
            || !still.is_empty()
            || !(is_whole || is_twice || is_copied_twice || is_only_its_message || is_told);
        report.push(format!(
            "{} {name} | {step} | {now} | locks {locked:?} | lost {lost:?} | fsck {:?} | again: {again} | {then} | locks {still:?} | {stays_in_the_way:?}",
            if wrong { "!" } else { " " },
            checked.trim(),
        ));
    }
    report
}

/// Whether `found` is `after` with one more copy of a discard in the stash list: the first try was killed after it had made
/// its copy, and the second made its own, as a second `git stash push` does. (The older copy can have `refs/stash` then.)
fn one_copy_more(after: &str, found: &str) -> bool {
    let entries = |text: &str| {
        let mut lines: Vec<String> = text
            .lines()
            .filter(|line| !line.starts_with("refs/stash "))
            .map(|line| match line.strip_prefix("stash@{").and_then(|rest| rest.split_once("} ")) {
                Some((_, entry)) => format!("stash {entry}"),
                None => line.to_string(),
            })
            .collect();
        lines.sort();
        lines
    };
    let (mut wanted, mut more) = (entries(after), Vec::new());
    for line in entries(found) {
        match wanted.iter().position(|one| *one == line) {
            Some(at) => drop(wanted.remove(at)),
            None => more.push(line),
        }
    }
    wanted.is_empty() && matches!(&more[..], [copy] if copy.starts_with("stash On main: Discarded: "))
}

/// What the second try says where it does not do the rest by itself. Git says the same after it was killed there, unless the
/// words are about a stop of ours.
const TOLD: &[(&str, &str)] = &[
    ("create_branch", "a branch named 'new' already exists"),
    ("merge_branch", "docs/neu.txt"),
    ("merge_branch", "was interrupted. It is in progress again"),
    ("merge_branch", "Git has an operation in progress"),
    ("cherry_pick", "docs/neu.txt"),
    ("cherry_pick", "your local changes would be overwritten by cherry-pick"),
    ("cherry_pick", "Cherry-pick in progress. Finish it first."),
    // (the commit was made: picked again it is empty)
    ("cherry_pick", "is now empty"),
    ("continue_cherry_pick", "You are currently cherry-picking"),
    // (over already, and only the prepared message is left)
    ("skip_cherry_pick", "No cherry-pick is in progress."),
    ("abort_cherry_pick", "no cherry-pick or revert in progress"),
    // (HEAD has moved: the table asks for the undo of the commit that is the last one now)
    ("undo_commit", "done"),
    ("abort_merge", "more would be lost than you confirmed: shared.txt"),
    ("abort_merge", "with space.txt is not tracked"),
    ("stash", "already holds everything that is left in the working folder"),
    ("stash of large files", "already holds everything that is left in the working folder"),
    ("apply_stash", "Your local changes to the following files would be overwritten by merge"),
    ("add_worktree", "a branch named 'added' already exists"),
    ("add_worktree beside a sparse checkout", "a branch named 'added' already exists"),
    ("add_worktree with relative paths", "a branch named 'added' already exists"),
    ("check_out_recorded_submodules", "Your local changes to the following files would be overwritten by checkout"),
    ("check_out_latest_submodule", "Your local changes to the following files would be overwritten by checkout"),
    ("remove_submodule", "please stage your changes to .gitmodules"),
    // (the file is as the discard leaves it already, and what was thrown away is in the stash list: a second try starts
    // from the list of changes as it was before the first)
    ("discard", "changed since it was read"),
    ("undo_discard", "changed since it was read"),
    ("every kind: discard", "changed since it was read"),
    ("every kind: undo_discard", "changed since it was read"),
    (BYTES_BACK, "changed since it was read"),
];

/// The writes that are killed nowhere, and why there is no step in them.
const NO_STEPS: &[(&str, &str)] = &[
    ("forget_interrupted_merge", "one file is removed"),
    ("rewrite_remote", "one reference of the other repository is replaced, by the server's side"),
    ("rewrite_remote_noticing", "as rewrite_remote"),
];

/// One step of each kind; with `SGD_KILL_ALL` every step. `SGD_KILL_ONLY` names the writes.
#[test]
fn a_write_that_is_killed_can_be_made_again_or_says_what_is_left() {
    if std::env::var(TASK).is_ok() {
        return;
    }
    let only = std::env::var("SGD_KILL_ONLY").ok();
    let mut rows = rows();
    rows.retain(|row| only.as_ref().is_none_or(|only| only.split(',').any(|only| only == row.name)));
    assert!(!rows.is_empty());
    let next = std::sync::atomic::AtomicUsize::new(0);
    let report = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..6 {
            scope.spawn(|| {
                while let Some(row) = rows.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                    let lines = killed_at_each_step(row);
                    lines.iter().for_each(|line| println!("KILL{line}"));
                    report.lock().unwrap().extend(lines);
                }
            });
        }
    });
    let report = report.into_inner().unwrap();
    let wrong: Vec<&String> = report.iter().filter(|line| line.starts_with('!')).collect();
    assert!(wrong.is_empty(), "{} of {}:\n{wrong:#?}", wrong.len(), report.len());
    assert!(only.is_some() || report.len() > rows.len() * 2, "{} steps", report.len());
}

/// Between the delete of the file and the taking of its name, Undo of a discard can be killed: that one file is missing
/// then and every other is as it was, and the copy in the stash list has it.
#[test]
fn a_kill_while_undo_writes_the_bytes_leaves_the_copy_in_the_stash_list() {
    if std::env::var(TASK).is_ok() {
        return;
    }
    let scene = Scene::new(Kind::FilesSha1, "bytes-back");
    a_file_without_crs(&scene);
    let repo = &scene.fixture.repo;
    // (the temporary file that the next write takes away is not one of the person's)
    let theirs = |file: &PathBuf| {
        let name = file.file_name().unwrap().to_string_lossy();
        name != "lines.txt" && !name.starts_with(".sgd-write-")
    };
    let others = || files(repo).into_iter().filter(theirs).collect::<std::collections::BTreeSet<_>>();
    let stashes = || ask(repo, &["stash", "list"]).lines().count();
    let (before, copies) = (others(), stashes());
    let output = in_a_process(BYTES_BACK, "undo:name", &scene.fixture.sandbox.root);
    assert_eq!(output.status.signal(), Some(libc::SIGKILL), "{output:?}");
    assert!(!repo.join("lines.txt").exists());
    assert_eq!(others(), before);
    assert_eq!(stashes(), copies + 1);
    assert_eq!(ask(repo, &["show", "stash@{0}:lines.txt"]), "one\nchanged\n");
    // (the lock of the program that is gone is the person's to remove, as with Git)
    std::fs::remove_file(repo.join(".git/index.lock")).unwrap();
    run(repo, &["checkout", "--quiet", "stash@{0}", "--", "lines.txt"]);
    assert_eq!(std::fs::read(repo.join("lines.txt")).unwrap(), b"one\r\nchanged\r\n");
}

/// A kill between the making of a lock and its record in the owner file: nothing proves whose lock it is, so it stays, and
/// the person reads which files, in which folder (this one is a linked worktree's), when to remove them, and that is enough.
#[test]
fn the_locks_that_a_killed_switch_leaves_are_named_with_their_folder_and_removing_them_is_enough() {
    if std::env::var(TASK).is_ok() {
        return;
    }
    let whole = Scene::new(Kind::FilesSha1, "whole");
    let output = in_a_process("switch", "", &whole.fixture.sandbox.root);
    assert_eq!(lines_of(&output, "ANSWER|"), ["done"], "{output:?}");
    let switched = |scene: &Scene| {
        let status = ask(&scene.fixture.side, &["status", "--porcelain=v2", "--branch", "--untracked-files=all"]);
        (status, files(&scene.fixture.side).len())
    };
    for (step, named) in [
        ("switch-owner:HEAD.lock", &["HEAD.lock", "sgd-switch-owner"][..]),
        ("switch-owner:index.lock", &["HEAD.lock", "index.lock", "sgd-switch-owner"]),
    ] {
        let scene = Scene::new(Kind::FilesSha1, "locks");
        let root = &scene.fixture.sandbox.root;
        let had = belongings(&scene);
        let output = in_a_process("switch", step, root);
        assert_eq!(output.status.signal(), Some(libc::SIGKILL), "{step}: {output:?}");
        let said = lines_of(&in_a_process("switch", "", root), "ANSWER|").pop().unwrap();
        let folder = PathBuf::from(ask(&scene.fixture.side, &["rev-parse", "--absolute-git-dir"]).trim());
        for part in [
            "Another program is using this repository",
            "nothing was changed",
            &format!("({} exist)", named.join(" and ")),
            "no other window of this app, terminal or editor is working in this repository",
            &format!("remove those files from the folder {}.", folder.display()),
        ] {
            assert!(said.contains(part), "{step}: {part}: {said}");
        }
        named.iter().for_each(|name| std::fs::remove_file(folder.join(name)).unwrap());
        assert_eq!(lines_of(&in_a_process("switch", "", root), "ANSWER|"), ["done"], "{step}");
        assert_eq!(switched(&scene), switched(&whole), "{step}");
        let holds = belongings(&scene);
        let kept = belongings(&whole);
        let lost: Vec<_> = had.intersection(&kept).filter(|id| !holds.contains(*id)).collect();
        assert!(lost.is_empty(), "{step}: {lost:?}");
    }
}
