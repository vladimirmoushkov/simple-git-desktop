//! Git LFS files in a move of the working folder: the content comes from the local store, and the content of a file that
//! goes is in the store first. The oracle is Git with the real git-lfs. Where the two differ on purpose (a missing
//! object: git-lfs stops halfway, the engine refuses before the first change) the test shows both.

mod common;

use common::{Sandbox, run};
use sgd_core::{Cancel, CherryPickOptions, Git};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

fn big(seed: u8, length: usize) -> Vec<u8> {
    (0..length).map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed)).collect()
}

fn engine(variables: &[(&str, &str)]) -> Git {
    common::git_executable(); // the shared test environment (HOME, XDG_CONFIG_HOME) is in place first
    common::native(variables.iter().map(|(name, value)| (name.to_string(), value.to_string())))
}

struct Case {
    sandbox: Sandbox,
    seed: PathBuf,
}

/// The settings of git-lfs for this repository, without its hooks. git-lfs writes them as soon as its filter runs, they start
/// `git`, and the engine runs a person's hooks: `core.hooksPath` names a file, so there is no folder to write them into.
fn uses_git_lfs(folder: &Path) {
    for (key, value) in
        [("clean", "git-lfs clean -- %f"), ("smudge", "git-lfs smudge -- %f"), ("process", "git-lfs filter-process")]
    {
        run(folder, &["config", &format!("filter.lfs.{key}"), value]);
    }
    run(folder, &["config", "core.hooksPath", &text(&git_folder(folder).join("HEAD"))]);
}

/// `main` has `a.bin` (5000 bytes), `gone.bin`, `small.bin` and texts; `side` changes, removes and adds LFS files.
fn case(name: &str) -> Case {
    let version = common::command().args(["lfs", "version"]).output();
    assert!(version.is_ok_and(|out| out.status.success()), "git-lfs is needed on the PATH for these tests");
    let sandbox = Sandbox::new(name);
    let seed = sandbox.init("seed");
    uses_git_lfs(&seed);
    run(&seed, &["config", "filter.lfs.required", "true"]);
    sandbox.write(&seed, ".gitattributes", "*.bin filter=lfs diff=lfs merge=lfs -text\n");
    sandbox.write(&seed, "0.txt", "main\n");
    sandbox.write_bytes(&seed, "a.bin", &big(1, 5_000));
    sandbox.write_bytes(&seed, "gone.bin", &big(2, 300_000));
    sandbox.write_bytes(&seed, "small.bin", &big(3, 100));
    sandbox.commit(&seed, "one");
    run(&seed, &["switch", "--quiet", "-c", "side"]);
    sandbox.write(&seed, "0.txt", "side\n");
    sandbox.write_bytes(&seed, "a.bin", &big(4, 600_000));
    std::fs::remove_file(seed.join("gone.bin")).unwrap();
    sandbox.write_bytes(&seed, "small.bin", &big(5, 90));
    sandbox.write_bytes(&seed, "folder/new.bin", &big(6, 2_000));
    sandbox.write_bytes(&seed, "folder/empty.bin", b"");
    sandbox.write(&seed, "z.txt", "side\n");
    sandbox.commit(&seed, "two");
    run(&seed, &["switch", "--quiet", "main"]);
    Case { sandbox, seed }
}

/// The working files (not `.git`) with their bytes.
fn files(folder: &Path) -> Vec<(String, Vec<u8>)> {
    fn walk(root: &Path, folder: &Path, found: &mut Vec<(String, Vec<u8>)>) {
        for entry in std::fs::read_dir(folder).unwrap().flatten() {
            let path = entry.path();
            if entry.file_name() == ".git" {
                continue;
            }
            if path.is_dir() {
                walk(root, &path, found);
            } else {
                let name = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
                found.push((name, std::fs::read(&path).unwrap()));
            }
        }
    }
    let mut found = Vec::new();
    walk(folder, folder, &mut found);
    found.sort();
    found
}

impl Case {
    fn switch(&self, git: &Git, branch: &str) -> anyhow::Result<()> {
        git.switch(&git.open(&self.seed)?, branch, None, &Cancel::default())
    }

    fn objects(&self) -> PathBuf {
        self.seed.join(".git").join("lfs").join("objects")
    }

    fn stored(&self) -> Vec<(String, Vec<u8>)> {
        if self.objects().exists() { files(&self.objects()) } else { Vec::new() }
    }

    /// Everything a refused move leaves as it was.
    fn state(&self) -> (String, String, Vec<(String, Vec<u8>)>) {
        let entries = run(&self.seed, &["ls-files", "--stage"]);
        (run(&self.seed, &["symbolic-ref", "HEAD"]), entries, files(&self.seed))
    }

    /// The files with a name of the writer's own.
    fn temporary(&self) -> Vec<String> {
        files(&self.seed).into_iter().map(|(name, _)| name).filter(|name| name.contains(".sgd-write-")).collect()
    }

    /// `side` with a step of the engine that `hook` answers.
    fn switch_with(&self, git: &Git, hook: impl FnMut(&str) -> Option<bool> + 'static) -> anyhow::Result<String> {
        sgd_core::native_write::set_failpoint(Some(Box::new(hook)));
        let done = git.switch_noticing(&git.open(&self.seed).unwrap(), "side", None, &Cancel::new());
        sgd_core::native_write::set_failpoint(None);
        done.map(|notices| notices.join("\n"))
    }

    /// The switch is refused, names `names`, and nothing changed.
    fn assert_refused(&self, git: &Git, branch: &str, names: &[&str]) {
        let before = self.state();
        let error = format!("{:#}", self.switch(git, branch).expect_err("a refusal"));
        assert!(names.iter().all(|name| error.contains(name)), "{error}");
        assert!(before == self.state(), "something changed: {error}");
    }

    /// Real Git with git-lfs finds the checkout clean, also when it reads every file again.
    fn assert_clean(&self) {
        assert_eq!(run(&self.seed, &["status", "--porcelain"]), "");
        for (name, _) in files(&self.seed) {
            let file = std::fs::File::options().write(true).open(self.seed.join(name)).unwrap();
            file.set_modified(SystemTime::now() - Duration::from_secs(100)).unwrap();
        }
        assert_eq!(run(&self.seed, &["status", "--porcelain"]), "");
    }
}

#[test]
fn a_switch_writes_the_content_as_git_with_git_lfs_does() {
    let case = case("lfs_switch");
    let git = engine(&[]);
    for branch in ["side", "main", "side"] {
        run(&case.seed, &["switch", "--quiet", branch]);
        let want = case.state();
        run(&case.seed, &["switch", "--quiet", if branch == "side" { "main" } else { "side" }]);
        case.switch(&git, branch).unwrap();
        assert!(case.state() == want, "{branch}");
        case.assert_clean();
    }
    assert_eq!(std::fs::read(case.seed.join("a.bin")).unwrap(), big(4, 600_000));
    assert!(git.cli_attempts().is_empty());
}

#[test]
fn a_missing_or_damaged_object_refuses_before_the_first_change() {
    let case = case("lfs_switch_missing");
    let git = engine(&[]);
    let kept = case.sandbox.path(&["objects"]);
    std::fs::rename(case.objects(), &kept).unwrap();
    case.assert_refused(&git, "side", &["Git LFS", "3 files", "a.bin", "folder/new.bin", "small.bin", "no remote"]);
    // the premise: git-lfs stops when Git has changed other files already
    let output = common::command().current_dir(&case.seed).args(["switch", "side"]).output().unwrap();
    assert!(!output.status.success());
    assert_eq!(std::fs::read_to_string(case.seed.join("0.txt")).unwrap(), "side\n");
    let _ = std::fs::remove_dir_all(case.objects());
    std::fs::rename(&kept, case.objects()).unwrap();
    run(&case.seed, &["reset", "--quiet", "--hard"]);
    run(&case.seed, &["clean", "--quiet", "-fd"]);
    // the same size, another content
    let oid = run(&case.seed, &["show", "side:a.bin"]);
    let oid = oid.lines().nth(1).unwrap().trim_start_matches("oid sha256:").to_string();
    let object = case.objects().join(&oid[..2]).join(&oid[2..4]).join(&oid);
    let mut permissions = std::fs::metadata(&object).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    std::fs::set_permissions(&object, permissions).unwrap();
    std::fs::write(&object, big(9, 600_000)).unwrap();
    case.assert_refused(&git, "side", &["a.bin", "damaged"]);
    std::fs::write(&object, big(4, 600_000)).unwrap();
    case.switch(&git, "side").unwrap();
    case.assert_clean();
}

#[test]
fn a_person_who_wants_pointers_gets_pointers() {
    let case = case("lfs_switch_skip");
    let plain = engine(&[]);
    let pointer = run(&case.seed, &["show", "side:a.bin"]).into_bytes();
    let read = || std::fs::read(case.seed.join("a.bin")).unwrap();
    let back = || {
        run(&case.seed, &["reset", "--quiet", "--hard"]);
        run(&case.seed, &["switch", "--quiet", "main"]);
    };
    // also where the content is there, as git-lfs does
    for value in ["1", "true", "YES", "on"] {
        case.switch(&engine(&[("GIT_LFS_SKIP_SMUDGE", value)]), "side").unwrap();
        assert_eq!(read(), pointer, "{value}");
        assert_eq!(run(&case.seed, &["status", "--porcelain"]), "");
        back();
    }
    case.switch(&engine(&[("GIT_LFS_SKIP_SMUDGE", "0")]), "side").unwrap();
    assert_eq!(read(), big(4, 600_000));
    back();
    run(&case.seed, &["config", "filter.lfs.process", "git-lfs filter-process --skip"]);
    case.switch(&plain, "side").unwrap();
    assert_eq!(read(), pointer);
    run(&case.seed, &["config", "filter.lfs.process", "git-lfs filter-process"]);
    back();
    // only where it is not there
    run(&case.seed, &["config", "lfs.skipdownloaderrors", "true"]);
    case.switch(&plain, "side").unwrap();
    assert_eq!(read(), big(4, 600_000));
    back();
    let kept = case.sandbox.path(&["objects"]);
    std::fs::rename(case.objects(), &kept).unwrap();
    case.switch(&plain, "side").unwrap();
    assert_eq!(read(), pointer);
    // the files that went are in the store now: nobody else had them
    case.switch(&plain, "main").unwrap();
    assert_eq!(read(), big(1, 5_000));
    assert_eq!(std::fs::read(case.seed.join("gone.bin")).unwrap(), big(2, 300_000));
}

#[test]
fn what_is_not_followed_yet_is_refused_by_name() {
    let case = case("lfs_switch_refused");
    let git = engine(&[]);
    run(&case.seed, &["config", "lfs.storage", "elsewhere"]);
    case.assert_refused(&git, "side", &["lfs.storage"]);
    run(&case.seed, &["config", "--unset", "lfs.storage"]);
    run(&case.seed, &["config", "filter.lfs.process", "my-own-filter"]);
    case.assert_refused(&git, "side", &["a.bin"]);
}

/// The working file is the only copy of its content: it is in the store before the file goes.
#[test]
fn the_only_copy_of_a_content_is_stored_before_the_file_goes() {
    let case = case("lfs_switch_only_copy");
    let git = engine(&[]);
    let all = case.stored();
    for settled in [true, false] {
        run(&case.seed, &["switch", "--quiet", "main"]);
        if settled {
            std::thread::sleep(Duration::from_millis(1100));
            run(&case.seed, &["update-index", "--refresh"]);
        }
        // what `main` has is only in the working folder
        for name in ["a.bin", "gone.bin", "small.bin"] {
            let oid = run(&case.seed, &["show", &format!("main:{name}")]);
            let oid = oid.lines().nth(1).unwrap().trim_start_matches("oid sha256:").to_string();
            std::fs::remove_file(case.objects().join(&oid[..2]).join(&oid[2..4]).join(&oid)).unwrap();
        }
        assert_eq!(case.stored().len(), all.len() - 3);
        // it cannot be stored: nothing is changed, and no part of it stays
        for (step, words) in [
            ("lfs:copy", "only in the working folder"),
            ("lfs:full", "only in the working folder"),
            ("lfs:flush", "only in the working folder"),
            ("close:sgd-", "only in the working folder"),
            ("lfs:rename", "only in the working folder"),
            ("lfs:space", "the disk is too full"),
        ] {
            let wanted = step.to_string();
            sgd_core::native_write::set_failpoint(Some(Box::new(move |name| {
                name.starts_with(&wanted).then_some(false)
            })));
            let before = case.state();
            let error = case.switch(&git, "side");
            sgd_core::native_write::set_failpoint(None);
            let error = format!("{:#}", error.expect_err("a refusal"));
            assert!(error.contains(words) && error.contains("nothing was changed"), "{error}");
            assert!(before == case.state(), "{step}");
            // (git-lfs leaves files of its own there)
            let left = files(&case.seed.join(".git").join("lfs").join("tmp"));
            assert!(!left.iter().any(|(name, _)| name.starts_with("sgd-")), "{step}: {left:?}");
            assert_eq!(case.stored().len(), all.len() - 3, "{step}");
        }
        case.switch(&git, "side").unwrap();
        assert!(case.stored() == all, "every content is in the store again");
        case.switch(&git, "main").unwrap();
        assert_eq!(std::fs::read(case.seed.join("gone.bin")).unwrap(), big(2, 300_000));
        case.assert_clean();
    }
}

/// Another program may have written an object without a flush, just before. (git-lfs flushes none.)
#[test]
fn an_object_that_is_there_is_flushed_before_the_file_goes() {
    use std::cell::RefCell;
    use std::rc::Rc;
    let case = case("lfs_switch_flushed");
    let git = engine(&[]);
    // a second file with the same content needs no flush of its own
    run(&case.seed, &["switch", "--quiet", "main"]);
    case.sandbox.write_bytes(&case.seed, "again.bin", &big(1, 5_000));
    case.sandbox.commit(&case.seed, "again");
    let steps = |stops_at: Option<&'static str>| {
        let (seen, file) = (Rc::new(RefCell::new(Vec::new())), case.seed.join("a.bin"));
        let told = seen.clone();
        let done = case.switch_with(&git, move |step| {
            if step != "lfs:flush" && step != "lfs:folder" {
                return None;
            }
            assert_eq!(std::fs::read(&file).unwrap(), big(1, 5_000), "{step}: the file is still there");
            told.borrow_mut().push(step.to_string());
            (stops_at == Some(step)).then_some(false)
        });
        (done, seen.take())
    };
    for (step, words) in [("lfs:flush", "only in the working folder"), ("lfs:folder", "could not be stored")] {
        let before = case.state();
        let error = format!("{:#}", steps(Some(step)).0.expect_err("a refusal"));
        assert!(error.contains(words) && error.contains("nothing was changed"), "{error}");
        assert!(before == case.state(), "{step}");
    }
    let (done, steps) = steps(None);
    done.unwrap();
    // `a.bin` (as `again.bin`), `gone.bin` and `small.bin`, then their names
    let objects = steps.iter().take_while(|step| *step == "lfs:flush").count();
    assert_eq!(objects, 3, "{steps:?}");
    assert!(steps[objects..].iter().all(|step| step == "lfs:folder"), "{steps:?}");
    // (a folder for each, one or more above them, `objects`, `lfs` and the Git folder)
    assert!((7..=9).contains(&(steps.len() - objects)), "{steps:?}");
}

#[test]
fn a_file_that_keeps_growing_is_not_stored_without_an_end() {
    use std::io::Write;
    let case = case("lfs_switch_grows");
    let git = engine(&[]);
    let (_, bytes) = case.stored().into_iter().find(|(_, bytes)| bytes.len() == 300_000).unwrap();
    let object = case.objects().join(object_of(&case.seed, "main:gone.bin"));
    std::fs::remove_file(object).unwrap();
    let (path, parts) = (case.seed.join("gone.bin"), std::rc::Rc::new(std::cell::Cell::new(0)));
    let (file, counted) = (path.clone(), parts.clone());
    let refused = case.switch_with(&git, move |step| {
        if step == "lfs:part" && counted.replace(counted.get() + 1) < 40 {
            std::fs::File::options().append(true).open(&file).unwrap().write_all(&[7; 300_000]).unwrap();
        }
        None
    });
    let error = format!("{:#}", refused.expect_err("a refusal"));
    assert!(error.contains("gone.bin (it was changed meanwhile)"), "{error}");
    assert!(error.contains("nothing was changed"), "{error}");
    assert!(parts.get() <= 3, "{} parts", parts.get());
    assert!(std::fs::read(&path).unwrap().starts_with(&bytes));
    assert_eq!(run(&case.seed, &["symbolic-ref", "--short", "HEAD"]).trim(), "main");
}

/// `side` changes `huge.bin`, long enough to be copied while the proof reads it, and `run.bin`, which is executable there.
#[cfg(target_os = "linux")]
fn huge_case(name: &str) -> Case {
    use std::os::unix::fs::PermissionsExt;
    let case = case(name);
    for (branch, seed) in [("main", 20), ("side", 30)] {
        run(&case.seed, &["switch", "--quiet", branch]);
        case.sandbox.write_bytes(&case.seed, "sub/huge.bin", &big(seed, 1_500_000));
        case.sandbox.write_bytes(&case.seed, "sub/run.bin", &big(seed + 1, 1_600_000));
        std::fs::set_permissions(case.seed.join("sub/run.bin"), std::fs::Permissions::from_mode(0o755)).unwrap();
        case.sandbox.commit(&case.seed, "huge");
    }
    run(&case.seed, &["switch", "--quiet", "main"]);
    std::thread::sleep(Duration::from_millis(2_200)); // (younger objects are read again: Git's racy rule)
    case
}

#[cfg(target_os = "linux")]
impl Case {
    /// The files of ours in `lfs/tmp`.
    fn waiting(&self) -> Vec<PathBuf> {
        let folder = self.seed.join(".git").join("lfs").join("tmp");
        let all = std::fs::read_dir(folder).into_iter().flatten().flatten().map(|entry| entry.path());
        all.filter(|path| path.file_name().unwrap().to_string_lossy().starts_with("sgd-")).collect()
    }

    fn assert_huge(&self, seed: u8) {
        assert!(std::fs::read(self.seed.join("sub/huge.bin")).unwrap() == big(seed, 1_500_000));
        assert!(std::fs::read(self.seed.join("sub/run.bin")).unwrap() == big(seed + 1, 1_600_000));
        assert_eq!(self.waiting(), Vec::<PathBuf>::new());
    }
}

/// How often the files of a switch to `side` were written by a second read of the object.
#[cfg(target_os = "linux")]
fn second_reads(case: &Case, mut at: impl FnMut(&str) -> Option<bool> + 'static) -> (anyhow::Result<String>, usize) {
    let reads = std::rc::Rc::new(std::cell::Cell::new(0));
    let counted = reads.clone();
    let done = case.switch_with(&engine(&[]), move |step| {
        counted.set(counted.get() + usize::from(step == "lfs:smudge"));
        at(step)
    });
    (done, reads.get())
}

/// (a.bin, small.bin and folder/new.bin are too small for a copy, and an executable file is made as such)
#[cfg(target_os = "linux")]
const WITHOUT_A_COPY: usize = 4;

#[cfg(target_os = "linux")]
#[test]
fn a_large_object_is_read_once_for_its_file() {
    use std::os::unix::fs::MetadataExt;
    let case = huge_case("lfs_once");
    let copies = std::rc::Rc::new(std::cell::Cell::new(0));
    let counted = copies.clone();
    let begins = std::rc::Rc::new(std::cell::Cell::new(std::time::SystemTime::UNIX_EPOCH));
    let begin = begins.clone();
    let (done, reads) = second_reads(&case, move |step| {
        counted.set(counted.get() + usize::from(step == "lfs:full"));
        if step == "worktree:create:sub/huge.bin" {
            // (a disk's clock goes in steps)
            std::thread::sleep(std::time::Duration::from_millis(50));
            begin.set(std::time::SystemTime::now() - std::time::Duration::from_millis(20));
        }
        None
    });
    done.unwrap();
    assert_eq!((reads, copies.get()), (WITHOUT_A_COPY, 1), "and none is made for the executable file");
    case.assert_huge(30);
    let meta = |name: &str| std::fs::metadata(case.seed.join(name)).unwrap();
    // a build that ran while the objects were read is older than the file, as with one that is written now
    assert!(meta("sub/huge.bin").modified().unwrap() >= begins.get(), "it has the date of the proof");
    // (the text beside it was written in its folder)
    std::fs::write(case.seed.join("sub/other"), "x").unwrap();
    let (large, other) = (meta("sub/huge.bin"), meta("sub/other"));
    assert_eq!((large.mode(), large.uid(), large.gid()), (other.mode(), other.uid(), other.gid()));
    std::fs::remove_file(case.seed.join("sub/other")).unwrap();
    case.assert_clean();
}

/// One line of an access list as the system keeps it: who, what, and no name.
#[cfg(target_os = "linux")]
fn entry(who: u16, may: u16) -> Vec<u8> {
    [&who.to_le_bytes()[..], &may.to_le_bytes(), &u32::MAX.to_le_bytes()].concat()
}

/// False: the disk has no such lists.
#[cfg(target_os = "linux")]
fn gives_list(folder: &Path, list: &[u8]) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let name = std::ffi::CString::new(folder.as_os_str().as_bytes()).unwrap();
    let kind = c"system.posix_acl_default";
    // SAFETY: two NUL-terminated names and a list of the length given, which all outlive the call.
    unsafe { libc::setxattr(name.as_ptr(), kind.as_ptr(), list.as_ptr().cast(), list.len(), 0) == 0 }
}

#[cfg(target_os = "linux")]
#[test]
fn a_copy_that_cannot_be_made_or_used_is_no_loss() {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    // it can't be written
    let case = huge_case("lfs_once_unmade");
    let (done, reads) = second_reads(&case, |step| (step == "lfs:copy").then_some(false));
    done.unwrap();
    assert_eq!(reads, WITHOUT_A_COPY + 1);
    case.assert_huge(30);
    // somebody writes to it before it gets its name, and sets its time back
    let case = huge_case("lfs_once_touched");
    let folder = case.seed.join(".git").join("lfs").join("tmp");
    let mut touched = false;
    let (done, reads) = second_reads(&case, move |step| {
        if step == "worktree:create:sub/huge.bin" {
            for entry in std::fs::read_dir(&folder).unwrap().flatten() {
                // (the file itself is asked: on Windows a folder tells its size only when it is closed)
                let data = std::fs::metadata(entry.path()).unwrap();
                if data.len() == 1_500_000 {
                    let time = data.modified().unwrap();
                    let mut file = std::fs::File::options().write(true).open(entry.path()).unwrap();
                    file.write_all(b"theirs").unwrap();
                    file.set_modified(time).unwrap();
                    touched = true;
                }
            }
            assert!(touched, "the premise: there is a copy");
        }
        None
    });
    done.unwrap();
    assert_eq!(reads, WITHOUT_A_COPY + 1);
    case.assert_huge(30);
    // the disk has no room for the copies beside the old files
    let case = huge_case("lfs_once_no_room");
    let (done, reads) = second_reads(&case, |step| (step == "lfs:ahead").then_some(false));
    done.unwrap();
    assert_eq!(reads, WITHOUT_A_COPY + 1);
    case.assert_huge(30);
    // the folder hands an access list on to its files: owner rwx, group r-x, others none
    let case = huge_case("lfs_once_list");
    let list = [&2u32.to_le_bytes()[..], &entry(1, 7), &entry(4, 5), &entry(0x20, 0)].concat();
    if gives_list(&case.seed.join("sub"), &list) {
        let (done, reads) = second_reads(&case, |_| None);
        done.unwrap();
        assert_eq!(reads, WITHOUT_A_COPY + 1);
        case.assert_huge(30);
        let mode = std::fs::metadata(case.seed.join("sub/huge.bin")).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o640, "as a file that is made there");
    } else {
        eprintln!("skipped: this disk has no access lists");
    }
    // the folder gives its files its group
    let case = huge_case("lfs_once_group");
    std::fs::set_permissions(case.seed.join("sub"), std::fs::Permissions::from_mode(0o2755)).unwrap();
    let (done, reads) = second_reads(&case, |_| None);
    done.unwrap();
    assert_eq!(reads, WITHOUT_A_COPY + 1);
    case.assert_huge(30);
}

#[cfg(target_os = "linux")]
#[test]
fn a_copy_goes_when_the_switch_is_refused_or_cancelled() {
    let case = huge_case("lfs_once_refused");
    std::fs::remove_file(case.objects().join(object_of(&case.seed, "side:folder/new.bin"))).unwrap();
    let before = case.state();
    let made = std::rc::Rc::new(std::cell::Cell::new(0));
    let counted = made.clone();
    let (refused, _) = second_reads(&case, move |step| {
        counted.set(counted.get() + usize::from(step == "lfs:full"));
        None
    });
    let error = format!("{:#}", refused.expect_err("a refusal"));
    assert!(error.contains("folder/new.bin") && error.contains("nothing was changed"), "{error}");
    assert!(made.get() >= 1, "the premise: a copy was made");
    assert!(before == case.state());
    assert_eq!(case.waiting(), Vec::<PathBuf>::new());

    let case = huge_case("lfs_once_cancelled");
    let (before, cancel) = (case.state(), Cancel::new());
    let cancels = cancel.clone();
    sgd_core::native_write::set_failpoint(Some(Box::new(move |step| {
        if step == "lfs:part" {
            cancels.cancel();
        }
        None
    })));
    let git = engine(&[]);
    let done = git.switch(&git.open(&case.seed).unwrap(), "side", None, &cancel);
    sgd_core::native_write::set_failpoint(None);
    assert!(done.is_err());
    assert!(before == case.state());
    assert_eq!(case.waiting(), Vec::<PathBuf>::new());
}

/// The same when no attribute names Git LFS any more and Git takes the files for unchanged: the entry is still a pointer.
#[test]
fn the_only_copy_is_stored_also_when_the_attribute_has_gone() {
    let case = case("lfs_switch_no_attribute");
    let all = case.stored();
    std::thread::sleep(Duration::from_millis(1100));
    run(&case.seed, &["update-index", "--refresh"]);
    let main = ["a.bin", "gone.bin", "small.bin"].map(|name| object_of(&case.seed, &format!("main:{name}")));
    for object in &main {
        std::fs::remove_file(case.objects().join(object)).unwrap();
    }
    case.sandbox.write(&case.seed, ".gitattributes", "# nothing\n");
    case.switch(&engine(&[]), "side").unwrap();
    let stored = case.stored();
    for object in main {
        assert!(stored.iter().any(|(at, _)| *at == object), "{object} is nowhere any more");
    }
    assert!(stored.iter().all(|object| all.contains(object)));
}

/// git-lfs leaves its folder and its setting wherever it handles a file. A content that only the working file has is kept with
/// one of the two gone.
#[test]
fn git_lfs_leaves_a_folder_and_a_setting_and_each_of_them_counts() {
    let has = |folder: &Path| {
        let setting = ["config", "--local", "lfs.repositoryformatversion"];
        let setting = common::command().current_dir(folder).args(setting).output().unwrap();
        (folder.join(".git/lfs").is_dir(), setting.status.success())
    };
    let first = case("lfs_traces");
    assert_eq!(has(&first.seed), (true, true));
    assert_eq!(has(&cloned(&first, "clone")), (true, true));
    let plain = first.sandbox.init("plain");
    first.sandbox.write(&plain, "a.txt", "text\n");
    first.sandbox.commit(&plain, "one");
    assert_eq!(has(&plain), (false, false));

    for folder_goes in [true, false] {
        let case = case("lfs_one_trace");
        std::thread::sleep(Duration::from_millis(1100));
        run(&case.seed, &["update-index", "--refresh"]);
        case.sandbox.write(&case.seed, ".gitattributes", "# nothing\n");
        if folder_goes {
            std::fs::remove_dir_all(case.seed.join(".git/lfs")).unwrap();
        } else {
            run(&case.seed, &["config", "--remove-section", "lfs"]);
            std::fs::remove_file(case.objects().join(object_of(&case.seed, "main:gone.bin"))).unwrap();
        }
        run(&case.seed, &["branch", "gone", "main"]);
        // (`side` needs contents that are not there: a branch that only takes the file away)
        run(&case.seed, &["update-ref", "refs/heads/gone", &without(&case, "gone.bin")]);
        case.switch(&engine(&[]), "gone").unwrap();
        assert!(!case.seed.join("gone.bin").exists());
        let stored: Vec<Vec<u8>> = case.stored().into_iter().map(|(_, bytes)| bytes).collect();
        assert!(stored.contains(&big(2, 300_000)), "folder gone {folder_goes}: the only copy is lost");
    }
}

/// The same without the folder and without the setting, which a person can delete: the file that goes is still the only copy.
#[test]
fn the_only_copy_is_stored_also_when_nothing_else_tells_of_git_lfs() {
    let mut lost = Vec::new();
    for (rule, attributes) in
        [("there", None), ("gone", Some("# nothing\n")), ("another filter", Some("*.bin filter=large -text\n"))]
    {
        for way in ["removed", "replaced by a text", "replaced by a text, and the rule goes too"] {
            let case = case("lfs_no_trace");
            run(&case.seed, &["branch", "gone", "main"]);
            let text = format!("100644,{},gone.bin", run(&case.seed, &["rev-parse", "main:0.txt"]).trim());
            let target = match way {
                "removed" => without(&case, "gone.bin"),
                "replaced by a text" => changed(&case, &["--cacheinfo", &text]),
                _ => changed(&case, &["--cacheinfo", &text, "--force-remove", ".gitattributes"]),
            };
            run(&case.seed, &["update-ref", "refs/heads/gone", &target]);
            std::thread::sleep(Duration::from_millis(1100));
            run(&case.seed, &["update-index", "--refresh"]);
            if let Some(attributes) = attributes {
                case.sandbox.write(&case.seed, ".git/info/attributes", attributes);
                case.sandbox.write(&case.seed, ".gitattributes", attributes);
            }
            std::fs::remove_dir_all(case.seed.join(".git/lfs")).unwrap();
            run(&case.seed, &["config", "--remove-section", "lfs"]);
            let done = case.switch(&engine(&[]), "gone");
            let on_disk = std::fs::read(case.seed.join("gone.bin")).is_ok_and(|bytes| bytes == big(2, 300_000));
            let stored = case.stored().into_iter().any(|(_, bytes)| bytes == big(2, 300_000));
            println!("rule {rule}, {way}: done {}, on disk {on_disk}, stored {stored}", done.is_ok());
            if !on_disk && !stored {
                lost.push(format!("rule {rule}, {way}"));
            }
        }
    }
    assert!(lost.is_empty(), "the only copy is lost: {lost:?}");
}

/// A commit on `main` without the file `name`, made beside the working folder.
fn without(case: &Case, name: &str) -> String {
    changed(case, &["--force-remove", name])
}

/// A commit on `main` with what `git update-index` makes of it, beside the working folder.
fn changed(case: &Case, change: &[&str]) -> String {
    let index = case.sandbox.path(&["index"]);
    let git = |arguments: &[&str]| {
        let out =
            common::command().current_dir(&case.seed).env("GIT_INDEX_FILE", &index).args(arguments).output().unwrap();
        assert!(out.status.success(), "{arguments:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    };
    git(&["read-tree", "main"]);
    git(&[&["update-index"], change].concat());
    let tree = git(&["write-tree"]);
    git(&["commit-tree", &tree, "-p", "main", "-m", "changed"])
}

/// Deletes what tells of Git LFS besides the rules and the pointers. The working files are then the only copies.
fn without_traces(folder: &Path) {
    std::thread::sleep(Duration::from_millis(1100));
    run(folder, &["update-index", "--refresh"]);
    std::fs::remove_dir_all(git_folder(folder).join("lfs")).unwrap();
    run(folder, &["config", "--remove-section", "lfs"]);
}

fn git_folder(folder: &Path) -> PathBuf {
    PathBuf::from(run(folder, &["rev-parse", "--absolute-git-dir"]).trim())
}

/// `name` is gone from `folder`, and its content `bytes` is in the store.
fn assert_kept(folder: &Path, name: &str, bytes: &[u8]) {
    assert!(!folder.join(name).exists(), "{name} is still there");
    let store = git_folder(folder).join("lfs").join("objects");
    let stored = store.exists() && files(&store).into_iter().any(|(_, stored)| stored == bytes);
    assert!(stored, "the only copy of {name} is lost");
}

/// A commit `gone` that takes `gone.bin` away, and `main` with a commit of its own.
fn case_where_it_goes(name: &str) -> Case {
    let case = case(name);
    let gone = without(&case, "gone.bin");
    run(&case.seed, &["branch", "gone", &gone]);
    case.sandbox.write(&case.seed, "own.txt", "own\n");
    case.sandbox.commit(&case.seed, "own");
    case
}

#[test]
fn a_merge_keeps_the_only_copy_without_a_trace_of_git_lfs() {
    let case = case_where_it_goes("lfs_no_trace_merge");
    without_traces(&case.seed);
    let git = engine(&[]);
    let head = run(&case.seed, &["rev-parse", "HEAD"]).trim().to_string();
    let location = git.open(&case.seed).unwrap();
    git.merge_branch(&location, "main", &head, "gone", None, &Cancel::default()).unwrap();
    assert_kept(&case.seed, "gone.bin", &big(2, 300_000));
}

#[test]
fn a_pick_keeps_the_only_copy_without_a_trace_of_git_lfs() {
    let case = case_where_it_goes("lfs_no_trace_pick");
    without_traces(&case.seed);
    let git = engine(&[]);
    let gone = run(&case.seed, &["rev-parse", "gone"]).trim().to_string();
    let location = git.open(&case.seed).unwrap();
    git.cherry_pick(&location, &[gone], &CherryPickOptions::default(), None, &Cancel::default()).unwrap();
    assert_kept(&case.seed, "gone.bin", &big(2, 300_000));
}

#[test]
fn a_pull_keeps_the_only_copy_without_a_trace_of_git_lfs() {
    let case = case("lfs_no_trace_pull");
    let ours = cloned(&case, "ours");
    run(&case.seed, &["reset", "--quiet", "--hard", &without(&case, "gone.bin")]);
    without_traces(&ours);
    let git = engine(&[]);
    git.pull(&git.open(&ours).unwrap(), None).unwrap();
    assert_kept(&ours, "gone.bin", &big(2, 300_000));
}

/// A new file that is staged goes with the stash.
#[test]
fn a_stash_keeps_the_only_copy_without_a_trace_of_git_lfs() {
    let case = case("lfs_no_trace_stash");
    case.sandbox.write_bytes(&case.seed, "staged.bin", &big(7, 70_000));
    run(&case.seed, &["add", "staged.bin"]);
    without_traces(&case.seed);
    let git = engine(&[]);
    git.stash(&git.open(&case.seed).unwrap(), None, false, &Cancel::new()).unwrap();
    assert_kept(&case.seed, "staged.bin", &big(7, 70_000));
}

/// What the merge brought goes when it is aborted.
#[test]
fn an_abort_keeps_the_only_copy_without_a_trace_of_git_lfs() {
    let case = case("lfs_no_trace_abort");
    run(&case.seed, &["switch", "--quiet", "-c", "brings"]);
    case.sandbox.write(&case.seed, "0.txt", "theirs\n");
    case.sandbox.write_bytes(&case.seed, "brought.bin", &big(7, 70_000));
    case.sandbox.commit(&case.seed, "brings");
    run(&case.seed, &["switch", "--quiet", "main"]);
    case.sandbox.write(&case.seed, "0.txt", "mine\n");
    case.sandbox.commit(&case.seed, "own");
    let merged = common::command().current_dir(&case.seed).args(["merge", "brings"]).output().unwrap();
    assert!(!merged.status.success(), "0.txt is in conflict");
    std::thread::sleep(Duration::from_millis(1100));
    let _ = common::command().current_dir(&case.seed).args(["update-index", "--refresh"]).output().unwrap();
    std::fs::remove_dir_all(case.seed.join(".git/lfs")).unwrap();
    run(&case.seed, &["config", "--remove-section", "lfs"]);
    let git = engine(&[]);
    let location = git.open(&case.seed).unwrap();
    let lost = git.count_lost_with_merge(&location).unwrap();
    git.abort_merge(&location, &lost, None, &Cancel::new()).unwrap();
    assert_kept(&case.seed, "brought.bin", &big(7, 70_000));
}

#[test]
fn a_submodule_update_keeps_the_only_copy_without_a_trace_of_git_lfs() {
    let case = case("lfs_no_trace_submodule");
    run(&case.seed, &["branch", "gone", &without(&case, "gone.bin")]);
    let outer = case.sandbox.init("outer");
    run(&outer, &["-c", "protocol.file.allow=always", "submodule", "add", "--quiet", &text(&case.seed), "part"]);
    let part = outer.join("part");
    copy_objects(&case.objects(), &git_folder(&part).join("lfs").join("objects"));
    uses_git_lfs(&part);
    run(&part, &["checkout", "--quiet", "--detach", "origin/gone"]);
    case.sandbox.commit(&outer, "gone");
    run(&part, &["checkout", "--quiet", "--detach", "origin/main"]);
    assert_eq!(std::fs::read(part.join("gone.bin")).unwrap(), big(2, 300_000));
    without_traces(&part);
    let git = engine(&[]);
    let location = git.open(&outer).unwrap();
    git.check_out_recorded_submodules(&location, &["part".to_string()], None, &Cancel::new()).unwrap();
    assert_kept(&part, "gone.bin", &big(2, 300_000));
}

/// Size and times are the index's, the content is not: the file is read again, always.
#[test]
fn a_change_that_size_and_time_do_not_show_is_not_lost() {
    let case = case("lfs_switch_same_stat");
    let git = engine(&[]);
    let file = case.seed.join("a.bin");
    let old = SystemTime::now() - Duration::from_secs(1000);
    let set = || std::fs::File::options().write(true).open(&file).unwrap().set_modified(old).unwrap();
    run(&case.seed, &["config", "core.trustctime", "false"]);
    set();
    run(&case.seed, &["update-index", "--refresh"]);
    std::fs::write(&file, big(77, 5_000)).unwrap();
    set();
    case.assert_refused(&git, "side", &["a.bin"]);
    assert_eq!(std::fs::read(&file).unwrap(), big(77, 5_000));
}

#[test]
fn a_fast_forward_a_merge_and_a_pick_bring_the_content_too() {
    let case = case("lfs_switch_merge");
    let git = engine(&[]);
    let location = git.open(&case.seed).unwrap();
    let head = || run(&case.seed, &["rev-parse", "HEAD"]).trim().to_string();
    git.merge_branch(&location, "main", &head(), "side", None, &Cancel::default()).unwrap();
    assert_eq!(std::fs::read(case.seed.join("a.bin")).unwrap(), big(4, 600_000));
    case.assert_clean();
    run(&case.seed, &["reset", "--quiet", "--hard", "main~1"]);
    case.sandbox.write(&case.seed, "own.txt", "own\n");
    case.sandbox.commit(&case.seed, "own");
    let own = head();
    git.merge_branch(&location, "main", &head(), "side", None, &Cancel::default()).unwrap();
    assert_eq!(std::fs::read(case.seed.join("a.bin")).unwrap(), big(4, 600_000));
    assert!(!case.seed.join("gone.bin").exists());
    case.assert_clean();
    run(&case.seed, &["reset", "--quiet", "--hard", &own]);
    let side = run(&case.seed, &["rev-parse", "side"]).trim().to_string();
    git.cherry_pick(&location, &[side], &CherryPickOptions::default(), None, &Cancel::default()).unwrap();
    assert_eq!(std::fs::read(case.seed.join("folder/new.bin")).unwrap(), big(6, 2_000));
    case.assert_clean();
}

/// A branch that took the files out of Git LFS: other attributes, and the content itself in the repository.
#[test]
fn a_branch_without_git_lfs_is_switched_to_and_back() {
    let case = case("lfs_switch_without");
    let git = engine(&[]);
    run(&case.seed, &["switch", "--quiet", "-c", "plain"]);
    case.sandbox.write(&case.seed, ".gitattributes", "*.bin -text\n");
    run(&case.seed, &["add", "--renormalize", "."]);
    case.sandbox.commit(&case.seed, "without");
    assert!(run(&case.seed, &["cat-file", "-s", "plain:gone.bin"]).trim() == "300000");
    for branch in ["main", "plain", "side", "plain", "main"] {
        let from = run(&case.seed, &["branch", "--show-current"]).trim().to_string();
        run(&case.seed, &["switch", "--quiet", branch]);
        let want = case.state();
        run(&case.seed, &["switch", "--quiet", &from]);
        case.switch(&git, branch).unwrap();
        assert!(case.state() == want, "{from} to {branch}");
        case.assert_clean();
    }
}

#[test]
fn linked_worktrees_share_the_store() {
    let case = case("lfs_switch_worktree");
    let git = engine(&[]);
    let linked = case.sandbox.path(&["linked"]);
    run(&case.seed, &["worktree", "add", "--quiet", "-b", "other", linked.to_str().unwrap(), "main"]);
    // the only copies are in the linked worktree
    std::fs::remove_dir_all(case.objects()).unwrap();
    run(&linked, &["branch", "plain", "main"]);
    let skip = engine(&[("GIT_LFS_SKIP_SMUDGE", "1")]);
    skip.switch(&skip.open(&linked).unwrap(), "side", None, &Cancel::default()).unwrap();
    assert!(!case.stored().is_empty(), "the contents that went are in the common store");
    git.switch(&git.open(&linked).unwrap(), "plain", None, &Cancel::default()).unwrap();
    assert_eq!(std::fs::read(linked.join("gone.bin")).unwrap(), big(2, 300_000));
}

/// The disk is full, or the object goes bad, while a file is written: the old file is still there, no part of the new one
/// is, and both contents are in the store.
#[test]
fn a_write_that_fails_leaves_no_half_file() {
    let case = case("lfs_switch_half");
    let git = engine(&[]);
    std::fs::remove_dir_all(case.objects()).unwrap();
    case.sandbox.write_bytes(&case.seed, "a.bin", &big(4, 600_000));
    run(&case.seed, &["add", "a.bin"]); // (the content of `side`, stored again)
    run(&case.seed, &["reset", "--quiet"]);
    case.sandbox.write_bytes(&case.seed, "a.bin", &big(1, 5_000));
    for (name, seed, length) in [("small.bin", 5, 90), ("new.bin", 6, 2_000)] {
        case.sandbox.write_bytes(&case.seed, &format!("other-{name}"), &big(seed, length));
        run(&case.seed, &["add", &format!("other-{name}")]);
        run(&case.seed, &["rm", "--quiet", "--cached", &format!("other-{name}")]);
        std::fs::remove_file(case.seed.join(format!("other-{name}"))).unwrap();
    }
    let mut seen = 0;
    sgd_core::native_write::set_failpoint(Some(Box::new(move |name| {
        seen += usize::from(name == "lfs:smudge");
        (name == "lfs:smudge" && seen == 1).then_some(false)
    })));
    let switched = git.switch_noticing(&git.open(&case.seed).unwrap(), "side", None, &Cancel::default());
    sgd_core::native_write::set_failpoint(None);
    let notices = switched.unwrap().join("\n");
    assert!(notices.contains("a.bin") && notices.contains("was not written"), "{notices}");
    assert_eq!(std::fs::read(case.seed.join("a.bin")).unwrap(), big(1, 5_000));
    assert_eq!(case.temporary(), [""; 0]);
    assert_eq!(std::fs::read(case.seed.join("folder/new.bin")).unwrap(), big(6, 2_000));
    let stored: Vec<Vec<u8>> = case.stored().into_iter().map(|(_, bytes)| bytes).collect();
    assert!(stored.contains(&big(1, 5_000)) && stored.contains(&big(4, 600_000)));
}

/// The person's program saves the file (beside it and then over it, as many do) while the engine writes: what they saved
/// stays, whether the engine's write succeeds or not, and also when they do it in the last moment.
#[test]
fn what_a_person_saves_during_the_write_stays() {
    for (at, fails) in [("lfs:smudge", true), ("lfs:smudge", false), ("worktree:place:a.bin", false)] {
        let case = case("lfs_saved_meanwhile");
        let git = engine(&[]);
        let (file, beside) = (case.seed.join("a.bin"), case.sandbox.path(&["saved"]));
        let mut done = false;
        let notices = case.switch_with(&git, move |step| {
            // (a.bin is the first large file)
            if step != at || std::mem::replace(&mut done, true) {
                return None;
            }
            std::fs::write(&beside, "the person's").unwrap();
            std::fs::rename(&beside, &file).unwrap();
            fails.then_some(false)
        });
        let notices = notices.unwrap();
        assert_eq!(std::fs::read(case.seed.join("a.bin")).unwrap(), b"the person's", "{at} {fails}: {notices}");
        assert!(notices.contains("a.bin"), "{at} {fails}: {notices}");
        assert_eq!(case.temporary(), [""; 0], "{at} {fails}");
        assert!(run(&case.seed, &["status", "--porcelain"]).contains(" M a.bin"), "{at} {fails}");
    }
}

/// A step's name without the numbers of the process and of a file in it, which are others in each run.
#[cfg(unix)]
fn plain(step: &str) -> String {
    step.chars().filter(|letter| !letter.is_ascii_digit()).collect()
}

#[cfg(unix)]
fn copy_folder(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_folder(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// An edit that keeps the size and sets the old times again (`cp -p`, `rsync -t`), at each step of a switch, in every file
/// that still has its content: a large and a small one that are replaced, and one that is removed.
#[cfg(unix)]
#[test]
fn an_edit_whose_times_are_set_back_during_the_write_stays() {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    let names = ["a.bin", "gone.bin", "small.bin"];
    for only_copy in [false, true] {
        let first = case("lfs_times_set_back");
        // (a copy: the filter is a program, and is slow)
        let fresh = || {
            let sandbox = Sandbox::new("lfs_times_set_back");
            let seed = sandbox.path(&["seed"]);
            copy_folder(&first.seed, &seed);
            let case = Case { sandbox, seed };
            run(&case.seed, &["update-index", "-q", "--refresh"]);
            for name in names.iter().filter(|_| only_copy) {
                std::fs::remove_file(case.objects().join(object_of(&case.seed, &format!("main:{name}")))).unwrap();
            }
            case
        };
        let git = engine(&[]);
        // (the first action of the process takes steps that no later one does)
        fresh().switch(&git, "side").unwrap();
        let steps = Rc::new(RefCell::new(Vec::new()));
        let seen = steps.clone();
        let all = fresh().switch_with(&git, move |step| {
            let step = plain(step);
            if !seen.borrow().contains(&step) {
                seen.borrow_mut().push(step);
            }
            None
        });
        all.unwrap();
        let steps = steps.take();
        assert!(steps.iter().any(|step| step == "worktree:place:a.bin"), "{steps:?}");
        for at in &steps {
            let case = fresh();
            let old: Vec<Vec<u8>> = names.iter().map(|name| std::fs::read(case.seed.join(name)).unwrap()).collect();
            let edited = Rc::new(RefCell::new(Vec::new()));
            let (step_of_edit, folder, done, made) = (at.clone(), case.seed.clone(), Cell::new(false), edited.clone());
            let answer = case.switch_with(&git, move |step| {
                if plain(step) == step_of_edit && !done.replace(true) {
                    for (name, old) in names.iter().zip(&old) {
                        let file = folder.join(name);
                        if std::fs::read(&file).is_ok_and(|now| now == *old) {
                            let time = std::fs::metadata(&file).unwrap().modified().unwrap();
                            let mine = [&b"mine"[..], &old[4..]].concat();
                            std::fs::write(&file, &mine).unwrap();
                            std::fs::File::options().write(true).open(&file).unwrap().set_modified(time).unwrap();
                            made.borrow_mut().push((name.to_string(), mine));
                        }
                    }
                }
                None
            });
            for (name, mine) in edited.take() {
                let now = std::fs::read(case.seed.join(&name)).unwrap_or_default();
                assert!(now == mine, "{name}, at {at}, only copy {only_copy}: the edit is gone; {answer:?}");
            }
            assert_eq!(case.temporary(), [""; 0], "{at}");
        }
    }
}

/// Its change time alone moved between the look and the write (another mode and back): no edit, so the switch goes on.
#[cfg(unix)]
#[test]
fn a_large_file_whose_change_time_alone_moves_is_replaced() {
    use std::os::unix::fs::PermissionsExt;
    let case = case("lfs_change_time_alone");
    let (folder, mut done) = (case.seed.clone(), false);
    let answer = case.switch_with(&engine(&[]), move |step| {
        if step == "lfs:smudge" && !std::mem::replace(&mut done, true) {
            for name in ["a.bin", "small.bin"] {
                let before = std::fs::metadata(folder.join(name)).unwrap().permissions();
                std::fs::set_permissions(folder.join(name), std::fs::Permissions::from_mode(0o600)).unwrap();
                std::fs::set_permissions(folder.join(name), before).unwrap();
            }
        }
        None
    });
    assert_eq!(answer.unwrap(), "");
    assert_eq!(std::fs::read(case.seed.join("a.bin")).unwrap(), big(4, 600_000));
    assert_eq!(std::fs::read(case.seed.join("small.bin")).unwrap(), big(5, 90));
    case.assert_clean();
}

/// The process is killed while it writes a large file: the old one is whole, or gone when the new one was about to take its
/// place (its content is in the store). The next switch finishes, and clears away what was left.
#[test]
fn a_switch_that_is_killed_can_be_made_again() {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    for at in ["lfs:smudge", "worktree:place:a.bin"] {
        let case = case("lfs_killed");
        let git = engine(&[]);
        let died = catch_unwind(AssertUnwindSafe(|| case.switch_with(&git, move |step| (step == at).then_some(true))));
        sgd_core::native_write::set_failpoint(None);
        assert!(died.is_err(), "{at}: the premise");
        let left = std::fs::read(case.seed.join("a.bin")).ok();
        assert_eq!(left, (at == "lfs:smudge").then(|| big(1, 5_000)), "{at}");
        assert!(case.stored().iter().any(|(_, bytes)| *bytes == big(1, 5_000)), "{at}");
        assert_eq!(case.temporary().len(), 1, "{at}: the premise");
        case.switch(&engine(&[]), "side").unwrap_or_else(|error| panic!("{at}: {error:#}"));
        assert_eq!(std::fs::read(case.seed.join("a.bin")).unwrap(), big(4, 600_000), "{at}");
        assert_eq!(case.temporary(), [""; 0], "{at}");
        case.assert_clean();
    }
}

/// `main:a.bin`'s object name, for `revision`.
fn object_of(folder: &Path, revision: &str) -> String {
    let pointer = run(folder, &["show", revision]);
    let oid = pointer.lines().nth(1).unwrap().trim_start_matches("oid sha256:").to_string();
    format!("{}/{}/{oid}", &oid[..2], &oid[2..4])
}

fn text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// A clone with the settings of git-lfs, its files written and every object in its store.
fn cloned(case: &Case, name: &str) -> PathBuf {
    let clone = case.sandbox.path(&[name]);
    run(&case.sandbox.root, &["clone", "--quiet", "--no-checkout", "--no-hardlinks", &text(&case.seed), &text(&clone)]);
    uses_git_lfs(&clone);
    copy_objects(&case.objects(), &clone.join(".git").join("lfs").join("objects"));
    run(&clone, &["reset", "--quiet", "--hard"]);
    clone
}

fn copy_objects(from: &Path, to: &Path) {
    for (name, bytes) in files(from) {
        let target = to.join(&name);
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        if !target.exists() {
            std::fs::write(target, bytes).unwrap();
        }
    }
}

fn status(folder: &Path) -> String {
    run(folder, &["status", "--porcelain"])
}

#[test]
fn a_pull_writes_the_content_and_refuses_when_it_is_not_there() {
    let case = case("lfs_pull");
    run(&case.seed, &["branch", "next", "side"]);
    let (oracle, ours) = (cloned(&case, "oracle"), cloned(&case, "ours"));
    run(&case.seed, &["merge", "--quiet", "--ff-only", "next"]);
    let git = engine(&[]);
    let location = git.open(&ours).unwrap();
    let store = ours.join(".git").join("lfs").join("objects");
    let lost = store.join(object_of(&case.seed, "side:a.bin"));
    let bytes = std::fs::read(&lost).unwrap();
    std::fs::remove_file(&lost).unwrap();
    // (the remote is a folder and would give it)
    std::fs::remove_file(case.objects().join(object_of(&case.seed, "side:a.bin"))).unwrap();
    let (before, head) = (files(&ours), run(&ours, &["rev-parse", "HEAD"]));
    let error = format!("{:#}", git.pull(&location, None).expect_err("the content is not there"));
    assert!(error.contains("a.bin") && error.contains("commits were fetched"), "{error}");
    assert!(error.contains("your branch are unchanged") && !error.contains("nothing was changed"), "{error}");
    assert_eq!(run(&ours, &["rev-parse", "origin/main"]), run(&case.seed, &["rev-parse", "main"]));
    assert!(before == files(&ours) && head == run(&ours, &["rev-parse", "HEAD"]) && status(&ours).is_empty());
    std::fs::write(&lost, bytes).unwrap();
    git.pull(&location, None).unwrap();
    run(&oracle, &["pull", "--quiet", "--ff-only"]);
    assert!(files(&ours) == files(&oracle));
    assert_eq!(std::fs::read(ours.join("a.bin")).unwrap(), big(4, 600_000));
    assert_eq!(run(&ours, &["rev-parse", "HEAD"]), run(&oracle, &["rev-parse", "HEAD"]));
    assert_eq!(status(&ours), "");
}

/// The stash is Git's (stashing a changed LFS file is refused here); its content comes from the store.
#[test]
fn a_stash_is_applied_with_the_content() {
    let case = case("lfs_stash_apply");
    let git = engine(&[]);
    case.sandbox.write_bytes(&case.seed, "a.bin", &big(8, 400_000));
    case.sandbox.write(&case.seed, "0.txt", "mine\n");
    run(&case.seed, &["stash", "push", "--quiet"]);
    assert_eq!(std::fs::read(case.seed.join("a.bin")).unwrap(), big(1, 5_000));
    let location = git.open(&case.seed).unwrap();
    let stashes = git.stashes(&location).unwrap();
    let object = case.objects().join(object_of(&case.seed, "stash@{0}:a.bin"));
    let kept = case.sandbox.path(&["object"]);
    std::fs::rename(&object, &kept).unwrap();
    let before = case.state();
    let error = format!("{:#}", git.apply_stash(&location, &stashes[0], true, &Cancel::new()).expect_err("missing"));
    assert!(error.contains("a.bin") && error.contains("Nothing was changed"), "{error}");
    assert!(before == case.state());
    std::fs::rename(&kept, &object).unwrap();
    git.apply_stash(&location, &stashes[0], true, &Cancel::new()).unwrap();
    assert_eq!(std::fs::read(case.seed.join("a.bin")).unwrap(), big(8, 400_000));
    assert_eq!(status(&case.seed), " M 0.txt\n M a.bin\n");
    assert_eq!(run(&case.seed, &["stash", "list"]), "");
}

#[test]
fn an_aborted_merge_brings_the_content_back() {
    let case = case("lfs_abort");
    let git = engine(&[]);
    case.sandbox.write(&case.seed, "0.txt", "mine\n");
    case.sandbox.commit(&case.seed, "own");
    let before = case.state();
    let merged = common::command().current_dir(&case.seed).args(["merge", "side"]).output().unwrap();
    assert!(!merged.status.success(), "0.txt is in conflict");
    assert_eq!(std::fs::read(case.seed.join("a.bin")).unwrap(), big(4, 600_000));
    // what the merge brought is only in the working folder now
    let stored = case.stored();
    std::fs::remove_file(case.objects().join(object_of(&case.seed, "side:a.bin"))).unwrap();
    let location = git.open(&case.seed).unwrap();
    let lost = git.count_lost_with_merge(&location).unwrap();
    git.abort_merge(&location, &lost, None, &Cancel::new()).unwrap();
    assert!(before == case.state());
    assert!(stored == case.stored(), "the merge's content is in the store again");
    case.assert_clean();
}

#[test]
fn a_submodule_is_checked_out_with_its_content() {
    let case = case("lfs_submodule");
    let git = engine(&[]);
    let outer = case.sandbox.init("outer");
    run(&outer, &["-c", "protocol.file.allow=always", "submodule", "add", "--quiet", &text(&case.seed), "part"]);
    let part = outer.join("part");
    let store = PathBuf::from(run(&part, &["rev-parse", "--absolute-git-dir"]).trim()).join("lfs").join("objects");
    copy_objects(&case.objects(), &store);
    uses_git_lfs(&part);
    run(&part, &["checkout", "--quiet", "--detach", "origin/side"]);
    case.sandbox.commit(&outer, "side");
    run(&part, &["checkout", "--quiet", "--detach", "origin/main"]);
    assert_eq!(std::fs::read(part.join("gone.bin")).unwrap(), big(2, 300_000));
    let location = git.open(&outer).unwrap();
    git.check_out_recorded_submodules(&location, &["part".to_string()], None, &Cancel::new()).unwrap();
    assert_eq!(std::fs::read(part.join("a.bin")).unwrap(), big(4, 600_000));
    assert_eq!(std::fs::read(part.join("folder/new.bin")).unwrap(), big(6, 2_000));
    assert!(!part.join("gone.bin").exists());
    assert_eq!((status(&part), status(&outer)), (String::new(), String::new()));
}

#[test]
fn a_removed_worktree_leaves_its_contents_in_the_store() {
    let case = case("lfs_worktree_remove");
    let git = engine(&[]);
    let linked = case.sandbox.path(&["linked"]);
    run(&case.seed, &["worktree", "add", "--quiet", "-b", "other", linked.to_str().unwrap(), "side"]);
    let all = case.stored();
    std::fs::remove_dir_all(case.objects()).unwrap();
    let location = git.open(&case.seed).unwrap();
    let find = || git.worktrees(&location).unwrap().into_iter().find(|one| one.path.ends_with("linked")).unwrap();
    // a changed LFS file: the folder stays
    case.sandbox.write_bytes(&linked, "a.bin", &big(9, 600_000));
    git.remove_worktree(&location, &find()).expect_err("a changed file");
    assert_eq!(std::fs::read(linked.join("a.bin")).unwrap(), big(9, 600_000));
    case.sandbox.write_bytes(&linked, "a.bin", &big(4, 600_000));
    git.remove_worktree(&location, &find()).unwrap();
    assert!(!linked.exists());
    let stored = case.stored();
    assert_eq!(stored.len(), 3, "a.bin, small.bin and new.bin of `side`");
    assert!(stored.iter().all(|object| all.contains(object)));
}

#[test]
fn a_new_worktree_gets_the_content() {
    let case = case("lfs_worktree_add");
    let git = engine(&[]);
    let (oracle, ours) = (case.sandbox.path(&["oracle"]), case.sandbox.path(&["ours"]));
    run(&case.seed, &["worktree", "add", "--quiet", "-b", "theirs", oracle.to_str().unwrap(), "side"]);
    let location = git.open(&case.seed).unwrap();
    let object = case.objects().join(object_of(&case.seed, "side:a.bin"));
    let kept = case.sandbox.path(&["object"]);
    std::fs::rename(&object, &kept).unwrap();
    let error = git.add_worktree(&location, &ours, "mine", Some("side"), None, &Cancel::new());
    let error = format!("{:#}", error.expect_err("the content is not there"));
    assert!(error.contains("a.bin") && error.contains("nothing was changed"), "{error}");
    assert!(!ours.exists() && !run(&case.seed, &["branch", "--list", "mine"]).contains("mine"));
    assert!(!case.seed.join(".git").join("worktrees").join("ours").exists());
    std::fs::rename(&kept, &object).unwrap();
    git.add_worktree(&location, &ours, "mine", Some("side"), None, &Cancel::new()).unwrap();
    assert!(files(&ours) == files(&oracle));
    assert_eq!(run(&ours, &["ls-files", "--stage"]), run(&oracle, &["ls-files", "--stage"]));
    assert_eq!(status(&ours), "");
}

/// A Cancel in the middle of a large file, the first one or one after files that are there already: it is told as one, and
/// nothing of the new worktree stays.
#[test]
fn a_cancelled_new_worktree_leaves_nothing() {
    let case = case("lfs_worktree_cancel");
    let git = engine(&[]);
    let ours = case.sandbox.path(&["ours"]);
    let before = case.state();
    let add = |at: usize| {
        let cancel = Cancel::new();
        let (asked, mut parts) = (cancel.clone(), 0);
        let seen = std::rc::Rc::new(std::cell::Cell::new(0));
        let count = seen.clone();
        sgd_core::native_write::set_failpoint(Some(Box::new(move |name| {
            parts += usize::from(name == "lfs:part");
            count.set(parts);
            if parts == at {
                asked.cancel();
            }
            None
        })));
        let added = git.add_worktree(&git.open(&case.seed).unwrap(), &ours, "mine", Some("side"), None, &cancel);
        sgd_core::native_write::set_failpoint(None);
        (added, seen.get())
    };
    let (added, all) = add(usize::MAX);
    added.unwrap();
    run(&case.seed, &["worktree", "remove", "--force", ours.to_str().unwrap()]);
    run(&case.seed, &["branch", "--quiet", "-D", "mine"]);
    assert!(all > 3, "{all}");
    // (after the last part the content is whole: the Cancel is heard before the next one)
    for at in 1..all {
        let error = add(at).0.expect_err("cancelled");
        assert!(sgd_core::is_cancelled(&error), "{at} of {all}: {error:#}");
        assert!(!ours.exists() && !case.seed.join(".git/worktrees/ours").exists(), "{at}");
        assert_eq!(run(&case.seed, &["branch", "--list", "mine"]).trim(), "", "{at}");
        assert!(before == case.state(), "{at}");
    }
}

/// `git clone --shared`: the content is in the store of the other repository, which git-lfs links to. Here it is read
/// there, and what only the other one has does not count as stored.
#[test]
fn the_content_is_found_in_the_store_of_an_alternate() {
    let case = case("lfs_alternate");
    let git = engine(&[]);
    let shared = cloned(&case, "shared");
    let store = shared.join(".git").join("lfs").join("objects");
    run(&shared, &["branch", "side", "origin/side"]);
    std::fs::remove_dir_all(&store).unwrap();
    // (the remote is the folder of the other repository and would give it, too)
    run(&shared, &["config", "--unset", "remote.origin.url"]);
    let location = git.open(&shared).unwrap();
    let error = git.switch(&location, "side", None, &Cancel::new()).expect_err("the premise: nobody has it");
    assert!(format!("{error:#}").contains("a.bin"), "{error:#}");
    let info = shared.join(".git").join("objects").join("info");
    std::fs::create_dir_all(&info).unwrap();
    std::fs::write(info.join("alternates"), format!("{}\n", text(&case.seed.join(".git").join("objects")))).unwrap();
    let lent = case.stored();
    // a damaged object there is not taken
    let object = case.objects().join(object_of(&case.seed, "side:a.bin"));
    let kept = case.sandbox.path(&["object"]);
    std::fs::rename(&object, &kept).unwrap();
    std::fs::write(&object, big(9, 600_000)).unwrap();
    git.switch(&location, "side", None, &Cancel::new()).expect_err("damaged");
    assert_eq!(std::fs::read(shared.join("a.bin")).unwrap(), big(1, 5_000));
    std::fs::remove_file(&object).unwrap();
    std::fs::rename(&kept, &object).unwrap();
    git.switch(&location, "side", None, &Cancel::new()).unwrap();
    assert_eq!(std::fs::read(shared.join("a.bin")).unwrap(), big(4, 600_000));
    assert!(lent == case.stored(), "the other repository is only read");
    // (before `git status`, whose git-lfs stores what it reads)
    assert_eq!(files(&store).len(), 3, "the files of `main` that went are in the own store");
    assert_eq!(status(&shared), "");
}

/// The index changes between the two proofs of a switch: an object that was read whole is not read again.
#[cfg(unix)]
#[test]
fn a_second_proof_does_not_read_the_objects_again() {
    let case = case("lfs_read_once");
    let git = engine(&[]);
    std::thread::sleep(Duration::from_millis(2_200)); // (younger objects are read again: Git's racy rule)
    let script = [
        "#!/bin/sh",
        "[ \"$1\" = prepared ] && [ ! -e .git/once ] || exit 0",
        ": > .git/once",
        "unset GIT_DIR GIT_INDEX_FILE",
        "echo new > staged.txt",
        // (without a folder for hooks: git-lfs would write its own ones here)
        &format!("{} -c core.hooksPath=.git/HEAD add staged.txt", common::git_in_sh()),
    ];
    run(&case.seed, &["config", "--unset", "core.hooksPath"]);
    common::write_hook(case.seed.join(".git").join("hooks").join("reference-transaction"), script.join("\n") + "\n")
        .unwrap();
    let (reads, flushed) = <(std::rc::Rc<std::cell::Cell<usize>>, std::rc::Rc<std::cell::Cell<usize>>)>::default();
    let (seen, settled) = (reads.clone(), flushed.clone());
    sgd_core::native_write::set_failpoint(Some(Box::new(move |name| {
        seen.set(seen.get() + usize::from(name == "lfs:read"));
        settled.set(settled.get() + usize::from(name == "lfs:flush"));
        None
    })));
    let switched = case.switch(&git, "side");
    sgd_core::native_write::set_failpoint(None);
    switched.unwrap();
    assert!(case.seed.join(".git").join("once").exists(), "the premise: the index was changed under way");
    // three that are written, three whose files go
    assert_eq!(reads.get(), 6);
    assert_eq!(flushed.get(), 3, "and those three are flushed once");
    assert_eq!(status(&case.seed), "A  staged.txt\n");
}

/// Cancel while the large files are read or stored: nothing is changed.
#[test]
fn cancel_is_heard_while_large_files_are_read() {
    let case = case("lfs_cancel");
    let git = engine(&[]);
    std::fs::remove_file(case.objects().join(object_of(&case.seed, "main:gone.bin"))).unwrap();
    let before = case.state();
    for step in ["lfs:read", "lfs:copy", "lfs:part"] {
        let cancel = Cancel::new();
        let asked = cancel.clone();
        sgd_core::native_write::set_failpoint(Some(Box::new(move |name| {
            if name == step {
                asked.cancel();
            }
            None
        })));
        let switched = git.switch(&git.open(&case.seed).unwrap(), "side", None, &cancel);
        sgd_core::native_write::set_failpoint(None);
        let error = switched.expect_err("cancelled");
        assert!(sgd_core::is_cancelled(&error), "{step}: {error:#}");
        assert!(before == case.state(), "{step}");
        let left = files(&case.seed.join(".git").join("lfs").join("tmp"));
        assert!(!left.iter().any(|(name, _)| name.starts_with("sgd-")), "{step}: {left:?}");
    }
    case.switch(&git, "side").unwrap();
    case.assert_clean();
}

/// A Cancel in the middle of a large file: the old one stays, and no part of the new one. Was nothing changed by then, the
/// switch was cancelled; else it says that it stopped halfway, and the next one finishes it.
#[test]
fn cancel_is_heard_while_a_large_file_is_written() {
    let case = case("lfs_cancel_write");
    run(&case.seed, &["switch", "--quiet", "-c", "deep"]);
    case.sandbox.write_bytes(&case.seed, "one/two/new.bin", &big(7, 700_000));
    case.sandbox.commit(&case.seed, "deep");
    run(&case.seed, &["switch", "--quiet", "main"]);
    let git = engine(&[]);
    let before = case.state();
    for (branch, halfway) in [("deep", false), ("side", true)] {
        let cancel = Cancel::new();
        let (asked, mut parts) = (cancel.clone(), 0);
        sgd_core::native_write::set_failpoint(Some(Box::new(move |name| {
            parts += usize::from(name == "lfs:part");
            if parts == 2 {
                asked.cancel();
            }
            None
        })));
        let progress = std::cell::RefCell::new(Vec::new());
        let report = |now: sgd_core::Progress| progress.borrow_mut().push(now.can_cancel);
        let switched = git.switch(&git.open(&case.seed).unwrap(), branch, Some(&report), &cancel);
        sgd_core::native_write::set_failpoint(None);
        let error = switched.expect_err("cancelled");
        assert_eq!(sgd_core::is_cancelled(&error), !halfway, "{error:#}");
        assert_eq!(case.temporary(), [""; 0], "{branch}");
        if halfway {
            assert!(format!("{error:#}").contains("stopped halfway"), "{error:#}");
            assert_eq!(std::fs::read(case.seed.join("a.bin")).unwrap(), big(1, 5_000));
            let told = progress.into_inner();
            assert!(!told.is_empty() && told.iter().all(|can| *can), "the button is there: {told:?}");
        } else {
            assert!(before == case.state() && !case.seed.join("one").exists());
        }
    }
    case.switch(&git, "side").unwrap();
    case.assert_clean();
}

/// The disk becomes full in the middle of one large file: in the store, and in the working folder.
#[test]
fn a_disk_that_fills_halfway_leaves_no_part_of_a_file() {
    let case = case("lfs_full");
    let git = engine(&[]);
    std::fs::remove_file(case.objects().join(object_of(&case.seed, "main:gone.bin"))).unwrap();
    let (before, stored) = (case.state(), case.stored());
    let fail_at = |part: usize| {
        let mut parts = 0;
        sgd_core::native_write::set_failpoint(Some(Box::new(move |name| {
            parts += usize::from(name == "lfs:part");
            (name == "lfs:part" && parts == part).then_some(false)
        })));
    };
    // `gone.bin` (300,000 bytes, two parts) is stored first
    fail_at(2);
    let switched = case.switch(&git, "side");
    sgd_core::native_write::set_failpoint(None);
    let error = format!("{:#}", switched.expect_err("the store is full"));
    assert!(error.contains("gone.bin") && error.contains("nothing was changed"), "{error}");
    assert!(before == case.state() && stored == case.stored());
    let left = files(&case.seed.join(".git").join("lfs").join("tmp"));
    assert!(!left.iter().any(|(name, _)| name.starts_with("sgd-")), "{left:?}");
    // then `a.bin` (600,000 bytes, three parts) is written
    fail_at(4);
    let switched = git.switch_noticing(&git.open(&case.seed).unwrap(), "side", None, &Cancel::new());
    sgd_core::native_write::set_failpoint(None);
    let notices = switched.unwrap().join("\n");
    assert!(notices.contains("a.bin") && notices.contains("was not written"), "{notices}");
    assert_eq!(std::fs::read(case.seed.join("a.bin")).unwrap(), big(1, 5_000));
    assert_eq!(case.temporary(), [""; 0]);
    let contents: Vec<Vec<u8>> = case.stored().into_iter().map(|(_, bytes)| bytes).collect();
    for content in [big(1, 5_000), big(4, 600_000), big(2, 300_000)] {
        assert!(contents.contains(&content));
    }
}

/// From now on only the files of the top folder are in the checkout.
fn leaves_folders_out(folder: &Path) {
    run(folder, &["config", "core.sparseCheckout", "true"]);
    run(folder, &["config", "core.sparseCheckoutCone", "true"]);
    std::fs::create_dir_all(git_folder(folder).join("info")).unwrap();
    std::fs::write(git_folder(folder).join("info").join("sparse-checkout"), "/*\n!/*/\n").unwrap();
}

/// The object of `name` on `side` goes out of the store.
fn forgets(case: &Case, name: &str) {
    let pointer = run(&case.seed, &["show", &format!("side:{name}")]);
    let oid = pointer.lines().nth(1).unwrap().trim_start_matches("oid sha256:").to_string();
    std::fs::remove_file(case.objects().join(&oid[..2]).join(&oid[2..4]).join(&oid)).unwrap();
}

#[test]
fn a_sparse_checkout_needs_only_the_contents_that_it_writes() {
    let case = case("lfs_switch_sparse");
    let git = engine(&[]);
    leaves_folders_out(&case.seed);
    forgets(&case, "folder/new.bin");
    case.switch(&git, "side").unwrap();
    assert!(!case.seed.join("folder").exists());
    assert_eq!(std::fs::read(case.seed.join("a.bin")).unwrap(), big(4, 600_000));
    case.assert_clean();
    case.switch(&git, "main").unwrap();
    forgets(&case, "small.bin");
    case.assert_refused(&git, "side", &["Git LFS", "small.bin"]);
    let error = format!("{:#}", case.switch(&git, "side").unwrap_err());
    assert!(!error.contains("folder/new.bin"), "{error}");
}

/// A changed file outside stays, and the files that come in the same switch get their own contents.
#[test]
fn a_changed_file_that_stays_outside_does_not_mix_up_the_contents() {
    let changed = |name: &str| {
        let case = case(name);
        run(&case.seed, &["switch", "--quiet", "side"]);
        run(&case.seed, &["switch", "--quiet", "-c", "later"]);
        for (file, seed) in [("small.bin", 7), ("y.bin", 8), ("z.bin", 9)] {
            case.sandbox.write_bytes(&case.seed, file, &big(seed, 700 + usize::from(seed)));
        }
        case.sandbox.commit(&case.seed, "three");
        run(&case.seed, &["switch", "--quiet", "side"]);
        leaves_folders_out(&case.seed);
        case.sandbox.write_bytes(&case.seed, "folder/new.bin", b"mine");
        case
    };
    let (twin, case) = (changed("lfs_switch_stays_git"), changed("lfs_switch_stays"));
    run(&twin.seed, &["switch", "--quiet", "later"]);
    let git = engine(&[]);
    let notices = git.switch_noticing(&git.open(&case.seed).unwrap(), "later", None, &Cancel::new()).unwrap();
    assert!(notices.iter().any(|notice| notice.contains("folder/new.bin")), "{notices:?}");
    assert_eq!(std::fs::read(case.seed.join("folder/new.bin")).unwrap(), b"mine");
    assert_eq!(std::fs::read(case.seed.join("small.bin")).unwrap(), big(7, 707));
    assert!(files(&case.seed) == files(&twin.seed));
    let status = ["status", "--porcelain"];
    assert_eq!(run(&case.seed, &status), run(&twin.seed, &status));
}
