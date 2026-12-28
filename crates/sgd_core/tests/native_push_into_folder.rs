//! A push into a folder gives a reference a new value only when all is there that the value leads to. A shallow folder took a
//! branch that began at a commit it doesn't have: the push was told as a success, and the folder was broken. Each case is pushed
//! by Git too: the answer, the references, the folder's shallow list and what is stored have to be the same.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::{Cancel, Progress};
use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use support::*;

const MISSING: &str = "missing necessary objects";
const SHALLOW: &str = "shallow update not allowed";

struct World {
    sandbox: Sandbox,
    /// The four commits of `main` in `work`, each with a file of its own.
    ids: Vec<String>,
}

fn commit(at: &Path, name: &str) -> String {
    write(at, name, &format!("{name}\n").repeat(30));
    git_ok(at, &["add", "-A"]);
    git_dated_ok(at, T0, &["commit", "-q", "-m", name]);
    git_ok(at, &["rev-parse", "HEAD"]).trim().to_string()
}

impl World {
    fn new(name: &str) -> World {
        let sandbox = Sandbox::new(name);
        let work = sandbox.path("work");
        std::fs::create_dir_all(&work).unwrap();
        git_ok(&work, &["init", "-q", "--initial-branch=main"]);
        let ids = ["c1", "c2", "c3", "c4"].map(|name| commit(&work, name)).to_vec();
        World { sandbox, ids }
    }

    fn work(&self) -> PathBuf {
        self.sandbox.path("work")
    }

    /// A clone of `work` over the protocol, with `more` options.
    fn clone(&self, to: &str, more: &[&str]) -> PathBuf {
        let from =
            format!("file://{}{}", if cfg!(windows) { "/" } else { "" }, self.work().display()).replace('\\', "/");
        git_ok(&self.sandbox.root, &[&["clone", "-q"][..], more, &[&from, to]].concat());
        self.sandbox.path(to)
    }

    /// The receiving folder, with the newest `depth` commits (0: all).
    fn folder(&self, depth: usize) -> PathBuf {
        let depth = (depth > 0).then(|| format!("--depth={depth}"));
        let options: Vec<&str> = ["--bare"].into_iter().chain(depth.as_deref()).collect();
        let folder = self.clone("to.git", &options);
        git_ok(&self.work(), &["remote", "add", "origin", folder.to_str().unwrap()]);
        folder
    }

    /// `main` gets a merge of a branch that began at the second commit.
    fn merge_older(&self) {
        let work = self.work();
        git_ok(&work, &["switch", "-q", "-c", "side", &self.ids[1]]);
        commit(&work, "side");
        git_ok(&work, &["switch", "-q", "main"]);
        git_dated_ok(&work, T0, &["merge", "-q", "--no-ff", "-m", "merge", "side"]);
    }

    /// A shallow clone of `work` that pushes to `folder`.
    fn shallow(&self, depth: usize, folder: &Path) -> PathBuf {
        let clone = self.clone("shallow", &[&format!("--depth={depth}")]);
        git_ok(&clone, &["remote", "set-url", "origin", folder.to_str().unwrap()]);
        clone
    }

    fn tag(&self, name: &str, at: usize) {
        git_dated_ok(&self.work(), T0, &["tag", "-a", "-m", "x", name, &self.ids[at]]);
    }
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let to = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy(&entry.path(), &to);
        } else {
            std::fs::copy(entry.path(), to).unwrap();
        }
    }
}

fn feed(git: &Path, args: &[&str], bytes: &[u8]) {
    let mut command = common::command();
    let mut child = command.current_dir(git).args(args).stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(bytes).unwrap();
    assert!(child.wait().unwrap().success(), "{args:?}");
}

/// Every object by itself in a file, and `id` gone.
fn lose(git: &Path, id: &str) {
    let packs = git.join("objects").join("pack");
    let aside = git.join("aside");
    std::fs::create_dir_all(&aside).unwrap();
    for entry in std::fs::read_dir(&packs).unwrap().flatten() {
        std::fs::rename(entry.path(), aside.join(entry.file_name())).unwrap();
    }
    for entry in
        std::fs::read_dir(&aside).unwrap().flatten().filter(|entry| entry.path().extension().unwrap() == "pack")
    {
        feed(git, &["unpack-objects", "-q"], &std::fs::read(entry.path()).unwrap());
    }
    let file = git.join("objects").join(&id[..2]).join(&id[2..]);
    let mut may = std::fs::metadata(&file).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    may.set_readonly(false);
    std::fs::set_permissions(&file, may).unwrap();
    std::fs::remove_file(file).unwrap();
}

fn at(folder: &Path, what: &str) -> String {
    git_ok(folder, &["rev-parse", what]).trim().to_string()
}

#[derive(Debug, PartialEq)]
struct State {
    references: String,
    shallow: Option<String>,
    objects: BTreeSet<String>,
    /// What lies in `objects` beside the objects.
    others: Vec<String>,
}

fn state(folder: &Path) -> State {
    let objects = git_ok(folder, &["cat-file", "--batch-all-objects", "--batch-check=%(objectname)"]);
    let mut others: Vec<String> = std::fs::read_dir(folder.join("objects"))
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().into_string().unwrap())
        .filter(|name| name.len() != 2)
        .collect();
    others.sort();
    State {
        references: git_ok(folder, &["for-each-ref", "--format=%(refname) %(objectname)"]),
        shallow: std::fs::read_to_string(folder.join("shallow")).ok(),
        objects: objects.lines().map(String::from).collect(),
        others,
    }
}

/// What the case is: (what pushes, the folder it pushes to, the branch).
type Case = fn(&World) -> (PathBuf, PathBuf, &'static str);

/// (name, case, the reason Git gives for one that it rejects)
const CASES: &[(&str, Case, Option<&str>)] = &[
    ("a merge of an older branch", |w| (w.folder(1), w.merge_older()).0.into_case(w, "main"), Some(MISSING)),
    ("one commit more", |w| (w.folder(1), commit(&w.work(), "c5")).0.into_case(w, "main"), None),
    (
        "a new branch from an older commit",
        |w| {
            let folder = w.folder(1);
            git_ok(&w.work(), &["switch", "-q", "-c", "new", &w.ids[1]]);
            commit(&w.work(), "n");
            folder.into_case(w, "new")
        },
        Some(MISSING),
    ),
    (
        "a branch at an older commit",
        |w| {
            let folder = w.folder(1);
            git_ok(&w.work(), &["branch", "old", &w.ids[1]]);
            folder.into_case(w, "old")
        },
        Some(MISSING),
    ),
    (
        "a file of the old history again",
        |w| {
            git_ok(&w.work(), &["rm", "-q", "c1"]);
            git_dated_ok(&w.work(), T0, &["commit", "-q", "-m", "without"]);
            let folder = w.folder(1);
            commit(&w.work(), "c1");
            folder.into_case(w, "main")
        },
        None,
    ),
    (
        "the older commit is there, without its history",
        |w| {
            let folder = w.folder(1);
            w.merge_older();
            let text = git_ok(&w.work(), &["cat-file", "commit", &w.ids[1]]);
            feed(&folder, &["hash-object", "-w", "-t", "commit", "--stdin"], text.as_bytes());
            folder.into_case(w, "main")
        },
        Some(MISSING),
    ),
    (
        "a branch, and a tag on an older commit",
        |w| {
            let folder = w.folder(1);
            git_ok(&w.work(), &["config", "push.followTags", "true"]);
            commit(&w.work(), "c5");
            w.tag("old", 1);
            folder.into_case(w, "main")
        },
        Some(MISSING),
    ),
    (
        "a merge of an older branch, and a tag on a commit that is there",
        |w| {
            let folder = w.folder(1);
            git_ok(&w.work(), &["config", "push.followTags", "true"]);
            w.merge_older();
            w.tag("tip", 3);
            folder.into_case(w, "main")
        },
        Some(MISSING),
    ),
    (
        "from a shallow clone into the whole",
        |w| {
            let folder = w.folder(0);
            let shallow = w.shallow(1, &folder);
            commit(&shallow, "n");
            (shallow, folder, "main")
        },
        None,
    ),
    (
        "from a shallow clone into an empty folder",
        |w| {
            let folder = w.sandbox.path("to.git");
            git_ok(&w.sandbox.root, &["init", "-q", "--bare", "to.git"]);
            let shallow = w.shallow(1, &folder);
            commit(&shallow, "n");
            (shallow, folder, "main")
        },
        Some(SHALLOW),
    ),
    (
        "from a shallow clone with tags into an empty folder",
        |w| {
            let folder = w.sandbox.path("to.git");
            git_ok(&w.sandbox.root, &["init", "-q", "--bare", "to.git"]);
            let shallow = w.shallow(1, &folder);
            git_ok(&shallow, &["config", "push.followTags", "true"]);
            git_dated_ok(&shallow, T0, &["tag", "-a", "-m", "x", "tip"]);
            (shallow, folder, "main")
        },
        Some(SHALLOW),
    ),
    (
        "from a shallow clone, and the folder is behind it",
        |w| {
            git_ok(&w.work(), &["branch", "early", &w.ids[1]]);
            let folder = w.clone("to.git", &["--bare", "--single-branch", "--branch=early"]);
            let shallow = w.shallow(1, &folder);
            commit(&shallow, "n");
            (shallow, folder, "main")
        },
        Some(SHALLOW),
    ),
    ("both shallow", |w| both_shallow(w, 1, 1), None),
    ("both shallow, the folder has more", |w| both_shallow(w, 2, 1), None),
    ("both shallow, the folder has less", |w| both_shallow(w, 1, 2), None),
    (
        "a folder with grafts",
        |w| {
            let folder = w.folder(0);
            std::fs::create_dir_all(folder.join("info")).unwrap();
            std::fs::write(folder.join("info").join("grafts"), format!("{}\n", w.ids[3])).unwrap();
            w.merge_older();
            folder.into_case(w, "main")
        },
        None,
    ),
    (
        "a folder with a replaced commit",
        |w| {
            let folder = w.folder(0);
            let tree = format!("{}^{{tree}}", w.ids[3]);
            let other = git_dated_ok(&folder, T0, &["commit-tree", "-m", "other", &tree]);
            git_ok(&folder, &["replace", &w.ids[3], other.trim()]);
            commit(&w.work(), "c5");
            folder.into_case(w, "main")
        },
        None,
    ),
    (
        "a partial folder",
        |w| {
            git_ok(&w.work(), &["config", "uploadpack.allowFilter", "true"]);
            let folder = w.clone("to.git", &["--bare", "--filter=blob:none"]);
            git_ok(&w.work(), &["remote", "add", "origin", folder.to_str().unwrap()]);
            commit(&w.work(), "c5");
            folder.into_case(w, "main")
        },
        None,
    ),
    (
        "objects that only the folder's alternate has",
        |w| {
            let folder = w.folder(0);
            let whole = w.sandbox.path("whole.git");
            std::fs::rename(&folder, &whole).unwrap();
            let paths = [whole.to_str().unwrap(), folder.to_str().unwrap()];
            git_ok(&w.sandbox.root, &["clone", "-q", "--bare", "--shared", paths[0], paths[1]]);
            w.merge_older();
            folder.into_case(w, "main")
        },
        None,
    ),
    (
        "a branch at a commit that is there",
        |w| {
            let folder = w.folder(0);
            git_ok(&w.work(), &["branch", "old", &w.ids[1]]);
            folder.into_case(w, "old")
        },
        None,
    ),
    (
        "all of it into an empty folder",
        |w| {
            git_ok(&w.sandbox.root, &["init", "-q", "--bare", "to.git"]);
            let folder = w.sandbox.path("to.git");
            git_ok(&w.work(), &["remote", "add", "origin", folder.to_str().unwrap()]);
            w.merge_older();
            folder.into_case(w, "main")
        },
        None,
    ),
    (
        "a new file is missing here",
        |w| {
            let folder = w.folder(0);
            commit(&w.work(), "c5");
            let git = w.work().join(".git");
            lose(&git, &at(&git, "HEAD:c5"));
            folder.into_case(w, "main")
        },
        Some(""),
    ),
    (
        "a new commit is missing here",
        |w| {
            let folder = w.folder(0);
            let middle = commit(&w.work(), "c5");
            commit(&w.work(), "c6");
            lose(&w.work().join(".git"), &middle);
            folder.into_case(w, "main")
        },
        Some(""),
    ),
    // (the folder was broken before, behind its own branch)
    (
        "the folder lacks an old file",
        |w| {
            let folder = w.folder(0);
            commit(&w.work(), "c5");
            lose(&folder, &at(&folder, "main:c1"));
            folder.into_case(w, "main")
        },
        None,
    ),
    (
        "the folder lacks an old commit",
        |w| {
            let folder = w.folder(0);
            commit(&w.work(), "c5");
            lose(&folder, &w.ids[1]);
            folder.into_case(w, "main")
        },
        None,
    ),
];

trait IntoCase {
    fn into_case(self, world: &World, branch: &'static str) -> (PathBuf, PathBuf, &'static str);
}

impl IntoCase for PathBuf {
    /// `work` pushes into it.
    fn into_case(self, world: &World, branch: &'static str) -> (PathBuf, PathBuf, &'static str) {
        (world.work(), self, branch)
    }
}

fn both_shallow(world: &World, folder: usize, clone: usize) -> (PathBuf, PathBuf, &'static str) {
    let folder = world.folder(folder);
    let shallow = world.shallow(clone, &folder);
    commit(&shallow, "n");
    (shallow, folder, "main")
}

#[test]
fn a_reference_gets_no_value_that_leads_to_what_is_not_there() {
    let mut differ = Vec::new();
    for (name, case, reason) in CASES {
        let world = World::new("push-into-folder");
        let (work, folder, branch) = case(&world);
        // (the same for Git, at the same address)
        let before = state(&folder);
        let aside = world.sandbox.path("aside.git");
        copy(&folder, &aside);
        let git = git_try(&work, &["push", "origin", branch]);
        let theirs = (state(&folder), git_try(&folder, &["fsck"]).code);
        let of_git = world.sandbox.path("of-git.git");
        std::fs::rename(&folder, &of_git).unwrap();
        std::fs::rename(&aside, &folder).unwrap();
        for tracking in git_ok(&work, &["for-each-ref", "--format=%(refname)", "refs/remotes"]).lines() {
            git_ok(&work, &["update-ref", "-d", tracking]);
        }

        let done = native().push(&location(&work), branch, Some("origin"), None).map_err(|error| format!("{error:#}"));
        let ours = (state(&folder), git_try(&folder, &["fsck"]).code);
        println!(
            "EVIDENCE|{name}: Git {} fsck {}, ours {done:?} fsck {}, stored {} and {}",
            git.ok(),
            theirs.1,
            ours.1,
            theirs.0.objects.len() - before.objects.len(),
            ours.0.objects.len() - before.objects.len()
        );
        assert_eq!(git.ok(), reason.is_none(), "{name}: Git: {}", git.text());
        if done.is_ok() != git.ok() || ours != theirs {
            differ.push(format!("{name}: ours {done:?} {ours:#?}\nGit's {} {theirs:#?}", git.text()));
        }
        if let (Err(error), Some(reason)) = (&done, reason) {
            assert!(git.text().contains(reason), "{name}: Git: {}", git.text());
            if !error.contains(reason) {
                differ.push(format!("{name}: {reason} is not in: {error}"));
            }
        }
    }
    assert!(differ.is_empty(), "{} differ:\n{}", differ.len(), differ.join("\n\n"));
}

/// The folder with `main` one commit behind `work`, and the name of the pack that the push of it stores.
fn one_behind(world: &World) -> (PathBuf, String) {
    let folder = world.folder(0);
    commit(&world.work(), "c5");
    let other = world.sandbox.path("other.git");
    copy(&folder, &other);
    let packs = |at: &Path| -> BTreeSet<String> {
        let names = std::fs::read_dir(at.join("objects").join("pack")).unwrap().flatten();
        names.map(|entry| entry.file_name().into_string().unwrap()).filter(|name| name.ends_with(".pack")).collect()
    };
    let url = |to: &Path| git_ok(&world.work(), &["remote", "set-url", "origin", to.to_str().unwrap()]);
    url(&other);
    native().push(&location(&world.work()), "main", Some("origin"), None).unwrap();
    url(&folder);
    git_ok(&world.work(), &["update-ref", "-d", "refs/remotes/origin/main"]);
    let new: Vec<String> = packs(&other).difference(&packs(&folder)).cloned().collect();
    let [name] = &new[..] else { panic!("{new:?}") };
    (folder, name.trim_end_matches(".pack").to_string())
}

/// The pack can't become the folder's: no reference changes, and no part of it stays.
#[test]
fn a_pack_that_cannot_be_put_in_place_changes_nothing() {
    for end in ["pack", "idx"] {
        let world = World::new("push-no-place");
        let (folder, name) = one_behind(&world);
        let place = folder.join("objects").join("pack").join(format!("{name}.{end}"));
        std::fs::create_dir_all(place.join("in the way")).unwrap();
        let before = state(&folder);
        let error = native().push(&location(&world.work()), "main", Some("origin"), None).unwrap_err();
        println!("{error:#}");
        assert!(sgd_core::push_unsure(&error).is_none(), "{error:#}");
        std::fs::remove_dir_all(&place).unwrap();
        assert_eq!(state(&folder), before, "{end}");
        let left = std::fs::read_dir(folder.join("objects").join("pack")).unwrap().flatten();
        assert_eq!(left.filter(|entry| entry.file_name().to_str().unwrap().starts_with(&name)).count(), 0, "{end}");
        native().push(&location(&world.work()), "main", Some("origin"), None).unwrap();
        git_ok(&folder, &["fsck", "--strict"]);
    }
}

/// A pack of the same name is there: whole, or damaged. A damaged one is replaced. libgit2 has looked at it before, so the first
/// push can be rejected all the same; the next one goes.
#[test]
fn a_pack_of_the_same_name_is_whole_afterwards() {
    for damaged in [false, true] {
        let world = World::new("push-same-pack");
        let (folder, name) = one_behind(&world);
        for end in ["pack", "idx"] {
            let file = |at: &str| world.sandbox.path(at).join("objects").join("pack").join(format!("{name}.{end}"));
            if damaged {
                std::fs::write(file("to.git"), "no pack").unwrap();
            } else {
                std::fs::copy(file("other.git"), file("to.git")).unwrap();
            }
        }
        let before = at(&folder, "main");
        if let Err(error) = native().push(&location(&world.work()), "main", Some("origin"), None) {
            assert!(damaged && at(&folder, "main") == before, "{error:#}");
        }
        native().push(&location(&world.work()), "main", Some("origin"), None).unwrap();
        git_ok(&folder, &["fsck", "--strict"]);
        assert_eq!(at(&folder, "main"), at(&world.work(), "main"), "damaged: {damaged}");
        assert!(!state(&folder).others.iter().any(|name| name.starts_with("tmp")));
    }
}

/// A person stops a push of a branch and two tags, at each thing it tells and at times in between (while objects are read,
/// compared, written, looked at). The references are written by this program itself, so it knows: either it was cancelled and the
/// folder is as before, with nothing left in it, or all went.
#[test]
fn a_cancelled_push_did_nothing_or_all() {
    let world = World::new("push-cancelled");
    let (folder, work) = (world.folder(0), world.work());
    git_ok(&work, &["config", "push.followTags", "true"]);
    let text = |turn: usize, file: usize| -> String {
        (0..3000).map(|line| format!("{file} {line} {}\n", if line % 40 == turn { turn } else { 9 })).collect()
    };
    for turn in 0..3 {
        (0..30).for_each(|file| write(&work, &format!("big{file}"), &text(turn, file)));
        git_ok(&work, &["add", "-A"]);
        git_dated_ok(&work, T0, &["commit", "-q", "-m", "big"]);
        if turn > 0 {
            git_dated_ok(&work, T0, &["tag", "-a", "-m", "x", &format!("t{turn}")]);
        }
    }
    let kept = world.sandbox.path("kept.git");
    copy(&folder, &kept);
    let before = state(&folder);
    let push = |cancel: &Cancel, progress: &dyn Fn(Progress)| {
        std::fs::remove_dir_all(&folder).unwrap();
        copy(&kept, &folder);
        let _ = git_try(&work, &["update-ref", "-d", "refs/remotes/origin/main"]);
        let start = std::time::Instant::now();
        let done = native().push_with_progress(&location(&work), "main", Some("origin"), Some(progress), cancel, None);
        (done, start.elapsed())
    };
    let phases = std::cell::RefCell::new(Vec::new());
    let (done, whole) = push(&Cancel::new(), &|now| phases.borrow_mut().push(now.phase));
    done.unwrap();
    let after = state(&folder);
    assert_eq!(after.references.lines().count(), before.references.lines().count() + 2);
    let phases = phases.into_inner();

    let mut cancelled = 0;
    let mut check = |when: String, done: anyhow::Result<()>| {
        let now = state(&folder);
        match done {
            Ok(()) => {
                assert_eq!((now.references, now.others), (after.references.clone(), after.others.clone()), "{when}")
            }
            Err(error) => {
                cancelled += 1;
                assert!(sgd_core::is_cancelled(&error), "{when}: {error:#}");
                assert!(sgd_core::push_unsure(&error).is_none(), "{when}: {error:#}");
                assert_eq!(now, before, "{when}");
            }
        }
    };
    let steps = phases.len();
    for step in (0..steps).step_by(steps.div_ceil(25)) {
        let (cancel, count) = (Cancel::new(), std::cell::Cell::new(0));
        let (done, _) = push(&cancel, &|_| {
            if count.replace(count.get() + 1) == step {
                cancel.cancel();
            }
        });
        check(format!("at {step} of {steps}, {}", phases[step]), done);
    }
    for part in 0..40u32 {
        let cancel = Cancel::new();
        let other = cancel.clone();
        let timer = std::thread::spawn(move || {
            std::thread::sleep(whole * part / 36);
            other.cancel();
        });
        let (done, _) = push(&cancel, &|_| {});
        timer.join().unwrap();
        check(format!("after {part} parts of 36 of {whole:?}"), done);
    }
    phases.iter().collect::<BTreeSet<_>>().iter().for_each(|phase| println!("EVIDENCE|{phase}"));
    println!("EVIDENCE|{steps} steps, {whole:?}, {cancelled} cancelled");
    assert!(cancelled > 10, "{cancelled}");
}

/// Of a branch and two tags the folder can't take one, because its lock is held: the others are written, and the person is told
/// which went and which didn't, not that something may have arrived.
#[test]
fn what_went_of_several_is_said() {
    for (held, went) in [("refs/tags/t1", "main"), ("refs/heads/main", "t1")] {
        let world = World::new("push-some");
        let (folder, work) = (world.folder(1), world.work());
        git_ok(&work, &["config", "push.followTags", "true"]);
        commit(&work, "more");
        for tag in ["t1", "t2"] {
            git_dated_ok(&work, T0, &["tag", "-a", "-m", "x", tag]);
        }
        let before = state(&folder);
        let lock = folder.join(format!("{held}.lock"));
        std::fs::create_dir_all(lock.parent().unwrap()).unwrap();
        std::fs::write(&lock, "").unwrap();
        let error = native()
            .push_with_progress(&location(&work), "main", Some("origin"), None, &Cancel::new(), None)
            .unwrap_err();
        let said = format!("{error:#}");
        println!(
            "EVIDENCE|{held} is held: {}",
            said.replace(&world.sandbox.path("").display().to_string(), "").replace('\n', " / ")
        );
        let id = |repo: &Path, name: &str| git_try(repo, &["rev-parse", "-q", "--verify", name]).stdout;
        for name in ["refs/heads/main", "refs/tags/t1", "refs/tags/t2"] {
            let took = id(&folder, name) == id(&work, name);
            assert_eq!(took, name != held, "{name}");
        }
        assert!(sgd_core::push_unsure(&error).is_none(), "{said}");
        assert!(said.contains(&format!("-> {} (", held.rsplit('/').next().unwrap())), "{said}");
        assert!(
            said.lines().any(|line| !line.contains("rejected") && line.contains(went) && line.contains("t2")),
            "{said}"
        );
        assert_eq!(state(&folder).others, [before.others, vec![]].concat(), "{said}");
    }
}

/// The folder is a partial clone. What it lacks is excused when an object from its promisor remote names it: files always, but
/// without folders (`tree:0`) nothing names the files of a pushed folder that didn't change, so also an ordinary commit is
/// rejected there, until the folder has read the last state.
#[test]
fn into_a_partial_folder() {
    type Shape = (&'static str, fn(&World));
    let shapes: [Shape; 5] = [
        ("a file more", |w| {
            commit(&w.work(), "c5");
        }),
        ("a merge of an older branch", World::merge_older),
        ("other files only", |w| {
            git_ok(&w.work(), &["rm", "-rq", "."]);
            commit(&w.work(), "c5");
        }),
        ("no change", |w| {
            git_dated_ok(&w.work(), T0, &["commit", "-q", "--allow-empty", "-m", "empty"]);
        }),
        ("a file of the old state again", |w| {
            git_ok(&w.work(), &["rm", "-q", "c1"]);
            commit(&w.work(), "c5");
            git_ok(&w.work(), &["checkout", "-q", &w.ids[0], "--", "c1"]);
            git_dated_ok(&w.work(), T0, &["commit", "-q", "-m", "again"]);
        }),
    ];
    let mut differ = Vec::new();
    let mut rejected = 0;
    for filter in ["blob:none", "tree:0"] {
        for read_before in [false, true] {
            for (shape, change) in &shapes {
                let sides = [false, true].map(|ours| {
                    let world = World::new("push-partial");
                    let work = world.work();
                    // (the promisor remote: it doesn't have what is pushed, and Git asks it for the base of a delta)
                    let from = world.clone("from.git", &["--bare"]);
                    git_ok(&from, &["config", "uploadpack.allowFilter", "true"]);
                    git_ok(&from, &["config", "uploadpack.allowAnySHA1InWant", "true"]);
                    let folder = world.sandbox.path("to.git");
                    let url =
                        format!("file://{}{}", if cfg!(windows) { "/" } else { "" }, from.display()).replace('\\', "/");
                    let filter = format!("--filter={filter}");
                    git_ok(&world.sandbox.root, &["clone", "-q", "--bare", &filter, &url, folder.to_str().unwrap()]);
                    if read_before {
                        for name in ["c1", "c2", "c3", "c4"] {
                            git_ok(&folder, &["cat-file", "-p", &format!("main:{name}")]);
                        }
                    }
                    git_ok(&work, &["remote", "add", "origin", folder.to_str().unwrap()]);
                    change(&world);
                    let (ok, text) = if ours {
                        let done = native().push(&location(&work), "main", Some("origin"), None);
                        (done.is_ok(), done.map_or_else(|error| format!("{error:#}"), |()| String::new()))
                    } else {
                        let out = git_try(&work, &["push", "origin", "main"]);
                        (out.ok(), out.text())
                    };
                    // (Git can stop before that look, at a delta whose base it can't fetch there)
                    let said = text.contains(MISSING) || (!ours && text.contains("(unpacker error)"));
                    assert!(ok || said, "{filter}, {shape}, ours {ours}: {text}");
                    assert_eq!(at(&folder, "main") == at(&work, "main"), ok, "{filter}, {shape}, ours {ours}");
                    // (looked at as it is: nothing is fetched any more)
                    std::fs::remove_dir_all(&from).unwrap();
                    (ok, git_try(&folder, &["fsck"]).code)
                });
                println!(
                    "EVIDENCE|{filter}|read before: {read_before}|{shape}: Git {:?}, ours {:?}",
                    sides[0], sides[1]
                );
                rejected += usize::from(!sides[0].0);
                if sides[0] != sides[1] {
                    differ.push(format!("{filter}, read before: {read_before}, {shape}: {sides:?}"));
                }
            }
        }
    }
    assert!(rejected > 1, "Git rejected {rejected}");
    assert!(differ.is_empty(), "{}", differ.join("\n"));
}

/// Between the list of the folder's references and the end of the push another program deletes a branch and what only it had.
/// The push counted on that.
#[cfg(unix)]
#[test]
fn what_is_deleted_in_the_folder_meanwhile_is_missed() {
    let mut answers = Vec::new();
    for ours in [false, true] {
        let world = World::new("push-meanwhile");
        let folder = world.folder(0);
        let work = world.work();
        git_ok(&work, &["branch", "-q", "tidied"]);
        git_ok(&work, &["switch", "-q", "tidied"]);
        commit(&work, "c5");
        git_ok(&work, &["push", "-q", "origin", "tidied"]);
        git_ok(&work, &["switch", "-q", "-c", "new"]);
        commit(&work, "c6");
        let to = folder.display();
        let script = format!(
            "#!/bin/sh\nunset GIT_DIR\n'{0}' -C '{to}' update-ref -d refs/heads/tidied\n'{0}' -C '{to}' prune --expire=now\n",
            common::git_executable().display()
        );
        common::write_hook(work.join(".git").join("hooks").join("pre-push"), script).unwrap();
        let (ok, text) = if ours {
            let done = native().push(&location(&work), "new", Some("origin"), None);
            (done.is_ok(), done.map_or_else(|error| format!("{error:#}"), |()| String::new()))
        } else {
            let out = git_try(&work, &["push", "origin", "new"]);
            (out.ok(), out.text())
        };
        // (Git's pack is made smaller by what the folder had, and can't be unpacked)
        assert!(!ok && text.contains(if ours { MISSING } else { "unpacker error" }), "ours: {ours}: {text}");
        git_ok(&folder, &["fsck", "--strict"]);
        answers.push(state(&folder));
    }
    assert_eq!(answers[0], answers[1]);
}

/// The other direction: a fetch from a shallow folder. When the cut is not in the history here, it must not become ours, also not
/// in a repository without any reference: the branch is left out, and that is said. Only a clone takes the cut over.
#[test]
fn a_fetch_from_a_shallow_folder_takes_no_cut_over() {
    let mut differ = Vec::new();
    for case in ["a whole clone", "detached behind the cut, no reference", "nothing yet"] {
        let world = World::new("fetch-from-shallow");
        let folder = world.folder(1);
        let [ours, theirs] = ["ours", "theirs"].map(|side| {
            if case == "nothing yet" {
                git_ok(&world.sandbox.root, &["init", "-q", "-b", "main", side]);
                let at = world.sandbox.path(side);
                git_ok(&at, &["remote", "add", "origin", folder.to_str().unwrap()]);
                return at;
            }
            let clone = world.clone(side, &[]);
            if case != "a whole clone" {
                git_ok(&clone, &["checkout", "-q", "--detach", &world.ids[1]]);
                for name in ["refs/heads/main", "refs/remotes/origin/main", "refs/remotes/origin/HEAD"] {
                    git_ok(&clone, &["update-ref", "--no-deref", "-d", name]);
                }
                git_ok(&clone, &["reflog", "expire", "--expire=all", "--all"]);
                git_ok(&clone, &["repack", "-adq"]);
                git_ok(&clone, &["prune", "--expire=now"]);
            }
            git_ok(&clone, &["remote", "set-url", "origin", folder.to_str().unwrap()]);
            clone
        });
        let look = |at: &Path| {
            let shallow = std::fs::read_to_string(at.join(".git").join("shallow")).ok();
            let refs = git_ok(at, &["for-each-ref", "--format=%(refname) %(objectname)"]);
            (refs, shallow, git_try(at, &["fsck"]).code)
        };
        let git = git_try(&theirs, &["fetch"]);
        let done = native().fetch_noticing(&location(&ours), None, &Cancel::new(), None);
        let done = done.map(|said| said.join("\n")).map_err(|error| format!("{error:#}"));
        println!("EVIDENCE|{case}: Git {}, ours {done:?}", git.text());
        assert_eq!(git.text().contains("shallow"), case != "a whole clone", "{case}: {}", git.text());
        match &done {
            Ok(said) if said.contains("only recent history") == (case != "a whole clone") => {}
            _ => differ.push(format!("{case}: {done:?}")),
        }
        if look(&ours) != look(&theirs) || look(&ours).1.is_some() {
            differ.push(format!("{case}: ours {:#?}\nGit's {:#?}", look(&ours), look(&theirs)));
        }

        git_ok(&world.sandbox.root, &["clone", "-q", "--no-local", folder.to_str().unwrap(), "their-clone"]);
        let clone = world.sandbox.path("our-clone");
        native().clone_repository(folder.to_str().unwrap(), &clone, &Cancel::new(), None).unwrap();
        assert!(look(&clone).1.is_some());
        assert_eq!(look(&clone), look(&world.sandbox.path("their-clone")), "{case}, a clone");
    }
    assert!(differ.is_empty(), "{}", differ.join("\n\n"));
}

/// Not a test: one push of `main` for measurements and for a push that is killed (`SGD_ONE_PUSH`: the repository).
#[test]
#[ignore = "a tool: it pushes the repository that SGD_ONE_PUSH names"]
fn one_push() {
    let Some(work) = std::env::var_os("SGD_ONE_PUSH") else { return };
    let git = native();
    let at = location(Path::new(&work));
    let start = std::time::Instant::now();
    let done = git.push(&at, "main", Some("origin"), None);
    println!(
        "ONE_PUSH|{:.3}|{}",
        start.elapsed().as_secs_f64() * 1000.0,
        done.map_or_else(|e| format!("{e:#}"), |()| "ok".into())
    );
}

/// The folder has more tags than the push reads the folders of, each on a commit of its own, half of them with a text of their
/// own. The new commits have files that only a tag leads to, the newest and the oldest one, and go on from a third.
#[test]
fn beside_many_tags() {
    let sides = [false, true].map(|ours| {
        let world = World::new("push-tags");
        let (folder, work) = (world.folder(0), world.work());
        let mut text = String::new();
        for number in 0..250 {
            let when = 1_500_000_000 + number * 60;
            text += &format!("commit refs/heads/aside\ncommitter P <p@example.com> {when} +0000\ndata 1\nm\n");
            text += &format!("from {}\nM 100644 inline tagged/{number}\ndata 9\ntext {number:03}\n\n", world.ids[1]);
            text += &if number % 2 == 0 {
                format!("reset refs/tags/t{number}\nfrom refs/heads/aside\n\n")
            } else {
                format!(
                    "tag t{number}\nfrom refs/heads/aside\ntagger P <p@example.com> {when} +0000\ndata 1\nt\nreset refs/heads/aside\n\n"
                )
            };
        }
        feed(&work, &["fast-import", "--quiet", "--force"], text.as_bytes());
        git_ok(&work, &["push", "-q", "origin", "--tags"]);
        for tag in ["t0", "t249"] {
            let name = format!("tagged/{}", &tag[1..]);
            git_ok(&work, &["checkout", "-q", tag, "--", &name]);
            git_ok(&work, &["mv", &name, &format!("again-{tag}")]);
        }
        commit(&work, "c5");
        git_dated_ok(&work, T0, &["merge", "-q", "--no-ff", "-m", "merge", "t77"]);
        if ours {
            native().push(&location(&work), "main", Some("origin"), None).unwrap();
        } else {
            git_ok(&work, &["push", "-q", "origin", "main"]);
        }
        git_ok(&folder, &["fsck", "--strict"]);
        assert_eq!(at(&folder, "main"), at(&work, "main"));
        let State { references, objects, .. } = state(&folder);
        (references, objects)
    });
    assert_eq!(sides[0].0.lines().count(), 251);
    assert_eq!(sides[0], sides[1]);
}
