//! Task 1, second half: every index feature Git can write, what libgit2 does with it on read and on write, and
//! whether Git accepts the result.
//!
//! Each test creates the feature with Git configuration in both fixtures, stages one new file (Git in one
//! repository, libgit2 in the other), and records: refused / kept / dropped, and what Git says afterwards.

use super::index_ops::{native_stage, native_stage_mode};
use super::rawindex::{Checksum, RawIndex};
use super::*;
use git2::Repository;
use std::path::Path;

fn raw(dir: &Path) -> RawIndex {
    RawIndex::read(&git_dir(dir).join("index")).expect("raw index")
}

/// A snapshot of every file in `.git` that an unsuccessful write must not change: the index (bytes) and the lock
/// state.
fn index_bytes(dir: &Path) -> Vec<u8> {
    std::fs::read(git_dir(dir).join("index")).unwrap()
}

/// PROTOTYPE: stage one file and say at which step libgit2 stopped, if it did.
fn native_try_stage(dir: &Path, relative: &str) -> Result<(), String> {
    let repo = Repository::open(dir).map_err(|e| format!("open: {}", describe(&e)))?;
    let mut index = repo.index().map_err(|e| format!("read index: {}", describe(&e)))?;
    index.add_path(Path::new(relative)).map_err(|e| format!("add_path: {}", describe(&e)))?;
    index.write().map_err(|e| format!("write: {}", describe(&e)))
}

struct Run {
    before_git: RawIndex,
    after_git: RawIndex,
    native: Result<(), String>,
    after_native: RawIndex,
    pair: Pair,
    _sandbox: Sandbox,
}

/// Builds the pair, applies `setup` to both, checks the feature is really in Git's index (`expect`), stages
/// `new.txt` with Git and with libgit2.
fn run_feature(name: &str, setup: impl Fn(&Path), expect: &[&str]) -> Run {
    let sandbox = Sandbox::new(name);
    let pair = Pair::new(&sandbox);
    pair.both(|d| setup(d));
    let before_git = raw(&pair.git);
    for signature in expect {
        assert!(
            before_git.has_extension(signature),
            "{name}: the fixture could not create the {signature} extension (has {:?}); this is a GAP, not a pass",
            before_git.extensions
        );
    }
    pair.both(|d| write(d, "new.txt", "new\n"));
    let bytes_before = index_bytes(&pair.native);
    git_ok(&pair.git, &["add", "--", "new.txt"]);
    let native = native_try_stage(&pair.native, "new.txt");
    if native.is_err() {
        assert_eq!(bytes_before, index_bytes(&pair.native), "{name}: a refused write changed the index");
        assert!(!git_dir(&pair.native).join("index.lock").exists(), "{name}: a refused write left index.lock");
    }
    let after_git = raw(&pair.git);
    let after_native = raw(&pair.native);
    Run { before_git, after_git, native, after_native, pair, _sandbox: sandbox }
}

impl Run {
    fn report(&self, feature: &str) -> String {
        let outcome = match &self.native {
            Ok(()) => "libgit2 wrote".to_string(),
            Err(e) => format!("libgit2 REFUSED ({e})"),
        };
        let line = format!(
            "{feature}: before {:?} v{}; {outcome}; extensions after: git={:?} libgit2={:?}; version libgit2=v{}; checksum libgit2={:?}",
            self.before_git.extensions,
            self.before_git.version,
            self.after_git.extensions,
            self.after_native.extensions,
            self.after_native.version,
            self.after_native.checksum
        );
        evidence("index-feature", &line);
        line
    }

    /// libgit2 wrote: its logical entries must equal Git's, Git must accept the result, and the cache-tree must
    /// not lie.
    fn assert_same_as_git(&self, what: &str) {
        self.native.as_ref().unwrap_or_else(|e| panic!("{what}: libgit2 refused: {e}"));
        assert_eq!(self.after_git.logical(), self.after_native.logical(), "{what}: logical entries differ");
        assert_eq!(status(&self.pair.git), status(&self.pair.native), "{what}: status differs");
        // Git's write-tree leaves intent-to-add entries out; the scratch-index rebuild would not: compare with Git then.
        let has_ita = self.after_native.entries.iter().any(|e| e.intent_to_add);
        let expected = if has_ita { index_tree(&self.pair.git) } else { truth_tree(&self.pair.native) };
        assert_eq!(index_tree(&self.pair.native), expected, "{what}: cache-tree lies");
        git_accepts(&self.pair.native);
    }
}

// ---------------------------------------------------------------- versions

fn version_case(version: u32, make_extended: bool) {
    let name = format!("index_v{version}{}", if make_extended { "x" } else { "" });
    let run = run_feature(
        &name,
        |d| {
            git_ok(d, &["update-index", "--index-version", &version.to_string()]);
            if make_extended {
                // An extended flag forces version 3 on disk (version 2 cannot hold it).
                git_ok(d, &["update-index", "--skip-worktree", "keep.txt"]);
            }
        },
        &[],
    );
    assert_eq!(run.before_git.version, version, "{name}: the fixture is not at version {version}");
    run.assert_same_as_git(&name);
    // Rule: libgit2 keeps the version it read (and raises 2 to 3 only for extended flags); Git reads all of them.
    run.report(&name);
    assert_eq!(run.after_native.version, version, "{name}: libgit2 changed the index version");
}

#[test]
fn index_version_2() {
    version_case(2, false);
}

#[test]
fn index_version_3_with_extended_flags() {
    version_case(3, true);
}

#[test]
fn index_version_4_path_compression() {
    version_case(4, false);
}

// ------------------------------------------------------------------- flags

/// assume-unchanged, skip-worktree and intent-to-add survive a write of another file, and restaging the flagged
/// entries gives what Git gives.
#[test]
fn entry_flags_survive() {
    let run = run_feature(
        "index_flags",
        |d| {
            write(d, "ita.txt", "intent\n");
            git_ok(d, &["update-index", "--assume-unchanged", "d.txt"]);
            git_ok(d, &["update-index", "--skip-worktree", "keep.txt"]);
            git_ok(d, &["add", "--intent-to-add", "ita.txt"]);
        },
        &[],
    );
    let before: Vec<String> = run.before_git.logical();
    assert!(before.iter().any(|l| l.contains("V-- d.txt")), "fixture: assume-unchanged missing: {before:?}");
    assert!(before.iter().any(|l| l.contains("-S- keep.txt")), "fixture: skip-worktree missing");
    assert!(before.iter().any(|l| l.contains("--I ita.txt")), "fixture: intent-to-add missing");
    run.report("flags V/S/I after staging another file");
    run.assert_same_as_git("flags preserved on write of another file");

    // Now restage the flagged entries themselves, Git and libgit2, and compare entry by entry.
    let pair = &run.pair;
    pair.both(|d| write(d, "ita.txt", "intent, now real\n"));
    git_ok(&pair.git, &["add", "--", "ita.txt"]);
    native_stage(&pair.native, "ita.txt").unwrap();
    let (g, n) = (raw(&pair.git).logical(), raw(&pair.native).logical());
    let line = |v: &[String], p: &str| v.iter().find(|l| l.ends_with(p)).cloned().unwrap_or_default();
    evidence(
        "index-feature",
        format!("intent-to-add restaged: git `{}` libgit2 `{}`", line(&g, "ita.txt"), line(&n, "ita.txt")),
    );
    assert_eq!(g, n, "restaging an intent-to-add entry differs");

    pair.both(|d| write(d, "d.txt", "delta changed under assume-unchanged\n"));
    git_ok(&pair.git, &["add", "--", "d.txt"]);
    native_stage(&pair.native, "d.txt").unwrap();
    let (g, n) = (raw(&pair.git).logical(), raw(&pair.native).logical());
    evidence(
        "index-feature",
        format!("assume-unchanged restaged: git `{}` libgit2 `{}`", line(&g, "d.txt"), line(&n, "d.txt")),
    );
    assert_eq!(g, n, "restaging an assume-unchanged entry differs");
    git_accepts(&pair.native);
}

/// Staging a mode change of a skip-worktree entry or a flagged entry keeps the flags (libgit2 `add` of an entry).
#[test]
fn mode_change_keeps_flags() {
    let sb = Sandbox::new("flags_mode");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        git_ok(d, &["update-index", "--assume-unchanged", "run.sh"]);
    });
    git_ok(&pair.git, &["update-index", "--chmod=+x", "run.sh"]);
    native_stage_mode(&pair.native, "run.sh", true).unwrap();
    let (g, n) = (raw(&pair.git).logical(), raw(&pair.native).logical());
    evidence(
        "index-feature",
        format!(
            "chmod on assume-unchanged entry: git {:?} libgit2 {:?}",
            g.iter().find(|l| l.ends_with("run.sh")),
            n.iter().find(|l| l.ends_with("run.sh"))
        ),
    );
    assert_eq!(g, n);
}

// ------------------------------------------------------------------- TREE

/// TREE (cache-tree): kept where valid, invalidated for every changed path, never wrong. A series of operations on
/// one index, checking after each that the tree Git derives from the index equals the tree rebuilt from the entries.
#[test]
fn cache_tree_is_kept_valid_and_invalidated_correctly() {
    let sb = Sandbox::new("cache_tree");
    let pair = Pair::new(&sb);
    let before = raw(&pair.native);
    assert!(before.has_extension("TREE"), "fixture: the commit should have left a cache-tree");
    let repo = Repository::open(&pair.native).unwrap();
    let mut index = repo.index().unwrap();
    let check = |what: &str| {
        assert_eq!(index_tree(&pair.native), truth_tree(&pair.native), "cache-tree lies after {what}");
        evidence("index-feature", format!("TREE after {what}: extensions {:?}", raw(&pair.native).extensions));
    };
    write(&pair.native, "dir/sub/c.txt", "c2\n");
    index.add_path(Path::new("dir/sub/c.txt")).unwrap();
    index.write().unwrap();
    check("modify dir/sub/c.txt");
    write(&pair.native, "dir/sub/deeper/new.txt", "n\n");
    index.add_path(Path::new("dir/sub/deeper/new.txt")).unwrap();
    index.write().unwrap();
    check("add dir/sub/deeper/new.txt");
    std::fs::remove_file(pair.native.join("dir/b.txt")).unwrap();
    index.remove_path(Path::new("dir/b.txt")).unwrap();
    index.write().unwrap();
    check("remove dir/b.txt");
    // remove the last file of a directory: the directory disappears from the tree
    std::fs::remove_file(pair.native.join("dir/sub/deeper/new.txt")).unwrap();
    std::fs::remove_file(pair.native.join("dir/sub/c.txt")).unwrap();
    index.remove_path(Path::new("dir/sub/deeper/new.txt")).unwrap();
    index.remove_path(Path::new("dir/sub/c.txt")).unwrap();
    index.write().unwrap();
    check("remove the last files of dir/sub");
    // directory <-> file replacement
    std::fs::remove_dir_all(pair.native.join("dir")).unwrap();
    write(&pair.native, "dir", "now a file\n");
    index.remove_dir(Path::new("dir"), 0).unwrap();
    index.add_path(Path::new("dir")).unwrap();
    index.write().unwrap();
    check("replace the directory dir by a file");
    // add_frombuffer and a removal by stage-0 entry
    let mut entry = index.get_path(Path::new("keep.txt"), 0).unwrap();
    entry.path = b"buf.txt".to_vec();
    index.add_frombuffer(&entry, b"from a buffer\n").unwrap();
    index.write().unwrap();
    check("add_frombuffer buf.txt");
    git_accepts(&pair.native);
}

// ------------------------------------------------------------------- REUC

#[test]
fn resolve_undo_is_kept() {
    let run = run_feature(
        "index_reuc",
        |d| {
            let merge = git_dated(d, T0 + 300, &["merge", "other", "-m", "merge other"]);
            assert!(!merge.ok(), "fixture: the merge must conflict");
            write(d, "a.txt", "alpha\nresolved\n");
            git_ok(d, &["add", "a.txt"]);
        },
        &["REUC"],
    );
    run.report("REUC");
    run.assert_same_as_git("REUC kept");
    let g = git_ok(&run.pair.git, &["ls-files", "--resolve-undo"]);
    let n = git_ok(&run.pair.native, &["ls-files", "--resolve-undo"]);
    evidence("index-feature", format!("REUC ls-files --resolve-undo: git {:?} libgit2 {:?}", g.trim(), n.trim()));
    assert_eq!(g, n, "libgit2 lost or changed the resolve-undo data");
    assert!(run.after_native.has_extension("REUC"));
    // `git checkout -m -- a.txt` recreates the conflict from REUC: the same in both.
    git_ok(&run.pair.git, &["checkout", "-m", "--", "a.txt"]);
    git_ok(&run.pair.native, &["checkout", "-m", "--", "a.txt"]);
    assert_eq!(git_ok(&run.pair.git, &["ls-files", "-u"]), git_ok(&run.pair.native, &["ls-files", "-u"]));
    assert_eq!(read(&run.pair.git, "a.txt"), read(&run.pair.native, "a.txt"));
}

/// A conflicted index (stages 1 to 3): libgit2 resolves one path the way `git add` does.
#[test]
fn conflict_stages_are_read_and_resolved() {
    let sb = Sandbox::new("index_conflict");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        let merge = git_dated(d, T0 + 300, &["merge", "other", "-m", "merge other"]);
        assert!(!merge.ok());
        write(d, "a.txt", "alpha\nresolved\n");
    });
    assert!(raw(&pair.native).entries.iter().any(|e| e.stage == 3), "fixture: no conflict stages");
    git_ok(&pair.git, &["add", "a.txt"]);
    native_stage(&pair.native, "a.txt").unwrap();
    assert_eq!(raw(&pair.git).logical(), raw(&pair.native).logical());
    assert_eq!(index_tree(&pair.native), truth_tree(&pair.native));
    assert_eq!(index_tree(&pair.git), index_tree(&pair.native));
    git_accepts(&pair.native);
    evidence(
        "index-feature",
        format!(
            "conflict resolved by add_path: extensions git={:?} libgit2={:?}",
            raw(&pair.git).extensions,
            raw(&pair.native).extensions
        ),
    );
}

// ------------------------------------------------------------------- UNTR

fn untracked_cache(d: &Path) {
    git_ok(d, &["config", "core.untrackedCache", "true"]);
    write(d, "untracked/one.txt", "u1\n");
    write(d, "loose.txt", "u2\n");
    git_ok(d, &["update-index", "--untracked-cache", "--force-untracked-cache"]);
    // Two status runs that may write the index (a terminal's default) populate the cache.
    git_try_default_locks(d, &["status", "--porcelain"]);
    git_try_default_locks(d, &["status", "--porcelain"]);
}

#[test]
fn untracked_cache_is_dropped_and_git_rebuilds_it() {
    let run = run_feature("index_untr", untracked_cache, &["UNTR"]);
    run.report("UNTR");
    run.assert_same_as_git("UNTR dropped");
    assert!(!run.after_native.has_extension("UNTR"), "libgit2 unexpectedly kept UNTR");
    // A cache: Git rebuilds it on the next status that may write the index, and results are the same.
    git_try_default_locks(&run.pair.native, &["status", "--porcelain"]);
    git_try_default_locks(&run.pair.native, &["status", "--porcelain"]);
    let rebuilt = raw(&run.pair.native).has_extension("UNTR");
    evidence("index-feature", format!("UNTR dropped by libgit2; rebuilt by the next git status: {rebuilt}"));
    assert!(rebuilt, "Git did not rebuild the untracked cache");
    assert_eq!(status(&run.pair.git), status(&run.pair.native));
}

// ------------------------------------------------------------------- FSMN

/// Stops the built-in daemon of a fixture when the test ends, whether it passed, failed or panicked, and before the
/// fixture's folder is removed (it is declared after the sandbox, so it drops first). A stop that does not finish is
/// killed by its process ID (see [`GIT_TIMEOUT`]) and asked again, a few times.
struct Daemon(Vec<std::path::PathBuf>);
impl Drop for Daemon {
    fn drop(&mut self) {
        for dir in &self.0 {
            for _ in 0..3 {
                let stopped = git_try(dir, &["fsmonitor--daemon", "stop"]);
                let running = git_try(dir, &["fsmonitor--daemon", "status"]);
                if stopped.code != TIMED_OUT && running.code != 0 && running.code != TIMED_OUT {
                    break;
                }
            }
        }
    }
}

/// A Git call of this test that must have finished: a timeout fails the test with Git's name and arguments.
fn finished(out: Out) -> Out {
    assert!(out.code != TIMED_OUT, "{}", out.text());
    out
}

#[test]
fn fsmonitor_extension_is_dropped_and_git_rescans() {
    let sb = Sandbox::new("index_fsmn");
    let pair = Pair::new(&sb);
    let _daemon = Daemon(vec![pair.git.clone(), pair.native.clone()]);
    // The built-in daemon, only where this Git supports it: never a hook that runs Git.
    let probe = git_try(&pair.git, &["fsmonitor--daemon", "status"]);
    let supported = !probe.stderr.contains("not supported")
        && !probe.stderr.contains("not a git command")
        && !probe.stderr.contains("is not a git command");
    if !supported {
        evidence("index-feature", format!("GAP FSMN: this Git has no built-in fsmonitor daemon ({})", probe.text()));
        panic!("GAP: built-in fsmonitor daemon unsupported here; FSMN cannot be tested (not a pass)");
    }
    pair.both(|d| {
        git_ok(d, &["config", "core.fsmonitor", "true"]);
        finished(git_try_default_locks(d, &["status", "--porcelain"]));
        finished(git_try_default_locks(d, &["update-index", "--refresh"]));
    });
    let before = raw(&pair.git);
    assert!(
        before.has_extension("FSMN"),
        "GAP: the built-in daemon did not produce an FSMN extension: {:?}",
        before.extensions
    );
    pair.both(|d| write(d, "new.txt", "new\n"));
    git_ok(&pair.git, &["add", "--", "new.txt"]);
    native_try_stage(&pair.native, "new.txt").unwrap();
    let after = raw(&pair.native);
    evidence("index-feature", format!("FSMN: before {:?}; libgit2 after {:?}", before.extensions, after.extensions));
    assert_eq!(raw(&pair.git).logical(), after.logical());
    assert!(!after.has_extension("FSMN"), "libgit2 unexpectedly kept FSMN");
    // Without the token Git must rescan: a change made after libgit2's write is seen.
    pair.both(|d| write(d, "d.txt", "delta changed after the write\n"));
    assert_eq!(status(&pair.git), status(&pair.native));
    assert!(status(&pair.native).contains(" M d.txt"), "Git did not see a change after libgit2 dropped FSMN");
    finished(git_try_default_locks(&pair.native, &["status", "--porcelain"]));
    evidence(
        "index-feature",
        format!("FSMN re-created by the next git status: {}", raw(&pair.native).has_extension("FSMN")),
    );
    git_accepts(&pair.native);
}

/// `update-index --fsmonitor` writes the extension without any daemon: the same drop is acceptable.
#[test]
fn fsmonitor_extension_without_daemon_is_dropped() {
    let run = run_feature("index_fsmn_plain", |d| git_ok_unit(d, &["update-index", "--fsmonitor"]), &["FSMN"]);
    run.report("FSMN (update-index --fsmonitor)");
    run.assert_same_as_git("FSMN dropped");
    assert!(!run.after_native.has_extension("FSMN"));
}

fn git_ok_unit(d: &Path, args: &[&str]) {
    git_ok(d, args);
}

// ------------------------------------------------------------ EOIE and IEOT

#[test]
fn eoie_and_ieot_are_dropped_harmlessly() {
    let run = run_feature(
        "index_eoie",
        |d| {
            for i in 0..300 {
                write(d, &format!("many/f{i:03}.txt"), &format!("{i}\n"));
            }
            git_ok(d, &["-c", "index.threads=4", "add", "-A"]);
            git_dated_ok(d, T0 + 400, &["-c", "index.threads=4", "commit", "-q", "-m", "many files"]);
            // Rewrite once more with the threaded writer so both extensions are present.
            git_ok(d, &["-c", "index.threads=4", "update-index", "--really-refresh"]);
            write(d, "many/touch.txt", "t\n");
            git_ok(d, &["-c", "index.threads=4", "add", "many/touch.txt"]);
            git_ok(d, &["-c", "index.threads=4", "rm", "-q", "--cached", "many/touch.txt"]);
            std::fs::remove_file(d.join("many/touch.txt")).unwrap();
        },
        &["EOIE", "IEOT"],
    );
    run.report("EOIE+IEOT");
    run.assert_same_as_git("EOIE/IEOT dropped");
    assert!(!run.after_native.has_extension("EOIE") && !run.after_native.has_extension("IEOT"));
}

// ------------------------------------------------------- link (split index)

#[test]
fn split_index_is_refused_without_changes() {
    let run = run_feature(
        "index_link",
        |d| {
            git_ok(d, &["update-index", "--split-index"]);
        },
        &["link"],
    );
    let line = run.report("link (split index)");
    let error = run.native.as_ref().expect_err("libgit2 must refuse a split index, not rewrite it as a full index");
    assert!(error.contains("link"), "the refusal should name the extension: {error}");
    // run_feature already proved: index bytes unchanged and no lock left. Git still works on it.
    git_accepts(&run.pair.native);
    assert!(status(&run.pair.native).contains("new.txt"));
    evidence("index-feature", format!("split index: refused cleanly, index bytes unchanged ({line})"));
}

// --------------------------------------------------------------- sdir

#[test]
fn sparse_index_is_refused_without_changes() {
    let run = run_feature(
        "index_sdir",
        |d| {
            git_ok(d, &["sparse-checkout", "init", "--cone", "--sparse-index"]);
            git_ok(d, &["sparse-checkout", "set", "dir/sub"]);
        },
        &["sdir"],
    );
    run.report("sdir (sparse index)");
    let error = run.native.as_ref().expect_err("libgit2 must refuse a sparse index");
    assert!(
        error.contains("sdir") || error.to_lowercase().contains("mandatory"),
        "refusal should name the extension: {error}"
    );
    git_accepts(&run.pair.native);
}

/// A cone sparse checkout without the sparse index: skip-worktree entries and `extensions.worktreeConfig`.
#[test]
fn cone_sparse_checkout_with_full_index() {
    let sb = Sandbox::new("index_sparse_full");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        write(d, "third/f.txt", "f\n");
        write(d, "fourth/g.txt", "g\n");
        git_dated_ok(d, T0 + 250, &["add", "-A"]);
        git_dated_ok(d, T0 + 250, &["commit", "-q", "-m", "more dirs"]);
        git_ok(d, &["sparse-checkout", "init", "--cone", "--no-sparse-index"]);
        git_ok(d, &["sparse-checkout", "set", "dir/sub"]);
    });
    let before = raw(&pair.git);
    assert!(
        before.logical().iter().any(|l| l.contains("-S- third/f.txt")),
        "fixture: no skip-worktree entries: {:?}",
        before.logical()
    );
    pair.both(|d| write(d, "dir/sub/new.txt", "new\n"));
    git_ok(&pair.git, &["add", "--", "dir/sub/new.txt"]);
    let result = native_try_stage(&pair.native, "dir/sub/new.txt");
    evidence("index-feature", format!("cone sparse checkout, full index: libgit2 {result:?}"));
    if result.is_ok() {
        assert_eq!(raw(&pair.git).logical(), raw(&pair.native).logical(), "skip-worktree flags changed");
        git_accepts(&pair.native);
        assert_eq!(status(&pair.git), status(&pair.native));
    }
    // the config extension sparse-checkout enables (extensions.worktreeConfig) must not stop libgit2 from opening
    let config = git_ok(&pair.native, &["config", "--local", "--list"]);
    evidence(
        "index-feature",
        format!(
            "sparse-checkout config keys: {:?}",
            config.lines().filter(|l| l.starts_with("extensions") || l.starts_with("core.sparse")).collect::<Vec<_>>()
        ),
    );
    result.expect("libgit2 must handle a cone checkout with a full index");
}

// ---------------------------------------------------------------- skipHash

#[test]
fn skip_hash_is_read_and_a_checksum_is_written() {
    let sb = Sandbox::new("index_skiphash");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        git_ok(d, &["config", "index.skipHash", "true"]);
        write(d, "pre.txt", "p\n");
        git_ok(d, &["add", "pre.txt"]);
    });
    assert_eq!(raw(&pair.git).checksum, Checksum::Skipped, "fixture: Git did not skip the hash");
    pair.both(|d| write(d, "new.txt", "new\n"));
    git_ok(&pair.git, &["add", "new.txt"]);
    native_try_stage(&pair.native, "new.txt").unwrap();
    let after = raw(&pair.native);
    evidence(
        "index-feature",
        format!(
            "index.skipHash: git wrote {:?}; libgit2 read it and wrote checksum {:?}",
            raw(&pair.git).checksum,
            after.checksum
        ),
    );
    assert_eq!(raw(&pair.git).logical(), after.logical());
    assert_eq!(after.checksum, Checksum::Valid);
    git_accepts(&pair.native);
}

/// The combination users enable for big repositories: version 4, untracked cache and skipHash.
#[test]
fn feature_many_files_combination() {
    let run = run_feature(
        "index_manyfiles",
        |d| {
            git_ok(d, &["config", "feature.manyFiles", "true"]);
            write(d, "u/one.txt", "u\n");
            git_try_default_locks(d, &["update-index", "--index-version", "4"]);
            git_try_default_locks(d, &["status", "--porcelain"]);
            git_try_default_locks(d, &["status", "--porcelain"]);
            write(d, "pre.txt", "p\n");
            git_ok(d, &["add", "pre.txt"]);
        },
        &[],
    );
    run.report("feature.manyFiles");
    run.assert_same_as_git("feature.manyFiles");
    assert_eq!(run.after_native.version, 4);
}

/// A repository without an index at all (fresh `git init`): libgit2 creates the first one.
#[test]
fn first_index_of_an_empty_repository() {
    let sb = Sandbox::new("index_first");
    let git = sb.init("g");
    let native = sb.init("n");
    for d in [&git, &native] {
        write(d, "a.txt", "a\n");
    }
    git_ok(&git, &["add", "a.txt"]);
    native_stage(&native, "a.txt").unwrap();
    assert_eq!(raw(&git).logical(), raw(&native).logical());
    git_accepts(&native);
    evidence("index-feature", format!("first index: git v{} libgit2 v{}", raw(&git).version, raw(&native).version));
}
