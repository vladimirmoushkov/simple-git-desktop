//! The upload against a server in memory, which reads a content as a connection does and fails in the ways a real one can.
//! Nothing is sent anywhere.

use super::batch::MOST_OBJECTS;
use super::endpoint::Endpoint;
use super::http::*;
use super::outgoing::Outgoing;
use super::pointer::Pointer;
use super::send::*;
use super::store::Store;
use crate::{Cancel, Git};
use std::collections::HashMap;
use std::io::{Cursor, Read};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const HOME: &str = "https://home.test";
const STORE: &str = "https://store.test";

/// What the server does with a request instead of what is right.
enum Fault {
    Status(u16, Headers),
    /// The connection is lost after so many bytes of the content.
    LostAfter(usize),
    /// It stores the content, and its answer is lost.
    LostAnswer,
    /// The answer is lost and nothing was stored.
    LostAll,
    /// The addresses have run out.
    Old,
    /// The request is given up after so many bytes, and its thread reads the rest only when the next content is there.
    GivenUp(usize),
    /// Somebody else has sent the first object of the question meanwhile.
    ThereByNow,
    /// The first object of the question is refused.
    RefusedByNow,
    /// It takes the content whole and leads on to the same path on another server.
    LedOn(&'static str),
    Trouble(Trouble),
}

type Faults = Box<dyn Fn(&str, usize) -> Option<Fault> + Sync>;
type Meanwhile = Box<dyn Fn(usize) + Sync>;

/// `faults` is asked with `batch`, `verify` or the id of an object, and with how often that came before.
struct Server {
    objects: Mutex<HashMap<String, Vec<u8>>>,
    /// Refused by name.
    unwanted: Vec<String>,
    verifies: bool,
    /// Where contents go.
    up: &'static str,
    faults: Faults,
    asked: Mutex<HashMap<String, usize>>,
    /// Every request in its order: the method, the address, the headers.
    log: Mutex<Vec<(Method, String, Headers)>>,
    batches: Mutex<Vec<usize>>,
    /// The most bytes of each object that ever came.
    came: Mutex<HashMap<String, usize>>,
    /// Told how many bytes of a content came so far.
    meanwhile: Meanwhile,
    /// How many contents come at the moment, and the most since the last question about more than one object.
    at_once: Mutex<(usize, usize)>,
    /// How long a question about more than one object takes after the first one.
    thinks: Duration,
    given_up: Mutex<Option<Box<dyn Read + Send>>>,
}

fn answer(status: u16, headers: Headers, body: String) -> Result<Response, Trouble> {
    Ok(Response { is_from_elsewhere: false, kept_back: None, status, headers, body: Box::new(Cursor::new(body)) })
}

fn header(name: &str, value: impl ToString) -> (String, String) {
    (name.to_string(), value.to_string())
}

impl Server {
    fn fault(&self, what: &str) -> Option<Fault> {
        let mut asked = self.asked.lock().unwrap();
        let times = asked.entry(what.to_string()).or_default();
        *times += 1;
        (self.faults)(what, *times - 1)
    }

    fn times(&self, what: &str) -> usize {
        self.asked.lock().unwrap().get(what).copied().unwrap_or(0)
    }

    fn has(&self, oid: &str) -> bool {
        self.objects.lock().unwrap().contains_key(oid)
    }

    fn batch(&self, body: &[u8]) -> Result<Response, Trouble> {
        let asked: serde_json::Value = serde_json::from_slice(body).unwrap();
        assert_eq!(asked["operation"], "upload");
        let objects = asked["objects"].as_array().unwrap();
        self.batches.lock().unwrap().push(objects.len());
        let first = objects[0]["oid"].as_str().unwrap();
        let mut refused = None;
        let seconds = match self.fault("batch") {
            Some(Fault::ThereByNow) => {
                self.objects.lock().unwrap().insert(first.to_string(), vec![]);
                3600
            }
            Some(Fault::RefusedByNow) => {
                refused = Some(first);
                3600
            }
            Some(Fault::Status(status, headers)) => return answer(status, headers, String::new()),
            Some(Fault::Trouble(trouble)) => return Err(trouble),
            Some(Fault::Old) => -10,
            _ => 3600,
        };
        if objects.len() > 1 && self.times("batch") > 1 {
            std::thread::sleep(self.thinks);
            self.at_once.lock().unwrap().1 = 0;
        }
        let given = objects.iter().map(|object| {
            let oid = object["oid"].as_str().unwrap();
            if refused == Some(oid) || self.unwanted.iter().any(|one| one == oid) {
                return serde_json::json!({"oid": oid, "error": {"code": 422, "message": "too odd"}});
            }
            if self.has(oid) {
                return serde_json::json!({"oid": oid, "size": object["size"]});
            }
            let mut actions = serde_json::json!({"upload": {
                "href": format!("{}/up/{oid}", self.up), "expires_in": seconds, "header": {"X-Theirs": "1"}}});
            if self.verifies {
                actions["verify"] = serde_json::json!({"href": format!("{HOME}/verify")});
            }
            serde_json::json!({"oid": oid, "size": object["size"], "actions": actions})
        });
        let text = serde_json::json!({"objects": given.collect::<Vec<_>>()}).to_string();
        answer(200, vec![header("Content-Type", "application/vnd.git-lfs+json")], text)
    }

    fn content(&self, oid: &str, size: u64, open: Open<'_>) -> Result<Response, Trouble> {
        let mut at_once = self.at_once.lock().unwrap();
        at_once.0 += 1;
        at_once.1 = at_once.0.max(at_once.1);
        drop(at_once);
        let answer = self.takes(oid, size, open);
        self.at_once.lock().unwrap().0 -= 1;
        answer
    }

    fn takes(&self, oid: &str, size: u64, open: Open<'_>) -> Result<Response, Trouble> {
        let fault = self.fault(oid);
        if let Some(Fault::Status(status, headers)) = fault {
            return answer(status, headers, String::new());
        }
        let mut reader = open().map_err(|_| Trouble::Lost)?;
        let (mut content, mut piece) = (Vec::new(), [0u8; 1000]);
        let kept = |content: &Vec<u8>| {
            let mut came = self.came.lock().unwrap();
            let most = came.entry(oid.to_string()).or_default();
            *most = content.len().max(*most);
        };
        while (content.len() as u64) < size {
            if matches!(fault, Some(Fault::LostAfter(at)) if content.len() >= at) {
                return Err(Trouble::Lost);
            }
            if matches!(fault, Some(Fault::GivenUp(at)) if content.len() >= at) {
                *self.given_up.lock().unwrap() = Some(reader);
                return Err(Trouble::Lost);
            }
            let read = reader.read(&mut piece).inspect_err(|_| kept(&content)).map_err(|_| Trouble::Lost)?;
            assert!(read > 0, "it ended without an error");
            content.extend_from_slice(&piece[..read]);
            (self.meanwhile)(content.len());
        }
        kept(&content);
        assert_eq!(reader.read(&mut piece).unwrap(), 0);
        if let Some(mut late) = self.given_up.lock().unwrap().take() {
            std::io::copy(&mut late, &mut std::io::sink()).unwrap();
        }
        if let Some(Fault::LedOn(to)) = fault {
            return answer(307, vec![header("Location", format!("{to}/up/{oid}"))], String::new());
        }
        if matches!(fault, Some(Fault::LostAll)) {
            return Err(Trouble::Lost);
        }
        self.objects.lock().unwrap().insert(oid.to_string(), content);
        match fault {
            Some(Fault::LostAnswer) => Err(Trouble::Silent),
            _ => answer(200, vec![], String::new()),
        }
    }
}

impl Http for Server {
    fn send(&self, _: &Route, request: &Request<'_>) -> Result<Response, Trouble> {
        self.log.lock().unwrap().push((request.method, request.url.to_string(), request.headers.clone()));
        match request.body {
            Body::Content(open) => {
                assert_eq!(request.method, Method::Put);
                let size =
                    request.headers.iter().find(|(name, _)| name == "Content-Length").unwrap().1.parse().unwrap();
                self.content(request.url.rsplit('/').next().unwrap(), size, open)
            }
            Body::Text(text) if request.url.ends_with("/verify") => {
                let object: serde_json::Value = serde_json::from_slice(text).unwrap();
                let oid = object["oid"].as_str().unwrap();
                assert_eq!(object["size"], self.objects.lock().unwrap()[oid].len());
                match self.fault("verify") {
                    Some(Fault::Status(status, headers)) => answer(status, headers, String::new()),
                    Some(Fault::Trouble(trouble)) => Err(trouble),
                    _ => answer(200, vec![], String::new()),
                }
            }
            Body::Text(text) => self.batch(text),
        }
    }
}

struct Case {
    folder: PathBuf,
    store: Store,
    server: Server,
    files: Vec<Outgoing>,
    contents: Vec<Vec<u8>>,
}

impl Case {
    fn new(name: &str, contents: &[Vec<u8>], faults: Faults) -> Case {
        let folder = std::env::temp_dir().join(format!("sgd-lfs-send-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        git2::Repository::init_bare(&folder).unwrap();
        let store = Store::of(&folder);
        let files = (contents.iter().enumerate()).map(|(at, content)| {
            let pointer = Pointer { oid: crate::lfs::digest::of(content), size: content.len() as u64, extended: false };
            let path = store.path(&pointer.oid);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
            Outgoing { path: format!("f{at}.bin"), blob: crate::object_id::Format::Sha1.zero(), pointer }
        });
        let files = files.collect();
        let server = Server {
            objects: Mutex::default(),
            unwanted: vec![],
            verifies: false,
            up: STORE,
            faults,
            asked: Mutex::default(),
            log: Mutex::default(),
            batches: Mutex::default(),
            came: Mutex::default(),
            meanwhile: Box::new(|_| ()),
            at_once: Mutex::default(),
            thinks: Duration::ZERO,
            given_up: Mutex::default(),
        };
        Case { folder, store, server, files, contents: contents.to_vec() }
    }

    fn with<T>(&self, act: impl FnOnce(&Client<'_>) -> T) -> T {
        let home = self.folder.to_string_lossy().into_owned();
        let git = Git::native([("HOME".to_string(), home), ("GIT_CONFIG_NOSYSTEM".to_string(), "1".to_string())]);
        let endpoint = Endpoint {
            url: format!("{HOME}/r.git/info/lfs"),
            origin: HOME.to_string(),
            user_info: None,
            asked_by_repository: false,
            ssh: None,
        };
        let file = self.folder.join("config");
        let config = || Ok(git2::Config::open(&file)?);
        act(&Client::new(&git, &config, "origin", &endpoint, &self.server).unwrap().that_sends())
    }

    fn ask(&self) -> anyhow::Result<Asked> {
        self.with(|client| ask(client, &self.store, &self.files, Some("refs/heads/main"), &Cancel::new()))
    }

    /// Asks and sends, as a push does. The count is that of the bytes that went out.
    fn send(&self) -> anyhow::Result<(Sent, u64)> {
        let count = Count::default();
        let sent = self.with(|client| {
            let asked = ask(client, &self.store, &self.files, None, &Cancel::new())?;
            send(client, &self.store, asked, None, 4, &Cancel::new(), &count)
        })?;
        Ok((sent, count.have.load(Ordering::Relaxed)))
    }

    fn oid(&self, at: usize) -> &str {
        &self.files[at].pointer.oid
    }

    fn puts(&self) -> usize {
        self.server.log.lock().unwrap().iter().filter(|(method, ..)| *method == Method::Put).count()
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
fn what_the_server_lacks_is_sent_and_confirmed_and_the_rest_is_not() {
    let mut case = Case::new("lacks", &contents(5, 5_000), no_faults());
    case.server.verifies = true;
    case.server.objects.lock().unwrap().insert(case.oid(2).to_string(), case.contents[2].clone());
    let (sent, count) = case.send().unwrap();
    assert_eq!((sent.arrived.len(), sent.failed.len()), (4, 0));
    assert_eq!((count, case.puts(), case.server.times("verify")), (4 * 5_008, 4, 4));
    let objects = case.server.objects.lock().unwrap();
    assert!((0..5).all(|at| objects[case.oid(at)] == case.contents[at]));
}

/// All questions come before the first content, so that a refusal of the last object leaves nothing half done.
#[test]
fn everything_is_asked_before_anything_is_sent() {
    let case = Case::new("order", &contents(MOST_OBJECTS + 30, 10), no_faults());
    let (sent, _) = case.send().unwrap();
    assert_eq!(sent.arrived.len(), MOST_OBJECTS + 30);
    // (the last 30 are asked for again when it is their turn)
    assert_eq!(*case.server.batches.lock().unwrap(), [MOST_OBJECTS, 30, 30]);
    let log = case.server.log.lock().unwrap();
    assert!(log[..2].iter().all(|(method, ..)| *method == Method::Post));
    drop(log);
    let mut case = Case::new("order-refused", &contents(MOST_OBJECTS + 30, 10), no_faults());
    case.server.unwanted = vec![case.oid(MOST_OBJECTS + 29).to_string()];
    let asked = case.ask().unwrap();
    assert_eq!((asked.refused.len(), asked.wanted.len(), case.puts()), (1, MOST_OBJECTS + 29, 0));
}

/// Addresses are asked for again only when almost all of those before are used, so that never many are kept.
#[test]
fn addresses_are_kept_for_one_portion_only() {
    let begun = Arc::new(Mutex::new((0, Vec::new())));
    let seen = begun.clone();
    let counts = move |what: &str, _| {
        let mut begun = seen.lock().unwrap();
        let now = begun.0;
        if what == "batch" {
            begun.1.push(now)
        } else {
            begun.0 += 1
        }
        None
    };
    let case = Case::new("portions", &contents(3 * MOST_OBJECTS + 50, 10), Box::new(counts));
    let (sent, count) = case.send().unwrap();
    assert_eq!((sent.arrived.len(), sent.failed.len(), case.puts()), (350, 0, 350));
    assert_eq!(count, 350 * 18);
    assert_eq!(*case.server.batches.lock().unwrap(), [100, 100, 100, 50, 100, 100, 50]);
    let at_question = begun.lock().unwrap().1.clone();
    assert_eq!(at_question[..4], [0; 4]);
    // (fewer than eight wait then, and three more are at the start of their way)
    for (number, begun) in at_question[4..].iter().enumerate() {
        let had = MOST_OBJECTS * (number + 1);
        assert!((had - 10..=had).contains(begun), "{at_question:?}");
    }
}

/// The server's second word about an object may be another one than its first.
#[test]
fn what_the_server_says_the_second_time_counts() {
    type Row = (&'static str, fn() -> Fault, usize, usize, &'static [usize]);
    let rows: [Row; 3] = [
        ("there", || Fault::ThereByNow, 150, 149, &[100, 50, 50]),
        ("refused", || Fault::RefusedByNow, 149, 149, &[100, 50, 50]),
        ("too-many", || Fault::Status(413, vec![]), 150, 150, &[100, 50, 50, 25, 25]),
    ];
    for (name, fault, arrived, puts, questions) in rows {
        let faults = move |what: &str, times| (what == "batch" && times == 2).then(fault);
        let case = Case::new(&format!("second-{name}"), &contents(150, 10), Box::new(faults));
        let (sent, count) = case.send().unwrap();
        assert_eq!((sent.arrived.len(), case.puts(), count), (arrived, puts, arrived as u64 * 18), "{name}");
        assert_eq!(*case.server.batches.lock().unwrap(), questions, "{name}");
        let failed: Vec<&str> = sent.failed.iter().map(|(_, why)| why.as_str()).collect();
        assert!(if name == "refused" { failed.len() == 1 && failed[0].contains("too odd") } else { failed.is_empty() });
    }
    let faults = |what: &str, times| (what == "batch" && times == 3).then(|| Fault::Status(403, vec![]));
    let case = Case::new("second-forbidden", &contents(250, 10), Box::new(faults));
    assert!(case.send().unwrap_err().to_string().contains("does not let you add"));
    assert!(case.puts() <= MOST_OBJECTS && case.server.times("batch") == 4, "{}", case.puts());
}

#[test]
fn a_server_that_takes_fewer_at_once_is_asked_for_half() {
    let too_many = |what: &str, times| (what == "batch" && times == 0).then(|| Fault::Status(413, vec![]));
    let case = Case::new("half", &contents(80, 10), Box::new(too_many));
    assert_eq!(case.send().unwrap().0.arrived.len(), 80);
    // (the second half is asked for again when it is its turn)
    assert_eq!(*case.server.batches.lock().unwrap(), [80, 40, 40, 40]);
}

#[test]
fn what_is_refused_and_what_is_not_here_is_known_before_anything_is_sent() {
    let mut case = Case::new("refused", &contents(4, 100), no_faults());
    case.server.unwanted = vec![case.oid(0).to_string()];
    std::fs::remove_file(case.store.path(case.oid(1))).unwrap();
    // (this one is not here either, and the server has it: nothing is wrong)
    std::fs::remove_file(case.store.path(case.oid(2))).unwrap();
    case.server.objects.lock().unwrap().insert(case.oid(2).to_string(), case.contents[2].clone());
    let asked = case.ask().unwrap();
    assert_eq!(asked.refused.len(), 1);
    assert!(asked.refused[0].0 == "f0.bin" && asked.refused[0].1.contains("too odd"), "{:?}", asked.refused);
    assert_eq!(asked.lacking.iter().map(|file| file.path.as_str()).collect::<Vec<_>>(), ["f1.bin"]);
    assert_eq!(asked.wanted.iter().map(|wanted| wanted.file.path.as_str()).collect::<Vec<_>>(), ["f3.bin"]);
    assert_eq!(case.puts(), 0);
}

/// What goes to the address of an object is what the server gave for it, and nothing of ours when that is another server.
#[test]
fn an_address_on_another_server_gets_only_the_headers_that_came_with_it() {
    for (up, goes_there) in [(STORE, false), (HOME, true)] {
        let mut case = Case::new("headers", &contents(1, 100), no_faults());
        case.server.up = up;
        case.server.verifies = true;
        std::fs::write(case.folder.join("config"), "[http \"https://home.test/\"]\n\textraHeader = X-Mine: secret\n")
            .unwrap();
        assert_eq!(case.send().unwrap().0.arrived.len(), 1);
        let log = case.server.log.lock().unwrap();
        for (method, url, headers) in log.iter() {
            let is_ours = headers.contains(&header("X-Mine", "secret"));
            assert_eq!(is_ours, *method != Method::Put || goes_there, "{url}");
            assert_eq!(headers.contains(&header("X-Theirs", "1")), *method == Method::Put, "{url}");
        }
        assert_eq!(log.len(), 3);
    }
}

/// Of a copy that is not what its name says, the server never gets the last bytes, so it has nothing to store.
#[test]
fn a_damaged_copy_never_arrives() {
    let good = contents(1, 50_000).remove(0);
    let mut other = good.clone();
    other[17] ^= 1;
    let mut last = good.clone();
    *last.last_mut().unwrap() ^= 1;
    for (name, damaged) in [("first", other), ("last", last)] {
        let case = Case::new(&format!("damaged-{name}"), std::slice::from_ref(&good), no_faults());
        std::fs::write(case.store.path(case.oid(0)), damaged).unwrap();
        let (sent, count) = case.send().unwrap();
        assert!(sent.arrived.is_empty() && sent.failed[0].1.contains("damaged"), "{name}: {:?}", sent.failed);
        assert_eq!((case.puts(), count), (1, 0), "{name}: another try would send the same");
        assert!(!case.server.has(case.oid(0)));
        let came = case.server.came.lock().unwrap()[case.oid(0)];
        assert!(came > 0 && came < good.len(), "{name}: {came}");
    }
}

#[test]
fn a_copy_that_changes_while_it_is_sent_never_arrives() {
    type Change = fn(&std::path::Path);
    let changes: [(&str, Change); 3] = [
        ("shorter", |path| std::fs::OpenOptions::new().write(true).open(path).unwrap().set_len(30_000).unwrap()),
        ("longer", |path| {
            use std::io::Write as _;
            std::fs::OpenOptions::new().append(true).open(path).unwrap().write_all(b"more").unwrap();
        }),
        ("other", |path| {
            use std::io::{Seek as _, SeekFrom, Write as _};
            let mut file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
            file.seek(SeekFrom::Start(40_000)).unwrap();
            file.write_all(&[1; 5_000]).unwrap();
        }),
    ];
    for (name, change) in changes {
        let mut case = Case::new(&format!("changes-{name}"), &contents(1, 60_000), no_faults());
        let path = case.store.path(case.oid(0));
        case.server.meanwhile = Box::new(move |came| {
            if came == 20_000 {
                change(&path);
            }
        });
        let (sent, _) = case.send().unwrap();
        assert!(sent.arrived.is_empty() && sent.failed[0].1.contains("changed while"), "{name}: {:?}", sent.failed);
        assert!(!case.server.has(case.oid(0)) && case.server.came.lock().unwrap()[case.oid(0)] < 60_008, "{name}");
    }
}

#[test]
fn an_empty_content_is_sent_and_an_empty_one_under_another_name_is_not() {
    let case = Case::new("empty", &[vec![]], no_faults());
    assert_eq!(case.send().unwrap().0.arrived.len(), 1);
    assert!(case.server.has(case.oid(0)));
    let mut case = Case::new("not-empty", &[b"x".to_vec()], no_faults());
    case.files[0].pointer.size = 0;
    std::fs::write(case.store.path(case.oid(0)), "").unwrap();
    let (sent, _) = case.send().unwrap();
    assert!(sent.failed[0].1.contains("damaged") && !case.server.has(case.oid(0)), "{:?}", sent.failed);
}

/// The other files are sent all the same.
#[test]
fn a_lost_connection_is_tried_again_three_times_from_the_start() {
    for (often, arrives) in [(2, true), (3, false)] {
        let all = contents(3, 9_000);
        let bad = crate::lfs::digest::of(&all[1]);
        let faults = move |what: &str, times| (what == bad && times < often).then_some(Fault::LostAfter(4_000));
        let case = Case::new(&format!("lost-{often}"), &all, Box::new(faults));
        let (sent, count) = case.send().unwrap();
        assert_eq!(sent.arrived.len(), if arrives { 3 } else { 2 });
        assert_eq!(count, sent.arrived.len() as u64 * 9_008);
        assert_eq!(case.server.times(case.oid(1)), 3);
        if !arrives {
            assert!(sent.failed[0].0 == "f1.bin" && sent.failed[0].1.contains("before the file was sent"));
        }
    }
}

/// Sent whole, and no answer: the server is asked, and nothing is sent a second time.
#[test]
fn a_content_without_an_answer_is_asked_for_and_not_sent_again() {
    for is_there in [true, false] {
        let faults = move |what: &str, _| {
            let is_content = what.len() == 64;
            is_content.then_some(if is_there { Fault::LostAnswer } else { Fault::LostAll })
        };
        let case = Case::new(&format!("silent-{is_there}"), &contents(1, 9_000), Box::new(faults));
        let (sent, count) = case.send().unwrap();
        assert_eq!((case.puts(), case.server.times("batch")), (1, 2));
        assert_eq!((sent.arrived.len(), count), if is_there { (1, 9_008) } else { (0, 0) });
        assert!(is_there || sent.failed[0].1.contains("gave no answer"), "{:?}", sent.failed);
    }
}

#[test]
fn a_server_that_asks_to_wait_is_waited_for_and_not_for_ever() {
    for (status, seconds, puts) in [(429, "0", 2), (503, "0", 2), (429, "3600", 1), (503, "3600", 1), (413, "0", 1)] {
        let faults = move |what: &str, times| {
            (what.len() == 64 && times == 0).then(|| Fault::Status(status, vec![header("Retry-After", seconds)]))
        };
        let case = Case::new(&format!("wait-{status}-{seconds}"), &contents(1, 100), Box::new(faults));
        let (sent, _) = case.send().unwrap();
        assert_eq!((case.puts(), sent.arrived.len()), (puts, puts - 1), "{status} {seconds}");
        assert!(puts == 2 || sent.failed[0].1.contains(&status.to_string()), "{:?}", sent.failed);
    }
}

/// The addresses of many files run out at once while the first are sent: one question brings new ones for all.
#[test]
fn addresses_that_have_run_out_are_asked_for_anew_together() {
    let old = |what: &str, times| (what == "batch" && times == 0).then_some(Fault::Old);
    let case = Case::new("old", &contents(40, 100), Box::new(old));
    assert_eq!(case.send().unwrap().0.arrived.len(), 40);
    let batches = case.server.batches.lock().unwrap();
    assert!(batches[0] == 40 && batches.len() <= 5, "{batches:?}");
    drop(batches);
    let case = Case::new("always-old", &contents(2, 100), Box::new(|what, _| (what == "batch").then_some(Fault::Old)));
    let (sent, _) = case.send().unwrap();
    assert_eq!((sent.failed.len(), case.puts()), (2, 0));
    assert!(sent.failed[0].1.contains("run out"));
}

/// While one asks for the addresses of all that wait, the others have nothing to do for a moment. They go on afterwards.
#[test]
fn as_many_are_sent_at_once_after_new_addresses_as_before() {
    let old = |what: &str, times| (what == "batch" && times == 0).then_some(Fault::Old);
    let mut case = Case::new("old-at-once", &contents(40, 3_000), Box::new(old));
    case.server.thinks = Duration::from_millis(300);
    case.server.meanwhile = Box::new(|_| std::thread::sleep(Duration::from_millis(5)));
    assert_eq!(case.send().unwrap().0.arrived.len(), 40);
    assert_eq!(*case.server.at_once.lock().unwrap(), (0, 4));
}

/// What still reads a content for a request that was given up changes nothing for the next one.
#[test]
fn a_request_that_was_given_up_does_not_count() {
    let given_up = |what: &str, times| (what.len() == 64 && times == 0).then_some(Fault::GivenUp(4_000));
    let case = Case::new("given-up", &contents(1, 9_000), Box::new(given_up));
    let (sent, count) = case.send().unwrap();
    assert_eq!((case.puts(), sent.arrived.len(), count), (2, 1, 9_008));
}

/// The first server read the content and leads on: the next one gets it from its start, and nothing that was for the first.
#[test]
fn a_content_that_is_led_on_goes_there_whole_and_without_a_sign_in() {
    const ELSEWHERE: &str = "https://elsewhere.test";
    for (to, arrives) in [(ELSEWHERE, true), ("http://elsewhere.test", false)] {
        let led_on = move |what: &str, times| (what.len() == 64 && times == 0).then_some(Fault::LedOn(to));
        let mut case = Case::new(&format!("led-on-{arrives}"), &contents(1, 9_000), Box::new(led_on));
        case.server.up = HOME;
        let set = "[http]\n\textraHeader = X-Every: secret\n[http \"https://home.test/\"]\n\textraHeader = Authorization: secret\n";
        std::fs::write(case.folder.join("config"), set).unwrap();
        let sent = case.send();
        let log = case.server.log.lock().unwrap();
        let puts: Vec<_> = log.iter().filter(|(method, ..)| *method == Method::Put).collect();
        assert!(puts[0].2.contains(&header("Authorization", "secret")) && puts[0].2.contains(&header("X-Theirs", "1")));
        if arrives {
            let (sent, count) = sent.unwrap();
            assert_eq!((sent.arrived.len(), count, puts.len()), (1, 9_008, 2));
            assert!(puts[1].1.starts_with(ELSEWHERE));
            let of_ours =
                puts[1].2.iter().filter(|(name, _)| !["Content-Length", "Content-Type"].contains(&name.as_str()));
            assert_eq!(of_ours.count(), 0, "{:?}", puts[1].2);
            assert_eq!(case.server.objects.lock().unwrap()[case.oid(0)], case.contents[0]);
        } else {
            // (it is refused for the whole upload, as every other object would be led there as well)
            let said = format!("{:#}", sent.unwrap_err());
            assert!(said.contains("elsewhere.test without encryption"), "{said}");
            assert_eq!(puts.len(), 1);
        }
    }
}

#[test]
fn what_the_server_does_not_confirm_did_not_arrive() {
    for (often, status, arrives, asked) in [(2, 500, true, 3), (9, 500, false, 3), (9, 404, false, 1)] {
        let faults =
            move |what: &str, times| (what == "verify" && times < often).then(|| Fault::Status(status, vec![]));
        let mut case = Case::new(&format!("verify-{often}-{status}"), &contents(1, 100), Box::new(faults));
        case.server.verifies = true;
        let (sent, _) = case.send().unwrap();
        assert_eq!((case.puts(), case.server.times("verify"), !sent.arrived.is_empty()), (1, asked, arrives));
        assert!(arrives || sent.failed[0].1.contains("did not confirm"), "{:?}", sent.failed);
    }
}

#[test]
fn what_concerns_every_file_ends_the_upload() {
    let forbidden = |what: &str, _| (what == "batch").then(|| Fault::Status(403, vec![]));
    let error = Case::new("forbidden", &contents(2, 100), Box::new(forbidden)).ask().unwrap_err();
    assert!(error.to_string().contains("does not let you add"), "{error:#}");
    let lost = |what: &str, _| (what == "batch").then_some(Fault::Trouble(Trouble::Lost));
    let case = Case::new("lost-question", &contents(2, 100), Box::new(lost));
    let error = case.ask().unwrap_err();
    assert!(error.to_string().contains("could not connect to it, or the connection was lost"), "{error:#}");
    assert_eq!((case.server.times("batch"), case.puts()), (3, 0));
}

#[test]
fn a_cancel_between_two_portions_ends_the_upload() {
    let cancel = Cancel::new();
    let theirs = cancel.clone();
    let faults = move |what: &str, times| {
        if what == "batch" && times == 3 {
            theirs.cancel();
        }
        None
    };
    let case = Case::new("cancel-portions", &contents(250, 10), Box::new(faults));
    let error = case.with(|client| {
        let asked = ask(client, &case.store, &case.files, None, &Cancel::new()).unwrap();
        send(client, &case.store, asked, None, 4, &cancel, &Count::default()).unwrap_err()
    });
    assert!(crate::is_cancelled(&error));
    assert!(case.server.times("batch") == 4 && case.puts() <= MOST_OBJECTS, "{}", case.puts());
}

#[test]
fn a_cancel_ends_the_upload() {
    let mut case = Case::new("cancel", &contents(3, 60_000), no_faults());
    let cancel = Cancel::new();
    let theirs = cancel.clone();
    case.server.meanwhile = Box::new(move |came| {
        if came == 20_000 {
            theirs.cancel();
        }
    });
    let count = Count { have: Arc::default(), all: Arc::default() };
    let error = case.with(|client| {
        let asked = ask(client, &case.store, &case.files, None, &Cancel::new()).unwrap();
        send(client, &case.store, asked, None, 1, &cancel, &count).unwrap_err()
    });
    assert!(crate::is_cancelled(&error));
    assert!(case.puts() == 1);
}
