//! The owned index lock (`IndexTxn`) against Git: the settings an index opened from `index.lock` does not get
//! (file mode, symlinks, ignore case), a missing index file, the modification time of the copy, handles, and the
//! retried final rename. Each of the first group has a negative control that runs the same operation *without* the
//! emulation and must differ from Git, so the tests fail without the fix.

use super::index_ops::native_stage;
use super::index_txn::IndexTxn;
use super::rawindex::RawIndex;
use super::*;
use git2::Repository;
use std::path::Path;
use std::time::Duration;
#[cfg(windows)]
use std::time::Instant;

fn raw(dir: &Path) -> RawIndex {
    RawIndex::read(&git_dir(dir).join("index")).expect("raw index")
}

fn entries(dir: &Path) -> Vec<String> {
    raw(dir).logical()
}

fn line(all: &[String], path: &str) -> String {
    all.iter().filter(|l| l.ends_with(&format!(" {path}"))).cloned().collect::<Vec<_>>().join(" ; ")
}

/// The same staging with no emulation: `Index::add_path` on the index opened from the lock.
fn stage_without_emulation(dir: &Path, relative: &str) {
    let mut txn = IndexTxn::begin(dir).unwrap();
    txn.stage_raw(relative).unwrap();
    txn.commit().unwrap();
}

#[test]
fn restaging_an_executable_file_keeps_its_mode_when_filemode_is_off() {
    let sb = Sandbox::new("txn_exec");
    let pair = Pair::new(&sb);
    let control = recipe(&sb, "control");
    for d in [&pair.git, &pair.native, &control] {
        git_ok(d, &["update-index", "--chmod=+x", "run.sh"]);
        write(d, "run.sh", "#!/bin/sh\necho changed\n");
    }
    git_ok(&pair.git, &["add", "--", "run.sh"]);
    native_stage(&pair.native, "run.sh").unwrap();
    stage_without_emulation(&control, "run.sh");
    let (g, n, c) = (entries(&pair.git), entries(&pair.native), entries(&control));
    evidence(
        "owned-lock",
        format!(
            "executable file restaged with core.filemode=false: git `{}` / emulation `{}` / no emulation `{}`",
            line(&g, "run.sh"),
            line(&n, "run.sh"),
            line(&c, "run.sh")
        ),
    );
    assert!(line(&g, "run.sh").starts_with("100755"), "fixture: Git must keep the executable bit");
    assert_eq!(g, n, "the emulation differs from Git");
    assert_ne!(g, c, "negative control: without the emulation the result already equals Git's, the fix is not needed");
    assert_eq!(status(&pair.git), status(&pair.native));
    git_accepts(&pair.native);
}

#[test]
fn a_new_file_gets_the_plain_mode_when_filemode_is_off() {
    let sb = Sandbox::new("txn_new_mode");
    let pair = Pair::new(&sb);
    pair.both(|d| write(d, "tool.sh", "#!/bin/sh\n"));
    git_ok(&pair.git, &["add", "--", "tool.sh"]);
    native_stage(&pair.native, "tool.sh").unwrap();
    assert_eq!(entries(&pair.git), entries(&pair.native));
    assert!(line(&entries(&pair.native), "tool.sh").starts_with("100644"));
}

#[test]
fn restaging_a_symlink_entry_keeps_its_mode_when_symlinks_are_off() {
    let sb = Sandbox::new("txn_symlink");
    let pair = Pair::new(&sb);
    let control = recipe(&sb, "control");
    for d in [&pair.git, &pair.native, &control] {
        // core.symlinks=false: the working file holds the link target as text; the index records a link.
        write(d, "link", "a.txt");
        let blob = git_ok(d, &["hash-object", "-w", "link"]).trim().to_string();
        git_ok(d, &["update-index", "--add", "--cacheinfo", &format!("120000,{blob},link")]);
        write(d, "link", "d.txt");
    }
    git_ok(&pair.git, &["add", "--", "link"]);
    native_stage(&pair.native, "link").unwrap();
    stage_without_emulation(&control, "link");
    let (g, n, c) = (entries(&pair.git), entries(&pair.native), entries(&control));
    evidence(
        "owned-lock",
        format!(
            "link entry restaged with core.symlinks=false: git `{}` / emulation `{}` / no emulation `{}`",
            line(&g, "link"),
            line(&n, "link"),
            line(&c, "link")
        ),
    );
    assert!(line(&g, "link").starts_with("120000"), "fixture: Git must keep the link mode");
    assert_eq!(g, n, "the emulation differs from Git");
    assert_ne!(g, c, "negative control: without the emulation the result already equals Git's");
    git_accepts(&pair.native);
}

/// Case-insensitive file systems (Windows, and macOS by default). Elsewhere these two tests cannot be written: that
/// is a gap in this prototype, not a pass.
#[cfg(windows)]
#[test]
fn a_case_variant_of_a_file_keeps_the_existing_entry() {
    let sb = Sandbox::new("txn_case_file");
    let pair = Pair::new(&sb);
    let control = recipe(&sb, "control");
    for d in [&pair.git, &pair.native, &control] {
        git_ok(d, &["config", "core.ignorecase", "true"]);
        std::fs::rename(d.join("d.txt"), d.join("D.txt")).unwrap();
        write(d, "D.txt", "delta, new case, new content\n");
    }
    // `git add -- D.txt` would be a silent no-op here (Git's pathspec for a tracked file is case-sensitive, the
    // directory walk finds the file under its index alias and skips it); `git add -A` restages through the alias.
    git_ok(&pair.git, &["add", "-A"]);
    native_stage(&pair.native, "D.txt").unwrap();
    stage_without_emulation(&control, "D.txt");
    let (g, n, c) = (entries(&pair.git), entries(&pair.native), entries(&control));
    evidence(
        "owned-lock",
        format!(
            "case variant of a file: git `{}` / emulation `{}` / no emulation `{}`",
            line(&g, "d.txt"),
            line(&n, "d.txt"),
            c.iter().filter(|l| l.to_lowercase().ends_with("d.txt")).cloned().collect::<Vec<_>>().join(" ; ")
        ),
    );
    assert_eq!(g, n, "the emulation differs from Git");
    assert_ne!(g, c, "negative control: without the emulation the result already equals Git's");
    assert_eq!(g.iter().filter(|l| l.to_lowercase().ends_with("d.txt")).count(), 1, "Git keeps one entry");
    git_accepts(&pair.native);
}

#[cfg(windows)]
#[test]
fn a_case_variant_of_a_directory_keeps_the_existing_spelling() {
    let sb = Sandbox::new("txn_case_dir");
    let pair = Pair::new(&sb);
    let control = recipe(&sb, "control");
    for d in [&pair.git, &pair.native, &control] {
        git_ok(d, &["config", "core.ignorecase", "true"]);
        std::fs::rename(d.join("dir"), d.join("Dir")).unwrap();
        write(d, "Dir/b.txt", "bravo, new case, new content\n");
    }
    git_ok(&pair.git, &["add", "-A"]);
    native_stage(&pair.native, "Dir/b.txt").unwrap();
    stage_without_emulation(&control, "Dir/b.txt");
    let (g, n, c) = (entries(&pair.git), entries(&pair.native), entries(&control));
    evidence(
        "owned-lock",
        format!(
            "case variant of a directory: git `{}` / emulation `{}` / no emulation: {} entries",
            line(&g, "b.txt"),
            line(&n, "b.txt"),
            c.len()
        ),
    );
    assert_eq!(g, n, "the emulation differs from Git");
    assert_ne!(g, c, "negative control: without the emulation the result already equals Git's");
    git_accepts(&pair.native);
}

// ---------------------------------------------------------------- the index file

#[test]
fn a_missing_index_file_is_an_empty_index() {
    let sb = Sandbox::new("txn_no_index");
    let pair = Pair::new(&sb);
    for d in [&pair.git, &pair.native] {
        std::fs::remove_file(git_dir(d).join("index")).unwrap();
        write(d, "brand-new.txt", "n\n");
    }
    git_ok(&pair.git, &["add", "--", "brand-new.txt"]);
    native_stage(&pair.native, "brand-new.txt").unwrap();
    assert_eq!(entries(&pair.git), entries(&pair.native));
    assert_eq!(ls_stage(&pair.git), ls_stage(&pair.native));
    assert_eq!(status(&pair.git), status(&pair.native));
    assert!(lock_files(&pair.native).is_empty(), "{:?}", lock_files(&pair.native));
    assert!(
        tree_listing(&pair.native).iter().all(|f| !f.contains("index.txn-empty")),
        "the scratch file of the empty index was left behind"
    );
    git_accepts(&pair.native);
    evidence(
        "owned-lock",
        "no index file yet: the owned lock starts from an empty index; entries and status equal Git's",
    );
}

#[test]
fn the_copy_in_the_lock_keeps_the_modification_time_of_the_index() {
    let sb = Sandbox::new("txn_mtime");
    let dir = recipe(&sb, "r");
    let index_path = git_dir(&dir).join("index");
    let long_ago = std::time::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    std::fs::OpenOptions::new().write(true).open(&index_path).unwrap().set_modified(long_ago).unwrap();
    let txn = IndexTxn::begin(&dir).unwrap();
    let copied = std::fs::metadata(txn.lock_path()).unwrap().modified().unwrap();
    let original = std::fs::metadata(&index_path).unwrap().modified().unwrap();
    assert_eq!(original, long_ago, "fixture");
    assert_eq!(copied, original, "the copy must carry the index's own timestamp (racily-clean detection)");
    drop(txn);
    assert!(lock_files(&dir).is_empty());
}

#[test]
fn no_handle_keeps_pointing_at_the_lock_after_a_write() {
    let sb = Sandbox::new("txn_handles");
    let pair = Pair::new(&sb);
    write(&pair.native, "one.txt", "1\n");
    write(&pair.native, "two.txt", "2\n");
    // a handle that existed before the write
    let early = Repository::open(&pair.native).unwrap();
    let mut early_index = early.index().unwrap();
    native_stage(&pair.native, "one.txt").unwrap();
    assert!(lock_files(&pair.native).is_empty());
    early_index.read(true).unwrap();
    assert!(early_index.get_path(Path::new("one.txt"), 0).is_some(), "the earlier handle sees the new index file");
    // the next write starts from a fresh handle and leaves no residue
    native_stage(&pair.native, "two.txt").unwrap();
    assert!(lock_files(&pair.native).is_empty());
    assert!(entries(&pair.native).iter().any(|l| l.ends_with("two.txt")));
    // and a failed write (nothing to stage) leaves nothing either
    let error = native_stage(&pair.native, "missing.txt").expect_err("no such file");
    assert!(!error.message().is_empty());
    assert!(lock_files(&pair.native).is_empty(), "a failed write left a lock: {:?}", lock_files(&pair.native));
    git_accepts(&pair.native);
}

// ------------------------------------------------------------ the final rename (Windows)

#[cfg(windows)]
#[test]
fn the_final_rename_is_retried_while_somebody_has_the_index_open() {
    use std::os::windows::fs::OpenOptionsExt;
    let sb = Sandbox::new("txn_rename_retry");
    let dir = recipe(&sb, "r");
    write(&dir, "new.txt", "n\n");
    let index_path = git_dir(&dir).join("index");
    let mut txn = IndexTxn::begin(&dir).unwrap();
    txn.stage("new.txt").unwrap();
    // an editor, a terminal's `git status` or a scanner: open without delete sharing for 120 ms
    let blocker = std::fs::OpenOptions::new().read(true).share_mode(1).open(&index_path).unwrap();
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(120));
        drop(blocker);
    });
    let started = Instant::now();
    txn.commit().expect("the retry must wait the sharing violation out");
    let elapsed = started.elapsed();
    release.join().unwrap();
    assert!(elapsed >= Duration::from_millis(80), "the rename succeeded too early to have been blocked: {elapsed:?}");
    assert!(entries(&dir).iter().any(|l| l.ends_with("new.txt")));
    assert!(lock_files(&dir).is_empty());
    git_accepts(&dir);
    evidence(
        "owned-lock",
        format!("final rename blocked for 120 ms: succeeded after {elapsed:?} through the bounded retry"),
    );
}

#[cfg(windows)]
#[test]
fn the_final_rename_gives_up_after_its_budget_and_changes_nothing() {
    use std::os::windows::fs::OpenOptionsExt;
    let sb = Sandbox::new("txn_rename_giveup");
    let dir = recipe(&sb, "r");
    write(&dir, "new.txt", "n\n");
    let index_path = git_dir(&dir).join("index");
    let before = std::fs::read(&index_path).unwrap();
    let mut txn = IndexTxn::begin(&dir).unwrap();
    txn.stage("new.txt").unwrap();
    let blocker = std::fs::OpenOptions::new().read(true).share_mode(1).open(&index_path).unwrap();
    let started = Instant::now();
    let error = txn.commit().expect_err("a held index cannot be replaced");
    let elapsed = started.elapsed();
    evidence("owned-lock", format!("final rename blocked for good: {} after {elapsed:?}", describe(&error)));
    assert!(elapsed >= Duration::from_millis(250) && elapsed < Duration::from_secs(5), "{elapsed:?}");
    assert_eq!(before, std::fs::read(&index_path).unwrap(), "the index changed");
    assert!(lock_files(&dir).is_empty(), "the lock must be removed after the failure");
    drop(blocker);
    native_stage(&dir, "new.txt").expect("works again once the file is free");
    git_accepts(&dir);
}
