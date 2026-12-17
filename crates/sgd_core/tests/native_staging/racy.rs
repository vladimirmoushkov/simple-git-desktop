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
