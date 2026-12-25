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
    let (theirs, incomplete) = (cancel.clone(), ours.join(".git").join("lfs").join("incomplete"));
    let watcher = std::thread::spawn(move || {
        let begun = Instant::now();
        let half = |(_, bytes): &(String, Vec<u8>)| bytes.len() >= 1_000_000;
        while !files(&incomplete).iter().any(half) && begun.elapsed() < Duration::from_secs(15) {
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
    assert!(!stored(&ours).iter().any(|(name, _)| name.ends_with(&long)));
    case.server.with(|shared| shared.faults.clear());
    case.server.asked();
    switch(&git, &ours).unwrap();
    let asked = case.server.asked();
    let again = asked.iter().find(|asked| asked.path.ends_with(&long)).unwrap();
    assert!(again.headers.contains_key("range"), "{again:?}");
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
