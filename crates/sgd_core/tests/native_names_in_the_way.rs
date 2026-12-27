//! Two names that a disk takes for one, where a second remote or a pushed branch would get the place of another: `Origin` beside
//! `origin` has the same folder for what is fetched, and a branch `topic` that is pushed into a folder gets a file that answers for
//! the packed `Topic` too. Git 2.56.1 does both. Refused here. Runs on every disk, and prints what Git does beside it.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::*;
use std::path::{Path, PathBuf};
use support::*;

#[test]
fn where_capitals_do_not_count() {
    common::again_on_both_disks_that_ignore_capitals(&[]);
}

fn has_one_file() -> bool {
    let sb = Sandbox::new("in_the_way_probe");
    std::fs::write(sb.path("a"), "").unwrap();
    sb.path("A").exists()
}

fn repository(sb: &Sandbox, name: &str, format: &str) -> PathBuf {
    let dir = sb.path(name);
    std::fs::create_dir_all(&dir).unwrap();
    git_ok(&dir, &["init", "-q", "--initial-branch=main", &format!("--ref-format={format}")]);
    git_ok(&dir, &["config", "user.name", COMMITTER.0]);
    git_ok(&dir, &["config", "user.email", COMMITTER.1]);
    git_dated_ok(&dir, T0, &["commit", "-q", "--allow-empty", "-m", "one"]);
    dir
}

fn refs(dir: &Path) -> String {
    git_ok(dir, &["for-each-ref", "--format=%(refname) %(objectname)"])
}

fn save(git: &Git, dir: &Path, name: &str, url: &str, add: bool) -> Result<(), String> {
    let remote = Remote { name: name.into(), url: url.into(), account: String::new() };
    git.save_remote(&location(dir), &remote, add).map_err(|error| format!("{error:#}"))
}

#[test]
fn a_second_remote_that_would_share_the_folder_is_refused() {
    let one_file = has_one_file();
    let names = [("origin", "Origin"), ("work/server", "Work/server"), ("up", "\u{fc}p"), ("origin", "original")];
    for (first, second) in names {
        for (format, fetched) in [("files", false), ("files", true), ("reftable", false)] {
            let run = |is_ours: bool| {
                let sb = Sandbox::new("in_the_way_remote");
                let server = repository(&sb, "server", "files");
                let dir = repository(&sb, "repo", format);
                let url = server.to_str().unwrap();
                git_ok(&dir, &["remote", "add", first, url]);
                if fetched {
                    git_ok(&dir, &["fetch", "-q", first]);
                }
                let config = || std::fs::read_to_string(dir.join(".git/config")).unwrap();
                let (before, refs_before) = (config(), refs(&dir));
                let done = if is_ours {
                    save(&native_dated(T0 + 100), &dir, second, url, true)
                } else {
                    let out = git_dated_try(&dir, T0 + 100, &["remote", "add", second, url]);
                    if out.ok() { Ok(()) } else { Err(out.text()) }
                };
                let folders = std::fs::read_dir(dir.join(".git/refs/remotes")).map_or(0, Iterator::count);
                assert_eq!(folders, usize::from(fetched), "no folder is left by the question");
                assert_eq!(refs(&dir), refs_before);
                (done, config() == before)
            };
            let (ours, git) = (run(true), run(false));
            println!("REMOTE {second} beside {first}, {format}, fetched {fetched}\n  ours {ours:?}\n  Git  {git:?}");
            if format == "reftable" {
                // (not written yet, but not for the name: there each name is held for itself)
                let error = ours.0.unwrap_err();
                assert!(error.contains("reftable") && !error.contains("a folder of its own"), "{error}");
                assert!(ours.1 && git.0.is_ok());
            } else if one_file && first.eq_ignore_ascii_case(second) {
                let error = ours.0.unwrap_err();
                assert!(error.contains(&format!("'{first}'")) && error.contains("nothing was changed"), "{error}");
                assert!(ours.1, "nothing was written");
            } else {
                assert_eq!(ours, git, "{second} beside {first}, {format}");
                assert!(ours.0.is_ok());
            }
        }
    }
}

/// Where the pair is there already, both go on as they did.
#[test]
fn a_pair_that_is_there_stays_as_it_is() {
    let sb = Sandbox::new("in_the_way_pair");
    let server = repository(&sb, "server", "files");
    let dir = repository(&sb, "repo", "files");
    for name in ["origin", "Origin"] {
        git_ok(&dir, &["config", &format!("remote.{name}.url"), server.to_str().unwrap()]);
        git_ok(&dir, &["config", &format!("remote.{name}.fetch"), &format!("+refs/heads/*:refs/remotes/{name}/*")]);
    }
    let git = native_dated(T0 + 100);
    save(&git, &dir, "Origin", server.to_str().unwrap(), false).unwrap();
    git.fetch(&location(&dir), &Cancel::new(), None).unwrap();
    let error = save(&git, &dir, "origin", server.to_str().unwrap(), true).unwrap_err();
    assert!(error.contains("already exists"), "{error}");
}

#[test]
fn a_push_into_a_folder_makes_no_branch_in_the_place_of_a_packed_one() {
    let one_file = has_one_file();
    for (stored, pushed) in [("Topic", "topic"), ("D/x", "d/x"), ("Topic", "topical")] {
        for packed in [false, true] {
            let run = |is_ours: bool| {
                let sb = Sandbox::new("in_the_way_push");
                let from = repository(&sb, "from", "files");
                let to = sb.path("to.git");
                git_ok(&from, &["clone", "-q", "--bare", ".", to.to_str().unwrap()]);
                git_ok(&to, &["update-ref", &format!("refs/heads/{stored}"), "main"]);
                if packed {
                    git_ok(&to, &["pack-refs", "--all"]);
                }
                git_ok(&from, &["switch", "-q", "-c", pushed]);
                git_dated_ok(&from, T0 + 9, &["commit", "-q", "--allow-empty", "-m", "two"]);
                let new = git_ok(&from, &["rev-parse", "HEAD"]).trim().to_string();
                git_ok(&from, &["remote", "add", "origin", to.to_str().unwrap()]);
                let before = refs(&to);
                let done = if is_ours {
                    let done = native_dated(T0 + 100).push(&location(&from), pushed, Some("origin"), None);
                    done.map_err(|error| format!("{error:#}"))
                } else {
                    let out = git_dated_try(&from, T0 + 100, &["push", "-q", "origin", pushed]);
                    if out.ok() { Ok(()) } else { Err(out.text()) }
                };
                let arrived = git_try(&to, &["cat-file", "-e", &new]).ok();
                (done, refs(&to) == before, arrived)
            };
            let (ours, git) = (run(true), run(false));
            println!("PUSH {pushed} beside {stored}, packed {packed}\n  ours {ours:?}\n  Git  {git:?}");
            if one_file && stored.eq_ignore_ascii_case(pushed) {
                let error = ours.0.unwrap_err();
                assert!(ours.1, "{error}");
                if packed {
                    assert!(error.contains(&format!("'{stored}'")) && !ours.2, "{error}");
                }
            } else {
                assert_eq!((ours.0, ours.1, ours.2), (Ok(()), false, true), "{pushed} beside {stored}");
            }
        }
    }
}
