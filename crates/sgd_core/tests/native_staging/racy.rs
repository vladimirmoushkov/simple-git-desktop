//! A file edited again in the same second as the index file, with the same size, looks unchanged to a Git that
//! compares whole seconds (Git for Windows). Git smudges such an entry (its size becomes 0) whenever it writes the
//! index; so must every write of the engine (`IndexTxn::smudge_racy`).

use crate::compare::*;
use crate::lines::{changed_lines, patch_of, pick_of, request};
use crate::support::*;
use sgd_core::{Cancel, DiffKind};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug)]
enum Later {
    Stage,
    Unstage,
    Lines,
    Commit,
    /// A checkout of another branch, which touches no file of the edited one (the shape of a pull or a switch that
    /// comes right after a save: the review of the network lane found a file lost this way when the seconds rule was
    /// missing).
    Switch,
}

fn seconds_of(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH).unwrap().as_secs()
}

/// Waits until the clock is early in a second, so that a few quick steps stay inside it.
fn early_in_a_second() {
    loop {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let millis = now.subsec_millis();
        if (20..300).contains(&millis) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn numbered(count: usize) -> String {
    (1..=count).map(|n| format!("line {n}\n")).collect()
}

/// The size field of `ls-files --debug` for `path`.
fn index_size(dir: &Path, path: &str) -> u64 {
    let text = git_ok(dir, &["ls-files", "--debug", "--", path]);
    let line = text.lines().find(|l| l.trim_start().starts_with("size:")).expect("a size line");
    line.trim_start().strip_prefix("size: ").unwrap().split('\t').next().unwrap().trim().parse().unwrap()
}

/// The whole seconds of the modification time the index records for `path` (`ls-files --debug`).
fn index_mtime_second(dir: &Path, path: &str) -> u64 {
    let text = git_ok(dir, &["ls-files", "--debug", "--", path]);
    let line = text.lines().find(|l| l.trim_start().starts_with("mtime:")).expect("an mtime line");
    let value = line.trim_start().strip_prefix("mtime: ").unwrap().split('\t').next().unwrap().trim();
    value.split(':').next().unwrap().parse().unwrap()
}

/// One attempt: `f` is staged with `bbbb` by `first` (the engine, or Git), saved again as `cccc` within the same
/// second, and some other write follows. None when the clock did not cooperate (the steps spilled into the next second).
fn attempt(first_native: bool, later: Later, edit: bool) -> Option<()> {
    let rig = Rig::based("racy");
    let dir = rig.pair.native.clone();
    let git = |args: &[&str]| git_ok(&dir, args);
    // the other file the later write works on
    match later {
        Later::Stage => write(&dir, "g.txt", "g new\n"),
        Later::Unstage => {
            write(&dir, "g.txt", "g changed\n");
            git(&["add", "g.txt"]);
        }
        Later::Lines => {
            write(&dir, "g.txt", &numbered(20));
            git(&["add", "g.txt"]);
            git_dated_ok(&dir, T0 + 100, &["commit", "-q", "-m", "g"]);
            write(&dir, "g.txt", &numbered(20).replace("line 3\n", "three\n").replace("line 15\n", "fifteen\n"));
        }
        Later::Commit => {
            write(&dir, "g.txt", "g staged\n");
            git(&["add", "g.txt"]);
        }
        Later::Switch => {}
    }
    early_in_a_second();
    write(&dir, "f", "bbbb");
    if first_native {
        let files = vec![plain("f")];
        let result = rig.native.stage_cancellable(&location(&dir), &files, &Cancel::new());
        result.expect("the engine stages f");
    } else {
        git(&["add", "f"]);
    }
    if edit {
        write(&dir, "f", "cccc");
    }
    let index_second = seconds_of(std::fs::metadata(dir.join(".git").join("index")).unwrap().modified().unwrap());
    let file_second = seconds_of(std::fs::metadata(dir.join("f")).unwrap().modified().unwrap());
    let now_second = seconds_of(SystemTime::now());
    if index_second != file_second || file_second != now_second {
        return None;
    }
    // The entry must be racy by the time it records: a slow machine can let `git add` finish in the second after the file
    // was written, and an entry older than its index is not racily clean (neither Git nor the engine smudges it).
    if index_mtime_second(&dir, "f") != index_second {
        return None;
    }
    std::thread::sleep(Duration::from_millis(1100));
    match later {
        Later::Stage => {
            let files = vec![plain("g.txt")];
            rig.native.stage_cancellable(&location(&dir), &files, &Cancel::new()).expect("stage g");
        }
        Later::Unstage => {
            let files = vec![plain("g.txt")];
            rig.native.unstage_cancellable(&location(&dir), &files, &Cancel::new()).expect("unstage g");
        }
        Later::Lines => {
            let patch = patch_of(&dir, "g.txt", DiffKind::Worktree);
            let all = changed_lines(&patch);
            let pick = pick_of(&all, |n| n < 2);
            rig.native
                .apply_lines(&location(&dir), &request(&dir, "g.txt", DiffKind::Worktree), &pick)
                .expect("stage lines of g");
        }
        Later::Commit => {
            native_dated(T0 + 900).commit(&location(&dir), "g", None, None, &Cancel::new()).expect("commit");
        }
        Later::Switch => {
            sgd_core::native_write::switch_branch(&rig.native, &location(&dir), "other", &Cancel::new())
                .expect("switch to other");
            assert_eq!(git(&["branch", "--show-current"]).trim(), "other");
        }
    }
    let context =
        format!("first by {}, then {later:?}, edited: {edit}", if first_native { "the engine" } else { "Git" });
    if edit {
        assert_eq!(index_size(&dir, "f"), 0, "{context}: the racily clean entry of f must be smudged");
        let status = git(&["status", "--porcelain", "--", "f"]);
        assert!(status.as_bytes().get(1) == Some(&b'M'), "{context}: status says {status:?}");
        assert!(!git_try(&dir, &["diff", "--quiet", "--", "f"]).ok(), "{context}: git diff sees no edit");
        let committed = git_try(&dir, &["commit", "-a", "-q", "-m", "all"]);
        assert!(committed.ok(), "{context}: {}", committed.text());
        assert_eq!(git(&["show", "HEAD:f"]), "cccc", "{context}: git commit -a lost the edit");
    } else {
        assert_eq!(index_size(&dir, "f"), 4, "{context}: an entry whose file is unchanged keeps its size");
        assert_eq!(git(&["status", "--porcelain", "--", "f"]).trim_end(), "A  f", "{context}");
    }
    Some(())
}

fn run(first_native: bool, later: Later, edit: bool) {
    for _ in 0..12 {
        if attempt(first_native, later, edit).is_some() {
            return;
        }
    }
    panic!("the clock never let the steps stay inside one second");
}

#[test]
fn an_edit_in_the_same_second_survives_a_later_stage() {
    run(true, Later::Stage, true);
    run(false, Later::Stage, true);
}

#[test]
fn an_edit_in_the_same_second_survives_a_later_unstage() {
    run(true, Later::Unstage, true);
    run(false, Later::Unstage, true);
}

#[test]
fn an_edit_in_the_same_second_survives_later_lines() {
    run(true, Later::Lines, true);
    run(false, Later::Lines, true);
}

#[test]
fn an_edit_in_the_same_second_survives_a_later_commit() {
    run(true, Later::Commit, true);
    run(false, Later::Commit, true);
}

#[test]
fn an_edit_in_the_same_second_survives_a_later_switch() {
    run(true, Later::Switch, true);
    run(false, Later::Switch, true);
}

#[test]
fn an_unchanged_file_keeps_its_size() {
    run(true, Later::Stage, false);
    run(false, Later::Unstage, false);
}

/// One copy made racy without the clock: `f` staged and marked assume-unchanged, saved again with the same size, and
/// the file and the index file both dated to the whole second the entry recorded, so the entry is racily clean however
/// slowly the steps ran (a loaded machine cannot keep them inside one real second).
fn make_racy_assume_unchanged(dir: &Path) {
    write(dir, "f", "bbbb");
    git_ok(dir, &["add", "f"]);
    // the second write changes the file's change time, which no test can put back: once a second has passed in between,
    // Git would see the entry as changed by its stat data and leave it alone
    git_ok(dir, &["config", "core.trustctime", "false"]);
    git_ok(dir, &["update-index", "--assume-unchanged", "f"]);
    let second = index_mtime_second(dir, "f");
    write(dir, "f", "cccc");
    let when = UNIX_EPOCH + Duration::from_secs(second);
    for path in [dir.join("f"), dir.join(".git").join("index")] {
        std::fs::File::options().write(true).open(path).unwrap().set_modified(when).unwrap();
    }
}

/// A racy entry that is marked assume-unchanged is smudged too when its file changed: Git's
/// `ce_smudge_racily_clean_entry` compares the stat data with `ce_match_stat_basic`, which does not look at the flag.
/// With the entry skipped, `git update-index --no-assume-unchanged` showed no edit where Git shows ` M f`.
#[test]
fn a_racy_assume_unchanged_entry_is_smudged_like_git_does() {
    let rig = Rig::based("racy-assume");
    let (git_dir, native_dir) = (rig.pair.git.clone(), rig.pair.native.clone());
    for dir in [&git_dir, &native_dir] {
        make_racy_assume_unchanged(dir);
        write(dir, "g.txt", "g new\n");
    }
    git_ok(&git_dir, &["add", "g.txt"]);
    rig.native
        .stage_cancellable(&location(&native_dir), &[plain("g.txt")], &Cancel::new())
        .expect("the engine stages g");
    for dir in [&git_dir, &native_dir] {
        git_ok(dir, &["update-index", "--no-assume-unchanged", "f"]);
    }
    let (git_size, native_size) = (index_size(&git_dir, "f"), index_size(&native_dir, "f"));
    assert_eq!(native_size, git_size, "the size of f in the index: Git {git_size}, the engine {native_size}");
    assert_eq!(
        git_ok(&native_dir, &["status", "--porcelain"]),
        git_ok(&git_dir, &["status", "--porcelain"]),
        "the status after the flag is cleared"
    );
    assert_eq!(git_size, 0, "Git smudges the racy entry");
}

/// The sizes `ls-files --debug` shows for every entry, in the index's order.
fn index_sizes(dir: &Path) -> Vec<(String, u64)> {
    let text = git_ok(dir, &["ls-files", "--debug"]);
    let mut path = String::new();
    let mut sizes = Vec::new();
    for line in text.lines() {
        if !line.starts_with(' ') {
            path = line.to_string();
        } else if let Some(rest) = line.trim_start().strip_prefix("size: ") {
            sizes.push((path.clone(), rest.split('\t').next().unwrap().trim().parse().unwrap()));
        }
    }
    sizes
}

/// Git marks every file a checkout writes as up to date, with the stat of the file as written
/// (`checkout_entry` -> `update_ce_after_write`), so its index write never looks at it again. Under line-end conversion
/// the file is longer than the content the entry names: an index write that reads such a file back and hashes it as it
/// is finds another blob and smudges the entry (size 0), which Git's index does not show, and every later status then
/// reads the file again.
#[test]
fn the_files_a_switch_wrote_keep_their_size_in_the_index_like_git_does() {
    for case in ["core.autocrlf=true", "*.txt text eol=crlf"] {
        let rig = Rig::based("switch-conversion");
        if !case.starts_with("core.") {
            rig.both(|dir| write(dir, ".gitattributes", "*.txt text eol=crlf\n"));
            rig.commit_all("attributes", T0 + 50);
        }
        rig.both(|dir| {
            git_ok(dir, &["switch", "-q", "-c", "conv"]);
            write(dir, "a.txt", "a changed\non two lines\n");
            write(dir, "new1.txt", "one\ntwo\n");
            write(dir, "new2.txt", "three\nfour\nfive\n");
        });
        rig.commit_all("conv", T0 + 100);
        rig.both(|dir| {
            git_ok(dir, &["switch", "-q", "main"]);
        });
        if case.starts_with("core.") {
            rig.config("core.autocrlf", "true");
        }
        // an index file older than every file the switch writes: all of them are racy, whatever the clock does
        let long_ago = SystemTime::now() - Duration::from_secs(3600);
        for dir in [&rig.pair.git, &rig.pair.native] {
            std::fs::File::options()
                .write(true)
                .open(dir.join(".git").join("index"))
                .unwrap()
                .set_modified(long_ago)
                .unwrap();
        }
        git_ok(&rig.pair.git, &["switch", "-q", "conv"]);
        sgd_core::native_write::switch_branch(&rig.native, &location(&rig.pair.native), "conv", &Cancel::new())
            .expect("the engine switches to conv");
        let (git_sizes, native_sizes) = (index_sizes(&rig.pair.git), index_sizes(&rig.pair.native));
        assert_eq!(native_sizes, git_sizes, "{case}: the sizes the index records");
        for written in ["a.txt", "new1.txt", "new2.txt"] {
            let size = native_sizes.iter().find(|(path, _)| path == written).map(|(_, size)| *size);
            assert!(size.is_some_and(|size| size > 0), "{case}: {written} has size {size:?} in {native_sizes:?}");
        }
        assert_eq!(
            git_ok(&rig.pair.native, &["status", "--porcelain"]),
            git_ok(&rig.pair.git, &["status", "--porcelain"]),
            "{case}: the status"
        );
    }
}

/// A racy file the write did not stat (a switch's untouched entry, the entry of an undo) is compared as `git add` reads
/// it: a CRLF file under `core.autocrlf=true` is clean, so Git's index keeps its size; the raw bytes are another blob
/// than the entry's, and a smudge on them made the size 0.
#[test]
fn a_racy_converted_file_a_switch_or_an_undo_did_not_write_keeps_its_size_like_git_does() {
    for action in ["switch", "undo"] {
        let rig = Rig::based("racy-untouched-conversion");
        rig.config("core.autocrlf", "true");
        rig.both(|dir| std::fs::write(dir.join("k.txt"), b"keep\r\nthis\r\n").unwrap());
        rig.commit_all("k", T0 + 40);
        rig.both(|dir| {
            git_ok(dir, &["switch", "-q", "-c", "conv"]);
            write(dir, "a.txt", "a changed\non two lines\n");
        });
        rig.commit_all("conv", T0 + 50);
        let long_ago = SystemTime::now() - Duration::from_secs(3600);
        match action {
            "switch" => {
                rig.both(|dir| {
                    git_ok(dir, &["switch", "-q", "main"]);
                });
                for dir in [&rig.pair.git, &rig.pair.native] {
                    // k.txt is not written by the switch to conv, and its entry is racy against an index file this old
                    std::fs::File::options()
                        .write(true)
                        .open(dir.join(".git").join("index"))
                        .unwrap()
                        .set_modified(long_ago)
                        .unwrap();
                }
                git_ok(&rig.pair.git, &["switch", "-q", "conv"]);
                sgd_core::native_write::switch_branch(&rig.native, &location(&rig.pair.native), "conv", &Cancel::new())
                    .expect("the engine switches to conv");
            }
            _ => {
                for dir in [&rig.pair.git, &rig.pair.native] {
                    std::fs::File::options()
                        .write(true)
                        .open(dir.join(".git").join("index"))
                        .unwrap()
                        .set_modified(long_ago)
                        .unwrap();
                }
                let head = head_id(&rig.pair.git);
                rig.oracle.undo_commit_with_placement(&location(&rig.pair.git), "conv", &head).expect("Git undoes");
                let head = head_id(&rig.pair.native);
                sgd_core::native_write::undo_commit(
                    &rig.native,
                    &location(&rig.pair.native),
                    "conv",
                    &head,
                    &Cancel::new(),
                )
                .expect("the engine undoes");
            }
        }
        let (git_sizes, native_sizes) = (index_sizes(&rig.pair.git), index_sizes(&rig.pair.native));
        assert_eq!(native_sizes, git_sizes, "{action}: the sizes the index records");
        let k = native_sizes.iter().find(|(path, _)| path == "k.txt").map(|(_, size)| *size);
        assert_eq!(k, Some(12), "{action}: k.txt keeps the size of the file on disk in {native_sizes:?}");
        assert_eq!(
            git_ok(&rig.pair.native, &["status", "--porcelain"]),
            git_ok(&rig.pair.git, &["status", "--porcelain"]),
            "{action}: the status"
        );
    }
}

/// An edit hidden behind a clean-looking entry is a lost change. Git smudges a racy entry whether or not the blob it
/// names is in the object store (it compares the file's content with the entry's id, and then writes size 0). An index
/// that belongs to a repository refuses to add an entry whose blob is missing, so a smudge that went through it left
/// the entry as it was and the edit showed as nothing (Git ` M`, the engine clean).
#[test]
fn a_racy_entry_whose_blob_is_missing_is_smudged_like_git_does() {
    let rig = Rig::based("racy-missing-blob");
    let (git_dir, native_dir) = (rig.pair.git.clone(), rig.pair.native.clone());
    for dir in [&git_dir, &native_dir] {
        // the change time moves when the file's times are set below; where a second passes between that and the `add`,
        // neither Git nor the engine takes the file for the entry's, in one copy and not the other
        git_ok(dir, &["config", "core.trustctime", "false"]);
        write(dir, "f", "bbbb");
        git_ok(dir, &["add", "f"]);
        let id = git_ok(dir, &["rev-parse", ":f"]).trim().to_string();
        let second = index_mtime_second(dir, "f");
        write(dir, "f", "cccc");
        let when = UNIX_EPOCH + Duration::from_secs(second);
        for path in [dir.join("f"), dir.join(".git").join("index")] {
            std::fs::File::options().write(true).open(path).unwrap().set_modified(when).unwrap();
        }
        let loose = dir.join(".git").join("objects").join(&id[..2]).join(&id[2..]);
        let mut permissions = std::fs::metadata(&loose).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        std::fs::set_permissions(&loose, permissions).unwrap();
        std::fs::remove_file(&loose).unwrap();
        write(dir, "g.txt", "g new\n");
    }
    git_ok(&git_dir, &["add", "g.txt"]);
    rig.native
        .stage_cancellable(&location(&native_dir), &[plain("g.txt")], &Cancel::new())
        .expect("the engine stages g");
    let (git_status, native_status) = (
        git_ok(&git_dir, &["status", "--porcelain", "--", "f"]),
        git_ok(&native_dir, &["status", "--porcelain", "--", "f"]),
    );
    assert_eq!(
        native_status, git_status,
        "the status of f after the write: Git {git_status:?}, the engine {native_status:?}"
    );
    assert_eq!(index_size(&native_dir, "f"), index_size(&git_dir, "f"));
}

/// A racy entry of a file that line-end conversion makes longer than its blob is clean when the file is read as `git add`
/// reads it, so Git's index write leaves its size. A commit that compared the raw bytes found another blob and smudged
/// it (size 0), and every later status read the file again.
#[test]
fn a_commit_keeps_the_size_of_a_converted_racy_file_like_git_does() {
    let rig = Rig::based("racy-converted-commit");
    rig.config("core.autocrlf", "true");
    for dir in [&rig.pair.git, &rig.pair.native] {
        write(dir, "conv.txt", "one\r\ntwo\r\n");
        git_ok(dir, &["add", "conv.txt"]);
        write(dir, "g.txt", "g new\n");
        git_ok(dir, &["add", "g.txt"]);
        // the file and the index file are dated to the whole second the entry recorded: the entry is racy
        let when = UNIX_EPOCH + Duration::from_secs(index_mtime_second(dir, "conv.txt"));
        for path in [dir.join("conv.txt"), dir.join(".git").join("index")] {
            std::fs::File::options().write(true).open(path).unwrap().set_modified(when).unwrap();
        }
    }
    let (oracle, native) = commit_pair(&rig.pair, "commit with a racy converted file", T0 + 900);
    assert!(oracle.ok(), "{}", oracle.text());
    native.expect("the engine commits");
    let (git_size, native_size) = (index_size(&rig.pair.git, "conv.txt"), index_size(&rig.pair.native, "conv.txt"));
    assert_eq!(git_size, 10, "Git leaves the size of the converted file");
    assert_eq!(
        native_size, git_size,
        "the size of conv.txt after the commit: Git {git_size}, the engine {native_size}"
    );
}
