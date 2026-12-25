//! A reference that the other side has and cannot read is not one that it hasn't got. Git's server lists it with an id of zeros,
//! and a fetch that asks for it is refused and changes nothing. Ours took a damaged branch of a folder for a deleted one, and
//! `fetch.prune` then deleted the remote-tracking branch. Each kind of damage is compared with Git, with and without pruning,
//! for a clone and for a push. The second half is a server whose list is odd or ends too early.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::Cancel;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use support::*;

const ABSENT: &str = "1234567890123456789012345678901234567890";

/// What is broken, by the Git folder; `None` when it can't be made here.
type Damage = fn(&Path) -> Option<()>;

fn put(git: &Path, name: &str, text: &str) -> Option<()> {
    let file = git.join(name);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, text).unwrap();
    Some(())
}

fn id(git: &Path, name: &str) -> String {
    git_ok(git, &["rev-parse", name]).trim().to_string()
}

/// `packed-refs` with everything in it, changed.
fn packed(git: &Path, change: impl Fn(&str) -> String) -> Option<()> {
    git_ok(git, &["pack-refs", "--all"]);
    let file = git.join("packed-refs");
    let old = std::fs::read_to_string(&file).unwrap();
    let new = change(&old);
    assert_ne!(old, new);
    std::fs::write(file, new).unwrap();
    Some(())
}

/// Nobody may read it; `None` for an account that may all the same, and on Windows.
fn closed(path: &Path) -> Option<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000)).unwrap();
        let may = if path.is_dir() { std::fs::read_dir(path).is_ok() } else { std::fs::read(path).is_ok() };
        (!may).then_some(())
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

/// So that the folder can be deleted.
fn open_again(folder: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o755));
        for entry in std::fs::read_dir(folder).unwrap().flatten() {
            if entry.file_type().unwrap().is_dir() {
                open_again(&entry.path());
            }
        }
    }
    #[cfg(not(unix))]
    let _ = folder;
}

fn damaged_tag(git: &Path) -> Option<()> {
    let tag = id(git, "refs/tags/note");
    let file = git.join("objects").join(&tag[..2]).join(&tag[2..]);
    std::fs::remove_file(&file).unwrap();
    std::fs::write(file, "no object").unwrap();
    Some(())
}

/// (what, the damage, the name that the refusal has, and whether we refuse a fetch or a clone that Git makes)
const DAMAGES: &[(&str, Damage, &str, bool)] = &[
    ("garbage", |git| put(git, "refs/heads/b", "junk\n"), "refs/heads/b", false),
    ("an empty file", |git| put(git, "refs/heads/b", ""), "refs/heads/b", false),
    ("cut short", |git| put(git, "refs/heads/b", &id(git, "main")[..20]), "refs/heads/b", false),
    ("one digit short", |git| put(git, "refs/heads/b", &id(git, "main")[..39]), "refs/heads/b", false),
    ("too long", |git| put(git, "refs/heads/b", &format!("{}ab\n", id(git, "main"))), "refs/heads/b", false),
    ("zeros", |git| put(git, "refs/heads/b", &format!("{}\n", "0".repeat(40))), "refs/heads/b", false),
    ("an object that is not there", |git| put(git, "refs/heads/b", &format!("{ABSENT}\n")), "refs/heads/b", false),
    ("a file that may not be read", |git| closed(&git.join("refs/heads/b")), "refs/heads/b", false),
    // (Git takes what it can't see for deleted, and prunes it)
    ("a folder that may not be read", |git| closed(&git.join("refs/heads/in")), "refs/heads/in", true),
    ("a folder of all branches", |git| closed(&git.join("refs/heads")), "refs/heads", true),
    ("a symbolic one that ends early", |git| put(git, "refs/heads/b", "ref: "), "refs/heads/b", true),
    // (Git leaves the symbolic one out without a word)
    (
        "a symbolic one to garbage",
        |git| put(git, "refs/heads/b", "junk\n").and(put(git, "refs/heads/a", "ref: refs/heads/b\n")),
        "refs/heads/",
        true,
    ),
    (
        "a symbolic one to a file that may not be read",
        |git| put(git, "refs/heads/a", "ref: refs/heads/b\n").and(closed(&git.join("refs/heads/b"))),
        "refs/heads/",
        true,
    ),
    (
        "a symbolic one into a folder that may not be read",
        |git| put(git, "refs/heads/a", "ref: refs/heads/in/x\n").and(closed(&git.join("refs/heads/in"))),
        "refs/heads/",
        true,
    ),
    (
        "garbage before a packed one",
        |git| packed(git, |text| text.replacen(" sorted ", " sorted  ", 1)).and(put(git, "refs/heads/b", "junk\n")),
        "refs/heads/b",
        false,
    ),
    ("a packed line without a name", |git| packed(git, |text| format!("{text}junk\n")), "packed", false),
    // (Git searches the file and can miss the line)
    ("a packed id cut short", |git| packed(git, cut_id), "packed", true),
    ("packed-refs cut short", |git| packed(git, |text| text[..text.len() - 12].to_string()), "packed", false),
    (
        "a packed object that is not there",
        |git| {
            packed(git, |text| {
                text.replace(&format!("{} refs/heads/b\n", id(git, "b")), &format!("{ABSENT} refs/heads/b\n"))
            })
        },
        "refs/heads/b",
        false,
    ),
    (
        "packed-refs that may not be read",
        |git| {
            git_ok(git, &["pack-refs", "--all"]);
            closed(&git.join("packed-refs"))
        },
        "packed-refs",
        false,
    ),
    ("a tag", |git| put(git, "refs/tags/note", "junk\n"), "refs/tags/note", false),
    ("the object of a tag", damaged_tag, "", true),
    ("another reference", |git| put(git, "refs/other/x", "junk\n"), "", false),
    ("HEAD", |git| put(git, "HEAD", "junk\n"), "HEAD", false),
    ("an empty HEAD", |git| put(git, "HEAD", ""), "HEAD", false),
    ("a HEAD without its object", |git| put(git, "HEAD", &format!("{ABSENT}\n")), "HEAD", false),
    (
        "a HEAD that leads to garbage",
        |git| put(git, "HEAD", "ref: refs/heads/b\n").and(put(git, "refs/heads/b", "junk\n")),
        "refs/heads/b",
        false,
    ),
];

fn cut_id(text: &str) -> String {
    text.lines().map(|line| format!("{}\n", if line.ends_with(" refs/heads/b") { &line[8..] } else { line })).collect()
}

/// `server` with `main`, `b`, `in/x` and the tag `note`, and `clone`, which has all of it; then `main` went on.
fn world(sandbox: &Sandbox) -> (PathBuf, PathBuf) {
    let (server, clone) = (sandbox.path("server"), sandbox.path("clone"));
    std::fs::create_dir_all(&server).unwrap();
    git_ok(&server, &["init", "-q", "--initial-branch=main"]);
    write(&server, "f", "one\n");
    git_ok(&server, &["add", "f"]);
    git_dated_ok(&server, T0, &["commit", "-q", "-m", "one"]);
    git_ok(&server, &["branch", "b"]);
    git_ok(&server, &["branch", "in/x"]);
    git_dated_ok(&server, T0, &["tag", "-a", "-m", "x", "note"]);
    git_ok(server.parent().unwrap(), &["clone", "-q", "--no-local", "server", "clone"]);
    git_dated_ok(&server, T0 + 60, &["commit", "-q", "--allow-empty", "-m", "two"]);
    git_ok(&clone, &["checkout", "-q", "-b", "mine"]);
    git_dated_ok(&clone, T0 + 90, &["commit", "-q", "--allow-empty", "-m", "ours"]);
    (server, clone)
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let to = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy(&entry.path(), &to);
        } else {
            std::fs::copy(entry.path(), to).unwrap();
        }
    }
}

fn references(at: &Path) -> String {
    git_ok(at, &["for-each-ref", "--format=%(refname) %(objectname) %(symref)"])
}

/// (how it is called, the settings of `clone`)
const FETCHES: [(&str, &[(&str, &str)]); 7] = [
    ("a fetch", &[]),
    ("a fetch that prunes", &[("fetch.prune", "true")]),
    ("one that prunes tags", &[("fetch.prune", "true"), ("fetch.pruneTags", "true")]),
    ("one with all tags", &[("remote.origin.prune", "true"), ("remote.origin.tagOpt", "--tags")]),
    (
        "one of main alone",
        &[("fetch.prune", "true"), ("remote.origin.fetch", "+refs/heads/main:refs/remotes/origin/main")],
    ),
    (
        "one of a folder",
        &[("fetch.prune", "true"), ("remote.origin.fetch", "+refs/heads/in/*:refs/remotes/origin/in/*")],
    ),
    ("one without b", &[("fetch.prune", "true"), ("+remote.origin.fetch", "^refs/heads/b")]),
];

#[test]
fn a_damaged_reference_of_the_source_is_not_a_deleted_one() {
    let sandbox = Sandbox::new("damaged-source");
    let (whole, whole_clone) = world(&sandbox);
    let (mut differ, mut made) = (Vec::new(), 0);
    let mut number = 0;
    for (what, damage, name, stricter) in DAMAGES {
        number += 1;
        let source = sandbox.path(&format!("source{number}"));
        copy(&whole, &source);
        if damage(&source.join(".git")).is_none() {
            println!("NOT RUN|{what}: cannot be made here");
            open_again(&source);
            continue;
        }
        made += 1;
        for (fetch, settings) in FETCHES {
            let case = format!("{what}, {fetch}");
            let [ours, theirs] = ["ours", "theirs"].map(|side| {
                let clone = sandbox.path(&format!("{side}{number}-{}", fetch.replace(' ', "-")));
                copy(&whole_clone, &clone);
                git_ok(&clone, &["config", "remote.origin.url", source.to_str().unwrap()]);
                for (key, value) in settings {
                    match key.strip_prefix('+') {
                        Some(key) => git_ok(&clone, &["config", "--add", key, value]),
                        None => git_ok(&clone, &["config", key, value]),
                    };
                }
                clone
            });
            let before = references(&ours);
            let git = git_try(&theirs, &["-c", "protocol.version=0", "fetch"]);
            let answer = native().fetch(&location(&ours), &Cancel::new(), None).map_err(|error| format!("{error:#}"));
            println!("EVIDENCE|{case}: Git {}, ours {answer:?}", git.ok());
            match &answer {
                Ok(()) if git.ok() && references(&ours) == references(&theirs) => {}
                Ok(()) => differ.push(format!(
                    "{case}: Git {}\n{}ours\n{}",
                    git.text(),
                    references(&theirs),
                    references(&ours)
                )),
                Err(_) if references(&ours) != before => {
                    differ.push(format!("{case}: refused, and changed\n{}", references(&ours)))
                }
                Err(_) if git.ok() && !stricter => differ.push(format!("{case}: Git makes it, ours {answer:?}")),
                Err(error) if !error.contains(name) => differ.push(format!("{case}: {name} is not in: {error}")),
                Err(_) => {}
            }
            assert!(lock_files(&ours).is_empty(), "{case}");
        }

        let theirs = sandbox.path(&format!("their-clone{number}"));
        let git = git_try(&whole, &["clone", "-q", "--no-local", source.to_str().unwrap(), theirs.to_str().unwrap()]);
        let ours = sandbox.path(&format!("our-clone{number}"));
        match native().clone_repository(source.to_str().unwrap(), &ours, &Cancel::new(), None) {
            Ok(_) if git.ok() && references(&ours) == references(&theirs) => {}
            Ok(_) => differ.push(format!("{what}: cloned; Git: {}", git.text())),
            Err(error) if git.ok() && !stricter => differ.push(format!("{what}: Git clones it, ours {error:#}")),
            Err(error) if !format!("{error:#}").contains(name) => differ.push(format!("{what}, a clone: {error:#}")),
            Err(_) if ours.exists() => differ.push(format!("{what}: a clone was refused and is there")),
            Err(_) => {}
        }

        // a push into it: what is there stays as it is
        open_again(&source);
        let bare = sandbox.path(&format!("bare{number}.git"));
        copy(&whole.join(".git"), &bare);
        git_ok(&bare, &["config", "core.bare", "true"]);
        damage(&bare);
        if std::fs::read(bare.join("HEAD")).is_ok_and(|head| head.starts_with(b"ref: ")) {
            let look = || (std::fs::read(bare.join("refs/heads/b")).ok(), bare.join("refs/heads/new").exists());
            let before = look();
            let pushes = ["ours", "theirs"].map(|side| {
                let clone = sandbox.path(&format!("{side}-push{number}"));
                copy(&whole_clone, &clone);
                git_ok(&clone, &["config", "remote.origin.url", bare.to_str().unwrap()]);
                git_ok(&clone, &["branch", "new"]);
                git_ok(&clone, &["switch", "-q", "new"]);
                clone
            });
            let ours =
                native().push(&location(&pushes[0]), "new", Some("origin"), None).map_err(|error| format!("{error:#}"));
            let after = look();
            let _ = std::fs::remove_file(bare.join("refs/heads/new"));
            let git = git_try(&pushes[1], &["push", "origin", "new"]);
            println!("EVIDENCE|{what}, a push: Git {}, ours {ours:?}", git.ok());
            if ours.is_ok() && !git.ok() {
                differ.push(format!("{what}: pushed; Git: {}", git.text()));
            }
            if ours.is_err() && after != before {
                differ.push(format!("{what}: a push was refused and changed something"));
            }
        }
        open_again(&bare);
    }
    assert!(made > 15, "{made} kinds");
    assert!(differ.is_empty(), "{} differ:\n{}", differ.len(), differ.join("\n\n"));
}

/// The whole list again: what was damaged is fetched, and a branch that is gone for sure is pruned.
#[test]
fn a_whole_list_is_pruned_by() {
    let sandbox = Sandbox::new("whole-source");
    let (server, clone) = world(&sandbox);
    git_ok(&clone, &["config", "fetch.prune", "true"]);
    let file = server.join(".git/refs/heads/b");
    let good = std::fs::read(&file).unwrap();
    std::fs::write(&file, "junk\n").unwrap();
    let error = native().fetch(&location(&clone), &Cancel::new(), None).expect_err("damaged");
    assert!(format!("{error:#}").contains("refs/heads/b"), "{error:#}");
    std::fs::write(&file, good).unwrap();
    native().fetch(&location(&clone), &Cancel::new(), None).unwrap();
    assert!(references(&clone).contains("refs/remotes/origin/b "));
    git_ok(&server, &["branch", "-D", "b"]);
    native().fetch(&location(&clone), &Cancel::new(), None).unwrap();
    assert!(!references(&clone).contains("refs/remotes/origin/b "));
}

// ---- a server --------------------------------------------------------------------------------------------------------

/// Answers every request with `body` as the list of references, and with `length` as its length if that is another one.
fn serve(body: Vec<u8>, length: usize) -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            stream.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
            let (mut head, mut byte) = (Vec::new(), [0u8; 1]);
            while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).is_ok_and(|read| read == 1) {
                head.push(byte[0]);
            }
            let kind = "application/x-git-upload-pack-advertisement";
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n"
            );
            let _ = stream.write_all(&body);
        }
    });
    port
}

fn line(text: &str) -> Vec<u8> {
    format!("{:04x}{text}", text.len() + 4).into_bytes()
}

/// Lists that leave `b` out in one way or another. All commits are here already, so the list alone decides. Only a list that
/// ends as it should may prune.
#[test]
fn a_list_that_is_odd_or_ends_early_prunes_nothing() {
    let sandbox = Sandbox::new("odd-list");
    let (server, clone) = world(&sandbox);
    git_ok(&clone, &["fetch", "-q"]);
    git_ok(&clone, &["config", "fetch.prune", "true"]);
    let (main, b) = (id(&server, "main"), id(&server, "b"));
    let start = [line("# service=git-upload-pack\n"), b"0000".to_vec()].concat();
    let first = line(&format!("{main} HEAD\0ofs-delta symref=HEAD:refs/heads/main object-format=sha1 agent=git/2\n"));
    let rest = [line(&format!("{b} refs/heads/in/x\n")), line(&format!("{main} refs/heads/main\n"))].concat();
    let end = b"0000".to_vec();
    let list = |middle: &[u8]| [&start[..], &first, middle, &rest, &end].concat();
    let whole = list(&line(&format!("{b} refs/heads/b\n")));
    let without = list(b"");
    let cut = [&start[..], &first, &rest].concat();
    // (the list, the length that is announced, whether it may be taken for whole)
    let mut cases: Vec<(&str, Vec<u8>, usize, bool)> = vec![
        ("whole", whole.clone(), whole.len(), true),
        ("without b", without.clone(), without.len(), true),
        ("without its end", cut.clone(), cut.len(), false),
        ("the connection ends within it", cut.clone(), whole.len(), false),
        ("the connection ends within a line", whole[..start.len() + first.len() + 30].to_vec(), whole.len(), false),
        ("nothing", Vec::new(), 0, false),
        ("only the service", start.clone(), start.len(), false),
    ];
    for (what, middle) in [
        ("an id cut short", line(&format!("{} refs/heads/b\n", &b[..20]))),
        ("no id", line("junk refs/heads/b\n")),
        ("no name", line(&format!("{b}\n"))),
        ("an empty name", line(&format!("{b} \n"))),
        ("an empty line", b"0004".to_vec()),
        ("a wrong length", format!("zzzz{b} refs/heads/b\n").into_bytes()),
        ("a length of three", format!("0003{b} refs/heads/b\n").into_bytes()),
        ("zeros", line(&format!("{} refs/heads/b\n", "0".repeat(40)))),
        ("an error", line("ERR refs/heads/b cannot be read\n")),
        ("a remark", line(&format!("#{b} refs/heads/b\n"))),
        ("NAK", line("NAK\n")),
        ("ACK", line(&format!("ACK {b}\n"))),
        ("ok", line("ok refs/heads/b\n")),
        ("ng", line("ng refs/heads/b damaged\n")),
        ("unpack", line("unpack ok\n")),
        ("a message", line("\x02refs/heads/b cannot be read\n")),
        ("data", line("\x01refs/heads/b\n")),
        ("a name that ends within", line(&format!("{b} refs/heads/b\0more\n"))),
    ] {
        let list = list(&middle);
        let length = list.len();
        cases.push((what, list, length, false));
    }
    let mut differ = Vec::new();
    for (number, (what, body, length, whole)) in cases.into_iter().enumerate() {
        let port = serve(body, length);
        let [ours, theirs] = ["ours", "theirs"].map(|side| {
            let at = sandbox.path(&format!("{side}{number}"));
            copy(&clone, &at);
            git_ok(&at, &["config", "remote.origin.url", &format!("http://127.0.0.1:{port}/x.git")]);
            at
        });
        let before = references(&ours);
        let git = git_try(&theirs, &["-c", "protocol.version=0", "fetch"]);
        let answer = native().fetch(&location(&ours), &Cancel::new(), None).map_err(|error| format!("{error:#}"));
        let (kept, git_kept) = (references(&ours) == before, references(&theirs) == before);
        println!("EVIDENCE|{what}: Git {} kept {git_kept}, ours {answer:?} kept {kept}", git.ok());
        if whole && (answer.is_err() || references(&ours) != references(&theirs)) {
            differ.push(format!("{what}: {answer:?}, Git {}", git.text()));
        }
        if !whole && (answer.is_ok() || !kept) {
            differ.push(format!("{what}: {answer:?}, kept: {kept}; Git {} kept {git_kept}: {}", git.ok(), git.text()));
        }
    }
    assert!(differ.is_empty(), "{} differ:\n{}", differ.len(), differ.join("\n"));
}
