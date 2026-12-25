//! Brings objects from the server into the store: up to [`MOST_AT_ONCE`] at a time, each through its [`Part`], so nothing
//! that is not the object gets its name. No working file, index or reference is touched. What arrived stays in the store when
//! others fail or the person stops, and a next try asks only for what is missing.

use super::batch::{self, Action, Answer};
use super::http::{Client, NoBatch, Response, Trouble, with_note};
use super::part::Part;
use super::pointer::Pointer;
use super::store::{Seen, Store};
use crate::Cancel;
use crate::native_write::{flush, sharing};
use crate::process::git_error;
use anyhow::Result;
use std::collections::VecDeque;
use std::io::{ErrorKind, Read};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

pub(crate) const MOST_AT_ONCE: usize = 8;
const MOST_TRIES: u32 = 3;
const PIECE: usize = 1024 * 1024;
const LONGEST_WAIT: u64 = 60;
/// A link that ends within this time is not begun with.
const TOO_SHORT: Duration = Duration::from_secs(5);

/// An object that is not in the store, and the file to name for it.
#[derive(Debug, Clone)]
pub(crate) struct Missing {
    pub pointer: Pointer,
    pub path: String,
}

#[derive(Debug, Default)]
pub(crate) struct Fetched {
    pub arrived: usize,
    /// What became of them in the store, where that can be told.
    pub seen: Vec<(PathBuf, Seen)>,
    /// The file and the reason, in the order of the files.
    pub failed: Vec<(String, String)>,
}

/// Told the bytes that are there, of all that were asked for.
pub(crate) type Told<'a> = &'a (dyn Fn(u64, u64) + Sync);

struct Item {
    at: usize,
    tries: u32,
    /// How often its link had run out.
    rounds: u32,
}

#[derive(Default)]
struct Queue {
    /// Without an address.
    unasked: VecDeque<Item>,
    ready: VecDeque<(Item, Action)>,
    is_asking: bool,
    busy: usize,
    at_a_time: usize,
    was_halved: bool,
    arrived: usize,
    seen: Vec<(PathBuf, Seen)>,
    failed: Vec<(usize, String)>,
    /// Ends everything.
    end: Option<anyhow::Error>,
}

struct Fetch<'a> {
    client: &'a Client<'a>,
    store: &'a Store,
    wanted: &'a [Missing],
    reference: Option<&'a str>,
    cancel: &'a Cancel,
    told: Told<'a>,
    there: AtomicU64,
    total: u64,
    queue: Mutex<Queue>,
    changed: Condvar,
    /// Set once [`Queue::end`] is.
    is_over: AtomicBool,
    disk_refuses: AtomicBool,
}

/// What a worker does next.
enum Next {
    Ask(Vec<Item>),
    Get(Item, Action),
    Nothing,
}

/// Why an object did not arrive.
enum Lost {
    /// Another try, with a new address, after so many seconds (None: as we like).
    Again(String, Option<u64>),
    /// Its link had run out: that is no failed try.
    RunOut,
    /// Not this object.
    Object(String),
    Everything(anyhow::Error),
}

/// Brings `wanted`, in which each object is once. An error is one that ends everything: the person's Cancel, a sign-in that is
/// needed, a server that gives no addresses, a disk that is full.
pub(crate) fn fetch(
    client: &Client<'_>,
    store: &Store,
    wanted: &[Missing],
    reference: Option<&str>,
    at_once: usize,
    cancel: &Cancel,
    told: Told<'_>,
) -> Result<Fetched> {
    let unasked = (0..wanted.len()).map(|at| Item { at, tries: 0, rounds: 0 }).collect();
    let fetch = Fetch {
        client,
        store,
        wanted,
        reference,
        cancel,
        told,
        there: AtomicU64::new(0),
        // (the sizes come from a repository: nobody needs to have such files)
        total: wanted.iter().fold(0, |sum: u64, missing| sum.saturating_add(missing.pointer.size)),
        queue: Mutex::new(Queue { unasked, at_a_time: batch::MOST_OBJECTS, ..Queue::default() }),
        changed: Condvar::new(),
        is_over: AtomicBool::new(false),
        disk_refuses: AtomicBool::new(false),
    };
    let (flushes, shares) = (flush::here(), sharing::here());
    let work = || {
        flushes.follow();
        shares.follow();
        fetch.work();
    };
    match at_once.clamp(1, MOST_AT_ONCE).min(wanted.len()) {
        0 | 1 => fetch.work(),
        workers => std::thread::scope(|scope| {
            let threads: Vec<_> = (0..workers).map(|_| scope.spawn(work)).collect();
            // (one that ended in a panic has said so: see `Turn`)
            threads.into_iter().for_each(|thread| drop(thread.join()));
        }),
    }
    let mut queue = fetch.queue.into_inner().unwrap_or_else(PoisonError::into_inner);
    if cancel.is_cancelled() {
        return Err(crate::Cancelled.into());
    }
    if let Some(end) = queue.end.take() {
        return Err(end);
    }
    queue.failed.sort_by_key(|(at, _)| *at);
    let failed = queue.failed.into_iter().map(|(at, why)| (wanted[at].path.clone(), why)).collect();
    Ok(Fetched { arrived: queue.arrived, seen: queue.seen, failed })
}

/// What a worker does is over when this goes, also in a panic: the others would wait for it for ever.
struct Turn<'a> {
    fetch: &'a Fetch<'a>,
    asks: bool,
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        let mut queue = self.fetch.queue();
        if self.asks {
            queue.is_asking = false
        } else {
            queue.busy -= 1
        }
        drop(queue);
        if std::thread::panicking() {
            self.fetch.end(self.fetch.said("the download ended because of a fault in Simple Git Desktop"));
        }
    }
}

impl Fetch<'_> {
    fn queue(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn stops(&self) -> bool {
        self.is_over.load(Ordering::Relaxed) || self.cancel.is_cancelled()
    }

    fn end(&self, error: anyhow::Error) {
        // (first the reason: whoever sees that it is over ends with "cancelled")
        self.queue().end.get_or_insert(error);
        self.is_over.store(true, Ordering::Relaxed);
        self.client.stop();
        self.changed.notify_all();
    }

    fn work(&self) {
        loop {
            match self.next() {
                Next::Nothing => return,
                Next::Ask(items) => {
                    let _turn = Turn { fetch: self, asks: true };
                    self.ask(items);
                }
                Next::Get(item, action) => {
                    let _turn = Turn { fetch: self, asks: false };
                    let got = self.get(&item, &action);
                    self.done(item, got);
                }
            }
            self.changed.notify_all();
        }
    }

    /// One worker asks for more addresses while the others still have files to begin with, so nobody waits for one.
    fn next(&self) -> Next {
        let mut queue = self.queue();
        loop {
            if self.stops() {
                return Next::Nothing;
            }
            if !queue.unasked.is_empty() && !queue.is_asking && queue.ready.len() < MOST_AT_ONCE {
                queue.is_asking = true;
                let count = queue.unasked.len().min(queue.at_a_time);
                return Next::Ask(queue.unasked.drain(..count).collect());
            }
            if let Some((item, action)) = queue.ready.pop_front() {
                queue.busy += 1;
                return Next::Get(item, action);
            }
            if queue.busy == 0 && !queue.is_asking {
                return Next::Nothing;
            }
            // (a while at most: nobody calls when the person stops)
            let waited = self.changed.wait_timeout(queue, Duration::from_millis(100));
            queue = waited.unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    /// Waits before another try. False: the operation ends meanwhile.
    fn pause(&self, seconds: Option<u64>, tries: u32) -> bool {
        let wait = seconds.map_or(Duration::from_millis(200) * tries, Duration::from_secs);
        let start = std::time::Instant::now();
        while start.elapsed() < wait && !self.stops() {
            std::thread::sleep(Duration::from_millis(20).min(wait));
        }
        !self.stops()
    }

    fn ask(&self, items: Vec<Item>) {
        let objects: Vec<Pointer> = items.iter().map(|item| self.wanted[item.at].pointer.clone()).collect();
        let body = batch::question(&objects, self.reference);
        let mut tries = 0;
        let text = loop {
            if self.stops() {
                return;
            }
            tries += 1;
            let (error, wait) = match self.client.batch(&body) {
                Ok(text) => break text,
                Err(NoBatch::Trouble(Trouble::Cancelled)) => return,
                Err(NoBatch::Trouble(Trouble::Lost)) => (self.said("the connection to it was lost"), None),
                Err(NoBatch::Trouble(Trouble::Silent)) => return self.end(self.said("it does not answer")),
                Err(NoBatch::Trouble(Trouble::Final(error))) => return self.end(error),
                Err(NoBatch::Failed(failed)) => match (failed.status, failed.wait) {
                    (429, Some(wait)) if wait <= LONGEST_WAIT => (failed.error, Some(wait)),
                    (429, Some(wait)) => {
                        return self.end(failed.error.context(format!("The server asks to wait {wait} seconds")));
                    }
                    (429 | 502 | 503 | 504, _) => (failed.error, None),
                    (413, _) if items.len() > 1 && !self.queue().was_halved => {
                        let mut queue = self.queue();
                        queue.was_halved = true;
                        queue.at_a_time = items.len().div_ceil(2);
                        queue.unasked.extend(items);
                        return;
                    }
                    _ => return self.end(failed.error),
                },
            };
            if tries >= MOST_TRIES {
                return self.end(error);
            }
            if !self.pause(wait, tries) {
                return;
            }
        };
        let answers = match batch::answers(&text, &objects, SystemTime::now()) {
            Ok(answers) => answers,
            Err(why) => return self.end(self.said(why)),
        };
        let mut queue = self.queue();
        for (item, answer) in items.into_iter().zip(answers) {
            match answer {
                Answer::Get(action) => queue.ready.push_back((item, action)),
                Answer::Refused { code, message } => queue.failed.push((item.at, self.client.reason(code, message))),
                Answer::Unusable(why) => queue.failed.push((item.at, why.to_string())),
            }
        }
    }

    fn said(&self, what: &str) -> anyhow::Error {
        git_error(format!("fatal: Git LFS: {}: {what}.", self.client.host()), 128)
    }

    fn done(&self, mut item: Item, got: std::result::Result<Option<Seen>, Lost>) {
        let why = match got {
            Ok(seen) => {
                let path = self.store.path(&self.wanted[item.at].pointer.oid);
                let mut queue = self.queue();
                queue.arrived += 1;
                queue.seen.extend(seen.map(|seen| (path, seen)));
                return;
            }
            Err(Lost::Everything(error)) => return self.end(error),
            Err(Lost::Object(why)) => why,
            Err(Lost::RunOut) if item.rounds + 1 < MOST_TRIES => {
                item.rounds += 1;
                self.queue().unasked.push_back(item);
                return;
            }
            Err(Lost::RunOut) => "the server gives addresses that have run out already".to_string(),
            Err(Lost::Again(why, wait)) => {
                item.tries += 1;
                if item.tries < MOST_TRIES && wait.is_none_or(|wait| wait <= LONGEST_WAIT) {
                    if self.pause(wait, item.tries) {
                        self.queue().unasked.push_back(item);
                    }
                    return;
                }
                why
            }
        };
        self.queue().failed.push((item.at, why));
    }

    fn get(&self, item: &Item, action: &Action) -> std::result::Result<Option<Seen>, Lost> {
        if action.until.is_some_and(|until| until < SystemTime::now() + TOO_SHORT) {
            return Err(Lost::RunOut);
        }
        let pointer = &self.wanted[item.at].pointer;
        let mut part = Part::open(self.store, pointer, &|| self.stops()).map_err(|error| self.of_the_disk(error))?;
        let mut counted = part.have();
        self.count(0, counted);
        let got = self.receive(action, pointer, &mut part, &mut counted);
        if let Err(lost) = got {
            self.count(counted, 0);
            // (they are what fills the disk)
            if self.disk_refuses.load(Ordering::Relaxed) {
                part.discard();
            }
            return Err(lost);
        }
        part.finish(self.store).map_err(|error| {
            self.count(counted, 0);
            match error.kind() {
                ErrorKind::InvalidData => Lost::Object("what the server sent is not this file".to_string()),
                _ => self.of_the_disk(error),
            }
        })
    }

    fn count(&self, before: u64, now: u64) {
        let there = if now >= before {
            self.there.fetch_add(now - before, Ordering::Relaxed) + (now - before)
        } else {
            self.there.fetch_sub(before - now, Ordering::Relaxed) - (before - now)
        };
        (self.told)(there, self.total);
    }

    /// Everything that the disk refuses ends the operation: the next object would meet the same.
    fn of_the_disk(&self, error: std::io::Error) -> Lost {
        // (a full disk, a quota, a file system's largest file: each system has its own names for them)
        self.disk_refuses.store(true, Ordering::Relaxed);
        Lost::Everything(anyhow::Error::new(error).context("A large file could not be stored"))
    }

    fn receive(
        &self,
        action: &Action,
        pointer: &Pointer,
        part: &mut Part,
        counted: &mut u64,
    ) -> std::result::Result<(), Lost> {
        let mut again = false;
        while !part.is_whole() {
            let response = match self.client.object(action, part.have(), pointer.size) {
                Ok(response) => response,
                Err(Trouble::Cancelled) => return Err(Lost::Everything(crate::Cancelled.into())),
                Err(Trouble::Lost) => return Err(Lost::Again("the connection was lost".to_string(), None)),
                Err(Trouble::Silent) => return Err(Lost::Object("the server does not answer".to_string())),
                // (what the person has to decide keeps its type, and a setting is the same for the next object)
                Err(Trouble::Final(error)) if is_for_the_person(&error) => return Err(Lost::Everything(error)),
                Err(Trouble::Final(error)) => return Err(Lost::Object(format!("{error:#}"))),
            };
            let continues = response.status == 206 && continues_at(&response, part.have(), pointer.size);
            if !continues && part.have() > 0 {
                // from the start, with this answer or (once) with another
                part.start_again().map_err(|error| self.of_the_disk(error))?;
                self.count(*counted, 0);
                *counted = 0;
                if matches!(response.status, 206 | 416) && !std::mem::replace(&mut again, true) {
                    continue;
                }
            }
            match response.status {
                200 => {}
                206 if continues => {}
                408 | 500..=599 => {
                    return Err(Lost::Again(format!("the server answered with HTTP {}", response.status), None));
                }
                429 => {
                    let wait = response.header("retry-after").and_then(|value| value.trim().parse().ok());
                    return Err(Lost::Again("the server takes no more questions for now".to_string(), wait));
                }
                status => {
                    let what = format!("the server answered with HTTP {status}");
                    return Err(Lost::Object(with_note(&what, &response)));
                }
            }
            let length = response.header("content-length").and_then(|value| value.trim().parse::<u64>().ok());
            if length.is_some_and(|length| length != pointer.size - part.have()) {
                return Err(Lost::Object("the server has a file of another size".to_string()));
            }
            return self.take(response, part, counted);
        }
        Ok(())
    }

    fn take(&self, response: Response, part: &mut Part, counted: &mut u64) -> std::result::Result<(), Lost> {
        let mut body = response.body;
        let mut piece = vec![0u8; PIECE];
        loop {
            if self.stops() {
                return Err(Lost::Everything(crate::Cancelled.into()));
            }
            let read = match body.read(&mut piece) {
                Ok(0) if part.is_whole() => return Ok(()),
                Ok(0) => return Err(Lost::Again("the connection ended too early".to_string(), None)),
                Ok(read) => read,
                Err(error) => match error.kind() {
                    ErrorKind::Interrupted => continue,
                    ErrorKind::TimedOut | ErrorKind::WouldBlock => {
                        return Err(Lost::Object("the server does not go on".to_string()));
                    }
                    _ => return Err(Lost::Again("the connection was lost".to_string(), None)),
                },
            };
            part.add(&piece[..read]).map_err(|error| match error.kind() {
                ErrorKind::InvalidData => Lost::Object("the server sends more than the file has".to_string()),
                _ => self.of_the_disk(error),
            })?;
            self.count(*counted, part.have());
            *counted = part.have();
        }
    }
}

fn is_for_the_person(error: &anyhow::Error) -> bool {
    crate::untrusted_certificate(error).is_some()
        || crate::certificate_changed(error).is_some()
        || crate::network_refused(error).is_some()
}

/// Whether a `206` goes on at byte `from` of an object of `size` bytes.
fn continues_at(response: &Response, from: u64, size: u64) -> bool {
    let Some(range) = response.header("content-range").and_then(|value| value.trim().strip_prefix("bytes ")) else {
        return false;
    };
    let Some((range, total)) = range.split_once('/') else { return false };
    let Some((first, last)) = range.split_once('-') else { return false };
    let number = |text: &str| text.trim().parse::<u64>().ok();
    number(first) == Some(from)
        && number(last) == size.checked_sub(1)
        && (total.trim() == "*" || number(total) == Some(size))
}
