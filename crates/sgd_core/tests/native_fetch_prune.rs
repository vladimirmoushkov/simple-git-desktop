//! What a fetch does with the references the remote no longer has, against Git: the Fetch button beside
//! `git fetch --atomic`, the fetch inside a pull beside `git fetch`, each with and without a `reference-transaction` hook
//! (which takes another way through the engine). Git's own `pack-refs` runs in the middle, and somebody else holds the lock.

mod common;

use common::{Sandbox, run};
use sgd_core::native_write::{lock_held, set_failpoint};
use sgd_core::{Cancel, Git};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

fn native() -> Git {
    common::git_executable();
    common::native(vec![("GIT_CONFIG_NOSYSTEM".to_string(), "1".to_string())])
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Way {
    /// The fetch inside a pull; otherwise the Fetch.
    pull: bool,
    hook: bool,
}

const WAYS: [Way; 4] = [
    Way { pull: false, hook: false },
    Way { pull: false, hook: true },
    Way { pull: true, hook: false },
    Way { pull: true, hook: true },
];

fn try_git(directory: &Path, args: &[&str]) -> (bool, String) {
    let output = common::command().current_dir(directory).args(args).env("LC_ALL", "C").output().expect("run Git");
    (output.status.success(), String::from_utf8_lossy(&output.stderr).into_owned())
}

fn git_fetches(clone: &Path, way: Way) -> (bool, String) {
    try_git(clone, if way.pull { &["fetch", "--quiet"] } else { &["fetch", "--quiet", "--atomic"] })
}

fn engine_fetches(clone: &Path, way: Way) -> anyhow::Result<()> {
    let git = native();
    let location = git.open(clone).expect("open the clone");
    match way.pull {
        true => git.pull_with_progress(&location, None, &Cancel::new(), None).map(|_| ()),
        false => git.fetch(&location, &Cancel::new(), None).map(|_| ()),
    }
}

/// A server with `branches`, and two clones that prune: Git's and the engine's.
struct Twins {
    server: PathBuf,
    git: PathBuf,
    ours: PathBuf,
    sandbox: Sandbox,
}

fn twins(name: &str, way: Way, branches: &[&str], prepare: impl Fn(&Path)) -> Twins {
    let sandbox = Sandbox::new(&format!("prune_{name}_{}{}", u8::from(way.pull), u8::from(way.hook)));
    let server = sandbox.init("server");
    sandbox.write(&server, "a.txt", "a\n");
    sandbox.commit(&server, "one");
    let (git, ours) = (sandbox.path(&["git"]), sandbox.path(&["ours"]));
    for clone in [&git, &ours] {
        run(&sandbox.root, &["clone", "--quiet", "--no-hardlinks", server.to_str().unwrap(), clone.to_str().unwrap()]);
        run(clone, &["config", "user.name", "Test"]);
        run(clone, &["config", "user.email", "test@example.com"]);
        run(clone, &["config", "fetch.prune", "true"]);
    }
    // fetched after the clone: loose references with a reflog each
    for branch in branches {
        run(&server, &["branch", branch]);
    }
    for clone in [&git, &ours] {
        run(clone, &["fetch", "--quiet"]);
        prepare(clone);
        if way.hook {
            common::write_hook(clone.join(".git/hooks/reference-transaction"), "#!/bin/sh\ncat >/dev/null\nexit 0\n")
                .unwrap();
        }
    }
    Twins { server, git, ours, sandbox }
}

impl Twins {
    fn server_moves(&self) {
        self.sandbox.write(&self.server, "m.txt", "m\n");
        self.sandbox.commit(&self.server, "main moves");
    }
}

/// The files of the remote's references and of their reflogs (without the times), `packed-refs`, and what Git lists.
fn state(clone: &Path) -> BTreeMap<String, String> {
    fn walk(base: &Path, at: &Path, out: &mut BTreeMap<String, String>) {
        for entry in std::fs::read_dir(at).into_iter().flatten().flatten() {
            let (path, name) = (entry.path(), entry.path().strip_prefix(base).unwrap().display().to_string());
            if path.is_dir() {
                out.insert(format!("{name}/"), String::new());
                walk(base, &path, out);
            } else {
                let text = std::fs::read_to_string(&path).unwrap();
                let shown: Vec<String> = text
                    .lines()
                    .map(|line| match line.split_once('\t') {
                        Some((ids, message)) => {
                            // (the command before the colon is `fetch --atomic` in one and `fetch origin` in the other)
                            format!("{} {}", ids.get(..81).unwrap_or(ids), message.rsplit(": ").next().unwrap())
                        }
                        // (a line without a message has no tab: its time is left out, too)
                        None if line.len() > 81 => line[..81].to_string(),
                        None => line.to_string(),
                    })
                    .collect();
                out.insert(name, shown.join("\n"));
            }
        }
    }
    let folder = clone.join(".git");
    let mut out = BTreeMap::new();
    walk(&folder, &folder.join("refs/remotes"), &mut out);
    walk(&folder, &folder.join("logs/refs/remotes"), &mut out);
    out.insert("packed-refs".into(), std::fs::read_to_string(folder.join("packed-refs")).unwrap_or_default());
    out.insert("for-each-ref".into(), run(clone, &["for-each-ref", "refs/remotes", "refs/tags"]));
    out
}

fn differences(git: &BTreeMap<String, String>, ours: &BTreeMap<String, String>) -> Vec<String> {
    let names: std::collections::BTreeSet<&String> = git.keys().chain(ours.keys()).collect();
    names
        .into_iter()
        .filter(|name| git.get(*name) != ours.get(*name))
        .map(|name| format!("{name}: git {:?}, ours {:?}", git.get(name), ours.get(name)))
        .collect()
}

fn no_lock_is_left(clone: &Path) {
    let left = run(clone, &["ls-files", "--others", "--", "."]);
    assert!(left.is_empty(), "{left}");
    for name in ["packed-refs.lock", "packed-refs.new"] {
        assert!(!clone.join(".git").join(name).exists(), "{name} is left");
    }
    assert!(!state(clone).keys().any(|name| name.ends_with(".lock")), "{:?}", state(clone).keys());
}

/// Loose, packed, and packed at an older commit and loose since; in folders and not; the last one of a folder too.
#[test]
fn a_prune_leaves_what_git_leaves() {
    let mut wrong = Vec::new();
    for way in WAYS {
        for packing in ["loose", "packed", "both"] {
            let twins = twins(
                &format!("leaves_{packing}"),
                way,
                &["x1", "team/x2", "team/deep/x3", "keep", "gone/x4"],
                |clone| {
                    if packing != "loose" {
                        run(clone, &["pack-refs", "--all"]);
                    }
                },
            );
            if packing == "both" {
                run(&twins.server, &["branch", "-f", "x1", "HEAD"]);
                twins.server_moves();
                run(&twins.server, &["branch", "-f", "x1", "HEAD"]);
                run(&twins.server, &["branch", "-f", "team/x2", "HEAD"]);
                for clone in [&twins.git, &twins.ours] {
                    run(clone, &["fetch", "--quiet"]);
                }
            }
            for branch in ["x1", "team/x2", "team/deep/x3", "gone/x4"] {
                run(&twins.server, &["branch", "-D", branch]);
            }
            twins.server_moves();
            let (worked, said) = git_fetches(&twins.git, way);
            assert!(worked, "{way:?}: {said}");
            engine_fetches(&twins.ours, way).unwrap_or_else(|error| panic!("{way:?} {packing}: {error:#}"));
            for difference in differences(&state(&twins.git), &state(&twins.ours)) {
                wrong.push(format!("{way:?} {packing}: {difference}"));
            }
            no_lock_is_left(&twins.ours);
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// `a` goes and `a/b` comes, or the other way round: the old name is in the way of the new one.
#[test]
fn a_name_that_becomes_a_folder_or_back_is_fetched_as_git_does() {
    let mut wrong = Vec::new();
    for way in WAYS {
        for (old, new) in [("a", "a/b"), ("a/b", "a")] {
            for packed in [false, true] {
                let what = format!("{way:?} {old} to {new}, packed {packed}");
                let twins = twins(&format!("folder{}{}", old.len(), u8::from(packed)), way, &[old], |clone| {
                    if packed {
                        run(clone, &["pack-refs", "--all"]);
                    }
                });
                run(&twins.server, &["branch", "-D", old]);
                run(&twins.server, &["branch", new]);
                let (worked, said) = git_fetches(&twins.git, way);
                let ours = engine_fetches(&twins.ours, way);
                if worked != ours.is_ok() {
                    wrong.push(format!("{what}: git {worked} {said}, ours {ours:?}"));
                }
                let listed = |clone: &Path| run(clone, &["for-each-ref", "refs/remotes"]);
                if listed(&twins.git) != listed(&twins.ours) {
                    wrong.push(format!("{what}: git\n{}ours\n{}", listed(&twins.git), listed(&twins.ours)));
                }
                no_lock_is_left(&twins.ours);
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Git packs the references just before the files of the pruned ones go: none comes back, and Git gives way. `packed-refs`
/// is written once, not once for each name.
#[test]
fn a_pack_during_a_prune_brings_no_branch_back_and_the_file_is_written_once() {
    for way in WAYS {
        for packed in [false, true] {
            let names: Vec<String> = (0..40).map(|n| format!("p{n}")).collect();
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            let twins = twins(&format!("race{}", u8::from(packed)), way, &names, |clone| {
                if packed {
                    run(clone, &["pack-refs", "--all"]);
                }
            });
            for name in &names {
                run(&twins.server, &["branch", "-D", name]);
            }
            twins.server_moves();
            let (writes, packing) = (Rc::new(Cell::new(0)), Rc::new(RefCell::new(None)));
            let (count, answer, clone) = (writes.clone(), packing.clone(), twins.ours.clone());
            set_failpoint(Some(Box::new(move |name| {
                if name == "packed-refs:write" {
                    count.set(count.get() + 1);
                }
                if name == "delete-ref:loose" && answer.borrow().is_none() {
                    *answer.borrow_mut() = Some(try_git(&clone, &["pack-refs", "--all"]));
                }
                None
            })));
            let fetched = engine_fetches(&twins.ours, way);
            set_failpoint(None);
            fetched.unwrap_or_else(|error| panic!("{way:?}: {error:#}"));
            let (packs, said) = packing.borrow_mut().take().expect("the step before the files go");
            let left = run(&twins.ours, &["for-each-ref", "--format=%(refname)", "refs/remotes/origin/p*"]);
            assert_eq!(left, "", "{way:?}, packed {packed}: back again");
            assert!(!packs && said.contains("packed-refs.lock"), "{way:?}: Git gives way: {said}");
            assert_eq!(writes.get(), usize::from(packed), "{way:?}, packed {packed}: writes of packed-refs");
            no_lock_is_left(&twins.ours);
            run(&twins.ours, &["pack-refs", "--all"]);
            assert_eq!(run(&twins.ours, &["for-each-ref", "--format=%(refname)", "refs/remotes/origin/p*"]), "");
        }
    }
}

/// `packed-refs.lock` is somebody else's, or `packed-refs` cannot be read: refused by name. The Fetch writes nothing at all.
#[test]
fn a_prune_that_cannot_have_packed_refs_changes_nothing() {
    for way in WAYS {
        for held in [true, false] {
            let twins = twins(&format!("held{}", u8::from(held)), way, &["x1", "x2"], |_| {});
            run(&twins.server, &["branch", "-D", "x1"]);
            run(&twins.server, &["branch", "new"]);
            twins.server_moves();
            let before = state(&twins.ours);
            let lock = twins.ours.join(".git/packed-refs.lock");
            if held {
                std::fs::write(&lock, "").unwrap();
            } else {
                set_failpoint(Some(Box::new(|name| (name == "delete-ref:read-packed").then_some(false))));
            }
            let error = engine_fetches(&twins.ours, way);
            set_failpoint(None);
            let error = error.expect_err("refused");
            assert!(format!("{error:#}").contains("packed-refs"), "{way:?}: {error:#}");
            assert_eq!(lock_held(&error).is_some(), held, "{way:?}: {error:#}");
            let _ = std::fs::remove_file(&lock);
            assert_eq!(state(&twins.ours), before, "{way:?}, held {held}");
            // and the next fetch finishes
            engine_fetches(&twins.ours, way).unwrap();
            assert_eq!(run(&twins.ours, &["for-each-ref", "refs/remotes/origin/x1"]), "");
        }
    }
}

/// `core.packedRefsTimeout`: milliseconds to wait for another writer, 0 for none, a second when it is not set.
#[test]
fn the_wait_for_packed_refs_is_the_one_that_is_set() {
    let way = WAYS[0];
    for (setting, works) in [(None, false), (Some("0"), false), (Some("60000"), true), (Some("-1"), true)] {
        let twins = twins(&format!("wait{}", setting.unwrap_or("none")), way, &["x1"], |clone| {
            if let Some(value) = setting {
                run(clone, &["config", "core.packedRefsTimeout", value]);
            }
        });
        run(&twins.server, &["branch", "-D", "x1"]);
        let lock = twins.ours.join(".git/packed-refs.lock");
        std::fs::write(&lock, "").unwrap();
        let (sent, done) = std::sync::mpsc::channel::<()>();
        let writer = works.then(|| {
            let lock = lock.clone();
            std::thread::spawn(move || {
                // longer than the second without the setting; the other end is dropped when the fetch gave up
                let _ = done.recv_timeout(Duration::from_millis(2500));
                std::fs::remove_file(lock).unwrap();
            })
        });
        let outcome = engine_fetches(&twins.ours, way);
        drop(sent);
        if let Some(writer) = writer {
            writer.join().unwrap();
        }
        assert_eq!(outcome.is_ok(), works, "{setting:?}: {outcome:?}");
    }
}

/// The same with SHA-256 names.
#[test]
fn with_sha256_names() {
    common::again_with_sha256_names(&[]);
}
