//! A disk that finds one file under two spellings, of which Git knows only one: the tracked file is listed as a new one. A
//! stash with the new files keeps such a file, or it is refused and nothing is changed. The disk itself decides which
//! spellings are one, so this runs on macOS and Windows (`native_walk_tests` has the same with a folder that is made to list
//! its names so).
#![cfg(any(windows, target_os = "macos"))]

mod common;

use common::{Sandbox, run, run_input};
use sgd_core::Cancel;
use std::path::Path;

/// (in the index, on the disk): a capital with an accent, the other way round, an accent in pieces, and two that only some
/// disks take for one (the sign of kelvin, a sharp s).
const NAMES: [(&str, &str); 5] = [
    ("\u{c9}.txt", "\u{e9}.txt"),
    ("\u{e9}.txt", "\u{c9}.txt"),
    ("\u{e9}.txt", "e\u{301}.txt"),
    ("\u{212a}.txt", "k.txt"),
    ("\u{df}.txt", "ss.txt"),
];

fn files(folder: &Path, relative: &str, found: &mut Vec<(String, String)>) {
    for entry in std::fs::read_dir(folder.join(relative)).unwrap().map(|entry| entry.unwrap()) {
        let name = entry.file_name().into_string().unwrap();
        let path = if relative.is_empty() { name } else { format!("{relative}/{name}") };
        if entry.file_type().unwrap().is_dir() {
            if path != ".git" {
                files(folder, &path, found);
            }
        } else {
            let content = std::fs::read_to_string(entry.path()).unwrap();
            found.push((path, content));
        }
    }
    found.sort();
}

#[test]
fn a_stash_with_new_files_keeps_the_tracked_file() {
    common::prepare();
    let bench = Sandbox::new("new_is_tracked");
    let engine = common::native(Vec::new());
    let mut failed = Vec::new();
    let mut compared = 0;
    for (number, (tracked, on_disk)) in NAMES.into_iter().enumerate() {
        bench.write(&bench.root, &format!("probe-{number}/{on_disk}"), "x");
        if !bench.root.join(format!("probe-{number}/{tracked}")).exists() {
            eprintln!("EVIDENCE|{tracked:?} and {on_disk:?} are two files here");
            assert_ne!(number, 0, "this disk tells the capitals of a letter with an accent apart");
            continue;
        }
        for (what, content) in [("unchanged", "one\n"), ("edited", "longer\n")] {
            let repo = bench.init(&format!("{number}-{what}"));
            let blob = run_input(&repo, "one\n", &["hash-object", "-w", "--stdin"]);
            for path in [tracked.to_string(), format!("docs/{tracked}")] {
                let entry = format!("100644,{},{path}", blob.trim());
                let exact = ["-c", "core.ignorecase=false", "-c", "core.precomposeunicode=false"];
                run(&repo, &[&exact[..], &["update-index", "--add", "--cacheinfo", &entry]].concat());
            }
            run(&repo, &["commit", "--quiet", "-m", "one"]);
            for path in [on_disk.to_string(), format!("docs/{on_disk}")] {
                bench.write(&repo, &path, content);
            }
            bench.write(&repo, "docs/new.txt", "new\n");
            let state = || {
                let mut found = Vec::new();
                files(&repo, "", &mut found);
                found
            };
            let before = state();
            let location = engine.open(&repo).unwrap();
            let answer = engine.stash(&location, None, true, &Cancel::new());
            let after = state();
            let told = answer.as_ref().map(|stash| stash.created).map_err(|error| format!("{error:#}"));
            eprintln!("EVIDENCE|{tracked:?} on the disk as {on_disk:?}, {what}|{told:?}|{after:?}");
            compared += 1;
            let is_right = if answer.is_err() {
                after == before && run(&repo, &["stash", "list"]).is_empty()
            } else {
                // HEAD's files are there, and what was edited comes back with the stash
                let there = |path: &str| std::fs::read_to_string(repo.join(path)).ok().as_deref() == Some("one\n");
                there(tracked) && there(&format!("docs/{tracked}")) && {
                    let stash = engine.stashes(&location).unwrap().remove(0);
                    let applied = engine.apply_stash(&location, &stash, false, &Cancel::new());
                    let mut texts =
                        [before.clone(), state()].map(|files| files.into_iter().map(|file| file.1).collect::<Vec<_>>());
                    texts.iter_mut().for_each(|texts| texts.sort());
                    applied.is_err() || texts[0] == texts[1]
                }
            };
            if !is_right {
                failed.push(format!(
                    "{tracked:?} on the disk as {on_disk:?}, {what}: {told:?}\nbefore {before:?}\nafter  {after:?}"
                ));
            }
        }
    }
    assert!(compared >= 2 && failed.is_empty(), "{compared} cases\n{}", failed.join("\n\n"));
}
