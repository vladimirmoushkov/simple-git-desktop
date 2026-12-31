//! A push uploads its large files first, without a `pre-push` hook of git-lfs. The server of the large files is one of this
//! test, on 127.0.0.1; the commits go to a folder. The oracle is Git with git-lfs's own hook, which asks the same server: the
//! rows that begin with [`case`] need git-lfs, those that begin with [`alone`] do not.

mod common;

use common::every_step::{EveryStep, Run};
use common::{Sandbox, run};
use sgd_core::{Cancel, Git, Progress};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const TYPE: &str = "application/vnd.git-lfs+json";
/// `ann:not-a-real-password`, as Basic has them.
const PAIR: &str = "Basic YW5uOm5vdC1hLXJlYWwtcGFzc3dvcmQ=";

/// For every test of this program.
const SETTINGS: &str = "[protocol \"file\"]\n\tallow = always\n";

type Once = Box<dyn FnOnce() + Send>;
type MakesPage = Box<dyn FnMut(&str) -> String + Send>;

#[derive(Default)]
struct Shared {
    /// The answers about locks by the cursor that asks for them. Without one there is no such address.
    locks: HashMap<String, (u16, String)>,
    /// Makes the page for a cursor, where there is one.
    pages_of_locks: Option<MakesPage>,
    asked_for_locks: Vec<String>,
    objects: BTreeMap<String, Vec<u8>>,
    /// Contents of this length are answered with this status.
    refuses: HashMap<usize, u16>,
    /// The last object of the question with this number (from 1, since `asked` was emptied) is refused.
    refuses_in_question: usize,
    asks_for_a_sign_in: bool,
    /// The addresses of the contents ask for one as well, which the answers do not say, and each content is to be confirmed.
    contents_ask_for_a_sign_in: bool,
    /// What such an address took: the method and the content.
    signed_in: Vec<(String, String)>,
    /// The path of each request, and for a question its ids and the branch.
    asked: Vec<(String, String)>,
    /// The length of each content that came.
    sent: Vec<usize>,
    /// Done one after the other, each while a content arrives.
    meanwhile: Vec<Once>,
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

    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}/{path}", self.port)
    }

    /// The questions since the last call.
    fn asked(&self) -> Vec<(String, String)> {
        self.with(|shared| std::mem::take(&mut shared.asked))
    }

    fn lengths(&self) -> Vec<usize> {
        let mut lengths: Vec<usize> = self.with(|shared| shared.objects.values().map(Vec::len).collect());
        lengths.sort_unstable();
        lengths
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
        let mut answer = |status: &str, extra: &str, body: &str| {
            let head =
                format!("HTTP/1.1 {status}\r\nContent-Type: {TYPE}\r\n{extra}Content-Length: {}\r\n\r\n", body.len());
            to.write_all(head.as_bytes()).and_then(|()| to.write_all(body.as_bytes())).ok()
        };
        if method == "PUT" || path.starts_with("/verify/") {
            let mut shared = shared.lock().unwrap();
            if shared.contents_ask_for_a_sign_in {
                if headers.get("authorization").map(String::as_str) != Some(PAIR) {
                    answer("401 No", "WWW-Authenticate: Basic realm=\"x\"\r\n", "{\"message\":\"sign in\"}")?;
                    continue;
                }
                shared.signed_in.push((method.clone(), path.rsplit('/').next()?.to_string()));
            }
        }
        if path.starts_with("/verify/") {
            answer("200 OK", "", "")?;
            continue;
        }
        if method == "PUT" {
            let meanwhile = {
                let mut shared = shared.lock().unwrap();
                (!shared.meanwhile.is_empty()).then(|| shared.meanwhile.remove(0))
            };
            if let Some(meanwhile) = meanwhile {
                meanwhile();
            }
            let mut shared = shared.lock().unwrap();
            shared.sent.push(length);
            if let Some(status) = shared.refuses.get(&length) {
                answer(&format!("{status} No"), "", "{}")?;
                continue;
            }
            shared.objects.insert(path.rsplit('/').next()?.to_string(), body);
            drop(shared);
            answer("200 OK", "", "")?;
            continue;
        }
        if path.ends_with("/locks/verify") {
            let body = String::from_utf8(body.clone()).ok()?;
            let cursor = body.split("\"cursor\":\"").nth(1).and_then(|rest| rest.split('"').next()).unwrap_or_default();
            let page = shared.lock().unwrap().pages_of_locks.as_mut().map(|page| (200, page(cursor)));
            let page = page.or_else(|| shared.lock().unwrap().locks.get(cursor).cloned());
            shared.lock().unwrap().asked_for_locks.push(body.clone());
            if let Some((status, page)) = page {
                answer(&format!("{status} x"), "WWW-Authenticate: Basic realm=\"x\"\r\n", &page)?;
                continue;
            }
        }
        if !path.ends_with("/objects/batch") {
            answer("404 Not Found", "", "{\"message\":\"no\"}")?;
            continue;
        }
        let mut shared = shared.lock().unwrap();
        if shared.asks_for_a_sign_in && headers.get("authorization").map(String::as_str) != Some(PAIR) {
            answer("401 No", "WWW-Authenticate: Basic realm=\"x\"\r\n", "{\"message\":\"sign in\"}")?;
            continue;
        }
        let body = String::from_utf8(body).ok()?;
        assert!(body.contains("\"operation\":\"upload\""), "{body}");
        let mut ids: Vec<&str> = body.split("\"oid\":\"").skip(1).map(|rest| &rest[..64]).collect();
        ids.sort_unstable();
        let reference = body.split("\"name\":\"").nth(1).and_then(|rest| rest.split('"').next()).unwrap_or("-");
        shared.asked.push((path.clone(), format!("{reference}: {}", ids.join(" "))));
        // (git-lfs sends as many bytes as the answer says)
        let size = |oid: &str| -> u64 {
            let after = &body[body.find(oid).unwrap()..];
            let after = &after[after.find("\"size\":").unwrap() + 7..];
            after.split(|c: char| !c.is_ascii_digit()).next().unwrap().parse().unwrap()
        };
        let refused = ids.last().copied().filter(|_| shared.asked.len() == shared.refuses_in_question);
        let one = |oid: &&str| match shared.objects.contains_key(*oid) {
            _ if refused == Some(*oid) => {
                format!("{{\"oid\":\"{oid}\",\"error\":{{\"code\":422,\"message\":\"not in this shop\"}}}}")
            }
            true => format!("{{\"oid\":\"{oid}\",\"size\":{}}}", size(oid)),
            false => {
                let to = |action: &str, place: &str| {
                    format!("\"{action}\":{{\"href\":\"http://127.0.0.1:{port}/{place}/{oid}\"}}")
                };
                let mut actions = vec![to("upload", "up")];
                actions.extend(shared.contents_ask_for_a_sign_in.then(|| to("verify", "verify")));
                format!("{{\"oid\":\"{oid}\",\"size\":{},\"actions\":{{{}}}}}", size(oid), actions.join(","))
            }
        };
        let objects: Vec<String> = ids.iter().map(one).collect();
        answer("200 OK", "", &format!("{{\"transfer\":\"basic\",\"objects\":[{}]}}", objects.join(",")))?;
    }
}

fn big(length: usize) -> Vec<u8> {
    (0..length).map(|i| (i as u8).wrapping_mul(31).wrapping_add(length as u8)).collect()
}

fn text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

struct Case {
    sandbox: Sandbox,
    server: Server,
    /// Git's filters make the pointers; otherwise the engine does, and git-lfs is not needed.
    has_git_lfs: bool,
}

/// A working folder with one large file on its remote, a folder.
struct Place {
    folder: PathBuf,
    remote: PathBuf,
}

fn case(name: &str) -> Case {
    common::begin_with(SETTINGS);
    let version = common::command().args(["lfs", "version"]).output();
    assert!(version.is_ok_and(|out| out.status.success()), "git-lfs is needed on the PATH for these tests");
    Case { sandbox: Sandbox::new(name), server: Server::new(), has_git_lfs: true }
}

/// A case without git-lfs.
fn alone(name: &str) -> Case {
    common::begin_with(SETTINGS);
    Case { sandbox: Sandbox::new(name), server: Server::new(), has_git_lfs: false }
}

/// Filters of git-lfs, and no hook. (It writes its hooks as soon as a filter runs, where it finds a folder for them.)
fn uses_git_lfs(folder: &Path) {
    for (key, value) in
        [("clean", "git-lfs clean -- %f"), ("smudge", "git-lfs smudge -- %f"), ("process", "git-lfs filter-process")]
    {
        run(folder, &["config", &format!("filter.lfs.{key}"), value]);
    }
    has_no_hook(folder);
}

fn has_no_hook(folder: &Path) {
    let hooks = PathBuf::from(run(folder, &["rev-parse", "--absolute-git-dir"]).trim()).join("HEAD");
    run(folder, &["config", "core.hooksPath", &text(&hooks)]);
    run(folder, &["config", "lfs.locksverify", "false"]);
}

/// The hook of git-lfs, for Git.
fn uploads_with_git_lfs(folder: &Path) {
    // (its plain name: Git for Windows starts no hook whose folder is named with `\\?\`)
    let hooks = folder.with_file_name(format!("{}-hooks", folder.file_name().unwrap().to_string_lossy()));
    std::fs::create_dir_all(&hooks).unwrap();
    common::write_hook(hooks.join("pre-push"), format!("#!/bin/sh\n{} lfs pre-push \"$@\"\n", common::git_in_sh()))
        .unwrap();
    run(folder, &["config", "core.hooksPath", &text(&hooks)]);
}

impl Case {
    fn place(&self, name: &str) -> Place {
        let remote = self.sandbox.path(&[&format!("{name}.git")]);
        run(&self.sandbox.root, &["init", "--quiet", "--bare", "--initial-branch=main", &text(&remote)]);
        let folder = self.sandbox.init(name);
        if self.has_git_lfs {
            uses_git_lfs(&folder)
        } else {
            has_no_hook(&folder)
        }
        self.sandbox.write(&folder, ".gitattributes", "*.bin filter=lfs diff=lfs merge=lfs -text\n");
        let place = Place { folder, remote };
        self.commit(&place, 1001);
        run(&place.folder, &["remote", "add", "origin", &text(&place.remote)]);
        run(&place.folder, &["push", "--quiet", "--set-upstream", "origin", "main"]);
        run(&place.folder, &["config", "lfs.url", &self.server.url("lfs")]);
        place
    }

    /// Commits a large file of so many bytes, which is its name too.
    fn commit(&self, place: &Place, length: usize) -> String {
        self.sandbox.write_bytes(&place.folder, &format!("{length}.bin"), &big(length));
        self.record(place, &length.to_string())
    }

    /// Commits everything.
    fn record(&self, place: &Place, message: &str) -> String {
        if self.has_git_lfs {
            return self.sandbox.commit(&place.folder, message);
        }
        let git = engine();
        let location = git.open(&place.folder).unwrap();
        git.stage(&location, &git.status(&location).unwrap().changes).unwrap();
        run(&place.folder, &["commit", "--quiet", "-m", message]);
        run(&place.folder, &["rev-parse", "HEAD"]).trim().to_string()
    }
}

impl Place {
    fn references(&self) -> String {
        run(&self.remote, &["for-each-ref"])
    }
}

fn engine() -> Git {
    common::git_executable(); // the shared test environment (HOME, XDG_CONFIG_HOME) is in place first
    common::native([])
}

fn push(git: &Git, folder: &Path) -> anyhow::Result<()> {
    git.push(&git.open(folder)?, "main", None, None)
}

/// The push fails, says all of `names`, and the remote is as it was.
fn stops(git: &Git, place: &Place, names: &[&str]) -> String {
    let before = (place.references(), run(&place.folder, &["for-each-ref"]));
    let said = format!("{:#}", push(git, &place.folder).expect_err("it can't be done"));
    assert!(names.iter().all(|name| said.contains(name)), "{said}");
    assert_eq!(before, (place.references(), run(&place.folder, &["for-each-ref"])), "something moved: {said}");
    said
}

type Prepare = fn(&Case, &Place);
type Push = fn(&Git, &Path) -> anyhow::Result<()>;

/// What is asked for, under which branch, what arrives and what the remote has afterwards.
#[test]
fn a_push_uploads_what_git_lfs_uploads() {
    let case = case("lfs_upload");
    let git = engine();
    let to_upstream: Push = |git, folder| push(git, folder);
    let publishes: Push = |git, folder| git.push(&git.open(folder)?, "new", Some("origin"), None);
    let replaces: Push = |git, folder| {
        let at = git.open(folder)?;
        let head = run(folder, &["rev-parse", "HEAD"]).trim().to_string();
        let rewrite = git.prepare_remote_rewrite(&at, "main", &head, &Cancel::new())?;
        git.rewrite_remote(&at, &rewrite, None, &Cancel::new(), None)
    };
    let rows: [(&str, Prepare, &[&str], Push); 9] = [
        (
            "more",
            |case, at| drop((case.commit(at, 1002), case.commit(at, 1003))),
            &["push", "origin", "main"],
            to_upstream,
        ),
        (
            "new-branch",
            |case, at| {
                run(&at.folder, &["switch", "--quiet", "-c", "new"]);
                case.commit(at, 1002);
            },
            &["push", "--set-upstream", "origin", "new"],
            publishes,
        ),
        (
            "nothing-new",
            |_, at| drop(run(&at.folder, &["switch", "--quiet", "-c", "new"])),
            &["push", "--set-upstream", "origin", "new"],
            publishes,
        ),
        (
            "removed-again",
            |case, at| {
                case.commit(at, 1002);
                run(&at.folder, &["rm", "--quiet", "1002.bin"]);
                case.sandbox.commit(&at.folder, "removed");
            },
            &["push", "origin", "main"],
            to_upstream,
        ),
        (
            "forced",
            |case, at| {
                case.sandbox.write(&at.folder, "a.txt", "a\n");
                case.sandbox.commit(&at.folder, "there");
                run(&at.folder, &["-c", "core.hooksPath=/dev/null", "push", "--quiet", "origin", "main"]);
                run(&at.folder, &["reset", "--quiet", "--hard", "HEAD~1"]);
                case.commit(at, 1002);
            },
            &["push", "--force", "origin", "main"],
            replaces,
        ),
        (
            "with-tags",
            |case, at| {
                case.commit(at, 1002);
                run(&at.folder, &["tag", "-a", "-m", "x", "v1"]);
                case.commit(at, 1003);
                run(&at.folder, &["config", "push.followTags", "true"]);
            },
            &["push", "origin", "main"],
            to_upstream,
        ),
        (
            "tag-of-another-way",
            |case, at| {
                // (the tag's commit is in the branch's history: Git sends no other)
                run(&at.folder, &["switch", "--quiet", "-c", "way"]);
                case.commit(at, 1002);
                run(&at.folder, &["tag", "-a", "-m", "x", "v1"]);
                run(&at.folder, &["switch", "--quiet", "main"]);
                run(&at.folder, &["merge", "--quiet", "--no-ff", "--no-edit", "way"]);
                run(&at.folder, &["config", "push.followTags", "true"]);
            },
            &["push", "origin", "main"],
            to_upstream,
        ),
        (
            "other-name",
            |case, at| {
                run(&at.folder, &["config", "branch.main.merge", "refs/heads/there"]);
                case.commit(at, 1002);
            },
            &["push", "origin", "main:refs/heads/there"],
            to_upstream,
        ),
        (
            "no-large-file",
            |case, at| {
                case.sandbox.write(&at.folder, "a.txt", "a\n");
                case.sandbox.commit(&at.folder, "small");
            },
            &["push", "origin", "main"],
            to_upstream,
        ),
    ];
    for (name, prepare, by_git, by_us) in rows {
        let (theirs, ours) = (case.place(&format!("{name}-theirs")), case.place(&format!("{name}-ours")));
        prepare(&case, &theirs);
        prepare(&case, &ours);
        uploads_with_git_lfs(&theirs.folder);
        case.server.with(|shared| (shared.objects.clear(), shared.asked.clear()));
        run(&theirs.folder, by_git);
        let (asked, arrived) = (case.server.asked(), case.server.lengths());
        case.server.with(|shared| shared.objects.clear());
        by_us(&git, &ours.folder).unwrap_or_else(|error| panic!("{name}: {error:#}"));
        assert_eq!(case.server.asked(), asked, "{name}");
        assert_eq!(case.server.lengths(), arrived, "{name}");
        assert_eq!(asked.is_empty(), matches!(name, "nothing-new" | "no-large-file"), "{name}: the premise");
        assert_eq!(names_of(&ours), names_of(&theirs), "{name}");
    }
}

fn file_url(folder: &Path) -> String {
    format!("file://{}{}", if cfg!(windows) { "/" } else { "" }, text(folder))
}

/// What a push looks at when it sends the first commits, or when the remote has something that this folder has not heard of from
/// it: here nothing tells that the remote has a commit but its own answer. Git and git-lfs go by the tracking branches alone.
#[test]
fn what_the_remote_has_beyond_its_tracking_branches_is_looked_at_as_with_git_lfs() {
    let case = case("lfs_upload_unheard");
    let git = engine();
    // (sent to a name that no remote has, so that no tracking branch tells of it)
    let sends_unheard = |at: &Place, what: &str| {
        let before = run(&at.folder, &["for-each-ref", "refs/remotes"]);
        run(&at.folder, &["-c", "core.hooksPath=/dev/null", "push", "--quiet", &file_url(&at.remote), what]);
        assert_eq!(run(&at.folder, &["for-each-ref", "refs/remotes"]), before, "the premise");
    };
    let side = |case: &Case, at: &Place| {
        run(&at.folder, &["switch", "--quiet", "-c", "side"]);
        case.commit(at, 1002);
        case.commit(at, 1003);
    };
    let rows = [
        "empty",
        "empty-without-large-files",
        "empty-and-a-tag",
        "unheard-branch",
        "unheard-branch-then-fetched",
        "unheard-branch-of-a-second-remote",
        "unheard-tag",
        "unheard-annotated-tag",
        "tag-of-what-is-known",
        "shallow-remote",
        "shallow-here",
    ];
    // (with a large file in the last commit, and without: then only what the remote has beyond its branches can tell of one)
    for (name, last) in rows.iter().flat_map(|name| [(*name, true), (*name, false)]) {
        if !last && name.starts_with("empty") {
            continue;
        }
        let mut seen = Vec::new();
        for who in ["theirs", "ours"] {
            let who = if last { who.to_string() } else { format!("{who}-small") };
            let mut at = case.place(&format!("{name}-{who}"));
            let fresh = case.sandbox.path(&[&format!("{name}-{who}-fresh.git")]);
            let init = |more: &[&str]| {
                run(&case.sandbox.root, &[&["init", "--quiet", "--bare"], more, &[&text(&fresh)]].concat())
            };
            match name {
                "empty" | "empty-without-large-files" | "empty-and-a-tag" => {
                    init(&["--initial-branch=main"]);
                    if name == "empty-without-large-files" {
                        run(&at.folder, &["switch", "--quiet", "--orphan", "alone"]);
                        run(&at.folder, &["branch", "--quiet", "-D", "main"]);
                        run(&at.folder, &["switch", "--quiet", "-c", "main"]);
                        case.sandbox.write(&at.folder, "a.txt", &"no pointer, though as long as one\n".repeat(5));
                        case.sandbox.commit(&at.folder, "small");
                    } else {
                        case.commit(&at, 1002);
                    }
                    if name == "empty-and-a-tag" {
                        run(&at.folder, &["tag", "-a", "-m", "x", "v1", "HEAD~1"]);
                        run(&at.folder, &["config", "push.followTags", "true"]);
                    }
                    run(&at.folder, &["remote", "remove", "origin"]);
                    run(&at.folder, &["remote", "add", "origin", &text(&fresh)]);
                    at.remote = fresh;
                }
                "unheard-branch" | "unheard-branch-then-fetched" | "unheard-branch-of-a-second-remote" => {
                    side(&case, &at);
                    sends_unheard(&at, "side");
                    if name.ends_with("fetched") {
                        run(&at.folder, &["fetch", "--quiet", "origin"]);
                    }
                    if name.ends_with("second-remote") {
                        run(&at.folder, &["remote", "add", "second", &text(&at.remote)]);
                        run(&at.folder, &["fetch", "--quiet", "second"]);
                    }
                }
                "unheard-tag" | "unheard-annotated-tag" => {
                    side(&case, &at);
                    let kind: &[&str] = if name == "unheard-tag" { &["v1"] } else { &["-a", "-m", "x", "v1"] };
                    run(&at.folder, &[&["tag"], kind].concat());
                    sends_unheard(&at, "v1");
                    run(&at.folder, &["tag", "-d", "v1"]);
                }
                "tag-of-what-is-known" => {
                    run(&at.folder, &["tag", "-a", "-m", "x", "v1"]);
                    sends_unheard(&at, "v1");
                }
                "shallow-remote" => {
                    side(&case, &at);
                    sends_unheard(&at, "side");
                    let from = file_url(&at.remote);
                    run(
                        &case.sandbox.root,
                        &["clone", "--quiet", "--bare", "--depth", "1", "--branch", "side", &from, &text(&fresh)],
                    );
                    run(&fresh, &["config", "receive.shallowUpdate", "true"]);
                    run(&at.folder, &["remote", "set-url", "origin", &text(&fresh)]);
                    at.remote = fresh;
                }
                "shallow-here" => {
                    side(&case, &at);
                    sends_unheard(&at, "side:main");
                    let from = file_url(&at.remote);
                    let folder = case.sandbox.path(&[&format!("{name}-{who}-cut")]);
                    let plain =
                        ["-c", "filter.lfs.process=", "-c", "filter.lfs.smudge=", "-c", "filter.lfs.required=false"];
                    let more = ["clone", "--quiet", "--depth", "1", &from, &text(&folder)];
                    run(&case.sandbox.root, &[&plain[..], &more[..]].concat());
                    uses_git_lfs(&folder);
                    run(&folder, &["config", "lfs.url", &case.server.url("lfs")]);
                    // (the remote's own branch is known, and another one is where the shortened history ends)
                    run(&at.remote, &["branch", "other", "main"]);
                    at.folder = folder;
                }
                _ => unreachable!(),
            }
            if name != "empty-without-large-files" {
                run(&at.folder, &["switch", "--quiet", "-C", "main"]);
                if last {
                    case.commit(&at, 1004);
                } else {
                    case.sandbox.write(&at.folder, "a.txt", "a\n");
                    case.sandbox.commit(&at.folder, "small");
                }
            }
            case.server.with(|shared| (shared.objects.clear(), shared.asked.clear()));
            let done = if who.starts_with("theirs") {
                uploads_with_git_lfs(&at.folder);
                let mut command = common::command();
                let out = command.current_dir(&at.folder).args(["push", "origin", "main"]).output().unwrap();
                println!("EVIDENCE|unheard: {name}: {}", String::from_utf8_lossy(&out.stderr).replace('\n', " / "));
                out.status.success()
            } else {
                let ended = git.push(&git.open(&at.folder).unwrap(), "main", Some("origin"), None);
                println!("EVIDENCE|unheard: {name}: ours {ended:?}");
                ended.is_ok()
            };
            seen.push((done, case.server.asked(), case.server.lengths(), names_of(&at)));
        }
        println!("EVIDENCE|unheard: {name}, {last}: {:?} {:?}", seen[0].0, seen[0].2);
        assert_eq!(seen[0], seen[1], "{name}, {last}");
        let mut arrived: Vec<usize> = match name {
            "empty" | "empty-and-a-tag" => vec![1001, 1002, 1004],
            "empty-without-large-files" => Vec::new(),
            "unheard-branch-then-fetched" | "tag-of-what-is-known" | "shallow-here" => vec![1004],
            _ => vec![1002, 1003, 1004],
        };
        arrived.retain(|size| last || *size != 1004);
        assert_eq!((seen[0].0, &seen[0].2), (true, &arrived), "{name}, {last}: the premise");
    }
}

fn names_of(place: &Place) -> String {
    run(&place.remote, &["for-each-ref", "--format=%(refname) %(contents:subject)"])
}

/// The remote's branch went on without us, so ours is refused, and Git sends the tags that go with it all the same. Their large
/// files go with them.
#[test]
fn tags_that_go_without_their_branch_take_their_large_files_with_them() {
    let case = case("lfs_upload_tags_alone");
    let git = engine();
    let mut seen = Vec::new();
    for who in ["theirs", "ours"] {
        let at = case.place(who);
        case.sandbox.write(&at.folder, "a.txt", "a\n");
        case.sandbox.commit(&at.folder, "there");
        run(&at.folder, &["push", "--quiet", "origin", "main"]);
        run(&at.folder, &["reset", "--quiet", "--hard", "HEAD~1"]);
        case.commit(&at, 1002);
        run(&at.folder, &["tag", "-a", "-m", "x", "v1"]);
        run(&at.folder, &["config", "push.followTags", "true"]);
        case.server.with(|shared| (shared.objects.clear(), shared.asked.clear()));
        if who == "theirs" {
            uploads_with_git_lfs(&at.folder);
            let mut command = common::command();
            let out = command.current_dir(&at.folder).args(["push", "--quiet", "origin", "main"]).output().unwrap();
            assert!(!out.status.success(), "the premise");
        } else {
            push(&git, &at.folder).expect_err("the branch is refused");
        }
        seen.push((case.server.asked(), case.server.lengths(), names_of(&at)));
    }
    assert_eq!(seen[0], seen[1]);
    assert!(seen[0].1 == [1002] && seen[0].2.contains("refs/tags/v1"), "the premise: {:?}", seen[0]);
}

/// A shortened clone has no parent of its first commit: only what is new is asked for. And a submodule pushes to its own remote.
#[test]
fn a_shortened_folder_and_a_submodule_upload_as_with_git_lfs() {
    let case = case("lfs_upload_places");
    let git = engine();
    for kind in ["shortened", "submodule"] {
        let mut seen = Vec::new();
        for who in ["theirs", "ours"] {
            let from = case.place(&format!("{kind}-{who}-seed"));
            let url = file_url(&from.remote);
            let folder = case.sandbox.path(&[&format!("{kind}-{who}")]);
            let plain = ["-c", "filter.lfs.process=", "-c", "filter.lfs.smudge=", "-c", "filter.lfs.required=false"];
            let folder = if kind == "shortened" {
                let more = ["clone", "--quiet", "--depth", "1", &url, &text(&folder)];
                run(&case.sandbox.root, &[&plain[..], &more[..]].concat());
                folder
            } else {
                let above = case.sandbox.init(&format!("{kind}-{who}"));
                run(&above, &[&plain[..], &["submodule", "--quiet", "add", &url, "part"][..]].concat());
                above.join("part")
            };
            uses_git_lfs(&folder);
            run(&folder, &["config", "lfs.url", &case.server.url("lfs")]);
            let at = Place { folder, remote: from.remote };
            case.commit(&at, 1002);
            case.server.with(|shared| (shared.objects.clear(), shared.asked.clear()));
            if who == "theirs" {
                let hooks = case.sandbox.path(&["hooks-of-git-lfs"]);
                std::fs::create_dir_all(&hooks).unwrap();
                common::write_hook(
                    hooks.join("pre-push"),
                    format!("#!/bin/sh\n{} lfs pre-push \"$@\"\n", common::git_in_sh()),
                )
                .unwrap();
                run(&at.folder, &["config", "core.hooksPath", &text(&hooks)]);
                run(&at.folder, &["push", "--quiet", "origin", "main"]);
            } else {
                push(&git, &at.folder).unwrap();
            }
            seen.push((case.server.asked(), case.server.lengths(), names_of(&at)));
        }
        assert_eq!(seen[0], seen[1], "{kind}");
        assert_eq!(seen[0].1, [1002], "{kind}: the premise");
    }
}

/// Which setting decides where the large files of a push go.
#[test]
fn a_push_asks_the_server_that_git_lfs_asks() {
    let case = case("lfs_upload_address");
    let git = engine();
    const URL: &str = "lfs.url";
    const PUSH: &str = "lfs.pushurl";
    const OF_REMOTE: &str = "remote.origin.lfsurl";
    const PUSH_OF_REMOTE: &str = "remote.origin.lfspushurl";
    const FILE: &str = ".lfsconfig ";
    let rows: [&[(&str, &str)]; 16] = [
        &[(URL, "a")],
        &[(URL, "a"), (PUSH, "b")],
        &[(PUSH, "b")],
        &[(OF_REMOTE, "c")],
        &[(OF_REMOTE, "c"), (PUSH_OF_REMOTE, "d")],
        &[(PUSH_OF_REMOTE, "d")],
        &[(URL, "a"), (PUSH_OF_REMOTE, "d")],
        &[(PUSH, "b"), (PUSH_OF_REMOTE, "d")],
        &[(URL, "a"), (OF_REMOTE, "c")],
        &[(URL, "a"), (PUSH, "b"), (OF_REMOTE, "c"), (PUSH_OF_REMOTE, "d")],
        &[(".lfsconfig lfs.url", "e"), (".lfsconfig lfs.pushurl", "f")],
        &[(".lfsconfig lfs.url", "e"), (".lfsconfig lfs.pushurl", "f"), (URL, "a")],
        &[(".lfsconfig lfs.url", "e"), (PUSH_OF_REMOTE, "d")],
        &[(".lfsconfig remote.origin.lfspushurl", "g"), (OF_REMOTE, "c")],
        &[(PUSH, "alias:x")],
        &[(OF_REMOTE, "alias:x")],
    ];
    for (number, row) in rows.iter().enumerate() {
        let mut seen = Vec::new();
        for who in ["theirs", "ours"] {
            let at = case.place(&format!("address{number}-{who}"));
            run(&at.folder, &["config", "--unset", "lfs.url"]);
            run(&at.folder, &["config", &format!("url.{}.pushInsteadOf", case.server.url("push/")), "alias:"]);
            run(&at.folder, &["config", &format!("url.{}.insteadOf", case.server.url("fetch/")), "alias:"]);
            for (key, value) in *row {
                let value = if value.starts_with("alias:") { value.to_string() } else { case.server.url(value) };
                match key.strip_prefix(FILE) {
                    Some(key) => run(&at.folder, &["config", "--file", ".lfsconfig", key, &value]),
                    None => run(&at.folder, &["config", key, &value]),
                };
            }
            case.commit(&at, 1002);
            case.server.with(|shared| (shared.objects.clear(), shared.asked.clear()));
            if who == "theirs" {
                uploads_with_git_lfs(&at.folder);
                run(&at.folder, &["push", "--quiet", "origin", "main"]);
            } else {
                push(&git, &at.folder).unwrap_or_else(|error| panic!("{row:?}: {error:#}"));
            }
            let asked: Vec<String> = case.server.asked().into_iter().map(|(path, _)| path).collect();
            seen.push((asked, case.server.lengths()));
        }
        assert_eq!(seen[0], seen[1], "{row:?}");
        assert_eq!((seen[0].0.len(), &seen[0].1[..]), (1, &[1002][..]), "{row:?}: the premise");
    }
}

/// `hook.pre-push.enabled=false` with git-lfs's hook in its place: nobody runs it, so the app uploads what it would have, and
/// before the branch moves.
#[test]
fn a_hook_of_git_lfs_that_is_switched_off_leaves_the_upload_to_the_app() {
    let case = alone("lfs_upload_hook_off");
    let git = engine();
    let at = case.place("ours");
    let hooks = case.sandbox.path(&["hooks"]);
    let ran = case.sandbox.path(&["ran.txt"]);
    std::fs::create_dir_all(&hooks).unwrap();
    // (it calls git-lfs as far as its text says, and never gets there)
    let text = format!("#!/bin/sh\necho ran >> '{}'\nexit 0\ngit lfs pre-push \"$@\"\n", text(&ran));
    common::write_hook(hooks.join("pre-push"), text).unwrap();
    run(&at.folder, &["config", "core.hooksPath", &self::text(&hooks)]);
    if sgd_core::native_write::hooks::shell_available(&git) {
        // the premise: a hook that runs has the upload to itself
        case.commit(&at, 1002);
        push(&git, &at.folder).unwrap();
        assert_eq!(std::fs::read_to_string(&ran).unwrap(), "ran\n");
        assert_eq!((case.server.asked().len(), case.server.lengths().len()), (0, 0));
        std::fs::remove_file(&ran).unwrap();
    }
    run(&at.folder, &["config", "hook.pre-push.enabled", "false"]);
    case.commit(&at, 1003);
    let before = at.references();
    let during: Arc<Mutex<Vec<String>>> = Arc::default();
    let (seen, remote) = (during.clone(), at.remote.clone());
    let looks: Once = Box::new(move || seen.lock().unwrap().push(run(&remote, &["for-each-ref"])));
    case.server.with(|shared| shared.meanwhile.push(looks));
    push(&git, &at.folder).unwrap();
    assert!(!ran.exists(), "the hook ran");
    assert!(case.server.lengths().contains(&1003), "{:?}", case.server.lengths());
    assert_eq!(*during.lock().unwrap(), [before], "the branch moved before the content was there");
    assert_eq!(run(&at.remote, &["rev-parse", "main"]), run(&at.folder, &["rev-parse", "main"]));
    // a content that does not arrive stops the push here too
    case.commit(&at, 1004);
    case.server.with(|shared| shared.refuses.insert(1004, 403));
    stops(&git, &at, &["1004.bin", "Nothing was pushed"]);
    assert!(!ran.exists(), "the hook ran");
}

/// One of two does not arrive: nothing is pushed, the other one stays there, and the next push sends only the rest.
#[test]
fn an_upload_that_ends_halfway_pushes_nothing_and_the_next_one_goes_on() {
    let case = alone("lfs_upload_halfway");
    let git = engine();
    let at = case.place("ours");
    case.commit(&at, 1002);
    case.commit(&at, 1003);
    case.server.with(|shared| shared.refuses.insert(1003, 403));
    let host = format!("127.0.0.1:{}", case.server.port);
    let names = ["1 file: 1003.bin", "HTTP 403", "Nothing was pushed", "One file arrived there", host.as_str()];
    let said = stops(&git, &at, &names);
    assert!(!said.contains("1002.bin"), "{said}");
    assert_eq!(case.server.lengths(), [1002]);
    case.server.with(|shared| shared.refuses.clear());
    case.server.with(|shared| shared.sent.clear());
    push(&git, &at.folder).unwrap();
    assert_eq!(case.server.with(|shared| shared.sent.clone()), [1003]);
    assert_eq!(case.server.lengths(), [1002, 1003]);
    assert_eq!(run(&at.remote, &["rev-parse", "main"]), run(&at.folder, &["rev-parse", "main"]));
}

#[test]
fn a_content_that_is_nowhere_stops_the_push_unless_the_person_allows_it() {
    let case = alone("lfs_upload_nowhere");
    let git = engine();
    let at = case.place("ours");
    case.commit(&at, 1002);
    case.commit(&at, 1003);
    let objects = at.folder.join(".git").join("lfs").join("objects");
    let id = run(&at.folder, &["show", "HEAD:1003.bin"]).lines().nth(1).unwrap()["oid sha256:".len()..].to_string();
    let lost = objects.join(&id[..2]).join(&id[2..4]).join(&id);
    let content = std::fs::read(&lost).unwrap();
    std::fs::remove_file(&lost).unwrap();
    stops(&git, &at, &["1 file", "1003.bin", "neither in this repository nor on", "Nothing was pushed"]);
    // (nothing went out before that was known; a repository can't allow it)
    assert!(case.server.lengths().is_empty());
    run(&at.folder, &["config", "--file", ".lfsconfig", "lfs.allowincompletepush", "true"]);
    case.record(&at, "allows it");
    assert!(!lost.exists(), "the premise");
    stops(&git, &at, &["1003.bin"]);
    // where the server has it, nothing is missing
    case.server.with(|shared| shared.objects.insert(id.clone(), content));
    push(&git, &at.folder).unwrap();
    assert_eq!(case.server.lengths(), [1002, 1003]);
    // the person's own setting
    case.commit(&at, 1004);
    std::fs::remove_dir_all(&objects).unwrap();
    run(&at.folder, &["config", "lfs.allowincompletepush", "true"]);
    let location = git.open(&at.folder).unwrap();
    let notices = git.push_noticing(&location, "main", None, None, &Cancel::new(), None).unwrap();
    assert!(notices.len() == 1 && notices[0].contains("1004.bin"), "{notices:?}");
    assert_eq!(run(&at.remote, &["rev-parse", "main"]), run(&at.folder, &["rev-parse", "main"]));
}

/// The write lock is free while the files go out: a commit is made, and goes with the push, whose second run finds its large
/// file. When that goes on for ever, the push ends.
#[test]
fn a_commit_made_during_the_upload_goes_with_it_and_not_for_ever() {
    let case = alone("lfs_upload_meanwhile");
    let git = engine();
    for (commits, goes) in [(1, true), (2, false)] {
        let at = case.place(&format!("meanwhile{commits}"));
        case.server.with(|shared| (shared.objects.clear(), shared.asked.clear()));
        case.commit(&at, 1002);
        for number in 0..commits {
            let (git, folder) = (git.clone(), at.folder.clone());
            let length = 2000 + number;
            let commits: Once = Box::new(move || {
                std::fs::write(folder.join(format!("{length}.bin")), big(length)).unwrap();
                let location = git.open(&folder).unwrap();
                let changes = git.status(&location).unwrap().changes;
                git.stage(&location, &changes).unwrap();
                git.commit(&location, "meanwhile", None, None, &Cancel::new()).unwrap();
            });
            case.server.with(|shared| shared.meanwhile.push(commits));
        }
        let before = at.references();
        let done = push(&git, &at.folder);
        let asked = case.server.asked();
        // (each content is asked for once)
        let ids: Vec<&str> = asked.iter().map(|(_, what)| what.split(": ").nth(1).unwrap()).collect();
        assert!(ids.iter().all(|ids| ids.len() == 64), "{asked:?}");
        assert_eq!(asked.len(), if goes { 2 } else { 3 }, "{asked:?}");
        if goes {
            done.unwrap();
            assert_eq!(case.server.lengths(), [1002, 2000]);
            assert_eq!(run(&at.remote, &["log", "-1", "--format=%s", "main"]).trim(), "meanwhile");
        } else {
            let said = format!("{:#}", done.expect_err("two uploads are enough"));
            assert!(said.contains("2001.bin") && said.contains("Nothing was pushed"), "{said}");
            assert_eq!(at.references(), before);
        }
    }
}

/// Exact texts, as they are in docs/REFUSALS.md.
#[test]
fn what_is_not_done_yet_is_refused_by_name_before_anybody_is_asked() {
    let case = alone("lfs_upload_not_yet");
    let git = engine();
    let at = case.place("ours");
    case.commit(&at, 1002);
    for (key, value, what) in [
        ("lfs.storage", "elsewhere", "keeps them in another folder"),
        ("lfs.standalonetransferagent", "mine", "sends them in another way"),
        ("lfs.transfer.enablehrefrewrite", "true", "sends them in another way"),
    ] {
        run(&at.folder, &["config", key, value]);
        let said = stops(&git, &at, &[]);
        assert_eq!(
            said,
            format!(
                "The commits to push hold large files (Git LFS), and {key} {what}, which Simple Git Desktop does not do \
                 yet. Nothing was pushed."
            )
        );
        assert!(case.server.asked().is_empty() && case.server.lengths().is_empty());
        run(&at.folder, &["config", "--unset", key]);
    }
    push(&git, &at.folder).unwrap();
    // half a list of settings can say something else than the whole
    std::fs::write(at.folder.join(".lfsconfig"), "#\n".repeat(600_000)).unwrap();
    case.commit(&at, 1003);
    stops(&git, &at, &[".lfsconfig is longer than 1048576 bytes", "Nothing was pushed"]);
    assert!(case.server.asked().iter().all(|(_, body)| !body.contains(&oid_of(&at, "1003.bin"))));
}

/// One page of locks of others.
fn theirs(paths: &[&str]) -> (u16, String) {
    let one = |path: &&str| format!("{{\"id\":\"1\",\"path\":\"{path}\",\"owner\":{{\"name\":\"Bob\"}}}}");
    (200, format!("{{\"ours\":[],\"theirs\":[{}]}}", paths.iter().map(one).collect::<Vec<_>>().join(",")))
}

impl Case {
    /// The answer to the first question about locks.
    fn locks(&self, answer: (u16, String)) {
        self.server.with(|shared| shared.locks = HashMap::from([(String::new(), answer)]));
    }
}

/// `lfs.locksverify`: ours and git-lfs stop at the same locks. What ours stops was not uploaded either.
#[test]
fn locked_files_stop_the_pushes_that_git_lfs_stops() {
    let case = case("lfs_upload_locked");
    let git = engine();
    type Change = fn(&Path);
    let table: [(&str, &str, Change, &str, bool); 9] = [
        ("changed", "2000.bin", |_| {}, "2000.bin", true),
        ("not in the push", "2000.bin", |_| {}, "1001.bin", false),
        ("a small file", "2000.bin", |at| std::fs::write(at.join("notes.txt"), "2").unwrap(), "notes.txt", true),
        ("deleted", "2000.bin", |at| std::fs::remove_file(at.join("1001.bin")).unwrap(), "1001.bin", false),
        (
            "renamed",
            "2000.bin",
            |at| std::fs::rename(at.join("1001.bin"), at.join("n.bin")).unwrap(),
            "1001.bin",
            false,
        ),
        ("gone again", "2000.bin", |at| std::fs::remove_file(at.join("2000.bin")).unwrap(), "2000.bin", true),
        ("other capitals", "2000.bin", |_| {}, "2000.BIN", false),
        ("in a folder", "d/x.bin", |_| {}, "d/x.bin", true),
        ("a name with a blank", "a b.bin", |_| {}, "a b.bin", true),
    ];
    for (at_row, (name, file, change, locked, stops_it)) in table.into_iter().enumerate() {
        for side in ["theirs", "ours"] {
            let at = case.place(&format!("{side}{at_row}"));
            run(&at.folder, &["config", "lfs.locksverify", "true"]);
            case.sandbox.write_bytes(&at.folder, file, &big(2_000 + at_row));
            case.record(&at, "a large file");
            change(&at.folder);
            if !run(&at.folder, &["status", "--porcelain"]).is_empty() {
                case.record(&at, "a change");
            }
            case.locks(theirs(&[locked]));
            case.server.with(|shared| shared.objects.clear());
            case.server.with(|shared| shared.asked_for_locks.clear());
            let before = at.references();
            if side == "theirs" {
                uploads_with_git_lfs(&at.folder);
                let mut command = common::command();
                let done = command.current_dir(&at.folder).args(["push", "origin", "main"]).output().unwrap();
                assert_eq!(done.status.success(), !stops_it, "{name}: {}", String::from_utf8_lossy(&done.stderr));
            } else if stops_it {
                stops(&git, &at, &["somebody else has locked", &format!("{locked} (by Bob)"), "Nothing was pushed"]);
                assert!(case.server.lengths().is_empty(), "{name}: something was uploaded");
            } else {
                push(&git, &at.folder).unwrap();
            }
            assert_eq!(at.references() == before, stops_it, "{name}, {side}");
            let asked = case.server.with(|shared| std::mem::take(&mut shared.asked_for_locks));
            assert!(
                asked.iter().all(|body| body == "{\"ref\":{\"name\":\"refs/heads/main\"}}"),
                "{name}, {side}: {asked:?}"
            );
            // (ours looks again after the upload)
            assert_eq!(asked.len(), if side == "ours" && !stops_it { 2 } else { 1 }, "{name}, {side}");
        }
    }
}

/// The server is asked about all of them before the first one goes: a refusal of the very last one leaves nothing half done.
#[test]
fn a_refusal_in_the_last_question_uploads_and_pushes_nothing() {
    let case = alone("lfs_upload_last_refused");
    let git = engine();
    let at = case.place("ours");
    let count = 230;
    for n in 0..count {
        case.sandbox.write_bytes(&at.folder, &format!("many/{n}.bin"), &big(2_000 + n));
    }
    case.record(&at, "many");
    let references = || (at.references(), run(&at.folder, &["for-each-ref"]));
    let before = references();
    case.server.with(|shared| (shared.objects.clear(), shared.asked.clear(), shared.refuses_in_question = 3));
    let location = git.open(&at.folder).unwrap();
    let push = || git.push_noticing(&location, "main", None, None, &Cancel::new(), None);
    let said = format!("{:#}", push().unwrap_err());
    assert!(said.contains("not in this shop") && said.contains("Nothing was pushed"), "{said}");
    assert_eq!(said.matches(".bin").count(), 1, "{said}");
    let asked = case.server.asked();
    let lengths = |asked: &[(String, String)]| -> Vec<usize> {
        asked.iter().map(|(_, ids)| ids.split_whitespace().count() - 1).collect()
    };
    assert_eq!(lengths(&asked), [100, 100, 30]);
    assert_eq!((case.server.with(|shared| shared.sent.len()), case.server.lengths().len()), (0, 0));
    assert_eq!(references(), before);
    // the same push, when the server takes it
    case.server.with(|shared| shared.refuses_in_question = 0);
    push().unwrap();
    assert_eq!(lengths(&case.server.asked()), [100, 100, 30, 100, 30]);
    assert_eq!(case.server.lengths(), (0..count).map(|n| 2_000 + n).collect::<Vec<_>>());
    assert_eq!(case.server.with(|shared| shared.sent.len()), count);
    let head = run(&at.folder, &["rev-parse", "HEAD"]);
    assert_eq!(run(&at.remote, &["rev-parse", "refs/heads/main"]), head);
}

#[test]
fn a_push_with_several_locked_files_names_them_all() {
    let case = alone("lfs_upload_locks");
    let git = engine();
    let at = case.place("ours");
    run(&at.folder, &["config", "lfs.locksverify", "true"]);
    case.commit(&at, 1002);
    case.locks(theirs(&["1002.bin"]));
    stops(&git, &at, &["1002.bin (by Bob). Nothing was pushed. Push again when it is unlocked."]);
    case.commit(&at, 1003);
    case.locks(theirs(&["1002.bin", "1003.bin"]));
    let said = stops(&git, &at, &["1002.bin (by Bob)", "1003.bin (by Bob)"]);
    assert!(said.ends_with("Nothing was pushed. Push again when they are unlocked."), "{said}");
}

/// A push without a new large file: the server is asked where a file that it changes has the attribute `lockable`, by the
/// commit that is pushed, and in no other case. A setting for all repositories says nothing about one without Git LFS.
#[test]
fn a_push_without_large_files_asks_for_locks_where_a_file_can_be_locked() {
    let case = alone("lfs_upload_lockable");
    let git = engine();
    const LARGE: &str = "*.bin filter=lfs -text\n";
    const LOCKABLE: &str = "*.bin filter=lfs -text\n*.psd lockable\n";
    for (row, (name, rules, on_disk, file, asks)) in [
        ("lockable", LOCKABLE, LOCKABLE, "x.psd", true),
        ("lockable, in a folder", LOCKABLE, LARGE, "d/x.psd", true),
        ("another file", LOCKABLE, LOCKABLE, "x.txt", false),
        ("lockable on the disk only", LARGE, LOCKABLE, "x.psd", false),
        ("lockable by the person's own rules only", LARGE, LARGE, "x.psd", false),
        ("no Git LFS", "", "", "x.psd", false),
    ]
    .into_iter()
    .enumerate()
    {
        let at = case.place(&format!("ours{row}"));
        case.sandbox.write(&at.folder, ".gitattributes", rules);
        case.sandbox.write(&at.folder, file, "1\n");
        run(&at.folder, &["add", "--all"]);
        run(&at.folder, &["commit", "--quiet", "-m", "rules"]);
        push(&git, &at.folder).unwrap();
        run(&at.folder, &["config", "lfs.locksverify", "true"]);
        case.sandbox.write(&at.folder, file, "2\n");
        run(&at.folder, &["commit", "--quiet", "-a", "-m", "a change"]);
        case.sandbox.write(&at.folder, ".gitattributes", on_disk);
        if name.contains("own rules") {
            case.sandbox.write(&at.folder, ".git/info/attributes", "*.psd lockable\n");
        }
        case.server.with(|shared| shared.asked_for_locks.clear());
        case.locks(theirs(&[file]));
        if asks {
            stops(&git, &at, &[&format!("{file} (by Bob)"), "Nothing was pushed"]);
            // one's own lock, and a server that has none
            let ours = theirs(&[file]).1.replace("ours", "x").replace("theirs", "ours");
            case.locks((200, ours));
            push(&git, &at.folder).unwrap_or_else(|error| panic!("{name}: {error:#}"));
            case.sandbox.write(&at.folder, file, "3\n");
            run(&at.folder, &["commit", "--quiet", "-m", "once more", "--", file]);
            case.locks((404, "{}".to_string()));
        }
        push(&git, &at.folder).unwrap_or_else(|error| panic!("{name}: {error:#}"));
        let asked = case.server.with(|shared| shared.asked_for_locks.len());
        assert_eq!(asked, if asks { 3 } else { 0 }, "{name}");
        assert!(case.server.asked().is_empty(), "{name}: it was asked for contents");
    }
}

/// The setting for the address counts before the general one, and the repository's own where the person says nothing.
#[test]
fn whether_locks_are_looked_at_is_the_setting_that_counts() {
    let case = alone("lfs_upload_locks");
    let git = engine();
    let at = case.place("ours");
    case.commit(&at, 1002);
    case.locks(theirs(&["1002.bin", "1003.bin"]));
    let host = case.server.url("");
    let of_host = format!("lfs.{}.locksverify", host.trim_end_matches('/'));
    for (general, own, stops_it) in
        [("true", None, true), ("false", Some("true"), true), ("true", Some("false"), false)]
    {
        run(&at.folder, &["config", "lfs.locksverify", general]);
        if let Some(own) = own {
            run(&at.folder, &["config", &of_host, own]);
        }
        if stops_it {
            stops(&git, &at, &["1002.bin (by Bob)"]);
        } else {
            push(&git, &at.folder).unwrap();
        }
    }
    run(&at.folder, &["config", "--unset", "lfs.locksverify"]);
    run(&at.folder, &["config", "--unset", &of_host]);
    run(&at.folder, &["config", "--file", ".lfsconfig", "lfs.locksverify", "true"]);
    case.commit(&at, 1003);
    stops(&git, &at, &["1003.bin (by Bob)"]);
}

/// What `lfs.locksverify` in the repository's `.lfsconfig` says yes with. Where git-lfs asks for the locks the engine asks too.
/// (Known difference: it also asks for `yes`, `on` and `tRUE`, which git-lfs takes for no there.)
#[test]
fn the_words_of_a_repository_that_wants_locks_looked_at() {
    let case = case("lfs_upload_locks_words");
    let git = engine();
    case.locks(theirs(&[]));
    for (index, (word, theirs, ours)) in [
        ("true", true, true),
        ("TRUE", true, true),
        ("1", true, true),
        ("t", true, true),
        ("T", true, true),
        ("perhaps", false, false),
        ("false", false, false),
        ("2", false, false),
        ("", false, false),
        ("yes", false, true),
        ("on", false, true),
        ("tRUE", false, true),
    ]
    .into_iter()
    .enumerate()
    {
        for (side, asks) in [("theirs", theirs), ("ours", ours)] {
            let at = case.place(&format!("{side}-{index}"));
            // (the repository's own word would count before it)
            run(&at.folder, &["config", "--unset", "lfs.locksverify"]);
            run(&at.folder, &["config", "--file", ".lfsconfig", "lfs.locksverify", word]);
            case.commit(&at, 1002);
            case.server.with(|shared| shared.asked_for_locks.clear());
            if side == "theirs" {
                uploads_with_git_lfs(&at.folder);
                run(&at.folder, &["push", "--quiet", "origin", "main"]);
            } else {
                push(&git, &at.folder).unwrap_or_else(|error| panic!("{word:?}: {error:#}"));
            }
            assert_eq!(case.server.with(|shared| !shared.asked_for_locks.is_empty()), asks, "{word:?}, {side}");
        }
    }
}

/// A server without locks lets the push pass. Any other answer that is no whole list stops it, before anything is uploaded.
#[test]
fn a_push_waits_for_a_whole_list_of_locks() {
    let case = alone("lfs_upload_lock_answers");
    let git = engine();
    let at = case.place("ours");
    run(&at.folder, &["config", "lfs.locksverify", "true"]);
    case.commit(&at, 1002);
    let before = at.references();
    let page = |next: &str| (200, format!("{{\"theirs\":[],\"next_cursor\":\"{next}\"}}"));
    let said = |status: u16| (status, "{\"message\":\"words of the server\"}".to_string());
    let pages = |all: &[(&str, (u16, String))]| {
        let all = all.iter().map(|(cursor, page)| (cursor.to_string(), page.clone())).collect();
        case.server.with(|shared| shared.locks = all);
    };
    for (name, answers, parts) in [
        ("second page", vec![("", page("2")), ("2", theirs(&["1002.bin"]))], ["1002.bin (by Bob)", ""]),
        ("no second page", vec![("", page("2")), ("2", said(404))], ["did not say which files are locked", "HTTP 404"]),
        ("a circle", vec![("", page("2")), ("2", page("2"))], ["did not say which", "has no end"]),
        ("refused", vec![("", said(403))], ["HTTP 403", "words of the server"]),
        ("broken", vec![("", said(500))], ["HTTP 500", "words of the server"]),
        ("a web page", vec![("", (200, "<html>".to_string()))], ["did not say which", "no list of locks"]),
        ("empty", vec![("", (200, String::new()))], ["did not say which", "no list of locks"]),
    ] {
        pages(&answers);
        case.server.with(|shared| shared.asked_for_locks.clear());
        let error = stops(&git, &at, &parts);
        // (a circle is seen when it closes)
        assert_eq!(case.server.with(|shared| shared.asked_for_locks.len()), answers.len(), "{name}");
        assert!(error.contains("Nothing was pushed"), "{name}: {error}");
        assert_eq!(at.references(), before, "{name}");
        assert!(case.server.asked().is_empty() && case.server.lengths().is_empty(), "{name}");
    }
    pages(&[("", said(401))]);
    let error = push(&git, &at.folder).unwrap_err();
    assert!(sgd_core::needs_sign_in(&error).is_some(), "{error:#}");
    assert_eq!(at.references(), before);
    pages(&[("", said(501))]);
    push(&git, &at.folder).unwrap();
    case.commit(&at, 1003);
    pages(&[("", said(404))]);
    push(&git, &at.folder).unwrap();
    assert_eq!(case.server.lengths(), [1002, 1003]);
}

/// Page number `cursor` of a very long list of locks: 4 MB, with one lock on `1002.bin` at the end of page `last`.
fn full_page(cursor: &str, last: usize) -> String {
    let page: usize = cursor.parse().unwrap_or(0);
    let mut text = String::from("{\"theirs\":[");
    for lock in 0..3_900 {
        let name = format!("{page}/{lock}/");
        text.push_str(&format!("{{\"id\":\"1\",\"path\":\"{name}{}\"}},", "p".repeat(1_030 - name.len())));
    }
    text.push_str("{\"id\":\"1\",\"path\":\"");
    text.push_str(if page == last { "1002.bin\"}]}" } else { "other.bin\"}]" });
    if page != last {
        text.push_str(&format!(",\"next_cursor\":\"{}\"}}", page + 1));
    }
    text
}

/// A very long list of locks is read to its end, page by page, up to 256 MiB.
#[test]
fn a_very_long_list_of_locks_has_a_bound() {
    let case = alone("lfs_upload_many_locks");
    let git = engine();
    let at = case.place("ours");
    run(&at.folder, &["config", "lfs.locksverify", "true"]);
    case.commit(&at, 1002);
    let before = at.references();
    let bytes = full_page("1", 9).len();
    assert!(bytes > 4_000_000, "{bytes}");
    let most = 256 * 1024 * 1024 / full_page("10", 99).len();
    for (pages, says) in [(most, "1002.bin. Nothing was pushed"), (most + 1, "its list of locks is too long")] {
        case.server.with(|shared| {
            shared.asked_for_locks.clear();
            shared.pages_of_locks = Some(Box::new(move |cursor| full_page(cursor, pages - 1)));
        });
        stops(&git, &at, &[says, "Nothing was pushed"]);
        assert_eq!(case.server.with(|shared| shared.asked_for_locks.len()), pages);
        assert_eq!(at.references(), before);
        assert!(case.server.asked().is_empty() && case.server.lengths().is_empty());
    }
    // a circle of several pages, and a cancel in the middle
    case.server.with(|shared| {
        shared.asked_for_locks.clear();
        shared.pages_of_locks = Some(Box::new(|cursor| {
            let page: usize = cursor.parse().unwrap_or(0);
            format!("{{\"theirs\":[],\"next_cursor\":\"{}\"}}", if page == 7 { 3 } else { page + 1 })
        }));
    });
    stops(&git, &at, &["its list of locks has no end", "Nothing was pushed"]);
    assert!(case.server.with(|shared| shared.asked_for_locks.len()) < 30);
    let cancel = Cancel::new();
    let theirs = cancel.clone();
    case.server.with(|shared| {
        shared.asked_for_locks.clear();
        shared.pages_of_locks = Some(Box::new(move |cursor| {
            if cursor == "5" {
                theirs.cancel();
            }
            full_page(cursor, usize::MAX)
        }));
    });
    let location = git.open(&at.folder).unwrap();
    let error = git.push_noticing(&location, "main", Some("origin"), None, &cancel, None).unwrap_err();
    assert!(sgd_core::is_cancelled(&error), "{error:#}");
    assert_eq!(case.server.with(|shared| shared.asked_for_locks.len()), 6);
    assert_eq!(at.references(), before);
    assert!(case.server.asked().is_empty() && case.server.lengths().is_empty());
}

/// The path of a lock is compared as it is, and shown without what would change the text around it.
#[test]
fn the_path_of_a_lock_is_shown_clean() {
    let case = alone("lfs_upload_lock_path");
    let git = engine();
    let at = case.place("ours");
    run(&at.folder, &["config", "lfs.locksverify", "true"]);
    // (Windows has no file with a control character in its name)
    let (name, sent) = match cfg!(windows) {
        true => ("x\u{202e}y.txt", "x\\u202ey.txt"),
        false => ("x\u{1b}[31m\u{202e}\ny.txt", "x\\u001b[31m\\u202e\\ny.txt"),
    };
    case.sandbox.write(&at.folder, name, "1\n");
    case.commit(&at, 1002);
    case.locks(theirs(&["xy.txt", "x y.txt"]));
    push(&git, &at.folder).unwrap();
    case.sandbox.write(&at.folder, name, "2\n");
    case.commit(&at, 1003);
    case.locks(theirs(&[sent]));
    let said = format!("{:#}", stops(&git, &at, &["y.txt (by Bob)", "Nothing was pushed"]));
    assert!(said.contains(if cfg!(windows) { ": xy.txt" } else { ": x y.txt" }), "{said:?}");
    assert!(!said.contains(['\u{1b}', '\u{202e}']), "{said:?}");
}

/// The upload can take hours: the locks are looked at again behind it.
#[test]
fn a_file_that_is_locked_during_the_upload_stops_the_push() {
    let case = alone("lfs_upload_locked_meanwhile");
    let git = engine();
    let at = case.place("ours");
    run(&at.folder, &["config", "lfs.locksverify", "true"]);
    case.commit(&at, 1002);
    case.locks(theirs(&[]));
    let shared = case.server.shared.clone();
    let locks: Once = Box::new(move || {
        shared.lock().unwrap().locks = HashMap::from([(String::new(), theirs(&["1002.bin"]))]);
    });
    case.server.with(|shared| shared.meanwhile.push(locks));
    let before = at.references();
    stops(&git, &at, &["1002.bin (by Bob)", "Nothing was pushed"]);
    assert_eq!(at.references(), before);
    case.locks(theirs(&[]));
    push(&git, &at.folder).unwrap();
}

/// What the remote has already is no change of this push, also where the way to it leads past the branches that are known.
#[test]
fn a_change_that_the_remote_has_already_does_not_count_for_a_lock() {
    let case = alone("lfs_upload_lock_history");
    let git = engine();
    let at = case.place("ours");
    case.commit(&at, 1002);
    case.commit(&at, 1003);
    push(&git, &at.folder).unwrap();
    run(&at.folder, &["config", "lfs.locksverify", "true"]);
    case.locks(theirs(&["1002.bin"]));
    run(&at.folder, &["checkout", "--quiet", "-f", "-b", "topic", "HEAD~1"]);
    case.commit(&at, 1004);
    git.push(&git.open(&at.folder).unwrap(), "topic", Some("origin"), None).unwrap();
    assert!(at.references().contains("refs/heads/topic"));
}

/// Only the repository's `.lfsconfig` names the server: the person sees where the files go, and at a failure too.
#[test]
fn a_server_that_only_the_repository_names_is_shown() {
    let case = alone("lfs_upload_stranger");
    let git = engine();
    for (is_strange, setting) in [(true, ".lfsconfig"), (false, "own")] {
        let at = case.place(setting.trim_start_matches('.'));
        if is_strange {
            run(&at.folder, &["config", "--unset", "lfs.url"]);
            run(&at.folder, &["config", "--file", ".lfsconfig", "lfs.url", &case.server.url("lfs")]);
        }
        case.commit(&at, 1002);
        let phases = RefCell::new(Vec::new());
        let told = |progress: Progress| phases.borrow_mut().push((progress.phase, progress.can_cancel));
        let location = git.open(&at.folder).unwrap();
        git.push_with_progress(&location, "main", None, Some(&told), &Cancel::new(), None).unwrap();
        let host = format!("127.0.0.1:{}", case.server.port);
        let expected = match is_strange {
            true => format!("{} to {host}", Progress::UPLOADING_LARGE_FILES),
            false => Progress::UPLOADING_LARGE_FILES.to_string(),
        };
        assert!(phases.borrow().contains(&(expected, true)), "{:?}", phases.borrow());
        case.server.with(|shared| shared.objects.clear());
    }
}

#[test]
fn a_cancel_during_the_upload_pushes_nothing() {
    let case = alone("lfs_upload_cancel");
    let git = engine();
    let at = case.place("ours");
    case.commit(&at, 1002);
    let cancel = Cancel::new();
    let theirs = cancel.clone();
    let stops: Once = Box::new(move || {
        theirs.cancel();
        std::thread::sleep(Duration::from_millis(300));
    });
    case.server.with(|shared| shared.meanwhile.push(stops));
    let before = at.references();
    let location = git.open(&at.folder).unwrap();
    let error = git.push_with_progress(&location, "main", None, None, &cancel, None).unwrap_err();
    assert!(sgd_core::is_cancelled(&error), "{error:#}");
    assert_eq!(at.references(), before);
    assert!(!git.write_in_progress(&location));
}

/// The question for a sign-in is the server's of the large files, and it is asked before anything is pushed.
#[test]
fn a_server_that_asks_for_a_sign_in_gets_one_before_anything_is_pushed() {
    let case = alone("lfs_upload_sign_in");
    let git = engine();
    let at = case.place("ours");
    case.commit(&at, 1002);
    case.server.with(|shared| shared.asks_for_a_sign_in = true);
    let before = at.references();
    let error = push(&git, &at.folder).unwrap_err();
    let asks = sgd_core::needs_sign_in(&error).unwrap_or_else(|| panic!("{error:#}")).clone();
    assert!(asks.large_files.is_some() && asks.host.contains(&case.server.port.to_string()));
    assert_eq!(at.references(), before);
    git.set_session_credential(&asks.url, "ann", "not-a-real-password");
    push(&git, &at.folder).unwrap();
    assert_eq!(case.server.lengths(), [1002]);
}

/// Gives `ann` and her password to who asks Git for a sign-in, and keeps nothing.
const HELPER: &str = "credential.helper=!f() { echo username=ann; echo password=not-a-real-password; }; f";

/// The server asks for a sign-in at the addresses of the contents too, and its answers do not give one for there.
#[test]
fn a_content_goes_with_the_sign_in_where_git_lfs_sends_it_along() {
    let case = case("lfs_upload_signed_in");
    let mut seen = Vec::new();
    for who in ["theirs", "ours"] {
        let at = case.place(who);
        case.commit(&at, 1002);
        case.commit(&at, 1003);
        case.server.with(|shared| {
            (shared.asks_for_a_sign_in, shared.contents_ask_for_a_sign_in) = (true, true);
            shared.objects.clear();
            shared.signed_in.clear();
        });
        if who == "theirs" {
            uploads_with_git_lfs(&at.folder);
            run(&at.folder, &["-c", HELPER, "push", "--quiet", "origin", "main"]);
        } else {
            let git = engine();
            git.set_session_credential(&case.server.url("lfs"), "ann", "not-a-real-password");
            push(&git, &at.folder).unwrap_or_else(|error| panic!("{error:#}"));
        }
        let mut signed_in = case.server.with(|shared| std::mem::take(&mut shared.signed_in));
        signed_in.sort();
        assert_eq!(run(&at.folder, &["rev-parse", "HEAD"]), run(&at.remote, &["rev-parse", "main"]), "{who}");
        seen.push((signed_in, case.server.lengths()));
    }
    assert_eq!(seen[0], seen[1]);
    let of = |method: &str| seen[0].0.iter().filter(|(known, _)| known == method).count();
    assert_eq!((of("PUT"), of("POST"), &seen[0].1[..]), (2, 2, &[1002, 1003][..]), "the premise");
}

/// The server takes the sign-in for the question and not for the content: said once, and nobody is asked for another. (git-lfs
/// 3.8.1 sends the content again without an end.)
#[test]
fn a_sign_in_that_a_content_is_refused_with_is_named() {
    let case = alone("lfs_upload_not_signed_in");
    let git = engine();
    let at = case.place("ours");
    case.commit(&at, 1002);
    case.server.with(|shared| {
        (shared.asks_for_a_sign_in, shared.contents_ask_for_a_sign_in) = (true, true);
        shared.refuses.insert(1002, 401);
    });
    git.set_session_credential(&case.server.url("lfs"), "ann", "not-a-real-password");
    let error = push(&git, &at.folder).unwrap_err();
    assert!(sgd_core::needs_sign_in(&error).is_none(), "{error:#}");
    let said = stops(&git, &at, &["1002.bin", "HTTP 401", "did not accept the sign-in", "Nothing was pushed"]);
    assert!(!said.contains("not-a-real") && !said.contains("ann"), "{said}");
    // (once in each of the two pushes)
    assert_eq!(case.server.with(|shared| std::mem::take(&mut shared.sent)), [1002, 1002]);
}

/// The question needs no sign-in, and the address of the content asks for one. (git-lfs 3.8.1 signs in there.)
#[test]
fn a_server_that_asks_for_a_sign_in_only_at_the_content_gets_nothing_and_is_named() {
    let case = alone("lfs_upload_asks_there");
    let git = engine();
    let at = case.place("ours");
    case.commit(&at, 1002);
    case.server.with(|shared| shared.contents_ask_for_a_sign_in = true);
    git.set_session_credential(&case.server.url("lfs"), "ann", "not-a-real-password");
    let there = "asks for a sign-in at the address of the content itself";
    stops(&git, &at, &["1002.bin", "HTTP 401", there, "at the question for the large files", "Nothing was pushed"]);
    assert_eq!(case.server.lengths(), [0; 0]);
}

fn oid_of(at: &Place, path: &str) -> String {
    let pointer = run(&at.folder, &["show", &format!("HEAD:{path}")]);
    pointer.lines().nth(1).unwrap().trim_start_matches("oid sha256:").to_string()
}

/// The files below `folder`, by their paths there.
fn files(folder: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut found = BTreeMap::new();
    let mut open = vec![folder.to_path_buf()];
    while let Some(next) = open.pop() {
        for entry in std::fs::read_dir(&next).into_iter().flatten().flatten() {
            match entry.path() {
                path if path.is_dir() => open.push(path),
                path => drop(found.insert(text(path.strip_prefix(folder).unwrap()), std::fs::read(&path).unwrap())),
            }
        }
    }
    found
}

impl Case {
    /// A place whose large files go where the commits go, into the folder of the remote. (It has none yet, also not that of
    /// the first commit, which Git pushed.)
    fn of_a_folder(&self, name: &str) -> Place {
        let at = self.place(name);
        run(&at.folder, &["config", "--unset", "lfs.url"]);
        at
    }
}

impl Place {
    fn store(&self) -> PathBuf {
        self.remote.join("lfs").join("objects")
    }

    fn own_store(&self) -> PathBuf {
        self.folder.join(".git").join("lfs").join("objects")
    }

    fn object(&self, path: &str) -> PathBuf {
        let oid = oid_of(self, path);
        self.store().join(&oid[..2]).join(&oid[2..4]).join(&oid)
    }

    /// Everything that has the name of an object is that object.
    fn assert_whole(&self, step: &str) {
        let own = files(&self.own_store());
        for (name, bytes) in files(&self.store()) {
            assert!(own.get(&name) == Some(&bytes), "{step}: {name}");
        }
    }
}

/// The contents, and on Unix the rights: the setting of the remote's repository counts, not that of the one who pushes. (The
/// files of git-lfs keep the rights they had here, as they are the same files; ours have those that git-lfs gives to what
/// it writes itself.)
#[test]
fn a_push_into_a_folder_puts_there_what_git_lfs_puts() {
    let case = case("lfs_upload_folder");
    let git = engine();
    for (name, there, here, rights) in [
        ("plain", None, None, None),
        ("group", Some("group"), None, Some(0o660)),
        ("own", Some("0600"), Some("group"), Some(0o600)),
        ("read", Some("0640"), None, Some(0o640)),
    ] {
        let [theirs, ours] = ["theirs", "ours"].map(|side| {
            let at = case.of_a_folder(&format!("{name}-{side}"));
            for (folder, value) in [(&at.remote, there), (&at.folder, here)] {
                if let Some(value) = value {
                    run(folder, &["config", "core.sharedRepository", value]);
                }
            }
            run(&at.folder, &["config", "lfs.locksverify", "true"]);
            case.commit(&at, 1002);
            case.commit(&at, 1003);
            at
        });
        uploads_with_git_lfs(&theirs.folder);
        run(&theirs.folder, &["push", "--quiet", "origin", "main"]);
        push(&git, &ours.folder).unwrap();
        assert_eq!(run(&ours.remote, &["rev-parse", "main"]), run(&ours.folder, &["rev-parse", "main"]), "{name}");
        assert!(files(&ours.store()) == files(&theirs.store()), "{name}");
        assert_eq!(files(&ours.store()).len(), 2, "{name}");
        assert!(files(&ours.remote.join("lfs/tmp")).is_empty(), "{name}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, PermissionsExt};
            let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
            let (own, other) = (ours.object("1002.bin"), theirs.object("1002.bin"));
            for up in 1..=4 {
                let folder = |object: &Path| mode(object.ancestors().nth(up).unwrap());
                assert_eq!(folder(&own), folder(&other), "{name}: {up} above the object");
            }
            if let Some(rights) = rights {
                assert_eq!(mode(&own), rights, "{name}");
            }
            assert_eq!(std::fs::metadata(&own).unwrap().nlink(), 1, "{name}: a copy");
        }
        #[cfg(not(unix))]
        let _ = rights;
    }
    assert!(case.server.asked().is_empty());
}

/// The process dies at each step in turn. The branch has not moved, and whatever has the name of an object is whole. The next
/// push does the rest.
#[test]
fn a_push_into_a_folder_that_is_killed_leaves_nothing_half_made() {
    let case = alone("lfs_upload_folder_killed");
    let git = engine();
    let at = case.of_a_folder("ours");
    // (one at a time, in the thread that hears of the steps)
    run(&at.folder, &["config", "lfs.concurrenttransfers", "1"]);
    case.commit(&at, 1002);
    case.commit(&at, 700_000);
    let (before, was) = (at.references(), run(&at.remote, &["rev-parse", "main"]));
    let push_until = |this: Run| {
        sgd_core::native_write::set_failpoint(Some(Box::new(move |step| {
            (step.starts_with("lfs:") && this.is_at(step)).then_some(true)
        })));
        let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| push(&git, &at.folder)));
        sgd_core::native_write::set_failpoint(None);
        done
    };
    let is_done = |step: &str| {
        assert_eq!(run(&at.remote, &["rev-parse", "main"]), run(&at.folder, &["rev-parse", "main"]), "{step}");
        at.assert_whole(step);
        assert!(at.object("1002.bin").exists() && at.object("700000.bin").exists(), "{step}");
    };
    let mut every = EveryStep::default();
    for this in every.by_ref() {
        // (as before the first push)
        let _ = std::fs::remove_dir_all(at.remote.join("lfs"));
        run(&at.remote, &["update-ref", "refs/heads/main", was.trim()]);
        run(&at.folder, &["update-ref", "refs/remotes/origin/main", was.trim()]);
        let done = push_until(this.clone());
        let Some(step) = this.reached().map(|step| format!("{step:?}")) else {
            done.unwrap().unwrap();
            is_done("not stopped");
            continue;
        };
        assert!(done.is_err(), "{step}");
        assert_eq!(at.references(), before, "{step}");
        at.assert_whole(&step);
        // the next push meets what this one left, and dies at the same step where it still has one
        match push_until(this.once_more()) {
            Ok(done) => done.unwrap(),
            Err(_) => {
                assert_eq!(at.references(), before, "{step}, twice");
                at.assert_whole(&step);
                push(&git, &at.folder).unwrap();
            }
        }
        is_done(&step);
    }
    for step in ["lfs:copy", "lfs:part", "lfs:full", "lfs:rename", "lfs:folder"] {
        assert!(every.had.iter().any(|had| had.name == step), "{step} was not reached: {:?}", every.had);
    }
}

/// Several go at a time. One that can't be put there stops the others: nothing half-made stays, no branch moves, and the next
/// push sends the rest.
#[test]
fn one_file_that_a_folder_does_not_take_stops_the_others() {
    let case = alone("lfs_upload_folder_one_fails");
    let git = engine();
    let at = case.of_a_folder("ours");
    // (long enough that the others are in the middle of theirs)
    let sizes: Vec<usize> = (0..8).map(|number| 5_000_000 + number).collect();
    for size in &sizes {
        case.commit(&at, *size);
    }
    // (a file stands where one of them needs a folder)
    let refused = at.object("5000005.bin");
    let in_the_way = refused.parent().unwrap();
    std::fs::create_dir_all(in_the_way.parent().unwrap()).unwrap();
    std::fs::write(in_the_way, "").unwrap();
    let before = at.references();
    let said = stops(&git, &at, &["5000005.bin", "could not be written there", "Nothing was pushed"]);
    assert_eq!(said.matches(".bin").count(), 1, "{said}");
    assert_eq!(at.references(), before);
    assert!(files(&at.remote.join("lfs/tmp")).is_empty());
    std::fs::remove_file(in_the_way).unwrap();
    at.assert_whole("one failed");
    push(&git, &at.folder).unwrap();
    at.assert_whole("the end");
    assert_eq!(files(&at.store()).len(), sizes.len());
    assert!(files(&at.remote.join("lfs/tmp")).is_empty());
}

/// What is known before is looked at before: the folder of the remote gets nothing.
#[test]
fn a_push_into_a_folder_that_is_refused_puts_nothing_there() {
    let case = alone("lfs_upload_folder_refused");
    let git = engine();
    let nothing_there = |at: &Place| assert!(!at.remote.join("lfs").exists(), "{:?}", files(&at.remote.join("lfs")));

    let at = case.of_a_folder("behind");
    case.commit(&at, 1002);
    let tree = run(&at.remote, &["rev-parse", "main^{tree}"]);
    let other = run(&at.folder, &["commit-tree", "-m", "other", tree.trim()]);
    run(&at.folder, &["push", "--quiet", "--force", "origin", &format!("{}:refs/heads/main", other.trim())]);
    stops(&git, &at, &["fast-forward"]);
    nothing_there(&at);

    let at = case.of_a_folder("used");
    run(&at.remote, &["config", "core.bare", "false"]);
    case.commit(&at, 1002);
    stops(&git, &at, &[]);
    nothing_there(&at);

    let at = case.of_a_folder("elsewhere");
    run(&at.remote, &["config", "lfs.storage", "other"]);
    case.commit(&at, 1002);
    stops(&git, &at, &["lfs.storage", "elsewhere.git", "Nothing was pushed"]);
    nothing_there(&at);

    let at = case.of_a_folder("lacks");
    case.commit(&at, 1002);
    let own = at.own_store().join(at.object("1002.bin").strip_prefix(at.store()).unwrap());
    std::fs::remove_file(&own).unwrap();
    stops(&git, &at, &["1002.bin", "neither in this repository nor on", "Nothing was pushed"]);
    nothing_there(&at);
    // it is here, but another content has its name
    std::fs::write(&own, vec![7; 1002]).unwrap();
    stops(&git, &at, &["1002.bin", "not the file that the pointer names", "Nothing was pushed"]);
    assert!(files(&at.remote.join("lfs")).is_empty());

    // what is there under the name is not written over, whatever it is
    let at = case.of_a_folder("other");
    case.commit(&at, 1002);
    let there = at.object("1002.bin");
    std::fs::create_dir_all(there.parent().unwrap()).unwrap();
    for other in [vec![7; 1002], vec![7; 10]] {
        std::fs::write(&there, &other).unwrap();
        stops(&git, &at, &["1002.bin", "something else under its name", "Nothing was pushed"]);
        assert!(std::fs::read(&there).unwrap() == other && files(&at.remote.join("lfs")).len() == 1);
    }
    std::fs::write(&there, big(1002)).unwrap();
    let time = std::time::SystemTime::now() - Duration::from_secs(1000);
    std::fs::File::options().write(true).open(&there).unwrap().set_modified(time).unwrap();
    push(&git, &at.folder).unwrap();
    assert_eq!(std::fs::metadata(&there).unwrap().modified().unwrap(), time, "it was right, and stays");
}

#[test]
fn a_cancel_during_the_copy_into_a_folder_pushes_nothing() {
    let case = alone("lfs_upload_folder_cancel");
    let git = engine();
    let at = case.of_a_folder("ours");
    case.commit(&at, 3_000_000);
    let cancel = Cancel::new();
    let seen = RefCell::new(Vec::new());
    let told = |progress: Progress| {
        if progress.phase == Progress::UPLOADING_LARGE_FILES {
            cancel.cancel();
            seen.borrow_mut().push((progress.percent, progress.can_cancel));
        }
    };
    let before = at.references();
    let location = git.open(&at.folder).unwrap();
    let error = git.push_with_progress(&location, "main", None, Some(&told), &cancel, None).unwrap_err();
    assert!(sgd_core::is_cancelled(&error), "{error:#}");
    assert_eq!(seen.borrow().first(), Some(&(Some(0), true)));
    assert_eq!(at.references(), before);
    assert!(files(&at.remote.join("lfs")).is_empty());
    push(&git, &at.folder).unwrap();
    at.assert_whole("the end");
}
