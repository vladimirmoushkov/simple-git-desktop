//! `remove_untracked`: the removal of ignored and untracked paths below a working folder never follows a link, never
//! leaves the working folder, tells what stays, and counts only what is gone.

use super::support::*;
use sgd_core::native_write::{remove_untracked, set_failpoint};
use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

fn link_folder(link: &Path, target: &Path) {
    #[cfg(windows)]
    {
        // cmd wants backslashes
        let plain = |path: &Path| PathBuf::from(path.to_string_lossy().replace('/', "\\"));
        let status = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(plain(link))
            .arg(plain(target))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "mklink /J");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).unwrap();
    }
}

fn put(root: &Path, name: &str, text: &str) {
    let path = root.join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn paths(list: &[&str]) -> Vec<String> {
    list.iter().map(|p| p.to_string()).collect()
}

/// A working folder and an outside folder, each with files whose names are the same as those inside.
struct Place {
    _sandbox: Sandbox,
    work: PathBuf,
    outside: PathBuf,
}

fn place(name: &str) -> Place {
    let sandbox = Sandbox::new(name);
    let work = sandbox.path("work");
    let outside = sandbox.path("outside");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    put(&work, "keep.txt", "kept\n");
    Place { _sandbox: sandbox, work, outside }
}

#[test]
fn files_folders_and_missing_paths_are_removed_and_counted() {
    let p = place("g2fix8_plain");
    put(&p.work, "logs/x.log", "x");
    put(&p.work, "build/a/b/c.o", "c");
    put(&p.work, "build/a/d.o", "d");
    let given = paths(&["logs/x.log", "build", "never/was/here"]);
    let out = remove_untracked(&p.work, &given);
    assert_eq!(out.removed, given);
    assert!(out.notices.is_empty(), "{:?}", out.notices);
    assert!(!p.work.join("build").exists() && !p.work.join("logs/x.log").exists());
    assert!(p.work.join("logs").is_dir(), "only the named path goes");
    assert!(p.work.join("keep.txt").exists());
}

#[test]
fn a_link_is_removed_as_a_link_and_its_target_stays() {
    let p = place("g2fix8_links");
    put(&p.outside, "x.log", "outside");
    link_folder(&p.work.join("shortcut"), &p.outside);
    put(&p.work, "build/real.o", "o");
    link_folder(&p.work.join("build/inner"), &p.outside);
    let out = remove_untracked(&p.work, &paths(&["shortcut", "build"]));
    assert_eq!(out.removed, paths(&["shortcut", "build"]), "{:?}", out.notices);
    assert!(!p.work.join("shortcut").exists() && !p.work.join("build").exists());
    assert_eq!(std::fs::read_to_string(p.outside.join("x.log")).unwrap(), "outside", "the target was not touched");
}

/// Swaps `work/<folder>` for a junction to `outside/<folder>` (the real one is moved to `<folder>.away`), the way
/// another program could between two steps.
/// Answers whether the swap happened: Windows refuses to move a folder that the removal holds open (it, or any folder
/// below it), and then the removal goes on undisturbed.
fn swap_for_junction(work: &Path, outside: &Path, folder: &str) -> bool {
    let real = work.join(folder);
    let away = work.join(format!("{folder}.away"));
    if std::fs::rename(&real, &away).is_err() {
        return false;
    }
    link_folder(&real, &outside.join(folder));
    true
}

/// A folder swapped for a junction at any step, at any level above the file: nothing outside is deleted, and the path
/// is not reported as removed.
#[test]
fn a_junction_swapped_in_at_each_step_deletes_nothing_outside() {
    // (path asked, file made below it, step that swaps, folder swapped)
    let cases = [
        ("logs/x.log", "logs/x.log", "remove-untracked:logs/x.log", "logs"),
        ("logs/x.log", "logs/x.log", "remove-untracked:entry:logs/x.log", "logs"),
        ("build", "build/deep/x.o", "remove-untracked:entry:build/deep/x.o", "build/deep"),
        ("build", "build/deep/x.o", "remove-untracked:entry:build/deep", "build/deep"),
        ("a/b/c/x.log", "a/b/c/x.log", "remove-untracked:entry:a/b/c/x.log", "a"),
        ("a/b/c/x.log", "a/b/c/x.log", "remove-untracked:entry:a/b/c/x.log", "a/b"),
    ];
    for (given, file, step, swapped) in cases {
        let p = place("g2fix8_swap");
        // the same names outside, so a followed junction would find files to delete
        for folder in [&p.work, &p.outside] {
            put(folder, file, "data");
            put(folder, &file.replace("x.", "y."), "data");
        }
        let (work, outside) = (p.work.clone(), p.outside.clone());
        let swapped_once = Arc::new(Mutex::new(false));
        let reached = Arc::new(Mutex::new(false));
        let (done, seen) = (swapped_once.clone(), reached.clone());
        set_failpoint(Some(Box::new(move |name| {
            let mut done = done.lock().unwrap();
            if name == step && !*seen.lock().unwrap() {
                *seen.lock().unwrap() = true;
                *done = swap_for_junction(&work, &outside, swapped);
            }
            None
        })));
        let out = remove_untracked(&p.work, &paths(&[given]));
        set_failpoint(None);
        assert!(*reached.lock().unwrap(), "{step} was reached");
        let swapped_for_real = *swapped_once.lock().unwrap();
        let outside_files: Vec<_> = ["x.", "y."].iter().map(|stem| p.outside.join(file.replace("x.", stem))).collect();
        for outside_file in outside_files {
            assert!(
                outside_file.exists(),
                "{given} / {step} / {swapped}: {outside_file:?} was deleted through the junction"
            );
        }
        if swapped_for_real {
            assert!(!out.removed.contains(&given.to_string()), "{given} / {step}: reported removed: {out:?}");
            assert!(!out.notices.is_empty(), "{given} / {step}: nothing was said");
        } else {
            // the swap was refused (the folder is held open by the removal): it went on and finished
            assert!(out.removed.contains(&given.to_string()), "{given} / {step}: refused swap, not removed: {out:?}");
            assert!(!p.work.join(given).exists(), "{given} / {step}: still there");
        }
    }
}

/// A folder swapped for a junction right before it is looked at is a link by then: it is removed as a link, and what it
/// led to stays.
#[test]
fn a_folder_swapped_just_before_its_turn_is_removed_as_a_link() {
    let p = place("g2fix8_swap_turn");
    for folder in [&p.work, &p.outside] {
        put(folder, "build/deep/x.o", "data");
    }
    let (work, outside) = (p.work.clone(), p.outside.clone());
    set_failpoint(Some(Box::new(move |name| {
        if name == "remove-untracked:entry:build/deep" {
            assert!(swap_for_junction(&work, &outside, "build/deep"), "the folder is not held before its turn");
        }
        None
    })));
    let out = remove_untracked(&p.work, &paths(&["build"]));
    set_failpoint(None);
    assert!(p.outside.join("build/deep/x.o").exists(), "the outside file stays");
    assert!(!p.work.join("build/deep").exists(), "the junction itself is gone");
    // the real folder was moved away beside it, which the removal had not been asked about: `build` stays
    assert!(out.removed.is_empty(), "{out:?}");
}

#[cfg(windows)]
#[test]
fn a_held_file_is_a_notice_and_never_counted_as_removed() {
    use std::os::windows::fs::OpenOptionsExt;
    let p = place("g2fix8_held");
    put(&p.work, "logs/held.log", "held");
    put(&p.work, "logs/free.log", "free");
    let _holding = std::fs::OpenOptions::new().read(true).share_mode(3).open(p.work.join("logs/held.log")).unwrap();
    let out = remove_untracked(&p.work, &paths(&["logs", "logs/free.log"]));
    assert!(out.removed.contains(&"logs/free.log".to_string()), "{out:?}");
    assert!(!out.removed.contains(&"logs".to_string()), "{out:?}");
    assert!(
        out.notices.iter().any(|n| n.contains("logs/held.log") && n.contains("another program holds it open")),
        "{:?}",
        out.notices
    );
    assert!(p.work.join("logs/held.log").exists());
    assert!(!p.work.join("logs/free.log").exists());
}

#[test]
fn a_read_only_file_is_removed() {
    let p = place("g2fix8_readonly");
    put(&p.work, "cache/ro.bin", "x");
    let file = p.work.join("cache/ro.bin");
    let mut permissions = std::fs::metadata(&file).unwrap().permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&file, permissions).unwrap();
    let out = remove_untracked(&p.work, &paths(&["cache"]));
    assert_eq!(out.removed, paths(&["cache"]), "{:?}", out.notices);
    assert!(!p.work.join("cache").exists());
}

#[test]
fn a_path_longer_than_the_old_limit_is_removed() {
    let p = place("g2fix8_long");
    let part = "d".repeat(40);
    let deep: Vec<&str> = std::iter::repeat_n(part.as_str(), 10).collect();
    let rel = format!("{}/leaf.txt", deep.join("/"));
    put(&p.work, &rel, "x");
    let top = deep[0].to_string();
    assert!(p.work.join(&rel).to_string_lossy().len() > 400);
    let out = remove_untracked(&p.work, std::slice::from_ref(&top));
    assert_eq!(out.removed, vec![top], "{:?}", out.notices);
    assert!(!p.work.join(&part).exists());
}

/// A panic in the middle of a path leaves it counted as not removed, and the next path is still handled.
#[test]
fn a_panic_is_never_a_removal() {
    let p = place("g2fix8_panic");
    put(&p.work, "one/a.txt", "a");
    put(&p.work, "two/b.txt", "b");
    set_failpoint(Some(Box::new(|name| if name == "remove-untracked:entry:one/a.txt" { Some(true) } else { None })));
    let out = remove_untracked(&p.work, &paths(&["one", "two"]));
    set_failpoint(None);
    assert_eq!(out.removed, paths(&["two"]), "{out:?}");
    assert!(out.notices.iter().any(|n| n.starts_with("one ")), "{:?}", out.notices);
    assert!(p.work.join("one/a.txt").exists());
}

/// A failed step is a notice for its path, not a removal.
#[test]
fn a_failed_step_leaves_the_path_and_says_so() {
    let p = place("g2fix8_failed");
    put(&p.work, "one/a.txt", "a");
    set_failpoint(Some(Box::new(|name| if name == "remove-untracked:entry:one/a.txt" { Some(false) } else { None })));
    let out = remove_untracked(&p.work, &paths(&["one"]));
    set_failpoint(None);
    assert!(out.removed.is_empty(), "{out:?}");
    assert!(out.notices.iter().any(|n| n.contains("one/a.txt")), "{:?}", out.notices);
    assert!(p.work.join("one/a.txt").exists());
}

#[test]
fn names_outside_the_working_folder_and_gits_own_are_refused() {
    let p = place("g2fix8_names");
    put(&p.outside, "x.txt", "outside");
    put(&p.work, ".git/config", "c");
    let given = paths(&["../outside/x.txt", ".git", ".GIT/config", "a/../../outside/x.txt", "/x", ""]);
    let out = remove_untracked(&p.work, &given);
    assert!(out.removed.is_empty(), "{out:?}");
    assert_eq!(out.notices.len(), given.len(), "{:?}", out.notices);
    assert!(p.outside.join("x.txt").exists() && p.work.join(".git/config").exists());
}

#[test]
fn a_folder_with_many_problems_gives_a_few_sentences_and_a_count() {
    let p = place("g2fix8_many");
    for i in 0..30 {
        put(&p.work, &format!("heap/f{i}.txt"), "x");
    }
    set_failpoint(Some(Box::new(
        |name| if name.starts_with("remove-untracked:entry:heap/f") { Some(false) } else { None },
    )));
    let out = remove_untracked(&p.work, &paths(&["heap"]));
    set_failpoint(None);
    assert!(out.removed.is_empty());
    assert_eq!(out.notices.len(), 9, "{:?}", out.notices);
    assert_eq!(out.notices.last().unwrap(), "and 22 more that could not be removed");
}

/// `a/01/02/...`, `depth` folders deep, with one file in each.
fn deep(root: &Path, depth: usize) -> Vec<String> {
    // (made from the bottom up: a path as long as this one is refused by the system)
    let _ = std::fs::remove_dir_all(root.join("next"));
    std::fs::create_dir_all(root).unwrap();
    let mut names = vec!["a".to_string()];
    for level in (0..depth).rev() {
        let (inner, outer) = (root.join("next"), root.join("made"));
        std::fs::create_dir(&outer).unwrap();
        std::fs::write(outer.join("x.txt"), "data").unwrap();
        if inner.exists() {
            std::fs::rename(&inner, outer.join(format!("{:02}", (level + 1) % 100))).unwrap();
        }
        std::fs::rename(&outer, &inner).unwrap();
    }
    std::fs::rename(root.join("next"), root.join("a")).unwrap();
    for level in 1..depth {
        names.push(format!("{}/{:02}", names.last().unwrap(), level % 100));
    }
    names
}

/// A folder in the middle of the way is exchanged, for a link or for another folder with the same names, in front of each
/// delete below it: nothing outside goes, and nothing that was put in the folder's place. (Windows refuses to move a folder
/// that the removal holds; then it goes on undisturbed.)
#[test]
fn a_folder_exchanged_in_the_middle_leads_no_delete_elsewhere() {
    const DEPTH: usize = 40;
    let count = |folder: &Path| -> usize {
        let mut ways = vec![folder.to_path_buf()];
        let mut files = 0;
        while let Some(way) = ways.pop() {
            for entry in std::fs::read_dir(way).unwrap() {
                let entry = entry.unwrap();
                if entry.file_type().unwrap().is_dir() { ways.push(entry.path()) } else { files += 1 }
            }
        }
        files
    };
    for by_link in [true, false] {
        for (changed, at) in [(1, 1), (1, 39), (10, 12), (15, 39), (17, 18), (17, 39), (30, 31), (30, 39), (39, 39)] {
            let what = format!("by a link: {by_link}, level {changed} in front of the file at {at}");
            let p = place("g2fix8_middle");
            let names = deep(&p.work, DEPTH);
            deep(&p.outside, DEPTH);
            let (work, outside) = (p.work.clone(), p.outside.clone());
            let (real, step) = (names[changed].clone(), format!("remove-untracked:entry:{}/x.txt", names[at]));
            let left = Arc::new(Mutex::new(None));
            let told = left.clone();
            set_failpoint(Some(Box::new(move |name| {
                if name == step && told.lock().unwrap().is_none() {
                    let moved = std::fs::rename(work.join(&real), work.join("away"));
                    if cfg!(windows) && moved.is_err() {
                        *told.lock().unwrap() = Some(None);
                        return None;
                    }
                    moved.unwrap();
                    if by_link {
                        link_folder(&work.join(&real), &outside.join(&real));
                    } else {
                        std::fs::rename(outside.join(&real), work.join(&real)).unwrap();
                    }
                    *told.lock().unwrap() = Some(Some(count(&work.join("away"))));
                }
                None
            })));
            let out = remove_untracked(&p.work, &paths(&["a"]));
            set_failpoint(None);
            let Some(left) = left.lock().unwrap().expect(&what) else {
                assert_eq!(out.removed, ["a"], "{what}: {:?}", out.notices);
                assert_eq!(count(&p.outside), DEPTH, "{what}: nothing outside goes");
                continue;
            };
            assert_eq!(count(&p.work.join("away")), left, "{what}: what was moved away is left alone from then on");
            let theirs = if by_link { p.outside.join(&names[changed]) } else { p.work.join(&names[changed]) };
            assert_eq!(count(&theirs), DEPTH - changed, "{what}: what is in its place now stays");
            assert!(out.removed.is_empty(), "{what}: {out:?}");
            let told = &out.notices[0];
            assert!(told.starts_with(&names[at]) && told.contains("was left as it is"), "{what}: {told}");
            if cfg!(unix) {
                assert!(told.contains(&format!("the folder {} above it", names[changed])), "{what}: {told}");
            }
        }
    }
}

/// A thousand folders in each other are removed, and only a few of them are open at the same time.
#[cfg(target_os = "linux")]
#[test]
fn a_thousand_folders_in_each_other_are_removed_with_few_open() {
    let p = place("g2fix8_thousand");
    let names = deep(&p.work, 1_000);
    let open = || {
        std::fs::read_dir("/proc/self/fd")
            .unwrap()
            .filter(|entry| {
                let target = std::fs::read_link(entry.as_ref().unwrap().path());
                target.is_ok_and(|target| target.to_string_lossy().contains("g2fix8_thousand"))
            })
            .count()
    };
    let most = Arc::new(Mutex::new((0, 0)));
    let seen = most.clone();
    set_failpoint(Some(Box::new(move |name| {
        if name.starts_with("remove-untracked:entry:") {
            let mut seen = seen.lock().unwrap();
            *seen = (seen.0.max(open()), seen.1 + 1);
        }
        None
    })));
    let out = remove_untracked(&p.work, &paths(&["a"]));
    set_failpoint(None);
    assert_eq!(out.removed, ["a"], "{:?}", out.notices);
    assert!(!p.work.join("a").exists() && p.work.join("keep.txt").exists());
    let (open, steps) = *most.lock().unwrap();
    assert_eq!(steps, names.len() * 2, "each folder and each file");
    assert!((1..=20).contains(&open), "{open} folders were open at the same time");
}

/// A folder can be so deep that the system takes no path to its end. What has a path goes, and the first entry without one is
/// named; the stack has no part in it (Git stops there too: "File name too long").
#[cfg(unix)]
#[test]
fn a_folder_too_deep_for_a_path_is_named_and_left() {
    let p = place("g2fix8_too_deep");
    let name = "n".repeat(200);
    let bytes = |levels: usize| p.work.as_os_str().len() + levels * (name.len() + 1);
    // the last level that has a path with its file `f`, and three more
    let last = (1..).find(|&levels| bytes(levels + 1) >= libc::PATH_MAX as usize).unwrap();
    // made from the bottom up, by short paths
    let (chain, next) = (p.outside.join("chain"), p.outside.join("next"));
    std::fs::create_dir(&chain).unwrap();
    std::fs::write(chain.join("f"), "deepest").unwrap();
    for _ in 1..last + 3 {
        std::fs::create_dir(&next).unwrap();
        std::fs::rename(&chain, next.join(&name)).unwrap();
        std::fs::write(next.join("f"), "x").unwrap();
        std::fs::rename(&next, &chain).unwrap();
    }
    std::fs::rename(&chain, p.work.join(&name)).unwrap();
    let work = p.work.clone();
    let given = paths(&[&name]);
    // (a small stack: a level that took some of it would show with the many short names a path can have)
    let small = std::thread::Builder::new().stack_size(256 * 1024);
    let out = small.spawn(move || remove_untracked(&work, &given)).unwrap().join().unwrap();
    assert!(out.removed.is_empty());
    let told = out.notices.join("\n");
    let too_deep =
        format!("{} was left as it is (it could not be looked at: ", vec![name.as_str(); last + 1].join("/"));
    assert!(told.contains(&too_deep), "{} levels: {told}", last + 1);
    // the files above are gone, the folders are there with what is below them
    let deepest = p.work.join(vec![name.as_str(); last].join("/"));
    assert!(!deepest.join("f").exists() && deepest.is_dir());
    std::fs::rename(&deepest, p.work.join("rest")).unwrap();
    assert!(p.work.join("rest").join(&name).join(&name).join(&name).join("f").exists());
}

/// Between the listing of a folder and the delete an entry becomes something else: it goes as what it is then, a link as a link,
/// and nothing outside goes.
#[test]
fn an_entry_that_becomes_something_else_after_the_listing_goes_as_what_it_is() {
    type Exchange = fn(&Path, &Path);
    let cases: [(&str, Exchange); 5] = [
        ("a file becomes a folder", |entry, _| {
            std::fs::remove_file(entry).unwrap();
            put(entry, "inner/k.txt", "in");
        }),
        ("a folder becomes a file", |entry, _| {
            let _ = std::fs::remove_dir_all(entry).or_else(|_| std::fs::remove_file(entry));
            std::fs::write(entry, "file").unwrap();
        }),
        ("a file becomes a link to a folder outside", |entry, outside| {
            let _ = std::fs::remove_dir_all(entry).or_else(|_| std::fs::remove_file(entry));
            link_folder(entry, outside);
        }),
        ("an entry goes", |entry, _| {
            let _ = std::fs::remove_dir_all(entry).or_else(|_| std::fs::remove_file(entry));
        }),
        ("a folder gets a new file", |entry, _| {
            if entry.is_dir() {
                put(entry, "late.txt", "late");
            }
        }),
    ];
    for (what, exchange) in cases {
        for entry in ["f1.txt", "sub"] {
            if what.starts_with("a file becomes a folder") && entry == "sub" {
                continue;
            }
            let p = place("g2fix8_becomes");
            for name in ["build/f0.txt", "build/f1.txt", "build/f2.txt", "build/sub/x.txt"] {
                put(&p.work, name, "data");
            }
            put(&p.outside, "x.txt", "outside");
            put(&p.outside, "f1.txt", "outside");
            let (at, outside, step) =
                (p.work.join("build").join(entry), p.outside.clone(), format!("remove-untracked:entry:build/{entry}"));
            let reached = Arc::new(Mutex::new(false));
            let seen = reached.clone();
            set_failpoint(Some(Box::new(move |name| {
                if name == step {
                    exchange(&at, &outside);
                    *seen.lock().unwrap() = true;
                }
                None
            })));
            let out = remove_untracked(&p.work, &paths(&["build"]));
            set_failpoint(None);
            assert!(*reached.lock().unwrap(), "{what}, {entry}");
            assert_eq!(out.removed, ["build"], "{what}, {entry}: {:?}", out.notices);
            assert!(!p.work.join("build").exists() && p.work.join("keep.txt").exists(), "{what}, {entry}");
            for name in ["x.txt", "f1.txt"] {
                assert_eq!(
                    std::fs::read_to_string(p.outside.join(name)).unwrap(),
                    "outside",
                    "{what}, {entry}: {name}"
                );
            }
        }
    }
}
