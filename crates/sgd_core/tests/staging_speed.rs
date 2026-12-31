//! How long it takes to stage a list of changed files, 100, 1,000 and 10,000 of 10,000, and as many new files; and the same in
//! a repository of 1,000 files.
//!
//! `git add --pathspec-from-file=-` against `Git::stage_cancellable`. Each is measured twice: with files that were read a moment
//! before (`warm`), and with files that no program has read since they were written, which are taken out of the system's memory
//! too where that can be asked for (`unread`; Windows only, elsewhere they are left out).
//!
//! Timed: the one Git process against the one engine call. Not timed: writing the files, reading the engine's status, comparing
//! the two indexes. See `cells_speed/mod.rs` for the pairs and the variables; `SGD_SPEED_CHANGED` replaces the numbers of
//! files that are staged by one.
//!
//! Run with `cargo test --test staging_speed -- --ignored --nocapture`. Result lines: `EVIDENCE|speed stage-files|...`.

#[path = "cells_speed/mod.rs"]
mod cells;
#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use cells::*;
use sgd_core::{Cancel, Change, Git, RepositoryLocation};
use std::path::Path;
use std::time::{Duration, Instant};
use support::*;

struct Stage {
    twins: Twins,
    changed: usize,
    are_new: bool,
    is_unread: bool,
    names: String,
    engine: Option<(Git, RepositoryLocation, Vec<Change>)>,
}

fn name_of(file: usize, are_new: bool) -> String {
    if are_new { format!("new{:03}/file{file:05}.txt", file / 100) } else { path_of(file) }
}

/// Some kilobytes: Windows keeps the content of a file below 1 KB beside its name.
fn content(file: usize, pair: usize) -> String {
    text_of(file, pair + 1_000).repeat(8)
}

/// The next read of `path` comes from the disk: to open a file past the system's memory puts its pages there out.
#[cfg(windows)]
fn forget(path: &Path) {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_NO_BUFFERING: u32 = 0x2000_0000;
    let file = std::fs::File::options().read(true).write(true).open(path).unwrap();
    file.sync_all().unwrap();
    drop(file);
    drop(std::fs::File::options().read(true).custom_flags(FILE_FLAG_NO_BUFFERING).open(path).unwrap());
}

#[cfg(not(windows))]
fn forget(_: &Path) {}

impl Stage {
    fn write(&self, dir: &Path, pair: usize) {
        for file in 0..self.changed {
            let path = dir.join(name_of(file, self.are_new));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content(file, pair)).unwrap();
        }
    }
}

impl Case for Stage {
    fn prepare(&mut self, pair: usize) {
        self.twins.both(|dir| {
            git_ok(dir, &["reset", "-q", "--hard"]);
            self.write(dir, pair);
        });
        let git = native_dated(T0 + 10_000);
        let location = location(&self.twins.ours);
        let files = git.status(&location).expect("status").changes;
        assert_eq!(files.len(), self.changed);
        if self.is_unread {
            // (written again: the status above may have read them)
            self.twins.both(|dir| {
                self.write(dir, pair + 1);
                (0..self.changed).for_each(|file| forget(&dir.join(name_of(file, self.are_new))));
            });
        } else {
            self.twins.both(|dir| {
                for file in 0..self.changed {
                    std::fs::read(dir.join(name_of(file, self.are_new))).unwrap();
                }
            });
        }
        self.engine = Some((git, location, files));
    }

    fn git(&mut self, _pair: usize) {
        git_op(&self.twins.git, T0 + 10_000, &["add", "--pathspec-from-file=-"], Some(self.names.as_bytes()));
    }

    fn ours(&mut self, _pair: usize) {
        let (git, location, files) = self.engine.as_ref().expect("an engine");
        git.stage_cancellable(location, files, &Cancel::new()).expect("stage");
    }

    fn check(&mut self, _pair: usize) {
        for args in [["ls-files", "--stage"], ["status", "--porcelain"]] {
            assert!(git_ok(&self.twins.git, &args) == git_ok(&self.twins.ours, &args), "git {args:?} differs");
        }
    }

    fn finish(&mut self) {
        self.twins.fsck();
    }
}

/// Whether `forget` does what it says: the time of reading files that were written, again, and after it.
fn say_what_forgetting_does() {
    let sb = Sandbox::new("cell_forget");
    let paths: Vec<_> = (0..500).map(|file| sb.path(&format!("f{file}"))).collect();
    paths.iter().for_each(|path| std::fs::write(path, content(1, 1)).unwrap());
    let read = || -> Duration {
        let started = Instant::now();
        paths.iter().for_each(|path| drop(std::fs::read(path).unwrap()));
        started.elapsed()
    };
    let (first, again) = (read(), read());
    paths.iter().for_each(|path| forget(path));
    evidence("speed reading 500 files", format!("first {:?}, again {again:?}, after forgetting {:?}", first, read()));
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn staging_files_against_git() {
    say_what_forgetting_does();
    let mut rows = sizes(&[(1_000, 100), (1_000, 1_000), (10_000, 100), (10_000, 1_000), (10_000, 10_000)]);
    rows.iter_mut().for_each(|(files, changed)| *changed = env_usize("SGD_SPEED_CHANGED", *changed).min(*files));
    rows.dedup();
    let mut ratios = Vec::new();
    for (files, changed) in rows {
        for (are_new, is_unread) in [(false, false), (true, false), (false, true), (true, true)] {
            if is_unread && !cfg!(windows) {
                continue;
            }
            let names = (0..changed).map(|file| name_of(file, are_new) + "\n").collect();
            let twins = Twins::repository("cell_staging", files, 0);
            let mut stage = Stage { twins, changed, are_new, is_unread, names, engine: None };
            let what = if are_new { "new" } else { "changed" };
            let read = if is_unread { "unread" } else { "warm" };
            ratios.push(measure("stage-files", &format!("files={files} {what}={changed} {read}"), &mut stage));
        }
    }
    verdict(&ratios);
}
