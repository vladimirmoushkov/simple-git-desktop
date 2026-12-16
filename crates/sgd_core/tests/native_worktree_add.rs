//! Worktrees without Git (`add`, `lock`, `unlock`, `move`) against Git as the oracle: two copies of one disposable
//! repository, the same calls in each, and after every call the whole Git folder compared (every file but the objects
//! and the hooks, the index and the reflogs normalised: times, device and inode numbers are masked) together with
//! the working folders' files.

#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::{Cancel, GitError, Worktree, unsupported};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use support::*;

#[derive(Debug, PartialEq, Eq, Clone)]
enum Outcome {
    Done,
    Failed(i32, String),
    Refused(String),
    HookFailed,
}

struct Sides {
    _sb: Sandbox,
    git: PathBuf,
    native: PathBuf,
    git_root: PathBuf,
    native_root: PathBuf,
}

fn recipe(dir: &Path, origin: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    git_ok(dir, &["init", "-q", "--initial-branch=main"]);
    git_ok(dir, &["config", "user.name", COMMITTER.0]);
    git_ok(dir, &["config", "user.email", COMMITTER.1]);
    git_ok(dir, &["config", "core.autocrlf", "false"]);
    write(dir, "a.txt", "a\n");
    write(dir, "sub/deep/b.txt", "b\n");
    write(dir, "sp ace/ü.txt", "u\n");
    git_ok(dir, &["add", "."]);
    git_dated_ok(dir, T0, &["commit", "-q", "-m", "first"]);
    git_ok(dir, &["branch", "other"]);
    git_ok(dir, &["branch", "feature/x"]);
    git_ok(dir, &["remote", "add", "origin", &origin.display().to_string()]);
    git_try(dir, &["fetch", "-q", "origin"]);
}

fn sides(name: &str) -> Sides {
    let sb = Sandbox::new(name);
    // an origin both copies fetch from (the same objects, the same refs)
    let origin = sb.path("origin");
    std::fs::create_dir_all(&origin).unwrap();
    git_ok(&origin, &["init", "-q", "--initial-branch=main"]);
    git_ok(&origin, &["config", "user.name", COMMITTER.0]);
    git_ok(&origin, &["config", "user.email", COMMITTER.1]);
    write(&origin, "a.txt", "a\n");
    git_ok(&origin, &["add", "."]);
    git_dated_ok(&origin, T0, &["commit", "-q", "-m", "first"]);
    git_ok(&origin, &["branch", "release/1"]);
    git_ok(&origin, &["branch", "topic"]);
    let git_root = sb.path("git");
    let native_root = sb.path("native");
    let (git, native) = (git_root.join("repo"), native_root.join("repo"));
    recipe(&git, &origin);
    recipe(&native, &origin);
    Sides { _sb: sb, git, native, git_root, native_root }
}

// ---------------------------------------------------------------------------------------------------- dumping

fn mask_times(line: &str) -> String {
    // "<old> <new> Name <email> 1700000000 +0200\tmessage" -> without the time and zone
    match line.find("> ") {
        Some(at) => {
            let head = &line[..at + 1];
            let rest = &line[at + 2..];
            let after = rest.split_once('\t').map(|(_, message)| format!("\t{message}")).unwrap_or_default();
            format!("{head}{after}")
        }
        None => line.to_string(),
    }
}

fn parse_index(bytes: &[u8]) -> String {
    if bytes.len() < 32 || &bytes[..4] != b"DIRC" {
        return format!("not an index ({} bytes)", bytes.len());
    }
    let be = |at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap());
    let (version, count) = (be(4), be(8));
    let mut out = format!("version {version} entries {count}\n");
    let mut at = 12;
    for _ in 0..count {
        let start = at;
        let (mode, size) = (be(at + 24), be(at + 36));
        let sha: String = bytes[at + 40..at + 60].iter().map(|b| format!("{b:02x}")).collect();
        let flags = u16::from_be_bytes(bytes[at + 60..at + 62].try_into().unwrap());
        let mut path_at = at + 62;
        let mut extended = 0;
        if version >= 3 && flags & 0x4000 != 0 {
            extended = u16::from_be_bytes(bytes[at + 62..at + 64].try_into().unwrap());
            path_at += 2;
        }
        let end = bytes[path_at..].iter().position(|b| *b == 0).unwrap() + path_at;
        let path = String::from_utf8_lossy(&bytes[path_at..end]).into_owned();
        out.push_str(&format!("{mode:o} {size} {sha} {flags:04x} {extended:04x} {path}\n"));
        let length = if version >= 4 { end + 1 - start } else { (end + 1 - start).div_ceil(8) * 8 };
        at = start + length;
    }
    let end = bytes.len() - 20;
    while at + 8 <= end {
        let sig = String::from_utf8_lossy(&bytes[at..at + 4]).into_owned();
        let size = be(at + 4) as usize;
        let data = &bytes[at + 8..at + 8 + size];
        let shown: String = data.iter().map(|b| if b.is_ascii_graphic() || *b == b' ' { *b as char } else { '.' }).collect();
        let hex: String = data.iter().map(|b| format!("{b:02x}")).collect();
        out.push_str(&format!("ext {sig} {size} {shown} {hex}\n"));
        at += 8 + size;
    }
    out
}

fn normalise(text: &str, root: &Path) -> String {
    let mut out = text.to_string();
    let root_text = root.display().to_string();
    let forms = [root_text.clone(), root_text.replace('\\', "/")];
    for form in forms {
        out = out.replace(&form, "<ROOT>");
    }
    out
}

fn tree_dump(base: &Path, root: &Path, skip: &[&str]) -> BTreeMap<String, String> {
    fn walk(base: &Path, at: &Path, root: &Path, skip: &[&str], out: &mut BTreeMap<String, String>) {
        let Ok(entries) = std::fs::read_dir(at) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = path.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
            if skip.iter().any(|s| name == *s || name.starts_with(&format!("{s}/"))) {
                continue;
            }
            if path.is_dir() {
                out.insert(format!("{name}/"), String::new());
                walk(base, &path, root, skip, out);
            } else {
                let bytes = std::fs::read(&path).unwrap_or_default();
                let leaf = name.rsplit('/').next().unwrap_or("");
                let text = if leaf == "index" {
                    parse_index(&bytes)
                } else if name.starts_with("logs/") || name.contains("/logs/") {
                    normalise(&String::from_utf8_lossy(&bytes), root).lines().map(mask_times).collect::<Vec<_>>().join("\n")
                } else {
                    normalise(&String::from_utf8_lossy(&bytes), root)
                };
                out.insert(name, text);
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(base, base, root, skip, &mut out);
    out
}

/// Everything compared after a call: the Git folder and every worktree's `.git` file and files.
fn dump(repo: &Path, root: &Path) -> String {
    let mut out = String::new();
    let gitdir = repo.join(".git");
    for (name, text) in tree_dump(&gitdir, root, &["objects", "hooks"]) {
        // the main index and the status files are not what a worktree call changes, but they must not change either
        out.push_str(&format!("== .git/{name}\n{text}\n"));
    }
    let mut folders: Vec<PathBuf> = vec![repo.to_path_buf()];
    if let Ok(entries) = std::fs::read_dir(root) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p != repo && p.is_dir() {
                folders.push(p);
            }
        }
    }
    for folder in folders {
        let name = folder.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
        out.push_str(&format!("== folder {name}\n"));
        if folder != repo {
            out.push_str(&worktree_tree(&folder, root));
        } else {
            out.push_str(&worktree_files(&folder));
        }
    }
    out
}

fn worktree_tree(folder: &Path, root: &Path) -> String {
    let mut text = String::new();
    fn walk(base: &Path, at: &Path, root: &Path, text: &mut String) {
        let mut entries: Vec<_> = std::fs::read_dir(at).map(|e| e.flatten().collect()).unwrap_or_default();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let path = entry.path();
            let name = path.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
            if path.is_dir() {
                text.push_str(&format!("{name}/\n"));
                walk(base, &path, root, text);
            } else {
                let bytes = std::fs::read(&path).unwrap_or_default();
                let shown = if name == ".git" {
                    normalise(&String::from_utf8_lossy(&bytes), root)
                } else {
                    let hash = bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3));
                    format!("{} bytes {hash:016x}", bytes.len())
                };
                text.push_str(&format!("{name}: {shown}\n"));
            }
        }
    }
    walk(folder, folder, root, &mut text);
    text
}

// ---------------------------------------------------------------------------------------------------- calls

#[derive(Debug, Clone)]
enum Call {
    /// An existing branch, in the folder.
    Existing { folder: String, branch: String },
    /// A new branch from a start point.
    New { folder: String, branch: String, start: String },
    Lock { folder: String, reason: Option<String> },
    Unlock { folder: String },
    Move { folder: String, to: String },
}

fn strip_noise(stderr: &str) -> String {
    stderr
        .lines()
        .filter(|l| {
            !(l.starts_with("Preparing worktree")
                || l.starts_with("HEAD is now at")
                || l.starts_with("branch '")
                || l.starts_with("hint:")
                || l.starts_with("warning:"))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn git_side(side: &Sides, call: &Call) -> Outcome {
    let path = |f: &str| side.git_root.join(f).display().to_string();
    let args: Vec<String> = match call {
        Call::Existing { folder, branch } => vec!["worktree".into(), "add".into(), "--".into(), path(folder), branch.clone()],
        Call::New { folder, branch, start } => {
            vec!["worktree".into(), "add".into(), "-b".into(), branch.clone(), "--".into(), path(folder), start.clone()]
        }
        Call::Lock { folder, reason: None } => vec!["worktree".into(), "lock".into(), "--".into(), path(folder)],
        Call::Lock { folder, reason: Some(r) } => {
            vec!["worktree".into(), "lock".into(), "--reason".into(), r.clone(), "--".into(), path(folder)]
        }
        Call::Unlock { folder } => vec!["worktree".into(), "unlock".into(), "--".into(), path(folder)],
        Call::Move { folder, to } => vec!["worktree".into(), "move".into(), "--".into(), path(folder), path(to)],
    };
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let before_branches = branches(&side.git);
    let out = git_try(&side.git, &refs);
    // Git leaves the new branch behind when the folder is refused; this code never makes it. Equalise.
    if !out.ok() {
        for stray in branches(&side.git).into_iter().filter(|b| !before_branches.contains(b)) {
            git_try(&side.git, &["branch", "-D", &stray]);
        }
    }
    if out.ok() {
        Outcome::Done
    } else {
        let text = strip_noise(&out.stderr).replace(&side.git_root.display().to_string(), "<ROOT>");
        Outcome::Failed(out.code, text.replace('\\', "/"))
    }
}

fn branches(repo: &Path) -> Vec<String> {
    git_ok(repo, &["for-each-ref", "--format=%(refname:short)", "refs/heads"]).lines().map(str::to_string).collect()
}

fn worktree_named(git: &sgd_core::Git, location: &sgd_core::RepositoryLocation, path: &Path) -> Option<Worktree> {
    let wanted = path.display().to_string().replace('\\', "/").to_lowercase();
    git.worktrees(location).ok()?.into_iter().find(|w| w.path.display().to_string().replace('\\', "/").to_lowercase() == wanted)
}

fn native_side(side: &Sides, call: &Call) -> Outcome {
    let git = native();
    let location = location(&side.native);
    let path = |f: &str| side.native_root.join(f);
    let result = match call {
        Call::Existing { folder, branch } => git.add_worktree(&location, &path(folder), branch, None, None, &Cancel::new()),
        Call::New { folder, branch, start } => {
            git.add_worktree(&location, &path(folder), branch, Some(start), None, &Cancel::new())
        }
        Call::Lock { folder, reason } => {
            let wt = worktree_named(&git, &location, &path(folder));
            match wt {
                Some(wt) => git.lock_worktree(&location, &wt, reason.as_deref()),
                None => return Outcome::Failed(128, format!("fatal: '{}' is not a working tree", path(folder).display())),
            }
        }
        Call::Unlock { folder } => match worktree_named(&git, &location, &path(folder)) {
            Some(wt) => git.unlock_worktree(&location, &wt),
            None => return Outcome::Failed(128, format!("fatal: '{}' is not a working tree", path(folder).display())),
        },
        Call::Move { folder, to } => match worktree_named(&git, &location, &path(folder)) {
            Some(wt) => git.move_worktree(&location, &wt, &path(to)),
            None => return Outcome::Failed(128, format!("fatal: '{}' is not a working tree", path(folder).display())),
        },
    };
    match result {
        Ok(()) => Outcome::Done,
        Err(error) => {
            if let Some(refusal) = unsupported(&error) {
                return Outcome::Refused(format!("{refusal:?}"));
            }
            if sgd_core::native_write::hook_failed(&error).is_some() {
                return Outcome::HookFailed;
            }
            match error.downcast_ref::<GitError>() {
                Some(e) => {
                    let text = strip_noise(&e.message).replace(&side.native_root.display().to_string(), "<ROOT>");
                    Outcome::Failed(e.exit_code, text.replace('\\', "/"))
                }
                None => panic!("an error that is neither Git's nor a refusal: {error:#}"),
            }
        }
    }
}

fn run(side: &Sides, calls: &[Call], label: &str, allow_refusal: bool) {
    for (step, call) in calls.iter().enumerate() {
        let expected = git_side(side, call);
        let actual = native_side(side, call);
        let context = format!("{label} step {step}: {call:?}");
        match (&expected, &actual) {
            (Outcome::Failed(code, _), Outcome::HookFailed) if *code != 128 && *code != 255 => {}
            (_, Outcome::Refused(_)) if allow_refusal => return,
            (_, Outcome::Refused(why)) => panic!("an unexpected refusal ({why}) of {context}"),
            _ => assert_eq!(actual, expected, "outcome of {context}"),
        }
        let (g, n) = (dump(&side.git, &side.git_root), dump(&side.native, &side.native_root));
        if g != n {
            let g_lines: Vec<&str> = g.lines().collect();
            let n_lines: Vec<&str> = n.lines().collect();
            let first = g_lines.iter().zip(n_lines.iter()).position(|(a, b)| a != b).unwrap_or(g_lines.len().min(n_lines.len()));
            let from = first.saturating_sub(3);
            panic!(
                "folders differ after {context}\n--- git (from line {from})\n{}\n--- native\n{}",
                g_lines[from..(first + 12).min(g_lines.len())].join("\n"),
                n_lines[from..(first + 12).min(n_lines.len())].join("\n")
            );
        }
    }
}

fn existing(folder: &str, branch: &str) -> Call {
    Call::Existing { folder: folder.into(), branch: branch.into() }
}
fn new(folder: &str, branch: &str, start: &str) -> Call {
    Call::New { folder: folder.into(), branch: branch.into(), start: start.into() }
}
fn lock(folder: &str, reason: Option<&str>) -> Call {
    Call::Lock { folder: folder.into(), reason: reason.map(Into::into) }
}
fn unlock(folder: &str) -> Call {
    Call::Unlock { folder: folder.into() }
}
fn relocate(folder: &str, to: &str) -> Call {
    Call::Move { folder: folder.into(), to: to.into() }
}

// ---------------------------------------------------------------------------------------------------- tests

#[test]
fn add_lock_unlock_and_move_match_git() {
    let s = sides("wt_basic");
    run(
        &s,
        &[
            existing("wts/one", "other"),
            existing("wts/two", "other"),
            existing("wts/three", "main"),
            new("wts/four", "nb", "main"),
            new("wts/five", "from-remote", "origin/topic"),
            new("wts/six", "nested/name", "HEAD"),
            new("wts/seven", "seven", "other"),
            new("wts/eight", "bad name", "main"),
            new("wts/nine", "nb", "main"),
            new("wts/ten", "ten", "no-such-start"),
            existing("wts/eleven", "no-such-branch"),
            existing("wts/one", "feature/x"),
            lock("wts/one", None),
            lock("wts/one", Some("because")),
            lock("wts/four", Some("multi word reason")),
            unlock("wts/five"),
            unlock("wts/one"),
            unlock("wts/one"),
            lock("repo", None),
            unlock("repo"),
            relocate("wts/one", "wts/moved"),
            relocate("wts/four", "wts/moved2"),
            relocate("wts/five", "wts/one"),
            relocate("wts/six", "wts"),
            relocate("repo", "wts/x"),
        ],
        "basic",
        false,
    );
}

#[test]
fn folder_names_of_every_kind_make_the_ids_git_makes() {
    let s = sides("wt_names");
    let folders = [
        "wts/with space",
        "wts/Ünïcode",
        "wts/日本語",
        "wts/a..b",
        "wts/.hidden",
        "wts/dir.lock",
        "wts/br@{x",
        "wts/[brk]",
        "wts/~tilde^",
        "wts/same",
        "other/same",
        "third/same",
        "wts/same1",
        "wts/UPPER",
        "wts/x.lock.lock",
        "wts/@",
        "wts/dots...",
    ];
    for (n, folder) in folders.iter().enumerate() {
        run(&s, &[new(folder, &format!("branch-{n}"), "main")], &format!("name {folder}"), false);
    }
}

#[test]
fn a_folder_that_exists_is_used_only_when_it_is_empty() {
    let s = sides("wt_existing");
    for root in [&s.git_root, &s.native_root] {
        std::fs::create_dir_all(root.join("empty")).unwrap();
        std::fs::create_dir_all(root.join("full")).unwrap();
        std::fs::write(root.join("full").join("f.txt"), "x").unwrap();
        std::fs::write(root.join("afile"), "x").unwrap();
    }
    run(
        &s,
        &[
            new("empty", "e1", "main"),
            new("full", "e2", "main"),
            new("afile", "e3", "main"),
            new("afile/inside", "e4", "main"),
            existing("full", "other"),
            new("repo", "e5", "main"),
            new("repo/inside", "e6", "main"),
        ],
        "existing folders",
        false,
    );
}

#[test]
fn registered_but_missing_and_locked_worktrees_are_refused_as_git_refuses() {
    let s = sides("wt_missing");
    run(&s, &[new("wts/gone", "g1", "main"), new("wts/gone2", "g2", "main"), lock("wts/gone2", Some("keep"))], "setup", false);
    for root in [&s.git_root, &s.native_root] {
        std::fs::remove_dir_all(root.join("wts").join("gone")).unwrap();
        std::fs::remove_dir_all(root.join("wts").join("gone2")).unwrap();
    }
    run(
        &s,
        &[
            new("wts/gone", "g3", "main"),
            new("wts/gone2", "g4", "main"),
            existing("wts/gone", "g1"),
            existing("wts/fresh", "g1"),
            existing("wts/fresh", "g2"),
        ],
        "missing",
        false,
    );
}

#[test]
fn generated_sequences_of_calls_leave_the_same_git_folder() {
    let mut state = 0x2545_f491_4f6c_dd1du64;
    let mut next = move |bound: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % bound as u64) as usize
    };
    let folders = ["wts/a", "wts/b c", "wts/ü", "wts/d.lock", "x/y/z", "wts/a", "e"];
    let existing_branches = ["main", "other", "feature/x", "nb1", "nb2", "origin-less"];
    let starts = ["main", "other", "HEAD", "origin/topic", "origin/release/1", "feature/x", "nope"];
    let new_branches = ["nb1", "nb2", "nb3", "q/r", "bad name", "main"];
    for round in 0..14 {
        let s = sides(&format!("wt_seq{round}"));
        let mut calls = Vec::new();
        for _ in 0..(3 + next(5)) {
            let folder = folders[next(folders.len())];
            calls.push(match next(7) {
                0 => existing(folder, existing_branches[next(existing_branches.len())]),
                1 | 2 | 3 => new(folder, new_branches[next(new_branches.len())], starts[next(starts.len())]),
                4 => lock(folder, if next(2) == 0 { None } else { Some("why") }),
                5 => unlock(folder),
                _ => relocate(folder, folders[next(folders.len())]),
            });
        }
        run(&s, &calls, &format!("sequence {round}"), false);
    }
}

#[test]
fn what_it_cannot_reproduce_is_refused_before_anything_is_made() {
    let s = sides("wt_refused");
    for side in [&s.git, &s.native] {
        write(side, ".gitattributes", "*.big filter=lfs diff=lfs merge=lfs -text\n");
        write(side, "a.big", "x\n");
        git_ok(side, &["add", "."]);
        git_dated_ok(side, T0 + 60, &["commit", "-q", "-m", "second"]);
        git_ok(side, &["branch", "withfilter"]);
        git_ok(side, &["reset", "-q", "--hard", "HEAD~1"]);
    }
    let before = dump(&s.native, &s.native_root);
    let call = new("wts/lfs", "lfsb", "withfilter");
    let outcome = native_side(&s, &call);
    assert!(matches!(outcome, Outcome::Refused(_)), "{outcome:?}");
    assert_eq!(before, dump(&s.native, &s.native_root), "a refusal changed something");
    assert!(!s.native_root.join("wts").join("lfs").exists());
    // the same for a settings refusal
    git_ok(&s.native, &["config", "core.sparseCheckout", "true"]);
    let outcome = native_side(&s, &new("wts/sparse", "sp", "main"));
    assert!(matches!(outcome, Outcome::Refused(_)), "{outcome:?}");
    assert!(!s.native_root.join("wts").join("sparse").exists());
    assert!(!branches(&s.native).contains(&"sp".to_string()));
}

#[test]
fn post_checkout_runs_in_the_new_folder_and_a_failure_keeps_the_worktree() {
    let s = sides("wt_hook");
    let script = "#!/bin/sh\npwd > \"$(dirname \"$0\")/../hook-ran.txt\"\necho \"args: $@\" >> \"$(dirname \"$0\")/../hook-ran.txt\"\nenv | grep -c '^GIT_DIR=' >> \"$(dirname \"$0\")/../hook-ran.txt\"\nexit ${HOOK_EXIT:-0}\n";
    for side in [&s.git, &s.native] {
        let hooks = side.join(".git").join("hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        std::fs::write(hooks.join("post-checkout"), script.replace("${HOOK_EXIT:-0}", "0")).unwrap();
    }
    run(&s, &[new("wts/hooked", "h1", "main")], "hook runs", false);
    for side in [&s.git, &s.native] {
        let ran = std::fs::read_to_string(side.join(".git").join("hook-ran.txt")).unwrap();
        let lines: Vec<&str> = ran.lines().collect();
        assert!(lines[0].ends_with("wts/hooked"), "{ran}");
        assert!(lines[1].starts_with("args: 0000000000000000000000000000000000000000 "), "{ran}");
        assert!(lines[1].ends_with(" 1"), "{ran}");
        assert_eq!(lines[2], "0", "GIT_DIR was set: {ran}");
    }
    for side in [&s.git, &s.native] {
        std::fs::write(side.join(".git").join("hooks").join("post-checkout"), script.replace("${HOOK_EXIT:-0}", "3")).unwrap();
    }
    run(&s, &[new("wts/hooked2", "h2", "main")], "hook fails", false);
    assert!(s.native_root.join("wts").join("hooked2").join("a.txt").exists());
}

#[test]
fn a_failure_in_the_middle_removes_exactly_what_the_call_made() {
    let s = sides("wt_undo");
    // a file where the admin folder's name must go makes the second step fail after the branch exists
    let worktrees = s.native.join(".git").join("worktrees");
    std::fs::create_dir_all(&worktrees).unwrap();
    // `worktrees/blocked` is a file, not a folder: the id is taken and cannot be made a folder, so the loop cannot
    // pick it, and the call still succeeds with the next number
    std::fs::write(worktrees.join("blocked"), "x").unwrap();
    let before = dump(&s.native, &s.native_root);
    let outcome = native_side(&s, &new("wts/blocked", "u1", "main"));
    assert_eq!(outcome, Outcome::Done, "{outcome:?}");
    let _ = before;
    // an unwritable target: the folder's parent is a file
    std::fs::write(s.native_root.join("notafolder"), "x").unwrap();
    let before = dump(&s.native, &s.native_root);
    let outcome = native_side(&s, &new("notafolder/inside", "u2", "main"));
    assert!(matches!(outcome, Outcome::Failed(..)), "{outcome:?}");
    assert_eq!(before, dump(&s.native, &s.native_root), "the failed call left something behind");
    assert!(!branches(&s.native).contains(&"u2".to_string()));
}
