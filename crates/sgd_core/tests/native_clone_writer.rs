//! A clone's files written by the engine's own writer (the default route), compared with what the
//! installed Git's own clone leaves: the files, links, folders and their modes, the index's entries, the status, and
//! nothing left behind in `.git`. Every tree is cloned with one writer and with eight. Then the failures: a clone whose
//! checkout fails has no index and names the files, and what another program put there stays.
//!
//! The tests take turns: some change the test home's global configuration, the umask or a hook of the whole process.

mod common;

use common::{Sandbox, run, run_with};
use sgd_core::native_write::set_failpoint;
use sgd_core::native_write::worktree_writer::set_workers;
use sgd_core::{Cancel, Git, set_clone_own_writer_for_tests, set_clone_worker_panic_for_tests};
use std::cell::RefCell;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::rc::Rc;
use std::sync::{Mutex, MutexGuard};

static TURN: Mutex<()> = Mutex::new(());

/// One test at a time, with the test home's configuration and the hooks as they were when it ends.
struct Turn {
    config: PathBuf,
    original: String,
    _turn: MutexGuard<'static, ()>,
}

impl Turn {
    fn take() -> Turn {
        let turn = TURN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        common::git_executable();
        let config = PathBuf::from(std::env::var_os("HOME").expect("the test home")).join(".gitconfig");
        let original = std::fs::read_to_string(&config).unwrap();
        set_clone_own_writer_for_tests(Some(true));
        Turn { config, original, _turn: turn }
    }

    fn global(&self, extra: &str) {
        std::fs::write(&self.config, format!("{}{extra}", self.original)).unwrap();
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        let _ = std::fs::write(&self.config, &self.original);
        set_clone_own_writer_for_tests(None);
        set_clone_worker_panic_for_tests(false);
        set_failpoint(None);
        set_workers(None);
    }
}

fn text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

struct Entry {
    mode: &'static str,
    path: Vec<u8>,
    content: Vec<u8>,
}

fn file(path: &str, content: &str) -> Entry {
    Entry { mode: "100644", path: path.into(), content: content.into() }
}

fn program(path: &str, content: &str) -> Entry {
    Entry { mode: "100755", path: path.into(), content: content.into() }
}

fn link(path: &str, target: impl AsRef<[u8]>) -> Entry {
    Entry { mode: "120000", path: path.into(), content: target.as_ref().to_vec() }
}

fn submodule(path: &str) -> Entry {
    Entry { mode: "160000", path: path.into(), content: Vec::new() }
}

/// So many plain files that eight writers have work, in a few folders.
fn others(count: usize) -> Vec<Entry> {
    (0..count).map(|n| file(&format!("m{}/n{}/o{n:04}.txt", n % 7, n % 3), &format!("other {n}\n"))).collect()
}

/// A path as `fast-import` reads it.
fn quoted(path: &[u8]) -> Vec<u8> {
    let mut out = vec![b'"'];
    for byte in path {
        match byte {
            b'"' | b'\\' => out.extend([b'\\', *byte]),
            0x20..=0x7e => out.push(*byte),
            other => out.extend(format!("\\{other:03o}").into_bytes()),
        }
    }
    out.push(b'"');
    out
}

/// A repository whose only branch has one commit with `entries` (names this disk or Git's checks refuse among them).
fn remote(sandbox: &Sandbox, name: &str, entries: &[Entry]) -> PathBuf {
    let remote = sandbox.path(&[&format!("{name}.git")]);
    run(&sandbox.root, &["init", "--quiet", "--bare", "--initial-branch=main", &text(&remote)]);
    let mut stream = b"commit refs/heads/main\ncommitter T <t@example.com> 1700000000 +0000\ndata 0\n".to_vec();
    for entry in entries {
        let source = if entry.mode == "160000" { "1".repeat(common::id_digits()) } else { "inline".to_string() };
        stream.extend(format!("M {} {source} ", entry.mode).into_bytes());
        stream.extend(quoted(&entry.path));
        stream.push(b'\n');
        if entry.mode != "160000" {
            stream.extend(format!("data {}\n", entry.content.len()).into_bytes());
            stream.extend(&entry.content);
            stream.push(b'\n');
        }
    }
    let off = ["core.ignorecase", "core.protectNTFS", "core.protectHFS"].map(|key| format!("{key}=false"));
    let mut command = common::command();
    command.current_dir(&remote);
    for setting in &off {
        command.args(["-c", setting]);
    }
    let mut child = command.args(["fast-import", "--quiet"]).stdin(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(&stream).unwrap();
    assert!(child.wait().unwrap().success(), "fast-import");
    remote
}

/// [`remote`] with one more file, at a name that `fast-import` refuses on Windows: its trees are written as they are.
fn remote_with_refused_name(sandbox: &Sandbox, name: &str, entries: &[Entry], refused: &str) -> PathBuf {
    let remote = remote(sandbox, name, entries);
    let piped = |args: &[&str], bytes: &[u8]| {
        let mut command = common::command();
        command.current_dir(&remote).args(args).stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut child = command.spawn().unwrap();
        child.stdin.take().unwrap().write_all(bytes).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{args:?}");
        output.stdout
    };
    let hex = |bytes: Vec<u8>| String::from_utf8(bytes).unwrap().trim().to_string();
    let object =
        |kind: &str, bytes: &[u8]| hex(piped(&["hash-object", "--literally", "-t", kind, "-w", "--stdin"], bytes));
    // one entry of a tree: `<mode> <name>`, a zero byte, the id as bytes
    let line = |mode: &str, name: &str, id: &str| {
        let mut line = format!("{mode} {name}\0").into_bytes();
        line.extend((0..id.len()).step_by(2).map(|at| u8::from_str_radix(&id[at..at + 2], 16).unwrap()));
        line
    };
    let mut parts: Vec<&str> = refused.split('/').collect();
    let (mut mode, mut id) = ("100644", object("blob", b"x"));
    while parts.len() > 1 {
        id = object("tree", &line(mode, parts.pop().unwrap(), &id));
        mode = "40000";
    }
    // the commit's tree with the new entry, in Git's order (a folder sorts as if its name ended in `/`)
    let listing = String::from_utf8(piped(&["ls-tree", "main"], b"")).unwrap();
    let mut all: Vec<(String, Vec<u8>)> = listing
        .lines()
        .map(|entry| {
            let (head, name) = entry.split_once('\t').unwrap();
            let mut head = head.split(' ');
            let (mode, kind, id) = (head.next().unwrap(), head.next().unwrap(), head.next().unwrap());
            let key = if kind == "tree" { format!("{name}/") } else { name.to_string() };
            (key, line(mode.trim_start_matches('0'), name, id))
        })
        .collect();
    let key = if mode == "40000" { format!("{}/", parts[0]) } else { parts[0].to_string() };
    all.push((key, line(mode, parts[0], &id)));
    all.sort();
    let tree = object("tree", &all.into_iter().flat_map(|(_, line)| line).collect::<Vec<_>>());
    let commit = format!(
        "tree {tree}\nauthor T <t@example.com> 1700000000 +0000\ncommitter T <t@example.com> 1700000000 +0000\n\n"
    );
    let commit = object("commit", commit.as_bytes());
    run(&remote, &["update-ref", "refs/heads/main", &commit]);
    remote
}

/// Everything in the working folder: the kind and the mode of each name, and its bytes or target.
fn disk(root: &Path) -> Vec<String> {
    fn walk(at: &Path, name: &str, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(at).unwrap() {
            let entry = entry.unwrap();
            #[cfg(unix)]
            let own = std::os::unix::ffi::OsStrExt::as_bytes(entry.file_name().as_os_str()).escape_ascii().to_string();
            #[cfg(not(unix))]
            let own = entry.file_name().to_string_lossy().into_owned();
            let spelled = format!("{name}{own}");
            if spelled == ".git" {
                continue;
            }
            let meta = std::fs::symlink_metadata(entry.path()).unwrap();
            #[cfg(unix)]
            let mode = format!("{:o}", std::os::unix::fs::MetadataExt::mode(&meta));
            #[cfg(not(unix))]
            let mode = "-";
            if meta.file_type().is_symlink() {
                out.push(format!("{spelled} {mode} -> {:?}", std::fs::read_link(entry.path()).unwrap()));
            } else if meta.is_dir() {
                out.push(format!("{spelled}/ {mode}"));
                walk(&entry.path(), &format!("{spelled}/"), out);
            } else {
                out.push(format!("{spelled} {mode} = {}", std::fs::read(entry.path()).unwrap().escape_ascii()));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, "", &mut out);
    out.sort();
    out
}

/// The index's entries with their sizes and flags. Left out: the times, the inode, (on Windows, where the writer
/// records 0 for it) the size of a link, and the size of a submodule whose folder went to another name or was shared
/// with one on a disk that ignores capitals. Git records the size the empty folder had when it was made, and never
/// looks at it again: of a submodule it only compares whether a folder is there and its commit.
fn index(clone: &Path) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut left_out = false;
    for line in run(clone, &["ls-files", "--stage", "--debug"]).lines() {
        if !line.starts_with(' ') {
            let is_empty_folder =
                |path: &str| std::fs::read_dir(clone.join(path)).is_ok_and(|mut entries| entries.next().is_none());
            left_out = cfg!(windows) && line.starts_with("120000")
                || line.starts_with("160000") && !line.split('\t').nth(1).is_some_and(is_empty_folder);
            lines.push(line.to_string());
        } else if let Some(at) = line.find("size:")
            && !left_out
        {
            lines.push(line[at..].to_string());
        }
    }
    lines
}

/// What `fsck` says of a clone (it finds fault with some of these trees), and whether it passes.
fn fsck(clone: &Path) -> (bool, String) {
    let output = common::command().current_dir(clone).args(["fsck", "--strict", "--no-dangling"]).output().unwrap();
    (output.status.success(), String::from_utf8_lossy(&output.stderr).into_owned())
}

/// What a clone must never leave behind: locks and this engine's own files.
fn leftovers(clone: &Path) -> Vec<String> {
    let names = std::fs::read_dir(clone.join(".git")).unwrap().flatten();
    let mut found: Vec<String> = names
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains("lock") || name.contains("sgd"))
        .collect();
    found.sort();
    found
}

/// The files the index says are changed, before anything refreshes it: what `diff-files` lists, and the files and links
/// whose recorded change and modification times are not the ones the disk has.
fn not_as_recorded(clone: &Path) -> (String, Vec<String>) {
    let listed = run(clone, &["diff-files", "--raw"]);
    #[cfg(not(unix))]
    let stale = Vec::new();
    #[cfg(unix)]
    let stale = {
        use std::os::unix::{ffi::OsStrExt, fs::MetadataExt};
        let index = git2::Repository::open(clone).unwrap().index().unwrap();
        let files = index.iter().filter(|entry| entry.mode != 0o160000);
        let wrong = files.filter(|entry| {
            let Ok(meta) = std::fs::symlink_metadata(clone.join(std::ffi::OsStr::from_bytes(&entry.path))) else {
                return true;
            };
            let parts = |time: &git2::IndexTime| (i64::from(time.seconds()), i64::from(time.nanoseconds()));
            parts(&entry.ctime) != (meta.ctime(), meta.ctime_nsec())
                || parts(&entry.mtime) != (meta.mtime(), meta.mtime_nsec())
        });
        wrong.map(|entry| entry.path.escape_ascii().to_string()).collect()
    };
    (listed, stale)
}

/// The files, the index and the status.
type State = (Vec<String>, Vec<String>, String);

fn state(clone: &Path) -> State {
    common::cache_tree::assert_right(clone);
    (disk(clone), index(clone), run(clone, &["status", "--porcelain=v2"]))
}

fn engine() -> Git {
    common::native(Vec::new())
}

fn clone(remote: &Path, to: &Path) -> anyhow::Result<Vec<String>> {
    engine().clone_repository_noticing(&text(remote), to, None, &Cancel::new(), None).map(|(_, notes)| notes)
}

fn git_clone(sandbox: &Sandbox, remote: &Path, to: &Path) {
    let arguments = ["clone", "--quiet", "--no-hardlinks", &text(remote), &text(to)];
    run_with(&[("GIT_LFS_SKIP_SMUDGE", "1")], &sandbox.root, &arguments);
}

/// Clones `remote` with Git and, with one and with eight writers, with the engine: equal in everything. The notices of
/// the last clone.
fn twin(sandbox: &Sandbox, name: &str, remote: &Path) -> Vec<String> {
    twin_by(sandbox, name, remote, &state)
}

fn twin_by(sandbox: &Sandbox, name: &str, remote: &Path, state: &dyn Fn(&Path) -> State) -> Vec<String> {
    let oracle = sandbox.path(&[&format!("{name}-git")]);
    // On a disk that ignores capitals `converted` has one file for two entries with other contents of one size. The first entry
    // is wrong for it, and whether it shows as changed is up to the clock of the files alone: Windows ticks 64 times a second,
    // and nothing shows when both files were written in one tick and the index in a later one. With a time that neither entry
    // has, Git reads the file, and both clones show what is true.
    let recorded = |to: &Path| {
        let record = not_as_recorded(to);
        let is_one_file = || {
            let names = std::fs::read_dir(to).unwrap().map(|entry| entry.unwrap().file_name());
            names.filter(|name| name.eq_ignore_ascii_case("w.txt")).count() == 1
        };
        if !name.starts_with("converted") || !is_one_file() {
            return record;
        }
        let is_first = |line: &str| line == "W.txt" || line.ends_with("\tW.txt");
        assert!(record.0.lines().chain(record.1.iter().map(String::as_str)).all(is_first), "{name}: {record:?}");
        let file = std::fs::File::options().write(true).open(to.join("W.txt")).unwrap();
        file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000)).unwrap();
        drop(file);
        not_as_recorded(to)
    };
    git_clone(sandbox, remote, &oracle);
    let their_record = recorded(&oracle);
    let theirs = state(&oracle);
    let mut notes = Vec::new();
    for writers in [1, 8] {
        let ours = sandbox.path(&[&format!("{name}-ours-{writers}")]);
        set_workers(Some(writers));
        notes = clone(remote, &ours).unwrap_or_else(|error| panic!("{name}, {writers} writers: {error:#}"));
        set_workers(None);
        // (before the status, which refreshes the index)
        let mut mine = recorded(&ours);
        if cfg!(windows) && name.starts_with("equal") && mine.0.is_empty() {
            // Git wrote one file twice: whether the first entry fits the second file is whether the clock ticked between
            assert!(their_record.0.lines().all(|line| line.ends_with("\tSAME.txt")), "{their_record:?}");
            mine = their_record.clone();
        }
        assert_eq!(mine, their_record, "{name}, {writers} writers: changed files (right: Git's)");
        let mine = state(&ours);
        assert_eq!(mine.0, theirs.0, "{name}, {writers} writers: the files (right: Git's)");
        assert_eq!(mine.1, theirs.1, "{name}, {writers} writers: the index (right: Git's)");
        assert_eq!(mine.2, theirs.2, "{name}, {writers} writers: the status (right: Git's)");
        assert_eq!(leftovers(&ours), Vec::<String>::new(), "{name}, {writers} writers");
        assert_eq!(fsck(&ours), fsck(&oracle), "{name}, {writers} writers: fsck (right: Git's)");
    }
    notes
}

fn can_make_links(sandbox: &Sandbox) -> bool {
    #[cfg(windows)]
    {
        let probe = sandbox.path(&["link-probe"]);
        std::os::windows::fs::symlink_file("target", &probe).is_ok()
    }
    #[cfg(not(windows))]
    {
        let _ = sandbox;
        true
    }
}

/// The steps the writer announces while `body` runs: which files it created itself.
fn created_by_the_writer(body: impl FnOnce()) -> Vec<String> {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let steps = seen.clone();
    set_failpoint(Some(Box::new(move |step: &str| {
        steps.borrow_mut().extend(step.strip_prefix("worktree:create:").map(str::to_string));
        None
    })));
    body();
    set_failpoint(None);
    seen.take()
}

/// The control of every twin here: with the switch on, the files come from the engine's writer; with it off, from
/// libgit2's checkout. Without it the writer writes them.
#[test]
fn the_switch_decides_who_writes_the_files_and_is_on_by_default() {
    let _turn = Turn::take();
    let sandbox = Sandbox::new("clone_writer_route");
    let remote = remote(&sandbox, "r", &[file("a.txt", "a\n"), file("b/c.txt", "c\n")]);
    let route = |on: Option<bool>, name: &str| {
        set_clone_own_writer_for_tests(on);
        created_by_the_writer(|| {
            clone(&remote, &sandbox.path(&[name])).unwrap();
        })
    };
    assert_eq!(route(Some(true), "on"), ["a.txt", "b/c.txt"]);
    assert_eq!(route(Some(false), "off"), Vec::<String>::new());
    if std::env::var_os("SIMPLE_GIT_DESKTOP_CLONE_CHECKOUT").is_none() {
        assert_eq!(route(None, "default"), ["a.txt", "b/c.txt"]);
    }
}

#[test]
fn files_programs_links_and_submodules_are_gits() {
    let turn = Turn::take();
    let sandbox = Sandbox::new("clone_writer_kinds");
    let mut entries = others(300);
    entries.extend([
        file("empty", ""),
        file("deep/er/and/deeper/file", "x"),
        file("ünï/cödé.txt", "é\n"),
        file(" leading and trailing", "spaces"),
        file("crlf.txt", "one\r\ntwo\n"),
        program("run.sh", "#!/bin/sh\n"),
        program("deep/run", "x"),
        submodule("module"),
        submodule("deep/module"),
    ]);
    let remote_plain = remote(&sandbox, "plain", &entries);
    assert_eq!(twin(&sandbox, "plain", &remote_plain), Vec::<String>::new());

    let links = || {
        vec![
            link("a-link", "z-folder"),
            link("another", "a-link/file"),
            link("dangling", "nowhere/at/all"),
            link("deep/up", "../z-folder/file"),
            link("circle-1", "circle-2"),
            link("circle-2", "circle-1"),
            file("z-folder/file", "in the folder\n"),
        ]
    };
    if can_make_links(&sandbox) {
        entries.extend(links());
        #[cfg(unix)]
        entries.extend([
            link("absolute", "/definitely/not/there"),
            link("not-text", b"caf\xe9"),
            link("backslash", "a\\b"),
        ]);
        twin(&sandbox, "links", &remote(&sandbox, "links", &entries));
    }
    // without links: plain files that hold the target
    turn.global("[core]\n\tsymlinks = false\n");
    twin(&sandbox, "no-links", &remote(&sandbox, "no-links", &links()));
}

/// The modes of files, programs and folders follow the umask, as Git's do.
#[cfg(unix)]
#[test]
fn the_modes_follow_the_umask() {
    unsafe extern "C" {
        fn umask(mask: u32) -> u32;
    }
    let _turn = Turn::take();
    let sandbox = Sandbox::new("clone_writer_umask");
    let mut entries = others(60);
    entries.extend([program("run.sh", "x"), submodule("module"), link("link", "run.sh")]);
    let remote = remote(&sandbox, "r", &entries);
    for mask in [0o077, 0o002, 0o027] {
        // SAFETY: `umask` only sets the mask of this process; the tests of this binary take turns.
        let before = unsafe { umask(mask) };
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            twin(&sandbox, &format!("mask-{mask:o}"), &remote);
        }));
        // SAFETY: as above.
        unsafe { umask(before) };
        result.unwrap_or_else(|panic| std::panic::resume_unwind(panic));
    }
}

/// Names that differ only in capitals. On a disk that tells them apart every file is there; on one that does not, the
/// clone ends as Git's clone does (which keeps a folder's files where a link of its name comes later: its switch keeps the link).
#[test]
fn names_that_differ_only_in_capitals_are_gits() {
    let turn = Turn::take();
    let sandbox = Sandbox::new("clone_writer_capitals");
    let mut cases: Vec<(&str, Vec<Entry>)> = vec![
        ("files", vec![file("C.TXT", "five"), file("c.txt", "sixx-longer")]),
        ("equal", vec![file("SAME.txt", "s"), file("same.txt", "s")]),
        ("file-folder", vec![file("A", "one"), file("a/victim.txt", "two")]),
        ("folder-file", vec![file("B/x", "three"), file("b", "four-longer")]),
        ("letters", vec![file("É.txt", "upper"), file("é.txt", "in lower case")]),
        ("submodule-folder", vec![submodule("S"), file("s/x", "1")]),
        ("shared-folder", vec![file("E/x", "1"), file("e/y", "22")]),
    ];
    if can_make_links(&sandbox) {
        cases.extend([
            ("folder-link", vec![file("D/x", "seven"), link("d", "../outside")]),
            ("link-folder", vec![link("D", "../outside"), file("d/x", "file")]),
            ("link-file", vec![link("D", "target"), file("d", "file")]),
            ("file-link", vec![file("G", "file"), link("g", "target")]),
        ]);
    }
    let outside = sandbox.path(&["outside"]);
    std::fs::create_dir_all(&outside).unwrap();
    // The setting alone changes nothing on a disk that tells capitals apart
    for (setting, global) in [("", ""), ("-ignorecase", "[core]\n\tignorecase = true\n")] {
        turn.global(global);
        for (name, entries) in &mut cases {
            if setting.is_empty() {
                entries.extend(others(100));
            }
            let name = format!("{name}{setting}");
            let notes = twin(&sandbox, &name, &remote(&sandbox, &name, entries));
            println!("{name}: {notes:?}");
        }
    }
    assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0, "a file was written through a link");
}

/// Without the switch, too, a tree with names that are one name under `core.ignorecase` is written by the engine's own
/// writer: libgit2's index keeps one entry for them, and the others are then staged deletions.
#[test]
fn the_default_clone_keeps_every_name_that_differs_only_in_capitals() {
    let turn = Turn::take();
    let sandbox = Sandbox::new("clone_writer_default");
    set_clone_own_writer_for_tests(Some(false));
    turn.global("[core]\n\tignorecase = true\n");
    let cases: Vec<(&str, Vec<Entry>)> = vec![
        ("two", vec![file("C.TXT", "five"), file("c.txt", "sixx-longer")]),
        ("equal", vec![file("SAME.txt", "s"), file("same.txt", "s")]),
        ("three", vec![file("T.TXT", "1"), file("T.txt", "22"), file("t.txt", "333")]),
        ("folders", vec![file("E/x", "1"), file("e/y", "22")]),
        ("deep", vec![file("k/L/m.txt", "1"), file("k/l/M.txt", "22"), file("k/l/m.txt", "333")]),
        ("file-folder", vec![file("A", "one"), file("a/b.txt", "two")]),
        ("folder-file", vec![file("B/x", "three"), file("b", "four-longer")]),
        ("submodule-file", vec![submodule("S"), file("s", "1")]),
        ("submodule-folder", vec![submodule("S"), file("s/x", "1")]),
        ("letters", vec![file("\u{c9}.txt", "upper"), file("\u{e9}.txt", "in lower case")]),
        ("converted", vec![file(".gitattributes", "*.txt eol=crlf\n"), file("W.txt", "a\n"), file("w.txt", "b\n")]),
    ];
    for (name, mut entries) in cases {
        entries.extend(others(20));
        let source = remote(&sandbox, name, &entries);
        twin(&sandbox, name, &source);
        // the branch HEAD names is another one
        run(&source, &["branch", "-m", "main", "trunk"]);
        run(&source, &["symbolic-ref", "HEAD", "refs/heads/trunk"]);
        twin(&sandbox, &format!("{name}-trunk"), &source);
    }
    // any other tree, and the same tree where capitals count, is libgit2's as before
    let plain = remote(&sandbox, "plain", &[file("a.txt", "a\n"), file("b/A.txt", "c\n")]);
    let route = |source: &Path, name: &str| {
        created_by_the_writer(|| {
            clone(source, &sandbox.path(&[name])).unwrap();
        })
    };
    assert_eq!(route(&plain, "route-plain"), Vec::<String>::new());
    let two = sandbox.path(&["two.git"]);
    // (a disk that ignores capitals has one file for the two names, and the writer makes it once)
    let ignores_capitals = sandbox.path(&["ROUTE-PLAIN"]).exists();
    assert_eq!(route(&two, "route-two").len(), if ignores_capitals { 21 } else { 22 });
    if cfg!(not(any(windows, target_os = "macos"))) {
        turn.global("");
        assert_eq!(route(&two, "route-capitals"), Vec::<String>::new());
    }
}

/// Such a tree with a name the writer cannot take either is refused by name: libgit2 would write it and lose a file.
#[test]
fn a_clone_that_nobody_can_write_whole_is_refused_by_name() {
    let turn = Turn::take();
    let sandbox = Sandbox::new("clone_writer_neither");
    set_clone_own_writer_for_tests(Some(false));
    turn.global("[core]\n\tignorecase = true\n");
    let odd = Entry { mode: "100644", path: b"caf\xe9.txt".to_vec(), content: b"x\n".to_vec() };
    let source = remote(&sandbox, "r", &[file("C.TXT", "1"), file("c.txt", "22"), odd]);
    let to = sandbox.path(&["to"]);
    let error = format!("{:#}", clone(&source, &to).unwrap_err());
    for part in ["'C.TXT' and 'c.txt'", "caf\u{fffd}.txt", "no file was written"] {
        assert!(error.contains(part), "{error}");
    }
    let files: Vec<String> = if to.exists() { disk(&to) } else { Vec::new() };
    assert_eq!(files, Vec::<String>::new(), "{error}");
}

/// What a clone records for a name lost to capitals: its blob, the size of what was written first, and no other stat.
/// Git's status of the file that stands there is right for such an entry, whatever that file holds.
#[test]
fn an_entry_with_a_size_and_no_other_stat_is_compared_as_git_compares_it() {
    let _turn = Turn::take();
    let sandbox = Sandbox::new("clone_writer_size_only");
    let folder = sandbox.init("repository");
    sandbox.write(&folder, "f", "five");
    sandbox.commit(&folder, "one");
    let repo = git2::Repository::open(&folder).unwrap();
    let mut index = repo.index().unwrap();
    let mut entry = index.get_path(Path::new("f"), 0).unwrap();
    (entry.ctime, entry.mtime) = (git2::IndexTime::new(0, 0), git2::IndexTime::new(0, 0));
    (entry.dev, entry.ino, entry.uid, entry.gid, entry.file_size) = (0, 0, 0, 0, 4);
    index.add(&entry).unwrap();
    index.write().unwrap();
    let saved = std::fs::read(folder.join(".git/index")).unwrap();
    for (content, status) in [("five", ""), ("nine", " M f\n"), ("sixx-longer", " M f\n")] {
        sandbox.write(&folder, "f", content);
        // each look starts from the entry as it was
        std::fs::write(folder.join(".git/index"), &saved).unwrap();
        assert_eq!(run(&folder, &["status", "--porcelain"]), status, "{content}");
    }
}

/// The rules for a file's conversion come from the tree being written: the files that Git takes for rules, and only
/// those. What the engine does not convert is written as stored and named.
#[test]
fn the_attributes_of_the_tree_decide_the_bytes() {
    let turn = Turn::take();
    let sandbox = Sandbox::new("clone_writer_attributes");
    let body = "one\ntwo\n$Id$\n";
    let mut entries = others(100);
    entries.extend([
        file(".gitattributes", "*.crlf text eol=crlf\n*.id ident\n\"quoted name.txt\" text eol=crlf\n"),
        file("a.crlf", body),
        file("b.id", body),
        file("quoted name.txt", body),
        file("sub/.gitattributes", "*.crlf eol=lf\n*.sub text eol=crlf\n"),
        file("sub/a.crlf", body),
        file("sub/a.sub", body),
        file("other/a.sub", body),
        file("x.global", body),
    ]);
    entries.extend([submodule("module/.gitattributes"), file("module/a.crlf", body)]);
    // names of rules files in capitals are plain files to Git where the disk tells them apart
    if !cfg!(any(windows, target_os = "macos")) {
        entries.extend([file("caps/.GitAttributes", "* text eol=crlf\n"), file("caps/a.txt", body)]);
    }
    if can_make_links(&sandbox) {
        entries.extend([
            file("rules", "* text eol=crlf\n"),
            link("linked/.gitattributes", "../rules"),
            file("linked/a.txt", body),
            // Git takes the text of such a link's target for rules
            link("target/.gitattributes", "* text eol=crlf"),
            file("target/a.txt", body),
        ]);
    }
    let global = sandbox.path(&["global-attributes"]);
    std::fs::write(&global, "*.global text eol=crlf\n").unwrap();
    let source = remote(&sandbox, "rules", &entries);
    for (name, settings) in [
        ("plain", String::new()),
        ("autocrlf", "[core]\n\tautocrlf = true\n".to_string()),
        ("file", format!("[core]\n\tattributesFile = {}\n", text(&global))),
    ] {
        turn.global(&settings);
        assert_eq!(twin(&sandbox, name, &source), Vec::<String>::new(), "{name}");
    }
    let converted = std::fs::read_to_string(sandbox.path(&["file-ours-8", "x.global"])).unwrap();
    assert!(converted.contains("\r\n"), "the global attributes file had no effect: {converted:?}");

    turn.global("");
    let left = [
        file(".gitattributes", "*.lfs filter=lfs -text\n*.enc working-tree-encoding=UTF-16\n*.txt text eol=crlf\n"),
        file("big.lfs", "version https://git-lfs.github.com/spec/v1\n"),
        file("note.enc", "hello\n"),
        file("a.txt", "a\n"),
    ];
    let ours = sandbox.path(&["left"]);
    let notes = clone(&remote(&sandbox, "left", &left), &ours).unwrap().join("\n");
    assert!(notes.contains("Git LFS (big.lfs)") && notes.contains("working-tree-encoding (note.enc)"), "{notes}");
    assert_eq!(std::fs::read(ours.join("note.enc")).unwrap(), b"hello\n");
    assert_eq!(std::fs::read(ours.join("a.txt")).unwrap(), b"a\r\n");

    // a filter is one where the settings have a command for it, whichever way the files are written
    let own =
        [file(".gitattributes", "*.own filter=own\n*.idle filter=idle\n"), file("a.own", "a\n"), file("a.idle", "a\n")];
    let filters = remote(&sandbox, "filters", &own);
    turn.global("[filter \"own\"]\n\tsmudge = cat\n");
    for own_writer in [true, false] {
        set_clone_own_writer_for_tests(Some(own_writer));
        let ours = sandbox.path(&[&format!("filters-{own_writer}")]);
        let notes = clone(&filters, &ours).unwrap();
        assert_eq!(notes, ["1 file is set to be changed by a filter (a.own): written as stored, without the filter."]);
        for name in ["a.own", "a.idle"] {
            assert_eq!(std::fs::read(ours.join(name)).unwrap(), b"a\n", "{name}");
        }
    }
    set_clone_own_writer_for_tests(Some(true));

    // settings Git refuses (it clones nothing then): written as stored, and named
    turn.global("[core]\n\tsafecrlf = bogus\n");
    let ours = sandbox.path(&["refused"]);
    let notes = clone(&source, &ours).unwrap().join("\n");
    assert!(notes.contains("could not be read") && notes.contains("written as they are stored"), "{notes}");
    assert_eq!(std::fs::read_to_string(ours.join("a.crlf")).unwrap(), body);
}

/// Asserts that a clone failed as Git's does when its checkout fails: the repository is there, with no index, no lock, and
/// `files` in the working folder.
fn failed_without_an_index(ours: &Path, files: &[&str]) {
    assert!(ours.join(".git/HEAD").exists(), "the repository stays");
    assert!(!ours.join(".git/index").exists(), "no index");
    assert_eq!(leftovers(ours), Vec::<String>::new());
    let there: Vec<String> = disk(ours).iter().map(|line| line.split(' ').next().unwrap().to_string()).collect();
    assert_eq!(there, files);
}

#[test]
fn a_forbidden_name_stops_the_clone_before_the_first_file() {
    let turn = Turn::take();
    let sandbox = Sandbox::new("clone_writer_names");
    let mut names = vec!["GIT~1", "z/.gi\u{200c}t/x", "z/git~1/x"];
    if cfg!(windows) {
        names.extend(["aux.txt", "trail.", "a:b"]);
    }
    // `.git` with an ignorable letter is only a name of `.git` where core.protectHFS is on
    turn.global("[core]\n\tprotectHFS = true\n");
    for (number, name) in names.iter().enumerate() {
        let source = remote_with_refused_name(&sandbox, &format!("bad{number}"), &others(200), name);
        let oracle = sandbox.path(&[&format!("git{number}")]);
        let status = common::command()
            .current_dir(&sandbox.root)
            .args(["clone", "--quiet", &text(&source), &text(&oracle)])
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(!status.success(), "Git clones {name:?}");
        failed_without_an_index(&oracle, &[]);
        let ours = sandbox.path(&[&format!("ours{number}")]);
        let said = format!("{:#}", clone(&source, &ours).expect_err(name));
        assert!(said.contains("invalid path") && said.contains("checkout failed"), "{said}");
        failed_without_an_index(&ours, &[]);
    }
}

/// With `core.protectNTFS` off Git writes a name such as `GIT~1`, which the writer never does: such a tree goes the way of
/// libgit2's checkout, and ends as Git's. On Windows that is the short name of `.git`, and Git cannot write it: the clone
/// is refused by both routes, and nothing in `.git` is changed by the checkout.
#[test]
fn a_name_only_the_writer_refuses_is_cloned_by_libgit2() {
    let turn = Turn::take();
    let sandbox = Sandbox::new("clone_writer_unprotected");
    turn.global("[core]\n\tprotectNTFS = false\n");
    let mut entries = others(30);
    entries.push(file("GIT~1", "x\n"));
    let source = remote(&sandbox, "off", &entries);
    if cfg!(windows) {
        return refused_with_gits_folder_untouched(&sandbox, &source);
    }
    let oracle = sandbox.path(&["git"]);
    git_clone(&sandbox, &source, &oracle);
    let ours = sandbox.path(&["ours"]);
    let created = created_by_the_writer(|| {
        clone(&source, &ours).expect("GIT~1");
    });
    assert_eq!(created, Vec::<String>::new());
    // (libgit2 gives a file 0644 under any umask, where Git gives it 0664 under 002: the modes are left out)
    let without_modes = |clone: &Path| {
        disk(clone)
            .iter()
            .map(|line| line.replace(" 100664 ", " 100644 ").replace(" 40775", " 40755"))
            .collect::<Vec<_>>()
    };
    assert_eq!(without_modes(&ours), without_modes(&oracle));
}

/// Every file of `.git` but the objects, with its content.
fn gits_folder(clone: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut found = Vec::new();
    let mut folders = vec![clone.join(".git")];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.ends_with("objects") {
                continue;
            }
            if path.is_dir() {
                folders.push(path);
            } else {
                let content = std::fs::read(&path).unwrap();
                found.push((path, content));
            }
        }
    }
    found.sort();
    found
}

/// Git refuses the checkout of `source`, and so does the engine by both routes: `.git` is after it what it was before.
fn refused_with_gits_folder_untouched(sandbox: &Sandbox, source: &Path) {
    let oracle = sandbox.path(&["git"]);
    let status = common::command()
        .current_dir(&sandbox.root)
        .args(["clone", "--quiet", "--no-hardlinks", &text(source), &text(&oracle)])
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(!status.success(), "Git clones it");
    for (writer, name) in [(true, "writer"), (false, "libgit2")] {
        set_clone_own_writer_for_tests(Some(writer));
        let ours = sandbox.path(&[name]);
        let before = Rc::new(RefCell::new(Vec::new()));
        let (seen, at) = (before.clone(), ours.clone());
        set_failpoint(Some(Box::new(move |step: &str| {
            if step == "clone:checkout" {
                *seen.borrow_mut() = gits_folder(&at);
            }
            None
        })));
        let said = format!("{:#}", clone(source, &ours).expect_err(name));
        set_failpoint(None);
        assert!(said.contains("checkout failed"), "{name}: {said}");
        assert!(!before.borrow().is_empty(), "{name}");
        assert_eq!(gits_folder(&ours), *before.borrow(), "{name}");
        failed_without_an_index(&ours, &[]);
    }
}

/// Names the writer cannot take: the clone goes the way of before, and ends as Git's.
#[cfg(target_os = "linux")]
#[test]
fn names_that_are_not_text_or_hold_a_backslash_are_cloned_as_before() {
    let _turn = Turn::take();
    let sandbox = Sandbox::new("clone_writer_bytes");
    // (libgit2 gives a file 0644 under any umask, where Git gives it 0664 under 002: the modes are left out)
    let without_modes = |clone: &Path| {
        let (files, index, status) = state(clone);
        let files = files.iter().map(|line| line.replace(" 100664 ", " 100644 ").replace(" 40775", " 40755"));
        (files.collect(), index, status)
    };
    let names: [&[u8]; 5] = [b"caf\xe9.txt", b"f\xe9/x", b"\\x", b"a\\\\b", b"a\\..\\x"];
    for (number, name) in names.into_iter().enumerate() {
        let mut entries = others(30);
        entries.push(Entry { mode: "100644", path: name.to_vec(), content: b"x\n".to_vec() });
        let source = remote(&sandbox, &format!("r{number}"), &entries);
        twin_by(&sandbox, &format!("bytes{number}"), &source, &without_modes);
        let created = created_by_the_writer(|| {
            clone(&source, &sandbox.path(&[&format!("route{number}")])).unwrap();
        });
        assert_eq!(created, Vec::<String>::new(), "{}", name.escape_ascii());
    }
    // a backslash alone is a name like any other
    let source = remote(&sandbox, "plain", &[file("a\\b", "x")]);
    twin(&sandbox, "plain", &source);
    let created = created_by_the_writer(|| {
        clone(&source, &sandbox.path(&["route"])).unwrap();
    });
    assert_eq!(created, ["a\\b"]);
}

#[test]
fn a_file_that_cannot_be_written_is_an_error_without_an_index_that_names_it() {
    let _turn = Turn::take();
    let sandbox = Sandbox::new("clone_writer_failed");
    let source = remote(&sandbox, "r", &[file("a.txt", "a"), file("b.txt", "b"), file("c/d.txt", "d")]);
    let ours = sandbox.path(&["ours"]);
    set_failpoint(Some(Box::new(|step: &str| (step == "worktree:create:b.txt").then_some(false))));
    let said = format!("{:#}", clone(&source, &ours).expect_err("b.txt"));
    set_failpoint(None);
    assert!(said.contains("1 file could not be written") && said.contains("b.txt"), "{said}");
    assert!(!said.contains("shows as changed"), "{said}");
    failed_without_an_index(&ours, &["a.txt", "c/", "c/d.txt"]);
}

/// A program that puts something where a file, a link or a submodule goes: it stays, it is named, and the clone succeeds.
/// Nothing is written through a link it made.
#[test]
fn what_another_program_put_there_stays_and_is_named() {
    let _turn = Turn::take();
    let sandbox = Sandbox::new("clone_writer_foreign");
    let mut entries = vec![file("a.txt", "ours"), file("b.txt", "ours"), file("c.txt", "ours"), file("d.txt", "ours")];
    let links = can_make_links(&sandbox);
    if links {
        entries.push(link("link", "a.txt"));
    }
    let source = remote(&sandbox, "r", &entries);
    let ours = sandbox.path(&["ours"]);
    let victim = sandbox.path(&["victim"]);
    std::fs::write(&victim, "untouched").unwrap();
    let (root, target) = (ours.clone(), victim.clone());
    set_failpoint(Some(Box::new(move |step: &str| {
        match step.strip_prefix("worktree:create:") {
            Some("a.txt") => std::fs::write(root.join("a.txt"), "theirs").unwrap(),
            Some("b.txt") => std::fs::create_dir(root.join("b.txt")).unwrap(),
            #[cfg(unix)]
            Some("c.txt") => std::os::unix::fs::symlink(&target, root.join("c.txt")).unwrap(),
            #[cfg(windows)]
            Some("c.txt") if links => std::os::windows::fs::symlink_file(&target, root.join("c.txt")).unwrap(),
            Some("link") => std::fs::write(root.join("link"), "theirs").unwrap(),
            _ => {}
        }
        let _ = &target;
        None
    })));
    let notes = clone(&source, &ours).unwrap().join("\n");
    set_failpoint(None);
    let mut kept = vec!["a.txt", "b.txt"];
    if links {
        kept.extend(["c.txt", "link"]);
    }
    for name in &kept {
        assert!(notes.contains(&format!("{name} was made by another program")), "{name}: {notes}");
    }
    assert_eq!(std::fs::read_to_string(ours.join("a.txt")).unwrap(), "theirs");
    assert!(ours.join("b.txt").is_dir());
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "untouched");
    assert_eq!(std::fs::read_to_string(ours.join("d.txt")).unwrap(), "ours");
    let status = run(&ours, &["status", "--porcelain"]);
    for name in &kept {
        assert!(status.contains(&format!(" {name}\n")) || status.ends_with(&format!(" {name}")), "{name}: {status}");
    }
    assert!(!status.contains("d.txt"), "{status}");
    assert_eq!(leftovers(&ours), Vec::<String>::new());
}

/// A link where a submodule's folder goes is not taken for the folder.
#[cfg(unix)]
#[test]
fn a_link_in_the_place_of_a_submodule_stays_and_is_named() {
    let _turn = Turn::take();
    let sandbox = Sandbox::new("clone_writer_module");
    let source = remote(&sandbox, "r", &[file("a.txt", "a"), submodule("module")]);
    let (ours, outside) = (sandbox.path(&["ours"]), sandbox.path(&["outside"]));
    std::fs::create_dir_all(&outside).unwrap();
    let root = ours.clone();
    set_failpoint(Some(Box::new(move |step: &str| {
        if step == "worktree:create:a.txt" {
            std::os::unix::fs::symlink(&outside, root.join("module")).unwrap();
        }
        None
    })));
    let notes = clone(&source, &ours).unwrap().join("\n");
    set_failpoint(None);
    assert!(notes.contains("module was made by another program"), "{notes}");
    assert!(std::fs::symlink_metadata(ours.join("module")).unwrap().file_type().is_symlink());
}

/// Something in the folder before the first file, and a folder that is exchanged for another: nothing is written.
#[test]
fn a_folder_that_is_not_the_empty_one_is_left_alone() {
    let _turn = Turn::take();
    let sandbox = Sandbox::new("clone_writer_root");
    let source = remote(&sandbox, "r", &[file("a.txt", "a"), file("b.txt", "b")]);
    let (ours, moved) = (sandbox.path(&["ours"]), sandbox.path(&["moved"]));
    let (root, away) = (ours.clone(), moved.clone());
    // (Windows does not rename a folder in which a file is open: then there is no other folder, and the clone is made.
    // The protection against a replaced folder is not tested on Windows by this test, nor by another one.)
    let refused = Rc::new(std::cell::Cell::new(false));
    let seen = refused.clone();
    set_failpoint(Some(Box::new(move |step: &str| {
        if step == "worktree:writes" {
            match std::fs::rename(&root, &away) {
                Ok(()) => {
                    std::fs::create_dir(&root).unwrap();
                    std::fs::write(root.join("mine.txt"), "mine").unwrap();
                }
                Err(_) if cfg!(windows) => seen.set(true),
                Err(error) => panic!("{error}"),
            }
        }
        None
    })));
    let result = clone(&source, &ours);
    set_failpoint(None);
    if refused.get() {
        result.expect("the folder stayed where it was");
        assert!(ours.join("a.txt").is_file() && ours.join("b.txt").is_file() && ours.join(".git/index").is_file());
        assert!(!moved.exists());
        return;
    }
    let said = format!("{:#}", result.expect_err("another folder"));
    assert!(said.contains("replaced by another one"), "{said}");
    assert_eq!(std::fs::read_dir(&ours).unwrap().count(), 1, "something was written in the other folder");
    assert!(!moved.join("a.txt").exists() && !moved.join(".git/index").exists());
}

/// A writer that panics is an error of the clone: no index, no lock, and the process goes on.
#[test]
fn a_writer_that_panics_fails_the_clone_and_releases_the_index() {
    let _turn = Turn::take();
    let sandbox = Sandbox::new("clone_writer_panic");
    let source = remote(&sandbox, "r", &others(400));
    let ours = sandbox.path(&["ours"]);
    set_workers(Some(4));
    set_clone_worker_panic_for_tests(true);
    let result = clone(&source, &ours);
    set_clone_worker_panic_for_tests(false);
    let said = format!("{:#}", result.expect_err("a panic"));
    assert!(said.contains("stopped unexpectedly") && said.contains("checkout failed"), "{said}");
    assert!(!ours.join(".git/index").exists());
    assert_eq!(leftovers(&ours), Vec::<String>::new());
    clone(&source, &sandbox.path(&["again"])).unwrap();
}

const KILLED: &str = "SGD_TEST_CLONE_KILLED";

/// The part of the next test that dies: a clone in a process of its own, ended while the index is locked.
/// The writer says how far it is, as libgit2's checkout did: "Updating files", by the files, with no Cancel (the clone's
/// Cancel ends with the transfer).
#[test]
fn the_checkout_reports_its_files_and_offers_no_cancel() {
    let _turn = Turn::take();
    let sandbox = Sandbox::new("clone_writer_progress");
    let source = remote(&sandbox, "r", &others(40));
    let seen = RefCell::new(Vec::new());
    let report = |progress: sgd_core::Progress| {
        if progress.phase == "Updating files" {
            seen.borrow_mut().push((progress.completed, progress.total, progress.can_cancel));
        }
    };
    let ours = sandbox.path(&["ours"]);
    engine().clone_repository_noticing(&text(&source), &ours, Some(&report), &Cancel::new(), None).unwrap();
    let seen = seen.into_inner();
    assert_eq!(seen.last(), Some(&(Some(40), Some(40), false)), "{seen:?}");
    assert!(seen.iter().all(|(_, total, can_cancel)| *total == Some(40) && !can_cancel), "{seen:?}");
}

/// A path too long for Windows without `core.longpaths` is said before the first file; with the setting it is written.
#[cfg(windows)]
#[test]
fn a_path_too_long_for_windows_is_said_before_the_first_file() {
    let turn = Turn::take();
    let sandbox = Sandbox::new("clone_writer_long");
    let long = format!("{}/{}", "d".repeat(120), "f".repeat(200));
    let mut entries = others(10);
    entries.push(file(&long, "x\n"));
    let source = remote(&sandbox, "r", &entries);
    turn.global("[core]\n\tlongpaths = false\n");
    let ours = sandbox.path(&["ours"]);
    let said = format!("{:#}", clone(&source, &ours).expect_err("too long"));
    assert!(said.contains("core.longpaths") && said.contains("checkout failed"), "{said}");
    failed_without_an_index(&ours, &[]);
    turn.global("[core]\n\tlongpaths = true\n");
    clone(&source, &sandbox.path(&["long"])).unwrap();
}

/// The template's `post-checkout`, which runs when a clone's files are there, finds the same files and the same index
/// whoever wrote them: what Git's finds.
#[test]
fn the_hook_of_the_template_finds_the_same_checkout_by_both_routes() {
    let turn = Turn::take();
    let sandbox = Sandbox::new("clone_writer_hook");
    let mut entries = others(20);
    entries.push(program("run.sh", "#!/bin/sh\n"));
    entries.push(file(".gitattributes", "*.crlf text eol=crlf\n"));
    entries.push(file("lines.crlf", "one\ntwo\n"));
    let source = remote(&sandbox, "r", &entries);
    let (template, seen) = (sandbox.path(&["template"]), sandbox.path(&["seen"]));
    std::fs::create_dir_all(template.join("hooks")).unwrap();
    std::fs::create_dir_all(&seen).unwrap();
    let hook = format!(
        "#!/bin/sh\nset -e\necho \"$@\" > '{seen}/arguments'\ncp .git/index '{seen}/index'\n\
         find . -path ./.git -prune -o -type f -print | LC_ALL=C sort > '{seen}/files'\n",
        seen = text(&seen)
    );
    common::write_hook(template.join("hooks").join("post-checkout"), hook).unwrap();
    turn.global(&format!("[init]\n\ttemplateDir = {}\n", text(&template)));
    let found = |clone: &Path| {
        let read = |name: &str| std::fs::read_to_string(seen.join(name)).expect("the hook ran");
        let copy = seen.join("index");
        let listed = run_with(&[("GIT_INDEX_FILE", &text(&copy))], clone, &["ls-files", "--stage"]);
        let found = (read("arguments"), read("files"), listed);
        for name in ["arguments", "files", "index"] {
            std::fs::remove_file(seen.join(name)).unwrap();
        }
        found
    };
    let theirs = sandbox.path(&["theirs"]);
    git_clone(&sandbox, &source, &theirs);
    let expected = found(&theirs);
    for (writer, name) in [(true, "writer"), (false, "libgit2")] {
        set_clone_own_writer_for_tests(Some(writer));
        let ours = sandbox.path(&[name]);
        clone(&source, &ours).unwrap();
        assert_eq!(found(&ours), expected, "{name}");
    }
}

#[test]
fn killed_clone_child() {
    let Some(paths) = std::env::var_os(KILLED) else { return };
    let paths = paths.into_string().unwrap();
    let (source, ours) = paths.split_once('|').unwrap();
    let _turn = Turn::take();
    set_failpoint(Some(Box::new(|step: &str| {
        if step == "worktree:index" {
            std::process::abort();
        }
        None
    })));
    let _ = clone(Path::new(source), Path::new(ours));
}

/// The lock of a clone that was killed is known as a dead one's: the next switch removes it and goes on.
#[test]
fn the_lock_of_a_killed_clone_is_removed_by_the_next_switch() {
    let _turn = Turn::take();
    let sandbox = Sandbox::new("clone_writer_killed");
    let source = remote(&sandbox, "r", &[file("a.txt", "a\n"), file("b.txt", "b\n")]);
    run(&source, &["branch", "other"]);
    let ours = sandbox.path(&["ours"]);
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "killed_clone_child"])
        .env(KILLED, format!("{}|{}", text(&source), text(&ours)))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(!status.success(), "the child lived");
    assert_eq!(leftovers(&ours).iter().filter(|name| *name == "index.lock" || *name == "sgd-switch-owner").count(), 2);
    assert!(ours.join("a.txt").exists() && !ours.join(".git/index").exists());
    // the files are there without an index, as after a killed `git clone`: whatever the switch says to that, the lock
    // of the dead clone is not in its way
    run(&ours, &["branch", "other"]);
    let git = engine();
    let location = git.open(&ours).unwrap();
    let answer = git.switch_noticing(&location, "other", None, &Cancel::new());
    println!("the switch: {answer:?}");
    assert!(!format!("{answer:?}").contains("index.lock"), "{answer:?}");
    assert_eq!(leftovers(&ours), Vec::<String>::new());
}

/// The same with SHA-256 names.
#[test]
fn with_sha256_names() {
    common::again_with_sha256_names(&[]);
}

/// On Windows a link is made for a file or for a folder, and the engine's writer finds out which inside the checkout. So a tree
/// that has a link is its in any case; elsewhere, and with `core.symlinks` off, the switch decides as for every tree.
#[test]
fn a_tree_with_a_link_is_written_by_the_engines_writer_on_windows() {
    let turn = Turn::take();
    let sandbox = Sandbox::new("clone_writer_links");
    let entries =
        [link("deep/up", "../z-folder"), link("dangling", "nowhere"), file("z-folder/file", "in the folder\n")];
    let remote = remote(&sandbox, "r", &entries);
    let is_by_the_writer = |name: &str| {
        set_clone_own_writer_for_tests(Some(false));
        let files = created_by_the_writer(|| {
            clone(&remote, &sandbox.path(&[name])).unwrap();
        });
        files.iter().any(|file| file == "z-folder/file")
    };
    if can_make_links(&sandbox) {
        turn.global("[core]\n\tsymlinks = true\n");
        assert_eq!(is_by_the_writer("links"), cfg!(windows));
        assert!(sandbox.path(&["links", "deep", "up", "file"]).is_file());
    }
    turn.global("[core]\n\tsymlinks = false\n");
    assert!(!is_by_the_writer("no-links"));
}
