//! Task 7: `checkout_tree` + a checked HEAD update against `git switch`: clean, dirty compatible, dirty conflicting,
//! attributes and filters, symlinks.

use super::index_txn::IndexTxn;
use super::*;
use git2::{Oid, Repository};
use std::path::{Path, PathBuf};

/// GUARD (D8): the vendored libgit2 has no sparse-checkout code, so a checkout would write files outside the
/// cone and a reset would not honour it. Both operations refuse such a repository.
pub fn refuse_sparse_checkout(repo: &Repository) -> Result<(), String> {
    let config = repo.config().map_err(|e| describe(&e))?;
    for key in ["core.sparsecheckout", "core.sparsecheckoutcone"] {
        if config.get_bool(key).unwrap_or(false) {
            return Err(format!("{key} is enabled: libgit2 cannot honour a sparse checkout, nothing was changed"));
        }
    }
    Ok(())
}

/// Removes the temporary configuration file that carries the identity once the operation is over.
pub struct IdentityGuard(PathBuf);

impl Drop for IdentityGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

static IDENTITY_FILES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Git's committer identity: the environment, then `committer.*`, then `user.*`.
pub fn resolve_committer(repo: &Repository) -> Result<(String, String), String> {
    let config = repo.config().map_err(|e| describe(&e))?;
    let pick = |env: &str, key: &str, fallback: &str| {
        std::env::var(env)
            .ok()
            .or_else(|| config.get_string(key).ok())
            .or_else(|| config.get_string(fallback).ok())
            .ok_or_else(|| format!("identity unknown: neither {env}, {key} nor {fallback} is set"))
    };
    Ok((
        pick("GIT_COMMITTER_NAME", "committer.name", "user.name")?,
        pick("GIT_COMMITTER_EMAIL", "committer.email", "user.email")?,
    ))
}

/// The identity of every reflog entry this layer writes. git2 0.20 has no `Repository::set_ident` (libgit2's
/// `git_repository_set_ident` is not bound), and libgit2 takes `user.name`/`user.email` itself for a reflog entry
/// (or "unknown"). The app resolves the identity with Git's precedence and hands it over as an in-memory
/// application-level configuration file on this handle's configuration; the handle is not shared, nothing in the
/// repository's own configuration is written, and the file is removed with the guard.
pub fn use_committer_identity(repo: &Repository) -> Result<IdentityGuard, String> {
    let (name, email) = resolve_committer(repo)?;
    let n = IDENTITY_FILES.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let path = std::env::temp_dir().join(format!("simplegit-nogit-identity-{}-{n}.cfg", std::process::id()));
    std::fs::write(&path, format!("[user]\n\tname = {name}\n\temail = {email}\n")).map_err(|e| e.to_string())?;
    let guard = IdentityGuard(path.clone());
    let mut config = repo.config().map_err(|e| describe(&e))?;
    config.add_file(&path, git2::ConfigLevel::App, true).map_err(|e| describe(&e))?;
    Ok(guard)
}

/// PROTOTYPE: `git switch <branch>` with libgit2. Everything happens under the owned index lock: a safe checkout of
/// the target tree (updates index and working files, refuses conflicts), the lock becomes the index, then HEAD is
/// moved with an expected-old-value check and Git's reflog message. Refuses a sparse checkout.
pub fn native_switch(dir: &Path, branch: &str) -> Result<(), String> {
    let full = format!("refs/heads/{branch}");
    let txn = IndexTxn::begin(dir).map_err(|e| format!("lock: {}", describe(&e)))?;
    refuse_sparse_checkout(&txn.repo)?;
    let target =
        txn.repo.find_reference(&full).map_err(|e| describe(&e))?.peel_to_commit().map_err(|e| describe(&e))?;
    let head = txn.repo.find_reference("HEAD").map_err(|e| describe(&e))?;
    let old_target = head.symbolic_target().ok().flatten().ok_or("detached HEAD")?.to_string();
    let from = old_target.strip_prefix("refs/heads/").unwrap_or(&old_target).to_string();
    drop(head);
    let mut options = git2::build::CheckoutBuilder::new();
    options.safe();
    txn.repo
        .checkout_tree(target.as_object(), Some(&mut options))
        .map_err(|e| format!("checkout: {}", describe(&e)))?;
    drop(target);
    let repo = Repository::open(dir).map_err(|e| describe(&e))?;
    let _identity = use_committer_identity(&repo)?;
    txn.commit().map_err(|e| format!("index: {}", describe(&e)))?;
    symbolic_matching(&repo, "HEAD", &full, true, &old_target, &format!("checkout: moving from {from} to {branch}"))
        .map_err(|e| format!("head: {}", describe(&e)))
}

/// PROTOTYPE: `git reset --soft|--mixed|--hard <rev>` as checkout plus `reference_matching` (not
/// `Repository::reset`, which takes no reflog message). Writes ORIG_HEAD as Git does.
pub fn native_reset(dir: &Path, rev: &str, kind: git2::ResetType) -> Result<(), String> {
    let mut txn = IndexTxn::begin(dir).map_err(|e| format!("lock: {}", describe(&e)))?;
    refuse_sparse_checkout(&txn.repo)?;
    let target = txn
        .repo
        .revparse_single(rev)
        .and_then(|o| o.peel_to_commit())
        .map_err(|e| format!("revision: {}", describe(&e)))?;
    let head = txn.repo.head().map_err(|e| describe(&e))?;
    let branch = head.name().ok().filter(|n| n.starts_with("refs/heads/")).ok_or("detached HEAD")?.to_string();
    let old = head.target().ok_or("unborn branch")?;
    drop(head);
    match kind {
        git2::ResetType::Hard => {
            let mut options = git2::build::CheckoutBuilder::new();
            options.force();
            txn.repo
                .checkout_tree(target.as_object(), Some(&mut options))
                .map_err(|e| format!("checkout: {}", describe(&e)))?;
        }
        git2::ResetType::Mixed => {
            let tree = target.tree().map_err(|e| describe(&e))?;
            txn.index.read_tree(&tree).map_err(|e| describe(&e))?;
            drop(tree);
            let new = target.id();
            drop(target);
            return finish_reset(dir, Some(txn), &branch, old, new, rev);
        }
        // the index and the working files are not touched; the lock is not needed
        git2::ResetType::Soft => {
            let new = target.id();
            drop(target);
            return finish_reset(dir, None, &branch, old, new, rev);
        }
    }
    let new = target.id();
    drop(target);
    finish_reset(dir, Some(txn), &branch, old, new, rev)
}

fn finish_reset(dir: &Path, txn: Option<IndexTxn>, branch: &str, old: Oid, new: Oid, rev: &str) -> Result<(), String> {
    let repo = Repository::open(dir).map_err(|e| describe(&e))?;
    let _identity = use_committer_identity(&repo)?;
    if let Some(txn) = txn {
        txn.commit().map_err(|e| format!("index: {}", describe(&e)))?;
    }
    repo.reference("ORIG_HEAD", old, true, "").map_err(|e| describe(&e))?;
    matching(&repo, branch, new, true, old, &format!("reset: moving to {rev}")).map_err(|e| describe(&e))
}

/// Everything a refused switch must leave alone.
#[derive(PartialEq, Debug)]
struct State {
    head: String,
    refs: Vec<String>,
    index: Vec<u8>,
    files: Vec<(String, Vec<u8>)>,
    dirs: Vec<String>,
}

fn state(dir: &Path) -> State {
    crate::common::cache_tree::assert_right(dir);
    fn walk(base: &Path, at: &Path, files: &mut Vec<(String, Vec<u8>)>, dirs: &mut Vec<String>) {
        for entry in std::fs::read_dir(at).unwrap().flatten() {
            let path = entry.path();
            if path.file_name().is_some_and(|n| n == ".git") {
                continue;
            }
            let name = path.strip_prefix(base).unwrap().display().to_string().replace('\\', "/");
            if path.is_dir() {
                dirs.push(name);
                walk(base, &path, files, dirs);
            } else {
                files.push((name, std::fs::read(&path).unwrap()));
            }
        }
    }
    let (mut files, mut dirs) = (Vec::new(), Vec::new());
    walk(dir, dir, &mut files, &mut dirs);
    files.sort();
    dirs.sort();
    State {
        head: git_ok(dir, &["symbolic-ref", "-q", "HEAD"]).trim().to_string(),
        refs: git_ok(dir, &["for-each-ref", "--format=%(refname) %(objectname)"]).lines().map(str::to_string).collect(),
        index: std::fs::read(git_dir(dir).join("index")).unwrap(),
        files,
        dirs,
    }
}

fn assert_same_result(what: &str, pair: &Pair) {
    let (g, n) = (state(&pair.git), state(&pair.native));
    assert_eq!(g.head, n.head, "{what}: HEAD");
    assert_eq!(g.refs, n.refs, "{what}: refs");
    assert_eq!(g.dirs, n.dirs, "{what}: directories (empty ones left behind?)");
    assert_eq!(g.files, n.files, "{what}: working files");
    assert_eq!(ls_stage(&pair.git), ls_stage(&pair.native), "{what}: index entries");
    let debug = |d: &Path| {
        let stamp = |p: std::path::PathBuf| {
            let m = std::fs::metadata(&p).unwrap();
            // (not every file system knows the creation time)
            let secs = |t: std::io::Result<std::time::SystemTime>| match t {
                Ok(t) => {
                    let d = t.duration_since(std::time::UNIX_EPOCH).unwrap();
                    format!("{}:{:09}", d.as_secs(), d.subsec_nanos())
                }
                Err(error) => error.to_string(),
            };
            format!(
                "{}: mtime {} created {}",
                p.file_name().unwrap().to_string_lossy(),
                secs(m.modified()),
                secs(m.created())
            )
        };
        format!(
            "{}\nfile stat: {} | {}",
            git_ok(d, &["ls-files", "--debug", "--", "d.txt", "keep.txt"]),
            stamp(d.join("d.txt")),
            stamp(git_dir(d).join("index"))
        )
    };
    assert_eq!(
        status(&pair.git),
        status(&pair.native),
        "{what}: status\n git index stat data:\n{}\n native index stat data:\n{}",
        debug(&pair.git),
        debug(&pair.native)
    );
    git_accepts(&pair.native);
    evidence(
        "checkout",
        format!("{what}: HEAD, refs, index entries, working files, directories and status identical to git switch"),
    );
}

fn switch_pair(pair: &Pair, branch: &str) -> (crate::native_write::Out, Result<(), String>) {
    let git = git_try(&pair.git, &["switch", "-q", branch]);
    let native = native_switch(&pair.native, branch);
    (git, native)
}

#[test]
fn clean_switch_matches_git() {
    let sb = Sandbox::new("co_clean");
    let pair = Pair::new(&sb);
    // a directory that exists only on main: Git removes it when it empties
    pair.both(|d| {
        write(d, "only/deep/f.txt", "f\n");
        git_dated_ok(d, T0 + 250, &["add", "-A"]);
        git_dated_ok(d, T0 + 250, &["commit", "-q", "-m", "only dir"]);
    });
    let (git, native) = switch_pair(&pair, "other");
    assert!(git.ok(), "{}", git.text());
    native.expect("native switch");
    assert_same_result("clean switch main -> other", &pair);
    let (git, native) = switch_pair(&pair, "main");
    assert!(git.ok());
    native.expect("native switch back");
    assert_same_result("clean switch other -> main", &pair);
}

#[test]
fn dirty_but_compatible_switch_matches_git() {
    let sb = Sandbox::new("co_dirty_ok");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        write(d, "d.txt", "delta locally modified\n"); // unchanged between branches: carried over
        write(d, "n.txt", "staged new\n");
        git_ok(d, &["add", "n.txt"]);
        write(d, "u.txt", "untracked\n");
        write(d, "dir/b.txt", "bravo staged edit\n");
        git_ok(d, &["add", "dir/b.txt"]);
        write(d, "dir/b.txt", "bravo staged edit, then unstaged more\n");
    });
    let (git, native) = switch_pair(&pair, "other");
    assert!(git.ok(), "git must accept compatible changes: {}", git.text());
    native.expect("libgit2 must accept compatible changes too");
    assert_same_result("dirty compatible switch", &pair);
    assert_eq!(read(&pair.native, "d.txt"), b"delta locally modified\n");
    assert_eq!(read(&pair.native, "u.txt"), b"untracked\n");
}

#[test]
fn dirty_conflicting_switch_is_refused_without_changes() {
    for (name, prepare) in [
        (
            "unstaged edit of a file that differs",
            Box::new(|d: &Path| write(d, "a.txt", "locally edited\n")) as Box<dyn Fn(&Path)>,
        ),
        (
            "staged edit of a file that differs",
            Box::new(|d: &Path| {
                write(d, "a.txt", "staged edit\n");
                git_ok(d, &["add", "a.txt"]);
            }) as Box<dyn Fn(&Path)>,
        ),
    ] {
        let sb = Sandbox::new("co_conflict");
        let pair = Pair::new(&sb);
        pair.both(|d| prepare(d));
        let before = (state(&pair.git), state(&pair.native));
        let (git, native) = switch_pair(&pair, "other");
        evidence(
            "checkout",
            format!("conflicting switch ({name}): git -> {}; libgit2 -> {:?}", git.text().replace('\n', " | "), native),
        );
        assert!(!git.ok(), "{name}: git must refuse");
        let error = native.expect_err("libgit2 must refuse");
        assert!(error.contains("Conflict") || error.contains("conflict"), "{name}: {error}");
        assert_eq!(state(&pair.git), before.0, "{name}: git changed something");
        assert_eq!(state(&pair.native), before.1, "{name}: libgit2 changed something although it refused");
        assert!(lock_files(&pair.native).is_empty());
    }
}

/// A file deleted in the working tree (not staged) that the target branch changes: whatever Git does (it carries
/// the deletion or restores the file), libgit2 must do the same.
#[test]
fn deleted_file_that_the_target_changes_matches_git() {
    let sb = Sandbox::new("co_deleted");
    let pair = Pair::new(&sb);
    pair.both(|d| std::fs::remove_file(d.join("a.txt")).unwrap());
    let native_before = state(&pair.native);
    let main_before = head_id(&pair.native);
    let (git, native) = switch_pair(&pair, "other");
    evidence(
        "checkout",
        format!(
            "deleted a.txt, target changes it: git -> {}; libgit2 -> {:?}",
            git.text().replace('\n', " | "),
            native
        ),
    );
    if git.ok()
        && let Err(error) = &native
    {
        // KNOWN DIFFERENCE, on the safe side: Git carries the deletion over, libgit2's safe checkout calls it a
        // conflict and refuses. It must refuse without changing anything.
        assert!(error.contains("onflict"), "{error}");
        assert_eq!(state(&pair.native), native_before, "the refused switch changed something");
        assert_eq!(head_id(&pair.native), main_before, "HEAD moved although the switch was refused");
        assert!(lock_files(&pair.native).is_empty());
    } else {
        assert_eq!(git.ok(), native.is_ok(), "git ok={} libgit2 {:?}", git.ok(), native);
        if git.ok() {
            assert_same_result("deleted file that the target changes", &pair);
        }
    }
}

#[test]
fn untracked_file_in_the_way_is_refused_like_git() {
    for (name, content) in [("different content", "my own x\n"), ("identical content", "xray\n")] {
        let sb = Sandbox::new("co_untracked");
        let pair = Pair::new(&sb);
        pair.both(|d| write(d, "x.txt", content));
        let before = (state(&pair.git), state(&pair.native));
        let (git, native) = switch_pair(&pair, "other");
        evidence(
            "checkout",
            format!(
                "untracked x.txt in the way ({name}): git -> {}; libgit2 -> {:?}",
                git.text().replace('\n', " | "),
                native
            ),
        );
        assert_eq!(git.ok(), native.is_ok(), "{name}: git ok={} libgit2 {:?}", git.ok(), native);
        if !git.ok() {
            assert_eq!(state(&pair.git), before.0);
            assert_eq!(state(&pair.native), before.1, "{name}: libgit2 changed something although it refused");
        } else {
            assert_same_result(&format!("untracked in the way, {name}"), &pair);
        }
    }
}

fn attr_setup<'a>(attributes_on: &'a str, content: &'a str) -> impl Fn(&Path) + 'a {
    move |d: &Path| {
        git_dated_ok(d, T0 + 260, &["checkout", "-q", attributes_on]);
        write(d, ".gitattributes", content);
        git_dated_ok(d, T0 + 260, &["add", ".gitattributes"]);
        git_dated_ok(d, T0 + 260, &["commit", "-q", "-m", "attributes"]);
        git_dated_ok(d, T0 + 261, &["checkout", "-q", "main"]);
    }
}

/// `text` and `eol` attributes arrive with the target branch: the files libgit2 writes must have Git's bytes.
#[test]
fn eol_attributes_of_the_target_branch_are_applied() {
    for (name, attributes, autocrlf) in [
        ("*.txt text eol=crlf on the target", "*.txt text eol=crlf\n", false),
        ("*.txt text eol=lf on the target", "*.txt text eol=lf\n", true),
        ("* text=auto with autocrlf", "* text=auto\n", true),
        ("binary attribute", "*.txt -text\n", true),
    ] {
        let sb = Sandbox::new("co_eol");
        let pair = Pair::new(&sb);
        pair.both(|d| {
            attr_setup("other", attributes)(d);
            git_ok(d, &["config", "core.autocrlf", if autocrlf { "true" } else { "false" }]);
        });
        let (git, native) = switch_pair(&pair, "other");
        assert!(git.ok(), "{name}: {}", git.text());
        native.clone().unwrap_or_else(|e| panic!("{name}: {e}"));
        let (g, n) = (read(&pair.git, "a.txt"), read(&pair.native, "a.txt"));
        evidence(
            "checkout",
            format!(
                "{name}: a.txt bytes git {g:?} libgit2 {n:?}; x.txt git {:?} libgit2 {:?}",
                read(&pair.git, "x.txt"),
                read(&pair.native, "x.txt")
            ),
        );
        assert_same_result(&format!("switch with attributes: {name}"), &pair);
    }
}

/// The attributes of the branch being left matter too (a file written back after the switch). The working files carry
/// CRLF that the target branch's attributes no longer explain, so `git status` calls them clean only while their stat
/// data is trusted. Git's switch refreshes the index first, with the attributes of the branch being left: an entry as new
/// as the index it read ("racily clean", in whole seconds) is read there, found clean, and written as it is. So the files
/// stay clean on both sides of that second, and the switch must not compare them again by the new branch's attributes.
/// The time of the index is set for each case: the clock would pick one of the two.
#[test]
fn eol_attributes_of_the_branch_being_left_are_handled() {
    for racy in [true, false] {
        let sb = Sandbox::new("co_eol_leave");
        let pair = Pair::new(&sb);
        // the app's own switch beside the prototype of this file
        let product = Pair { git: pair.git.clone(), native: recipe(&sb, "product-side") };
        for d in [&pair.git, &pair.native, &product.native] {
            git_ok(d, &["config", "core.autocrlf", "false"]);
            attr_setup("main", "*.txt text eol=crlf\n")(d);
            // on main with the attribute: refresh the working files to CRLF
            git_ok(d, &["rm", "-q", "--cached", "-r", "."]);
            git_ok(d, &["reset", "-q", "--hard"]);
            let written = std::fs::metadata(d.join("a.txt")).unwrap().modified().unwrap();
            let second = std::time::Duration::from_secs(1);
            let read_at = if racy { written - second } else { written + 5 * second };
            let index = std::fs::File::options().write(true).open(git_dir(d).join("index")).unwrap();
            index.set_modified(read_at).unwrap();
        }
        assert!(read(&pair.git, "a.txt").windows(2).any(|w| w == b"\r\n"), "fixture: Git should have written CRLF");
        assert_eq!(read(&pair.git, "a.txt"), read(&pair.native, "a.txt"));
        // The index the switch writes must be newer than the files, or the status after it reads them whatever the
        // entries say.
        std::thread::sleep(std::time::Duration::from_millis(2100));
        let (git, native) = switch_pair(&pair, "other");
        assert!(git.ok(), "{}", git.text());
        native.expect("native switch away from a branch with eol attributes");
        let engine = common::native([]);
        let location = engine.open(&product.native).unwrap();
        sgd_core::native_write::switch_branch(&engine, &location, "other", &sgd_core::Cancel::new()).unwrap();
        assert_eq!(status(&pair.git), "", "Git's own switch leaves the files clean (racy: {racy})");
        let when = if racy { "files as new as the index" } else { "files older than the index" };
        assert_same_result(&format!("the app's switch away from eol=crlf, {when}"), &product);
        // (the prototype has no refresh before its checkout: where the entries are racy it is only recorded)
        if racy {
            evidence("checkout", format!("prototype switch, {when}: status {:?}", status(&pair.native)));
        } else {
            assert_same_result(&format!("switch away from eol=crlf, {when}"), &pair);
        }
    }
}

/// The files a switch writes with CRLF hold other bytes than their blobs, and they are newer than the index the switch
/// read, so a comparison by raw bytes when the index is written would take each of them for changed (size 0, and
/// `git diff-files` lists it). Git marks what it checks out as up to date.
#[test]
fn the_files_a_switch_writes_with_crlf_keep_their_size_in_the_index() {
    let sb = Sandbox::new("co_eol_written");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        git_ok(d, &["config", "core.autocrlf", "false"]);
        attr_setup("other", "*.txt text eol=crlf\n")(d);
        // the entries that stay are racy too
        let index = std::fs::File::options().write(true).open(git_dir(d).join("index")).unwrap();
        index.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(5)).unwrap();
    });
    let git = git_try(&pair.git, &["switch", "-q", "other"]);
    assert!(git.ok(), "{}", git.text());
    let engine = common::native([]);
    let location = engine.open(&pair.native).unwrap();
    sgd_core::native_write::switch_branch(&engine, &location, "other", &sgd_core::Cancel::new()).unwrap();
    assert!(read(&pair.native, "x.txt").ends_with(b"\r\n"), "fixture: the switch writes CRLF");
    assert_same_result("the app's switch to eol=crlf", &pair);
    let sizes = |d: &Path| -> Vec<(String, u32)> {
        let index = Repository::open(d).unwrap().index().unwrap();
        index.iter().map(|entry| (String::from_utf8_lossy(&entry.path).into_owned(), entry.file_size)).collect()
    };
    assert_eq!(sizes(&pair.git), sizes(&pair.native), "the sizes in the index");
    assert_eq!(git_ok(&pair.native, &["diff-files", "--name-only"]), "", "nothing was changed");
}

/// A clean/smudge filter driver: libgit2 cannot run it. The working file differs from Git's, so the app has to refuse
/// (or fall back to nothing) when a `filter=` attribute applies. LFS is the common case; `git lfs` is only recorded.
#[test]
fn filter_drivers_are_not_run_by_libgit2() {
    let sb = Sandbox::new("co_filter");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        git_ok(d, &["config", "filter.demo.smudge", "sed 's/^/>> /'"]);
        git_ok(d, &["config", "filter.demo.clean", "sed 's/^>> //'"]);
        git_dated_ok(d, T0 + 260, &["checkout", "-q", "other"]);
        write(d, ".gitattributes", "x.txt filter=demo\n");
        git_dated_ok(d, T0 + 260, &["add", ".gitattributes"]);
        git_dated_ok(d, T0 + 260, &["commit", "-q", "-m", "attributes"]);
        git_dated_ok(d, T0 + 261, &["checkout", "-q", "main"]);
    });
    let (git, native) = switch_pair(&pair, "other");
    assert!(git.ok(), "{}", git.text());
    native.expect("libgit2 switches without error");
    let (g, n) = (read(&pair.git, "x.txt"), read(&pair.native, "x.txt"));
    evidence("checkout", format!("filter=demo smudge: git wrote {g:?}; libgit2 wrote {n:?}"));
    assert_ne!(g, n, "libgit2 unexpectedly ran the filter");
    assert_eq!(g, b">> xray\n");

    // The guard: libgit2 reports the attribute, so the app can refuse before writing.
    let repo = Repository::open(&pair.native).unwrap();
    let value = repo.get_attr(Path::new("x.txt"), "filter", git2::AttrCheckFlags::FILE_THEN_INDEX).unwrap();
    assert_eq!(value, Some("demo"));
    assert_eq!(repo.get_attr(Path::new("a.txt"), "filter", git2::AttrCheckFlags::FILE_THEN_INDEX).unwrap(), None);

    // Staging goes the other way: Git runs the clean filter, libgit2 does not.
    write(&pair.git, "x.txt", ">> xray changed\n");
    write(&pair.native, "x.txt", ">> xray changed\n");
    git_ok(&pair.git, &["add", "x.txt"]);
    super::index_ops::native_stage(&pair.native, "x.txt").unwrap();
    let (gb, nb) =
        (git_ok(&pair.git, &["ls-files", "--stage", "x.txt"]), git_ok(&pair.native, &["ls-files", "--stage", "x.txt"]));
    evidence("checkout", format!("filter=demo clean on stage: git {gb:?} libgit2 {nb:?}"));
    assert_ne!(gb, nb, "libgit2 unexpectedly ran the clean filter");

    let lfs = git_try(&pair.git, &["lfs", "version"]);
    evidence(
        "checkout",
        format!("git-lfs available to this test: {} ({})", lfs.ok(), lfs.text().lines().next().unwrap_or("")),
    );
}

/// The LFS attribute line itself is detectable without git-lfs installed.
#[test]
fn lfs_attributes_are_detectable() {
    let sb = Sandbox::new("co_lfs_attr");
    let pair = Pair::new(&sb);
    write(&pair.native, ".gitattributes", "*.bin filter=lfs diff=lfs merge=lfs -text\n");
    let repo = Repository::open(&pair.native).unwrap();
    let flags = git2::AttrCheckFlags::FILE_THEN_INDEX;
    assert_eq!(repo.get_attr(Path::new("big.bin"), "filter", flags).unwrap(), Some("lfs"));
}

// -------------------------------------------------------------- symlinks

/// `git hash-object -w --stdin` for exact bytes.
fn hash_blob(d: &Path, bytes: &[u8]) -> String {
    let mut child = crate::common::command();
    child
        .current_dir(d)
        .args(["hash-object", "-w", "--stdin"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        child.creation_flags(0x0800_0000);
    }
    let mut child = child.spawn().unwrap();
    std::io::Write::write_all(&mut child.stdin.take().unwrap(), bytes).unwrap();
    String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap().trim().to_string()
}

/// A symlink in the tree with `core.symlinks=false` (what Git for Windows uses when it cannot create links): both
/// write a plain file holding the link target.
#[test]
fn symlink_entries_with_symlinks_disabled() {
    let sb = Sandbox::new("co_symlink_off");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        git_dated_ok(d, T0 + 260, &["checkout", "-q", "other"]);
        let blob = hash_blob(d, b"a.txt");
        git_ok(d, &["update-index", "--add", "--cacheinfo", &format!("120000,{blob},link")]);
        git_dated_ok(d, T0 + 260, &["commit", "-q", "-m", "a symlink"]);
        git_dated_ok(d, T0 + 261, &["checkout", "-q", "main"]);
        git_ok(d, &["config", "core.symlinks", "false"]);
    });
    let (git, native) = switch_pair(&pair, "other");
    assert!(git.ok(), "{}", git.text());
    native.expect("libgit2 switch");
    evidence(
        "checkout",
        format!(
            "symlink with core.symlinks=false: git wrote {:?}, libgit2 wrote {:?}",
            read(&pair.git, "link"),
            read(&pair.native, "link")
        ),
    );
    assert_same_result("symlink entry, core.symlinks=false", &pair);
    assert_eq!(read(&pair.native, "link"), b"a.txt");
    // and the entry keeps its mode through an unrelated stage
    write(&pair.git, "z.txt", "z\n");
    write(&pair.native, "z.txt", "z\n");
    git_ok(&pair.git, &["add", "z.txt"]);
    super::index_ops::native_stage(&pair.native, "z.txt").unwrap();
    assert_eq!(ls_stage(&pair.git), ls_stage(&pair.native));
    assert!(ls_stage(&pair.native).iter().any(|l| l.starts_with("120000 ")), "the symlink entry lost its mode");
}

/// Real symbolic links need a privilege on Windows (or developer mode). Tested only where the machine allows it;
/// otherwise the case is reported as a GAP, never as a pass.
#[test]
fn symlink_entries_with_symlinks_enabled() {
    let sb = Sandbox::new("co_symlink_on");
    let probe = sb.path(&["probe-target.txt"]);
    std::fs::write(&probe, "t").unwrap();
    let can = {
        #[cfg(windows)]
        {
            std::os::windows::fs::symlink_file(&probe, sb.path(&["probe-link"])).is_ok()
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&probe, sb.path(&["probe-link"])).is_ok()
        }
    };
    if !can {
        evidence(
            "checkout",
            "GAP symlinks enabled: this account cannot create symbolic links (needs developer mode or a privilege); not tested, not a pass",
        );
        return;
    }
    let pair = Pair::new(&sb);
    pair.both(|d| {
        git_ok(d, &["config", "core.symlinks", "true"]);
        git_dated_ok(d, T0 + 260, &["checkout", "-q", "other"]);
        let blob = hash_blob(d, b"a.txt");
        git_ok(d, &["update-index", "--add", "--cacheinfo", &format!("120000,{blob},link")]);
        git_dated_ok(d, T0 + 260, &["commit", "-q", "-m", "a symlink"]);
        git_dated_ok(d, T0 + 261, &["checkout", "-q", "main"]);
    });
    let (git, native) = switch_pair(&pair, "other");
    assert!(git.ok(), "{}", git.text());
    native.expect("libgit2 switch");
    let is_link =
        |d: &Path| std::fs::symlink_metadata(d.join("link")).map(|m| m.file_type().is_symlink()).unwrap_or(false);
    evidence(
        "checkout",
        format!(
            "symlink with core.symlinks=true: git made a link {}; libgit2 made a link {}",
            is_link(&pair.git),
            is_link(&pair.native)
        ),
    );
    assert_eq!(is_link(&pair.git), is_link(&pair.native));
    assert_eq!(status(&pair.git), status(&pair.native));
}

#[test]
fn detached_switch_matches_git() {
    let sb = Sandbox::new("co_detach");
    let pair = Pair::new(&sb);
    git_ok(&pair.git, &["switch", "-q", "--detach", "other"]);
    let repo = Repository::open(&pair.native).unwrap();
    let target = repo.find_reference("refs/heads/other").unwrap().peel_to_commit().unwrap();
    let mut options = git2::build::CheckoutBuilder::new();
    options.safe();
    repo.checkout_tree(target.as_object(), Some(&mut options)).unwrap();
    repo.set_head_detached(target.id()).unwrap();
    assert_eq!(head_id(&pair.git), head_id(&pair.native));
    assert_eq!(status(&pair.git), status(&pair.native));
    assert_eq!(ls_stage(&pair.git), ls_stage(&pair.native));
    let _: Oid = target.id();
}

// ------------------------------------------------------ the owned lock and sparse checkouts

/// While somebody else holds `index.lock`, a switch does nothing at all (not even the checkout of files): the lock
/// is taken first.
#[test]
fn a_switch_waits_for_nobody_and_changes_nothing_while_the_index_is_locked() {
    let sb = Sandbox::new("co_locked");
    let pair = Pair::new(&sb);
    let before = state(&pair.native);
    let lock = take_lock(&git_dir(&pair.native).join("index"));
    let error = native_switch(&pair.native, "other").expect_err("locked");
    assert!(error.contains("lock"), "{error}");
    std::fs::remove_file(lock).unwrap();
    assert_eq!(state(&pair.native), before, "files, index or HEAD changed although the index was locked");
    // and Git is kept out while the switch runs: the lock is held from before the checkout to its end, so a Git
    // writer started at any point fails with index.lock (covered by the kill tests, which stop inside the window)
    native_switch(&pair.native, "other").expect("works once the lock is gone");
}

fn sparse_fixture(d: &Path) {
    write(d, "third/f.txt", "f\n");
    write(d, "fourth/g.txt", "g\n");
    git_dated_ok(d, T0 + 300, &["add", "-A"]);
    git_dated_ok(d, T0 + 300, &["commit", "-q", "-m", "two folders"]);
    git_dated_ok(d, T0 + 310, &["checkout", "-q", "-b", "wide"]);
    write(d, "fourth/h.txt", "h\n");
    git_dated_ok(d, T0 + 310, &["add", "-A"]);
    git_dated_ok(d, T0 + 310, &["commit", "-q", "-m", "a file outside the cone"]);
    git_dated_ok(d, T0 + 320, &["checkout", "-q", "main"]);
    git_ok(d, &["sparse-checkout", "init", "--cone", "--no-sparse-index"]);
    git_ok(d, &["sparse-checkout", "set", "third"]);
}

/// The vendored libgit2 has no sparse-checkout code: a plain checkout would write files outside the cone. Switch
/// and reset refuse a repository with `core.sparseCheckout` and change nothing.
#[test]
fn sparse_checkout_is_refused_for_switch_and_reset() {
    let sb = Sandbox::new("co_sparse");
    let pair = Pair::new(&sb);
    let control = recipe(&sb, "control");
    for d in [&pair.git, &pair.native, &control] {
        sparse_fixture(d);
    }
    assert!(!pair.git.join("fourth").exists(), "fixture: the cone must leave fourth/ out of the working tree");

    // Git materialises only the cone
    let git = git_try(&pair.git, &["switch", "-q", "wide"]);
    assert!(git.ok(), "{}", git.text());
    assert!(!pair.git.join("fourth/h.txt").exists(), "Git must not write outside the cone");

    // the guard refuses, with nothing changed
    let before = state(&pair.native);
    let error = native_switch(&pair.native, "wide").expect_err("must refuse a sparse checkout");
    assert!(error.to_lowercase().contains("sparsecheckout"), "{error}");
    let error = native_reset(&pair.native, "HEAD~1", git2::ResetType::Hard).expect_err("must refuse a sparse checkout");
    assert!(error.to_lowercase().contains("sparsecheckout"), "{error}");
    assert_eq!(state(&pair.native), before, "a refused operation changed something");
    assert!(lock_files(&pair.native).is_empty());

    // negative control: without the guard libgit2 does write outside the cone
    let repo = Repository::open(&control).unwrap();
    let target = repo.find_reference("refs/heads/wide").unwrap().peel_to_commit().unwrap();
    let mut options = git2::build::CheckoutBuilder::new();
    options.safe();
    repo.checkout_tree(target.as_object(), Some(&mut options)).unwrap();
    let wrote = control.join("fourth/h.txt").exists();
    evidence("checkout", format!("sparse checkout without the guard: libgit2 wrote a file outside the cone: {wrote}"));
    assert!(wrote, "libgit2 now honours the cone by itself: the guard becomes optional, re-evaluate");
}
