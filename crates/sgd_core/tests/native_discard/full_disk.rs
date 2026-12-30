//! The disk is full at some point of the discard, or of its Undo. The full disk is a limit on the length of files, in a
//! process of its own. Every content is then where it was or in the copy, and what is said is what is so.
#![cfg(unix)]

use super::*;

fn noise(length: usize, seed: u64) -> String {
    let mut state = 0x9e37_79b9_7f4a_7c15_u64 ^ seed;
    let mut text = String::with_capacity(length + 80);
    while text.len() < length {
        for _ in 0..4 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            text += &format!("{state:016x}");
        }
        text.push('\n');
    }
    text
}

/// A long one that became short, a short one that became long, and a new one. The index is shorter than all of them, or
/// (`long_index`) longer.
const CHOSEN: &[&str] = &["grown.txt", "new.txt", "shrunk.txt"];

fn scene(dir: &Path, long_index: bool) -> BTreeMap<&'static str, String> {
    if long_index {
        let blob = git_ok(dir, &["rev-parse", "HEAD:b.txt"]);
        let list: String = (0..2_500).map(|at| format!("100644 {} 0\tmany/file {at}\n", blob.trim())).collect();
        common::run_input(dir, &list, &["update-index", "--index-info"]);
    }
    write(dir, "shrunk.txt", &noise(90_000, 1));
    write(dir, "grown.txt", "short\n");
    git_ok(dir, &["add", "shrunk.txt", "grown.txt"]);
    git_dated_ok(dir, T0 + 1, &["commit", "-q", "-m", "long ones"]);
    git_ok(dir, &["checkout", "-q", "--", "."]);
    write(dir, "shrunk.txt", "now short\n");
    write(dir, "grown.txt", &noise(60_000, 2));
    write(dir, "new.txt", &noise(30_000, 3));
    CHOSEN.iter().map(|name| (*name, read(dir, name))).collect()
}

/// Run by the test below, in a process of its own.
#[test]
fn a_discard_where_files_are_short() {
    let Some(dir) = std::env::var_os("SHORT_FILES_FOLDER") else { return };
    let dir = Path::new(&dir);
    let limit: libc::rlim_t = std::env::var("SHORT_FILES_LIMIT").unwrap().parse().unwrap();
    let undo = std::env::var_os("SHORT_FILES_UNDO").is_some();
    let git = engine();
    let place = location(dir);
    let seen = preview(&git, dir, DiscardList::Unstaged, CHOSEN).unwrap();
    let act = || git.discard(&place, &seen, &keep(), None, &Cancel::new());
    let done = undo.then(|| act().unwrap());
    // SAFETY: only this process has the limit, which runs one test; a write past it fails instead of ending the process
    unsafe {
        libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
        let mut limited = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        assert_eq!(libc::getrlimit(libc::RLIMIT_FSIZE, &mut limited), 0);
        limited.rlim_cur = limit;
        assert_eq!(libc::setrlimit(libc::RLIMIT_FSIZE, &limited), 0);
    }
    let said = match &done {
        Some(done) => git.undo_discard(&place, done, None, &Cancel::new()),
        None => act().map(|done| done.notices),
    };
    let said = said.map_or_else(|error| format!("ERROR {error:#}"), |notices| format!("done {notices:?}"));
    println!("SAID|{}", said.replace('\n', " / "));
}

/// What a discard, or its Undo, says where no file can be longer than `limit`.
fn said_where_files_are_short(dir: &Path, limit: u64, undo: bool) -> String {
    let mut child = std::process::Command::new(std::env::current_exe().unwrap());
    child.args(["--exact", "full_disk::a_discard_where_files_are_short", "--nocapture"]);
    child.env("SHORT_FILES_FOLDER", dir).env("SHORT_FILES_LIMIT", limit.to_string());
    if undo {
        child.env("SHORT_FILES_UNDO", "1");
    }
    let output = child.output().unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    let said = text.lines().find_map(|line| line.split("SAID|").nth(1));
    said.unwrap_or_else(|| panic!("{output:?}")).to_string()
}

#[test]
fn a_full_disk_loses_nothing() {
    // (nothing at all, the locks, the index, the new file's object, the longer ones, and the files that go back)
    let limits = [0, 45, 200, 1_200, 2_000, 20_000, 40_000, 70_000, 85_000, 10_000_000];
    for (undo, long_index) in [(false, false), (true, false), (false, true), (true, true)] {
        for limit in limits.into_iter().filter(|limit| !long_index || *limit == 85_000) {
            let what = format!("{}, {limit}, long index {long_index}", if undo { "Undo" } else { "discard" });
            let (_sb, dir) = case("full-disk");
            let had = scene(&dir, long_index);
            let before = state(&dir);
            let said = said_where_files_are_short(&dir, limit, undo);
            println!("{what}: {said}");
            let (copy, now) = (stash_list(&dir), state(&dir));
            for (name, content) in &had {
                let here = std::fs::read_to_string(dir.join(name)).is_ok_and(|now| now == *content);
                let from = if *name == "new.txt" { "stash@{0}^3" } else { "stash@{0}" };
                let there = git_try(&dir, &["cat-file", "blob", &format!("{from}:{name}")]);
                assert!(here || there.ok() && there.stdout == *content, "{what}: {name} is lost ({said})");
            }
            let is_error = said.starts_with("ERROR");
            // (after a discard that went through and an Undo that changed nothing, only the copy is there)
            let went = !now.files.contains_key("new.txt") && now.status.is_empty();
            if copy.is_empty() {
                assert!(now == before && (is_error != undo), "{what}: {said}");
            } else if undo && is_error && went {
                assert!(!said.contains("changed after"), "{what}: {said}");
            } else {
                assert!(said.contains("stash list") || !undo && said == "done []" && went, "{what}: {said}\n{copy}");
            }
            assert!(
                undo || said.contains("Undo brings it back") == said.contains("the old file is gone"),
                "{what}: {said}"
            );
            // nothing half-made has the name of a file, and the next action finds no lock
            let names: Vec<String> = files(&dir).into_keys().filter(|name| name.contains("sgd-")).collect();
            assert!(names.is_empty(), "{what}: {names:?}");
            assert_eq!(lock_files(&dir), [] as [String; 0], "{what}");
            git_ok(&dir, &["fsck", "--no-dangling"]);
        }
    }
}
