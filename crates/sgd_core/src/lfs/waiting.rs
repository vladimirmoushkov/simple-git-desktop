//! A content on its way into the store or into the working folder: a file in `lfs/tmp`, hashed while it is written, that
//! goes with [`Waiting`] unless it got a name.

use super::pointer::Pointer;
use super::store::{Store, Written, copy};
use crate::native_write::failpoint;
use crate::native_write::flush::{self, Own};
use crate::native_write::worktree_writer::process_alive;
use std::fs::File;
use std::io::{Read, Result, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

pub(super) const FOLDER: &str = "tmp";

/// Nobody continues a file of a process that ended. The age is for a network disk, where the process can be another
/// computer's.
const FORGOTTEN: Duration = Duration::from_secs(24 * 60 * 60);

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
        let folder = store.root().join(FOLDER);
        std::fs::create_dir_all(&folder)?;
        let path = folder.join(format!("sgd-{}-{}", std::process::id(), crate::revisions::unique_name()));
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
        std::fs::create_dir_all(target.parent().expect("a folder above"))?;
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
    let Ok(entries) = std::fs::read_dir(store.root().join(FOLDER)) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let owner = name.to_str().and_then(|name| name.strip_prefix("sgd-")?.split('-').next()?.parse().ok());
        // (`DirEntry` does not follow a link)
        let is_old = || {
            let modified = entry.metadata().ok().filter(|meta| meta.is_file()).and_then(|meta| meta.modified().ok());
            modified.and_then(|at| now.duration_since(at).ok()).is_some_and(|age| age > FORGOTTEN)
        };
        if owner.is_some_and(|owner: u32| is_old() && !process_alive(owner)) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_old_files_of_ended_processes_are_swept() {
        let folder = std::env::temp_dir().join(format!("sgd-lfs-waiting-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let store = Store::of(&folder);
        let waiting = folder.join("lfs").join(FOLDER);
        std::fs::create_dir_all(waiting.join("sgd-4194301-folder")).unwrap();
        let mine = format!("sgd-{}-1", std::process::id());
        for name in ["sgd-4194301-1", mine.as_str(), "123456", "sgd-other"] {
            std::fs::write(waiting.join(name), "x").unwrap();
        }
        let left = || {
            let mut names: Vec<String> = std::fs::read_dir(&waiting)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        };
        let all = left();
        sweep(&store, SystemTime::now());
        assert_eq!(left(), all);
        sweep(&store, SystemTime::now() + FORGOTTEN + Duration::from_secs(60));
        assert_eq!(left(), all.into_iter().filter(|name| name != "sgd-4194301-1").collect::<Vec<_>>());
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
