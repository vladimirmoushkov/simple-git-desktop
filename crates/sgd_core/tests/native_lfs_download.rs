//! A switch gets the large files that are missing from the server, before it changes anything. The server is one of this
//! test, on 127.0.0.1; the oracle is Git with the real git-lfs, which asks the same server.

mod common;

use common::{Sandbox, run, run_with};
use sgd_core::{Cancel, Git, MergeSource, Progress};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

const TYPE: &str = "application/vnd.git-lfs+json";
/// `ann:not-a-real-password`, as Basic has them.
const PAIR: &str = "Basic YW5uOm5vdC1hLXJlYWwtcGFzc3dvcmQ=";

/// What the server does wrong with an object.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Fault {
    NotThere,
    /// The right length, another content.
    Other,
    /// Half of it, and then nothing more on an open connection.
    Stalls,
}

#[derive(Clone, Debug)]
struct Asked {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: String,
}

#[derive(Default)]
struct Shared {
    objects: BTreeMap<String, Arc<Vec<u8>>>,
    faults: BTreeMap<String, Fault>,
    asks_for_a_sign_in: bool,
    /// The addresses of the contents ask for one as well, which the answers do not say.
    contents_ask_for_a_sign_in: bool,
    asked: Vec<Asked>,
    /// Done one after the other, each when the server is asked for addresses.
    meanwhile: Vec<Box<dyn FnOnce() + Send>>,
}

struct Server {
    port: u16,
    shared: Arc<Mutex<Shared>>,
}

impl Server {
    fn new() -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let shared: Arc<Mutex<Shared>> = Arc::default();
        let theirs = shared.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let shared = theirs.clone();
                std::thread::spawn(move || serve(stream, port, &shared));
            }
        });
        Server { port, shared }
    }

    fn with<T>(&self, work: impl FnOnce(&mut Shared) -> T) -> T {
        work(&mut self.shared.lock().unwrap())
    }

    fn remote(&self) -> String {
        format!("http://127.0.0.1:{}/r.git", self.port)
    }

    /// What was asked since the last call.
    fn asked(&self) -> Vec<Asked> {
        self.with(|shared| std::mem::take(&mut shared.asked))
    }
}

fn serve(stream: TcpStream, port: u16, shared: &Mutex<Shared>) -> Option<()> {
    stream.set_nodelay(true).ok()?;
    let mut to = stream.try_clone().ok()?;
    let mut from = BufReader::new(stream);
    loop {
        let mut line = String::new();
        if from.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let mut words = line.split_whitespace();
        let (method, path) = (words.next()?.to_string(), words.next()?.to_string());
        let mut headers = HashMap::new();
        loop {
            let mut line = String::new();
            from.read_line(&mut line).ok()?;
            let Some((name, value)) = line.trim_end().split_once(':') else { break };
            headers.insert(name.to_ascii_lowercase(), value.trim().to_string());
        }
        let length = headers.get("content-length").and_then(|value| value.parse().ok()).unwrap_or(0);
        let mut body = vec![0; length];
        from.read_exact(&mut body).ok()?;
        let body = String::from_utf8(body).ok()?;
        let mut shared = shared.lock().unwrap();
        shared.asked.push(Asked { method, path: path.clone(), headers: headers.clone(), body: body.clone() });
        let mut answer = |status: &str, extra: &str, body: &[u8]| {
            let head = format!("HTTP/1.1 {status}\r\n{extra}Content-Length: {}\r\n\r\n", body.len());
            to.write_all(head.as_bytes()).and_then(|()| to.write_all(body)).ok()
        };
        let has_none = headers.get("authorization").map(String::as_str) != Some(PAIR);
        if let Some(oid) = path.strip_prefix("/object/") {
            if shared.contents_ask_for_a_sign_in && has_none {
                answer("401 No", "WWW-Authenticate: Basic realm=\"x\"\r\n", b"{\"message\":\"sign in\"}")?;
                continue;
            }
            let bytes = shared.objects[oid].clone();
            let fault = shared.faults.get(oid).copied();
            drop(shared);
            let start =
                headers.get("range").and_then(|range| range.strip_prefix("bytes=")?.split('-').next()?.parse().ok());
            let start: usize = start.unwrap_or(0);
            let range = match start {
                0 => String::new(),
                _ => format!("Content-Range: bytes {start}-{}/{}\r\n", bytes.len() - 1, bytes.len()),
            };
            let status = if start == 0 { "200 OK" } else { "206 Partial Content" };
            match fault {
                Some(Fault::Other) => answer(status, &range, &vec![7; bytes.len() - start])?,
                Some(Fault::Stalls) => {
                    let head = format!("HTTP/1.1 {status}\r\n{range}Content-Length: {}\r\n\r\n", bytes.len() - start);
                    to.write_all(&[head.as_bytes(), &bytes[start..bytes.len() / 2]].concat()).ok()?;
                    std::thread::sleep(Duration::from_secs(20));
                    return None;
                }
                _ => answer(status, &range, &bytes[start..])?,
            }
            continue;
        }
        let kind = format!("Content-Type: {TYPE}\r\n");
        if shared.asks_for_a_sign_in && has_none {
            answer("401 No", &format!("{kind}WWW-Authenticate: Basic realm=\"x\"\r\n"), b"{\"message\":\"sign in\"}")?;
            continue;
        }
        if !path.ends_with("/objects/batch") {
            // (git-lfs asks for locks as well)
            answer("404 Not Found", &kind, b"{\"message\":\"no\"}")?;
            continue;
        }
        if !shared.meanwhile.is_empty() {
            shared.meanwhile.remove(0)();
        }
        let one = |oid: &str| match shared.faults.get(oid) {
            Some(Fault::NotThere) => format!("{{\"oid\":\"{oid}\",\"error\":{{\"code\":404,\"message\":\"gone\"}}}}"),
            _ => format!(
                "{{\"oid\":\"{oid}\",\"size\":{},\"actions\":{{\"download\":{{\"href\":\"http://127.0.0.1:{port}/object/{oid}\"}}}}}}",
                shared.objects[oid].len()
            ),
        };
        let objects: Vec<String> = ids_of(&body).iter().map(|oid| one(oid)).collect();
        answer("200 OK", &kind, format!("{{\"transfer\":\"basic\",\"objects\":[{}]}}", objects.join(",")).as_bytes())?;
    }
}

/// The ids that a question names, sorted.
fn ids_of(body: &str) -> Vec<String> {
    let mut ids: Vec<String> = body.split("\"oid\":\"").skip(1).map(|rest| rest[..64].to_string()).collect();
    ids.sort();
    ids
}

fn big(seed: u8, length: usize) -> Vec<u8> {
    (0..length).map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed)).collect()
}

fn text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn uses_git_lfs(folder: &Path) {
    for (key, value) in
        [("clean", "git-lfs clean -- %f"), ("smudge", "git-lfs smudge -- %f"), ("process", "git-lfs filter-process")]
    {
        run(folder, &["config", &format!("filter.lfs.{key}"), value]);
    }
    run(folder, &["config", "filter.lfs.required", "true"]);
    // (git-lfs writes hooks that start Git as soon as its filter runs; this names a file, so there is no folder for them)
    let hooks = folder.join(".git").join("HEAD");
    run(folder, &["config", "core.hooksPath", &text(&hooks)]);
}

const NAMES: [&str; 3] = ["a.bin", "folder/b.bin", "folder/same.bin"];

struct Case {
    sandbox: Sandbox,
    seed: PathBuf,
    server: Server,
}

/// Every test here begins with this. A submodule is cloned from a folder, which Git and the engine allow only by the global
/// configuration.
fn sandbox(name: &str) -> Sandbox {
    common::begin_with("[protocol \"file\"]\n\tallow = always\n");
    Sandbox::new(name)
}

/// The server has the large files of `side`, two of which have one content; `main` has none.
fn case(name: &str) -> Case {
    let sandbox = sandbox(name);
    let version = common::command().args(["lfs", "version"]).output();
    assert!(version.is_ok_and(|out| out.status.success()), "git-lfs is needed on the PATH for these tests");
    let seed = sandbox.init("seed");
    uses_git_lfs(&seed);
    sandbox.write(&seed, ".gitattributes", "*.bin filter=lfs diff=lfs merge=lfs -text\n");
    sandbox.write(&seed, "0.txt", "main\n");
    sandbox.commit(&seed, "one");
    run(&seed, &["switch", "--quiet", "-c", "side"]);
    sandbox.write(&seed, "0.txt", "side\n");
    sandbox.write_bytes(&seed, NAMES[0], &big(1, 3_000_000));
    sandbox.write_bytes(&seed, NAMES[1], &big(2, 5_000));
    sandbox.write_bytes(&seed, NAMES[2], &big(2, 5_000));
    sandbox.commit(&seed, "two");
    let server = Server::new();
    for (name, bytes) in files(&seed.join(".git").join("lfs").join("objects")) {
        server.with(|shared| shared.objects.insert(name.rsplit('/').next().unwrap().to_string(), Arc::new(bytes)));
    }
    run(&seed, &["switch", "--quiet", "main"]);
    Case { sandbox, seed, server }
}

/// The files below `folder` (not `.git`) with their bytes.
fn files(folder: &Path) -> Vec<(String, Vec<u8>)> {
    fn walk(root: &Path, folder: &Path, found: &mut Vec<(String, Vec<u8>)>) {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if entry.file_name() == ".git" {
                continue;
            }
            if path.is_dir() {
                walk(root, &path, found);
            } else {
                let name = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
                found.push((name, std::fs::read(&path).unwrap()));
            }
        }
    }
    let mut found = Vec::new();
    walk(folder, folder, &mut found);
    found.sort();
    found
}

/// The bytes of the longest part that waits in `folder`. It is not read: Windows lets nobody read a file that the app has
/// locked, and the listing of a folder may show an old length there.
fn longest(folder: &Path) -> u64 {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    entries.filter_map(|entry| std::fs::metadata(entry.path()).ok()).map(|found| found.len()).max().unwrap_or(0)
}

/// Everything that an operation that stops leaves as it was: HEAD, the references, the index file, the files, and no lock.
#[derive(PartialEq, Debug)]
struct State(String, String, Vec<u8>, Vec<(String, Vec<u8>)>, Vec<String>);

impl Case {
    fn clone(&self, name: &str) -> PathBuf {
        let folder = self.sandbox.path(&[name]);
        run(self.seed.parent().unwrap(), &["clone", "--quiet", &text(&self.seed), &text(&folder)]);
        uses_git_lfs(&folder);
        run(&folder, &["remote", "set-url", "origin", &self.server.remote()]);
        folder
    }

    fn oid(&self, path: &str) -> String {
        let pointer = run(&self.seed, &["show", &format!("side:{path}")]);
        pointer.lines().nth(1).unwrap().trim_start_matches("oid sha256:").to_string()
    }
}

fn state(folder: &Path) -> State {
    let git = folder.join(".git");
    let locks =
        std::fs::read_dir(&git).unwrap().flatten().map(|entry| entry.file_name().to_string_lossy().into_owned());
    State(
        std::fs::read_to_string(git.join("HEAD")).unwrap(),
        run(folder, &["for-each-ref"]),
        std::fs::read(git.join("index")).unwrap(),
        files(folder),
        locks.filter(|name| name.ends_with(".lock")).collect(),
    )
}

fn stored(folder: &Path) -> Vec<(String, Vec<u8>)> {
    files(&folder.join(".git").join("lfs").join("objects"))
}

fn engine() -> Git {
    common::git_executable(); // the shared test environment (HOME, XDG_CONFIG_HOME) is in place first
    common::native([])
}

fn switch(git: &Git, folder: &Path) -> anyhow::Result<Vec<String>> {
    git.switch_noticing(&git.open(folder)?, "side", None, &Cancel::new())
}

/// The switch fails, says all of `names`, and changed nothing.
fn stops(git: &Git, folder: &Path, names: &[&str]) -> anyhow::Error {
    let before = state(folder);
    let error = switch(git, folder).expect_err("it can't be done");
    let said = format!("{error:#}");
    assert!(names.iter().all(|name| said.contains(name)), "{said}");
    assert_eq!(before, state(folder), "something changed: {said}");
    error
}

fn batches(asked: &[Asked]) -> Vec<&Asked> {
    asked.iter().filter(|asked| asked.path.ends_with("/objects/batch")).collect()
}

#[test]
fn a_switch_downloads_what_git_lfs_downloads() {
    let case = case("lfs_download");
    let (theirs, ours) = (case.clone("theirs"), case.clone("ours"));
    assert!(stored(&ours).is_empty(), "the premise");
    run(&theirs, &["switch", "--quiet", "side"]);
    let of_git_lfs = case.server.asked();
    let git = engine();
    // (what a stopped download left a week ago goes)
    let incomplete = ours.join(".git").join("lfs").join("incomplete");
    std::fs::create_dir_all(&incomplete).unwrap();
    let old = incomplete.join(format!("sgd-{}.part", "ab".repeat(32)));
    std::fs::write(&old, "old").unwrap();
    let file = std::fs::File::options().write(true).open(&old).unwrap();
    file.set_modified(SystemTime::now() - Duration::from_secs(8 * 24 * 60 * 60)).unwrap();
    drop(file);
    let seen = RefCell::new(Vec::new());
    let told = |progress: Progress| seen.borrow_mut().push(progress);
    git.switch_noticing(&git.open(&ours).unwrap(), "side", Some(&told), &Cancel::new()).unwrap();
    let asked = case.server.asked();
    assert_eq!(files(&ours), files(&theirs));
    assert_eq!(stored(&ours), stored(&theirs));
    assert_eq!(stored(&ours).len(), 2);
    assert_eq!(std::fs::read(ours.join(NAMES[0])).unwrap(), big(1, 3_000_000));
    assert_eq!(run(&ours, &["status", "--porcelain"]), "");
    assert_eq!(files(&ours.join(".git").join("lfs").join("incomplete")), []);
    // one question for both, in the words of git-lfs; each object once
    let questions = batches(&asked);
    assert_eq!(questions.len(), 1);
    let mut wanted = vec![case.oid(NAMES[0]), case.oid(NAMES[1])];
    wanted.sort();
    assert_eq!(ids_of(&questions[0].body), wanted);
    let theirs = batches(&of_git_lfs);
    for word in ["\"operation\":\"download\"", "\"hash_algo\":\"sha256\""] {
        assert!(questions[0].body.contains(word) && theirs[0].body.contains(word), "{word}: {}", questions[0].body);
    }
    assert!(questions[0].body.contains("refs/heads/side"), "{}", questions[0].body);
    assert_eq!(questions[0].path, theirs[0].path);
    assert_eq!(asked.iter().filter(|asked| asked.method == "GET").count(), 2);
    // the person was told, and could cancel
    let seen = seen.into_inner();
    let large: Vec<&Progress> = seen.iter().filter(|seen| seen.phase == Progress::LARGE_FILES).collect();
    assert!(!large.is_empty() && large.iter().all(|seen| seen.can_cancel && !seen.is_remote), "{seen:?}");
    assert!(git.cli_attempts().is_empty());

    // back and forth again: nothing is asked for a second time
    run(&ours, &["switch", "--quiet", "main"]);
    switch(&git, &ours).unwrap();
    assert!(case.server.asked().is_empty());
}

/// git-lfs stops when Git has changed files already; the engine before the first change. What arrived is not asked for again.
#[test]
fn a_file_that_the_server_has_not_got_stops_the_switch_before_the_first_change() {
    let case = case("lfs_download_missing");
    let (theirs, ours) = (case.clone("theirs"), case.clone("ours"));
    let lost = case.oid(NAMES[1]);
    case.server.with(|shared| shared.faults.insert(lost.clone(), Fault::NotThere));
    let output = common::command().current_dir(&theirs).args(["switch", "side"]).output().unwrap();
    assert!(!output.status.success());
    assert_eq!(std::fs::read_to_string(theirs.join("0.txt")).unwrap(), "side\n", "the premise: Git stops halfway");
    let git = engine();
    let host = format!("127.0.0.1:{}", case.server.port);
    stops(
        &git,
        &ours,
        &["Git LFS", "1 file", NAMES[1], &host, "does not have it", "Nothing was changed", "One file arrived"],
    );
    assert_eq!(stored(&ours).len(), 1);
    case.server.with(|shared| shared.faults.clear());
    case.server.asked();
    switch(&git, &ours).unwrap();
    assert_eq!(ids_of(&batches(&case.server.asked())[0].body), [lost]);
    assert_eq!(run(&ours, &["status", "--porcelain"]), "");
}

#[test]
fn another_content_than_the_pointer_names_is_not_taken() {
    let case = case("lfs_download_other");
    let ours = case.clone("ours");
    case.server.with(|shared| shared.faults.insert(case.oid(NAMES[0]), Fault::Other));
    let git = engine();
    stops(&git, &ours, &[NAMES[0], "Nothing was changed"]);
    assert_eq!(stored(&ours).len(), 1);
    assert_eq!(files(&ours.join(".git").join("lfs").join("incomplete")), [], "nothing to go on from");
}

/// The Cancel comes while half of the file is there. The next switch goes on from there.
#[test]
fn a_cancel_halfway_changes_nothing_and_the_next_switch_goes_on() {
    let case = case("lfs_download_cancel");
    let ours = case.clone("ours");
    let long = case.oid(NAMES[0]);
    case.server.with(|shared| shared.faults.insert(long.clone(), Fault::Stalls));
    let git = engine();
    let location = git.open(&ours).unwrap();
    let before = state(&ours);
    let cancel = Cancel::new();
    let incomplete = ours.join(".git").join("lfs").join("incomplete");
    let (theirs, watched) = (cancel.clone(), incomplete.clone());
    let watcher = std::thread::spawn(move || {
        let begun = Instant::now();
        while longest(&watched) < 1_000_000 && begun.elapsed() < Duration::from_secs(15) {
            std::thread::sleep(Duration::from_millis(20));
        }
        theirs.cancel();
        Instant::now()
    });
    let error = git.switch_noticing(&location, "side", None, &cancel).expect_err("cancelled");
    let ended = watcher.join().unwrap().elapsed();
    assert!(sgd_core::is_cancelled(&error), "{error:#}");
    assert!(ended < Duration::from_secs(5), "{ended:?}");
    assert_eq!(before, state(&ours));
    let have = longest(&incomplete);
    assert!(have >= 1_000_000, "{have}");
    assert!(!stored(&ours).iter().any(|(name, _)| name.ends_with(&long)));
    case.server.with(|shared| shared.faults.clear());
    case.server.asked();
    switch(&git, &ours).unwrap();
    let asked = case.server.asked();
    let again = asked.iter().find(|asked| asked.path.ends_with(&long)).unwrap();
    // (at once and from there: nobody holds the part any more)
    assert!(again.headers.get("range").is_some_and(|range| range.starts_with(&format!("bytes={have}-"))), "{again:?}");
    assert_eq!(std::fs::read(ours.join(NAMES[0])).unwrap(), big(1, 3_000_000));
    assert_eq!(run(&ours, &["status", "--porcelain"]), "");
}

#[test]
fn a_switch_that_is_refused_anyway_asks_for_nothing() {
    let case = case("lfs_download_refused");
    let ours = case.clone("ours");
    let git = engine();
    // a changed file in the way
    std::fs::write(ours.join("0.txt"), "mine\n").unwrap();
    stops(&git, &ours, &["0.txt"]);
    run(&ours, &["restore", "0.txt"]);
    // no room for the files
    let before = state(&ours);
    sgd_core::native_write::set_failpoint(Some(Box::new(|name| (name == "lfs:space").then_some(false))));
    let error = switch(&git, &ours).map(|_| ());
    sgd_core::native_write::set_failpoint(None);
    let said = format!("{:#}", error.expect_err("no room"));
    assert!(said.contains("disk is too full"), "{said}");
    assert_eq!(before, state(&ours));
    // a way of git-lfs that is not followed
    run(&ours, &["config", "lfs.standalonetransferagent", "my-agent"]);
    stops(&git, &ours, &["lfs.standalonetransferagent"]);
    run(&ours, &["config", "--unset", "lfs.standalonetransferagent"]);
    // pointers are wanted
    let pointers = common::native([("GIT_LFS_SKIP_SMUDGE".to_string(), "1".to_string())]);
    switch(&pointers, &ours).unwrap();
    assert!(case.server.asked().is_empty());
}

#[test]
fn a_sign_in_is_asked_for_with_nothing_changed() {
    let case = case("lfs_download_sign_in");
    let ours = case.clone("ours");
    case.server.with(|shared| shared.asks_for_a_sign_in = true);
    let git = engine();
    let error = stops(&git, &ours, &[]);
    let asks = sgd_core::needs_sign_in(&error).expect("the dialog's own error");
    assert_eq!(asks.host, format!("127.0.0.1:{}", case.server.port));
    git.set_session_credential(&asks.url, "ann", "not-a-real-password");
    switch(&git, &ours).unwrap();
    assert_eq!(run(&ours, &["status", "--porcelain"]), "");
    let asked = case.server.asked();
    assert!(asked.iter().any(|asked| asked.headers.get("authorization").map(String::as_str) == Some(PAIR)));
}

/// The server asks for a sign-in at the addresses of the contents too, and its answers do not give one for there.
#[test]
fn a_content_is_asked_for_with_the_sign_in_where_git_lfs_sends_it_along() {
    let case = case("lfs_download_signed_in");
    let (theirs, ours) = (case.clone("theirs"), case.clone("ours"));
    case.server.with(|shared| (shared.asks_for_a_sign_in, shared.contents_ask_for_a_sign_in) = (true, true));
    let signed_in = || {
        let asked = case.server.asked().into_iter();
        let with_it = asked.filter(|asked| asked.headers.get("authorization").map(String::as_str) == Some(PAIR));
        let mut paths: Vec<String> = with_it.map(|asked| asked.path).filter(|path| path.contains("/object/")).collect();
        paths.sort();
        paths
    };
    let helper = "credential.helper=!f() { echo username=ann; echo password=not-a-real-password; }; f";
    run(&theirs, &["-c", helper, "switch", "--quiet", "side"]);
    let of_git_lfs = signed_in();
    let git = engine();
    git.set_session_credential(&case.server.remote(), "ann", "not-a-real-password");
    switch(&git, &ours).unwrap_or_else(|error| panic!("{error:#}"));
    assert_eq!(signed_in(), of_git_lfs);
    assert_eq!(of_git_lfs.len(), 2, "the premise");
    assert_eq!(files(&ours), files(&theirs));
}

/// The question needs no sign-in, and the address of the content asks for one. (git-lfs 3.8.1 signs in there.)
#[test]
fn a_server_that_asks_for_a_sign_in_only_at_the_content_is_named_with_nothing_changed() {
    let case = case("lfs_download_asks_there");
    let ours = case.clone("ours");
    case.server.with(|shared| shared.contents_ask_for_a_sign_in = true);
    let git = engine();
    git.set_session_credential(&case.server.remote(), "ann", "not-a-real-password");
    let there = "asks for a sign-in at the address of the content itself";
    let error = stops(&git, &ours, &["HTTP 401", there, "at the question for the large files", "Nothing was changed"]);
    assert!(sgd_core::needs_sign_in(&error).is_none(), "{error:#}");
    assert!(stored(&ours).is_empty());
}

#[test]
fn a_person_who_goes_on_without_a_file_gets_its_pointer_and_a_notice() {
    let case = case("lfs_download_skip");
    let ours = case.clone("ours");
    case.server.with(|shared| shared.faults.insert(case.oid(NAMES[0]), Fault::NotThere));
    run(&ours, &["config", "lfs.skipdownloaderrors", "true"]);
    let git = engine();
    let notices = switch(&git, &ours).unwrap().join("\n");
    assert!(notices.contains(NAMES[0]) && !notices.contains(NAMES[1]), "{notices}");
    let pointer = run(&case.seed, &["show", "side:a.bin"]).into_bytes();
    assert_eq!(std::fs::read(ours.join(NAMES[0])).unwrap(), pointer);
    assert_eq!(std::fs::read(ours.join(NAMES[1])).unwrap(), big(2, 5_000));
    assert_eq!(run(&ours, &["status", "--porcelain"]), "");
}

/// Something else has the name of the object: the server's replaces it, and without a remote the damage is said.
#[test]
fn a_damaged_object_is_downloaded_again() {
    let case = case("lfs_download_damaged");
    let ours = case.clone("ours");
    let git = engine();
    let oid = case.oid(NAMES[0]);
    let object = ours.join(".git").join("lfs").join("objects").join(&oid[..2]).join(&oid[2..4]).join(&oid);
    std::fs::create_dir_all(object.parent().unwrap()).unwrap();
    std::fs::write(&object, big(9, 3_000_000)).unwrap();
    run(&ours, &["config", "--unset", "remote.origin.url"]);
    stops(&git, &ours, &[NAMES[0], "damaged", "no remote"]);
    run(&ours, &["config", "remote.origin.url", &case.server.remote()]);
    switch(&git, &ours).unwrap();
    assert_eq!(std::fs::read(&object).unwrap(), big(1, 3_000_000));
    assert_eq!(run(&ours, &["status", "--porcelain"]), "");
}

/// What arrived was checked on its way. The switch begins again after the download and doesn't read it a second time before
/// it writes; the content is checked again while it is written.
#[test]
fn what_arrived_is_not_read_again_before_it_is_written() {
    let case = case("lfs_download_once");
    let clone = case.clone("clone");
    let reads = std::rc::Rc::new(std::cell::Cell::new(0));
    let seen = reads.clone();
    sgd_core::native_write::set_failpoint(Some(Box::new(move |step| {
        seen.set(seen.get() + usize::from(step == "lfs:read"));
        None
    })));
    let switched = switch(&engine(), &clone);
    sgd_core::native_write::set_failpoint(None);
    switched.unwrap();
    assert_eq!(reads.get(), 0);
    assert_eq!(run(&clone, &["status", "--porcelain"]), "");
}

/// Another program changes an object between the check and the writing. No file gets the wrong content: the switch stops
/// halfway and says so. The next one downloads the object again and finishes; or the person takes back what was written.
#[test]
fn an_object_that_changes_after_its_check_stops_the_switch_halfway() {
    let case = case("lfs_download_changed");
    let whole = case.clone("whole");
    switch(&engine(), &whole).unwrap();
    for (name, removed, goes_on) in [("on", false, true), ("back", false, false), ("gone", true, true)] {
        let clone = case.clone(name);
        let before = state(&clone);
        let oid = case.oid("a.bin");
        let object = clone.join(".git/lfs/objects").join(&oid[..2]).join(&oid[2..4]).join(&oid);
        let bad = object.clone();
        sgd_core::native_write::set_failpoint(Some(Box::new(move |step| {
            if step == "worktree:create:a.bin" {
                if removed {
                    std::fs::remove_file(&bad).unwrap()
                } else {
                    std::fs::write(&bad, big(9, 3_000_000)).unwrap()
                }
            }
            None
        })));
        let switched = switch(&engine(), &clone);
        sgd_core::native_write::set_failpoint(None);
        let said = format!("{:#}", switched.expect_err("the object is another one"));
        let names = ["stopped halfway", "the content of a.bin in .git/lfs was changed", "switch again"];
        assert!(names.iter().all(|name| said.contains(name)), "{said}");
        assert!(!clone.join("a.bin").exists(), "{name}");
        assert_eq!(std::fs::read(clone.join("0.txt")).unwrap(), b"side\n", "the premise");
        let now = files(&clone);
        assert!(now.iter().all(|file| files(&whole).contains(file)), "a file that is of neither branch: {name}");
        let State(head, references, index, _, locks) = state(&clone);
        assert_eq!((&head, &references, &index, &locks), (&before.0, &before.1, &before.2, &before.4), "{name}");
        if goes_on {
            switch(&engine(), &clone).unwrap();
            assert_eq!(files(&clone), files(&whole), "{name}");
            assert_eq!(run(&clone, &["branch", "--show-current"]).trim(), "side");
            assert_eq!(stored(&clone), stored(&whole), "{name}");
        } else {
            run(&clone, &["restore", "."]);
            run(&clone, &["clean", "--quiet", "-fd"]);
            assert_eq!(files(&clone), before.3);
        }
        assert_eq!(run(&clone, &["status", "--porcelain"]), "", "{name}");
    }
}

/// Before the person's changes go into a stash: what the switch needs is downloaded with them in place, and the switch that
/// comes after the stash asks nobody.
#[test]
fn what_a_switch_needs_can_be_downloaded_before_the_changes_are_stashed() {
    let case = case("lfs_download_ahead");
    let ours = case.clone("ours");
    let git = engine();
    let location = git.open(&ours).unwrap();
    let bring = |branch: &str| git.bring_large_files_for_switch(&location, branch, None, &Cancel::new());
    // in the way of the switch: a changed file, a staged one, and one that Git does not know
    std::fs::write(ours.join("0.txt"), "mine\n").unwrap();
    case.sandbox.write(&ours, "staged.txt", "staged\n");
    run(&ours, &["add", "staged.txt"]);
    case.sandbox.write(&ours, NAMES[0], "not a large file\n");
    stops(&git, &ours, &["0.txt"]);
    let before = state(&ours);

    // what can't be had is said before anything is stashed
    case.server.with(|shared| shared.faults.insert(case.oid(NAMES[1]), Fault::NotThere));
    let said = format!("{:#}", bring("side").expect_err("the server does not have it"));
    assert!(said.contains(NAMES[1]) && said.contains("Nothing was changed"), "{said}");
    assert_eq!(before, state(&ours));
    let cancelled = Cancel::new();
    cancelled.cancel();
    let error = git.bring_large_files_for_switch(&location, "side", None, &cancelled).expect_err("cancelled");
    assert!(sgd_core::is_cancelled(&error), "{error:#}");
    sgd_core::native_write::set_failpoint(Some(Box::new(|name| (name == "lfs:space").then_some(false))));
    let error = bring("side").map(|_| ());
    sgd_core::native_write::set_failpoint(None);
    assert!(format!("{:#}", error.expect_err("no room")).contains("disk is too full"));
    assert!(bring("no-such-branch").is_err());

    case.server.with(|shared| shared.faults.clear());
    assert!(bring("side").unwrap());
    assert_eq!((stored(&ours).len(), &before), (2, &state(&ours)));
    case.server.asked();
    assert!(!bring("side").unwrap() && !bring("main").unwrap());
    assert_eq!(before, state(&ours));

    run(&ours, &["stash", "push", "--quiet", "--include-untracked"]);
    switch(&git, &ours).unwrap();
    assert!(case.server.asked().is_empty());
    assert_eq!(std::fs::read(ours.join(NAMES[0])).unwrap(), big(1, 3_000_000));
    assert_eq!(run(&ours, &["status", "--porcelain"]), "");
}

/// The rules of the branch that is switched to say which file is a large one, and the person may want pointers.
#[test]
fn before_a_switch_only_large_files_are_downloaded_and_only_where_they_are_wanted() {
    let case = case("lfs_download_ahead_rules");
    let ours = case.clone("ours");
    let pointers = common::native([("GIT_LFS_SKIP_SMUDGE".to_string(), "1".to_string())]);
    let location = pointers.open(&ours).unwrap();
    assert!(!pointers.bring_large_files_for_switch(&location, "side", None, &Cancel::new()).unwrap());
    // on `plain` the same pointers are texts like any other
    run_with(&[("GIT_LFS_SKIP_SMUDGE", "1")], &ours, &["switch", "--quiet", "side"]);
    run(&ours, &["switch", "--quiet", "-c", "plain"]);
    case.sandbox.write(&ours, ".gitattributes", "a.bin filter=lfs -text\n");
    run(&ours, &["add", ".gitattributes"]);
    run(&ours, &["commit", "--quiet", "-m", "one large file"]);
    run_with(&[("GIT_LFS_SKIP_SMUDGE", "1")], &ours, &["switch", "--quiet", "--discard-changes", "main"]);
    let git = engine();
    case.server.asked();
    assert!(git.bring_large_files_for_switch(&location, "plain", None, &Cancel::new()).unwrap());
    assert_eq!(ids_of(&batches(&case.server.asked())[0].body), [case.oid(NAMES[0])]);
}

/// The `.lfsconfig` of the commit that is switched to counts, and the remote of its branch.
#[test]
fn the_server_is_the_one_of_the_commit_that_is_switched_to() {
    let case = case("lfs_download_where");
    let ours = case.clone("ours");
    let other = Server::new();
    other.with(|shared| shared.objects = case.server.with(|shared| shared.objects.clone()));
    let git = engine();
    run(&ours, &["remote", "add", "up", &other.remote()]);
    run(&ours, &["branch", "--quiet", "side", "origin/side"]);
    run(&ours, &["config", "branch.side.remote", "up"]);
    switch(&git, &ours).unwrap();
    assert!(case.server.asked().is_empty() && batches(&other.asked()).len() == 1);

    // the branch's remote has no address, or it has none: the next choice counts
    for of_the_branch in [Some("lost"), None] {
        let ours = case.clone(if of_the_branch.is_some() { "lost" } else { "none" });
        run(&ours, &["branch", "--quiet", "--no-track", "side", "origin/side"]);
        if let Some(remote) = of_the_branch {
            run(&ours, &["config", "branch.side.remote", remote]);
            run(&ours, &["config", &format!("remote.{remote}.fetch"), "+refs/heads/*:refs/remotes/lost/*"]);
        }
        switch(&git, &ours).unwrap();
        assert!(batches(&case.server.asked()).len() == 1 && other.asked().is_empty(), "{of_the_branch:?}");
    }

    let ours = case.clone("second");
    let elsewhere = format!("http://127.0.0.1:{}/large", other.port);
    run_with(&[("GIT_LFS_SKIP_SMUDGE", "1")], &ours, &["switch", "--quiet", "side"]);
    case.sandbox.write(&ours, ".lfsconfig", &format!("[lfs]\n\turl = {elsewhere}\n"));
    case.sandbox.commit(&ours, "large files elsewhere");
    run(&ours, &["switch", "--quiet", "main"]);
    assert!(!ours.join(".lfsconfig").exists());
    switch(&git, &ours).unwrap();
    assert!(case.server.asked().is_empty());
    assert_eq!(batches(&other.asked())[0].path, "/large/objects/batch");

    // that server wants a sign-in: the question says that it is the repository that asks, and for which server
    run(&ours, &["switch", "--quiet", "main"]);
    std::fs::remove_dir_all(ours.join(".git").join("lfs").join("objects")).unwrap();
    other.with(|shared| shared.asks_for_a_sign_in = true);
    let error = stops(&git, &ours, &[".lfsconfig", &format!("127.0.0.1:{}", other.port), "only if you trust"]);
    let asks = sgd_core::needs_sign_in(&error).unwrap();
    assert_eq!(asks.large_files, Some(sgd_core::LargeFiles::AskedByTheRepository));
    assert_eq!(asks.url, format!("http://127.0.0.1:{}", other.port), "the server, and no path");
    // (a server of the person's own choice is no stranger's)
    run(&ours, &["config", "lfs.url", &elsewhere]);
    let own = stops(&git, &ours, &[]);
    assert_eq!(sgd_core::needs_sign_in(&own).unwrap().large_files, Some(sgd_core::LargeFiles::Expected));
    run(&ours, &["config", "--unset", "lfs.url"]);
    // the answer to the question is found again
    git.set_session_credential(&asks.url, "ann", "not-a-real-password");
    switch(&git, &ours).unwrap();
    assert_eq!(run(&ours, &["status", "--porcelain"]), "");
}

/// The remote of the branch is asked for when something is missing, and only then: one that can't be used stops the switch or
/// the merge before the first change, in the same words as before, while nothing stands in the way of a branch whose large files
/// are here. (Git asks for no remote then. It has switched when it says that the value is missing.)
#[test]
fn the_remote_of_the_branch_is_asked_only_for_files_that_are_missing() {
    const NONE: &[u8] = b"[branch \"side\"]\n\tremote\n";
    const NO_TEXT: &[u8] = b"[branch \"side\"]\n\tremote = \xff\n";
    let case = case("lfs_download_remote");
    let git = engine();
    let rows = [
        (NONE, "fatal: missing value for 'branch.side.remote'. Nothing was sent. Correct it, or remove it."),
        (NO_TEXT, "The value of branch.side.remote can't be read: it is not UTF-8 text. Nothing was sent."),
    ];
    for (at, (setting, words)) in rows.into_iter().enumerate() {
        let ours = case.clone(&format!("ours-{at}"));
        run(&ours, &["branch", "--quiet", "--no-track", "side", "origin/side"]);
        let config = ours.join(".git").join("config");
        let plain = std::fs::read(&config).unwrap();
        let spoil = || std::fs::write(&config, [plain.as_slice(), setting].concat()).unwrap();
        let mend = || std::fs::write(&config, &plain).unwrap();
        for merges in [false, true] {
            spoil();
            let before = (state_of_head(&ours), files(&ours));
            let error = if merges { merge(&git, &ours) } else { switch(&git, &ours).map(drop) }.unwrap_err();
            assert!(format!("{error:#}").contains(words), "{merges}: {error:#}");
            assert_eq!((state_of_head(&ours), files(&ours)), before, "{merges}: {words}");
            assert!(case.server.asked().is_empty(), "{merges}");
            mend();
        }
        // (now all contents are here)
        switch(&git, &ours).unwrap();
        run(&ours, &["switch", "--quiet", "main"]);
        case.server.asked();
        let theirs = case.clone(&format!("theirs-{at}"));
        run(&theirs, &["switch", "--quiet", "side"]);
        let of_git = files(&theirs);
        run(&theirs, &["switch", "--quiet", "main"]);
        case.server.asked();
        for merges in [false, true] {
            spoil();
            if merges { merge(&git, &ours) } else { switch(&git, &ours).map(drop) }.unwrap();
            assert!(case.server.asked().is_empty(), "{merges}: nothing was missing");
            mend();
            assert_eq!(files(&ours), of_git, "{merges}: {words}");
            assert_eq!(state_of_head(&ours).0.contains("side"), !merges);
            run(&ours, &["status"]);
            run(&ours, &["diff", "--quiet", "HEAD"]);
            run(&ours, &["switch", "--quiet", "main"]);
        }
    }
}

fn state_of_head(folder: &Path) -> (String, Vec<u8>) {
    let git = folder.join(".git");
    (std::fs::read_to_string(git.join("HEAD")).unwrap(), std::fs::read(git.join("index")).unwrap())
}

/// Another program moves the branch while the files of its old commit are downloaded. The switch looks at everything anew:
/// it goes to the new commit, whose file is downloaded as well. When that goes on, it ends, with nothing changed.
#[test]
fn a_branch_that_moves_during_the_download_is_looked_at_again_and_not_for_ever() {
    let case = case("lfs_download_moves");
    let mut later = Vec::new();
    run(&case.seed, &["switch", "--quiet", "side"]);
    for number in 1..=3 {
        case.sandbox.write_bytes(&case.seed, "c.bin", &big(10 + number, 4_000));
        case.sandbox.commit(&case.seed, "later");
        run(&case.seed, &["branch", &format!("later{number}")]);
        later.push(run(&case.seed, &["rev-parse", "HEAD"]).trim().to_string());
    }
    run(&case.seed, &["reset", "--quiet", "--hard", "HEAD~3"]);
    run(&case.seed, &["switch", "--quiet", "main"]);
    for (name, bytes) in stored(&case.seed) {
        case.server.with(|shared| {
            shared.objects.insert(name.rsplit('/').next().unwrap().to_string(), Arc::new(bytes));
        });
    }
    let git = engine();
    for (moves, goes) in [(1, true), (3, false)] {
        let ours = case.clone(&format!("moves{moves}"));
        run(&ours, &["branch", "--quiet", "side", "origin/side"]);
        case.server.with(|shared| {
            for commit in &later[..moves] {
                let (folder, commit) = (ours.clone(), commit.clone());
                let moved = move || drop(run(&folder, &["update-ref", "refs/heads/side", &commit]));
                shared.meanwhile.push(Box::new(moved));
            }
        });
        let before = files(&ours);
        let answer = switch(&git, &ours);
        assert_eq!(batches(&case.server.asked()).len(), 2);
        if goes {
            answer.unwrap();
            assert_eq!(run(&ours, &["rev-parse", "HEAD"]).trim(), later[0]);
            assert_eq!(std::fs::read(ours.join("c.bin")).unwrap(), big(11, 4_000));
            assert_eq!(run(&ours, &["status", "--porcelain"]), "");
        } else {
            let said = format!("{:#}", answer.expect_err("two downloads are enough"));
            assert!(said.contains("c.bin") && said.contains("Nothing was changed"), "{said}");
            assert_eq!(before, files(&ours));
            assert_eq!(run(&ours, &["branch", "--show-current"]).trim(), "main");
        }
        case.server.with(|shared| shared.meanwhile.clear());
    }
}

/// Between the first look and the second, while the large files come, one thing changes at a time. The second look sees each.
#[test]
fn what_changes_during_the_download_is_seen_by_the_second_look() {
    type Change = fn(&Path, &str);
    let case = case("lfs_download_second_look");
    let git = engine();
    let main = run(&case.seed, &["rev-parse", "main"]).trim().to_string();
    let pointer = run(&case.seed, &["show", "side:a.bin"]).into_bytes();
    let file: Change = |folder, _| std::fs::write(folder.join("0.txt"), "mine\n").unwrap();
    let new_file: Change = |folder, _| std::fs::write(folder.join(NAMES[0]), "mine\n").unwrap();
    let index: Change = |folder, _| {
        std::fs::write(folder.join("0.txt"), "staged\n").unwrap();
        run(folder, &["add", "0.txt"]);
        std::fs::write(folder.join("0.txt"), "main\n").unwrap();
    };
    let rules: Change = |folder, _| {
        std::fs::write(folder.join(".gitattributes"), "*.bin -filter -text\n").unwrap();
        run(folder, &["add", ".gitattributes"]);
    };
    let branch: Change = |folder, main| drop(run(folder, &["update-ref", "refs/heads/side", main]));
    let changes = [
        ("file", file, Some("0.txt")),
        ("new-file", new_file, Some(NAMES[0])),
        ("index", index, Some("0.txt")),
        ("rules", rules, None),
        ("branch", branch, None),
    ];
    // (in a sparse checkout the list comes from another proof, the one under the locks)
    for ((name, change, refused), is_sparse) in changes.iter().flat_map(|change| [(*change, false), (*change, true)]) {
        let ours = if is_sparse { sparse(&case, &format!("sparse-{name}"), &[]) } else { case.clone(name) };
        run(&ours, &["branch", "--quiet", "side", "origin/side"]);
        let (folder, commit) = (ours.clone(), main.clone());
        let seen = Arc::new(Mutex::new(None));
        let told = seen.clone();
        let changes = move || {
            change(&folder, &commit);
            *told.lock().unwrap() = Some(state(&folder));
        };
        case.server.with(|shared| shared.meanwhile.push(Box::new(changes)));
        let answer = switch(&git, &ours);
        let then = seen.lock().unwrap().take().expect("the change was made during the download");
        match refused {
            Some(path) => {
                let said = format!("{:#}", answer.expect_err(name));
                assert!(said.contains(path), "{name}: {said}");
                assert_eq!(then, state(&ours), "{name}");
            }
            None => {
                answer.unwrap_or_else(|error| panic!("{name}: {error:#}"));
                assert_eq!(run(&ours, &["branch", "--show-current"]).trim(), "side");
            }
        }
        match name {
            // (the file is no large one any more)
            "rules" => assert_eq!(std::fs::read(ours.join(NAMES[0])).unwrap(), pointer),
            "branch" => {
                assert_eq!(run(&ours, &["rev-parse", "HEAD"]).trim(), main);
                assert!(!ours.join(NAMES[0]).exists());
                assert_eq!(run(&ours, &["status", "--porcelain"]), "");
            }
            _ => {}
        }
    }
}

/// A clone whose `main` is behind: the pull brings the large files of `side`. The commits come from the folder of `seed`, the
/// large files from the server.
fn behind(case: &Case, name: &str) -> PathBuf {
    let folder = case.clone(name);
    run(&folder, &["remote", "set-url", "origin", &text(&case.seed)]);
    run(&folder, &["config", "lfs.url", &format!("{}/info/lfs", case.server.remote())]);
    run(&case.seed, &["merge", "--quiet", "--ff-only", "side"]);
    folder
}

fn pull(git: &Git, folder: &Path) -> anyhow::Result<()> {
    git.pull_with_progress(&git.open(folder)?, None, &Cancel::new(), None)
}

/// The pull stops, says all of `names`, and only the fetch was done: the branch, the index and the files are as before.
fn pull_stops(git: &Git, folder: &Path, names: &[&str]) -> anyhow::Error {
    let (State(head, _, index, files, _), at) = (state(folder), run(folder, &["rev-parse", "main"]));
    let error = pull(git, folder).expect_err("it can't be done");
    let said = format!("{error:#}");
    assert!(names.iter().all(|name| said.contains(name)), "{said}");
    assert!(!said.to_lowercase().contains("nothing was changed"), "{said}");
    let State(head_now, _, index_now, files_now, locks) = state(folder);
    assert_eq!(
        (head, index, files, at),
        (head_now, index_now, files_now, run(folder, &["rev-parse", "main"])),
        "{said}"
    );
    assert!(locks.is_empty() && !folder.join(".git").join("ORIG_HEAD").exists(), "{locks:?}");
    assert_eq!(
        run(folder, &["rev-parse", "origin/main"]),
        run(folder, &["rev-parse", "origin/side"]),
        "it was fetched"
    );
    error
}

#[test]
fn a_pull_downloads_the_large_files_and_fetches_once() {
    let case = case("lfs_download_pull");
    let ours = behind(&case, "ours");
    let old = run(&ours, &["rev-parse", "HEAD"]);
    let git = engine();
    let fetches = std::rc::Rc::new(std::cell::Cell::new(0));
    let counted = fetches.clone();
    sgd_core::native_write::set_failpoint(Some(Box::new(move |name| {
        counted.set(counted.get() + u32::from(name == "fetch:locked"));
        None
    })));
    let pulled = pull(&git, &ours);
    sgd_core::native_write::set_failpoint(None);
    pulled.unwrap();
    assert_eq!(fetches.get(), 1);
    assert_eq!(files(&ours), files(&case.seed));
    assert_eq!(run(&ours, &["rev-parse", "HEAD"]), run(&case.seed, &["rev-parse", "main"]));
    assert_eq!(run(&ours, &["rev-parse", "ORIG_HEAD"]), old);
    assert_eq!(run(&ours, &["status", "--porcelain"]), "");
    let asked = case.server.asked();
    assert_eq!(batches(&asked).len(), 1);
    assert!(batches(&asked)[0].body.contains("refs/heads/main"));
    assert!(git.cli_attempts().is_empty());
}

/// The message says that the commits are here and the branch has not moved. The next pull goes on.
#[test]
fn a_pull_without_its_large_files_stops_after_the_fetch() {
    let case = case("lfs_download_pull_missing");
    let ours = behind(&case, "ours");
    let git = engine();
    case.server.with(|shared| shared.faults.insert(case.oid(NAMES[1]), Fault::NotThere));
    pull_stops(&git, &ours, &[NAMES[1], "commits were fetched", "your branch are unchanged", "One file arrived"]);
    case.server.with(|shared| (shared.faults.clear(), shared.asks_for_a_sign_in = true));
    let error = pull_stops(&git, &ours, &[]);
    let asks = sgd_core::needs_sign_in(&error).expect("the dialog's own error");
    git.set_session_credential(&asks.url, "ann", "not-a-real-password");
    // (nobody to ask)
    run(&ours, &["config", "lfs.url", "ftp://made-up.invalid/x"]);
    pull_stops(&git, &ours, &["lfs.url", NAMES[1], "commits were fetched"]);
    run(&ours, &["config", "lfs.url", &format!("{}/info/lfs", case.server.remote())]);
    pull(&git, &ours).unwrap();
    assert_eq!(files(&ours), files(&case.seed));
    assert_eq!(run(&ours, &["status", "--porcelain"]), "");
}

#[test]
fn a_cancel_in_the_download_of_a_pull_moves_nothing() {
    let case = case("lfs_download_pull_cancel");
    let ours = behind(&case, "ours");
    let git = engine();
    let long = case.oid(NAMES[0]);
    case.server.with(|shared| shared.faults.insert(long.clone(), Fault::Stalls));
    let before = state(&ours);
    let cancel = Cancel::new();
    let stop = cancel.clone();
    // (as soon as something of it has arrived)
    let told = move |progress: Progress| {
        if progress.phase == Progress::LARGE_FILES && progress.percent.is_some_and(|percent| percent > 0) {
            stop.cancel();
        }
    };
    let error = git.pull_with_progress(&git.open(&ours).unwrap(), Some(&told), &cancel, None).expect_err("cancelled");
    assert!(sgd_core::is_cancelled(&error), "{error:#}");
    let after = state(&ours);
    assert_eq!((&before.0, &before.2, &before.3, &before.4), (&after.0, &after.2, &after.3, &after.4));
    case.server.with(|shared| shared.faults.clear());
    case.server.asked();
    pull(&git, &ours).unwrap();
    let asked = case.server.asked();
    assert!(asked.iter().find(|asked| asked.path.ends_with(&long)).unwrap().headers.contains_key("range"));
    assert_eq!(files(&ours), files(&case.seed));
}

/// Somebody commits while the large files come: the pull does not go on from a branch that is another now, and says so.
#[test]
fn a_branch_that_moves_during_the_download_of_a_pull_is_left_alone() {
    let case = case("lfs_download_pull_moved");
    let ours = behind(&case, "ours");
    let git = engine();
    let folder = ours.clone();
    let commits = move || {
        std::fs::write(folder.join("0.txt"), "mine\n").unwrap();
        run(&folder, &["commit", "--quiet", "-am", "meanwhile"]);
    };
    case.server.with(|shared| shared.meanwhile.push(Box::new(commits)));
    let error = pull(&git, &ours).expect_err("moved");
    let said = format!("{error:#}");
    assert!(said.contains("moved") && said.contains("commits were fetched"), "{said}");
    assert_eq!(run(&ours, &["log", "-1", "--format=%s"]).trim(), "meanwhile");
    assert_eq!(std::fs::read_to_string(ours.join("0.txt")).unwrap(), "mine\n");
    assert_eq!(run(&ours, &["status", "--porcelain"]), "");
}

/// `case` with a sparse checkout in its clone, which holds the files of the top folder and those of `inside`.
fn sparse(case: &Case, name: &str, inside: &[&str]) -> PathBuf {
    let clone = case.clone(name);
    run(&clone, &["sparse-checkout", "init", "--cone"]);
    run(&clone, &[&["sparse-checkout", "set"], inside].concat());
    clone
}

/// The objects that the server was asked for: in a batch, and by their own addresses.
fn wanted(case: &Case) -> (Vec<String>, Vec<String>) {
    let asked = case.server.asked();
    let mut ids: Vec<String> = batches(&asked).iter().flat_map(|asked| ids_of(&asked.body)).collect();
    ids.sort();
    let mut got: Vec<String> =
        asked.iter().filter_map(|asked| asked.path.strip_prefix("/object/").map(String::from)).collect();
    got.sort();
    (ids, got)
}

/// A large file outside the patterns is neither asked for nor downloaded: not by the switch, not before the changes are
/// stashed, and not by a pull. As with git-lfs. The files of the patterns that are set anew come with the next switch.
#[test]
fn a_sparse_checkout_downloads_only_the_large_files_inside() {
    let case = case("lfs_download_sparse");
    let (inside, outside) = (case.oid("a.bin"), case.oid("folder/b.bin"));
    let one = || (vec![inside.clone()], vec![inside.clone()]);
    let theirs = sparse(&case, "theirs", &[]);
    case.server.asked();
    run(&theirs, &["switch", "--quiet", "side"]);
    assert_eq!(wanted(&case), one(), "git-lfs");

    let ours = sparse(&case, "ours", &[]);
    switch(&engine(), &ours).unwrap();
    assert_eq!(wanted(&case), one());
    assert_eq!((files(&ours), stored(&ours)), (files(&theirs), stored(&theirs)));
    assert_eq!(run(&ours, &["status", "--porcelain"]), "");
    assert_eq!(run(&ours, &["ls-files", "-t"]), run(&theirs, &["ls-files", "-t"]));

    // before a stash, and the switch after it needs nothing more
    let ahead = sparse(&case, "ahead", &[]);
    let git = engine();
    let bring = || git.bring_large_files_for_switch(&git.open(&ahead).unwrap(), "side", None, &Cancel::new()).unwrap();
    assert!(bring());
    assert_eq!(wanted(&case), one());
    assert!(!bring());
    switch(&git, &ahead).unwrap();
    assert_eq!(wanted(&case), (Vec::new(), Vec::new()));
    assert_eq!(files(&ahead), files(&theirs));

    // the folder comes inside; the branch is the same (Git reads the patterns anew then)
    for folder in [&theirs, &ours] {
        std::fs::write(folder.join(".git/info/sparse-checkout"), "/*\n!/*/\n/folder/\n").unwrap();
    }
    switch(&engine(), &ours).unwrap();
    assert_eq!(wanted(&case), (vec![outside.clone()], vec![outside]));
    run(&theirs, &["sparse-checkout", "reapply"]);
    assert_eq!(files(&ours), files(&theirs));
    assert_eq!(run(&ours, &["status", "--porcelain"]), "");
}

#[test]
fn a_pull_in_a_sparse_checkout_downloads_only_the_large_files_inside() {
    let case = case("lfs_pull_sparse");
    let inside = case.oid("a.bin");
    let ours = behind(&case, "ours");
    run(&ours, &["sparse-checkout", "init", "--cone"]);
    case.server.asked();
    pull(&engine(), &ours).unwrap();
    assert_eq!(wanted(&case), (vec![inside.clone()], vec![inside]));
    assert!(ours.join("a.bin").exists() && !ours.join("folder").exists());
    assert_eq!(run(&ours, &["status", "--porcelain"]), "");
}

/// In a sparse checkout the proof is under the locks. When a file can't be had, they are gone again and nothing is changed.
#[test]
fn a_sparse_checkout_without_its_large_files_stays_as_it_was() {
    let case = case("lfs_sparse_missing");
    let clone = sparse(&case, "clone", &[]);
    let inside = case.oid("a.bin");
    case.server.with(|shared| shared.faults.insert(inside, Fault::NotThere));
    stops(&engine(), &clone, &["a.bin", "Nothing was changed"]);
    case.server.with(|shared| shared.faults.clear());
    case.sandbox.write(&clone, "0.txt", "the person's\n");
    case.server.asked();
    stops(&engine(), &clone, &["0.txt", "would be overwritten"]);
    assert_eq!(wanted(&case), (Vec::new(), Vec::new()), "nothing is asked for when the switch is refused anyway");
    run(&clone, &["restore", "0.txt"]);
    switch(&engine(), &clone).unwrap();
    assert_eq!(run(&clone, &["status", "--porcelain"]), "");
}

/// The branch has another name on the server than the one a fetch rule keeps it under here.
#[test]
fn a_merge_of_the_upstream_asks_the_server_about_the_branch_as_it_has_it() {
    let case = case("lfs_download_upstream");
    let ours = behind(&case, "ours");
    run(&case.seed, &["branch", "--quiet", "team/main", "main"]);
    run(&ours, &["config", "remote.origin.fetch", "+refs/heads/team/*:refs/remotes/origin/*"]);
    run(&ours, &["config", "branch.main.merge", "refs/heads/team/main"]);
    run(&ours, &["update-ref", "-d", "refs/remotes/origin/main"]);
    run(&ours, &["fetch", "--quiet", "origin"]);
    let (head, tip) = (id_of(&ours, "main"), id_of(&ours, "refs/remotes/origin/main"));
    assert_ne!(head, tip, "the premise");
    case.server.asked();
    let git = engine();
    let source = MergeSource::RemoteTracking { reference: "refs/remotes/origin/main", expected: &tip };
    git.merge_branch(&git.open(&ours).unwrap(), "main", &head, source, None, &Cancel::new()).unwrap();
    assert_eq!(files(&ours), files(&case.seed));
    let asked = case.server.asked();
    assert_eq!(batches(&asked).len(), 1);
    let body = &batches(&asked)[0].body;
    assert!(body.contains("refs/heads/team/main"), "{body}");
    assert!(git.cli_attempts().is_empty());
}

/// The case with a third commit on `side`, which has a large file of its own. Its server has that one too.
fn longer_case(name: &str) -> Case {
    let case = case(name);
    run(&case.seed, &["switch", "--quiet", "side"]);
    case.sandbox.write_bytes(&case.seed, "c.bin", &big(3, 40_000));
    case.sandbox.commit(&case.seed, "three");
    for (name, bytes) in stored(&case.seed) {
        case.server.with(|shared| shared.objects.insert(name.rsplit('/').next().unwrap().to_string(), Arc::new(bytes)));
    }
    run(&case.seed, &["switch", "--quiet", "main"]);
    case
}

fn id_of(folder: &Path, revision: &str) -> String {
    run(folder, &["rev-parse", revision]).trim().to_string()
}

fn merge(git: &Git, folder: &Path) -> anyhow::Result<()> {
    git.merge_branch(&git.open(folder)?, "main", &id_of(folder, "main"), "side", None, &Cancel::new())
}

fn pick(git: &Git, folder: &Path, commits: &[&str]) -> anyhow::Result<sgd_core::CherryPickResult> {
    let ids: Vec<String> = commits.iter().map(|commit| id_of(folder, commit)).collect();
    git.cherry_pick(&git.open(folder)?, &ids, &sgd_core::CherryPickOptions::default(), None, &Cancel::new())
}

fn apply(git: &Git, folder: &Path) -> anyhow::Result<()> {
    let at = git.open(folder)?;
    let stash = git.stashes(&at)?.remove(0);
    git.apply_stash(&at, &stash, false, &Cancel::new()).map(drop)
}

/// A new commit of the person's own, so that no merge is a fast-forward.
fn own_commit(case: &Case, folder: &Path, name: &str) {
    case.sandbox.write(folder, name, "own\n");
    case.sandbox.commit(folder, "own");
}

/// A stash with a large file whose content only the server has.
fn stash_without_its_content(case: &Case, folder: &Path) {
    case.sandbox.write_bytes(folder, "stashed.bin", &big(8, 50_000));
    run(folder, &["add", "stashed.bin"]);
    run(folder, &["stash", "push", "--quiet"]);
    for (name, bytes) in stored(folder) {
        case.server.with(|shared| shared.objects.insert(name.rsplit('/').next().unwrap().to_string(), Arc::new(bytes)));
    }
    std::fs::remove_dir_all(folder.join(".git/lfs/objects")).unwrap();
}

/// Each brings the files that Git with git-lfs brings, also where the merge or the pick stops at a conflict in another file.
#[test]
fn a_merge_a_pick_and_a_stash_download_what_git_lfs_downloads() {
    type Prepare = fn(&Case, &Path);
    type Act = fn(&Git, &Path) -> anyhow::Result<()>;
    let nothing: Prepare = |_, _| ();
    let own: Prepare = |case, folder| own_commit(case, folder, "own.txt");
    let conflict: Prepare = |case, folder| own_commit(case, folder, "0.txt");
    let case = longer_case("lfs_download_moves");
    let one: Act = |git, folder| pick(git, folder, &["side~1"]).map(drop);
    let several: Act = |git, folder| pick(git, folder, &["side~1", "side"]).map(drop);
    let acts: [(&str, Prepare, &[&str], Act); 7] = [
        ("forward", nothing, &["merge", "--quiet", "side"], merge),
        ("merge", own, &["merge", "--quiet", "--no-edit", "side"], merge),
        ("merge-conflict", conflict, &["merge", "--quiet", "side"], merge),
        ("pick", own, &["cherry-pick", "side~1"], one),
        ("picks", own, &["cherry-pick", "side~1", "side"], several),
        ("pick-conflict", conflict, &["cherry-pick", "side~1"], one),
        ("stash", stash_without_its_content, &["stash", "apply", "--quiet", "--index"], apply),
    ];
    for (name, prepare, command, act) in acts {
        let (theirs, ours) = (case.clone(&format!("{name}-theirs")), case.clone(&format!("{name}-ours")));
        for folder in [&theirs, &ours] {
            run(folder, &["branch", "--quiet", "side", "origin/side"]);
            prepare(&case, folder);
        }
        let stops = name.ends_with("-conflict");
        let ended = common::command().current_dir(&theirs).args(command).output().unwrap();
        assert_eq!(ended.status.success(), !stops, "{name}: {}", String::from_utf8_lossy(&ended.stderr));
        let done = act(&engine(), &ours);
        // (a pick that stops is an answer, a merge that stops an error)
        assert_eq!(done.is_ok(), !stops || name == "pick-conflict", "{name}: {done:?}");
        assert_eq!(files(&ours), files(&theirs), "{name}");
        let shown = |folder: &Path| run(folder, &["status", "--porcelain"]);
        assert_eq!(shown(&ours), shown(&theirs), "{name}");
        assert_eq!(id_of(&ours, "HEAD^{tree}"), id_of(&theirs, "HEAD^{tree}"), "{name}");
        // (in a list of picks the app gets everything first, and git-lfs what each commit needs: the same in the end)
        let names = |folder: &Path| stored(folder).into_iter().map(|(name, _)| name).collect::<Vec<_>>();
        assert_eq!(names(&ours), names(&theirs), "{name}");
    }
}

/// When a content can't be had, nothing is changed: no file, no commit, no `ORIG_HEAD`. Of several picks none is made,
/// also where only the last one lacks something.
#[test]
fn a_merge_and_a_pick_without_their_large_files_change_nothing() {
    let case = longer_case("lfs_download_moves_missing");
    let git = engine();
    let ours = case.clone("ours");
    run(&ours, &["branch", "--quiet", "side", "origin/side"]);
    let refuses = |name: &str, act: &dyn Fn() -> anyhow::Result<()>| {
        let before = state(&ours);
        let said = format!("{:#}", act().expect_err("it can't be done"));
        assert!(said.contains(name) && said.contains("othing was changed"), "{said}");
        assert_eq!(before, state(&ours), "{said}");
        assert!(
            !["ORIG_HEAD", "AUTO_MERGE", "sequencer", "CHERRY_PICK_HEAD"]
                .iter()
                .any(|name| { ours.join(".git").join(name).exists() })
        );
    };
    let lacks = |path: &str| case.server.with(|shared| shared.faults.insert(case.oid(path), Fault::NotThere));
    lacks("c.bin");
    refuses("c.bin", &|| merge(&git, &ours));
    refuses("c.bin", &|| pick(&git, &ours, &["side~1", "side"]).map(drop));
    let commit = run(&ours, &["rev-parse", "--short", "side"]);
    refuses(&format!("c.bin of commit {}", commit.trim()), &|| pick(&git, &ours, &["side~1", "side"]).map(drop));
    refuses("Nothing was picked", &|| pick(&git, &ours, &["side~1", "side"]).map(drop));
    own_commit(&case, &ours, "own.txt");
    refuses("c.bin", &|| merge(&git, &ours));
    run(&ours, &["config", "lfs.url", "ftp://made-up.invalid/x"]);
    refuses("lfs.url", &|| merge(&git, &ours));
    refuses("lfs.url", &|| pick(&git, &ours, &["side"]).map(drop));
    // and nobody to ask
    run(&ours, &["config", "--unset", "lfs.url"]);
    run(&ours, &["remote", "remove", "origin"]);
    refuses("there is no remote", &|| merge(&git, &ours));
    let said = format!("{:#}", merge(&git, &ours).unwrap_err());
    assert!(said.starts_with("Simple Git Desktop can't merge these branches yet"), "{said}");
}

/// The commits after the one that stopped: their files are there before Continue commits anything.
#[test]
fn continuing_a_pick_downloads_what_the_rest_needs_first() {
    let case = longer_case("lfs_download_continue");
    let git = engine();
    let ours = case.clone("ours");
    run(&ours, &["branch", "--quiet", "side", "origin/side"]);
    own_commit(&case, &ours, "0.txt");
    let stopped = pick(&git, &ours, &["side~1", "side"]).unwrap();
    assert!(stopped.stop.is_some(), "the premise: a conflict");
    std::fs::remove_dir_all(ours.join(".git/lfs/objects")).unwrap();
    std::fs::write(ours.join("0.txt"), "resolved\n").unwrap();
    let at = git.open(&ours).unwrap();
    let go_on = || git.continue_cherry_pick(&at, None, &Cancel::new());
    // (the file is in conflict still: nothing is asked for)
    case.server.asked();
    go_on().expect_err("a file in conflict");
    assert_eq!(wanted(&case), (Vec::new(), Vec::new()));
    run(&ours, &["add", "0.txt"]);
    case.server.with(|shared| shared.faults.insert(case.oid("c.bin"), Fault::NotThere));
    let before = state(&ours);
    let said = format!("{:#}", go_on().expect_err("the server lacks a file"));
    assert!(said.contains("c.bin") && said.contains("othing was changed"), "{said}");
    assert_eq!(before, state(&ours));
    case.server.with(|shared| shared.faults.clear());
    go_on().unwrap();
    assert_eq!(run(&ours, &["log", "-2", "--format=%s"]), "three\ntwo\n");
    assert_eq!(std::fs::read(ours.join("c.bin")).unwrap(), big(3, 40_000));
    assert_eq!(run(&ours, &["status", "--porcelain"]), "");
}

/// The lock is free during a download: what does not touch the files that come goes on in the same engine. What would write
/// this checkout's files too, or take it away, does not start, and says what is still going on.
#[test]
fn other_writes_go_on_during_a_download() {
    let case = case("lfs_download_beside");
    let main = case.clone("main");
    let ours = case.sandbox.path(&["linked"]);
    run(&main, &["branch", "--quiet", "side", "origin/side"]);
    run(&main, &["worktree", "add", "--quiet", "-b", "work", &text(&ours), "main"]);
    // (the commits come from the folder, the large files from the server)
    run(&main, &["remote", "set-url", "origin", &text(&case.seed)]);
    run(&main, &["config", "lfs.url", &format!("{}/info/lfs", case.server.remote())]);
    run(&case.seed, &["branch", "news", "main"]);
    std::fs::write(ours.join("0.txt"), "stashed\n").unwrap();
    run(&ours, &["stash", "push", "--quiet"]);
    let git = engine();
    let at = git.open(&ours).unwrap();
    let stash = git.stashes(&at).unwrap().remove(0);
    let main_at = git.open(&main).unwrap();
    let (tell, hear) = std::sync::mpsc::channel();
    let beside = {
        let (git, at, main_at, ours) = (git.clone(), at.clone(), main_at, ours.clone());
        move || {
            std::fs::write(ours.join("own.txt"), "own\n").unwrap();
            let changes = git.status(&at).unwrap().changes;
            git.stage(&at, &changes).unwrap();
            git.commit(&at, "meanwhile", None, None, &Cancel::new()).unwrap();
            let mut refused = Vec::new();
            let mut say = |what: &str, done: anyhow::Result<()>| {
                refused
                    .push((what.to_string(), done.map_or_else(|error| format!("{error:#}"), |()| "done".to_string())));
            };
            say("switch", git.switch_noticing(&at, "side", None, &Cancel::new()).map(drop));
            say("fetch", git.fetch(&at, &Cancel::new(), None));
            say("pull", git.pull(&at, None));
            say("merge", git.merge_branch(&at, "work", &id_of(&ours, "work"), "side", None, &Cancel::new()));
            say("stash", git.apply_stash(&at, &stash, false, &Cancel::new()).map(drop));
            let side = sgd_core::ConflictSide::Ours;
            say("side", git.take_conflict_side_with_progress(&at, "a.bin", side, None, &Cancel::new()).map(drop));
            say("pick", pick(&git, &ours, &["origin/side"]).map(drop));
            say("contents", git.download_large_files(&at, None, &Cancel::new()).map(drop));
            let worktrees = git.worktrees(&main_at).unwrap();
            let linked = worktrees.iter().find(|one| one.path.ends_with("linked")).expect("it is listed");
            say("remove", git.remove_worktree(&main_at, linked));
            say("move", git.move_worktree(&main_at, linked, &ours.with_file_name("elsewhere")));
            // another checkout of the same repository is free
            let elsewhere = git
                .create_branch(&main_at, "free")
                .and_then(|()| git.switch_noticing(&main_at, "main", None, &Cancel::new()).map(drop));
            say("elsewhere", elsewhere);
            tell.send(refused).unwrap();
        }
    };
    // (the server waits for it a while and no longer: with the lock held it would wait for ever)
    let (over, is_over) = std::sync::mpsc::channel();
    case.server.with(|shared| {
        shared.meanwhile.push(Box::new(move || {
            std::thread::spawn(move || {
                beside();
                let _ = over.send(());
            });
            let _ = is_over.recv_timeout(Duration::from_secs(20));
        }));
    });
    switch(&git, &ours).unwrap();
    let said = hear.try_recv().expect("the others were done before the download was");
    for (what, said) in &said {
        match what.as_str() {
            "elsewhere" | "fetch" => assert_eq!(said, "done", "{what}"),
            _ => assert!(
                said.contains("still being downloaded")
                    && said.contains("to switch branches")
                    && said.contains("Nothing was changed"),
                "{what}: {said}"
            ),
        }
    }
    assert_eq!(said.len(), 11);
    run(&ours, &["rev-parse", "--verify", "refs/remotes/origin/news"]);
    assert_eq!(run(&ours, &["branch", "--show-current"]).trim(), "side");
    assert_eq!(std::fs::read(ours.join("a.bin")).unwrap(), big(1, 3_000_000));
    assert_eq!(run(&ours, &["log", "-1", "--format=%s", "work"]).trim(), "meanwhile");
    assert_eq!(run(&ours, &["status", "--porcelain"]), "");
    // the mark went with the operation, also with one that failed
    case.server.with(|shared| shared.faults.insert(case.oid("a.bin"), Fault::NotThere));
    std::fs::remove_dir_all(main.join(".git/lfs/objects")).unwrap();
    git.switch_noticing(&at, "work", None, &Cancel::new()).unwrap();
    let _ = std::fs::remove_dir_all(main.join(".git/lfs/objects"));
    switch(&git, &ours).expect_err("it can't be had");
    case.server.with(|shared| shared.faults.clear());
    switch(&git, &ours).unwrap();
}

/// What waited for the lock behind the last run of such an operation gets it: nothing is downloaded any more.
#[test]
fn what_waits_behind_the_last_run_goes_through() {
    let case = case("lfs_download_behind");
    let ours = case.clone("ours");
    let git = engine();
    let at = git.open(&ours).unwrap();
    let waited = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let hook = {
        let (git, at, waited, ours) = (git.clone(), at.clone(), waited.clone(), ours.clone());
        move |step: &str| {
            // (another thread, as this one is still in the first operation)
            if step == "lfs:lock-free" {
                let branch = run(&ours, &["branch", "--show-current"]).trim().to_string();
                let next = std::thread::scope(|scope| {
                    scope.spawn(|| git.switch_noticing(&at, "main", None, &Cancel::new())).join().unwrap()
                });
                waited.borrow_mut().push((branch, next.map_err(|error| format!("{error:#}"))));
            }
            None
        }
    };
    sgd_core::native_write::set_failpoint(Some(Box::new(hook)));
    let done = switch(&git, &ours);
    sgd_core::native_write::set_failpoint(None);
    done.unwrap();
    let waited = waited.borrow();
    assert_eq!(waited.len(), 2, "{waited:?}");
    let (branch, during) = &waited[0];
    assert!(branch == "main" && during.as_ref().unwrap_err().contains("still being downloaded"), "{waited:?}");
    assert_eq!(waited[1], ("side".to_string(), Ok(Vec::new())));
    assert_eq!(run(&ours, &["branch", "--show-current"]).trim(), "main");
    assert_eq!(run(&ours, &["status", "--porcelain"]), "");
}

/// The person agreed to lose what was there then. What is staged while the abort downloads is not part of that.
#[test]
fn what_is_staged_during_the_download_of_an_abort_is_not_lost() {
    let case = conflict_case("lfs_download_abort_as_seen");
    let ours = stopped_without_contents(&case, "ours", "merge");
    let git = engine();
    let at = git.open(&ours).unwrap();
    let seen = git.merge_to_abort(&at).unwrap();
    let after = Arc::new(Mutex::new(None));
    let stages = {
        let (git, at, ours, after) = (git.clone(), at.clone(), ours.clone(), after.clone());
        move || {
            std::fs::write(ours.join("late.txt"), "late\n").unwrap();
            let mut changes = git.status(&at).unwrap().changes;
            changes.retain(|change| change.path == "late.txt");
            git.stage(&at, &changes).unwrap();
            *after.lock().unwrap() = Some(conflict_state(&ours));
        }
    };
    case.server.with(|shared| shared.meanwhile.push(Box::new(stages)));
    let error = git.abort_merge_as_seen(&at, &seen, None, &Cancel::new()).expect_err("it is another merge now");
    let after = after.lock().unwrap().take().expect("it was staged during the download");
    assert!(after == conflict_state(&ours), "something changed: {error:#}");
    assert!(format!("{error:#}").to_lowercase().contains("nothing was changed"), "{error:#}");
    assert_eq!(run(&ours, &["show", ":late.txt"]), "late\n");
    // agreed to anew, it goes
    let seen = git.merge_to_abort(&at).unwrap();
    git.abort_merge_as_seen(&at, &seen, None, &Cancel::new()).unwrap();
    assert!(!ours.join(".git/MERGE_HEAD").exists());
}

/// Everything is looked at anew after the download: a commit made meanwhile stops a merge and a pick goes on top of it, and
/// a file that was saved meanwhile stays.
#[test]
fn what_changes_during_the_download_of_a_merge_or_a_pick_is_seen() {
    let case = longer_case("lfs_download_moves_changed");
    let git = engine();
    for act in ["merge", "pick", "stash"] {
        for change in ["commit", "file"] {
            let ours = case.clone(&format!("{act}-{change}"));
            run(&ours, &["branch", "--quiet", "side", "origin/side"]);
            if act == "stash" {
                stash_without_its_content(&case, &ours);
            }
            let folder = ours.clone();
            let meanwhile = move || {
                let name = if change == "commit" { "own.txt" } else { NAMES[0] };
                let name = if act == "stash" && change == "file" { "stashed.bin" } else { name };
                std::fs::write(folder.join(name), "mine\n").unwrap();
                if change == "commit" {
                    run(&folder, &["add", name]);
                    run(&folder, &["commit", "--quiet", "-m", "meanwhile"]);
                }
            };
            case.server.with(|shared| shared.meanwhile.push(Box::new(meanwhile)));
            let done = match act {
                "merge" => merge(&git, &ours),
                "pick" => pick(&git, &ours, &["side~1"]).map(drop),
                _ => apply(&git, &ours),
            };
            let goes_on = change == "commit" && act != "merge";
            assert_eq!(done.is_ok(), goes_on, "{act} {change}: {done:?}");
            let last = run(&ours, &["log", "-2", "--format=%s"]);
            match (act, change) {
                ("pick", "commit") => assert_eq!(last, "two\nmeanwhile\n"),
                (_, "commit") => assert!(last.starts_with("meanwhile\n"), "{last}"),
                _ => {
                    let name = if act == "stash" { "stashed.bin" } else { NAMES[0] };
                    assert_eq!(std::fs::read(ours.join(name)).unwrap(), b"mine\n", "{act}");
                    assert_eq!(last.trim(), "one");
                    assert_eq!(std::fs::read(ours.join("0.txt")).unwrap(), b"main\n", "{act}");
                }
            }
        }
    }
}

/// While the large files come, a new branch is made in the app. The commits do not go where the person did not ask for them.
#[test]
fn a_branch_that_was_left_during_the_download_gets_nothing_and_neither_does_the_other() {
    let case = longer_case("lfs_download_left_branch");
    let git = engine();
    for act in ["pick", "merge", "pull"] {
        let ours = if act == "pull" { behind(&case, "pull") } else { case.clone(act) };
        run(&ours, &["branch", "--quiet", "--force", "side", "origin/side"]);
        let before = id_of(&ours, "main");
        let old_files = files(&ours);
        let (theirs, at) = (git.clone(), git.open(&ours).unwrap());
        case.server.with(|shared| {
            shared.meanwhile.push(Box::new(move || theirs.create_branch(&at, "größe").unwrap()));
        });
        let done = match act {
            "pick" => pick(&git, &ours, &["side~1"]).map(drop),
            "merge" => merge(&git, &ours),
            _ => pull(&git, &ours).map(drop),
        };
        assert!(case.server.with(|shared| shared.meanwhile.is_empty()), "{act}: the premise");
        let said = format!("{:#}", done.expect_err(act));
        let names: &[&str] = match act {
            "pull" => &["switched to another branch", "'main'", "changed nothing else"],
            _ => &["You are on 'größe' now, not on 'main'", "Nothing was changed"],
        };
        assert!(names.iter().all(|name| said.contains(name)), "{act}: {said}");
        assert_eq!(run(&ours, &["branch", "--show-current"]).trim(), "größe", "{act}");
        assert_eq!((id_of(&ours, "main"), id_of(&ours, "größe")), (before.clone(), before), "{act}");
        assert!(old_files == files(&ours), "{act}: a file changed");
        assert_eq!(run(&ours, &["status", "--porcelain"]), "", "{act}");
    }
}

/// The same without a branch: a terminal moves HEAD itself while an abort downloads. (A pick needs a branch.)
#[test]
fn an_abort_without_a_branch_stops_when_head_moved_during_the_download() {
    let case = conflict_case("lfs_download_moved_head");
    let ours = stopped_without_contents(&case, "ours", "merge");
    let (old, new) = (id_of(&ours, "main"), id_of(&ours, "main~1"));
    run(&ours, &["update-ref", "--no-deref", "HEAD", &old]);
    let after = Arc::new(Mutex::new(None));
    let (folder, to, seen) = (ours.clone(), new.clone(), after.clone());
    case.server.with(|shared| {
        shared.meanwhile.push(Box::new(move || {
            run(&folder, &["update-ref", "--no-deref", "HEAD", &to]);
            *seen.lock().unwrap() = Some(conflict_state(&folder));
        }));
    });
    let git = engine();
    let at = git.open(&ours).unwrap();
    let said = format!("{:#}", git.abort_merge(&at, &[], None, &Cancel::new()).expect_err("HEAD moved"));
    for id in [&old, &new] {
        assert!(said.contains(&format!("commit {} without a branch", &id[..7])), "{said}");
    }
    let after = after.lock().unwrap().take().expect("it moved during the download");
    assert!(after == conflict_state(&ours), "something changed: {said}");
    // where HEAD stays, the abort goes
    run(&ours, &["update-ref", "--no-deref", "HEAD", &old]);
    git.abort_merge(&at, &[], None, &Cancel::new()).unwrap();
    assert!(!ours.join(".git/MERGE_HEAD").exists());
}

/// The branch to merge moves while its large files are downloaded. The merge takes what it is when it begins again, as Git
/// would at that moment.
#[test]
fn a_merge_of_a_branch_that_moved_meanwhile_takes_the_newer_commit() {
    let case = longer_case("lfs_download_merge_moved");
    let ours = case.clone("ours");
    let new = id_of(&ours, "origin/side");
    run(&ours, &["branch", "--quiet", "side", "origin/side~1"]);
    let (folder, to) = (ours.clone(), new.clone());
    case.server.with(|shared| {
        shared.meanwhile.push(Box::new(move || drop(run(&folder, &["update-ref", "refs/heads/side", &to]))));
    });
    merge(&engine(), &ours).unwrap();
    assert_eq!(id_of(&ours, "main"), new);
    assert_eq!(std::fs::read(ours.join("c.bin")).unwrap(), big(3, 40_000));
    assert_eq!(run(&ours, &["status", "--porcelain"]), "");
}

/// The stash stays in the list, and nothing of it is in the files or the index.
#[test]
fn a_stash_without_its_large_file_is_not_applied() {
    let case = case("lfs_download_stash_missing");
    let git = engine();
    let ours = case.clone("ours");
    stash_without_its_content(&case, &ours);
    let id = named_in(&run(&ours, &["show", "stash@{0}:stashed.bin"]));
    case.server.with(|shared| shared.faults.insert(id, Fault::NotThere));
    let before = state(&ours);
    let said = format!("{:#}", apply(&git, &ours).expect_err("the server lacks it"));
    assert!(said.contains("stashed.bin") && said.contains("othing was changed"), "{said}");
    assert_eq!(before, state(&ours));
    assert_eq!(run(&ours, &["stash", "list"]).lines().count(), 1);
    case.server.with(|shared| shared.faults.clear());
    apply(&git, &ours).unwrap();
    assert_eq!(std::fs::read(ours.join("stashed.bin")).unwrap(), big(8, 50_000));
}

/// The object id that a pointer names.
fn named_in(pointer: &str) -> String {
    pointer.lines().find_map(|line| line.strip_prefix("oid sha256:")).expect("a pointer").to_string()
}

#[test]
fn a_cancel_in_the_download_of_a_merge_a_pick_or_a_stash_changes_nothing() {
    let case = case("lfs_download_moves_cancel");
    let git = engine();
    for act in ["merge", "pick", "stash"] {
        let ours = case.clone(act);
        run(&ours, &["branch", "--quiet", "side", "origin/side"]);
        let long = if act == "stash" {
            stash_without_its_content(&case, &ours);
            named_in(&run(&ours, &["show", "stash@{0}:stashed.bin"]))
        } else {
            case.oid(NAMES[0])
        };
        case.server.with(|shared| shared.faults.insert(long, Fault::Stalls));
        let before = state(&ours);
        let cancel = Cancel::new();
        let stop = cancel.clone();
        let told = move |progress: Progress| {
            if progress.phase == Progress::LARGE_FILES && progress.percent.is_some_and(|percent| percent > 0) {
                stop.cancel();
            }
        };
        let at = git.open(&ours).unwrap();
        let done = match act {
            "merge" => git.merge_branch(&at, "main", &id_of(&ours, "main"), "side", Some(&told), &cancel),
            "pick" => {
                let options = sgd_core::CherryPickOptions::default();
                git.cherry_pick(&at, &[id_of(&ours, "side")], &options, Some(&told), &cancel).map(drop)
            }
            _ => {
                let stash = git.stashes(&at).unwrap().remove(0);
                git.apply_stash_with_progress(&at, &stash, true, Some(&told), &cancel).map(drop)
            }
        };
        let error = done.expect_err("cancelled");
        assert!(sgd_core::is_cancelled(&error), "{act}: {error:#}");
        assert_eq!(before, state(&ours), "{act}");
        case.server.with(|shared| shared.faults.clear());
    }
}

/// A stash that comes back and a pull show nothing after the download, so they say once that Cancel ends: before the first
/// file is written, and only where something was downloaded. A Cancel up to then changes nothing, and a later one is not
/// heard: a file that is half there, or a stash that is applied and kept, would be the price.
#[test]
fn after_the_download_cancel_ends_with_a_report_before_the_first_file() {
    let case = case("lfs_download_cancel_ends");
    let git = engine();
    type Told<'a> = &'a dyn Fn(Progress);
    let act = |name: &str, folder: &Path, told: Told<'_>, cancel: &Cancel| {
        let at = git.open(folder).unwrap();
        if name == "pull" {
            return git.pull_with_progress(&at, Some(told), cancel, None);
        }
        let stash = git.stashes(&at).unwrap().remove(0);
        git.apply_stash_with_progress(&at, &stash, true, Some(told), cancel).map(drop)
    };
    let ready = |name: &str, folder: &str| {
        if name == "pull" {
            run(&case.seed, &["reset", "--quiet", "--hard", "side~1"]);
            return behind(&case, folder);
        }
        let ours = case.clone(folder);
        stash_without_its_content(&case, &ours);
        ours
    };
    for (name, file, length) in [("stash", "stashed.bin", 50_000), ("pull", NAMES[0], 3_000_000)] {
        // Cancel after the download and before that report, while a hook is asked: nothing is changed
        let ours = ready(name, &format!("{name}-before"));
        let hooks = ours.join(".git").join("own-hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        // (a pull asks it for its fetch too, before the download)
        let hook = "#!/bin/sh\ntest -n \"$(ls -A .git/lfs/objects 2>&-)\" || exit 0\n: > .git/hook-ran\nsleep 20\n";
        common::write_hook(hooks.join("reference-transaction"), hook).unwrap();
        run(&ours, &["config", "core.hooksPath", &text(&hooks)]);
        let before = state(&ours);
        let (cancel, ran) = (Cancel::new(), ours.join(".git").join("hook-ran"));
        let theirs = cancel.clone();
        let watcher = std::thread::spawn(move || {
            let begun = Instant::now();
            while !ran.exists() && begun.elapsed() < Duration::from_secs(15) {
                std::thread::sleep(Duration::from_millis(20));
            }
            theirs.cancel();
        });
        case.server.asked();
        let last = std::cell::RefCell::new(None);
        let told = |progress: Progress| drop(last.replace(Some(progress)));
        let ended = act(name, &ours, &told, &cancel);
        watcher.join().unwrap();
        let error = ended.expect_err("cancelled");
        assert!(sgd_core::is_cancelled(&error), "{name}: {error:#}");
        assert_ne!(wanted(&case).1, Vec::<String>::new(), "{name}: it was downloaded");
        assert!(last.into_inner().unwrap().can_cancel, "{name}: the end was not told");
        let after = state(&ours);
        assert_eq!((&before.0, &before.2, &before.3, &before.4), (&after.0, &after.2, &after.3, &after.4), "{name}");

        // Cancel with the report that ends it: the operation is finished
        let ours = ready(name, &format!("{name}-after"));
        // (a hook that is asked is where a Cancel would be heard at the end of a pop)
        let hooks = ours.join(".git").join("own-hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        common::write_hook(hooks.join("reference-transaction"), "#!/bin/sh\nexit 0\n").unwrap();
        run(&ours, &["config", "core.hooksPath", &text(&hooks)]);
        let cancel = Cancel::new();
        let seen = std::cell::RefCell::new(Vec::new());
        let told = |progress: Progress| {
            let has_downloaded = seen.borrow().iter().any(|seen: &Progress| seen.phase == Progress::LARGE_FILES);
            if has_downloaded && progress.phase == Progress::FINISHING {
                assert!(!progress.can_cancel && !ours.join(file).exists(), "{name}: before the first file");
                cancel.cancel();
            }
            seen.borrow_mut().push(progress);
        };
        act(name, &ours, &told, &cancel).unwrap();
        assert!(cancel.is_cancelled(), "{name}: the end was told");
        let seen = seen.into_inner();
        let last = seen.iter().rposition(|seen| seen.phase == Progress::LARGE_FILES).unwrap();
        assert_eq!(seen[last + 1..].iter().filter(|seen| seen.phase == Progress::FINISHING).count(), 1, "{seen:?}");
        assert!(seen[last + 1..].iter().all(|seen| !seen.can_cancel), "{seen:?}");
        assert_eq!(std::fs::read(ours.join(file)).unwrap().len(), length, "{name}");
        assert_eq!(run(&ours, &["stash", "list"]), "", "{name}");

        // nothing to download: a stash reports nothing at all, as before
        if name == "stash" {
            run(&ours, &["add", "stashed.bin"]);
            run(&ours, &["stash", "push", "--quiet"]);
            let count = std::cell::Cell::new(0);
            act(name, &ours, &|_| count.set(count.get() + 1), &Cancel::new()).unwrap();
            assert_eq!(count.get(), 0);
        }
    }
}

/// The proof is under the locks there: they are given back for the download.
#[test]
fn a_fast_forward_in_a_sparse_checkout_downloads_only_the_large_files_inside() {
    let case = case("lfs_merge_sparse");
    let inside = case.oid("a.bin");
    let ours = sparse(&case, "ours", &[]);
    run(&ours, &["branch", "--quiet", "side", "origin/side"]);
    case.server.with(|shared| shared.faults.insert(inside.clone(), Fault::NotThere));
    let before = state(&ours);
    let said = format!("{:#}", merge(&engine(), &ours).expect_err("the server lacks it"));
    assert!(said.contains("a.bin") && said.contains("othing was changed"), "{said}");
    assert_eq!(before, state(&ours));
    case.server.with(|shared| shared.faults.clear());
    case.server.asked();
    merge(&engine(), &ours).unwrap();
    assert_eq!(wanted(&case), (vec![inside.clone()], vec![inside]));
    assert!(ours.join("a.bin").exists() && !ours.join("folder").exists());
    assert_eq!(run(&ours, &["status", "--porcelain"]), "");

    let other = sparse(&case, "other", &[]);
    run(&other, &["branch", "--quiet", "side", "origin/side"]);
    own_commit(&case, &other, "own.txt");
    case.server.asked();
    merge(&engine(), &other).unwrap();
    assert_eq!(wanted(&case).0, [case.oid("a.bin")], "a merge that makes a commit");
    assert!(other.join("a.bin").exists() && !other.join("folder").exists());
    assert_eq!(run(&other, &["status", "--porcelain"]), "");
}

/// A file in conflict comes to the disk outside the patterns too, so its large content is asked for like one inside, also
/// when several commits are picked; that of a file outside without a conflict is not. When it can't be had, nothing is
/// changed.
#[test]
fn a_conflict_outside_the_patterns_brings_its_large_file() {
    let case = case("lfs_conflict_outside");
    run(&case.seed, &["switch", "--quiet", "side"]);
    case.sandbox.write_bytes(&case.seed, "folder/b.bin", &big(4, 6_000));
    case.sandbox.write_bytes(&case.seed, "folder/same.bin", &big(5, 7_000));
    case.sandbox.commit(&case.seed, "three");
    case.sandbox.write_bytes(&case.seed, "a.bin", &big(6, 8_000));
    case.sandbox.commit(&case.seed, "four");
    for (name, bytes) in stored(&case.seed) {
        case.server.with(|shared| shared.objects.insert(name.rsplit('/').next().unwrap().to_string(), Arc::new(bytes)));
    }
    run(&case.seed, &["switch", "--quiet", "main"]);
    let (inside, outside) = (case.oid("a.bin"), case.oid("folder/b.bin"));
    // `main` with the files of "two", and without `folder/b.bin` where the person deleted it
    let begin = |name: &str, deleted: bool| {
        let clone = sparse(&case, name, &[]);
        run(&clone, &["branch", "--quiet", "side", "origin/side"]);
        run(&clone, &["reset", "--quiet", "--hard", "side~2"]);
        if deleted {
            run(&clone, &["rm", "--quiet", "--cached", "--sparse", "folder/b.bin"]);
            run(&clone, &["commit", "--quiet", "-m", "without it"]);
        } else {
            own_commit(&case, &clone, "own.txt");
        }
        assert!(!clone.join("folder").exists());
        case.server.asked();
        clone
    };
    type Act = fn(&Git, &Path) -> anyhow::Result<()>;
    let one: Act = |git, folder| pick(git, folder, &["side~1"]).map(drop);
    let several: Act = |git, folder| pick(git, folder, &["side~1", "side"]).map(drop);
    let mut both = vec![inside.clone(), outside.clone()];
    both.sort();
    let acts: [(&str, &[&str], Act, &[String]); 3] = [
        ("merge", &["merge", "--quiet", "side"], merge, &both),
        ("pick", &["cherry-pick", "side~1"], one, std::slice::from_ref(&outside)),
        // (it stops at the first one: the second is not reached)
        ("picks", &["cherry-pick", "side~1", "side"], several, std::slice::from_ref(&outside)),
    ];
    for (name, command, act, asked) in acts {
        let (theirs, ours) = (begin(&format!("{name}-theirs"), true), begin(&format!("{name}-ours"), true));
        let ended = common::command().current_dir(&theirs).args(command).output().unwrap();
        assert_eq!(ended.status.code(), Some(1), "{name}: {}", String::from_utf8_lossy(&ended.stderr));
        assert!(theirs.join("folder/b.bin").exists(), "{name}: Git writes the file in conflict");
        case.server.asked();

        case.server.with(|shared| shared.faults.insert(outside.clone(), Fault::NotThere));
        let before = state(&ours);
        let said = format!("{:#}", act(&engine(), &ours).expect_err("the server lacks it"));
        assert!(said.contains("folder/b.bin") && said.contains("othing was changed"), "{name}: {said}");
        assert_eq!(before, state(&ours), "{name}");
        case.server.with(|shared| shared.faults.clear());
        let _ = std::fs::remove_dir_all(ours.join(".git/lfs/objects"));
        case.server.asked();

        // (a pick that stops is an answer, a merge that stops an error)
        assert_eq!(act(&engine(), &ours).is_ok(), name != "merge", "{name}");
        assert_eq!(wanted(&case).0, asked, "{name}");
        assert_eq!(std::fs::read(ours.join("folder/b.bin")).unwrap(), big(4, 6_000), "{name}");
        assert_eq!(files(&ours), files(&theirs), "{name}");
        for look in [&["ls-files", "-t", "-s"][..], &["status", "--porcelain"]] {
            assert_eq!(run(&ours, look), run(&theirs, look), "{name}");
        }
    }
    // without a conflict nothing outside is asked for, whichever commit changes it
    let ours = begin("no-conflict", false);
    pick(&engine(), &ours, &["side~1", "side"]).unwrap();
    assert_eq!(wanted(&case).0, [inside]);
    assert!(!ours.join("folder").exists());
    assert_eq!(run(&ours, &["status", "--porcelain"]), "");
}

/// The look before the person's changes are stashed goes by the patterns too: it brings nothing from outside them, and it
/// brings the file that only new patterns let in, which no branch changes. The switch after it asks for nothing more.
#[test]
fn the_look_before_a_stash_goes_by_the_patterns() {
    let case = case("lfs_ahead_patterns");
    let ours = sparse(&case, "ours", &[]);
    run(&ours, &["branch", "--quiet", "same", "origin/side"]);
    let git = engine();
    let at = git.open(&ours).unwrap();
    let bring = |branch: &str| git.bring_large_files_for_switch(&at, branch, None, &Cancel::new()).unwrap();
    case.server.asked();
    assert!(bring("side"));
    let inside = vec![case.oid("a.bin")];
    assert_eq!(wanted(&case), (inside.clone(), inside), "outside");

    switch(&git, &ours).unwrap();
    std::fs::write(ours.join(".git/info/sparse-checkout"), "/*\n!/*/\n/folder/\n").unwrap();
    let id = named_in(&run(&ours, &["show", "same:folder/b.bin"]));
    let before = state(&ours);
    assert!(bring("same"), "inside again");
    assert_eq!(wanted(&case), (vec![id.clone()], vec![id]));
    assert_eq!(before, state(&ours));
    git.switch_noticing(&at, "same", None, &Cancel::new()).unwrap();
    assert_eq!(wanted(&case), (Vec::new(), Vec::new()));
    assert!(ours.join("folder/b.bin").exists());
}

/// Picks `side~1` and `side` with Git and with the app: the first is made, the second stops, and both leave the same.
fn both_stop_at_the_second(case: &Case, prepare: &dyn Fn(&Path)) -> (PathBuf, sgd_core::CherryPickResult) {
    let (theirs, ours) = (case.clone("theirs"), case.clone("ours"));
    for folder in [&theirs, &ours] {
        run(folder, &["branch", "--quiet", "side", "origin/side"]);
        prepare(folder);
    }
    let mut git = common::command();
    let ended = git.current_dir(&theirs).args(["cherry-pick", "side~1", "side"]).output().unwrap();
    assert!(!ended.status.success(), "the premise: Git stops too");
    let stopped = pick(&engine(), &ours, &["side~1", "side"]).unwrap();
    assert!(stopped.stop.is_some(), "{}", stopped.message);
    for folder in [&theirs, &ours] {
        assert_eq!(run(folder, &["log", "-1", "--format=%s"]).trim(), "two");
    }
    assert_eq!(id_of(&ours, "HEAD^{tree}"), id_of(&theirs, "HEAD^{tree}"));
    (ours, stopped)
}

/// The look ahead ends a pick for a content that can't be had, and for nothing else: this one is decided at its commit.
#[test]
fn a_later_commit_with_a_pointer_that_has_an_extension_stops_at_its_turn() {
    let case = case("lfs_pick_extension");
    run(&case.seed, &["switch", "--quiet", "side"]);
    let id = "7".repeat(64);
    let pointer =
        format!("version https://git-lfs.github.com/spec/v1\next-0-made sha256:{id}\noid sha256:{id}\nsize 12\n");
    case.sandbox.write(&case.seed, "pointer", &pointer);
    let blob = run(&case.seed, &["hash-object", "-w", "pointer"]);
    std::fs::remove_file(case.seed.join("pointer")).unwrap();
    run(&case.seed, &["update-index", "--add", "--cacheinfo", &format!("100644,{},c.bin", blob.trim())]);
    run(&case.seed, &["commit", "--quiet", "-m", "three"]);
    run(&case.seed, &["switch", "--quiet", "--discard-changes", "main"]);
    let ours = case.clone("ours");
    run(&ours, &["branch", "--quiet", "side", "origin/side"]);
    let stopped = pick(&engine(), &ours, &["side~1", "side"]).unwrap();
    assert!(stopped.stop.is_some() && stopped.message.contains("extension"), "{}", stopped.message);
    assert_eq!(run(&ours, &["log", "-2", "--format=%s"]), "two\none\n");
    assert_eq!(std::fs::read(ours.join(NAMES[0])).unwrap(), big(1, 3_000_000));
    assert!(!ours.join("c.bin").exists());
}

/// The server has lost the content, and nobody needs it: the change is there already, so the commit is empty now, and the
/// pick stops for that as Git's does. It is not asked for.
#[test]
fn a_later_commit_whose_change_is_there_already_needs_no_content() {
    let case = longer_case("lfs_pick_there");
    let lost = case.oid("c.bin");
    case.server.with(|shared| shared.faults.insert(lost.clone(), Fault::NotThere));
    let pointer = |folder: &Path| run(folder, &["rev-parse", "side:c.bin"]).trim().to_string();
    let (ours, _) = both_stop_at_the_second(&case, &|folder| {
        // (the pointer is in the commit, and in the folder as Git leaves it where the content can't be had)
        run(folder, &["update-index", "--add", "--cacheinfo", &format!("100644,{},c.bin", pointer(folder))]);
        run(folder, &["commit", "--quiet", "-m", "there already"]);
        std::fs::write(folder.join("c.bin"), run(folder, &["show", "side:c.bin"])).unwrap();
        run(folder, &["add", "c.bin"]);
        case.server.asked();
    });
    assert!(!wanted(&case).0.contains(&lost), "nobody asks for it");
    assert!(run(&ours, &["status", "--porcelain"]).is_empty());
}

/// A pick of `side~1` and `side` that stopped at a conflict in the first, in a clone without contents.
fn stopped_at_the_first(case: &Case, git: &Git, name: &str) -> PathBuf {
    let ours = case.clone(name);
    run(&ours, &["branch", "--quiet", "side", "origin/side"]);
    own_commit(case, &ours, "0.txt");
    assert!(pick(git, &ours, &["side~1", "side"]).unwrap().stop.is_some(), "the premise: a conflict");
    ours
}

/// Cancel while Continue or Skip downloads what the commits after the stopped one need: the pick is where it was, and the
/// same button goes on.
#[test]
fn a_cancel_in_the_download_of_continue_or_skip_leaves_the_pick_as_it_was() {
    let case = longer_case("lfs_download_step_cancel");
    let git = engine();
    for step in ["continue", "skip"] {
        let ours = stopped_at_the_first(&case, &git, step);
        if step == "continue" {
            std::fs::write(ours.join("0.txt"), "resolved\n").unwrap();
            run(&ours, &["add", "0.txt"]);
        }
        let at = git.open(&ours).unwrap();
        let go_on = |told: Option<&dyn Fn(Progress)>, cancel: &Cancel| match step {
            "continue" => git.continue_cherry_pick(&at, told, cancel),
            _ => git.skip_cherry_pick(&at, told, cancel),
        };
        let kept = || {
            let read = |name: &str| std::fs::read(ours.join(".git").join(name)).ok();
            ["CHERRY_PICK_HEAD", "MERGE_MSG", "AUTO_MERGE", "ORIG_HEAD", "sequencer/todo", "sequencer/head"].map(read)
        };
        case.server.with(|shared| shared.faults.insert(case.oid("c.bin"), Fault::Stalls));
        let before = (state(&ours), kept());
        let cancel = Cancel::new();
        let stop = cancel.clone();
        let told = move |progress: Progress| {
            if progress.phase == Progress::LARGE_FILES && progress.percent.is_some_and(|percent| percent > 0) {
                stop.cancel();
            }
        };
        let error = go_on(Some(&told), &cancel).expect_err("cancelled");
        assert!(sgd_core::is_cancelled(&error), "{step}: {error:#}");
        assert_eq!(before, (state(&ours), kept()), "{step}");
        case.server.with(|shared| shared.faults.clear());
        let done = go_on(None, &Cancel::new()).unwrap();
        assert!(done.stop.is_none(), "{step}: {}", done.message);
        assert_eq!(std::fs::read(ours.join("c.bin")).unwrap(), big(3, 40_000), "{step}");
        assert_eq!(run(&ours, &["status", "--porcelain"]), "", "{step}");
    }
}

/// The look ahead does not read the objects that are here. A damaged one is found at its commit: the usual stop, which names
/// the file, and Skip and Abort lead out of it.
#[test]
fn a_content_that_only_the_pick_itself_finds_missing_stops_at_its_commit() {
    let case = longer_case("lfs_pick_damaged");
    let git = engine();
    for step in ["skip", "abort"] {
        let ours = case.clone(step);
        run(&ours, &["branch", "--quiet", "side", "origin/side"]);
        let id = case.oid("c.bin");
        let object = ours.join(".git/lfs/objects").join(&id[..2]).join(&id[2..4]).join(&id);
        std::fs::create_dir_all(object.parent().unwrap()).unwrap();
        std::fs::write(&object, big(9, 40_000)).unwrap();
        let start = id_of(&ours, "HEAD");
        let stopped = pick(&git, &ours, &["side~1", "side"]).unwrap();
        assert!(stopped.stop.is_some() && stopped.message.contains("c.bin"), "{}", stopped.message);
        assert!(stopped.state.is_some(), "a cherry-pick is in progress");
        assert_eq!(run(&ours, &["log", "-1", "--format=%s"]).trim(), "two");
        assert!(!ours.join("c.bin").exists());
        let at = git.open(&ours).unwrap();
        if step == "skip" {
            git.skip_cherry_pick(&at, None, &Cancel::new()).unwrap();
            assert_eq!(run(&ours, &["log", "-1", "--format=%s"]).trim(), "two");
        } else {
            git.abort_cherry_pick(&at, None, &Cancel::new()).unwrap();
            assert_eq!(id_of(&ours, "HEAD"), start);
        }
        assert!(!ours.join(".git/sequencer").exists(), "{step}");
        assert_eq!(run(&ours, &["status", "--porcelain"]), "", "{step}");
    }
}

/// A large file that couldn't be had when its commit came, and can be at Continue: the commit is picked then. (Git leaves
/// a refused pick out: `native_pick_continue`.)
#[test]
fn continue_picks_the_commit_whose_large_file_could_not_be_had() {
    let case = longer_case("lfs_pick_later");
    let git = engine();
    let ours = case.clone("ours");
    run(&ours, &["branch", "--quiet", "side", "origin/side"]);
    let id = case.oid("c.bin");
    let object = ours.join(".git/lfs/objects").join(&id[..2]).join(&id[2..4]).join(&id);
    std::fs::create_dir_all(object.parent().unwrap()).unwrap();
    std::fs::write(&object, big(9, 40_000)).unwrap();
    let stopped = pick(&git, &ours, &["side~1", "side"]).unwrap();
    assert!(stopped.stop.is_some() && stopped.message.contains("c.bin"), "{}", stopped.message);
    assert!(stopped.message.contains("Continue tries this one again, Skip leaves it out"), "{}", stopped.message);
    let at = git.open(&ours).unwrap();
    let go_on = || git.continue_cherry_pick(&at, None, &Cancel::new());
    // (the damaged one counts as missing now, since this is the first pick of the run: it is asked for)
    case.server.with(|shared| shared.faults.insert(id.clone(), Fault::NotThere));
    let before = state(&ours);
    for _ in 0..2 {
        let said = format!("{:#}", go_on().expect_err("the server lacks it"));
        assert!(said.contains("c.bin") && said.contains("othing was changed"), "{said}");
        assert_eq!(before, state(&ours));
    }
    case.server.with(|shared| shared.faults.clear());
    let done = go_on().unwrap();
    assert!(done.stop.is_none() && done.state.is_none(), "{}", done.message);
    assert_eq!(run(&ours, &["log", "-2", "--format=%s"]), "three\ntwo\n");
    assert_eq!(std::fs::read(ours.join("c.bin")).unwrap(), big(3, 40_000));
    assert_eq!(run(&ours, &["status", "--porcelain"]), "");
}

/// `side` brings `one.txt`, then the pointer `folder/x.dat`, then `three.txt`; no rule says that it is a large file.
/// `rules` can add some to the commit with the number it gets.
fn without_rules(case: &Case, name: &str, rules: &dyn Fn(&Path, usize)) -> PathBuf {
    let folder = case.sandbox.init(name);
    // (hooks as in `uses_git_lfs`, and no filter: a pointer is stored as it is)
    run(&folder, &["config", "core.hooksPath", &text(&folder.join(".git").join("HEAD"))]);
    case.sandbox.write(&folder, "0.txt", "main\n");
    case.sandbox.write(&folder, ".gitattributes", "*.sln eol=crlf\n");
    case.sandbox.commit(&folder, "base");
    run(&folder, &["switch", "--quiet", "-c", "side"]);
    let pointer = run(&case.seed, &["show", "side:c.bin"]);
    for (at, (path, content)) in
        [("one.txt", "1\n"), ("folder/x.dat", pointer.as_str()), ("three.txt", "3\n")].into_iter().enumerate()
    {
        case.sandbox.write(&folder, path, content);
        rules(&folder, at + 1);
        case.sandbox.commit(&folder, &format!("c{}", at + 1));
    }
    run(&folder, &["switch", "--quiet", "main"]);
    run(&folder, &["remote", "add", "origin", &case.server.remote()]);
    folder
}

/// Before the picks are worked out it is asked whether any rule can name a large file. Wherever such a rule can stand, the
/// file is seen before the first pick; without one nothing is asked for, and the pointer is what the file holds.
#[test]
fn a_rule_for_large_files_is_seen_ahead_wherever_it_stands() {
    const RULE: &str = "*.dat filter=lfs -text\n";
    const MACRO: &str = "[attr]large filter=lfs -text\n*.dat large\n";
    let case = longer_case("lfs_pick_rules");
    let git = engine();
    let list = ["side~2", "side~1", "side"];
    let nothing = |_: &Path, _: usize| ();
    let oid = case.oid("c.bin");
    let lacks = || case.server.with(|shared| shared.faults.insert(oid.clone(), Fault::NotThere));

    lacks();
    let plain = without_rules(&case, "plain", &nothing);
    case.server.asked();
    assert!(pick(&git, &plain, &list).unwrap().stop.is_none());
    assert!(std::fs::read_to_string(plain.join("folder/x.dat")).unwrap().starts_with("version https://git-lfs"));
    assert!(case.server.asked().is_empty());

    type Place = fn(&Case, &Path);
    let places: [(&str, Place); 7] = [
        ("info", |_, folder| {
            std::fs::create_dir_all(folder.join(".git/info")).unwrap();
            std::fs::write(folder.join(".git/info/attributes"), MACRO).unwrap();
        }),
        ("setting", |case, folder| {
            case.sandbox.write(&case.seed, "rules-of-the-person", RULE);
            run(folder, &["config", "core.attributesFile", &text(&case.seed.join("rules-of-the-person"))]);
        }),
        ("committed", |case, folder| {
            case.sandbox.write(folder, ".gitattributes", MACRO);
            case.sandbox.commit(folder, "rules");
        }),
        ("nested", |case, folder| {
            case.sandbox.write(folder, "folder/.gitattributes", RULE);
            case.sandbox.commit(folder, "rules");
        }),
        ("version-4", |case, folder| {
            case.sandbox.write(folder, "folder/.gitattributes", RULE);
            case.sandbox.commit(folder, "rules");
            run(folder, &["update-index", "--index-version", "4"]);
        }),
        ("split", |case, folder| {
            case.sandbox.write(folder, "folder/.gitattributes", RULE);
            case.sandbox.commit(folder, "rules");
            run(folder, &["update-index", "--split-index"]);
        }),
        // (the pick reads it, since the index has none there)
        ("untracked", |case, folder| drop(case.sandbox.write(folder, "folder/.gitattributes", RULE))),
    ];
    let mut cases: Vec<(&str, PathBuf)> = Vec::new();
    for (name, place) in places {
        let ours = without_rules(&case, name, &nothing);
        place(&case, &ours);
        cases.push((name, ours));
    }
    cases.push((
        "brought",
        without_rules(&case, "brought", &|folder, at| {
            if at == 1 {
                case.sandbox.write(folder, "folder/.gitattributes", RULE);
            }
        }),
    ));
    for (name, ours) in cases {
        lacks();
        let before = state(&ours);
        let said = match pick(&git, &ours, &list) {
            Err(error) => format!("{error:#}"),
            Ok(done) => panic!("{name}: it is not seen ahead: {}", done.message),
        };
        assert_eq!(before, state(&ours), "{name}");
        assert!(said.contains("folder/x.dat of commit") && said.contains("Nothing was picked"), "{name}: {said}");
        if name == "split" {
            // (the engine reads no index in two files: it refuses the picks themselves)
            continue;
        }
        case.server.with(|shared| shared.faults.clear());
        let done = pick(&git, &ours, &list).unwrap();
        assert!(done.stop.is_none(), "{name}: {}", done.message);
        assert_eq!(std::fs::read(ours.join("folder/x.dat")).unwrap(), big(3, 40_000), "{name}");
    }
}

/// The one rule that is not seen ahead: a commit of the list brings it and a later one takes it away. The picks stop at the
/// commit between them, which names the file, and Continue picks it when the file can be had.
#[test]
fn a_rule_that_comes_and_goes_within_the_list_stops_at_its_commit() {
    let case = longer_case("lfs_pick_comes_and_goes");
    let git = engine();
    let ours = without_rules(&case, "ours", &|folder, at| match at {
        1 => drop(case.sandbox.write(folder, "folder/.gitattributes", "*.dat filter=lfs -text\n")),
        3 => std::fs::remove_file(folder.join("folder/.gitattributes")).unwrap(),
        _ => {}
    });
    let oid = case.oid("c.bin");
    case.server.with(|shared| shared.faults.insert(oid, Fault::NotThere));
    let stopped = pick(&git, &ours, &["side~2", "side~1", "side"]).unwrap();
    assert!(stopped.stop.is_some() && stopped.message.contains("folder/x.dat"), "{}", stopped.message);
    assert_eq!(run(&ours, &["log", "-1", "--format=%s"]), "c1\n");
    case.server.with(|shared| shared.faults.clear());
    let done = git.continue_cherry_pick(&git.open(&ours).unwrap(), None, &Cancel::new()).unwrap();
    assert!(done.stop.is_none(), "{}", done.message);
    assert_eq!(run(&ours, &["log", "-3", "--format=%s"]), "c3\nc2\nc1\n");
    assert_eq!(std::fs::read(ours.join("folder/x.dat")).unwrap(), big(3, 40_000));
}

/// `a.bin` has another content on `main` than on `side`, and the server has both.
fn conflict_case(name: &str) -> Case {
    let case = case(name);
    case.sandbox.write_bytes(&case.seed, "a.bin", &big(21, 2_000_000));
    case.sandbox.commit(&case.seed, "main's");
    for (name, bytes) in stored(&case.seed) {
        case.server.with(|shared| shared.objects.insert(name.rsplit('/').next().unwrap().to_string(), Arc::new(bytes)));
    }
    case
}

/// A clone without any content, stopped at the conflict in `a.bin` by Git: `command` is `merge` or `cherry-pick`.
fn stopped_without_contents(case: &Case, name: &str, command: &str) -> PathBuf {
    let folder = case.clone(name);
    run(&folder, &["branch", "--quiet", "side", "origin/side"]);
    let plain = ["-c", "filter.lfs.process=", "-c", "filter.lfs.smudge=", "-c", "filter.lfs.clean="];
    let mut git = common::command();
    git.current_dir(&folder).args(plain).args(["-c", "filter.lfs.required=false", command, "side"]);
    assert!(!git.output().unwrap().status.success(), "the premise: a conflict");
    assert!(run(&folder, &["status", "--porcelain"]).contains("AA a.bin"));
    let _ = std::fs::remove_dir_all(folder.join(".git/lfs/objects"));
    folder
}

type Told<'a> = Option<&'a dyn Fn(Progress)>;
type Commands = &'static [&'static [&'static str]];
type WayOut = (&'static str, &'static str, Commands, End, Vec<u8>);
type End = fn(&Git, &Path, Told<'_>, &Cancel) -> anyhow::Result<Vec<String>>;

/// The ways out of a conflict: how it began, Git's commands, the engine's, and whose content `a.bin` has then.
fn ends() -> [WayOut; 5] {
    let (mains, sides) = (big(21, 2_000_000), big(1, 3_000_000));
    [
        (
            "abort",
            "merge",
            &[&["merge", "--abort"]],
            |git, at, told, cancel| git.abort_merge(&git.open(at)?, &[], told, cancel),
            mains.clone(),
        ),
        (
            "ours",
            "merge",
            &[&["checkout", "--ours", "--", "a.bin"], &["add", "a.bin"]],
            |git, at, told, cancel| {
                let side = sgd_core::ConflictSide::Ours;
                git.take_conflict_side_with_progress(&git.open(at)?, "a.bin", side, told, cancel)
            },
            mains.clone(),
        ),
        (
            "theirs",
            "merge",
            &[&["checkout", "--theirs", "--", "a.bin"], &["add", "a.bin"]],
            |git, at, told, cancel| {
                let side = sgd_core::ConflictSide::Theirs;
                git.take_conflict_side_with_progress(&git.open(at)?, "a.bin", side, told, cancel)
            },
            sides,
        ),
        (
            "abort a pick",
            "cherry-pick",
            &[&["cherry-pick", "--abort"]],
            |git, at, told, cancel| git.abort_cherry_pick_noticing(&git.open(at)?, told, cancel),
            mains.clone(),
        ),
        (
            "skip",
            "cherry-pick",
            &[&["cherry-pick", "--skip"]],
            |git, at, told, cancel| Ok(git.skip_cherry_pick(&git.open(at)?, told, cancel)?.notices),
            mains,
        ),
    ]
}

/// Whether the end of a conflict is still to come, and everything that one that stops leaves as it was.
fn conflict_state(folder: &Path) -> (State, Vec<Option<Vec<u8>>>) {
    let names = ["MERGE_HEAD", "MERGE_MSG", "CHERRY_PICK_HEAD", "ORIG_HEAD", "AUTO_MERGE"];
    (state(folder), names.iter().map(|name| std::fs::read(folder.join(".git").join(name)).ok()).collect())
}

#[test]
fn the_end_of_a_conflict_downloads_what_git_lfs_downloads() {
    let case = conflict_case("lfs_download_conflict");
    for (what, command, theirs_by, end, content) in ends() {
        let name = what.replace(' ', "-");
        let theirs = stopped_without_contents(&case, &format!("{name}-theirs"), command);
        let ours = stopped_without_contents(&case, &format!("{name}-ours"), command);
        for by_git in theirs_by {
            run(&theirs, by_git);
        }
        case.server.asked();
        let notices = end(&engine(), &ours, None, &Cancel::new()).unwrap();
        assert_eq!(notices, Vec::<String>::new(), "{what}");
        assert!(std::fs::read(ours.join("a.bin")).unwrap() == content, "{what}");
        assert!(files(&ours) == files(&theirs), "{what}: the files differ");
        assert_eq!(run(&ours, &["ls-files", "--stage"]), run(&theirs, &["ls-files", "--stage"]), "{what}");
        assert_eq!(run(&ours, &["status", "--porcelain"]), run(&theirs, &["status", "--porcelain"]), "{what}");
        assert_eq!(batches(&case.server.asked()).len(), 1, "{what}");
    }
}

/// No server keeps a person in a conflict: the file gets its pointer, and the notice says why.
#[test]
fn a_conflict_ends_also_when_the_download_fails() {
    let case = conflict_case("lfs_download_conflict_fails");
    type Trouble = (&'static str, fn(&Case), &'static str);
    let faults: [Trouble; 3] = [
        (
            "not-there",
            |case| {
                let objects: Vec<String> = case.server.with(|shared| shared.objects.keys().cloned().collect());
                case.server.with(|shared| shared.faults.extend(objects.into_iter().map(|oid| (oid, Fault::NotThere))));
            },
            "could not be downloaded from",
        ),
        ("sign-in", |case| case.server.with(|shared| shared.asks_for_a_sign_in = true), "asks for a sign-in"),
        ("nobody", |_| {}, "could not connect to it, or the connection was lost"),
    ];
    for (fault, set, words) in faults {
        set(&case);
        for (what, command, _, end, _) in ends() {
            let ours = stopped_without_contents(&case, &format!("{fault}-{}", what.replace(' ', "-")), command);
            if fault == "nobody" {
                run(&ours, &["remote", "set-url", "origin", "http://127.0.0.1:1/r.git"]);
            }
            let notices =
                end(&engine(), &ours, None, &Cancel::new()).unwrap_or_else(|e| panic!("{fault} {what}: {e:#}"));
            let said = notices.join("\n");
            assert!(
                said.contains("a.bin") && said.contains(words) && said.contains("Download LFS files"),
                "{fault} {what}: {said}"
            );
            assert!(!said.to_lowercase().contains("nothing was changed"), "{fault} {what}: {said}");
            for once in ["a.bin", "could not be downloaded", "The content of"] {
                assert_eq!(said.to_lowercase().matches(&once.to_lowercase()).count(), 1, "{fault} {what}: {said}");
            }
            assert!(text(&ours.join("a.bin")).len() > 1);
            let there = std::fs::read_to_string(ours.join("a.bin")).unwrap();
            assert!(there.starts_with("version https://git-lfs") && !there.contains("<<<<"), "{fault} {what}: {there}");
            assert!(!run(&ours, &["status", "--porcelain"]).contains("AA "), "{fault} {what}");
        }
        case.server.with(|shared| {
            shared.faults.clear();
            shared.asks_for_a_sign_in = false;
        });
    }
}

#[test]
fn a_cancel_in_the_download_leaves_the_conflict_as_it_was() {
    let case = conflict_case("lfs_download_conflict_cancel");
    for (what, command, _, end, content) in ends() {
        let ours = stopped_without_contents(&case, &what.replace(' ', "-"), command);
        let objects: Vec<String> = case.server.with(|shared| shared.objects.keys().cloned().collect());
        case.server.with(|shared| shared.faults.extend(objects.into_iter().map(|oid| (oid, Fault::Stalls))));
        let before = conflict_state(&ours);
        let cancel = Cancel::new();
        let stop = cancel.clone();
        let told = move |progress: Progress| {
            if progress.phase == Progress::LARGE_FILES && progress.percent.is_some_and(|percent| percent > 0) {
                stop.cancel();
            }
        };
        let error = end(&engine(), &ours, Some(&told), &cancel).expect_err("cancelled");
        assert!(sgd_core::is_cancelled(&error), "{what}: {error:#}");
        assert!(before == conflict_state(&ours), "{what}: something changed");
        case.server.with(|shared| shared.faults.clear());
        end(&engine(), &ours, None, &Cancel::new()).unwrap();
        assert!(std::fs::read(ours.join("a.bin")).unwrap() == content, "{what}");
    }
}

/// The way back from a switch that stopped halfway, in a clone whose own large file was never downloaded.
#[test]
fn the_way_back_from_a_stopped_switch_needs_no_server() {
    let case = conflict_case("lfs_download_way_back");
    // before the index is saved, and after it
    let steps = ["worktree:index", "switch:head"];
    for (step, is_there) in steps.iter().flat_map(|step| [(*step, true), (*step, false)]) {
        let ours = case.clone(&format!("{}-{is_there}", step.replace(':', "-")));
        let git = engine();
        let before = files(&ours);
        sgd_core::native_write::set_failpoint(Some(Box::new(move |now| (now == step).then_some(false))));
        let stopped = switch(&git, &ours);
        sgd_core::native_write::set_failpoint(None);
        let error = format!("{:#}", stopped.expect_err("it stops halfway"));
        let at = git.open(&ours).unwrap();
        assert!(git.stopped_switch(&at, &Cancel::new()).unwrap().is_some(), "the premise: {error}");
        assert!(std::fs::read(ours.join("a.bin")).unwrap() == big(1, 3_000_000), "the premise: {error}");
        if !is_there {
            run(&ours, &["remote", "set-url", "origin", "http://127.0.0.1:1/r.git"]);
        }
        let said = git.leave_stopped_switch(&at, &Cancel::new()).unwrap().join("\n");
        assert_eq!(run(&ours, &["status", "--porcelain"]), "", "{said}");
        if is_there {
            assert!(std::fs::read(ours.join("a.bin")).unwrap() == big(21, 2_000_000), "{said}");
        } else {
            assert!(files(&ours) == before && said.contains("a.bin") && said.contains("Download LFS files"), "{said}");
        }
    }
}

/// An abort stopped after its first file, and the content of the next one is gone since: the second try downloads that,
/// and doesn't take the first file for a change of the person's.
#[test]
fn the_second_try_of_an_abort_downloads_what_is_not_here() {
    let case = conflict_case("lfs_download_second_abort");
    let ours = case.clone("ours");
    run(&ours, &["branch", "--quiet", "side", "origin/side"]);
    // (clean in the merge, and before a.bin in the order of the paths)
    run(&ours, &["checkout", "--quiet", "side"]);
    std::fs::write(ours.join("a-first.txt"), "side's\n").unwrap();
    run(&ours, &["add", "a-first.txt"]);
    run(&ours, &["commit", "--quiet", "-m", "first"]);
    run(&ours, &["checkout", "--quiet", "main"]);
    std::fs::write(ours.join("a-first.txt"), "main's\n").unwrap();
    std::fs::write(ours.join("b-main.txt"), "main's\n").unwrap();
    run(&ours, &["add", "."]);
    run(&ours, &["commit", "--quiet", "-m", "main's first"]);
    let mut git = common::command();
    git.current_dir(&ours).args(["merge", "side"]);
    assert!(!git.output().unwrap().status.success(), "the premise: a conflict");
    // the merge's own result for a file without a conflict, which the abort takes back
    std::fs::write(ours.join("b-main.txt"), "merged\n").unwrap();
    run(&ours, &["add", "b-main.txt"]);
    let git = engine();
    let at = git.open(&ours).unwrap();
    let confirmed = ["b-main.txt".to_string()];
    // the first try brings every file back and doesn't save the index
    sgd_core::native_write::set_failpoint(Some(Box::new(|now| (now == "worktree:index").then_some(false))));
    let stopped = git.abort_merge(&at, &confirmed, None, &Cancel::new());
    sgd_core::native_write::set_failpoint(None);
    let error = format!("{:#}", stopped.expect_err("it stops halfway"));
    assert_eq!(std::fs::read_to_string(ours.join("b-main.txt")).unwrap(), "main's\n", "the premise: {error}");
    std::fs::remove_file(ours.join("a.bin")).unwrap();
    let _ = std::fs::remove_dir_all(ours.join(".git/lfs/objects"));
    git.abort_merge(&at, &confirmed, None, &Cancel::new()).unwrap();
    assert!(std::fs::read(ours.join("a.bin")).unwrap() == big(21, 2_000_000));
    assert_eq!(run(&ours, &["status", "--porcelain"]), "");
}

/// The way back has saved the index, and a content that it had is gone: too late to begin again. The file gets its pointer,
/// and nobody is asked a second time.
#[test]
fn the_way_back_asks_nobody_again_once_the_index_is_saved() {
    let case = conflict_case("lfs_download_way_back_once");
    let ours = case.clone("ours");
    let git = engine();
    let pointer = std::fs::read(ours.join("a.bin")).unwrap();
    sgd_core::native_write::set_failpoint(Some(Box::new(|now| (now == "switch:head").then_some(false))));
    let stopped = switch(&git, &ours);
    sgd_core::native_write::set_failpoint(None);
    let error = format!("{:#}", stopped.expect_err("it stops halfway"));
    let at = git.open(&ours).unwrap();
    assert!(git.stopped_switch(&at, &Cancel::new()).unwrap().is_some(), "the premise: {error}");
    case.server.asked();
    let objects = ours.join(".git").join("lfs").join("objects");
    let is_gone = std::rc::Rc::new(std::cell::Cell::new(false));
    let (gone, mut is_saved) = (is_gone.clone(), false);
    sgd_core::native_write::set_failpoint(Some(Box::new(move |now| {
        if now == "index:locked" && is_saved && !gone.replace(true) {
            std::fs::remove_dir_all(&objects).unwrap();
        }
        is_saved |= now == "index:install";
        None
    })));
    let said = git.leave_stopped_switch(&at, &Cancel::new());
    sgd_core::native_write::set_failpoint(None);
    let said = said.unwrap().join("\n");
    assert!(is_gone.get(), "the premise: the index was saved first");
    assert_eq!(batches(&case.server.asked()).len(), 1, "{said}");
    assert!(std::fs::read(ours.join("a.bin")).unwrap() == pointer && said.contains("a.bin"), "{said}");
    assert_eq!(run(&ours, &["status", "--porcelain"]), "", "{said}");
}

/// A clone on `side` whose large files hold their pointers, as after `GIT_LFS_SKIP_SMUDGE=1 git clone`.
fn with_pointers(case: &Case, name: &str) -> PathBuf {
    let folder = case.clone(name);
    let plain = ["-c", "filter.lfs.process=", "-c", "filter.lfs.smudge=", "-c", "filter.lfs.required=false"];
    run(&folder, &[&plain[..], &["switch", "--quiet", "side"]].concat());
    let _ = std::fs::remove_dir_all(folder.join(".git/lfs/objects"));
    assert_eq!(engine().large_files_not_here(&engine().open(&folder).unwrap(), &Cancel::new()).unwrap(), NAMES);
    folder
}

fn contents(git: &Git, folder: &Path) -> anyhow::Result<sgd_core::LargeFilesDownloaded> {
    git.download_large_files(&git.open(folder)?, None, &Cancel::new())
}

fn not_here(folder: &Path) -> Vec<String> {
    let git = engine();
    git.large_files_not_here(&git.open(folder).unwrap(), &Cancel::new()).unwrap()
}

fn is_a_pointer(file: &Path) -> bool {
    std::fs::read(file).unwrap().starts_with(b"version https://git-lfs")
}

#[test]
fn the_large_files_of_a_checkout_are_downloaded_as_git_lfs_does() {
    let case = case("lfs_contents");
    let (ours, theirs) = (with_pointers(&case, "ours"), with_pointers(&case, "theirs"));
    // (a setting that leaves pointers is not meant for one who asks for the contents)
    for folder in [&ours, &theirs] {
        run(folder, &["config", "filter.lfs.process", "git-lfs filter-process --skip"]);
        run(folder, &["config", "filter.lfs.smudge", "git-lfs smudge --skip -- %f"]);
    }
    run(&theirs, &["lfs", "pull"]);
    case.server.asked();
    let git = engine();
    let told = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let hears = told.clone();
    let progress = move |progress: Progress| {
        hears.borrow_mut().push((progress.phase.clone(), progress.percent, progress.can_cancel));
    };
    let done = git.download_large_files(&git.open(&ours).unwrap(), Some(&progress), &Cancel::new()).unwrap();
    assert_eq!((done.written, done.not_downloaded, done.notices), (NAMES.map(String::from).to_vec(), vec![], vec![]));
    assert!(files(&ours) == files(&theirs), "the files differ");
    assert_eq!(run(&ours, &["ls-files", "--stage"]), run(&theirs, &["ls-files", "--stage"]));
    assert_eq!(run(&ours, &["status", "--porcelain"]), "");
    assert_eq!(batches(&case.server.asked()).len(), 1);
    let told = told.borrow();
    assert!(told.iter().any(|(phase, ..)| phase == Progress::LARGE_FILES), "{told:?}");
    assert!(told.iter().any(|(phase, percent, _)| phase == "Updating files" && *percent == Some(100)), "{told:?}");
    assert!(told.iter().all(|(.., can_cancel)| *can_cancel), "{told:?}");
    drop(told);
    // there is nothing more to do
    assert_eq!(not_here(&ours), Vec::<String>::new());
    let before = state(&ours);
    assert_eq!(contents(&git, &ours).unwrap(), sgd_core::LargeFilesDownloaded::default());
    assert!(before == state(&ours) && case.server.asked().is_empty());
}

#[test]
fn what_a_person_changed_or_deleted_gets_no_content() {
    let case = case("lfs_contents_changed");
    let ours = with_pointers(&case, "ours");
    std::fs::write(ours.join("a.bin"), "mine\n").unwrap();
    std::fs::remove_file(ours.join("folder/b.bin")).unwrap();
    std::fs::write(ours.join("0.txt"), "mine too\n").unwrap();
    let status = run(&ours, &["status", "--porcelain"]);
    let done = contents(&engine(), &ours).unwrap();
    assert_eq!(done.written, ["folder/same.bin"]);
    assert_eq!(std::fs::read(ours.join("folder/same.bin")).unwrap(), big(2, 5_000));
    assert_eq!(std::fs::read_to_string(ours.join("a.bin")).unwrap(), "mine\n");
    assert!(!ours.join("folder/b.bin").exists(), "it was deleted");
    assert_eq!(run(&ours, &["status", "--porcelain"]), status);
    // what comes while the files are downloaded is the person's as well
    let ours = with_pointers(&case, "meanwhile");
    let file = ours.join("a.bin");
    let progress = move |progress: Progress| {
        if progress.phase == Progress::LARGE_FILES {
            std::fs::write(&file, "mine\n").unwrap();
        }
    };
    let git = engine();
    let done = git.download_large_files(&git.open(&ours).unwrap(), Some(&progress), &Cancel::new()).unwrap();
    assert_eq!(done.written, &NAMES[1..]);
    assert_eq!(std::fs::read_to_string(ours.join("a.bin")).unwrap(), "mine\n");
}

/// Changed after the list was made: the proof sees it, and no file is written.
#[test]
fn a_change_after_the_list_refuses_the_download() {
    let case = case("lfs_contents_late_change");
    let ours = with_pointers(&case, "ours");
    contents(&engine(), &ours).unwrap();
    // (all contents are in the store, and the files are pointers again)
    let pointers = with_pointers(&case, "pointers");
    std::fs::create_dir_all(pointers.join(".git/lfs")).unwrap();
    std::fs::rename(ours.join(".git/lfs/objects"), pointers.join(".git/lfs/objects")).unwrap();
    let file = pointers.join("folder/b.bin");
    sgd_core::native_write::set_failpoint(Some(Box::new(move |now| {
        if now == "contents:listed" {
            std::fs::write(&file, "mine\n").unwrap();
        }
        None
    })));
    let error = contents(&engine(), &pointers);
    sgd_core::native_write::set_failpoint(None);
    let error = format!("{:#}", error.expect_err("a change"));
    assert!(error.contains("folder/b.bin"), "{error}");
    assert_eq!(std::fs::read_to_string(pointers.join("folder/b.bin")).unwrap(), "mine\n");
    assert!(is_a_pointer(&pointers.join("a.bin")), "{error}");
}

/// What "Download LFS files" leaves alone is named, with the reason.
#[test]
fn what_the_download_leaves_alone_is_named() {
    let case = case("lfs_contents_left");
    let ours = with_pointers(&case, "ours");
    case.sandbox.write(&ours, ".git/info/attributes", "folder/b.bin working-tree-encoding=UTF-16\n");
    run(&ours, &["update-index", "--assume-unchanged", "folder/same.bin"]);
    let pointer = std::fs::read_to_string(ours.join("a.bin")).unwrap();
    let extended = pointer.replace("oid sha256:", &format!("ext-0-made sha256:{}\noid sha256:", "a".repeat(64)));
    std::fs::write(ours.join("a.bin"), &extended).unwrap();
    let blob = run(&ours, &["hash-object", "-w", "--no-filters", "a.bin"]);
    run(&ours, &["update-index", "--cacheinfo", &format!("100644,{},a.bin", blob.trim())]);
    let before = state(&ours);
    let done = contents(&engine(), &ours).unwrap();
    assert_eq!(done.written, Vec::<String>::new());
    assert_eq!(
        done.notices,
        [
            "a.bin needs a Git LFS extension program, which this app does not run; its pointer stays",
            "folder/b.bin also has a text encoding set, so “Download LFS files” leaves it as it is",
            "folder/same.bin is marked “assume unchanged” and keeps its Git LFS pointer",
        ]
    );
    assert!(before.3 == state(&ours).3 && case.server.asked().is_empty());
}

/// A file behind a link is not in this repository, and one that is executable now is the person's change.
#[cfg(unix)]
#[test]
fn a_pointer_behind_a_link_or_with_other_rights_stays() {
    use std::os::unix::fs::PermissionsExt;
    let case = case("lfs_contents_link");
    let ours = with_pointers(&case, "ours");
    let elsewhere = case.sandbox.path(&["elsewhere"]);
    std::fs::rename(ours.join("folder"), &elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, ours.join("folder")).unwrap();
    std::fs::set_permissions(ours.join("a.bin"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let done = contents(&engine(), &ours).unwrap();
    assert_eq!(done.written, Vec::<String>::new());
    assert!(done.notices.len() == 1 && done.notices[0].contains("a.bin"), "{:?}", done.notices);
    assert!(is_a_pointer(&elsewhere.join("b.bin")) && is_a_pointer(&ours.join("a.bin")));
    assert!(case.server.asked().is_empty(), "nobody has to be asked");
}

#[test]
fn a_sparse_checkout_gets_the_contents_inside_only() {
    let case = case("lfs_contents_sparse");
    let ours = with_pointers(&case, "ours");
    run(&ours, &["sparse-checkout", "set", "folder"]);
    run(&ours, &["sparse-checkout", "set", "--no-cone", "/folder/"]);
    assert!(!ours.join("a.bin").exists(), "the premise");
    assert_eq!(contents(&engine(), &ours).unwrap().written, &NAMES[1..]);
    assert!(!ours.join("a.bin").exists());
    assert_eq!(run(&ours, &["status", "--porcelain"]), "");
    // outside the patterns, and there all the same: it counts for Git, and stays with its content
    std::fs::write(ours.join("a.bin"), run(&ours, &["show", ":a.bin"])).unwrap();
    assert_eq!(not_here(&ours), ["a.bin"]);
    assert_eq!(contents(&engine(), &ours).unwrap().written, ["a.bin"]);
    assert_eq!(std::fs::read(ours.join("a.bin")).unwrap(), big(1, 3_000_000));
    assert_eq!(run(&ours, &["status", "--porcelain"]), "");
}

#[test]
fn a_content_that_cannot_be_had_does_not_stop_the_others() {
    let case = case("lfs_contents_partly");
    let git = engine();
    let ours = with_pointers(&case, "ours");
    case.server.with(|shared| shared.faults.insert(case.oid("a.bin"), Fault::NotThere));
    let done = contents(&git, &ours).unwrap();
    assert_eq!(
        (done.written, done.not_downloaded),
        (NAMES[1..].iter().map(|n| n.to_string()).collect(), vec!["a.bin".to_string()])
    );
    let said = done.notices.join("\n");
    let host = format!("127.0.0.1:{}", case.server.port);
    let ends = "Only the Git LFS pointer is there. To try again, use “Download LFS files”";
    assert_eq!(
        said,
        format!(
            "The content of a.bin could not be downloaded from {host}: the server does not have it (its answer: gone). {ends}"
        )
    );
    assert!(!said.to_lowercase().contains("nothing was changed"), "{said}");
    assert!(is_a_pointer(&ours.join("a.bin")));
    assert_eq!(run(&ours, &["status", "--porcelain"]), "");
    assert_eq!(not_here(&ours), ["a.bin"]);
    // two files with one content, which is asked for once, have the same reason, and it is said once
    let two = with_pointers(&case, "two");
    case.server.with(|shared| shared.faults = [(case.oid(NAMES[1]), Fault::NotThere)].into());
    let done = contents(&git, &two).unwrap();
    assert_eq!(
        (done.written, done.not_downloaded),
        (vec!["a.bin".to_string()], NAMES[1..].iter().map(|n| n.to_string()).collect())
    );
    assert_eq!(
        done.notices.join("\n"),
        format!(
            "The content of folder/b.bin, folder/same.bin could not be downloaded from {host}: the server does not have it (its answer: gone). {ends}"
        )
    );
    case.server.with(|shared| shared.faults = [(case.oid("a.bin"), Fault::NotThere)].into());
    // nothing else is missing now: the same is an error, and nothing changes
    let before = state(&ours);
    let error = format!("{:#}", contents(&git, &ours).expect_err("nothing could be had"));
    assert!(error.contains("a.bin") && error.contains("could not be downloaded from"), "{error}");
    assert!(before == state(&ours), "{error}");
    // the server has it again
    case.server.with(|shared| shared.faults.clear());
    assert_eq!(contents(&git, &ours).unwrap().written, ["a.bin"]);
    assert_eq!(not_here(&ours), Vec::<String>::new());
}

#[test]
fn a_sign_in_for_the_contents_is_asked_for_with_nothing_changed() {
    let case = case("lfs_contents_sign_in");
    let git = engine();
    let ours = with_pointers(&case, "ours");
    case.server.with(|shared| shared.asks_for_a_sign_in = true);
    let before = state(&ours);
    let error = contents(&git, &ours).expect_err("a question");
    assert!(sgd_core::needs_sign_in(&error).is_some(), "{error:#}");
    assert!(before == state(&ours));
    // the question comes first also where some contents are here
    let some = with_pointers(&case, "some");
    let oid = case.oid("folder/b.bin");
    let folder = some.join(".git/lfs/objects").join(&oid[..2]).join(&oid[2..4]);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join(&oid), big(2, 5_000)).unwrap();
    let untouched = state(&some);
    let error = contents(&git, &some).expect_err("a question");
    assert!(sgd_core::needs_sign_in(&error).is_some() && untouched == state(&some), "{error:#}");
    // no server at all, and no remote
    case.server.with(|shared| shared.asks_for_a_sign_in = false);
    run(&ours, &["remote", "set-url", "origin", "http://127.0.0.1:1/r.git"]);
    let error = format!("{:#}", contents(&git, &ours).expect_err("nobody answers"));
    assert!(error.contains("could not connect to it, or the connection was lost"), "{error}");
    run(&ours, &["remote", "remove", "origin"]);
    let error = format!("{:#}", contents(&git, &ours).expect_err("no remote"));
    assert!(error.starts_with("Git LFS: the content of 3 files is not in this repository yet (a.bin"), "{error}");
    let ends = "there is no remote to get it from; nothing was changed. Add a remote, or set lfs.url to the address of the \
                server that has it.";
    assert!(error.ends_with(ends), "{error}");
    let after = state(&ours);
    assert!((before.2, before.3, before.4) == (after.2, after.3, after.4), "{error}");
}

/// The settings alone can name the server; `git lfs pull` goes by them as well.
#[test]
fn without_a_remote_the_settings_say_where_the_contents_are() {
    let case = case("lfs_contents_no_remote");
    let git = engine();
    let server = format!("http://127.0.0.1:{}/other", case.server.port);
    let in_the_file = |folder: &Path, text: &str| {
        case.sandbox.write(folder, ".lfsconfig", text);
        run(folder, &["add", ".lfsconfig"]);
        let plain = ["-c", "filter.lfs.process=", "-c", "filter.lfs.clean=", "-c", "filter.lfs.required=false"];
        run(folder, &[&plain[..], &["commit", "--quiet", "-m", "file"]].concat());
    };
    let own = |folder: &Path, key: &str| drop(run(folder, &["config", key, &server]));
    type Sets<'a> = &'a dyn Fn(&Path);
    let ways: [(&str, Sets); 5] = [
        ("url", &|folder| own(folder, "lfs.url")),
        ("origin", &|folder| own(folder, "remote.origin.lfsurl")),
        ("file", &|folder| in_the_file(folder, &format!("[lfs]\n\turl = {server}\n"))),
        ("file-origin", &|folder| in_the_file(folder, &format!("[remote \"origin\"]\n\tlfsurl = {server}\n"))),
        ("default", &|folder| {
            run(folder, &["config", "remote.lfsdefault", "up"]);
            own(folder, "remote.up.lfsurl");
        }),
    ];
    for (name, set) in ways {
        let (ours, theirs) = (with_pointers(&case, name), with_pointers(&case, &format!("{name}-theirs")));
        for folder in [&ours, &theirs] {
            run(folder, &["remote", "remove", "origin"]);
            set(folder);
        }
        run(&theirs, &["lfs", "pull"]);
        case.server.asked();
        let done = contents(&git, &ours).unwrap_or_else(|error| panic!("{name}: {error:#}"));
        assert_eq!(done.written, NAMES, "{name}");
        let asked = case.server.asked();
        assert_eq!(asked[0].path, "/other/objects/batch", "{name}");
        let (ours, theirs) = (files(&ours), files(&theirs));
        assert!(ours == theirs, "{name}");
    }
    // a server that only the repository names is a stranger's: a sign-in says so
    let ours = with_pointers(&case, "stranger");
    run(&ours, &["remote", "remove", "origin"]);
    in_the_file(&ours, &format!("[lfs]\n\turl = {server}\n"));
    case.server.with(|shared| shared.asks_for_a_sign_in = true);
    let error = contents(&git, &ours).expect_err("a question");
    let asks = sgd_core::needs_sign_in(&error).unwrap_or_else(|| panic!("{error:#}"));
    assert_eq!(asks.large_files, Some(sgd_core::LargeFiles::AskedByTheRepository));
}

#[test]
fn a_cancel_leaves_every_file_whole_and_the_next_try_goes_on() {
    let case = case("lfs_contents_cancel");
    let git = engine();
    // in the download
    let ours = with_pointers(&case, "download");
    case.server.with(|shared| shared.faults.insert(case.oid("a.bin"), Fault::Stalls));
    let before = state(&ours);
    let cancel = Cancel::new();
    let stop = cancel.clone();
    let progress = move |progress: Progress| {
        if progress.phase == Progress::LARGE_FILES && progress.percent.is_some_and(|percent| percent > 0) {
            stop.cancel();
        }
    };
    let error = git.download_large_files(&git.open(&ours).unwrap(), Some(&progress), &cancel).expect_err("cancelled");
    assert!(sgd_core::is_cancelled(&error) && before == state(&ours), "{error:#}");
    case.server.with(|shared| shared.faults.clear());
    // while the files are written: the one that is done has its entry, so that Git sees no change
    let ours = with_pointers(&case, "write");
    let cancel = Cancel::new();
    let (stop, mut count) = (cancel.clone(), 0);
    sgd_core::native_write::set_failpoint(Some(Box::new(move |step| {
        count += usize::from(step.starts_with("worktree:create:"));
        if count == 2 {
            stop.cancel();
        }
        None
    })));
    let done = git.download_large_files(&git.open(&ours).unwrap(), None, &cancel);
    sgd_core::native_write::set_failpoint(None);
    let left = not_here(&ours);
    if let Err(error) = done {
        assert!(sgd_core::is_cancelled(&error), "{error:#}");
        assert!(!left.is_empty() && left.len() < NAMES.len(), "the premise: halfway, {left:?}");
    } else {
        panic!("the premise: it was cancelled halfway, {left:?}");
    }
    assert_eq!(run(&ours, &["status", "--porcelain"]), "");
    assert_eq!(contents(&git, &ours).unwrap().written, left);
    assert_eq!((not_here(&ours), run(&ours, &["status", "--porcelain"])), (vec![], String::new()));
}

/// The files are written and the index can't be saved: Git takes them for changed by their size, and the next try finds
/// them.
#[test]
fn files_without_their_entries_get_them_with_the_next_try() {
    let case = case("lfs_contents_killed");
    let git = engine();
    let ours = with_pointers(&case, "ours");
    sgd_core::native_write::set_failpoint(Some(Box::new(|now| (now == "index:install").then_some(false))));
    let stopped = contents(&git, &ours);
    sgd_core::native_write::set_failpoint(None);
    assert!(stopped.is_err());
    assert!(run(&ours, &["status", "--porcelain"]).contains("M a.bin"), "the premise");
    contents(&git, &ours).unwrap();
    assert_eq!(run(&ours, &["status", "--porcelain"]), "");
    assert_eq!(std::fs::read(ours.join("a.bin")).unwrap(), big(1, 3_000_000));
}

/// With the content in the store, so that neither asks a server.
#[test]
fn a_repository_with_sha256_names_gets_its_contents_as_with_git_lfs() {
    let sandbox = sandbox("lfs_contents_sha256");
    let [ours, theirs] = ["ours", "theirs"].map(|name| {
        let folder = sandbox.path(&[name]);
        std::fs::create_dir_all(&folder).unwrap();
        run(&folder, &["init", "--quiet", "--initial-branch=main", "--object-format=sha256"]);
        uses_git_lfs(&folder);
        sandbox.write(&folder, ".gitattributes", "*.bin filter=lfs diff=lfs merge=lfs -text\n");
        sandbox.write_bytes(&folder, "a.bin", &big(1, 2_000_000));
        run(&folder, &["add", "."]);
        run(&folder, &["commit", "--quiet", "-m", "one"]);
        std::fs::remove_file(folder.join("a.bin")).unwrap();
        let plain = ["-c", "filter.lfs.process=", "-c", "filter.lfs.smudge=", "-c", "filter.lfs.required=false"];
        run(&folder, &[&plain[..], &["checkout", "--quiet", "--", "a.bin"]].concat());
        assert!(is_a_pointer(&folder.join("a.bin")), "the premise");
        folder
    });
    run(&theirs, &["lfs", "checkout"]);
    assert_eq!(contents(&engine(), &ours).unwrap().written, ["a.bin"]);
    assert!(files(&ours) == files(&theirs));
    assert_eq!(run(&ours, &["ls-files", "--stage"]), run(&theirs, &["ls-files", "--stage"]));
    assert_eq!(run(&ours, &["status", "--porcelain"]), "");
}

/// Its record would be lost, and with it the way back.
#[test]
fn the_contents_wait_for_a_switch_that_stopped() {
    let case = conflict_case("lfs_contents_stopped");
    let ours = case.clone("ours");
    let git = engine();
    sgd_core::native_write::set_failpoint(Some(Box::new(|now| (now == "switch:head").then_some(false))));
    let stopped = switch(&git, &ours);
    sgd_core::native_write::set_failpoint(None);
    assert!(stopped.is_err());
    std::fs::write(ours.join("folder/b.bin"), run(&ours, &["show", "side:folder/b.bin"])).unwrap();
    let at = git.open(&ours).unwrap();
    let told = git.stopped_switch(&at, &Cancel::new()).unwrap().map(|stopped| format!("{stopped:?}"));
    assert!(told.is_some(), "the premise");
    let before = state(&ours);
    let error = format!("{:#}", contents(&git, &ours).expect_err("a switch has stopped"));
    assert!(before == state(&ours), "{error}");
    assert_eq!(git.stopped_switch(&at, &Cancel::new()).unwrap().map(|stopped| format!("{stopped:?}")), told, "{error}");
}

/// Nothing is set up for Git LFS in the clone: `.gitattributes` alone says which files are its.
#[test]
fn a_clone_names_its_large_files_and_the_contents_come_after_it() {
    let case = case("lfs_contents_clone");
    let ours = case.sandbox.path(&["ours"]);
    let git = engine();
    let from = text(&case.seed);
    let (at, notices) = git.clone_repository_noticing(&from, &ours, None, &Cancel::new(), None).unwrap();
    assert!(!notices.join("\n").contains("Git LFS"), "main has no large file: {notices:?}");
    assert_eq!(git.large_files_not_here(&at, &Cancel::new()).unwrap(), Vec::<String>::new());
    run(&case.seed, &["switch", "--quiet", "side"]);
    let ours = case.sandbox.path(&["side"]);
    let (at, notices) = git.clone_repository_noticing(&from, &ours, None, &Cancel::new(), None).unwrap();
    let said = notices.join("\n");
    assert!(NAMES.iter().all(|name| said.contains(name)) && said.contains("Download LFS files"), "{said}");
    assert_eq!(git.large_files_not_here(&at, &Cancel::new()).unwrap(), NAMES);
    run(&ours, &["remote", "set-url", "origin", &case.server.remote()]);
    assert_eq!(contents(&git, &ours).unwrap().written, NAMES);
    assert!(files(&ours) == files(&case.seed));
    uses_git_lfs(&ours);
    assert_eq!(run(&ours, &["status", "--porcelain"]), "");
}

/// Chosen: the record of a download that stopped can't tell a file that the person deleted after it from one that it left
/// missing. It brings the file back once.
#[test]
fn a_file_deleted_after_a_stopped_download_comes_back_once() {
    let case = case("lfs_contents_deleted_after");
    let git = engine();
    let ours = with_pointers(&case, "ours");
    sgd_core::native_write::set_failpoint(Some(Box::new(|now| (now == "index:install").then_some(false))));
    let stopped = contents(&git, &ours);
    sgd_core::native_write::set_failpoint(None);
    assert!(stopped.is_err(), "the premise");
    std::fs::remove_file(ours.join("a.bin")).unwrap();
    contents(&git, &ours).unwrap();
    assert_eq!(std::fs::read(ours.join("a.bin")).unwrap(), big(1, 3_000_000));
    std::fs::remove_file(ours.join("a.bin")).unwrap();
    assert_eq!(contents(&git, &ours).unwrap(), sgd_core::LargeFilesDownloaded::default());
    assert!(!ours.join("a.bin").exists(), "it was deleted");
}

/// What comes from a server and what is kept of a working file that goes, in a repository that a group shares. The working
/// files are the person's alone.
#[cfg(unix)]
#[test]
fn in_a_shared_repository_the_group_gets_the_contents_too() {
    use std::os::unix::fs::PermissionsExt;
    fn modes(folder: &Path, found: &mut Vec<(bool, u32)>) {
        for entry in std::fs::read_dir(folder).unwrap().flatten() {
            let meta = entry.metadata().unwrap();
            found.push((meta.is_dir(), meta.permissions().mode() & 0o777));
            if meta.is_dir() {
                modes(&entry.path(), found);
            }
        }
    }
    let shared = |folder: &Path, what: &str| {
        let mut found = Vec::new();
        modes(&folder.join(".git/lfs"), &mut found);
        assert!(found.iter().any(|(is_folder, _)| !is_folder), "{what}: the premise");
        for (is_folder, mode) in found {
            assert_eq!(format!("{mode:o}"), if is_folder { "770" } else { "660" }, "{what}");
        }
    };
    let case = case("lfs_shared");
    let git = engine();
    let ours = with_pointers(&case, "ours");
    let _ = std::fs::remove_dir_all(ours.join(".git/lfs"));
    run(&ours, &["config", "core.sharedRepository", "group"]);
    contents(&git, &ours).unwrap();
    shared(&ours, "a download");
    std::fs::write(ours.join("other"), "x").unwrap();
    let mode = |name: &str| std::fs::metadata(ours.join(name)).unwrap().permissions().mode();
    assert_eq!(mode("a.bin"), mode("other"), "a working file");
    std::fs::remove_dir_all(ours.join(".git/lfs")).unwrap();
    // (two threads store them; each has to know the setting)
    sgd_core::native_write::worktree_writer::set_workers(Some(2));
    let switched = git.switch(&git.open(&ours).unwrap(), "main", None, &Cancel::new());
    sgd_core::native_write::worktree_writer::set_workers(None);
    switched.unwrap();
    assert_eq!(stored(&ours).len(), 2, "the premise: they were kept");
    shared(&ours, "files that went");
}

fn add_worktree(git: &Git, at: &Path, folder: &Path, start: Option<&str>) -> anyhow::Result<()> {
    let branch = if start.is_some() { "mine" } else { "side" };
    git.add_worktree(&git.open(at)?, folder, branch, start, None, &Cancel::new())
}

/// What a new worktree adds to the repository: its branches, its folders, and the settings.
fn worktrees_of(git_folder: &Path) -> (String, bool, String) {
    let has_one = std::fs::read_dir(git_folder.join("worktrees")).is_ok_and(|mut entries| entries.next().is_some());
    (run(git_folder, &["for-each-ref"]), has_one, std::fs::read_to_string(git_folder.join("config")).unwrap())
}

#[test]
fn a_new_worktree_downloads_what_git_lfs_downloads_before_it_is_made() {
    let case = case("lfs_download_worktree");
    let git = engine();
    // (of a branch of the remote, and of a branch that is there)
    for (name, start) in [("new", Some("origin/side")), ("existing", None)] {
        let [theirs, ours] = ["theirs", "ours"].map(|side| {
            let folder = case.clone(&format!("{name}-{side}"));
            if start.is_none() {
                run(&folder, &["branch", "--quiet", "side", "origin/side"]);
            }
            (folder.clone(), folder.join(".git"))
        });
        let (oracle, folder) = (case.sandbox.path(&["oracle", name]), case.sandbox.path(&["new", name]));
        case.server.asked();
        let there = text(&oracle);
        match start {
            Some(start) => run(&theirs.0, &["worktree", "add", "--quiet", "-b", "mine", &there, start]),
            None => run(&theirs.0, &["worktree", "add", "--quiet", &there, "side"]),
        };
        let wanted = ids_of(&batches(&case.server.asked()).iter().map(|asked| asked.body.clone()).collect::<String>());
        // (and no hook hears of a branch or a HEAD that is taken back for the download)
        let hooks = case.sandbox.path(&[&format!("{name}-hooks")]);
        std::fs::create_dir_all(&hooks).unwrap();
        let heard = hooks.join("heard");
        let hook = format!("#!/bin/sh\n[ \"$1\" = prepared ] && echo once >> '{}'\nexit 0\n", text(&heard));
        common::write_hook(hooks.join("reference-transaction"), hook).unwrap();
        run(&ours.0, &["config", "core.hooksPath", &text(&hooks)]);
        // nothing is made while it downloads
        let before = worktrees_of(&ours.1);
        let seen = Arc::new(Mutex::new(None));
        let (tell, at, new) = (seen.clone(), ours.1.clone(), folder.clone());
        case.server.with(|shared| {
            shared.meanwhile.push(Box::new(move || *tell.lock().unwrap() = Some((worktrees_of(&at), new.exists()))));
        });
        add_worktree(&git, &ours.0, &folder, start).unwrap();
        assert_eq!(seen.lock().unwrap().take(), Some((before, false)), "{name}");
        let times = std::fs::read_to_string(&heard).unwrap().lines().count();
        assert_eq!(times, if start.is_some() { 2 } else { 1 }, "{name}: the new branch, and HEAD");
        let asked = case.server.asked();
        assert_eq!(batches(&asked).len(), 1, "{name}");
        assert_eq!(ids_of(&batches(&asked)[0].body), wanted, "{name}");
        assert_eq!(files(&folder), files(&oracle), "{name}");
        assert_eq!(files(&ours.1.join("lfs/objects")), files(&theirs.1.join("lfs/objects")), "{name}");
        assert_eq!(run(&folder, &["status", "--porcelain"]), "", "{name}");
    }
}

/// Beside a sparse checkout only the large files inside are asked for: any request for another one fails here.
#[test]
fn a_new_worktree_asks_for_no_large_file_that_it_leaves_out() {
    let case = case("lfs_download_worktree_sparse");
    let git = engine();
    let (ours, folder) = (case.clone("ours"), case.sandbox.path(&["new"]));
    let all: Vec<String> = NAMES.iter().map(|name| case.oid(name)).collect();
    let inside = NAMES[1];
    run(&ours, &["config", "core.sparseCheckout", "true"]);
    std::fs::write(ours.join(".git/info/sparse-checkout"), format!("/{inside}\n/.gitattributes\n")).unwrap();
    case.server.with(|shared| {
        for oid in all.iter().filter(|oid| **oid != case.oid(inside)) {
            shared.faults.insert(oid.clone(), Fault::NotThere);
        }
    });
    case.server.asked();
    add_worktree(&git, &ours, &folder, Some("origin/side")).unwrap();
    let asked = case.server.asked();
    let wanted = ids_of(&batches(&asked).iter().map(|asked| asked.body.clone()).collect::<String>());
    assert!(wanted.iter().any(|oid| *oid == case.oid(inside)) && wanted.len() == 1, "{wanted:?}");
    assert_eq!(std::fs::read(folder.join(inside)).unwrap(), big(2, 5_000));
    for name in NAMES.iter().filter(|name| **name != inside) {
        assert!(!folder.join(name).exists(), "{name}");
    }
    assert_eq!(run(&folder, &["status", "--porcelain"]), "");
}

#[test]
fn a_new_worktree_without_its_large_files_is_not_made() {
    let case = case("lfs_download_worktree_not");
    let git = engine();
    let (ours, folder) = (case.clone("ours"), case.sandbox.path(&["new"]));
    let before = (state(&ours), worktrees_of(&ours.join(".git")));
    let unchanged = |what: &str| {
        assert!(!folder.exists() && before == (state(&ours), worktrees_of(&ours.join(".git"))), "{what}");
    };
    let long = case.oid(NAMES[0]);
    case.server.with(|shared| shared.faults.insert(long.clone(), Fault::NotThere));
    let error =
        format!("{:#}", add_worktree(&git, &ours, &folder, Some("origin/side")).expect_err("not on the server"));
    assert!(error.contains(NAMES[0]), "{error}");
    unchanged(&error);

    case.server.with(|shared| {
        shared.faults.clear();
        shared.asks_for_a_sign_in = true;
    });
    let error = add_worktree(&git, &ours, &folder, Some("origin/side")).expect_err("a question");
    assert!(sgd_core::needs_sign_in(&error).is_some(), "{error:#}");
    unchanged("a sign-in");

    case.server.with(|shared| {
        shared.asks_for_a_sign_in = false;
        shared.faults.insert(long.clone(), Fault::Stalls);
    });
    let cancel = Cancel::new();
    let stop = cancel.clone();
    let told = move |progress: Progress| {
        if progress.phase == Progress::LARGE_FILES && progress.percent.is_some_and(|percent| percent > 0) {
            stop.cancel();
        }
    };
    let location = git.open(&ours).unwrap();
    let error = git.add_worktree(&location, &folder, "mine", Some("origin/side"), Some(&told), &cancel);
    let error = error.expect_err("cancelled");
    assert!(sgd_core::is_cancelled(&error), "{error:#}");
    unchanged("a Cancel");

    // the next try goes on with the part
    case.server.with(|shared| shared.faults.clear());
    case.server.asked();
    add_worktree(&git, &ours, &folder, Some("origin/side")).unwrap();
    let asked = case.server.asked();
    assert!(asked.iter().find(|asked| asked.path.ends_with(&long)).unwrap().headers.contains_key("range"));
    assert!(std::fs::read(folder.join(NAMES[0])).unwrap() == big(1, 3_000_000));
    assert_eq!(run(&folder, &["status", "--porcelain"]), "");
}

/// The look ahead goes by the size of an object. One that is damaged is found when its file is written: the worktree is
/// taken back, and made again with the content from the server.
#[test]
fn a_damaged_object_is_downloaded_again_for_a_new_worktree() {
    let case = case("lfs_download_worktree_damaged");
    let git = engine();
    let (ours, folder) = (case.clone("ours"), case.sandbox.path(&["new"]));
    let oid = case.oid(NAMES[1]);
    let below = ours.join(".git/lfs/objects").join(&oid[..2]).join(&oid[2..4]);
    std::fs::create_dir_all(&below).unwrap();
    std::fs::write(below.join(&oid), big(9, 5_000)).unwrap();
    add_worktree(&git, &ours, &folder, Some("origin/side")).unwrap();
    assert_eq!(std::fs::read(folder.join(NAMES[1])).unwrap(), big(2, 5_000));
    assert_eq!(run(&folder, &["status", "--porcelain"]), "");
    assert_eq!(std::fs::read_dir(ours.join(".git/worktrees")).unwrap().count(), 1);
}

/// A repository with the submodule `part`, whose recorded commit is `side`'s; `side` names the server in `.lfsconfig`. The
/// submodule is at `main`, or not there at all.
fn with_a_submodule(case: &Case, name: &str, populated: bool) -> PathBuf {
    if !run(&case.seed, &["ls-tree", "--name-only", "side"]).contains(".lfsconfig") {
        run(&case.seed, &["switch", "--quiet", "side"]);
        let server = format!("[lfs]\n\turl = http://127.0.0.1:{}/large\n", case.server.port);
        case.sandbox.write(&case.seed, ".lfsconfig", &server);
        case.sandbox.commit(&case.seed, "where the large files are");
        run(&case.seed, &["switch", "--quiet", "main"]);
    }
    let first = case.sandbox.init(&format!("{name}-first"));
    let allow = ["-c", "protocol.file.allow=always"];
    run(&first, &[&allow[..], &["submodule", "add", "--quiet", &text(&case.seed), "part"]].concat());
    run_with(&[("GIT_LFS_SKIP_SMUDGE", "1")], &first.join("part"), &["checkout", "--quiet", "--detach", "origin/side"]);
    case.sandbox.commit(&first, "with the submodule");
    if populated {
        run(&first.join("part"), &["checkout", "--quiet", "--detach", "origin/main"]);
        return first;
    }
    let folder = case.sandbox.path(&[name]);
    run(first.parent().unwrap(), &["clone", "--quiet", &text(&first), &text(&folder)]);
    folder
}

fn update(
    git: &Git,
    folder: &Path,
    cancel: &Cancel,
    progress: Option<&dyn Fn(Progress)>,
) -> anyhow::Result<Vec<String>> {
    git.initialize_submodules(&git.open(folder)?, &["part".to_string()], progress, cancel)
}

/// The files of the submodule's folder, its HEAD, and what is in the folder of the submodules' repositories.
#[derive(PartialEq)]
struct Submodule(Vec<(String, Vec<u8>)>, Option<String>, Vec<String>);

fn submodule(outer: &Path) -> Submodule {
    let modules = outer.join(".git/modules");
    let head = std::fs::read_to_string(modules.join("part/HEAD")).ok();
    let names = std::fs::read_dir(&modules).into_iter().flatten().flatten();
    Submodule(
        files(&outer.join("part")),
        head,
        names.map(|entry| entry.file_name().to_string_lossy().into_owned()).collect(),
    )
}

#[test]
fn a_submodule_gets_its_large_files_from_its_own_server() {
    let case = case("lfs_download_submodule");
    let git = engine();
    for populated in [true, false] {
        let ours = with_a_submodule(&case, &format!("ours-{populated}"), populated);
        case.server.asked();
        update(&git, &ours, &Cancel::new(), None).unwrap();
        let part = ours.join("part");
        for (name, bytes) in NAMES.iter().zip([big(1, 3_000_000), big(2, 5_000), big(2, 5_000)]) {
            assert!(std::fs::read(part.join(name)).unwrap() == bytes, "{name}, {populated}");
        }
        let asked = case.server.asked();
        assert_eq!(batches(&asked).len(), 1, "{populated}");
        assert_eq!(batches(&asked)[0].path, "/large/objects/batch");
        assert_eq!(files(&ours.join(".git/modules/part/lfs/objects")).len(), 2);
        uses_git_lfs(&part);
        assert_eq!(run(&part, &["status", "--porcelain"]) + &run(&ours, &["status", "--porcelain"]), "", "{populated}");
    }
}

#[test]
fn a_submodule_without_its_large_files_stays_as_it_was() {
    let case = case("lfs_download_submodule_not");
    let git = engine();
    let long = case.oid(NAMES[0]);
    for populated in [true, false] {
        let ours = with_a_submodule(&case, &format!("ours-{populated}"), populated);
        let before = submodule(&ours);
        case.server.with(|shared| shared.faults.insert(long.clone(), Fault::NotThere));
        let error = format!("{:#}", update(&git, &ours, &Cancel::new(), None).expect_err("not on the server"));
        assert!(error.contains(NAMES[0]) && !error.contains("nothing was changed"), "{error}");
        assert!(before == submodule(&ours), "{populated}: {error}");

        case.server.with(|shared| {
            shared.faults.insert(long.clone(), Fault::Stalls);
            shared.asks_for_a_sign_in = true;
        });
        let error = update(&git, &ours, &Cancel::new(), None).expect_err("a question");
        let asks = sgd_core::needs_sign_in(&error).unwrap_or_else(|| panic!("{error:#}"));
        assert_eq!(asks.large_files, Some(sgd_core::LargeFiles::AskedByTheRepository));
        assert!(before == submodule(&ours), "{populated}: a sign-in");

        case.server.with(|shared| shared.asks_for_a_sign_in = false);
        let cancel = Cancel::new();
        let stop = cancel.clone();
        let told = move |progress: Progress| {
            if progress.phase == Progress::LARGE_FILES && progress.percent.is_some_and(|percent| percent > 0) {
                stop.cancel();
            }
        };
        let error = update(&git, &ours, &cancel, Some(&told)).expect_err("cancelled");
        assert!(sgd_core::is_cancelled(&error), "{populated}: {error:#}");
        assert!(before == submodule(&ours), "{populated}: a Cancel");

        case.server.with(|shared| shared.faults.clear());
        update(&git, &ours, &Cancel::new(), None).unwrap();
        assert!(std::fs::read(ours.join("part").join(NAMES[0])).unwrap() == big(1, 3_000_000), "{populated}");
    }
}

/// The look for waiting files leaves out the folders where nothing can say `filter=lfs`. A rule counts wherever it stands, and
/// a pointer without one is a file like any other.
#[test]
fn a_waiting_file_is_found_wherever_its_rule_stands() {
    let case = case("lfs_waiting_rules");
    let pointer = run(&case.seed, &["show", "side:a.bin"]);
    let named = ["a.bin", "folder/b.bin", "folder/deep/c.bin", "other/d.bin", "z.txt"];
    let personal = case.sandbox.path(&["personal"]);
    std::fs::write(&personal, "deep/*.bin filter=lfs\n**/other/* filter=lfs\n").unwrap();
    type Prepare<'a> = &'a dyn Fn(&Path);
    let write = |folder: &Path, name: &str, said: &str| drop(case.sandbox.write(folder, name, said));
    let rows: [(&str, Prepare, &[&str]); 11] = [
        ("no rule", &|_| {}, &[]),
        (
            "other rules",
            &|at| write(at, ".gitattributes", "*.bin -text filter\n* filter=lfsx\n[attr]lfs diff=lfs\n"),
            &[],
        ),
        ("the top's", &|at| write(at, ".gitattributes", "*.bin filter=lfs\n"), &named[..4]),
        ("one folder's", &|at| write(at, "folder/.gitattributes", "*.bin filter=lfs\n"), &named[1..3]),
        ("a deep folder's", &|at| write(at, "folder/deep/.gitattributes", "* filter=lfs\n"), &named[2..3]),
        (
            "a macro",
            &|at| {
                write(at, ".gitattributes", "[attr]large filter=lfs\n");
                write(at, "other/.gitattributes", "d.bin large\n");
            },
            &named[3..4],
        ),
        (
            "a macro of the repository's own file",
            &|at| {
                std::fs::create_dir_all(at.join(".git/info")).unwrap();
                write(at, ".git/info/attributes", "[attr]large filter=lfs\n");
                write(at, "folder/.gitattributes", "b.bin large\n");
            },
            &named[1..2],
        ),
        (
            "taken back below",
            &|at| {
                write(at, ".gitattributes", "*.bin filter=lfs\n");
                write(at, "folder/.gitattributes", "b.bin !filter\n");
            },
            &[named[0], named[2], named[3]],
        ),
        (
            "the repository's own file",
            &|at| {
                std::fs::create_dir_all(at.join(".git/info")).unwrap();
                write(at, ".git/info/attributes", "z.txt filter=lfs\n");
            },
            &named[4..],
        ),
        ("the person's file", &|at| drop(run(at, &["config", "core.attributesFile", &text(&personal)])), &named[3..4]),
        (
            "only in the index",
            &|at| {
                write(at, "folder/.gitattributes", "*.bin filter=lfs\n");
                run(at, &["add", "folder/.gitattributes"]);
                std::fs::remove_file(at.join("folder/.gitattributes")).unwrap();
            },
            &named[1..3],
        ),
    ];
    for (at, (what, prepare, wanted)) in rows.into_iter().enumerate() {
        let folder = case.sandbox.init(&format!("r{at}"));
        for name in named {
            case.sandbox.write(&folder, name, &pointer);
        }
        case.sandbox.commit(&folder, "pointers without a rule");
        prepare(&folder);
        // (from the disk first and then the index, as Git reads them for a file that it looks at)
        let said = run(&folder, &[&["check-attr", "filter", "--"], &named[..]].concat());
        let of_git: Vec<&str> = said.lines().filter_map(|line| line.strip_suffix(": filter: lfs")).collect();
        assert_eq!(of_git, wanted, "{what}: the premise");
        assert_eq!(not_here(&folder), wanted, "{what}");
    }
}

/// All that a server was asked for, each once.
fn asked_for(server: &Server) -> Vec<String> {
    let mut ids: Vec<String> = batches(&server.asked()).iter().flat_map(|asked| ids_of(&asked.body)).collect();
    ids.sort();
    ids.dedup();
    ids
}

/// Which of the files of `side` have their content, as their places in [`NAMES`].
fn with_content(folder: &Path) -> Vec<usize> {
    (0..NAMES.len()).filter(|at| !is_a_pointer(&folder.join(NAMES[*at]))).collect()
}

fn set(folder: &Path, settings: &[(&str, &str)]) {
    for (key, value) in settings {
        run(folder, &["config", key, value]);
    }
}

fn lfsconfig(case: &Case, text: &str) {
    run(&case.seed, &["switch", "--quiet", "side"]);
    case.sandbox.write(&case.seed, ".lfsconfig", text);
    case.sandbox.commit(&case.seed, "which files are wanted");
    run(&case.seed, &["switch", "--quiet", "main"]);
}

const EXCLUDE: &str = "lfs.fetchexclude";
const INCLUDE: &str = "lfs.fetchinclude";

#[test]
fn a_switch_leaves_out_the_files_that_git_lfs_leaves_out() {
    let case = case("lfs_left_out_switch");
    let git = engine();
    let round = |name: &str, own: &[(&str, &str)], wanted: &[usize]| {
        let [theirs, ours] = ["theirs", "ours"].map(|side| case.clone(&format!("{name}-{side}")));
        set(&theirs, own);
        set(&ours, own);
        run(&theirs, &["switch", "--quiet", "side"]);
        let of_git_lfs = asked_for(&case.server);
        assert_eq!(switch(&git, &ours).unwrap(), Vec::<String>::new(), "{name}: nothing is said");
        assert_eq!(asked_for(&case.server), of_git_lfs, "{name}");
        assert_eq!((with_content(&theirs), with_content(&ours)), (wanted.to_vec(), wanted.to_vec()), "{name}");
        assert_eq!(files(&ours), files(&theirs), "{name}");
        assert_eq!(run(&ours, &["status", "--porcelain"]), "", "{name}");
        assert!(git.status(&git.open(&ours).unwrap()).unwrap().changes.is_empty(), "{name}");
        assert_eq!(not_here(&ours), Vec::<String>::new(), "{name}: nothing to download");
    };
    round("exclude", &[(EXCLUDE, "folder")], &[0]);
    round("include", &[(INCLUDE, "a.bin, *.txt")], &[0]);
    round("both", &[(INCLUDE, "*.bin"), (EXCLUDE, "folder")], &[0]);
    round("all", &[(EXCLUDE, "*")], &[]);
    lfsconfig(&case, "[lfs]\n\tfetchexclude = folder\n");
    round("file", &[], &[0]);
    round("own-before-the-file", &[(EXCLUDE, "a.bin")], &[1, 2]);
    round("own-empty", &[(EXCLUDE, "")], &[0, 1, 2]);
    round("one-of-each", &[(INCLUDE, "*.txt")], &[]);
}

/// The commit that is switched to says which files are wanted. (git-lfs goes by the `.lfsconfig` of the branch that is left.)
#[test]
fn the_lfsconfig_of_the_branch_that_is_left_does_not_count() {
    let case = case("lfs_left_out_leaving");
    let ours = case.clone("ours");
    case.sandbox.write(&ours, ".lfsconfig", "[lfs]\n\tfetchexclude = *.bin\n");
    case.sandbox.commit(&ours, "only here");
    switch(&engine(), &ours).unwrap();
    assert_eq!(with_content(&ours), [0, 1, 2]);
    // a list that nobody can read is no list without files
    lfsconfig(&case, "[lfs\n\tfetchexclude = *.bin\n");
    stops(&engine(), &case.clone("broken"), &[".lfsconfig"]);
    // and neither is a part of one: in the commit, in the working folder, and for "Download LFS files"
    lfsconfig(&case, &format!("[lfs]\n\tfetchexclude = a.bin\n{}\tfetchexclude = folder\n", "#\n".repeat(600_000)));
    let ours = case.clone("long");
    stops(&engine(), &ours, &[".lfsconfig", "longer than"]);
    std::fs::write(ours.join(".lfsconfig"), run(&case.seed, &["show", "side:.lfsconfig"])).unwrap();
    let error = format!("{:#}", contents(&engine(), &with_pointers_and(&case, "long-file", &ours)).unwrap_err());
    assert!(error.contains("longer than") && error.contains("nothing was changed"), "{error}");
    assert!(case.server.asked().is_empty());
}

/// A checkout whose files are pointers, with the `.lfsconfig` that is in `from`.
fn with_pointers_and(case: &Case, name: &str, from: &Path) -> PathBuf {
    lfsconfig(case, "[lfs]\n");
    let folder = with_pointers(case, name);
    std::fs::copy(from.join(".lfsconfig"), folder.join(".lfsconfig")).unwrap();
    case.server.asked();
    folder
}

/// What only has the name of the file says nothing: here a link, whose text would be a list.
#[test]
fn a_link_named_lfsconfig_leaves_nothing_out() {
    let case = case("lfs_left_out_link");
    run(&case.seed, &["switch", "--quiet", "side"]);
    let list = case.sandbox.path(&["list"]);
    std::fs::write(&list, "[lfs]\n\tfetchexclude = folder\n").unwrap();
    let id = run(&case.seed, &["hash-object", "-w", &text(&list)]);
    run(&case.seed, &["update-index", "--add", "--cacheinfo", &format!("120000,{},.lfsconfig", id.trim())]);
    run(&case.seed, &["commit", "--quiet", "-m", "a link"]);
    run(&case.seed, &["reset", "--quiet", "--hard"]);
    run(&case.seed, &["switch", "--quiet", "main"]);
    let ours = case.clone("ours");
    run(&ours, &["config", "core.symlinks", "false"]);
    switch(&engine(), &ours).unwrap();
    assert_eq!(with_content(&ours), [0, 1, 2]);
}

#[test]
fn a_pull_a_worktree_and_a_submodule_leave_out_what_git_lfs_leaves_out() {
    let case = case("lfs_left_out_others");
    let git = engine();
    let server = format!("[lfs]\n\turl = http://127.0.0.1:{}/large\n\tfetchexclude = folder\n", case.server.port);
    lfsconfig(&case, &server);

    let [theirs, ours] = ["worktree-theirs", "worktree-ours"].map(|name| case.clone(name));
    let [oracle, new] = ["oracle", "new"].map(|name| case.sandbox.path(&[name]));
    run(&theirs, &["worktree", "add", "--quiet", "-b", "mine", &text(&oracle), "origin/side"]);
    let of_git_lfs = asked_for(&case.server);
    add_worktree(&git, &ours, &new, Some("origin/side")).unwrap();
    assert_eq!((with_content(&new), asked_for(&case.server)), (vec![0], of_git_lfs));
    assert_eq!(files(&new), files(&oracle));
    assert_eq!(run(&new, &["status", "--porcelain"]), "");

    // (the settings of the outer repository are not the submodule's)
    let [theirs, ours] = ["outer-theirs", "outer-ours"].map(|name| with_a_submodule(&case, name, false));
    set(&theirs, &[(EXCLUDE, "a.bin")]);
    set(&ours, &[(EXCLUDE, "a.bin")]);
    let lfs = ["-c", "filter.lfs.process=git-lfs filter-process", "-c", "filter.lfs.smudge=git-lfs smudge -- %f"];
    case.server.asked();
    let update_of_git = ["-c", "protocol.file.allow=always", "submodule", "update", "--quiet", "--init"];
    run(&theirs, &[&lfs[..], &update_of_git].concat());
    let of_git_lfs = asked_for(&case.server);
    update(&git, &ours, &Cancel::new(), None).unwrap();
    assert_eq!((with_content(&ours.join("part")), asked_for(&case.server)), (vec![0], of_git_lfs));
    assert_eq!(files(&ours.join("part")), files(&theirs.join("part")));

    let theirs = case.clone("pull-theirs");
    let ours = behind(&case, "pull-ours");
    run(&theirs, &["remote", "set-url", "origin", &text(&case.seed)]);
    run(&theirs, &["config", "lfs.url", &format!("{}/info/lfs", case.server.remote())]);
    case.server.asked();
    run(&theirs, &["pull", "--quiet"]);
    let of_git_lfs = asked_for(&case.server);
    pull(&git, &ours).unwrap();
    assert_eq!((with_content(&ours), asked_for(&case.server)), (vec![0], of_git_lfs));
    assert_eq!(files(&ours), files(&theirs));
    assert_eq!(run(&ours, &["status", "--porcelain"]), "");
}

#[test]
fn the_download_names_the_setting_that_leaves_files_out() {
    let case = case("lfs_left_out_contents");
    let git = engine();
    let [theirs, ours] = ["theirs", "ours"].map(|name| with_pointers(&case, name));
    set(&theirs, &[(EXCLUDE, "folder")]);
    set(&ours, &[(EXCLUDE, "folder")]);
    assert_eq!(not_here(&ours), ["a.bin"]);
    case.server.asked();
    run(&theirs, &["lfs", "pull"]);
    let of_git_lfs = asked_for(&case.server);
    let done = contents(&git, &ours).unwrap();
    assert_eq!((done.written, done.not_downloaded), (vec!["a.bin".to_string()], vec![]));
    assert_eq!(done.notices, ["2 files are left out by lfs.fetchexclude: only the Git LFS pointer is there"]);
    assert_eq!(asked_for(&case.server), of_git_lfs);
    assert_eq!(files(&ours), files(&theirs));
    // the button has nothing more to do, and who uses it all the same is told again
    assert_eq!(not_here(&ours), Vec::<String>::new());
    let before = state(&ours);
    let done = contents(&git, &ours).unwrap();
    assert_eq!((done.written.len(), done.notices.len()), (0, 1));
    assert!(before == state(&ours) && case.server.asked().is_empty());

    // a damaged content is as good as none, and one that is here is written
    let oid = case.oid(NAMES[1]);
    let object = ours.join(".git/lfs/objects").join(&oid[..2]).join(&oid[2..4]).join(&oid);
    std::fs::create_dir_all(object.parent().unwrap()).unwrap();
    std::fs::write(&object, big(9, 5_000)).unwrap();
    assert_eq!(contents(&git, &ours).unwrap().written, Vec::<String>::new());
    std::fs::write(&object, big(2, 5_000)).unwrap();
    assert_eq!(not_here(&ours), &NAMES[1..]);
    let done = contents(&git, &ours).unwrap();
    assert_eq!((done.written, done.notices), (NAMES[1..].iter().map(|name| name.to_string()).collect(), vec![]));
    assert!(case.server.asked().is_empty());
    assert_eq!(run(&ours, &["status", "--porcelain"]), "");

    let ours = with_pointers(&case, "file");
    case.sandbox.write(&ours, ".lfsconfig", "[lfs]\n\tfetchinclude = a.bin\n");
    let said = contents(&git, &ours).unwrap().notices;
    let wanted =
        "2 files are left out by lfs.fetchinclude in the repository's .lfsconfig: only the Git LFS pointer is there";
    assert_eq!(said, [wanted]);
    assert_eq!(with_content(&ours), [0]);
}

/// Who clones did not choose what the repository leaves out, and learns it once.
#[test]
fn a_clone_says_what_the_repository_leaves_out() {
    let case = case("lfs_left_out_clone");
    let git = engine();
    lfsconfig(&case, "[lfs]\n\tfetchexclude = folder\n");
    run(&case.seed, &["switch", "--quiet", "side"]);
    for own_writer in [false, true] {
        sgd_core::set_clone_own_writer_for_tests(Some(own_writer));
        let ours = case.sandbox.path(&[&format!("ours-{own_writer}")]);
        let cloned = git.clone_repository_noticing(&text(&case.seed), &ours, None, &Cancel::new(), None);
        sgd_core::set_clone_own_writer_for_tests(None);
        let (at, notices) = cloned.unwrap();
        let said = notices.join("\n");
        let wanted =
            "2 files are left out by lfs.fetchexclude in the repository's .lfsconfig: only the Git LFS pointer";
        assert!(said.contains(wanted), "{own_writer}: {said}");
        assert!(said.contains("1 file uses Git LFS (a.bin)") && !said.contains("b.bin"), "{own_writer}: {said}");
        assert_eq!(git.large_files_not_here(&at, &Cancel::new()).unwrap(), ["a.bin"]);
        assert!(is_a_pointer(&ours.join(NAMES[1])));
    }
}

/// Chosen: git-lfs writes the pointer of a file that is left out also where the content is here, so that a file that the
/// person made and committed turns into a pointer at the next switch. Here it stays what it was. Both kinds are unchanged
/// files, for Git as for the app, and nothing that goes over all files makes a new entry of one.
#[test]
fn a_content_that_is_here_is_written_and_neither_kind_looks_changed() {
    let case = case("lfs_left_out_here");
    let git = engine();
    let [theirs, ours] = ["theirs", "ours"].map(|name| {
        let folder = case.clone(name);
        set(&folder, &[(EXCLUDE, "*.bin")]);
        run(&folder, &["switch", "--quiet", "side"]);
        case.sandbox.write_bytes(&folder, "mine.bin", &big(5, 7_000));
        case.sandbox.commit(&folder, "a large file of my own");
        run(&folder, &["switch", "--quiet", "main"]);
        folder
    });
    case.server.asked();
    run(&theirs, &["switch", "--quiet", "side"]);
    assert!(is_a_pointer(&theirs.join("mine.bin")), "the premise: git-lfs");
    switch(&git, &ours).unwrap();
    assert!(std::fs::read(ours.join("mine.bin")).unwrap() == big(5, 7_000));
    assert_eq!(with_content(&ours), [] as [usize; 0]);
    assert!(case.server.asked().is_empty());

    // (it is here also when another file with the same content was wanted)
    let [one, other] = ["same-theirs", "same-ours"].map(|name| case.clone(name));
    set(&one, &[(EXCLUDE, "same.bin")]);
    set(&other, &[(EXCLUDE, "same.bin")]);
    run(&one, &["switch", "--quiet", "side"]);
    let of_git_lfs = asked_for(&case.server);
    switch(&git, &other).unwrap();
    assert_eq!(asked_for(&case.server), of_git_lfs);
    assert_eq!((with_content(&one), with_content(&other)), (vec![0, 1], vec![0, 1, 2]));
    assert_eq!(run(&other, &["status", "--porcelain"]), "");

    let location = git.open(&ours).unwrap();
    let entries = run(&ours, &["ls-files", "--stage"]);
    let large =
        |entries: &str| entries.lines().filter(|line| line.ends_with(".bin")).map(String::from).collect::<Vec<_>>();
    let touch = || {
        for name in NAMES.iter().chain(&["mine.bin"]) {
            let file = std::fs::File::options().write(true).open(ours.join(name)).unwrap();
            file.set_modified(SystemTime::now() - Duration::from_secs(100)).unwrap();
        }
    };
    let unchanged = |step: &str| {
        assert_eq!(large(&run(&ours, &["ls-files", "--stage"])), large(&entries), "{step}");
        assert_eq!(with_content(&ours), [] as [usize; 0], "{step}");
        assert!(std::fs::read(ours.join("mine.bin")).unwrap() == big(5, 7_000), "{step}");
    };
    touch();
    assert!(git.status(&location).unwrap().changes.is_empty());
    assert_eq!(run(&ours, &["status", "--porcelain"]), "");
    touch();
    run(&ours, &["add", "--all"]);
    unchanged("Git's add");
    touch();
    std::fs::write(ours.join("0.txt"), "changed\n").unwrap();
    git.stash(&location, Some("mine"), true, &Cancel::new()).unwrap();
    unchanged("a stash");
    assert_eq!(run(&ours, &["stash", "show", "--name-only", "stash@{0}"]).trim(), "0.txt");
    apply(&git, &ours).unwrap();
    unchanged("the stash applied");
    touch();
    let changes = git.status(&location).unwrap().changes;
    assert_eq!(changes.iter().map(|change| change.path.as_str()).collect::<Vec<_>>(), ["0.txt"]);
    git.stage(&location, &changes).unwrap();
    git.commit(&location, "after it", None, None, &Cancel::new()).unwrap();
    unchanged("a commit");
    assert_eq!(run(&ours, &["show", "--format=", "--name-only", "HEAD"]).trim(), "0.txt");
    assert_eq!(run(&ours, &["status", "--porcelain"]), "");
}

/// A copy of `seed` without a working folder, with its large files: a remote that is a folder.
fn bare(case: &Case, name: &str) -> PathBuf {
    let folder = case.sandbox.path(&[name]);
    run(&case.seed, &["clone", "--quiet", "--bare", &text(&case.seed), &text(&folder)]);
    for (name, bytes) in stored(&case.seed) {
        let file = folder.join("lfs/objects").join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, bytes).unwrap();
    }
    folder
}

fn object_in(git_folder: &Path, oid: &str) -> PathBuf {
    git_folder.join("lfs/objects").join(&oid[..2]).join(&oid[2..4]).join(oid)
}

fn clone_of(case: &Case, name: &str, address: &str) -> PathBuf {
    let folder = case.clone(name);
    run(&folder, &["remote", "set-url", "origin", address]);
    folder
}

#[test]
fn a_remote_that_is_a_folder_gives_what_it_gives_git_lfs() {
    let case = case("lfs_folder");
    let git = engine();
    let remote = bare(&case, "sp ace.git");
    let tree = case.sandbox.path(&["tree"]);
    run(&case.seed, &["worktree", "add", "--quiet", "--detach", &text(&tree), "main"]);
    let slash = if cfg!(windows) { "/" } else { "" };
    let url = format!("file://{slash}{}", text(&remote).replace(' ', "%20"));
    let before = files(&remote);
    for (name, address, own) in [
        ("path", text(&remote), None),
        ("relative", "../sp ace.git".to_string(), None),
        ("url", url.clone(), None),
        ("with-files", text(&case.seed), None),
        ("worktree", text(&tree), None),
        ("setting", "https://large.example.invalid/r.git".to_string(), Some(&url)),
    ] {
        let [theirs, ours] = ["theirs", "ours"].map(|side| clone_of(&case, &format!("{name}-{side}"), &address));
        for folder in [&theirs, &ours] {
            set(folder, &own.map(|url| ("lfs.url", url.as_str())).into_iter().collect::<Vec<_>>());
        }
        run(&theirs, &["switch", "--quiet", "side"]);
        switch(&git, &ours).unwrap();
        assert_eq!(with_content(&ours), [0, 1, 2], "{name}");
        assert!(files(&ours) == files(&theirs) && stored(&ours) == stored(&theirs), "{name}");
        assert_eq!(run(&ours, &["status", "--porcelain"]), "", "{name}");
        // Chosen: a copy, where git-lfs gives the remote's own file a second name
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let object = object_in(&ours.join(".git"), &case.oid(NAMES[0]));
            assert_eq!(std::fs::metadata(object).unwrap().nlink(), 1, "{name}");
        }
    }
    assert!(files(&remote) == before, "the remote was changed");
    assert!(case.server.asked().is_empty());

    // a clone of a folder, and then its contents
    run(&remote, &["symbolic-ref", "HEAD", "refs/heads/side"]);
    let ours = case.sandbox.path(&["cloned"]);
    git.clone_repository_noticing(&text(&remote), &ours, None, &Cancel::new(), None).unwrap();
    let done = contents(&git, &ours).unwrap();
    assert_eq!((done.written, done.notices), (NAMES.map(String::from).to_vec(), vec![]));
}

#[test]
fn what_a_folder_does_not_have_stops_the_switch_before_the_first_change() {
    let case = case("lfs_folder_lacks");
    let git = engine();
    let (long, short) = (case.oid(NAMES[0]), case.oid(NAMES[1]));
    for (name, content, why) in [
        ("gone", None, "does not have it"),
        ("damaged", Some(big(9, 3_000_000)), "not this file"),
        ("shorter", Some(big(1, 2_999_999)), "another size"),
    ] {
        let remote = bare(&case, &format!("{name}.git"));
        let object = object_in(&remote, &long);
        match content {
            Some(content) => std::fs::write(&object, content).unwrap(),
            None => std::fs::remove_file(&object).unwrap(),
        }
        let ours = clone_of(&case, name, &text(&remote));
        stops(&git, &ours, &[NAMES[0], remote.to_str().unwrap(), why, "Nothing was changed", "One file arrived"]);
        assert!(!object_in(&ours.join(".git"), &long).exists() && object_in(&ours.join(".git"), &short).exists());
        assert_eq!(files(&ours.join(".git/lfs/incomplete")), [], "{name}");
        // it is there again: only that one is missing
        std::fs::write(&object, big(1, 3_000_000)).unwrap();
        switch(&git, &ours).unwrap();
        assert_eq!(with_content(&ours), [0, 1, 2]);
    }

    let remote = bare(&case, "elsewhere.git");
    run(&remote, &["config", "lfs.storage", "other"]);
    stops(&git, &clone_of(&case, "elsewhere", &text(&remote)), &["lfs.storage", "elsewhere.git"]);
    let nothing = case.sandbox.path(&["nothing.git"]);
    stops(
        &git,
        &clone_of(&case, "nothing", &text(&nothing)),
        &["nothing.git", "can't be opened", "nothing was changed"],
    );
    let ours = clone_of(&case, "forbidden", &text(&case.seed));
    set(&ours, &[("protocol.file.allow", "never")]);
    stops(&git, &ours, &["file"]);
    // a folder that only the repository names
    let slash = if cfg!(windows) { "/" } else { "" };
    lfsconfig(&case, &format!("[lfs]\n\turl = file://{slash}{}\n", text(&bare(&case, "named.git"))));
    stops(&git, &case.clone("named"), &["lfs.url in .lfsconfig", "a folder", "set lfs.url in your own configuration"]);
    assert!(case.server.asked().is_empty());
}

#[test]
fn a_copy_from_a_folder_that_was_stopped_goes_on() {
    let case = case("lfs_folder_stopped");
    let git = engine();
    let remote = bare(&case, "remote.git");
    let long = case.oid(NAMES[0]);
    for (name, half) in [("right", big(1, 1_400_000)), ("wrong", big(7, 1_400_000))] {
        let ours = clone_of(&case, name, &text(&remote));
        let incomplete = ours.join(".git/lfs/incomplete");
        std::fs::create_dir_all(&incomplete).unwrap();
        std::fs::write(incomplete.join(format!("sgd-{long}.part")), half).unwrap();
        switch(&git, &ours).unwrap();
        assert_eq!(with_content(&ours), [0, 1, 2], "{name}");
        assert_eq!(files(&incomplete), [], "{name}");
    }
    let ours = clone_of(&case, "cancelled", &text(&remote));
    let before = state(&ours);
    let cancel = Cancel::new();
    let stop = cancel.clone();
    let told = move |progress: Progress| {
        if progress.phase == Progress::LARGE_FILES {
            stop.cancel();
        }
    };
    let error = git.switch_noticing(&git.open(&ours).unwrap(), "side", Some(&told), &cancel).unwrap_err();
    assert!(sgd_core::is_cancelled(&error), "{error:#}");
    assert_eq!(state(&ours), before);
    switch(&git, &ours).unwrap();
    assert_eq!(with_content(&ours), [0, 1, 2]);
}
