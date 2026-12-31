//! A pack is stored whole, or an error says why and nothing is left behind; taking it in can be cancelled in every round, and
//! the bases of a change are followed to a whole object (`third_party/libgit2-sys/README.md`, patches 45 and 47). Each case runs
//! in a process of its own.
//!
//! The cases through a server need `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`.
#![cfg(unix)]

#[path = "native_transport/harness.rs"]
mod harness;
#[path = "common/packs.rs"]
mod packs_by_hand;

use harness::{Scratch, commit, init, oracle_command, run_git, serial};
use packs_by_hand::{
    BLOB, BY_PLACE, COMMIT, TREE, change, head, id_of, named, number, pack, packed, put_into_the_store, whole,
};
use sgd_core::{Cancel, GitAuthentication, GitAuthenticationKind, is_cancelled};
use std::cell::Cell;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

macro_rules! gated {
    () => {
        if !harness::enabled() {
            println!("SKIPPED: set {} = 1 to run the transport tests", harness::GATE);
            return;
        }
    };
}

const CASE: &str = "SGD_PACK_STORING_CASE";
const LONGEST: Duration = Duration::from_secs(60);
/// For the longer work.
const LONGEST_WORK: Duration = Duration::from_secs(300);

// ---- packs ---------------------------------------------------------------------------------------------------------

fn text(number: usize) -> Vec<u8> {
    format!("the first line of a text that is long enough\nand line {number} of the same text\n").into_bytes()
}

/// What copies the whole base, of `size` bytes (less than 16 MB).
fn copy(size: usize) -> Vec<u8> {
    [number(size), number(size), vec![0xf0], size.to_le_bytes()[..3].to_vec()].concat()
}

fn by_name(base: &[u8], result: &[u8]) -> Vec<u8> {
    named("blob", base, &change(base, result))
}

/// The base is `back` bytes before.
fn by_place(back: usize, change: &[u8]) -> Vec<u8> {
    let (mut place, mut rest) = (vec![(back & 0x7f) as u8], back >> 7);
    while rest > 0 {
        rest -= 1;
        place.insert(0, 0x80 | (rest & 0x7f) as u8);
        rest >>= 7;
    }
    [head(BY_PLACE, change.len()), place, packed(change)].concat()
}

struct Made {
    name: &'static str,
    /// It can be stored.
    good: bool,
    /// The blobs the repository has already.
    here: Vec<Vec<u8>>,
    objects: Vec<Vec<u8>>,
}

fn packs() -> Vec<Made> {
    let t = text;
    let one = || whole(BLOB, &t(1));
    let bad = |name, here, objects| Made { name, good: false, here, objects };
    vec![
        bad("row 1", vec![], vec![one(), whole(BLOB, &t(2)), by_name(&t(1), &t(2))]),
        bad("row 2", vec![], vec![one(), by_name(&t(1), &t(1))]),
        bad("row 3", vec![], vec![one(), by_name(&t(1), &t(2)), by_name(&t(1), &t(2))]),
        bad("row 4", vec![], vec![one(), by_place(one().len(), &change(&t(1), &t(1)))]),
        bad("row 5", vec![], vec![one(), by_name(&t(1), &t(1)), by_name(&t(3), &t(4))]),
        bad("row 6", vec![], vec![by_name(&t(1), &t(2))]),
        bad("row 7", vec![], vec![by_name(&t(1), &t(2)), by_name(&t(2), &t(1))]),
        bad("row 8", vec![t(1), t(2)], vec![by_name(&t(1), &t(2)), by_name(&t(2), &t(1))]),
        bad("row 9", vec![], vec![by_name(&t(1), &t(1))]),
        bad("row 10", vec![t(1)], vec![by_name(&t(1), &t(1))]),
        bad("row 11", vec![], vec![one(), one()]),
        Made { name: "good: changes in the wrong order", good: true, here: vec![], objects: chain(40) },
        Made {
            name: "good: bases that are here",
            good: true,
            here: vec![t(1), t(3)],
            objects: vec![by_name(&t(1), &t(2)), by_name(&t(3), &t(4))],
        },
    ]
}

/// `length` changes, one after the other.
fn chain(length: usize) -> Vec<Vec<u8>> {
    let changes = (1..=length).rev().map(|n| by_name(&text(n), &text(n + 1)));
    changes.chain([whole(BLOB, &text(1))]).collect()
}

/// For where the objects are looked at.
fn looked_at() -> Vec<Vec<u8>> {
    vec![whole(TREE, b""), named("tree", b"", &change(b"", b"this is no tree"))]
}

// ---- a process of its own ------------------------------------------------------------------------------------------

/// Runs `case` in a process of its own. What it printed, or how it ended.
fn alone(case: &str) -> Result<String, String> {
    alone_within(LONGEST, case)
}

fn alone_within(longest: Duration, case: &str) -> Result<String, String> {
    let output = place_for(case);
    let started = Instant::now();
    let mut child = std::process::Command::new("sh")
        .args(["-c", "ulimit -v 2097152; ulimit -c 0; exec \"$0\" --exact one_case --nocapture --test-threads=1"])
        .arg(std::env::current_exe().unwrap())
        .env(CASE, case)
        .stdout(std::fs::File::create(&output).unwrap())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break Some(status);
        }
        if started.elapsed() > longest {
            child.kill().unwrap();
            child.wait().unwrap();
            break None;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let said = std::fs::read_to_string(&output).unwrap_or_default();
    let _ = std::fs::remove_file(&output);
    match status {
        None => Err(format!("stopped after {} s; {said}", longest.as_secs())),
        Some(status) if !status.success() => Err(format!("{status} after {:?}; {said}", started.elapsed())),
        Some(_) => Ok(said),
    }
}

/// A new name in the folder for temporary files.
fn place_for(case: &str) -> PathBuf {
    let name: String = case.chars().filter(char::is_ascii_alphanumeric).collect();
    std::env::temp_dir().join(format!("pack-storing-{}-{name}", std::process::id()))
}

/// The other side of `alone`.
#[test]
fn one_case() {
    let Ok(case) = std::env::var(CASE) else { return };
    let (way, name) = case.split_once(": ").unwrap();
    match way {
        "store" | "look and store" => {
            let made = packs().into_iter().find(|made| made.name == name);
            let (here, objects) = made.map_or_else(|| (vec![], looked_at()), |made| (made.here, made.objects));
            Bare::new(name, &here).store(&pack(&objects), way == "look and store", |_, _| true);
        }
        "cancel" => cancel(name),
        "again" => again(name),
        "on threads" => on_threads(name),
        "read" | "header" => read(way, name),
        "engine" => engine(name),
        _ => through_a_server(way, name),
    }
}

/// The files below `objects`.
fn files(objects: &Path) -> Vec<String> {
    let (mut found, mut open) = (Vec::new(), vec![objects.to_path_buf()]);
    while let Some(folder) = open.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                open.push(path);
            } else {
                found.push(path.strip_prefix(objects).unwrap().display().to_string());
            }
        }
    }
    found.sort();
    found
}

struct Bare {
    folder: PathBuf,
    repo: git2::Repository,
}

impl Bare {
    fn new(name: &str, here: &[Vec<u8>]) -> Bare {
        let folder = place_for(name).with_extension("git");
        let repo = git2::Repository::init_bare(&folder).unwrap();
        for data in here {
            repo.blob(data).unwrap();
        }
        Bare { folder, repo }
    }

    /// Stores `pack`; `verify` looks at each object. `go_on` is asked with whether everything has come, and how many changes
    /// are resolved.
    fn store(&self, pack: &[u8], verify: bool, go_on: impl Fn(bool, usize) -> bool) {
        let objects = self.folder.join("objects");
        let before = files(&objects);
        let odb = self.repo.odb().unwrap();
        let mut indexer = git2::Indexer::new(Some(&odb), &objects.join("pack"), 0o444, verify).unwrap();
        let all_here = Rc::new(Cell::new(false));
        let asked = all_here.clone();
        indexer.progress(move |progress| go_on(asked.get(), progress.indexed_deltas()));
        if let Err(error) = indexer.write_all(pack) {
            println!("stored: Err({error})");
            drop(indexer);
        } else {
            all_here.set(true);
            println!("stored: {:?}", indexer.commit().map_err(|error| error.message().to_string()));
        }
        let after = files(&objects);
        println!("left: {:?}", after.iter().filter(|file| !before.contains(file)).collect::<Vec<_>>());
    }
}

impl Drop for Bare {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

fn cancel(name: &str) {
    let bare = Bare::new(name, &[]);
    if name == "at the first round" {
        bare.store(&pack(&[by_name(&text(1), &text(2))]), false, |all_here, _| !all_here);
    } else {
        let last = Rc::new(Cell::new(0));
        let seen = last.clone();
        bare.store(&pack(&chain(3_000)), false, move |_, resolved| {
            seen.set(resolved);
            resolved < 10
        });
        println!("resolved: {}", last.get());
    }
}

/// Reads the text 1 from a store that has the pack of the row `name`.
fn read(way: &str, name: &str) {
    let object = |of: usize, base: usize| (id_of("blob", &text(of)), by_name(&text(base), &text(of)));
    let objects = match name {
        "row 1" => vec![object(1, 1)],
        "row 5" => vec![object(1, 2)],
        "row 2" => vec![object(1, 2), object(2, 1)],
        "row 3" => vec![object(1, 2), object(2, 3), object(3, 2)],
        "row 4" => (1..=300).map(|n| object(n, if n == 300 { 150 } else { n + 1 })).collect(),
        _ => {
            let changes = (1..300).map(|n| object(n, n + 1));
            changes.chain([(id_of("blob", &text(300)), whole(BLOB, &text(300)))]).collect()
        }
    };
    let bare = Bare::new(&format!("{way} {name}"), &[]);
    put_into_the_store(&bare.folder, &objects);
    if name == "row 5" {
        put_into_the_store(&bare.folder, &[object(2, 1)]);
    }
    let repo = git2::Repository::open(&bare.folder).unwrap();
    let (odb, id) = (repo.odb().unwrap(), git2::Oid::from_bytes(&id_of("blob", &text(1))).unwrap());
    let read = if way == "header" {
        odb.read_header(id).map(|(size, _)| size == text(1).len())
    } else {
        odb.read(id).map(|object| object.data() == text(1))
    };
    println!("read: {read:?}");
}

/// `what` in a repository whose branch `side` needs the text 1.
fn engine(what: &str) {
    let scratch = Scratch::new("pack_answers");
    let work = scratch.work("work");
    let bare = scratch.path("bare.git");
    run_git(&work, &["init", "--quiet", "--bare", bare.to_str().unwrap()]);
    run_git(&work, &["remote", "add", "origin", bare.to_str().unwrap()]);
    run_git(&work, &["push", "--quiet", "-u", "origin", "main"]);
    run_git(&work, &["switch", "--quiet", "-c", "side"]);
    commit(&work, "g.txt", std::str::from_utf8(&text(1)).unwrap(), "two");
    commit(&work, "h.txt", "h\n", "three");
    if ["switch", "merge", "clone"].contains(&what) {
        run_git(&work, &["switch", "--quiet", "main"]);
    }
    let head = run_git(&work, &["rev-parse", "HEAD"]);
    let side = run_git(&work, &["rev-parse", "side"]);
    let two = run_git(&work, &["rev-parse", "side~1"]);
    let id = id_of("blob", &text(1));
    let name = git2::Oid::from_bytes(&id).unwrap().to_string();
    std::fs::remove_file(work.join(".git/objects").join(&name[..2]).join(&name[2..])).unwrap();
    put_into_the_store(&work.join(".git"), &[(id, whole(BLOB, &text(1))), (id, by_name(&text(1), &text(1)))]);

    let git = harness::git(harness::engine_variables());
    let location = git.open(&work).unwrap();
    let cancel = Cancel::new();
    let started = Instant::now();
    let outcome: anyhow::Result<()> = match what {
        "patch" => {
            let request = sgd_core::DiffRequest {
                directory: work.clone(),
                path: "g.txt".into(),
                old_path: None,
                kind: sgd_core::DiffKind::Commit,
                commit: Some(two),
                parent: None,
                ignore_whitespace: false,
                full_context: false,
            };
            git.patch(&location, &request).map(drop)
        }
        "patch of a change" => {
            std::fs::write(work.join("g.txt"), "other\n").unwrap();
            let request = sgd_core::DiffRequest {
                directory: work.clone(),
                path: "g.txt".into(),
                old_path: None,
                kind: sgd_core::DiffKind::Worktree,
                commit: None,
                parent: None,
                ignore_whitespace: false,
                full_context: false,
            };
            git.patch(&location, &request).map(drop)
        }
        "files" => git.commit_files(&location, &two, None).map(drop),
        "status" => {
            std::fs::write(work.join("g.txt"), "other\n").unwrap();
            git.status(&location).map(drop)
        }
        "history" => git.history_page(&location, &side, 0, 50).map(drop),
        "switch" => git.switch_noticing(&location, "side", None, &cancel).map(drop),
        "merge" => git.merge_branch(&location, "main", &head, "side", None, &cancel),
        "clone" => git.clone_repository(work.to_str().unwrap(), &scratch.path("clone"), &cancel, None).map(drop),
        "push" => git.push(&location, "side", Some("origin"), None),
        "squash" => git.squash_commits(&location, "side", &head, &[side, two], "both", None),
        _ => unreachable!("{what}"),
    };
    println!("ended after {:?}: {:?}", started.elapsed(), outcome.map_err(|error| format!("{error:#}")));
}

/// The same pack 400 times.
fn again(name: &str) {
    let size = 8 << 20;
    let bare = Bare::new(name, &[]);
    let (objects, verify) = if name == "row 1" {
        let base = whole(BLOB, &vec![b'a'; size]);
        let same = by_place(base.len(), &copy(size));
        (vec![base, same], false)
    } else {
        let tree = bare.repo.treebuilder(None).unwrap().write().unwrap();
        let mut text =
            format!("tree {tree}\nauthor A <a@example.com> 1 +0000\ncommitter A <a@example.com> 1 +0000\n\n");
        text.extend(std::iter::repeat_n('a', size));
        bare.repo.odb().unwrap().write(git2::ObjectType::Commit, text.as_bytes()).unwrap();
        (vec![whole(COMMIT, text.as_bytes())], true)
    };
    let pack = pack(&objects);
    for _ in 0..400 {
        bare.store(&pack, verify, |_, _| true);
    }
    println!("did it 400 times");
}

const ON_THREADS: [&str; 2] = ["row 1", "row 2"];

/// The object that the error of the row names.
fn named_on_threads(name: &str) -> usize {
    if name == ON_THREADS[0] { 300 } else { 1 }
}

/// A pack of 600 small changes on two objects, stored as a fetch does it: several threads resolve them.
fn on_threads(name: &str) {
    unsafe extern "C" {
        /// How many threads were started for it (`pack_resolve.c`).
        static git_pack_resolve__started: usize;
    }
    let bare = Bare::new(name, &[]);
    bare.repo.config().unwrap().set_i32("pack.threads", 4).unwrap();
    let mut objects = vec![whole(BLOB, &text(0)), whole(BLOB, &text(1))];
    objects.extend((2..602).map(|n| by_name(&text(n % 2), &text(n))));
    objects.insert(400, by_name(&text(1), &text(named_on_threads(name))));
    // (opened again: the setting is read once)
    let repo = git2::Repository::open(&bare.folder).unwrap();
    let odb = repo.odb().unwrap();
    let mut writer = odb.packwriter().unwrap();
    writer.write_all(&pack(&objects)).unwrap();
    println!("stored: {:?}", writer.commit().map(drop).map_err(|error| error.message().to_string()));
    drop(writer);
    println!("left: {:?}", files(&bare.folder.join("objects")));
    // SAFETY: a counter; nothing is resolved while it is read.
    println!("threads: {}", unsafe { std::ptr::read_volatile(&raw const git_pack_resolve__started) });
}

// ---- through a server ----------------------------------------------------------------------------------------------

/// `way`: `http` or `ssh`, `clone` or `fetch`, and perhaps `cancel` after two seconds. `name`: `good`, `first` or `second`.
fn through_a_server(way: &str, name: &str) {
    let _serial = serial();
    let words: Vec<&str> = way.split(' ').collect();
    let scratch = Scratch::new("pack_storing");
    // the server's Git asks our program for the pack
    let made = scratch.path("made.pack");
    let program = |file: &str, body: String| {
        use std::os::unix::fs::PermissionsExt;
        let path = scratch.path(file);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path.display().to_string()
    };
    let hook = program("hook", format!("cat > /dev/null; cat '{}'", made.display()));
    let git = init().server_git.display();
    let server_git = program("git", format!("exec '{git}' -c uploadpack.packObjectsHook='{hook}' \"$@\""));
    let server = match words[0] {
        "http" => harness::backend("pack-storing", &["--git", &server_git]),
        _ => harness::ssh_backend("pack-storing", &["--git", &server_git]),
    };
    let bare = server.bare("a");
    let work = scratch.work("work");
    run_git(&work, &["push", "--quiet", bare.to_str().unwrap(), "main"]);
    let target = scratch.path("clone");
    if words[1] == "fetch" {
        run_git(&work, &["clone", "--quiet", bare.to_str().unwrap(), target.to_str().unwrap()]);
    }
    commit(&work, "b.txt", "b\n", "two");
    run_git(&work, &["push", "--quiet", bare.to_str().unwrap(), "main"]);

    // everything of the server, whole, and three more
    let mut objects = Vec::new();
    let repo = git2::Repository::open_bare(&bare).unwrap();
    let odb = repo.odb().unwrap();
    odb.foreach(|id| {
        let object = odb.read(*id).unwrap();
        objects.push(whole(object.kind().raw() as u8, object.data()));
        true
    })
    .unwrap();
    objects.extend([whole(BLOB, &text(1)), whole(BLOB, &text(2))]);
    objects.push(by_name(&text(1), &text(if name == "first" { 2 } else { 3 })));
    if name == "second" {
        objects.push([head(BLOB, 5), packed(b"longer")].concat());
    }
    std::fs::write(&made, pack(&objects)).unwrap();

    let address = match words[0] {
        "http" => format!("http://127.0.0.1:{}/a.git", server.port),
        _ => format!("ssh://git@127.0.0.1:{}/a.git", server.port),
    };
    let profile = (words[0] == "ssh").then(|| {
        let public = init().servers.host_public_key(false);
        let known = init().root.join("home/.ssh");
        std::fs::create_dir_all(&known).unwrap();
        std::fs::write(known.join("known_hosts"), format!("[127.0.0.1]:{} {public}\n", server.port)).unwrap();
        GitAuthentication {
            kind: GitAuthenticationKind::OpenSshKey,
            client_path: None,
            key_path: Some(init().servers.keys.ed25519.display().to_string()),
        }
    });
    let git = harness::git(harness::engine_variables());
    let cancel = Cancel::new();
    if words.contains(&"cancel") {
        let cancel = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(2));
            cancel.cancel();
            println!("cancelled");
        });
    }
    let started = Instant::now();
    println!("begun");
    let outcome = if words[1] == "clone" {
        git.clone_repository(&address, &target, &cancel, profile.as_ref()).map(|_| ())
    } else {
        run_git(&target, &["remote", "set-url", "origin", &address]);
        let profiles = profile.map(|profile| std::collections::HashMap::from([("origin".to_string(), profile)]));
        git.fetch(&git.open(&target).unwrap(), &cancel, profiles.as_ref()).map(|_| ())
    };
    println!("ended after {:?}, cancelled: {}", started.elapsed(), outcome.as_ref().is_err_and(is_cancelled));
    println!("stored: {:?}", outcome.map_err(|error| format!("{error:#}")));
    let objects = target.join(".git/objects");
    let left = if objects.exists() { files(&objects) } else { Vec::new() };
    println!(
        "left: {:?}",
        left.iter().filter(|file| file.contains("tmp") || file.contains("temp")).collect::<Vec<_>>()
    );
    println!("target: {}", target.exists());
}

// ---- tests ---------------------------------------------------------------------------------------------------------

/// What Git says about the pack (for the reader).
fn gits_answer(made: &Made) -> String {
    let scratch = Scratch::new("pack_storing_git");
    let repo = git2::Repository::init_bare(&scratch.dir).unwrap();
    for data in &made.here {
        repo.blob(data).unwrap();
    }
    let file = scratch.path("made.pack");
    std::fs::write(&file, pack(&made.objects)).unwrap();
    let output = oracle_command(&scratch.dir)
        .args(["index-pack", "--stdin", "--fix-thin"])
        .stdin(std::fs::File::open(&file).unwrap())
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&output.stderr);
    format!("{:?} {}", output.status.code(), said.lines().next().unwrap_or_default())
}

#[test]
fn a_pack_is_stored_whole_or_leaves_nothing() {
    let mut wrong = Vec::new();
    let mut check = |case: String, good: bool| {
        let ours = alone(&case);
        println!("    {case}: {ours:?}");
        let right = ours.is_ok_and(|said| {
            if good { said.contains("stored: Ok") } else { said.contains("stored: Err") && said.contains("left: []") }
        });
        if !right {
            wrong.push(case);
        }
    };
    for made in packs() {
        println!("Git: {}", gits_answer(&made));
        for way in ["store", "look and store"] {
            check(format!("{way}: {}", made.name), made.good);
        }
    }
    check("look and store: row 12".into(), false);
    assert!(wrong.is_empty(), "wrong: {wrong:#?}");
}

/// The same on threads: the error says which object.
#[test]
fn threads_store_a_pack_whole_or_leave_nothing() {
    for name in ON_THREADS {
        let id = git2::Oid::hash_object(git2::ObjectType::Blob, &text(named_on_threads(name))).unwrap();
        let said = alone(&format!("on threads: {name}")).unwrap_or_else(|error| error);
        let error = format!("stored: Err(\"the pack has the object {id} twice; such a pack is refused\")");
        // (`pack.threads` is 4 there, and no more are started than there are processors: GitHub's macOS machines have three)
        let threads = ["threads: 2", "threads: 3", "threads: 4"].iter().any(|threads| said.contains(threads));
        assert!(said.contains(&error) && said.contains("left: []") && threads, "{name}: {said}");
    }
}

/// By its head and by its content.
#[test]
fn the_bases_of_a_change_lead_to_a_whole_object() {
    let rows = ["row 1", "row 2", "row 3", "row 4"];
    let all = rows.map(|name| (name, "a delta leads to no whole object")).into_iter();
    let all = all.chain([("row 5", "read: Err"), ("good", "read: Ok(true)")]);
    let mut wrong = Vec::new();
    for way in ["header", "read"] {
        for (name, answer) in all.clone() {
            let said = alone(&format!("{way}: {name}"));
            println!("{way}, {name}: {said:?}");
            if !said.is_ok_and(|said| said.contains(answer) && !said.contains("emory")) {
                wrong.push(format!("{way}, {name}"));
            }
        }
    }
    assert!(wrong.is_empty(), "wrong: {wrong:?}");
}

/// What needs an object that can't be read ends with an error, and the rest as always.
#[test]
fn every_operation_gives_an_answer() {
    let needs_it = ["patch", "patch of a change", "switch", "merge", "clone", "push"];
    let without = ["files", "status", "history", "squash"];
    let mut wrong = Vec::new();
    for (what, good) in needs_it.map(|what| (what, false)).into_iter().chain(without.map(|what| (what, true))) {
        let said = alone(&format!("engine: {what}"));
        println!("{what}: {said:?}");
        let word = if good { ": Ok(" } else { ": Err(" };
        if !said.is_ok_and(|said| said.contains("ended after") && said.contains(word) && !said.contains("emory")) {
            wrong.push(what);
        }
    }
    assert!(wrong.is_empty(), "wrong: {wrong:?}");
}

#[test]
fn a_pack_can_be_taken_in_again_and_again() {
    for name in ["row 1", "row 2"] {
        let ours = alone_within(LONGEST_WORK, &format!("again: {name}"));
        let said = ours.unwrap_or_else(|error| error.chars().take(200).collect());
        let short = said.lines().filter(|line| line.contains("emory")).count();
        assert!(said.contains("did it 400 times") && short == 0, "{name}: another error {short} times");
    }
}

#[test]
fn every_round_can_be_cancelled() {
    // (the cancellation, and no other error)
    let said = alone("cancel: at the first round").unwrap();
    assert!(said.contains("stored: Err") && !said.contains("missing delta bases"), "{said}");
    let said = alone("cancel: later").unwrap();
    assert!(said.contains("stored: Err") && said.contains("resolved: 10\n") && said.contains("left: []"), "{said}");
}

#[test]
fn a_pack_of_a_server_is_stored_whole_or_leaves_nothing() {
    gated!();
    let mut wrong = Vec::new();
    for way in ["http clone", "http fetch", "ssh clone", "ssh fetch"] {
        for (name, good) in [("good", true), ("first", false), ("second", false)] {
            let case = format!("{way}: {name}");
            let ours = alone(&case);
            println!("{case}\n    {ours:?}");
            let right = ours.is_ok_and(|said| {
                said.contains(if good { "stored: Ok" } else { "stored: Err" })
                    && said.contains("left: []")
                    && (name != "second" || said.contains("the pack is damaged"))
                    && (good || way.ends_with("fetch") || said.contains("target: false"))
            });
            if !right {
                wrong.push(case);
            }
        }
    }
    assert!(wrong.is_empty(), "wrong: {wrong:?}");
}
