//! What files in conflict hold, stored before an abort takes them over: it throws them away. Most of it is stored already, as a
//! merge that stops keeps what it wrote. Several threads read, convert and hash the files, and take turns where they store
//! them, as [`STORING_AT_ONCE`] says.

use super::guards::IndexView;
use super::staging::{ConversionNames, STORING_AT_ONCE};
use super::worktree_writer::{parallel_lent, stat_of};
use crate::cancel::Cancel;
use crate::native_patch::convert::Plan;
use crate::object_id::Format;
use git2::{Index, ObjectType, Odb, Oid, Repository};
use std::collections::HashMap;
use std::fs::Metadata;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// A greater file is read when its turn comes: each thread holds one content.
const HELD: u64 = 8 << 20;

/// The object that `git add` would make of a file, and what the file was just before it was read.
pub(super) type Stored = (Oid, Box<Metadata>);

/// The files that [`store`] has read as ordinary contents, under the index lock that is still held: their objects are there, just
/// written or with a new time that keeps them from a clean-up, or the ones that the merge itself wrote. Nobody else can make one. A
/// file that Git LFS has is not in it, nor one that was left to its turn.
pub(super) struct Taken {
    files: HashMap<String, Stored>,
    locked: Option<Locked>,
}

/// When the index was locked, as the file system gave the lock its time: before a file was looked at to be stored.
pub(super) struct Locked {
    second: i64,
    /// (each file says where it is)
    #[cfg(unix)]
    disk: u64,
}

impl Locked {
    /// Asked before [`store`]. None: the disk doesn't tell, or `workdir` is on another one, whose clock can be another.
    pub(super) fn at(lock: &Path, workdir: &Path) -> Option<Locked> {
        let meta = std::fs::symlink_metadata(lock).ok()?;
        let second = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64;
        #[cfg(unix)]
        {
            let _ = workdir;
            Some(Locked { second, disk: std::os::unix::fs::MetadataExt::dev(&meta) })
        }
        #[cfg(windows)]
        {
            let disk = volume_of(lock).filter(|volume| *volume != 0)?;
            (volume_of(workdir) == Some(disk)).then_some(Locked { second })
        }
    }
}

#[cfg(windows)]
fn volume_of(path: &Path) -> Option<u32> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};
    // (for its attributes only, FILE_READ_ATTRIBUTES; it can be a folder, FILE_FLAG_BACKUP_SEMANTICS)
    let file = std::fs::File::options().access_mode(0x80).custom_flags(0x0200_0000).open(path).ok()?;
    // SAFETY: a structure of plain numbers, for which zero is a value.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: the handle is open for the length of the call, and `info` is a structure of the kind it fills.
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
    (ok != 0).then_some(info.dwVolumeSerialNumber)
}

impl Taken {
    pub(super) fn under(self, locked: Option<Locked>) -> Taken {
        Taken { locked, ..self }
    }

    pub(super) fn get(&self, path: &str) -> Option<&Stored> {
        self.files.get(path)
    }

    /// The second that a file which this [`has`](Taken::has) must be older than to be trusted by its times; `now` is the look at it.
    /// None: the index's, as for every other file.
    ///
    /// It was read, and its entry made, after the index was locked: a write since then gave it the second of the lock or a later one
    /// (and where a program puts its time back, the change time tells, as for every file). The index itself is older, often of the
    /// same second as the files that a merge wrote with it: by its time they would all be read again.
    pub(super) fn second_of_the_lock(&self, now: &Metadata) -> Option<i64> {
        let locked = self.locked.as_ref()?;
        #[cfg(unix)]
        if std::os::unix::fs::MetadataExt::dev(now) != locked.disk {
            return None;
        }
        let _ = now;
        Some(locked.second)
    }

    /// Whether what is in the file is the object `id`, stored just now: `now`, a look at it, has the size, the times and the number
    /// that the file had before it was read. Size and times can be put back after a change, so the caller asks this only of a file
    /// that is not racy: whose change time is the time of its last write. On Windows `now` has neither the change time nor the
    /// number, the file would have to be opened for them; its times are compared to 100 ns.
    pub(super) fn has(&self, path: &str, id: Oid, now: &Metadata) -> bool {
        self.get(path)
            .is_some_and(|(stored, was)| *stored == id && was.len() == now.len() && stat_of(was) == stat_of(now))
    }
}

/// Stores the files `paths` as `git add` does, without a question about `core.safecrlf`.
///
/// A file that is not in the answer is left to its turn in the takeover, which says what is wrong
/// ([`super::integrate::adopt_working_file`]): a link, no file, a great one, one that a filter converts, or one that cannot be
/// read or stored.
///
/// Each path comes with the object of what the merge or the pick left in the file. A file that still holds just that has nothing of
/// the person's in it, is not named among what is lost, and Git stores nothing in an abort: where that object is there, it is left
/// as it is.
pub(super) fn store<'p>(
    repo: &Repository,
    index: &Index,
    workdir: &Path,
    names: &ConversionNames,
    operation: &str,
    paths: impl Iterator<Item = (&'p str, Option<Oid>)>,
    cancel: &Cancel,
) -> Taken {
    let nothing = || Taken { files: HashMap::new(), locked: None };
    let Ok(converter) = names.converter(operation) else { return nothing() };
    let converter = converter.without_safecrlf();
    let view = IndexView::new(repo, index);
    let jobs: Vec<(&str, Option<Oid>, Plan)> =
        paths.filter_map(|(path, left)| Some((path, left, names.plan(operation, path, &view).ok()?))).collect();
    let objects = super::Objects::of(repo);
    let Ok(format) = Format::of(repo) else { return nothing() };
    let (stop, threads) = (AtomicBool::new(false), AtomicUsize::new(0));
    let turns: [Mutex<()>; STORING_AT_ONCE] = std::array::from_fn(|_| Mutex::new(()));
    let look = |(odb, turn): &mut (Option<Odb<'_>>, usize),
                (path, left, plan): &(&str, Option<Oid>, Plan)|
     -> Option<Stored> {
        if cancel.is_cancelled() {
            stop.store(true, Ordering::Relaxed);
            return None;
        }
        let mut now = std::time::Instant::now();
        let file = workdir.join(path);
        let (bytes, meta) = if super::marks::tries("read-once") {
            crate::plain_file::read_itself(&file, HELD).ok()??
        } else {
            let meta = std::fs::symlink_metadata(&file).ok().filter(|meta| meta.is_file() && meta.len() <= HELD)?;
            super::marks::spent("look: name", &mut now);
            (crate::plain_file::read(&file).ok()?, meta)
        };
        super::marks::spent("look: read", &mut now);
        // (the entry of a path in conflict has no copy to ask)
        let content = converter.to_git(*plan, path, bytes, &mut || Ok(None)).ok()?;
        let id = format.hash(ObjectType::Blob, &content).ok()?;
        super::marks::spent("look: converted and hashed", &mut now);
        if *left == Some(id) && !super::marks::tries("store-left") && objects.has_file(id) {
            super::marks::spent("look: found", &mut now);
            return Some((id, Box::new(meta)));
        }
        if super::marks::tries("touch-free") && objects.make_young(id) {
            super::marks::spent("look: made young", &mut now);
            return Some((id, Box::new(meta)));
        }
        let _turn = turns[*turn].lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        super::marks::spent("look: waited", &mut now);
        // made young, as `git add` does (`an_abort_makes_what_a_file_in_conflict_holds_young_as_git_add_does`)
        let is_stored = !super::marks::tries("git2-touch") && objects.make_young(id)
            || odb.as_ref()?.write(ObjectType::Blob, &content).is_ok_and(|written| written == id);
        super::marks::spent("look: made young", &mut now);
        is_stored.then(|| (id, Box::new(meta)))
    };
    // (new objects are flushed together, on whatever thread they are stored)
    let (flushes, shares) = (super::flush::here(), super::sharing::here());
    let own = || {
        flushes.follow();
        shares.follow();
        (objects.open().ok(), threads.fetch_add(1, Ordering::Relaxed) % turns.len())
    };
    super::marks::mark("looks planned");
    let more = super::marks::threads("look");
    if more.is_some() {
        super::worktree_writer::set_workers(more);
    }
    let looks = parallel_lent(0, &jobs, &stop, Some((repo.odb().ok(), 0)), own, look, &|| {}, 1);
    if more.is_some() {
        super::worktree_writer::set_workers(None);
    }
    super::marks::mark("looked up and stored");
    let stored = jobs.iter().zip(looks).filter_map(|((path, ..), stored)| Some((path.to_string(), stored.flatten()?)));
    Taken { files: stored.filter(|_| !cancel.is_cancelled()).collect(), locked: None }
}

#[cfg(test)]
mod tests {
    use super::super::worktree_writer::set_workers;
    use super::*;
    use std::time::{Duration, SystemTime};

    /// With one thread and with several: each file is the object that taking it over by itself gives, one that was there is
    /// young, and nothing but the new contents comes into the store.
    #[test]
    fn files_are_stored_as_one_by_one_and_what_is_there_is_made_young() {
        let git = crate::config_context::unit_test_git();
        let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        for workers in [1, 4] {
            let top = std::env::temp_dir().join(format!("sgd-stored-{}-{workers}", std::process::id()));
            let repo = Repository::init(&top).unwrap();
            for filter in ["large", "upper"] {
                repo.config().unwrap().set_str(&format!("filter.{filter}.clean"), "a-program").unwrap();
            }
            let folder = |name: &str| std::fs::create_dir(top.join(name)).unwrap();
            let write = |name: &str, text: &str| std::fs::write(top.join(name), text).unwrap();
            write(".gitattributes", "*.crlf text eol=crlf\n*.large filter=large\n*.upper filter=upper\n");
            let mut paths: Vec<String> = Vec::new();
            let mut there: Vec<(String, Oid)> = Vec::new();
            let mut new: Vec<(String, String)> = Vec::new();
            for number in 0..50 {
                let (name, text) = (format!("there-{number}"), format!("text {number}\n"));
                write(&name, &text);
                there.push((name, repo.blob(text.as_bytes()).unwrap()));
                let (name, text) = (format!("there-{number}.crlf"), format!("lines {number}\n"));
                write(&name, &text.replace('\n', "\r\n"));
                there.push((name, repo.blob(text.as_bytes()).unwrap()));
                let (name, text) = (format!("new-{number}"), format!("new {number}\n"));
                write(&name, &text);
                new.push((name, text));
            }
            // (the content of each is in the store, as it stands in the file)
            let in_the_way = ["a.large", "a.upper"];
            for name in in_the_way {
                write(name, "is there\n");
            }
            repo.blob(b"is there\n").unwrap();
            write("empty", "");
            there.push(("empty".into(), repo.blob(b"").unwrap()));
            folder("folder");
            paths.extend(["a.large", "a.upper", "folder", "no-file", "no-folder/file"].map(String::from));
            paths.extend(there.iter().map(|(name, _)| name.clone()));
            paths.extend(new.iter().map(|(name, _)| name.clone()));
            paths.sort_unstable();

            let object = |id: &Oid| {
                let hex = id.to_string();
                top.join(".git/objects").join(&hex[..2]).join(&hex[2..])
            };
            let time = |id: &Oid| std::fs::metadata(object(id)).unwrap().modified().unwrap();
            for (_, id) in &there {
                let mut options = std::fs::File::options();
                // (an object is write-protected; its attributes can be set: FILE_WRITE_ATTRIBUTES)
                #[cfg(windows)]
                std::os::windows::fs::OpenOptionsExt::access_mode(&mut options, 0x100);
                #[cfg(unix)]
                options.read(true);
                options.open(object(id)).unwrap().set_modified(old).unwrap();
            }
            let count = || {
                let mut count = 0;
                repo.odb()
                    .unwrap()
                    .foreach(|_| {
                        count += 1;
                        true
                    })
                    .unwrap();
                count
            };
            let before = count();

            let index = repo.index().unwrap();
            let names = ConversionNames::new(&git, &repo, "test").unwrap();
            let look = |cancel: &Cancel| {
                set_workers(Some(workers));
                let found =
                    store(&repo, &index, &top, &names, "test", paths.iter().map(|path| (path.as_str(), None)), cancel);
                set_workers(None);
                for (name, (id, was)) in &found.files {
                    let look = || std::fs::symlink_metadata(top.join(name)).unwrap();
                    assert!(found.has(name, *id, was) && found.has(name, *id, &look()), "{name}");
                    assert!(!found.has(name, Oid::ZERO_SHA1, was) && !found.has("no-file", *id, was), "{name}");
                    let file = std::fs::File::options().write(true).open(top.join(name)).unwrap();
                    file.set_modified(was.modified().unwrap() + Duration::from_micros(1)).unwrap();
                    assert!(!found.has(name, *id, &look()), "{name}: written again");
                }
                let mut found: Vec<(String, Oid)> = found.files.into_iter().map(|(name, (id, _))| (name, id)).collect();
                found.sort_unstable();
                found
            };
            let locked = |file: &str| Locked::at(&top.join(file), &top);
            let taken = |locked| Taken { files: HashMap::new(), locked }.second_of_the_lock(&top.metadata().unwrap());
            let made = top.join("empty").metadata().unwrap().modified().unwrap().duration_since(SystemTime::UNIX_EPOCH);
            assert_eq!(taken(locked("empty")), Some(made.unwrap().as_secs() as i64));
            assert_eq!(taken(locked("no-file")), None);
            #[cfg(unix)]
            assert_eq!(taken(locked("empty").map(|at| Locked { disk: !at.disk, ..at })), None, "another disk");
            let cancel = Cancel::new();
            cancel.cancel();
            assert_eq!(look(&cancel), [], "{workers} threads: cancelled");
            assert_eq!(count(), before, "{workers} threads: cancelled");
            let found = look(&Cancel::new());
            assert_eq!(count(), before + new.len(), "{workers} threads: the new ones are written");
            let new = new.into_iter().map(|(name, text)| (name, repo.blob(text.as_bytes()).unwrap()));
            let mut right: Vec<(String, Oid)> = there.iter().cloned().chain(new).collect();
            right.sort_unstable();
            assert_eq!(found, right, "{workers} threads");
            assert_eq!(count(), before + 50, "{workers} threads: under these ids");
            for (name, id) in &there {
                assert_ne!(time(id), old, "{workers} threads: {name} is young");
            }
            for (name, id) in &right {
                let alone = names.stored(&repo, &index, &top, name, &Cancel::new()).expect(name);
                assert_eq!(alone.0, *id, "{name} by itself");
            }
            drop((index, repo));
            std::fs::remove_dir_all(&top).unwrap();
        }
    }
}
