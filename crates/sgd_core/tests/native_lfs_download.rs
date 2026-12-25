//! A switch gets the large files that are missing from the server, before it changes anything. The server is one of this
//! test, on 127.0.0.1; the oracle is Git with the real git-lfs, which asks the same server.

mod common;

use common::{Sandbox, run, run_with};
use sgd_core::{Cancel, Git, Progress};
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
        if let Some(oid) = path.strip_prefix("/object/") {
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
        if shared.asks_for_a_sign_in && headers.get("authorization").map(String::as_str) != Some(PAIR) {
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

/// The server has the large files of `side`, two of which have one content; `main` has none.
fn case(name: &str) -> Case {
    let version = common::command().args(["lfs", "version"]).output();
    assert!(version.is_ok_and(|out| out.status.success()), "git-lfs is needed on the PATH for these tests");
    let sandbox = Sandbox::new(name);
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
        &["Git LFS", "1 file", NAMES[1], &host, "has not got it", "Nothing was changed", "One file arrived"],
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
    let said = format!("{:#}", bring("side").expect_err("the server has not got it"));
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
