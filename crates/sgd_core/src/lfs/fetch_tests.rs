//! The fetch against a server in memory, which fails in the ways that were measured with real ones. Nothing is sent.

use super::endpoint::Endpoint;
use super::fetch::*;
use super::http::*;
use super::pointer::Pointer;
use super::store::{Held, Reading, Store};
use crate::{Cancel, Git};
use std::collections::HashMap;
use std::io::{Cursor, Error, ErrorKind, Read};
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

const HREF: &str = "https://store.test/";

enum Fault {
    Status(u16, Headers),
    /// So many bytes, then the connection is lost.
    Cut(usize),
    /// The whole file, whatever was asked for.
    Whole,
    Other(Vec<u8>),
    Trouble(Trouble),
    /// Links that have run out.
    Old,
    /// A fault of ours.
    Panic,
}

type Faults = Box<dyn Fn(&str, usize) -> Option<Fault> + Sync>;

/// `faults` is asked with `batch` or the id of an object, and with how often it was asked for before.
struct Server {
    objects: HashMap<String, Vec<u8>>,
    faults: Faults,
    asked: Mutex<HashMap<String, usize>>,
    /// The number of objects in each question.
    batches: Mutex<Vec<usize>>,
    ranges: Mutex<Vec<String>>,
    now: AtomicUsize,
    most: AtomicUsize,
}

struct CutOff(Cursor<Vec<u8>>);

impl Read for CutOff {
    fn read(&mut self, to: &mut [u8]) -> std::io::Result<usize> {
        match self.0.read(to)? {
            0 => Err(Error::from(ErrorKind::ConnectionReset)),
            read => Ok(read),
        }
    }
}

fn answer(status: u16, headers: Headers, body: impl Read + Send + 'static) -> Result<Response, Trouble> {
    Ok(Response { is_from_elsewhere: false, kept_back: None, status, headers, body: Box::new(body) })
}

fn header(name: &str, value: impl ToString) -> (String, String) {
    (name.to_string(), value.to_string())
}

impl Server {
    fn times(&self, what: &str) -> usize {
        self.asked.lock().unwrap().get(what).copied().unwrap_or(0)
    }

    fn fault(&self, what: &str) -> Option<Fault> {
        let mut asked = self.asked.lock().unwrap();
        let times = asked.entry(what.to_string()).or_default();
        *times += 1;
        let fault = (self.faults)(what, *times - 1);
        drop(asked);
        assert!(!matches!(fault, Some(Fault::Panic)), "a fault of the test");
        fault
    }

    fn batch(&self, body: &[u8]) -> Result<Response, Trouble> {
        let asked: serde_json::Value = serde_json::from_slice(body).unwrap();
        let objects = asked["objects"].as_array().unwrap();
        self.batches.lock().unwrap().push(objects.len());
        let seconds = match self.fault("batch") {
            Some(Fault::Status(status, headers)) => return answer(status, headers, std::io::empty()),
            Some(Fault::Trouble(trouble)) => return Err(trouble),
            Some(Fault::Old) => -10,
            _ => 3600,
        };
        let given = objects.iter().map(|object| {
            let oid = object["oid"].as_str().unwrap();
            match self.objects.contains_key(oid) {
                true => serde_json::json!({"oid": oid, "size": object["size"],
                    "actions": {"download": {"href": format!("{HREF}{oid}"), "expires_in": seconds}}}),
                false => serde_json::json!({"oid": oid, "error": {"code": 404, "message": "not here"}}),
            }
        });
        let text = serde_json::json!({"objects": given.collect::<Vec<_>>()}).to_string();
        answer(200, vec![header("Content-Type", "application/vnd.git-lfs+json")], Cursor::new(text))
    }

    fn object(&self, oid: &str, headers: &Headers) -> Result<Response, Trouble> {
        let content = self.objects[oid].clone();
        let range = headers.iter().find(|(name, _)| name == "Range").map(|(_, value)| value.clone());
        self.ranges.lock().unwrap().extend(range.clone());
        let fault = self.fault(oid);
        let from = range.and_then(|range| range["bytes=".len()..].split('-').next().unwrap().parse::<usize>().ok());
        let from = if matches!(fault, Some(Fault::Whole)) { None } else { from };
        let rest = content[from.unwrap_or(0)..].to_vec();
        let mut given = vec![header("Content-Length", rest.len())];
        if let Some(from) = from {
            given.push(header("Content-Range", format!("bytes {from}-{}/{}", content.len() - 1, content.len())));
        }
        let status = if from.is_some() { 206 } else { 200 };
        match fault {
            None | Some(Fault::Whole | Fault::Old | Fault::Panic) => answer(status, given, Cursor::new(rest)),
            Some(Fault::Cut(at)) => answer(status, given, CutOff(Cursor::new(rest[..at].to_vec()))),
            Some(Fault::Other(other)) => answer(200, vec![], Cursor::new(other)),
            Some(Fault::Status(status, headers)) => answer(status, headers, std::io::empty()),
            Some(Fault::Trouble(trouble)) => Err(trouble),
        }
    }
}

impl Http for Server {
    fn send(&self, _: &Route, request: &Request<'_>) -> Result<Response, Trouble> {
        let now = self.now.fetch_add(1, SeqCst) + 1;
        self.most.fetch_max(now, SeqCst);
        let answer = match request.url.strip_prefix(HREF) {
            Some(oid) => self.object(oid, &request.headers),
            None => match request.body {
                Body::Text(text) => self.batch(text),
                Body::Content(_) => panic!("a download sends nothing"),
            },
        };
        self.now.fetch_sub(1, SeqCst);
        answer
    }
}

struct Case {
    folder: PathBuf,
    store: Store,
    server: Server,
    wanted: Vec<Missing>,
}

fn of(content: &[u8]) -> Pointer {
    Pointer { oid: crate::lfs::digest::of(content), size: content.len() as u64, extended: false }
}

impl Case {
    fn new(name: &str, contents: &[Vec<u8>], faults: Faults) -> Case {
        let folder = std::env::temp_dir().join(format!("sgd-lfs-fetch-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        git2::Repository::init_bare(&folder).unwrap();
        let wanted: Vec<Missing> = (contents.iter().enumerate())
            .map(|(at, content)| Missing { pointer: of(content), path: format!("f{at}.bin") })
            .collect();
        let objects = contents.iter().map(|content| (of(content).oid, content.clone())).collect();
        let server = Server {
            objects,
            faults,
            asked: Mutex::default(),
            batches: Mutex::default(),
            ranges: Mutex::default(),
            now: AtomicUsize::new(0),
            most: AtomicUsize::new(0),
        };
        Case { store: Store::of(&folder), folder, server, wanted }
    }

    fn fetch_with(&self, at_once: usize, cancel: &Cancel, told: Told<'_>) -> anyhow::Result<Fetched> {
        let home = self.folder.to_string_lossy().into_owned();
        let git = Git::native([("HOME".to_string(), home), ("GIT_CONFIG_NOSYSTEM".to_string(), "1".to_string())]);
        let endpoint = Endpoint {
            url: "https://home.test/r.git/info/lfs".to_string(),
            origin: "https://home.test".to_string(),
            user_info: None,
            asked_by_repository: false,
            by_ssh: false,
        };
        let file = self.folder.join("config");
        let config = || Ok(git2::Config::open(&file)?);
        let client = Client::new(&git, &config, "origin", &endpoint, &self.server).unwrap();
        fetch(&client, &self.store, &self.wanted, None, at_once, cancel, told)
    }

    fn fetch(&self) -> anyhow::Result<Fetched> {
        self.fetch_with(8, &Cancel::new(), &|_, _| {})
    }

    fn is_stored(&self, at: usize) -> bool {
        let reading = Reading::new(&Cancel::new());
        matches!(self.store.look(&self.wanted[at].pointer, &reading), Ok(Held::Good(_)))
    }

    fn parts(&self) -> usize {
        std::fs::read_dir(self.folder.join("lfs/incomplete")).map_or(0, Iterator::count)
    }

    fn oid(&self, at: usize) -> &str {
        &self.wanted[at].pointer.oid
    }
}

impl Drop for Case {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

fn contents(count: usize, length: usize) -> Vec<Vec<u8>> {
    (0..count)
        .map(|at| (0..length).map(|i| (i * 7 + at * 13 + at / 256) as u8).chain(at.to_le_bytes()).collect())
        .collect()
}

fn no_faults() -> Faults {
    Box::new(|_, _| None)
}

#[test]
fn many_objects_arrive_a_hundred_to_a_question_and_eight_at_a_time() {
    let case = Case::new("many", &contents(250, 100), no_faults());
    let last = Mutex::new((0, 0));
    let told = |there: u64, total: u64| {
        let mut last = last.lock().unwrap();
        *last = (there.max(last.0), total);
    };
    let fetched = case.fetch_with(100, &Cancel::new(), &told).unwrap();
    assert_eq!((fetched.arrived, fetched.failed.len()), (250, 0));
    assert!((0..250).all(|at| case.is_stored(at)) && case.parts() == 0);
    assert_eq!(*case.server.batches.lock().unwrap(), [100, 100, 50]);
    assert!(case.server.most.load(SeqCst) <= MOST_AT_ONCE);
    assert_eq!(*last.lock().unwrap(), (250 * 108, 250 * 108));
}

#[test]
fn a_connection_that_is_lost_goes_on_where_it_ended() {
    let case = Case::new(
        "cut",
        &contents(1, 3_000_000),
        Box::new(|what, times| match (what, times) {
            ("batch", _) => None,
            (_, 0) => Some(Fault::Cut(1_000_000)),
            (_, 1) => Some(Fault::Cut(500_000)),
            _ => None,
        }),
    );
    assert_eq!(case.fetch().unwrap().arrived, 1);
    assert!(case.is_stored(0));
    let ranges = case.server.ranges.lock().unwrap();
    assert_eq!(*ranges, ["bytes=1000000-3000007", "bytes=1500000-3000007"]);
}

#[test]
fn a_server_that_does_not_go_on_is_read_from_the_start() {
    for fault in [
        || Fault::Whole,
        || Fault::Status(416, vec![]),
        || Fault::Status(206, vec![header("Content-Range", "bytes 5-9/10")]),
    ] {
        let faults: Faults = Box::new(move |what, times| match (what, times) {
            ("batch", _) => None,
            (_, 0) => Some(Fault::Cut(1_000)),
            (_, 1) => Some(fault()),
            _ => None,
        });
        let case = Case::new("start", &contents(1, 5_000), faults);
        assert_eq!(case.fetch().unwrap().arrived, 1);
        assert!(case.is_stored(0) && case.parts() == 0);
    }
}

#[test]
fn what_is_not_the_file_is_never_stored_and_the_others_arrive() {
    let files = contents(6, 5_000);
    let bad: Vec<String> = files.iter().map(|content| of(content).oid).collect();
    let (same_size, short) = (vec![1u8; files[0].len()], files[2][..10].to_vec());
    let longer = [files[1].clone(), vec![0; 10]].concat();
    let faults: Faults = Box::new(move |what, _| match bad.iter().position(|oid| oid == what)? {
        0 => Some(Fault::Other(same_size.clone())),
        1 => Some(Fault::Other(longer.clone())),
        2 => Some(Fault::Other(short.clone())),
        3 => Some(Fault::Status(404, vec![])),
        4 => Some(Fault::Trouble(Trouble::Silent)),
        _ => None,
    });
    let case = Case::new("other", &files, faults);
    let fetched = case.fetch().unwrap();
    let names: Vec<&str> = fetched.failed.iter().map(|(path, _)| path.as_str()).collect();
    assert_eq!(names, ["f0.bin", "f1.bin", "f2.bin", "f3.bin", "f4.bin"], "{fetched:?}");
    assert_eq!(fetched.arrived, 1);
    assert!((0..5).all(|at| !case.is_stored(at)) && case.is_stored(5));
    assert_eq!(case.server.times(case.oid(2)), 3, "too short: as if the connection was lost");
    assert_eq!(case.server.times(case.oid(4)), 1, "a silent server is not asked again");
}

#[test]
fn an_object_that_the_server_has_not_got_is_named() {
    let mut case = Case::new("absent", &contents(3, 10), no_faults());
    let gone = case.oid(1).to_string();
    case.server.objects.remove(&gone);
    let fetched = case.fetch().unwrap();
    assert_eq!(fetched.arrived, 2);
    assert!(fetched.failed[0].0 == "f1.bin" && fetched.failed[0].1.contains("not here"), "{fetched:?}");
}

#[test]
fn a_question_that_fails_for_a_while_is_asked_again() {
    let case = Case::new(
        "busy",
        &contents(4, 10),
        Box::new(|what, times| match (what, times) {
            ("batch", 0) => Some(Fault::Status(503, vec![])),
            ("batch", 1) => Some(Fault::Status(429, vec![header("Retry-After", 0)])),
            _ => None,
        }),
    );
    assert_eq!(case.fetch().unwrap().arrived, 4);

    let case = Case::new(
        "long",
        &contents(4, 10),
        Box::new(|what, times| (what == "batch" && times == 0).then(|| Fault::Status(413, vec![]))),
    );
    assert_eq!(case.fetch().unwrap().arrived, 4);
    assert_eq!(*case.server.batches.lock().unwrap(), [4, 2, 2]);

    for (fault, wanted) in [(503, 3), (404, 1), (403, 1)] {
        let case = Case::new("never", &contents(4, 10), Box::new(move |_, _| Some(Fault::Status(fault, vec![]))));
        let said = format!("{:#}", case.fetch().unwrap_err());
        assert!(said.contains("home.test") && !said.contains("cancel"), "{said}");
        assert_eq!(case.server.times("batch"), wanted, "{fault}");
    }
    let wait = || Some(Fault::Status(429, vec![header("Retry-After", 3600)]));
    let case = Case::new("wait", &contents(1, 10), Box::new(move |_, _| wait()));
    assert!(format!("{:#}", case.fetch().unwrap_err()).contains("3600 seconds"));
}

#[test]
fn links_that_have_run_out_are_asked_for_again_three_times_at_most() {
    let old = |rounds: usize| -> Faults {
        Box::new(move |what, times| (what == "batch" && times < rounds).then_some(Fault::Old))
    };
    let case = Case::new("old", &contents(3, 10), old(2));
    assert_eq!(case.fetch_with(1, &Cancel::new(), &|_, _| {}).unwrap().arrived, 3);
    let case = Case::new("older", &contents(1, 10), old(100));
    assert_eq!(case.fetch().unwrap().failed.len(), 1);
    assert_eq!((case.server.times("batch"), case.server.times(case.oid(0))), (3, 0));
}

#[test]
fn a_cancel_keeps_what_arrived_and_the_next_try_goes_on() {
    let case = Case::new("cancel", &contents(3, 4_000_000), no_faults());
    let cancel = Cancel::new();
    let told = |there: u64, _: u64| {
        if there > 6_000_000 {
            cancel.cancel();
        }
    };
    let error = case.fetch_with(1, &cancel, &told).unwrap_err();
    assert!(error.is::<crate::Cancelled>(), "{error:#}");
    assert!(case.is_stored(0) && !case.is_stored(1) && case.parts() == 1);
    let mut rest = Case::new("rest", &contents(3, 4_000_000), no_faults());
    rest.wanted.remove(0);
    rest.store = Store::of(&case.folder);
    assert_eq!(rest.fetch().unwrap().arrived, 2);
    assert_eq!(rest.server.ranges.lock().unwrap().len(), 1);
    assert!(case.is_stored(1) && case.is_stored(2) && case.parts() == 0);
}

#[test]
fn a_full_disk_ends_everything_and_leaves_no_part() {
    let case = Case::new("full", &contents(3, 100_000), no_faults());
    let mut writes = 0;
    crate::native_write::set_failpoint(Some(Box::new(move |step| {
        writes += usize::from(step == "lfs:part");
        (step == "lfs:part" && writes == 2).then_some(false)
    })));
    let got = case.fetch_with(1, &Cancel::new(), &|_, _| {});
    crate::native_write::set_failpoint(None);
    assert!(!got.unwrap_err().is::<crate::Cancelled>());
    assert!(case.is_stored(0) && !case.is_stored(1) && case.parts() == 0);
    assert_eq!(case.server.times(case.oid(2)), 0);
}

/// One worker that ends in a panic, while it asks or while it gets: the others don't wait for it for ever.
#[test]
fn a_worker_that_panics_ends_the_fetch() {
    for at in ["batch", "object"] {
        let faults: Faults =
            Box::new(move |what, times| ((what == "batch") == (at == "batch") && times == 0).then_some(Fault::Panic));
        let case: &'static Case = Box::leak(Box::new(Case::new(&format!("panic-{at}"), &contents(120, 10), faults)));
        let (tell, hear) = std::sync::mpsc::channel();
        std::thread::spawn(move || tell.send(case.fetch().map(|fetched| fetched.arrived)));
        let ended = hear.recv_timeout(std::time::Duration::from_secs(20));
        let error = ended.unwrap_or_else(|_| panic!("{at}: it never ends")).expect_err("not all of them arrived");
        assert!(!error.is::<crate::Cancelled>(), "{at}: {error:#}");
        std::fs::remove_dir_all(&case.folder).unwrap();
    }
}

#[test]
fn sizes_that_nobody_has_are_added_up_without_a_fault() {
    let mut case = Case::new("huge", &contents(3, 10), no_faults());
    case.wanted.iter_mut().for_each(|missing| missing.pointer.size = u64::MAX / 2);
    let total = std::sync::atomic::AtomicU64::new(0);
    let fetched = case.fetch_with(8, &Cancel::new(), &|_, all| total.store(all, SeqCst)).unwrap();
    assert_eq!((fetched.arrived, fetched.failed.len()), (0, 3), "{fetched:?}");
    assert_eq!(total.into_inner(), u64::MAX);
}
