//! A stash that takes changed Git LFS files along: the contents go into the store, and the stash holds the pointers. The
//! oracle is Git with the real git-lfs, on a copy of the same folder.

mod common;
#[path = "native_lfs_stash/stage.rs"]
mod stage;

use common::{Sandbox, run};
use sgd_core::{Cancel, Git, Progress, StashPushResult};
use sha2::{Digest, Sha256};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

fn big(seed: u8, length: usize) -> Vec<u8> {
    (0..length).map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed)).collect()
}

fn hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

fn pointer(content: &[u8]) -> Vec<u8> {
    format!("version https://git-lfs.github.com/spec/v1\noid sha256:{}\nsize {}\n", hex(content), content.len())
        .into_bytes()
}

fn engine() -> Git {
    common::git_executable(); // the shared test environment is in place first
    common::native(std::iter::empty::<(String, String)>())
}

fn text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

struct Case {
    sandbox: Sandbox,
    ours: PathBuf,
}

const RULES: &str = "*.bin filter=lfs diff=lfs merge=lfs -text\n*.lf filter=lfs text eol=lf\n*.crlf filter=lfs text eol=crlf\n\
                     *.id filter=lfs ident\n";

/// `ours` has one commit with the rules and `a.bin`, `b.bin`, `c.txt`.
fn case(name: &str) -> Case {
    let version = common::command().args(["lfs", "version"]).output();
    let version =
        version.ok().filter(|out| out.status.success()).expect("git-lfs is needed on the PATH for these tests");
    static TOLD: std::sync::Once = std::sync::Once::new();
    TOLD.call_once(|| println!("the oracle: {}", String::from_utf8_lossy(&version.stdout).trim()));
    let sandbox = Sandbox::new(name);
    let ours = sandbox.init("ours");
    for (key, value) in
        [("clean", "git-lfs clean -- %f"), ("smudge", "git-lfs smudge -- %f"), ("process", "git-lfs filter-process")]
    {
        run(&ours, &["config", &format!("filter.lfs.{key}"), value]);
    }
    run(&ours, &["config", "filter.lfs.required", "true"]);
    // (git-lfs writes hooks otherwise, and they start `git`)
    run(&ours, &["config", "core.hooksPath", ".git/HEAD"]);
    sandbox.write(&ours, ".gitattributes", RULES);
    sandbox.write_bytes(&ours, "a.bin", &big(1, 5_000));
    sandbox.write_bytes(&ours, "b.bin", &big(2, 3_000));
    sandbox.write(&ours, "c.txt", "plain\n");
    sandbox.commit(&ours, "one");
    Case { sandbox, ours }
}

fn copy_folder(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let (path, target) = (entry.path(), to.join(entry.file_name()));
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            copy_folder(&path, &target);
        } else if kind.is_symlink() {
            #[cfg(unix)]
            std::os::unix::fs::symlink(std::fs::read_link(&path).unwrap(), &target).unwrap();
        } else {
            std::fs::copy(&path, &target).unwrap();
        }
    }
}

/// Every plain file below `folder`, without a `.git`.
fn files(folder: &Path) -> Vec<(String, Vec<u8>)> {
    fn walk(root: &Path, folder: &Path, found: &mut Vec<(String, Vec<u8>)>) {
        let Ok(entries) = std::fs::read_dir(folder) else { return };
        for entry in entries.flatten().filter(|entry| entry.file_name() != ".git") {
            let kind = entry.file_type().unwrap();
            if kind.is_dir() {
                walk(root, &entry.path(), found);
            } else if kind.is_file() {
                found.push((text(entry.path().strip_prefix(root).unwrap()), std::fs::read(entry.path()).unwrap()));
            }
        }
    }
    let mut found = Vec::new();
    walk(folder, folder, &mut found);
    found.sort();
    found
}

/// The files that are not the same, with their beginnings.
fn differing(one: &[(String, Vec<u8>)], other: &[(String, Vec<u8>)]) -> Vec<String> {
    let begin = |bytes: &[u8]| String::from_utf8_lossy(&bytes[..bytes.len().min(30)]).into_owned();
    let only = |of: &[(String, Vec<u8>)], not: &[(String, Vec<u8>)]| -> Vec<String> {
        of.iter()
            .filter(|file| !not.contains(file))
            .map(|(name, bytes)| format!("{name}: {:?}", begin(bytes)))
            .collect()
    };
    [only(one, other), only(other, one)].concat()
}

fn stored(folder: &Path) -> Vec<(String, Vec<u8>)> {
    files(&folder.join(".git/lfs/objects"))
}

/// What waits in `lfs/tmp` from the engine.
fn waiting(folder: &Path) -> Vec<String> {
    let names = files(&folder.join(".git/lfs/tmp")).into_iter().map(|(name, _)| name);
    names.filter(|name| name.starts_with("sgd-")).collect()
}

/// The trees of the newest stash.
fn stash(folder: &Path, untracked: bool) -> Vec<String> {
    let parts =
        if untracked { &["stash@{0}", "stash@{0}^2", "stash@{0}^3"][..] } else { &["stash@{0}", "stash@{0}^2"] };
    parts.iter().map(|part| run(folder, &["ls-tree", "-r", part])).collect()
}

fn state(folder: &Path) -> (Vec<(String, Vec<u8>)>, String, String) {
    (files(folder), run(folder, &["ls-files", "--stage"]), run(folder, &["stash", "list"]))
}

impl Case {
    fn write(&self, name: &str, content: &[u8]) {
        self.sandbox.write_bytes(&self.ours, name, content);
    }

    fn object(&self, content: &[u8]) -> PathBuf {
        let oid = hex(content);
        self.ours.join(".git/lfs/objects").join(&oid[..2]).join(&oid[2..4]).join(oid)
    }

    fn push(&self, untracked: bool) -> anyhow::Result<StashPushResult> {
        let git = engine();
        git.stash(&git.open(&self.ours)?, Some("mine"), untracked, &Cancel::new())
    }

    fn push_with(
        &self,
        cancel: &Cancel,
        hook: impl FnMut(&str) -> Option<bool> + 'static,
    ) -> anyhow::Result<StashPushResult> {
        let git = engine();
        let location = git.open(&self.ours)?;
        sgd_core::native_write::set_failpoint(Some(Box::new(hook)));
        let done =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| git.stash(&location, Some("mine"), true, cancel)));
        sgd_core::native_write::set_failpoint(None);
        done.unwrap_or_else(|_| Err(anyhow::anyhow!("died")))
    }

    /// The same stash by Git in a copy, compared; then each stash is brought back, ours by the engine and by Git.
    fn assert_twin(&self, untracked: bool) {
        self.assert_twin_that_gives(untracked, files(&self.ours), &[]);
    }

    /// The same where Git's own `stash pop` makes `gits` of the files. (The engine gives all back as it was.) `kept`: contents
    /// that only one of the two puts into the store: the engine does so with every Git LFS file before the file goes, and git-lfs
    /// whenever Git looks at the file's content, although no pointer names it.
    fn assert_twin_that_gives(&self, untracked: bool, gits: Vec<(String, Vec<u8>)>, kept: &[Vec<u8>]) {
        let before = files(&self.ours);
        let oracle = self.sandbox.path(&["oracle"]);
        copy_folder(&self.ours, &oracle);
        let mut arguments = vec!["stash", "push", "--quiet", "-m", "mine"];
        arguments.extend(untracked.then_some("--include-untracked"));
        run(&oracle, &arguments);
        assert!(self.push(untracked).unwrap().created);
        assert_eq!(stash(&self.ours, untracked), stash(&oracle, untracked));
        let (mut here, mut there) = (stored(&self.ours), stored(&oracle));
        for objects in [&mut here, &mut there] {
            objects.retain(|object| !kept.contains(&object.1));
        }
        assert_eq!(differing(&here, &there), [""; 0], "the stores differ");
        assert!(files(&self.ours) == files(&oracle), "the files differ");
        let status = ["status", "--porcelain"];
        assert_eq!(run(&self.ours, &status), run(&oracle, &status));
        assert_eq!(waiting(&self.ours), [""; 0]);
        let by_git = self.sandbox.path(&["by-git"]);
        copy_folder(&self.ours, &by_git);
        run(&by_git, &["stash", "pop", "--quiet"]);
        assert_eq!(differing(&files(&by_git), &gits), [""; 0], "Git brings something else back");
        let git = engine();
        let location = git.open(&self.ours).unwrap();
        let entry = git.stashes(&location).unwrap().remove(0);
        git.apply_stash(&location, &entry, true, &Cancel::new()).unwrap();
        assert_eq!(differing(&files(&self.ours), &before), [""; 0], "the engine brings something else back");
    }

    /// Refused with each of `names` in the message, and nothing changed.
    fn assert_refused(&self, names: &[&str]) {
        let before = state(&self.ours);
        let error = format!("{:#}", self.push(true).expect_err("a refusal"));
        assert!(names.iter().all(|name| error.contains(name)), "{error}");
        assert!(error.to_lowercase().contains("nothing was changed"), "{error}");
        assert!(before == state(&self.ours), "something changed: {error}");
        assert_eq!(waiting(&self.ours), [""; 0]);
    }
}

#[test]
fn changed_and_new_large_files_are_stashed_as_git_with_git_lfs_does() {
    let case = case("lfs_stash_twin");
    case.write("a.bin", &big(7, 2_500_000));
    case.write("c.txt", b"changed\n");
    case.write("folder/new.bin", &big(8, 70_000));
    case.write("folder/same.bin", &big(8, 70_000));
    case.write("note.txt", b"new\n");
    case.assert_twin(true);
}

#[test]
fn without_the_untracked_files_these_stay() {
    let case = case("lfs_stash_tracked");
    case.write("a.bin", &big(7, 40_000));
    case.write("new.bin", &big(8, 70_000));
    case.assert_twin(false);
}

#[test]
fn a_staged_and_a_changed_content_are_both_kept() {
    let case = case("lfs_stash_staged");
    case.write("a.bin", &big(7, 40_000));
    run(&case.ours, &["add", "a.bin"]);
    case.write("a.bin", &big(9, 41_000));
    case.assert_twin(true);
    assert!(case.object(&big(7, 40_000)).exists() && case.object(&big(9, 41_000)).exists());
}

/// Empty files, pointers, what only looks like one, and the sizes about the limit of a pointer.
#[test]
fn each_kind_of_content_becomes_what_git_lfs_makes_of_it() {
    let case = case("lfs_stash_kinds");
    let mine = pointer(b"somewhere else");
    let padded = |size: usize| {
        let mut bytes = mine.clone();
        bytes.resize(size, b'\n');
        bytes
    };
    let of = |text: &[u8], from: &str, to: &str| String::from_utf8_lossy(text).replace(from, to).into_bytes();
    let kinds: Vec<(&str, Vec<u8>)> = vec![
        ("empty.bin", Vec::new()),
        ("pointer.bin", mine.clone()),
        ("no-end.bin", mine[..mine.len() - 1].to_vec()),
        ("crlf.bin", of(&mine, "\n", "\r\n")),
        ("spec.bin", of(&mine, "spec/v1", "spec/v2")),
        ("short.bin", of(&mine, &hex(b"somewhere else"), "abc")),
        ("p1023.bin", padded(1023)),
        ("p1024.bin", padded(1024)),
        ("p1025.bin", padded(1025)),
        ("s1023.bin", big(3, 1023)),
        ("s1024.bin", big(3, 1024)),
        ("s1025.bin", big(3, 1025)),
        ("m.bin", big(4, 1024 * 1024)),
        ("m1.bin", big(4, 1024 * 1024 + 1)),
        ("ends.lf", b"one\r\ntwo\r\n".to_vec()),
        ("ends.crlf", b"one\ntwo\n".to_vec()),
        ("ends.id", b"$Id$ x\n".to_vec()),
    ];
    for (name, content) in &kinds {
        case.write(name, content);
    }
    let oracle = case.sandbox.path(&["oracle"]);
    copy_folder(&case.ours, &oracle);
    run(&oracle, &["stash", "push", "--quiet", "--include-untracked", "-m", "mine"]);
    assert!(case.push(true).unwrap().created);
    assert_eq!(stash(&case.ours, true), stash(&oracle, true));
    assert!(stored(&case.ours) == stored(&oracle));
}

#[cfg(unix)]
#[test]
fn a_link_is_no_large_file_and_the_mode_is_kept() {
    use std::os::unix::fs::PermissionsExt;
    let case = case("lfs_stash_link");
    std::os::unix::fs::symlink("a.bin", case.ours.join("link.bin")).unwrap();
    std::fs::remove_file(case.ours.join("b.bin")).unwrap();
    std::os::unix::fs::symlink("a.bin", case.ours.join("b.bin")).unwrap();
    case.write("run.bin", &big(5, 2_000));
    for name in ["run.bin", "a.bin"] {
        std::fs::set_permissions(case.ours.join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    case.assert_twin(true);
    assert!(stash_line(&case, "run.bin").is_empty(), "the stash is gone again");
}

#[cfg(unix)]
fn stash_line(case: &Case, name: &str) -> String {
    run(&case.ours, &["stash", "list", "--", name])
}

/// The new rules of the same stash count, and those that are new files.
#[test]
fn a_changed_rule_counts_as_with_git() {
    let case = case("lfs_stash_rules");
    case.write(".gitattributes", format!("{RULES}*.dat filter=lfs\n").as_bytes());
    case.write("folder/.gitattributes", b"*.raw filter=lfs\n*.bin -filter\n");
    case.write("x.dat", &big(3, 4_000));
    case.write("folder/x.raw", &big(4, 4_000));
    case.write("folder/x.bin", &big(5, 4_000));
    case.assert_twin(true);
}

#[test]
fn a_deleted_rule_counts_as_with_git() {
    let case = case("lfs_stash_rule_gone");
    std::fs::remove_file(case.ours.join(".gitattributes")).unwrap();
    case.write("a.bin", &big(3, 4_000));
    case.assert_twin_that_gives(true, files(&case.ours), &[big(3, 4_000)]);
}

#[test]
fn what_is_not_followed_is_refused_by_name() {
    let case = case("lfs_stash_refused");
    case.write("a.bin", &big(3, 4_000));
    for (key, value) in [("filter.lfs.clean", "other %f"), ("lfs.storage", "elsewhere"), ("lfs.extension.x.clean", "x")]
    {
        let known = common::command().current_dir(&case.ours).args(["config", key]).output().unwrap().stdout;
        run(&case.ours, &["config", key, value]);
        case.assert_refused(&["lfs"]);
        match String::from_utf8(known).unwrap().trim() {
            "" => run(&case.ours, &["config", "--unset", key]),
            known => run(&case.ours, &["config", key, known]),
        };
    }
    let text = String::from_utf8(pointer(b"x")).unwrap();
    let extended = text.replacen("oid", &format!("ext-0-x sha256:{}\noid", hex(b"y")), 1);
    case.write("new.bin", extended.as_bytes());
    case.assert_refused(&["new.bin", "extension"]);
    case.write("new.bin", b"");
    case.write(".gitattributes", format!("{RULES}*.u16 filter=lfs working-tree-encoding=UTF-16LE\n").as_bytes());
    case.write("x.u16", b"x\0\n\0");
    case.assert_refused(&["x.u16", "working-tree-encoding"]);
}

/// Neither how a content is brought nor whether it is written has a say here.
#[test]
fn settings_of_the_other_way_do_not_count() {
    let case = case("lfs_stash_other_way");
    run(&case.ours, &["config", "lfs.fetchexclude", "*.bin"]);
    case.write("new.bin", &big(3, 4_000));
    case.push(true).unwrap();
    assert!(case.object(&big(3, 4_000)).exists());
}

#[test]
fn a_file_that_is_written_to_meanwhile_is_read_again() {
    for size in [4_000, 3_000_000] {
        let case = case(&format!("lfs_stash_written_{size}"));
        case.write("a.bin", &big(3, size));
        let (path, times) = (case.ours.join("a.bin"), Rc::new(Cell::new(0)));
        let (counted, last) = (times.clone(), big(4, size));
        case.push_with(&Cancel::new(), move |step| {
            if step == "lfs:entered" && counted.replace(counted.get() + 1) == 0 {
                std::fs::write(&path, &last).unwrap();
            }
            None
        })
        .unwrap();
        assert_eq!(times.get(), 2);
        assert!(run(&case.ours, &["show", "stash@{0}:a.bin"]).as_bytes() == pointer(&big(4, size)));
        assert!(std::fs::read(case.object(&big(4, size))).unwrap() == big(4, size));
        assert!(!case.object(&big(3, size)).exists(), "half a change got a name");
        assert_eq!(waiting(&case.ours), [""; 0]);
    }
}

#[test]
fn a_file_that_is_always_written_to_is_refused() {
    let case = case("lfs_stash_busy");
    case.write("a.bin", &big(3, 4_000));
    let (path, count) = (case.ours.join("a.bin"), Cell::new(0u8));
    let before = (run(&case.ours, &["ls-files", "--stage"]), stored(&case.ours));
    let error = case.push_with(&Cancel::new(), move |step| {
        if step == "lfs:entered" {
            count.set(count.get() + 1);
            std::fs::write(&path, big(10 + count.get(), 4_000)).unwrap();
        }
        None
    });
    let error = format!("{:#}", error.expect_err("a refusal"));
    assert!(error.contains("a.bin") && error.contains("nothing was changed"), "{error}");
    assert!(before == (run(&case.ours, &["ls-files", "--stage"]), stored(&case.ours)));
    assert!(std::fs::read(case.ours.join("a.bin")).unwrap() == big(13, 4_000), "the last version is there");
    assert_eq!(run(&case.ours, &["stash", "list"]), "");
    assert_eq!(waiting(&case.ours), [""; 0]);
}

#[test]
fn a_kill_or_an_error_at_each_step_loses_nothing() {
    for dies in [true, false] {
        for at in ["lfs:copy", "lfs:part", "lfs:full", "lfs:rename", "lfs:space", "stash:objects", "stash:ref"] {
            let case = case(&format!("lfs_stash_kill_{dies}_{}", at.replace(':', "_")));
            case.write("a.bin", &big(3, 1_500_000));
            case.write("new.bin", &big(4, 9_000));
            let before = files(&case.ours);
            let done = case.push_with(&Cancel::new(), move |step| (step == at).then_some(dies));
            let error = format!("{:#}", done.expect_err("it stopped"));
            assert!(files(&case.ours) == before, "{at}: {error}");
            assert_eq!(run(&case.ours, &["stash", "list"]), "", "{at}");
            for (name, bytes) in stored(&case.ours) {
                assert!(name.ends_with(&hex(&bytes)), "{at}: {name} is not whole");
            }
            assert!(dies || waiting(&case.ours).is_empty(), "{at}: {:?}", waiting(&case.ours));
            if at == "lfs:space" && !dies {
                assert!(error.contains("the disk is too full") && error.contains("a.bin"), "{error}");
            }
            // (the lock of a process that is gone: this test's process lives on)
            let _ = std::fs::remove_file(case.ours.join(".git/index.lock"));
            assert!(case.push(true).unwrap_or_else(|error| panic!("{at}: {error:#}")).created);
            assert!(case.object(&big(3, 1_500_000)).exists() && case.object(&big(4, 9_000)).exists(), "{at}");
            run(&case.ours, &["stash", "pop", "--quiet"]);
            assert!(files(&case.ours) == before, "{at}");
        }
    }
}

#[test]
fn an_object_that_is_there_is_not_written_again_and_a_damaged_one_is() {
    let case = case("lfs_stash_there");
    let contents = [big(3, 4_000), big(4, 2_000_000)];
    for content in &contents {
        let object = case.object(content);
        std::fs::create_dir_all(object.parent().unwrap()).unwrap();
        std::fs::write(object, content).unwrap();
    }
    let times = || contents.each_ref().map(|c| std::fs::metadata(case.object(c)).unwrap().modified().unwrap());
    let known = times();
    std::thread::sleep(std::time::Duration::from_millis(20));
    let write = || {
        case.write("a.bin", &contents[0]);
        case.write("new.bin", &contents[1]);
    };
    write();
    let steps = Rc::new(RefCell::new(Vec::new()));
    let seen = steps.clone();
    let noted = move |step: &str| {
        seen.borrow_mut().push(step.to_string());
        None
    };
    case.push_with(&Cancel::new(), noted).unwrap();
    assert_eq!(times(), known);
    assert!(!steps.borrow().iter().any(|step| step == "lfs:rename"));
    for content in &contents {
        let mut damaged = content.clone();
        *damaged.last_mut().unwrap() ^= 1;
        std::fs::write(case.object(content), damaged).unwrap();
    }
    write();
    case.push(true).unwrap();
    for content in &contents {
        assert!(std::fs::read(case.object(content)).unwrap() == *content);
    }
}

#[test]
fn cancel_is_heard_within_a_large_file() {
    let case = case("lfs_stash_cancel");
    case.write("a.bin", &big(3, 9_000_000));
    let before = state(&case.ours);
    let (cancel, parts) = (Cancel::new(), Rc::new(Cell::new(0)));
    let (pressed, counted) = (cancel.clone(), parts.clone());
    let done = case.push_with(&cancel, move |step| {
        if step == "lfs:part" {
            counted.set(counted.get() + 1);
            pressed.cancel();
        }
        None
    });
    assert!(sgd_core::is_cancelled(&done.expect_err("cancelled")));
    assert!(parts.get() <= 2, "{} parts were copied after it", parts.get());
    assert!(before == state(&case.ours) && waiting(&case.ours).is_empty());
}

#[test]
fn the_row_hears_how_far_it_is() {
    let case = case("lfs_stash_row");
    case.write("a.bin", &big(3, 9_000_000));
    case.write("new.bin", &big(4, 3_000_000));
    let heard: RefCell<Vec<Progress>> = RefCell::default();
    let git = engine();
    let location = git.open(&case.ours).unwrap();
    let report = |progress: Progress| heard.borrow_mut().push(progress);
    git.stash_with_progress(&location, None, true, Some(&report), &Cancel::new()).unwrap();
    let heard = heard.into_inner();
    let (last, storing) = heard.split_last().unwrap();
    assert!(last.phase == Progress::FINISHING && !last.can_cancel);
    assert!(storing.iter().all(|step| step.phase == Progress::STORING_LARGE_FILES && step.can_cancel));
    assert_eq!(storing.last().unwrap().percent, Some(100));
    assert_eq!(storing[0].detail.as_deref(), Some("0 of 9 MB"));
}

fn steps_of(case: &Case, at: &'static str, fails: Option<usize>) -> (anyhow::Result<StashPushResult>, usize) {
    let count = Rc::new(Cell::new(0));
    let counted = count.clone();
    let done = case.push_with(&Cancel::new(), move |step| {
        let is_it = step == at;
        counted.set(counted.get() + usize::from(is_it));
        (is_it && Some(counted.get()) == fails).then_some(false)
    });
    (done, count.get())
}

/// What a stopped stash left in the store may have no flushed name, and what another program put there no flushed content.
#[test]
fn an_object_that_is_there_is_flushed_before_a_pointer_names_it() {
    for size in [4_000, 2_000_000] {
        let case = case(&format!("lfs_stash_flushed_{size}"));
        case.write("a.bin", &big(3, size));
        case.write("new.bin", &big(4, size));
        let (stopped, _) = steps_of(&case, "lfs:folder", Some(1));
        assert!(stopped.is_err() && case.object(&big(3, size)).exists());
        let (done, flushed) = steps_of(&case, "lfs:flush", None);
        done.unwrap();
        // (new.bin was not reached the first time, so it is flushed as a new object)
        assert_eq!(flushed, 2);
        run(&case.ours, &["stash", "pop", "--quiet"]);
        let (done, folders) = steps_of(&case, "lfs:folder", None);
        done.unwrap();
        assert!(folders >= 5, "{folders}: two folders, and lfs/objects, lfs and .git at least");
    }
}

#[test]
fn many_files_that_were_changed_just_now_wait_once() {
    for future in [false, true] {
        let case = case(&format!("lfs_stash_wait_{future}"));
        for number in 0..30 {
            let name = format!("n{number}.bin");
            case.write(&name, &big(number, 4_000));
            if future {
                let file = std::fs::File::options().write(true).open(case.ours.join(name)).unwrap();
                file.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(86_400)).unwrap();
            }
        }
        let (done, waits) = steps_of(&case, "lfs:wait", None);
        done.unwrap();
        assert!((1..=5).contains(&waits), "{waits} waits");
    }
}

#[test]
fn a_file_that_keeps_growing_is_not_copied_without_an_end() {
    use std::io::Write;
    let case = case("lfs_stash_grows");
    case.write("a.bin", &big(3, 3_000_000));
    let (path, parts) = (case.ours.join("a.bin"), Rc::new(Cell::new(0)));
    let counted = parts.clone();
    let done = case.push_with(&Cancel::new(), move |step| {
        if step == "lfs:part" {
            counted.set(counted.get() + 1);
            assert!(counted.get() < 1_000, "it goes on and on");
            std::fs::File::options().append(true).open(&path).unwrap().write_all(&[7; 300_000]).unwrap();
        }
        None
    });
    let error = format!("{:#}", done.expect_err("a refusal"));
    assert!(error.contains("a.bin") && error.contains("nothing was changed"), "{error}");
    assert!(stored(&case.ours).len() == 2 && waiting(&case.ours).is_empty());
}

/// The pointer names what was read, and the file is not touched when it holds something else by then.
#[test]
fn a_write_after_the_content_was_stored_stops_the_stash() {
    for at in ["lfs:folder", "stash:proved", "stash:files"] {
        let case = case(&format!("lfs_stash_late_{}", at.replace(':', "_")));
        case.write("a.bin", &big(3, 4_000));
        let path = case.ours.join("a.bin");
        let done = case.push_with(&Cancel::new(), move |step| {
            if step == at {
                std::fs::write(&path, big(4, 4_000)).unwrap();
            }
            None
        });
        assert!(done.is_err(), "{at}: {done:?}");
        assert!(std::fs::read(case.ours.join("a.bin")).unwrap() == big(4, 4_000), "{at}: the late edit is gone");
    }
}

/// A stash asks for large files only where some rule can name one: each place that a rule can stand in.
#[test]
fn a_rule_for_large_files_is_seen_wherever_it_stands() {
    let places = ["info", "attributesFile", "macro", "folder", "only on the disk", "only in the index"];
    for (number, place) in places.into_iter().enumerate() {
        eprintln!("{place}");
        let case = case(&format!("lfs_stash_place_{number}"));
        let rule = "*.bin filter=lfs -text\n";
        run(&case.ours, &["rm", "-q", "--cached", "a.bin", "b.bin"]);
        for name in ["a.bin", "b.bin"] {
            std::fs::remove_file(case.ours.join(name)).unwrap();
        }
        case.write(".gitattributes", b"*.txt text\n");
        case.write("folder/old.bin", b"old\n");
        match place {
            "info" => {
                std::fs::create_dir_all(case.ours.join(".git/info")).unwrap();
                std::fs::write(case.ours.join(".git/info/attributes"), rule).unwrap();
            }
            "attributesFile" => {
                let file = case.sandbox.path(&["person"]);
                std::fs::write(&file, rule).unwrap();
                run(&case.ours, &["config", "core.attributesFile", &text(&file)]);
            }
            "macro" => case.write(".gitattributes", b"[attr]large filter=lfs -text\n*.bin large\n"),
            "folder" | "only in the index" => case.write("folder/.gitattributes", rule.as_bytes()),
            _ => {}
        }
        case.sandbox.commit(&case.ours, "rules");
        match place {
            "only on the disk" => case.write("folder/.gitattributes", rule.as_bytes()),
            "only in the index" => std::fs::remove_file(case.ours.join("folder/.gitattributes")).unwrap(),
            _ => {}
        }
        case.write("folder/old.bin", &big(3, 4_000));
        if place == "only in the index" {
            // (deleted together with a change of the file it names: it does not count any more, as in Git)
            case.assert_twin_that_gives(true, files(&case.ours), &[big(3, 4_000)]);
            continue;
        }
        case.write("folder/new.bin", &big(4, 4_000));
        let mut gits = files(&case.ours);
        if place == "only on the disk" {
            // Git writes the tracked files first, when the new file with the rule is not there yet: the pointer stays
            // there. A known difference: the engine writes the content.
            let old = gits.iter_mut().find(|(name, _)| name == "folder/old.bin").unwrap();
            old.1 = pointer(&big(3, 4_000));
        }
        case.assert_twin_that_gives(true, gits, &[]);
        assert!(case.object(&big(3, 4_000)).exists() && case.object(&big(4, 4_000)).exists(), "{place}");
    }
}
