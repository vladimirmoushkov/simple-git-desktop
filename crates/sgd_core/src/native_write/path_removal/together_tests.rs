//! What several threads add to the emptying of folders: who does what is said by a hook that each thread calls with the entry it
//! is about to handle.

use super::held_walk::{BEFORE, Before};
use super::{Removal, remove_untracked};
use crate::native_write::worktree_writer::{NO_THREADS, set_workers};
use std::collections::{HashMap, HashSet};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

struct Place {
    base: PathBuf,
    work: PathBuf,
    outside: PathBuf,
}

impl Place {
    fn new(name: &str) -> Place {
        let base = std::env::temp_dir().join(format!("simplegit-together-{name}-{}", std::process::id()));
        let place = Place { work: base.join("work"), outside: base.join("outside"), base };
        place.clear();
        std::fs::create_dir_all(&place.work).unwrap();
        std::fs::create_dir_all(&place.outside).unwrap();
        place
    }

    fn clear(&self) {
        let _ = std::process::Command::new("chmod").args(["-R", "u+rwx"]).arg(&self.base).output();
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        self.clear();
    }
}

fn put(root: &Path, name: &str) {
    let path = root.join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, name).unwrap();
}

/// The files (and links) below a folder.
fn files(folder: &Path) -> usize {
    let entries = std::fs::read_dir(folder).unwrap().map(Result::unwrap);
    entries.map(|entry| if entry.file_type().unwrap().is_dir() { files(&entry.path()) } else { 1 }).sum()
}

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|name| name.to_string()).collect()
}

fn remove(work: &Path, given: &[String], workers: Option<usize>, before: Option<Before>) -> Removal {
    BEFORE.set(before);
    set_workers(workers);
    let out = remove_untracked(work, given);
    set_workers(None);
    BEFORE.set(None);
    out
}

fn wait_until(what: &str, is_so: impl Fn() -> bool) {
    let begun = Instant::now();
    while !is_so() {
        assert!(begun.elapsed() < Duration::from_secs(30), "waited too long: {what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Which thread handled which entry. The first entries below the given names wait until `threads` of them have come (the calling
/// thread takes the first name before it asks for others).
#[derive(Default)]
struct Seen {
    entries: Mutex<Vec<(String, ThreadId)>>,
    threads: Mutex<HashSet<ThreadId>>,
}

impl Seen {
    fn note(&self, entry: &str, threads: usize) {
        let own = std::thread::current().id();
        self.entries.lock().unwrap().push((entry.to_string(), own));
        self.threads.lock().unwrap().insert(own);
        wait_until("the other threads", || !entry.contains('/') || self.threads.lock().unwrap().len() >= threads);
    }

    fn times(&self) -> HashMap<String, usize> {
        let mut times = HashMap::new();
        self.entries.lock().unwrap().iter().for_each(|(entry, _)| *times.entry(entry.clone()).or_default() += 1);
        times
    }
}

fn is_superuser() -> bool {
    // SAFETY: only answers a number.
    unsafe { libc::geteuid() == 0 }
}

/// A folder that cannot be opened, one whose files cannot be deleted, a link and much that goes: the answers and the sentences
/// are those of one thread, in the order of the listings, and one failure does not keep the others.
#[test]
fn several_threads_answer_as_one_does() {
    if is_superuser() {
        return; // (nothing is closed to it)
    }
    let place = Place::new("as-one");
    put(&place.outside, "x.txt");
    let given = names(&["many", "closed", "locked", "deep", "to-outside", "single.txt", "not-there"]);
    let mut answers = Vec::new();
    for workers in [1, 2, 8] {
        let root = place.work.join(format!("with{workers}"));
        for folder in 0..30 {
            (0..5).for_each(|file| put(&root, &format!("many/d{folder}/f{file}.txt")));
        }
        (0..200).for_each(|file| put(&root, &format!("many/loose{file}.txt")));
        (0..30).for_each(|file| put(&root, &format!("locked/f{file}.txt")));
        put(&root, "locked/below/f.txt");
        put(&root, "closed/f.txt");
        put(&root, "deep/a/b/closed/f.txt");
        put(&root, "deep/a/b/c/f.txt");
        put(&root, "deep/a/locked/one.txt");
        put(&root, "single.txt");
        symlink(&place.outside, root.join("to-outside")).unwrap();
        let mode = |name: &str, mode| {
            std::fs::set_permissions(root.join(name), std::fs::Permissions::from_mode(mode)).unwrap();
        };
        let listed: Vec<String> = std::fs::read_dir(root.join("locked"))
            .unwrap()
            .map(|entry| format!("locked/{}", entry.unwrap().file_name().to_string_lossy()))
            .collect();
        for (at, to) in [("closed", 0), ("deep/a/b/closed", 0), ("locked", 0o555), ("deep/a/locked", 0o555)] {
            mode(at, to);
        }
        let out = remove(&root, &given, Some(workers), None);
        assert_eq!(out.removed, names(&["many", "to-outside", "single.txt", "not-there"]), "{workers}: {out:?}");
        let of_locked: Vec<&String> = out.notices.iter().filter(|told| told.starts_with("locked/")).collect();
        assert_eq!(of_locked.len(), super::NOTICES_PER_PATH, "{workers}: {out:?}");
        for (told, entry) in of_locked.iter().zip(&listed) {
            assert!(told.starts_with(&format!("{entry} ")), "{workers}: {told} is told in the place of {entry}");
        }
        assert!(out.notices.iter().any(|told| told == "and 23 more that could not be removed"), "{workers}: {out:?}");
        assert!(out.notices.iter().any(|told| told.starts_with("closed could not be emptied")), "{workers}: {out:?}");
        assert!(root.join("locked/f0.txt").exists() && !root.join("deep/a/b/c").exists());
        answers.push(out);
    }
    assert_eq!(answers[0], answers[1]);
    assert_eq!(answers[0], answers[2]);
    assert!(place.outside.join("x.txt").exists(), "a link goes as a link");
}

/// More folders than threads: each entry is handled once, and few folders are open at the same time.
#[test]
fn more_folders_than_threads_are_all_removed_with_few_open() {
    let place = Place::new("many-folders");
    let given: Vec<String> = (0..60).map(|folder| format!("d{folder}")).collect();
    for folder in &given {
        (0..3).for_each(|file| put(&place.work, &format!("{folder}/f{file}.txt")));
        put(&place.work, &format!("{folder}/below/g.txt"));
    }
    let (seen, open) = (Arc::new(Seen::default()), Arc::new(AtomicUsize::new(0)));
    let (note, most) = (seen.clone(), open.clone());
    let before = move |entry: &str| {
        note.note(entry, 3);
        if cfg!(target_os = "linux") {
            let held = std::fs::read_dir("/proc/self/fd").unwrap().flatten().filter(|entry| {
                std::fs::read_link(entry.path()).is_ok_and(|at| at.to_string_lossy().contains("together-many-folders"))
            });
            most.fetch_max(held.count(), Ordering::SeqCst);
        }
    };
    let out = remove(&place.work, &given, Some(3), Some(Arc::new(before)));
    assert_eq!((out.removed, out.notices), (given, Vec::new()));
    assert_eq!(files(&place.work), 0);
    let times = seen.times();
    assert_eq!(times.len(), 60 * 6);
    assert!(times.values().all(|times| *times == 1), "{times:?}");
    assert_eq!(seen.threads.lock().unwrap().len(), 3);
    // (the working folder, and for each thread two levels and the listing of one)
    assert!(open.load(Ordering::SeqCst) <= 1 + 3 * 3, "{} were open", open.load(Ordering::SeqCst));
}

/// The files of one great folder are shared as well. A file that comes into it meanwhile stays, and so does the folder.
#[test]
fn a_great_folder_is_shared_and_what_comes_into_it_stays() {
    for comes in [false, true] {
        let place = Place::new("great");
        (0..3_000).for_each(|file| put(&place.work, &format!("great/f{file}.txt")));
        let seen = Arc::new(Seen::default());
        let (note, new, has_come) = (seen.clone(), place.work.join("great/new.txt"), AtomicBool::new(false));
        let before = move |entry: &str| {
            if entry.contains('/') {
                note.note(entry, 4);
                if comes && !has_come.swap(true, Ordering::SeqCst) {
                    std::fs::write(&new, "somebody's").unwrap();
                }
            }
        };
        let out = remove(&place.work, &names(&["great"]), Some(4), Some(Arc::new(before)));
        let times = seen.times();
        assert!(times.len() == 3_000 && times.values().all(|times| *times == 1));
        assert_eq!(seen.threads.lock().unwrap().len(), 4, "all of them were in the folder");
        if comes {
            assert!(out.removed.is_empty());
            assert!(matches!(&out.notices[..], [told] if told.starts_with("great could not be removed")), "{out:?}");
            assert_eq!(std::fs::read_to_string(place.work.join("great/new.txt")).unwrap(), "somebody's");
            assert_eq!(files(&place.work), 1);
        } else {
            assert_eq!(out.removed, ["great"], "{out:?}");
        }
    }
}

/// While one thread works in a folder, that folder, or one above it, is exchanged for a link or for another folder with the same
/// names, and another thread works beside it: nothing outside goes, nothing that took the folder's place goes, and what was
/// moved away is left as it was then. Nobody tries it a second time.
#[test]
fn a_folder_exchanged_beside_another_thread_is_left_alone() {
    let inside = "b/c/d";
    for by_link in [true, false] {
        for changed in ["a", "a/b", "a/b/c/d"] {
            let what = format!("{changed}, by a link: {by_link}");
            let place = Place::new("exchanged");
            for root in [&place.work, &place.outside] {
                (0..40).for_each(|file| put(root, &format!("a/{inside}/f{file:02}.txt")));
            }
            (0..40).for_each(|folder| put(&place.work, &format!("other{folder}/g.txt")));
            let mut given = names(&["a"]);
            given.extend((0..40).map(|folder| format!("other{folder}")));
            // the thread in `a` waits at its tenth file until another one has done something, and exchanges the folder
            let (own, others) = (Arc::new(AtomicUsize::new(0)), Arc::new(Mutex::new(HashSet::new())));
            let left = Arc::new(AtomicUsize::new(0));
            let (work, outside, away) = (place.work.clone(), place.outside.clone(), place.base.join("away"));
            let (told, moved_to) = (left.clone(), away.clone());
            let before = move |entry: &str| {
                let thread = std::thread::current().id();
                if !entry.starts_with(&format!("a/{inside}/")) {
                    if entry.contains("/g.txt") {
                        others.lock().unwrap().insert(thread);
                    }
                    return;
                }
                if own.fetch_add(1, Ordering::SeqCst) == 10 {
                    wait_until("another thread", || others.lock().unwrap().iter().any(|other| *other != thread));
                    std::fs::rename(work.join(changed), &moved_to).unwrap();
                    match by_link {
                        true => symlink(outside.join(changed), work.join(changed)).unwrap(),
                        false => std::fs::rename(outside.join(changed), work.join(changed)).unwrap(),
                    }
                    told.store(files(&moved_to), Ordering::SeqCst);
                }
            };
            let out = remove(&place.work, &given, Some(4), Some(Arc::new(before)));
            assert_eq!(files(&away), left.load(Ordering::SeqCst), "{what}: what was moved away stays from then on");
            assert_eq!(left.load(Ordering::SeqCst), 30, "{what}");
            let theirs = if by_link { place.outside.join(changed) } else { place.work.join(changed) };
            assert_eq!(files(&theirs), 40, "{what}: what is in its place stays");
            assert_eq!(out.removed, given[1..], "{what}: the others go");
            assert_eq!(out.notices.len(), super::NOTICES_PER_PATH + 1, "{what}: {out:?}");
            let above = format!("was left as it is (the folder {changed} above it changed while it was being removed)");
            assert!(out.notices[..8].iter().all(|told| told.contains(&above)), "{what}: {out:?}");
            assert_eq!(out.notices[8], "and 22 more that could not be removed", "{what}");
        }
    }
}

/// More levels than are held open: from there on one thread goes down alone, and looks at the whole way as well.
#[test]
fn a_tree_of_40_levels_is_removed_and_an_exchanged_level_is_left_alone() {
    const DEPTH: usize = 40;
    let way = |levels: usize| (1..=levels).map(|level| format!("l{level}")).collect::<Vec<_>>().join("/");
    let fill = |root: &Path| {
        for level in 1..=DEPTH {
            (0..3).for_each(|file| put(root, &format!("{}/f{file}.txt", way(level))));
        }
        (0..20).for_each(|folder| put(root, &format!("{}/side{folder}/g.txt", way(10))));
    };
    for workers in [1, 4] {
        let place = Place::new("levels");
        fill(&place.work);
        let out = remove(&place.work, &names(&["l1"]), Some(workers), None);
        assert_eq!((out.removed, out.notices.len()), (names(&["l1"]), 0));
        for (changed, at) in [(5, 30), (16, 17), (17, 39), (20, 30), (39, 40)] {
            let what = format!("{workers} threads, level {changed} in front of the files of {at}");
            fill(&place.work);
            fill(&place.outside);
            let away = place.base.join("away");
            let _ = std::fs::remove_dir_all(&away);
            let (from, to, target) = (place.work.join(way(changed)), away.clone(), place.outside.join(way(changed)));
            let (step, is_done) = (format!("{}/", way(at)), AtomicBool::new(false));
            let left = Arc::new(AtomicUsize::new(0));
            let told = left.clone();
            let exchange = move |entry: &str| {
                let is_there = entry.strip_prefix(&step).is_some_and(|name| !name.contains('/'));
                if is_there && !is_done.swap(true, Ordering::SeqCst) {
                    std::fs::rename(&from, &to).unwrap();
                    symlink(&target, &from).unwrap();
                    told.store(files(&to), Ordering::SeqCst);
                }
            };
            let out = remove(&place.work, &names(&["l1"]), Some(workers), Some(Arc::new(exchange)));
            assert!(out.removed.is_empty() && !out.notices.is_empty(), "{what}: {out:?}");
            assert_eq!(files(&place.outside), DEPTH * 3 + 20, "{what}: nothing outside goes");
            // (each of the other threads may have looked at its file just before)
            let went = left.load(Ordering::SeqCst) - files(&away);
            assert!(went < workers, "{what}: what was moved away stays from then on, {went} went");
            std::fs::remove_file(place.work.join(way(changed))).unwrap();
        }
    }
}

/// A thread that fails unexpectedly takes nothing with it but the path it was at.
#[test]
fn a_panic_of_one_thread_ends_neither_the_others_nor_the_removal() {
    let place = Place::new("panic");
    let given: Vec<String> = (0..20).map(|folder| format!("d{folder}")).collect();
    for folder in &given {
        (0..3).for_each(|file| put(&place.work, &format!("{folder}/below/f{file}.txt")));
    }
    let seen = Arc::new(Seen::default());
    let before = move |entry: &str| {
        seen.note(entry, 3);
        assert_ne!(entry, "d7/below/f1.txt", "(on purpose)");
    };
    let out = remove(&place.work, &given, Some(3), Some(Arc::new(before)));
    let others: Vec<String> = given.iter().filter(|name| *name != "d7").cloned().collect();
    assert_eq!(out.removed, others);
    assert_eq!(out.notices, ["d7 was not removed completely (the removal failed unexpectedly)"]);
    assert!(place.work.join("d7/below/f1.txt").exists());
}

/// Without a thread to be had the calling thread does it all.
#[test]
fn the_calling_thread_does_it_when_there_is_no_other() {
    let place = Place::new("alone");
    let given: Vec<String> = (0..200).map(|folder| format!("d{folder}")).collect();
    for folder in &given {
        (0..5).for_each(|file| put(&place.work, &format!("{folder}/f{file}.txt")));
    }
    let seen = Arc::new(Seen::default());
    let note = seen.clone();
    NO_THREADS.set(true);
    let out = remove(&place.work, &given, Some(4), Some(Arc::new(move |entry: &str| note.note(entry, 1))));
    NO_THREADS.set(false);
    assert_eq!((out.removed, out.notices), (given, Vec::new()));
    assert_eq!(*seen.threads.lock().unwrap(), HashSet::from([std::thread::current().id()]));
}
