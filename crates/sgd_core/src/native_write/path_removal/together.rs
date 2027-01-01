//! Emptying folders on several threads (Linux and macOS).
//!
//! Each folder is listed once, by the thread that enters it, and each of its entries is handled once, by one thread. What was
//! left alone is not tried again: a folder that was put in the place of another one meanwhile would be an entry like others
//! then, and a file that came into a listed folder would go with it.
//!
//! The threads share the folders that are held open, and each looks at every folder down to its entry right before it deletes it
//! ([`Way`]). The last thread in a folder deletes it. The answers are put together in the order of the listings, so they read as
//! those of one thread, which goes on after a failure as well.

use super::Notes;
use super::held_walk::{Step, Way};
use crate::native_write::worktree_writer::{A_WORKERS_PRICE, given_workers, most_removers, new_worker, worth};
use std::ffi::CString;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// So many files of a folder are one task. A folder is a task of its own, so that few of them are open at the same time.
const FILES: usize = 64;

/// The most threads, the calling one among them. With eight a forced removal of 10,000 files took 0.53 of Git's time and with
/// 1,000 files 0.66, with four 0.57 and 0.62, with two 1.01 and 0.65 (Linux, 8 busy processors); and the fewer they are, the
/// fewer folders are half empty when the program is ended in the middle.
const MOST: usize = 4;

/// Asked before each of the given names: what changed since they were looked at, or nothing.
pub(super) type Changed<'a> = &'a (dyn Fn() -> Option<String> + Sync);

/// An entry of a folder: its place in the listing, its name, and whether the listing says that it is no folder.
type Entry = (usize, CString, bool);

/// What became of an entry: its place in the listing, whether it is gone, and what is told of it.
type Told = (usize, bool, Notes);

/// A folder with entries that are still to delete.
struct Folder {
    /// The way to it, all of it open.
    way: Way,
    /// Its path in the notices.
    rel: String,
    /// The folder that lists it, and its place there. None: the folder of the given names, which stays.
    above: Option<(Arc<Folder>, usize)>,
    state: Mutex<State>,
}

struct State {
    /// The entries that are not done.
    left: usize,
    all_gone: bool,
    told: Vec<Told>,
}

struct Task {
    folder: Arc<Folder>,
    entries: Vec<Entry>,
}

#[derive(Default)]
struct Queue {
    tasks: Vec<Task>,
    /// The tasks that a thread has: each can bring new ones.
    at_work: usize,
    /// How much is known of the work: the entries that wait and are no folders, the others, the entries that are done, and the
    /// folders that were listed with what was in them.
    files: usize,
    others: usize,
    done: usize,
    folders: usize,
    listed: usize,
}

struct Crew<'a> {
    queue: Mutex<Queue>,
    more: Condvar,
    answers: Mutex<Vec<Option<(bool, Notes)>>>,
    changed: Changed<'a>,
}

fn lock<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Deletes the `names` in the last folder of `way` (`rel` in the notices, empty for the working folder itself) and everything
/// below them. For each: whether it is gone, and what is told of it; None when that failed unexpectedly.
pub(super) fn delete(way: Way, rel: &str, names: Vec<CString>, changed: Changed<'_>) -> Vec<Option<(bool, Notes)>> {
    let mut answers = Vec::new();
    answers.resize_with(names.len(), || None);
    let crew = Crew { queue: Mutex::default(), more: Condvar::new(), answers: Mutex::new(answers), changed };
    let state = Mutex::new(State { left: names.len(), all_gone: true, told: Vec::new() });
    let given = Arc::new(Folder { way, rel: rel.to_string(), above: None, state });
    crew.add(&given, names.into_iter().map(|name| (name, false)).collect());
    let mut most = most_removers(MOST);
    let wanted = given_workers(usize::MAX);
    let begun = Instant::now();
    std::thread::scope(|scope| {
        // this thread is one of them; the others come when what is left pays for them
        let mut threads = 1;
        crew.work(&mut || {
            while threads < wanted.unwrap_or_else(|| crew.worth(begun.elapsed()).min(most)) {
                if new_worker().spawn_scoped(scope, || crew.work(&mut || {})).is_err() {
                    most = threads;
                    break;
                }
                threads += 1;
            }
        });
    });
    crew.answers.into_inner().unwrap_or_else(PoisonError::into_inner)
}

impl Crew<'_> {
    /// Does tasks until there are none and none can come; `after` each of them is called.
    fn work(&self, after: &mut dyn FnMut()) {
        while let Some(task) = self.next() {
            let entries = task.entries.len();
            // (a panic takes only its own task with it: the folders above it are never done then, and stay)
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.run(task)));
            let mut queue = lock(&self.queue);
            queue.at_work -= 1;
            queue.done += entries;
            if queue.at_work == 0 && queue.tasks.is_empty() {
                self.more.notify_all();
            }
            drop(queue);
            after();
        }
    }

    fn next(&self) -> Option<Task> {
        let mut queue = lock(&self.queue);
        loop {
            // the last one first: the deepest folder, so that those above it are done with soon
            if let Some(task) = queue.tasks.pop() {
                queue.at_work += 1;
                let files = task.entries.iter().filter(|(_, _, no_folder)| *no_folder).count();
                queue.files -= files;
                queue.others -= task.entries.len() - files;
                return Some(task);
            }
            if queue.at_work == 0 {
                return None;
            }
            queue = self.more.wait(queue).unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// The threads that what is left pays for, as far as it is known: a folder that waits has as many entries as those that were
    /// listed had on average.
    fn worth(&self, took: Duration) -> usize {
        let queue = lock(&self.queue);
        let left = queue.files + queue.others * (1 + queue.listed / queue.folders.max(1));
        worth(left, queue.done, took, A_WORKERS_PRICE)
    }

    /// The entries of `folder`, as tasks.
    fn add(&self, folder: &Arc<Folder>, names: Vec<(CString, bool)>) {
        let listed = names.len();
        let entries = names.into_iter().enumerate().map(|(place, (name, no_folder))| (place, name, no_folder));
        let (files, others): (Vec<Entry>, Vec<Entry>) = entries.partition(|(_, _, no_folder)| *no_folder);
        let (all_files, all_others) = (files.len(), others.len());
        let task = |entries: Vec<Entry>| Task { folder: Arc::clone(folder), entries };
        let mut tasks: Vec<Task> = Vec::new();
        let mut files = files.into_iter();
        while files.len() > 0 {
            tasks.push(task(files.by_ref().take(FILES).collect()));
        }
        tasks.extend(others.into_iter().map(|entry| task(vec![entry])));
        let mut queue = lock(&self.queue);
        if folder.above.is_some() {
            queue.folders += 1;
            queue.listed += listed;
        }
        queue.files += all_files;
        queue.others += all_others;
        queue.tasks.extend(tasks.into_iter().rev());
        drop(queue);
        self.more.notify_all();
    }

    fn run(&self, task: Task) {
        let Task { folder, entries } = task;
        let is_given = folder.above.is_none();
        let (mut done, mut all_gone, mut told) = (0, true, Vec::new());
        let mut rel = folder.rel.clone();
        if !rel.is_empty() {
            rel.push('/');
        }
        let start = rel.len();
        let mut way = folder.way.clone();
        for (place, name, no_folder) in entries {
            rel.truncate(start);
            rel.push_str(&name.to_string_lossy());
            let mut notes = Notes::new();
            let changed = if is_given { (self.changed)() } else { None };
            let step = if let Some(changed) = changed {
                notes.add(format!("{rel} was left as it is ({changed} changed while it was being removed)"));
                Step::Done(false)
            } else if way.is_deep() {
                Step::Done(folder.way.clone().delete_all(&name, no_folder, &rel, &mut notes))
            } else {
                way.delete(&name, no_folder, &rel, &mut notes)
            };
            let gone = match step {
                Step::Done(gone) => gone,
                Step::Entered => {
                    let entered = std::mem::replace(&mut way, folder.way.clone());
                    match self.enter(entered, (&folder, place), &rel, &mut notes) {
                        Some(gone) => gone,
                        // (it is done when its entries are)
                        None => continue,
                    }
                }
            };
            done += 1;
            all_gone &= gone;
            if is_given || !notes.is_empty() {
                told.push((place, gone, notes));
            }
        }
        // (with none done, every entry is a folder that was entered, and whoever ends the last of them goes on from here)
        if done > 0 {
            self.done(folder, done, all_gone, told);
        }
    }

    /// The last folder of `way` has been entered: its entries become tasks. Whether it is gone when there are none.
    fn enter(&self, mut way: Way, (above, place): (&Arc<Folder>, usize), rel: &str, notes: &mut Notes) -> Option<bool> {
        let Some(names) = way.names(rel, notes) else { return Some(false) };
        if names.is_empty() {
            return Some(way.leave(true, rel, notes));
        }
        let state = Mutex::new(State { left: names.len(), all_gone: true, told: Vec::new() });
        let folder = Folder { way, rel: rel.to_string(), above: Some((Arc::clone(above), place)), state };
        self.add(&Arc::new(folder), names);
        None
    }

    /// `done` entries of `folder` are done. The last ones take the folder with them, and so on upwards.
    fn done(&self, mut folder: Arc<Folder>, mut done: usize, mut all_gone: bool, mut told: Vec<Told>) {
        while let Some((above, place)) = folder.above.clone() {
            let mut state = lock(&folder.state);
            state.left -= done;
            state.all_gone &= all_gone;
            state.told.append(&mut told);
            if state.left > 0 {
                return;
            }
            let (emptied, mut below) = (state.all_gone, std::mem::take(&mut state.told));
            drop(state);
            below.sort_by_key(|(place, _, _)| *place);
            let mut notes = Notes::new();
            below.into_iter().for_each(|(_, _, more)| notes.append(more));
            let gone = folder.way.clone().leave(emptied, &folder.rel, &mut notes);
            (done, all_gone) = (1, gone);
            if above.above.is_none() || !notes.is_empty() {
                told.push((place, gone, notes));
            }
            folder = above;
        }
        let mut answers = lock(&self.answers);
        for (place, gone, notes) in told {
            answers[place] = Some((gone, notes));
        }
    }
}
