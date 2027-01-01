//! Files that are staged, unstaged and staged again: what is opened, and that the result is Git's.

use super::known_objects::{All, LOOKS};
use crate::index_tests::common::{self, Sandbox, run, run_input};
use crate::{Git, RepositoryLocation};
use git2::Oid;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::PoisonError;
use std::time::{Duration, SystemTime};

/// So many that several threads store them, each into a file of its own.
const MANY: usize = 99;
const OLD: Duration = Duration::from_secs(1_700_000_000);

struct Work {
    _sandbox: Sandbox,
    at: PathBuf,
    git: Git,
    location: RepositoryLocation,
    ids: BTreeSet<Oid>,
    /// The object folder, as the memory names it.
    objects: PathBuf,
}

impl Work {
    /// A repository with `count` changed files. Their contents are in no other test, which the same process can run beside this.
    fn new(name: &str, count: usize, format: &str) -> Work {
        let sandbox = Sandbox::new(&format!("known_objects_{name}"));
        let at = sandbox.path(&["repo"]);
        std::fs::create_dir_all(&at).unwrap();
        run(&at, &["init", "--quiet", "--initial-branch=main", &format!("--object-format={format}")]);
        let names: Vec<String> = (0..count).map(|n| format!("d{}/file-{n:03}", n % 7)).collect();
        for name in &names {
            sandbox.write(&at, name, "the first content\n");
        }
        run(&at, &["add", "-A"]);
        run(&at, &["commit", "--quiet", "-m", "first"]);
        let line = |file: &str| format!("{name}, {format}: the content of {file}\n");
        for file in &names {
            sandbox.write(&at, file, &line(file).repeat(30));
        }
        let listed = run_input(&at, &(names.join("\n") + "\n"), &["hash-object", "--stdin-paths"]);
        let ids = listed.lines().map(common::oid).collect();
        let git = crate::config_context::unit_test_git();
        let location = git.open(&at).unwrap();
        let objects = std::fs::canonicalize(at.join(".git/objects")).unwrap();
        Work { _sandbox: sandbox, at, git, location, ids, objects }
    }

    fn stage(&self) -> anyhow::Result<()> {
        self.git.stage(&self.location, &self.git.status(&self.location).unwrap().changes)
    }

    fn unstage(&self) {
        self.git.unstage(&self.location, &self.git.status(&self.location).unwrap().changes).unwrap();
        assert_eq!(run(&self.at, &["diff", "--cached", "--name-only"]), "");
    }

    /// How many objects of these files were opened since the last call, by the staging or by the index.
    fn looks(&self) -> usize {
        let mut looks = LOOKS.lock().unwrap_or_else(PoisonError::into_inner);
        let before = looks.len();
        looks.retain(|(place, id)| *place != self.objects || !self.ids.contains(id));
        before - looks.len()
    }

    fn file(&self, id: Oid) -> PathBuf {
        let name = id.to_string();
        self.at.join(".git/objects").join(&name[..2]).join(&name[2..])
    }

    fn one(&self) -> (Oid, PathBuf) {
        let id = *self.ids.first().unwrap();
        (id, self.file(id))
    }

    /// The index names the files as Git does, and every object is there and whole.
    fn assert_staged(&self, what: &str) {
        let of_ours = run(&self.at, &["ls-files", "--stage"]);
        let index = self.at.join(".git/index");
        let ours = std::fs::read(&index).unwrap();
        run(&self.at, &["reset", "--quiet"]);
        run(&self.at, &["add", "-A"]);
        assert_eq!(of_ours, run(&self.at, &["ls-files", "--stage"]), "{what}");
        std::fs::write(&index, ours).unwrap();
        let faults = run(&self.at, &["fsck", "--full", "--strict"]);
        assert!(!faults.contains("error") && !faults.contains("missing"), "{what}: {faults}");
    }
}

fn set_time(file: &Path, time: SystemTime) {
    writable(file);
    std::fs::File::options().write(true).open(file).unwrap().set_modified(time).unwrap();
}

fn writable(file: &Path) {
    let mut rights = std::fs::metadata(file).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    rights.set_readonly(false);
    std::fs::set_permissions(file, rights).unwrap();
}

fn is_old(file: &Path) -> bool {
    std::fs::metadata(file).unwrap().modified().unwrap() == SystemTime::UNIX_EPOCH + OLD
}

fn put(file: &Path, bytes: &[u8]) {
    writable(file);
    std::fs::write(file, bytes).unwrap();
}

/// None of our own objects is opened when its file is staged again, and each of them gets a new time all the same.
#[test]
fn what_was_staged_here_is_not_opened_when_it_is_staged_again() {
    for format in ["sha1", "sha256"] {
        for count in [2, MANY] {
            let what = format!("{count} files, {format}");
            let work = Work::new(&format!("ours_{count}"), count, format);
            work.stage().unwrap();
            assert_eq!(work.looks(), 0, "{what}: just written");
            for turn in ["again", "once more"] {
                work.unstage();
                work.ids.iter().for_each(|id| set_time(&work.file(*id), SystemTime::UNIX_EPOCH + OLD));
                work.stage().unwrap();
                assert_eq!(work.looks(), 0, "{what}: {turn}");
                assert!(!work.ids.iter().any(|id| is_old(&work.file(*id))), "{what}: {turn}, an object is old");
                work.assert_staged(&format!("{what}: {turn}"));
            }
        }
    }
}

/// What another program has stored is read to its end, once.
#[test]
fn what_git_has_stored_is_opened_once() {
    for count in [2, MANY] {
        let work = Work::new(&format!("git_{count}"), count, "sha1");
        run(&work.at, &["add", "-A"]);
        run(&work.at, &["reset", "--quiet"]);
        for looks in [count, 0, 0] {
            work.stage().unwrap();
            assert_eq!(work.looks(), looks, "{count} files");
            work.assert_staged("Git's objects");
            work.unstage();
        }
        // the same content in another repository is another object
        let other = Work::new(&format!("git_{count}"), count, "sha1");
        assert_eq!(other.ids, work.ids);
        run(&other.at, &["add", "-A"]);
        run(&other.at, &["reset", "--quiet"]);
        other.stage().unwrap();
        assert_eq!(other.looks(), count, "{count} files, the other repository");
    }
}

/// Between the two stagings the object is damaged. It is refused with the words that an unknown one is refused with, and when
/// it is gone it is written again. One that is cut in the middle has a good beginning: that is not noticed without the memory
/// either, nor by Git.
#[test]
fn an_object_that_was_damaged_meanwhile_is_not_taken_for_whole() {
    let said = |is_known: bool, kind: &str| {
        // (the same content in both, for the same words)
        let work = Work::new(&format!("damaged_{}", kind.replace(' ', "_")), 2, "sha1");
        if is_known {
            work.stage().unwrap();
            work.unstage();
        } else {
            run(&work.at, &["add", "-A"]);
            run(&work.at, &["reset", "--quiet"]);
        }
        work.looks();
        let (_, file) = work.one();
        let good = std::fs::read(&file).unwrap();
        put(&file, if kind == "empty" { b"" } else { &good[..good.len() / 2] });
        let index = std::fs::read(work.at.join(".git/index")).unwrap();
        let done = work.stage().map_err(|error| format!("{error:#}"));
        assert!(work.looks() > 0, "{kind}, known {is_known}: nobody has looked");
        if kind == "empty" {
            assert_eq!(std::fs::read(work.at.join(".git/index")).unwrap(), index, "{kind}: the index changed");
            std::fs::remove_file(&file).unwrap();
            work.stage().unwrap();
            work.assert_staged(kind);
        }
        done
    };
    assert!(said(true, "empty").unwrap_err().contains("file-"));
    for kind in ["empty", "cut in the middle"] {
        assert_eq!(said(true, kind), said(false, kind), "{kind}");
    }
}

/// An object that is gone is written again. One that `git gc` has moved into a pack is found there.
#[test]
fn an_object_that_is_gone_or_packed_is_looked_for() {
    for count in [2, MANY] {
        let work = Work::new(&format!("gone_{count}"), count, "sha1");
        work.stage().unwrap();
        work.unstage();
        run(&work.at, &["prune", "--expire=now"]);
        assert!(!work.ids.iter().any(|id| work.file(*id).exists()), "fixture");
        work.stage().unwrap();
        work.assert_staged("pruned");
        run(&work.at, &["gc", "--quiet", "--prune=now"]);
        assert!(!work.ids.iter().any(|id| work.file(*id).exists()), "fixture");
        work.unstage();
        work.looks();
        work.stage().unwrap();
        work.assert_staged("packed");
        assert!(!work.ids.iter().any(|id| work.file(*id).exists()), "an object that is in a pack was written again");
    }
}

/// Another program has stored the same content with other bytes. The index looks into it, the next staging reads it to its end, and
/// then it is known.
#[test]
fn the_same_content_in_another_length_is_not_taken_for_the_known_one() {
    let work = Work::new("length", 2, "sha1");
    work.stage().unwrap();
    work.unstage();
    for id in &work.ids {
        writable(&work.file(*id));
        std::fs::remove_file(work.file(*id)).unwrap();
    }
    run(&work.at, &["-c", "core.looseCompression=0", "add", "-A"]);
    run(&work.at, &["reset", "--quiet"]);
    let bytes = std::fs::read(work.one().1).unwrap();
    work.looks();
    for looks in [2, 2, 0] {
        work.stage().unwrap();
        assert_eq!(work.looks(), looks);
        work.assert_staged("another length");
        work.unstage();
    }
    assert!(std::fs::read(work.one().1).unwrap() == bytes, "a good object was written again");
}

/// What is in a borrowed folder is not ours to know: it is asked for each time.
#[test]
fn an_object_of_a_borrowed_folder_is_asked_for_each_time() {
    let work = Work::new("borrowed", 2, "sha1");
    run(&work.at, &["add", "-A"]);
    run(&work.at, &["reset", "--quiet"]);
    let lender = work.at.with_file_name("lender");
    std::fs::rename(work.at.join(".git/objects"), &lender).unwrap();
    std::fs::create_dir_all(work.at.join(".git/objects/info")).unwrap();
    std::fs::write(work.at.join(".git/objects/info/alternates"), lender.to_str().unwrap().replace('\\', "/") + "\n")
        .unwrap();
    for _ in 0..2 {
        work.stage().unwrap();
        assert_eq!(work.looks(), 2);
        assert!(!work.one().1.exists());
        work.assert_staged("borrowed");
        work.unstage();
    }
}

/// A staging that failed has written its objects, and teaches nothing.
#[test]
fn a_staging_that_fails_teaches_nothing() {
    let work = Work::new("failed", 2, "sha1");
    super::set_failpoint(Some(Box::new(|step| (step == "index:install").then_some(false))));
    let done = work.stage();
    super::set_failpoint(None);
    assert!(done.is_err());
    assert!(work.one().1.exists(), "fixture: the object was written");
    assert_eq!(work.looks(), 0);
    for looks in [2, 0] {
        work.stage().unwrap();
        assert_eq!(work.looks(), looks);
        work.unstage();
    }
}

/// Who may not write into the object folder can still stage what is there.
#[cfg(unix)]
#[test]
fn what_is_there_is_staged_again_without_the_right_to_write_objects() {
    use std::os::unix::fs::PermissionsExt;
    let work = Work::new("rights", 2, "sha1");
    work.stage().unwrap();
    work.unstage();
    let folders: Vec<PathBuf> = work.ids.iter().map(|id| work.file(*id).parent().unwrap().into()).collect();
    let rights = |mode| {
        folders.iter().for_each(|folder| {
            std::fs::set_permissions(folder, std::fs::Permissions::from_mode(mode)).unwrap();
        })
    };
    rights(0o555);
    let done = work.stage();
    rights(0o755);
    done.unwrap();
    assert_eq!(work.looks(), 0);
    work.assert_staged("no right to write");
}

#[test]
fn a_full_memory_starts_again() {
    let mut all = All::default();
    let place = std::sync::Arc::new((PathBuf::from("a"), crate::object_id::Format::Sha1));
    let other = std::sync::Arc::new((PathBuf::from("b"), crate::object_id::Format::Sha1));
    let id = |n: u32| Oid::from_str(&format!("{n:040x}")).unwrap();
    for n in 0..3 {
        all.add(&place, id(n), 7, 4);
    }
    all.add(&place, id(2), 8, 4); // (the same one)
    all.add(&other, id(0), 9, 4);
    assert_eq!((all.get(&place, id(2)), all.get(&other, id(0)), all.get(&other, id(1))), (Some(8), Some(9), None));
    all.forget(&place, id(1));
    all.forget(&place, id(1));
    all.add(&place, id(4), 7, 4);
    assert_eq!((all.get(&place, id(0)), all.get(&place, id(1))), (Some(7), None));
    all.add(&place, id(5), 7, 4);
    assert_eq!((all.get(&place, id(0)), all.get(&other, id(0)), all.get(&place, id(5))), (None, None, Some(7)));
}
