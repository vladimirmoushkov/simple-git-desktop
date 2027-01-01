//! When two commits are the same change for `Git::list_missing_commits`: what `git rev-list --cherry-mark` says of them.
//!
//! Each row is a folder of its own in one repository. On `main` a commit gives its files the first contents, and a later one the
//! second; on `side` the same with the other two. Git is asked for all rows at once, and so is the engine.

mod common;
#[path = "common/histories.rs"]
mod histories;

use common::{Sandbox, run, run_input};
use sgd_core::{Cancel, Git};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const PLAIN: u32 = 0o100644;
const EXECUTABLE: u32 = 0o100755;
const LINK: u32 = 0o120000;
const SUBMODULE: u32 = 0o160000;

/// The files of a row at one time: path, mode, content (of a submodule: a digit that its id is made of).
type Files = Vec<(String, u32, Vec<u8>)>;

struct Row {
    what: String,
    /// Before and after on `main`, before and after on `side`.
    states: [Files; 4],
    /// What Git says. None: a generated row, for which its answer is taken as it comes.
    is_same: Option<bool>,
}

fn one(path: &str, mode: u32, content: impl AsRef<[u8]>) -> Files {
    vec![(path.to_string(), mode, content.as_ref().to_vec())]
}

fn f(content: impl AsRef<[u8]>) -> Files {
    one("f", PLAIN, content)
}

fn row(what: &str, is_same: bool, main: (Files, Files), side: (Files, Files)) -> Row {
    Row { what: what.to_string(), states: [main.0, main.1, side.0, side.1], is_same: Some(is_same) }
}

const LINES: &str = "1\n2\n3\n4\n5\n6\n7\n";

/// A file that ends with `end` and has `first` far above it.
fn far(first: &str, end: impl AsRef<[u8]>) -> Vec<u8> {
    [first.as_bytes(), b"\n", LINES.as_bytes(), end.as_ref()].concat()
}

/// The last line goes from `old` to `new`, in files that differ far above it.
fn last_line(what: &str, is_same: bool, here: (&str, &str), there: (&str, &str)) -> Row {
    row(what, is_same, (f(far("A", here.0)), f(far("A", here.1))), (f(far("B", there.0)), f(far("B", there.1))))
}

/// The rows where both changes are the same but for what `here` and `there` say of a whole file.
fn whole(what: &str, is_same: bool, here: (Option<&str>, Option<&str>), there: (Option<&str>, Option<&str>)) -> Row {
    let files = |text: Option<&str>| text.map(f).unwrap_or_default();
    row(what, is_same, (files(here.0), files(here.1)), (files(there.0), files(there.1)))
}

/// Builds the repository and compares the answers. Returns how many rows are the same change, and how many are not.
fn compared(name: &str, rows: &[Row], attributes: &str, settings: &[(&str, &str)]) -> (usize, usize) {
    let (_sandbox, path) = built(name, rows, attributes, settings);
    compared_in(&path, rows)
}

fn built(name: &str, rows: &[Row], attributes: &str, settings: &[(&str, &str)]) -> (Sandbox, PathBuf) {
    let sandbox = Sandbox::new(name);
    let path = sandbox.init("repo");
    let (mut stream, mut time) = (Vec::new(), 1_700_000_000);
    let mut commit = |branch: &str, message: &str, from: Option<&str>, changes: &[u8]| {
        time += 1;
        let from = from.map(|from| format!("from {from}\n")).unwrap_or_default();
        let head = format!(
            "commit refs/heads/{branch}\ncommitter Fixture Committer <committer@example.com> {time} +0000\ndata {}\n{message}\n{from}",
            message.len()
        );
        stream.extend_from_slice(head.as_bytes());
        stream.extend_from_slice(changes);
        stream.push(b'\n');
    };
    let files = |number: usize, state: &Files, before: Option<&Files>| -> Vec<u8> {
        let mut changes = Vec::new();
        for (path, ..) in
            before.into_iter().flatten().filter(|(path, ..)| state.iter().all(|(other, ..)| other != path))
        {
            changes.extend_from_slice(format!("D \"c{number:05}/{path}\"\n").as_bytes());
        }
        for (path, mode, content) in state {
            if *mode == SUBMODULE {
                let id = String::from_utf8_lossy(content).repeat(common::id_digits());
                changes.extend_from_slice(format!("M 160000 {id} \"c{number:05}/{path}\"\n").as_bytes());
                continue;
            }
            changes.extend_from_slice(
                format!("M {mode:o} inline \"c{number:05}/{path}\"\ndata {}\n", content.len()).as_bytes(),
            );
            changes.extend_from_slice(content);
            changes.push(b'\n');
        }
        changes
    };
    commit("main", "base", None, b"M 100644 inline \"k\"\ndata 1\nk\n");
    for (branch, before) in [("side", 2), ("main", 0)] {
        let all: Vec<u8> =
            rows.iter().enumerate().flat_map(|(number, row)| files(number, &row.states[before], None)).collect();
        commit(branch, "before", (branch == "side").then_some("refs/heads/main"), &all);
        for (number, row) in rows.iter().enumerate() {
            let changes = files(number, &row.states[before + 1], Some(&row.states[before]));
            commit(branch, &format!("row {number}"), None, &changes);
        }
    }
    run_input(&path, &String::from_utf8(stream).unwrap(), &["fast-import", "--quiet"]);
    sandbox.write(&path, ".gitattributes", attributes);
    for (key, value) in settings {
        run(&path, &["config", key, value]);
    }
    (sandbox, path)
}

fn id_of(path: &Path, name: &str) -> String {
    run(path, &["rev-parse", name]).trim().to_string()
}

/// What the engine says of `main` and `side`, or why it says nothing.
fn told(path: &Path) -> Result<BTreeSet<String>, String> {
    let git = native();
    let location = git.open(path).expect("open");
    let found = git.list_missing_commits(&location, Some(&id_of(path, "main")), &id_of(path, "side"), &Cancel::new());
    found.map(|found| found.missing.into_iter().collect()).map_err(|error| format!("{error:#}"))
}

fn compared_in(path: &Path, rows: &[Row]) -> (usize, usize) {
    let of_git = common::oracle::missing(path, Some(&id_of(path, "main")), &id_of(path, "side"));
    let ours = told(path).expect("an answer");

    let (mut same, mut other, mut wrong) = (0, 0, Vec::new());
    for line in run(path, &["log", "--format=%H %s", "main..side"]).lines() {
        let Some((id, number)) = line.split_once(" row ") else { continue };
        let row = &rows[number.parse::<usize>().unwrap()];
        let is_same = !of_git.contains(id);
        assert!(row.is_same.is_none_or(|expected| expected == is_same), "Git says {is_same}: {}", row.what);
        *if is_same { &mut same } else { &mut other } += 1;
        if ours.contains(id) == is_same {
            wrong.push(format!("{} (Git: {})", row.what, if is_same { "the same change" } else { "two changes" }));
        }
    }
    assert_eq!(same + other, rows.len(), "each row was asked");
    assert!(wrong.is_empty(), "{} of {} rows differ from Git's answer:\n{}", wrong.len(), rows.len(), wrong.join("\n"));
    (same, other)
}

fn native() -> Git {
    common::git_executable(); // the shared test environment (HOME, XDG_CONFIG_HOME) is in place first
    common::native(Vec::new())
}

/// What counts of a line: everything but the space, the tab, CR and the line break.
#[test]
fn a_line_counts_without_its_blanks() {
    let (old, new) = ("old\n", "new\n");
    let context = |seven: &str, end: &str| f(format!("B\n{}{end}", LINES.replace('7', seven)));
    let here = || (f(far("A", old)), f(far("A", new)));
    let rows = vec![
        last_line("nothing differs but a line far away", true, (old, new), (old, new)),
        last_line("another new line", false, (old, new), (old, "now\n")),
        last_line("another old line", false, (old, new), ("odd\n", new)),
        last_line("capitals", false, (old, new), (old, "New\n")),
        last_line("blanks inside", true, (old, "n e w\n"), (old, new)),
        last_line("blanks before", true, (old, "    new\n"), (old, new)),
        last_line("blanks behind", true, (old, "new  \t\n"), (old, new)),
        last_line("a tab for a blank", true, (old, "n\tew\n"), (old, "n ew\n")),
        last_line("CR LF for LF", true, ("old\r\n", "new\r\n"), (old, new)),
        last_line("a CR inside", true, (old, "n\rew\n"), (old, new)),
        last_line("a form feed", false, (old, "n\x0cew\n"), (old, new)),
        last_line("a vertical tab", false, (old, "n\x0bew\n"), (old, new)),
        last_line("a no-break space", false, (old, "n\u{a0}ew\n"), (old, new)),
        row("blanks in the context", true, here(), (context(" 7 ", old), context(" 7 ", new))),
        row("a form feed in the context", false, here(), (context("7\x0c", old), context("7\x0c", new))),
        last_line("an empty line more", false, (old, "new\n\n"), (old, new)),
        last_line("an empty line, and one of blanks", true, (old, "new\n\n"), (old, "new\n  \t\n")),
        last_line("only blanks change, the other way round", true, ("a b\n", "ab\n"), ("ab\n", "a b\n")),
        last_line("only blanks change, and only the line break", true, ("ab\n", "a b\n"), ("ab", "ab\n")),
        last_line("a line with a plus, and two lines", true, (old, "a+b\n"), (old, "a\nb\n")),
        last_line("the same letters in other lines", false, (old, "ab\nc\n"), (old, "a\nbc\n")),
        last_line("no line break at the end", true, ("old", "new"), (old, new)),
        last_line("the change takes the last line break away", true, (old, "new"), (old, new)),
        last_line("the last line break comes, and blanks come", true, ("old", old), (old, "o l d\n")),
        last_line("the last line break comes, and goes", true, ("old", old), (old, "old")),
        row(
            "no line break at the end of the context",
            true,
            (f("old\n8\n9"), f("new\n8\n9")),
            (f("old\n8\n9\n"), f("new\n8\n9\n")),
        ),
    ];
    compared("same_lines", &rows, "", &[]);
}

/// Where the change is doesn't count, nor where a piece ends; the lines that are shown around it do.
#[test]
fn the_lines_around_a_change_count_and_its_place_does_not() {
    let lines = |end: &str| f(format!("{LINES}{end}"));
    let mut rows = vec![
        row(
            "three lines further down",
            true,
            (f(far("A", "old\n")), f(far("A", "new\n"))),
            (f(far("B\nB\nB\nB", "old\n")), f(far("B\nB\nB\nB", "new\n"))),
        ),
        row(
            "two lines above it, or more",
            false,
            (f("6\n7\nold\n"), f("6\n7\nnew\n")),
            (lines("old\n"), lines("new\n")),
        ),
        row(
            "three lines above it, or more",
            true,
            (f("5\n6\n7\nold\n"), f("5\n6\n7\nnew\n")),
            (lines("old\n"), lines("new\n")),
        ),
        last_line("the reverse change", false, ("old\n", "new\n"), ("new\n", "old\n")),
        row(
            "before a line that stays, and after it",
            false,
            (lines("k\n"), lines("new\nk\n")),
            (lines("k\n"), lines("k\nnew\n")),
        ),
    ];
    let function = |name: &str, end: &str| f(format!("void {name}() {{\n {}{end}\n", LINES.replace('\n', "\n ")));
    rows.push(row(
        "another function above it",
        true,
        (function("one", "old"), function("one", "new")),
        (function("two", "old"), function("two", "new")),
    ));
    for away in 1..=4 {
        let other = LINES.replace(&(8 - away).to_string(), "x");
        rows.push(row(
            &format!("another line {away} above"),
            away == 4,
            (lines("old\n"), lines("new\n")),
            (f(format!("{other}old\n")), f(format!("{other}new\n"))),
        ));
        let other = LINES.replace(&away.to_string(), "x");
        rows.push(row(
            &format!("another line {away} below"),
            away == 4,
            (f(format!("old\n{LINES}")), f(format!("new\n{LINES}"))),
            (f(format!("old\n{other}")), f(format!("new\n{other}"))),
        ));
    }
    let gap = |lines: usize| (0..lines).map(|line| format!("g{line}\n")).collect::<String>();
    let two = |between: &str, one: &str, other: &str| {
        (f(format!("s\nold {one}\n{between}old {other}\n")), f(format!("s\nnew {one}\n{between}new {other}\n")))
    };
    let both = |between: &str| two(between, "a", "b");
    rows.extend([
        row(
            "two changes, 8 lines and 20 between them",
            true,
            both(&gap(8)),
            both(&format!("g0\ng1\ng2\n{}g5\ng6\ng7\n", "m\n".repeat(14))),
        ),
        row(
            "one piece here, two there, the same lines shown",
            true,
            both(&gap(6)),
            both("g0\ng1\ng2\nmiddle\ng3\ng4\ng5\n"),
        ),
        row("two pieces, another middle", true, both(&gap(7)), both("g0\ng1\ng2\nx\ny\ng4\ng5\ng6\n")),
        row("one piece, a line more between", false, both(&gap(5)), both("g0\ng1\ng2\nmiddle\ng3\ng4\n")),
        row("the pieces in another order", false, both(&gap(9)), two(&gap(9), "b", "a")),
        row(
            "only one of the pieces",
            false,
            both(&gap(9)),
            (f(format!("s\nold a\n{}old b\n", gap(9))), f(format!("s\nnew a\n{}old b\n", gap(9)))),
        ),
    ]);
    compared("same_place", &rows, "", &[]);
}

/// Names count, a mode only where it changes, and of a file that comes or goes all of it.
#[test]
fn names_modes_and_whole_files_count_as_for_git() {
    let change = |first: &str, path: &str, mode: u32| {
        (one(path, mode, far(first, "old\n")), one(path, mode, far(first, "new\n")))
    };
    let made = |first: &str| (one("f", PLAIN, far(first, "old\n")), one("f", EXECUTABLE, far(first, "new\n")));
    let mode = |text: &str, before: u32, after: u32| (one("f", before, text), one("f", after, text));
    let link = |before: &str, after: &str| (one("f", LINK, before), one("f", LINK, after));
    let to_link = |before: &str| (f(before), one("f", LINK, "t"));
    let rows = vec![
        row("another name", false, change("A", "f", PLAIN), change("B", "g", PLAIN)),
        row("a name in capitals", false, change("A", "f", PLAIN), change("B", "F", PLAIN)),
        row("another folder", false, change("A", "x/f", PLAIN), change("B", "y/f", PLAIN)),
        row("executable here", true, change("A", "f", EXECUTABLE), change("B", "f", PLAIN)),
        row("executable on both", true, change("A", "f", EXECUTABLE), change("B", "f", EXECUTABLE)),
        row("made executable here, edited on both", false, made("A"), change("B", "f", PLAIN)),
        row("made executable and edited on both", true, made("A"), made("B")),
        row(
            "only made executable, other contents",
            true,
            mode("A\n", PLAIN, EXECUTABLE),
            mode("B\n", PLAIN, EXECUTABLE),
        ),
        row("made executable, and the reverse", false, mode("A\n", PLAIN, EXECUTABLE), mode("B\n", EXECUTABLE, PLAIN)),
        row("made executable, empty there", true, mode("", PLAIN, EXECUTABLE), mode("x\n", PLAIN, EXECUTABLE)),
        row("a link, and a file with the same text", true, link("old", "new"), (f("old"), f("new"))),
        row("a link from another place", false, link("old", "new"), link("odd", "new")),
        row("a link with blanks", true, link("a b", "c"), link("ab", "c")),
        row("a file becomes a link, other contents", false, to_link("old\n"), to_link("odd\n")),
        row("a file becomes a link, other blanks", true, to_link("o ld\n"), to_link("old\n")),
        whole("added, other blanks", true, (None, Some("a b\nc\n")), (None, Some("ab\nc\n"))),
        whole("added, another line", false, (None, Some("a\nc\n")), (None, Some("a\nd\n"))),
        whole("added, no last line break", true, (None, Some("a\nc\n")), (None, Some("a\nc"))),
        whole("deleted, other blanks", true, (Some("a b\nc\n"), None), (Some("ab\nc\n"), None)),
        whole("deleted, another line", false, (Some("a\nc\n"), None), (Some("a\nd\n"), None)),
        row("added as executable here", false, (vec![], one("f", EXECUTABLE, "a b\n")), (vec![], f("ab\n"))),
        row(
            "added as executable on both",
            true,
            (vec![], one("f", EXECUTABLE, "a b\n")),
            (vec![], one("f", EXECUTABLE, "ab\n")),
        ),
        row("deleted, executable here", false, (one("f", EXECUTABLE, "a\n"), vec![]), (f("a\n"), vec![])),
        whole("an empty file added, and an empty line", false, (None, Some("")), (None, Some("\n"))),
        whole("an empty file added, and a text", false, (None, Some("")), (None, Some("a\n"))),
        row("an empty file added, and an executable one", false, (vec![], f("")), (vec![], one("f", EXECUTABLE, ""))),
        whole("an empty file deleted, and a text", false, (Some(""), None), (Some("a\n"), None)),
        whole("an empty file filled, and a new file", false, (Some(""), Some("a\nb\n")), (None, Some("a\nb\n"))),
        whole("emptied, and deleted", false, (Some("a\nb\n"), Some("")), (Some("a\nb\n"), None)),
        whole("emptied, other blanks", true, (Some("a b\n"), Some("")), (Some("ab\n"), Some(""))),
        whole("one empty line added, and two", false, (None, Some("\n")), (None, Some("\n\n"))),
    ];
    compared("same_names", &rows, "", &[]);
}

/// All files of a commit count, each by its own rule.
#[test]
fn every_file_of_a_commit_counts() {
    let text = |path: &str, first: &str, end: &str| (path.to_string(), PLAIN, far(first, end));
    let pair = |first: &str| {
        (
            vec![text("a", first, "old a\n"), text("b", first, "old b\n")],
            vec![text("a", first, "new a\n"), text("b", first, "new b\n")],
        )
    };
    let with = |mut pair: (Files, Files), before: &str, after: &str| {
        pair.0.push(("c".to_string(), PLAIN, before.into()));
        pair.1.push(("c".to_string(), PLAIN, after.into()));
        pair
    };
    let header_in = |place: &str| {
        let name = "c00000/b"; // (the first row)
        let text = |path: &str, line: &str| match path == place {
            true => format!("{line}\ndiff --git a/{name} b/{name}\n--- a/{name}\n+++ b/{name}\n{line}\n"),
            false => format!("{line}\n"),
        };
        let state =
            |line: &str| ["a", "b"].map(|path| (path.to_string(), PLAIN, text(path, line).into_bytes())).to_vec();
        (state("old"), state("new"))
    };
    let moved = |first: &str, end: &str| (vec![text("a", first, "")], vec![text("b", first, end)]);
    let binary = |before: &str, after: &str, first: &str| {
        let file = |content: &str| ("b".to_string(), PLAIN, format!("\0{content}").into_bytes());
        (vec![file(before), text("t", first, "old\n")], vec![file(after), text("t", first, "new\n")])
    };
    let rows = vec![
        // (the two patches are the same text as long as nobody asks where a file begins)
        row("a text that reads like the header of the next file", false, header_in("b"), header_in("a")),
        row("two files, both differ elsewhere", true, pair("A"), pair("B")),
        row(
            "two files, one differs elsewhere",
            true,
            pair("A"),
            (
                vec![text("a", "A", "old a\n"), text("b", "B", "old b\n")],
                vec![text("a", "A", "new a\n"), text("b", "B", "new b\n")],
            ),
        ),
        row(
            "the changes of two files crossed",
            false,
            pair("A"),
            (
                vec![text("a", "B", "old b\n"), text("b", "B", "old a\n")],
                vec![text("a", "B", "new b\n"), text("b", "B", "new a\n")],
            ),
        ),
        row("a file more", false, (vec![text("a", "A", "old a\n")], vec![text("a", "A", "new a\n")]), pair("B")),
        row(
            "a third file, changed in another way",
            false,
            with(pair("A"), "x\n", "y\n"),
            with(pair("B"), "x\n", "z\n"),
        ),
        row("moved, other contents", false, moved("A", ""), moved("B", "")),
        row("moved and edited, other contents", false, moved("A", "new\n"), moved("B", "new\n")),
        row(
            "a binary file is the same, a text differs elsewhere",
            true,
            binary("old", "new", "A"),
            binary("old", "new", "B"),
        ),
        row("a binary file differs, a text is the same", false, binary("old", "new", "A"), binary("odd", "new", "A")),
    ];
    compared("same_files", &rows, "", &[]);
}

/// A file that becomes a link or a submodule, or the other way round, is one comparison of the two contents, in which both modes
/// count. Each side says by itself whether it is binary: the file by its attributes, the link by a NUL, the submodule never.
#[test]
fn a_file_that_becomes_something_else_is_one_comparison() {
    type State<'s> = (u32, &'s str);
    let (one, two) = ((SUBMODULE, "1"), (SUBMODULE, "2"));
    let at = |path: &str, what: &str, is_same: bool, here: [State<'_>; 2], there: [State<'_>; 2]| {
        let [a, b] = here.map(|(mode, text)| crate::one(path, mode, text));
        let [c, d] = there.map(|(mode, text)| crate::one(path, mode, text));
        row(&format!("{what}, {path}"), is_same, (a, b), (c, d))
    };
    let ten = |first: &str, last: &str| format!("{first}\n{LINES}{last}");
    let [a_old, a_new, b_old, b_new] = [ten("A", "old"), ten("A", "new"), ten("B", "old"), ten("B", "new")];
    let [a_nul, b_nul] = [ten("A", "old\0"), ten("B", "old\0")];
    let mut rows = Vec::new();
    for (what, is_same, here, there) in [
        ("an empty line first in both", true, [(PLAIN, "a\n"), (LINK, "t")], [(PLAIN, "\na\n"), (LINK, "\nt")]),
        ("another content before", false, [(PLAIN, "a\n"), (LINK, "t")], [(PLAIN, "b\n"), (LINK, "t")]),
        ("other blanks before", true, [(PLAIN, "a b\n"), (LINK, "t")], [(PLAIN, "ab\n"), (LINK, "t")]),
        ("the other way round", false, [(PLAIN, "a\n"), (LINK, "t")], [(LINK, "a\n"), (PLAIN, "t")]),
        ("a file with that text", false, [(PLAIN, "a\n"), (LINK, "t")], [(PLAIN, "a\n"), (PLAIN, "t")]),
        ("executable there", false, [(PLAIN, "a\n"), (LINK, "t")], [(EXECUTABLE, "a\n"), (LINK, "t")]),
        ("only the mode changes", true, [(PLAIN, "a"), (LINK, "a")], [(PLAIN, "b"), (LINK, "b")]),
        ("only the mode changes, empty there", true, [(PLAIN, "a"), (LINK, "a")], [(PLAIN, ""), (LINK, "")]),
        ("only the mode changes, a NUL", false, [(PLAIN, "a\0"), (LINK, "a\0")], [(PLAIN, "b\0"), (LINK, "b\0")]),
        ("a submodule", true, [(PLAIN, "a b\n"), one], [(PLAIN, "ab\n"), one]),
        ("another submodule", false, [(PLAIN, "a\n"), one], [(PLAIN, "a\n"), two]),
        ("a submodule, another text", false, [(PLAIN, "a\n"), one], [(PLAIN, "b\n"), one]),
        ("a submodule becomes a file", true, [one, (PLAIN, "a b\n")], [one, (PLAIN, "ab\n")]),
        ("a submodule becomes a link", true, [one, (LINK, "a b")], [one, (LINK, "ab")]),
        ("a NUL, a submodule", false, [(PLAIN, "a b\0\n"), one], [(PLAIN, "ab\0\n"), one]),
    ] {
        rows.push(at("f", what, is_same, here, there));
    }
    for (path, of_a_file, with_a_nul) in [("f", true, false), ("f-text", true, true), ("f-binary", false, false)] {
        let far = |what: &str, is_same: bool, here: [State<'_>; 2], there: [State<'_>; 2]| {
            at(path, what, is_same, here, there)
        };
        rows.extend([
            far("a line far away", of_a_file, [(PLAIN, &a_old), (LINK, &a_new)], [(PLAIN, &b_old), (LINK, &b_new)]),
            far(
                "a link becomes a file",
                of_a_file,
                [(LINK, &a_old), (PLAIN, &a_new)],
                [(LINK, &b_old), (PLAIN, &b_new)],
            ),
            far("a NUL in the file", with_a_nul, [(PLAIN, &a_nul), (LINK, &a_new)], [(PLAIN, &b_nul), (LINK, &b_new)]),
            far("a NUL in the link", false, [(PLAIN, &a_new), (LINK, &a_nul)], [(PLAIN, &b_new), (LINK, &b_nul)]),
            far("to a submodule", of_a_file, [(PLAIN, "a b\n"), one], [(PLAIN, "ab\n"), one]),
        ]);
    }
    compared("same_types", &rows, "f-text diff\nf-binary -diff\n", &[]);
}

/// A binary file and a submodule are the same change only with the same ids before and after.
#[test]
fn what_is_not_a_text_counts_by_its_id() {
    let binary = |before: Option<&str>, after: Option<&str>| {
        let file = |content: Option<&str>| content.map(|content| f(format!("\0{content}"))).unwrap_or_default();
        (file(before), file(after))
    };
    let submodule = |before: Option<&str>, after: Option<&str>| {
        let entry = |digit: Option<&str>| digit.map(|digit| one("s", SUBMODULE, digit)).unwrap_or_default();
        (entry(before), entry(after))
    };
    let executable = |content: &str| (f(format!("\0{content}")), one("f", EXECUTABLE, format!("\0{content}")));
    let rows = vec![
        row("binary, the same", true, binary(Some("old"), Some("new")), binary(Some("old"), Some("new"))),
        row("binary, another before", false, binary(Some("old"), Some("new")), binary(Some("odd"), Some("new"))),
        row("binary, another after", false, binary(Some("old"), Some("new")), binary(Some("old"), Some("now"))),
        row("binary, other blanks", false, binary(Some("o ld"), Some("new")), binary(Some("old"), Some("new"))),
        row("binary, added, another", false, binary(None, Some("new")), binary(None, Some("now"))),
        row("binary, deleted, another", false, binary(Some("old"), None), binary(Some("odd"), None)),
        row("binary, made executable, others", false, executable("old"), executable("odd")),
        row("binary becomes a text, another before", false, (f("\0old"), f("new\n")), (f("\0odd"), f("new\n"))),
        row("submodule, the same", true, submodule(Some("1"), Some("2")), submodule(Some("1"), Some("2"))),
        row("submodule, another before", false, submodule(Some("1"), Some("2")), submodule(Some("3"), Some("2"))),
        row("submodule, another after", false, submodule(Some("1"), Some("2")), submodule(Some("1"), Some("3"))),
        row("submodule, added, another", false, submodule(None, Some("2")), submodule(None, Some("3"))),
        row("submodule, deleted, another", false, submodule(Some("1"), None), submodule(Some("3"), None)),
    ];
    compared("same_ids", &rows, "", &[]);
}

/// Whether a file is a text: the attribute `diff`, or a NUL in the first 8,000 bytes of one of the two contents. A link has no
/// attributes.
#[test]
fn attributes_and_size_say_what_is_a_text() {
    let drivers = [
        ("diff.ownbinary.binary", "true"),
        ("diff.owntext.binary", "false"),
        ("diff.owntextconv.textconv", "echo the same #"),
    ];
    let nul_at = |first: &str, at: usize, end: &str| {
        [first.as_bytes(), b"\n", "x".repeat(at - 2).as_bytes(), b"\0\n", LINES.as_bytes(), end.as_bytes()].concat()
    };
    let (mut rows, mut attributes) = (Vec::new(), String::new());
    for (number, setting) in [
        "",
        "diff",
        "-diff",
        "!diff",
        "binary",
        "-text",
        "text",
        "diff=own",
        "diff=ownbinary",
        "diff=owntext",
        "diff=owntextconv",
    ]
    .into_iter()
    .enumerate()
    {
        let path = format!("s{number}.txt");
        if !setting.is_empty() {
            attributes += &format!("{path} {setting}\n");
        }
        // (what it says of a text, and of a content with a NUL near its beginning)
        let (is_text, also_with_nul) = match setting {
            "-diff" | "binary" => (false, false),
            "diff" => (true, true),
            // (the settings of a driver count for `git diff`, not for this question)
            _ => (true, false),
        };
        let mut pair = |what: &str, is_same: bool, text: &dyn Fn(&str, &str) -> Vec<u8>, ends: [&str; 4]| {
            let state = |first: &str, end: &str| one(&path, PLAIN, text(first, end));
            rows.push(row(
                &format!("{what}, attribute {setting:?}"),
                is_same,
                (state("A", ends[0]), state("A", ends[1])),
                (state("B", ends[2]), state("B", ends[3])),
            ));
        };
        let plain = ["old\n", "new\n", "old\n", "new\n"];
        pair("a text", is_text, &|first, end| far(first, end), plain);
        pair("a NUL as byte 3", also_with_nul, &|first, end| nul_at(first, 2, end), plain);
        pair("a NUL as byte 8,000", also_with_nul, &|first, end| nul_at(first, 7_999, end), plain);
        pair("a NUL as byte 8,001", is_text, &|first, end| nul_at(first, 8_000, end), plain);
        pair(
            "a NUL in the changed line",
            also_with_nul,
            &|first, end| far(first, end),
            ["old\n", "n\0ew\n", "old\n", "n\0ew\n"],
        );
        pair(
            "another text behind a NUL",
            false,
            &|first, end| far(first, end),
            ["old\n", "n\0ew\n", "old\n", "n\0other\n"],
        );
    }
    attributes += "link-as-binary -diff\nlink-as-text diff\n";
    let link = |path: &str, end: &str| {
        let state = |first: &str, last: &str| one(path, LINK, far(&format!("{first}{end}"), last));
        ((state("A", "old"), state("A", "new")), (state("B", "old"), state("B", "new")))
    };
    for (what, is_same, path, end) in [
        ("a link", true, "link", ""),
        ("a link with a NUL", false, "link", "\0"),
        ("a link, attribute -diff", true, "link-as-binary", ""),
        ("a link with a NUL, attribute diff", false, "link-as-text", "\0"),
    ] {
        let (main, side) = link(path, end);
        rows.push(row(what, is_same, main, side));
    }
    let (same, other) = compared("same_attributes", &rows, &attributes, &drivers);
    assert!(same > 20 && other > 30, "{same} the same change, {other} not");

    let sized = |first: &str, size: usize, end: &str| {
        let text = far(first, end);
        [first.as_bytes(), &b"\n".repeat(size - text.len()), &text[first.len()..]].concat()
    };
    let sizes = |what: &str, is_same: bool, path: &str, size: usize| {
        let state = |first: &str, end: &str| one(path, PLAIN, sized(first, size, end));
        row(what, is_same, (state("A", "old\n"), state("A", "new\n")), (state("B", "old\n"), state("B", "new\n")))
    };
    let link = |first: &str, old: &str, new: &str| {
        (one("t", LINK, sized(first, 101, old)), one("t", LINK, sized(first, 101, new)))
    };
    let rows = vec![
        sizes("below the limit", true, "f", 99),
        sizes("exactly the limit", true, "f", 100),
        sizes("one byte above", false, "f", 101),
        sizes("one byte above, attribute diff", true, "t", 101),
        row("a link, one byte above, attribute diff", false, link("A", "old\n", "new\n"), link("B", "old\n", "new\n")),
        last_line(
            "only the new contents above",
            false,
            ("", &format!("{}\n", "x".repeat(100))),
            ("", &format!("{}\n", "x".repeat(100))),
        ),
        last_line(
            "only the old contents above",
            false,
            (&format!("{}\n", "x".repeat(100)), ""),
            (&format!("{}\n", "x".repeat(100)), ""),
        ),
    ];
    compared("same_sizes", &rows, "t diff\n", &[("core.bigFileThreshold", "100")]);
}

/// A name need not be text: the attributes that name its ending count for it, and so does the look for a NUL.
#[test]
fn names_that_are_no_text_count_like_others() {
    let change =
        |path: &str, first: &str| (one(path, PLAIN, far(first, "old\n")), one(path, PLAIN, far(first, "new\n")));
    // (a folder with such a name: elsewhere Git gives it another name on the disk, and it is not known whether it has attributes)
    let in_folder = if cfg!(target_os = "linux") { "x/\\377/f" } else { "x/y/f" };
    let rows = vec![
        row("a name that is no text", true, change("\\377.txt", "A"), change("\\377.txt", "B")),
        row("the same, a binary file by its ending", false, change("\\377.raw", "A"), change("\\377.raw", "B")),
        row("in a folder whose name is no text", true, change(in_folder, "A"), change(in_folder, "B")),
    ];
    compared("same_odd_names", &rows, "*.raw -diff\n", &[]);
}

/// Without a checkout the rules of `info/attributes` count, and no `.gitattributes`.
#[test]
fn without_a_checkout_only_the_rules_of_the_repository_count() {
    let rows = [last_line("a text", true, ("old\n", "new\n"), ("old\n", "new\n"))];
    let (sandbox, path) = built("same_bare", &rows, "f -diff\n", &[("core.bare", "true")]);
    let bare = path.join(".git");
    compared_in(&bare, &rows);
    sandbox.write(&bare, "info/attributes", "f -diff\n");
    compared_in(&bare, &[Row { is_same: Some(false), ..last_line("a binary file", false, ("", ""), ("", "")) }]);
}

/// More lines than one comparison takes (MOST_LINES in `native_picks.rs`) are refused by name. Nothing is compared, and nothing
/// refused, where the file is a binary one, or where it only comes or goes.
#[test]
fn a_text_with_too_many_lines_is_refused_by_name() {
    const MOST_LINES: usize = 4_000_000;
    let long = |first: &str, end: &str| [first.as_bytes(), &b"\n".repeat(MOST_LINES / 2), end.as_bytes()].concat();
    let change = |first: &str| (f(long(first, "old\n")), f(long(first, "new\n")));
    let (_sandbox, path) = built("same_too_long", &[row("a text", true, change("A"), change("B"))], "", &[]);
    let told = told(&path);
    assert!(told.as_ref().is_err_and(|error| error.contains("too large to be compared")), "{told:?}");
    let comes = |first: &str| (vec![], f([long(first, ""), long("", "")].concat()));
    let rows = vec![
        row("a binary file", false, change("A\0"), change("B\0")),
        row("a text that comes", false, comes("A"), comes("B")),
        row("a text that comes, other blanks", true, comes("A"), comes("A \t")),
    ];
    compared("same_long", &rows, "", &[]);
}

/// The answer leaves commits out of a list, so it is not given from a content that is missing or isn't what its name says.
#[test]
fn a_content_that_is_missing_or_another_one_is_refused() {
    let rows = [last_line("a text", true, ("old\n", "new\n"), ("old\n", "new\n"))];
    let (_sandbox, path) = built("same_damaged", &rows, "", &[]);
    compared_in(&path, &rows);
    let file = |name: &str| {
        let id = id_of(&path, name);
        path.join(".git/objects").join(&id[..2]).join(&id[2..])
    };
    let (one, another) = (file("side:c00000/f"), file("side~1:c00000/f"));
    histories::make_writable(&one);
    std::fs::remove_file(&one).unwrap();
    for what in ["missing", "another one"] {
        let told = told(&path);
        assert!(told.as_ref().is_err_and(|error| error.contains("cannot be read")), "{what}: {told:?}");
        // (not a copy of the file: that would be read-only, too)
        std::fs::write(&one, std::fs::read(&another).unwrap()).unwrap();
    }
}

/// A submodule that changes and a text that has the line which `git diff` shows for it are one change for Git. Here they are two.
#[test]
fn a_submodule_and_a_text_with_its_line_are_two_changes_here() {
    let line = |digit: &str| f(format!("Subproject commit {}\n", digit.repeat(common::id_digits())));
    let submodule = |digit: &str| one("f", SUBMODULE, digit);
    let rows = [row("its line", true, (line("1"), line("2")), (submodule("1"), submodule("2")))];
    let (_sandbox, path) = built("same_submodule_line", &rows, "", &[]);
    let of_git = common::oracle::missing(&path, Some(&id_of(&path, "main")), &id_of(&path, "side"));
    assert!(!of_git.contains(&id_of(&path, "side")), "Git");
    assert!(told(&path).unwrap().contains(&id_of(&path, "side")), "here");
}

/// Git takes the blanks out of names, too. Here two names are two names: the commit stays in the list, and none is left out by it.
#[test]
fn names_that_differ_only_in_blanks_are_two_names_here() {
    let sandbox = Sandbox::new("same_blank_names");
    let path = sandbox.init("repo");
    let commit = |name: &str, end: &str, message: &str| {
        std::fs::write(path.join(name), far(&format!("first line of {}", name.len()), end)).unwrap();
        run(&path, &["add", "-A"]);
        run(&path, &["commit", "-q", "-m", message]);
        run(&path, &["rev-parse", "HEAD"]).trim().to_string()
    };
    std::fs::write(path.join("k"), "k").unwrap();
    run(&path, &["add", "-A"]);
    run(&path, &["commit", "-q", "-m", "base"]);
    run(&path, &["checkout", "-q", "-b", "side"]);
    let added = commit("ab", "old\n", "added");
    let tip = commit("ab", "new\n", "the change");
    run(&path, &["checkout", "-q", "main"]);
    commit("a b", "old\n", "added with a blank");
    let head = commit("a b", "new\n", "the change with a blank");
    assert_eq!(common::oracle::missing(&path, Some(&head), &tip), BTreeSet::from([added.clone()]), "Git");
    let git = native();
    let found = git.list_missing_commits(&git.open(&path).unwrap(), Some(&head), &tip, &Cancel::new()).unwrap();
    assert_eq!(found.missing.into_iter().collect::<BTreeSet<_>>(), BTreeSet::from([added, tip]), "here");
}

/// The next number of a row of numbers that is the same in every run.
struct Dice(u64);

impl Dice {
    fn below(&mut self, limit: usize) -> usize {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) % limit as u64) as usize
    }

    fn lines(&mut self, count: usize) -> Vec<&'static str> {
        const LINES: [&str; 9] = ["a", "b", "c", "", "{", "}", "  a", "b c", "d"];
        (0..count).map(|_| LINES[self.below(LINES.len())]).collect()
    }
}

/// An edit in one or two places, and the same edit in a file that differs somewhere, near or far. What Git says of each pair is the
/// expected answer, and both answers come up often. So the pieces and the lines around them are Git's.
#[test]
fn generated_changes_are_the_same_change_where_git_says_so() {
    let mut dice = Dice(7);
    let mut rows = Vec::new();
    while rows.len() < 3_000 {
        let length = 2 + dice.below(23);
        let old = dice.lines(length);
        let mut edits = BTreeMap::new();
        for _ in 0..1 + dice.below(3) / 2 {
            let count = 1 + dice.below(3);
            edits.insert(dice.below(length), (dice.below(4), dice.lines(count)));
        }
        let edited = |lines: &[&'static str]| {
            let mut lines = lines.to_vec();
            for (at, (kind, new)) in edits.iter().rev() {
                // (two of four put lines in the place of one; one adds them before it; one takes it away)
                let end = at + usize::from(*kind != 2);
                lines.splice(*at..end, if *kind == 3 { Vec::new() } else { new.clone() });
            }
            lines
        };
        let mut other = old.clone();
        let at = dice.below(length);
        match dice.below(4) {
            0 => other[at] = dice.lines(1)[0],
            1 => other[at] = if other[at] == "a" { "  a" } else { "a" },
            2 => other.swap(at, (at + 1) % length),
            _ => {}
        }
        let file = |lines: &[&str]| f(lines.iter().map(|line| format!("{line}\n")).collect::<String>());
        let states = [file(&old), file(&edited(&old)), file(&other), file(&edited(&other))];
        if states[0] != states[1] && states[2] != states[3] {
            rows.push(Row { what: format!("pair {}", rows.len()), states, is_same: None });
        }
    }
    let (same, other) = compared("same_generated", &rows, "", &[]);
    assert!(same > 600 && other > 600, "{same} the same change, {other} not");
}

/// Files, links and submodules in each other's place, with few short contents, so that both answers come up often.
#[test]
fn generated_changes_of_kinds_are_the_same_change_where_git_says_so() {
    const CONTENTS: [&str; 10] = ["", "a", "a\n", " a\n", "b\n", "a\nb\n", "\na\n", "a\n\nb", "a\0\n", "ab\n"];
    let mut dice = Dice(11);
    let state = |dice: &mut Dice| match dice.below(8) {
        0 => vec![],
        1 => one("f", SUBMODULE, ["1", "2"][dice.below(2)]),
        kind => one("f", [PLAIN, PLAIN, PLAIN, EXECUTABLE, LINK, LINK][kind - 2], CONTENTS[dice.below(CONTENTS.len())]),
    };
    let mut rows = Vec::new();
    while rows.len() < 3_000 {
        let (old, new) = (state(&mut dice), state(&mut dice));
        // (mostly a neighbour: one of the two states is another one)
        let (other_old, other_new) = match dice.below(4) {
            0 => (state(&mut dice), new.clone()),
            1 => (old.clone(), state(&mut dice)),
            2 => (
                old.iter().map(|(path, mode, text)| (path.clone(), *mode, blank_more(text, *mode))).collect(),
                new.clone(),
            ),
            _ => (state(&mut dice), state(&mut dice)),
        };
        if old != new && other_old != other_new {
            let what = format!("{old:?} to {new:?}, and {other_old:?} to {other_new:?}");
            rows.push(Row { what, states: [old, new, other_old, other_new], is_same: None });
        }
    }
    let (same, other) = compared("same_kinds", &rows, "", &[]);
    assert!(same > 400 && other > 1_000, "{same} the same change, {other} not");
}

/// The text with a blank more (of a submodule: the same).
fn blank_more(text: &[u8], mode: u32) -> Vec<u8> {
    if mode == SUBMODULE { text.to_vec() } else { [b" ", text].concat() }
}

#[test]
fn with_sha256_names() {
    common::again_with_sha256_names(&[]);
}
