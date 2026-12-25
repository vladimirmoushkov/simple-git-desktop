//! G2 fix round 3: the switch writes the working folder itself (`worktree_writer`), not libgit2. One test for each of
//! the reviewer's findings R1 to R5 (each fails on the code before this round), the capitals that are now allowed, the
//! notices, the record that makes "switch again" true, and the leftovers of dead processes.
//!
//! Every case with a verdict of Git's is run with Git in one copy and with this engine in the other.

use super::g2_common::*;
use super::support::*;
use sgd_core::Cancel;
use sgd_core::native_write::{set_failpoint, switch_branch};
use std::path::Path;

pub(super) fn commit_all(d: &Path, time: i64, message: &str) {
    git_ok(d, &["add", "-A"]);
    git_dated_ok(d, time, &["commit", "-q", "-m", message]);
}

pub(super) fn switch_both(what: &str, pair: &Pair, target: &str) -> (bool, bool) {
    let oracle = git_try(&pair.git, &["switch", "-q", target]);
    let before = snapshot(&pair.native);
    let ours = switch_branch(&native(), &pair.location(), target, &Cancel::new());
    evidence(
        &format!("g2fix3 writer {what}"),
        format!(
            "git {}; ours {}",
            oracle.ok(),
            match &ours {
                Ok(()) => "true".to_string(),
                Err(error) => format!(
                    "false ({})",
                    format!("{error:#}").lines().next().unwrap_or("").chars().take(200).collect::<String>()
                ),
            }
        ),
    );
    if oracle.ok() {
        match &ours {
            Ok(()) => assert_same(what, pair),
            Err(error) => {
                assert!(is_unsupported(error) || !is_partial(error), "{what}: {error:#}");
                assert_eq!(snapshot(&pair.native), before, "{what}: a refusal changes nothing");
            }
        }
    } else {
        assert!(ours.is_err(), "{what}: Git refused ({}) and this engine went on", oracle.text());
        assert_eq!(snapshot(&pair.native), before, "{what}: a refusal changes nothing");
    }
    (oracle.ok(), ours.is_ok())
}

pub(super) fn disk_ignores_case(dir: &Path) -> bool {
    let probe = dir.join("CaseProbe.tmp");
    std::fs::write(&probe, "x").unwrap();
    let same = dir.join("caseprobe.tmp").exists();
    std::fs::remove_file(&probe).unwrap();
    same
}

#[cfg(windows)]
pub(super) fn can_make_links(dir: &Path) -> bool {
    let probe = dir.join("probe-target.tmp");
    std::fs::write(&probe, "x").unwrap();
    let link = dir.join("probe-link.tmp");
    let made = std::os::windows::fs::symlink_file(&probe, &link).is_ok();
    let _ = std::fs::remove_file(&link);
    let _ = std::fs::remove_file(&probe);
    made
}

#[cfg(not(windows))]
pub(super) fn can_make_links(_: &Path) -> bool {
    true
}

/// A tree entry for `path` (a link or a file) with `content`, staged in the index of `d`.
pub(super) fn stage_blob(d: &Path, mode: &str, path: &str, content: &str) {
    let blob = {
        let mut command = super::common::command();
        command.current_dir(d).args(["hash-object", "-w", "--stdin"]);
        for (name, value) in base_variables() {
            command.env(name, value);
        }
        command.stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped());
        let mut child = command.spawn().unwrap();
        std::io::Write::write_all(child.stdin.as_mut().unwrap(), content.as_bytes()).unwrap();
        let output = child.wait_with_output().unwrap();
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    };
    git_ok(d, &["update-index", "--add", "--cacheinfo", &format!("{mode},{blob},{path}")]);
}

/// R1: the target adds a link whose target has a folder in it. On Windows the link reads back with `\`.
#[test]
fn r1_a_link_whose_target_has_a_folder_is_written_and_recognised() {
    let sb = Sandbox::new("g2fix3_r1");
    let pair = Pair::new(&sb);
    if !can_make_links(&pair.native) {
        evidence("g2fix3 writer R1", "not run: this account cannot make symbolic links");
        return;
    }
    pair.both(|d| {
        git_ok(d, &["config", "core.symlinks", "true"]);
        git_ok(d, &["switch", "-q", "-c", "t"]);
        write(d, "s/x1.txt", "x\n");
        git_ok(d, &["add", "s/x1.txt"]);
        stage_blob(d, "120000", "l", "s/x1.txt");
        git_dated_ok(d, T0 + 500, &["commit", "-q", "-m", "link"]);
        git_ok(d, &["switch", "-q", "main"]);
    });
    let (git, ours) = switch_both("R1 link with a folder", &pair, "t");
    assert!(git && ours, "both switch");
    // and back: the link is recognised as unchanged, so it can be removed
    let (git, ours) = switch_both("R1 link with a folder, back", &pair, "main");
    assert!(git && ours, "both switch back");
}

/// R2: a file another program holds open (Windows: no delete sharing) stops the switch before anything changes, by name;
/// when it is let go the switch is the same as Git's.
#[test]
fn r2_a_file_that_is_held_open_refuses_by_name_and_changes_nothing() {
    let sb = Sandbox::new("g2fix3_r2_held");
    let pair = Pair::new(&sb);
    add_edit_branch(&pair);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let before = snapshot(&pair.native);
        let handle = std::fs::OpenOptions::new().read(true).share_mode(1).open(pair.native.join("a.txt")).unwrap();
        let error = switch_branch(&native(), &pair.location(), "edit", &Cancel::new()).expect_err("held");
        assert!(is_unsupported(&error), "{error:#}");
        assert!(error.to_string().contains("a.txt"), "{error:#}");
        assert_eq!(snapshot(&pair.native), before, "nothing changed");
        drop(handle);
        let (git, ours) = switch_both("R2 held then let go", &pair, "edit");
        assert!(git && ours);
    }
    #[cfg(not(windows))]
    {
        evidence(
            "g2fix3 writer R2 held",
            "not run: another program's open file does not stop a replace on this system",
        );
        let (git, ours) = switch_both("R2 held (not held here)", &pair, "edit");
        assert!(git && ours);
    }
}

/// R2: a save between the proof and the write is kept and named; the switch finishes (Git warns and goes on).
#[test]
fn r2_a_save_between_the_proof_and_the_write_is_kept_and_the_switch_finishes() {
    let sb = Sandbox::new("g2fix3_r2_save");
    let pair = Pair::new(&sb);
    add_edit_branch(&pair);
    let d = pair.native.clone();
    let editing = d.clone();
    set_failpoint(Some(Box::new(move |name| {
        if name == "worktree:writes" {
            std::fs::write(editing.join("a.txt"), "my edit, saved late\n").unwrap();
        }
        None
    })));
    let result =
        sgd_core::native_write::switch_branch_with_notices(&native(), &pair.location(), "edit", &Cancel::new());
    set_failpoint(None);
    let notices = result.expect("the switch finishes");
    assert!(notices.iter().any(|n| n.contains("a.txt")), "{notices:?}");
    assert_eq!(read(&d, "a.txt"), "my edit, saved late\n", "the edit is not lost");
    assert_eq!(read(&d, "z.txt"), "z2\n", "the other files are the target's");
    let status = git_ok(&d, &["status", "--porcelain"]);
    assert!(status.contains(" M a.txt"), "the kept file shows as changed: {status}");
    assert_eq!(git_ok(&d, &["rev-parse", "--abbrev-ref", "HEAD"]).trim(), "edit");
}

/// R2: a save just after the write is not an error at all: no notice, and the file shows as changed.
#[test]
fn r2_a_save_just_after_the_write_is_no_error() {
    let sb = Sandbox::new("g2fix3_r2_after");
    let pair = Pair::new(&sb);
    add_edit_branch(&pair);
    let d = pair.native.clone();
    let editing = d.clone();
    set_failpoint(Some(Box::new(move |name| {
        if name == "worktree:index" {
            std::thread::sleep(std::time::Duration::from_millis(30));
            std::fs::write(editing.join("a.txt"), "edited at once\n").unwrap();
        }
        None
    })));
    let result =
        sgd_core::native_write::switch_branch_with_notices(&native(), &pair.location(), "edit", &Cancel::new());
    set_failpoint(None);
    let notices = result.expect("the switch finishes");
    assert!(notices.is_empty(), "{notices:?}");
    assert_eq!(read(&d, "a.txt"), "edited at once\n");
    let status = git_ok(&d, &["status", "--porcelain"]);
    assert!(status.contains(" M a.txt"), "the file shows as changed: {status}");
    assert_eq!(git_ok(&d, &["rev-parse", "--abbrev-ref", "HEAD"]).trim(), "edit");
}

/// R2: when the move stops halfway (the index step fails), the same switch tried again accepts the files that were
/// written, including added ones, and ends as Git's does.
#[test]
fn r2_switch_again_after_a_stop_accepts_what_was_written() {
    let sb = Sandbox::new("g2fix3_r2_again");
    let pair = Pair::new(&sb);
    add_edit_branch(&pair);
    git_ok(&pair.git, &["switch", "-q", "edit"]);
    let location = pair.location();
    set_failpoint(Some(Box::new(|name| (name == "worktree:index").then_some(false))));
    let first = switch_branch(&native(), &location, "edit", &Cancel::new());
    set_failpoint(None);
    let error = first.expect_err("the first switch stops");
    assert!(is_partial(&error), "{error:#}");
    assert_eq!(read(&pair.native, "z.txt"), "z2\n", "the added file is written");
    assert!(git_files(&pair.native).iter().any(|f| f == "sgd-written"), "the record of the written paths");
    switch_branch(&native(), &location, "edit", &Cancel::new()).expect("the second switch finishes it");
    assert_same("switch again after a stop", &pair);
    assert!(!git_files(&pair.native).iter().any(|f| f == "sgd-written"), "the record is gone");
    // and what somebody wrote into a file since it was written stays, and is named (after a kill, when it is not known
    // whether it had been written, it is refused: `native_stopped_switch`)
    let sb2 = Sandbox::new("g2fix3_r2_again_other");
    let pair2 = Pair::new(&sb2);
    add_edit_branch(&pair2);
    set_failpoint(Some(Box::new(|name| (name == "worktree:index").then_some(false))));
    let _ = switch_branch(&native(), &pair2.location(), "edit", &Cancel::new());
    set_failpoint(None);
    write(&pair2.native, "z.txt", "not what the branch says\n");
    let notices =
        sgd_core::native_write::switch_branch_with_notices(&native(), &pair2.location(), "edit", &Cancel::new())
            .unwrap();
    assert!(notices.len() == 1 && notices[0].starts_with("z.txt was changed"), "{notices:?}");
    assert_eq!(read(&pair2.native, "z.txt"), "not what the branch says\n");
    assert_eq!(git_ok(&pair2.native, &["status", "--porcelain", "z.txt"]).trim(), "M z.txt");
}

/// R4: a changed file has a second name (a hard link): the switch replaces the file, it does not write through it.
#[test]
fn r4_a_hard_link_keeps_the_old_content_like_git() {
    let sb = Sandbox::new("g2fix3_r4");
    let pair = Pair::new(&sb);
    add_edit_branch(&pair);
    pair.both(|d| {
        git_ok(d, &["config", "core.ignorecase", "false"]);
        std::fs::hard_link(d.join("a.txt"), d.join("alias.txt")).unwrap();
    });
    let (git, ours) = switch_both("R4 hard link", &pair, "edit");
    assert!(git && ours);
    assert_eq!(read(&pair.native, "a.txt"), "a2\n");
    assert_eq!(read(&pair.native, "alias.txt"), "a\n", "the other name keeps what it had");
}

/// R5: a folder that cannot be read counts as unknown, not as empty.
#[test]
fn r5_a_folder_that_cannot_be_read_refuses_and_changes_nothing() {
    let sb = Sandbox::new("g2fix3_r5");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        write(d, "d/a.txt", "a\n");
        commit_all(d, T0 + 500, "folder");
        git_ok(d, &["switch", "-q", "-c", "t"]);
        git_ok(d, &["rm", "-q", "-r", "d"]);
        write(d, "d", "now a file\n");
        commit_all(d, T0 + 560, "file");
        git_ok(d, &["switch", "-q", "main"]);
        write(d, "d/secret/x.txt", "mine\n");
    });
    let secret = pair.native.join("d/secret");
    let before = worktree_files(&pair.native);
    let Some(guard) = Unreadable::make(&secret) else {
        evidence("g2fix3 writer R5", "not run: this account can read a folder whatever its permissions say");
        return;
    };
    let error = switch_branch(&native(), &pair.location(), "t", &Cancel::new()).expect_err("refused");
    drop(guard);
    assert!(is_unsupported(&error) && !is_partial(&error), "{error:#}");
    assert!(error.to_string().contains("could not be read"), "{error:#}");
    assert_eq!(worktree_files(&pair.native), before);
    assert_eq!(read(&pair.native, "d/a.txt"), "a\n", "the tracked file is still there");
    assert_eq!(read(&pair.native, "d/secret/x.txt"), "mine\n");
}

/// A folder made unreadable for the length of one test.
pub(super) struct Unreadable {
    path: std::path::PathBuf,
    #[cfg(windows)]
    user: String,
}

impl Unreadable {
    #[cfg(windows)]
    pub(super) fn make(path: &Path) -> Option<Unreadable> {
        let user = std::env::var("USERNAME").ok()?;
        let status = std::process::Command::new("icacls")
            .arg(path)
            .arg("/deny")
            .arg(format!("{user}:(RX)"))
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .ok()?;
        let guard = Unreadable { path: path.to_path_buf(), user };
        (status.success() && std::fs::read_dir(path).is_err()).then_some(guard)
    }

    #[cfg(unix)]
    pub(super) fn make(path: &Path) -> Option<Unreadable> {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000)).ok()?;
        let guard = Unreadable { path: path.to_path_buf() };
        std::fs::read_dir(path).is_err().then_some(guard)
    }
}

impl Drop for Unreadable {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            let _ = std::process::Command::new("icacls")
                .arg(&self.path)
                .arg("/remove:d")
                .arg(&self.user)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(0o755));
        }
    }
}

/// Item 7: names that differ only in capitals are allowed when the old file is tracked and unchanged.
#[test]
fn a_file_or_folder_renamed_only_in_capitals_switches_when_the_old_one_is_clean() {
    let sb = Sandbox::new("g2fix3_caps");
    let pair = Pair::new(&sb);
    if !disk_ignores_case(&pair.native) {
        evidence("g2fix3 writer capitals", "not run: this file system tells capitals apart");
        return;
    }
    pair.both(|d| {
        git_ok(d, &["config", "core.ignorecase", "true"]);
        write(d, "Docs/Guide.txt", "guide\n");
        write(d, "Docs/sub/Deep.txt", "deep\n");
        write(d, "README", "readme\n");
        commit_all(d, T0 + 500, "caps");
        git_ok(d, &["switch", "-q", "-c", "t"]);
        git_ok(d, &["rm", "-q", "-r", "Docs", "README"]);
        write(d, "docs/guide.txt", "guide\n");
        write(d, "docs/sub/deep.txt", "deep\n");
        write(d, "readme", "readme\n");
        commit_all(d, T0 + 560, "lower");
        git_ok(d, &["switch", "-q", "main"]);
    });
    let (git, ours) = switch_both("capitals, clean", &pair, "t");
    assert!(git && ours, "both switch");
    let names = worktree_files(&pair.native);
    assert!(names.contains("docs/guide.txt") && names.contains("readme"), "{names}");
    // the way back
    let (git, ours) = switch_both("capitals, clean, back", &pair, "main");
    assert!(git && ours, "both switch back");
    // an edit in the old file keeps it from going
    let sb2 = Sandbox::new("g2fix3_caps_edit");
    let pair2 = Pair::new(&sb2);
    pair2.both(|d| {
        git_ok(d, &["config", "core.ignorecase", "true"]);
        write(d, "README", "readme\n");
        commit_all(d, T0 + 500, "caps");
        git_ok(d, &["switch", "-q", "-c", "t"]);
        git_ok(d, &["rm", "-q", "README"]);
        write(d, "readme", "readme\n");
        commit_all(d, T0 + 560, "lower");
        git_ok(d, &["switch", "-q", "main"]);
        write(d, "README", "my edit\n");
    });
    let (git, ours) = switch_both("capitals, edited", &pair2, "t");
    assert!(!git && !ours);
    assert_eq!(read(&pair2.native, "README"), "my edit\n");
}

/// The temporary files of a stopped move that its record lists by exact name are removed by the next move that goes
/// ahead; a file that only looks like one is somebody's (round 5, N3).
#[test]
fn leftover_temporary_files_of_a_stopped_move_are_cleaned_up_by_exact_name() {
    use sgd_core::native_write::worktree_writer::temp_name_for;
    let sb = Sandbox::new("g2fix3_temp");
    let pair = Pair::new(&sb);
    add_edit_branch(&pair);
    let dead = {
        let mut child = super::common::command().arg("--version").stdout(std::process::Stdio::null()).spawn().unwrap();
        let id = child.id();
        child.wait().unwrap();
        id
    };
    let listed = temp_name_for(dead, "a.txt");
    let ours = temp_name_for(std::process::id(), "q.txt");
    write(&pair.native, &listed, "half a file");
    write(&pair.native, &ours, "a file of this process that no record lists");
    std::fs::write(
        git_dir(&pair.native).join("sgd-written"),
        format!("sgd-written 1\nowner {dead}\n100644 0000000000000000000000000000000000000000 a.txt\n"),
    )
    .unwrap();
    let status_before = git_ok(&pair.native, &["status", "--porcelain", "--untracked-files=all"]);
    assert!(status_before.contains(".sgd-write-"));
    switch_branch(&native(), &pair.location(), "edit", &Cancel::new()).expect("the switch");
    let names = worktree_files(&pair.native);
    assert!(!names.contains(&listed), "the file the record lists is gone: {names}");
    assert!(names.contains(&ours), "a file no record lists is not touched: {names}");
}

/// A move never leaves a temporary file behind, whatever the outcome.
#[test]
fn a_switch_leaves_no_temporary_file() {
    let sb = Sandbox::new("g2fix3_no_temp");
    let pair = Pair::new(&sb);
    add_edit_branch(&pair);
    switch_branch(&native(), &pair.location(), "edit", &Cancel::new()).expect("the switch");
    assert!(!worktree_files(&pair.native).contains(".sgd-write-"));
    assert!(lock_files(&pair.native).is_empty());
}

/// R6: a rename of `x` to `x/y` (or back) that dies after the old name is gone is found when the repository is opened,
/// and finished: the result is what Git's rename leaves, and no lock or temporary name is left.
#[test]
fn r6_an_interrupted_rename_is_found_and_finished() {
    use sgd_core::native_write::{finish_interrupted_rename, interrupted_rename, rename_branch};
    use std::panic::{AssertUnwindSafe, catch_unwind};
    for (old, new, die_at) in
        [("x", "x/y", "rename:new-ref"), ("x/y", "x", "rename:new-ref"), ("x", "x/y", "rename:old-ref")]
    {
        let sb = Sandbox::new("g2fix3_r6");
        let pair = Pair::new(&sb);
        pair.both(|d| {
            git_ok(d, &["switch", "-q", "-c", old]);
            git_ok(d, &["config", &format!("branch.{old}.note"), "kept"]);
        });
        git_ok(&pair.git, &["branch", "-m", old, new]);
        set_failpoint(Some(Box::new(move |name| (name == die_at).then_some(true))));
        let location = pair.location();
        let died = catch_unwind(AssertUnwindSafe(|| rename_branch(&native(), &location, old, new, &Cancel::new())));
        set_failpoint(None);
        assert!(died.is_err(), "the rename died at {die_at}");
        // what a dead process leaves: its locks
        let folder = git_dir(&pair.native);
        let long_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(120);
        for lock in ["HEAD.lock", "config.lock"] {
            std::fs::write(folder.join(lock), "").unwrap();
            std::fs::OpenOptions::new().write(true).open(folder.join(lock)).unwrap().set_modified(long_ago).unwrap();
        }
        let found = interrupted_rename(&location).unwrap().expect("the interrupted rename is found");
        assert_eq!((found.old.as_str(), found.new.as_str()), (old, new), "{die_at}");
        assert_eq!(found.old_is_gone, die_at == "rename:new-ref", "{die_at}: {found:?}");
        assert_eq!(found.stale_locks.len(), 2, "{found:?}");
        // a lock that is newer than the dead rename is not touched, and says so
        finish_interrupted_rename(&native(), &location, &found, &Cancel::new()).expect("finishes");
        assert!(interrupted_rename(&location).unwrap().is_none());
        assert!(lock_files(&pair.native).is_empty(), "{:?}", lock_files(&pair.native));
        if die_at == "rename:new-ref" {
            assert_same(&format!("finished rename {old} to {new}"), &pair);
        } else {
            // the old name is still there: only the leftovers went
            assert!(branch_id(&pair.native, old).is_some() && branch_id(&pair.native, new).is_none());
            assert!(git_ok(&pair.native, &["for-each-ref", "refs/heads/sgd-renaming-*"]).is_empty());
        }
    }
}

/// The names in a reflog are bytes: with a Latin-1 committer in the last line and in an older one the interrupted rename is
/// found, and finishing it keeps the whole reflog byte for byte.
#[test]
fn an_interrupted_rename_whose_reflog_is_not_utf8_is_found_and_finished() {
    use sgd_core::native_write::{finish_interrupted_rename, interrupted_rename, rename_branch};
    use std::panic::{AssertUnwindSafe, catch_unwind};
    fn latin1(bytes: &[u8]) -> Vec<u8> {
        let (from, at) = (b"Fixture Committer", bytes.windows(17).rposition(|part| part == b"Fixture Committer"));
        let at = at.expect("the committer's name");
        [&bytes[..at], b"Andr\xe9", &bytes[at + from.len()..]].concat()
    }
    let sb = Sandbox::new("rename_latin1");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        git_dated_ok(d, T0 + 300, &["switch", "-q", "-c", "x"]);
        let log = git_dir(d).join("logs/refs/heads/x");
        std::fs::write(&log, latin1(&std::fs::read(&log).unwrap())).unwrap();
    });
    git_ok(&pair.git, &["branch", "-m", "x", "x/y"]);
    let (location, folder) = (pair.location(), git_dir(&pair.native));
    set_failpoint(Some(Box::new(|name| (name == "rename:new-ref").then_some(true))));
    let died = catch_unwind(AssertUnwindSafe(|| rename_branch(&native(), &location, "x", "x/y", &Cancel::new())));
    set_failpoint(None);
    assert!(died.is_err());
    for lock in lock_files(&pair.native) {
        std::fs::remove_file(folder.join(lock)).unwrap();
    }
    // the last line, too: in the log of the temporary name and in the one that was kept for the new name
    let named = |part: &str| {
        let found = git_files(&pair.native).into_iter().find(|name| name.starts_with("logs/") && name.contains(part));
        folder.join(found.unwrap_or_else(|| panic!("no {part}: {:?}", git_files(&pair.native))))
    };
    let (temporary, kept) = (named("sgd-renaming-"), named("sgd-reflog-"));
    for log in [&temporary, &kept] {
        std::fs::write(log, latin1(&std::fs::read(log).unwrap())).unwrap();
    }
    let whole = std::fs::read(&kept).unwrap();
    assert_eq!(whole.iter().filter(|byte| **byte == 0xe9).count(), 2, "an older line and the last one");

    let found = interrupted_rename(&location).unwrap().expect("the interrupted rename is found");
    assert_eq!((found.old.as_str(), found.new.as_str()), ("x", "x/y"));

    // a log that cannot be read is an error, not "no interrupted rename"
    let aside = temporary.with_extension("aside");
    std::fs::rename(&temporary, &aside).unwrap();
    std::fs::create_dir(&temporary).unwrap();
    let error = interrupted_rename(&location).expect_err("the log is a folder");
    assert!(error.to_string().contains("sgd-renaming-"), "{error}");
    std::fs::remove_dir(&temporary).unwrap();
    std::fs::rename(&aside, &temporary).unwrap();

    finish_interrupted_rename(&native(), &location, &found, &Cancel::new()).expect("finishes");
    assert_eq!(std::fs::read(folder.join("logs/refs/heads/x/y")).unwrap(), whole);
    // all but the rename's own line, whose name was changed above, is what Git kept
    let first = |bytes: &[u8]| bytes[..=bytes.iter().position(|byte| *byte == b'\n').unwrap()].to_vec();
    assert_eq!(first(&whole), first(&std::fs::read(git_dir(&pair.git).join("logs/refs/heads/x/y")).unwrap()));
    assert_eq!(read(&folder, "HEAD"), read(&git_dir(&pair.git), "HEAD"));
    assert!(interrupted_rename(&location).unwrap().is_none());
    assert!(lock_files(&pair.native).is_empty(), "{:?}", lock_files(&pair.native));
}
