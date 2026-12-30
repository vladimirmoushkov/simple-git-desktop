//! Find in files against Git: the same files, lines, columns and marks as `git grep` in the working folder, in what is
//! staged and in a commit. The behaviour these rows pin was found by running Git 2.56.1.
//!
//! The engine means the same by a pattern on every system: what Git means by it under a UTF-8 language of Linux. Git itself takes
//! that from the system and from the libraries it was built with. Where its answer is another one for that reason, the row has the
//! engine's answer written out, which is asked for everywhere, and Git is asked where it means the same ([`Apart`], `PARTED`).

mod common;

use common::{Sandbox, run};
use sgd_core::{
    BadPattern, Cancel, Git, GrepContent, GrepFile, GrepLimits, GrepPlace, GrepRequest, GrepSummary, PatternKind,
    RepositoryLocation, is_cancelled, unsupported,
};
use std::fmt::Write as _;
use std::path::Path;

fn native() -> Git {
    common::git_executable();
    common::native(Vec::new())
}

fn open(folder: &Path) -> (Git, RepositoryLocation) {
    let git = native();
    let location = git.open(folder).unwrap();
    (git, location)
}

/// The language Git goes by: a UTF-8 one where the system has one by a fixed name.
fn locale() -> &'static str {
    if cfg!(target_os = "linux") { "C.utf8" } else { "C" }
}

// ---- the question, to both sides ----

#[derive(Debug, Clone)]
struct Ask {
    pattern: String,
    kind: PatternKind,
    ignore_case: bool,
    words: bool,
    place: GrepPlace,
    paths: Vec<String>,
}

const CHECKOUT: GrepPlace = GrepPlace::Checkout { new_files: false };
const WITH_NEW: GrepPlace = GrepPlace::Checkout { new_files: true };

fn fixed(pattern: &str) -> Ask {
    Ask {
        pattern: pattern.to_string(),
        kind: PatternKind::Plain,
        ignore_case: false,
        words: false,
        place: CHECKOUT,
        paths: Vec::new(),
    }
}

fn regex(pattern: &str) -> Ask {
    Ask { kind: PatternKind::Extended, ..fixed(pattern) }
}

impl std::fmt::Display for Ask {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{} {:?}", if self.kind == PatternKind::Plain { "-F" } else { "-E" }, self.pattern)?;
        f.write_str(if self.ignore_case { " -i" } else { "" })?;
        f.write_str(if self.words { " -w" } else { "" })?;
        match &self.place {
            GrepPlace::Checkout { new_files: false } => {}
            GrepPlace::Checkout { new_files: true } => f.write_str(", new files too")?,
            GrepPlace::Staged => f.write_str(", staged")?,
            GrepPlace::Commit(_) => f.write_str(", in the commit")?,
        }
        if self.paths.is_empty() { Ok(()) } else { write!(f, ", {:?}", self.paths) }
    }
}

impl Ask {
    fn i(mut self) -> Ask {
        self.ignore_case = true;
        self
    }

    fn w(mut self) -> Ask {
        self.words = true;
        self
    }

    fn at(mut self, place: GrepPlace) -> Ask {
        self.place = place;
        self
    }

    fn only(mut self, paths: &[&str]) -> Ask {
        self.paths = paths.iter().map(|path| path.to_string()).collect();
        self
    }

    fn request(&self) -> GrepRequest {
        GrepRequest {
            pattern: self.pattern.clone(),
            kind: self.kind,
            ignore_case: self.ignore_case,
            whole_words: self.words,
            place: self.place.clone(),
            paths: self.paths.clone(),
            limits: GrepLimits { lines: usize::MAX, lines_per_file: usize::MAX, line_bytes: usize::MAX },
        }
    }
}

/// A line of an answer: the path, and the line's number, column and text; none for a binary file that matches.
type Row = (String, Option<(u64, u64, String)>);

fn engine(git: &Git, location: &RepositoryLocation, ask: &Ask) -> anyhow::Result<(Vec<GrepFile>, GrepSummary)> {
    let mut files = Vec::new();
    let summary = git.grep(location, &ask.request(), &Cancel::new(), &mut |file| files.push(file))?;
    Ok((files, summary))
}

fn rows(files: &[GrepFile]) -> Vec<Row> {
    let mut rows = Vec::new();
    for file in files {
        match &file.content {
            GrepContent::Binary => rows.push((file.path.clone(), None)),
            GrepContent::Lines(lines) => {
                rows.extend(
                    lines.iter().map(|line| (file.path.clone(), Some((line.number, line.column, line.text.clone())))),
                );
            }
        }
    }
    rows
}

/// The output of `git <args>`: Ok for matches and for none, what Git says for an error.
fn git_says(folder: &Path, args: &[String]) -> Result<Vec<u8>, String> {
    let output = common::command().env("LC_ALL", locale()).current_dir(folder).args(args).output().expect("start git");
    match output.status.code() {
        Some(0 | 1) => Ok(output.stdout),
        _ => Err(String::from_utf8_lossy(&output.stderr).into_owned()),
    }
}

fn arguments(ask: &Ask, untracked: bool, only_matches: bool) -> Vec<String> {
    let mut args: Vec<String> =
        ["grep", "-n", "--column", "-z", "--color=never", "--full-name"].map(String::from).to_vec();
    args.push(if ask.kind == PatternKind::Plain { "-F" } else { "-E" }.into());
    args.extend(ask.ignore_case.then(|| "-i".to_string()));
    args.extend(ask.words.then(|| "-w".to_string()));
    args.extend(only_matches.then(|| "-o".to_string()));
    args.extend(untracked.then(|| "--untracked".to_string()));
    if ask.place == GrepPlace::Staged {
        args.push("--cached".into());
    }
    args.extend(["-e".to_string(), ask.pattern.clone()]);
    if let GrepPlace::Commit(id) = &ask.place {
        args.push(id.clone());
    }
    args.push("--".into());
    args.extend(ask.paths.iter().map(|path| format!(":(literal){path}")));
    args
}

fn find(bytes: &[u8], what: &[u8]) -> Option<usize> {
    bytes.windows(what.len()).position(|window| window == what)
}

fn parse(bytes: &[u8], commit: Option<&str>) -> Vec<Row> {
    parse_with_names(bytes, commit).into_iter().map(|(_, row)| row).collect()
}

/// Each row with the bytes of its path.
fn parse_with_names(bytes: &[u8], commit: Option<&str>) -> Vec<(Vec<u8>, Row)> {
    let name = |bytes: &[u8]| match commit {
        Some(id) => bytes.strip_prefix(format!("{id}:").as_bytes()).expect("a path of the commit").to_vec(),
        None => bytes.to_vec(),
    };
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    let mut rows = Vec::new();
    let mut rest = bytes;
    while !rest.is_empty() {
        const BINARY: &[u8] = b"Binary file ";
        if rest.starts_with(BINARY)
            && let Some(end) = find(rest, b" matches\n")
            && !rest[..end].contains(&0)
        {
            let path = name(&rest[BINARY.len()..end]);
            let row = (text(&path), None);
            rows.push((path, row));
            rest = &rest[end + b" matches\n".len()..];
            continue;
        }
        let mut field = |end: u8| {
            let at = rest.iter().position(|&byte| byte == end).expect("a whole field");
            let field = &rest[..at];
            rest = &rest[at + 1..];
            field
        };
        let path = name(field(0));
        let number: u64 = std::str::from_utf8(field(0)).unwrap().parse().unwrap();
        let column: u64 = std::str::from_utf8(field(0)).unwrap().parse().unwrap();
        let row = (text(&path), Some((number, column, text(field(b'\n')))));
        rows.push((path, row));
    }
    rows
}

/// Git's answer; for the working folder with new files, what `git grep` finds and what `git grep --untracked` finds in
/// files that are not tracked.
fn oracle(folder: &Path, ask: &Ask) -> Result<Vec<Row>, String> {
    let commit = match &ask.place {
        GrepPlace::Commit(id) => Some(id.as_str()),
        _ => None,
    };
    let mut rows = parse_with_names(&git_says(folder, &arguments(ask, false, false))?, commit);
    if ask.place == WITH_NEW {
        let listed = git_says(folder, &["ls-files".to_string(), "-z".into()])?;
        let tracked: Vec<&[u8]> = listed.split(|&byte| byte == 0).collect();
        let new = parse_with_names(&git_says(folder, &arguments(ask, true, false))?, None);
        rows.extend(new.into_iter().filter(|(path, _)| !tracked.contains(&path.as_slice())));
        // (by the bytes of the path, the lines of a file as they came)
        rows.sort_by(|a, b| a.0.cmp(&b.0));
    }
    Ok(rows.into_iter().map(|(_, row)| row).collect())
}

/// An answer in short: each file with the line and the column of its matches.
fn short(rows: &[Row]) -> String {
    let mut text = String::new();
    let mut last = None;
    for (path, line) in rows {
        if last != Some(path) {
            text += if last.is_none() { "" } else { ", " };
            text += path;
            last = Some(path);
        }
        match line {
            Some((number, column, _)) => write!(text, " {number}:{column}").unwrap(),
            None => text += " binary",
        }
    }
    text
}

/// What the engine answers, or how that is no whole answer.
fn answer(folder: &Path, ask: &Ask) -> Result<Vec<Row>, String> {
    let (git, location) = open(folder);
    let (files, summary) = engine(&git, &location, ask).map_err(|error| format!("{error:#}"))?;
    let is_whole = summary.unread.is_empty() && !summary.stopped_at_limit && summary.files_matched == files.len();
    if is_whole { Ok(rows(&files)) } else { Err(format!("{summary:?}")) }
}

/// Where Git's answer to a pattern is another one than under Linux. On macOS the system's regular expressions are others: `\s` is an
/// s and `\b` a b, an empty branch is an error, no count may be above 255, and a dot finds a NUL. And on macOS and Windows Git has no
/// UTF-8 language here: a letter beyond ASCII is none, so a word can begin or end beside it, and a lone byte is a character.
#[derive(Debug, Clone, Copy)]
enum Apart {
    Mac,
    MacAndWindows,
}

impl Apart {
    fn is_here(self) -> bool {
        cfg!(target_os = "macos") || matches!(self, Apart::MacAndWindows) && cfg!(windows)
    }
}

/// Where the engine does not answer `written`, in short, or Git not the same on a system where it means the same.
fn difference_from(written: &str, folder: &Path, ask: &Ask, apart: Apart) -> Option<String> {
    match answer(folder, ask).map(|rows| short(&rows)) {
        Ok(ours) if ours == written => (!apart.is_here()).then(|| difference(folder, ask)).flatten(),
        ours => Some(format!("{ask}: {ours:?} and not {written:?}")),
    }
}

/// Where the engine does not answer as Git does. (A test of many patterns gathers these and tells all of them at its end.)
fn difference(folder: &Path, ask: &Ask) -> Option<String> {
    let (ours, gits) = (answer(folder, ask), oracle(folder, ask));
    if ours.is_ok() && ours == gits {
        return None;
    }
    let told = |answer: &Result<Vec<Row>, String>| match answer {
        Ok(rows) => short(rows),
        Err(error) => format!("the error {error}"),
    };
    let (in_short, gits_in_short) = (told(&ours), told(&gits));
    if in_short == gits_in_short {
        return Some(format!("{ask}: {ours:?} where Git has {gits:?}"));
    }
    Some(format!("{ask}: {in_short} where Git has {gits_in_short}"))
}

/// The engine answers as Git does; returns the answer.
#[track_caller]
fn same(folder: &Path, ask: &Ask) -> Vec<Row> {
    none(difference(folder, ask));
    answer(folder, ask).unwrap()
}

#[track_caller]
fn none(wrong: impl IntoIterator<Item = String>) {
    let wrong: Vec<String> = wrong.into_iter().collect();
    assert!(wrong.is_empty(), "{} differences:\n{}", wrong.len(), wrong.join("\n"));
}

/// Takes out of Git's answer the lines a file of the working folder does not have (see
/// `a_line_that_does_not_exist_is_not_told`).
fn without_lines_beyond_the_file(folder: &Path, rows: &mut Vec<Row>) {
    let count = |path: &str| {
        let bytes = std::fs::read(folder.join(path)).unwrap();
        bytes.split_inclusive(|&byte| byte == b'\n').count() as u64
    };
    rows.retain(|(path, line)| line.as_ref().is_none_or(|line| line.0 <= count(path)));
}

fn each_place(head: &str) -> [GrepPlace; 4] {
    [CHECKOUT, WITH_NEW, GrepPlace::Staged, GrepPlace::Commit(head.to_string())]
}

// ---- lines, columns and patterns ----

#[test]
fn lines_columns_and_patterns_of_many_kinds_are_gits() {
    let mut wrong = Vec::new();
    let sandbox = Sandbox::new("lines");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "foo bar foo\nFOO Foo foo\n\nno\nbar here\n");
    sandbox.write(&repo, "nonl.txt", "x foo");
    sandbox.write(&repo, "empty.txt", "");
    sandbox.write(&repo, "crlf.txt", "foo\r\nfoo bar\r\n");
    sandbox.write(&repo, "cr.txt", "a\rfoo\r");
    sandbox.write(&repo, "bom.txt", "\u{feff}foo\n");
    sandbox.write_bytes(&repo, "latin1.txt", b"a\xe9b foo\n");
    sandbox.write_bytes(&repo, "utf16.txt", b"\xff\xfef\0o\0o\0\n\0");
    sandbox.write(&repo, "a-", "foo\n");
    sandbox.write(&repo, "a0", "foo\n");
    sandbox.write(&repo, "a/b.txt", "foo\n");
    // (no name on Windows has a `"`)
    sandbox.write(&repo, if cfg!(windows) { "quote 'name' ü.txt" } else { "quote \"name\" ü.txt" }, "foo\n");
    sandbox.write(&repo, "new.txt", "foo\n");
    let head = sandbox.commit(&repo, "one");
    let plain = ["foo", "FOO", "", "bar\nhere", "foo\nbar", "o b", "\u{feff}foo", "a.b", "(o|oo)", "\t"];
    for pattern in plain {
        for place in each_place(&head) {
            wrong.extend(difference(&repo, &fixed(pattern).at(place)));
        }
    }
    // (`^$` also names a line a file does not have, which is told apart below)
    let expressions = [
        "",
        "zzz\n",
        "foo$",
        "foo.$",
        "^foo",
        "^FOO",
        "$",
        "^",
        "x*",
        "o+",
        "o*b",
        "fo|foo",
        "(o|oo)+ ",
        "b(a|e)r",
        "[[:upper:]]{3}",
        "no$",
    ];
    for pattern in expressions {
        for place in each_place(&head) {
            wrong.extend(difference(&repo, &regex(pattern).at(place.clone())));
            wrong.extend(difference(&repo, &regex(pattern).i().at(place)));
        }
    }
    // (`latin1.txt` has a byte between the two letters that is no character in UTF-8)
    for (pattern, apart, written) in [
        ("\\s$", Apart::Mac, "cr.txt 1:6, crlf.txt 1:4 2:8"),
        ("a.b", Apart::MacAndWindows, ""),
        ("a[^x]b", Apart::MacAndWindows, ""),
    ] {
        for place in each_place(&head) {
            wrong.extend(difference_from(written, &repo, &regex(pattern).at(place.clone()), apart));
            wrong.extend(difference_from(written, &repo, &regex(pattern).i().at(place), apart));
        }
    }
    // Changes in the working folder and the index tell the places apart.
    sandbox.write(&repo, "a.txt", "foo staged\n");
    run(&repo, &["add", "a.txt"]);
    sandbox.write(&repo, "a.txt", "foo changed\n");
    for place in each_place(&head) {
        wrong.extend(difference(&repo, &fixed("foo").at(place)));
    }
    none(wrong);
}

#[test]
fn a_line_that_does_not_exist_is_not_told() {
    let sandbox = Sandbox::new("phantom");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "one.txt", "a\n");
    sandbox.write(&repo, "gap.txt", "ab\n\n");
    sandbox.commit(&repo, "one");
    for (pattern, written) in [("^$", "gap.txt 2:1"), ("\\B", "gap.txt 1:2 2:1")] {
        let ours = answer(&repo, &regex(pattern)).unwrap();
        assert_eq!(short(&ours), written, "{pattern}");
        // Git also tells the empty "line" after the last line feed of a file whose lines did not match: it is left out
        // here. (Git for Windows doesn't tell it, and with `\B`, `$` or `x*` not the empty last line either that the file has. On
        // macOS `\B` is the letter B.)
        if pattern == "\\B" && !cfg!(target_os = "linux") {
            continue;
        }
        let mut gits = oracle(&repo, &regex(pattern)).unwrap();
        let before = gits.len();
        without_lines_beyond_the_file(&repo, &mut gits);
        assert_eq!(before > gits.len(), !cfg!(windows), "{pattern}: a line that the file does not have");
        assert_eq!(ours, gits, "{pattern}");
    }
}

#[test]
fn whole_words_are_gits() {
    let mut wrong = Vec::new();
    let sandbox = Sandbox::new("words");
    let repo = sandbox.init("repo");
    let lines = [
        "foo_bar foo-bar foo.bar",
        "food afoo",
        "a-bc",
        "x-yz x-y",
        "a-b-cd",
        "a-x",
        "foobar",
        "(foo) foo(",
        "cafés",
        "s é s",
        "foo foofoo foo-foo",
        "  lead and trail  ",
        "aaaa aa a",
        "éfoo fooé",
        "a.b a_b ab",
    ];
    sandbox.write(&repo, "a.txt", &(lines.join("\n") + "\n"));
    sandbox.commit(&repo, "one");
    let patterns =
        ["foo", "bar", "a", "(foo", "foo)", "s", "", "trail", "a-b", "x-y", "lead", "  ", "-", "b", "aa", "é", "fo"];
    for pattern in patterns {
        wrong.extend(difference(&repo, &fixed(pattern).w()));
        wrong.extend(difference(&repo, &fixed(pattern).w().i()));
    }
    let expressions = [
        "foo",
        "a(-b)?",
        "x-?y?",
        "a-b-c|b",
        "a-|^x",
        "foo|foobar",
        "a-b|a",
        "a-b\na",
        "a*",
        "a+",
        "[a-z]+",
        "[a-z]{2}",
        "o.f",
        "(a|ab)c?",
        "^foo",
        "foo$",
        "s",
        "\\Ba",
        "a b",
        "x.?y",
    ];
    for pattern in expressions {
        wrong.extend(difference(&repo, &regex(pattern).w()));
        wrong.extend(difference(&repo, &regex(pattern).w().i()));
    }
    for (pattern, apart, written) in [
        ("\\bfoo", Apart::MacAndWindows, "a.txt 1:9 8:2 11:1 14:7"),
        ("foo\\b", Apart::Mac, "a.txt 1:9 8:2 11:1 14:3"),
        (".", Apart::MacAndWindows, "a.txt 3:1 4:1 5:1 6:1 9:6 10:1 12:1 13:9 15:1"),
        ("\\<a", Apart::Mac, "a.txt 3:1 5:1 6:1 13:9 15:1"),
        ("a\\>", Apart::Mac, "a.txt 3:1 5:1 6:1 13:9 15:1"),
    ] {
        wrong.extend(difference_from(written, &repo, &regex(pattern).w(), apart));
        wrong.extend(difference_from(written, &repo, &regex(pattern).w().i(), apart));
    }
    none(wrong);
}

#[test]
fn word_assertions_are_gits() {
    let mut wrong = Vec::new();
    let sandbox = Sandbox::new("assertions");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "abc abc_ -abc- ábc abc9\nfoo\n a \n__\né_é x‿y a\u{301}b\n");
    sandbox.commit(&repo, "one");
    // (without a match on every system, for another reason on macOS)
    wrong.extend(difference(&repo, &regex("\\Babc")));
    wrong.extend(difference(&repo, &regex("\\Babc").i()));
    for (pattern, apart, written) in [
        ("\\babc\\b", Apart::Mac, "a.txt 1:1"),
        ("\\<abc", Apart::Mac, "a.txt 1:1"),
        ("abc\\>", Apart::Mac, "a.txt 1:1"),
        ("c\\B", Apart::Mac, "a.txt 1:7"),
        ("\\ba", Apart::Mac, "a.txt 1:1 3:2 5:13"),
        ("\\b", Apart::MacAndWindows, "a.txt 1:1 2:1 3:2 4:1 5:1"),
        ("\\bfoo|bar\\b", Apart::Mac, "a.txt 2:1"),
        ("\\w+", Apart::MacAndWindows, "a.txt 1:1 2:1 3:2 4:1 5:1"),
        ("\\W+", Apart::MacAndWindows, "a.txt 1:4 3:1 5:6"),
        ("\\s\\<", Apart::Mac, "a.txt 1:4 3:1 5:6"),
        ("\\<\\w{3}\\>", Apart::MacAndWindows, "a.txt 1:1 2:1 5:1"),
        ("(\\<a|_)\\b", Apart::MacAndWindows, "a.txt 1:8 3:2 4:2 5:13"),
        ("\\b.\\b", Apart::MacAndWindows, "a.txt 1:4 3:2 5:6"),
        ("a\\b", Apart::Mac, "a.txt 3:2 5:13"),
        ("\\bb", Apart::MacAndWindows, "a.txt 5:16"),
        ("x\\b", Apart::Mac, "a.txt 5:7"),
        ("\\by", Apart::Mac, "a.txt 5:11"),
    ] {
        wrong.extend(difference_from(written, &repo, &regex(pattern), apart));
        wrong.extend(difference_from(written, &repo, &regex(pattern).i(), apart));
    }
    none(wrong);
}

/// The matches in a line, as `git grep -o` tells them.
#[track_caller]
fn same_marks(folder: &Path, ask: &Ask) {
    let (git, location) = open(folder);
    let expected = parse(&git_says(folder, &arguments(ask, false, true)).unwrap(), None);
    let (files, _) = engine(&git, &location, ask).unwrap();
    let mut marked = Vec::new();
    for file in &files {
        let GrepContent::Lines(lines) = &file.content else { continue };
        for line in lines {
            for mark in &line.marks {
                let text = line.text[mark.clone()].to_string();
                marked.push((file.path.clone(), Some((line.number, mark.start as u64 + 1, text))));
            }
        }
    }
    assert_eq!(marked, expected, "{ask:?}");
}

#[test]
fn every_match_of_a_line_is_marked_as_git_prints_it() {
    let sandbox = Sandbox::new("marks");
    let repo = sandbox.init("repo");
    sandbox.write(
        &repo,
        "a.txt",
        "foo foofoo foo-foo\nab a abab\n12 345 x6\nFOO Foo\nfooooo fo\naaaa\nvalue valid invalid values VALID\n",
    );
    sandbox.commit(&repo, "one");
    for pattern in ["foo", "a", "ab", "o", "aa"] {
        same_marks(&repo, &fixed(pattern));
        same_marks(&repo, &fixed(pattern).i());
        same_marks(&repo, &fixed(pattern).w());
    }
    for pattern in [
        "a|ab",
        "o+",
        "fo+",
        "f.o",
        "[0-9]+",
        "(ab)+",
        "a|ab\nabab",
        "fo{2,4}",
        "[a-z]*o",
        "(o|oo)",
        "a(b|bab)",
        "[[:digit:]]+|[[:alpha:]]",
        "x6|6",
        "aa|a",
    ] {
        same_marks(&repo, &regex(pattern));
        same_marks(&repo, &regex(pattern).i());
    }
    // Alternatives of one length: every match from a start has one end, which takes fewer steps to find.
    for pattern in ["val(ue|id)", "f(oo|o-)", "(ab|ba){2}", "(a|b)(b|a)", "o(o| )f|aaa", "(^ab|12) ", "x(6|7)$|ab"] {
        same_marks(&repo, &regex(pattern));
        same_marks(&repo, &regex(pattern).i());
        same_marks(&repo, &regex(pattern).w());
    }
}

// ---- Git's language ----

#[test]
fn extended_expressions_mean_what_they_mean_to_git() {
    let sandbox = Sandbox::new("language");
    let repo = sandbox.init("repo");
    let text = "aaaa\naaab{2}\nabc a{1} {x} }x ) ] d n t a\n-x a- a b %-- [ ^ $ .\n\\ \\w \\d\n123\tx\nab\naXb\n\
                [:alpha:] :alph\n";
    sandbox.write(&repo, "a.txt", text);
    sandbox.commit(&repo, "one");
    let patterns = [
        "a{2}",
        "a{2,}",
        "a{01}",
        "a{32767}",
        "a{32768}",
        "a{ 1}",
        "a{1 }",
        "a{2,1}",
        "a{2,3,4}",
        "a{",
        "a{x",
        "a{1",
        "a{1,",
        "a{x}",
        "a{1x}",
        "a{,x",
        "a{,x}",
        "a{}",
        "{x}",
        "{",
        "{2}",
        "{,1}",
        "a|{",
        "({",
        "}",
        "x}",
        ")",
        "a)",
        "]",
        "\\d",
        "\\n",
        "\\t",
        "\\a",
        "\\.",
        "\\-",
        "\\]",
        "\\}",
        "\\{",
        "\\)",
        "\\(",
        "\\\\",
        "\\^",
        "\\$",
        "()",
        "a()b",
        "()*",
        "(){2}",
        "(a$)*",
        "\\w*",
        "a^",
        "$a",
        "a$b",
        "a(^)",
        "^^a",
        "a$$",
        "(^a)",
        "b|^a",
        "$^",
        "(^)*",
        "*",
        "*a",
        "+a",
        "?a",
        "(*a)",
        "a(*)",
        "a|*b",
        "|*",
        "^*",
        "^+",
        "^?",
        "x^*",
        "$*",
        "$?",
        "$+",
        "\\<*",
        "\\>*",
        "\\b*",
        "\\b+",
        "\\B*",
        "a\\b{2}",
        "(^*)",
        "a|^*",
        ".^*",
        "^{2}",
        "${1}",
        "\\<{1}",
        "a{1}{",
        "(?i)abc",
        "(?:ab)",
        "(",
        "(a",
        "a(",
        "((a)",
        "(a))",
        "[]a]",
        "[^]a]",
        "[a-]",
        "[-a]",
        "[a-c-]",
        "[-]",
        "[^-]",
        "[]-a]",
        "[--a]",
        "[%--]",
        "[\\-a]",
        "[---]",
        "[a\\]",
        "[\\w]",
        "[!a]",
        "[[:digit:]-]",
        "[[.a.]]",
        "[a-[.c.]]",
        "[[=a=]]",
        "[[.-.]]",
        "[[.].]]",
        "[[===]]",
        "[z-a]",
        "[a-c-e]",
        "[[:alpha:]-z]",
        "[a-[:alpha:]]",
        "[a--]",
        "[a--b]",
        "[z-[.a.]]",
        "[",
        "[a",
        "[]",
        "[^]",
        "[[:alpha:]",
        "[a-",
        "[:alpha:]",
        "[[.space.]]",
        "[[.ch.]]",
        "[[=ab=]]",
        "[[==]]",
        "[[:foo:]]",
        "[[:ALPHA:]]",
        "[[:word:]]",
        "[[:ascii:]]",
        "[[::]]",
        "x\\",
        "\\",
        "[\t-b]",
        "[[:alpha:][:digit:]]",
        "[^[:alnum:][:space:]]",
    ];
    // The regular expressions of macOS read these otherwise (see `Apart`). Those with a match in every line:
    let every_line = "a.txt 1:1 2:1 3:1 4:1 5:1 6:1 7:1 8:1 9:1";
    let of_every_line =
        ["a{,2}", "a{,}", "a{1}*", "a||b", "|a", "a|", "||", "(|a)", "(|)", "a**", "a*+", "a+?", "a??", "a{2}?"];
    // Those that are errors:
    let errors = [
        "a{ 1}",
        "a{",
        "a{x",
        "a{x}",
        "a{,x",
        "a{,x}",
        "a{}",
        "{x}",
        "{",
        "{,1}",
        "a|{",
        "\\<*",
        "\\>*",
        "\\b*",
        "\\b+",
        "\\B*",
        "a\\b{2}",
        "\\<{1}",
        "a{1}{",
        "[[.space.]]",
    ];
    // Those with a match in some lines:
    let some_lines = [("a{2}+", "a.txt 1:1 2:1"), ("a{2}{2}", "a.txt 1:1"), ("a.*?b", "a.txt 2:1 3:1 4:4 7:1 8:1")];
    let (git, location) = open(&repo);
    let mut told = Vec::new();
    let written = of_every_line.map(|pattern| (pattern, every_line)).into_iter().chain(some_lines);
    for (pattern, written) in written {
        told.extend(difference_from(written, &repo, &regex(pattern), Apart::Mac));
    }
    for pattern in errors {
        let is_error = engine(&git, &location, &regex(pattern)).is_err_and(|error| error.is::<BadPattern>());
        if !is_error {
            told.push(format!("{pattern}: not told as an error"));
        }
    }
    for pattern in patterns {
        let ask = regex(pattern);
        if cfg!(target_os = "macos") && errors.contains(&pattern) {
            continue;
        }
        let mut theirs = oracle(&repo, &ask);
        if let Ok(theirs) = &mut theirs {
            without_lines_beyond_the_file(&repo, theirs);
        }
        let ours = engine(&git, &location, &ask);
        match (theirs, ours) {
            (Ok(theirs), Ok((files, _))) => {
                if rows(&files) != theirs {
                    told.push(format!("{pattern:?}: {:?} where Git has {theirs:?}", rows(&files)));
                }
            }
            (Err(said), Err(error)) => {
                let bad = error.downcast_ref::<BadPattern>();
                // Git's "too big" for a count: ours is a refusal of the size.
                if bad.is_none() && unsupported(&error).is_none() {
                    told.push(format!("{pattern:?}: {error:#} where Git says {said}"));
                }
            }
            (Ok(theirs), Err(error)) => {
                if pattern != "a{32767}" {
                    told.push(format!("{pattern:?}: refused ({error:#}) where Git has {theirs:?}"));
                }
            }
            (Err(said), Ok(_)) => told.push(format!("{pattern:?}: answered where Git says {said}")),
        }
    }
    none(told);
}

#[test]
fn what_git_answers_and_the_engine_cannot_is_refused_by_name() {
    let sandbox = Sandbox::new("refused");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "abab\n");
    sandbox.commit(&repo, "one");
    let (git, location) = open(&repo);
    for (pattern, named) in [("(ab)\\1", "\\1"), ("\\`a", "\\`"), ("a\\'", "\\'"), ("a{32767}", "too large")] {
        let error = engine(&git, &location, &regex(pattern)).unwrap_err();
        let refused = unsupported(&error).unwrap_or_else(|| panic!("{pattern}: {error:#}"));
        assert_eq!(refused.operation, "search for this pattern", "{pattern}");
        assert!(refused.requirement.contains(named), "{pattern}: {}", refused.requirement);
    }
    let deep = format!("{}a{}", "(".repeat(200), ")".repeat(200));
    let long = "a".repeat(10_000);
    let many = "((a{100}){100}){100}";
    for pattern in [deep.as_str(), &long, many] {
        let error = engine(&git, &location, &regex(pattern)).unwrap_err();
        assert!(unsupported(&error).is_some(), "{error:#}");
    }
    // Git's own errors are told with the place where they show.
    let error = engine(&git, &location, &regex("ab(cd")).unwrap_err();
    let bad = error.downcast_ref::<BadPattern>().unwrap();
    assert_eq!((bad.at, bad.message.as_str()), (Some(2), "The ( has no closing )."));
    let error = engine(&git, &location, &regex("x\n*")).unwrap_err();
    assert_eq!(error.downcast_ref::<BadPattern>().unwrap().at, Some(2));
    // A plain pattern has no language.
    assert!(engine(&git, &location, &fixed("(ab)\\1 [ {")).is_ok());
    // Git under a UTF-8 language takes ranges beyond ASCII for errors; by the code points they mean something.
    sandbox.write(&repo, "b.txt", "é\n");
    let (files, _) = engine(&git, &location, &regex("[à-ÿ]").at(WITH_NEW)).unwrap();
    assert_eq!(rows(&files), [("b.txt".to_string(), Some((1, 1, "é".to_string())))]);
}

/// One line of `c.txt` for each character.
fn characters_file(sandbox: &Sandbox, characters: &str) -> std::path::PathBuf {
    let repo = sandbox.init("repo");
    let text: String = characters.chars().map(|c| format!("{c}\n")).collect();
    sandbox.write(&repo, "c.txt", &text);
    // (one of them can be a NUL: the file is still read as text)
    sandbox.write(&repo, ".gitattributes", "c.txt diff\n");
    sandbox.commit(&repo, "one");
    repo
}

/// The characters of `characters_file` that were found.
fn found(rows: &Result<Vec<Row>, String>, characters: &str) -> String {
    let all: Vec<char> = characters.chars().collect();
    let numbers = rows.iter().flatten().map(|(_, line)| line.as_ref().expect("a line").0);
    numbers.map(|number| all[number as usize - 1]).collect()
}

/// The characters of `all` that are in `these`, or that are not.
fn of(all: &str, these: &str, are_in: bool) -> String {
    all.chars().filter(|&c| these.contains(c) == are_in).collect()
}

/// Letters on which Git's answers part under Linux: what a Git with PCRE2 has for them as plain text (that is the everyday Git), and
/// what the system's library has, which every Git asks for letters in brackets and one without PCRE2 for all.
const PARTED: &[(&str, &str, &str)] = &[
    ("iI", "iI", "iIı"),
    ("ı", "ı", "iIı"),
    ("kK", "kK\u{212a}", "kK"),
    ("\u{212a}", "kK\u{212a}", "\u{212a}"),
    ("ωΩ", "ωΩ\u{2126}", "ωΩ"),
    ("\u{2126}", "ωΩ\u{2126}", "\u{2126}"),
    ("åÅ", "åÅ\u{212b}", "åÅ"),
    ("\u{212b}", "åÅ\u{212b}", "\u{212b}"),
    ("θϑΘ", "θϑΘϴ", "θϑΘ"),
    ("ϴ", "θϑΘϴ", "ϴ"),
    ("ß", "ßẞ", "ß"),
    ("ẞ", "ßẞ", "ẞ"),
];

/// Ignored case is Unicode's simple case folding, on every system: each of these is a group whose letters are found by each other.
/// Git's answers go by the libraries it was built with; where they part, they are in `PARTED`.
#[test]
fn ignored_case_is_simple_case_folding() {
    let groups = [
        "iI",
        "ı",
        "İ",
        "sSſ",
        "σςΣ",
        "µμΜ",
        "βϐΒ",
        "θϑΘϴ",
        "ǅǆǄ",
        "kK\u{212a}",
        "ωΩ\u{2126}",
        "åÅ\u{212b}",
        "ßẞ",
        "éÉ",
        "ᾀᾈ",
        "ẛṡṠ",
        "aA",
        "zZ",
        "_",
        "1",
        "κϰΚ",
        "εϵΕ",
        "πϖ",
        "ρϱ",
        "φϕ",
        "日",
        "ª",
        "א",
        "٣",
        "-",
        "ɷ",
    ];
    // (for the ranges below)
    let signs = "^[{|`~\\";
    let all = groups.concat() + signs;
    let sandbox = Sandbox::new("case");
    let repo = characters_file(&sandbox, &all);
    let mut wrong = Vec::new();
    // Git's side is only asked under Linux: elsewhere it has no language here in which these are letters.
    let builds = cfg!(target_os = "linux").then(|| git_says(&repo, &["grep", "-P", "\\w"].map(String::from)).is_ok());
    for group in groups {
        for letter in group.chars() {
            let parted = PARTED.iter().find(|(letters, _, _)| letters.contains(letter));
            let bracket = parted.map_or(group, |(_, _, by_the_system)| by_the_system);
            let plain = match (parted, builds) {
                (Some((_, by_pcre2, _)), Some(true)) => by_pcre2,
                _ => bracket,
            };
            for (ask, ours, gits) in [
                (fixed(&letter.to_string()), of(&all, group, true), of(&all, plain, true)),
                (regex(&letter.to_string()), of(&all, group, true), of(&all, plain, true)),
                (regex(&format!("[{letter}]")), of(&all, group, true), of(&all, bracket, true)),
                (regex(&format!("[^{letter}]")), of(&all, group, false), of(&all, bracket, false)),
            ] {
                let ask = ask.i().only(&["c.txt"]);
                let answers = found(&answer(&repo, &ask), &all);
                if answers != ours {
                    wrong.push(format!("{ask}: {answers} and not {ours}"));
                }
                if builds.is_some() {
                    let answers = found(&oracle(&repo, &ask), &all);
                    if answers != gits {
                        wrong.push(format!("{ask}: Git has {answers} and not {gits}"));
                    }
                }
            }
        }
    }
    none(wrong);
}

#[test]
fn ranges_and_classes_where_case_is_ignored() {
    let all = "iIsSσΣéÉßaAzZkK_1日ª٣-^[{|`~\\";
    let sandbox = Sandbox::new("case-ranges");
    let repo = characters_file(&sandbox, all);
    let letters = "iIsSaAzZkK";
    let every_letter = "iIsSσΣéÉßaAzZkK日ª٣";
    let mut wrong = Vec::new();
    for (pattern, chosen) in [
        ("[a-z]", letters.to_string()),
        ("[A-Z]", letters.to_string()),
        ("[^a-z]", of(all, letters, false)),
        // (every letter, those without a case too)
        ("[[:lower:]]", every_letter.to_string()),
        ("[[:upper:]]", every_letter.to_string()),
        ("[^[:upper:]]", of(all, every_letter, false)),
        ("\\w", format!("{every_letter}_1")),
        (".", all.to_string()),
        // (the ends of a range count as capitals)
        ("[0-z]", format!("{letters}1")),
        ("[^a-|]", of(all, &format!("{letters}^[_`{{|\\"), false)),
        ("[[-|]", "^[_`{|\\".to_string()),
        ("[A-z]", letters.to_string()),
        ("[a-\\]", format!("{letters}[\\")),
        ("[ -~]", of(all, "σΣéÉß日ª٣", false)),
    ] {
        let ask = regex(pattern).i().only(&["c.txt"]);
        let (ours, chosen) = (found(&answer(&repo, &ask), all), of(all, &chosen, true));
        if ours != chosen {
            wrong.push(format!("{ask}: {ours} and not {chosen}"));
        }
        if cfg!(target_os = "linux") {
            wrong.extend(difference(&repo, &ask));
        }
    }
    let (git, location) = open(&repo);
    // Errors only where case is ignored. (To Git, too, but on macOS, where at least one of them is none.)
    for pattern in ["[_-z]", "[Z-a]"] {
        let (plain, folded) = (regex(pattern), regex(pattern).i());
        let is_bad = engine(&git, &location, &folded).is_err_and(|error| error.is::<BadPattern>());
        if !is_bad || engine(&git, &location, &plain).is_err() {
            wrong.push(format!("{pattern}: not an error with ignored case alone"));
        }
        if !cfg!(target_os = "macos") && (oracle(&repo, &folded).is_ok() || oracle(&repo, &plain).is_err()) {
            wrong.push(format!("{pattern}: to Git not an error with ignored case alone"));
        }
    }
    // (ranges beyond ASCII are an error to Git under Linux)
    let ask = regex("[α-ω]").i();
    let ours = found(&answer(&repo, &ask), all);
    if ours != "σΣ" {
        wrong.push(format!("{ask}: {ours} and not σΣ"));
    }
    none(wrong);
}

/// The classes hold what they hold to Git under a UTF-8 language of Linux; Git is only asked there: elsewhere it has no such
/// language here.
#[test]
fn the_classes_are_gits_under_a_utf8_language() {
    let all = "aZéÉǅſ中ｱ1١۵०²½Ⅻⅻ①_ \t\u{b}\u{c}\u{d}\u{85}\u{a0}\u{1680}\u{180e}\u{2000}\u{2003}\u{2007}\u{200a}\u{200b}\u{202f}\u{205f}\u{3000}\u{feff}\u{2028}\u{2029}\u{1}\u{1f}\u{7f}\u{9f}\0!-€§±\u{301}\u{345}\u{903}‿ªºʰⓐⒶᴬ😀\u{e000}\u{378}\u{10ffff}\u{ad}\u{600}";
    let sandbox = Sandbox::new("classes");
    let repo = characters_file(&sandbox, all);
    let mut wrong = Vec::new();
    for (inside, held) in [
        ("alnum", "aZéÉǅſ中ｱ1١۵०Ⅻⅻ\u{345}\u{903}ªºʰⓐⒶᴬ"),
        ("alpha", "aZéÉǅſ中ｱ١۵०Ⅻⅻ\u{345}\u{903}ªºʰⓐⒶᴬ"),
        ("blank", " \t\u{1680}\u{2000}\u{2003}\u{200a}\u{205f}\u{3000}"),
        ("cntrl", "\t\u{b}\u{c}\u{d}\u{85}\u{2028}\u{2029}\u{1}\u{1f}\u{7f}\u{9f}\0"),
        ("digit", "1"),
        (
            "graph",
            "aZéÉǅſ中ｱ1١۵०²½Ⅻⅻ①_\u{a0}\u{180e}\u{2007}\u{200b}\u{202f}\u{feff}!-€§±\u{301}\u{345}\u{903}‿ªºʰⓐⒶᴬ😀\u{e000}\u{ad}\u{600}",
        ),
        ("lower", "aéǅſⅻ\u{345}ªºʰⓐᴬ"),
        (
            "print",
            "aZéÉǅſ中ｱ1١۵०²½Ⅻⅻ①_ \u{a0}\u{1680}\u{180e}\u{2000}\u{2003}\u{2007}\u{200a}\u{200b}\u{202f}\u{205f}\u{3000}\u{feff}!-€§±\u{301}\u{345}\u{903}‿ªºʰⓐⒶᴬ😀\u{e000}\u{ad}\u{600}",
        ),
        ("punct", "²½①_\u{a0}\u{180e}\u{2007}\u{200b}\u{202f}\u{feff}!-€§±\u{301}‿😀\u{e000}\u{ad}\u{600}"),
        ("space", " \t\u{b}\u{c}\u{d}\u{1680}\u{2000}\u{2003}\u{200a}\u{205f}\u{3000}\u{2028}\u{2029}"),
        ("upper", "ZÉǅⅫⒶ"),
        ("xdigit", "a1"),
    ] {
        let word = held.to_string() + "_";
        let mut patterns = vec![(format!("[[:{inside}:]]"), held, true), (format!("[^[:{inside}:]]"), held, false)];
        match inside {
            "space" => patterns.extend([("\\s".to_string(), held, true), ("\\S".to_string(), held, false)]),
            "alnum" => patterns.extend([
                ("\\w".to_string(), &*word, true),
                ("\\W".to_string(), &*word, false),
                ("\\b".to_string(), &*word, true),
            ]),
            _ => {}
        }
        for (pattern, held, are_in) in patterns {
            let ask = regex(&pattern).only(&["c.txt"]);
            let (ours, held) = (found(&answer(&repo, &ask), all), of(all, held, are_in));
            if ours != held {
                wrong.push(format!("{ask}: {ours:?} and not {held:?}"));
            }
            if cfg!(target_os = "linux") {
                wrong.extend(difference(&repo, &ask));
            }
        }
    }
    // (a NUL is no character for the dot, and one that is not `a`)
    let no_nul = all.replace('\0', "");
    for (pattern, held) in [(".", &*no_nul), ("a\\b", "a"), ("[^a]", &all[1..])] {
        let ask = regex(pattern).only(&["c.txt"]);
        assert_eq!(found(&answer(&repo, &ask), all), held, "{ask}");
        if cfg!(target_os = "linux") {
            wrong.extend(difference(&repo, &ask));
        }
    }
    none(wrong);
}

// ---- binary files and attributes ----

#[test]
fn binary_files_are_those_of_git() {
    let mut wrong = Vec::new();
    let sandbox = Sandbox::new("binary");
    let repo = sandbox.init("repo");
    sandbox.write_bytes(&repo, "zero.bin", b"foo\0bar\n");
    let mut late = vec![b'x'; 7999];
    late.extend_from_slice(b"\0\nfoo\n");
    sandbox.write_bytes(&repo, "zero-7999.txt", &late);
    let mut later = vec![b'x'; 8000];
    later.extend_from_slice(b"\0\nfoo\n");
    sandbox.write_bytes(&repo, "zero-8000.txt", &later);
    for name in ["a.bin", "b.nodiff", "c.macro", "d.text", "e.bindriver", "f.textdriver", "g.autodriver"] {
        sandbox.write_bytes(&repo, name, b"foo\0 text\nfoo\n");
    }
    for name in ["h.conv", "i.unknown", "j.notdiff", "k.notext", "l.info"] {
        sandbox.write_bytes(&repo, name, b"foo plain\n");
    }
    sandbox.write_bytes(&repo, "m.bin", b"no match\0\n");
    sandbox.write(
        &repo,
        ".gitattributes",
        "*.bin binary\n*.nodiff -diff\n[attr]mine -diff\n*.macro mine\n*.text diff\n*.bindriver diff=bin\n\
         *.textdriver diff=text\n*.autodriver diff=auto\n*.conv diff=conv\n*.unknown diff=unknown\n\
         *.notdiff !diff\n*.notext -text\n",
    );
    for (key, value) in [("diff.bin.binary", "true"), ("diff.text.binary", "false"), ("diff.auto.binary", "auto")] {
        run(&repo, &["config", key, value]);
    }
    // A textconv program would leave this file behind.
    let marker = sandbox.path(&["textconv-ran"]);
    let program = format!("touch '{}';", marker.to_string_lossy().replace('\\', "/"));
    run(&repo, &["config", "diff.conv.textconv", &program]);
    std::fs::write(repo.join(".git/info/attributes"), "*.info binary\n").unwrap();
    let head = sandbox.commit(&repo, "one");
    for place in each_place(&head) {
        wrong.extend(difference(&repo, &fixed("foo").at(place.clone())));
        wrong.extend(difference(&repo, &regex("fo+").at(place)));
    }
    assert!(!marker.exists(), "a textconv program was started");
    // The working folder's rules are taken for a commit too, and none from its tree.
    sandbox.write(&repo, ".gitattributes", "*.txt binary\n");
    for place in each_place(&head) {
        wrong.extend(difference(&repo, &fixed("foo").at(place)));
    }
    // Rules that are only staged count for the working folder and the index, not for a commit.
    run(&repo, &["add", ".gitattributes"]);
    std::fs::remove_file(repo.join(".gitattributes")).unwrap();
    for place in each_place(&head) {
        wrong.extend(difference(&repo, &fixed("foo").at(place)));
    }
    // The size that makes Git's diffs call a file binary does not count here.
    run(&repo, &["config", "core.bigFileThreshold", "10"]);
    for place in each_place(&head) {
        wrong.extend(difference(&repo, &fixed("foo").at(place)));
    }
    none(wrong);
}

#[test]
fn a_bare_repository_is_searched_in_its_commits() {
    let sandbox = Sandbox::new("bare");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.bin", "foo\n");
    sandbox.write(&repo, "b.txt", "foo\n");
    sandbox.write(&repo, ".gitattributes", "*.bin binary\n");
    let head = sandbox.commit(&repo, "one");
    let bare = sandbox.path(&["bare.git"]);
    run(&sandbox.root, &["clone", "--quiet", "--bare", "repo", "bare.git"]);
    let (git, location) = open(&bare);
    assert!(location.worktree_path.is_none(), "a bare repository");
    let ask = fixed("foo").at(GrepPlace::Commit(head.clone()));
    // (the rules in the commit's tree are not read, info/attributes are)
    let (files, _) = engine(&git, &location, &ask).unwrap();
    assert_eq!(rows(&files), oracle(&bare, &ask).unwrap());
    std::fs::write(bare.join("info").join("attributes"), "*.txt binary\n").unwrap();
    let (files, _) = engine(&git, &location, &ask).unwrap();
    assert_eq!(rows(&files), oracle(&bare, &ask).unwrap());
    assert_eq!(files.iter().filter(|file| file.content == GrepContent::Binary).count(), 1);
    // Nothing is staged, and there is no working folder.
    let (files, _) = engine(&git, &location, &fixed("foo").at(GrepPlace::Staged)).unwrap();
    assert!(files.is_empty());
    assert!(engine(&git, &location, &fixed("foo")).is_err());
}

// ---- which files ----

#[test]
fn the_files_searched_are_those_of_git() {
    let mut wrong = Vec::new();
    let sandbox = Sandbox::new("which");
    let repo = sandbox.init("repo");
    let files = [
        "changed",
        "staged-then-changed",
        "deleted",
        "conflict",
        "assumed",
        "assumed-gone",
        "left-out",
        "same",
        "ignored.log",
        "folder/inner",
        "now-link",
        "now-folder",
    ];
    for name in files {
        sandbox.write(&repo, name, &format!("foo committed {name}\n"));
    }
    sandbox.write(&repo, ".gitignore", "*.log\nskipped/\n");
    run(&repo, &["add", "-f", "ignored.log"]);
    // A nested repository below a folder that has tracked files, and one that is new.
    sandbox.write(&repo, "nested/tracked", "foo in nested tracked\n");
    run(&repo, &["add", "nested/tracked"]);
    sandbox.commit(&repo, "one");
    // A submodule, and one that was never initialised but has files.
    let inner = sandbox.init("inner");
    sandbox.write(&inner, "f", "foo in submodule\n");
    sandbox.commit(&inner, "s");
    let inner_path = inner.to_string_lossy().replace('\\', "/");
    run(&repo, &["-c", "protocol.file.allow=always", "submodule", "add", "--quiet", &inner_path, "module"]);
    let head = sandbox.commit(&repo, "two");
    // The conflict.
    run(&repo, &["checkout", "--quiet", "-b", "side"]);
    sandbox.write(&repo, "conflict", "foo side\n");
    sandbox.commit(&repo, "side");
    run(&repo, &["checkout", "--quiet", "main"]);
    sandbox.write(&repo, "conflict", "foo main\n");
    sandbox.commit(&repo, "main");
    let merge = common::command().current_dir(&repo).args(["merge", "side"]).output().unwrap();
    assert!(!merge.status.success(), "a conflict");
    // The states of the working folder.
    run(&repo, &["init", "--quiet", "nested"]);
    sandbox.write(&repo, "nested/loose", "foo nested loose\n");
    run(&repo, &["init", "--quiet", "other"]);
    sandbox.write(&repo, "other/file", "foo other repository\n");
    sandbox.write(&repo, "changed", "foo changed\n");
    sandbox.write(&repo, "staged-then-changed", "foo staged\n");
    run(&repo, &["add", "staged-then-changed"]);
    sandbox.write(&repo, "staged-then-changed", "foo changed again\n");
    sandbox.write(&repo, "added", "foo added\n");
    run(&repo, &["add", "added"]);
    sandbox.write(&repo, "intent", "foo intent\n");
    run(&repo, &["add", "-N", "intent"]);
    std::fs::remove_file(repo.join("deleted")).unwrap();
    run(&repo, &["update-index", "--assume-unchanged", "assumed", "assumed-gone"]);
    sandbox.write(&repo, "assumed", "foo not looked at\n");
    std::fs::remove_file(repo.join("assumed-gone")).unwrap();
    run(&repo, &["update-index", "--skip-worktree", "left-out"]);
    sandbox.write(&repo, "left-out", "foo on disk\n");
    sandbox.write(&repo, "new", "foo new\n");
    sandbox.write(&repo, "folder/new", "foo new in folder\n");
    sandbox.write(&repo, "new.log", "foo ignored\n");
    sandbox.write(&repo, "skipped/inside", "foo in an ignored folder\n");
    std::fs::remove_file(repo.join("now-folder")).unwrap();
    sandbox.write(&repo, "now-folder/below", "foo below\n");
    std::fs::remove_file(repo.join("now-link")).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("same", repo.join("now-link")).unwrap();
        std::os::unix::fs::symlink("same", repo.join("new-link")).unwrap();
        std::os::unix::fs::symlink("folder", repo.join("link-to-folder")).unwrap();
        let made = std::process::Command::new("mkfifo").arg(repo.join("new-fifo")).status().unwrap();
        assert!(made.success(), "mkfifo");
        let made = std::process::Command::new("mkfifo").arg(repo.join("folder/pipe")).status().unwrap();
        assert!(made.success(), "mkfifo");
    }
    for place in each_place(&head) {
        wrong.extend(difference(&repo, &fixed("foo").at(place.clone())));
        wrong.extend(difference(&repo, &regex("foo [a-z]+").at(place)));
    }
    // A submodule's folder without a repository in it: its files are new files.
    std::fs::rename(repo.join("module"), sandbox.path(&["module-moved"])).unwrap();
    sandbox.write(&repo, "module/loose", "foo loose in a submodule's folder\n");
    for place in each_place(&head) {
        wrong.extend(difference(&repo, &fixed("foo").at(place)));
    }
    // Capitals: a new file whose name differs only in them.
    run(&repo, &["config", "core.ignorecase", "true"]);
    sandbox.write(&repo, "SAME", "foo in capitals\n");
    for place in each_place(&head) {
        wrong.extend(difference(&repo, &fixed("foo").at(place)));
    }
    none(wrong);
}

/// With `core.ignorecase` a file whose name on the disk differs from the tracked one only in capitals is that file, where the
/// disk says so too (Windows, macOS): it is not searched a second time as a new one.
#[test]
fn a_tracked_file_under_other_capitals_is_searched_once() {
    let sandbox = Sandbox::new("capitals");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "README", "foo read\n");
    sandbox.write(&repo, "Folder/inner", "foo inner\n");
    sandbox.write(&repo, "other", "foo other\n");
    sandbox.commit(&repo, "one");
    run(&repo, &["config", "core.ignorecase", "true"]);
    let one_file = repo.join("readme").exists();
    std::fs::rename(repo.join("README"), repo.join("readme")).unwrap();
    std::fs::rename(repo.join("Folder"), repo.join("folder")).unwrap();
    let (git, location) = open(&repo);
    let (files, summary) = engine(&git, &location, &fixed("foo").at(WITH_NEW)).unwrap();
    let names: Vec<&str> = files.iter().map(|file| file.path.as_str()).collect();
    // (where capitals count on the disk, the tracked names are gone and the others are new)
    let expected = if one_file { ["Folder/inner", "README", "other"] } else { ["folder/inner", "other", "readme"] };
    assert_eq!(names, expected);
    assert_eq!((summary.files_searched, summary.unread), (3, Vec::new()));
}

#[cfg(unix)]
#[test]
fn a_link_on_the_way_to_a_file_is_followed_as_git_does() {
    let sandbox = Sandbox::new("through-link");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "folder/file", "foo\n");
    let head = sandbox.commit(&repo, "one");
    std::fs::rename(repo.join("folder"), repo.join("moved")).unwrap();
    std::os::unix::fs::symlink("moved", repo.join("folder")).unwrap();
    for place in each_place(&head) {
        same(&repo, &fixed("foo").at(place));
    }
    // A loop of links on the way is a file that cannot be read.
    std::fs::remove_file(repo.join("folder")).unwrap();
    std::os::unix::fs::symlink("folder", repo.join("folder")).unwrap();
    let (git, location) = open(&repo);
    let (files, summary) = engine(&git, &location, &fixed("foo")).unwrap();
    assert!(files.is_empty());
    assert_eq!(summary.unread.len(), 1, "{:?}", summary.unread);
}

#[cfg(unix)]
#[test]
fn names_that_are_not_text_are_searched_and_files_that_cannot_be_read_are_named() {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;
    let sandbox = Sandbox::new("names");
    let repo = sandbox.init("repo");
    for name in ["a", "a\u{e9}", "a\u{e9}b", "b", "plain", "locked"] {
        sandbox.write(&repo, name, "foo\n");
    }
    sandbox.commit(&repo, "one");
    // (the disk of macOS takes no name that is not text: there these files are in the index and the commit only)
    let on_disk = cfg!(target_os = "linux");
    let latin = std::ffi::OsStr::from_bytes(b"caf\xe9.txt");
    let odd: [(&[u8], &str, &str); 4] = [
        (b"caf\xe9.txt", "100644", "foo\n"),
        // A second name that reads the same once the byte that is no text is replaced.
        (b"caf\xe8.txt", "100644", "foo other\n"),
        // A name whose order among the others is another one once that byte is replaced.
        (b"a\x80b", "100644", "foo\n"),
        // (a link is not searched, and is no new file)
        (b"link\xe9", "120000", "plain"),
    ];
    for (name, mode, text) in odd {
        let id = common::run_input(&repo, text, &["hash-object", "-w", "--stdin"]);
        let mut entry = std::ffi::OsString::from(format!("{mode},{},", id.trim()));
        entry.push(std::ffi::OsStr::from_bytes(name));
        let mut command = common::command();
        command.current_dir(&repo).args(["update-index", "--add", "--cacheinfo"]).arg(entry);
        assert!(command.status().unwrap().success(), "{name:?}");
        let file = repo.join(std::ffi::OsStr::from_bytes(name));
        match mode {
            _ if !on_disk => {}
            "120000" => std::os::unix::fs::symlink(text, file).unwrap(),
            _ => std::fs::write(file, text).unwrap(),
        }
    }
    run(&repo, &["commit", "-qm", "two"]);
    let head = run(&repo, &["rev-parse", "HEAD"]).trim().to_string();
    // (with new files too: these are tracked, so none of them is new or left unread)
    for place in each_place(&head) {
        let is_there = on_disk || !matches!(place, GrepPlace::Checkout { .. });
        let found = same(&repo, &fixed("foo").at(place));
        let count = found.iter().filter(|(path, _)| path == "caf\u{fffd}.txt").count();
        assert_eq!(count, if is_there { 2 } else { 0 }, "{found:?}");
    }
    let (git, location) = open(&repo);
    let (files, _) = engine(&git, &location, &fixed("foo").at(GrepPlace::Staged)).unwrap();
    assert!(!files.iter().find(|file| file.path.starts_with("caf")).unwrap().path_is_text);
    if on_disk {
        // A new one is named once, beside the two that read the same.
        std::fs::write(repo.join(std::ffi::OsStr::from_bytes(b"caf\xe7.txt")), "foo new\n").unwrap();
        let (files, summary) = engine(&git, &location, &fixed("foo").at(WITH_NEW)).unwrap();
        assert_eq!(files.iter().filter(|file| file.path == "caf\u{fffd}.txt").count(), 2);
        assert_eq!(summary.unread.iter().map(|unread| unread.path.as_str()).collect::<Vec<_>>(), ["caf\u{fffd}.txt"]);
        std::fs::remove_file(repo.join(std::ffi::OsStr::from_bytes(b"caf\xe7.txt"))).unwrap();
        // A folder in the place of a tracked one is new: nothing below it is searched, and it is named.
        std::fs::remove_file(repo.join(latin)).unwrap();
        std::fs::create_dir(repo.join(latin)).unwrap();
        std::fs::write(repo.join(latin).join("inner"), "foo inner\n").unwrap();
        let (files, summary) = engine(&git, &location, &fixed("foo").at(WITH_NEW)).unwrap();
        assert_eq!(files.iter().filter(|file| file.path.starts_with("caf")).count(), 1);
        assert_eq!(summary.unread.iter().map(|unread| unread.path.as_str()).collect::<Vec<_>>(), ["caf\u{fffd}.txt"]);
        std::fs::remove_dir_all(repo.join(latin)).unwrap();
        std::fs::write(repo.join(latin), "foo\n").unwrap();
    }
    let (files, _) = engine(&git, &location, &fixed("foo")).unwrap();
    assert_eq!(files.iter().any(|file| !file.path_is_text), on_disk);
    std::fs::set_permissions(repo.join("locked"), std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(repo.join("locked")).is_ok() {
        common::not_run("a file that cannot be read: this user reads every file");
        return;
    }
    let (files, summary) = engine(&git, &location, &fixed("foo")).unwrap();
    assert_eq!(files.len(), if on_disk { 8 } else { 5 });
    assert_eq!(summary.unread.len(), 1);
    assert_eq!(summary.unread[0].path, "locked");
    std::fs::set_permissions(repo.join("locked"), std::fs::Permissions::from_mode(0o644)).unwrap();
}

#[test]
fn a_repository_without_commits_or_an_index() {
    let sandbox = Sandbox::new("unborn");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "new", "foo\n");
    for place in [CHECKOUT, WITH_NEW, GrepPlace::Staged] {
        same(&repo, &fixed("foo").at(place));
    }
    run(&repo, &["add", "new"]);
    for place in [CHECKOUT, WITH_NEW, GrepPlace::Staged] {
        same(&repo, &fixed("foo").at(place));
    }
    // There is no HEAD to search.
    let (git, location) = open(&repo);
    let none = "0".repeat(common::id_digits());
    assert!(engine(&git, &location, &fixed("foo").at(GrepPlace::Commit(none))).is_err());
    assert!(engine(&git, &location, &fixed("foo").at(GrepPlace::Commit("HEAD".into()))).is_err());
}

#[test]
fn a_commit_is_named_by_its_id_a_tag_or_a_tree() {
    let sandbox = Sandbox::new("tags");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a", "foo old\n");
    let old = sandbox.commit(&repo, "one");
    sandbox.write(&repo, "a", "foo new\n");
    sandbox.commit(&repo, "two");
    run(&repo, &["tag", "-a", "-m", "one", "first", &old]);
    run(&repo, &["tag", "-a", "-m", "of a tag", "second", "first"]);
    let id = |name: &str| run(&repo, &["rev-parse", name]).trim().to_string();
    for name in [old.clone(), id("first"), id("second"), id(&format!("{old}^{{tree}}"))] {
        let found = same(&repo, &fixed("foo").at(GrepPlace::Commit(name)));
        assert_eq!(found[0].1.as_ref().unwrap().2, "foo old");
    }
    let (git, location) = open(&repo);
    assert!(engine(&git, &location, &fixed("foo").at(GrepPlace::Commit(id("HEAD:a")))).is_err());
}

#[test]
fn a_linked_worktree_is_searched_as_itself() {
    let sandbox = Sandbox::new("linked");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a", "foo main\n");
    sandbox.commit(&repo, "one");
    run(&repo, &["worktree", "add", "--quiet", "-b", "other", "../linked"]);
    let linked = sandbox.path(&["linked"]);
    sandbox.write(&linked, "a", "foo linked\n");
    sandbox.write(&linked, "new", "foo new in linked\n");
    let head = run(&linked, &["rev-parse", "HEAD"]).trim().to_string();
    for place in each_place(&head) {
        same(&linked, &fixed("foo").at(place));
    }
}

/// A shallow clone with a detached HEAD is searched like any other. In a clone that was made without the contents of
/// every file, what is not there is named, and no remote is asked for it (Git would fetch it first).
#[test]
fn shallow_detached_and_partial_clones() {
    let sandbox = Sandbox::new("clones");
    let origin = sandbox.init("origin");
    sandbox.write(&origin, "a", "foo old\n");
    sandbox.commit(&origin, "one");
    sandbox.write(&origin, "a", "foo new\n");
    sandbox.write(&origin, "b", "foo b\n");
    let head = sandbox.commit(&origin, "two");
    run(&origin, &["config", "uploadpack.allowFilter", "true"]);
    run(&origin, &["config", "uploadpack.allowAnySHA1InWant", "true"]);
    let address = format!("file://{}{}", if cfg!(windows) { "/" } else { "" }, origin.display()).replace('\\', "/");

    run(&sandbox.root, &["clone", "--quiet", "--depth", "1", &address, "shallow"]);
    let shallow = sandbox.path(&["shallow"]);
    run(&shallow, &["checkout", "--quiet", "--detach"]);
    for place in each_place(&head) {
        assert_eq!(same(&shallow, &fixed("foo").at(place)).len(), 2);
    }

    run(&sandbox.root, &["clone", "--quiet", "--filter=blob:none", &address, "partial"]);
    let partial = sandbox.path(&["partial"]);
    let missing = || {
        let listed = run(&partial, &["rev-list", "--objects", "--all", "--missing=print"]);
        listed.lines().filter(|line| line.starts_with('?')).count()
    };
    assert_eq!(missing(), 1, "the old contents are not there");
    for place in each_place(&head) {
        same(&partial, &fixed("foo").at(place));
    }
    let old = run(&partial, &["rev-parse", "HEAD~1"]).trim().to_string();
    let (git, location) = open(&partial);
    let (files, summary) = engine(&git, &location, &fixed("foo").at(GrepPlace::Commit(old))).unwrap();
    assert!(files.is_empty(), "{:?}", rows(&files));
    assert_eq!(summary.unread.len(), 1, "{:?}", summary.unread);
    assert_eq!(summary.unread[0].path, "a");
    assert_eq!(missing(), 1, "nothing was fetched");
}

#[test]
fn a_split_index_and_replaced_objects_are_refused_by_name() {
    let sandbox = Sandbox::new("refused-repository");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a", "foo\n");
    let head = sandbox.commit(&repo, "one");
    let (git, location) = open(&repo);
    let refused = |place: GrepPlace, why: &str| {
        let error = engine(&git, &location, &fixed("foo").at(place)).unwrap_err();
        let refused = unsupported(&error).unwrap_or_else(|| panic!("{error:#}"));
        assert_eq!(refused.operation, "search in files");
        assert!(refused.requirement.contains(why), "{}", refused.requirement);
    };
    run(&repo, &["update-index", "--split-index"]);
    for place in [CHECKOUT, WITH_NEW, GrepPlace::Staged] {
        refused(place, "split index");
    }
    // A commit has no index in it.
    same(&repo, &fixed("foo").at(GrepPlace::Commit(head.clone())));
    run(&repo, &["update-index", "--no-split-index"]);

    sandbox.write(&repo, "a", "foo two\n");
    let second = sandbox.commit(&repo, "two");
    run(&repo, &["replace", &second, &head]);
    for place in [GrepPlace::Staged, GrepPlace::Commit(head.clone())] {
        refused(place, "replaced objects");
    }
    // The working folder is read from the files.
    same(&repo, &fixed("foo"));
}

// ---- sparse checkouts ----

#[test]
fn sparse_checkouts_are_searched_as_git_does() {
    for sparse_index in [false, true] {
        let sandbox = Sandbox::new("sparse");
        let repo = sandbox.init("repo");
        for folder in ["kept", "out", "out/deeper", "other"] {
            sandbox.write(&repo, &format!("{folder}/file"), "foo\n");
        }
        sandbox.write(&repo, "top", "foo\n");
        let head = sandbox.commit(&repo, "one");
        let mode = if sparse_index { "--sparse-index" } else { "--no-sparse-index" };
        run(&repo, &["sparse-checkout", "init", "--cone", mode]);
        run(&repo, &["sparse-checkout", "set", mode, "kept"]);
        assert!(!repo.join("out/file").exists(), "left out");
        for place in each_place(&head) {
            same(&repo, &fixed("foo").at(place));
        }
        let (git, location) = open(&repo);
        let (_, summary) = engine(&git, &location, &fixed("foo")).unwrap();
        assert_eq!(summary.outside_checkout, 3, "sparse index: {sparse_index}");
        // A file that is there although it is left out is searched.
        sandbox.write(&repo, "out/file", "foo there\n");
        for place in each_place(&head) {
            same(&repo, &fixed("foo").at(place));
        }
    }
}

/// Checkouts of kinds a person has: one inside another, with its Git folder elsewhere, with rules of its own in each folder.
#[test]
fn checkouts_of_other_kinds_are_searched_as_git_does() {
    let sandbox = Sandbox::new("kinds");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "src/a", "foo a\n");
    sandbox.write(&repo, "src/.gitignore", "made-*\n!made-by-hand\n");
    sandbox.write(&repo, "src/deep/.gitignore", "*\n!.gitignore\n");
    run(&repo, &["add", "."]);
    sandbox.write(&repo, "src/deep/kept", "foo tracked where all is ignored\n");
    run(&repo, &["add", "-f", "src/deep/kept"]);
    let head = sandbox.commit(&repo, "one");
    sandbox.write(&repo, "src/made-1", "foo ignored\n");
    sandbox.write(&repo, "src/made-by-hand", "foo not ignored\n");
    sandbox.write(&repo, "src/deep/new", "foo ignored too\n");
    // Another worktree of the repository inside this one: neither its files nor its `.git` file are this one's.
    run(&repo, &["worktree", "add", "--quiet", "-b", "side", "trees/side"]);
    sandbox.write(&repo, "trees/side/loose", "foo in the other worktree\n");
    sandbox.write(&repo, "plain/loose", "foo loose\n");
    for place in each_place(&head) {
        same(&repo, &fixed("foo").at(place.clone()));
        same(&repo, &regex("^foo [a-t]+").i().at(place.clone()));
        same(&repo.join("trees").join("side"), &fixed("foo").at(place));
    }
    // The Git folder stands elsewhere.
    let apart = sandbox.path(&["apart"]);
    let git_folder = sandbox.path(&["apart.git"]).display().to_string().replace('\\', "/");
    std::fs::create_dir(&apart).unwrap();
    run(&apart, &["init", "--quiet", "-b", "main", "--separate-git-dir", &git_folder, "."]);
    sandbox.write(&apart, "in/file", "foo\n");
    let head = sandbox.commit(&apart, "one");
    sandbox.write(&apart, "new", "foo\n");
    for place in each_place(&head) {
        same(&apart, &fixed("foo").at(place));
    }
}

/// A `.git` that leads nowhere, is empty or damaged is passed over, and the files beside it are searched; a repository of its
/// own is not searched.
#[test]
fn the_files_beside_a_git_that_is_no_repository_are_searched_as_by_git() {
    let sandbox = Sandbox::new("junk-git");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "tracked/a", "foo tracked\n");
    let head = sandbox.commit(&repo, "one");
    /// Its name, whether `git init` runs in it, the files then written into its `.git` ("": that is the file itself), and
    /// whether it is a repository to Git.
    type Folder<'a> = (&'a str, bool, &'a [(&'a str, &'a str)], bool);
    let kinds: [Folder; 7] = [
        ("nowhere", false, &[("", "gitdir: nowhere\n")], false),
        ("words", false, &[("", "foo\n")], false),
        ("blank", false, &[("", "")], false),
        ("empty", false, &[], false),
        ("odd-head", true, &[("HEAD", "foo\n")], false),
        ("odd-config", true, &[("config", "[foo\n")], true),
        ("whole", true, &[], true),
    ];
    for (folder, inited, files, _) in &kinds {
        let at = repo.join(folder);
        std::fs::create_dir(&at).unwrap();
        if *inited {
            run(&at, &["init", "--quiet"]);
        } else if files.is_empty() {
            std::fs::create_dir(at.join(".git")).unwrap();
        }
        for (name, text) in *files {
            let place = if name.is_empty() { format!("{folder}/.git") } else { format!("{folder}/.git/{name}") };
            sandbox.write(&repo, &place, text);
        }
        sandbox.write(&repo, &format!("{folder}/loose"), "foo beside\n");
        sandbox.write(&repo, &format!("{folder}/deep/loose"), "foo below\n");
    }
    // (with a tracked file below it, too)
    sandbox.write(&repo, "tracked/.git", "gitdir: nowhere\n");
    sandbox.write(&repo, "tracked/new", "foo new\n");
    for place in each_place(&head) {
        same(&repo, &fixed("foo").at(place));
    }
    let (git, location) = open(&repo);
    let (files, summary) = engine(&git, &location, &fixed("foo").at(WITH_NEW)).unwrap();
    assert_eq!(summary.unread, Vec::new());
    let found = |path: String| files.iter().any(|file| file.path == path);
    for (folder, .., is_repository) in kinds {
        for file in ["loose", "deep/loose"] {
            assert_eq!(found(format!("{folder}/{file}")), !is_repository, "{folder}/{file}");
        }
        let git_file = format!("{folder}/.git");
        assert!(!files.iter().any(|file| file.path.starts_with(&git_file)), "{git_file} is no file of the person's");
        same(&repo, &fixed("foo").at(WITH_NEW).only(&[folder]));
        same(&repo, &fixed("foo").at(WITH_NEW).only(&[&format!("{folder}/deep")]));
    }
}

/// Contents that programs write: other line ends, other encodings, text that is changed on its way to the disk.
#[test]
fn contents_of_other_kinds_are_read_as_git_reads_them() {
    let mut wrong = Vec::new();
    let sandbox = Sandbox::new("contents");
    let repo = sandbox.init("repo");
    let wide = |text: &str| -> Vec<u8> {
        std::iter::once(0xFEFFu16).chain(text.encode_utf16()).flat_map(u16::to_le_bytes).collect()
    };
    sandbox.write_bytes(&repo, "mac", b"one\rfoo two\rfoo\r");
    sandbox.write_bytes(&repo, "mixed", b"foo\r\nfoo\n\rfoo\r\r\nfoo\x0bfoo\x0c\n\xc2\x85foo\n");
    sandbox.write_bytes(&repo, "utf16", &wide("foo wide\nnothing\n"));
    sandbox.write_bytes(&repo, "utf16-known.txt", &wide("foo known\nnothing\n"));
    sandbox.write_bytes(&repo, "marked", b"\xef\xbb\xbffoo after a mark\n");
    sandbox.write_bytes(&repo, "latin", b"caf\xe9 foo \xe9\n\xe9foo\n");
    sandbox.write(&repo, "ident.c", "/* $Id$ */ foo\n");
    sandbox.write(&repo, "lines.dos", "foo dos\n\nfoo\n");
    sandbox.write(
        &repo,
        ".gitattributes",
        "*-known.txt working-tree-encoding=UTF-16LE-BOM\n*.c ident\n*.dos eol=crlf\n",
    );
    let head = sandbox.commit(&repo, "one");
    // (on the disk as Git writes them)
    for name in ["ident.c", "lines.dos", "utf16-known.txt"] {
        std::fs::remove_file(repo.join(name)).unwrap();
    }
    run(&repo, &["checkout", "--", "."]);
    for place in each_place(&head) {
        for pattern in ["foo$", "^foo", "foo.", "[[:space:]]foo", "\\$Id", "dos"] {
            for ask in [regex(pattern), regex(pattern).w(), regex(pattern).i()] {
                wrong.extend(difference(&repo, &ask.at(place.clone())));
            }
        }
    }
    // (`utf16` has a NUL beside each letter, and `latin` bytes that are no characters in UTF-8)
    for (pattern, apart, whole_words, on_disk, in_git) in [
        (
            "f.o",
            Apart::Mac,
            &[false, true][..],
            "ident.c 1:55, latin 1:6 2:2, lines.dos 1:1 3:1, mac 1:5, marked 1:4, mixed 1:1 2:1 3:2 4:1 5:3",
            "ident.c 1:12, latin 1:6 2:2, lines.dos 1:1 3:1, mac 1:5, marked 1:4, mixed 1:1 2:1 3:2 4:1 5:3, utf16-known.txt 1:1",
        ),
        (
            "\\bfoo\\b",
            Apart::MacAndWindows,
            &[false, true][..],
            "ident.c 1:55, latin 1:6, lines.dos 1:1 3:1, mac 1:5, marked 1:4, mixed 1:1 2:1 3:2 4:1 5:3",
            "ident.c 1:12, latin 1:6, lines.dos 1:1 3:1, mac 1:5, marked 1:4, mixed 1:1 2:1 3:2 4:1 5:3, utf16-known.txt 1:1",
        ),
        (
            "[^o]$",
            Apart::MacAndWindows,
            &[false],
            ".gitattributes 1:46 2:9 3:14, lines.dos 1:8 2:1 3:4, mac 1:16, marked 1:19, mixed 1:4 3:6 4:8, utf16 binary, utf16-known.txt binary",
            ".gitattributes 1:46 2:9 3:14, lines.dos 1:7, mac 1:16, marked 1:19, mixed 1:4 3:6 4:8, utf16 binary, utf16-known.txt 1:9 2:7",
        ),
        (
            "[^o]$",
            Apart::MacAndWindows,
            &[true],
            "lines.dos 2:1, mixed 3:6, utf16 binary, utf16-known.txt binary",
            "mixed 3:6, utf16 binary",
        ),
    ] {
        for place in each_place(&head) {
            let written = if matches!(place, GrepPlace::Checkout { .. }) { on_disk } else { in_git };
            for &words in whole_words {
                let ask = Ask { words, ..regex(pattern).at(place.clone()) };
                wrong.extend(difference_from(written, &repo, &ask, apart));
                wrong.extend(difference_from(written, &repo, &ask.i(), apart));
            }
        }
    }
    none(wrong);
}

/// Very many patterns at once, as a list that is pasted.
#[test]
fn a_list_of_many_patterns_is_gits() {
    let sandbox = Sandbox::new("many-patterns");
    let repo = sandbox.init("repo");
    let text: String = (0..4000).map(|number| format!("name{} is item {number}\n", number * 7)).collect();
    sandbox.write(&repo, "list", &text);
    sandbox.commit(&repo, "one");
    let list = |count: usize| (0..count).map(|number| format!("name{}", number * 31)).collect::<Vec<_>>().join("\n");
    // (Git takes long for a list where whole words, the case or a regular expression count)
    let (long, short) = (list(700), list(12));
    for ask in [fixed(&long), fixed(&list(60)).w(), fixed(&short).i(), regex(&short), regex(&short).w()] {
        assert!(!same(&repo, &ask).is_empty());
    }
}

/// `git grep` goes into submodules when `submodule.recurse` says so; here they are repositories of their own, and are counted.
#[test]
fn submodules_are_counted_and_not_searched() {
    let sandbox = Sandbox::new("submodules");
    let inner = sandbox.init("inner");
    sandbox.write(&inner, "f", "foo inside\n");
    sandbox.commit(&inner, "s");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a", "foo\n");
    let inner = inner.to_string_lossy().replace('\\', "/");
    run(&repo, &["-c", "protocol.file.allow=always", "submodule", "add", "--quiet", &inner, "lib/module"]);
    let head = sandbox.commit(&repo, "one");
    for place in each_place(&head) {
        same(&repo, &fixed("foo").at(place));
    }
    run(&repo, &["config", "submodule.recurse", "true"]);
    let (git, location) = open(&repo);
    for (paths, submodules) in [(vec![], 1), (vec!["lib"], 1), (vec!["lib/module/f"], 1), (vec!["a"], 0)] {
        for place in [CHECKOUT, WITH_NEW, GrepPlace::Staged] {
            let (_, summary) = engine(&git, &location, &fixed("foo").at(place).only(&paths)).unwrap();
            assert_eq!(summary.submodules, submodules, "{paths:?}");
            assert_eq!(summary.files_matched, usize::from(paths.is_empty() || paths == ["a"]), "{paths:?}");
        }
    }
}

// ---- paths and settings ----

#[test]
fn paths_are_taken_by_their_names() {
    let sandbox = Sandbox::new("paths");
    let repo = sandbox.init("repo");
    for name in ["sp/a", "sp ace/b", "a/c", "a.c", "d/e/f", "d/g", "Dir/x", "[x]", "*", "x"] {
        if cfg!(windows) && name == "*" {
            continue;
        }
        sandbox.write(&repo, name, "foo\n");
    }
    let head = sandbox.commit(&repo, "one");
    sandbox.write(&repo, "d/new", "foo\n");
    sandbox.write(&repo, "new", "foo\n");
    let lists: [&[&str]; 16] = [
        &["sp"],
        &["sp/"],
        &["a"],
        &["a/"],
        &["a.c"],
        &["a.c/"],
        &["./d/e"],
        &["d//e"],
        &["."],
        &["d/.."],
        &["dir"],
        &["[x]"],
        &["d", "d/e"],
        &["x", "sp ace", "missing"],
        &["d/new"],
        &["d/e/f"],
    ];
    for paths in lists {
        for place in each_place(&head) {
            same(&repo, &fixed("foo").at(place).only(paths));
        }
    }
    run(&repo, &["config", "core.ignorecase", "true"]);
    same(&repo, &fixed("foo").only(&["dir"]));
    let (git, location) = open(&repo);
    for outside in ["../x", "/x", "d/../../x"] {
        assert!(engine(&git, &location, &fixed("foo").only(&[outside])).is_err(), "{outside}");
    }
}

#[test]
fn settings_change_nothing() {
    let sandbox = Sandbox::new("settings");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a ü", "a+b foo\nFOO\n");
    sandbox.write_bytes(&repo, "crlf", b"foo\r\n");
    let head = sandbox.commit(&repo, "one");
    for (key, value) in [
        ("grep.lineNumber", "false"),
        ("grep.column", "false"),
        ("grep.patternType", "perl"),
        ("grep.extendedRegexp", "true"),
        ("grep.fullName", "false"),
        ("grep.threads", "1"),
        ("grep.fallbackToNoIndex", "true"),
        ("color.grep", "always"),
        ("color.ui", "always"),
        ("core.quotePath", "true"),
        ("core.autocrlf", "true"),
        ("core.eol", "crlf"),
        ("core.ignorecase", "true"),
        ("i18n.logOutputEncoding", "latin1"),
        ("diff.noprefix", "true"),
    ] {
        run(&repo, &["config", key, value]);
    }
    for place in each_place(&head) {
        same(&repo, &fixed("a+b").at(place.clone()));
        same(&repo, &regex("fo+").at(place.clone()));
        same(&repo, &fixed("foo").i().at(place));
    }
}

// ---- limits, cancellation, hostile input ----

#[test]
fn the_limits_cut_the_answer_and_say_so() {
    let sandbox = Sandbox::new("limits");
    let repo = sandbox.init("repo");
    for number in 0..100 {
        sandbox.write(&repo, &format!("f{number:03}"), &"match\n".repeat(10));
    }
    sandbox.write_bytes(&repo, "g.bin", b"match\0\n");
    sandbox.commit(&repo, "one");
    let (git, location) = open(&repo);
    let grep = |limits: GrepLimits| {
        let request = GrepRequest { limits, ..fixed("match").request() };
        let mut files = Vec::new();
        let summary = git.grep(&location, &request, &Cancel::new(), &mut |file| files.push(file)).unwrap();
        (files, summary)
    };
    let all = GrepLimits { lines: usize::MAX, lines_per_file: usize::MAX, line_bytes: usize::MAX };
    let (files, summary) = grep(all);
    assert_eq!((files.len(), summary.lines, summary.stopped_at_limit), (101, 1000, false));
    let (files, summary) = grep(GrepLimits { lines: 995, ..all });
    assert_eq!((files.len(), summary.lines, summary.stopped_at_limit), (100, 995, true));
    assert!(files[99].cut);
    // Exactly as many as there are.
    let (files, summary) = grep(GrepLimits { lines: 1001, ..all });
    assert_eq!((files.len(), summary.lines, summary.stopped_at_limit), (101, 1000, false));
    let (files, summary) = grep(GrepLimits { lines: 1000, ..all });
    assert_eq!((files.len(), summary.stopped_at_limit), (100, true));
    let (files, summary) = grep(GrepLimits { lines: 0, ..all });
    assert_eq!((files.len(), summary.stopped_at_limit), (0, true));
    let (files, summary) = grep(GrepLimits { lines_per_file: 3, ..all });
    assert_eq!((summary.lines, summary.stopped_at_limit), (300, false));
    assert!(files[..100].iter().all(|file| file.cut));
    let (files, _) = grep(GrepLimits { lines_per_file: 10, ..all });
    assert!(files.iter().all(|file| !file.cut));
    // A long line is kept around its first match.
    let long = format!("{}needle {} end", "é".repeat(1000), "x".repeat(1000));
    sandbox.write(&repo, "long", &long);
    run(&repo, &["add", "long"]);
    let request = GrepRequest { limits: GrepLimits { line_bytes: 100, ..all }, ..fixed("needle").request() };
    let mut files = Vec::new();
    git.grep(&location, &request, &Cancel::new(), &mut |file| files.push(file)).unwrap();
    let GrepContent::Lines(lines) = &files[0].content else { panic!("lines") };
    let line = &lines[0];
    assert_eq!(line.column, 2001);
    assert!(line.starts_later && line.ends_earlier && line.text.len() <= 100, "{}", line.text);
    assert_eq!(&line.text[line.marks[0].clone()], "needle");
    // In text of another encoding every byte can look like the inside of a letter: the match is in the part all the same.
    let other = [&[0x80; 1000][..], b"needle", &[0xbf; 1000]].concat();
    sandbox.write_bytes(&repo, "long", &other);
    let mut files = Vec::new();
    git.grep(&location, &request, &Cancel::new(), &mut |file| files.push(file)).unwrap();
    let GrepContent::Lines(lines) = &files[0].content else { panic!("lines") };
    assert_eq!(lines[0].marks.len(), 1);
    assert_eq!(&lines[0].text[lines[0].marks[0].clone()], "needle");
}

#[test]
fn a_cancelled_search_ends() {
    let sandbox = Sandbox::new("cancel");
    let repo = sandbox.init("repo");
    for number in 0..2000 {
        sandbox.write(&repo, &format!("f{number:04}"), &"match\n".repeat(20));
    }
    let head = sandbox.commit(&repo, "one");
    let (git, location) = open(&repo);
    for place in each_place(&head) {
        let cancel = Cancel::new();
        cancel.cancel();
        let request = fixed("match").at(place.clone()).request();
        let error = git.grep(&location, &request, &cancel, &mut |_| panic!("searched")).unwrap_err();
        assert!(is_cancelled(&error), "{error:#}");
        let cancel = Cancel::new();
        let mut told = 0;
        let stop = cancel.clone();
        let error = git
            .grep(&location, &request, &cancel, &mut |_| {
                told += 1;
                stop.cancel();
            })
            .unwrap_err();
        assert!(is_cancelled(&error), "{error:#}");
        assert_eq!(told, 1, "{place:?}");
    }
}

/// Asks `request` in a thread of its own and cancels it while it works: the first time after 300 ms, and where it was at its
/// end by then, on a fast computer, once more after half the time, and so on. The search ends with the cancel.
#[track_caller]
fn ends_after_cancel(folder: &Path, request: GrepRequest) {
    let mut after = std::time::Duration::from_millis(300);
    let mut early = Vec::new();
    while !after.is_zero() && early.len() < 6 {
        let (folder, request) = (folder.to_path_buf(), request.clone());
        let cancel = Cancel::new();
        let token = cancel.clone();
        let (ended, wait) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let (git, location) = open(&folder);
            ended.send(git.grep(&location, &request, &token, &mut |_| {}).map(|_| ())).ok();
        });
        let answer = wait.recv_timeout(after).or_else(|_| {
            cancel.cancel();
            wait.recv_timeout(std::time::Duration::from_secs(20))
        });
        match answer.expect("the cancelled search ends") {
            Ok(()) => early.push(after),
            Err(error) => return assert!(is_cancelled(&error), "{error:#}"),
        }
        after /= 2;
    }
    panic!("the search went to its end each time, cancelled after {early:?}");
}

/// A commit of a few objects whose folders are the same ones again and again, and hold no file: nobody gets through it, and
/// a cancelled search ends all the same.
#[test]
fn a_cancelled_search_of_folders_without_end_ends() {
    let sandbox = Sandbox::new("folders");
    let repo = sandbox.init("repo");
    let tree = |entries: &str| {
        use std::io::Write as _;
        let mut child = common::command()
            .current_dir(&repo)
            .arg("mktree")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(entries.as_bytes()).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    };
    let mut id = tree("");
    for _ in 0..16 {
        let entries: String = (0..20).map(|number| format!("040000 tree {id}\tf{number:02}\n")).collect();
        id = tree(&entries);
    }
    let request = fixed("foo").at(GrepPlace::Commit(id)).request();
    ends_after_cancel(&repo, request);
}

/// Letters a and b in no order that repeats soon.
fn letters(count: usize) -> Vec<u8> {
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    (0..count).map(|_| if next() >> 40 & 1 == 0 { b'a' } else { b'b' }).collect()
}

/// A pattern whose automaton is too large to be kept takes its time over one very long line, and over a file of many: such a
/// search ends when it is cancelled, on the disk and in a commit.
#[test]
fn a_cancelled_search_with_a_hard_pattern_ends() {
    let sandbox = Sandbox::new("hard");
    let repo = sandbox.init("repo");
    let long = letters(40 << 20);
    sandbox.write_bytes(&repo, "one/line", &long);
    let lines: Vec<u8> = long.chunks(199).flat_map(|line| [line, b"\n"].concat()).collect();
    sandbox.write_bytes(&repo, "many/lines", &lines);
    let head = sandbox.commit(&repo, "one");
    let hard = "[ab]*a[ab]{1000}[cd]";
    for folder in ["one", "many"] {
        for ask in [regex(hard), regex(hard).w(), regex(hard).at(GrepPlace::Commit(head.clone()))] {
            let request = ask.only(&[folder]).request();
            ends_after_cancel(&repo, request);
        }
    }
}

/// A large pattern gets a file in pieces, and a line that is longer than such a piece another way: the answers are Git's.
#[test]
fn a_large_pattern_finds_the_same_in_lines_of_every_length() {
    let mut wrong = Vec::new();
    let sandbox = Sandbox::new("large-pattern");
    let repo = sandbox.init("repo");
    let long = |text: &str| format!("{}{text}{}", "xy ".repeat(9000), " zz".repeat(9000));
    let mut text = String::new();
    for number in 0..3000 {
        text.push_str(if number % 7 == 0 { "a needle here\n" } else { "nothing to see\n" });
    }
    text.push_str(&format!("{}\n{}\n\n{}\nneedle\n", long("needle"), long("n-e"), long("needles needle")));
    sandbox.write(&repo, "with-an-end", &text);
    sandbox.write(&repo, "without", &format!("{text}{}", long("needle")));
    sandbox.write(&repo, "only", &long("Needle"));
    let head = sandbox.commit(&repo, "one");
    // (this is what makes them large; it is nowhere. The regular expressions of macOS take no count above 255.)
    let large = "Q{250}".repeat(12);
    for pattern in ["needle|LARGE", "needle$|^$|LARGE", "[[:alpha:]]eedle|LARGE", "LARGE", "needle|LARGE\nzz"] {
        let pattern = &pattern.replace("LARGE", &large);
        for ask in [regex(pattern), regex(pattern).w(), regex(pattern).i()] {
            for place in [CHECKOUT, GrepPlace::Commit(head.clone())] {
                wrong.extend(difference(&repo, &ask.clone().at(place)));
            }
        }
    }
    none(wrong);
}

/// A blob that is not there, one that is no object, one that ends too early, one that holds the content of another, and
/// a tree that is not there.
#[test]
fn objects_that_are_damaged_or_missing_are_named() {
    let sandbox = Sandbox::new("damaged");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "gone", "foo gone\n");
    sandbox.write(&repo, "broken", "foo broken\n");
    sandbox.write(&repo, "fine", "foo fine\n");
    sandbox.write(&repo, "folder/inside", "foo inside\n");
    sandbox.write(&repo, "swapped", "foo swapped\n");
    let long: String = (0..4000).map(|number| format!("foo line {number}\n")).collect();
    sandbox.write(&repo, "cut", &long);
    let head = sandbox.commit(&repo, "one");
    let id = |name: &str| run(&repo, &["rev-parse", &format!("HEAD:{name}")]).trim().to_string();
    let object = |id: &str| repo.join(".git").join("objects").join(&id[..2]).join(&id[2..]);
    let writable = |id: &str| {
        let mut permissions = std::fs::metadata(object(id)).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        std::fs::set_permissions(object(id), permissions).unwrap();
    };
    let (gone, broken, folder, swapped, cut) = (id("gone"), id("broken"), id("folder"), id("swapped"), id("cut"));
    std::fs::remove_file(object(&gone)).unwrap();
    writable(&broken);
    std::fs::write(object(&broken), b"not an object").unwrap();
    writable(&swapped);
    let other = std::fs::read(object(&id("fine"))).unwrap();
    std::fs::write(object(&swapped), other).unwrap();
    writable(&cut);
    let whole = std::fs::read(object(&cut)).unwrap();
    std::fs::write(object(&cut), &whole[..whole.len() / 2]).unwrap();
    std::fs::remove_file(object(&folder)).unwrap();
    let (git, location) = open(&repo);
    let (files, summary) = engine(&git, &location, &fixed("foo").at(GrepPlace::Commit(head))).unwrap();
    // (content that is not that of its name is searched as it is read, as `git grep` searches it)
    let line = |name: &str| (name.to_string(), Some((1, 1, "foo fine".to_string())));
    assert_eq!(rows(&files), [line("fine"), line("swapped")]);
    let mut unread: Vec<&str> = summary.unread.iter().map(|unread| unread.path.as_str()).collect();
    unread.sort_unstable();
    assert_eq!(unread, ["broken", "cut", "folder", "gone"]);
    let why = &summary.unread.iter().find(|unread| unread.path == "cut").unwrap().reason;
    assert!(why.contains(&cut), "{why}");
}

/// Patterns that take some engines for ever, in a process of its own with at most 2 GB of memory and 60 seconds.
#[cfg(target_os = "linux")]
#[test]
fn hostile_patterns_and_files_end() {
    if std::env::var_os("SGD_GREP_HOSTILE").is_some() {
        hostile();
        return;
    }
    let mut program = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "hostile_patterns_and_files_end", "--nocapture"])
        .env("SGD_GREP_HOSTILE", "1")
        .spawn()
        .unwrap();
    let began = std::time::Instant::now();
    let status = loop {
        if let Some(status) = program.try_wait().unwrap() {
            break status;
        }
        if began.elapsed() > std::time::Duration::from_secs(60) {
            program.kill().unwrap();
            program.wait().unwrap();
            panic!("the searches did not end within 60 seconds");
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    };
    assert!(status.success(), "{status}");
}

#[cfg(target_os = "linux")]
fn hostile() {
    let limit = libc::rlimit { rlim_cur: 2 << 30, rlim_max: 2 << 30 };
    assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_AS, &limit) }, 0);
    let sandbox = Sandbox::new("hostile");
    let repo = sandbox.init("repo");
    let run_of_a = "a".repeat(200_000);
    sandbox.write(&repo, "a.txt", &format!("{run_of_a}\n{run_of_a}b\n"));
    sandbox.write_bytes(&repo, "one-line.bin", &vec![b'x'; 30 << 20]);
    sandbox.write_bytes(&repo, "too-long.txt", &vec![b'x'; 80 << 20]);
    sandbox.commit(&repo, "one");
    let (git, location) = open(&repo);
    let patterns = [
        "(a|a)*b",
        "(a*)*b",
        "(a+)+$",
        "(.*a){20}b",
        "a*a*a*a*a*a*b",
        "(a|aa)*$",
        "[[:alpha:]]{500}b",
        "((((x{10}){10}){10}){10})",
        "(\\w+\\s?)*$",
        "x.*y.*z",
        "(x+x+)+y",
        "a{1000}b",
    ];
    for pattern in patterns {
        for ask in [regex(pattern), regex(pattern).w(), regex(pattern).i()] {
            let began = std::time::Instant::now();
            match engine(&git, &location, &ask.clone().only(&["a.txt"])) {
                Ok((files, _)) => drop(files),
                Err(error) => assert!(unsupported(&error).is_some(), "{pattern}: {error:#}"),
            }
            eprintln!("{pattern} {:?} {:?}: {:?}", ask.words, ask.ignore_case, began.elapsed());
        }
    }
    for pattern in ["x", "x.*y", "(x+x+)+y"] {
        let began = std::time::Instant::now();
        let (files, summary) = engine(&git, &location, &regex(pattern)).unwrap();
        let unread: Vec<&str> = summary.unread.iter().map(|unread| unread.path.as_str()).collect();
        assert_eq!(unread, ["too-long.txt"], "{pattern}");
        drop(files);
        eprintln!("{pattern} in long lines: {:?}", began.elapsed());
    }
}

#[test]
fn with_sha256_names() {
    common::these_with_sha256_names(
        &["lines_columns", "binary_files", "files_searched", "sparse", "a_commit_is", "bare_repository"],
        &[],
    );
}
