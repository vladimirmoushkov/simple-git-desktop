//! Merge, cherry-pick, stash, undo, worktree add and submodules in a sparse checkout, against Git, and what is left of
//! switching (submodules, a move that was interrupted): the same actions in two copies of a disposable repository, and after
//! each one the entries with their skip-worktree bits, the files, HEAD, the references and the status are compared. What Git
//! does in these cases is written down in `artifacts/nogit/design/sparse-*-behaviour.md`; the switch itself is in
//! `native_sparse_switch.rs`.
//!
//! - **Git loses a person's file:** the engine has to refuse, name the file and change nothing. Giving up a merge is the
//!   exception: it has to name the file beforehand (`merge_to_abort`) and then does as Git.
//! - **Git's undo leaves files out of the next commit:** the engine names them and asks first (`undo_that_asks`).
//! - **A conflict outside is marked as resolved and its file is not there:** the engine has to say that it would be recorded as
//!   deleted and ask first (`deletion_that_asks`).
//! - **Git refuses or fails:** the engine has to end with an error too, with nothing changed or with what Git leaves.
//!
//! The `..._can_be_met` tests run without our engine: Git stands in for it. Merges, cherry-picks, conflicts, submodule
//! updates, the squash, the undo, the stash and a new worktree work already. The others wait for the code
//! (`refuse_sparse_checkout`) and are ignored until then; each group goes with its own step. The generated ones read
//! `SPARSE_WRITES_SEED` and `SPARSE_WRITES_ROUNDS`.
#![cfg(unix)]

#[path = "common/mod.rs"]
mod common;
#[path = "native_write/rawindex.rs"]
#[allow(dead_code)]
mod rawindex;
#[path = "native_local_writes/support.rs"]
mod support;

use rawindex::RawIndex;
use sgd_core::{
    Cancel, Change, CherryPickOptions, ConflictSide, Git, StageDeletes, UndoLeavesOut, stage_deletes, undo_leaves_out,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use support::*;

const CONE: &str = "/*\n!/*/\n/in/\n";
/// [`CONE`] and the folder that it leaves out.
const WIDE: &str = "/*\n!/*/\n/in/\n/out/\n";
/// [`CONE`] without `in/deep`.
const NARROW: &str = "/*\n!/*/\n/in/\n!/in/*/\n";
/// A person's text.
const MINE: &str = "mine\n";
/// Every step has its own time, so that the commits of both copies are the same.
const START: i64 = T0 + 1000;

#[derive(Clone, Debug)]
enum Act {
    Switch(&'static str),
    Merge(&'static str),
    AbortMerge,
    Pick(&'static str),
    /// Without a commit: what it brings is staged.
    PickOnly(&'static str),
    AbortPick,
    SkipPick,
    ContinuePick,
    Take(&'static str, ConflictSide),
    Stage(&'static str),
    /// The person marks this conflict as resolved, by what is on the disk.
    Resolve(&'static str),
    /// The same in one call with an ordinary file outside: the conflict is recorded, the other file is refused.
    ResolveWith(&'static str, &'static str),
    Commit,
    /// With untracked files, or without.
    Stash(bool),
    Apply,
    Undo,
    /// A worktree beside the checkout: with a new branch at HEAD (None), or of this branch.
    AddWorktree(Option<&'static str>),
    /// `git submodule update`, with `--init` for the named ones.
    Submodules(&'static [&'static str]),
    LatestSubmodule(&'static str),
    /// A submodule at this path, of the repository of this name beside both copies.
    AddSubmodule(&'static str, &'static str),
    /// What a person does, in both copies; the words are for the printed run.
    #[allow(dead_code)]
    By(&'static str, fn(&Path)),
}
use Act::*;

impl Act {
    /// Whether Git stopped at a conflict, its work done. Every other failure is a refusal: exit code 1 alone does not tell,
    /// a fast-forward that is refused has it too.
    fn stopped(&self, d: &Path, git: &Out) -> bool {
        matches!(self, Merge(_) | Pick(_) | PickOnly(_) | SkipPick | ContinuePick | Apply)
            && git.code == 1
            // (a pick that changes nothing stops too, for the person to skip it)
            && (!git_ok(d, &["ls-files", "--unmerged"]).is_empty()
                || git_dir(d).join("CHERRY_PICK_HEAD").exists() && git.text().contains("cherry-pick is now empty"))
    }
}

struct Case {
    name: &'static str,
    setup: fn(&Path),
    runs: Vec<Vec<Act>>,
    /// The files of a person that Git loses, one for each run in which it does.
    lost: Vec<&'static str>,
    /// What only our refusal names, in every run.
    ours: Option<&'static str>,
}

fn case(name: &'static str, setup: fn(&Path), runs: Vec<Vec<Act>>) -> Case {
    Case { name, setup, runs, lost: Vec::new(), ours: None }
}

fn loses(files: &[&'static str], mut case: Case) -> Case {
    case.lost = files.to_vec();
    case
}

/// Git does it and keeps or takes the whole folder of a submodule; the engine refuses it by name, in a full checkout too.
fn refused_by_us(what: &'static str, mut case: Case) -> Case {
    case.ours = Some(what);
    case
}

/// The same actions by a merge and by a cherry-pick.
fn both(branch: &'static str) -> Vec<Vec<Act>> {
    vec![vec![Merge(branch)], vec![Pick(branch)]]
}

/// [`both`], each given up afterwards.
fn given_up(branch: &'static str) -> Vec<Vec<Act>> {
    vec![vec![Merge(branch), AbortMerge], vec![Pick(branch), AbortPick]]
}

// ---- the repositories ------------------------------------------------------------------------------------------------

/// The copy of Git and ours, each in a folder of its own, so that what stands beside a checkout has the same name in both.
fn empty_pair(sb: &Sandbox) -> Pair {
    let pair = Pair { git: sb.path("git").join("r"), native: sb.path("native").join("r") };
    pair.both(|d| {
        std::fs::create_dir_all(d).unwrap();
        git_ok(d, &["init", "-q", "--initial-branch=main"]);
        git_ok(d, &["config", "user.name", COMMITTER.0]);
        git_ok(d, &["config", "user.email", COMMITTER.1]);
        git_ok(d, &["config", "core.autocrlf", "false"]);
    });
    pair
}

fn beside(d: &Path, name: &str) -> PathBuf {
    d.parent().unwrap().join(name)
}

fn remove(d: &Path, name: &str) {
    let path = d.join(name);
    if path.is_dir() && !path.is_symlink() {
        std::fs::remove_dir_all(path).unwrap();
    } else {
        std::fs::remove_file(path).unwrap();
    }
}

fn commit_all(d: &Path, message: &str, time: i64) {
    git_ok(d, &["add", "-A", "--sparse"]);
    git_dated_ok(d, time, &["commit", "-q", "--allow-empty", "-m", message]);
}

fn branch(d: &Path, name: &str, from: &str, change: &dyn Fn()) {
    git_ok(d, &["switch", "-q", "-c", name, from]);
    change();
    commit_all(d, name, T0 + 60);
    git_ok(d, &["switch", "-q", "main"]);
}

fn patterns(d: &Path, cone: bool, text: &str) {
    git_ok(d, &["config", "core.sparseCheckoutCone", if cone { "true" } else { "false" }]);
    std::fs::write(git_dir(d).join("info/sparse-checkout"), text).unwrap();
}

fn sparse(d: &Path) {
    git_ok(d, &["config", "core.sparseCheckout", "true"]);
    std::fs::create_dir_all(git_dir(d).join("info")).unwrap();
    patterns(d, true, CONE);
    git_ok(d, &["read-tree", "-mu", "HEAD"]);
}

fn base_files(d: &Path) {
    for (name, text) in [
        ("top.txt", "top\n"),
        ("in/a.txt", "a\n"),
        ("in/deep/b.txt", "b\n"),
        ("out/c.txt", "c\n"),
        ("out/d.txt", "d\n"),
        ("out/deep/e.txt", "e\n"),
    ] {
        write(d, name, text);
    }
}

/// `plain` of the merges, `many` of the moves.
fn many_changes(d: &Path) {
    write(d, "in/a.txt", "a2\n");
    write(d, "out/c.txt", "c2\n");
    write(d, "in/new.txt", "new\n");
    write(d, "out/new.txt", "new\n");
    remove(d, "out/d.txt");
}

const OURS: &str = "ours\n2\n3\n4\n5\n";

fn merge_base(d: &Path) {
    base_files(d);
    write(d, "in/m.txt", "1\n2\n3\n4\n5\n");
    write(d, "out/m.txt", "1\n2\n3\n4\n5\n");
    commit_all(d, "start", T0);
    git_ok(d, &["branch", "start"]);
    write(d, "in/m.txt", OURS);
    write(d, "out/m.txt", OURS);
    write(d, "out/both.txt", "ours\n");
    commit_all(d, "ours", T0 + 30);
    let theirs = |name: &str| write(d, name, "theirs\n2\n3\n4\n5\n");
    branch(d, "plain", "start", &|| many_changes(d));
    branch(d, "content", "start", &|| {
        write(d, "in/m.txt", "1\n2\n3\n4\ntheirs\n");
        write(d, "out/m.txt", "1\n2\n3\n4\ntheirs\n");
    });
    branch(d, "outside", "start", &|| {
        theirs("out/m.txt");
        write(d, "in/a.txt", "a2\n");
    });
    branch(d, "inside", "start", &|| {
        theirs("in/m.txt");
        write(d, "out/c.txt", "c2\n");
    });
    branch(d, "deleted", "start", &|| remove(d, "out/m.txt"));
    branch(d, "added", "start", &|| write(d, "out/both.txt", "theirs\n"));
    branch(d, "movedin", "start", &|| std::fs::rename(d.join("out/m.txt"), d.join("in/r.txt")).unwrap());
    branch(d, "movedout", "start", &|| std::fs::rename(d.join("in/m.txt"), d.join("out/r.txt")).unwrap());
}

fn plain_base(d: &Path) {
    base_files(d);
    commit_all(d, "base", T0);
    branch(d, "many", "main", &|| {
        many_changes(d);
        remove(d, "in/deep/b.txt");
        write(d, "z.txt", "z\n");
    });
}

fn undo_base(d: &Path) {
    base_files(d);
    commit_all(d, "one", T0);
    many_changes(d);
    remove(d, "in/deep/b.txt");
    commit_all(d, "two", T0 + 30);
}

/// The commits `lib 1` and `lib 2` of the submodules' repository, which both copies share.
fn library(d: &Path) -> (PathBuf, [String; 2]) {
    let lib = d.parent().unwrap().parent().unwrap().join("lib");
    if !lib.exists() {
        std::fs::create_dir_all(&lib).unwrap();
        git_ok(&lib, &["init", "-q", "--initial-branch=main"]);
        for n in [1, 2] {
            write(&lib, "f.txt", &format!("lib {n}\n"));
            commit_all(&lib, &format!("lib {n}"), T0 + n);
        }
    }
    let id = |spec: &str| git_ok(&lib, &["rev-parse", spec]).trim().to_string();
    let ids = [id("main~1"), id("main")];
    (lib, ids)
}

const SUBS: [&str; 2] = ["in/sub", "out/sub"];

fn record(d: &Path, id: &str, paths: &[&str]) {
    for path in paths {
        git_ok(d, &["update-index", "--add", "--cacheinfo", &format!("160000,{id},{path}")]);
    }
}

fn submodule_base(d: &Path) {
    allow_file_protocol();
    let (lib, [one, two]) = library(d);
    base_files(d);
    for path in SUBS {
        git_ok(d, &["submodule", "--quiet", "add", lib.to_str().unwrap(), path]);
        git_ok(&d.join(path), &["checkout", "-q", &one]);
    }
    commit_all(d, "base", T0);
    let made = |name: &str, change: &dyn Fn()| {
        git_ok(d, &["switch", "-q", "-c", name, "main"]);
        change();
        git_dated_ok(d, T0 + 60, &["commit", "-q", "--allow-empty", "-m", name]);
        git_ok(d, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        git_ok(d, &["reset", "-q"]);
    };
    made("same", &|| ());
    made("moved", &|| record(d, &two, &SUBS));
    made("added", &|| record(d, &one, &["in/sub2", "out/sub2"]));
    made("removed", &|| drop(git_ok(d, &["rm", "-q", "--cached", "in/sub", "out/sub"])));
    made("replaced", &|| {
        git_ok(d, &["rm", "-q", "--cached", "in/sub", "out/sub"]);
        let blob = git_ok(d, &["rev-parse", "main:top.txt"]);
        for path in SUBS {
            git_ok(d, &["update-index", "--add", "--cacheinfo", &format!("100644,{},{path}", blob.trim())]);
        }
    });
}

/// The submodules of [`SUBS`] with folders of their own: `in/` and `out/`, and the library as a submodule in `out/nest`. The
/// second commit changes, adds and removes a file in both.
fn laid_out_base(d: &Path) {
    allow_file_protocol();
    let lib = library(d).0;
    let laid = lib.with_file_name("laid");
    if !laid.exists() {
        std::fs::create_dir_all(&laid).unwrap();
        git_ok(&laid, &["init", "-q", "--initial-branch=main"]);
        for name in ["top.txt", "in/a.txt", "in/gone.txt", "out/b.txt", "out/same.txt", "out/gone.txt"] {
            write(&laid, name, "1\n");
        }
        git_ok(&laid, &["submodule", "--quiet", "add", lib.to_str().unwrap(), "out/nest"]);
        commit_all(&laid, "laid 1", T0 + 1);
        for name in ["top.txt", "in/a.txt", "in/new.txt", "out/b.txt", "out/new.txt"] {
            write(&laid, name, "2\n");
        }
        remove(&laid, "in/gone.txt");
        remove(&laid, "out/gone.txt");
        commit_all(&laid, "laid 2", T0 + 2);
    }
    base_files(d);
    for path in SUBS {
        git_ok(d, &["submodule", "--quiet", "add", laid.to_str().unwrap(), path]);
        git_ok(&d.join(path), &["checkout", "-q", "main~1"]);
        git_ok(&d.join(path), &["submodule", "--quiet", "update", "--init"]);
    }
    commit_all(d, "base", T0);
}

/// Both submodules get these patterns, and their files are laid out by them.
fn own_patterns(d: &Path, cone: bool, text: &str) {
    for path in SUBS {
        let inner = d.join(path);
        git_ok(&inner, &["config", "core.sparseCheckout", "true"]);
        git_ok(&inner, &["config", "core.sparseCheckoutCone", if cone { "true" } else { "false" }]);
        write(&git_dir(d).join("modules").join(path), "info/sparse-checkout", text);
        git_ok(&inner, &["sparse-checkout", "reapply"]);
    }
}

/// The second commit of the submodules is recorded.
fn record_second(d: &Path) {
    let laid = library(d).0.with_file_name("laid");
    record(d, git_ok(&laid, &["rev-parse", "main"]).trim(), &SUBS);
}

fn own_cone(d: &Path) {
    own_patterns(d, true, CONE);
    record_second(d);
}

/// The folders of both submodules are gone; their repositories are there, with their patterns.
fn folders_gone(d: &Path) {
    for path in SUBS {
        std::fs::remove_dir_all(d.join(path)).unwrap();
        std::fs::create_dir_all(d.join(path)).unwrap();
    }
}

fn own_patterns_cases() -> Vec<Case> {
    let named = || vec![Submodules(&["in/sub"])];
    vec![
        case("a cone", own_cone, vec![vec![Submodules(&[])], named(), vec![Submodules(&["in/sub", "out/sub"])]]),
        case(
            "a cone, in a sparse checkout",
            |d| (own_cone(d), sparse(d)).1,
            vec![vec![Submodules(&[])], vec![Submodules(&["out/sub"])]],
        ),
        case("lines", |d| (own_patterns(d, false, "/in/\n"), record_second(d)).1, vec![named()]),
        case(
            "switched on, without a pattern file",
            |d| {
                own_cone(d);
                std::fs::remove_file(git_dir(d).join("modules/in/sub/info/sparse-checkout")).unwrap();
            },
            vec![named()],
        ),
        case(
            "the latest commit",
            |d| own_patterns(d, true, CONE),
            vec![vec![LatestSubmodule("in/sub"), LatestSubmodule("out/sub")]],
        ),
        case(
            "the patterns hold more since",
            |d| {
                own_cone(d);
                write(&git_dir(d).join("modules/in/sub"), "info/sparse-checkout", WIDE);
            },
            vec![named()],
        ),
        case(
            "the patterns hold less since",
            |d| {
                own_patterns(d, true, WIDE);
                record_second(d);
                write(&git_dir(d).join("modules/in/sub"), "info/sparse-checkout", CONE);
            },
            vec![named()],
        ),
        case(
            "a file outside is there again",
            |d| (own_cone(d), write(d, "in/sub/out/b.txt", "1\n"), write(d, "in/sub/out/same.txt", "1\n")).2,
            vec![named()],
        ),
        case("an edited file outside changes", |d| (own_cone(d), mine(d, &["in/sub/out/b.txt"])).1, vec![named()]),
        case("an edited file outside stays", |d| (own_cone(d), mine(d, &["in/sub/out/same.txt"])).1, vec![named()]),
        case("an edited file inside changes", |d| (own_cone(d), mine(d, &["in/sub/in/a.txt"])).1, vec![named()]),
        case("an untracked file outside", |d| (own_cone(d), mine(d, &["in/sub/out/new.txt"])).1, vec![named()]),
        case(
            "files outside are expected",
            |d| {
                own_cone(d);
                expect_files(&d.join("in/sub"));
                mine(d, &["in/sub/out/b.txt"]);
            },
            vec![named()],
        ),
        case("the folders are gone", |d| (own_patterns(d, true, CONE), folders_gone(d)).1, vec![named()]),
        case("the folders are gone, another commit", |d| (own_cone(d), folders_gone(d)).1, vec![named()]),
        case(
            "deinitialized",
            |d| {
                own_patterns(d, true, CONE);
                git_ok(d, &["submodule", "--quiet", "deinit", "--force", "--all"]);
            },
            vec![vec![Submodules(&["in/sub", "out/sub"])]],
        ),
        case(
            "the folders are gone, switched on without a pattern file",
            |d| {
                own_patterns(d, true, CONE);
                folders_gone(d);
                std::fs::remove_file(git_dir(d).join("modules/in/sub/info/sparse-checkout")).unwrap();
            },
            vec![named()],
        ),
    ]
}

/// Git reads this for the clone of a submodule from the global configuration, which only this program's repositories use.
fn allow_file_protocol() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| std::fs::write(&environment().global, "[protocol \"file\"]\n\tallow = always\n").unwrap());
}

// ---- what a person did -------------------------------------------------------------------------------------------------

fn mine(d: &Path, names: &[&str]) {
    names.iter().for_each(|name| write(d, name, MINE));
}

fn ignore(d: &Path, line: &str) {
    std::fs::write(git_dir(d).join("info/exclude"), format!("{line}\n")).unwrap();
}

fn expect_files(d: &Path) {
    git_ok(d, &["config", "sparse.expectFilesOutsideOfPatterns", "true"]);
}

fn link_out(d: &Path, files: &[&str]) {
    let away = beside(d, "away");
    std::fs::create_dir_all(&away).unwrap();
    mine(&away, files);
    std::os::unix::fs::symlink("../away", d.join("out")).unwrap();
}

fn stage_text(d: &Path, name: &str) {
    write(d, name, "staged\n");
    git_ok(d, &["add", "--sparse", name]);
}

fn staged_only(d: &Path, name: &str) {
    stage_text(d, name);
    remove(d, name);
}

/// A commit that changes `name`; a file outside is taken away again.
fn later(d: &Path, name: &str) {
    write(d, name, "later\n");
    git_ok(d, &["add", "--sparse", name]);
    git_dated_ok(d, T0 + 90, &["commit", "-q", "-m", "later"]);
    if name.starts_with("out/") {
        remove(d, name);
        git_ok(d, &["update-index", "--skip-worktree", name]);
    }
}

/// A stash that deletes `out/c.txt`, and holds what `more` changes, from before the checkout was sparse.
fn deleted_before(d: &Path, more: fn(&Path)) {
    remove(d, "out/c.txt");
    more(d);
    git_dated_ok(d, T0 + 80, &["stash", "push", "-q", "--include-untracked"]);
    sparse(d);
}

/// `name` is outside, was there again, and was deleted: its entry has no mark, and there is no file.
fn deleted_outside(d: &Path, name: &str) {
    git_ok(d, &["update-index", "--no-skip-worktree", name]);
    assert!(gone(d, name) && git_ok(d, &["status", "--porcelain"]).contains(&format!(" D {name}")), "the fixture");
}

/// The deletions outside are staged (`git commit --all` leaves them out) and committed.
fn commit_deletions(d: &Path) {
    git_ok(d, &["add", "--sparse", "--update"]);
    git_dated_ok(d, T0 + 95, &["commit", "-q", "-m", "all"]);
}

/// A commit that deletes `out/c.txt`.
fn delete_later(d: &Path) {
    git_ok(d, &["rm", "-q", "--cached", "--sparse", "out/c.txt"]);
    git_dated_ok(d, T0 + 90, &["commit", "-q", "-m", "deleted"]);
}

/// `git merge --autostash` stopped at `in/a.txt`, and has put aside what `more` changes.
fn stopped_with_autostash(d: &Path, more: fn(&Path)) {
    sparse(d);
    later(d, "in/a.txt");
    more(d);
    assert_eq!(git_dated_try(d, START, &["merge", "--no-edit", "--autostash", "many"]).code, 1);
    assert!(git_dir(d).join("MERGE_AUTOSTASH").exists(), "the fixture");
}

fn solved(d: &Path) {
    write(d, "in/a.txt", "solved\n");
    git_ok(d, &["add", "in/a.txt"]);
}

fn no_patterns(d: &Path) {
    std::fs::remove_file(git_dir(d).join("info/sparse-checkout")).unwrap();
}

// ---- the cases -----------------------------------------------------------------------------------------------------------

fn merge_cases() -> Vec<Case> {
    let mut all = vec![
        case("plain", sparse, both("plain")),
        case("content", sparse, both("content")),
        case("conflict outside", sparse, given_up("outside")),
        case(
            "the file in conflict outside is deleted, then it is given up",
            sparse,
            vec![
                vec![Merge("outside"), By("delete", |d| remove(d, "out/m.txt")), AbortMerge],
                vec![Pick("outside"), By("delete", |d| remove(d, "out/m.txt")), AbortPick],
            ],
        ),
        case(
            "deleted there, edited here and still on the disk, outside",
            |d| (sparse(d), mine(d, &["out/m.txt"])).1,
            both("deleted"),
        ),
        case("conflict outside, the pick is skipped", sparse, vec![vec![Pick("outside"), SkipPick]]),
        case("conflict inside", sparse, given_up("inside")),
        case(
            "conflict inside, resolved by a side",
            sparse,
            vec![
                vec![Merge("inside"), Take("in/m.txt", ConflictSide::Theirs), Commit],
                vec![Merge("inside"), Take("in/m.txt", ConflictSide::Ours), Commit],
                vec![Pick("inside"), Take("in/m.txt", ConflictSide::Theirs), ContinuePick],
            ],
        ),
        case(
            "conflict outside, resolved by a side",
            sparse,
            vec![
                vec![Merge("outside"), Take("out/m.txt", ConflictSide::Theirs), Commit],
                vec![Merge("outside"), Take("out/m.txt", ConflictSide::Ours), Commit],
                vec![Pick("outside"), Take("out/m.txt", ConflictSide::Theirs), ContinuePick],
                vec![Merge("added"), Take("out/both.txt", ConflictSide::Theirs), Commit],
            ],
        ),
        case(
            "conflict inside, resolved by hand",
            sparse,
            vec![
                vec![Merge("inside"), By("resolve", |d| write(d, "in/m.txt", "resolved\n")), Stage("in/m.txt"), Commit],
                vec![
                    Pick("inside"),
                    By("resolve", |d| write(d, "in/m.txt", "resolved\n")),
                    Stage("in/m.txt"),
                    ContinuePick,
                ],
            ],
        ),
        case("deleted there, changed here, outside", sparse, given_up("deleted")),
        case("added on both sides, outside", sparse, given_up("added")),
        case("moved in", sparse, both("movedin")),
        case("moved out", sparse, both("movedout")),
        case(
            "the file in conflict is there again, edited",
            |d| (sparse(d), mine(d, &["out/m.txt"])).1,
            both("outside"),
        ),
        case("a merged file is there again, edited", |d| (sparse(d), mine(d, &["out/m.txt"])).1, both("content")),
        case("a merged file is there again, clean", |d| (sparse(d), write(d, "out/m.txt", OURS)).1, both("content")),
        case("an unconcerned file is there again, edited", |d| (sparse(d), mine(d, &["out/m.txt"])).1, both("plain")),
        case("the same with a conflict inside", |d| (sparse(d), mine(d, &["out/m.txt"])).1, given_up("inside")),
        case("a file that changes is there again, edited", |d| (sparse(d), mine(d, &["out/c.txt"])).1, both("plain")),
        case("a file that goes is there again, edited", |d| (sparse(d), mine(d, &["out/d.txt"])).1, both("plain")),
        case(
            "an unconcerned file is there again, clean",
            |d| (sparse(d), write(d, "out/deep/e.txt", "e\n")).1,
            both("plain"),
        ),
        case(
            "the same with a conflict outside",
            |d| (sparse(d), write(d, "out/deep/e.txt", "e\n")).1,
            given_up("outside"),
        ),
        case("untracked where a new file comes, outside", |d| (sparse(d), mine(d, &["out/new.txt"])).1, both("plain")),
        loses(
            &["in/new.txt"; 2],
            case(
                "untracked where a new file comes, inside",
                |d| (sparse(d), mine(d, &["in/new.txt"])).1,
                both("plain"),
            ),
        ),
        loses(
            &["in/new.txt/own.txt"; 2],
            case("an untracked folder there", |d| (sparse(d), mine(d, &["in/new.txt/own.txt"])).1, both("plain")),
        ),
        loses(
            &["in/r.txt"; 2],
            case("untracked where a moved file comes in", |d| (sparse(d), mine(d, &["in/r.txt"])).1, both("movedin")),
        ),
        case("untracked where a moved file goes out", |d| (sparse(d), mine(d, &["out/r.txt"])).1, both("movedout")),
        case("untracked beside left-out files", |d| (sparse(d), mine(d, &["out/own.txt"])).1, given_up("outside")),
        case(
            "a link for the folder outside, a file behind it",
            |d| (sparse(d), link_out(d, &["m.txt", "own.txt"])).1,
            vec![vec![Merge("outside")], vec![Pick("outside")], vec![Merge("plain")]],
        ),
        // Git picks it, and the index then says of a file behind the link that it is part of the checkout. Refused with the
        // link named, as a switch is
        refused_by_us(
            "out",
            case("the same, picked", |d| (sparse(d), link_out(d, &["m.txt", "own.txt"])).1, vec![vec![Pick("plain")]]),
        ),
        case("a link to an empty folder", |d| (sparse(d), link_out(d, &[])).1, both("plain")),
        loses(
            &["out"; 2],
            case("the same with a conflict outside", |d| (sparse(d), link_out(d, &[])).1, both("outside")),
        ),
        case("patterns now hold the folder outside", |d| (sparse(d), patterns(d, true, WIDE)).1, both("plain")),
        case("the same with a conflict there", |d| (sparse(d), patterns(d, true, WIDE)).1, both("outside")),
        case(
            "the same, an edited file there",
            |d| {
                sparse(d);
                patterns(d, true, WIDE);
                mine(d, &["out/deep/e.txt"]);
            },
            both("plain"),
        ),
        case("patterns no longer hold in/deep", |d| (sparse(d), patterns(d, true, NARROW)).1, both("plain")),
        case("the same with a conflict", |d| (sparse(d), patterns(d, true, NARROW)).1, both("inside")),
        case(
            "the same, an edited file there",
            |d| {
                sparse(d);
                patterns(d, true, NARROW);
                mine(d, &["in/deep/b.txt"]);
            },
            both("plain"),
        ),
        loses(
            &["out/m.txt"; 2],
            case(
                "files expected outside, the one in conflict is edited",
                |d| {
                    sparse(d);
                    expect_files(d);
                    mine(d, &["out/m.txt"]);
                },
                both("outside"),
            ),
        ),
        case(
            "files expected outside, a merged one is edited",
            |d| {
                sparse(d);
                expect_files(d);
                mine(d, &["out/m.txt"]);
            },
            both("content"),
        ),
        case(
            "files expected outside, an unconcerned one is edited",
            |d| {
                sparse(d);
                expect_files(d);
                mine(d, &["out/deep/e.txt"]);
            },
            [both("plain"), given_up("outside")].concat(),
        ),
        case("a staged change outside without its file", |d| (sparse(d), staged_only(d, "out/c.txt")).1, both("plain")),
        case(
            "a left-out file is written during a conflict",
            sparse,
            vec![
                vec![Merge("inside"), By("edit", |d| mine(d, &["out/c.txt"])), AbortMerge],
                vec![Merge("inside"), By("edit", |d| mine(d, &["out/deep/e.txt"])), AbortMerge],
                vec![Pick("inside"), By("edit", |d| mine(d, &["out/c.txt"])), AbortPick],
                vec![Pick("inside"), By("edit", |d| mine(d, &["out/deep/e.txt"])), AbortPick],
            ],
        ),
        loses(
            &["out/m.txt"],
            case(
                "the file in conflict outside is edited, then the merge is given up",
                sparse,
                vec![vec![Merge("outside"), By("edit", |d| mine(d, &["out/m.txt"])), AbortMerge]],
            ),
        ),
        case("no pattern file", |d| (sparse(d), no_patterns(d)).1, [both("plain"), both("outside")].concat()),
    ];
    all.push(case(
        "ignored where a new file comes, inside",
        |d| {
            sparse(d);
            mine(d, &["in/new.txt"]);
            ignore(d, "new.txt");
        },
        both("plain"),
    ));
    all
}

fn stash_cases() -> Vec<Case> {
    let there_and_back = || vec![vec![Stash(false), Apply]];
    let with_untracked = || vec![vec![Stash(true), Apply]];
    vec![
        case(
            "a file inside is edited",
            |d| (sparse(d), mine(d, &["in/a.txt"])).1,
            vec![
                vec![Stash(false), Apply],
                vec![Stash(false), By("commit inside", |d| later(d, "in/a.txt")), Apply],
                vec![Stash(false), By("commit outside", |d| later(d, "out/c.txt")), Apply],
            ],
        ),
        case(
            "staged and edited",
            |d| {
                sparse(d);
                stage_text(d, "in/a.txt");
                mine(d, &["in/a.txt"]);
            },
            there_and_back(),
        ),
        case(
            "a left-out file is there again, edited",
            |d| (sparse(d), mine(d, &["out/c.txt"])).1,
            vec![
                vec![Stash(false), Apply],
                vec![Stash(false), By("commit it", |d| later(d, "out/c.txt")), Apply],
                vec![Stash(false), By("another edit", |d| write(d, "out/c.txt", "other\n")), Apply],
                vec![Stash(false), By("the old text", |d| write(d, "out/c.txt", "c\n")), Apply],
            ],
        ),
        case(
            "the same and one inside",
            |d| (sparse(d), mine(d, &["out/c.txt", "in/a.txt"])).1,
            vec![
                vec![Stash(false), Apply],
                vec![Stash(false), By("another edit", |d| write(d, "in/a.txt", "other\n")), Apply],
                vec![Stash(false), By("an unconcerned file", |d| write(d, "out/deep/e.txt", "other\n")), Apply],
            ],
        ),
        case(
            "staged inside and edited outside",
            |d| {
                sparse(d);
                stage_text(d, "in/a.txt");
                mine(d, &["out/c.txt"]);
            },
            there_and_back(),
        ),
        case(
            "staged outside and edited to another text",
            |d| {
                sparse(d);
                stage_text(d, "out/c.txt");
                mine(d, &["out/c.txt"]);
            },
            there_and_back(),
        ),
        case(
            "staged outside, and the old text is there",
            |d| {
                sparse(d);
                stage_text(d, "out/c.txt");
                write(d, "out/c.txt", "c\n");
            },
            there_and_back(),
        ),
        case(
            "a left-out file is there again, clean",
            |d| {
                sparse(d);
                write(d, "out/c.txt", "c\n");
                mine(d, &["in/a.txt"]);
            },
            there_and_back(),
        ),
        case(
            "untracked files on both sides",
            |d| (sparse(d), mine(d, &["out/own.txt", "in/own.txt"])).1,
            vec![
                vec![Stash(true), Apply],
                vec![Stash(true), By("one is there again", |d| write(d, "out/own.txt", "other\n")), Apply],
            ],
        ),
        case(
            "an ignored file outside",
            |d| {
                sparse(d);
                mine(d, &["out/own.txt", "out/x.log", "in/x.log"]);
                ignore(d, "*.log");
            },
            with_untracked(),
        ),
        case(
            "an untracked file outside stays",
            |d| (sparse(d), mine(d, &["out/own.txt", "in/a.txt"])).1,
            [there_and_back(), with_untracked()].concat(),
        ),
        case(
            "untracked files, and other patterns before they come back",
            |d| (sparse(d), mine(d, &["in/own.txt"])).1,
            vec![
                vec![Stash(true), By("wider patterns", |d| patterns(d, true, WIDE)), Apply],
                vec![Stash(true), By("narrower patterns", |d| patterns(d, true, NARROW)), Apply],
            ],
        ),
        case("staged outside without its file", |d| (sparse(d), staged_only(d, "out/c.txt")).1, there_and_back()),
        case("staged outside with its file", |d| (sparse(d), stage_text(d, "out/c.txt")).1, there_and_back()),
        case(
            "staged outside with the bit",
            |d| {
                sparse(d);
                staged_only(d, "out/c.txt");
                git_ok(d, &["update-index", "--skip-worktree", "out/c.txt"]);
            },
            there_and_back(),
        ),
        case("a new file staged outside", |d| (sparse(d), stage_text(d, "out/new.txt")).1, there_and_back()),
        case(
            "a deletion staged outside",
            |d| {
                sparse(d);
                git_ok(d, &["rm", "-q", "--cached", "--sparse", "out/c.txt"]);
            },
            there_and_back(),
        ),
        case("a file inside is deleted", |d| (sparse(d), remove(d, "in/a.txt")).1, there_and_back()),
        case(
            "files expected outside",
            |d| {
                sparse(d);
                expect_files(d);
                mine(d, &["out/c.txt", "in/a.txt"]);
            },
            there_and_back(),
        ),
        loses(
            &["in/a.txt"],
            case(
                "files expected outside, a file inside has the bit and is edited",
                |d| {
                    sparse(d);
                    expect_files(d);
                    git_ok(d, &["update-index", "--skip-worktree", "in/a.txt"]);
                    mine(d, &["in/a.txt", "top.txt"]);
                },
                vec![vec![Stash(false)]],
            ),
        ),
        case(
            "patterns now hold the folder outside",
            |d| {
                sparse(d);
                patterns(d, true, WIDE);
                mine(d, &["in/a.txt"]);
            },
            there_and_back(),
        ),
        case(
            "patterns no longer hold in/deep, edited there",
            |d| {
                sparse(d);
                patterns(d, true, NARROW);
                mine(d, &["in/deep/b.txt"]);
            },
            there_and_back(),
        ),
        case(
            "patterns no longer hold in/deep, edited elsewhere",
            |d| {
                sparse(d);
                patterns(d, true, NARROW);
                mine(d, &["in/a.txt"]);
            },
            there_and_back(),
        ),
        case(
            "the stash is older than the sparse checkout",
            |d| {
                mine(d, &["in/a.txt", "out/c.txt", "out/own.txt"]);
                git_dated_ok(d, T0 + 80, &["stash", "push", "-q", "--include-untracked"]);
                sparse(d);
            },
            vec![
                vec![Apply],
                vec![By("an edit in the way", |d| write(d, "out/c.txt", "other\n")), Apply],
                vec![By("an untracked file in the way", |d| write(d, "out/own.txt", "other\n")), Apply],
                vec![By("commit outside", |d| later(d, "out/c.txt")), Apply],
                vec![By("commit inside", |d| later(d, "in/a.txt")), Apply],
            ],
        ),
        case(
            "the same with a staged deletion and a staged new file",
            |d| {
                remove(d, "out/c.txt");
                mine(d, &["out/new.txt"]);
                git_ok(d, &["add", "-A"]);
                git_dated_ok(d, T0 + 80, &["stash", "push", "-q"]);
                sparse(d);
            },
            vec![vec![Apply], vec![By("untracked there", |d| write(d, "out/new.txt", "other\n")), Apply]],
        ),
        // a deletion outside that is not staged: Git shows it afterwards, whatever else is in the stash
        case(
            "a deletion outside",
            |d| deleted_before(d, |_| {}),
            vec![
                vec![Apply, By("commit", commit_deletions), Switch("many")],
                vec![Apply, Stash(false), Apply],
                vec![By("its folder is there", |d| write(d, "out/own.txt", "own\n")), Apply],
                vec![By("its folder is there, empty", |d| std::fs::create_dir(d.join("out")).unwrap()), Apply],
                vec![By("another text is there", |d| write(d, "out/c.txt", "other\n")), Apply],
                vec![By("the old text is there", |d| write(d, "out/c.txt", "c\n")), Apply],
                vec![By("HEAD deletes it too", delete_later), Apply],
                vec![By("HEAD changes it", |d| later(d, "out/c.txt")), Apply],
                vec![By("HEAD changes one inside", |d| later(d, "in/a.txt")), Apply],
                vec![By("rules that are no cone", |d| patterns(d, false, "/*\n!/out/\n")), Apply],
                vec![By("patterns that hold the folder", |d| patterns(d, true, WIDE)), Apply],
                vec![By("a link to an empty folder", |d| link_out(d, &[])), Apply],
                vec![By("no pattern file", no_patterns), Apply],
                vec![By("files expected outside", expect_files), Apply],
            ],
        ),
        case(
            "a deletion outside and a change inside",
            |d| deleted_before(d, |d| mine(d, &["in/a.txt"])),
            vec![
                vec![Apply],
                vec![By("another text is there", |d| write(d, "out/c.txt", "other\n")), Apply],
                vec![By("a conflict inside", |d| later(d, "in/a.txt")), Apply],
                vec![By("rules that are no cone", |d| patterns(d, false, "/*\n!/out/\n")), Apply],
            ],
        ),
        case(
            "a deletion outside and a staged change inside",
            |d| deleted_before(d, |d| stage_text(d, "in/a.txt")),
            vec![
                vec![Apply],
                vec![By("another text is there", |d| write(d, "out/c.txt", "other\n")), Apply],
                vec![By("HEAD deletes it too", delete_later), Apply],
                vec![By("HEAD changes it", |d| later(d, "out/c.txt")), Apply],
            ],
        ),
        case(
            "a deletion outside and a change outside",
            |d| deleted_before(d, |d| mine(d, &["out/d.txt"])),
            vec![vec![Apply]],
        ),
        case(
            "a deletion outside and a staged change outside",
            |d| deleted_before(d, |d| stage_text(d, "out/d.txt")),
            vec![vec![Apply]],
        ),
        case(
            "a deletion outside and a staged one of another file",
            |d| deleted_before(d, |d| _ = git_ok(d, &["rm", "-q", "out/d.txt"])),
            vec![vec![Apply]],
        ),
        case(
            "a deletion outside and one inside, and a new file on both sides",
            |d| deleted_before(d, |d| (remove(d, "in/a.txt"), mine(d, &["in/own.txt", "out/own.txt"])).1),
            vec![vec![Apply]],
        ),
        case(
            "staged with another text outside, and then deleted",
            |d| {
                stage_text(d, "out/c.txt");
                deleted_before(d, |_| {});
            },
            vec![vec![Apply]],
        ),
        case(
            "a deletion outside that is made in the sparse checkout",
            |d| (sparse(d), deleted_outside(d, "out/c.txt")).1,
            there_and_back(),
        ),
        case(
            "a deletion outside, and a switch in between",
            |d| (sparse(d), deleted_outside(d, "out/deep/e.txt"), mine(d, &["top.txt"])).2,
            vec![vec![Stash(true), Switch("many"), Apply]],
        ),
        case(
            "a deletion outside of a file that the other branch does not have",
            |d| (sparse(d), deleted_outside(d, "out/d.txt"), mine(d, &["top.txt"])).2,
            vec![vec![Stash(true), Switch("many"), Apply]],
        ),
        // (a merge that Git began: the engine begins none while there is something to put aside)
        case(
            "a deletion outside, put aside by a merge",
            |d| stopped_with_autostash(d, |d| deleted_outside(d, "out/deep/e.txt")),
            vec![vec![AbortMerge], vec![By("solved", solved), Commit]],
        ),
        case(
            "a staged deletion outside, put aside by a merge",
            |d| {
                stopped_with_autostash(d, |d| _ = git_ok(d, &["rm", "-q", "--cached", "--sparse", "out/deep/e.txt"]));
            },
            vec![vec![AbortMerge], vec![By("solved", solved), Commit]],
        ),
        case(
            "a deletion outside and a change inside, put aside by a merge",
            |d| stopped_with_autostash(d, |d| (deleted_outside(d, "out/deep/e.txt"), mine(d, &["top.txt"])).1),
            vec![vec![AbortMerge], vec![By("solved", solved), Commit]],
        ),
        // (the person deleted nothing here: what is in the folder was left out)
        case(
            "an untracked file in the place of the folder outside",
            |d| (sparse(d), mine(d, &["out"])).1,
            with_untracked(),
        ),
        case(
            "the folder outside was deleted, and an untracked file took its place",
            |d| {
                remove(d, "out");
                mine(d, &["out"]);
                git_dated_ok(d, T0 + 80, &["stash", "push", "-q", "--include-untracked"]);
                sparse(d);
            },
            vec![vec![Apply]],
        ),
        case(
            "a link for the folder outside",
            |d| {
                sparse(d);
                link_out(d, &["c.txt", "own.txt"]);
                mine(d, &["in/a.txt"]);
            },
            vec![vec![Stash(false)], vec![Stash(true)]],
        ),
        case(
            "a link to an empty folder",
            |d| {
                sparse(d);
                link_out(d, &[]);
                mine(d, &["in/a.txt"]);
            },
            [there_and_back(), with_untracked()].concat(),
        ),
        loses(
            &["out"],
            case(
                "a link comes before the apply",
                |d| (sparse(d), mine(d, &["out/c.txt"])).1,
                vec![vec![Stash(false), By("a link", |d| link_out(d, &[])), Apply]],
            ),
        ),
        case(
            "no pattern file",
            |d| {
                sparse(d);
                no_patterns(d);
                mine(d, &["out/c.txt", "in/a.txt"]);
            },
            there_and_back(),
        ),
    ]
}

fn undo_cases() -> Vec<Case> {
    let undo = || vec![vec![Undo]];
    vec![
        case("nothing special", sparse, undo()),
        case("a changed file outside is there again, edited", |d| (sparse(d), mine(d, &["out/c.txt"])).1, undo()),
        case("a changed file outside is there again, clean", |d| (sparse(d), write(d, "out/c.txt", "c2\n")).1, undo()),
        case("an unconcerned file is there again, edited", |d| (sparse(d), mine(d, &["out/deep/e.txt"])).1, undo()),
        case("an unconcerned file is there again, clean", |d| (sparse(d), write(d, "out/deep/e.txt", "e\n")).1, undo()),
        case("untracked where a file comes back", |d| (sparse(d), mine(d, &["out/d.txt"])).1, undo()),
        // (a link that hides a name of a left-out file: `an_undo_refuses_a_link_that_hides_a_left_out_file`)
        case("a link to an empty folder for the folder outside", |d| (sparse(d), link_out(d, &[])).1, undo()),
        case("patterns now hold the folder outside", |d| (sparse(d), patterns(d, true, WIDE)).1, undo()),
        case("patterns no longer hold in/deep", |d| (sparse(d), patterns(d, true, NARROW)).1, undo()),
        case("no pattern file", |d| (sparse(d), no_patterns(d)).1, undo()),
        case(
            "a file inside has the bit",
            |d| {
                sparse(d);
                git_ok(d, &["update-index", "--skip-worktree", "in/a.txt"]);
                remove(d, "in/a.txt");
            },
            undo(),
        ),
        case(
            "files expected outside, a changed one is edited",
            |d| {
                sparse(d);
                expect_files(d);
                mine(d, &["out/c.txt"]);
            },
            undo(),
        ),
    ]
}

/// A conflict outside the patterns that the person marks as resolved: an explicit wish, so it ends as `git add --sparse`
/// does, where plain `git add` refuses the path. An ordinary file outside stays refused. Git makes the conflict in both
/// copies, so these wait for nothing but the staging itself.
fn resolved_cases() -> Vec<Case> {
    fn stop_at(d: &Path, branch: &str) {
        let merge = git_dated_try(d, START, &["merge", "--no-edit", branch]);
        assert_eq!(merge.code, 1, "{}", merge.text());
    }
    fn clean(d: &Path) {
        sparse(d);
        write(d, "out/m.txt", OURS);
    }
    let conflict = || By("Git merges `outside`", |d| stop_at(d, "outside"));
    let deleted = || By("Git merges `deleted`", |d| stop_at(d, "deleted"));
    let left_without = || By("Git leaves no file", |d| assert!(gone(d, "out/m.txt")));
    let edit = || By("resolve", |d| write(d, "out/m.txt", "resolved\n"));
    let remove = || By("delete", |d| std::fs::remove_file(d.join("out/m.txt")).unwrap());
    let done = || Resolve("out/m.txt");
    vec![
        case("resolved by hand", sparse, vec![vec![conflict(), edit(), done(), Commit]]),
        case(
            "a side is taken, and then it is marked as well",
            sparse,
            vec![
                vec![conflict(), Take("out/m.txt", ConflictSide::Ours), Commit],
                vec![conflict(), Take("out/m.txt", ConflictSide::Theirs), Commit],
                vec![deleted(), Take("out/m.txt", ConflictSide::Ours), Commit],
            ],
        ),
        case("left with its marks", sparse, vec![vec![conflict(), done(), Commit]]),
        case("kept, deleted there", sparse, vec![vec![deleted(), done(), Commit]]),
        case(
            "Git left no file, the person wrote one",
            clean,
            vec![vec![conflict(), left_without(), edit(), done(), Commit]],
        ),
        case(
            "resolved by deleting the file",
            sparse,
            vec![vec![conflict(), remove(), done(), Commit], vec![deleted(), remove(), done(), Commit]],
        ),
        case(
            "Git left no file, and nobody deleted one",
            clean,
            vec![vec![conflict(), left_without(), done(), Commit], vec![deleted(), left_without(), done(), Commit]],
        ),
        case(
            "ordinary files outside are not staged with it, nor by themselves",
            sparse,
            ["out/c.txt", "out/own.txt"]
                .into_iter()
                .map(|file| {
                    let others = By("edit others", |d| mine(d, &["out/c.txt", "out/own.txt"]));
                    vec![conflict(), edit(), others, done(), Stage(file)]
                })
                .collect(),
        ),
        case(
            "in one call with an ordinary file outside: edited or untracked",
            sparse,
            ["out/c.txt", "out/own.txt"]
                .into_iter()
                .flat_map(|file| {
                    let others = || By("edit others", |d| mine(d, &["out/c.txt", "out/own.txt"]));
                    let call = || ResolveWith("out/m.txt", file);
                    [vec![conflict(), edit(), others(), call()], vec![conflict(), remove(), others(), call()]]
                })
                .collect(),
        ),
        case(
            "a link in the place of the folder, with and without the name behind it, and one that leads nowhere",
            sparse,
            [
                By("link", |d| (std::fs::remove_dir_all(d.join("out")).unwrap(), link_out(d, &["m.txt"])).1),
                By("link", |d| (std::fs::remove_dir_all(d.join("out")).unwrap(), link_out(d, &["other.txt"])).1),
                By("dead link", |d| {
                    std::fs::remove_dir_all(d.join("out")).unwrap();
                    std::os::unix::fs::symlink("nowhere", d.join("out")).unwrap();
                }),
            ]
            .into_iter()
            .map(|link| vec![conflict(), link, done()])
            .collect(),
        ),
    ]
}

/// The settings where `git sparse-checkout set` puts them.
fn own_settings(d: &Path, text: &str, cone: &str) {
    sparse(d);
    for key in ["core.sparseCheckout", "core.sparseCheckoutCone"] {
        git_ok(d, &["config", "--unset", key]);
    }
    git_ok(d, &["config", "extensions.worktreeConfig", "true"]);
    git_ok(d, &["config", "--worktree", "core.sparseCheckout", "true"]);
    git_ok(d, &["config", "--worktree", "core.sparseCheckoutCone", cone]);
    std::fs::write(git_dir(d).join("info/sparse-checkout"), text).unwrap();
}

fn worktree_cases() -> Vec<Case> {
    let add = || vec![vec![AddWorktree(None)], vec![AddWorktree(Some("many"))]];
    vec![
        case("settings in config", sparse, add()),
        case("settings in config.worktree", |d| own_settings(d, CONE, "true"), add()),
        case(
            "config.worktree holds more",
            |d| {
                own_settings(d, CONE, "true");
                git_ok(d, &["config", "--worktree", "user.nickname", "x"]);
                git_ok(d, &["config", "--worktree", "core.worktree", "../"]);
            },
            add(),
        ),
        case("not cone patterns", |d| own_settings(d, "/top.txt\n/out/deep/\n", "false"), add()),
        case("no pattern file", |d| (sparse(d), no_patterns(d)).1, add()),
        case("empty pattern file, cone", |d| (sparse(d), patterns(d, true, "")).1, add()),
        case("empty pattern file, not cone", |d| (sparse(d), patterns(d, false, "")).1, add()),
        case("patterns changed since", |d| (sparse(d), patterns(d, true, WIDE)).1, add()),
        case(
            "off, with a pattern file",
            |d| {
                sparse(d);
                git_ok(d, &["config", "core.sparseCheckout", "false"]);
            },
            add(),
        ),
        case(
            "edited and untracked files here",
            |d| (sparse(d), mine(d, &["out/c.txt", "in/a.txt", "out/own.txt"])).1,
            add(),
        ),
        case("the folder is there and empty", |d| (sparse(d), std::fs::create_dir(beside(d, "wt")).unwrap()).1, add()),
        case("the folder holds a file", |d| (sparse(d), mine(&beside(d, "wt"), &["own.txt"])).1, add()),
        case(
            "config.worktree holds core.bare = false",
            |d| {
                own_settings(d, CONE, "true");
                git_ok(d, &["config", "--worktree", "core.bare", "false"]);
            },
            add(),
        ),
        case(
            "settings of its own and no sparse checkout",
            |d| {
                git_ok(d, &["config", "extensions.worktreeConfig", "true"]);
                git_ok(d, &["config", "--worktree", "user.nickname", "x"]);
            },
            add(),
        ),
        case(
            "the attributes are left out",
            |d| {
                write(d, ".gitattributes", "*.txt text eol=crlf\n");
                write(d, "out/.gitattributes", "*.txt filter=other\n");
                commit_all(d, "attributes", T0 + 60);
                sparse(d);
                patterns(d, false, "/in/\n");
            },
            vec![vec![AddWorktree(None)]],
        ),
        case(
            "submodules inside and outside",
            |d| {
                let commit = git_ok(d, &["rev-parse", "HEAD"]);
                for path in SUBS {
                    let entry = format!("160000,{},{path}", commit.trim());
                    git_ok(d, &["update-index", "--add", "--cacheinfo", &entry]);
                }
                git_dated_ok(d, T0 + 60, &["commit", "-q", "-m", "submodules"]);
                sparse(d);
            },
            vec![vec![AddWorktree(None)]],
        ),
    ]
}

/// The checkout that the new worktree is made from says how, also when it is a linked one, and when its main repository is
/// bare. (From the bare repository itself the engine makes none: refused by name.)
#[test]
fn a_worktree_made_from_a_linked_one_ends_as_gits() {
    for is_bare in [false, true] {
        let sb = Sandbox::new("sparse-worktree-from");
        let pair = empty_pair(&sb);
        pair.both(|d| {
            plain_base(d);
            git_ok(d, &["config", "extensions.worktreeConfig", "true"]);
            if is_bare {
                git_ok(d, &["config", "--unset", "core.bare"]);
                git_ok(d, &["config", "--worktree", "core.bare", "true"]);
            }
            let first = beside(d, "first");
            git_ok(&git_dir(d), &["worktree", "add", "-q", "--detach", first.to_str().unwrap()]);
            git_ok(&first, &["sparse-checkout", "set", "--no-sparse-index", "--cone", "out"]);
        });
        let from = |d: &Path| beside(d, "first");
        assert!(git_act(&from(&pair.git), &AddWorktree(None), START).ok());
        let engine = native_dated(START);
        let add = |at: &Path, name: &str| {
            let folder = beside(&pair.native, name);
            engine.add_worktree(&location(at), &folder, "fresh", Some("HEAD"), None, &Cancel::new())
        };
        if is_bare {
            let error = format!("{:#}", add(&git_dir(&pair.native), "none").expect_err("from the bare one"));
            assert!(error.contains("no working folder"), "{error}");
        }
        add(&from(&pair.native), "wt").unwrap_or_else(|error| panic!("bare {is_bare}: {error:#}"));
        let seen = |d: &Path| {
            let tree = beside(d, "wt");
            let own = git_dir(d).join("worktrees/wt");
            let text = |name: &str| std::fs::read_to_string(own.join(name)).ok();
            let status = git_ok(&tree, &["status", "--porcelain"]);
            (disk(&tree), index_of(&own), text("config.worktree"), text("info/sparse-checkout"), status)
        };
        let (git, ours) = (seen(&pair.git), seen(&pair.native));
        assert_eq!(git, ours, "bare {is_bare}");
        assert!(ours.0.contains_key("out/c.txt") && !ours.0.contains_key("in/a.txt"), "bare {is_bare}: {:?}", ours.0);
    }
}

/// A Cancel while the worktree is made, and a panic, take the settings and the patterns back with the rest.
#[test]
fn a_cancelled_or_broken_off_worktree_leaves_no_settings_behind() {
    for is_panic in [false, true] {
        let sb = Sandbox::new("sparse-worktree-cancelled");
        let pair = empty_pair(&sb);
        let d = &pair.native;
        plain_base(d);
        own_settings(d, CONE, "true");
        let before = snapshot(d);
        let cancel = Cancel::new();
        let (stop, admin) = (cancel.clone(), git_dir(d).join("worktrees/wt"));
        let met = std::rc::Rc::new(std::cell::Cell::new(false));
        let seen = met.clone();
        sgd_core::native_write::set_failpoint(Some(Box::new(move |now| {
            if now != "add:checkout" {
                return None;
            }
            seen.set(admin.join("config.worktree").exists() && admin.join("info/sparse-checkout").exists());
            stop.cancel();
            is_panic.then_some(true)
        })));
        let made = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            native_dated(START).add_worktree(&location(d), &beside(d, "wt"), "fresh", Some("HEAD"), None, &cancel)
        }));
        sgd_core::native_write::set_failpoint(None);
        assert!(met.get(), "panic {is_panic}: both files were there");
        assert_eq!(made.is_err(), is_panic);
        assert!(made.is_err() || made.is_ok_and(|made| sgd_core::is_cancelled(&made.expect_err("cancelled"))));
        assert!(!beside(d, "wt").exists() && !git_dir(d).join("worktrees/wt").exists(), "panic {is_panic}");
        assert_eq!(snapshot(d), before, "panic {is_panic}");
    }
}

/// In a repository that a group shares, the files that were taken over are the group's too.
#[test]
fn the_settings_of_a_new_worktree_are_shared_as_gits() {
    use std::os::unix::fs::PermissionsExt;
    let sb = Sandbox::new("sparse-worktree-shared");
    let pair = empty_pair(&sb);
    pair.both(|d| {
        plain_base(d);
        own_settings(d, CONE, "true");
        git_ok(d, &["config", "core.sharedRepository", "0660"]);
    });
    assert!(git_act(&pair.git, &AddWorktree(None), START).ok());
    let folder = beside(&pair.native, "wt");
    native_dated(START)
        .add_worktree(&location(&pair.native), &folder, "fresh", Some("HEAD"), None, &Cancel::new())
        .unwrap();
    let modes = |d: &Path| {
        ["info", "info/sparse-checkout", "config.worktree"].map(|name| {
            let at = git_dir(d).join("worktrees/wt").join(name);
            format!("{:o}", std::fs::metadata(at).unwrap().permissions().mode())
        })
    };
    assert_eq!(modes(&pair.git), modes(&pair.native));
}

/// Where Git goes on and the new worktree has every file, or loses settings, nothing is made. The same when the making
/// fails in the middle.
#[test]
fn a_worktree_that_would_not_be_sparse_alike_is_refused_and_a_failed_one_leaves_nothing() {
    /// What it is, what is changed before, the step that fails, and the words of the answer.
    type Refused = (&'static str, fn(&Path), Option<&'static str>, &'static str);
    let cases: [Refused; 6] = [
        (
            "the pattern file cannot be read",
            |d| {
                let file = git_dir(d).join("info/sparse-checkout");
                std::fs::remove_file(&file).unwrap();
                std::fs::create_dir(&file).unwrap();
            },
            None,
            "info/sparse-checkout cannot be read",
        ),
        (
            "a relative include",
            |d| _ = git_ok(d, &["config", "--worktree", "include.path", "more"]),
            None,
            "includes the file 'more' by a relative path",
        ),
        (
            "a sparse index is asked for",
            |d| _ = git_ok(d, &["config", "--worktree", "index.sparse", "true"]),
            None,
            "index.sparse is on",
        ),
        ("a failure before the settings", |_| (), Some("add:taken-over"), "could not make the worktree"),
        ("a failure before the files", |_| (), Some("add:checkout"), "could not make the worktree"),
        ("a failure before the index is in its place", |_| (), Some("add:index"), "could not make the worktree"),
    ];
    for (name, change, step, wanted) in cases {
        let sb = Sandbox::new("sparse-worktree-refused");
        let pair = empty_pair(&sb);
        let d = &pair.native;
        plain_base(d);
        own_settings(d, CONE, "true");
        change(d);
        let before = snapshot(d);
        if let Some(step) = step {
            sgd_core::native_write::set_failpoint(Some(Box::new(move |now| (now == step).then_some(false))));
        }
        let made = native_dated(START).add_worktree(
            &location(d),
            &beside(d, "wt"),
            "fresh",
            Some("HEAD"),
            None,
            &Cancel::new(),
        );
        sgd_core::native_write::set_failpoint(None);
        let error = format!("{:#}", made.expect_err(name));
        assert!(error.contains(wanted), "{name}: {error}");
        assert!(!beside(d, "wt").exists(), "{name}");
        assert_eq!(snapshot(d), before, "{name}");
    }
}

/// `in/sub` is an empty folder, `out/sub` is not there; both were checked out once.
fn not_checked_out(d: &Path) {
    sparse(d);
    for path in SUBS {
        let _ = std::fs::remove_dir_all(d.join(path));
    }
    std::fs::create_dir_all(d.join("in/sub")).unwrap();
}

/// The same, but neither was ever checked out.
fn never_checked_out(d: &Path) {
    not_checked_out(d);
    for path in SUBS {
        let _ = git_try(d, &["config", "--remove-section", &format!("submodule.{path}")]);
        std::fs::remove_dir_all(git_dir(d).join("modules").join(path)).unwrap();
    }
}

fn move_sub(d: &Path, path: &str) {
    let two = library(d).1[1].clone();
    git_ok(&d.join(path), &["checkout", "-q", &two]);
}

fn submodule_cases() -> Vec<Case> {
    let one = |path: &'static [&'static str]| vec![Submodules(path)];
    vec![
        case(
            "never checked out",
            never_checked_out,
            vec![one(&["in/sub"]), one(&["out/sub"]), one(&["in/sub", "out/sub"])],
        ),
        case(
            "a person's file in the folder",
            |d| (never_checked_out(d), mine(d, &["out/sub/own.txt"])).1,
            vec![one(&["out/sub"])],
        ),
        case(
            "a person's file in its place",
            |d| (never_checked_out(d), mine(d, &["out/sub"])).1,
            vec![one(&["out/sub"])],
        ),
        case("checked out once", not_checked_out, vec![one(&["out/sub"]), one(&[])]),
        case("both there", sparse, vec![one(&[]), vec![LatestSubmodule("out/sub")], vec![LatestSubmodule("in/sub")]]),
        case(
            "another commit is recorded",
            |d| {
                sparse(d);
                record(d, &library(d).1[1], &SUBS);
            },
            vec![one(&[]), one(&["out/sub"])],
        ),
        case(
            "the same, edited inside",
            |d| {
                sparse(d);
                record(d, &library(d).1[1], &SUBS);
                mine(d, &["out/sub/f.txt"]);
            },
            vec![one(&["out/sub"])],
        ),
        case(
            "moved by hand, outside",
            |d| (sparse(d), move_sub(d, "out/sub")).1,
            vec![one(&[]), vec![Stage("out/sub")]],
        ),
        case("moved by hand, inside", |d| (sparse(d), move_sub(d, "in/sub")).1, vec![vec![Stage("in/sub")]]),
    ]
}

/// A repository `nest` beside the library, which has the library as its submodule.
fn nest(d: &Path) {
    let (lib, _) = library(d);
    let nest = lib.with_file_name("nest");
    if nest.exists() {
        return;
    }
    std::fs::create_dir_all(&nest).unwrap();
    git_ok(&nest, &["init", "-q", "--initial-branch=main"]);
    git_ok(&nest, &["submodule", "--quiet", "add", lib.to_str().unwrap(), "inner"]);
    commit_all(&nest, "nest", T0);
}

/// Inside as Git; where the path or `.gitmodules` is outside, Git fails after the clone and leaves it there, and the engine
/// refuses before it.
fn added_submodules() -> Vec<Case> {
    let add = |path: &'static str| vec![AddSubmodule(path, "lib")];
    vec![
        case(
            "in a cone",
            sparse,
            vec![add("in/new"), add("in/deep/new"), add("new"), add("out/new"), add("other/new")],
        ),
        case("in a narrow cone", |d| (sparse(d), patterns(d, true, NARROW)).1, vec![add("in/new"), add("in/deep/new")]),
        case("with a submodule of its own", |d| (sparse(d), nest(d)).1, vec![vec![AddSubmodule("in/new", "nest")]]),
        case(
            "in a cone that names it",
            |d| (sparse(d), patterns(d, true, "/*\n!/*/\n/in/\n/new/\n")).1,
            vec![add("new")],
        ),
        case("by lines", |d| (sparse(d), patterns(d, false, "/*\n!/out/\n")).1, vec![add("in/new"), add("out/new")]),
        // (the path is a folder to the lines, whatever its entry in the index is)
        case("a line leaves the folder out", |d| (sparse(d), patterns(d, false, "/*\n!/new/\n")).1, vec![add("new")]),
        case("a line leaves the name out", |d| (sparse(d), patterns(d, false, "/*\n!/new\n")).1, vec![add("new")]),
        case("a line leaves its files out", |d| (sparse(d), patterns(d, false, "/*\n!/new/*\n")).1, vec![add("new")]),
        case(
            "a line names the folder",
            |d| (sparse(d), patterns(d, false, "/.gitmodules\n/new/\n")).1,
            vec![add("new")],
        ),
        case(
            "a line names its files",
            |d| (sparse(d), patterns(d, false, "/.gitmodules\n/new/*\n")).1,
            vec![add("new")],
        ),
        case(".gitmodules is outside and there", |d| (sparse(d), patterns(d, false, "/in/\n")).1, vec![add("in/new")]),
        case(
            ".gitmodules is left out",
            |d| {
                sparse(d);
                patterns(d, false, "/in/\n");
                git_ok(d, &["read-tree", "-mu", "HEAD"]);
            },
            vec![add("in/new")],
        ),
    ]
}

/// What would be outside is refused before anything is downloaded, with the way out; when the patterns change during the
/// clone, what was made is taken back.
#[test]
fn a_submodule_outside_is_refused_before_the_clone() {
    for (name, before, during, path, words) in [
        ("the folder", CONE, None, "out/new", "the folder 'out/new' is outside the sparse checkout"),
        ("beside the cone's folders", CONE, None, "new", "the folder 'new' is outside the sparse checkout"),
        (".gitmodules", "/in/\n", None, "in/new", "the file .gitmodules is outside the sparse checkout"),
        (
            "changed during the clone",
            WIDE,
            Some(CONE),
            "out/new",
            "the folder 'out/new' is outside the sparse checkout",
        ),
    ] {
        let sb = Sandbox::new("sparse-submodule-outside");
        let pair = empty_pair(&sb);
        let d = &pair.native;
        submodule_base(d);
        sparse(d);
        patterns(d, before != "/in/\n", before);
        let standing = || (snapshot(d), disk(d), git_dir(d).join("modules/out/new").exists());
        let was = standing();
        let cloned = std::rc::Rc::new(std::cell::Cell::new(false));
        let (seen, file) = (cloned.clone(), git_dir(d).join("info/sparse-checkout"));
        sgd_core::native_write::set_failpoint(Some(Box::new(move |step| {
            if step == "submodule-add:placed" {
                seen.set(true);
                during.iter().for_each(|patterns| std::fs::write(&file, patterns).unwrap());
            }
            None
        })));
        let done = engine(d, &AddSubmodule(path, "lib"), START, None);
        sgd_core::native_write::set_failpoint(None);
        let error = done.expect_err(name);
        assert!(error.contains(words), "{name}: {error}");
        assert_eq!(error.contains("nothing was changed"), during.is_none(), "{name}: {error}");
        assert_eq!(cloned.get(), during.is_some(), "{name}: cloned");
        assert_eq!(standing(), was, "{name}");
    }
}

/// An `includeIf` that holds for the new worktree alone can give it other rules than those that were read: it is taken back.
#[test]
fn a_worktree_that_a_condition_gives_other_rules_is_taken_back() {
    let sb = Sandbox::new("sparse-worktree-condition");
    let pair = empty_pair(&sb);
    let d = &pair.native;
    plain_base(d);
    sparse(d);
    let more = beside(d, "more");
    std::fs::write(&more, "[core]\n\tsparseCheckout = false\n").unwrap();
    git_ok(d, &["config", "includeIf.gitdir:**/worktrees/wt.path", more.to_str().unwrap()]);
    let was = snapshot(d);
    let made =
        native_dated(START).add_worktree(&location(d), &beside(d, "wt"), "fresh", Some("HEAD"), None, &Cancel::new());
    let error = format!("{:#}", made.expect_err("other rules"));
    assert!(error.contains("other rules for its sparse checkout"), "{error}");
    assert!(!beside(d, "wt").exists() && !git_dir(d).join("worktrees/wt").exists());
    assert_eq!(snapshot(d), was);
}

/// `.gitmodules` is outside the patterns and not on the disk: Git reads it from the index.
fn left_out_gitmodules() -> Vec<Case> {
    vec![case(
        ".gitmodules is left out too",
        |d| {
            never_checked_out(d);
            patterns(d, false, "/in/\n");
            git_ok(d, &["read-tree", "-mu", "HEAD"]);
        },
        vec![vec![Submodules(&["in/sub"])], vec![Submodules(&["out/sub"])]],
    )]
}

fn switch_with_submodules() -> Vec<Case> {
    let to = |names: &[&'static str]| names.iter().map(|name| vec![Switch(name)]).collect::<Vec<_>>();
    vec![
        case("both checked out", sparse, to(&["same", "moved", "added"])),
        // Git leaves the folder and drops the entry
        case("both checked out, one is dropped", sparse, to(&["removed"])),
        // Git deletes the folder with the repository in it, and commits that are only there go with it
        refused_by_us("in/sub", case("both checked out, a file takes the place", sparse, to(&["replaced"]))),
        case("edited inside", |d| (sparse(d), mine(d, &["in/sub/f.txt", "out/sub/f.txt"])).1, to(&["same", "moved"])),
        case(
            "edited inside, and it is dropped",
            |d| (sparse(d), mine(d, &["in/sub/f.txt", "out/sub/f.txt"])).1,
            to(&["removed"]),
        ),
        loses(
            &["in/sub/f.txt"],
            case(
                "edited inside, and a file comes there",
                |d| (sparse(d), mine(d, &["in/sub/f.txt"])).1,
                to(&["replaced"]),
            ),
        ),
        loses(
            &["in/sub/own.txt"],
            case(
                "untracked inside, and a file comes there",
                |d| (sparse(d), mine(d, &["in/sub/own.txt"])).1,
                to(&["replaced"]),
            ),
        ),
        case("moved by hand", |d| (sparse(d), move_sub(d, "out/sub")).1, to(&["same", "moved"])),
        // (no entry has the bit yet)
        case(
            "both checked out, the patterns are new",
            |d| {
                git_ok(d, &["config", "core.sparseCheckout", "true"]);
                patterns(d, true, CONE);
            },
            to(&["same", "moved", "added"]),
        ),
        case("not checked out", not_checked_out, to(&["same", "moved", "added", "removed", "replaced"])),
        // Git goes on over the file, which no status shows any more. Refused in full checkouts too (a known difference)
        refused_by_us(
            "in/sub2/own.txt",
            case(
                "a person's folder where one comes",
                |d| (not_checked_out(d), mine(d, &["in/sub2/own.txt", "out/sub2/own.txt"])).1,
                to(&["added"]),
            ),
        ),
        loses(
            &["in/sub2"],
            case(
                "a person's file where one comes",
                |d| (not_checked_out(d), mine(d, &["in/sub2", "out/sub2"])).1,
                to(&["added"]),
            ),
        ),
        case(
            "patterns now hold the folder outside",
            |d| (not_checked_out(d), patterns(d, true, WIDE)).1,
            to(&["same", "moved"]),
        ),
        case(
            "patterns no longer hold the folders inside",
            |d| (sparse(d), patterns(d, true, NARROW)).1,
            to(&["same", "moved"]),
        ),
    ]
}

/// Git's own switch to `many`, killed while it writes the last file, and the lock taken away afterwards.
fn killed(d: &Path) {
    std::fs::write(git_dir(d).join("info/attributes"), "z.txt filter=stop\n").unwrap();
    git_ok(d, &["config", "filter.stop.smudge", "kill -9 $PPID; cat"]);
    assert_eq!(git_dated_try(d, T0 + 200, &["switch", "many"]).code, -1, "Git was not killed");
    std::fs::remove_file(git_dir(d).join("index.lock")).unwrap();
    std::fs::remove_file(git_dir(d).join("info/attributes")).unwrap();
    git_ok(d, &["config", "--remove-section", "filter.stop"]);
    assert!(d.join("in/new.txt").exists() && !d.join("z.txt").exists(), "Git was killed at another place");
}

fn interrupted_moves() -> Vec<Case> {
    let again = || vec![vec![Switch("many")], vec![Merge("many")]];
    vec![
        case("a switch was killed", |d| (sparse(d), killed(d)).1, again()),
        case(
            "a switch was killed, an edited file outside",
            |d| {
                sparse(d);
                mine(d, &["out/deep/e.txt"]);
                killed(d);
            },
            again(),
        ),
        case(
            "a switch was killed that removed a clean file outside",
            |d| {
                sparse(d);
                write(d, "out/d.txt", "d\n");
                killed(d);
            },
            again(),
        ),
        case(
            "a switch was killed, an untracked file outside",
            |d| {
                sparse(d);
                mine(d, &["out/new.txt"]);
                killed(d);
            },
            again(),
        ),
        case(
            "a switch was killed, patterns now hold the folder outside",
            |d| {
                sparse(d);
                patterns(d, true, WIDE);
                killed(d);
            },
            again(),
        ),
        case(
            "the index is locked",
            |d| (sparse(d), std::fs::write(git_dir(d).join("index.lock"), "").unwrap()).1,
            again(),
        ),
    ]
}

/// `index.sparse`: Git keeps a folder outside as one entry in the index file. [`state`] reads the file itself, so the twins
/// see whether it is collapsed.
fn collapsed(d: &Path) {
    sparse(d);
    git_ok(d, &["config", "index.sparse", "true"]);
    git_ok(d, &["sparse-checkout", "reapply", "--sparse-index"]);
    let entries = index_of(&git_dir(d));
    assert!(entries.contains("040000 ") && !entries.contains("out/c.txt"), "the index is not collapsed\n{entries}");
}

fn sparse_index_cases() -> Vec<Case> {
    let inside = || vec![Merge("inside"), Take("in/m.txt", ConflictSide::Theirs), Commit];
    vec![
        case(
            "collapsed",
            collapsed,
            vec![
                vec![Switch("plain")],
                vec![Merge("plain")],
                vec![Pick("plain")],
                vec![Merge("inside"), AbortMerge],
                inside(),
                vec![Merge("outside"), AbortMerge],
                vec![Pick("outside"), AbortPick],
                vec![Undo],
                vec![AddWorktree(None)],
            ],
        ),
        case(
            "a file inside is edited",
            |d| (collapsed(d), mine(d, &["in/a.txt"])).1,
            vec![vec![Stage("in/a.txt"), Commit], vec![Stash(false), Apply]],
        ),
        case(
            "a left-out file is there again, edited",
            |d| (collapsed(d), mine(d, &["out/c.txt"])).1,
            vec![vec![Switch("plain")], vec![Merge("inside")], vec![Stash(false), Apply]],
        ),
        case(
            "a left-out file is there again, clean",
            |d| (collapsed(d), write(d, "out/deep/e.txt", "e\n")).1,
            vec![vec![Switch("plain")], vec![Merge("plain")]],
        ),
        loses(
            &["in/new.txt"; 3],
            case(
                "untracked where a new file comes, inside",
                |d| (collapsed(d), mine(d, &["in/new.txt"])).1,
                vec![vec![Switch("plain")], vec![Merge("plain")], vec![Pick("plain")]],
            ),
        ),
        case(
            "the index is full, the setting came later",
            |d| (sparse(d), drop(git_ok(d, &["config", "index.sparse", "true"]))).1,
            vec![vec![Switch("plain")], vec![Merge("plain")]],
        ),
        case(
            "collapsed, the setting is off now",
            |d| (collapsed(d), drop(git_ok(d, &["config", "index.sparse", "false"]))).1,
            vec![vec![Switch("plain")], vec![Merge("plain")]],
        ),
        case(
            "collapsed, no longer cone patterns",
            |d| (collapsed(d), patterns(d, false, "/top.txt\n/in/\n")).1,
            vec![vec![Switch("plain")], vec![Merge("plain")]],
        ),
    ]
}

// ---- what is compared -----------------------------------------------------------------------------------------------------

/// The files, links not followed: files with their text, links with their target, empty folders.
fn disk(d: &Path) -> BTreeMap<String, String> {
    fn walk(base: &Path, at: &Path, before: &str, out: &mut BTreeMap<String, String>) {
        let name = |path: &Path| format!("{before}{}", path.strip_prefix(base).unwrap().to_str().unwrap());
        let mut empty = true;
        for entry in std::fs::read_dir(at).unwrap_or_else(|e| panic!("{}: {e}", at.display())).map(Result::unwrap) {
            empty = false;
            let (path, kind) = (entry.path(), entry.file_type().unwrap());
            if entry.file_name() == ".git" {
                continue;
            }
            if kind.is_symlink() {
                out.insert(name(&path), format!("link to {}", std::fs::read_link(&path).unwrap().display()));
            } else if kind.is_dir() {
                walk(base, &path, before, out);
            } else {
                out.insert(name(&path), format!("{:?}", String::from_utf8_lossy(&std::fs::read(&path).unwrap())));
            }
        }
        if empty {
            out.insert(name(at) + "/", "empty folder".into());
        }
    }
    let mut out = BTreeMap::new();
    walk(d, d, "", &mut out);
    for name in ["away", "wt"] {
        let folder = beside(d, name);
        if folder.exists() {
            walk(&folder, &folder, &format!("({name}) "), &mut out);
        }
    }
    out
}

fn index_of(git_dir: &Path) -> String {
    RawIndex::read(&git_dir.join("index")).expect("a readable index").logical().join("\n")
}

/// What a command leaves. The entries come from the index file itself: every Git command that reads the index hides a bit it
/// would take off. `empty`: with the empty folders.
fn state(d: &Path, empty: bool) -> String {
    common::cache_tree::assert_right(d);
    let own = git_dir(d);
    let files: Vec<String> = disk(d)
        .iter()
        .filter(|(_, text)| empty || *text != "empty folder")
        .map(|(name, text)| format!("{name} = {text}"))
        .collect();
    let mut out = format!(
        "HEAD {}\n{}-- index\n{}\n-- files\n{}\n-- status\n{}",
        read(&own, "HEAD").trim(),
        git_ok(d, &["for-each-ref", "--format=%(refname) %(objectname)"]),
        index_of(&own),
        files.join("\n"),
        git_ok(d, &["status", "--porcelain", "--untracked-files=all"]),
    );
    for name in ["MERGE_HEAD", "CHERRY_PICK_HEAD", "index.lock"] {
        if own.join(name).exists() {
            out.push_str(&format!("-- {name} is there\n"));
        }
    }
    for path in SUBS.into_iter().chain(["in/sub2", "out/sub2"]).filter(|path| d.join(path).join(".git").exists()) {
        let inner = d.join(path);
        let own = PathBuf::from(git_ok(&inner, &["rev-parse", "--absolute-git-dir"]).trim());
        out.push_str(&format!("-- {path} stands at {}{}\n", git_ok(&inner, &["rev-parse", "HEAD"]), index_of(&own)));
        out.push_str(&git_ok(&inner, &["status", "--porcelain", "--untracked-files=all"]));
    }
    let tree = beside(d, "wt");
    if tree.join(".git").exists() {
        let own = own.join("worktrees/wt");
        out.push_str(&format!("-- the new worktree: {}\n{}\n", read(&own, "HEAD").trim(), index_of(&own)));
        out.push_str(&git_ok(&tree, &["status", "--porcelain", "--untracked-files=all"]));
        for name in ["info/sparse-checkout", "config.worktree"] {
            out.push_str(&format!("-- its {name}: {:?}\n", std::fs::read_to_string(own.join(name)).ok()));
        }
    }
    out
}

/// A person's files and links as [`disk`] has them: the untracked ones, and every one with their text. Not the ignored
/// ones: Git replaces those in a full checkout too.
fn personal(d: &Path) -> BTreeMap<String, String> {
    let ignored = git_ok(d, &["ls-files", "-z", "--others", "--ignored", "--exclude-standard"]);
    let untracked = git_ok(d, &["ls-files", "-z", "--others", "--exclude-standard"]);
    disk(d)
        .into_iter()
        .filter(|(name, text)| {
            *text == format!("{MINE:?}")
                || text.starts_with("link to")
                || *text != "empty folder" && untracked.split('\0').any(|path| path == name)
        })
        .filter(|(name, _)| !ignored.split('\0').any(|path| path == name))
        .collect()
}

/// The first of these files that is gone and in no stash.
fn losses(before: &BTreeMap<String, String>, d: &Path) -> Vec<String> {
    let now = disk(d);
    let stashed = |name: &str, text: &str| {
        ["", "^2", "^3"].iter().any(|parent| {
            let blob = git_try(d, &["cat-file", "-p", &format!("refs/stash{parent}:{name}")]);
            blob.ok() && (format!("{:?}", blob.stdout) == *text || format!("link to {}", blob.stdout) == *text)
        })
    };
    before
        .iter()
        .filter(|(name, text)| now.get(*name) != Some(*text) && !stashed(name, text))
        .map(|(name, _)| name.clone())
        .collect()
}

// ---- who does it -----------------------------------------------------------------------------------------------------------

fn git_act(d: &Path, act: &Act, time: i64) -> Out {
    let git = |args: &[&str]| git_dated_try(d, time, args);
    let wt = beside(d, "wt");
    let wt = wt.to_str().unwrap();
    match act {
        Switch(branch) => git(&["switch", branch]),
        Merge(branch) => git(&["merge", "--ff", "--no-edit", branch]),
        AbortMerge => git(&["merge", "--abort"]),
        Pick(branch) => git(&["cherry-pick", branch]),
        PickOnly(branch) => git(&["cherry-pick", "--no-commit", branch]),
        AbortPick => git(&["cherry-pick", "--abort"]),
        SkipPick => git(&["cherry-pick", "--skip"]),
        ContinuePick => {
            let mut variables = dated(time);
            variables.push(("GIT_EDITOR".into(), "true".into()));
            git_try_env(d, &variables, &["cherry-pick", "--continue"])
        }
        Take(path, side) => {
            let side = if *side == ConflictSide::Ours { "--ours" } else { "--theirs" };
            let first = git(&["checkout", side, "--", path]);
            // (the person chose a side: it is resolved outside the patterns too, where `git add` asks for `--sparse`)
            if first.ok() { git(&["add", "-A", "--sparse", "--", path]) } else { first }
        }
        Stage(path) => git(&["add", "-A", "--", path]),
        // (`git add --sparse` fails for a file that is gone: cases 36, 38 and 41 of the sheet)
        // (with a link above it the engine refuses, as `git add --sparse` does; `git rm` would record the deletion: 45, 46)
        Resolve(path) if gone(d, path) && link_above(d, path).is_none() => {
            git(&["rm", "--cached", "--sparse", "--", path])
        }
        Resolve(path) => git(&["add", "-A", "--sparse", "--", path]),
        // (no single command of Git does it)
        ResolveWith(path, other) => {
            let first = git_act(d, &Resolve(path), time);
            if first.ok() { git(&["add", "-A", "--", other]) } else { first }
        }
        Commit => git(&["commit", "-q", "-m", "resolved"]),
        Stash(true) => git(&["stash", "push", "--include-untracked"]),
        Stash(false) => git(&["stash", "push"]),
        Apply => git(&["stash", "apply", "--index", "stash@{0}"]),
        Undo => {
            let first = git(&["read-tree", "--reset", "HEAD~1"]);
            if first.ok() { git(&["update-ref", "refs/heads/main", "HEAD~1"]) } else { first }
        }
        AddWorktree(None) => git(&["worktree", "add", "-b", "fresh", "--", wt, "HEAD"]),
        AddWorktree(Some(branch)) => git(&["worktree", "add", "--", wt, branch]),
        Submodules([]) => git(&["submodule", "update", "--recursive"]),
        Submodules(paths) => git(&[&["submodule", "update", "--init", "--recursive", "--"], *paths].concat()),
        LatestSubmodule(path) => git(&["submodule", "update", "--remote", "--", path]),
        AddSubmodule(path, from) => {
            let from = library(d).0.with_file_name(from);
            git(&["submodule", "add", "--", from.to_str().unwrap(), path])
        }
        By(_, change) => {
            change(d);
            Out { code: 0, stdout: String::new(), stderr: String::new() }
        }
    }
}

/// How the copy that is not Git's is changed: by [`engine`], or by [`stand_in`]. `lost`: the file Git loses. The answer is what
/// was refused, or what giving up a merge says it will lose.
type Mover = fn(&Path, &Act, i64, Option<&str>) -> Result<Vec<String>, String>;

fn engine(d: &Path, act: &Act, time: i64, _: Option<&str>) -> Result<Vec<String>, String> {
    let (git, at, cancel) = (native_dated(time), location(d), Cancel::new());
    let head = || head_id(d);
    let on = read(&git_dir(d), "HEAD").trim().trim_start_matches("ref: refs/heads/").to_string();
    let options = CherryPickOptions { record_origin: false, ..Default::default() };
    let nothing_left_out = |names: Vec<String>| assert!(names.is_empty(), "names left out: {names:?}");
    let done: anyhow::Result<()> = match act {
        Switch(branch) => git.switch(&at, branch, None, &cancel),
        Merge(branch) => git.merge_branch(&at, &on, &head(), *branch, None, &cancel),
        AbortMerge => {
            return git
                .merge_to_abort(&at)
                .and_then(|seen| git.abort_merge_as_seen(&at, &seen, None, &cancel).map(|_| seen.lost))
                .map_err(|error| format!("{error:#}"));
        }
        Pick(branch) => {
            let id = git_ok(d, &["rev-parse", branch]).trim().to_string();
            git.cherry_pick(&at, &[id], &options, None, &cancel).map(drop)
        }
        PickOnly(branch) => {
            let id = git_ok(d, &["rev-parse", branch]).trim().to_string();
            let options = CherryPickOptions { no_commit: true, ..options };
            git.cherry_pick(&at, &[id], &options, None, &cancel).map(drop)
        }
        AbortPick => git.abort_cherry_pick(&at, None, &cancel),
        SkipPick => git.skip_cherry_pick(&at, None, &cancel).map(drop),
        ContinuePick => git.continue_cherry_pick(&at, None, &cancel).map(drop),
        Take(path, side) => git.take_conflict_side(&at, path, *side, &cancel),
        Resolve(path) if gone(d, path) && link_above(d, path).is_none() => {
            return deletion_that_asks(&git, d, path, &[path]);
        }
        ResolveWith(path, other) if gone(d, path) => return deletion_that_asks(&git, d, path, &[path, other]),
        ResolveWith(path, other) => return stage_named(&git, d, &[path, other], None).map_err(said),
        Stage(path) | Resolve(path) => stage_named(&git, d, &[path], None).map(drop),
        Commit => {
            let request = sgd_core::native_write::CommitRequest { message: "resolved".into(), default_identity: None };
            sgd_core::native_write::commit(&git, &at, &request, &cancel).map(drop)
        }
        Stash(untracked) => git.stash(&at, None, *untracked, &cancel).map(drop),
        Apply => git.stashes(&at).and_then(|list| git.apply_stash(&at, &list[0], false, &cancel)).map(drop),
        Undo => return undo_that_asks(&git, d),
        AddWorktree(None) => git.add_worktree(&at, &beside(d, "wt"), "fresh", Some("HEAD"), None, &cancel),
        AddWorktree(Some(branch)) => git.add_worktree(&at, &beside(d, "wt"), branch, None, None, &cancel),
        Submodules([]) => git.check_out_recorded_submodules(&at, &[], None, &cancel).map(nothing_left_out),
        Submodules(paths) => {
            let paths: Vec<String> = paths.iter().map(|path| path.to_string()).collect();
            git.initialize_submodules(&at, &paths, None, &cancel).map(nothing_left_out)
        }
        LatestSubmodule(path) => git.check_out_latest_submodule(&at, path, None, &cancel).map(nothing_left_out),
        AddSubmodule(path, from) => {
            let from = library(d).0.with_file_name(from);
            git.add_submodule(&at, from.to_str().unwrap(), path, None, None, &cancel).map(nothing_left_out)
        }
        By(_, change) => {
            change(d);
            Ok(())
        }
    };
    done.map(|()| Vec::new()).map_err(|error| format!("{error:#}"))
}

fn gone(d: &Path, path: &str) -> bool {
    d.join(path).symlink_metadata().is_err()
}

/// The nearest link among the folders above `path`.
fn link_above(d: &Path, path: &str) -> Option<String> {
    let above = Path::new(path).ancestors().skip(1).filter(|folder| !folder.as_os_str().is_empty());
    above.filter(|folder| d.join(folder).is_symlink()).map(|folder| folder.to_str().unwrap().to_string()).next()
}

/// One call that stages these files, in this order.
fn stage_named(
    git: &sgd_core::Git,
    d: &Path,
    paths: &[&str],
    agreed: Option<&StageDeletes>,
) -> anyhow::Result<Vec<String>> {
    let status = git.status(&location(d))?;
    // (the status only names an edited file outside in its notes, until a write has saved that it is there)
    let named = |path: &str| Change {
        path: path.to_string(),
        old_path: None,
        index_code: '.',
        worktree_code: 'M',
        is_unmerged: false,
        is_untracked: false,
        is_submodule: false,
        changed_inside: false,
        commit_moved: false,
        head_object: None,
        index_object: None,
    };
    let shown = |path: &str| status.changes.iter().find(|change| change.path == path).cloned();
    let files: Vec<Change> = paths.iter().map(|path| shown(path).unwrap_or_else(|| named(path))).collect();
    git.stage_agreed(&location(d), &files, agreed, &Cancel::new()).map(|()| Vec::new())
}

fn said(error: anyhow::Error) -> String {
    format!("{error:#}")
}

/// A conflict outside whose file is not there: the person deleted it, or Git left the conflict without a file. Index and
/// disk are the same in both ("Whose doing it is" in the sheet), so the engine says first, with nothing changed (no other
/// file of the call is recorded either), that the file would be recorded as deleted; after the person's yes it does as
/// `git rm --cached --sparse`.
fn deletion_that_asks(git: &sgd_core::Git, d: &Path, path: &str, call: &[&str]) -> Result<Vec<String>, String> {
    let before = state(d, true);
    let ask = |agreed: Option<&StageDeletes>| {
        let Err(error) = stage_named(git, d, call, agreed) else {
            panic!("{path} is recorded as deleted without a question")
        };
        let asked = stage_deletes(&error).unwrap_or_else(|| panic!("not a question: {error:#}")).clone();
        assert_eq!(asked.files, [path], "what the question lists");
        (asked, said(error))
    };
    let (asked, said) = ask(None);
    // a yes to something else is none
    ask(Some(&StageDeletes { files: vec![path.to_string(), "out/other.txt".into()] }));
    ask(Some(&StageDeletes { files: Vec::new() }));
    assert!(before == state(d, true), "the question came after a change");
    assert!(names(&said, path) && said.contains("deleted"), "the question does not say that {path} goes: {said}");
    deletion_after_a_yes(git, d, call, &asked)
}

/// The call that says the person has agreed to what the question listed.
fn deletion_after_a_yes(
    git: &sgd_core::Git,
    d: &Path,
    call: &[&str],
    asked: &StageDeletes,
) -> Result<Vec<String>, String> {
    stage_named(git, d, call, Some(asked)).map_err(said)
}

/// What is wrong with a refusal that has to say or do more than others. `as_git`: both copies are the same afterwards.
fn refusal_fault(d: &Path, act: &Act, said: &str, unchanged: bool, as_git: bool) -> Option<String> {
    match act {
        ResolveWith(path, _) if !as_git => Some(format!("{path} is not recorded as Git does it: {said}")),
        ResolveWith(path, other) if !(names(said, path) && names(said, other)) => {
            Some(format!("what is recorded ({path}) and what is not ({other}) are not both named: {said}"))
        }
        Resolve(path) => {
            let link = link_above(d, path)?;
            let named = names(&said.replace(path, ""), &link) && said.contains("link");
            (!unchanged || !named)
                .then(|| format!("the refusal has to name the link {link} and change nothing: {said}"))
        }
        _ => None,
    }
}

/// The files of the last commit that an undo leaves out of the next commit: outside the patterns, or not on the disk with
/// the bit.
fn left_out_by_undo(d: &Path) -> Vec<String> {
    use std::io::Write;
    let changed = git_ok(d, &["diff", "--name-only", "--no-renames", "-z", "HEAD~1", "HEAD"]);
    let mut ask = common::command();
    ask.current_dir(d).args(["sparse-checkout", "check-rules", "-z"]);
    ask.stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null());
    let mut ask = ask.spawn().unwrap();
    ask.stdin.take().unwrap().write_all(changed.as_bytes()).unwrap_or_default();
    let answer = ask.wait_with_output().unwrap();
    // without a pattern file it fails, and every path counts as inside
    let inside = answer.status.success().then(|| String::from_utf8(answer.stdout).unwrap());
    let entries = RawIndex::read(&git_dir(d).join("index")).unwrap().entries;
    let hidden =
        |path: &str| entries.iter().any(|entry| entry.path == path && entry.skip_worktree) && !d.join(path).exists();
    let outside = |path: &str| inside.as_ref().is_some_and(|inside| !inside.split('\0').any(|name| name == path));
    changed.split('\0').filter(|path| !path.is_empty() && (outside(path) || hidden(path))).map(str::to_string).collect()
}

/// An undo that would leave files out of the next commit is refused first, with nothing changed and every one of them named;
/// after the person's yes it does as Git.
fn undo_that_asks(git: &sgd_core::Git, d: &Path) -> Result<Vec<String>, String> {
    let (at, head, files) = (location(d), head_id(d), left_out_by_undo(d));
    let before = state(d, true);
    let first = git.undo_commit(&at, "main", &head);
    let (asked, said) = match first {
        Err(error) if !files.is_empty() => match undo_leaves_out(&error) {
            Some(asked) => (asked.clone(), format!("{error:#}")),
            None => return Err(format!("{error:#}")),
        },
        Ok(_) if !files.is_empty() => panic!("undone without a question, although it leaves out {files:?}"),
        other => return other.map(|_| Vec::new()).map_err(|error| format!("{error:#}")),
    };
    assert_eq!(asked.files, files, "what the question lists");
    assert!(before == state(d, true), "the question came after a change");
    for file in &files {
        assert!(names(&said, file), "the question does not name {file}: {said}");
    }
    undo_after_a_yes(git, d, &head, &asked)
}

/// The call that says the person has agreed to what the question listed.
fn undo_after_a_yes(git: &sgd_core::Git, d: &Path, head: &str, asked: &UndoLeavesOut) -> Result<Vec<String>, String> {
    let undone = git.undo_commit_agreed(&location(d), "main", head, Some(asked));
    undone.map(|_| Vec::new()).map_err(|error| format!("{error:#}"))
}

/// What the engine has to do, done by Git: it shows that the comparisons can be met. Never a proof about the engine.
fn stand_in(d: &Path, act: &Act, time: i64, lost: Option<&str>) -> Result<Vec<String>, String> {
    if let (Some(file), false) = (lost, matches!(act, AbortMerge)) {
        return Err(format!("'{file}' would be lost"));
    }
    let link = if let Resolve(path) = act { link_above(d, path) } else { None };
    let done = git_act(d, act, time);
    match (act, link) {
        // (Git's words name only the second file, and not the link)
        (ResolveWith(path, _), _) if !done.ok() => return Err(format!("'{path}' is recorded\n{}", done.text())),
        (_, Some(link)) if !done.ok() => return Err(format!("'{link}' is a link\n{}", done.text())),
        _ => {}
    }
    if done.ok() { Ok(lost.map(str::to_string).into_iter().collect()) } else { Err(done.text()) }
}

/// Whether `text` names this path, and not only a word that holds the same letters.
fn names(text: &str, path: &str) -> bool {
    text.match_indices(path).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let after = text[at + path.len()..].chars().next();
        let quoted = before.is_some_and(|c| "'\"`\t".contains(c));
        !before.is_some_and(|c| c.is_alphanumeric() || c == '/')
            && !after.is_some_and(|c| c.is_alphanumeric() || c == '-')
            // `in` and `out` are words too: a folder has to be quoted or to end in a slash
            && (path.contains(['/', '.']) || quoted || after == Some('/'))
    })
}

#[derive(Debug, PartialEq)]
enum End {
    AsGit,
    /// What Git said, and what we said.
    BothRefuse(String, String),
    /// Git loses this file.
    Kept(String),
}

/// A file that was there and that Git took away although it is in conflict now: the person would have nothing to look at, so
/// the engine refuses and names it, as for a file that is lost.
fn left_without_a_file(before: &BTreeMap<String, String>, d: &Path) -> Vec<String> {
    let unmerged = git_ok(d, &["diff", "--name-only", "--diff-filter=U", "-z"]);
    unmerged.split('\0').filter(|name| before.contains_key(*name) && gone(d, name)).map(str::to_string).collect()
}

/// The submodules that are checked out in both copies.
fn inner_pairs(pair: &Pair) -> Vec<Pair> {
    let inner = SUBS.map(|path| Pair { git: pair.git.join(path), native: pair.native.join(path) });
    inner.into_iter().filter(|inner| inner.git.join(".git").exists() && inner.native.join(".git").exists()).collect()
}

fn with_the_bit(d: &Path) -> Vec<String> {
    let own = PathBuf::from(git_ok(d, &["rev-parse", "--absolute-git-dir"]).trim());
    let entries = RawIndex::read(&own.join("index")).expect("a readable index").entries;
    entries.into_iter().filter(|entry| entry.skip_worktree).map(|entry| entry.path).collect()
}

/// The one difference in what a move writes, shown by `a_file_that_comes_inside_is_written_where_git_forgets_it` in
/// `native_sparse_switch.rs`: Git takes the bit off an entry that is inside now and does not write its file, so that it counts
/// as deleted. Such a file is written in Git's copy too, but only when ours has it with the text of the entry and Git's
/// entry had the bit before.
fn write_what_git_forgot(pair: &Pair, hidden: &[String]) {
    let deleted = git_ok(&pair.git, &["diff-files", "-z", "--name-only", "--diff-filter=D"]);
    let ours = disk(&pair.native);
    for name in deleted.split('\0').filter(|name| hidden.iter().any(|path| path == name)) {
        let entry = git_try(&pair.git, &["show", &format!(":{name}")]);
        if entry.ok() && ours.get(name) == Some(&format!("{:?}", entry.stdout)) {
            git_ok(&pair.git, &["checkout-index", "--", name]);
        }
    }
}

/// What Git does not bring back from a stash, shown by `what_a_stash_changes_outside_is_never_dropped`: the text of a file
/// outside that is neither in a file nor in the index. It is written in Git's copy too, but only when ours has it.
fn write_what_git_dropped(pair: &Pair) {
    let text = |name: &str, d: &Path| git_try(d, &["show", name]).stdout;
    let changed = git_ok(&pair.git, &["diff", "--name-only", "--diff-filter=AM", "stash@{0}^1", "stash@{0}"]);
    let ours = disk(&pair.native);
    for name in changed.lines().filter(|name| gone(&pair.git, name)) {
        let stashed = text(&format!("stash@{{0}}:{name}"), &pair.git);
        if text(&format!(":{name}"), &pair.git) != stashed && ours.get(name) == Some(&format!("{stashed:?}")) {
            git_ok(&pair.git, &["update-index", "--no-skip-worktree", "--", name]);
            write(&pair.git, name, &stashed);
        }
    }
}

/// Does `act` in both copies and compares.
fn compare(pair: &Pair, mover: Mover, act: &Act, time: i64) -> Result<End, String> {
    let before = [false, true].map(|empty| state(&pair.native, empty));
    let mut own = personal(&pair.git);
    let conflicts = git_ok(&pair.git, &["diff", "--name-only", "--diff-filter=U"]);
    let conflicts: Vec<String> = conflicts.lines().map(str::to_string).collect();
    if matches!(act, AbortPick | SkipPick) {
        // giving up a pick takes an edited file in conflict away, in a full checkout too
        edited_in_conflict(&pair.git).iter().for_each(|name| drop(own.remove(name)));
    }
    let there = disk(&pair.git);
    let hidden = with_the_bit(&pair.git);
    let inner: Vec<(Pair, Vec<String>)> = inner_pairs(pair)
        .into_iter()
        .map(|inner| (with_the_bit(&inner.git), inner))
        .map(|(bits, inner)| (inner, bits))
        .collect();
    let git = git_act(&pair.git, act, time);
    let losses = if matches!(act, By(..)) { Vec::new() } else { losses(&own, &pair.git) };
    let without = if act.stopped(&pair.git, &git) { left_without_a_file(&there, &pair.git) } else { Vec::new() };
    // (each of them is a reason to refuse, and a refusal names one)
    let reasons: Vec<String> = losses.iter().chain(&without).cloned().collect();
    let lost = reasons.first().cloned();
    let ours = mover(&pair.native, act, time, lost.as_deref());
    let after = [false, true].map(|empty| state(&pair.native, empty));
    let unchanged = before[0] == after[0];
    let changed = || format!("-- before\n{}\n-- after\n{}", before[0], after[0]);
    // An untracked file in the place of one that comes back: Git's abort overwrites it, the engine refuses, in a full
    // checkout too. (An edited file in conflict is told beforehand and goes: further down.)
    if let (AbortMerge, Err(said), true) = (act, &ours, unchanged)
        && let Some(file) = losses.iter().find(|file| !conflicts.contains(file) && names(said, file))
    {
        return Ok(End::Kept(file.clone()));
    }
    if let Some(file) = lost.filter(|_| !matches!(act, AbortMerge)) {
        let Err(said) = ours else {
            let (git, ours) = (state(&pair.git, false), &after[0]);
            return Err(format!(
                "Git loses {file}; we did not refuse\n-- before\n{}\n-- Git's\n{git}\n-- ours\n{ours}",
                before[0]
            ));
        };
        let file = reasons.iter().find(|file| names(&said, file)).cloned().unwrap_or(file);
        // a folder that has to go may be named in the place of the file in it, and a submodule in the place of its files
        let folder = file
            .rsplit_once('/')
            .map(|(folder, _)| folder)
            .filter(|folder| file.ends_with("/own.txt") || pair.native.join(folder).join(".git").exists());
        return if !unchanged {
            Err(format!("refused, but something changed\n{}", changed()))
        } else if !names(&said, &file) && !folder.is_some_and(|folder| names(&said, folder)) {
            Err(format!("the refusal does not name {file}: {said}"))
        } else {
            Ok(End::Kept(file))
        };
    }
    if ours.is_ok() || act.stopped(&pair.git, &git) {
        write_what_git_forgot(pair, &hidden);
        inner.iter().for_each(|(inner, hidden)| write_what_git_forgot(inner, hidden));
    }
    if matches!(act, Apply) && ours.is_ok() {
        write_what_git_dropped(pair);
    }
    let want = [false, true].map(|empty| state(&pair.git, empty));
    if !git.ok() && !act.stopped(&pair.git, &git) {
        let fault = |said: &String| refusal_fault(&pair.native, act, said, unchanged, want[1] == after[1]);
        if let Some(fault) = ours.as_ref().err().and_then(fault) {
            return Err(fault);
        }
        return match ours {
            Ok(_) => Err(format!("Git refuses, we did not: {}", git.text())),
            Err(said) if said.contains("core.sparseCheckout is on") || said.contains("not built into") => {
                Err(format!("refused as a whole: {said}"))
            }
            Err(said) if unchanged || want[0] == after[0] => Ok(End::BothRefuse(git.text(), said)),
            Err(_) => Err(format!("refused, but something changed\n{}", changed())),
        };
    }
    if let (AbortMerge, Ok(told)) = (act, &ours)
        && let Some(file) = losses.iter().find(|file| !told.contains(file))
    {
        return Err(format!("giving up the merge loses {file}, which was not said: {told:?}"));
    }
    // A merge that is up to date and a stash with nothing to save change nothing with us. Git saves then which files outside are there again: the bits differ,
    // and the file shows as deleted once it is gone.
    let idle = matches!(act, Merge(_)) && git.text().contains("Already up to date")
        || matches!(act, Stash(_)) && git.text().contains("No local changes to save");
    if idle && unchanged && want[1].replace(" -S- ", " --- ") == after[1].replace(" -S- ", " --- ") {
        return Ok(End::AsGit);
    }
    // Git does not clean an empty folder away when files that are left out belong to it. We do, and lose nothing.
    let folders = |state: &str| -> Vec<String> {
        state.lines().filter(|line| line.ends_with(" = empty folder")).map(str::to_string).collect()
    };
    let more = folders(&want[1]);
    if matches!(act, Stash(true))
        && want[0] == after[0]
        && folders(&after[1]).iter().all(|folder| more.contains(folder))
    {
        let ours = folders(&after[1]);
        for folder in
            more.iter().filter(|line| !ours.contains(line)).filter_map(|line| line.strip_suffix("/ = empty folder"))
        {
            std::fs::create_dir_all(pair.native.join(folder)).unwrap();
        }
        return Ok(End::AsGit);
    }
    if want[1] != after[1] {
        return Err(format!("Git ({}): {}\n{}\n-- ours: {ours:?}\n{}", git.code, git.text(), want[1], after[1]));
    }
    // (what is unmerged outside has no file to resolve it with)
    let is_whole = git_ok(&pair.native, &["ls-files", "--unmerged"]).is_empty();
    if ours.is_ok() && is_whole && matches!(act, Switch(_) | Merge(_) | Pick(_) | ContinuePick | Commit) {
        common::cache_tree::assert_next_commit(&pair.native, |d| mover(d, &Commit, time + 1, None).map(|_| ()));
    }
    Ok(End::AsGit)
}

fn run(cases: Vec<Case>, base: fn(&Path), mover: Mover, at_least: usize) {
    let (mut wrong, mut runs) = (Vec::new(), 0);
    for case in cases {
        let mut lost = Vec::new();
        for acts in &case.runs {
            let sb = Sandbox::new("sparse-writes");
            let pair = empty_pair(&sb);
            pair.both(base);
            pair.both(case.setup);
            runs += 1;
            if let Some(what) = case.ours {
                let before = state(&pair.native, true);
                match mover(&pair.native, &acts[0], START, Some(what)) {
                    Err(said) if names(&said, what) && before == state(&pair.native, true) => {}
                    ended => wrong.push(format!("== {} {acts:?}: not refused with {what} named: {ended:?}", case.name)),
                }
                continue;
            }
            for (n, act) in acts.iter().enumerate() {
                if matches!(act, AbortMerge) {
                    lost.extend(edited_in_conflict(&pair.git));
                }
                match compare(&pair, mover, act, START + n as i64) {
                    Ok(End::AsGit) => {}
                    Ok(End::BothRefuse(git, ours)) => {
                        println!(
                            "both refuse: {} {acts:?}, at {act:?}\n  Git: {}\n  we: {}",
                            case.name,
                            git.trim(),
                            ours.trim()
                        );
                        break; // (the two copies need not be alike)
                    }
                    Ok(End::Kept(file)) => {
                        lost.push(file);
                        break;
                    }
                    Err(error) => {
                        wrong.push(format!("== {} {acts:?}, at {act:?}\n{error}", case.name));
                        break;
                    }
                }
            }
        }
        if wrong.is_empty() && lost != case.lost {
            wrong.push(format!("== {}: Git loses {lost:?}, the case says {:?}", case.name, case.lost));
        }
    }
    println!("{runs} runs");
    assert!(runs >= at_least, "only {runs} runs");
    assert!(wrong.is_empty(), "{} of {runs} runs differ\n{}", wrong.len(), wrong.join("\n"));
}

/// The files in conflict that hold a person's text: giving up the merge takes them away.
fn edited_in_conflict(d: &Path) -> Vec<String> {
    let unmerged = git_ok(d, &["diff", "--name-only", "--diff-filter=U"]);
    unmerged.lines().filter(|name| read(d, name) == MINE).map(str::to_string).collect()
}

/// How a commit with a submodule comes into the checkout: the name, what is done before it, Git's command and the engine's call.
type Arrival = (&'static str, fn(&Path), &'static [&'static str], fn(&Git, &Path) -> anyhow::Result<()>);

/// `side` comes from a server, to a branch that has nothing of its own.
fn from_a_server(d: &Path) {
    let server = beside(d, "server");
    git_ok(d, &["clone", "-q", "--bare", ".", server.to_str().unwrap()]);
    git_ok(&server, &["update-ref", "refs/heads/main", "refs/heads/side"]);
    git_ok(d, &["remote", "add", "origin", server.to_str().unwrap()]);
    git_ok(d, &["config", "branch.main.remote", "origin"]);
    git_ok(d, &["config", "branch.main.merge", "refs/heads/main"]);
}

fn something_of_its_own(d: &Path) {
    write(d, "in/a.txt", "a2\n");
    git_ok(d, &["add", "in/a.txt"]);
    git_dated_ok(d, T0 + 80, &["commit", "-q", "-m", "ours"]);
}

/// What `side` does, staged and then stashed, with the edit of a file: a submodule alone is nothing to stash.
fn stashed_instead(d: &Path) {
    git_ok(d, &["read-tree", "-m", "-u", "main", "side"]);
    write(d, "in/a.txt", "a2\n");
    git_ok(d, &["add", "in/a.txt"]);
    git_dated_ok(d, T0 + 80, &["stash", "push", "-q"]);
}

/// The folder of a submodule that comes is there, also when it is empty and files outside had been in a folder of that name:
/// without it the submodule shows as deleted, and staging everything would take it out. An empty folder that no entry has goes.
#[test]
fn a_submodule_that_takes_the_name_of_a_folder_outside_keeps_its_folder() {
    // the files and the submodules that are there and go, and the submodule that comes
    type Names<'a> = (&'a str, &'a [&'a str], &'a [&'a str], Option<&'a str>);
    let names: [Names; 12] = [
        ("a file", &["f/x"], &[], Some("f")),
        ("a file further down", &["f/g/x"], &[], Some("f")),
        ("a submodule", &[], &["f/b"], Some("f")),
        ("a file and a submodule", &["f/x"], &["f/b"], Some("f")),
        ("a submodule further up", &[], &["f"], Some("f/b")),
        ("one in the folder of another", &["f/x"], &["f/b"], Some("f/c")),
        ("a file in a folder that stays outside", &["out/g/x"], &[], Some("out/g")),
        ("inside", &["in/g/x"], &[], Some("in/g")),
        ("a submodule of another name", &["f/x"], &[], Some("g")),
        ("nothing comes", &["f/x"], &["g/b"], None),
        // (with `core.ignorecase`: one folder or two, as the disk has it. Much of it is refused by name)
        ("other capitals", &["F/x"], &[], Some("f")),
        ("other capitals further up", &["F/g/x"], &[], Some("f/G")),
    ];
    let arrivals: [Arrival; 5] = [
        ("switch", |_| {}, &["switch", "-q", "side"], |git, d| git.switch(&location(d), "side", None, &Cancel::new())),
        ("merge", something_of_its_own, &["merge", "-q", "--no-edit", "side"], |git, d| {
            git.merge_branch(&location(d), "main", &head_id(d), "side", None, &Cancel::new())
        }),
        ("pick", something_of_its_own, &["cherry-pick", "side"], |git, d| {
            let id = git_ok(d, &["rev-parse", "side"]).trim().to_string();
            let options = CherryPickOptions { record_origin: false, ..Default::default() };
            git.cherry_pick(&location(d), &[id], &options, None, &Cancel::new()).map(drop)
        }),
        ("pull", from_a_server, &["pull", "-q", "--ff-only"], |git, d| git.pull(&location(d), None)),
        ("stash", stashed_instead, &["stash", "pop", "-q", "--index"], |git, d| {
            let list = git.stashes(&location(d))?;
            git.apply_stash(&location(d), &list[0], true, &Cancel::new()).map(drop)
        }),
    ];
    allow_folders();
    let (mut wrong, mut compared, mut refused, mut in_capitals) = (Vec::new(), 0, 0, [0, 0]);
    for (name, files, modules, comes) in names {
        let is_in_capitals = name.starts_with("other capitals");
        for (how, before, by_git, ours) in &arrivals {
            for (is_sparse, is_there) in [(false, false), (true, false), (true, true)] {
                let what = format!("{name}, {how}, sparse {is_sparse}, an empty folder {is_there}");
                let sb = Sandbox::new("sparse-submodule-folder");
                let pair = empty_pair(&sb);
                pair.both(|d| {
                    if is_in_capitals {
                        git_ok(d, &["config", "core.ignorecase", "true"]);
                    }
                    base_files(d);
                    files.iter().for_each(|file| write(d, file, "x\n"));
                    commit_all(d, "base", T0);
                    if !modules.is_empty() {
                        record(d, &"1".repeat(40), modules);
                        git_dated_ok(d, T0 + 10, &["commit", "-q", "-m", "submodules"]);
                    }
                    git_ok(d, &["switch", "-q", "-c", "side"]);
                    git_ok(d, &["update-index", "--force-remove", "--", files.first().or(modules.first()).unwrap()]);
                    files.iter().chain(modules).for_each(|old| {
                        git_ok(d, &["update-index", "--force-remove", "--", old]);
                    });
                    comes.iter().for_each(|new| record(d, &"2".repeat(40), &[new]));
                    git_dated_ok(d, T0 + 20, &["commit", "-q", "-m", "side"]);
                    git_ok(d, &["switch", "-q", "-f", "main"]);
                    before(d);
                    if is_sparse {
                        sparse(d);
                    }
                    if is_there {
                        std::fs::create_dir_all(d.join(comes.unwrap_or("f"))).unwrap();
                    }
                });
                let before = state(&pair.native, true);
                let done = git_dated_try(&pair.git, START, by_git);
                let said = ours(&native_dated(START), &pair.native);
                // (a stash that adds a submodule where files are is refused, also when it takes those files away itself)
                let in_other_capitals =
                    ["differs from another path only in capitals", "is spelled differently from the name"];
                let known = in_other_capitals.iter().filter(|_| is_in_capitals);
                let known = known.chain(
                    ["is a submodule the stash adds, and its folder is there"].iter().filter(|_| *how == "stash"),
                );
                let is_known = said.as_ref().is_err_and(|error| known.clone().any(|k| error.to_string().contains(k)));
                // (a pull has brought the commits by then)
                let but_the_remotes = |state: &str| -> Vec<String> {
                    state.lines().filter(|line| !line.starts_with("refs/remotes/")).map(str::to_string).collect()
                };
                let is_unchanged = || but_the_remotes(&state(&pair.native, true)) == but_the_remotes(&before);
                if is_known && done.ok() && is_unchanged() {
                    if is_in_capitals {
                        in_capitals[0] += 1
                    } else {
                        refused += 1
                    }
                    continue;
                }
                if !done.ok() || said.is_err() {
                    wrong.push(format!("{what}: Git {} {}, ours {said:?}", done.ok(), done.text()));
                    continue;
                }
                if is_in_capitals {
                    in_capitals[1] += 1
                } else {
                    compared += 1
                }
                let (git, native) = (state(&pair.git, true), state(&pair.native, true));
                if git != native {
                    wrong.push(format!("{what}\n--- Git\n{git}\n--- ours\n{native}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{} of {compared} are not as Git's:\n{}", wrong.len(), wrong.join("\n\n"));
    println!("in other capitals {} refused, {} compared", in_capitals[0], in_capitals[1]);
    assert_eq!((compared, refused, in_capitals[0] + in_capitals[1]), (142, 8, 30));
    // (how many depends on the disk)
    let tells_capitals_apart = cfg!(target_os = "linux") && std::env::var_os("SGD_ONE_NAME").is_none();
    assert!(in_capitals[1] > 0 && (in_capitals[1] == 15 || !tells_capitals_apart), "{in_capitals:?}");
}

/// The rows in other capitals above, on a disk that has one folder for both names.
#[test]
fn where_capitals_do_not_count() {
    common::these_on_both_disks_that_ignore_capitals(&["a_submodule_that_takes_the_name_of_a_folder_outside"]);
}

/// A file outside that is there all the same goes with a move, and one that the move turns into a submodule goes too: the
/// submodule stays outside, and no status shows anything. A known difference: Git tries to take a folder away there ("unable to
/// rmdir"), leaves the file and shows it as changed. One that is edited refuses the move, with Git too.
#[test]
fn a_file_outside_that_becomes_a_submodule_goes_like_any_other() {
    let acts = [Switch("links"), Merge("links"), Pick("links")];
    for (act, is_edited) in acts.iter().flat_map(|act| [(act, false), (act, true)]) {
        let what = format!("{act:?}, edited {is_edited}");
        let sb = Sandbox::new("sparse-file-to-submodule");
        let pair = empty_pair(&sb);
        pair.both(|d| {
            plain_base(d);
            git_ok(d, &["switch", "-q", "-c", "links"]);
            record(d, &"3".repeat(40), &["out/c.txt"]);
            git_dated_ok(d, T0 + 70, &["commit", "-q", "-m", "links"]);
            git_ok(d, &["switch", "-q", "-f", "main"]);
            // (so that the merge has something to merge)
            write(d, "in/a.txt", "a2\n");
            commit_all(d, "ours", T0 + 80);
            sparse(d);
            write(d, "out/c.txt", if is_edited { MINE } else { "c\n" });
        });
        let (git, d) = (git_act(&pair.git, act, START), &pair.native);
        let before = state(d, true);
        let ours = engine(d, act, START, None);
        assert_eq!((git.ok(), ours.is_ok()), (!is_edited, !is_edited), "{what}: {}, {ours:?}", git.text());
        if is_edited {
            assert_eq!((read(&pair.git, "out/c.txt"), read(d, "out/c.txt")), (MINE.into(), MINE.into()), "{what}");
            assert_eq!(state(d, true), before, "{what}: something was changed");
            continue;
        }
        assert_eq!((head_id(d), staged(d)), (head_id(&pair.git), staged(&pair.git)), "{what}");
        let status = |d: &Path| git_ok(d, &["status", "--porcelain", "-uall"]);
        assert_eq!(
            (status(&pair.git).as_str(), read(&pair.git, "out/c.txt").as_str()),
            (" T out/c.txt\n", "c\n"),
            "{what}"
        );
        assert_eq!((status(d).as_str(), gone(d, "out/c.txt")), ("", true), "{what}");
    }
}

/// Git 2.56.1 leaves a change outside in the stash without a word when it stages again what was staged, or when the old text
/// of the file is there; a pop deletes the stash then. The engine writes the file.
#[test]
fn what_a_stash_changes_outside_is_never_dropped() {
    type Make = fn(&Path);
    let nothing: Make = |_| {};
    let cases: [(&str, Make, Make, &str, &str, &str); 5] = [
        (
            "one inside is staged",
            |d| (stage_text(d, "in/a.txt"), mine(d, &["out/c.txt"])).1,
            nothing,
            "out/c.txt",
            "c\n",
            "M  in/a.txt\n M out/c.txt\n",
        ),
        (
            "staged and edited",
            |d| (stage_text(d, "out/c.txt"), mine(d, &["out/c.txt"])).1,
            nothing,
            "out/c.txt",
            "staged\n",
            "MM out/c.txt\n",
        ),
        (
            "a new file is staged and edited",
            |d| (stage_text(d, "out/new.txt"), mine(d, &["out/new.txt"])).1,
            nothing,
            "out/new.txt",
            "staged\n",
            "AM out/new.txt\n",
        ),
        (
            "another one outside is staged",
            |d| (stage_text(d, "out/d.txt"), mine(d, &["out/c.txt"])).1,
            nothing,
            "out/c.txt",
            "c\n",
            " M out/c.txt\nM  out/d.txt\n",
        ),
        (
            "the old text is there",
            |d| mine(d, &["out/c.txt"]),
            |d| write(d, "out/c.txt", "c\n"),
            "out/c.txt",
            "c\n",
            " M out/c.txt\n",
        ),
    ];
    for (name, change, between, path, entry, status) in cases {
        let sb = Sandbox::new("sparse-stash-dropped");
        let pair = empty_pair(&sb);
        pair.both(|d| {
            plain_base(d);
            sparse(d);
            change(d);
            assert!(git_act(d, &Stash(false), START).ok(), "{name}");
            between(d);
        });
        assert!(git_dated_try(&pair.git, START + 1, &["stash", "pop", "-q", "--index"]).ok(), "{name}");
        assert!(gone(&pair.git, path), "{name}: Git brings {path} back, and this test is not needed");
        assert_ne!(git_try(&pair.git, &["show", &format!(":{path}")]).stdout, MINE, "{name}");
        assert_eq!(git_ok(&pair.git, &["stash", "list"]), "", "{name}: Git has deleted the stash");
        let (git, at, d) = (native_dated(START + 1), location(&pair.native), &pair.native);
        let list = git.stashes(&at).unwrap();
        let result = git.apply_stash(&at, &list[0], true, &Cancel::new()).unwrap_or_else(|e| panic!("{name}: {e:#}"));
        assert!(result.dropped && result.index_restored, "{name}: {result:?}");
        let said = format!(
            "'{path}' is outside the sparse checkout and was written all the same, because its change is not staged"
        );
        assert_eq!(result.notices, [said], "{name}");
        assert_eq!(read(d, path), MINE, "{name}");
        assert_eq!(git_ok(d, &["show", &format!(":{path}")]), entry, "{name}");
        assert_eq!(git_ok(d, &["status", "--porcelain"]), status, "{name}");
    }
}

/// A pop deletes the stash, so a deletion outside that did not come back would be gone. It shows as Git shows it, and there is
/// nothing to be told about it. Where Git keeps the stash, the engine does.
#[test]
fn a_deletion_outside_comes_back_from_a_pop() {
    type Make = fn(&Path);
    let cases: [(&str, Make, Make, Option<&str>); 8] = [
        ("alone", |_| {}, |_| {}, Some(" D out/c.txt\n")),
        ("a change inside", |d| mine(d, &["in/a.txt"]), |_| {}, Some(" M in/a.txt\n D out/c.txt\n")),
        ("a staged one inside", |d| stage_text(d, "in/a.txt"), |_| {}, Some("M  in/a.txt\n D out/c.txt\n")),
        ("a change outside", |d| mine(d, &["out/d.txt"]), |_| {}, Some(" D out/c.txt\n M out/d.txt\n")),
        (
            "a staged deletion outside",
            |d| _ = git_ok(d, &["rm", "-q", "out/d.txt"]),
            |_| {},
            Some(" D out/c.txt\nD  out/d.txt\n"),
        ),
        ("HEAD deletes it too", |_| {}, delete_later, Some("")),
        ("HEAD changes it", |_| {}, |d| later(d, "out/c.txt"), None),
        ("another text is there", |_| {}, |d| write(d, "out/c.txt", "other\n"), None),
    ];
    for (name, more, between, status) in cases {
        let sb = Sandbox::new("sparse-stash-deletion");
        let pair = empty_pair(&sb);
        pair.both(|d| {
            plain_base(d);
            deleted_before(d, more);
            between(d);
        });
        let popped = git_dated_try(&pair.git, START + 1, &["stash", "pop", "-q", "--index"]);
        assert_eq!(popped.ok(), status.is_some(), "{name}: {}", popped.text());
        let (git, at, d) = (native_dated(START + 1), location(&pair.native), &pair.native);
        let (list, before) = (git.stashes(&at).unwrap(), state(d, true));
        let result = git.apply_stash(&at, &list[0], true, &Cancel::new());
        let is_refused = result.is_err();
        if let Some(status) = status {
            let result = result.unwrap_or_else(|error| panic!("{name}: {error:#}"));
            assert!(result.dropped && result.index_restored, "{name}: {result:?}");
            let is_named = |notice: &&String| notice.contains("out/c.txt");
            assert_eq!(result.notices.iter().find(is_named), None, "{name}");
            assert_eq!(git_ok(d, &["status", "--porcelain"]), status, "{name}");
        } else {
            assert!(is_refused || !result.unwrap().dropped, "{name}");
        }
        assert_eq!(git_ok(d, &["stash", "list"]), git_ok(&pair.git, &["stash", "list"]), "{name}");
        // (Git writes the index before it refuses, and the engine nothing)
        let wanted = if is_refused { before } else { state(&pair.git, true) };
        assert_eq!(state(d, true), wanted, "{name}");
    }
}

/// A file that is marked as left out can be there all the same: with `sparse.expectFilesOutsideOfPatterns`, or marked by hand.
/// Nobody has looked at it. Git deletes the one outside with the person's text when the stash deletes it. The engine deletes
/// none: it refuses, and where the deletion ends staged (it was, or the apply stops at a conflict) the file stays untracked.
#[test]
fn a_stash_that_would_delete_an_unseen_file_is_refused() {
    type Scene = (&'static str, &'static str, fn(&Path));
    let scenes: [Scene; 4] = [
        ("outside", "out/c.txt", |d| (sparse(d), expect_files(d)).1),
        ("inside", "in/deep/b.txt", |d| (sparse(d), expect_files(d)).1),
        ("no pattern file", "out/c.txt", |d| (sparse(d), expect_files(d), no_patterns(d)).2),
        ("not sparse", "out/c.txt", |_| {}),
    ];
    let mut kept = 0;
    for ((scene, name, narrow), of_the_person) in scenes.iter().flat_map(|scene| [(scene, true), (scene, false)]) {
        for (is_staged, is_conflict) in [(false, false), (false, true), (true, false), (true, true)] {
            let what = format!("{scene}, of the person {of_the_person}, staged {is_staged}, conflict {is_conflict}");
            let sb = Sandbox::new("sparse-stash-unseen-deletion");
            let pair = empty_pair(&sb);
            pair.both(|d| {
                plain_base(d);
                let old = read(d, name);
                remove(d, name);
                if is_staged {
                    git_ok(d, &["add", "--update"]);
                }
                mine(d, &["in/a.txt"]);
                git_dated_ok(d, T0 + 80, &["stash", "push", "-q"]);
                narrow(d);
                if is_conflict {
                    later(d, "in/a.txt");
                }
                git_ok(d, &["update-index", "--skip-worktree", name]);
                write(d, name, if of_the_person { MINE } else { &old });
                // (Never the file that the index knows, which goes, as with Git: written in the second in which the stash
                // brought it back, it can have the number of that one too, on most disks.)
                let file = std::fs::File::options().write(true).open(d.join(name)).unwrap();
                file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1)).unwrap();
            });
            let popped = git_dated_try(&pair.git, START, &["stash", "pop", "-q", "--index"]);
            if *scene == "outside" {
                assert_eq!((popped.ok(), gone(&pair.git, name)), (!is_conflict, true), "{what}: {}", popped.text());
            }
            let (git, at, d) = (native_dated(START), location(&pair.native), &pair.native);
            let (before, text) = (state(d, true), read(d, name));
            let list = git.stashes(&at).unwrap();
            match git.apply_stash(&at, &list[0], true, &Cancel::new()) {
                Err(error) => {
                    let said = error.to_string();
                    let is_ours = said.contains(&format!("'{name}' is marked as left out"));
                    assert_eq!(is_ours, *scene != "not sparse" && !is_staged && !is_conflict, "{what}: {said}");
                    assert!(said.contains(name), "{what}: {said}");
                    assert_eq!((state(d, true), git.stashes(&at).unwrap().len()), (before, 1), "{what}");
                }
                Ok(done) => {
                    assert!(is_staged || is_conflict, "{what}");
                    assert_eq!(
                        (done.dropped, git.stashes(&at).unwrap().len()),
                        (!is_conflict, is_conflict.into()),
                        "{what}"
                    );
                    let status = git_ok(d, &["status", "--porcelain", "--untracked-files=all"]);
                    let both = [format!("D  {name}"), format!("?? {name}")];
                    assert!(both.iter().all(|row| status.lines().any(|line| line == row)), "{what}: {status}");
                    kept += 1;
                }
            }
            assert_eq!(read(d, name), text, "{what}");
        }
    }
    assert_eq!(kept, 12, "in how many the file stays, with patterns");
}

/// A stash that stages a file outside, and there is a folder at its name on the disk that nobody looks at
/// (`sparse.expectFilesOutsideOfPatterns`). The folder is not the file: the entry stays marked as left out. Without the mark
/// the file would show as deleted, and staging everything would take it out of the commit.
#[test]
fn a_folder_is_not_taken_for_the_file_of_that_name_which_a_stash_stages() {
    type Inside = (&'static str, fn(&Path));
    let inside: [Inside; 5] = [
        ("nothing", |_| {}),
        ("the file it had", |d| write(d, "out/m/x", "x\n")),
        ("an edited one", |d| write(d, "out/m/x", MINE)),
        ("another file", |d| write(d, "out/m/own.txt", MINE)),
        ("a repository of its own", |d| {
            let inner = d.join("out/m");
            std::fs::create_dir_all(&inner).unwrap();
            git_ok(&inner, &["init", "-q", "--initial-branch=main"]);
            write(&inner, "own.txt", MINE);
            git_ok(&inner, &["add", "own.txt"]);
            let who = ["-c", "user.name=A", "-c", "user.email=a@example.invalid"];
            git_dated_ok(&inner, T0, &[&who[..], &["commit", "-q", "-m", "inner"]].concat());
        }),
    ];
    for (name, before) in inside {
        let sb = Sandbox::new("sparse-stash-folder-there");
        let pair = empty_pair(&sb);
        pair.both(|d| {
            base_files(d);
            write(d, "out/m/x", "x\n");
            commit_all(d, "base", T0);
            remove(d, "out/m/x");
            let _ = std::fs::remove_dir(d.join("out/m"));
            write(d, "out/m", "x\n");
            git_ok(d, &["add", "--all"]);
            git_dated_ok(d, T0 + 80, &["stash", "push", "-q"]);
            sparse(d);
            expect_files(d);
            before(d);
        });
        let files = personal(&pair.native);
        let status = |d: &Path| git_ok(d, &["status", "--porcelain", "--untracked-files=all"]);
        let marks = |d: &Path| git_ok(d, &["ls-files", "-v", "--", "out"]);
        let done = git_dated_try(&pair.git, START, &["stash", "pop", "-q", "--index"]);
        let (git, at, d) = (native_dated(START), location(&pair.native), &pair.native);
        let list = git.stashes(&at).unwrap();
        let ours = git.apply_stash(&at, &list[0], true, &Cancel::new());
        evidence(
            "a folder there",
            format!("{name}: Git {} {}\n{}{}", done.ok(), done.text(), marks(&pair.git), status(&pair.git)),
        );
        evidence("a folder there", format!("{name}: ours {ours:?}\n{}{}", marks(d), status(d)));
        assert!(marks(d).lines().any(|line| line == "S out/m"), "{name}: {}{}", marks(d), status(d));
        assert!(!status(d).contains("RD "), "{name}: {}", status(d));
        // (the file of the branch that Git takes away stays there, as an untracked one)
        let now = personal(d);
        assert!(files.iter().all(|(path, text)| now.get(path) == Some(text)), "{name}: {files:?}\n{now:?}");
    }
}

/// In a partial clone the text of a file outside may not be there. Its deletion does not need it.
#[test]
fn a_deletion_outside_needs_no_text() {
    let sb = Sandbox::new("sparse-stash-deletion-text");
    let pair = empty_pair(&sb);
    pair.both(|d| {
        plain_base(d);
        let id = git_ok(d, &["rev-parse", "HEAD:out/c.txt"]);
        deleted_before(d, |d| mine(d, &["in/a.txt"]));
        std::fs::remove_file(git_dir(d).join("objects").join(&id[..2]).join(id[2..].trim())).unwrap();
    });
    match compare(&pair, engine, &Apply, START) {
        Ok(End::AsGit) => {}
        ended => panic!("{ended:?}"),
    }
    assert_eq!(git_ok(&pair.native, &["status", "--porcelain"]), " M in/a.txt\n D out/c.txt\n");
}

/// With `sparse.expectFilesOutsideOfPatterns` the index can say of a file inside that it is left out while it is there. Git
/// does not look at it, writes HEAD's text over it, and the stash does not have what was in it.
#[test]
fn a_stash_that_would_write_over_an_unseen_file_is_refused() {
    let sb = Sandbox::new("sparse-stash-unseen");
    let pair = empty_pair(&sb);
    pair.both(|d| {
        plain_base(d);
        sparse(d);
        expect_files(d);
        git_ok(d, &["update-index", "--skip-worktree", "in/deep/b.txt"]);
        mine(d, &["in/a.txt", "in/deep/b.txt"]);
    });
    assert!(git_act(&pair.git, &Stash(false), START).ok());
    assert_ne!(read(&pair.git, "in/deep/b.txt"), MINE, "Git keeps the file, and the refusal is not needed");
    assert_ne!(git_try(&pair.git, &["show", "stash@{0}:in/deep/b.txt"]).stdout, MINE);
    let d = &pair.native;
    let before = state(d, true);
    let said = native_dated(START).stash(&location(d), None, false, &Cancel::new()).unwrap_err().to_string();
    assert!(said.contains("'in/deep/b.txt' is marked as left out"), "{said}");
    assert_eq!(state(d, true), before);
}

macro_rules! twins {
    ($(($cases:ident, $base:ident, $least:expr, $met:ident, $ours:ident $(, $waits:literal)? $(,)?)),+ $(,)?) => {$(
        #[test]
        fn $met() {
            run($cases(), $base, stand_in, $least);
        }

        #[test]
        $(#[ignore = $waits])?
        fn $ours() {
            run($cases(), $base, engine, $least);
        }
    )+};
}

twins![
    (merge_cases, merge_base, 80, merges_can_be_met, a_merge_or_a_pick_ends_as_gits_or_loses_nothing,),
    (
        resolved_cases,
        merge_base,
        20,
        resolved_conflicts_can_be_met,
        a_conflict_outside_marked_as_resolved_ends_as_gits_with_sparse,
    ),
    (stash_cases, plain_base, 35, stashes_can_be_met, a_stash_ends_as_gits_or_loses_nothing,),
    (undo_cases, undo_base, 12, undos_can_be_met, an_undo_ends_as_gits),
    (worktree_cases, plain_base, 24, worktrees_can_be_met, a_new_worktree_is_as_gits),
    (
        sparse_index_cases,
        merge_base,
        23,
        a_sparse_index_can_be_met,
        a_sparse_index_ends_as_gits_or_loses_nothing,
        "waits for the sparse index"
    ),
    (
        left_out_gitmodules,
        submodule_base,
        2,
        left_out_gitmodules_can_be_met,
        a_left_out_gitmodules_is_read_from_the_index,
    ),
    (added_submodules, submodule_base, 18, added_submodules_can_be_met, a_submodule_added_ends_as_gits),
    (
        switch_with_submodules,
        submodule_base,
        20,
        switches_with_submodules_can_be_met,
        a_switch_with_submodules_ends_as_gits_or_loses_nothing,
    ),
    (
        own_patterns_cases,
        laid_out_base,
        20,
        submodules_with_their_own_patterns_can_be_met,
        a_submodule_with_its_own_patterns_ends_as_gits,
    ),
    (interrupted_moves, plain_base, 12, interrupted_moves_can_be_met, a_move_after_an_interrupted_one_ends_as_gits,),
];

/// A file outside is deleted and that is not staged. Commit, undo and staging leave it so. A move to another commit, and giving
/// one up, lay the files out by the patterns: the file counts as left out again, with Git too, which says nothing either.
#[test]
fn other_writes_over_a_deletion_outside_end_as_gits() {
    let stage = || By("stage one inside", |d| stage_text(d, "in/deep/b.txt"));
    let moves = || {
        vec![
            vec![Switch("many")],
            vec![Merge("many")],
            vec![Merge("many"), AbortMerge],
            vec![Pick("many")],
            vec![Pick("many"), AbortPick],
            vec![PickOnly("many")],
            vec![stage(), Commit],
            vec![Undo],
        ]
    };
    let cases = vec![
        case(
            "one that `many` leaves alone, and a conflict inside",
            |d| {
                sparse(d);
                later(d, "in/a.txt");
                deleted_outside(d, "out/deep/e.txt");
            },
            moves(),
        ),
        case(
            "one that `many` deletes, and nothing in conflict",
            |d| {
                sparse(d);
                later(d, "top.txt");
                deleted_outside(d, "out/d.txt");
            },
            moves(),
        ),
        case(
            "one that `many` changes, and a fast-forward",
            |d| (sparse(d), deleted_outside(d, "out/c.txt")).1,
            vec![vec![Switch("many")], vec![Merge("many")], vec![Pick("many")], vec![stage(), Commit]],
        ),
    ];
    run(cases, plain_base, engine, 20);
}

/// `many` deletes `out/d.txt`: picked without a commit, the deletion is staged, and so is every other change outside.
#[test]
fn a_pick_without_a_commit_ends_as_gits() {
    let pick = || vec![vec![PickOnly("many")], vec![PickOnly("many"), Commit]];
    let cases = vec![
        case("nothing special", sparse, pick()),
        case("rules that are no cone", |d| (sparse(d), patterns(d, false, "/*\n!/out/\n")).1, pick()),
        case("another file outside is there again, edited", |d| (sparse(d), mine(d, &["out/deep/e.txt"])).1, pick()),
        case("the deleted file is there again, clean", |d| (sparse(d), write(d, "out/d.txt", "d\n")).1, pick()),
        case("the deleted file is there again, edited", |d| (sparse(d), mine(d, &["out/d.txt"])).1, pick()),
        case("the deleted file is deleted already", |d| (sparse(d), deleted_outside(d, "out/d.txt")).1, pick()),
        case("another one is deleted", |d| (sparse(d), deleted_outside(d, "out/deep/e.txt")).1, pick()),
    ];
    run(cases, plain_base, engine, 14);
}

/// This works already: the update itself writes nothing of the outer repository's sparse checkout.
#[test]
fn a_submodule_update_ends_as_gits() {
    run(submodule_cases(), submodule_base, engine, 16);
}

/// What a submodule leaves out by its own patterns is no change of the repository around it, and what is edited there is one.
#[test]
fn files_that_a_submodule_leaves_out_are_no_change_around_it() {
    let sb = Sandbox::new("sparse-submodule-status");
    let pair = empty_pair(&sb);
    let d = &pair.native;
    laid_out_base(d);
    own_cone(d);
    engine(d, &Submodules(&["in/sub"]), START, None).unwrap();
    assert!(gone(d, "in/sub/out/b.txt") && read(d, "in/sub/in/a.txt") == "2\n");
    git_ok(d, &["submodule", "--quiet", "update", "--", "out/sub"]);
    git_ok(d, &["commit", "-q", "-m", "second"]);
    let changed = || {
        let status = native().status(&location(d)).unwrap();
        status.changes.iter().map(|change| change.path.clone()).collect::<Vec<String>>()
    };
    assert_eq!((git_ok(d, &["status", "--porcelain"]).as_str(), changed()), ("", Vec::new()));
    // (what is changed inside a submodule is asked for by itself)
    let changed_inside = || {
        let git = native();
        let all = git.list_submodule_checkouts(&location(d)).unwrap();
        let one = all.iter().find(|one| one.path == "in/sub").unwrap();
        git.has_changes_inside(one, &Cancel::new()).unwrap()
    };
    assert!(!changed_inside());
    mine(d, &["in/sub/out/b.txt"]);
    assert_eq!(git_ok(d, &["status", "--porcelain"]), " M in/sub\n");
    assert!(changed_inside());
}

/// An initialize that was killed after its last file is finished by the next one: what the submodule leaves out by its own
/// patterns is not missing. A file inside is.
#[test]
fn a_killed_initialize_of_a_submodule_with_its_own_patterns_is_finished() {
    use sgd_core::native_write::lock_owner::{host_name, process_start};
    let me = std::process::id();
    let mark = format!(
        "sgd-owner 1\nhost {}\npid {me}\nstart {}\nnonce 00112233445566778899aabbccddeeff\n",
        host_name().unwrap_or("-".into()),
        process_start(me).map_or("-".into(), |start| start.to_string())
    );
    let sb = Sandbox::new("sparse-submodule-killed");
    let pair = empty_pair(&sb);
    let d = &pair.native;
    laid_out_base(d);
    own_patterns(d, true, CONE);
    folders_gone(d);
    let act = Submodules(&["in/sub"]);
    engine(d, &act, START, None).unwrap();
    let note = git_dir(d).join("modules/in/sub/sgd-initializing");
    std::fs::write(&note, &mark).unwrap();
    engine(d, &act, START, None).unwrap();
    assert!(!note.exists() && gone(d, "in/sub/out/b.txt"));
    std::fs::write(&note, &mark).unwrap();
    std::fs::remove_file(d.join("in/sub/in/a.txt")).unwrap();
    let said = engine(d, &act, START, None).unwrap_err();
    assert!(said.contains("was interrupted while its files were written"), "{said}");
}

/// A squash makes a commit and moves the branch; the index and every file stay as they are, whatever is there.
#[test]
fn a_squash_leaves_the_index_and_every_file() {
    let sb = Sandbox::new("sparse-squash");
    let pair = empty_pair(&sb);
    let d = &pair.native;
    undo_base(d);
    write(d, "out/c.txt", "c3\n");
    commit_all(d, "three", T0 + 40);
    sparse(d);
    mine(d, &["out/deep/e.txt", "out/own.txt", "in/own.txt"]);
    let (index, files, tree) = (index_of(&git_dir(d)), disk(d), git_ok(d, &["rev-parse", "HEAD^{tree}"]));
    let ids: Vec<String> = git_ok(d, &["rev-list", "-2", "HEAD"]).lines().map(str::to_string).collect();
    native_dated(START).squash_commits(&location(d), "main", &ids[0], &ids, "both\n", None).expect("squash");
    assert_eq!((index, files), (index_of(&git_dir(d)), disk(d)));
    assert_eq!(tree, git_ok(d, &["rev-parse", "HEAD^{tree}"]));
    assert_eq!(git_ok(d, &["rev-list", "--count", "HEAD"]).trim(), "2");
}

/// The comparisons see what they are for: a lost file, a bit that is gone, a file outside that was written, and a refusal
/// that changed something.
#[test]
fn the_comparisons_see_a_fault() {
    let plain: Mover = |d, act, time, _| {
        git_act(d, act, time);
        Ok(Vec::new())
    };
    let no_bit: Mover = |d, act, time, _| {
        git_act(d, act, time);
        git_ok(d, &["-c", "core.sparseCheckout=false", "update-index", "--no-skip-worktree", "out/c.txt"]);
        Ok(Vec::new())
    };
    let written: Mover = |d, act, time, _| {
        git_act(d, act, time);
        write(d, "out/c.txt", "c2\n");
        Ok(Vec::new())
    };
    let half: Mover = |d, _, _, lost| {
        write(d, "in/a.txt", "a2\n");
        Err(format!("'{}' is in the way", lost.unwrap_or("in/a.txt")))
    };
    let silent: Mover = |_, _, _, _| Err("something is in the way".into());
    let in_the_way: fn(&Path) = |d| (sparse(d), mine(d, &["in/new.txt"])).1;
    type Fault = (&'static str, fn(&Path), Mover, &'static str);
    let faults: [Fault; 5] = [
        ("a file is lost", in_the_way, plain, "we did not refuse"),
        ("the refusal names nothing", in_the_way, silent, "does not name in/new.txt"),
        ("the refusal comes too late", in_the_way, half, "something changed"),
        ("a bit is gone", sparse, no_bit, "-- ours"),
        ("a file outside is written", sparse, written, "-- ours"),
    ];
    for (what, setup, mover, answer) in faults {
        let sb = Sandbox::new("sparse-writes-faults");
        let pair = empty_pair(&sb);
        pair.both(merge_base);
        pair.both(setup);
        let seen = compare(&pair, mover, &Merge("plain"), START);
        assert!(seen.as_ref().is_err_and(|said| said.contains(answer)), "{what}: {seen:?}");
    }
}

/// The same for a call that is partly done, and for a link in the place of the folder.
#[test]
fn the_comparisons_see_a_wrong_refusal() {
    let nothing_done: Mover = |_, _, _, _| Err("'out/m.txt' and 'out/c.txt' are outside".into());
    let both_recorded: Mover = |d, _, time, _| {
        git_dated_try(d, time, &["add", "-A", "--sparse", "--", "out/m.txt", "out/c.txt"]);
        Err("'out/m.txt' is recorded, 'out/c.txt' is not".into())
    };
    let half_said: Mover = |d, act, time, _| Err(git_act(d, act, time).text());
    let deleted: Mover = |d, _, time, _| {
        git_dated_try(d, time, &["rm", "--cached", "--sparse", "--", "out/m.txt"]);
        Err("'out' is a link".into())
    };
    let call = || ResolveWith("out/m.txt", "out/c.txt");
    let edited: fn(&Path) = |d| {
        write(d, "out/m.txt", "resolved\n");
        mine(d, &["out/c.txt"]);
    };
    let linked: fn(&Path) = |d| (std::fs::remove_dir_all(d.join("out")).unwrap(), link_out(d, &[])).1;
    type Fault = (&'static str, Act, fn(&Path), Mover, &'static str);
    let faults: [Fault; 5] = [
        ("nothing is recorded", call(), edited, nothing_done, "is not recorded as Git does it"),
        ("both are recorded", call(), edited, both_recorded, "is not recorded as Git does it"),
        ("only one is named", call(), edited, half_said, "are not both named"),
        ("the link is not named", Resolve("out/m.txt"), linked, half_said, "has to name the link"),
        ("the deletion is recorded", Resolve("out/m.txt"), linked, deleted, "has to name the link"),
    ];
    for (what, act, setup, mover, answer) in faults {
        let sb = Sandbox::new("sparse-writes-refusals");
        let pair = empty_pair(&sb);
        pair.both(merge_base);
        pair.both(sparse);
        pair.both(|d| assert_eq!(git_dated_try(d, START, &["merge", "--no-edit", "refs/heads/outside"]).code, 1));
        pair.both(setup);
        let seen = compare(&pair, mover, &act, START);
        assert!(seen.as_ref().is_err_and(|said| said.contains(answer)), "{what}: {seen:?}");
    }
}

/// Why an undo has to ask: with Git, the next commit of everything lacks exactly the files that [`left_out_by_undo`] tells
/// beforehand, and nothing says so.
#[test]
fn after_gits_undo_the_next_commit_lacks_what_the_question_names() {
    let outside = ["out/c.txt", "out/d.txt", "out/new.txt"];
    let hidden: fn(&Path) = |d| {
        sparse(d);
        git_ok(d, &["update-index", "--skip-worktree", "in/a.txt"]);
        remove(d, "in/a.txt");
    };
    type Setup = (&'static str, fn(&Path), Vec<&'static str>);
    let setups: [Setup; 5] = [
        ("full checkout", |_| (), vec![]),
        ("sparse checkout", sparse, outside.to_vec()),
        ("without in/deep", |d| (sparse(d), patterns(d, true, NARROW)).1, [&["in/deep/b.txt"], &outside[..]].concat()),
        ("a file inside has the bit", hidden, [&["in/a.txt"], &outside[..]].concat()),
        // every path counts as inside, so the file that came back is seen as deleted and staged so
        ("no pattern file", |d| (sparse(d), no_patterns(d)).1, vec!["out/c.txt", "out/new.txt"]),
    ];
    for (what, setup, files) in setups {
        let sb = Sandbox::new("sparse-undo-question");
        let d = &empty_pair(&sb).git;
        undo_base(d);
        setup(d);
        let (undone, told) = (head_id(d), left_out_by_undo(d));
        assert!(git_act(d, &Undo, START).ok());
        git_ok(d, &["add", "-A"]);
        git_dated_ok(d, START + 1, &["commit", "-q", "--allow-empty", "-m", "again"]);
        let lacks = git_ok(d, &["diff", "--name-only", "--no-renames", &undone, "HEAD"]);
        assert_eq!(
            (lacks.lines().collect::<Vec<_>>(), told),
            (files.clone(), files.iter().map(|f| f.to_string()).collect()),
            "{what}"
        );
    }
}

/// A file outside that is on the disk is in the question too: after the undo the status shows its change, but it cannot be
/// staged, so the next commit lacks it like the others. The same with Git and with the engine.
#[test]
fn after_an_undo_a_file_outside_that_is_on_the_disk_is_shown_but_not_staged() {
    let sb = Sandbox::new("sparse-undo-present");
    let pair = empty_pair(&sb);
    for d in [&pair.git, &pair.native] {
        undo_base(d);
        let kept = ["out/c.txt", "out/new.txt"].map(|path| (path, read(d, path)));
        sparse(d);
        for (path, content) in kept {
            write(d, path, &content);
        }
    }
    let (git, d) = (native_dated(START), &pair.native);
    let (at, head) = (location(d), head_id(d));
    let asked = undo_leaves_out(&git.undo_commit(&at, "main", &head).unwrap_err()).unwrap().clone();
    assert_eq!(asked.files, ["out/c.txt", "out/d.txt", "out/new.txt"]);
    git.undo_commit_agreed(&at, "main", &head, Some(&asked)).unwrap();
    assert!(git_act(&pair.git, &Undo, START).ok());
    assert!(state(&pair.git, true) == state(d, true), "the undo does not end as Git's");
    for path in ["out/c.txt", "out/new.txt"] {
        let files: Vec<Change> = git.status(&at).unwrap().changes.into_iter().filter(|c| c.path == path).collect();
        assert_eq!(files.len(), 1, "the status does not show {path}");
        let before = state(d, true);
        let said = format!("{:#}", git.stage_cancellable(&at, &files, &Cancel::new()).unwrap_err());
        assert!(names(&said, path), "{said}");
        assert!(before == state(d, true), "{path} was refused, but something changed");
        let by_git = common::command().current_dir(&pair.git).args(["add", "--", path]).output().unwrap();
        assert_eq!(by_git.status.code(), Some(1), "Git stages {path}");
    }
    assert!(state(&pair.git, true) == state(d, true), "after the stages");
}

/// Undo case 8 of the sheet. Git follows the link, takes `out/c.txt` for a file that is there again and shows it as deleted
/// after the undo. Here no link is followed, so the result could not be Git's: refused, with the link and the file named.
#[test]
fn an_undo_refuses_a_link_that_hides_a_left_out_file() {
    let sb = Sandbox::new("sparse-undo-link");
    let pair = empty_pair(&sb);
    pair.both(|d| {
        undo_base(d);
        sparse(d);
        link_out(d, &["c.txt"]);
    });
    assert!(git_act(&pair.git, &Undo, START).ok());
    let status = git_ok(&pair.git, &["status", "--porcelain"]);
    assert!(status.contains(" D out/c.txt"), "Git followed the link: {status}");

    let d = &pair.native;
    let before = state(d, true);
    let said = native_dated(START).undo_commit(&location(d), "main", &head_id(d)).unwrap_err().to_string();
    assert!(names(&said, "out") && names(&said, "out/c.txt"), "{said}");
    assert!(before == state(d, true), "refused, but something changed");
}

/// The first commit of a branch: every file outside would be missing from the next one.
#[test]
fn an_undo_of_the_first_commit_asks_too() {
    let sb = Sandbox::new("sparse-undo-first");
    let d = &empty_pair(&sb).native;
    base_files(d);
    commit_all(d, "one", T0);
    sparse(d);
    let (git, at, head) = (native_dated(START), location(d), head_id(d));
    let asked = undo_leaves_out(&git.undo_commit(&at, "main", &head).unwrap_err()).unwrap().clone();
    assert_eq!(asked.files, ["out/c.txt", "out/d.txt", "out/deep/e.txt"]);
    git.undo_commit_agreed(&at, "main", &head, Some(&asked)).unwrap();
    assert_eq!(git_ok(d, &["ls-files"]), "");
    assert_eq!(read(d, "in/a.txt"), "a\n");
}

/// What is staged stays in an undo, and with it what the commit did outside: nothing is left out and nothing is asked.
#[test]
fn an_undo_that_keeps_staged_work_does_not_ask() {
    let sb = Sandbox::new("sparse-undo-staged");
    let d = &empty_pair(&sb).native;
    undo_base(d);
    sparse(d);
    let undone = head_id(d);
    write(d, "in/a.txt", "staged\n");
    git_ok(d, &["add", "in/a.txt"]);
    let entries = index_of(&git_dir(d));
    let result = native_dated(START).undo_commit_with_placement(&location(d), "main", &undone).unwrap();
    assert!(result.staged);
    assert_eq!(index_of(&git_dir(d)), entries);
    git_dated_ok(d, START + 1, &["commit", "-q", "-m", "again"]);
    assert_eq!(git_ok(d, &["diff", "--name-only", &undone, "HEAD"]), "in/a.txt\n");
}

/// A yes is for the files that were shown: when another one is left out by then, the undo asks again.
#[test]
fn a_yes_to_other_files_is_no_yes() {
    let sb = Sandbox::new("sparse-undo-other-yes");
    let d = &empty_pair(&sb).native;
    undo_base(d);
    sparse(d);
    let (git, at, head) = (native_dated(START), location(d), head_id(d));
    let asked = undo_leaves_out(&git.undo_commit(&at, "main", &head).unwrap_err()).unwrap().clone();
    patterns(d, true, NARROW);
    let before = state(d, true);
    let again =
        undo_leaves_out(&git.undo_commit_agreed(&at, "main", &head, Some(&asked)).unwrap_err()).unwrap().clone();
    assert_eq!(again.files, ["in/deep/b.txt", "out/c.txt", "out/d.txt", "out/new.txt"]);
    assert!(before == state(d, true), "asked again, but something changed");
}

/// An undo that fails or dies at any of its steps: every file is as it was, the index file is the old one or Git's new one,
/// the branch at the commit or before it, and the commit stays within reach.
#[test]
fn an_undo_that_stops_halfway_loses_nothing() {
    use sgd_core::native_write::{set_failpoint, undo_commit_agreed};
    use std::panic::{AssertUnwindSafe, catch_unwind};
    let sb = Sandbox::new("sparse-undo-stops");
    let whole = &empty_pair(&sb).git;
    undo_base(whole);
    sparse(whole);
    let (old, files, tip) = (index_of(&git_dir(whole)), disk(whole), head_id(whole));
    let parent = git_ok(whole, &["rev-parse", "HEAD~1"]).trim().to_string();
    assert!(git_act(whole, &Undo, START).ok());
    let new = index_of(&git_dir(whole));
    assert_ne!(old, new);
    for step in ["index:locked", "undo:orig-head", "undo:branch", "undo:index", "index:written", "index:install"] {
        for dies in [false, true] {
            let what = format!("{step}, dies: {dies}");
            let sb = Sandbox::new("sparse-undo-stops-at");
            let d = &empty_pair(&sb).native;
            undo_base(d);
            sparse(d);
            assert_eq!(head_id(d), tip, "the same commits");
            let agreed = UndoLeavesOut { files: left_out_by_undo(d) };
            let (git, at) = (native_dated(START), location(d));
            let hit = std::rc::Rc::new(std::cell::Cell::new(false));
            let seen = hit.clone();
            set_failpoint(Some(Box::new(move |name| {
                (name == step).then(|| {
                    seen.set(true);
                    dies
                })
            })));
            let done = catch_unwind(AssertUnwindSafe(|| {
                undo_commit_agreed(&git, &at, "main", &tip, Some(&agreed), &Cancel::new())
            }));
            set_failpoint(None);
            assert!(hit.get(), "{what}: the step was not reached");
            assert!(if dies { done.is_err() } else { matches!(done, Ok(Err(_))) }, "{what}");
            let (now, index) = (head_id(d), index_of(&git_dir(d)));
            assert_eq!(disk(d), files, "{what}: a file changed");
            assert!(git_try(d, &["cat-file", "-e", &format!("{tip}:out/c.txt")]).ok(), "{what}");
            if dies {
                assert!(index == old && (now == tip || now == parent), "{what}: {now}\n{index}");
                ["HEAD.lock", "index.lock", "ORIG_HEAD.lock", "refs/heads/main.lock"]
                    .iter()
                    .for_each(|lock| drop(std::fs::remove_file(git_dir(d).join(lock))));
            } else {
                assert!(index == old && now == tip, "{what}: it was not taken back\n{index}");
                assert_eq!(lock_files(d), Vec::<String>::new(), "{what}");
            }
            if now == parent {
                // the whole commit is staged, what it did outside included: committing it loses nothing
                git_dated_ok(d, START + 1, &["commit", "-q", "-m", "again"]);
                assert_eq!(git_ok(d, &["diff", "--name-only", &tip, "HEAD"]), "", "{what}");
            } else {
                undo_commit_agreed(&git, &at, "main", &tip, Some(&agreed), &Cancel::new())
                    .unwrap_or_else(|error| panic!("{what}: a second undo: {error:#}"));
                assert_eq!(index_of(&git_dir(d)), new, "{what}: after a second undo");
            }
        }
    }
}

/// A copy with the times of the files, so that Git finds them as clean as in the original.
fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().map(Result::unwrap) {
        let (path, target) = (entry.path(), to.join(entry.file_name()));
        if entry.file_type().unwrap().is_dir() {
            copy(&path, &target);
        } else {
            std::fs::copy(&path, &target).unwrap();
            let time = entry.metadata().unwrap().modified().unwrap();
            let _ = std::fs::File::options().write(true).open(&target).and_then(|file| file.set_modified(time));
        }
    }
}

/// A merge, a cherry-pick or the end of one that fails or dies at any step the engine names: no file of the person is
/// touched, and "Stage all" at that moment records no file outside as deleted that the branch keeps. Doing it again leads to
/// Git's end, or names what is in the way: a file that the stopped run wrote, as in a full checkout. The person then gives up
/// what is in progress, undoes those files and does it again.
fn stops_halfway(setup: fn(&Path), first: Option<Act>, act: Act, at_least: usize) {
    use sgd_core::native_write::set_failpoint;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::{cell::RefCell, rc::Rc};
    let own = |d: &Path| (read(d, "in/own.txt"), read(d, "in/deep/b.txt"));
    let whole = Sandbox::new("sparse-merge-whole");
    let pair = empty_pair(&whole);
    pair.both(merge_base);
    pair.both(setup);
    pair.both(|d| mine(d, &["in/own.txt", "in/deep/b.txt"]));
    if let Some(first) = &first {
        pair.both(|d| assert_eq!(git_act(d, first, START).code, 1));
    }
    let begun = whole.path("begun");
    copy(&pair.native, &begun);
    let mut wrong: Vec<String> = Vec::new();
    let mut tried = 0;
    git_act(&pair.git, &act, START + 1);
    let end = state(&pair.git, false);
    let is_sparse = git_try(&pair.git, &["config", "core.sparseCheckout"]).ok();
    let outside = |name: &str| is_sparse && name.starts_with("out/");
    let steps = Rc::new(RefCell::new(Vec::<String>::new()));
    let seen = steps.clone();
    set_failpoint(Some(Box::new(move |name| {
        if !seen.borrow().iter().any(|step| step == name) {
            seen.borrow_mut().push(name.to_string());
        }
        None
    })));
    let _ = engine(&pair.native, &act, START + 1, None);
    set_failpoint(None);
    assert_eq!(state(&pair.native, false), end, "{act:?}");
    // (doing it twice can leave a clean file outside where the patterns want it: that is no difference)
    let tidy = |d: &Path| {
        git_try(d, &["sparse-checkout", "reapply"]);
        state(d, false)
    };
    let tidied = tidy(&pair.git);
    let ends_as_git = |d: &Path| {
        state(d, false) == end || {
            let _sb = Sandbox::new("sparse-merge-tidied");
            let copied = _sb.path("copy");
            copy(d, &copied);
            tidy(&copied) == tidied
        }
    };
    let steps = steps.borrow().clone();
    assert!(steps.iter().any(|step| step == "index:install"), "{act:?}: {steps:?}");
    for (step, dies) in steps.iter().flat_map(|step| [(step.clone(), false), (step.clone(), true)]) {
        let what = format!("{act:?} at {step}, dies: {dies}");
        let sb = Sandbox::new("sparse-merge-stops");
        let d = &sb.path("r");
        copy(&begun, d);
        let kept = own(d);
        let at = step.clone();
        set_failpoint(Some(Box::new(move |name| (name == at).then_some(dies))));
        let _ = catch_unwind(AssertUnwindSafe(|| engine(d, &act, START + 1, None)));
        set_failpoint(None);
        tried += 1;
        if dies {
            ["HEAD.lock", "index.lock", "ORIG_HEAD.lock", "refs/heads/main.lock"]
                .iter()
                .for_each(|lock| drop(std::fs::remove_file(git_dir(d).join(lock))));
        } else if !lock_files(d).is_empty() {
            wrong.push(format!("{what}: locks stay: {:?}", lock_files(d)));
        }
        // (a write removes the private copy of a process that ended a minute ago or more; this one still runs)
        for copy in lock_files(d) {
            std::fs::remove_file(git_dir(d).join(copy)).unwrap();
        }
        if own(d) != kept {
            wrong.push(format!("{what}: a person's file changed"));
        }
        let copied = &sb.path("staged");
        copy(d, copied);
        let (git, place, cancel) = (native_dated(START + 2), location(copied), Cancel::new());
        // (it may name files outside that it does not stage)
        let _ = git.status(&place).and_then(|status| git.stage_cancellable(&place, &status.changes, &cancel));
        let staged = git_ok(copied, &["diff", "--cached", "--name-only", "--diff-filter=D", "HEAD"]);
        let lost: Vec<&str> = staged.lines().filter(|name| outside(name) && *name != "out/d.txt").collect();
        if !lost.is_empty() {
            wrong.push(format!("{what}: Stage all records {lost:?} as deleted"));
        }
        if ends_as_git(d) {
            continue;
        }
        let again = engine(d, &act, START + 1, None);
        if ends_as_git(d) {
            continue;
        }
        let running = |name: &str| git_dir(d).join(name).exists();
        let give_up = [("MERGE_HEAD", AbortMerge), ("CHERRY_PICK_HEAD", AbortPick)];
        let give_up = give_up.into_iter().find(|(name, _)| running(name)).map(|(_, act)| act);
        const BY_THE_BRANCH: [&str; 7] =
            ["in/a.txt", "in/m.txt", "in/new.txt", "out/c.txt", "out/d.txt", "out/m.txt", "out/new.txt"];
        if let (Err(said), None, None) = (&again, &give_up, &first)
                && !BY_THE_BRANCH.iter().any(|name| said.contains(name))
                // (the index is saved and nothing says yet that a pick is in progress: Git's words name no file)
                && !said.contains("your local changes would be overwritten by cherry-pick")
        {
            wrong.push(format!("{what}: nothing says what is in the way: {said}"));
        }
        let ended = match give_up {
            Some(act) => Some(engine(d, &act, START + 1, None)),
            None => {
                git_try(d, &["reset", "-q", "--merge"]);
                None
            }
        };
        for name in BY_THE_BRANCH {
            let restored = !outside(name) && git_try(d, &["checkout", "-q", "HEAD", "--", name]).ok();
            if !restored && !gone(d, name) {
                remove(d, name);
            }
        }
        if ends_as_git(d) {
            continue; // (it was committed, only a file was missing)
        }
        let last = engine(d, &act, START + 1, None);
        if !ends_as_git(d) {
            wrong.push(format!(
                "{what}: again: {again:?}\n  given up: {ended:?}\n  then: {last:?}\n{}\n-- Git's end\n{end}",
                state(d, false)
            ));
        }
    }
    println!("{tried} stops");
    assert!(tried >= at_least && wrong.is_empty(), "{} of {tried} stops\n{}", wrong.len(), wrong.join("\n"));
}

#[test]
fn a_merge_with_a_conflict_that_stops_halfway_loses_nothing() {
    stops_halfway(sparse, None, Merge("outside"), 30);
}

#[test]
fn a_merge_that_stops_halfway_loses_nothing() {
    stops_halfway(sparse, None, Merge("plain"), 30);
}

#[test]
fn a_pick_with_a_conflict_that_stops_halfway_loses_nothing() {
    stops_halfway(sparse, None, Pick("outside"), 30);
}

#[test]
fn a_pick_that_stops_halfway_loses_nothing() {
    stops_halfway(sparse, None, Pick("plain"), 30);
}

/// (the same rules hold there)
#[test]
fn a_pick_in_a_full_checkout_that_stops_halfway_loses_nothing() {
    stops_halfway(|_| (), None, Pick("plain"), 30);
}

#[test]
fn the_abort_of_a_merge_that_stops_halfway_loses_nothing() {
    stops_halfway(sparse, Some(Merge("outside")), AbortMerge, 30);
}

#[test]
fn the_abort_or_skip_of_a_pick_that_stops_halfway_loses_nothing() {
    stops_halfway(sparse, Some(Pick("outside")), AbortPick, 20);
    stops_halfway(sparse, Some(Pick("outside")), SkipPick, 20);
}

// ---- generated ------------------------------------------------------------------------------------------------------------

/// splitmix64, so that a round can be repeated from the two numbers printed with it.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let z = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % n as u64) as usize
    }
    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
}

const NAMES: [&str; 10] = ["t", "a/x", "a/y", "a/b/x", "a/b/c/x", "b/x", "b/c/x", "b/c/y", "c", "c d/x"];
const FOLDERS: [&str; 6] = ["a", "a/b", "a/b/c", "b", "b/c", "c d"];

/// Cone patterns as `git sparse-checkout set --cone` writes them for one folder, or a few ordinary lines.
fn generated_patterns(rng: &mut Rng) -> (bool, String) {
    if rng.chance(60) {
        let folder = FOLDERS[rng.below(FOLDERS.len())];
        let parts: Vec<&str> = folder.split('/').collect();
        let above: String =
            (1..parts.len()).map(|n| parts[..n].join("/")).map(|f| format!("/{f}/\n!/{f}/*/\n")).collect();
        return (true, format!("/*\n!/*/\n{above}/{folder}/\n"));
    }
    let lines = (0..1 + rng.below(4)).map(|_| {
        let not = if rng.chance(30) { "!" } else { "" };
        match rng.below(4) {
            0 => format!("{not}/{}\n", NAMES[rng.below(NAMES.len())]),
            1 => format!("{not}/{}/\n", FOLDERS[rng.below(FOLDERS.len())]),
            2 => format!("{not}x\n"),
            _ => "/*\n".to_string(),
        }
    });
    (false, lines.collect())
}

/// Six lines, two of which can differ: so that both sides of a merge can change a file with and without a conflict.
fn generated_text(rng: &mut Rng) -> String {
    format!("{}\n-\n-\n-\n-\n{}\n", rng.below(3), rng.below(3))
}

fn put(d: &Path, name: &str, text: &str) {
    let path = d.join(name);
    if std::fs::create_dir_all(path.parent().unwrap()).is_ok() && !path.is_dir() {
        std::fs::write(path, text).unwrap();
    }
}

fn generated(mover: Mover, group: &str, rounds: u64) {
    let number = |name: &str, default: u64| match std::env::var(name) {
        Ok(text) => text.parse().unwrap_or_else(|_| panic!("{name} is not a number: {text}")),
        Err(_) => default,
    };
    let seed = number("SPARSE_WRITES_SEED", 20_261_223);
    let rounds = number("SPARSE_WRITES_ROUNDS", rounds);
    let (mut as_git, mut refused, mut kept) = (0, 0, 0);
    for round in 0..rounds {
        let rng = &mut Rng(seed ^ (round + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let sb = Sandbox::new("sparse-writes-generated");
        let pair = empty_pair(&sb);
        // `main` and `b1` both begin at the first tree
        let mut trees: Vec<Vec<(&str, String)>> = Vec::new();
        for n in 0..4 {
            let tree = NAMES.iter().filter_map(|name| match trees.first() {
                Some(first) if rng.chance(65) => first.iter().find(|(known, _)| known == name).cloned(),
                _ => (n == 0 || rng.chance(75)).then(|| (*name, generated_text(rng))),
            });
            let tree = tree.collect();
            trees.push(tree);
        }
        let first = generated_patterns(rng);
        pair.both(|d| {
            let make = |n: usize| {
                NAMES.iter().for_each(|name| drop(std::fs::remove_file(d.join(name))));
                trees[n].iter().for_each(|(name, text)| put(d, name, text));
                commit_all(d, &format!("tree {n}"), T0 + n as i64);
            };
            make(0);
            git_ok(d, &["switch", "-q", "-c", "b1"]);
            make(1);
            git_ok(d, &["switch", "-q", "main"]);
            make(2);
            make(3);
            git_ok(d, &["config", "core.sparseCheckout", "true"]);
            std::fs::create_dir_all(git_dir(d).join("info")).unwrap();
            patterns(d, first.0, &first.1);
            git_ok(d, &["read-tree", "-mu", "HEAD"]);
        });
        let mut log = vec![format!("patterns {first:?}")];
        let mut next: Vec<Act> = Vec::new();
        for step in 0..5 {
            if rng.chance(20) && next.is_empty() {
                let new = generated_patterns(rng);
                log.push(format!("patterns {new:?}"));
                pair.both(|d| patterns(d, new.0, &new.1));
            }
            for _ in 0..rng.below(3) {
                let name = NAMES[rng.below(NAMES.len())];
                let text = if rng.chance(50) { MINE.to_string() } else { generated_text(rng) };
                log.push(format!("write {name} {text:?}"));
                pair.both(|d| put(d, name, &text));
            }
            let act = next.pop().unwrap_or_else(|| match group {
                "merge" if rng.chance(50) => Merge("b1"),
                "merge" => Pick("b1"),
                "stash"
                    if git_try(&pair.git, &["rev-parse", "-q", "--verify", "refs/stash"]).ok() && rng.chance(60) =>
                {
                    Apply
                }
                "stash" => Stash(rng.chance(50)),
                _ => Undo,
            });
            log.push(format!("{act:?}"));
            match compare(&pair, mover, &act, START + step) {
                Err(error) => {
                    panic!("SPARSE_WRITES_SEED={seed}, round {round}, step {step}\n{}\n{error}", log.join("\n"))
                }
                Ok(End::AsGit) => as_git += 1,
                Ok(End::BothRefuse(..)) => refused += 1,
                Ok(End::Kept(_)) => kept += 1,
            }
            if state(&pair.git, true) != state(&pair.native, true) || (group == "undo" && matches!(act, Undo)) {
                break; // the two copies are no longer alike, or there is nothing more to undo
            }
            if git_dir(&pair.git).join("MERGE_HEAD").exists() {
                next.push(AbortMerge);
            } else if git_dir(&pair.git).join("CHERRY_PICK_HEAD").exists() {
                next.push(AbortPick);
            } else if !git_ok(&pair.git, &["ls-files", "--unmerged"]).is_empty() {
                break; // a stash that stopped at a conflict: nothing is done on top of that
            }
        }
    }
    println!(
        "{group}, seed {seed}: {rounds} rounds, {as_git} as Git, {refused} refused by both, {kept} refused to keep a file"
    );
    assert!(as_git > 0 && (group == "undo" || refused > 0) && (group != "merge" || kept > 0), "a kind did not occur");
}

/// That Git itself passes the comparison, in a few rounds. It is not for many rounds or other seeds, and a failure there says
/// nothing about the engine: Git stands in for it without being told of a second file that is lost, and `compare` has looked
/// at the other copy with `git diff`, which writes what it finds clean into the index and so changes what an abort does.
#[test]
fn generated_writes_can_be_met() {
    ["merge", "stash", "undo"].iter().for_each(|group| generated(stand_in, group, 20));
}

#[test]
fn generated_merges_end_as_gits_or_lose_nothing() {
    generated(engine, "merge", 60);
}

#[test]
fn generated_stashes_end_as_gits_or_lose_nothing() {
    generated(engine, "stash", 60);
}

#[test]
fn generated_undos_end_as_gits() {
    generated(engine, "undo", 60);
}
