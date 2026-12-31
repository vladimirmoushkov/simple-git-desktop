//! (Probe, not for joining.) The new loose objects of one write: first all of them are written under names of their own, then
//! written out by several threads, then flushed once, and only then each gets its name.

use super::flush;
use crate::object_id::Format;
use git2::{ObjectType, Odb, Oid, Repository};
use std::fs::File;
use std::io::{Error, ErrorKind, Write};
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

/// An object that is written and has no name yet: its file, the path of it, and the id.
type Made = (File, PathBuf, Oid);

pub(super) struct Together {
    objects: PathBuf,
    ids: Format,
    made: Mutex<Vec<Made>>,
    number: AtomicU64,
}

fn failed(error: git2::Error) -> Error {
    Error::other(error.to_string())
}

impl Together {
    pub(super) fn of(repo: &Repository) -> Result<Together, git2::Error> {
        let (objects, ids) = (repo.commondir().join("objects"), Format::of(repo)?);
        Ok(Together { objects, ids, made: Mutex::default(), number: AtomicU64::new(0) })
    }

    pub(super) fn put(&self, odb: &Odb<'_>, content: &[u8]) -> Result<Oid, Error> {
        let id = self.ids.hash(ObjectType::Blob, content).map_err(failed)?;
        if odb.exists(id) {
            return odb.write(ObjectType::Blob, content).map_err(failed);
        }
        let mut packed = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        packed.write_all(format!("blob {}\0", content.len()).as_bytes())?;
        packed.write_all(content)?;
        let packed = packed.finish()?;
        let number = self.number.fetch_add(1, Relaxed);
        let path = self.objects.join(format!("tmp_obj_{}_{number}", std::process::id()));
        let mut options = File::options();
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o444);
        // (read-only, as every object)
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::attributes(&mut options, 1);
        let mut file = options.write(true).create_new(true).open(&path)?;
        file.write_all(&packed)?;
        self.made.lock().unwrap().push((file, path, id));
        Ok(id)
    }

    /// `threads`: so many write out.
    pub(super) fn finish(self, threads: usize) -> Result<(), Error> {
        let made = self.made.into_inner().unwrap();
        if made.is_empty() {
            return Ok(());
        }
        let each = |threads: usize, work: &(dyn Fn(&Made) -> Result<(), Error> + Sync)| {
            let next = AtomicUsize::new(0);
            let run = || -> Result<(), Error> {
                while let Some(one) = made.get(next.fetch_add(1, Relaxed)) {
                    work(one)?;
                }
                Ok(())
            };
            std::thread::scope(|scope| {
                let all: Vec<_> = (0..threads).map(|_| scope.spawn(run)).collect();
                all.into_iter().try_for_each(|one| one.join().unwrap())
            })
        };
        each(threads, &|(file, ..)| flush::write_out(file))?;
        let last = self.objects.join(format!("tmp_obj_flush_{}", std::process::id()));
        let file = File::options().write(true).create_new(true).open(&last)?;
        flush::flush_whole(&file)?;
        drop(file);
        std::fs::remove_file(&last)?;
        let names: Vec<(PathBuf, Oid)> = {
            let made: Vec<_> = made;
            made.into_iter().map(|(_, path, id)| (path, id)).collect()
        };
        let next = AtomicUsize::new(0);
        let run = || -> Result<(), Error> {
            while let Some((path, id)) = names.get(next.fetch_add(1, Relaxed)) {
                let text = id.to_string();
                let folder = self.objects.join(&text[..2]);
                match std::fs::create_dir(&folder) {
                    Err(error) if error.kind() != ErrorKind::AlreadyExists => return Err(error),
                    _ => {}
                }
                std::fs::rename(path, folder.join(&text[2..]))?;
            }
            Ok(())
        };
        std::thread::scope(|scope| {
            let all: Vec<_> = (0..4).map(|_| scope.spawn(run)).collect();
            all.into_iter().try_for_each(|one| one.join().unwrap())
        })
    }
}
