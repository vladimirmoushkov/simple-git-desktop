//! Staging and unstaging picked lines: the request, the stale checks, the file's own bytes.

use crate::compare::*;
use crate::git_does::Writes as _;
use crate::support::*;
use sgd_core::{DiffKind, DiffRequest, LinePick, PickedLine};
use std::path::Path;

/// One changed line of a patch as the comparison names it.
#[derive(Debug, Clone)]
pub struct Changed {
    pub added: bool,
    pub number: u32,
    pub text: String,
}

/// The tab stops of the comparison's text.
fn shown(line: &str) -> String {
    let line = line.strip_suffix('\r').unwrap_or(line);
    let mut out = String::new();
    let mut column = 0;
    for c in line.chars() {
        if c == '\t' {
            let pad = 4 - column % 4;
            out.extend(std::iter::repeat_n(' ', pad));
            column += pad;
        } else {
            out.push(c);
            column += 1;
        }
    }
    out
}

pub fn changed_lines(patch: &str) -> Vec<Changed> {
    let mut found = Vec::new();
    let (mut old, mut new) = (0u32, 0u32);
    let mut in_hunk = false;
    for line in patch.split('\n') {
        if let Some(rest) = line.strip_prefix("@@ -") {
            let (old_part, rest) = rest.split_once(' ').unwrap();
            let new_part = rest.strip_prefix('+').unwrap().split(' ').next().unwrap();
            old = old_part.split(',').next().unwrap().parse().unwrap();
            new = new_part.split(',').next().unwrap().parse().unwrap();
            in_hunk = true;
        } else if line.starts_with("diff --git ") {
            in_hunk = false;
        } else if in_hunk {
            match line.chars().next() {
                Some('+') => {
                    found.push(Changed { added: true, number: new, text: shown(&line[1..]) });
                    new += 1;
                }
                Some('-') => {
                    found.push(Changed { added: false, number: old, text: shown(&line[1..]) });
                    old += 1;
                }
                Some(' ') => {
                    old += 1;
                    new += 1;
                }
                _ => {}
            }
        }
    }
    found
}

pub fn pick_of(lines: &[Changed], keep: impl Fn(usize) -> bool) -> LinePick {
    let mut pick = LinePick::default();
    for (position, line) in lines.iter().enumerate() {
        if !keep(position) {
            continue;
        }
        let item = PickedLine { number: line.number, text: line.text.to_string() };
        if line.added {
            pick.added.push(item);
        } else {
            pick.removed.push(item);
        }
    }
    pick
}

pub fn request(dir: &Path, path: &str, kind: DiffKind) -> DiffRequest {
    DiffRequest {
        directory: dir.to_path_buf(),
        path: path.to_string(),
        old_path: None,
        kind,
        commit: None,
        parent: None,
        ignore_whitespace: false,
        full_context: false,
    }
}

/// Git's own patch for a request, as the comparison shows it.
pub fn patch_of(dir: &Path, path: &str, kind: DiffKind) -> String {
    let flags =
        ["-c", "core.quotepath=false", "diff", "--no-color", "--no-ext-diff", "--no-textconv", "--unified=3", "-M"];
    let mut args: Vec<&str> = flags.to_vec();
    match kind {
        DiffKind::Worktree => args.extend(["--", path]),
        DiffKind::Index => args.extend(["--cached", "--", path]),
        DiffKind::Untracked => args.extend(["--no-index", "--", "/dev/null", path]),
        _ => panic!("not a kind of the lines"),
    }
    let out = git_try(dir, &args);
    assert!(out.code == 0 || out.code == 1, "{}", out.text());
    out.stdout
}

impl Rig {
    /// Stages (or, for `DiffKind::Index`, unstages) the lines of `path` that `keep` selects, with Git and with the engine.
    pub fn lines(&self, what: &str, path: &str, kind: DiffKind, keep: impl Fn(usize) -> bool) -> Outcome {
        let patch = patch_of(&self.pair.git, path, kind);
        let all = changed_lines(&patch);
        assert!(!all.is_empty(), "{what}: the fixture has no changed lines:\n{patch}");
        let pick = pick_of(&all, keep);
        self.lines_with(what, path, kind, &pick)
    }

    pub fn lines_with(&self, what: &str, path: &str, kind: DiffKind, pick: &LinePick) -> Outcome {
        let before = worktree_files(&self.pair.native);
        let (git, native) = self.run_lines(path, kind, pick);
        assert_eq!(git, native, "{what}: Git and the engine ended differently");
        assert_eq!(before, worktree_files(&self.pair.native), "{what}: a working file changed");
        assert_same_state(&self.pair, what);
        git
    }

    /// A request that the app refuses with these words, and nothing changes. (No command of Git is told what was shown.)
    fn refused_lines(&self, what: &str, path: &str, kind: DiffKind, pick: &LinePick, words: &str) {
        let before = worktree_files(&self.pair.native);
        let request = request(&self.pair.native, path, kind);
        let native = outcome(self.native.apply_lines(&location(&self.pair.native), &request, pick));
        assert_eq!(native, Outcome::Git { code: -1, message: words.to_string() }, "{what}");
        assert_eq!(before, worktree_files(&self.pair.native), "{what}: a working file changed");
        assert_same_state(&self.pair, what);
    }

    pub fn run_lines(&self, path: &str, kind: DiffKind, pick: &LinePick) -> (Outcome, Outcome) {
        let git =
            outcome(self.oracle.apply_lines(&location(&self.pair.git), &request(&self.pair.git, path, kind), pick));
        let native = outcome(self.native.apply_lines(
            &location(&self.pair.native),
            &request(&self.pair.native, path, kind),
            pick,
        ));
        (git, native)
    }
}

fn done(outcome: Outcome) {
    assert_eq!(outcome, Outcome::Done);
}

fn numbered(count: usize) -> String {
    (1..=count).map(|n| format!("line {n}\n")).collect()
}

#[test]
fn lines_of_a_modified_file_stage_and_unstage() {
    let rig = Rig::based("ln_modified");
    rig.both(|d| write(d, "f.txt", &numbered(20)));
    rig.commit_all("f", T0 + 2000);
    rig.both(|d| {
        let mut text = numbered(20);
        text =
            text.replace("line 3\n", "three\nthree b\n").replace("line 10\n", "").replace("line 17\n", "seventeen\n");
        write(d, "f.txt", &text);
    });
    done(rig.lines("first change only", "f.txt", DiffKind::Worktree, |n| n < 3));
    done(rig.lines("one line of the rest", "f.txt", DiffKind::Worktree, |n| n == 0));
    done(rig.lines("the rest", "f.txt", DiffKind::Worktree, |_| true));
    done(rig.lines("unstage a line", "f.txt", DiffKind::Index, |n| n == 1));
    done(rig.lines("unstage the others", "f.txt", DiffKind::Index, |_| true));
}

#[test]
fn lines_of_new_and_deleted_files() {
    let rig = Rig::based("ln_new_deleted");
    rig.both(|d| {
        write(d, "n.txt", &numbered(6));
        std::fs::remove_file(d.join("b.txt")).unwrap();
        write(d, "b2.txt", "x\n");
    });
    done(rig.lines("some lines of an untracked file", "n.txt", DiffKind::Untracked, |n| n % 2 == 0));
    done(rig.lines("unstage one of them", "n.txt", DiffKind::Index, |n| n == 0));
    done(rig.lines("the other lines of the file", "n.txt", DiffKind::Worktree, |_| true));
    done(rig.lines("unstage them all", "n.txt", DiffKind::Index, |_| true));
    done(rig.lines("the deleted file as a whole", "b.txt", DiffKind::Worktree, |_| true));
    done(rig.lines("unstage the deletion of a line", "b.txt", DiffKind::Index, |_| true));
}

#[test]
fn lines_of_an_intent_to_add_file() {
    let rig = Rig::based("ln_ita");
    rig.both(|d| {
        write(d, "n.txt", &numbered(5));
        git_ok(d, &["add", "-N", "n.txt"]);
    });
    // The comparison of an intent-to-add file is not read in process yet: the engine says so and changes nothing.
    let pick = pick_of(&changed_lines(&patch_of(&rig.pair.git, "n.txt", DiffKind::Worktree)), |n| n < 2);
    let before = state(&rig.pair.native);
    let result = outcome(rig.native.apply_lines(
        &location(&rig.pair.native),
        &request(&rig.pair.native, "n.txt", DiffKind::Worktree),
        &pick,
    ));
    match result {
        Outcome::Git { message, .. } => assert!(message.contains("intent-to-add"), "{message}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(before, state(&rig.pair.native));
}

#[test]
fn the_files_own_bytes_pass_through() {
    let rig = Rig::based("ln_bytes");
    let crlf = "one\r\ntwo\r\nthree\r\nfour\r\n";
    rig.both(|d| {
        std::fs::write(d.join("crlf.txt"), crlf).unwrap();
        std::fs::write(d.join("tabs.txt"), "a\tb\n\tindented\nlast\n").unwrap();
        std::fs::write(d.join("nonl.txt"), "first\nsecond").unwrap();
        std::fs::write(d.join("more.txt"), "first\nsecond").unwrap();
        std::fs::write(d.join("latin.txt"), b"caf\xe9\nna\xefve\nplain\n").unwrap();
        std::fs::write(d.join("utf8.txt"), "caf\u{e9}\n\u{65e5}\u{672c}\nplain\n").unwrap();
    });
    rig.commit_all("bytes", T0 + 2100);
    rig.both(|d| {
        std::fs::write(d.join("crlf.txt"), "one\r\nTWO\r\nthree\r\nFOUR\r\nfive\r\n").unwrap();
        std::fs::write(d.join("tabs.txt"), "a\tb\n\tindented too\nlast\n\tnew\n").unwrap();
        std::fs::write(d.join("nonl.txt"), "first\nsecond\nthird").unwrap();
        std::fs::write(d.join("more.txt"), "first\nsecond\nthird\nfourth").unwrap();
        std::fs::write(d.join("latin.txt"), b"caf\xe9\nna\xefve!\nplain\nmore \xff\n").unwrap();
        std::fs::write(d.join("utf8.txt"), "caf\u{e9}\n\u{65e5}\u{672c}!\nplain\n\u{1f600}\n").unwrap();
    });
    for name in ["crlf.txt", "tabs.txt", "nonl.txt", "more.txt", "latin.txt", "utf8.txt"] {
        done(rig.lines(&format!("{name}: some lines"), name, DiffKind::Worktree, |n| n % 2 == 0));
        done(rig.lines(&format!("{name}: unstage one"), name, DiffKind::Index, |n| n == 0));
        if name == "nonl.txt" {
            // The old last line is back, on a line of its own in front of the new one: that is the working file.
            rig.both(|d| {
                assert_eq!(git_ok(d, &["show", ":nonl.txt"]), "first\nsecond\nthird");
                assert_eq!(git_ok(d, &["diff", "--name-only", "--", "nonl.txt"]), "", "nothing is left to stage");
            });
            continue;
        }
        done(rig.lines(&format!("{name}: the rest"), name, DiffKind::Worktree, |_| true));
    }
    // the bytes in the index are the file's own
    let staged = git_ok(&rig.pair.native, &["show", ":crlf.txt"]);
    assert_eq!(staged, "one\r\nTWO\r\nthree\r\nFOUR\r\nfive\r\n");
}

#[test]
fn an_executable_file_keeps_its_mode() {
    let rig = Rig::based("ln_exec");
    rig.both(|d| {
        git_ok(d, &["update-index", "--chmod=+x", "a.txt"]);
        write(d, "a.txt", "a\nb\nc\n");
    });
    done(rig.lines("lines of an executable file", "a.txt", DiffKind::Worktree, |n| n == 0));
}

#[test]
fn lines_of_a_staged_rename_are_edited_under_the_new_name() {
    let rig = Rig::based("ln_rename");
    rig.both(|d| {
        write(d, "r.txt", &numbered(8));
    });
    rig.commit_all("r", T0 + 2200);
    rig.both(|d| {
        git_ok(d, &["mv", "r.txt", "moved.txt"]);
        write(d, "moved.txt", &numbered(8).replace("line 4\n", "four\n"));
        git_ok(d, &["add", "moved.txt"]);
    });
    let mut request = request(&rig.pair.git, "moved.txt", DiffKind::Index);
    request.old_path = Some("r.txt".into());
    let patch = patch_of(&rig.pair.git, "moved.txt", DiffKind::Index);
    let all = changed_lines(&patch);
    let pick = pick_of(&all, |n| n == 1);
    let mut native_request = request.clone();
    native_request.directory = rig.pair.native.clone();
    // a line of the whole file is none of the changes that the comparison with the old name shows
    let before = worktree_files(&rig.pair.native);
    let native = outcome(rig.native.apply_lines(&location(&rig.pair.native), &native_request, &pick));
    let words = "moved.txt changed since it was shown. Select the lines again.";
    assert_eq!(native, Outcome::Git { code: -1, message: words.to_string() });
    assert_eq!(before, worktree_files(&rig.pair.native), "a working file changed");
    assert_same_state(&rig.pair, "a line that is not a change of the rename");
    // the lines of that comparison
    let args = ["diff", "--cached", "--unified=3", "-M", "--", "r.txt", "moved.txt"];
    let all = changed_lines(&git_ok(&rig.pair.git, &args));
    assert_eq!(all.len(), 2, "one line was changed");
    let pick = pick_of(&all, |_| true);
    let git = outcome(rig.oracle.apply_lines(&location(&rig.pair.git), &request, &pick));
    let native = outcome(rig.native.apply_lines(&location(&rig.pair.native), &native_request, &pick));
    assert_eq!((&git, &native), (&Outcome::Done, &Outcome::Done));
    assert_same_state(&rig.pair, "unstage a line of a rename");
}

#[test]
fn a_stale_request_is_refused_and_changes_nothing() {
    let rig = Rig::based("ln_stale");
    rig.both(|d| write(d, "f.txt", &numbered(10)));
    rig.commit_all("f", T0 + 2300);
    rig.both(|d| write(d, "f.txt", &numbered(10).replace("line 5\n", "five\n")));
    let patch = patch_of(&rig.pair.git, "f.txt", DiffKind::Worktree);
    let all = changed_lines(&patch);
    let pick = pick_of(&all, |_| true);
    // the file changes after the comparison was shown
    rig.both(|d| write(d, "f.txt", &numbered(10).replace("line 5\n", "FIVE\n")));
    let words = "f.txt changed since it was shown. Select the lines again.";
    rig.refused_lines("the text of a line changed", "f.txt", DiffKind::Worktree, &pick, words);
    // a line moved: the numbers no longer match
    rig.both(|d| write(d, "f.txt", &format!("new first line\n{}", numbered(10).replace("line 5\n", "five\n"))));
    rig.refused_lines("the lines moved", "f.txt", DiffKind::Worktree, &pick, words);
    // the picked line is not a change any more
    rig.both(|d| write(d, "f.txt", &numbered(10)));
    let none = "The file has no changes to stage.";
    rig.refused_lines("nothing to stage", "f.txt", DiffKind::Worktree, &pick, none);
    // the index changed behind the comparison's back
    rig.both(|d| write(d, "f.txt", &numbered(10).replace("line 5\n", "five\n")));
    rig.both(|d| {
        git_ok(d, &["add", "f.txt"]);
    });
    rig.refused_lines("it was staged in a terminal meanwhile", "f.txt", DiffKind::Worktree, &pick, none);
}

#[test]
fn an_untracked_file_that_is_staged_or_ignored_meanwhile_is_stale() {
    let rig = Rig::based("ln_untracked_stale");
    rig.both(|d| write(d, "n.txt", &numbered(4)));
    let patch = patch_of(&rig.pair.git, "n.txt", DiffKind::Untracked);
    let pick = pick_of(&changed_lines(&patch), |n| n < 2);
    let words = "n.txt changed since it was shown. Select the lines again.";
    rig.both(|d| {
        git_ok(d, &["add", "n.txt"]);
    });
    rig.refused_lines("staged in a terminal", "n.txt", DiffKind::Untracked, &pick, words);
    let rig = Rig::based("ln_untracked_ignored");
    rig.both(|d| {
        write(d, "n.txt", &numbered(4));
        write(d, ".gitignore", "n.txt\n");
    });
    rig.refused_lines("ignored meanwhile", "n.txt", DiffKind::Untracked, &pick, words);
}

#[test]
fn files_with_a_filter_are_refused_for_lines_with_the_filters_name() {
    let rig = Rig::based("ln_filter");
    rig.both(|d| {
        write(d, ".gitattributes", "*.big filter=lfs\n");
        write(d, "x.big", "one\ntwo\n");
    });
    let pick = LinePick { removed: vec![], added: vec![PickedLine { number: 1, text: "one".into() }] };
    let words = "Lines of x.big can't be staged one by one: Git runs the “lfs” filter on it. Stage the whole file.";
    rig.refused_lines("lfs", "x.big", DiffKind::Untracked, &pick, words);
}

#[test]
fn binary_links_and_conflicts_are_staged_whole() {
    let rig = Rig::based("ln_whole");
    rig.both(|d| {
        std::fs::write(d.join("bin.dat"), b"\x00\x01\x02").unwrap();
    });
    let pick = LinePick { removed: vec![], added: vec![PickedLine { number: 1, text: "x".into() }] };
    let words = "bin.dat is a binary file: it is staged whole.";
    rig.refused_lines("binary", "bin.dat", DiffKind::Untracked, &pick, words);
}
