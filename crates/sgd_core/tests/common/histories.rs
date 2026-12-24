//! Generated histories with merges and with dates that go backwards, for the programs that compare questions about commits with
//! Git's answers.
#![allow(dead_code)]

use crate::common::{self, Sandbox, run};
use std::fmt::Write;
use std::path::{Path, PathBuf};

pub struct Random(pub u64);

impl Random {
    pub fn below(&mut self, end: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % end
    }
}

/// `commits` commits without files; a fifth are merges. Every fifth history has one date for all. With `skewed` one in ten has a
/// date hours too old or too new. `main` is the last one, `origin/up` one of the last, with a few commits of its own.
pub fn history(folder: &Path, seed: u64, commits: usize, skewed: bool) {
    let mut random = Random(seed * 7919 + 1);
    let mut text = String::new();
    let mut commit = |random: &mut Random, branch: &str, mark: usize, parents: &[usize]| {
        let mut when = 1_000_000_000 + if seed.is_multiple_of(5) { 0 } else { mark as i64 * 60 };
        if skewed && random.below(10) == 0 {
            when += random.below(40_000) as i64 - 20_000;
        }
        let who = format!("P <p@example.com> {when} +0000");
        write!(text, "commit {branch}\nmark :{mark}\nauthor {who}\ncommitter {who}\ndata 2\nm\n\n").unwrap();
        for (index, parent) in parents.iter().enumerate() {
            writeln!(text, "{} :{parent}", if index == 0 { "from" } else { "merge" }).unwrap();
        }
        text.push('\n');
    };
    for mark in 1..=commits {
        let mut parents = Vec::new();
        if mark > 1 {
            parents.push(mark - 1 - random.below((mark as u64 - 1).min(4)) as usize);
            for _ in 0..random.below(5) / 3 {
                let other = mark - 1 - random.below((mark as u64 - 1).min(30)) as usize;
                if !parents.contains(&other) {
                    parents.push(other);
                }
            }
        }
        commit(&mut random, "refs/tmp/x", mark, &parents);
    }
    let mut up = commits - random.below(commits as u64 * 2 / 3) as usize;
    for mark in commits + 1..=commits + random.below(6) as usize {
        commit(&mut random, "refs/tmp/x", mark, &[up]);
        up = mark;
    }
    write!(text, "reset refs/heads/main\nfrom :{commits}\n\nreset refs/remotes/origin/up\nfrom :{up}\n\n").unwrap();
    common::run_input(folder, &text, &["fast-import", "--quiet", "--force"]);
    run(folder, &["update-ref", "-d", "refs/tmp/x"]);
    run(folder, &["read-tree", "HEAD"]);
    for (key, value) in [
        ("remote.origin.url", "nowhere"),
        ("remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"),
        ("branch.main.remote", "origin"),
        ("branch.main.merge", "refs/heads/up"),
        ("core.commitGraph", "false"),
    ] {
        run(folder, &["config", key, value]);
    }
}

pub fn checkout(sandbox: &Sandbox, name: &str, sha256: bool) -> PathBuf {
    let folder = sandbox.path(&[name]);
    let format = format!("--object-format={}", if sha256 { "sha256" } else { "sha1" });
    run(&sandbox.root, &["init", "--quiet", "--initial-branch=main", &format, folder.to_str().unwrap()]);
    folder
}

pub fn make_writable(file: &Path) {
    let mut permissions = std::fs::metadata(file).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    std::fs::set_permissions(file, permissions).unwrap();
}

/// Every commit of `folder` becomes a file of its own, and the one of `id` is taken away or spoiled.
pub fn damage(sandbox: &Sandbox, folder: &Path, id: &str, missing: bool) {
    let packs = folder.join(".git/objects/pack");
    for (number, entry) in std::fs::read_dir(&packs).unwrap().flatten().enumerate() {
        if entry.path().extension().is_some_and(|extension| extension == "pack") {
            let moved = sandbox.path(&[&format!("{}_{number}.pack", folder.file_name().unwrap().to_str().unwrap())]);
            std::fs::rename(entry.path(), &moved).unwrap();
            let input = std::fs::File::open(&moved).unwrap();
            let status = common::command().current_dir(folder).args(["unpack-objects", "-q"]).stdin(input).status();
            assert!(status.unwrap().success());
        }
    }
    let file = folder.join(".git/objects").join(&id[..2]).join(&id[2..]);
    make_writable(&file);
    std::fs::remove_file(&file).expect("every commit is a file of its own");
    if !missing {
        std::fs::write(&file, b"x\x9cnothing that can be unpacked").unwrap();
    }
}
