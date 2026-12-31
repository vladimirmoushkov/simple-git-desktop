//! A content on its way into the store or into the working folder: a file in `lfs/tmp`, hashed while it is written, that
//! goes with [`Waiting`] unless it got a name.

use super::owner::{self, Owner};
use super::pointer::Pointer;
use super::store::{Store, Written, copy};
use crate::native_write::flush::{self, Own};
use crate::native_write::lock_owner::volume_allows_recovery;
use crate::native_write::{failpoint, marks, sharing};
use std::fs::File;
use std::io::{Read, Result, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

pub(super) const FOLDER: &str = "tmp";

/// Nobody continues a file of a process that ended.
const ENDED: Duration = Duration::from_secs(60);

/// The same where it is not certain that the process ended: it can be another computer's or another container's.
const FORGOTTEN: Duration = Duration::from_secs(24 * 60 * 60);

thread_local! {
    /// (Probe.) Where the next copy of this thread is made.
    pub(super) static PLACE: std::cell::Cell<Option<PathBuf>> = const { std::cell::Cell::new(None) };
}

#[derive(Debug)]
pub(crate) struct Waiting {
    path: PathBuf,
    /// Open until the content is settled. (Windows removes no open file.)
    file: Option<File>,
    /// Whether the file goes with this.
    is_ours: bool,
    pub oid: String,
    pub size: u64,
}

/// Counts what goes through.
struct Told<'a, W> {
    to: W,
    sum: u64,
    told: &'a dyn Fn(u64),
}

impl<W: Write> Write for Told<'_, W> {
    fn write(&mut self, bytes: &[u8]) -> Result<usize> {
        let written = self.to.write(bytes)?;
        self.sum += written as u64;
        (self.told)(self.sum);
        Ok(written)
    }

    fn flush(&mut self) -> Result<()> {
        self.to.flush()
    }
}

impl Waiting {
    /// Copies `from`; `stop` is asked and `told` hears the bytes so far at every part. Nothing is flushed.
    pub(crate) fn copy(store: &Store, from: impl Read, stop: &dyn Fn() -> bool, told: &dyn Fn(u64)) -> Result<Waiting> {
        let mut folder = store.root().join(FOLDER);
        if let Some(place) = PLACE.take() {
            folder = place;
        } else if marks::tries("lfs-own") {
            folder = folder.join(format!("sgd-{:?}", std::thread::current().id()));
        }
        sharing::create_lfs_folders(&folder)?;
        let path = folder.join(owner::name(&crate::revisions::unique_name()));
        let file = std::fs::OpenOptions::new().write(true).create_new(true).open(&path)?;
        // (from here on an error takes the file with it)
        let mut waiting = Waiting { path, file: Some(file), is_ours: true, oid: String::new(), size: 0 };
        failpoint("lfs:copy")?;
        let file = waiting.file.as_mut().expect("just opened");
        (waiting.oid, waiting.size) = copy(from, &mut Told { to: Written(file), sum: 0, told }, stop)?;
        failpoint("lfs:full")?;
        Ok(waiting)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Closes the file, which still goes with this.
    pub(crate) fn rest(&mut self) -> Result<()> {
        self.close()
    }

    /// Closes the file, which is the caller's from now on.
    #[allow(dead_code)] // the way out of the store, which takes a finished copy into the working folder, is next
    pub(crate) fn release(mut self) -> Result<PathBuf> {
        self.close()?;
        self.is_ours = false;
        Ok(self.path.clone())
    }

    /// Makes it the object of its content: on the disk first, then the name. The answer is its path, whose folder is still
    /// to be flushed ([`super::store::Reading::is_placed`]). (Something else that has the name is replaced: the caller has
    /// looked.)
    pub(crate) fn into_object(mut self, store: &Store) -> Result<PathBuf> {
        let target = store.path(&self.oid);
        sharing::create_lfs_folders(target.parent().expect("a folder above"))?;
        // (not before: a copy that becomes a working file has the mode of the umask)
        match &self.file {
            Some(file) => sharing::lfs_file(file, &self.path)?,
            None => sharing::lfs_file(&File::open(&self.path)?, &self.path)?,
        }
        if let Some(file) = &self.file {
            flush::file(file, Own::LargeFile)?;
        }
        // (a network disk tells a full quota here at the latest)
        self.close()?;
        failpoint("lfs:rename")?;
        std::fs::rename(&self.path, &target)?;
        self.is_ours = false;
        Ok(target)
    }

    /// (Probe.) Written out and closed. It is to be flushed with others before it gets its name.
    pub(crate) fn write_out(&mut self) -> Result<()> {
        if let Some(file) = &self.file {
            sharing::lfs_file(file, &self.path)?;
            flush::probe_written_out(file)?;
        }
        self.close()
    }

    /// (Probe.) The end of [`Waiting::into_object`], after that flush.
    pub(crate) fn get_name(mut self, store: &Store) -> Result<PathBuf> {
        let target = store.path(&self.oid);
        sharing::create_lfs_folders(target.parent().expect("a folder above"))?;
        std::fs::rename(&self.path, &target)?;
        self.is_ours = false;
        Ok(target)
    }

    pub(crate) fn pointer(&self) -> Pointer {
        Pointer { oid: self.oid.clone(), size: self.size, extended: false }
    }

    fn close(&mut self) -> Result<()> {
        self.file.take().map_or(Ok(()), |file| crate::written::close(file, &self.path))
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        drop(self.file.take());
        if self.is_ours {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// Removes the files that a process of ours left there when it was killed.
pub(crate) fn sweep(store: &Store, now: SystemTime) {
    let folder = store.root().join(FOLDER);
    let Ok(entries) = std::fs::read_dir(&folder) else { return };
    let mut is_local = None;
    for entry in entries.flatten() {
        let least = match entry.file_name().to_str().and_then(owner::of) {
            None | Some(Owner::Lives) => continue,
            Some(Owner::Ended) if *is_local.get_or_insert_with(|| volume_allows_recovery(&folder)) => ENDED,
            Some(Owner::Ended | Owner::Seems) => FORGOTTEN,
        };
        // (`DirEntry` does not follow a link)
        let modified = entry.metadata().ok().filter(|meta| meta.is_file()).and_then(|meta| meta.modified().ok());
        if modified.and_then(|at| now.duration_since(at).ok()).is_some_and(|age| age > least) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_write::lock_owner;

    /// A store in a folder of its own, and the names in its `lfs/tmp`.
    fn store_in(name: &str) -> (PathBuf, Store, PathBuf) {
        let folder = std::env::temp_dir().join(format!("sgd-lfs-waiting-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let waiting = folder.join("lfs").join(FOLDER);
        std::fs::create_dir_all(&waiting).unwrap();
        (folder.clone(), Store::of(&folder), waiting)
    }

    fn names(waiting: &Path) -> Vec<String> {
        let entries = std::fs::read_dir(waiting).unwrap();
        let mut names: Vec<String> = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }

    fn after(least: Duration) -> SystemTime {
        SystemTime::now() + least + Duration::from_secs(30)
    }

    #[test]
    fn only_old_files_of_ended_processes_are_swept() {
        let (folder, store, waiting) = store_in("old");
        std::fs::create_dir_all(waiting.join("sgd-4194301-folder")).unwrap();
        let mine = format!("sgd-{}-1", std::process::id());
        // (the third has the mark of another system: nothing is known of its process)
        for name in ["sgd-4194301-1", mine.as_str(), "sgd-4194301-on0011223344556677-5-1", "123456", "sgd-other"] {
            std::fs::write(waiting.join(name), "x").unwrap();
        }
        let all = names(&waiting);
        lock_owner::set_volume_allows_recovery(Some(true));
        sweep(&store, SystemTime::now());
        sweep(&store, after(ENDED));
        assert_eq!(names(&waiting), all);
        sweep(&store, after(FORGOTTEN));
        lock_owner::set_volume_allows_recovery(None);
        let is_left = |name: &String| name == "sgd-4194301-folder" || !name.starts_with("sgd-4194301-");
        assert_eq!(names(&waiting), all.into_iter().filter(is_left).collect::<Vec<_>>());
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// Not a test of its own: the second process of the next one. It has a finished copy, and waits.
    #[cfg(target_os = "linux")]
    #[test]
    fn another_process_has_a_copy() {
        let Some(folder) = std::env::var_os("SGD_TEST_HAS_A_COPY") else { return };
        let mut copy = Waiting::copy(&Store::of(Path::new(&folder)), &b"content"[..], &|| false, &|_| {}).unwrap();
        copy.rest().unwrap();
        std::fs::write(Path::new(&folder).join("ready"), "").unwrap();
        // (until it is killed, or the test that started it is gone)
        let _ = std::io::stdin().read(&mut [0]);
    }

    /// Runs this program's [`another_process_has_a_copy`], `inside` another program if one is given, until its copy is there.
    #[cfg(target_os = "linux")]
    fn another_process(folder: &Path, inside: &[&str]) -> Option<std::process::Child> {
        use std::process::{Command, Stdio};
        let program = std::env::current_exe().unwrap();
        let mut command = match inside {
            [] => Command::new(program),
            [first, rest @ ..] => {
                let mut command = Command::new(first);
                command.args(rest).arg(program);
                command
            }
        };
        let name = "lfs::waiting::tests::another_process_has_a_copy";
        command.args(["--exact", name, "--test-threads=1"]).env("SGD_TEST_HAS_A_COPY", folder);
        command.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
        let mut child = command.spawn().ok()?;
        for _ in 0..3000 {
            if folder.join("ready").exists() {
                return Some(child);
            }
            if child.try_wait().unwrap().is_some() {
                return None;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = child.kill();
        let _ = child.wait();
        panic!("the other process made no copy");
    }

    /// A finished copy waits while its process moves a thousand files; when that was killed it goes soon.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_copy_of_another_process_stays_while_that_lives() {
        for is_local in [true, false] {
            let (folder, store, waiting) = store_in(&format!("lives-{is_local}"));
            let mut child = another_process(&folder, &[]).expect("this program starts");
            lock_owner::set_volume_allows_recovery(Some(is_local));
            let all = names(&waiting);
            assert_eq!(all.len(), 1, "the premise");
            sweep(&store, after(ENDED));
            sweep(&store, after(FORGOTTEN));
            assert_eq!(names(&waiting), all, "it lives");
            child.kill().unwrap();
            child.wait().unwrap();
            sweep(&store, SystemTime::now());
            assert_eq!(names(&waiting), all, "it is new");
            sweep(&store, after(ENDED));
            // (on a network disk nothing is known of a process, whatever the name says)
            assert_eq!(names(&waiting).is_empty(), is_local, "it is dead");
            sweep(&store, after(FORGOTTEN));
            assert_eq!(names(&waiting), Vec::<String>::new());
            lock_owner::set_volume_allows_recovery(None);
            let _ = std::fs::remove_dir_all(&folder);
        }
    }

    /// The number of the process was given out again: here to this one.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_number_that_was_given_out_again_keeps_no_copy() {
        let (folder, store, waiting) = store_in("again");
        let mine = owner::name("1");
        let (before, _) = mine.rsplit_once('-').unwrap();
        let (before, started) = before.rsplit_once('-').unwrap();
        let other = format!("{before}-{}-1", started.parse::<u64>().unwrap() - 1);
        for name in [&mine, &other] {
            std::fs::write(waiting.join(name), "x").unwrap();
        }
        lock_owner::set_volume_allows_recovery(Some(true));
        sweep(&store, after(ENDED));
        lock_owner::set_volume_allows_recovery(None);
        assert_eq!(names(&waiting), [mine]);
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// A container that shares the folder: its process has a number that means nothing here.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_process_in_another_namespace_is_not_taken_for_dead() {
        let (folder, store, waiting) = store_in("namespace");
        let inside = ["unshare", "--user", "--map-root-user", "--pid", "--fork", "--kill-child", "--mount-proc"];
        // (a system that lets no person make one has nothing to show)
        let Some(mut child) = another_process(&folder, &inside) else { return };
        let all = names(&waiting);
        let number: u32 = all[0].split('-').nth(1).unwrap().parse().unwrap();
        assert!(number < 100, "the premise: a number of its own, {all:?}");
        lock_owner::set_volume_allows_recovery(Some(true));
        // (the same name with a number that nobody has here, as the container's could be)
        let nobody = all[0].replacen(&format!("-{number}-"), "-4194301-", 1);
        std::fs::write(waiting.join(&nobody), "x").unwrap();
        sweep(&store, after(ENDED));
        lock_owner::set_volume_allows_recovery(None);
        assert_eq!(names(&waiting).len(), 2, "one was taken for dead");
        child.kill().unwrap();
        child.wait().unwrap();
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_copy_goes_unless_it_got_a_name() {
        let folder = std::env::temp_dir().join(format!("sgd-lfs-waiting-name-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let store = Store::of(&folder);
        let count = || std::fs::read_dir(folder.join("lfs").join(FOLDER)).unwrap().count();
        let copied = |stop: bool| Waiting::copy(&store, &b"content"[..], &|| stop, &|_| {});
        assert!(copied(true).is_err());
        assert_eq!(count(), 0);
        drop(copied(false).unwrap());
        assert_eq!(count(), 0);
        let path = copied(false).unwrap().release().unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"content");
        std::fs::remove_file(path).unwrap();
        let waiting = copied(false).unwrap();
        let oid = waiting.oid.clone();
        waiting.into_object(&store).unwrap();
        assert_eq!((count(), std::fs::read(store.path(&oid)).unwrap()), (0, b"content".to_vec()));
        let _ = std::fs::remove_dir_all(&folder);
    }
}
