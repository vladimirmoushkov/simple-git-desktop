//! Task 1, first half: stage and unstage one file with libgit2's `Index` and compare with Git.

use super::rawindex::RawIndex;
use super::*;
use git2::{Index, Repository};
use std::path::Path;

use super::index_txn::IndexTxn;

/// PROTOTYPE: stage one path that exists in the working tree (new or modified), through the owned index lock and
/// with Git's rules for modes and case (`IndexTxn::stage`).
pub fn native_stage(dir: &Path, relative: &str) -> Result<(), git2::Error> {
    let mut txn = IndexTxn::begin(dir)?;
    txn.stage(relative)?;
    txn.commit()
}

/// What libgit2 does with no help: `repo.index()`, `add_path`, `Index::write` (its own lock, no re-read under it).
pub fn plain_stage(dir: &Path, relative: &str) -> Result<(), git2::Error> {
    let repo = Repository::open(dir)?;
    let mut index = repo.index()?;
    index.add_path(Path::new(relative))?;
    index.write()
}

/// PROTOTYPE: stage the deletion of a path.
pub fn native_stage_delete(dir: &Path, relative: &str) -> Result<(), git2::Error> {
    let mut txn = IndexTxn::begin(dir)?;
    txn.stage_delete(relative)?;
    txn.commit()
}

/// PROTOTYPE: stage a mode change with the entry's own id (Windows has no mode bits to read, and Git needs
/// `update-index --chmod` there too).
pub fn native_stage_mode(dir: &Path, relative: &str, executable: bool) -> Result<(), git2::Error> {
    let mut txn = IndexTxn::begin(dir)?;
    txn.stage_mode(relative, executable)?;
    txn.commit()
}

/// PROTOTYPE: unstage one path by resetting its entry from HEAD's tree (or removing it when HEAD has none).
pub fn native_unstage_manual(dir: &Path, relative: &str) -> Result<(), git2::Error> {
    let mut txn = IndexTxn::begin(dir)?;
    txn.unstage(relative)?;
    txn.commit()
}

/// PROTOTYPE: unstage with libgit2's own `git reset -- <path>` equivalent, on the locked copy.
pub fn native_unstage_reset_default(dir: &Path, relative: &str) -> Result<(), git2::Error> {
    let txn = IndexTxn::begin(dir)?;
    let head = txn.repo.head()?.peel(git2::ObjectType::Commit)?;
    txn.repo.reset_default(Some(&head), [relative])?;
    drop(head);
    txn.commit()
}

fn raw(dir: &Path) -> RawIndex {
    RawIndex::read(&git_dir(dir).join("index")).expect("raw index")
}

/// Everything that must be equal after the same logical operation with Git and with libgit2.
pub fn assert_same_state(pair: &Pair, what: &str) {
    let git_raw = raw(&pair.git);
    let native_raw = raw(&pair.native);
    assert_eq!(git_raw.logical(), native_raw.logical(), "{what}: logical index entries differ");
    assert_eq!(ls_stage(&pair.git), ls_stage(&pair.native), "{what}: git ls-files --stage differs");
    assert_eq!(status(&pair.git), status(&pair.native), "{what}: git status differs");
    assert_eq!(head_id(&pair.git), head_id(&pair.native));
    // The cache-tree must never lie: the tree Git writes from the index equals the tree rebuilt from the entries.
    assert_eq!(index_tree(&pair.native), truth_tree(&pair.native), "{what}: libgit2 left a wrong cache-tree");
    assert_eq!(index_tree(&pair.git), index_tree(&pair.native), "{what}: write-tree differs");
    git_accepts(&pair.native);
    evidence(
        "index-ops",
        format!(
            "{what}: same logical entries and status; version git={} native={}; extensions git={:?} native={:?}; checksum native={:?}",
            git_raw.version, native_raw.version, git_raw.extensions, native_raw.extensions, native_raw.checksum
        ),
    );
    assert_eq!(native_raw.checksum, super::rawindex::Checksum::Valid);
    assert!(!git_dir(&pair.native).join("index.lock").exists(), "{what}: a lock was left behind");
}

#[test]
fn stage_new_file() {
    let sb = Sandbox::new("stage_new");
    let pair = Pair::new(&sb);
    pair.both(|d| write(d, "dir/new.txt", "new content\n"));
    git_ok(&pair.git, &["add", "--", "dir/new.txt"]);
    native_stage(&pair.native, "dir/new.txt").unwrap();
    assert_same_state(&pair, "stage new file");
}

#[test]
fn stage_modified_file() {
    let sb = Sandbox::new("stage_mod");
    let pair = Pair::new(&sb);
    pair.both(|d| write(d, "dir/sub/c.txt", "charlie changed\n"));
    git_ok(&pair.git, &["add", "--", "dir/sub/c.txt"]);
    native_stage(&pair.native, "dir/sub/c.txt").unwrap();
    assert_same_state(&pair, "stage modified file");
}

#[test]
fn stage_deleted_file() {
    let sb = Sandbox::new("stage_del");
    let pair = Pair::new(&sb);
    pair.both(|d| std::fs::remove_file(d.join("d.txt")).unwrap());
    git_ok(&pair.git, &["add", "--", "d.txt"]);
    native_stage_delete(&pair.native, "d.txt").unwrap();
    assert_same_state(&pair, "stage deleted file");
}

#[test]
fn stage_mode_change() {
    let sb = Sandbox::new("stage_mode");
    let pair = Pair::new(&sb);
    git_ok(&pair.git, &["update-index", "--chmod=+x", "run.sh"]);
    native_stage_mode(&pair.native, "run.sh", true).unwrap();
    assert_same_state(&pair, "stage mode change +x");
    // and back
    git_ok(&pair.git, &["update-index", "--chmod=-x", "run.sh"]);
    native_stage_mode(&pair.native, "run.sh", false).unwrap();
    assert_same_state(&pair, "stage mode change -x");
}

/// Stage with Git in both repositories (identical state), then unstage with Git or libgit2.
fn unstage_case(name: &str, prepare: impl Fn(&Path), path: &str, which: &str) {
    let sb = Sandbox::new(name);
    let pair = Pair::new(&sb);
    pair.both(|d| {
        prepare(d);
        git_ok(d, &["add", "--all", "--", path]);
    });
    assert_same_state(&pair, &format!("{name}: staged by Git in both"));
    git_ok(&pair.git, &["reset", "-q", "--", path]);
    match which {
        "manual" => native_unstage_manual(&pair.native, path).unwrap(),
        _ => native_unstage_reset_default(&pair.native, path).unwrap(),
    }
    assert_same_state(&pair, &format!("{name}: unstage ({which})"));
}

#[test]
fn unstage_new_file() {
    for which in ["manual", "reset_default"] {
        unstage_case("unstage_new", |d| write(d, "new.txt", "n\n"), "new.txt", which);
    }
}

#[test]
fn unstage_modified_file() {
    for which in ["manual", "reset_default"] {
        unstage_case("unstage_mod", |d| write(d, "d.txt", "delta2\n"), "d.txt", which);
    }
}

#[test]
fn unstage_deleted_file() {
    for which in ["manual", "reset_default"] {
        unstage_case("unstage_del", |d| std::fs::remove_file(d.join("keep.txt")).unwrap(), "keep.txt", which);
    }
}

#[test]
fn unstage_mode_change() {
    for which in ["manual", "reset_default"] {
        unstage_case(
            "unstage_mode",
            |d| {
                git_ok(d, &["update-index", "--chmod=+x", "run.sh"]);
            },
            "run.sh",
            which,
        );
    }
}

/// Stage a file whose content is changed by line-ending conversion: the blob libgit2 writes must equal Git's.
#[test]
fn stage_applies_the_same_line_ending_filters() {
    let sb = Sandbox::new("stage_eol");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        git_ok(d, &["config", "core.autocrlf", "true"]);
        write(d, "crlf.txt", "one\r\ntwo\r\n");
        write(d, ".gitattributes", "*.bin -text\n*.lf text eol=lf\n");
        write(d, "raw.bin", "a\r\nb\r\n");
        write(d, "forced.lf", "x\r\ny\r\n");
    });
    git_ok(&pair.git, &["add", "--", "crlf.txt", "raw.bin", "forced.lf", ".gitattributes"]);
    for p in ["crlf.txt", "raw.bin", "forced.lf", ".gitattributes"] {
        native_stage(&pair.native, p).unwrap();
    }
    assert_same_state(&pair, "stage with autocrlf and attributes");
}

/// Writes through libgit2 do not hold anything open or leave a lock, and a repeat write of an unchanged index is
/// harmless (Git accepts the file as is).
#[test]
fn rewriting_an_unchanged_index_is_accepted_by_git() {
    let sb = Sandbox::new("rewrite_unchanged");
    let pair = Pair::new(&sb);
    let repo = Repository::open(&pair.native).unwrap();
    let mut index: Index = repo.index().unwrap();
    index.write().unwrap();
    drop(index);
    assert_eq!(ls_stage(&pair.git), ls_stage(&pair.native));
    git_accepts(&pair.native);
    assert!(!git_dir(&pair.native).join("index.lock").exists());
}
