//! Another program moves, makes or deletes a reference of the folder between the list that a push read and the write of the
//! push. What the other one did must not be lost: the push counts on the value it listed, also with force. A `pre-push` hook is
//! the other program here; it runs in exactly that time, for Git and for the engine. Compared with Git's push.
#![cfg(unix)]

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::{Cancel, RemoteRewrite};
use std::path::{Path, PathBuf};
use std::process::Command;
use support::*;

fn commit(work: &Path, name: &str) -> String {
    std::fs::write(work.join(name), name).unwrap();
    git_ok(work, &["add", "-A"]);
    git_dated_ok(work, T0, &["commit", "-q", "-m", name]);
    git_ok(work, &["rev-parse", "HEAD"]).trim().to_string()
}

struct World {
    sandbox: Sandbox,
    theirs: String,
}

impl World {
    fn new(format: &str) -> World {
        let sandbox = Sandbox::new("push-moved");
        let (work, to, other) = (sandbox.path("w"), sandbox.path("to.git"), sandbox.path("other"));
        git_ok(&sandbox.root, &["init", "-q", "-b", "main", "w"]);
        commit(&work, "c1");
        git_ok(&sandbox.root, &["init", "-q", "--bare", "-b", "main", &format!("--ref-format={format}"), "to.git"]);
        git_ok(&to, &["config", "core.logAllRefUpdates", "always"]);
        git_ok(&work, &["remote", "add", "origin", to.to_str().unwrap()]);
        git_ok(&work, &["push", "-q", "origin", "main", "main:old", "main:side", "main:base"]);
        git_ok(&to, &["symbolic-ref", "refs/heads/alias", "refs/heads/base"]);
        git_ok(&work, &["fetch", "-q"]);
        git_ok(&sandbox.root, &["clone", "-q", to.to_str().unwrap(), "other"]);
        let theirs = commit(&other, "theirs");
        git_ok(&other, &["push", "-q", "origin", "main:refs/heads/x"]);
        git_ok(&to, &["update-ref", "-d", "refs/heads/x"]);
        for branch in ["old", "side", "new", "alias"] {
            git_ok(&work, &["branch", "-q", "--no-track", branch]);
        }
        World { sandbox, theirs }
    }

    fn work(&self) -> PathBuf {
        self.sandbox.path("w")
    }

    fn folder(&self) -> PathBuf {
        self.sandbox.path("to.git")
    }

    fn hook(&self) -> PathBuf {
        self.work().join(".git").join("hooks").join("pre-push")
    }

    fn meanwhile(&self, commands: &[&str]) {
        let mut script = "#!/bin/sh\nunset GIT_DIR\n".to_string();
        for command in commands {
            let command = command.replace("THEIRS", &self.theirs);
            script.push_str(&format!(
                "'{}' -C '{}' {command} || exit 1\n",
                common::git_executable().display(),
                self.folder().display()
            ));
        }
        common::write_hook(self.hook(), script).unwrap();
    }

    /// Each reference with its value and its log.
    fn state(&self) -> Vec<String> {
        let names = git_ok(&self.folder(), &["for-each-ref", "--format=%(refname) %(objectname) %(symref)"]);
        let log = |line: &str| {
            let name = line.split(' ').next().unwrap();
            let log = git_try(&self.folder(), &["reflog", "show", "--format=%H", name]);
            // (a known difference: Git notes the push in the log of the symbolic branch too, and not only where it leads)
            if name == "refs/heads/alias" { line.into() } else { format!("{line} log {}", log.text().lines().count()) }
        };
        names.lines().map(log).collect()
    }
}

/// (the branch, how it is pushed, what the other program does, what is said)
const CASES: &[(&str, &str, &[&str], &str)] = &[
    ("main", "", &["update-ref refs/heads/main THEIRS"], "incorrect old value provided"),
    ("main", "force", &["update-ref refs/heads/main THEIRS"], "incorrect old value provided"),
    ("main", "", &["update-ref refs/heads/main THEIRS", "pack-refs --all --prune"], "incorrect old value provided"),
    ("main", "", &["update-ref -d refs/heads/main"], "reference does not exist"),
    ("new", "", &["update-ref refs/heads/new THEIRS"], "reference already exists"),
    ("new", "force", &["update-ref refs/heads/new THEIRS"], "reference already exists"),
    ("old", "delete", &["update-ref refs/heads/old THEIRS"], "incorrect old value provided"),
    ("old", "delete", &["update-ref -d refs/heads/old"], "reference does not exist"),
    ("alias", "", &[], ""),
    ("main", "", &["update-ref refs/heads/side THEIRS"], ""),
    ("side", "delete", &["update-ref refs/heads/main THEIRS"], ""),
];

fn push(world: &World, format: &str, branch: &str, how: &str, ours: bool) -> Result<(), String> {
    if ours {
        let at = location(&world.work());
        let sign = if how == "force" { "+" } else { "" };
        return match how {
            "" | "force" if format == "reftable" => {
                by_the_library(world, &format!("{sign}refs/heads/{branch}:refs/heads/{branch}"))
            }
            "" => native().push(&at, branch, Some("origin"), None).map_err(|error| format!("{error:#}")),
            "force" if branch == "main" => {
                let id = |name: &str| git_ok(&world.work(), &["rev-parse", name]).trim().to_string();
                let rewrite = RemoteRewrite {
                    branch: branch.into(),
                    local_commit: id("HEAD"),
                    remote: "origin".into(),
                    remote_ref: "refs/heads/main".into(),
                    expected_remote_commit: id("refs/remotes/origin/main"),
                    push_url: world.folder().to_str().unwrap().to_string(),
                };
                native().rewrite_remote(&at, &rewrite, None, &Cancel::new(), None).map_err(|error| format!("{error:#}"))
            }
            "force" => by_the_library(world, &format!("{sign}refs/heads/{branch}:refs/heads/{branch}")),
            _ => by_the_library(world, &format!(":refs/heads/{branch}")),
        };
    }
    let deletion = format!(":refs/heads/{branch}");
    let args: &[&str] = match how {
        "delete" => &["push", "origin", &deletion],
        "force" => &["push", "--force", "origin", branch],
        _ => &["push", "origin", branch],
    };
    let out = git_try(&world.work(), args);
    if out.ok() { Ok(()) } else { Err(out.text()) }
}

/// The app deletes nothing in a folder, forces a new branch nowhere and writes no reftable, so libgit2 is asked itself. It runs
/// in a process of its own, because the engine's look at each push (`network_push_check.rs`) refuses one that it didn't begin.
fn by_the_library(world: &World, refspec: &str) -> Result<(), String> {
    let out = Command::new(std::env::current_exe().unwrap())
        .args(["one_push_of_the_library", "--exact", "--ignored", "--nocapture"])
        .env("SGD_LIBRARY_PUSH", world.work())
        .env("SGD_LIBRARY_REFSPEC", refspec)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    let said = text.split_once("LIBRARY|").unwrap_or_else(|| panic!("{text}")).1.lines().next().unwrap();
    if said == "ok" { Ok(()) } else { Err(said.to_string()) }
}

/// Not a test: a push by libgit2 alone. It has no hooks; the other program runs between the list and the write too.
#[test]
#[ignore = "a tool: it pushes the repository that SGD_LIBRARY_PUSH names"]
fn one_push_of_the_library() {
    let Some(work) = std::env::var_os("SGD_LIBRARY_PUSH") else { return };
    let refspec = std::env::var("SGD_LIBRARY_REFSPEC").unwrap();
    let repo = git2::Repository::open(&work).unwrap();
    let hook = Path::new(&work).join(".git").join("hooks").join("pre-push");
    let mut said = None;
    let mut callbacks = git2::RemoteCallbacks::new();
    callbacks.push_negotiation(|_| {
        assert!(Command::new(&hook).status().unwrap().success());
        Ok(())
    });
    callbacks.push_update_reference(|_, status| {
        said = status.map(str::to_string);
        Ok(())
    });
    let mut options = git2::PushOptions::new();
    options.remote_callbacks(callbacks);
    let done = repo.find_remote("origin").unwrap().push(&[&refspec], Some(&mut options));
    drop(options);
    println!("LIBRARY|{}", done.err().map(|error| error.to_string()).or(said).unwrap_or_else(|| "ok".into()));
}

#[test]
fn what_another_program_did_meanwhile_is_not_overwritten() {
    let mut differ = Vec::new();
    for format in ["files", "reftable"] {
        for (branch, how, meanwhile, said) in CASES {
            let mut states = Vec::new();
            for ours in [false, true] {
                let world = World::new(format);
                if *how == "force" {
                    git_dated_ok(&world.work(), T0, &["commit", "-q", "--amend", "-m", "amended"]);
                    git_ok(&world.work(), &["branch", "-q", "--set-upstream-to=origin/main"]);
                } else {
                    commit(&world.work(), "mine");
                }
                if !matches!(*branch, "main") && *how != "delete" {
                    git_ok(&world.work(), &["branch", "-q", "-f", branch, "main"]);
                }
                world.meanwhile(meanwhile);
                let done = push(&world, format, branch, how, ours);
                let expected =
                    if said.is_empty() { done.is_ok() } else { done.as_ref().is_err_and(|text| text.contains(said)) };
                let state: Vec<String> =
                    world.state().iter().map(|line| line.replace(&world.theirs, "THEIRS")).collect();
                println!("EVIDENCE|{format}|{branch}|{how}|{meanwhile:?}|ours {ours}|{done:?}");
                if !expected {
                    differ.push(format!("{format} {branch} {how} {meanwhile:?} ours {ours}: {done:?}"));
                }
                git_ok(&world.folder(), &["fsck"]);
                states.push(state);
            }
            if states[0] != states[1] {
                differ.push(format!(
                    "{format} {branch} {how} {meanwhile:?}: Git {:#?}\nours {:#?}",
                    states[0], states[1]
                ));
            }
        }
    }
    assert!(differ.is_empty(), "{}", differ.join("\n\n"));
}
