//! Which deleted and created files are one renamed file, and how alike the two are in percent: the built-in engine's
//! answers against the real Git's, for commits (`git diff -M -l500 --raw`), for staged changes (`git status
//! --porcelain=v2`, whose records carry the percentage) and for the header of a pair's patch (`similarity index`).
//!
//! The pairs are part of what is asked: many deleted files can be equally like many created ones, and the list of files
//! must name the ones Git names. So the cases are full of files that are almost the same.
//!
//! `SGD_RENAME_SEEDS` (comma-separated) and `SGD_RENAME_CASES` run other generated cases than the fixed ones.

mod common;

use common::{Sandbox, id_digits, run};
use sgd_core::{DiffKind, DiffRequest, Git, RepositoryLocation};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

const FILE: &str = "100644";
const PROGRAM: &str = "100755";
const LINK: &str = "120000";
const SUBMODULE: &str = "160000";

/// The limit the engine's commit list gives Git's rename detection.
const COMMIT_LIMIT: usize = 500;

#[derive(Clone)]
struct Entry {
    path: String,
    mode: &'static str,
    content: Vec<u8>,
}

fn file(path: &str, content: impl Into<Vec<u8>>) -> Entry {
    of_mode(FILE, path, content)
}

fn of_mode(mode: &'static str, path: &str, content: impl Into<Vec<u8>>) -> Entry {
    Entry { path: path.into(), mode, content: content.into() }
}

/// A submodule whose commit's id is `digit` repeated (the commit need not exist).
fn submodule(path: &str, digit: char) -> Entry {
    of_mode(SUBMODULE, path, digit.to_string().repeat(id_digits()))
}

struct Case {
    name: String,
    before: Vec<Entry>,
    after: Vec<Entry>,
}

fn case(name: impl Into<String>, before: Vec<Entry>, after: Vec<Entry>) -> Case {
    Case { name: name.into(), before, after }
}

/// One file that was renamed and edited.
fn renamed(name: impl Into<String>, before: impl Into<Vec<u8>>, after: impl Into<Vec<u8>>) -> Case {
    case(name, vec![file("old.txt", before)], vec![file("new.txt", after)])
}

/// A row of either side's list: what happened, the path, and the old path and percentage of a rename.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Row {
    path: String,
    code: char,
    old: Option<String>,
    percent: Option<u32>,
}

impl Row {
    fn shown(&self) -> String {
        match (&self.old, self.percent) {
            (Some(old), Some(percent)) => format!("{} {percent}% {old} -> {}", self.code, self.path),
            (Some(old), None) => format!("{} (no percentage) {old} -> {}", self.code, self.path),
            _ => format!("{} {}", self.code, self.path),
        }
    }
}

fn shown(rows: &[Row]) -> String {
    rows.iter().map(Row::shown).collect::<Vec<_>>().join("; ")
}

/// What a test program's cases came to. `finish` fails with every difference, not only the first.
#[derive(Default)]
struct Tally {
    pairs: usize,
    percentages: usize,
    unnamed: usize,
    /// Why the engine showed no percentage, each reason once.
    reasons: std::collections::BTreeSet<String>,
    wrong: Vec<String>,
}

impl Tally {
    fn compare(&mut self, what: &str, git: &[Row], ours: Result<Vec<Row>, String>) {
        self.pairs += git.iter().filter(|row| row.old.is_some()).count();
        match ours {
            Ok(ours) if ours == git => {}
            Ok(ours) => self.wrong.push(format!("{what}\n    Git:  {}\n    ours: {}", shown(git), shown(&ours))),
            Err(error) => self.wrong.push(format!("{what}\n    Git:  {}\n    ours: refused, {error}", shown(git))),
        }
    }

    /// `least`: how many pairs Git must have found, so that a fixture that stopped making renames is noticed.
    fn finish(self, title: &str, least: usize) {
        println!(
            "RENAMES {title}: {} pairs, {} percentages compared, {} pairs whose patch is refused by name, {} differences",
            self.pairs,
            self.percentages,
            self.unnamed,
            self.wrong.len()
        );
        for reason in &self.reasons {
            println!("    refused: {reason}");
        }
        let many = self.wrong.len();
        let first: Vec<String> =
            self.wrong.into_iter().take(12).map(|text| text.chars().take(3000).collect()).collect();
        assert!(many == 0, "{title}: {many} differences from Git\n{}", first.join("\n"));
        assert!(self.pairs >= least, "{title}: Git found only {} pairs", self.pairs);
        assert!(self.percentages > 0 || least == 0, "{title}: no percentage was compared");
    }
}

struct Fixture {
    root: PathBuf,
    git: Git,
    location: RepositoryLocation,
    _sandbox: Sandbox,
}

impl Fixture {
    fn new(name: &str) -> Fixture {
        let sandbox = Sandbox::new(name);
        let root = sandbox.init("repo");
        let git = common::native([]);
        let location = git.open(&root).expect("open the repository");
        Fixture { root, git, location, _sandbox: sandbox }
    }

    /// The two commits of every case, made without a working file, so that every name, mode and byte is possible.
    fn commits(&self, cases: &[Case]) -> Vec<(String, String)> {
        let mut stream = Vec::new();
        for (number, case) in cases.iter().enumerate() {
            for (side, entries) in [("before", &case.before), ("after", &case.after)] {
                stream.extend_from_slice(
                    format!(
                        "commit refs/heads/{side}{number}\ncommitter T <t@example.invalid> 1700000000 +0000\ndata 0\n"
                    )
                    .as_bytes(),
                );
                if side == "after" {
                    stream.extend_from_slice(format!("from refs/heads/before{number}\ndeleteall\n").as_bytes());
                }
                for entry in entries {
                    if entry.mode == SUBMODULE {
                        let id = String::from_utf8(entry.content.clone()).unwrap();
                        stream.extend_from_slice(format!("M {SUBMODULE} {id} {}\n", entry.path).as_bytes());
                    } else {
                        let head = format!("M {} inline {}\ndata {}\n", entry.mode, entry.path, entry.content.len());
                        stream.extend_from_slice(head.as_bytes());
                        stream.extend_from_slice(&entry.content);
                        stream.push(b'\n');
                    }
                }
            }
        }
        let mut child = common::command()
            .current_dir(&self.root)
            .args(["fast-import", "--quiet", "--force"])
            .stdin(Stdio::piped())
            .spawn()
            .expect("start git fast-import");
        child.stdin.take().unwrap().write_all(&stream).expect("write the commits");
        assert!(child.wait().unwrap().success(), "git fast-import failed");
        let listed = run(&self.root, &["for-each-ref", "--format=%(refname:short) %(objectname)", "refs/heads"]);
        let ids: std::collections::HashMap<&str, &str> =
            listed.lines().filter_map(|line| line.split_once(' ')).collect();
        (0..cases.len())
            .map(|n| (ids[format!("before{n}").as_str()].to_string(), ids[format!("after{n}").as_str()].to_string()))
            .collect()
    }

    /// The percentage the engine's own patch of a pair shows, or why it refuses the patch by name.
    fn percent(&self, old: &str, new: &str, commits: Option<(&str, &str)>) -> Result<Result<u32, String>, String> {
        let request = DiffRequest {
            directory: self.root.clone(),
            path: new.into(),
            old_path: Some(old.into()),
            kind: if commits.is_some() { DiffKind::Commit } else { DiffKind::Index },
            commit: commits.map(|(_, commit)| commit.to_string()),
            parent: commits.map(|(parent, _)| parent.to_string()),
            ignore_whitespace: false,
            full_context: false,
        };
        match self.git.patch(&self.location, &request) {
            Ok(lines) => Ok(Ok(lines
                .iter()
                .find_map(|line| line.text.strip_prefix("similarity index ")?.trim_end().strip_suffix('%'))
                .map_or(0, |digits| digits.parse().expect("a number")))),
            Err(error) if sgd_core::unsupported(&error).is_some() => Ok(Err(format!("{error:#}"))),
            Err(error) => Err(format!("{error:#}")),
        }
    }

    /// Puts the engine's percentage into the rows that are renames, where the engine shows one.
    fn with_percentages(
        &self,
        tally: &mut Tally,
        git: &[Row],
        ours: &mut [Row],
        commits: Option<(&str, &str)>,
    ) -> Result<(), String> {
        for row in ours.iter_mut() {
            let Some(old) = &row.old else { continue };
            match self.percent(old, &row.path, commits)? {
                Ok(percent) => {
                    row.percent = Some(percent);
                    tally.percentages += 1;
                }
                Err(reason) => {
                    tally.reasons.insert(reason);
                    row.percent = git.iter().find(|g| g.path == row.path && g.old == row.old).and_then(|g| g.percent);
                    tally.unnamed += 1;
                }
            }
        }
        Ok(())
    }

    fn check_commit(&self, tally: &mut Tally, case: &Case, parent: &str, commit: &str) {
        let git = raw_rows(&run(
            &self.root,
            &["diff", "--raw", "-z", "-M", &format!("-l{COMMIT_LIMIT}"), parent, commit, "--"],
        ));
        let ours = self.git.commit_files(&self.location, commit, Some(parent)).map_err(|e| format!("{e:#}")).and_then(
            |files| {
                let mut rows: Vec<Row> = files
                    .into_iter()
                    .map(|f| Row { path: f.path, code: f.code, old: f.old_path, percent: None })
                    .collect();
                self.with_percentages(tally, &git, &mut rows, Some((parent, commit)))?;
                Ok(rows)
            },
        );
        tally.compare(&format!("commit, {}", case.name), &git, ours);
    }

    /// The same change staged: HEAD is the first commit, the index holds the second one's files.
    fn stage(&self, parent: &str, commit: &str) {
        run(&self.root, &["update-ref", "--no-deref", "HEAD", parent]);
        run(&self.root, &["read-tree", commit]);
    }

    fn check_staged(&self, tally: &mut Tally, case: &Case, parent: &str, commit: &str) {
        self.stage(parent, commit);
        let git = status_rows(&run(&self.root, &["status", "--porcelain=v2", "-z", "--untracked-files=all"]));
        let ours = self.git.status(&self.location).map_err(|e| format!("{e:#}")).and_then(|status| {
            if !status.unread.is_empty() {
                return Err(format!("left out: {:?}", status.unread));
            }
            let mut rows: Vec<Row> = status
                .changes
                .into_iter()
                .filter(|change| change.index_code != '.' && !change.is_untracked)
                .map(|change| Row { path: change.path, code: change.index_code, old: change.old_path, percent: None })
                .collect();
            rows.sort();
            self.with_percentages(tally, &git, &mut rows, None)?;
            Ok(rows)
        });
        tally.compare(&format!("staged, {}", case.name), &git, ours);
    }

    fn check(&self, tally: &mut Tally, cases: &[Case]) {
        for (case, (parent, commit)) in cases.iter().zip(self.commits(cases)) {
            self.check_commit(tally, case, &parent, &commit);
            self.check_staged(tally, case, &parent, &commit);
        }
    }
}

/// `git diff --raw -z`: `:<modes> <ids> <code><score>`, the path, and the new path of a rename.
fn raw_rows(output: &str) -> Vec<Row> {
    let mut fields = output.split('\0');
    let mut rows = Vec::new();
    while let Some(meta) = fields.next().filter(|meta| !meta.is_empty()) {
        let state = meta.rsplit(' ').next().unwrap();
        let code = state.chars().next().unwrap();
        let first = fields.next().unwrap().to_string();
        rows.push(if code == 'R' {
            Row { path: fields.next().unwrap().into(), code, old: Some(first), percent: state[1..].parse().ok() }
        } else {
            Row { path: first, code, old: None, percent: None }
        });
    }
    rows
}

/// The staged side of `git status --porcelain=v2 -z`, by path.
fn status_rows(output: &str) -> Vec<Row> {
    let mut fields = output.split('\0');
    let mut rows = Vec::new();
    while let Some(record) = fields.next().filter(|record| !record.is_empty()) {
        let code = record.chars().nth(2).unwrap_or('.');
        match &record[..1] {
            "1" => rows.push(Row { path: field(record, 8), code, old: None, percent: None }),
            "2" => rows.push(Row {
                path: field(record, 9),
                code,
                old: Some(fields.next().unwrap().into()),
                percent: field(record, 8).split(' ').next().unwrap()[1..].parse().ok(),
            }),
            "?" => {}
            other => panic!("a record of the kind {other}: {record}"),
        }
    }
    rows.retain(|row| row.code != '.');
    rows.sort();
    rows
}

/// Everything after the first `count` words of a status record.
fn field(record: &str, count: usize) -> String {
    record.splitn(count + 1, ' ').last().unwrap().into()
}

fn check_all(name: &str, least: usize, cases: Vec<Case>) {
    let fixture = Fixture::new(name);
    let mut tally = Tally::default();
    fixture.check(&mut tally, &cases);
    tally.finish(name, least);
}

fn lines(count: usize, text: &str) -> String {
    (0..count).map(|n| format!("{text} {n}\n")).collect()
}

/// `text` with its line `n` replaced.
fn changed(text: &str, n: usize) -> String {
    text.split_inclusive('\n').enumerate().map(|(at, line)| if at == n { "another one\n" } else { line }).collect()
}

/// `count` pieces of ten bytes, `kept` of them from the common stock and the others from one of `own`.
fn tens(count: usize, kept: usize, own: char) -> String {
    (0..count).map(|n| format!("{} {n:07}\n", if n < kept { '=' } else { own })).collect()
}

#[test]
fn one_changed_line_in_files_of_every_size() {
    let mut cases = Vec::new();
    for count in [1, 2, 3, 4, 5, 9, 10, 11, 60, 300, 2_000, 20_000] {
        let text = lines(count, "this is line");
        for at in [0, count / 2, count - 1] {
            cases.push(renamed(format!("line {at} of {count}"), text.clone(), changed(&text, at)));
        }
        cases.push(renamed(format!("a line more than {count}"), text.clone(), format!("{text}one more\n")));
    }
    check_all("one_changed_line", 60, cases);
}

/// A line is not compared as one thing when it is longer than 64 bytes, and a file may have no line end at all.
#[test]
fn long_lines_and_files_without_line_ends() {
    let mut cases = Vec::new();
    for length in [62, 63, 64, 65, 66, 127, 128, 129, 500] {
        let line = |n: usize| {
            let mut text = format!("{n:03}");
            text.extend((3..length).map(|at| char::from(b'a' + ((at * 7 + n) % 26) as u8)));
            text
        };
        let text: Vec<String> = (0..12).map(line).collect();
        let mut front = text.clone();
        front[5].replace_range(0..1, "#");
        let mut back = text.clone();
        back[5].replace_range(length - 1..length, "#");
        let mut wider = text.clone();
        wider[5].insert(length / 2, '#');
        for (what, edited) in [("first byte", front), ("last byte", back), ("one byte more", wider)] {
            for (ends, end) in [("LF", "\n"), ("CRLF", "\r\n"), ("no line ends", "")] {
                cases.push(renamed(format!("lines of {length}, {ends}, {what}"), text.join(end), edited.join(end)));
            }
            cases.push(renamed(format!("lines of {length}, CRLF to LF, {what}"), text.join("\r\n"), edited.join("\n")));
        }
    }
    let text = lines(5, "with an end");
    let open = text.trim_end().to_string();
    cases.push(renamed("the last line end removed", text.clone(), open.clone()));
    cases.push(renamed("the last line end added", open.clone(), text.clone()));
    cases.push(renamed("no line end on both sides", open.clone(), open.replace("end 2", "END 2")));
    cases.push(renamed("more after the open end", open.clone(), format!("{open}, and more\nof it")));
    check_all("long_lines", 100, cases);
}

#[test]
fn carriage_returns() {
    let mut cases = Vec::new();
    for count in [1, 3, 20, 400] {
        let unix = lines(count, "a line");
        let dos = unix.replace('\n', "\r\n");
        cases.push(renamed(format!("LF to CRLF, {count}"), unix.clone(), dos.clone()));
        cases.push(renamed(format!("CRLF to LF, {count}"), dos.clone(), unix.clone()));
        cases.push(renamed(format!("CRLF to LF and an edit, {count}"), dos.clone(), changed(&unix, count / 2)));
        cases.push(renamed(format!("half converted, {count}"), dos.clone(), dos.replacen("\r\n", "\n", count / 2)));
        cases.push(renamed(format!("old Mac line ends, {count}"), unix.clone(), unix.replace('\n', "\r")));
        cases.push(renamed(format!("two CR, {count}"), dos.clone(), dos.replace("\r\n", "\r\r\n")));
        cases.push(renamed(format!("a CR at the very end, {count}"), unix.clone(), format!("{unix}\r")));
    }
    check_all("carriage_returns", 30, cases);
}

/// Git takes a file for text unless its first 8,000 bytes hold a NUL, and leaves the CR of a CRLF out only in text.
#[test]
fn a_nul_early_and_after_byte_8000() {
    let dos = lines(1_500, "some text").replace('\n', "\r\n").into_bytes();
    let unix = lines(1_500, "some text").into_bytes();
    let mut cases = Vec::new();
    for at in [0, 10, 7_998, 7_999, 8_000, 8_001, 12_000] {
        let with = |text: &[u8]| {
            let mut bytes = text.to_vec();
            bytes[at] = 0;
            bytes
        };
        cases.push(renamed(format!("NUL at {at}, CRLF to LF"), with(&dos), with(&unix)));
        cases.push(renamed(format!("NUL at {at} on the old side"), with(&dos), unix.clone()));
        cases.push(renamed(format!("NUL at {at} on the new side"), dos.clone(), with(&unix)));
        cases.push(renamed(format!("NUL at {at} is all"), dos.clone(), with(&dos)));
    }
    let mut random = Rng(0x5EED);
    for size in [30, 700, 9_000] {
        let bytes: Vec<u8> = (0..size).map(|_| random.next() as u8).collect();
        let mut edited = bytes.clone();
        edited[size / 2] ^= 0x80;
        cases.push(renamed(format!("{size} bytes of any value"), bytes.clone(), edited));
        cases.push(renamed(format!("{size} bytes, a third cut off"), bytes.clone(), &bytes[..size * 2 / 3]));
    }
    check_all("early_and_late_nul", 40, cases);
}

#[test]
fn many_equal_lines() {
    let same = |count: usize| "the same\n".repeat(count);
    let mut cases = vec![
        renamed("100 to 70", same(100), same(70)),
        renamed("70 to 100", same(70), same(100)),
        renamed("half are others", same(100), format!("{}{}", same(50), lines(45, "other"))),
        renamed("empty lines", "\n".repeat(300), "\n".repeat(200)),
        renamed("one letter without a line end", "a".repeat(1_000), "a".repeat(900)),
        renamed("two kinds, other shares", same(60) + &"b\n".repeat(100), same(80) + &"b\n".repeat(50)),
        renamed("another order", lines(200, "n") + &same(5), same(5) + &lines(200, "n")),
    ];
    // so many different lines that lines with nothing in common are taken for the same: Git's scale is coarse, and the
    // percentage it shows for two files without one common line is part of its answer
    let pool = |start: usize, count: usize| -> String { (start..start + count).map(|n| format!("{n:x}\n")).collect() };
    for count in [100_000, 180_000, 300_000] {
        cases.push(renamed(format!("{count} lines without a common one"), pool(1 << 20, count), pool(9 << 20, count)));
    }
    check_all("equal_lines", 16, cases);
}

#[test]
fn empty_files() {
    let text = lines(4, "text");
    check_all(
        "empty_files",
        6,
        vec![
            renamed("empty both", "", ""),
            renamed("filled", "", text.clone()),
            renamed("emptied", text.clone(), ""),
            case(
                "several",
                vec![file("a/one", ""), file("a/two", ""), file("b/x", text.clone())],
                vec![file("c/two", ""), file("c/three", ""), file("c/one", ""), file("d/x", changed(&text, 1))],
            ),
            case("same name, filled", vec![file("a/x", "")], vec![file("b/x", text.clone())]),
            case("one byte", vec![file("a/x", "1")], vec![file("b/x", "2")]),
        ],
    );
}

/// The two borders: half of a file for any pair, three quarters for a pair that only its name chose; and the size
/// alone, which rules a pair out before its content is looked at.
#[test]
fn just_above_and_just_below_the_borders() {
    let mut cases = Vec::new();
    for count in [2, 10, 100, 1_000] {
        for kept in [count / 2 - 1, count / 2, count / 2 + 1, count * 3 / 4, count * 3 / 4 + 1] {
            let (before, after) = (tens(count, kept, 'o'), tens(count, kept, 'n'));
            cases.push(renamed(format!("{kept} of {count}"), before.clone(), after.clone()));
            cases.push(case(
                format!("{kept} of {count}, by its name, and a better one"),
                vec![file("a/name", before.clone()), file("a/other", tens(count, count * 9 / 10, 'n'))],
                vec![file("b/name", after)],
            ));
        }
        let text = tens(count, count, '=');
        for cut in [1, 0] {
            cases.push(renamed(format!("half of {count} lines, less {cut}"), &*text, &text[..text.len() / 2 - cut]));
            cases.push(renamed(
                format!("from half of {count} lines, less {cut}"),
                &text[..text.len() / 2 - cut],
                &*text,
            ));
        }
    }
    // the percentage is rounded down
    for size in [199, 200, 201, 1_999, 2_001] {
        let text: String = ('a'..='z').cycle().take(size).collect();
        cases.push(renamed(format!("{size} letters, the last one changed"), &*text, format!("{}#", &text[..size - 1])));
    }
    check_all("borders", 60, cases);
}

#[test]
fn several_candidates_with_the_same_score() {
    let text = lines(30, "common");
    let variants = |folder: &str, count: usize, from: usize| -> Vec<Entry> {
        (0..count).map(|n| file(&format!("{folder}/f{n}"), changed(&text, n + from))).collect()
    };
    let mut cases = Vec::new();
    for (before, after) in [(2, 1), (1, 2), (2, 2), (3, 5), (5, 3), (4, 4), (6, 6), (9, 2), (12, 12)] {
        cases.push(case(format!("{before} like {after}"), variants("old", before, 0), variants("new", after, 13)));
        let mut renumbered = variants("new", after, 13);
        renumbered.iter_mut().for_each(|entry| entry.path.push('x'));
        cases.push(case(format!("{before} like {after}, other names"), variants("old", before, 0), renumbered));
    }
    // more equals than are remembered for one file, with worse and better ones among them
    for best in [0, 3, 4, 5, 7] {
        let mut before = variants("old", 8, 0);
        before[best].content = text.clone().into_bytes();
        before[(best + 2) % 8].content = tens(40, 0, 'z').into_bytes();
        cases.push(case(
            format!("the better one is {best}"),
            before,
            vec![file("n/a", changed(&text, 20)), file("n/b", changed(&text, 21))],
        ));
    }
    check_all("same_score", 80, cases);
}

#[test]
fn names_decide_where_the_content_does_not() {
    let text = lines(40, "common");
    let (one, two) = (changed(&text, 1), changed(&text, 2));
    let other = lines(40, "something else");
    check_all(
        "names",
        24,
        vec![
            case("another folder", vec![file("a/deep/name", &*text)], vec![file("b/name", &*one)]),
            case(
                "swapped names",
                vec![file("old/x", &*text), file("old/y", &*other)],
                vec![file("new/x", changed(&other, 3)), file("new/y", changed(&text, 3))],
            ),
            case(
                "the same names swapped in place",
                vec![file("x", &*text), file("y", &*other)],
                vec![file("x", &*other), file("y", &*text)],
            ),
            case(
                "a name that is there once on both sides, and a better content elsewhere",
                vec![file("old/name", changed(&changed(&text, 5), 6)), file("old/best", &*text)],
                vec![file("new/name", &*one), file("new/zzz", &*two)],
            ),
            case(
                "a name twice on the old side",
                vec![file("a/name", &*one), file("b/name", &*two), file("b/other", &*text)],
                vec![file("c/name", &*text), file("c/last", changed(&two, 9))],
            ),
            case(
                "a name twice on the new side",
                vec![file("a/name", &*text)],
                vec![file("b/name", &*two), file("c/name", &*one)],
            ),
            case(
                "a name that is there once after an exact copy is taken",
                vec![file("a/name", &*text), file("b/name", &*one), file("b/zero", &*two)],
                vec![file("c/other", &*text), file("d/name", changed(&two, 7))],
            ),
            case(
                "a name that is part of another",
                vec![file("a/name.c", &*text), file("name", &*text), file("a/name", &*one)],
                vec![file("b/name.c", &*two), file("b/surname", &*text), file("c/name", &*two)],
            ),
            case(
                "names with spaces and beyond ASCII",
                vec![file("ä ö/ü x", &*text), file("ä ö/日本", &*one)],
                vec![file("é/日本", &*two), file("é/ü x", changed(&one, 8))],
            ),
        ],
    );
}

#[test]
fn exact_copies_among_several() {
    let text = lines(10, "common");
    let (one, two) = (changed(&text, 1), changed(&text, 2));
    check_all(
        "exact_copies",
        20,
        vec![
            case(
                "one to three",
                vec![file("a/x", &*text)],
                vec![file("b/1", &*text), file("b/x", &*text), file("c/x", &*text)],
            ),
            case(
                "three to one",
                vec![file("a/1", &*text), file("b/x", &*text), file("c/x", &*text)],
                vec![file("d/x", &*text)],
            ),
            case(
                "three to one, no name in common",
                vec![file("a/1", &*text), file("b/2", &*text), file("c/3", &*text)],
                vec![file("d/x", &*text)],
            ),
            case(
                "three to three with crossed names",
                vec![file("a/1", &*text), file("a/2", &*text), file("a/3", &*text)],
                vec![file("b/0", &*text), file("b/2", &*text), file("b/1", &*text)],
            ),
            case(
                "exact and almost",
                vec![file("a/1", &*text), file("a/2", &*one), file("a/3", &*two)],
                vec![file("b/1", &*one), file("b/2", &*two), file("b/3", changed(&one, 5))],
            ),
            case(
                "a copy whose original stays",
                vec![file("stays", &*text), file("goes", &*one)],
                vec![file("stays", &*text), file("copy", &*text)],
            ),
        ],
    );
}

/// Git looks for an equal name among the first hundred copies that are still free, and no further.
#[test]
fn more_than_a_hundred_copies() {
    let copies = |folder: &str, names: &mut dyn FnMut(usize) -> usize, count: usize| -> Vec<Entry> {
        (0..count).map(|n| file(&format!("{folder}{n:03}/n{}", names(n)), "the same\n")).collect()
    };
    let mut cases = Vec::new();
    for at in [0, 98, 99, 100, 101, 119] {
        let before = copies("a", &mut |n| if n == at { 1_000 } else { n }, 120);
        cases.push(case(format!("the name is at {at}"), before, vec![file("b/n1000", "the same\n")]));
    }
    let mut random = Rng(0xC0B1E5);
    for (count, names) in [(99, 200), (101, 200), (180, 20), (180, 200)] {
        let before = copies("a", &mut |_| random.below(names), count);
        let after = copies("b", &mut |_| random.below(names), count - 20);
        cases.push(case(format!("{count} copies, {names} names"), before, after));
    }
    check_all("hundred_copies", 900, cases);
}

#[test]
fn links_submodules_and_modes_among_the_files() {
    let text = lines(10, "common");
    let one = changed(&text, 1);
    check_all(
        "kinds",
        22,
        vec![
            case(
                "a link and a file with the same bytes",
                vec![of_mode(LINK, "a/link", "target"), file("a/file", "target")],
                vec![file("b/link", "target"), of_mode(LINK, "b/file", "target")],
            ),
            case(
                "a link that points elsewhere",
                vec![of_mode(LINK, "a/link", &*text)],
                vec![of_mode(LINK, "b/link", &*one)],
            ),
            case("a file to a link", vec![file("a/x", &*text)], vec![of_mode(LINK, "b/x", &*text)]),
            case(
                "the executable bit",
                vec![file("a/x", &*text), of_mode(PROGRAM, "a/y", &*one)],
                vec![of_mode(PROGRAM, "b/x", &*text), file("b/z", changed(&one, 7))],
            ),
            case(
                "submodules",
                vec![submodule("a/one", '1'), submodule("a/two", '2'), file("a/x", &*text)],
                vec![submodule("b/two", '1'), submodule("b/three", '3'), file("b/x", &*one)],
            ),
            case(
                "links before the files take places among the best",
                (0..6)
                    .map(|n| of_mode(LINK, &format!("a/{n}"), format!("to {n}")))
                    .chain([file("b/1", &*text), file("b/2", &*text), file("b/3", &*one)])
                    .collect(),
                vec![file("c/x", changed(&text, 4)), file("c/y", changed(&text, 5)), of_mode(LINK, "c/z", "to 9")],
            ),
            case(
                "a link with the name of the file holds its place longer",
                vec![
                    of_mode(LINK, "a/name", "to a"),
                    of_mode(LINK, "b/x", "to b"),
                    file("c/name", &*text),
                    file("d/x", "short\n"),
                    file("e/x", changed(&one, 2)),
                    file("f/x", changed(&one, 3)),
                    file("g/x", changed(&changed(&one, 2), 3)),
                    file("h/name", &*text),
                ],
                vec![file("n/name", changed(&text, 8)), file("o/name", changed(&changed(&text, 8), 9))],
            ),
            case(
                "a type change is no rename",
                vec![file("x", &*text), file("y", &*text)],
                vec![of_mode(LINK, "x", &*text), file("z", &*text)],
            ),
        ],
    );
}

fn crowd(folder: &str, count: usize, change: usize) -> Vec<Entry> {
    (0..count)
        .map(|n| {
            let text: String = (0..5).map(|line| format!("file {n} line {line}\n")).collect();
            file(&format!("{folder}/{n}"), changed(&text, change))
        })
        .collect()
}

/// Two renames from CRLF to LF, of a text and of a file with a NUL at its start: the first is one only while the file is
/// taken for text, the second only when something says that it is text.
fn from_dos(folder: &str, extension: &str) -> Vec<Case> {
    let dos = lines(60, "line").replace('\n', "\r\n");
    let zero = |text: &str| text.replacen("line 1", "li\0e 1", 1);
    let new = |name: &str, text: String| file(&format!("{folder}{name}.{extension}"), text.replace("\r\n", "\n"));
    vec![
        case("text", vec![file("old/t.x", &*dos)], vec![new("t2", dos.clone())]),
        case("NUL", vec![file("old/n.x", zero(&dos))], vec![new("n2", zero(&dos))]),
        case(
            "both, one with its name",
            vec![file("old/t.x", &*dos), file("old/n.x", zero(&dos))],
            vec![new("t2", dos.clone()), file(&format!("{folder}n.x"), zero(&dos).replace("\r\n", "\n"))],
        ),
    ]
}

/// `diff`, `-diff`, `binary`, and the drivers of `diff=<name>`: each side goes by what is said about its own name. A name
/// that no setting knows, and a file nothing is said about, go by the driver `default`.
#[test]
fn attributes_say_what_is_text() {
    let fixture = Fixture::new("attributes");
    let mut tally = Tally::default();
    let cases = from_dos("new/", "y");
    let commits = fixture.commits(&cases);
    let settings: &[(&str, &[(&str, &str)])] = &[
        ("", &[]),
        ("* diff", &[]),
        ("* -diff", &[]),
        ("* !diff", &[]),
        ("* diff=", &[]),
        ("* binary", &[]),
        ("* text", &[]),
        ("* -text", &[]),
        ("*.x -diff", &[]),
        ("*.x diff", &[]),
        ("*.y -diff", &[]),
        ("*.y diff", &[]),
        ("new/* -diff", &[]),
        ("* diff=foo", &[]),
        ("* diff=foo", &[("diff.foo.binary", "true")]),
        ("* diff=foo", &[("diff.foo.binary", "false")]),
        ("* diff=foo", &[("diff.foo.binary", "auto")]),
        ("* diff=foo", &[("diff.foo.binary", "Auto")]),
        ("* diff=foo", &[("diff.foo.binary", "")]),
        ("* diff=foo", &[("diff.foo.binary", "2")]),
        ("* diff=foo", &[("diff.Foo.binary", "true")]),
        ("* diff=foo", &[("diff.foo.xfuncname", "x")]),
        ("* diff=a.b", &[("diff.a.b.binary", "true")]),
        ("* diff=cpp", &[("diff.cpp.binary", "true")]),
        ("", &[("diff.default.binary", "true")]),
        ("", &[("diff.default.binary", "false")]),
        ("* diff", &[("diff.default.binary", "true")]),
        ("* -diff", &[("diff.default.binary", "false")]),
        ("* !diff", &[("diff.default.binary", "true")]),
        ("* diff=", &[("diff.default.binary", "true")]),
        ("* diff=default", &[("diff.default.binary", "true")]),
        ("* diff=foo", &[("diff.default.binary", "true")]),
        ("* diff=foo", &[("diff.default.binary", "true"), ("diff.foo.other", "1")]),
        ("* diff=foo", &[("diff.default.binary", "true"), ("diff.foo.binary", "auto")]),
    ];
    for (attributes, config) in settings {
        std::fs::write(fixture.root.join(".gitattributes"), format!("{attributes}\n")).unwrap();
        for (key, value) in *config {
            run(&fixture.root, &["config", key, value]);
        }
        for (case, (parent, commit)) in cases.iter().zip(&commits) {
            let named =
                Case { name: format!("'{attributes}' {config:?}, {}", case.name), before: vec![], after: vec![] };
            fixture.check_commit(&mut tally, &named, parent, commit);
            fixture.check_staged(&mut tally, &named, parent, commit);
        }
        for (key, _) in *config {
            run(&fixture.root, &["config", "--unset", key]);
        }
    }
    tally.finish("attributes", 108);
}

/// Git brings drivers of its own (gitattributes(5)): for one of those `default` does not count.
#[test]
fn the_drivers_git_brings() {
    let fixture = Fixture::new("drivers");
    let mut tally = Tally::default();
    let names = [
        "ada", "bash", "bibtex", "cpp", "csharp", "css", "dts", "elixir", "fortran", "fountain", "golang", "html",
        "ini", "java", "kotlin", "markdown", "matlab", "objc", "pascal", "perl", "php", "python", "r", "ruby", "rust",
        "scheme", "tex", "swift", "CPP", "text", "default",
    ];
    let cases: Vec<Case> = names.iter().flat_map(|name| from_dos("new/", name).into_iter().take(1)).collect();
    run(&fixture.root, &["config", "diff.default.binary", "true"]);
    let rules: String = names.iter().map(|name| format!("*.{name} diff={name}\n")).collect();
    std::fs::write(fixture.root.join(".gitattributes"), rules).unwrap();
    // (the old side decides here: it has the CRLF)
    let turned: Vec<Case> =
        cases.into_iter().map(|c| Case { name: c.after[0].path.clone(), before: c.after, after: c.before }).collect();
    let dos = |mut c: Case| {
        let text = String::from_utf8(c.before[0].content.clone()).unwrap();
        c.before[0].content = text.replace('\n', "\r\n").into_bytes();
        c.after[0].content = text.into_bytes();
        c.after[0].path = c.before[0].path.replace("new/t2", "old/t");
        c
    };
    fixture.check(&mut tally, &turned.into_iter().map(dos).collect::<Vec<_>>());
    tally.finish("drivers", 40);
}

/// Where the attributes come from: the working folder first, the index for what is staged, each folder's own file,
/// `info/attributes`. The comparison of two commits doesn't ask the index.
#[test]
fn where_the_attributes_are_read() {
    let fixture = Fixture::new("attribute_places");
    let mut tally = Tally::default();
    let cases = from_dos("new/", "y");
    let commits = fixture.commits(&cases);
    let mut check = |what: &str| {
        for (case, (parent, commit)) in cases.iter().zip(&commits) {
            let named = Case { name: format!("{what}, {}", case.name), before: vec![], after: vec![] };
            fixture.check_commit(&mut tally, &named, parent, commit);
        }
    };
    let write = |place: &str, text: &str| {
        let path = fixture.root.join(place);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write("old/.gitattributes", "* -diff\n");
    check("the old folder's");
    std::fs::remove_file(fixture.root.join("old/.gitattributes")).unwrap();
    write("new/.gitattributes", "* diff\n");
    write(".git/info/attributes", "*.y -diff\n");
    check("the new folder's and info");
    std::fs::remove_file(fixture.root.join("new/.gitattributes")).unwrap();
    std::fs::remove_file(fixture.root.join(".git/info/attributes")).unwrap();
    write(".gitattributes", "* -diff\n");
    run(&fixture.root, &["add", ".gitattributes"]);
    std::fs::remove_file(fixture.root.join(".gitattributes")).unwrap();
    check("only in the index");
    // staged: the index's file is part of the change
    let with_file: Vec<Case> = from_dos("new/", "y")
        .into_iter()
        .map(|mut case| {
            case.after.push(file(".gitattributes", "* -diff\n"));
            case
        })
        .collect();
    for (case, (parent, commit)) in with_file.iter().zip(fixture.commits(&with_file)) {
        fixture.check_staged(&mut tally, case, &parent, &commit);
        write(".gitattributes", "* diff\n");
        let named =
            Case { name: format!("{}, and another in the working folder", case.name), before: vec![], after: vec![] };
        fixture.check_staged(&mut tally, &named, &parent, &commit);
        std::fs::remove_file(fixture.root.join(".gitattributes")).unwrap();
    }
    tally.finish("attribute_places", 8);
}

/// A setting Git stops at: the files of a commit are refused by name, a status keeps every row and says what it did.
#[test]
fn a_driver_that_cannot_be_read() {
    let fixture = Fixture::new("bad_driver");
    let cases = from_dos("new/", "y");
    let (parent, commit) = fixture.commits(&cases[..1]).remove(0);
    std::fs::write(fixture.root.join(".gitattributes"), "* diff=foo\n").unwrap();
    run(&fixture.root, &["config", "diff.foo.binary", "perhaps"]);
    let error = fixture.git.commit_files(&fixture.location, &commit, Some(&parent)).expect_err("refused");
    assert!(sgd_core::unsupported(&error).is_some(), "{error:#}");
    fixture.stage(&parent, &commit);
    let status = fixture.git.status(&fixture.location).expect("a status");
    assert!(status.changes.iter().any(|change| change.old_path.is_some()), "{:?}", status.changes);
    assert!(status.notes.iter().any(|note| note.contains("diff.foo.binary")), "{:?}", status.notes);
}

/// Git pairs files of any size: `core.bigFileThreshold` makes the diff of a large file binary, not its rename.
#[test]
fn large_files() {
    let fixture = Fixture::new("large");
    let mut tally = Tally::default();
    let small = lines(30, "small");
    let large = lines(3_500_000, "a line of the large");
    assert!(large.len() > 80 << 20);
    let head = large.find("line of the large 90000").unwrap();
    let other = format!("{}{}", "# another start\n".repeat(head / 16), &large[head..]);
    let cases = [
        case(
            "a large file that was edited, among small ones",
            vec![file("old/large", &*large), file("old/small", &*small)],
            vec![file("new/big", other.replace('\n', "\r\n")), file("new/little", changed(&small, 3))],
        ),
        case(
            "a large file that is gone, among small ones",
            vec![file("old/large", &*large), file("old/small", &*small)],
            vec![file("new/little", changed(&small, 3)), file("new/third", tens(40, 40, 'x'))],
        ),
    ];
    let commits = fixture.commits(&cases);
    for (case, (parent, commit)) in cases.iter().zip(&commits) {
        fixture.check_commit(&mut tally, case, parent, commit);
        fixture.check_staged(&mut tally, case, parent, commit);
    }
    // the setting, for ordinary files
    run(&fixture.root, &["config", "core.bigFileThreshold", "100"]);
    let text = lines(60, "line");
    let cases = [
        renamed("above the threshold", text.clone(), changed(&text, 7)),
        renamed("above the threshold, CRLF", text.replace('\n', "\r\n"), text.clone()),
        renamed("above the threshold, NUL", text.replacen('l', "\0", 1), changed(&text, 7)),
    ];
    fixture.check(&mut tally, &cases);
    tally.finish("large_files", 12);
}

/// `diff.renameLimit`: above it only the exact copies and the names decide. Every kind of file counts.
#[test]
fn the_rename_limit() {
    let fixture = Fixture::new("limit");
    let mut tally = Tally::default();
    let other_names = |mut entries: Vec<Entry>| {
        entries.iter_mut().for_each(|entry| entry.path.push_str(".new"));
        entries
    };
    let with_links = |mut entries: Vec<Entry>, count: usize| {
        entries.extend((0..count).map(|n| of_mode(LINK, &format!("links/{n}"), format!("{n}"))));
        entries
    };
    let mut cases = Vec::new();
    for (before, after) in [(3, 3), (3, 4), (4, 3), (2, 4), (9, 1), (10, 1), (1, 10)] {
        cases.push(case(format!("{before} and {after}"), crowd("old", before, 1), other_names(crowd("new", after, 2))));
        cases.push(case(format!("{before} and {after}, same names"), crowd("old", before, 1), crowd("new", after, 2)));
        cases.push(case(
            format!("{before} and a link, and {after}"),
            with_links(crowd("old", before, 1), 1),
            other_names(crowd("new", after, 2)),
        ));
    }
    for (case, (parent, commit)) in cases.iter().zip(fixture.commits(&cases)) {
        for limit in ["3", "2", "1", "0", "1k"] {
            run(&fixture.root, &["config", "diff.renameLimit", limit]);
            let limited = Case { name: format!("limit {limit}, {}", case.name), before: vec![], after: vec![] };
            fixture.check_staged(&mut tally, &limited, &parent, &commit);
        }
    }
    tally.finish("the_rename_limit", 132);
}

/// The limits that hold without a setting: 500 a side for the files of a commit, 1,000 for the status.
#[test]
fn the_limits_without_a_setting() {
    let fixture = Fixture::new("own_limits");
    let mut tally = Tally::default();
    let crowds = |before: usize, after: usize| {
        let mut created = crowd("new", after, 2);
        created.iter_mut().for_each(|entry| entry.path.push_str(".new"));
        case(format!("{before} and {after}"), crowd("old", before, 1), created)
    };
    let cases = [crowds(500, 500), crowds(501, 500), crowds(700, 700), crowds(1_000, 1_000), crowds(1_001, 1_000)];
    let commits = fixture.commits(&cases);
    // (only the pairs: a patch of each of these is not needed)
    for (number, (case, (parent, commit))) in cases.iter().zip(&commits).enumerate() {
        let without = |rows: Vec<Row>| -> Vec<Row> { rows.into_iter().map(|r| Row { percent: None, ..r }).collect() };
        if number < 3 {
            let git = without(raw_rows(&run(&fixture.root, &["diff", "--raw", "-z", "-M", "-l500", parent, commit])));
            let ours = fixture.git.commit_files(&fixture.location, commit, Some(parent)).map_err(|e| format!("{e:#}"));
            let ours = ours.map(|files| {
                files.into_iter().map(|f| Row { path: f.path, code: f.code, old: f.old_path, percent: None }).collect()
            });
            tally.compare(&format!("commit, {}", case.name), &git, ours);
        }
        if number > 1 {
            fixture.stage(parent, commit);
            let git =
                without(status_rows(&run(&fixture.root, &["status", "--porcelain=v2", "-z", "--untracked-files=all"])));
            let ours = fixture.git.status(&fixture.location).map_err(|e| format!("{e:#}")).map(|status| {
                let mut rows: Vec<Row> = status
                    .changes
                    .into_iter()
                    .filter(|c| c.index_code != '.')
                    .map(|c| Row { path: c.path, code: c.index_code, old: c.old_path, percent: None })
                    .collect();
                rows.sort();
                rows
            });
            tally.compare(&format!("staged, {}", case.name), &git, ours);
        }
    }
    tally.percentages = 1;
    tally.finish("the_limits_without_a_setting", 2_199);
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 16
    }

    fn below(&mut self, count: usize) -> usize {
        (self.next() % count.max(1) as u64) as usize
    }

    fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.below(items.len())]
    }
}

/// A text of lines from a small stock (so that files share lines), with the odd shapes mixed in. A CR on its own only
/// here and there: the engine refuses the patch of such a file, and with it the percentage that is to be compared.
fn some_content(random: &mut Rng) -> Vec<u8> {
    let stock = random.pick(&[8, 30, 200]);
    let count = random.pick(&[0, 1, 3, 6, 10, 20, 60]);
    let lone: &[u8] = if random.below(12) == 0 { b"\r" } else { b"" };
    let mut text = Vec::new();
    for _ in 0..count {
        text.extend_from_slice(format!("line {} of the stock", random.below(stock)).as_bytes());
        if random.below(12) == 0 {
            let more = random.below(150);
            text.extend(std::iter::repeat_n(random.pick(b"xy\xC3"), more));
        }
        text.extend_from_slice(random.pick(&[&b"\n"[..], b"\n", b"\n", b"\r\n", lone, b""]));
    }
    if random.below(12) == 0 && !text.is_empty() {
        let at = random.below(text.len());
        text[at] = 0;
    }
    text
}

fn without_lone_returns(text: &[u8]) -> Vec<u8> {
    let kept = |at: usize| text[at] != b'\r' || text.get(at + 1) == Some(&b'\n');
    (0..text.len()).filter(|&at| kept(at)).map(|at| text[at]).collect()
}

fn edited(random: &mut Rng, text: &[u8]) -> Vec<u8> {
    let mut text = text.to_vec();
    for _ in 0..random.below(4) {
        let from = random.below(text.len() + 1);
        let to = (from + random.below(40)).min(text.len());
        let insert = random.pick(&[&b""[..], b"edit\n", b"other\r\n", b"\n", b"\0", b"line 3 of the stock\n"]);
        text.splice(from..to, insert.iter().copied());
        if random.below(10) != 0 {
            // (mostly without a CR that the cut left on its own)
            text = without_lone_returns(&text);
        }
    }
    if random.below(15) == 0 {
        text = text.iter().filter(|byte| **byte != b'\r').copied().collect();
    }
    text
}

/// Files that are versions of a few texts, below names that often agree, before and after.
fn some_case(random: &mut Rng, name: String) -> Case {
    let texts: Vec<Vec<u8>> = (0..1 + random.below(4)).map(|_| some_content(random)).collect();
    let few_names = random.below(2) == 0;
    let most = random.pick(&[3, 6, 14]);
    let (mut before, mut after) = (Vec::new(), Vec::new());
    for folder in ["a", "b", "c", "d/e"] {
        for number in 0..8 {
            let path =
                if few_names { format!("{folder}{number}/name{}", number % 3) } else { format!("{folder}/{number}") };
            let side = match random.below(5) {
                0 | 1 => &mut before,
                2 | 3 => &mut after,
                _ => continue,
            };
            if side.len() >= most {
                continue;
            }
            let mode = random.pick(&[FILE, FILE, FILE, FILE, FILE, FILE, FILE, PROGRAM, PROGRAM, LINK, SUBMODULE]);
            side.push(if mode == SUBMODULE {
                submodule(&path, random.pick(&['1', '2']))
            } else {
                let text = &texts[random.below(texts.len())];
                let text = if random.below(4) == 0 { text.clone() } else { edited(random, text) };
                of_mode(mode, &path, text)
            });
        }
    }
    // (a commit with no change is no case)
    after.push(file("z/always", "here\n"));
    Case { name, before, after }
}

fn generated(seeds: &[u64], count: usize, least: usize) {
    let chosen = std::env::var("SGD_RENAME_SEEDS").ok();
    let own: Option<Vec<u64>> =
        chosen.as_ref().map(|text| text.split(',').map(|n| n.trim().parse().unwrap()).collect());
    let count = std::env::var("SGD_RENAME_CASES").map_or(count, |text| text.parse().unwrap());
    let least = if own.is_some() { 1 } else { least };
    for &seed in own.as_deref().unwrap_or(seeds) {
        let mut random = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let cases = (0..count).map(|n| some_case(&mut random, format!("seed {seed} case {n}"))).collect();
        check_all(&format!("generated_{seed}"), least, cases);
    }
}

#[test]
fn generated_changes_first_part() {
    generated(&[1, 2], 120, 200);
}

#[test]
fn generated_changes_second_part() {
    generated(&[3, 4], 120, 200);
}

/// Everything above with SHA-256 names (the order of the answer must not come from the ids).
#[test]
fn with_sha256_names() {
    common::again_with_sha256_names(&["limits_without_a_setting", "second_part", "many_equal_lines", "large_files"]);
}

/// Counts the bytes each thread asks for, for `a_small_rename_needs_little_memory`.
struct Counting;

thread_local! {
    static ASKED_FOR: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn count(bytes: usize) {
    // (a thread that ends has no counter any more)
    let _ = ASKED_FOR.try_with(|asked| asked.set(asked.get() + bytes));
}

// SAFETY: every call goes to the system's allocator as it came.
unsafe impl std::alloc::GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        count(layout.size());
        unsafe { std::alloc::System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: std::alloc::Layout) -> *mut u8 {
        count(layout.size());
        unsafe { std::alloc::System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, old: *mut u8, layout: std::alloc::Layout, size: usize) -> *mut u8 {
        count(size);
        unsafe { std::alloc::System.realloc(old, layout, size) }
    }

    unsafe fn dealloc(&self, old: *mut u8, layout: std::alloc::Layout) {
        unsafe { std::alloc::System.dealloc(old, layout) }
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

/// The everyday change is a few small files: comparing them must not cost tables made for the largest ones.
#[test]
fn a_small_rename_needs_little_memory() {
    let fixture = Fixture::new("little_memory");
    let text = lines(10, "common");
    let cases = [
        renamed("another name", &*text, changed(&text, 2)),
        case("the same name", vec![file("a/x", &*text)], vec![file("b/x", changed(&text, 2))]),
    ];
    for (case, (parent, commit)) in cases.iter().zip(fixture.commits(&cases)) {
        // (what is made once for the repository is made by the first call)
        let bytes = [0, 1].map(|_| {
            let before = ASKED_FOR.get();
            let files = fixture.git.commit_files(&fixture.location, &commit, Some(&parent)).unwrap();
            assert!(files.len() == 1 && files[0].old_path.is_some(), "{}", case.name);
            ASKED_FOR.get() - before
        });
        println!("MEMORY {}: {bytes:?} bytes asked for", case.name);
        assert!(bytes[1] < 64 * 1024, "{}: {} bytes for two files of ten lines", case.name, bytes[1]);
    }
}

/// The engine's own list never came from a Git program.
#[test]
fn no_git_program_is_started() {
    let fixture = Fixture::new("no_program");
    let text = lines(10, "common");
    let cases = [renamed("one", &*text, changed(&text, 2))];
    let (parent, commit) = fixture.commits(&cases).remove(0);
    let files = fixture.git.commit_files(&fixture.location, &commit, Some(&parent)).unwrap();
    assert_eq!(files.len(), 1);
    assert!(fixture.git.cli_attempts().is_empty(), "started a Git program: {:?}", fixture.git.cli_attempts());
    assert!(Path::new(&fixture.root).exists());
}
