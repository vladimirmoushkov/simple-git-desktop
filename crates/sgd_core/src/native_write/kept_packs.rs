//! Keeps a new pack until something names what is in it.
//!
//! A repack or a clean-up by another program deletes an object that nothing names, and what a new pack brings has no name until
//! the references are written. Git's documentation has the remedy (`git index-pack --keep`): a file `pack-<id>.keep` beside the
//! pack. While that is there, no repack touches the pack.
//!
//! The files get their names in this order: the `.keep` file, the pack, its index. `git gc` leaves each of these states as it is.
//! (An index without its pack it would remove, and the `.keep` file with it.)
//!
//! **Whose file it is** stands in it: the process that made it (`lock_owner::mark`). [`KeptPacks`] removes its own files at its
//! end. A kill leaves them; the next one that ends removes those whose maker is proven gone. It does that at its end and not at
//! its start: what a killed fetch has brought can be what this one is about to name. Every other `.keep` file stays. A pack beside
//! such a file that has no index goes, too: nobody sees it, and Git never removes it.
//!
//! When the pack has such a file already, that one keeps it, and whoever made it ends that. If its maker is proven gone, the file
//! becomes ours: the next one that ends would remove it otherwise. Known, and very rare: two that take the same file over at the
//! same moment, or one that takes it over just while another removes it.

use super::{failpoint, lock_file, lock_owner};
use std::cell::{OnceCell, RefCell};
use std::collections::BTreeSet;
use std::io::{Error, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

const ENDING: &str = "keep";
/// A mark is shorter; a longer file is somebody else's.
const LONGEST: u64 = 1024;

/// The marks of this process that are in use.
fn in_use() -> MutexGuard<'static, BTreeSet<String>> {
    static MARKS: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    MARKS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Holds the `.keep` files that it has made, until it is dropped.
pub(crate) struct KeptPacks {
    /// `objects/pack`
    packs: PathBuf,
    mark: OnceCell<String>,
    files: RefCell<Vec<PathBuf>>,
}

impl KeptPacks {
    /// For new packs in the object folder `objects`.
    pub(crate) fn of(objects: &Path) -> KeptPacks {
        KeptPacks { packs: objects.join("pack"), mark: OnceCell::new(), files: RefCell::default() }
    }

    /// For the pack `pack` (`…/pack-<id>`, without an ending), before its index is there: others see the pack by that. After an
    /// error the pack must not get its name.
    pub(crate) fn keep(&self, pack: &Path) -> std::io::Result<()> {
        let path = pack.with_extension(ENDING);
        let mark = self.mark.get_or_init(|| {
            let mark = lock_owner::mark();
            in_use().insert(mark.clone());
            mark
        });
        let new = || crate::written::finish(lock_file::create_exclusive(&path)?, mark.as_bytes(), &path);
        let written = match std::fs::symlink_metadata(&path) {
            Ok(_) if !self.is_left(&path) => return Ok(()),
            // (written where it is, so that the pack is never without the file; one of another user can only be replaced)
            Ok(_) => crate::written::write(&path, mark).or_else(|_| std::fs::remove_file(&path).and_then(|()| new())),
            Err(_) => new(),
        };
        match written {
            Ok(()) => {}
            // (somebody was quicker, and keeps it)
            Err(error) if error.kind() == ErrorKind::AlreadyExists => return Ok(()),
            // (a disk can say at the close only that it is full)
            Err(error) => {
                let _ = std::fs::remove_file(&path);
                return Err(error);
            }
        }
        self.files.borrow_mut().push(path);
        failpoint("pack:kept")
    }

    /// Whether the `.keep` file `path` is one of ours whose maker is proven gone.
    fn is_left(&self, path: &Path) -> bool {
        said(path).is_some_and(|mark| !in_use().contains(&mark) && lock_owner::mark_is_left(&mark, &self.packs))
    }

    /// Removes what a kill left.
    fn clean(&self) {
        let Ok(entries) = std::fs::read_dir(&self.packs) else { return };
        for path in entries.flatten().map(|entry| entry.path()) {
            if path.extension().is_none_or(|ending| ending != ENDING) || !self.is_left(&path) {
                continue;
            }
            let pack = path.with_extension("pack");
            let index = std::fs::symlink_metadata(path.with_extension("idx"));
            if index.is_err_and(|error| error.kind() == ErrorKind::NotFound) && is_older(&pack, &path) {
                let gone = failpoint("pack:removed").and_then(|()| std::fs::remove_file(pack));
                // (on Windows another program can hold it: without its `.keep` file nobody would try it again)
                if gone.is_err_and(|error| error.kind() != ErrorKind::NotFound) {
                    continue;
                }
            }
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Whether `pack` was written before its `.keep` file. A later one is that of somebody who writes the same pack now.
fn is_older(pack: &Path, keep: &Path) -> bool {
    let time = |path: &Path| std::fs::symlink_metadata(path).and_then(|kind| kind.modified());
    matches!((time(pack), time(keep)), (Ok(pack), Ok(keep)) if pack <= keep)
}

/// What is in the `.keep` file, when it can be one of ours.
fn said(path: &Path) -> Option<String> {
    let kind = std::fs::symlink_metadata(path).ok()?;
    (kind.is_file() && kind.len() <= LONGEST).then(|| std::fs::read_to_string(path).ok()).flatten()
}

impl Drop for KeptPacks {
    fn drop(&mut self) {
        // (one that can't be removed now is left, as by a kill)
        for path in self.files.borrow().iter().filter(|path| said(path).as_ref() == self.mark.get()) {
            let _ = std::fs::remove_file(path);
        }
        if let Some(mark) = self.mark.get() {
            in_use().remove(mark);
        }
        self.clean();
    }
}

/// Keeps every pack that a fetch into `repo` brings, until the value is dropped: when its references are written, or the fetch has
/// failed. A pack that can't be kept is refused, like one that can't be written.
pub(crate) fn of_a_fetch(repo: &git2::Repository) -> Result<git2::NewPacks<'_>, git2::Error> {
    let kept = KeptPacks::of(&repo.commondir().join("objects"));
    Ok(repo.odb()?.before_new_packs(move |pack| {
        kept.keep(pack).map_err(|error: Error| {
            let path = pack.with_extension(ENDING);
            let said = format!("cannot write {}: {error}", path.display());
            git2::Error::new(git2::ErrorCode::GenericError, git2::ErrorClass::Os, said)
        })
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_write::set_failpoint;

    struct Folder(PathBuf);

    impl Folder {
        fn new() -> Folder {
            let folder = std::env::temp_dir().join(format!("simplegit-kept-packs-{}", crate::revisions::unique_name()));
            std::fs::create_dir_all(folder.join("pack")).unwrap();
            // (whatever disk the tests run on)
            lock_owner::set_volume_allows_recovery(Some(true));
            Folder(folder)
        }

        fn pack(&self, name: &str) -> PathBuf {
            self.0.join("pack").join(format!("pack-{name}"))
        }

        fn with(&self, name: &str, text: &str) -> PathBuf {
            let path = self.pack(name).with_extension("keep");
            std::fs::write(&path, text).unwrap();
            path
        }

        fn there(&self) -> Vec<String> {
            let entries = std::fs::read_dir(self.0.join("pack")).unwrap();
            let mut names: Vec<String> =
                entries.map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();
            names.sort();
            names
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            lock_owner::set_volume_allows_recovery(None);
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// The mark of a process that has ended.
    fn of_a_dead_one() -> String {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--list", "no test has this name"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let (dead, own) = (format!("pid {}\n", child.id()), format!("pid {}\n", std::process::id()));
        child.wait().unwrap();
        lock_owner::mark().replace(&own, &dead)
    }

    #[test]
    fn each_pack_is_kept_until_the_end() {
        let folder = Folder::new();
        let kept = KeptPacks::of(&folder.0);
        assert_eq!(folder.there(), [""; 0], "nothing is written before there is a pack");
        for name in ["a", "b"] {
            kept.keep(&folder.pack(name)).unwrap();
        }
        assert_eq!(folder.there(), ["pack-a.keep", "pack-b.keep"]);
        let text = std::fs::read_to_string(folder.pack("a").with_extension("keep")).unwrap();
        assert!(text.contains(&format!("\npid {}\n", std::process::id())), "{text}");
        assert!(text.len() as u64 <= LONGEST);
        drop(kept);
        assert_eq!(folder.there(), [""; 0]);
    }

    #[test]
    fn the_file_of_somebody_else_stays() {
        let folder = Folder::new();
        let long = of_a_dead_one() + &"more\n".repeat(300);
        let texts = [("a", ""), ("b", "fetch-pack 1 on here\n"), ("c", "sgd-owner 1\nhost"), ("d", long.as_str())];
        for (name, text) in texts {
            folder.with(name, text);
        }
        let kept = KeptPacks::of(&folder.0);
        for (name, _) in texts {
            kept.keep(&folder.pack(name)).unwrap();
        }
        kept.keep(&folder.pack("ours")).unwrap();
        // (one that somebody puts in the place of ours)
        kept.keep(&folder.pack("replaced")).unwrap();
        folder.with("replaced", "mine\n");
        drop(kept);
        assert_eq!(folder.there(), ["pack-a.keep", "pack-b.keep", "pack-c.keep", "pack-d.keep", "pack-replaced.keep"]);
        for (name, text) in texts {
            assert_eq!(std::fs::read_to_string(folder.pack(name).with_extension("keep")).unwrap(), text);
        }
    }

    #[test]
    fn what_a_kill_left_goes_at_the_end_when_its_maker_is_proven_gone() {
        let folder = Folder::new();
        let dead = of_a_dead_one();
        let elsewhere: String = dead
            .lines()
            .map(|line| if line.starts_with("host ") { "host elsewhere\n".into() } else { format!("{line}\n") })
            .collect();
        folder.with("dead", &dead);
        folder.with("elsewhere", &elsewhere);
        // (this process made it, and could not remove it)
        folder.with("own", &lock_owner::mark());
        let kept = KeptPacks::of(&folder.0);
        assert_eq!(folder.there(), ["pack-dead.keep", "pack-elsewhere.keep", "pack-own.keep"]);
        drop(kept);
        assert_eq!(folder.there(), ["pack-elsewhere.keep"]);
        // on a disk of the network the number of a process says nothing
        folder.with("dead", &dead);
        lock_owner::set_volume_allows_recovery(Some(false));
        drop(KeptPacks::of(&folder.0));
        assert_eq!(folder.there(), ["pack-dead.keep", "pack-elsewhere.keep"]);
    }

    #[test]
    fn a_pack_that_a_kill_left_without_its_index_goes_too() {
        let folder = Folder::new();
        let dead = of_a_dead_one();
        let now = std::time::SystemTime::now();
        // (the pack is as much older than its `.keep` file)
        for (name, mark, age, endings) in [
            ("half", dead.as_str(), 1, ["pack", "tmp"]),
            ("new", dead.as_str(), -1, ["pack", "tmp"]),
            ("theirs", "", 1, ["pack", "rev"]),
            ("whole", dead.as_str(), 1, ["pack", "idx"]),
        ] {
            folder.with(name, mark);
            for ending in endings {
                let file = std::fs::File::create(folder.pack(name).with_extension(ending)).unwrap();
                let minute = std::time::Duration::from_secs(60);
                file.set_modified(if age > 0 { now - minute } else { now + minute }).unwrap();
                // (as packs are)
                let mut rights = file.metadata().unwrap().permissions();
                rights.set_readonly(true);
                file.set_permissions(rights).unwrap();
            }
        }
        // one that can't be removed now keeps its file, for the next one that ends
        let before = folder.there();
        set_failpoint(Some(Box::new(|step| (step == "pack:removed").then_some(false))));
        drop(KeptPacks::of(&folder.0));
        set_failpoint(None);
        let without = |gone: &[&str]| before.iter().filter(|name| !gone.contains(&name.as_str())).cloned().collect();
        let stays: Vec<String> = without(&["pack-new.keep", "pack-whole.keep"]);
        assert_eq!(folder.there(), stays);
        drop(KeptPacks::of(&folder.0));
        let theirs = ["pack-theirs.keep", "pack-theirs.pack", "pack-theirs.rev"];
        let left =
            [&["pack-half.tmp", "pack-new.pack", "pack-new.tmp"][..], &theirs, &["pack-whole.idx", "pack-whole.pack"]];
        assert_eq!(folder.there(), left.concat());
    }

    /// The same pack comes again after a kill.
    #[test]
    fn the_file_that_a_kill_left_for_the_same_pack_becomes_ours() {
        let folder = Folder::new();
        let path = folder.with("again", &of_a_dead_one());
        let kept = KeptPacks::of(&folder.0);
        kept.keep(&folder.pack("again")).unwrap();
        assert!(std::fs::read_to_string(&path).unwrap().contains(&format!("\npid {}\n", std::process::id())));
        drop(KeptPacks::of(&folder.0));
        assert_eq!(folder.there(), ["pack-again.keep"], "another one that ends leaves it");
        drop(kept);
        assert_eq!(folder.there(), [""; 0]);
        // one that can't be written into, as that of another user in a shared repository
        folder.with("again", &of_a_dead_one());
        let mut rights = std::fs::metadata(&path).unwrap().permissions();
        rights.set_readonly(true);
        std::fs::set_permissions(&path, rights).unwrap();
        let kept = KeptPacks::of(&folder.0);
        kept.keep(&folder.pack("again")).unwrap();
        assert!(std::fs::read_to_string(&path).unwrap().contains(&format!("\npid {}\n", std::process::id())));
        drop(kept);
        assert_eq!(folder.there(), [""; 0]);
    }

    #[test]
    fn the_end_of_one_leaves_the_files_of_another_that_still_works() {
        let folder = Folder::new();
        let (one, other) = (KeptPacks::of(&folder.0), KeptPacks::of(&folder.0));
        one.keep(&folder.pack("one")).unwrap();
        other.keep(&folder.pack("other")).unwrap();
        drop(one);
        assert_eq!(folder.there(), ["pack-other.keep"]);
        drop(other);
        assert_eq!(folder.there(), [""; 0]);
    }

    #[test]
    fn a_pack_that_cannot_be_kept_is_an_error_and_leaves_nothing() {
        let folder = Folder::new();
        let kept = KeptPacks::of(&folder.0);
        set_failpoint(Some(Box::new(|step| (step == "pack:kept").then_some(false))));
        assert!(kept.keep(&folder.pack("a")).is_err());
        set_failpoint(None);
        drop(kept);
        assert_eq!(folder.there(), [""; 0]);
        assert!(KeptPacks::of(&folder.0.join("missing")).keep(&folder.0.join("missing/pack/pack-a")).is_err());
    }
}
