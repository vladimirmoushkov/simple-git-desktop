//! Sends the content of large files to their server. First every object is asked about ([`ask`]): one that the server has is
//! not sent, and what is refused or is not here is known before the first byte goes out. Then some are sent at a time
//! ([`send`]), each read once: it is hashed on its way, and its last bytes go out only when the digest is the one that the
//! server was told. So a server that gets less than it was told never stores a content under a wrong name.
//!
//! Of all those answers only the addresses of one portion are kept, since a server may give long ones for every object. The
//! others are asked for again while the portion before is sent.
//!
//! An object is sent when the server said so (and confirmed it, where it wants to be asked). When a content went out whole and
//! no answer came, it is not sent again: the server is asked whether it has it.

use super::asking::{self, NoAddresses};
use super::batch::{self, Action, Answer, Way};
use super::digest::{self, Hasher};
use super::fetch::{LONGEST_WAIT, Lost, MOST_AT_ONCE, MOST_TRIES, TOO_SHORT, is_for_the_person};
use super::http::{Client, Trouble, with_note};
use super::outgoing::Outgoing;
use super::pointer::Pointer;
use super::store::Store;
use crate::Cancel;
use anyhow::Result;
use std::collections::VecDeque;
use std::fs::File;
use std::io::{Error, ErrorKind, Read};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

/// An object that the server wants.
#[derive(Debug, Clone)]
pub(crate) struct Wanted {
    pub file: Outgoing,
    /// Those of the first portion have it from the first question.
    to: Option<Address>,
}

#[derive(Debug, Clone)]
struct Address {
    put: Action,
    verify: Option<Action>,
}

impl Address {
    fn has_run_out(&self) -> bool {
        self.put.until.is_some_and(|until| until < SystemTime::now() + TOO_SHORT)
    }
}

/// What the server said about the objects of a push.
#[derive(Debug)]
pub(crate) struct Asked {
    pub wanted: Vec<Wanted>,
    /// How many objects the server takes in one question.
    pub at_a_time: usize,
    /// The server wants them and they are not in the store here.
    pub lacking: Vec<Outgoing>,
    /// Those that it does not take, with the reason.
    pub refused: Vec<(String, String)>,
}

#[derive(Debug, Default)]
pub(crate) struct Sent {
    /// By their names in the store.
    pub arrived: Vec<String>,
    /// The file and the reason.
    pub failed: Vec<(String, String)>,
}

/// How many bytes went out, of all there are. Shared with the threads that send.
#[derive(Clone, Default)]
pub(crate) struct Count {
    pub have: Arc<AtomicU64>,
    pub all: Arc<AtomicU64>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Waits before another try. False: the operation ends meanwhile.
fn pause(stops: &dyn Fn() -> bool, seconds: Option<u64>, tries: u32) -> bool {
    let wait = seconds.map_or(Duration::from_millis(200) * tries, Duration::from_secs);
    let start = std::time::Instant::now();
    while start.elapsed() < wait && !stops() {
        std::thread::sleep(Duration::from_millis(20).min(wait));
    }
    !stops()
}

/// Asks about `files`, in which each object is once. Nothing is sent.
pub(crate) fn ask(
    client: &Client<'_>,
    store: &Store,
    files: &[Outgoing],
    reference: Option<&str>,
    cancel: &Cancel,
) -> Result<Asked> {
    let mut asked = Asked { wanted: vec![], at_a_time: batch::MOST_OBJECTS, lacking: vec![], refused: vec![] };
    let stops = || cancel.is_cancelled();
    let mut left = files;
    while !left.is_empty() {
        let (now, rest) = left.split_at(left.len().min(asked.at_a_time));
        let objects: Vec<Pointer> = now.iter().map(|file| file.pointer.clone()).collect();
        let wait = |seconds, tries| pause(&stops, seconds, tries);
        let answers = match asking::addresses(client, Way::Up, &objects, reference, &stops, &wait) {
            Ok(answers) => answers,
            Err(NoAddresses::Over) => return Err(crate::Cancelled.into()),
            Err(NoAddresses::TooMany(_)) if asked.at_a_time == batch::MOST_OBJECTS => {
                asked.at_a_time = now.len().div_ceil(2);
                continue;
            }
            Err(NoAddresses::TooMany(error) | NoAddresses::End(error)) => return Err(error),
        };
        let is_first = asked.wanted.is_empty();
        for (file, answer) in now.iter().zip(answers) {
            match answer {
                Answer::There => {}
                Answer::Go { .. } if store.file_of(&file.pointer).is_none() => asked.lacking.push(file.clone()),
                Answer::Go { action, verify } => {
                    let to = is_first.then_some(Address { put: action, verify });
                    asked.wanted.push(Wanted { file: file.clone(), to });
                }
                Answer::Refused { code, message } => {
                    asked.refused.push((file.path.clone(), client.reason(code, message)));
                }
                Answer::Unusable(why) => asked.refused.push((file.path.clone(), why.to_string())),
            }
        }
        left = rest;
    }
    Ok(asked)
}

struct Item {
    file: Outgoing,
    to: Address,
    tries: u32,
    /// How often its address had run out.
    rounds: u32,
}

struct Queue {
    waiting: VecDeque<Item>,
    /// Those that wait for a portion of addresses.
    without: VecDeque<Outgoing>,
    at_a_time: usize,
    /// Objects that one worker took to ask for new addresses. They come back, so nobody ends before.
    asked_for: usize,
}

/// Objects that are asked for; however that ends, the others are told.
struct AskedFor<'a> {
    upload: &'a Upload<'a>,
    objects: usize,
}

impl Drop for AskedFor<'_> {
    fn drop(&mut self) {
        lock(&self.upload.queue).asked_for -= self.objects;
        self.upload.changed.notify_all();
    }
}

/// What a worker does next.
enum Next {
    Send(Box<Item>),
    /// Ask where these go.
    Ask(Vec<Outgoing>),
}

struct Upload<'a> {
    client: &'a Client<'a>,
    store: &'a Store,
    reference: Option<&'a str>,
    cancel: &'a Cancel,
    count: Count,
    queue: Mutex<Queue>,
    changed: Condvar,
    sent: Mutex<Sent>,
    end: Mutex<Option<anyhow::Error>>,
    is_over: AtomicBool,
}

/// Sends `wanted`. An error is one that ends everything; what only one object meets is in the answer, and the others are sent
/// all the same: the next push has less to do.
pub(crate) fn send(
    client: &Client<'_>,
    store: &Store,
    asked: Asked,
    reference: Option<&str>,
    at_once: usize,
    cancel: &Cancel,
    count: &Count,
) -> Result<Sent> {
    let Asked { wanted, at_a_time, .. } = asked;
    let total = wanted.iter().fold(0, |sum: u64, one| sum.saturating_add(one.file.pointer.size));
    count.all.store(total, Ordering::Relaxed);
    count.have.store(0, Ordering::Relaxed);
    let workers = at_once.clamp(1, MOST_AT_ONCE).min(wanted.len());
    let (mut waiting, mut without) = (VecDeque::new(), VecDeque::new());
    for Wanted { file, to } in wanted {
        match to {
            Some(to) => waiting.push_back(Item { file, to, tries: 0, rounds: 0 }),
            None => without.push_back(file),
        }
    }
    let upload = Upload {
        client,
        store,
        reference,
        cancel,
        count: count.clone(),
        queue: Mutex::new(Queue { waiting, without, at_a_time, asked_for: 0 }),
        changed: Condvar::new(),
        sent: Mutex::default(),
        end: Mutex::default(),
        is_over: AtomicBool::new(false),
    };
    std::thread::scope(|scope| {
        let threads: Vec<_> = (0..workers).map(|_| scope.spawn(|| upload.work())).collect();
        for thread in threads {
            if thread.join().is_err() {
                upload.end(asking::said(client, "the upload ended because of a fault in Simple Git Desktop"));
            }
        }
    });
    cancel.check()?;
    if let Some(end) = lock(&upload.end).take() {
        return Err(end);
    }
    let mut sent = upload.sent.into_inner().unwrap_or_else(PoisonError::into_inner);
    sent.failed.sort();
    Ok(sent)
}

/// What became of a content that was sent.
enum Put {
    Taken,
    /// It went out whole, and nobody said what became of it.
    Unanswered,
}

impl Upload<'_> {
    fn stops(&self) -> bool {
        self.is_over.load(Ordering::Relaxed) || self.cancel.is_cancelled()
    }

    fn end(&self, error: anyhow::Error) {
        lock(&self.end).get_or_insert(error);
        self.is_over.store(true, Ordering::Relaxed);
        self.client.stop();
        self.changed.notify_all();
    }

    /// None: everything is done, or the upload ends. One worker asks for the next addresses while the others still have
    /// some, so nobody waits for them.
    fn next(&self) -> Option<Next> {
        let mut queue = lock(&self.queue);
        loop {
            if self.stops() {
                return None;
            }
            if !queue.without.is_empty() && queue.asked_for == 0 && queue.waiting.len() < MOST_AT_ONCE {
                let count = queue.without.len().min(queue.at_a_time);
                queue.asked_for = count;
                return Some(Next::Ask(queue.without.drain(..count).collect()));
            }
            if let Some(item) = queue.waiting.pop_front() {
                return Some(Next::Send(Box::new(item)));
            }
            if queue.asked_for == 0 {
                return None;
            }
            // (a while at most: nobody calls when the person stops)
            let waited = self.changed.wait_timeout(queue, Duration::from_millis(100));
            queue = waited.unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    fn work(&self) {
        while let Some(next) = self.next() {
            let mut item = match next {
                Next::Send(item) => item,
                Next::Ask(files) => match self.asks_for_more(files) {
                    Ok(()) => continue,
                    Err(error) => return self.end(error),
                },
            };
            match self.one(&mut item) {
                Ok(()) => lock(&self.sent).arrived.push(item.file.pointer.oid),
                Err(Lost::Everything(error)) => return self.end(error),
                Err(Lost::Object(why) | Lost::Again(why, _)) => {
                    lock(&self.sent).failed.push((item.file.path, why));
                }
                Err(Lost::RunOut) => {
                    let why = "the server gives addresses that have run out already".to_string();
                    lock(&self.sent).failed.push((item.file.path, why));
                }
            }
        }
    }

    /// Asks where `files` go, which the server said before that it wants. One that it has by now came from somebody else.
    fn asks_for_more(&self, files: Vec<Outgoing>) -> Result<()> {
        let _asked_for = AskedFor { upload: self, objects: files.len() };
        let objects: Vec<Pointer> = files.iter().map(|file| file.pointer.clone()).collect();
        let stops = || self.stops();
        let wait = |seconds, tries| pause(&stops, seconds, tries);
        let answers = match asking::addresses(self.client, Way::Up, &objects, self.reference, &stops, &wait) {
            Ok(answers) => answers,
            // (it is said of more than one only, so this ends)
            Err(NoAddresses::TooMany(_)) => {
                let mut queue = lock(&self.queue);
                queue.at_a_time = files.len().div_ceil(2);
                files.into_iter().rev().for_each(|file| queue.without.push_front(file));
                return Ok(());
            }
            Err(NoAddresses::Over) => return Err(crate::Cancelled.into()),
            Err(NoAddresses::End(error)) => return Err(error),
        };
        for (file, answer) in files.into_iter().zip(answers) {
            match self.take(&file, answer) {
                Ok(None) => lock(&self.sent).arrived.push(file.pointer.oid),
                Ok(Some(to)) => lock(&self.queue).waiting.push_back(Item { file, to, tries: 0, rounds: 0 }),
                Err(why) => lock(&self.sent).failed.push((file.path, why)),
            }
        }
        Ok(())
    }

    /// Ends when the server has the object.
    fn one(&self, item: &mut Item) -> std::result::Result<(), Lost> {
        loop {
            if item.to.has_run_out() {
                item.rounds += 1;
                if item.rounds >= MOST_TRIES {
                    return Err(Lost::RunOut);
                }
                if self.asks_anew(item)? {
                    return Ok(());
                }
                continue;
            }
            match self.put(item) {
                Ok(Put::Taken) => return self.confirm(item),
                Ok(Put::Unanswered) if self.asks_anew(item)? => return Ok(()),
                Ok(Put::Unanswered) => {
                    return Err(Lost::Object(
                        "it was sent whole, the server gave no answer, and it does not have it".to_string(),
                    ));
                }
                Err(Lost::Again(why, wait)) => {
                    item.tries += 1;
                    let is_too_long = wait.is_some_and(|wait| wait > LONGEST_WAIT);
                    if item.tries >= MOST_TRIES || is_too_long {
                        return Err(Lost::Object(why));
                    }
                    if !pause(&|| self.stops(), wait, item.tries) {
                        return Err(Lost::Everything(crate::Cancelled.into()));
                    }
                    if self.asks_anew(item)? {
                        return Ok(());
                    }
                }
                Err(lost) => return Err(lost),
            }
        }
    }

    /// Asks where to send `item` now, and with it those that wait and whose addresses have run out as well. True: the server
    /// has it.
    fn asks_anew(&self, item: &mut Item) -> std::result::Result<bool, Lost> {
        let mut others = Vec::new();
        if item.to.has_run_out() {
            let mut queue = lock(&self.queue);
            let mut kept = VecDeque::with_capacity(queue.waiting.len());
            for one in queue.waiting.drain(..) {
                let goes = others.len() + 1 < batch::MOST_OBJECTS && one.to.has_run_out();
                if goes { others.push(one) } else { kept.push_back(one) }
            }
            queue.waiting = kept;
            queue.asked_for += others.len();
        }
        let asked_for = AskedFor { upload: self, objects: others.len() };
        let objects: Vec<Pointer> =
            std::iter::once(&*item).chain(&others).map(|one| one.file.pointer.clone()).collect();
        let stops = || self.stops();
        let wait = |seconds, tries| pause(&stops, seconds, tries);
        let mut answers = match asking::addresses(self.client, Way::Up, &objects, self.reference, &stops, &wait) {
            Ok(answers) => answers.into_iter(),
            // (they find that out for themselves, one at a time)
            Err(NoAddresses::TooMany(_)) => {
                lock(&self.queue).waiting.extend(others.drain(..));
                self.changed.notify_all();
                let answers = asking::addresses(self.client, Way::Up, &objects[..1], self.reference, &stops, &wait);
                answers.map_err(ended)?.into_iter()
            }
            Err(error) => return Err(ended(error)),
        };
        let own = answers.next();
        for (mut one, answer) in others.into_iter().zip(answers) {
            match self.take(&one.file, answer) {
                Ok(None) => lock(&self.sent).arrived.push(one.file.pointer.oid),
                Ok(Some(to)) => {
                    (one.to, one.rounds) = (to, one.rounds + 1);
                    lock(&self.queue).waiting.push_back(one);
                }
                Err(why) => lock(&self.sent).failed.push((one.file.path, why)),
            }
        }
        drop(asked_for);
        let own = own.ok_or_else(|| Lost::Object("the server did not say anything about it".to_string()))?;
        let Some(to) = self.take(&item.file, own).map_err(Lost::Object)? else { return Ok(true) };
        item.to = to;
        Ok(false)
    }

    /// Where `file` goes. None: the server has it.
    fn take(&self, file: &Outgoing, answer: Answer) -> std::result::Result<Option<Address>, String> {
        match answer {
            Answer::There => {
                self.count.have.fetch_add(file.pointer.size, Ordering::Relaxed);
                Ok(None)
            }
            Answer::Go { action, verify } => Ok(Some(Address { put: action, verify })),
            Answer::Refused { code, message } => Err(self.client.reason(code, message)),
            Answer::Unusable(why) => Err(why.to_string()),
        }
    }

    fn put(&self, item: &Item) -> std::result::Result<Put, Lost> {
        let pointer = &item.file.pointer;
        let path = self.store.file_of(pointer).ok_or_else(|| Lost::Object("it is not here any more".to_string()))?;
        let going = Arc::new(Going { all: self.count.have.clone(), ..Going::default() });
        let open = || Content::open(&path, pointer, &going).map(|content| Box::new(content) as Box<dyn Read + Send>);
        let answer = self.client.put(&item.to.put, pointer.size, &open);
        let took = self.judge(answer, &going);
        if !matches!(took, Ok(Put::Taken)) {
            going.begins_again();
        }
        took
    }

    fn judge(
        &self,
        answer: std::result::Result<super::http::Response, Trouble>,
        going: &Going,
    ) -> std::result::Result<Put, Lost> {
        let (is_whole, is_bad) = going.now();
        if let Some(why) = is_bad {
            return Err(Lost::Object(why));
        }
        let response = match answer {
            Ok(response) => response,
            Err(Trouble::Cancelled) => return Err(Lost::Everything(crate::Cancelled.into())),
            Err(Trouble::Lost | Trouble::Silent) if is_whole => return Ok(Put::Unanswered),
            Err(Trouble::Lost) => {
                let why =
                    "the server ended the connection before the file was sent; it may not take files of this size";
                return Err(Lost::Again(why.to_string(), None));
            }
            Err(Trouble::Silent) => return Err(Lost::Object("the server does not go on".to_string())),
            Err(Trouble::Final(error)) if is_for_the_person(&error) => return Err(Lost::Everything(error)),
            Err(Trouble::Final(error)) => return Err(Lost::Object(format!("{error:#}"))),
        };
        let what = format!("the server answered with HTTP {}", response.status);
        match response.status {
            // (an answer before the end of the content is about something else)
            200 | 201 | 204 if is_whole => Ok(Put::Taken),
            200..=299 if is_whole => Ok(Put::Unanswered),
            429 | 503 => Err(Lost::Again(what, retry_after(&response))),
            408 | 500..=599 => Err(Lost::Again(what, None)),
            413 => Err(Lost::Object("the server takes no file of this size (HTTP 413)".to_string())),
            _ => Err(Lost::Object(with_note(&what, &response))),
        }
    }

    /// Tells the server that it has the object, where it wants to hear that.
    fn confirm(&self, item: &Item) -> std::result::Result<(), Lost> {
        let Some(verify) = &item.to.verify else { return Ok(()) };
        let mut tries = 0;
        loop {
            tries += 1;
            let (what, wait) = match self.client.verify(verify, &item.file.pointer) {
                Ok(response) if (200..=299).contains(&response.status) => return Ok(()),
                Ok(response) => {
                    let what = with_note(&format!("HTTP {}", response.status), &response);
                    if !matches!(response.status, 408 | 429 | 500..=599) {
                        return Err(not_confirmed(&what));
                    }
                    (what, retry_after(&response))
                }
                Err(Trouble::Cancelled) => return Err(Lost::Everything(crate::Cancelled.into())),
                Err(Trouble::Lost) => ("the connection was lost".to_string(), None),
                Err(Trouble::Silent) => return Err(not_confirmed("it does not answer")),
                Err(Trouble::Final(error)) if is_for_the_person(&error) => return Err(Lost::Everything(error)),
                Err(Trouble::Final(error)) => return Err(not_confirmed(&format!("{error:#}"))),
            };
            if tries >= MOST_TRIES || wait.is_some_and(|wait| wait > LONGEST_WAIT) {
                return Err(not_confirmed(&what));
            }
            if !pause(&|| self.stops(), wait, tries) {
                return Err(Lost::Everything(crate::Cancelled.into()));
            }
        }
    }
}

fn not_confirmed(why: &str) -> Lost {
    Lost::Object(format!("it was sent, but the server did not confirm it: {why}"))
}

fn ended(why: NoAddresses) -> Lost {
    Lost::Everything(match why {
        NoAddresses::Over => crate::Cancelled.into(),
        NoAddresses::TooMany(error) | NoAddresses::End(error) => error,
    })
}

fn retry_after(response: &super::http::Response) -> Option<u64> {
    response.header("retry-after").and_then(|value| value.trim().parse().ok())
}

/// What is known of a content on its way. The connection reads it on a thread of its own, which a cancelled request leaves
/// behind: what that one still reads belongs to an earlier turn and changes nothing.
#[derive(Default)]
struct Going {
    all: Arc<AtomicU64>,
    now: Mutex<Turn>,
}

#[derive(Default)]
struct Turn {
    number: u64,
    /// Of this content, in [`Going::all`].
    own: u64,
    /// The last bytes were given to the connection.
    is_whole: bool,
    /// Why it can't be sent.
    is_bad: Option<String>,
}

impl Going {
    /// The number of the turn that begins.
    fn begins_again(&self) -> u64 {
        let mut now = lock(&self.now);
        self.all.fetch_sub(now.own, Ordering::Relaxed);
        *now = Turn { number: now.number + 1, ..Turn::default() };
        now.number
    }

    fn gave(&self, turn: u64, bytes: u64, is_whole: bool) {
        let mut now = lock(&self.now);
        if now.number == turn {
            now.own += bytes;
            now.is_whole = is_whole;
            self.all.fetch_add(bytes, Ordering::Relaxed);
        }
    }

    fn refuses(&self, turn: u64, why: String) -> Error {
        let mut now = lock(&self.now);
        if now.number == turn {
            now.is_bad.get_or_insert(why);
        }
        ErrorKind::InvalidData.into()
    }

    /// Whether all of it went out, and why it can't be sent.
    fn now(&self) -> (bool, Option<String>) {
        let now = lock(&self.now);
        (now.is_whole, now.is_bad.clone())
    }
}

/// The content of an object while it is sent. The read that would give its last bytes gives an error instead when all of them
/// together are not what the object is named after.
struct Content {
    file: File,
    hasher: Hasher,
    left: u64,
    oid: String,
    going: Arc<Going>,
    turn: u64,
}

const DAMAGED: &str = "the copy in this repository (.git/lfs/objects) is damaged, or changed while it was sent";

impl Content {
    fn open(path: &Path, pointer: &Pointer, going: &Arc<Going>) -> std::io::Result<Content> {
        let turn = going.begins_again();
        let file =
            File::open(path).map_err(|error| going.refuses(turn, format!("it could not be read here: {error}")))?;
        if pointer.size == 0 {
            if digest::of(b"") != pointer.oid {
                return Err(going.refuses(turn, DAMAGED.to_string()));
            }
            going.gave(turn, 0, true);
        }
        let (oid, going) = (pointer.oid.clone(), going.clone());
        Ok(Content { file, hasher: Hasher::new(), left: pointer.size, oid, going, turn })
    }

    fn some(&mut self, to: &mut [u8]) -> std::io::Result<usize> {
        loop {
            match self.file.read(to) {
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => return Err(self.going.refuses(self.turn, format!("it could not be read here: {error}"))),
                read => return read,
            }
        }
    }
}

impl Read for Content {
    fn read(&mut self, to: &mut [u8]) -> std::io::Result<usize> {
        if self.left == 0 || to.is_empty() {
            return Ok(0);
        }
        let most = usize::try_from(self.left).map_or(to.len(), |left| left.min(to.len()));
        let read = self.some(&mut to[..most])?;
        if read == 0 {
            return Err(self.going.refuses(self.turn, DAMAGED.to_string()));
        }
        self.hasher.update(&to[..read]);
        self.left -= read as u64;
        let is_whole = self.left == 0;
        if is_whole && (self.some(&mut [0])? != 0 || self.hasher.digest() != self.oid) {
            return Err(self.going.refuses(self.turn, DAMAGED.to_string()));
        }
        self.going.gave(self.turn, read as u64, is_whole);
        Ok(read)
    }
}
