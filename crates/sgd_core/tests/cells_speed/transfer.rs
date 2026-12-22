//! The fetch and push cell shared by `transfer_speed.rs` (a remote on the local disk) and `https_transfer_speed.rs`:
//! a bare server repository and a clone of it for each side.
//!
//! Timed: `git fetch --progress --atomic`, or `git push --progress -- origin refs/heads/main:refs/heads/main` (one
//! process and what it starts, such as `receive-pack` for a remote on disk), against `Git::fetch_with_progress` or
//! `Git::push_with_progress`. Not timed: the server's new commit before a fetch, the clone's new commit before a
//! push, and the comparison: both clones (HEAD, refs, index, status, configuration, files, reflogs, FETCH_HEAD) and
//! both servers' refs, with each side's folder and address written neutrally, and the fetch's reflog words too: Git
//! writes its own arguments there (`fetch --progress --atomic`), the engine `fetch origin`.
#![allow(dead_code)]

use super::cells::*;
use super::support::*;
use sgd_core::{Cancel, Git, RepositoryLocation};
use std::path::{Path, PathBuf};

/// The files of one commit of the server or the clone.
const CHANGED: usize = 10;

#[derive(Clone, Copy, PartialEq)]
pub enum Op {
    Fetch,
    FetchNothing,
    Push,
}

impl Op {
    pub fn name(self) -> &'static str {
        match self {
            Op::Fetch => "fetch",
            Op::FetchNothing => "fetch-nothing",
            Op::Push => "push",
        }
    }
}

/// One side's server: its folder and the address the clone uses.
#[derive(Clone)]
pub struct Remote {
    pub bare: PathBuf,
    pub url: String,
}

pub struct Transfer {
    pub twins: Twins,
    git_remote: Remote,
    our_remote: Remote,
    op: Op,
    files: usize,
    /// Options before the Git command (HTTPS: the certificate authority).
    git_options: Vec<String>,
    engine: Box<dyn Fn(i64) -> Git>,
    prepared: Option<(Git, RepositoryLocation)>,
}

fn time(pair: usize) -> i64 {
    T0 + 10_000 + pair as i64
}

/// The bare repository of `files` files and 100 more commits.
fn build_server(bare: &Path, files: usize) {
    std::fs::create_dir_all(bare).unwrap();
    git_ok(bare, &["init", "-q", "--bare", "--initial-branch=main"]);
    git_ok(bare, &["config", "http.receivepack", "true"]);
    let mut stream = Vec::new();
    let all: Vec<usize> = (0..files).collect();
    import_commit(&mut stream, T0, None, &all, 0);
    for n in 0..100 {
        let changed: Vec<usize> = (0..CHANGED).map(|k| (n * 37 + k * 101) % files).collect();
        import_commit(&mut stream, T0 + 1 + n as i64, None, &changed, n + 1);
    }
    stream.extend_from_slice(b"done\n");
    fast_import(bare, &stream);
}

impl Transfer {
    /// `remotes` names the server of a side from the folder its clone is in.
    pub fn new(
        op: Op,
        files: usize,
        remotes: impl Fn(&Path) -> Remote,
        git_options: Vec<String>,
        engine: Box<dyn Fn(i64) -> Git>,
    ) -> Transfer {
        let made = std::cell::RefCell::new(Vec::new());
        let twins = Twins::new("cell_transfer", |dir| {
            let side = dir.parent().expect("a side").to_path_buf();
            std::fs::create_dir_all(&side).unwrap();
            let remote = remotes(&side);
            build_server(&remote.bare, files);
            let bare = remote.bare.display().to_string().replace('\\', "/");
            // dated: the clone writes reflogs, and without an identity Git takes the account's
            git_dated_ok(&side, T0 + 9_000, &["clone", "-q", &bare, "repo"]);
            git_ok(dir, &["config", "user.name", COMMITTER.0]);
            git_ok(dir, &["config", "user.email", COMMITTER.1]);
            git_ok(dir, &["config", "core.autocrlf", "false"]);
            git_ok(dir, &["config", "remote.origin.url", &remote.url]);
            settle(dir);
            made.borrow_mut().push(remote);
        });
        let mut made = made.into_inner();
        let our_remote = made.pop().expect("two sides");
        let git_remote = made.pop().expect("two sides");
        Transfer { twins, git_remote, our_remote, op, files, git_options, engine, prepared: None }
    }

    fn client_state(&self, dir: &Path, remote: &Remote) -> String {
        let text = format!("{}-- FETCH_HEAD\n{}", snapshot(dir), read(&git_dir(dir), "FETCH_HEAD"));
        // each side has its own server (FETCH_HEAD writes its address without ".git"), and Git words the fetch's
        // reflog from its own arguments where the engine writes "fetch origin"
        text.replace(&remote.bare.display().to_string().replace('\\', "/"), "<server>")
            .replace(&remote.url, "<server>")
            .replace(remote.url.trim_end_matches(".git"), "<server>")
            .replace("\tfetch --progress --atomic: ", "\tfetch: ")
            .replace("\tfetch origin: ", "\tfetch: ")
    }

    pub fn run(mut self) -> f64 {
        let detail = format!("files={} changed={CHANGED}", self.files);
        let name = self.op.name();
        measure(name, &detail, &mut self)
    }
}

impl Case for Transfer {
    fn prepare(&mut self, pair: usize) {
        let version = 1_000 + pair;
        let changed: Vec<usize> = (0..CHANGED).map(|k| (pair * 53 + k * 211) % self.files).collect();
        match self.op {
            Op::Fetch => {
                let mut stream = Vec::new();
                import_commit(&mut stream, time(pair), Some("refs/heads/main^0"), &changed, version);
                stream.extend_from_slice(b"done\n");
                fast_import(&self.git_remote.bare, &stream);
                fast_import(&self.our_remote.bare, &stream);
            }
            Op::FetchNothing => {}
            Op::Push => self.twins.both(|dir| {
                for &file in &changed {
                    write(dir, &path_of(file), &text_of(file, version));
                }
                git_ok(dir, &["add", "-A"]);
                git_dated_ok(dir, time(pair), &["commit", "-q", "-m", &format!("version {version}")]);
            }),
        }
        self.prepared = Some(((self.engine)(time(pair)), location(&self.twins.ours)));
    }

    fn git(&mut self, pair: usize) {
        let mut args: Vec<&str> = self.git_options.iter().map(String::as_str).collect();
        if self.op == Op::Push {
            args.extend(["push", "--progress", "--", "origin", "refs/heads/main:refs/heads/main"]);
        } else {
            args.extend(["fetch", "--progress", "--atomic"]);
        }
        git_op(&self.twins.git, time(pair), &args, None);
    }

    fn ours(&mut self, _pair: usize) {
        let (git, location) = self.prepared.as_ref().expect("prepared");
        if self.op == Op::Push {
            git.push_with_progress(location, "main", None, None, &Cancel::new(), None).expect("the push");
        } else {
            git.fetch_with_progress(location, None, &Cancel::new(), None).expect("the fetch");
        }
    }

    fn check(&mut self, _pair: usize) {
        let git = self.client_state(&self.twins.git, &self.git_remote);
        let ours = self.client_state(&self.twins.ours, &self.our_remote);
        self.twins.assert_texts("the clone", &git, &ours);
        let refs = |dir: &Path| git_ok(dir, &["for-each-ref", "--format=%(refname) %(objectname)"]);
        assert_eq!(refs(&self.git_remote.bare), refs(&self.our_remote.bare), "the servers' refs");
        let tracked = git_ok(&self.twins.ours, &["rev-parse", "refs/remotes/origin/main"]);
        let served = git_ok(&self.our_remote.bare, &["rev-parse", "refs/heads/main"]);
        assert_eq!(tracked, served, "the clone and its server agree");
    }

    fn finish(&mut self) {
        self.twins.fsck();
        git_ok(&self.our_remote.bare, &["fsck", "--strict", "--no-dangling", "--no-progress"]);
    }
}
