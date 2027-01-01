//! A staging of many new contents writes them into one pack, where `git add` writes a file for each. The index is the same as
//! Git's, Git finds no fault in the pack, and whatever stops the staging leaves nothing that is in the way.

mod common;

use common::{Sandbox, command, run, run_with};
use sgd_core::native_write::lock_owner::set_volume_allows_recovery;
use sgd_core::native_write::set_failpoint;
use sgd_core::{Cancel, Change, Git};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::time::{Duration, SystemTime};

/// From so many new contents on there is a pack.
const LIMIT: usize = 100;
/// The steps of a pack, in their order: written, kept, with its name, and with that of its index.
const STEPS: [&str; 4] = ["pack:written", "pack:kept", "pack:named", "pack:seen"];
/// What deletes at once what nothing names.
const REPACKS: [&[&str]; 2] = [&["repack", "-a", "-d", "-q"], &["gc", "-q", "--prune=now"]];
const ENDED: i32 = 77;

fn git() -> Git {
    common::native([])
}

/// Two repositories with the same files: what we do in `ours`, Git does in `theirs`.
struct Scene {
    sandbox: Sandbox,
    ours: PathBuf,
    theirs: PathBuf,
}

impl Scene {
    fn new(name: &str) -> Scene {
        let sandbox = Sandbox::new(name);
        let (ours, theirs) = (sandbox.init("ours"), sandbox.init("theirs"));
        Scene { sandbox, ours, theirs }
    }

    fn write(&self, path: &str, content: &str) {
        for repo in [&self.ours, &self.theirs] {
            self.sandbox.write(repo, path, content);
        }
    }

    /// So many new files, each with a content of its own.
    fn many(&self, folder: &str, count: usize) {
        for number in 0..count {
            self.write(&format!("{folder}/{number}.txt"), &format!("{folder} {number}\n").repeat(1 + number % 7));
        }
    }

    fn stage(&self) -> anyhow::Result<()> {
        stage(&self.ours, &Cancel::new())
    }

    /// Ours and Git have the same in the index, and the same contents; Git finds no fault, and no pack is kept any more.
    fn is_the_same(&self, what: &str) {
        for question in [&["ls-files", "--stage"][..], &["status", "--porcelain=v2"]] {
            assert_eq!(run(&self.ours, question), run(&self.theirs, question), "{what}");
        }
        is_whole(&self.ours, what);
    }

    fn contents_are_the_same(&self, what: &str) {
        let all = |repo: &Path| run(repo, &["cat-file", "--batch-all-objects", "--batch-check"]);
        assert_eq!(all(&self.ours), all(&self.theirs), "{what}");
    }
}

/// Stages every change, as the app does.
fn stage(repo: &Path, cancel: &Cancel) -> anyhow::Result<()> {
    let git = git();
    let at = git.open(repo)?;
    let changes: Vec<Change> =
        git.status(&at)?.changes.into_iter().filter(|change| change.worktree_code != '.').collect();
    git.stage_cancellable(&at, &changes, cancel)
}

/// Commits everything, at the same moment in each repository.
fn commit(repo: &Path, message: &str) {
    run(repo, &["add", "--all"]);
    let dates = ["GIT_AUTHOR_DATE", "GIT_COMMITTER_DATE"].map(|name| (name, "1700000000 +0000"));
    run_with(&dates, repo, &["commit", "-q", "-m", message]);
}

fn unstage(repo: &Path) {
    let git = git();
    let at = git.open(repo).unwrap();
    let changes = git.status(&at).unwrap().changes;
    git.unstage(&at, &changes).unwrap();
}

/// The names in the pack folder that have this ending.
fn packs(repo: &Path, ending: &str) -> Vec<String> {
    let folder = run(repo, &["rev-parse", "--path-format=absolute", "--git-path", "objects/pack"]);
    let entries = std::fs::read_dir(folder.trim()).unwrap();
    let names = entries.map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned());
    let mut names: Vec<String> = names.filter(|name| name.ends_with(ending)).collect();
    names.sort();
    names
}

/// (the number of single files, and of contents in packs)
fn count(repo: &Path) -> (usize, usize) {
    let said = run(repo, &["count-objects", "-v"]);
    let of = |key: &str| said.lines().find_map(|line| line.strip_prefix(key)).unwrap().trim().parse().unwrap();
    (of("count:"), of("in-pack:"))
}

fn is_whole(repo: &Path, what: &str) {
    let checked = command().args(["fsck", "--strict", "--no-dangling"]).current_dir(repo).output().unwrap();
    let said = String::from_utf8_lossy(&[checked.stdout, checked.stderr].concat()).into_owned();
    assert!(checked.status.success() && !said.contains("missing") && !said.contains("error"), "{what}: {said}");
    assert_eq!(packs(repo, ".keep"), [""; 0], "{what}");
    assert!(!packs(repo, "").iter().any(|name| name.starts_with("tmp_")), "{what}: {:?}", packs(repo, ""));
}

/// Runs `act`, and `then` the first time that it is at `step`.
fn at_the_step<T>(step: &'static str, then: impl Fn() -> Option<bool> + 'static, act: impl FnOnce() -> T) -> T {
    let is_done = RefCell::new(false);
    set_failpoint(Some(Box::new(move |now| (now == step && !is_done.replace(true)).then(&then).flatten())));
    let result = act();
    set_failpoint(None);
    result
}

#[test]
fn from_a_hundred_new_contents_on_there_is_one_pack() {
    for files in [LIMIT - 1, LIMIT, LIMIT + 1, 3 * LIMIT] {
        let scene = Scene::new("object_pack_limit");
        scene.many("new", files);
        scene.stage().unwrap();
        run(&scene.theirs, &["add", "--all"]);
        let what = format!("{files} files");
        scene.is_the_same(&what);
        scene.contents_are_the_same(&what);
        assert_eq!(count(&scene.ours), if files < LIMIT { (files, 0) } else { (0, files) }, "{what}");
        for index in packs(&scene.ours, ".idx") {
            run(&scene.ours, &["verify-pack", &format!(".git/objects/pack/{index}")]);
        }
    }
}

/// It is the number of new contents that counts, not that of the files.
#[test]
fn what_is_there_twice_or_already_is_not_in_the_pack() {
    let scene = Scene::new("object_pack_twice");
    for number in 0..LIMIT + 10 {
        scene.write(&format!("same/{number}.txt"), &format!("{}\n", number % (LIMIT - 1)));
    }
    scene.stage().unwrap();
    run(&scene.theirs, &["add", "--all"]);
    scene.is_the_same("few contents");
    assert_eq!(count(&scene.ours), (LIMIT - 1, 0));

    // those are single files now; some more are in a pack, and some in the objects of another repository
    let other = scene.sandbox.init("other");
    for number in 0..30 {
        scene.sandbox.write(&other, &format!("{number}.txt"), &format!("borrowed {number}\n"));
        scene.write(&format!("borrowed/{number}.txt"), &format!("borrowed {number}\n"));
    }
    run(&other, &["add", "--all"]);
    let objects = other.join(".git/objects").to_string_lossy().replace('\\', "/");
    for repo in [&scene.ours, &scene.theirs] {
        scene.sandbox.write(repo, ".git/objects/info/alternates", &format!("{objects}\n"));
    }
    scene.many("packed", 20);
    for repo in [&scene.ours, &scene.theirs] {
        run(repo, &["add", "packed"]);
        run(repo, &["repack", "-q", "-d"]);
        run(repo, &["rm", "-r", "-q", "--cached", "packed"]);
    }
    let before = count(&scene.ours);
    scene.many("new", LIMIT);
    for number in 0..50 {
        scene.write(&format!("again/{number}.txt"), &format!("{number}\n"));
    }
    scene.write("empty", "");
    scene.write("empty too", "");
    scene.stage().unwrap();
    run(&scene.theirs, &["add", "--all"]);
    scene.is_the_same("new and old contents");
    scene.contents_are_the_same("new and old contents");
    assert_eq!(count(&scene.ours), (before.0, before.1 + LIMIT + 1));
}

/// (One large file is one to wait for, as a pack is.)
/// A content of a bit less than 1 MB. Every second one can't be compressed.
fn large_content(number: usize) -> Vec<u8> {
    let mut state = number as u64 + 1;
    let mut next = || {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (state >> 56) as u8
    };
    match number % 2 {
        0 => (0..1_000_000).map(|_| next()).collect(),
        _ => (0..).flat_map(|line| format!("{number} {line}\n").into_bytes()).take(1_000_000).collect(),
    }
}

/// A pack begins only where 100 new contents are held at the same time, and no more than 64 MB are held: what was there before becomes
/// single files then.
#[test]
fn a_few_large_contents_make_no_pack() {
    // (so many large ones, then so many small ones, and so many files with one content)
    for (large, small, same) in [(120, 0, 0), (80, 0, 40), (70, 300, 0)] {
        let scene = Scene::new("object_pack_held");
        for repo in [&scene.ours, &scene.theirs] {
            for number in 0..large {
                std::fs::write(repo.join(format!("large-{number}")), large_content(number)).unwrap();
            }
            for number in 0..same {
                std::fs::write(repo.join(format!("same-{number}")), "the same\n").unwrap();
            }
        }
        scene.many("small", small);
        scene.stage().unwrap();
        run(&scene.theirs, &["add", "--all"]);
        let what = format!("{large} large contents, {small} small ones");
        scene.is_the_same(&what);
        scene.contents_are_the_same(&what);
        let (single, packed) = count(&scene.ours);
        assert_eq!(single + packed, large + small + same.min(1), "{what}");
        // (how many small ones are there when the large ones become files is up to the threads; `object_pack` counts exactly)
        assert!(if small < LIMIT { packed == 0 } else { packed >= LIMIT }, "{what}: {single}, {packed}");
    }
}

/// Two commits with 200 files, and now 90 of them have a new content and the others one of the first commit.
fn a_few_new_ones(name: &str) -> (Scene, Vec<String>) {
    let scene = Scene::new(name);
    let path = |number: usize| format!("file-{number:03}");
    let is_new = |number: usize| number.is_multiple_of(2) && number < 180;
    for state in ["first", "second", "now"] {
        for number in 0..2 * LIMIT {
            let state = if state == "now" && !is_new(number) { "first" } else { state };
            scene.write(&path(number), &format!("{state} {number}\n"));
        }
        if state != "now" {
            for repo in [&scene.ours, &scene.theirs] {
                commit(repo, state);
                run(repo, &["repack", "-a", "-d", "-q"]);
            }
        }
    }
    (scene, (0..2 * LIMIT).filter(|number| is_new(*number)).map(path).collect())
}

/// Fewer new contents than a pack needs, among more files: they are held until all are read, and several threads write them.
#[test]
fn a_few_new_contents_among_many_files_are_files() {
    let (scene, new) = a_few_new_ones("object_pack_few_new");
    let before = count(&scene.ours);
    scene.stage().unwrap();
    run(&scene.theirs, &["add", "--all"]);
    scene.is_the_same("a few new ones");
    scene.contents_are_the_same("a few new ones");
    assert_eq!(count(&scene.ours), (new.len(), before.1));
}

/// Where that fails for some of them, the first one in the order of the paths is told, as when each is written at once; the index is
/// as it was, and what was written is whole.
#[test]
fn an_error_while_a_few_are_written_is_that_of_the_first_path() {
    let (scene, new) = a_few_new_ones("object_pack_few_error");
    let index = std::fs::read(scene.ours.join(".git/index")).unwrap();
    let before = count(&scene.ours);
    let mut ids = vec!["hash-object"];
    ids.extend(new.iter().map(String::as_str));
    let folders: Vec<String> = run(&scene.ours, &ids).lines().map(|id| id[..2].to_string()).collect();
    // (a file where the folder for the object would be made)
    let blocked = [&folders[20], &folders[45], &folders[75]].map(|folder| scene.ours.join(".git/objects").join(folder));
    for folder in &blocked {
        std::fs::write(folder, "").unwrap();
    }
    let first = folders.iter().find(|folder| blocked.iter().any(|blocked| blocked.ends_with(folder))).unwrap();
    for turn in 0..10 {
        let error = format!("{:#}", scene.stage().unwrap_err()).replace('\\', "/");
        assert!(error.contains(&format!("objects/{first}")), "turn {turn}, {blocked:?}: {error}");
        assert_eq!(std::fs::read(scene.ours.join(".git/index")).unwrap(), index, "turn {turn}");
    }
    for folder in &blocked {
        std::fs::remove_file(folder).unwrap();
    }
    let after = count(&scene.ours);
    assert!(after.0 < new.len() && after.1 == before.1, "{after:?}");
    is_whole(&scene.ours, "after the errors");
    scene.stage().unwrap();
    run(&scene.theirs, &["add", "--all"]);
    scene.is_the_same("once more");
    scene.contents_are_the_same("once more");
}

/// A cancel at any time: nothing is staged, or all of it.
#[test]
fn a_cancel_while_a_few_are_written_leaves_whole_contents() {
    let (scene, new) = a_few_new_ones("object_pack_few_cancel");
    let index = scene.ours.join(".git/index");
    let before = std::fs::read(&index).unwrap();
    let files = || count(&scene.ours).0;
    let mut is_staged = false;
    for wanted in [1, 10, 40] {
        let cancel = Cancel::new();
        let staged = std::thread::scope(|scope| {
            let staging = scope.spawn(|| stage(&scene.ours, &cancel));
            while !staging.is_finished() && files() < wanted {}
            cancel.cancel();
            staging.join().unwrap()
        });
        is_whole(&scene.ours, "after the cancel");
        match staged {
            // (it was faster)
            Ok(()) => {
                is_staged = true;
                break;
            }
            Err(error) => assert!(sgd_core::is_cancelled(&error), "{error:#}"),
        }
        assert_eq!(std::fs::read(&index).unwrap(), before);
        assert!(files() <= new.len());
    }
    if !is_staged {
        scene.stage().unwrap();
    }
    run(&scene.theirs, &["add", "--all"]);
    scene.is_the_same("after the cancels");
    scene.contents_are_the_same("after the cancels");
}

#[test]
fn a_content_above_a_megabyte_is_a_file_of_its_own() {
    let scene = Scene::new("object_pack_large");
    scene.many("new", LIMIT);
    scene.write("a megabyte", &"a".repeat(1024 * 1024));
    scene.write("more than that", &"b".repeat(1024 * 1024 + 1));
    scene.stage().unwrap();
    run(&scene.theirs, &["add", "--all"]);
    scene.is_the_same("a large one");
    scene.contents_are_the_same("a large one");
    assert_eq!(count(&scene.ours), (1, LIMIT + 1));
}

/// What was old and is staged is young again, whatever it is in: a later clean-up would take it otherwise.
#[test]
fn what_was_there_is_made_young() {
    let scene = Scene::new("object_pack_young");
    scene.write("old.txt", "an old content\n");
    let id = run(&scene.ours, &["hash-object", "-w", "old.txt"]).trim().to_string();
    let file = scene.ours.join(".git/objects").join(&id[..2]).join(&id[2..]);
    make_old(&file);
    scene.many("new", LIMIT);
    scene.stage().unwrap();
    assert!(is_young(&file));
    // and so is the pack, when what is in it is staged again
    let pack = scene.ours.join(".git/objects/pack").join(&packs(&scene.ours, ".pack")[0]);
    unstage(&scene.ours);
    make_old(&pack);
    scene.stage().unwrap();
    assert!(is_young(&pack));
    assert_eq!(packs(&scene.ours, ".pack").len(), 1);
}

/// The contents of a pack whose index can't be read are not there, and come again: the pack and its index get the same names.
#[test]
fn a_damaged_index_of_the_same_pack_is_replaced() {
    for keep in [0, 500] {
        let scene = Scene::new("object_pack_damaged");
        scene.many("new", LIMIT);
        scene.stage().unwrap();
        run(&scene.theirs, &["add", "--all"]);
        let before = packs(&scene.ours, "");
        let index = scene.ours.join(".git/objects/pack").join(&packs(&scene.ours, ".idx")[0]);
        let bytes = std::fs::read(&index).unwrap();
        make_writable(&index);
        std::fs::write(&index, &bytes[..keep]).unwrap();
        std::fs::remove_file(scene.ours.join(".git/index")).unwrap();
        scene.stage().unwrap();
        assert!(std::fs::read(&index).unwrap() == bytes, "{keep}");
        assert_eq!(packs(&scene.ours, ""), before, "{keep}");
        scene.is_the_same(&format!("{keep} bytes of the index"));
    }
}

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

fn make_writable(file: &Path) {
    let mut rights = std::fs::metadata(file).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    rights.set_readonly(false);
    std::fs::set_permissions(file, rights).unwrap();
}

fn make_old(file: &Path) {
    make_writable(file);
    std::fs::File::options().write(true).open(file).unwrap().set_modified(SystemTime::now() - 100 * DAY).unwrap();
}

fn is_young(file: &Path) -> bool {
    std::fs::metadata(file).unwrap().modified().unwrap() > SystemTime::now() - DAY
}

/// Another program deletes what nothing names, at the last moment before the index names it.
#[test]
fn a_repack_in_between_takes_nothing() {
    for (number, repack) in REPACKS.iter().enumerate() {
        for step in ["pack:seen", "index:install"] {
            let scene = Scene::new(&format!("object_pack_repack_{number}"));
            scene.many("new", LIMIT);
            let (repo, kept) = (scene.ours.clone(), Rc::new(RefCell::new(Vec::new())));
            let seen = kept.clone();
            let then = move || {
                *seen.borrow_mut() = packs(&repo, ".keep");
                run(&repo, repack);
                None
            };
            at_the_step(step, then, || scene.stage()).unwrap();
            assert_eq!(kept.borrow().len(), 1, "{repack:?} at {step}");
            run(&scene.theirs, &["add", "--all"]);
            scene.is_the_same(&format!("{repack:?} at {step}"));
        }
    }
}

#[test]
fn an_error_or_a_cancel_leaves_the_repository_as_it_was() {
    for is_cancelled in [false, true] {
        for step in STEPS {
            let scene = Scene::new("object_pack_stopped");
            scene.write("before.txt", "staged before\n");
            scene.stage().unwrap();
            let index = std::fs::read(scene.ours.join(".git/index")).unwrap();
            let before = packs(&scene.ours, "");
            scene.many("new", LIMIT);
            let (cancel, what) = (Cancel::new(), format!("{step}, cancelled: {is_cancelled}"));
            let inner = cancel.clone();
            let then = move || {
                inner_cancel(&inner, is_cancelled);
                (!is_cancelled).then_some(false)
            };
            let error = at_the_step(step, then, || stage(&scene.ours, &cancel)).unwrap_err();
            assert_eq!(sgd_core::is_cancelled(&error), is_cancelled, "{what}: {error:#}");
            if !is_cancelled {
                assert!(format!("{error:#}").contains("cannot write a pack into "), "{what}: {error:#}");
            }
            assert_eq!(std::fs::read(scene.ours.join(".git/index")).unwrap(), index, "{what}");
            assert!(!scene.ours.join(".git/index.lock").exists(), "{what}");
            // (when the pack is there, it is an ordinary one)
            let is_there = step == "pack:seen" || is_cancelled && step != "pack:written";
            let more = packs(&scene.ours, "").len() - before.len();
            assert_eq!(more, if is_there { 2 } else { 0 }, "{what}: {:?}", packs(&scene.ours, ""));
            is_whole(&scene.ours, &what);
            scene.stage().unwrap();
            run(&scene.theirs, &["add", "--all"]);
            scene.is_the_same(&what);
            scene.contents_are_the_same(&what);
        }
    }
}

fn inner_cancel(cancel: &Cancel, is_wanted: bool) {
    if is_wanted {
        cancel.cancel();
    }
}

#[test]
fn the_next_large_staging_cleans_up_after_a_kill() {
    for step in STEPS {
        let scene = Scene::new("object_pack_killed");
        scene.many("new", LIMIT);
        let ended = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "one_killed_staging", "--ignored", "--nocapture"])
            .env("SGD_KILLED_AT", step)
            .env("SGD_OURS", &scene.ours)
            .output()
            .unwrap();
        assert_eq!(ended.status.code(), Some(ENDED), "{step}: {}", String::from_utf8_lossy(&ended.stdout));
        let left = |ending: &str| packs(&scene.ours, ending).len();
        let now = [left(".keep"), left(".pack"), left(".idx")];
        let wanted = match step {
            "pack:written" => [0, 0, 0],
            "pack:kept" => [1, 0, 0],
            "pack:named" => [1, 1, 0],
            _ => [1, 1, 1],
        };
        assert_eq!(now, wanted, "{step}");
        assert!(!scene.ours.join(".git/index").exists(), "{step}");
        // somebody else keeps a pack of his own
        scene.sandbox.write(&scene.ours, ".git/objects/pack/pack-of-somebody.keep", "for the archive\n");
        std::fs::remove_file(scene.ours.join(".git/index.lock")).unwrap();
        scene.many("more", LIMIT);
        set_volume_allows_recovery(Some(true));
        scene.stage().unwrap();
        set_volume_allows_recovery(None);
        assert_eq!(packs(&scene.ours, ".keep"), ["pack-of-somebody.keep"], "{step}");
        std::fs::remove_file(scene.ours.join(".git/objects/pack/pack-of-somebody.keep")).unwrap();
        let (with, without): (Vec<_>, Vec<_>) = packs(&scene.ours, ".pack")
            .into_iter()
            .partition(|pack| packs(&scene.ours, ".idx").contains(&pack.replace(".pack", ".idx")));
        assert_eq!((with.len(), without.len()), (if step == "pack:seen" { 2 } else { 1 }, 0), "{step}");
        // (the files without a name are for Git's clean-up, when they are old)
        run(&scene.ours, &["prune", "--expire=now"]);
        run(&scene.theirs, &["add", "--all"]);
        scene.is_the_same(step);
    }
}

/// The staging that ends in the middle, for the test above.
#[test]
#[ignore = "a part of the test above, which starts it"]
fn one_killed_staging() {
    let given = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} is set by the test above"));
    let at = given("SGD_KILLED_AT");
    set_failpoint(Some(Box::new(move |step| {
        if step == at {
            std::process::exit(ENDED);
        }
        None
    })));
    stage(Path::new(&given("SGD_OURS")), &Cancel::new()).unwrap();
}

/// In a linked worktree the pack goes where all worktrees of the repository read, and two stagings at once are both whole.
#[test]
fn two_worktrees_stage_at_once() {
    let scene = Scene::new("object_pack_worktrees");
    for repo in [&scene.ours, &scene.theirs] {
        scene.sandbox.write(repo, "first.txt", "first\n");
        commit(repo, "first");
        run(
            repo,
            &["worktree", "add", "--quiet", &format!("../{}-linked", repo.file_name().unwrap().to_string_lossy())],
        );
    }
    let linked = [scene.sandbox.path(&["ours-linked"]), scene.sandbox.path(&["theirs-linked"])];
    scene.many("new", 2 * LIMIT);
    for folder in &linked {
        // (one half is the same)
        for number in LIMIT..3 * LIMIT {
            let content = format!("new {number}\n").repeat(1 + number % 7);
            scene.sandbox.write(folder, &format!("new/{number}.txt"), &content);
        }
    }
    std::thread::scope(|scope| {
        let here = scope.spawn(|| stage(&scene.ours, &Cancel::new()).unwrap());
        stage(&linked[0], &Cancel::new()).unwrap();
        here.join().unwrap();
    });
    for folder in [&scene.theirs, &linked[1]] {
        run(folder, &["add", "--all"]);
    }
    scene.is_the_same("both");
    assert_eq!(run(&linked[0], &["ls-files", "--stage"]), run(&linked[1], &["ls-files", "--stage"]));
    scene.contents_are_the_same("both");
}

/// The rights of the files are those that Git gives the pack of a `git repack`.
#[cfg(unix)]
#[test]
fn the_files_have_the_rights_that_gits_have() {
    use std::collections::BTreeSet;
    use std::os::unix::fs::PermissionsExt;
    for shared in ["umask", "group", "all", "0640"] {
        let scene = Scene::new("object_pack_rights");
        for repo in [&scene.ours, &scene.theirs] {
            run(repo, &["config", "core.sharedRepository", shared]);
        }
        scene.many("new", LIMIT);
        scene.stage().unwrap();
        run(&scene.theirs, &["add", "--all"]);
        run(&scene.theirs, &["commit", "-q", "-m", "for the pack"]);
        run(&scene.theirs, &["repack", "-a", "-d", "-q"]);
        let rights = |repo: &Path| -> BTreeSet<(String, u32)> {
            let mode = |name: &String| {
                std::fs::metadata(repo.join(".git/objects/pack").join(name)).unwrap().permissions().mode() & 0o7777
            };
            [".pack", ".idx"]
                .iter()
                .flat_map(|ending| packs(repo, ending).into_iter().map(move |name| (ending.to_string(), name)))
                .map(|(ending, name)| (ending, mode(&name)))
                .collect()
        };
        assert_eq!(rights(&scene.ours), rights(&scene.theirs), "{shared}");
    }
}

/// As the app goes on after it.
#[test]
fn what_comes_after_it_is_the_same_as_with_git() {
    let scene = Scene::new("object_pack_after");
    for repo in [&scene.ours, &scene.theirs] {
        scene.sandbox.write(repo, "first.txt", "first\n");
        commit(repo, "first");
        // (one index for all packs, made before the new one)
        run(repo, &["repack", "-q", "-d"]);
        run(repo, &["multi-pack-index", "write"]);
    }
    scene.many("new", LIMIT);
    scene.stage().unwrap();
    run(&scene.theirs, &["add", "--all"]);
    scene.is_the_same("staged");
    let first = packs(&scene.ours, ".pack");
    assert_eq!(first.len(), 2);
    unstage(&scene.ours);
    run(&scene.theirs, &["reset", "-q"]);
    scene.is_the_same("unstaged");
    scene.stage().unwrap();
    run(&scene.theirs, &["add", "--all"]);
    scene.is_the_same("staged again");
    assert_eq!((packs(&scene.ours, ".pack"), count(&scene.ours).0), (first, 0));
    commit(&scene.ours, "second");
    commit(&scene.theirs, "second");
    assert_eq!(run(&scene.ours, &["rev-parse", "HEAD^{tree}"]), run(&scene.theirs, &["rev-parse", "HEAD^{tree}"]));
    run(&scene.ours, &["gc", "-q"]);
    scene.is_the_same("after a clean-up");
}

/// The server of a partial clone promises what came from it. What is staged here it doesn't have.
#[test]
fn in_a_partial_clone_the_pack_is_our_own() {
    let scene = Scene::new("object_pack_partial");
    scene.sandbox.write(&scene.theirs, "first.txt", "first\n");
    commit(&scene.theirs, "first");
    run(&scene.theirs, &["config", "uploadpack.allowFilter", "true"]);
    let path = scene.theirs.to_string_lossy().replace('\\', "/");
    let address = format!("file://{}{path}", if path.starts_with('/') { "" } else { "/" });
    run(&scene.sandbox.root, &["clone", "--quiet", "--filter=blob:none", &address, "partial"]);
    let partial = scene.sandbox.path(&["partial"]);
    let promised = packs(&partial, ".promisor");
    for number in 0..LIMIT {
        scene.sandbox.write(&partial, &format!("new/{number}.txt"), &format!("new {number}\n"));
    }
    stage(&partial, &Cancel::new()).unwrap();
    assert_eq!(packs(&partial, ".promisor"), promised);
    assert_eq!(packs(&partial, ".pack").len(), promised.len() + 1);
    is_whole(&partial, "partial");
}

/// (Not for somebody who may do everything.)
#[cfg(unix)]
#[test]
fn without_the_right_to_write_it_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let scene = Scene::new("object_pack_no_right");
    scene.many("new", LIMIT);
    let folder = scene.ours.join(".git/objects/pack");
    let allow = |mode: u32| std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode)).unwrap();
    allow(0o555);
    if std::fs::write(folder.join("try"), "").is_ok() {
        allow(0o755);
        return common::not_run("without_the_right_to_write_it_is_refused: this user may write everywhere");
    }
    let error = scene.stage();
    allow(0o755);
    let said = format!("{:#}", error.unwrap_err());
    assert!(said.contains("cannot write a pack into ") && said.contains("ermission denied"), "{said}");
    assert!(!scene.ours.join(".git/index").exists() && !scene.ours.join(".git/index.lock").exists());
    scene.stage().unwrap();
    is_whole(&scene.ours, "with the right");
}

#[test]
fn with_sha256_names() {
    common::again_with_sha256_names(&[]);
}
