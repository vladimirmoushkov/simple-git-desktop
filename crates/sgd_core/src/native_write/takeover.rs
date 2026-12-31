//! What files in conflict hold, stored before an abort takes them over: it throws them away. Most of it is stored already, as a
//! merge that stops keeps what it wrote. Several threads read, convert and hash the files, and one stores what is new: on
//! Windows threads that all make files in the object folder wait for each other.

use super::guards::IndexView;
use super::staging::ConversionNames;
use super::worktree_writer::{parallel_lent, stat_of};
use crate::cancel::Cancel;
use crate::native_patch::convert::Plan;
use git2::{Index, ObjectType, Odb, Oid, Repository};
use std::collections::HashMap;
use std::fs::Metadata;
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// A greater file is read when its turn comes, and so is a file with a new content when the new ones before it are this much.
const HELD: u64 = 8 << 20;
const HELD_TOGETHER: u64 = 64 << 20;

/// The object that `git add` would make of a file, and what the file was just before it was read.
pub(super) type Stored = (Oid, Box<Metadata>);

/// The files that [`store`] has read as ordinary contents, under the index lock that is still held: their objects are there, just
/// written or with a new time that keeps them from a clean-up. Nobody else can make one. A file that Git LFS has is not in it,
/// nor one that was left to its turn.
pub(super) struct Taken(HashMap<String, Stored>);

impl Taken {
    pub(super) fn get(&self, path: &str) -> Option<&Stored> {
        self.0.get(path)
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

enum Content {
    /// Made young, as `git add` does (`an_abort_makes_what_a_file_in_conflict_holds_young_as_git_add_does`).
    IsThere(Oid),
    New(Vec<u8>),
}

/// Stores the files `paths` as `git add` does, without a question about `core.safecrlf`.
///
/// A file that is not in the answer is left to its turn in the takeover, which says what is wrong
/// ([`super::integrate::adopt_working_file`]): a link, no file, a great one, one that a filter converts, or one that cannot be
/// read or stored.
pub(super) fn store<'p>(
    repo: &Repository,
    index: &Index,
    workdir: &Path,
    names: &ConversionNames,
    operation: &str,
    paths: impl Iterator<Item = &'p str>,
    cancel: &Cancel,
) -> Taken {
    let Ok(converter) = names.converter(operation) else { return Taken(HashMap::new()) };
    let converter = converter.without_safecrlf();
    let view = IndexView::new(repo, index);
    let jobs: Vec<(&str, Plan)> =
        paths.filter_map(|path| Some((path, names.plan(operation, path, &view).ok()?))).collect();
    let objects = super::Objects::of(repo);
    let (stop, held) = (AtomicBool::new(false), AtomicU64::new(0));
    let look = |odb: &mut Option<Odb<'_>>, (path, plan): &(&str, Plan)| -> Option<(Content, Box<Metadata>)> {
        if cancel.is_cancelled() {
            stop.store(true, Ordering::Relaxed);
            return None;
        }
        let mut now = std::time::Instant::now();
        let file = workdir.join(path);
        let meta = std::fs::symlink_metadata(&file).ok().filter(|meta| meta.is_file() && meta.len() <= HELD)?;
        super::marks::spent("look: name", &mut now);
        let bytes = crate::plain_file::read(&file).ok()?;
        super::marks::spent("look: read", &mut now);
        // (the entry of a path in conflict has no copy to ask)
        let content = converter.to_git(*plan, path, bytes, &mut || Ok(None)).ok()?;
        super::marks::spent("look: converted", &mut now);
        if super::marks::tries("touch-last") {
            return Some((Content::New(content), Box::new(meta)));
        }
        let (size, mut rest) = (content.len() as u64, content.as_slice());
        let found = odb.as_ref()?.freshen_content(ObjectType::Blob, size, &mut |to| rest.read(to)).ok()?.ok()?;
        super::marks::spent("look: hashed, found and touched", &mut now);
        let content = match found {
            Some(id) => Content::IsThere(id),
            None if held.fetch_add(size, Ordering::Relaxed) + size > HELD_TOGETHER => return None,
            None => Content::New(content),
        };
        Some((content, Box::new(meta)))
    };
    let own = || objects.open().ok();
    super::worktree_writer::set_workers(super::marks::threads("look"));
    let looks = parallel_lent(0, &jobs, &stop, Some(repo.odb().ok()), own, look, &|| {}, 1);
    super::worktree_writer::set_workers(None);
    super::marks::mark("looked up");
    let odb = repo.odb().ok();
    let stored = jobs.iter().zip(looks).filter_map(|((path, _), look)| {
        let (content, meta) = look.flatten().filter(|_| !cancel.is_cancelled())?;
        let id = match content {
            Content::IsThere(id) => id,
            Content::New(content) => odb.as_ref()?.write(ObjectType::Blob, &content).ok()?,
        };
        Some((path.to_string(), (id, meta)))
    });
    let taken = Taken(stored.collect());
    super::marks::mark("new ones stored");
    taken
}

#[cfg(test)]
mod tests {
    use super::super::worktree_writer::set_workers;
    use super::*;
    use std::time::Duration;
    #[cfg(unix)]
    use std::time::SystemTime;

    /// With one thread and with several: each file is the object that taking it over by itself gives, one that was there is
    /// young, and nothing but the new contents comes into the store.
    #[test]
    fn files_are_stored_as_one_by_one_and_what_is_there_is_made_young() {
        let git = crate::config_context::unit_test_git();
        #[cfg(unix)]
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

            #[cfg(unix)]
            let object = |id: &Oid| {
                let hex = id.to_string();
                top.join(".git/objects").join(&hex[..2]).join(&hex[2..])
            };
            // (on Windows nobody can set the time of a file that is write-protected)
            #[cfg(unix)]
            let time = |id: &Oid| std::fs::metadata(object(id)).unwrap().modified().unwrap();
            #[cfg(unix)]
            for (_, id) in &there {
                std::fs::File::open(object(id)).unwrap().set_modified(old).unwrap();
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
                let found = store(&repo, &index, &top, &names, "test", paths.iter().map(String::as_str), cancel);
                set_workers(None);
                for (name, (id, was)) in &found.0 {
                    let look = || std::fs::symlink_metadata(top.join(name)).unwrap();
                    assert!(found.has(name, *id, was) && found.has(name, *id, &look()), "{name}");
                    assert!(!found.has(name, Oid::ZERO_SHA1, was) && !found.has("no-file", *id, was), "{name}");
                    let file = std::fs::File::options().write(true).open(top.join(name)).unwrap();
                    file.set_modified(was.modified().unwrap() + Duration::from_micros(1)).unwrap();
                    assert!(!found.has(name, *id, &look()), "{name}: written again");
                }
                let mut found: Vec<(String, Oid)> = found.0.into_iter().map(|(name, (id, _))| (name, id)).collect();
                found.sort_unstable();
                found
            };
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
            #[cfg(unix)]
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
