//! Every write of the engine, in a process of its own that is killed (SIGKILL) at each of the write's steps: Git still reads
//! the repository, nothing that a person had is gone, and the same write can be made again, or says what is in its way.

#![cfg(unix)]

mod common;
#[path = "common/formats.rs"]
mod formats;
#[path = "common/writes.rs"]
mod writes;

use common::{native, run, run_input};
use formats::Kind;
use sgd_core::Cancel;
use sgd_core::native_write::set_failpoint;
use std::collections::BTreeSet;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};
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
    "apply_speed_up",
    "remove_speed_up",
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
    rows.push(after(sparse_with_settings, "add_worktree beside a sparse checkout", |git, on| {
        let path = on.fixture.sandbox.path(&["added"]);
        git.add_worktree(&on.repo, &path, "added", Some("main"), None, &Cancel::new())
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
    let (name, at, folder) = (parts[0], parts[1].to_string(), Path::new(parts[2]));
    let scene = std::mem::ManuallyDrop::new(Scene::there(Kind::FilesSha1, folder));
    let row = rows().into_iter().find(|row| row.name == name).unwrap();
    let mut count = 0;
    let hook = move |step: &str| {
        println!("STEP|{step}");
        if step == at || count.to_string() == at {
            // SAFETY: a signal to this process
            unsafe { libc::kill(libc::getpid(), libc::SIGKILL) };
            unreachable!("killed");
        }
        count += 1;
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

/// `at`: the number or the name of the step it is killed at.
fn in_a_process(name: &str, at: &str, folder: &Path) -> Output {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "does_one_write", "--nocapture", "--test-threads=1"])
        .env(TASK, format!("{name}\n{at}\n{}", folder.display()))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let begun = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if begun.elapsed() > Duration::from_secs(60) {
            child.kill().unwrap();
            panic!("{name} {at}: no answer in a minute: {:?}", child.wait_with_output());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    child.wait_with_output().unwrap()
}

fn lines_of(output: &Output, start: &str) -> Vec<String> {
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    // (the test program's own words can stand before the first)
    text.lines().filter_map(|line| line.split_once(start)).map(|(_, rest)| rest.to_string()).collect()
}

fn copy(from: &Path, to: &Path) {
    let _ = std::fs::remove_dir_all(to);
    assert!(Command::new("cp").arg("-a").args([from, to]).status().unwrap().success());
}

/// What Git says of a checkout, without a word that stops the test.
fn ask(folder: &Path, args: &[&str]) -> String {
    let Ok(output) = common::command().current_dir(folder).args(args).output() else {
        return format!("[no folder {}]", folder.display());
    };
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    if !output.status.success() {
        text.push_str(&format!("[{:?}] {}", output.status.code(), String::from_utf8_lossy(&output.stderr)));
    }
    text
}

fn checkouts(scene: &Scene) -> [PathBuf; 3] {
    [&scene.fixture.repo, &scene.fixture.side, &scene.fixture.stopped].map(PathBuf::clone)
}

/// Files below `folder`, by their path in it; not those in a `.git`.
fn files(folder: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut open = vec![folder.to_path_buf()];
    while let Some(next) = open.pop() {
        for entry in std::fs::read_dir(&next).into_iter().flatten().flatten() {
            match entry.file_type().unwrap() {
                kind if kind.is_dir() && entry.file_name() != ".git" && !entry.path().join("HEAD").exists() => {
                    open.push(entry.path())
                }
                kind if kind.is_file() && entry.file_name() != ".git" => found.push(entry.path()),
                _ => (),
            }
        }
    }
    found
}

/// What a person has: the commits that names and logs lead to, what is staged, and the contents of the files.
fn belongings(scene: &Scene) -> BTreeSet<String> {
    let repo = &scene.fixture.repo;
    let mut held = BTreeSet::new();
    let reached = ask(repo, &["rev-list", "--objects", "--no-object-names", "--all", "--reflog", "--indexed-objects"]);
    held.extend(reached.lines().map(String::from));
    let mut paths = String::new();
    for checkout in checkouts(scene).iter().filter(|folder| folder.exists()) {
        held.extend(ask(checkout, &["ls-files", "-s"]).lines().filter_map(|l| l.split(' ').nth(1)).map(String::from));
        held.extend(ask(checkout, &["rev-parse", "HEAD"]).lines().map(String::from));
        for file in files(checkout) {
            paths.push_str(&format!("{}\n", file.display()));
        }
    }
    held.extend(run_input(repo, &paths, &["hash-object", "--no-filters", "--stdin-paths"]).lines().map(String::from));
    // the contents that pointers name
    for file in files(&repo.join(".git/lfs/objects")) {
        held.extend(ask(repo, &["hash-object", "--no-filters", &file.to_string_lossy()]).lines().map(String::from));
    }
    held
}

/// How things stand: names, checkouts, what is changed there, what is in progress.
fn standing(scene: &Scene) -> String {
    let repo = &scene.fixture.repo;
    let mut text = ask(repo, &["for-each-ref", "--format=%(refname) %(objectname) %(symref)"]);
    text += &ask(repo, &["stash", "list", "--format=%gd %gs %T"]);
    text += &ask(repo, &["config", "--local", "--list"]);
    text += &ask(repo, &["worktree", "list", "--porcelain"]);
    for checkout in checkouts(scene).iter().filter(|folder| folder.exists()) {
        text += &ask(checkout, &["status", "--porcelain=v2", "--branch", "--untracked-files=all"]);
        for name in ["MERGE_HEAD", "CHERRY_PICK_HEAD", "MERGE_MSG", "sequencer", "sgd-merging", "sgd-switching"] {
            let place = ask(checkout, &["rev-parse", "--path-format=absolute", "--git-path", name]);
            if Path::new(place.trim()).exists() {
                text += &format!("{name}\n");
            }
        }
    }
    text
}

/// What the second has otherwise.
fn difference(wanted: &str, found: &str) -> String {
    let (a, b): (BTreeSet<&str>, BTreeSet<&str>) = (wanted.lines().collect(), found.lines().collect());
    let missing = a.difference(&b).map(|line| format!("-{line}"));
    missing.chain(b.difference(&a).map(|line| format!("+{line}"))).collect::<Vec<_>>().join(" ; ")
}

fn locks(folder: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut open = vec![folder.to_path_buf()];
    while let Some(next) = open.pop() {
        for entry in std::fs::read_dir(&next).into_iter().flatten().flatten() {
            let path = entry.path();
            match entry.file_type().unwrap().is_dir() {
                true => open.push(path),
                false if path.extension().is_some_and(|end| end == "lock") => {
                    found.push(path.strip_prefix(folder).unwrap().display().to_string())
                }
                false => (),
            }
        }
    }
    found.sort();
    found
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
        if !added.exists() && standing(scene) != before {
            wrong.push(format!("{who}: {}", difference(before, &standing(scene))));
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
    // (how many there are of a kind, and in which order, can differ a little from run to run: the name is the child's)
    let every = std::env::var_os("SGD_KILL_ALL").is_some();
    let kind = |step: &str| step.rsplit_once(':').map_or(step, |(kind, _)| kind).to_string();
    let mut kinds = BTreeSet::new();
    let chosen: Vec<usize> = (0..steps.len()).filter(|at| kinds.insert(kind(&steps[*at])) || every).collect();
    let mut report = Vec::new();
    if lines_of(&whole, "ANSWER|") != ["done"] {
        return vec![format!("! {name}: the write itself: {whole:?}")];
    }
    let (after, left) = (standing(&scene), belongings(&scene));
    if steps.is_empty() {
        report.push(format!("  {name}: has no steps"));
    }
    for at in chosen {
        copy(&kept, &folder);
        let output = in_a_process(name, &at.to_string(), &folder);
        let step = lines_of(&output, "STEP|").pop().unwrap_or_default();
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
        let lost: Vec<&String> =
            lost.into_iter().chain(had.intersection(&left).filter(|id| !at_the_end.contains(*id))).collect();
        let last = again.rsplit(" THEN ").next().unwrap();
        let is_whole = now == "as after" || last == "done" && then == "as after";
        // (killed after the stash was made and before its record: the second try makes the same stash again)
        let is_twice = name.starts_with("stash") && last == "done" && newest_stash_is_there_twice(&scene.fixture.repo);
        let is_told = TOLD.iter().any(|(write, words)| *write == name && last.contains(words));
        let wrong = !stays_in_the_way.is_empty()
            || !lost.is_empty()
            || !checked.trim().is_empty()
            || !still.is_empty()
            || !(is_whole || is_twice || is_told);
        report.push(format!(
            "{} {name} | {step} | {now} | locks {locked:?} | lost {lost:?} | fsck {:?} | again: {again} | {then} | locks {still:?} | {stays_in_the_way:?}",
            if wrong { "!" } else { " " },
            checked.trim(),
        ));
    }
    report
}

/// The two newest stashes have the same files, staged files and untracked files.
fn newest_stash_is_there_twice(repo: &Path) -> bool {
    let trees = |stash: &str| {
        let tree = |part: &str| ask(repo, &["rev-parse", "--verify", "--quiet", &format!("{stash}{part}^{{tree}}")]);
        ["", "^2", "^3"].map(tree)
    };
    let newest = trees("stash@{0}");
    !newest[0].contains("[Some(") && newest == trees("stash@{1}")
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
    ("move_worktree", "cannot move working tree"),
    ("check_out_recorded_submodules", "Your local changes to the following files would be overwritten by checkout"),
    ("check_out_latest_submodule", "Your local changes to the following files would be overwritten by checkout"),
    ("remove_submodule", "please stage your changes to .gitmodules"),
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
