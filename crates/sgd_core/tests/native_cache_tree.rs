//! The cache of trees in the index (its `TREE` extension) after each write of the engine: no node that is marked valid may
//! say anything but what the entries give (`common::cache_tree`). What Git does with a wrong one:
//! artifacts/nogit/design/tree-cache-behaviour.md.

mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use common::cache_tree;
use sgd_core::{
    Cancel, Change, CherryPickOptions, ConflictSide, DiffKind, DiffRequest, Git, LinePick, PatchLineKind, PickedLine,
    RepositoryLocation,
};
use std::path::{Path, PathBuf};
use support::*;

/// Folders whose names sort differently with and without the slash, and one below another.
const FILES: [&str; 9] = [
    "a.txt",
    "dir/b.txt",
    "dir/sub/c.txt",
    "dir/sub/deep/d.txt",
    "dir-x/e",
    "dir.x/f",
    "dir0",
    "other/d.txt",
    "z/y/x/w",
];

const LINES: &str = "1\n2\n3\n4\n5\n6\n7\n8\n9\n";

struct Rig {
    dir: PathBuf,
    git: Git,
    at: RepositoryLocation,
    _sandbox: Sandbox,
}

impl Rig {
    /// `main` and `side`, which has another `dir/b.txt` and one file more in `other/`; `clash` has another `dir/sub/c.txt`
    /// than `main`. The index is Git's, with every node valid.
    fn new(name: &str) -> Rig {
        let sandbox = Sandbox::new(name);
        let dir = sandbox.path("repo");
        std::fs::create_dir_all(&dir).unwrap();
        git_ok(&dir, &["init", "-q", "--initial-branch=main"]);
        for (key, value) in [("user.name", COMMITTER.0), ("user.email", COMMITTER.1), ("core.autocrlf", "false")] {
            git_ok(&dir, &["config", key, value]);
        }
        for file in FILES {
            write(&dir, file, LINES);
        }
        commit_all(&dir, T0, "base");
        git_ok(&dir, &["switch", "-q", "-c", "side"]);
        write(&dir, "dir/b.txt", &LINES.replace("2\n", "side\n"));
        write(&dir, "other/new", "new\n");
        commit_all(&dir, T0 + 10, "side");
        git_ok(&dir, &["switch", "-q", "-c", "clash", "main"]);
        write(&dir, "dir/sub/c.txt", &LINES.replace("5\n", "clash\n"));
        write(&dir, "z/y/more", "more\n");
        commit_all(&dir, T0 + 20, "clash");
        git_ok(&dir, &["switch", "-q", "main"]);
        write(&dir, "dir/sub/c.txt", &LINES.replace("5\n", "main\n"));
        commit_all(&dir, T0 + 30, "main");
        let git = native_dated(T0 + 100);
        let at = location(&dir);
        let look = cache_tree::look_at(&dir).expect("an index");
        assert!(look.valid > 8 && look.invalid == 0 && look.wrong.is_empty(), "the fixture: {look:?}");
        Rig { dir, git, at, _sandbox: sandbox }
    }

    /// An engine that has read nothing yet: one that has takes an index for the one it knows when the length and the write
    /// time are the same, and two writes of this test can fall into one tick of the clock.
    fn reader(&self) -> Git {
        native_dated(T0 + 100)
    }

    fn change(&self, path: &str) -> Change {
        let status = self.reader().status(&self.at).unwrap();
        status
            .changes
            .iter()
            .find(|change| change.path == path)
            .unwrap_or_else(|| panic!("no change of {path}"))
            .clone()
    }

    fn stage(&self, path: &str) {
        self.git.stage(&self.at, &[self.change(path)]).unwrap();
    }

    fn unstage(&self, path: &str) {
        self.git.unstage(&self.at, &[self.change(path)]).unwrap();
    }

    /// Changes the file and stages it with Git.
    fn staged(&self, path: &str) {
        write(&self.dir, path, "staged\n");
        git_ok(&self.dir, &["add", path]);
    }

    fn commit(&self) {
        self.git.commit(&self.at, "made", None, None, &Cancel::new()).unwrap();
    }

    fn head(&self) -> String {
        head_id(&self.dir)
    }

    fn id(&self, name: &str) -> String {
        git_ok(&self.dir, &["rev-parse", name]).trim().to_string()
    }

    fn merge(&self, source: &str) -> anyhow::Result<()> {
        self.git.merge_branch(&self.at, "main", &self.head(), source, None, &Cancel::new())
    }

    fn pick(&self, source: &str) {
        let options = CherryPickOptions { record_origin: false, ..Default::default() };
        // (one that stops at a conflict is an answer as well)
        let _ = self.git.cherry_pick(&self.at, &[self.id(source)], &options, None, &Cancel::new());
    }

    fn stash(&self, untracked: bool) {
        self.git.stash(&self.at, None, untracked, &Cancel::new()).unwrap();
        assert_eq!(self.git.stashes(&self.at).unwrap().len(), 1, "a stash was made");
    }

    fn take_back(&self, drop: bool) {
        let stash = self.git.stashes(&self.at).unwrap().remove(0);
        self.git.apply_stash(&self.at, &stash, drop, &Cancel::new()).unwrap();
    }

    /// Stages (or with `Index` unstages) the changed line 2 of `path` and leaves the changed line 8.
    fn line(&self, path: &str, kind: DiffKind) {
        let request = DiffRequest {
            directory: self.dir.clone(),
            path: path.into(),
            old_path: None,
            kind,
            commit: None,
            parent: None,
            ignore_whitespace: false,
            full_context: false,
        };
        let mut pick = LinePick::default();
        for line in self.reader().patch(&self.at, &request).unwrap() {
            let picked = |number: Option<u32>| PickedLine { number: number.unwrap(), text: line.text[1..].to_string() };
            match line.kind {
                PatchLineKind::Removed if line.old_line == Some(2) => pick.removed.push(picked(line.old_line)),
                PatchLineKind::Added if line.new_line == Some(2) => pick.added.push(picked(line.new_line)),
                _ => {}
            }
        }
        assert_eq!(pick.len(), 2, "one line changed");
        self.reader().apply_lines(&self.at, &request, &pick).unwrap();
    }

    fn two_lines(&self, path: &str) {
        write(&self.dir, path, &LINES.replace("2\n", "two\n").replace("8\n", "eight\n"));
    }

    fn conflicts(&self) {
        assert!(!git_ok(&self.dir, &["ls-files", "-u"]).is_empty(), "the fixture has a conflict");
    }
}

fn commit_all(dir: &Path, time: i64, message: &str) {
    git_ok(dir, &["add", "-A"]);
    git_dated_ok(dir, time, &["commit", "-q", "-m", message]);
}

type Act = (&'static str, fn(&Rig, &dyn Fn(&str)));

/// Each write, and what follows on it; `look` is called after every one with its name.
const ACTS: &[Act] = &[
    ("stage a changed file, commit", |rig, look| {
        write(&rig.dir, "dir/sub/c.txt", "new\n");
        rig.stage("dir/sub/c.txt");
        look("stage");
        rig.commit();
        look("commit");
    }),
    ("stage a new file in a new folder, commit", |rig, look| {
        write(&rig.dir, "dir/aa/n", "new\n");
        rig.stage("dir/aa/n");
        look("stage");
        rig.commit();
        look("commit");
    }),
    ("stage the removal of a folder's only file, commit", |rig, look| {
        std::fs::remove_file(rig.dir.join("dir/sub/deep/d.txt")).unwrap();
        rig.stage("dir/sub/deep/d.txt");
        look("stage");
        rig.commit();
        look("commit");
    }),
    ("a folder becomes a file, commit", |rig, look| {
        std::fs::remove_dir_all(rig.dir.join("other")).unwrap();
        write(&rig.dir, "other", "a file now\n");
        for path in ["other/d.txt", "other"] {
            if rig.reader().status(&rig.at).unwrap().changes.iter().any(|change| change.path == path) {
                rig.stage(path);
                look(&format!("stage {path}"));
            }
        }
        rig.commit();
        look("commit");
    }),
    ("a file becomes a folder, commit", |rig, look| {
        std::fs::remove_file(rig.dir.join("dir0")).unwrap();
        write(&rig.dir, "dir0/in", "a folder now\n");
        let changes = rig.reader().status(&rig.at).unwrap().changes;
        rig.git.stage(&rig.at, &changes).unwrap();
        look("stage");
        rig.commit();
        look("commit");
    }),
    ("unstage a changed, a new and a removed file", |rig, look| {
        write(&rig.dir, "dir/b.txt", "new\n");
        write(&rig.dir, "dir/aa/n", "new\n");
        std::fs::remove_file(rig.dir.join("z/y/x/w")).unwrap();
        for path in ["dir/b.txt", "dir/aa/n", "z/y/x/w"] {
            rig.stage(path);
        }
        look("stage");
        for path in ["dir/b.txt", "dir/aa/n", "z/y/x/w"] {
            rig.unstage(path);
            look(&format!("unstage {path}"));
        }
    }),
    ("stage and unstage a line, commit the rest", |rig, look| {
        rig.two_lines("dir/sub/c.txt");
        rig.line("dir/sub/c.txt", DiffKind::Worktree);
        look("stage a line");
        rig.line("dir/sub/c.txt", DiffKind::Index);
        look("unstage a line");
        rig.line("dir/sub/c.txt", DiffKind::Worktree);
        rig.commit();
        look("commit");
    }),
    ("commit beside a file added with intent", |rig, look| {
        write(&rig.dir, "dir/intent", "later\n");
        git_ok(&rig.dir, &["add", "-N", "dir/intent"]);
        write(&rig.dir, "a.txt", "new\n");
        rig.stage("a.txt");
        look("stage");
        rig.commit();
        look("commit");
    }),
    ("switch there and back", |rig, look| {
        for branch in ["side", "clash", "main"] {
            rig.git.switch(&rig.at, branch, None, &Cancel::new()).unwrap();
            look(&format!("switch to {branch}"));
        }
    }),
    ("switch with a staged file", |rig, look| {
        write(&rig.dir, "z/y/x/w", "new\n");
        rig.stage("z/y/x/w");
        rig.git.switch(&rig.at, "side", None, &Cancel::new()).unwrap();
        look("switch");
        rig.commit();
        look("commit");
    }),
    ("a new branch with a staged file, commit", |rig, look| {
        write(&rig.dir, "z/y/x/w", "new\n");
        rig.stage("z/y/x/w");
        rig.git.create_branch(&rig.at, "fresh").unwrap();
        look("new branch");
        rig.commit();
        look("commit");
    }),
    ("undo a commit, commit again", |rig, look| {
        rig.git.undo_commit(&rig.at, "main", &rig.head()).unwrap();
        look("undo");
        rig.stage("dir/sub/c.txt");
        look("stage");
        rig.commit();
        look("commit");
        write(&rig.dir, "a.txt", "staged\n");
        rig.stage("a.txt");
        rig.git.undo_commit(&rig.at, "main", &rig.head()).unwrap();
        look("undo with a staged file");
        rig.commit();
        look("commit");
    }),
    ("squash two commits", |rig, look| {
        write(&rig.dir, "dir/b.txt", "new\n");
        rig.stage("dir/b.txt");
        rig.commit();
        write(&rig.dir, "a.txt", "staged\n");
        rig.stage("a.txt");
        let commits = [rig.head(), rig.id("HEAD~1")];
        rig.git.squash_commits(&rig.at, "main", &rig.head(), &commits, "one", None).unwrap();
        look("squash");
        git_ok(&rig.dir, &["reset", "-q", "--hard"]);
    }),
    ("merge", |rig, look| {
        rig.merge("side").unwrap();
        look("merge");
    }),
    ("merge by moving the branch", |rig, look| {
        git_ok(&rig.dir, &["reset", "-q", "--hard", "main~1"]);
        rig.merge("side").unwrap();
        look("fast-forward");
    }),
    ("merge with a conflict, resolve, commit", |rig, look| {
        let _ = rig.merge("clash");
        rig.conflicts();
        look("merge");
        write(&rig.dir, "dir/sub/c.txt", "resolved\n");
        rig.stage("dir/sub/c.txt");
        look("mark as resolved");
        rig.commit();
        look("commit");
    }),
    ("merge with a conflict, take a side, commit", |rig, look| {
        for side in [ConflictSide::Theirs, ConflictSide::Ours] {
            let _ = rig.merge("clash");
            rig.conflicts();
            rig.git.take_conflict_side(&rig.at, "dir/sub/c.txt", side, &Cancel::new()).unwrap();
            look("take a side");
            rig.commit();
            look("commit");
            git_ok(&rig.dir, &["reset", "-q", "--hard", "HEAD~1"]);
        }
    }),
    ("pick", |rig, look| {
        rig.pick("side");
        look("pick");
    }),
    ("pick with a conflict, resolve, go on", |rig, look| {
        rig.pick("clash");
        rig.conflicts();
        look("pick");
        write(&rig.dir, "dir/sub/c.txt", "resolved\n");
        rig.stage("dir/sub/c.txt");
        look("mark as resolved");
        rig.git.continue_cherry_pick(&rig.at, None, &Cancel::new()).unwrap();
        look("go on");
    }),
    ("pick with a conflict, end it", |rig, look| {
        rig.pick("clash");
        rig.conflicts();
        rig.git.abort_cherry_pick(&rig.at, None, &Cancel::new()).unwrap();
        look("end the pick");
    }),
    ("stash with a staged and a changed file, take it back", |rig, look| {
        write(&rig.dir, "dir/b.txt", "staged\n");
        write(&rig.dir, "dir/new", "staged\n");
        rig.stage("dir/b.txt");
        rig.stage("dir/new");
        write(&rig.dir, "z/y/x/w", "changed\n");
        write(&rig.dir, "other/untracked", "untracked\n");
        rig.stash(true);
        look("stash");
        rig.take_back(false);
        look("apply");
        git_ok(&rig.dir, &["reset", "-q", "--hard"]);
        git_ok(&rig.dir, &["clean", "-qfd"]);
        rig.take_back(true);
        look("pop");
        rig.commit();
        look("commit");
    }),
    ("take a stash back over another commit", |rig, look| {
        write(&rig.dir, "dir/b.txt", "stashed\n");
        rig.stash(false);
        rig.git.switch(&rig.at, "clash", None, &Cancel::new()).unwrap();
        rig.take_back(true);
        look("pop");
    }),
    ("a submodule's new pointer, commit", |rig, look| {
        let sub = rig.dir.join("dir/module");
        std::fs::create_dir_all(&sub).unwrap();
        git_ok(&sub, &["init", "-q", "--initial-branch=main"]);
        write(&sub, "file", "1\n");
        commit_all(&sub, T0, "one");
        git_ok(&rig.dir, &["add", "dir/module"]);
        git_dated_ok(&rig.dir, T0 + 40, &["commit", "-q", "-m", "module"]);
        write(&sub, "file", "2\n");
        commit_all(&sub, T0 + 50, "two");
        rig.stage("dir/module");
        look("stage the pointer");
        rig.commit();
        look("commit");
    }),
    ("another worktree", |rig, look| {
        // (refused by name in a repository with SHA-256 names; this fails when it is offered there)
        let add = |at: &Path| rig.git.add_worktree(&rig.at, at, "apart", Some("side"), None, &Cancel::new());
        if common::id_digits() == 64 {
            assert!(add(&rig.dir.with_file_name("refused")).unwrap_err().to_string().contains("SHA-256"));
            return look("a worktree that is refused");
        }
        let other = rig.dir.with_file_name("other-worktree");
        add(&other).unwrap();
        look("add a worktree");
        assert!(cache_tree::assert_right(&other) > 8, "the new worktree's index has its trees");
        let there = location(&other);
        write(&other, "dir/b.txt", "new\n");
        let changes = rig.reader().status(&there).unwrap().changes;
        rig.git.stage(&there, &changes).unwrap();
        cache_tree::assert_right(&other);
        rig.git.commit(&there, "there", None, None, &Cancel::new()).unwrap();
        assert!(cache_tree::assert_right(&other) > 8);
    }),
];

/// What came out wrong, by act and step. `prepare` changes the fixture's index before the act.
fn walk(prepare: &dyn Fn(&Rig)) -> Vec<String> {
    let mut wrong = Vec::new();
    for (name, act) in ACTS {
        let rig = Rig::new("cache_tree");
        prepare(&rig);
        let found = std::cell::RefCell::new(Vec::new());
        let looks = std::cell::Cell::new(0);
        act(&rig, &|step| {
            looks.set(looks.get() + 1);
            let look = cache_tree::look_at(&rig.dir).expect("an index");
            println!("EVIDENCE|{name}|{step}|{} valid, {} not, wrong {:?}", look.valid, look.invalid, look.wrong);
            found.borrow_mut().extend(look.wrong.iter().map(|line| format!("{name}: {step}: {line}")));
        });
        assert!(looks.get() > 0, "{name}: nobody looked");
        wrong.append(&mut found.borrow_mut());
    }
    wrong
}

#[test]
fn every_write_leaves_a_cache_of_trees_that_is_right() {
    assert_eq!(walk(&|_| {}), [""; 0]);
}

/// Version 4 (names cut at the front) and an index without the extension: the writes make their own.
#[test]
fn also_in_version_4_and_from_an_index_without_it() {
    assert_eq!(walk(&|rig| drop(git_ok(&rig.dir, &["update-index", "--index-version", "4"]))), [""; 0]);
    let without = |rig: &Rig| {
        let list = git_ok(&rig.dir, &["ls-files", "-s"]);
        git_ok(&rig.dir, &["read-tree", "--empty"]);
        common::run_input(&rig.dir, &list, &["update-index", "--index-info"]);
        git_ok(&rig.dir, &["update-index", "--refresh"]);
        assert_eq!(cache_tree::look_at(&rig.dir).unwrap().valid, 0, "no valid node");
    };
    assert_eq!(walk(&without), [""; 0]);
}

#[test]
fn with_sha256_names() {
    common::these_with_sha256_names(&["every_write_leaves", "a_wrong_node", "a_shown_status"], &[]);
}

/// How many objects of files `work` looks for once it has come to `step`. `fails`: from there on no tree can be remembered.
fn objects_after(step: &'static str, fails: bool, work: impl FnOnce()) -> usize {
    let seen = std::rc::Rc::new(std::cell::Cell::new(None));
    let count = std::rc::Rc::clone(&seen);
    sgd_core::native_write::set_failpoint(Some(Box::new(move |at| {
        if at == step {
            count.set(Some(0));
        }
        let looks = count.get()?;
        count.set(Some(looks + usize::from(at == "tree:object")));
        (fails && at == "index:remember").then_some(false)
    })));
    work();
    sgd_core::native_write::set_failpoint(None);
    seen.get().expect("the step was reached")
}

/// After a stash the index is HEAD's again, and after its way back it is the one from before. So the object of each file is not
/// looked for once more, which in a folder of 100,000 files was a tenth of a second. Where the tree can't be remembered they
/// are looked for as before, and nothing else is different.
#[test]
fn a_stash_and_its_way_back_know_the_tree_of_the_index_again() {
    const WIDE: usize = 300;
    let left = [false, true].map(|fails| {
        let rig = Rig::new(&format!("cache_tree_known_{fails}"));
        for n in 0..WIDE {
            write(&rig.dir, &format!("wide/f{n}"), &format!("{n}\n"));
        }
        commit_all(&rig.dir, T0 + 40, "wide");
        write(&rig.dir, "wide/f7", "changed\n");
        write(&rig.dir, "wide/new", "new\n");
        // (the tree above it can't be remembered then either, so the files beside the folder are looked for too)
        let beside = git_ok(&rig.dir, &["ls-tree", "HEAD"]).lines().filter(|line| line.contains(" blob ")).count();
        let state = || {
            let valid = cache_tree::assert_right(&rig.dir);
            (valid, git_ok(&rig.dir, &["ls-files", "-s"]), git_ok(&rig.dir, &["status", "--porcelain"]))
        };
        let looked = [
            objects_after("stash:index", fails, || rig.stash(true)),
            objects_after("stash-apply:index", fails, || rig.take_back(false)),
        ];
        assert_eq!(looked, if fails { [WIDE + beside; 2] } else { [0; 2] }, "{fails}");
        assert_eq!(state().2, " M wide/f7\n?? wide/new\n", "{fails}");
        assert_eq!((read(&rig.dir, "wide/f7"), read(&rig.dir, "wide/new")), ("changed\n".into(), "new\n".into()));
        state()
    });
    assert_eq!(left[0], left[1]);
}

/// The check itself: it sees a node of an older state, and one with another count, and takes Git's own for right.
#[test]
fn a_wrong_node_is_seen() {
    let rig = Rig::new("cache_tree_check");
    let index = git_dir(&rig.dir).join("index");
    let old = std::fs::read(&index).unwrap();
    let tree_of = |bytes: &[u8]| bytes.windows(4).rposition(|name| name == b"TREE").expect("the extension");
    let id_len = common::id_digits() / 2;
    let with_old =
        |new: &[u8]| [&new[..tree_of(new)], &old[tree_of(&old)..old.len() - id_len], &[0; 32][..id_len]].concat();

    write(&rig.dir, "dir/b.txt", "changed\n");
    git_ok(&rig.dir, &["add", "dir/b.txt"]);
    let right = cache_tree::look_at(&rig.dir).unwrap();
    assert!(right.invalid == 2 && right.valid > 5 && right.wrong.is_empty(), "{right:?}");
    // (a checksum of zeros says nothing about the length of the ids, so the file is made whole by Git's own hash)
    let sum = |mut bytes: Vec<u8>| {
        use sha1::Digest;
        let end = bytes.len() - id_len;
        let sum = if id_len == 32 {
            sha2::Sha256::digest(&bytes[..end]).to_vec()
        } else {
            sha1::Sha1::digest(&bytes[..end]).to_vec()
        };
        bytes[end..].copy_from_slice(&sum);
        bytes
    };
    let look = |bytes: Vec<u8>| cache_tree::look(&sum(bytes)).expect("an index").wrong;
    let changed = look(with_old(&std::fs::read(&index).unwrap()));
    assert_eq!(changed, ["'' has another tree than the node says", "'dir/' has another tree than the node says"]);

    write(&rig.dir, "dir/aa", "added\n");
    git_ok(&rig.dir, &["add", "dir/aa"]);
    let added = look(with_old(&std::fs::read(&index).unwrap()));
    assert_eq!(added.len(), 2, "{added:?}");
    assert!(added.iter().all(|line| line.contains("entries, the node says")), "{added:?}");
}

/// A tree of an early Git with the mode 664: Git's index says 644 and keeps that tree in its cache, which is right. With
/// other content under the same node it is not.
#[test]
fn a_tree_with_a_mode_of_an_early_git_is_right() {
    let rig = Rig::new("tree_cache_early_mode");
    let repo = git2::Repository::open(&rig.dir).unwrap();
    let blob = repo.blob(b"text\n").unwrap();
    let tree = |lines: &[(&str, &str, git2::Oid)]| {
        let text = |(mode, name, id): &(&str, &str, git2::Oid)| {
            [format!("{mode} {name}\0").as_bytes(), id.as_bytes()].concat()
        };
        let bytes: Vec<u8> = lines.iter().flat_map(text).collect();
        repo.odb().unwrap().write(git2::ObjectType::Tree, &bytes).unwrap()
    };
    let folder = tree(&[("100664", "e", blob), ("100775", "f", blob)]);
    let root = tree(&[("40000", "old", folder)]);
    git_ok(&rig.dir, &["read-tree", &root.to_string()]);
    let look = cache_tree::look_at(&rig.dir).unwrap();
    assert_eq!((look.valid, look.wrong.len()), (2, 2), "the premise: the entries give other trees: {look:?}");
    assert_eq!(cache_tree::assert_right(&rig.dir), 2);

    // the same length and the same modes, another id in the entry of the index
    let index = rig.dir.join(".git/index");
    let mut bytes = std::fs::read(&index).unwrap();
    let at = bytes.windows(20).position(|part| part == blob.as_bytes()).expect("the entry");
    bytes[at] ^= 1;
    let end = bytes.len() - 20;
    let sum = <sha1::Sha1 as sha1::Digest>::digest(&bytes[..end]);
    bytes[end..].copy_from_slice(&sum);
    std::fs::write(&index, bytes).unwrap();
    assert!(std::panic::catch_unwind(|| cache_tree::assert_right(&rig.dir)).is_err(), "other content passes");
}

type State = (&'static str, fn(&Rig));

/// States of an index that remembers trees, made with Git.
const STATES: &[State] = &[
    ("nothing is staged", |_| {}),
    ("a file is staged", |rig| rig.staged("dir/sub/c.txt")),
    ("a file is announced in a folder", |rig| {
        write(&rig.dir, "dir/new", "new\n");
        git_ok(&rig.dir, &["add", "--intent-to-add", "dir/new"]);
    }),
    ("a file is announced, and the trees are remembered again", |rig| {
        write(&rig.dir, "dir/new", "new\n");
        git_ok(&rig.dir, &["add", "--intent-to-add", "dir/new"]);
        git_ok(&rig.dir, &["write-tree"]);
    }),
    ("a conflict in a folder", |rig| drop(git_try(&rig.dir, &["merge", "clash"]))),
    ("files that are left out", |rig| {
        rig.staged("dir/sub/c.txt");
        for path in ["dir/b.txt", "other/d.txt"] {
            git_ok(&rig.dir, &["update-index", "--skip-worktree", path]);
            std::fs::remove_file(rig.dir.join(path)).unwrap();
        }
    }),
    ("a cone", |rig| {
        git_ok(&rig.dir, &["sparse-checkout", "set", "--cone", "dir"]);
        rig.staged("dir/b.txt");
    }),
    ("a submodule is staged at another commit", |rig| {
        write(&rig.dir, ".gitmodules", "[submodule \"mod\"]\n\tpath = dir/mod\n\turl = ../mod\n");
        std::fs::create_dir(rig.dir.join("dir/mod")).unwrap();
        let entry = |commit: &str| format!("160000,{},dir/mod", rig.id(commit));
        git_ok(&rig.dir, &["add", ".gitmodules"]);
        git_ok(&rig.dir, &["update-index", "--add", "--cacheinfo", &entry("side")]);
        git_dated_ok(&rig.dir, T0 + 40, &["commit", "-q", "-m", "a submodule"]);
        git_ok(&rig.dir, &["update-index", "--cacheinfo", &entry("clash")]);
    }),
    ("a staged change is taken back by hand", |rig| {
        rig.staged("dir/b.txt");
        git_ok(&rig.dir, &["update-index", "--cacheinfo", &format!("100644,{},dir/b.txt", rig.id("HEAD:dir/b.txt"))]);
    }),
    ("a mode alone", |rig| drop(git_ok(&rig.dir, &["update-index", "--chmod=+x", "dir/sub/c.txt"]))),
    ("a folder is taken out of the index", |rig| drop(git_ok(&rig.dir, &["rm", "-r", "-q", "--cached", "dir/sub"]))),
    ("a folder is removed", |rig| drop(git_ok(&rig.dir, &["rm", "-r", "-q", "other"]))),
    ("a branch without a commit", |rig| drop(git_ok(&rig.dir, &["checkout", "-q", "--orphan", "fresh"]))),
    ("HEAD went back alone", |rig| drop(git_ok(&rig.dir, &["reset", "-q", "--soft", "HEAD~1"]))),
    ("HEAD is another branch's alone", |rig| drop(git_ok(&rig.dir, &["reset", "-q", "--soft", "side"]))),
    ("the commit is made anew without a change", |rig| {
        git_dated_ok(&rig.dir, T0 + 50, &["commit", "-q", "--amend", "--no-edit"]);
    }),
    ("version 4", |rig| {
        git_ok(&rig.dir, &["update-index", "--index-version", "4"]);
        rig.staged("dir/sub/deep/d.txt");
    }),
    ("the trees of another branch", |rig| drop(git_ok(&rig.dir, &["read-tree", "side"]))),
    ("a branch read into a folder", |rig| drop(git_ok(&rig.dir, &["read-tree", "--prefix=copy/", "side"]))),
    (REPLACED, |rig| drop(git_ok(&rig.dir, &["replace", "main:dir", "side:dir"]))),
    (GRAFTS, |rig| {
        let grafts = git_dir(&rig.dir).join("info").join("grafts");
        std::fs::create_dir_all(grafts.parent().unwrap()).unwrap();
        std::fs::write(grafts, format!("{}\n", rig.id("main"))).unwrap();
    }),
];
const REPLACED: &str = "a tree is replaced";
const GRAFTS: &str = "grafts";

/// The status that is shown skips the folders whose trees the index remembers. In every state it says what Git's says, and what
/// the status says that decides about a write, which compares each folder.
#[test]
fn a_shown_status_is_gits_whatever_the_index_remembers() {
    let (mut wrong, mut with_trees) = (Vec::new(), 0);
    for (name, act) in STATES {
        let rig = Rig::new("cache_tree_shown");
        act(&rig);
        with_trees += usize::from(cache_tree::look_at(&rig.dir).expect("an index").valid > 0);
        let shown = rig.reader().status_or_refusal(&rig.at).unwrap();
        let read = rig.reader().status(&rig.at);
        if [REPLACED, GRAFTS].contains(name) {
            assert!(shown.refused.is_some() && read.is_err(), "{name}: {shown:?}");
            continue;
        }
        let read = read.unwrap();
        let git = common::oracle::status_changes(&rig.dir).unwrap();
        let rows = |changes: &[sgd_core::Change]| {
            // (a file that is only announced is named as unread, and has no row)
            let changes = changes.iter().filter(|change| shown.unread.iter().all(|file| file.path != change.path));
            changes.map(|change| format!("{change:?}")).collect::<Vec<_>>()
        };
        if rows(&shown.changes) != rows(&git) {
            wrong.push(format!("{name}:\n  shown {:#?}\n  Git   {:#?}", rows(&shown.changes), rows(&git)));
        }
        if format!("{shown:?}") != format!("{read:?}") {
            wrong.push(format!("{name}:\n  shown   {shown:?}\n  decides {read:?}"));
        }
        let is_announced = name.contains("announced");
        assert_eq!(shown.unread.len(), usize::from(is_announced), "{name}: {:?}", shown.unread);
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert!(with_trees > 15, "only {with_trees} of the states have a remembered tree");
}
