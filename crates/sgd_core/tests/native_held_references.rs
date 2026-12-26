//! Windows: another program holds `packed-refs` or a remote-tracking branch's file open and shares nothing (an editor, a virus
//! scanner). Held for a moment, a fetch waits and succeeds; held for good, it is refused, and nothing has changed.
#![cfg(windows)]

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::Cancel;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;
use support::*;

/// Opens the file without sharing it, and closes it after `time` on a thread of its own.
fn hold(file: &Path, time: Duration) -> std::thread::JoinHandle<()> {
    let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(file).unwrap();
    std::thread::spawn(move || {
        std::thread::sleep(time);
        drop(held);
    })
}

/// A clone whose references are packed, but `main` and `origin/main`, which have files of their own; the server is ahead.
fn behind(sandbox: &Sandbox) -> PathBuf {
    let (server, clone) = (sandbox.path("server"), sandbox.path("clone"));
    std::fs::create_dir_all(&server).unwrap();
    git_ok(&server, &["init", "-q", "--initial-branch=main"]);
    write(&server, "f", "one\n");
    git_ok(&server, &["add", "f"]);
    git_dated_ok(&server, T0, &["commit", "-q", "-m", "one"]);
    git_ok(server.parent().unwrap(), &["clone", "-q", "server", "clone"]);
    git_ok(&clone, &["pack-refs", "--all"]);
    write(&server, "f", "two\n");
    git_dated_ok(&server, T0 + 60, &["commit", "-q", "-a", "-m", "two"]);
    let id = git_ok(&clone, &["rev-parse", "HEAD"]);
    for name in ["refs/heads/main", "refs/remotes/origin/main"] {
        let file = clone.join(".git").join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, &id).unwrap();
    }
    clone
}

fn references(d: &Path) -> String {
    git_ok(d, &["for-each-ref", "--format=%(refname) %(objectname)"])
}

#[test]
fn a_fetch_waits_for_a_file_held_for_a_moment_and_is_refused_when_it_stays_held() {
    for name in ["packed-refs", "refs/remotes/origin/main"] {
        for (time, works) in [(Duration::from_millis(30), true), (Duration::from_secs(8), false)] {
            let sandbox = Sandbox::new("held_fetch");
            let clone = behind(&sandbox);
            let before = references(&clone);
            let (git, at) = (native(), location(&clone));
            let holder = hold(&clone.join(".git").join(name), time);
            let answer = git.fetch(&at, &Cancel::new(), None).map_err(|error| format!("{error:#}"));
            holder.join().unwrap();
            assert_eq!(answer.is_ok(), works, "{name}, {time:?}: {answer:?}");
            assert_eq!(references(&clone) == before, !works, "{name}, {time:?}");
            assert_eq!(lock_files(&clone), Vec::<String>::new(), "{name}, {time:?}");
        }
    }
}
