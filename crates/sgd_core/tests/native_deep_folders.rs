//! Very deep folders. Git reads a file under 2,048 folders and no deeper one (`core.maxTreeDepth`), and so does the app: what
//! is at the limit works on a thread with half a megabyte of stack, the smallest that a background job gets on any system,
//! and what is one folder deeper is refused by name with nothing changed. An index is read however deep its paths are.

mod common;

use common::Sandbox;
use git2::{ObjectType, Oid, Repository};
use sgd_core::Cancel;
use std::path::{Path, PathBuf};

const DEEPEST: usize = 2_048;
const STACK: usize = 512 * 1024;
const REFUSED: &str = "exceeded maximum allowed tree depth";

fn entry(out: &mut Vec<u8>, mode: &str, name: &str, id: Oid) {
    out.extend_from_slice(format!("{mode} {name}\0").as_bytes());
    out.extend_from_slice(id.as_bytes());
}

/// The trees of a file `f` under `depth` folders `d`, from the innermost to the root.
fn chain(repo: &Repository, depth: usize, text: &str) -> Vec<Oid> {
    let odb = repo.odb().unwrap();
    let mut row = Vec::new();
    entry(&mut row, "100644", "f", odb.write(ObjectType::Blob, text.as_bytes()).unwrap());
    let mut ids = vec![odb.write(ObjectType::Tree, &row).unwrap()];
    for _ in 0..depth {
        row.clear();
        entry(&mut row, "40000", "d", *ids.last().unwrap());
        ids.push(odb.write(ObjectType::Tree, &row).unwrap());
    }
    ids
}

fn commit(repo: &Repository, tree: Oid, parents: &[Oid], branch: &str) -> Oid {
    let mut text = format!("tree {tree}\n");
    for parent in parents {
        text += &format!("parent {parent}\n");
    }
    text += "author T <t@example.com> 1700000000 +0000\ncommitter T <t@example.com> 1700000000 +0000\n\nx\n";
    let id = repo.odb().unwrap().write(ObjectType::Commit, text.as_bytes()).unwrap();
    repo.reference(&format!("refs/heads/{branch}"), id, true, "").unwrap();
    id
}

/// An index file with the one file under `depth` folders, with the trees of it or without. (Its checksum is zero, as with
/// `index.skipHash`.)
fn index_file(depth: usize, trees: Option<&[Oid]>, blob: Oid) -> Vec<u8> {
    let path = "d/".repeat(depth) + "f";
    let mut bytes = b"DIRC\0\0\0\x02\0\0\0\x01".to_vec();
    bytes.extend_from_slice(&[0; 24]);
    bytes.extend_from_slice(&0o100644_u32.to_be_bytes());
    bytes.extend_from_slice(&[0; 12]);
    bytes.extend_from_slice(blob.as_bytes());
    bytes.extend_from_slice(&(path.len().min(0xfff) as u16).to_be_bytes());
    bytes.extend_from_slice(path.as_bytes());
    bytes.resize(bytes.len() + 8 - (62 + path.len()) % 8, 0);
    if let Some(trees) = trees {
        let mut names = Vec::new();
        for level in (0..=depth).rev() {
            names.extend_from_slice(if level == depth { b"\0" } else { b"d\0" });
            names.extend_from_slice(format!("1 {}\n", u8::from(level > 0)).as_bytes());
            names.extend_from_slice(trees[level].as_bytes());
        }
        bytes.extend_from_slice(b"TREE");
        bytes.extend_from_slice(&(names.len() as u32).to_be_bytes());
        bytes.extend_from_slice(&names);
    }
    bytes.extend_from_slice(&[0; 20]);
    bytes
}

struct Fixture {
    /// Has `base` (one file), and `main` and `other`, each with a file under the folders; `base` is checked out.
    work: PathBuf,
    depth: usize,
    trees: Vec<Oid>,
    blob: Oid,
}

fn fixture(sandbox: &Sandbox, depth: usize) -> Fixture {
    let work = sandbox.init("work");
    let repo = Repository::open(&work).unwrap();
    let blob = repo.odb().unwrap().write(ObjectType::Blob, b"one\n").unwrap();
    let mut row = Vec::new();
    entry(&mut row, "100644", "a", blob);
    let base = commit(&repo, repo.odb().unwrap().write(ObjectType::Tree, &row).unwrap(), &[], "base");
    let trees = chain(&repo, depth, "one\n");
    commit(&repo, *trees.last().unwrap(), &[base], "main");
    let other = chain(&repo, depth, "two\n");
    commit(&repo, *other.last().unwrap(), &[base], "other");
    repo.set_head("refs/heads/base").unwrap();
    repo.checkout_head(Some(git2::build::CheckoutBuilder::new().force())).unwrap();
    Fixture { work, depth, trees, blob }
}

/// What `job` says on a thread with a small stack.
#[track_caller]
fn on_a_small_stack<T: Send>(job: impl FnOnce() -> T + Send) -> T {
    // (the probe asks for other sizes, and a process that ends has told where it was)
    let stack = std::env::var("SGD_PROBE_STACK").map_or(STACK, |text| text.parse().unwrap());
    let at = std::panic::Location::caller();
    println!("START|line {}|stack {stack}", at.line());
    std::thread::scope(|scope| {
        std::thread::Builder::new().stack_size(stack).spawn_scoped(scope, job).unwrap().join().expect("it ended well")
    })
}

fn git(folder: &Path, args: &[&str]) -> Result<String, String> {
    let output = common::command().current_dir(folder).env("LC_ALL", "C").args(args).output().unwrap();
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    if output.status.success() { Ok(text(&output.stdout)) } else { Err(text(&output.stderr)) }
}

fn native() -> sgd_core::Git {
    common::native(Vec::new())
}

/// The result is the one Git has at this depth: fine at the limit, and one folder deeper the refusal.
fn check(what: &str, depth: usize, result: Result<(), String>, wrong: &mut Vec<String>) {
    println!("EVIDENCE|{what}|{depth}|{result:?}");
    let is_right = match &result {
        Ok(()) => depth <= DEEPEST,
        Err(text) => depth > DEEPEST && text.contains(REFUSED),
    };
    if !is_right {
        wrong.push(format!("{what}, {depth} folders: {result:?}"));
    }
}

type Library = (&'static str, fn(&Fixture, &Repository) -> Result<(), git2::Error>);

const LIBRARY: &[Library] = &[
    ("the trees of an index written", |f, r| {
        std::fs::write(r.path().join("index"), index_file(f.depth, None, f.blob)).unwrap();
        r.index()?.write_tree().map(|id| assert_eq!(id, *f.trees.last().unwrap()))
    }),
    ("a tree read into an index", |f, r| git2::Index::new()?.read_tree(&r.find_tree(*f.trees.last().unwrap())?)),
    ("a walk", |f, r| {
        let mut count = 0;
        r.find_tree(*f.trees.last().unwrap())?.walk(git2::TreeWalkMode::PreOrder, |_, _| {
            count += 1;
            git2::TreeWalkResult::Ok
        })?;
        assert_eq!(count, f.depth + 1);
        Ok(())
    }),
    ("two trees compared", |f, r| {
        let diff = r.diff_tree_to_tree(None, Some(&r.find_tree(*f.trees.last().unwrap())?), None)?;
        assert_eq!(diff.deltas().len(), 1);
        Ok(())
    }),
    ("a tree added to a pack", |f, r| {
        let mut pack = r.packbuilder()?;
        pack.insert_tree(*f.trees.last().unwrap())?;
        assert_eq!(pack.object_count(), f.depth + 2);
        Ok(())
    }),
    ("a commit's tree added to a pack", |f, r| {
        r.packbuilder()?.insert_recursive(r.refname_to_id("refs/heads/main")?, None).map(|()| assert!(f.depth > 0))
    }),
    ("a walk added to a pack", |f, r| {
        let mut walk = r.revwalk()?;
        walk.push_ref("refs/heads/main")?;
        let mut pack = r.packbuilder()?;
        pack.insert_walk(&mut walk)?;
        // (the folders, their root, the two files' content, which is one, the root of `base`, and two commits)
        assert_eq!(pack.object_count(), f.depth + 5);
        Ok(())
    }),
    ("a fetch from a shallow clone", |f, r| {
        let shallow = r.path().join("shallow");
        // (its history is cut at a branch that is not fetched: a cut in what is fetched is taken over by a clone only)
        std::fs::write(&shallow, format!("{}\n", r.refname_to_id("refs/heads/other")?)).unwrap();
        let to = Repository::init_bare(f.work.with_file_name(format!("shallow-{}.git", f.depth)))?;
        let fetched =
            to.remote_anonymous(f.work.to_str().unwrap())?.fetch(&["refs/heads/main:refs/heads/main"], None, None);
        std::fs::remove_file(&shallow).unwrap();
        fetched?;
        assert_eq!(to.find_reference("refs/heads/main")?.peel_to_tree()?.id(), *f.trees.last().unwrap());
        Ok(())
    }),
    ("a walk with a known commit added to a pack", |f, r| {
        let mut walk = r.revwalk()?;
        walk.push_ref("refs/heads/main")?;
        walk.hide_ref("refs/heads/base")?;
        let mut pack = r.packbuilder()?;
        pack.insert_walk(&mut walk)?;
        assert_eq!(pack.object_count(), f.depth + 2);
        Ok(())
    }),
];

#[test]
fn the_library_reads_as_deep_as_git() {
    let mut wrong = Vec::new();
    for depth in [DEEPEST, DEEPEST + 1] {
        let sandbox = Sandbox::new("deep_library");
        let fixture = fixture(&sandbox, depth);
        for (what, job) in LIBRARY {
            println!("NEXT|{what}|{depth}");
            let said = on_a_small_stack(|| {
                let repo = Repository::open(&fixture.work).unwrap();
                job(&fixture, &repo).map_err(|error| error.message().to_string())
            });
            check(what, depth, said, &mut wrong);
        }
        // a path is asked for by name, however long it is, as with Git
        let path = "d/".repeat(depth) + "f";
        on_a_small_stack(|| {
            let repo = Repository::open(&fixture.work).unwrap();
            let tree = repo.find_tree(*fixture.trees.last().unwrap()).unwrap();
            assert_eq!(tree.get_path(Path::new(&path)).unwrap().id(), fixture.blob);
        });
        let named = git(&fixture.work, &["rev-parse", &format!("main:{path}")]).unwrap();
        assert_eq!(named.trim(), fixture.blob.to_string());
        for args in [&["ls-tree", "-r", "main"][..], &["read-tree", "main"], &["diff-tree", "-r", "base", "main"]] {
            check(&format!("git {}", args[0]), depth, git(&fixture.work, args).map(|_| ()), &mut wrong);
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// `status`, `stage` and the index itself: a path that is too deep for a tree is still a path of the index, for Git as well.
#[test]
fn an_index_is_read_and_written_however_deep_its_paths_are() {
    for depth in [DEEPEST, DEEPEST + 1, 3 * DEEPEST] {
        let sandbox = Sandbox::new("deep_index");
        let fixture = fixture(&sandbox, depth);
        let file = fixture.work.join(".git/index");
        std::fs::write(&file, index_file(depth, Some(&fixture.trees), fixture.blob)).unwrap();
        let listed = git(&fixture.work, &["ls-files", "--stage"]).unwrap();
        on_a_small_stack(|| {
            let engine = native();
            let place = engine.open(&fixture.work).unwrap();
            let status = engine.status(&place).unwrap();
            // (`a` was not added to this index: it is deleted in it, and there. The deep file is new in it, and gone.)
            assert!(status.changes.iter().any(|change| change.path.len() == 2 * depth + 1), "{}", status.changes.len());
            std::fs::write(fixture.work.join("new"), "x\n").unwrap();
            let mut changes = engine.status(&place).unwrap().changes;
            changes.retain(|change| change.path == "new");
            assert_eq!(changes.len(), 1);
            engine.stage(&place, &changes).unwrap();
        });
        let after = git(&fixture.work, &["ls-files", "--stage"]).unwrap();
        assert_eq!(after.replace(listed.trim_end(), "").matches("new").count(), 1);
        assert!(after.starts_with(listed.trim_end()), "{depth}: the deep entry stays as it was");
        // libgit2 keeps the trees of the index where they can be read, and leaves them out where not
        std::fs::write(&file, index_file(depth, Some(&fixture.trees), fixture.blob)).unwrap();
        on_a_small_stack(|| Repository::open(&fixture.work).unwrap().index().unwrap().write().unwrap());
        let has_trees = std::fs::read(&file).unwrap().windows(4).any(|part| part == b"TREE");
        assert_eq!(has_trees, depth <= DEEPEST, "{depth}");
        assert_eq!(git(&fixture.work, &["ls-files", "--stage"]).unwrap(), listed);
    }
}

#[test]
fn a_commit_a_clone_a_fetch_and_a_push_refuse_what_is_too_deep_and_change_nothing() {
    let mut wrong = Vec::new();
    let cancel = Cancel::new();
    let said = |result: anyhow::Result<()>| result.map_err(|error| format!("{error:#}"));
    for depth in [DEEPEST, DEEPEST + 1] {
        let is_refused = depth > DEEPEST;
        let sandbox = Sandbox::new("deep_actions");
        let fixture = fixture(&sandbox, depth);
        let source = fixture.work.to_str().unwrap();
        let references = |folder: &Path| git(folder, &["for-each-ref"]).unwrap();

        let to = sandbox.init("fetch");
        git(&to, &["remote", "add", "origin", source]).unwrap();
        let fetched = on_a_small_stack(|| {
            let engine = native();
            let place = engine.open(&to).unwrap();
            said(engine.fetch_with_progress(&place, None, &cancel, None).map(|_| ()))
        });
        check("fetch", depth, fetched, &mut wrong);
        assert_eq!(references(&to).is_empty(), is_refused, "{depth}: {}", references(&to));

        let remote = sandbox.path(&["to.git"]);
        Repository::init_bare(&remote).unwrap();
        git(&fixture.work, &["remote", "add", "to", remote.to_str().unwrap()]).unwrap();
        let pushed = on_a_small_stack(|| {
            let engine = native();
            let place = engine.open(&fixture.work).unwrap();
            said(engine.push_with_progress(&place, "main", Some("to"), None, &cancel, None).map(|_| ()))
        });
        check("push", depth, pushed, &mut wrong);
        assert_eq!(references(&remote).is_empty(), is_refused, "{depth}: {}", references(&remote));

        // a clone of the branch that is too deep leaves nothing. (The files of the other one have longer paths than a
        // system takes, so only the refusal is looked at here.)
        if is_refused {
            git(&fixture.work, &["symbolic-ref", "HEAD", "refs/heads/main"]).unwrap();
            let clone = sandbox.path(&["clone"]);
            let cloned = on_a_small_stack(|| {
                said(native().clone_repository_with_progress(source, &clone, None, &cancel, None).map(|_| ()))
            });
            check("clone", depth, cloned, &mut wrong);
            assert!(!clone.exists());
            let theirs = git(&sandbox.path(&["."]), &["clone", "--no-local", source, "theirs"]);
            assert!(theirs.unwrap_err().contains(REFUSED));
            git(&fixture.work, &["symbolic-ref", "HEAD", "refs/heads/base"]).unwrap();
        }

        let index = index_file(depth, None, fixture.blob);
        std::fs::write(fixture.work.join(".git/index"), &index).unwrap();
        let before = (references(&fixture.work), git(&fixture.work, &["count-objects"]).unwrap());
        let committed = on_a_small_stack(|| {
            let engine = native();
            let place = engine.open(&fixture.work).unwrap();
            said(engine.commit(&place, "deep", None, None, &cancel).map(|_| ()))
        });
        check("commit", depth, committed, &mut wrong);
        if is_refused {
            assert_eq!(before, (references(&fixture.work), git(&fixture.work, &["count-objects"]).unwrap()));
            assert_eq!(std::fs::read(fixture.work.join(".git/index")).unwrap(), index);
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Both sides changed a file in the innermost folder, so that every folder is opened.
#[test]
fn a_merge_goes_as_deep_as_git() {
    use sgd_core::native_write::merge_compute::compute_with_base;
    let mut wrong = Vec::new();
    for depth in [DEEPEST, DEEPEST + 1] {
        let sandbox = Sandbox::new("deep_merge");
        let work = sandbox.init("work");
        let repo = Repository::open(&work).unwrap();
        let odb = repo.odb().unwrap();
        let [one, two] = ["one\n", "two\n"].map(|text| odb.write(ObjectType::Blob, text.as_bytes()).unwrap());
        let tree = |f: Oid, g: Oid| {
            let mut row = Vec::new();
            entry(&mut row, "100644", "f", f);
            entry(&mut row, "100644", "g", g);
            for _ in 0..depth {
                let id = odb.write(ObjectType::Tree, &row).unwrap();
                row.clear();
                entry(&mut row, "40000", "d", id);
            }
            odb.write(ObjectType::Tree, &row).unwrap()
        };
        let base = commit(&repo, tree(one, one), &[], "base");
        let ours = commit(&repo, tree(two, one), &[base], "ours");
        let theirs = commit(&repo, tree(one, two), &[base], "theirs");
        let merged = on_a_small_stack(|| {
            let repo = Repository::open(&work).unwrap();
            let computed = match compute_with_base(&repo, base, ours, theirs) {
                Ok(Ok(computed)) => computed,
                Ok(Err(refusal)) => return Err(refusal.to_string()),
                Err(error) => return Err(format!("{error:#}")),
            };
            assert_eq!(computed.files(&repo).unwrap().len(), 2);
            computed.write_tree(&repo).map_err(|error| error.to_string())
        });
        if let Ok(id) = &merged {
            assert_eq!(*id, tree(two, two));
        }
        check("merge", depth, merged.map(|_| ()), &mut wrong);
        let theirs = git(&work, &["merge-tree", "--write-tree", "ours", "theirs"]);
        check("git merge-tree", depth, theirs.map(|_| ()), &mut wrong);
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The app and libgit2 have one limit.
#[test]
fn the_limit_is_one_number() {
    let header = include_str!("../../../third_party/libgit2-sys/libgit2/src/libgit2/tree.h");
    assert!(header.lines().any(|line| line == format!("#define GIT_TREE_MAX_DEPTH {DEEPEST}")));
    let engine = include_str!("../src/native.rs");
    assert!(engine.contains("const MAX_TREE_DEPTH: usize = 2048;"));
}

/// A walk goes through the folders as `git ls-tree -r -t` lists them, or with each folder after what is in it; a folder can be
/// left out, a walk can be stopped, and it ends with an error where a folder's tree is missing.
#[test]
fn a_walk_has_the_order_of_git() {
    use git2::{TreeWalkMode, TreeWalkResult};
    let sandbox = Sandbox::new("deep_order");
    let work = sandbox.init("work");
    for path in ["a", "b/c/d", "b/c/e/f", "b/g", "b-h", "i/j/k", "l"] {
        std::fs::create_dir_all(work.join(path).parent().unwrap()).unwrap();
        std::fs::write(work.join(path), path).unwrap();
    }
    git(&work, &["add", "."]).unwrap();
    let id = git(&work, &["write-tree"]).unwrap();
    let repo = Repository::open(&work).unwrap();
    let tree = repo.find_tree(common::oid(id.trim())).unwrap();
    let walked = |mode, answer: &dyn Fn(&str) -> TreeWalkResult| {
        let mut paths = Vec::new();
        let ended = tree.walk(mode, |folder, entry| {
            paths.push(format!("{folder}{}", entry.name().unwrap()));
            answer(paths.last().unwrap())
        });
        (paths, ended.is_ok())
    };
    let go_on = |_: &str| TreeWalkResult::Ok;
    let listed = git(&work, &["ls-tree", "-r", "-t", "--name-only", id.trim()]).unwrap();
    let listed: Vec<String> = listed.lines().map(String::from).collect();
    assert_eq!(walked(TreeWalkMode::PreOrder, &go_on), (listed.clone(), true));
    let after = ["a", "b-h", "b/c/d", "b/c/e/f", "b/c/e", "b/c", "b/g", "b", "i/j/k", "i/j", "i", "l"];
    assert_eq!(walked(TreeWalkMode::PostOrder, &go_on), (after.map(String::from).to_vec(), true));
    let skip = |path: &str| if path == "b/c" { TreeWalkResult::Skip } else { TreeWalkResult::Ok };
    let without: Vec<String> = listed.iter().filter(|path| !path.starts_with("b/c/")).cloned().collect();
    assert_eq!(walked(TreeWalkMode::PreOrder, &skip), (without, true));
    for mode in [TreeWalkMode::PreOrder, TreeWalkMode::PostOrder] {
        let stop = |path: &str| if path == "b/c/e/f" { TreeWalkResult::Abort } else { TreeWalkResult::Ok };
        assert_eq!(walked(mode, &stop).0.last().unwrap(), "b/c/e/f");
    }
    let lost = git(&work, &["rev-parse", &format!("{}:b/c/e", id.trim())]).unwrap();
    std::fs::remove_file(work.join(".git/objects").join(&lost[..2]).join(lost[2..].trim())).unwrap();
    for mode in [TreeWalkMode::PreOrder, TreeWalkMode::PostOrder] {
        // (opened again: what was read once stays in the memory of the other)
        let repo = Repository::open(&work).unwrap();
        let mut paths = Vec::new();
        let ended = repo.find_tree(common::oid(id.trim())).unwrap().walk(mode, |folder, entry| {
            paths.push(format!("{folder}{}", entry.name().unwrap()));
            TreeWalkResult::Ok
        });
        assert!(ended.is_err() && paths.iter().any(|path| path == "b/c/d") && !paths.iter().any(|path| path == "l"));
    }
}

/// What the app does, one by one, for the probe.
const ACTIONS: &[&str] = &["status", "stage", "the index written", "fetch", "push", "clone", "commit", "merge"];

fn act(what: &str, f: &Fixture) -> Result<(), String> {
    let index = f.work.join(".git/index");
    let beside = |name: &str| f.work.with_file_name(name);
    match what {
        "status" | "stage" | "the index written" => {
            std::fs::write(&index, index_file(f.depth, Some(&f.trees), f.blob)).unwrap();
            std::fs::write(f.work.join("new"), "x\n").unwrap();
        }
        "fetch" => {
            Repository::init(beside("fetch")).unwrap().remote("origin", f.work.to_str().unwrap()).unwrap();
        }
        "push" => {
            Repository::init_bare(beside("to.git")).unwrap();
            Repository::open(&f.work).unwrap().remote("to", beside("to.git").to_str().unwrap()).unwrap();
        }
        "clone" => Repository::open(&f.work).unwrap().set_head("refs/heads/main").unwrap(),
        "commit" => std::fs::write(&index, index_file(f.depth, None, f.blob)).unwrap(),
        _ => {}
    }
    on_a_small_stack(|| {
        paint();
        let said = act_here(what, f, &beside);
        println!("USED|{}", written_over());
        said
    })
}

fn act_here(what: &str, f: &Fixture, beside: &dyn Fn(&str) -> PathBuf) -> Result<(), String> {
    let said = |result: anyhow::Result<()>| result.map_err(|error| format!("{error:#}"));
    let cancel = Cancel::new();
    let engine = native();
    match what {
        "status" => said(engine.open(&f.work).and_then(|place| engine.status(&place)).map(|_| ())),
        "stage" => said(engine.open(&f.work).and_then(|place| {
            let mut changes = engine.status(&place)?.changes;
            changes.retain(|change| change.path == "new");
            engine.stage(&place, &changes).map(|_| ())
        })),
        "the index written" => Repository::open(&f.work)
            .and_then(|repo| repo.index()?.write())
            .map_err(|error| error.message().to_string()),
        "fetch" => said(
            engine
                .open(&beside("fetch"))
                .and_then(|place| engine.fetch_with_progress(&place, None, &cancel, None).map(|_| ())),
        ),
        "push" => {
            said(engine.open(&f.work).and_then(|place| {
                engine.push_with_progress(&place, "main", Some("to"), None, &cancel, None).map(|_| ())
            }))
        }
        "clone" => said(
            engine
                .clone_repository_with_progress(f.work.to_str().unwrap(), &beside("clone"), None, &cancel, None)
                .map(|_| ()),
        ),
        "commit" => {
            said(engine.open(&f.work).and_then(|place| engine.commit(&place, "deep", None, None, &cancel).map(|_| ())))
        }
        "merge" => {
            let repo = Repository::open(&f.work).unwrap();
            let id = |name: &str| repo.refname_to_id(&format!("refs/heads/{name}")).unwrap();
            match sgd_core::native_write::merge_compute::compute_with_base(&repo, id("base"), id("main"), id("other")) {
                Ok(Ok(_)) => Ok(()),
                Ok(Err(refusal)) => Err(refusal.to_string()),
                Err(error) => Err(format!("{error:#}")),
            }
        }
        _ => unreachable!("{what}"),
    }
}

const PATTERN: u64 = 0x5a5a_a5a5_5a5a_a5a5;
/// 6 MB, of a stack of 8.
const WORDS: usize = 6 * 1024 * 1024 / 8;

/// Fills the stack below the caller. What the caller calls next is written over it.
#[inline(never)]
fn paint() {
    let mut room = std::mem::MaybeUninit::<[u64; WORDS]>::uninit();
    let at = room.as_mut_ptr().cast::<u64>();
    // (from above: some systems give a stack its pages in this order only)
    (0..WORDS).rev().for_each(|place| unsafe { at.add(place).write_volatile(PATTERN) });
    std::hint::black_box(at);
}

/// How many bytes of it were written over since.
#[inline(never)]
fn written_over() -> usize {
    let mut room = std::mem::MaybeUninit::<[u64; WORDS]>::uninit();
    let at = std::hint::black_box(room.as_mut_ptr().cast::<u64>());
    let is_other = |place: usize| unsafe { at.add(place).read_volatile() } != PATTERN;
    // (one word alone in a page can be this function's own: a large frame is touched page by page before it is used)
    let lowest = (0..WORDS - 1).find(|place| is_other(*place) && is_other(place + 1));
    lowest.map_or(0, |place| (WORDS - place) * 8)
}

/// One operation in a process of its own (`probe` starts it), and the stack that its thread used. (Threads that it starts
/// itself have their own.)
#[test]
#[ignore = "started by the probe"]
fn one_operation() {
    let what = std::env::var("SGD_PROBE_WHAT").unwrap();
    let depth: usize = std::env::var("SGD_PROBE_DEPTH").unwrap().parse().unwrap();
    let sandbox = Sandbox::new("deep_probe");
    let fixture = fixture(&sandbox, depth);
    println!("START|{what}|{depth}");
    let said = match LIBRARY.iter().find(|(name, _)| *name == what) {
        Some((_, job)) => on_a_small_stack(|| {
            paint();
            let said = Repository::open(&fixture.work)
                .and_then(|repo| job(&fixture, &repo))
                .map_err(|error| error.message().to_string());
            println!("USED|{}", written_over());
            said
        }),
        None => act(&what, &fixture),
    };
    println!("ENDED|{}", format!("{said:?}").chars().take(160).collect::<String>());
}

/// The stack that each operation used, at three depths; then each test of this file in a process of its own, on threads of
/// three sizes. It tells, and fails only where it has nothing to tell.
#[test]
#[ignore = "a probe, started by hand"]
fn probe() {
    let child = |test: &str, stack: usize, what: &str, depth: usize| {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([test, "--exact", "--nocapture", "--include-ignored"])
            .env("SGD_PROBE_STACK", stack.to_string())
            .env("SGD_PROBE_WHAT", what)
            .env("SGD_PROBE_DEPTH", depth.to_string())
            .output()
            .unwrap();
        let text = [output.stdout, output.stderr].map(|bytes| String::from_utf8_lossy(&bytes).into_owned()).concat();
        (output.status, text)
    };
    let value = |text: &str, key: &str| {
        text.lines().find_map(|line| line.split_once(key).map(|(_, rest)| rest.to_string())).unwrap_or("-".into())
    };
    let names: Vec<&str> = LIBRARY.iter().map(|(name, _)| *name).chain(ACTIONS.iter().copied()).collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let told = std::sync::atomic::AtomicUsize::new(0);
    let depths = [1, 500, DEEPEST];
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                while let Some(what) = names.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                    let all = depths.map(|depth| child("one_operation", 8 << 20, what, depth));
                    let used: Vec<usize> =
                        all.iter().filter_map(|(_, text)| value(text, "USED|").parse().ok()).collect();
                    if let [_, middle, deep] = used[..] {
                        told.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let each = deep.saturating_sub(middle) / (DEEPEST - 500);
                        println!("EVIDENCE|{what}|stack at {depths:?} folders {used:?}|a folder more {each}");
                    }
                    for (depth, (status, text)) in depths.iter().zip(&all) {
                        println!("EVIDENCE|{what}|{depth}|{status}|{}", value(text, "ENDED|"));
                        if !status.success() {
                            println!("{text}");
                        }
                    }
                }
            });
        }
    });
    for test in [
        "the_library_reads_as_deep_as_git",
        "an_index_is_read_and_written_however_deep_its_paths_are",
        "a_commit_a_clone_a_fetch_and_a_push_refuse_what_is_too_deep_and_change_nothing",
        "a_merge_goes_as_deep_as_git",
        "the_limit_is_one_number",
    ] {
        for stack in [512 * 1024, 1024 * 1024, 2048 * 1024] {
            let (status, text) = child(test, stack, "", 0);
            println!("EVIDENCE|{test}|{} KB|{status}", stack / 1024);
            if !status.success() {
                println!("{text}");
            }
        }
    }
    assert_eq!(told.into_inner(), names.len(), "an operation has not told how much stack it used");
}
