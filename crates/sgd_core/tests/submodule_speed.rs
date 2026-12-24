//! How long initializing and adding a submodule take, with a library of 100 and of 1,000 files on the local disk, in a
//! superproject of 100 files.
//!
//! - init: `git submodule update --init --recursive --progress -- libs/lib` against `Git::initialize_submodules`;
//! - add: `git submodule add -- <path of the library> libs/extra` against `Git::add_submodule`.
//!
//! Both sides allow the `file` transport in their (temporary) global configuration, as the clone needs. Timed: the one
//! Git command with every process it starts (on Windows `git submodule` is a shell script) against the one engine
//! call. Not timed: a fresh copy of the superproject for every pair, and the comparison: both superprojects
//! (configuration, index, status, files, reflogs) and the submodule's repository (configuration, HEAD, refs, index,
//! status, `.git` file). See `cells_speed/mod.rs` for the pairs and the variables.
//!
//! Run with `cargo test --test submodule_speed -- --ignored --nocapture`. Result lines:
//! `EVIDENCE|speed submodule-init|...` and `EVIDENCE|speed submodule-add|...`.

#[path = "cells_speed/mod.rs"]
mod cells;
#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use cells::*;
use sgd_core::{Cancel, Git, RepositoryLocation};
use std::path::{Path, PathBuf};
use support::*;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Init,
    Add,
}

struct Submodule {
    twins: Twins,
    kind: Kind,
    /// The superproject each pair starts from, and the library's address.
    template: PathBuf,
    library: String,
    engine: Option<(Git, RepositoryLocation)>,
}

fn time(pair: usize) -> i64 {
    T0 + 10_000 + pair as i64
}

fn copy_folder(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_folder(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn allow_file_transport() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let path = &environment().global;
        let mut text = std::fs::read_to_string(path).unwrap_or_default();
        text.push_str("[protocol \"file\"]\n\tallow = always\n");
        std::fs::write(path, text).unwrap();
    });
}

/// The settings of a configuration file, one `key=value` line each, sorted: the engine writes the keys of a
/// submodule's repository in another order than Git.
fn sorted_config(repository: &Path, file: &Path) -> String {
    let listed = git_ok(repository, &["config", "--file", &file.display().to_string(), "--list"]);
    let mut lines: Vec<&str> = listed.lines().collect();
    lines.sort_unstable();
    lines.join("\n") + "\n"
}

impl Submodule {
    fn new(kind: Kind, files: usize) -> Submodule {
        allow_file_transport();
        let twins = Twins::new("cell_submodule", |dir| std::fs::create_dir_all(dir).unwrap());
        // the library, shared by both sides (it is only read), so that both record the same address
        let library = twins.sandbox.path("lib.git");
        std::fs::create_dir_all(&library).unwrap();
        git_ok(&library, &["init", "-q", "--bare", "--initial-branch=main"]);
        let mut stream = Vec::new();
        import_commit(&mut stream, T0, None, &(0..files).collect::<Vec<_>>(), 0);
        stream.extend_from_slice(b"done\n");
        fast_import(&library, &stream);
        let library = library.display().to_string().replace('\\', "/");

        let superproject = twins.sandbox.path("super");
        build_repository(&superproject, 100, 10);
        let template = if kind == Kind::Add {
            superproject
        } else {
            git_dated_ok(&superproject, T0 + 500, &["submodule", "--quiet", "add", "--", &library, "libs/lib"]);
            git_dated_ok(&superproject, T0 + 501, &["commit", "-q", "-m", "add the library"]);
            let clone = twins.sandbox.path("template");
            let parent = twins.sandbox.path("");
            git_dated_ok(&parent, T0 + 502, &["clone", "-q", &superproject.display().to_string(), "template"]);
            git_ok(&clone, &["config", "user.name", COMMITTER.0]);
            git_ok(&clone, &["config", "user.email", COMMITTER.1]);
            git_ok(&clone, &["config", "core.autocrlf", "false"]);
            clone
        };
        Submodule { twins, kind, template, library, engine: None }
    }

    fn name(&self) -> &'static str {
        if self.kind == Kind::Init { "libs/lib" } else { "libs/extra" }
    }

    /// What Git or the engine left, with the submodule's own repository.
    fn state_of(&self, repository: &Path) -> String {
        let name = self.name();
        let module = repository.join(".git").join("modules").join(name);
        let checkout = repository.join(name);
        format!(
            "{}-- module\n{}{}{}-- .git\n{}-- index\n{}-- status\n{}",
            snapshot(repository),
            sorted_config(repository, &module.join("config")),
            read(&module, "HEAD"),
            git_ok(&checkout, &["for-each-ref", "--format=%(refname) %(objectname)"]),
            read(&checkout, ".git"),
            git_ok(&checkout, &["ls-files", "-s"]),
            git_ok(&checkout, &["status", "--porcelain=v1", "-b"]),
        )
    }
}

impl Case for Submodule {
    fn prepare(&mut self, _pair: usize) {
        self.twins.both(|dir| {
            common::try_delete(dir);
            assert!(!dir.exists(), "the copy of the pair before could not be removed");
            copy_folder(&self.template, dir);
        });
        self.twins.both(settle);
        self.engine = Some((native_dated(T0 + 10_000), location(&self.twins.ours)));
    }

    fn git(&mut self, pair: usize) {
        let args: Vec<&str> = match self.kind {
            Kind::Init => {
                vec!["submodule", "update", "--init", "--recursive", "--progress", "--", "libs/lib"]
            }
            Kind::Add => vec!["submodule", "add", "--", &self.library, "libs/extra"],
        };
        git_op(&self.twins.git, time(pair), &args, None);
    }

    fn ours(&mut self, _pair: usize) {
        let (git, location) = self.engine.as_ref().expect("prepared");
        let left_out = match self.kind {
            Kind::Init => git
                .initialize_submodules(location, &["libs/lib".to_string()], None, &Cancel::new())
                .expect("the initialization"),
            Kind::Add => git
                .add_submodule(location, &self.library, "libs/extra", None, None, &Cancel::new())
                .expect("the submodule"),
        };
        assert!(left_out.is_empty());
    }

    fn check(&mut self, _pair: usize) {
        let (git, ours) = (self.state_of(&self.twins.git), self.state_of(&self.twins.ours));
        self.twins.assert_texts("the submodule", &git, &ours);
        assert!(self.twins.ours.join(self.name()).join(path_of(0)).is_file(), "the library is checked out");
    }

    fn finish(&mut self) {
        self.twins.fsck();
    }
}

fn run(name: &str, kind: Kind) {
    let mut ratios = Vec::new();
    for (files, _) in sizes(&[(100, 0), (1_000, 0)]) {
        let mut case = Submodule::new(kind, files);
        ratios.push(measure(name, &format!("library_files={files}"), &mut case));
    }
    verdict(&ratios);
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn initializing_a_submodule_against_git() {
    run("submodule-init", Kind::Init);
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn adding_a_submodule_against_git() {
    run("submodule-add", Kind::Add);
}
