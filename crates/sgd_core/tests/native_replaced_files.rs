//! What happens to a file that is there already when the engine writes one of the same name, compared with Git: an object
//! keeps its file as it is, a reference is replaced in one step and leaves no lock behind.

mod common;

use common::{Sandbox, run, run_input};
use std::path::{Path, PathBuf};

fn native() -> sgd_core::Git {
    common::git_executable();
    common::native(Vec::new())
}

/// The file of a loose object.
fn loose(repository: &Path, id: &str) -> PathBuf {
    repository.join(".git/objects").join(&id[..2]).join(&id[2..])
}

/// The object is there, packed by another program with other settings (other bytes, the same object): neither Git nor the
/// engine writes over it when a file with that content is staged.
#[test]
fn an_object_that_is_there_keeps_its_file() {
    let sandbox = Sandbox::new("object_kept");
    let content = "the same line\n".repeat(200);
    let mut kept = Vec::new();
    for name in ["git", "engine"] {
        let repository = sandbox.init(name);
        sandbox.write(&repository, "a.txt", "a\n");
        sandbox.commit(&repository, "one");
        sandbox.write(&repository, "b.txt", &content);
        let plain = ["-c", "core.looseCompression=0", "hash-object", "-w", "--stdin"];
        let id = run_input(&repository, &content, &plain).trim().to_string();
        let file = loose(&repository, &id);
        let before = std::fs::read(&file).unwrap();
        assert!(before.len() > content.len(), "it is stored without compression");
        if name == "git" {
            run(&repository, &["add", "b.txt"]);
        } else {
            let engine = native();
            let location = engine.open(&repository).unwrap();
            let changes = engine.status(&location).unwrap().changes;
            engine.stage(&location, &changes).unwrap();
        }
        assert_eq!(run(&repository, &["rev-parse", ":b.txt"]).trim(), id, "{name}: it is staged");
        assert!(std::fs::read(&file).unwrap() == before, "{name}: the object's file is as it was");
        kept.push(id);
    }
    assert_eq!(kept[0], kept[1]);
}

/// A reference that is there as a file is replaced, and no lock file is left, also not of a new one in a new folder.
#[test]
fn a_reference_is_replaced_and_leaves_no_lock() {
    let sandbox = Sandbox::new("reference_replaced");
    let server = sandbox.init("server");
    sandbox.write(&server, "a.txt", "a\n");
    sandbox.commit(&server, "one");
    let clone = sandbox.path(&["clone"]);
    run(&sandbox.root, &["clone", "--quiet", server.to_str().unwrap(), clone.to_str().unwrap()]);
    let main = run(&server, &["symbolic-ref", "--short", "HEAD"]).trim().to_string();
    let file = clone.join(".git/refs/remotes/origin").join(&main);
    let engine = native();
    for round in 0..3 {
        sandbox.write(&server, "a.txt", &format!("{round}\n"));
        sandbox.commit(&server, "next");
        run(&server, &["branch", &format!("new/{round}/x")]);
        engine.fetch(&engine.open(&clone).unwrap(), &sgd_core::Cancel::new(), None).unwrap();
        let head = run(&server, &["rev-parse", "HEAD"]);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), head, "round {round}");
        assert_eq!(run(&clone, &["rev-parse", &format!("origin/new/{round}/x")]), head);
    }
    let mut stack = vec![clone.join(".git/refs"), clone.join(".git/logs")];
    while let Some(folder) = stack.pop() {
        for entry in std::fs::read_dir(folder).unwrap().flatten() {
            let path = entry.path();
            assert!(!path.to_string_lossy().ends_with(".lock"), "{path:?}");
            if path.is_dir() {
                stack.push(path);
            }
        }
    }
}

/// A process that is ended while it puts a lock file in place: killed by the system at the call that would rename, link or
/// remove a file. What it wrote is there or is not; a lock never stays beside the new file, where it would refuse every
/// later change. (Upstream's libgit2 made a link and then removed the lock.)
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod ended {
    use super::*;
    use std::os::unix::process::ExitStatusExt;

    const FOLDER: &str = "SGD_TEST_ENDED_FOLDER";
    const CALL: &str = "SGD_TEST_ENDED_CALL";
    const WHAT: &str = "SGD_TEST_ENDED_WHAT";

    /// From here on the process is killed when it makes one of these system calls.
    fn killed_at(calls: &[u32]) {
        #[repr(C)]
        struct Filter {
            code: u16,
            jt: u8,
            jf: u8,
            k: u32,
        }
        #[repr(C)]
        struct Program {
            len: u16,
            filter: *const Filter,
        }
        unsafe extern "C" {
            fn prctl(option: i32, ...) -> i32;
        }
        let (kill, allow) = (0x8000_0000, 0x7fff_0000);
        // the number of the call, then for each: is it this one? kill
        let mut program = vec![Filter { code: 0x20, jt: 0, jf: 0, k: 0 }];
        for call in calls {
            program.push(Filter { code: 0x15, jt: 0, jf: 1, k: *call });
            program.push(Filter { code: 0x06, jt: 0, jf: 0, k: kill });
        }
        program.push(Filter { code: 0x06, jt: 0, jf: 0, k: allow });
        let program = Program { len: program.len() as u16, filter: program.as_ptr() };
        // SAFETY: PR_SET_NO_NEW_PRIVS and PR_SET_SECCOMP with a filter that lives until the call returns.
        unsafe {
            assert_eq!(prctl(38, 1usize, 0usize, 0usize, 0usize), 0);
            assert_eq!(prctl(22, 2usize, &raw const program), 0);
        }
    }

    /// Not a test by itself: what the process does that `a_lock_never_stays…` starts.
    #[test]
    fn child() {
        let Ok(folder) = std::env::var(FOLDER) else { return };
        let repository = git2::Repository::open(folder).unwrap();
        let old = repository.refname_to_id("refs/heads/old").unwrap();
        let mut config = repository.config().unwrap().open_level(git2::ConfigLevel::Local).unwrap();
        killed_at(match std::env::var(CALL).unwrap().as_str() {
            "link" => &[86, 265],
            "rename" => &[82, 264, 316],
            _ => &[87, 263],
        });
        match std::env::var(WHAT).unwrap().as_str() {
            "new" => drop(repository.reference("refs/heads/new", old, false, "m").unwrap()),
            "head" => repository.set_head("refs/heads/old").unwrap(),
            _ => config.set_str("test.value", "new").unwrap(),
        }
    }

    #[test]
    fn a_lock_never_stays_beside_the_file_it_became() {
        let sandbox = Sandbox::new("ended");
        let (mut killed, mut failures) = (Vec::new(), Vec::new());
        for (what, file) in [("new", "refs/heads/new"), ("head", "HEAD"), ("config", "config")] {
            for call in ["link", "rename", "unlink"] {
                let repository = sandbox.init(&format!("{what}_{call}"));
                sandbox.write(&repository, "a.txt", "a\n");
                sandbox.commit(&repository, "one");
                run(&repository, &["branch", "old"]);
                let file = repository.join(".git").join(file);
                let lock = PathBuf::from(format!("{}.lock", file.display()));
                let before = std::fs::read(&file).ok();
                let child = std::process::Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", "ended::child", "--test-threads=1"])
                    .envs([(FOLDER, repository.to_str().unwrap()), (CALL, call), (WHAT, what)])
                    .output()
                    .unwrap();
                match child.status.signal() {
                    Some(31) => killed.push((what, call)),
                    _ => assert!(child.status.success(), "{what} {call}: {child:?}"),
                }
                let changed = std::fs::read(&file).ok() != before;
                if changed && lock.exists() {
                    failures.push(format!("{what}: killed at {call}, the new file is there and its lock too"));
                }
                if !changed && child.status.success() {
                    failures.push(format!("{what} {call}: nothing was written"));
                }
            }
        }
        // (the process really is ended: each of the three at the rename)
        for what in ["new", "head", "config"] {
            assert!(killed.contains(&(what, "rename")), "{killed:?} {failures:#?}");
        }
        assert!(failures.is_empty(), "{failures:#?}");
    }
}
