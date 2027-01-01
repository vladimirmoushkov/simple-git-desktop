//! A read that is measured: Git's answer and the engine's, each from its own copy, made into the same text.
//! For a program that includes `cells_speed/mod.rs` as `cells`.
#![allow(dead_code)]

use super::cells::*;
use super::support::*;
use sgd_core::{Git, RepositoryLocation};
use std::path::{Path, PathBuf};

/// Makes the text out of what the engine answered: that is not timed.
pub type Text = Box<dyn FnOnce() -> String>;

/// The engine's read.
pub type Ours<'a> = &'a dyn Fn(&Git, &RepositoryLocation) -> Text;

pub struct Reading<'a> {
    /// The repository that Git reads, and that of the engine. (Git's status writes the index, so it has its own.)
    pub git: PathBuf,
    pub ours: PathBuf,
    /// Brings both into the state before the read.
    pub before: &'a dyn Fn(usize),
    pub args: Vec<String>,
    /// Makes the text out of what Git printed.
    pub rows: &'a dyn Fn(&str) -> String,
    pub read: Ours<'a>,
    engine: Option<(Git, RepositoryLocation)>,
    printed: Vec<u8>,
    answer: Option<Text>,
}

impl<'a> Reading<'a> {
    pub fn new(repo: &Path, args: &[&str], rows: &'a dyn Fn(&str) -> String, read: Ours<'a>) -> Reading<'a> {
        Reading {
            git: repo.to_path_buf(),
            ours: repo.to_path_buf(),
            before: &|_| {},
            args: args.iter().map(|arg| arg.to_string()).collect(),
            rows,
            read,
            engine: None,
            printed: Vec::new(),
            answer: None,
        }
    }
}

impl Case for Reading<'_> {
    fn prepare(&mut self, pair: usize) {
        (self.before)(pair);
        self.engine = Some((native(), location(&self.ours)));
    }

    fn git(&mut self, _pair: usize) {
        let args: Vec<&str> = self.args.iter().map(String::as_str).collect();
        self.printed = git_read(&self.git, T0, &args, None);
    }

    fn ours(&mut self, _pair: usize) {
        let (git, location) = self.engine.as_ref().expect("prepared");
        self.answer = Some((self.read)(git, location));
    }

    fn check(&mut self, _pair: usize) {
        let git = (self.rows)(&String::from_utf8_lossy(&self.printed));
        let ours = self.answer.take().expect("an answer")();
        assert!(!git.is_empty(), "Git found nothing");
        let first = git.lines().zip(ours.lines()).find(|(a, b)| a != b);
        assert!(
            git == ours,
            "Git's answer has {} lines, ours {}: {first:?}",
            git.lines().count(),
            ours.lines().count()
        );
    }
}

/// The lines, sorted.
pub fn sorted(lines: impl IntoIterator<Item = String>) -> String {
    let mut lines: Vec<String> = lines.into_iter().collect();
    lines.sort();
    lines.join("\n")
}

/// `--name-status -z` as lines `<letter> <path>`, for a rename `R <old> <new>`.
pub fn name_status(printed: &str) -> String {
    let mut fields = printed.split('\0').filter(|field| !field.is_empty());
    let mut lines = Vec::new();
    while let Some(code) = fields.next() {
        let letter = &code[..1];
        let mut path = || fields.next().expect("a path");
        lines.push(if letter == "R" { format!("R {} {}", path(), path()) } else { format!("{letter} {}", path()) });
    }
    sorted(lines)
}
