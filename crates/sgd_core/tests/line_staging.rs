//! Staging and unstaging single lines (`Git::apply_lines`), against real Git in disposable repositories. Every case
//! is set up twice: the app stages the picked lines in one repository, and Git applies a hand-written patch of the
//! expected result with `git apply --cached` in the other. Both must then agree on `git diff --cached`, `git diff`,
//! `git ls-files -s` and `git status`.

mod common;

use common::{Sandbox, run};
use sgd_core::{DiffKind, DiffRequest, Git, LinePick, PatchLine, PatchLineKind, PickedLine, RepositoryLocation};
use std::path::{Path, PathBuf};
use std::process::Stdio;

/// Runs the test's Git with bytes on standard input and returns its exit code, output and error.
fn run_bytes(directory: &Path, input: Option<&[u8]>, args: &[&str]) -> (i32, Vec<u8>, String) {
    use std::io::Write;
    let mut command = common::command();
    command.current_dir(directory).args(args).env("LC_ALL", "C");
    command
        .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let mut child = command.spawn().expect("start git");
    if let Some(input) = input {
        child.stdin.take().unwrap().write_all(input).unwrap();
    }
    let output = child.wait_with_output().unwrap();
    (output.status.code().unwrap_or(-1), output.stdout, String::from_utf8_lossy(&output.stderr).into_owned())
}

/// `git apply --cached [--reverse]` of a hand-written patch: the expected result.
fn apply_expected(directory: &Path, patch: &[u8]) {
    let (code, _, error) = run_bytes(directory, Some(patch), &["apply", "--cached", "-"]);
    assert_eq!(code, 0, "the expected patch does not apply: {error}");
}

/// What the index and the working tree look like: the staged and unstaged patches, the index entries and the status.
fn state(directory: &Path) -> Vec<Vec<u8>> {
    [
        &["diff", "--cached", "--no-color", "--no-ext-diff"][..],
        &["diff", "--no-color", "--no-ext-diff"],
        &["ls-files", "-s"],
        &["status", "--porcelain=v1", "--untracked-files=all"],
    ]
    .iter()
    .map(|args| run_bytes(directory, None, args).1)
    .collect()
}

fn assert_same_state(actual: &Path, expected: &Path) {
    let (actual, expected) = (state(actual), state(expected));
    let names = ["git diff --cached", "git diff", "git ls-files -s", "git status"];
    for ((name, actual), expected) in names.iter().zip(&actual).zip(&expected) {
        assert_eq!(
            String::from_utf8_lossy(actual),
            String::from_utf8_lossy(expected),
            "{name} differs from the expected result"
        );
        assert_eq!(actual, expected, "{name} differs from the expected result (bytes)");
    }
}

/// Two repositories with the same history and changes: `app` for `apply_lines`, `git` for the expected patch.
struct Twins {
    _sandbox: Sandbox,
    app: PathBuf,
    git: PathBuf,
}

fn twins(name: &str, autocrlf: bool, setup: impl Fn(&Sandbox, &Path)) -> Twins {
    let sandbox = Sandbox::new(name);
    let app = sandbox.init_with("app", autocrlf);
    let git = sandbox.init_with("git", autocrlf);
    setup(&sandbox, &app);
    setup(&sandbox, &git);
    Twins { _sandbox: sandbox, app, git }
}

fn location(git: &Git, directory: &Path) -> RepositoryLocation {
    git.open(directory).unwrap()
}

fn request(directory: &Path, path: &str, old_path: Option<&str>, kind: DiffKind) -> DiffRequest {
    DiffRequest {
        directory: directory.to_path_buf(),
        path: path.to_string(),
        old_path: old_path.map(str::to_string),
        kind,
        commit: None,
        parent: None,
        ignore_whitespace: false,
        full_context: false,
    }
}

/// The text the comparison shows for a patch line (`sgd_model::Row::text`): no marker, no final CR, tabs expanded.
fn shown(line: &PatchLine) -> String {
    let body = line.text.get(1..).unwrap_or("");
    let body = body.strip_suffix('\r').unwrap_or(body);
    let mut out = String::new();
    let mut column = 0;
    for c in body.chars() {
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

/// The comparison as the app reads it, and the lines `wanted` picks from it (by kind and shown text).
fn pick(git: &Git, location: &RepositoryLocation, request: &DiffRequest, wanted: &[(char, &str)]) -> LinePick {
    let lines = git.patch(location, request).unwrap();
    let mut pick = LinePick::default();
    for (kind, text) in wanted {
        let line = lines
            .iter()
            .find(|line| {
                let matches_kind = match kind {
                    '-' => line.kind == PatchLineKind::Removed,
                    _ => line.kind == PatchLineKind::Added,
                };
                matches_kind && shown(line) == *text
            })
            .unwrap_or_else(|| panic!("no {kind} line {text:?} in the comparison"));
        if *kind == '-' {
            pick.removed.push(PickedLine { number: line.old_line.unwrap(), text: shown(line) });
        } else {
            pick.added.push(PickedLine { number: line.new_line.unwrap(), text: shown(line) });
        }
    }
    pick
}

fn stage(twins: &Twins, path: &str, kind: DiffKind, wanted: &[(char, &str)]) {
    let git = common::native([]);
    let location = location(&git, &twins.app);
    let request = request(&twins.app, path, None, kind);
    let pick = pick(&git, &location, &request, wanted);
    git.apply_lines(&location, &request, &pick).unwrap();
}

fn commit_file(sandbox: &Sandbox, directory: &Path, path: &str, content: &[u8]) {
    sandbox.write_bytes(directory, path, content);
    sandbox.commit(directory, "base");
}

const FIVE: &str = "one\ntwo\nthree\nfour\nfive\n";
const FIVE_CHANGED: &str = "one\nTWO\nthree\nfour-a\nfour-b\nfive\n";

#[test]
fn staging_part_of_a_hunk_keeps_the_rest_unstaged() {
    let twins = twins("lines_partial", false, |sandbox, dir| {
        commit_file(sandbox, dir, "f.txt", FIVE.as_bytes());
        sandbox.write(dir, "f.txt", FIVE_CHANGED);
    });
    stage(&twins, "f.txt", DiffKind::Worktree, &[('-', "two"), ('+', "TWO"), ('+', "four-b")]);
    apply_expected(
        &twins.git,
        b"diff --git a/f.txt b/f.txt\n--- a/f.txt\n+++ b/f.txt\n@@ -1,5 +1,6 @@\n one\n-two\n+TWO\n three\n four\n\
          +four-b\n five\n",
    );
    assert_same_state(&twins.app, &twins.git);
}

fn numbered(lines: usize, changed: &[(usize, &str)]) -> String {
    (1..=lines)
        .map(|n| match changed.iter().find(|(at, _)| *at == n) {
            Some((_, text)) => format!("{text}\n"),
            None => format!("line {n}\n"),
        })
        .collect()
}

#[test]
fn lines_from_several_hunks_are_staged_with_recounted_headers() {
    let twins = twins("lines_hunks", false, |sandbox, dir| {
        commit_file(sandbox, dir, "f.txt", numbered(40, &[]).as_bytes());
        // Three hunks: lines 3, 20 and 37 replaced; line 20 also gains a line after it.
        let changed = numbered(40, &[(3, "THREE"), (20, "TWENTY\nline 20.5"), (37, "THIRTY-SEVEN")]);
        sandbox.write(dir, "f.txt", &changed);
    });
    // The first hunk's addition and the third hunk's removal; nothing of the second.
    stage(&twins, "f.txt", DiffKind::Worktree, &[('+', "THREE"), ('-', "line 37")]);
    apply_expected(
        &twins.git,
        b"diff --git a/f.txt b/f.txt\n--- a/f.txt\n+++ b/f.txt\n\
          @@ -1,6 +1,7 @@\n line 1\n line 2\n line 3\n+THREE\n line 4\n line 5\n line 6\n\
          @@ -34,7 +35,6 @@\n line 34\n line 35\n line 36\n-line 37\n line 38\n line 39\n line 40\n",
    );
    assert_same_state(&twins.app, &twins.git);
}

#[test]
fn a_selection_crossing_two_adjacent_hunks_stages_both_parts() {
    let twins = twins("lines_adjacent", false, |sandbox, dir| {
        commit_file(sandbox, dir, "f.txt", numbered(20, &[]).as_bytes());
        // Lines 5 and 13 replaced: seven unchanged lines between them, so Git prints two hunks that touch.
        sandbox.write(dir, "f.txt", &numbered(20, &[(5, "FIVE"), (13, "THIRTEEN")]));
    });
    let git = common::native([]);
    let location = location(&git, &twins.app);
    let request = request(&twins.app, "f.txt", None, DiffKind::Worktree);
    let hunks = git.patch(&location, &request).unwrap().iter().filter(|l| l.kind == PatchLineKind::Hunk).count();
    assert_eq!(hunks, 2, "the fixture makes two hunks");
    // The end of the first hunk (its addition) and the start of the second (its removal).
    stage(&twins, "f.txt", DiffKind::Worktree, &[('+', "FIVE"), ('-', "line 13")]);
    apply_expected(
        &twins.git,
        b"diff --git a/f.txt b/f.txt\n--- a/f.txt\n+++ b/f.txt\n\
          @@ -2,7 +2,8 @@\n line 2\n line 3\n line 4\n line 5\n+FIVE\n line 6\n line 7\n line 8\n\
          @@ -10,7 +11,6 @@\n line 10\n line 11\n line 12\n-line 13\n line 14\n line 15\n line 16\n",
    );
    assert_same_state(&twins.app, &twins.git);
}

#[test]
fn the_first_and_the_last_line_of_a_file() {
    let twins = twins("lines_edges", false, |sandbox, dir| {
        commit_file(sandbox, dir, "f.txt", numbered(12, &[]).as_bytes());
        sandbox.write(dir, "f.txt", &numbered(12, &[(1, "FIRST"), (12, "LAST")]));
    });
    // The new first line (the old one stays) and the removal of the old last line (the new one is not added).
    stage(&twins, "f.txt", DiffKind::Worktree, &[('+', "FIRST"), ('-', "line 12")]);
    let expected = [
        "diff --git a/f.txt b/f.txt\n--- a/f.txt\n+++ b/f.txt\n",
        "@@ -1,4 +1,5 @@\n line 1\n+FIRST\n line 2\n line 3\n line 4\n",
        "@@ -9,4 +10,3 @@\n line 9\n line 10\n line 11\n-line 12\n",
    ];
    apply_expected(&twins.git, expected.concat().as_bytes());
    assert_same_state(&twins.app, &twins.git);
}

#[test]
fn crlf_lines_keep_their_carriage_returns() {
    let twins = twins("lines_crlf", false, |sandbox, dir| {
        commit_file(sandbox, dir, "w.txt", b"a\r\nb\r\nc\r\n");
        sandbox.write_bytes(dir, "w.txt", b"a\r\nB\r\nc\r\nd\r\n");
    });
    stage(&twins, "w.txt", DiffKind::Worktree, &[('+', "B")]);
    apply_expected(
        &twins.git,
        b"diff --git a/w.txt b/w.txt\n--- a/w.txt\n+++ b/w.txt\n@@ -1,3 +1,4 @@\n a\r\n b\r\n+B\r\n c\r\n",
    );
    assert_same_state(&twins.app, &twins.git);
    let staged = run_bytes(&twins.app, None, &["show", ":w.txt"]).1;
    assert_eq!(staged, b"a\r\nb\r\nB\r\nc\r\n");
}

#[test]
fn a_line_added_after_a_last_line_without_newline_gives_it_one() {
    let twins = twins("lines_eol_added", false, |sandbox, dir| {
        commit_file(sandbox, dir, "e.txt", b"a\nb");
        sandbox.write_bytes(dir, "e.txt", b"a\nb\nc");
    });
    // Only the new last line: "b" must gain its newline, or "c" would be glued to it.
    stage(&twins, "e.txt", DiffKind::Worktree, &[('+', "c")]);
    apply_expected(
        &twins.git,
        b"diff --git a/e.txt b/e.txt\n--- a/e.txt\n+++ b/e.txt\n@@ -1,2 +1,3 @@\n a\n-b\n\\ No newline at end of file\n\
          +b\n+c\n\\ No newline at end of file\n",
    );
    assert_same_state(&twins.app, &twins.git);
    assert_eq!(run_bytes(&twins.app, None, &["show", ":e.txt"]).1, b"a\nb\nc");
}

#[test]
fn staging_only_the_newline_of_a_last_line() {
    let twins = twins("lines_eol_pair", false, |sandbox, dir| {
        commit_file(sandbox, dir, "e.txt", b"a\nb");
        sandbox.write_bytes(dir, "e.txt", b"a\nb\nc\n");
    });
    // "b" gains its newline (its removed and added line, as a split row picks them); "c" stays unstaged.
    stage(&twins, "e.txt", DiffKind::Worktree, &[('-', "b"), ('+', "b")]);
    apply_expected(
        &twins.git,
        b"diff --git a/e.txt b/e.txt\n--- a/e.txt\n+++ b/e.txt\n@@ -1,2 +1,2 @@\n a\n-b\n\\ No newline at end of file\n+b\n",
    );
    assert_same_state(&twins.app, &twins.git);
}

#[test]
fn a_new_last_line_without_newline() {
    let twins = twins("lines_eol_new", false, |sandbox, dir| {
        commit_file(sandbox, dir, "e.txt", b"a\nb\n");
        sandbox.write_bytes(dir, "e.txt", b"a\nx\nb\nc");
    });
    stage(&twins, "e.txt", DiffKind::Worktree, &[('+', "c")]);
    apply_expected(
        &twins.git,
        b"diff --git a/e.txt b/e.txt\n--- a/e.txt\n+++ b/e.txt\n@@ -1,2 +1,3 @@\n a\n b\n+c\n\\ No newline at end of file\n",
    );
    assert_same_state(&twins.app, &twins.git);
}

#[test]
fn tabs_and_bytes_that_are_not_utf8_pass_through() {
    let twins = twins("lines_bytes", false, |sandbox, dir| {
        commit_file(sandbox, dir, "l.txt", b"caf\xe9\n\tindented\nend\n");
        sandbox.write_bytes(dir, "l.txt", b"caf\xe9 au lait\n\tindented\n\t\tdeeper\nend\n");
    });
    // The comparison shows the Latin-1 byte as U+FFFD and the tabs as spaces; the index gets the bytes.
    stage(&twins, "l.txt", DiffKind::Worktree, &[('+', "        deeper"), ('-', "caf\u{fffd}")]);
    apply_expected(
        &twins.git,
        b"diff --git a/l.txt b/l.txt\n--- a/l.txt\n+++ b/l.txt\n@@ -1,3 +1,3 @@\n-caf\xe9\n \tindented\n+\t\tdeeper\n end\n",
    );
    assert_same_state(&twins.app, &twins.git);
    assert_eq!(run_bytes(&twins.app, None, &["show", ":l.txt"]).1, b"\tindented\n\t\tdeeper\nend\n");
}

#[test]
fn lines_of_a_new_file_are_staged_as_git_add_n_then_add_p_would() {
    let twins = twins("lines_untracked", false, |sandbox, dir| {
        sandbox.commit(dir, "base");
        sandbox.write(dir, "dir/n.txt", "x\ny\nz\n");
    });
    stage(&twins, "dir/n.txt", DiffKind::Untracked, &[('+', "y"), ('+', "z")]);
    run(&twins.git, &["add", "--intent-to-add", "--", "dir/n.txt"]);
    apply_expected(
        &twins.git,
        b"diff --git a/dir/n.txt b/dir/n.txt\nnew file mode 100644\n--- /dev/null\n+++ b/dir/n.txt\n@@ -0,0 +1,2 @@\n+y\n+z\n",
    );
    assert_same_state(&twins.app, &twins.git);
    let status = String::from_utf8(state(&twins.app)[3].clone()).unwrap();
    assert!(status.contains("AM dir/n.txt"), "{status}");
}

#[test]
fn a_new_crlf_file_is_normalized_as_git_add_would_with_autocrlf() {
    let twins = twins("lines_untracked_crlf", true, |sandbox, dir| {
        sandbox.commit(dir, "base");
        sandbox.write_bytes(dir, "w.txt", b"a\r\nb\r\nc\r\n");
    });
    stage(&twins, "w.txt", DiffKind::Untracked, &[('+', "a"), ('+', "c")]);
    run(&twins.git, &["add", "--intent-to-add", "--", "w.txt"]);
    apply_expected(
        &twins.git,
        b"diff --git a/w.txt b/w.txt\nnew file mode 100644\n--- /dev/null\n+++ b/w.txt\n@@ -0,0 +1,2 @@\n+a\n+c\n",
    );
    assert_same_state(&twins.app, &twins.git);
    assert_eq!(run_bytes(&twins.app, None, &["show", ":w.txt"]).1, b"a\nc\n");
}

#[test]
fn an_untracked_pick_respects_the_files_line_ending_attributes() {
    let sandbox = Sandbox::new("lines_attributes");
    let dir = sandbox.init("repo");
    sandbox.write(&dir, ".gitattributes", "*.txt text eol=lf\n");
    let file = sandbox.write_bytes(&dir, "n.txt", b"x\r\ny\r\n");
    let git = common::native([]);
    let location = location(&git, &dir);
    let request = request(&dir, "n.txt", None, DiffKind::Untracked);
    let picked = pick(&git, &location, &request, &[('+', "y")]);
    git.apply_lines(&location, &request, &picked).unwrap();
    assert_eq!(run_bytes(&dir, None, &["show", ":n.txt"]).1, b"y\n");
    assert_eq!(std::fs::read(file).unwrap(), b"x\r\ny\r\n");
}

#[test]
fn a_failed_write_leaves_a_new_file_untracked() {
    let sandbox = Sandbox::new("lines_untracked_undo");
    let dir = sandbox.init("repo");
    sandbox.commit(&dir, "base");
    sandbox.write(&dir, "n.txt", "x\ny\n");
    let git = common::native([]);
    let location = location(&git, &dir);
    let request = request(&dir, "n.txt", None, DiffKind::Untracked);
    let mut wrong = pick(&git, &location, &request, &[('+', "y")]);
    wrong.added[0].text = "not y".into();
    let error = git.apply_lines(&location, &request, &wrong).unwrap_err().to_string();
    assert!(error.contains("changed since it was shown"), "{error}");
    assert_eq!(run(&dir, &["status", "--porcelain"]), "?? n.txt\n");
}

#[test]
fn stale_untracked_pick_preserves_the_version_staged_elsewhere() {
    let sandbox = Sandbox::new("lines_stale_staged");
    let dir = sandbox.init("repo");
    let file = sandbox.write(&dir, "n.txt", "x\ny\n");
    let git = common::native([]);
    let location = location(&git, &dir);
    let request = request(&dir, "n.txt", None, DiffKind::Untracked);
    let picked = pick(&git, &location, &request, &[('+', "y")]);

    // The terminal stages its own version. The next edit leaves that version only in the index.
    sandbox.write(&dir, "n.txt", "staged only\n");
    run(&dir, &["add", "n.txt"]);
    sandbox.write(&dir, "n.txt", "edited\n");
    let before = run(&dir, &["ls-files", "--stage"]);
    let error = git.apply_lines(&location, &request, &picked).unwrap_err().to_string();
    assert_eq!(run(&dir, &["ls-files", "--stage"]), before, "the terminal's staged version must survive");
    assert_eq!(std::fs::read(file).unwrap(), b"edited\n");
    assert!(error.contains("changed since it was shown"), "{error}");
}

#[test]
fn stale_untracked_pick_refuses_a_directory_an_ignored_file_or_an_intent_to_add() {
    let sandbox = Sandbox::new("lines_stale_untracked");
    let git = common::native([]);
    for case in ["directory", "ignored", "intent"] {
        let dir = sandbox.init(case);
        let file = sandbox.write(&dir, "n.txt", "x\ny\n");
        let location = location(&git, &dir);
        let request = request(&dir, "n.txt", None, DiffKind::Untracked);
        let picked = pick(&git, &location, &request, &[('+', "y")]);
        let current = match case {
            "directory" => {
                std::fs::remove_file(file).unwrap();
                sandbox.write(&dir, "n.txt/child", "x\ny\n")
            }
            "ignored" => {
                sandbox.write(&dir, ".gitignore", "n.txt\n");
                file
            }
            _ => {
                run(&dir, &["add", "--intent-to-add", "n.txt"]);
                file
            }
        };
        let before = run(&dir, &["status", "--porcelain", "--untracked-files=all"]);
        let result = git.apply_lines(&location, &request, &picked);
        assert_eq!(run(&dir, &["status", "--porcelain", "--untracked-files=all"]), before, "{case}");
        assert_eq!(std::fs::read(current).unwrap(), b"x\ny\n", "{case}");
        assert!(result.is_err(), "{case}");
    }
}

#[test]
fn an_untracked_pick_treats_the_name_as_a_literal_path() {
    let sandbox = Sandbox::new("lines_literal");
    let dir = sandbox.init("repo");
    sandbox.write(&dir, "a[b] c.txt", "x\ny\n");
    sandbox.write(&dir, "ab c.txt", "other\n");
    let git = common::native([]);
    let location = location(&git, &dir);
    let request = request(&dir, "a[b] c.txt", None, DiffKind::Untracked);
    let picked = pick(&git, &location, &request, &[('+', "y")]);
    git.apply_lines(&location, &request, &picked).unwrap();
    assert_eq!(run(&dir, &["ls-files", "-z"]), "a[b] c.txt\0");
    assert_eq!(run(&dir, &["show", ":a[b] c.txt"]), "y\n");
}

#[test]
fn lines_of_a_deleted_file_and_all_of_it() {
    let twins = twins("lines_deleted", false, |sandbox, dir| {
        commit_file(sandbox, dir, "d.txt", b"x\ny\nz\n");
        std::fs::remove_file(dir.join("d.txt")).unwrap();
    });
    stage(&twins, "d.txt", DiffKind::Worktree, &[('-', "y")]);
    apply_expected(&twins.git, b"diff --git a/d.txt b/d.txt\n--- a/d.txt\n+++ b/d.txt\n@@ -1,3 +1,2 @@\n x\n-y\n z\n");
    assert_same_state(&twins.app, &twins.git);
    // The rest of it: the deletion itself is staged, as `git add -A` (or `git rm --cached`) would.
    stage(&twins, "d.txt", DiffKind::Worktree, &[('-', "x"), ('-', "z")]);
    run(&twins.git, &["rm", "--cached", "--quiet", "--", "d.txt"]);
    assert_same_state(&twins.app, &twins.git);
}

fn unstage(twins: &Twins, path: &str, old_path: Option<&str>, wanted: &[(char, &str)]) {
    let git = common::native([]);
    let location = location(&git, &twins.app);
    let request = request(&twins.app, path, old_path, DiffKind::Index);
    let pick = pick(&git, &location, &request, wanted);
    git.apply_lines(&location, &request, &pick).unwrap();
}

#[test]
fn unstaging_lines_of_a_staged_change() {
    let twins = twins("lines_unstage", false, |sandbox, dir| {
        commit_file(sandbox, dir, "f.txt", FIVE.as_bytes());
        sandbox.write(dir, "f.txt", FIVE_CHANGED);
        run(dir, &["add", "f.txt"]);
    });
    // The extra line goes back to Unstaged; the other changes stay staged.
    unstage(&twins, "f.txt", None, &[('+', "four-b")]);
    apply_expected(
        &twins.git,
        b"diff --git a/f.txt b/f.txt\n--- a/f.txt\n+++ b/f.txt\n@@ -3,4 +3,3 @@\n three\n four-a\n-four-b\n five\n",
    );
    assert_same_state(&twins.app, &twins.git);
    // A removal: "four" comes back into the index next to "four-a".
    unstage(&twins, "f.txt", None, &[('-', "four")]);
    apply_expected(
        &twins.git,
        b"diff --git a/f.txt b/f.txt\n--- a/f.txt\n+++ b/f.txt\n@@ -3,3 +3,4 @@\n three\n+four\n four-a\n five\n",
    );
    assert_same_state(&twins.app, &twins.git);
}

/// Unstages lines of a change whose old last line has no line feed. `left` stays staged, as when Git applies `hunk`.
fn unstage_at_the_end(committed: &str, staged: &str, wanted: &[(char, &str)], hunk: &str, left: &str) {
    let twins = twins("lines_eol_back", false, |sandbox, dir| {
        commit_file(sandbox, dir, "e.txt", committed.as_bytes());
        sandbox.write_bytes(dir, "e.txt", staged.as_bytes());
        run(dir, &["add", "e.txt"]);
    });
    unstage(&twins, "e.txt", None, wanted);
    let patch = format!("diff --git a/e.txt b/e.txt\n--- a/e.txt\n+++ b/e.txt\n{hunk}\\ No newline at end of file\n");
    apply_expected(&twins.git, patch.as_bytes());
    assert_same_state(&twins.app, &twins.git);
    assert_eq!(String::from_utf8_lossy(&run_bytes(&twins.app, None, &["show", ":e.txt"]).1), left);
}

/// It comes back on a line of its own, whether a line that stays staged is next to it or further on.
#[test]
fn unstaging_a_last_line_without_newline_leaves_the_lines_after_it_alone() {
    let hunk = "@@ -1,2 +1,3 @@\n first\n+second\n third\n";
    unstage_at_the_end("first\nsecond", "first\nthird", &[('-', "second")], hunk, "first\nsecond\nthird");
    let hunk = "@@ -1,3 +1,3 @@\n a\n+b\n-c\n d\n";
    unstage_at_the_end("a\nb", "a\nc\nd", &[('-', "b"), ('+', "c")], hunk, "a\nb\nd");
}

#[test]
fn staging_lines_and_unstaging_the_same_lines_restores_the_index() {
    let sandbox = Sandbox::new("lines_round_trip");
    let dir = sandbox.init("repo");
    commit_file(&sandbox, &dir, "f.txt", numbered(30, &[]).as_bytes());
    sandbox.write(&dir, "f.txt", &numbered(30, &[(2, "TWO"), (15, "FIFTEEN\nextra"), (29, "")]));
    let original = state(&dir);
    let wanted = [('-', "line 2"), ('+', "TWO"), ('+', "extra"), ('-', "line 29"), ('+', "")];
    let git = common::native([]);
    let location = location(&git, &dir);
    let staging = request(&dir, "f.txt", None, DiffKind::Worktree);
    git.apply_lines(&location, &staging, &pick(&git, &location, &staging, &wanted)).unwrap();
    assert_ne!(state(&dir), original);
    let unstaging = request(&dir, "f.txt", None, DiffKind::Index);
    git.apply_lines(&location, &unstaging, &pick(&git, &location, &unstaging, &wanted)).unwrap();
    assert_eq!(state(&dir), original, "the index is back where it was");
}

#[test]
fn unstaging_lines_of_a_staged_new_file_and_all_of_it() {
    let twins = twins("lines_unstage_new", false, |sandbox, dir| {
        sandbox.commit(dir, "base");
        sandbox.write(dir, "n.txt", "x\ny\nz\n");
        run(dir, &["add", "n.txt"]);
    });
    unstage(&twins, "n.txt", None, &[('+', "y")]);
    apply_expected(&twins.git, b"diff --git a/n.txt b/n.txt\n--- a/n.txt\n+++ b/n.txt\n@@ -1,3 +1,2 @@\n x\n-y\n z\n");
    assert_same_state(&twins.app, &twins.git);
    // All that is left: the file is no longer staged at all.
    unstage(&twins, "n.txt", None, &[('+', "x"), ('+', "z")]);
    run(&twins.git, &["rm", "--cached", "--force", "--quiet", "--", "n.txt"]);
    assert_same_state(&twins.app, &twins.git);
    assert!(String::from_utf8(state(&twins.app)[3].clone()).unwrap().contains("?? n.txt"));
}

#[test]
fn unstaging_lines_of_a_staged_deletion_brings_them_back() {
    let twins = twins("lines_unstage_deleted", false, |sandbox, dir| {
        commit_file(sandbox, dir, "d.txt", b"x\ny\nz\n");
        run(dir, &["rm", "--quiet", "d.txt"]);
    });
    unstage(&twins, "d.txt", None, &[('-', "x"), ('-', "z")]);
    apply_expected(
        &twins.git,
        b"diff --git a/d.txt b/d.txt\nnew file mode 100644\n--- /dev/null\n+++ b/d.txt\n@@ -0,0 +1,2 @@\n+x\n+z\n",
    );
    assert_same_state(&twins.app, &twins.git);
}

#[test]
fn unstaging_lines_of_a_staged_rename_keeps_the_rename() {
    let twins = twins("lines_unstage_rename", false, |sandbox, dir| {
        commit_file(sandbox, dir, "old.txt", numbered(10, &[]).as_bytes());
        run(dir, &["mv", "old.txt", "new name.txt"]);
        sandbox.write(dir, "new name.txt", &numbered(10, &[(4, "FOUR"), (9, "NINE")]));
        run(dir, &["add", "new name.txt"]);
    });
    unstage(&twins, "new name.txt", Some("old.txt"), &[('-', "line 9"), ('+', "NINE")]);
    apply_expected(
        &twins.git,
        b"diff --git a/new name.txt b/new name.txt\n--- a/new name.txt\t\n+++ b/new name.txt\t\n\
          @@ -6,5 +6,5 @@\n line 6\n line 7\n line 8\n-NINE\n+line 9\n line 10\n",
    );
    assert_same_state(&twins.app, &twins.git);
    let status = String::from_utf8(state(&twins.app)[3].clone()).unwrap();
    assert!(status.contains("RM old.txt -> \"new name.txt\""), "{status}");
}

#[test]
fn a_staged_mode_change_stays_staged_when_lines_are_unstaged() {
    let twins = twins("lines_mode", false, |sandbox, dir| {
        commit_file(sandbox, dir, "s.sh", b"echo one\necho two\n");
        sandbox.write(dir, "s.sh", "echo one\necho TWO\necho three\n");
        run(dir, &["add", "s.sh"]);
        run(dir, &["update-index", "--chmod=+x", "s.sh"]);
    });
    unstage(&twins, "s.sh", None, &[('+', "echo three")]);
    apply_expected(
        &twins.git,
        b"diff --git a/s.sh b/s.sh\n--- a/s.sh\n+++ b/s.sh\n@@ -1,3 +1,2 @@\n echo one\n echo TWO\n-echo three\n",
    );
    assert_same_state(&twins.app, &twins.git);
    assert!(run(&twins.app, &["ls-files", "-s", "s.sh"]).starts_with("100755 "), "the mode stays staged");
}

#[cfg(unix)]
#[test]
fn an_unstaged_mode_change_is_left_out_as_add_p_leaves_it() {
    use std::os::unix::fs::PermissionsExt;
    let twins = twins("lines_mode_worktree", false, |sandbox, dir| {
        run(dir, &["config", "core.fileMode", "true"]);
        commit_file(sandbox, dir, "s.sh", b"echo one\n");
        sandbox.write(dir, "s.sh", "echo one\necho two\n");
        std::fs::set_permissions(dir.join("s.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    });
    stage(&twins, "s.sh", DiffKind::Worktree, &[('+', "echo two")]);
    apply_expected(
        &twins.git,
        b"diff --git a/s.sh b/s.sh\n--- a/s.sh\n+++ b/s.sh\n@@ -1,1 +1,2 @@\n echo one\n+echo two\n",
    );
    assert_same_state(&twins.app, &twins.git);
    assert!(run(&twins.app, &["ls-files", "-s", "s.sh"]).starts_with("100644 "));
}

#[test]
fn a_file_that_changed_since_it_was_shown_is_refused_and_nothing_is_staged() {
    let sandbox = Sandbox::new("lines_changed");
    let dir = sandbox.init("repo");
    commit_file(&sandbox, &dir, "f.txt", FIVE.as_bytes());
    sandbox.write(&dir, "f.txt", FIVE_CHANGED);
    let git = common::native([]);
    let location = location(&git, &dir);
    let request = request(&dir, "f.txt", None, DiffKind::Worktree);
    let picked = pick(&git, &location, &request, &[('+', "four-b")]);
    // Someone edits the file before Stage is pressed: line 5 is something else now.
    sandbox.write(&dir, "f.txt", "one\nTWO\nthree\nfour-a\nfour-c\nfive\n");
    let error = git.apply_lines(&location, &request, &picked).unwrap_err().to_string();
    assert!(error.contains("f.txt changed since it was shown"), "{error}");
    assert_eq!(run(&dir, &["diff", "--cached"]), "", "nothing is staged");
}

#[test]
fn binary_files_and_conflicts_are_refused() {
    let sandbox = Sandbox::new("lines_refused");
    let dir = sandbox.init("repo");
    commit_file(&sandbox, &dir, "b.bin", b"a\0b\n");
    sandbox.write_bytes(&dir, "b.bin", b"a\0c\n");
    let git = common::native([]);
    let location = location(&git, &dir);
    let pick = LinePick { removed: Vec::new(), added: vec![PickedLine { number: 1, text: "a".into() }] };
    let error = git.apply_lines(&location, &request(&dir, "b.bin", None, DiffKind::Worktree), &pick).unwrap_err();
    assert!(error.to_string().contains("binary"), "{error}");
    let error = git.apply_lines(&location, &request(&dir, "b.bin", None, DiffKind::Conflict), &pick).unwrap_err();
    assert!(error.to_string().contains("conflict"), "{error}");
    assert!(
        git.apply_lines(&location, &request(&dir, "b.bin", None, DiffKind::Worktree), &LinePick::default()).is_err()
    );
    assert_eq!(run(&dir, &["diff", "--cached"]), "");
}

/// What is only looked at is read as `git diff` reads it, without the look whether an object is that of its name. What a
/// write is cut from looks: the same diff stages no line.
#[test]
fn lines_of_a_diff_that_only_shows_are_not_staged_from_an_object_under_a_wrong_name() {
    let sandbox = Sandbox::new("lines_wrong_name");
    let dir = sandbox.init("repo");
    commit_file(&sandbox, &dir, "f.txt", b"one\ntwo\n");
    sandbox.write(&dir, "other.txt", "one\nanother\n");
    let loose = |id: &str| dir.join(".git/objects").join(&id[..2]).join(&id[2..]);
    let old = run(&dir, &["rev-parse", "HEAD:f.txt"]).trim().to_string();
    let other = run(&dir, &["hash-object", "-w", "other.txt"]).trim().to_string();
    std::fs::remove_file(dir.join("other.txt")).unwrap();
    let wrong = std::fs::read(loose(&other)).unwrap();
    // (a loose object is read-only)
    std::fs::remove_file(loose(&old)).unwrap();
    std::fs::write(loose(&old), wrong).unwrap();
    sandbox.write(&dir, "f.txt", "one\nthree\n");

    let git = common::native([]);
    let location = location(&git, &dir);
    let request = request(&dir, "f.txt", None, DiffKind::Worktree);
    let shown: Vec<String> =
        git.patch(&location, &request).unwrap().into_iter().map(|line| line.text.to_string()).collect();
    assert!(shown.contains(&"-another".to_string()), "{shown:?}");
    let mut exported = Vec::new();
    git.export_patch(&location, &request, &mut exported, None).unwrap();
    let expected = run_bytes(&dir, None, &["diff", "--no-color", "--no-ext-diff"]).1;
    assert_eq!(String::from_utf8_lossy(&exported), String::from_utf8_lossy(&expected));

    let before = run(&dir, &["ls-files", "-s"]);
    let picked = pick(&git, &location, &request, &[('+', "three")]);
    let refused =
        format!("{:#}", git.apply_lines(&location, &request, &picked).expect_err("not the object of its name"));
    assert!(refused.contains("could not be read"), "{refused}");
    assert_eq!(run(&dir, &["ls-files", "-s"]), before);
}

/// A large file's two sides are read at the same time: the diff is Git's, and of two things that are wrong the old side's
/// is told, as when one is read after the other.
#[test]
fn a_large_diff_is_read_on_two_threads_and_ends_as_on_one() {
    let sandbox = Sandbox::new("lines_large");
    let dir = sandbox.init("repo");
    let old: String = (0..200_000).map(|n| format!("line {n:07} of a file that is large enough\n")).collect();
    commit_file(&sandbox, &dir, "f.txt", old.as_bytes());
    sandbox.write(&dir, "f.txt", &old.replace("line 0100000 ", "line changed "));

    let git = common::native([]);
    let location = location(&git, &dir);
    let request = request(&dir, "f.txt", None, DiffKind::Worktree);
    let mut exported = Vec::new();
    git.export_patch(&location, &request, &mut exported, None).unwrap();
    let expected = run_bytes(&dir, None, &["diff", "--no-color", "--no-ext-diff"]).1;
    assert_eq!(String::from_utf8_lossy(&exported), String::from_utf8_lossy(&expected));

    let id = run(&dir, &["rev-parse", "HEAD:f.txt"]).trim().to_string();
    std::fs::remove_file(dir.join(".git/objects").join(&id[..2]).join(&id[2..])).unwrap();
    let said = format!("{:#}", git.patch(&location, &request).expect_err("the old side is missing"));
    assert!(said.contains(&id) || said.contains("could not be read"), "{said}");
}
