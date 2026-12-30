//! `Git::file_history` against `git --literal-pathspecs log [--follow] --name-status <tip> -- <path>`: the commits, in Git's
//! order, and the files listed below each, page by page. The scenes are those of the behaviour sheet; the generated
//! histories mix renames, copies, deletions, merges and dates that go backwards.

mod common;
#[path = "common/histories.rs"]
mod histories;

use common::{Sandbox, run};
use histories::{Random, checkout, damage};
use sgd_core::{
    Cancel, Commit, CommitFile, DiffKind, DiffRequest, FileHistoryEntry, FileHistoryFrom, FileHistoryPlace,
    FileHistoryRequest, Git, RepositoryLocation, is_cancelled,
};
use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::{Path, PathBuf};

fn native() -> Git {
    common::git_executable();
    common::native(Vec::new())
}

fn open(folder: &Path) -> (Git, RepositoryLocation) {
    let git = native();
    let location = git.open(folder).unwrap();
    (git, location)
}

// ---- Git's answer ----

type Listing = Vec<(Commit, Vec<CommitFile>)>;

/// What Git lists. `path` as bytes: a name need not be text.
fn gits(folder: &Path, tip: &str, path: &[u8], follow: bool) -> Listing {
    let mut command = common::command();
    command.current_dir(folder).args([
        "--literal-pathspecs",
        "log",
        "--no-show-signature",
        "--encoding=UTF-8",
        if follow { "--follow" } else { "--no-follow" },
        "--name-status",
        "-z",
        "--format=%x01%H%x00%P%x00%an%x00%aI%x00%s",
        tip,
        "--",
    ]);
    command.arg(os_path(path));
    let output = command.output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    let records = output.stdout.split(|byte| *byte == 1).skip(1);
    records
        .map(|record| {
            let mut fields: Vec<&[u8]> = record.split(|byte| *byte == 0).collect();
            // (the end of a record is a NUL, and a last one follows the last record)
            while fields.len() > 5 && fields.last().is_some_and(|field| field.is_empty()) {
                fields.pop();
            }
            let commit = Commit {
                id: text(fields[0]),
                parents: text(fields[1]).split_whitespace().map(str::to_string).collect(),
                author: text(fields[2]),
                date: text(fields[3]),
                subject: text(fields[4]),
            };
            let mut files = Vec::new();
            let mut rest = fields[5..].iter();
            while let Some(status) = rest.next() {
                let status = status.strip_prefix(b"\n").unwrap_or(status);
                let code = char::from(status[0]);
                let first = text(rest.next().expect("a path"));
                files.push(match code {
                    'R' | 'C' => CommitFile { old_path: Some(first), path: text(rest.next().expect("a path")), code },
                    _ => CommitFile { path: first, old_path: None, code },
                });
            }
            (commit, files)
        })
        .collect()
}

#[cfg(unix)]
fn os_path(path: &[u8]) -> std::ffi::OsString {
    use std::os::unix::ffi::OsStringExt;
    std::ffi::OsString::from_vec(path.to_vec())
}

#[cfg(not(unix))]
fn os_path(path: &[u8]) -> std::ffi::OsString {
    String::from_utf8(path.to_vec()).expect("a name that is text").into()
}

// ---- our answer ----

struct Ours<'a> {
    git: &'a Git,
    location: &'a RepositoryLocation,
}

impl Ours<'_> {
    fn page(
        &self,
        tip: &str,
        path: &[u8],
        follow: bool,
        from: FileHistoryFrom,
        size: usize,
    ) -> (Vec<FileHistoryEntry>, Option<FileHistoryPlace>) {
        let request = FileHistoryRequest {
            tip: tip.to_string(),
            path: path.to_vec(),
            follow,
            search: String::new(),
            from,
            page_size: size,
        };
        let page = self.git.file_history(self.location, &request, &Cancel::new()).unwrap();
        assert!(page.entries.len() <= size);
        assert!(page.next.is_none() || page.entries.len() == size);
        (page.entries, page.next)
    }

    /// All pages of `size`, each from the place the one before gave.
    fn all(&self, tip: &str, path: &[u8], follow: bool, size: usize) -> Listing {
        let mut found = Listing::new();
        let mut from = FileHistoryFrom::Page(0);
        loop {
            let (entries, next) = self.page(tip, path, follow, from, size);
            found.extend(entries.into_iter().map(|entry| {
                assert_eq!(entry.files_left_out, 0);
                (entry.commit, entry.files)
            }));
            let Some(place) = next else { return found };
            from = FileHistoryFrom::Place(place);
        }
    }
}

/// One path, followed and not, in pages of every size of `sizes`, is what Git lists.
fn check(folder: &Path, ours: &Ours, tip: &str, path: &[u8], sizes: &[usize]) {
    for follow in [false, true] {
        let gits = gits(folder, tip, path, follow);
        for &size in sizes {
            let found = ours.all(tip, path, follow, size);
            assert_eq!(
                found,
                gits,
                "{}: {} from {tip}, follow {follow}, pages of {size}",
                folder.display(),
                String::from_utf8_lossy(path)
            );
        }
    }
}

fn check_paths(folder: &Path, paths: &[&str]) {
    let (git, location) = open(folder);
    let ours = Ours { git: &git, location: &location };
    let tip = run(folder, &["rev-parse", "HEAD"]).trim().to_string();
    for path in paths {
        check(folder, &ours, &tip, path.as_bytes(), &[1, 3, 200]);
    }
}

// ---- repositories ----

/// A file of a tree: its text, or a link's target.
#[derive(Clone, PartialEq, Eq, Debug)]
enum Content {
    Text(String),
    Executable(String),
    Link(String),
}

type Files = BTreeMap<String, Content>;

fn text(files: &[(&str, &str)]) -> Files {
    files.iter().map(|(name, text)| (name.to_string(), Content::Text(text.to_string()))).collect()
}

/// `count` lines of a file named for `seed`.
fn lines(count: usize, seed: &str) -> String {
    (0..count).map(|line| format!("{seed} {line}\n")).collect()
}

/// `kept` lines of `lines(100, "a")` and new ones for the rest.
fn keeping(kept: usize, other: &str) -> String {
    lines(kept, "a") + &lines(100 - kept, other)
}

/// Commits of whole trees, written with fast-import.
struct Import {
    folder: PathBuf,
    text: String,
    marks: usize,
    /// The date of the last commit.
    time: i64,
}

impl Import {
    fn new(sandbox: &Sandbox, name: &str, sha256: bool) -> Import {
        Import { folder: checkout(sandbox, name, sha256), text: String::new(), marks: 0, time: 1_000_000_000 }
    }

    /// A commit with these parents (marks), this tree and this date (None: after the last one). Its mark.
    fn commit(&mut self, parents: &[usize], files: &Files, date: Option<i64>, subject: &str) -> usize {
        self.marks += 1;
        self.time += 100;
        let date = date.unwrap_or(self.time);
        let who = format!("P <p@example.com> {date} +0000");
        let message = format!("{subject}\n");
        write!(self.text, "commit refs/tmp/x\nmark :{}\nauthor {who}\ncommitter {who}\n", self.marks).unwrap();
        write!(self.text, "data {}\n{message}", message.len()).unwrap();
        for (index, parent) in parents.iter().enumerate() {
            writeln!(self.text, "{} :{parent}", if index == 0 { "from" } else { "merge" }).unwrap();
        }
        self.text.push_str("deleteall\n");
        for (name, content) in files {
            let (mode, data) = match content {
                Content::Text(data) => ("100644", data),
                Content::Executable(data) => ("100755", data),
                Content::Link(data) => ("120000", data),
            };
            write!(self.text, "M {mode} inline {name}\ndata {}\n{data}\n", data.len()).unwrap();
        }
        self.text.push('\n');
        self.marks
    }

    /// `main` at the mark `head`, the checkout as it says.
    fn done(mut self, head: usize) -> PathBuf {
        writeln!(self.text, "reset refs/heads/main\nfrom :{head}\n").unwrap();
        common::run_input(&self.folder, &self.text, &["fast-import", "--quiet", "--force"]);
        run(&self.folder, &["update-ref", "-d", "refs/tmp/x"]);
        run(&self.folder, &["reset", "-q", "--hard", "main"]);
        self.folder
    }
}

/// A line of commits, one tree each. The paths are asked from the newest.
fn line(sandbox: &Sandbox, name: &str, trees: &[Files]) -> PathBuf {
    let mut import = Import::new(sandbox, name, false);
    let mut last = Vec::new();
    for (number, tree) in trees.iter().enumerate() {
        last = vec![import.commit(&last, tree, None, &format!("c{number}"))];
    }
    import.done(last[0])
}

/// Two commits: the second one is where a rename or copy is looked for.
fn pair(sandbox: &Sandbox, name: &str, before: &[(&str, &str)], after: &[(&str, &str)]) -> PathBuf {
    line(sandbox, name, &[text(before), text(after)])
}

// ---- the scenes of the sheet ----

#[test]
fn a_line_of_commits_and_a_file_that_comes_and_goes() {
    let sandbox = Sandbox::new("history_line");
    let (a, b) = (lines(30, "a"), lines(31, "a"));
    let folder = line(
        &sandbox,
        "r",
        &[
            text(&[("f", &a), ("o", "1\n")]),
            text(&[("f", &b), ("o", "1\n")]),
            text(&[("f", &b), ("o", "2\n")]),
            text(&[("o", "2\n")]),
            text(&[("o", "3\n")]),
            text(&[("f", &lines(10, "n")), ("o", "3\n")]),
            text(&[("o", "3\n")]),
            text(&[("f", &a), ("o", "3\n")]),
            text(&[("f", &a), ("o", "4\n")]),
        ],
    );
    check_paths(&folder, &["f", "o", "nothing"]);
}

/// Base, a side and main, merged with main first and with the side first.
fn merged(sandbox: &Sandbox, name: &str, side: &[Files], main: &[Files], result: &Files) -> [PathBuf; 2] {
    [true, false].map(|main_first| {
        let mut import = Import::new(sandbox, &format!("{name}{}", u8::from(main_first)), false);
        let base = import.commit(&[], &text(&[("f", &lines(20, "a")), ("o", "1\n")]), None, "base");
        let mut ends = [base, base];
        for (branch, trees) in [side, main].into_iter().enumerate() {
            for (number, tree) in trees.iter().enumerate() {
                let subject = format!("{} {number}", ["side", "main"][branch]);
                ends[branch] = import.commit(&[ends[branch]], tree, None, &subject);
            }
        }
        let parents = if main_first { [ends[1], ends[0]] } else { [ends[0], ends[1]] };
        let merge = import.commit(&parents, result, None, "merge");
        let after = import.commit(&[merge], result, None, "after");
        import.done(after)
    })
}

#[test]
fn merges_are_simplified_and_followed_as_git_does() {
    let sandbox = Sandbox::new("history_merges");
    let a = lines(20, "a");
    let tree = |f: &str, o: &str| text(&[("f", f), ("o", o)]);
    let top = "top\n".to_string() + &a;
    let end = a.clone() + "end\n";
    let cases: [(&str, Vec<Files>, Vec<Files>, Files); 8] = [
        ("one_side", vec![tree(&end, "1\n")], vec![tree(&a, "2\n")], tree(&end, "2\n")),
        ("both_sides", vec![tree(&top, "1\n")], vec![tree(&end, "1\n")], tree(&("top\n".to_string() + &end), "1\n")),
        ("neither", vec![tree(&a, "2\n")], vec![tree(&a, "3\n")], tree(&a, "4\n")),
        ("evil", vec![tree(&a, "2\n")], vec![tree(&a, "3\n")], tree("evil\n", "3\n")),
        ("same_change", vec![tree(&end, "1\n")], vec![tree(&end, "1\n")], tree(&end, "1\n")),
        ("reverted_side", vec![tree(&end, "1\n"), tree(&a, "1\n")], vec![tree(&top, "1\n")], tree(&top, "1\n")),
        ("one_taken", vec![tree("side\n", "1\n")], vec![tree("main\n", "1\n")], tree("side\n", "1\n")),
        ("delete_against_edit", vec![text(&[("o", "1\n")])], vec![tree(&end, "1\n")], tree(&end, "1\n")),
    ];
    for (name, side, main, result) in cases {
        for folder in merged(&sandbox, name, &side, &main, &result) {
            check_paths(&folder, &["f", "o"]);
        }
    }
}

#[test]
fn renames_on_the_sides_of_a_merge() {
    let sandbox = Sandbox::new("history_merge_renames");
    let a = lines(30, "a");
    let edited = a.clone() + "more\n";
    let renamed = vec![text(&[("g", &a), ("o", "1\n")])];
    let cases: [(&str, Vec<Files>, Vec<Files>, Files); 5] = [
        ("side_renames", renamed.clone(), vec![text(&[("f", &edited), ("o", "1\n")])], text(&[("g", &edited)])),
        (
            "both_rename",
            renamed.clone(),
            vec![text(&[("h", &a), ("o", "1\n")])],
            text(&[("g", &a), ("h", &a), ("o", "1\n")]),
        ),
        (
            "similar_in_a_parent",
            vec![text(&[("other", &keeping(80, "z"))])],
            vec![text(&[("f", &keeping(90, "m"))])],
            text(&[("f", &keeping(90, "m"))]),
        ),
        (
            "added_on_a_side",
            vec![text(&[("f", &a), ("n", &lines(10, "n"))])],
            vec![text(&[("f", &a), ("o", "2\n")])],
            text(&[("f", &a), ("n", &lines(10, "n")), ("o", "2\n")]),
        ),
        ("interleaved", renamed, vec![text(&[("f", &edited), ("o", "1\n")])], text(&[("g", &edited)])),
    ];
    for (name, side, main, result) in cases {
        for folder in merged(&sandbox, name, &side, &main, &result) {
            check_paths(&folder, &["f", "g", "h", "n", "other"]);
        }
    }
}

#[test]
fn the_name_goes_along_the_lines_and_the_last_child_wins() {
    let sandbox = Sandbox::new("history_names");
    let a = lines(100, "a");
    let unrelated = lines(100, "o");
    for (number, (first, second)) in [(3000, 2000), (2000, 3000)].into_iter().enumerate() {
        // two children give one commit two names
        let mut import = Import::new(&sandbox, &format!("two_{number}"), false);
        let base = import.commit(&[], &text(&[("f", &a), ("k", &lines(100, "k"))]), Some(1_000_000_000), "base");
        let one = text(&[("g", &a), ("k", &lines(100, "k"))]);
        let two = text(&[("g", &lines(100, "k")), ("f", &a)]);
        let one = import.commit(&[base], &one, Some(1_000_000_000 + first), "one f->g");
        let two = import.commit(&[base], &two, Some(1_000_000_000 + second), "two k->g");
        for (name, parents) in [("forth", [one, two]), ("back", [two, one])] {
            let merge = import.commit(&parents, &text(&[("g", &a)]), Some(1_000_005_000), name);
            writeln!(import.text, "reset refs/heads/{name}\nfrom :{merge}\n").unwrap();
        }
        let folder = import.done(one);
        let (git, location) = open(&folder);
        let ours = Ours { git: &git, location: &location };
        for tip in ["forth", "back"] {
            check(&folder, &ours, tip, b"g", &[1, 200]);
        }
        // the unchanged name of one line overwrites the rename of the other
        let mut import = Import::new(&sandbox, &format!("lost_{number}"), false);
        let below = text(&[("g", &lines(10, "q")), ("f", &a)]);
        let below = import.commit(&[], &below, Some(1_000_000_500), "has g");
        let base = import.commit(&[below], &text(&[("f", &a)]), Some(1_000_001_000), "drops g");
        let renamed = import.commit(&[base], &text(&[("g", &a)]), Some(1_000_000_000 + first), "f->g");
        let other = text(&[("o", &unrelated)]);
        let other = import.commit(&[base], &other, Some(1_000_000_000 + second), "deletes f");
        let merge = import.commit(&[renamed, other], &text(&[("g", &a)]), Some(1_000_005_000), "merge");
        check_paths(&import.done(merge), &["g", "f", "o"]);
    }
}

#[test]
fn renamed_twice_and_back_and_the_old_name_taken_again() {
    let sandbox = Sandbox::new("history_renames");
    let a = lines(40, "a");
    let (b, c) = (a.clone() + "b\n", a.clone() + "c\n");
    let folder = line(
        &sandbox,
        "twice",
        &[
            text(&[("f", &a)]),
            text(&[("f", &b)]),
            text(&[("g", &b)]),
            text(&[("g", &c)]),
            text(&[("sub/h", &c)]),
            text(&[("f", &c)]),
            text(&[("f", &a)]),
        ],
    );
    check_paths(&folder, &["f", "g", "sub/h", "sub"]);
    let (git, location) = open(&folder);
    let ours = Ours { git: &git, location: &location };
    check(&folder, &ours, "HEAD~2", b"sub/h", &[2]);
    let new = lines(20, "new");
    let folder = line(
        &sandbox,
        "old_name",
        &[
            text(&[("f", &a)]),
            text(&[("g", &a)]),
            text(&[("g", &a), ("f", &new)]),
            text(&[("g", &a), ("f", &(new.clone() + "x\n"))]),
            text(&[("g", &b), ("f", &new)]),
        ],
    );
    check_paths(&folder, &["f", "g"]);
}

#[test]
fn a_change_of_much_ends_the_trail_where_git_ends_it() {
    let sandbox = Sandbox::new("history_much");
    for kept in [45, 49, 50, 51, 52, 55, 60] {
        let folder = pair(&sandbox, &format!("k{kept}"), &[("f", &lines(100, "a"))], &[("g", &keeping(kept, "zz"))]);
        check_paths(&folder, &["g", "f"]);
    }
}

#[test]
fn the_origin_is_the_one_git_takes() {
    let sandbox = Sandbox::new("history_origin");
    let a = lines(100, "a");
    let kept = |count: usize, other: &str| keeping(count, other);
    let extra: Vec<(String, String)> = (0..30).map(|n| (format!("u{n:02}"), lines(100, &format!("u{n}")))).collect();
    let with_extra = |files: &[(&str, &str)]| {
        let mut tree = text(files);
        tree.extend(extra.iter().map(|(name, text)| (name.clone(), Content::Text(text.clone()))));
        tree
    };
    type Case = (&'static str, Vec<(&'static str, String)>, Vec<(&'static str, String)>);
    let cases: Vec<Case> = vec![
        ("two_copies", vec![("x/f", a.clone()), ("y/f", a.clone())], vec![]),
        ("namesake", vec![("a", a.clone()), ("d/g", a.clone())], vec![]),
        ("deleted_or_unchanged", vec![("a", a.clone()), ("b", a.clone())], vec![("a", a.clone())]),
        ("deleted_or_namesake", vec![("a", a.clone()), ("z/g", a.clone())], vec![("z/g", a.clone())]),
        ("namesake_first", vec![("a/g", a.clone()), ("z", a.clone())], vec![("a/g", a.clone())]),
        ("modified_exact", vec![("a", a.clone()), ("b", a.clone())], vec![("b", kept(90, "m"))]),
        ("exact_against_close", vec![("a", a.clone()), ("b", kept(90, "m"))], vec![("a", a.clone())]),
        ("closer", vec![("a", kept(80, "p")), ("b", kept(90, "q"))], vec![]),
        ("tie", vec![("c", kept(90, "p")), ("a", kept(90, "q")), ("b", kept(90, "r"))], vec![]),
        ("deleted_tie", vec![("a", kept(90, "p")), ("b", kept(90, "q"))], vec![("a", kept(90, "p"))]),
        ("deleted_worse", vec![("a", kept(95, "p")), ("b", kept(70, "q"))], vec![("a", kept(95, "p"))]),
        (
            "modified_better",
            vec![("a", kept(70, "p")), ("b", kept(95, "q"))],
            vec![("a", kept(70, "p")), ("b", kept(3, "q"))],
        ),
        (
            "deleted_among_four",
            vec![("d", kept(60, "d")), ("u0", kept(90, "u0")), ("u1", kept(90, "u1")), ("u2", kept(90, "u2"))],
            vec![("u0", kept(90, "u0")), ("u1", kept(90, "u1")), ("u2", kept(90, "u2"))],
        ),
        (
            "deleted_pushed_out_first",
            vec![
                ("d", kept(60, "d")),
                ("u0", kept(90, "u0")),
                ("u1", kept(90, "u1")),
                ("u2", kept(90, "u2")),
                ("u3", kept(90, "u3")),
            ],
            vec![("u0", kept(90, "u0")), ("u1", kept(90, "u1")), ("u2", kept(90, "u2")), ("u3", kept(90, "u3"))],
        ),
        (
            "deleted_pushed_out_last",
            vec![
                ("z", kept(60, "d")),
                ("u0", kept(90, "u0")),
                ("u1", kept(90, "u1")),
                ("u2", kept(90, "u2")),
                ("u3", kept(90, "u3")),
            ],
            vec![("u0", kept(90, "u0")), ("u1", kept(90, "u1")), ("u2", kept(90, "u2")), ("u3", kept(90, "u3"))],
        ),
        (
            "replaced_places",
            vec![
                ("u0", kept(55, "u0")),
                ("u1", kept(60, "u1")),
                ("u2", kept(90, "u2")),
                ("u3", kept(65, "u3")),
                ("u4", kept(90, "u4")),
            ],
            vec![
                ("u0", kept(55, "u0")),
                ("u1", kept(60, "u1")),
                ("u2", kept(90, "u2")),
                ("u3", kept(65, "u3")),
                ("u4", kept(90, "u4")),
            ],
        ),
        ("no_step_by_name", vec![("d/g", kept(77, "p")), ("a", kept(95, "q"))], vec![]),
        ("empty", vec![("e", String::new())], vec![("e", String::new())]),
    ];
    for (name, before, after) in cases {
        let mut before: Vec<(&str, &str)> = before.iter().map(|(n, t)| (*n, t.as_str())).collect();
        let mut after: Vec<(&str, &str)> = after.iter().map(|(n, t)| (*n, t.as_str())).collect();
        let added = if name == "empty" { "" } else { a.as_str() };
        after.push(("g", added));
        before.sort();
        after.sort();
        let folder = pair(&sandbox, name, &before, &after);
        check_paths(&folder, &["g"]);
    }
    // more than a hundred files of one content: the first hundred are looked at
    for gone in [98, 99, 100, 101] {
        let names: Vec<String> = (0..120).map(|n| format!("c{n:03}")).collect();
        let mut before: Files = names.iter().map(|name| (name.clone(), Content::Text(a.clone()))).collect();
        before.insert("z/g".to_string(), Content::Text(a.clone()));
        let mut after = before.clone();
        after.remove(&format!("c{gone:03}"));
        after.insert("g".to_string(), Content::Text(a.clone()));
        let folder = line(&sandbox, &format!("many_{gone}"), &[before, after]);
        check_paths(&folder, &["g"]);
    }
    // the rename limit: unchanged files only when all together are few enough
    let close = kept(95, "w");
    let shapes = [
        ("deleted_beside_many", with_extra(&[("f", &a)]), with_extra(&[("g", &close)])),
        ("modified_beside_many", with_extra(&[("f", &a)]), with_extra(&[("f", &kept(3, "f")), ("g", &close)])),
        ("unchanged_among_many", with_extra(&[("f", &a)]), with_extra(&[("f", &a), ("g", &close)])),
        ("exact_among_many", with_extra(&[("f", &a)]), with_extra(&[("f", &a), ("g", &a)])),
    ];
    for (name, before, after) in shapes {
        for limit in ["-1", "0", "1", "5", "6", "30", "31", "32", "1000"] {
            let folder = line(&sandbox, &format!("{name}_{limit}"), &[before.clone(), after.clone()]);
            run(&folder, &["config", "diff.renameLimit", limit]);
            check_paths(&folder, &["g"]);
        }
    }
}

#[test]
fn links_modes_types_and_folders() {
    let sandbox = Sandbox::new("history_types");
    let a = lines(40, "a");
    let link = |target: &str| Content::Link(target.to_string());
    let with = |name: &str, content: Content| {
        let mut files = text(&[("k", "k\n")]);
        files.insert(name.to_string(), content);
        files
    };
    let folder = line(
        &sandbox,
        "types",
        &[
            with("f", Content::Text(a.clone())),
            with("f", Content::Executable(a.clone())),
            with("f", link("k")),
            with("f", link("kk")),
            with("f", Content::Text(a.clone())),
            text(&[("k", "k\n"), ("f/inside", "x\n")]),
            text(&[("k", "k\n"), ("f/inside", "y\n")]),
            with("f", Content::Text(a.clone())),
            text(&[("k", "k\n"), ("g", &a)]),
            text(&[("k", "k\n"), ("g", &a), ("l", "k")]),
            with("m", link("k")),
            with("n", link("k")),
        ],
    );
    check_paths(&folder, &["f", "f/inside", "f/", "g", "k", "l", "m", "n"]);
    // a folder that becomes a file, a file that becomes a folder, a file moved into a new folder
    let folder = line(
        &sandbox,
        "folders",
        &[
            text(&[("p/x", &a), ("p/y", "1\n")]),
            text(&[("p/x", &a), ("p/y", "2\n")]),
            text(&[("p", &a)]),
            text(&[("p/x", &(a.clone() + "x\n"))]),
            text(&[("q/x", &(a.clone() + "x\n")), ("p/z", "z\n")]),
        ],
    );
    check_paths(&folder, &["p", "p/", "p/x", "p/y", "q", "q/x", "p/z"]);
    // renames and copies inside a folder, with the settings of diff
    let before = text(&[("p/x", &a), ("p/y", &lines(10, "y")), ("q", "1\n")]);
    let after =
        text(&[("p/x2", &(a.clone() + "x\n")), ("p/y", &lines(10, "y")), ("p/z", &lines(10, "y")), ("q", "1\n")]);
    for (name, key, value) in [
        ("defaults", "diff.renames", "true"),
        ("apart", "diff.renames", "false"),
        ("limited", "diff.renameLimit", "1"),
        ("copies", "diff.renames", "copies"),
    ] {
        let folder = line(&sandbox, name, &[before.clone(), after.clone()]);
        run(&folder, &["config", key, value]);
        // (Git copies from a removed file too, so with `copies` the folder as a whole is refused; its files are not)
        if value == "copies" {
            check_paths(&folder, &["p/x2", "p/y", "p/z"]);
            assert!(refusal(&folder, &request("p")).contains("diff.renames"));
        } else {
            check_paths(&folder, &["p", "p/x2", "p/y", "p/z"]);
        }
    }
    // Why: a removed file that two new ones are like is renamed to one and copied to the other.
    let folder = line(
        &sandbox,
        "copied_from_removed",
        &[text(&[("p/x", &a)]), text(&[("p/x2", &(a.clone() + "x\n")), ("p/x3", &(a.clone() + "y\n"))])],
    );
    run(&folder, &["config", "diff.renames", "copies"]);
    let shown = run(&folder, &["log", "-1", "--name-status", "--format=", "HEAD", "--", "p"]);
    assert!(shown.lines().any(|line| line.starts_with('C')), "{shown}");
    assert!(refusal(&folder, &request("p")).contains("diff.renames"));
}

#[test]
fn submodule_pointers_and_what_hides_them() {
    let sandbox = Sandbox::new("history_submodules");
    let source = line(&sandbox, "source", &[text(&[("s", "1\n")]), text(&[("s", "2\n")])]);
    let ids = run(&source, &["rev-list", "--reverse", "HEAD"]);
    let ids: Vec<&str> = ids.lines().collect();
    let folder = line(&sandbox, "r", &[text(&[("o", "1\n")])]);
    for (number, id) in [ids[0], ids[1], ids[0]].iter().enumerate() {
        run(&folder, &["update-index", "--add", "--cacheinfo", &format!("160000,{id},mod")]);
        run(&folder, &["commit", "-qm", &format!("pointer {number}")]);
    }
    check_paths(&folder, &["mod", "o"]);
    std::fs::write(folder.join(".gitmodules"), "[submodule \"mod\"]\n\tpath = mod\n\turl = ../source\n").unwrap();
    for (key, value) in
        [("diff.ignoreSubmodules", "all"), ("submodule.mod.ignore", "all"), ("submodule.mod.ignore", "dirty")]
    {
        run(&folder, &["config", key, value]);
        check_paths(&folder, &["mod"]);
        run(&folder, &["config", "--unset", key]);
    }
}

/// Whether a file with CRLF is text decides how alike two files are, and its attributes say so. Without a working folder they
/// come from `info/attributes` and the files outside alone.
#[test]
fn renames_in_a_repository_without_a_working_folder() {
    let sandbox = Sandbox::new("history_bare");
    let crlf = |count: usize| (0..count).map(|line| format!("line {line}\r\n")).collect::<String>();
    // a quarter of the new file's lines end as before: alike as text, not as bytes
    let mixed = crlf(40).replacen("\r\n", "\n", 30);
    let folder = line(
        &sandbox,
        "work",
        &[
            text(&[("p/from", &crlf(40)), ("p/k", "k\n"), (".gitattributes", "* -diff\n")]),
            text(&[("p/to", &mixed), ("p/k", "k\n"), (".gitattributes", "* -diff\n")]),
            text(&[("p/to", &mixed), ("p/copy", &(mixed.clone() + "end\r\n")), (".gitattributes", "* -diff\n")]),
        ],
    );
    let bare = sandbox.path(&["bare.git"]);
    run(&folder, &["clone", "-q", "--bare", ".", bare.to_str().unwrap()]);
    std::fs::create_dir_all(bare.join("info")).unwrap();
    let mut found = Vec::new();
    for info in [None, Some("* -diff\n"), Some("p/from diff\n"), Some("* diff\n")] {
        if let Some(info) = info {
            std::fs::write(bare.join("info/attributes"), info).unwrap();
        }
        check_paths(&bare, &["p/to", "p/copy", "p/from", "p"]);
        let listed = run(&bare, &["log", "--follow", "--name-status", "--format=", "HEAD", "--", "p/to"]);
        found.push(listed.starts_with('R'));
    }
    assert_eq!(found[..2], [true, false]);
    std::fs::write(bare.join(".gitattributes"), "* -diff\n").unwrap();
    std::fs::remove_file(bare.join("info/attributes")).unwrap();
    check_paths(&bare, &["p/to", "p/copy", "p/from", "p"]);
}

/// A hidden submodule is no file at all where the origin of a new file is looked for: a folder that held nothing else is
/// none, and it is not counted against `diff.renameLimit`.
#[test]
fn a_hidden_submodule_is_not_in_the_way_of_a_rename() {
    let sandbox = Sandbox::new("history_hidden_submodule");
    let a = lines(40, "a");
    let folder = line(&sandbox, "r", &[text(&[("from", &a), ("k", "k\n"), ("l", "l\n"), ("m", "m\n")])]);
    let id = run(&folder, &["rev-parse", "HEAD"]);
    let pointer = |path: &str| {
        run(&folder, &["update-index", "--add", "--cacheinfo", &format!("160000,{},{path}", id.trim())]);
    };
    pointer("to/module");
    pointer("other");
    run(&folder, &["commit", "-qm", "two submodules"]);
    // a file takes the place of the folder that has only a submodule, and another one is a copy
    run(&folder, &["rm", "-q", "--cached", "to/module", "from"]);
    for (path, content) in [("to", a.clone() + "1\n"), ("copy", a.clone() + "2\n")] {
        let file = folder.join("content");
        std::fs::write(&file, content).unwrap();
        let blob = run(&folder, &["hash-object", "-w", "content"]);
        run(&folder, &["update-index", "--add", "--cacheinfo", &format!("100644,{},{path}", blob.trim())]);
    }
    run(&folder, &["commit", "-qm", "the submodule's folder is a file"]);
    let mut found = Vec::new();
    for ignore in ["none", "all"] {
        for limit in ["0", "1", "2", "3"] {
            run(&folder, &["config", "diff.ignoreSubmodules", ignore]);
            run(&folder, &["config", "diff.renameLimit", limit]);
            check_paths(&folder, &["to", "copy", "to/module", "other"]);
            let listed = run(&folder, &["log", "--follow", "--name-status", "--format=", "HEAD", "--", "to"]);
            found.push(listed.starts_with('R'));
        }
    }
    assert!(found.contains(&true) && found.contains(&false), "{found:?}");
}

#[test]
fn settings_that_change_the_list() {
    let sandbox = Sandbox::new("history_settings");
    let a = lines(40, "a");
    let folder = line(&sandbox, "r", &[text(&[("f", &a)]), text(&[("g", &(a.clone() + "x\n"))])]);
    for (key, value) in [
        ("log.showRoot", "true"),
        ("diff.renames", "false"),
        ("diff.renames", "copies"),
        ("log.follow", "true"),
        ("log.diffMerges", "first-parent"),
        ("log.decorate", "full"),
        ("log.abbrevCommit", "true"),
        ("log.date", "relative"),
        ("log.mailmap", "true"),
        ("core.ignorecase", "true"),
    ] {
        run(&folder, &["config", key, value]);
        check_paths(&folder, &["g", "F"]);
        run(&folder, &["config", "--unset", key]);
    }
    // without `log.showRoot` a followed history has no first commit, and a plain one lists no files for it
    run(&folder, &["config", "log.showRoot", "false"]);
    check_paths(&folder, &["g", "f"]);
}

/// Two commits of files with these names; the second changes each. The names are in the index only: the disk of macOS holds none
/// that is not text, and a history does not look at the disk.
fn commits_of_names(folder: &Path, names: &[&[u8]]) {
    for subject in ["names", "changes"] {
        for (number, name) in names.iter().enumerate() {
            let text = if subject == "names" { format!("{number}\n") } else { "changed\n".to_string() };
            let blob = common::run_input(folder, &text, &["hash-object", "-w", "--stdin"]);
            let mut entry = std::ffi::OsString::from(format!("100644,{},", blob.trim()));
            entry.push(os_path(name));
            let mut command = common::command();
            command.current_dir(folder).args(["update-index", "--add", "--cacheinfo"]).arg(entry);
            let output = command.output().unwrap();
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        }
        run(folder, &["commit", "-qm", subject]);
    }
}

#[test]
fn names_of_every_kind() {
    let sandbox = Sandbox::new("history_odd_names");
    let mut names = vec!["sp ace", "café", "-dash", "a[1]", "a1", "d.e/f g"];
    // (no name on Windows holds one of these signs, and Git takes the first one into no index there: "Invalid path")
    if !cfg!(windows) {
        names.extend(["q\"uote", "tab\there", ":colon", "star*"]);
    }
    let folder = checkout(&sandbox, "r", false);
    commits_of_names(&folder, &names.iter().map(|name| name.as_bytes()).collect::<Vec<_>>());
    check_paths(&folder, &names);
}

/// (Not on Windows, where Git takes no such name in an argument either.)
#[cfg(unix)]
#[test]
fn a_name_that_is_no_text() {
    let sandbox = Sandbox::new("history_bytes");
    let folder = checkout(&sandbox, "r", false);
    commits_of_names(&folder, &[b"bad\xff\xfe"]);
    let (git, location) = open(&folder);
    let ours = Ours { git: &git, location: &location };
    check(&folder, &ours, "HEAD", b"bad\xff\xfe", &[200]);
    assert_eq!(ours.all("HEAD", b"bad\xff\xfe", true, 200).len(), 2);
    assert!(ours.all("HEAD", b"bad\xff", true, 200).is_empty());
}

#[test]
fn tips_roots_and_a_shallow_clone() {
    let sandbox = Sandbox::new("history_tips");
    let a = lines(30, "a");
    let folder = line(
        &sandbox,
        "r",
        &[text(&[("f", &a)]), text(&[("g", &a)]), text(&[("g", &(a.clone() + "x\n"))]), text(&[("o", "1\n")])],
    );
    run(&folder, &["branch", "b", "HEAD~1"]);
    run(&folder, &["tag", "light", "HEAD~2"]);
    run(&folder, &["tag", "-a", "-m", "x", "heavy", "HEAD~2"]);
    let (git, location) = open(&folder);
    let ours = Ours { git: &git, location: &location };
    for tip in ["main", "b", "light", "heavy", "HEAD~3", "HEAD"] {
        for path in ["f", "g"] {
            check(&folder, &ours, tip, path.as_bytes(), &[1, 200]);
        }
    }
    run(&folder, &["checkout", "-q", "--detach", "HEAD~1"]);
    check(&folder, &ours, "HEAD", b"g", &[200]);
    run(&folder, &["checkout", "-q", "main"]);
    for depth in [1, 2, 3] {
        let clone = sandbox.path(&[&format!("shallow{depth}")]);
        let url = format!("file://{}", folder.to_str().unwrap().replace('\\', "/"));
        run(&sandbox.root, &["clone", "-q", &format!("--depth={depth}"), &url, clone.to_str().unwrap()]);
        check_paths(&clone, &["g", "f", "o"]);
    }
    let bare = sandbox.path(&["bare.git"]);
    run(&sandbox.root, &["clone", "-q", "--bare", folder.to_str().unwrap(), bare.to_str().unwrap()]);
    check_paths(&bare, &["g", "f"]);
    let linked = sandbox.path(&["linked"]);
    run(&folder, &["worktree", "add", "-q", linked.to_str().unwrap(), "b"]);
    check_paths(&linked, &["g", "f"]);
}

/// What each listed commit did to the file, against what it was renamed or copied from, is what `git log --follow -p` prints.
fn check_patches(folder: &Path, path: &str) {
    let printed = run(folder, &["log", "--follow", "-p", "--format=%x01%H", "HEAD", "--", path]);
    let gits: Vec<(&str, &str)> =
        printed.split('\u{1}').skip(1).map(|one| one.split_once('\n').expect("an ID")).collect();
    let (git, location) = open(folder);
    let page = git.file_history(&location, &request(path), &Cancel::new()).unwrap();
    assert_eq!(page.entries.len(), gits.len(), "{path}");
    for (entry, (id, patch)) in page.entries.iter().zip(gits) {
        assert_eq!(entry.commit.id, id);
        let [file] = &entry.files[..] else { panic!("{path}: {:?}", entry.files) };
        let asked = DiffRequest {
            directory: folder.to_path_buf(),
            path: file.path.clone(),
            old_path: file.old_path.clone(),
            kind: DiffKind::Commit,
            commit: Some(entry.commit.id.clone()),
            parent: entry.commit.parents.first().cloned(),
            ignore_whitespace: false,
            full_context: false,
        };
        let mut ours = Vec::new();
        let made = git.export_patch(&location, &asked, &mut ours, None);
        assert!(made.is_ok(), "{path}, {}: {}", entry.commit.subject, made.unwrap_err());
        assert_eq!(String::from_utf8_lossy(&ours), patch.strip_prefix('\n').unwrap_or(patch), "{path} in {id}");
    }
}

#[test]
fn what_a_commit_did_to_the_file_is_compared_as_git_compares_it() {
    let sandbox = Sandbox::new("history_patches");
    let a = lines(40, "a");
    let more = |add: &str| a.clone() + add;
    let folder = line(
        &sandbox,
        "copies",
        &[
            text(&[("a", &a), ("b", "\0binary")]),
            text(&[("a", &a), ("same", &a), ("b", "\0binary"), ("b2", "\0binary")]),
            text(&[("a", &a), ("same", &a), ("alike", &more("1\n"))]),
            // (copied from a file that the same commit changes)
            text(&[("a", "other\n"), ("same", "new\n"), ("alike", &more("1\n")), ("both", &more("1\n2\n"))]),
            text(&[("a", "other\n"), ("alike", &more("1\n")), ("moved here", &more("1\n2\n3\n"))]),
        ],
    );
    for path in ["a", "b", "b2", "same", "alike", "both", "moved here"] {
        check_patches(&folder, path);
    }
    // a file that moves into a folder of its old name, and out of one of its new name
    let folder = line(
        &sandbox,
        "folders",
        &[text(&[("p", &a), ("k", "k\n")]), text(&[("p/x", &more("1\n"))]), text(&[("p", &more("1\n2\n"))])],
    );
    for path in ["p", "p/x"] {
        check_patches(&folder, path);
    }
    // a copy with the executable bit, a copied link
    let mut second = text(&[("run", &a)]);
    second.insert("l".to_string(), Content::Link("run".to_string()));
    let mut third = second.clone();
    third.insert("run2".to_string(), Content::Executable(more("1\n")));
    third.insert("l2".to_string(), Content::Link("run".to_string()));
    let folder = line(&sandbox, "modes", &[second, third]);
    for path in ["run2", "l2"] {
        check_patches(&folder, path);
    }
}

// ---- generated histories ----

const PATHS: [&str; 9] = ["a", "b", "c.txt", "d/e", "d/f", "g/h/i", "g/j", "a.d/x", "k"];

/// A tree changed at random: edits, renames with more or less change, copies, deletions, new files, links.
fn change(random: &mut Random, tree: &mut Files, serial: &mut u64) {
    for _ in 0..=random.below(3) {
        let names: Vec<String> = tree.keys().cloned().collect();
        let path = PATHS[random.below(PATHS.len() as u64) as usize].to_string();
        let free = |tree: &Files, path: &str| {
            !tree.keys().any(|name| name == path || name.starts_with(&format!("{path}/")))
                && !path.match_indices('/').any(|(at, _)| tree.contains_key(&path[..at]))
        };
        let pick =
            |random: &mut Random| (!names.is_empty()).then(|| names[random.below(names.len() as u64) as usize].clone());
        *serial += 1;
        let edited = |random: &mut Random, content: &Content, serial: u64| {
            let (Content::Text(text) | Content::Executable(text) | Content::Link(text)) = content;
            let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
            // most edits are small, some leave little of the file
            let count = if random.below(4) == 0 { random.below(lines.len() as u64 + 1) } else { random.below(3) };
            for number in 0..count {
                let line = format!("e{serial} {number}");
                match random.below(3) {
                    0 if !lines.is_empty() => {
                        let at = random.below(lines.len() as u64) as usize;
                        lines[at] = line;
                    }
                    1 if !lines.is_empty() => {
                        lines.remove(random.below(lines.len() as u64) as usize);
                    }
                    _ => lines.insert(random.below(lines.len() as u64 + 1) as usize, line),
                }
            }
            Content::Text(lines.iter().map(|line| format!("{line}\n")).collect())
        };
        match random.below(12) {
            0..=3 => {
                if let Some(name) = pick(random) {
                    let content = edited(random, &tree[&name], *serial);
                    tree.insert(name, content);
                }
            }
            4 | 5 => {
                if let Some(name) = pick(random) {
                    let content = tree.remove(&name).unwrap();
                    let content = if random.below(2) == 0 { content } else { edited(random, &content, *serial) };
                    if free(tree, &path) {
                        tree.insert(path, content);
                    }
                }
            }
            6 => {
                if let Some(name) = pick(random)
                    && free(tree, &path)
                {
                    let content = tree[&name].clone();
                    let content = if random.below(2) == 0 { content } else { edited(random, &content, *serial) };
                    tree.insert(path, content);
                }
            }
            7 => {
                if let Some(name) = pick(random) {
                    tree.remove(&name);
                }
            }
            8 | 9 => {
                if free(tree, &path) {
                    // a few families of files, so that new ones can be like old ones
                    let family = random.below(3);
                    let own = random.below(10);
                    let text: String =
                        (0..12).map(|n| format!("{} {n}\n", if n < own { *serial } else { family })).collect();
                    tree.insert(path, Content::Text(text));
                }
            }
            10 => {
                if let Some(name) = pick(random) {
                    let content = match &tree[&name] {
                        Content::Text(text) => Content::Executable(text.clone()),
                        Content::Executable(text) => Content::Text(text.clone()),
                        Content::Link(_) => Content::Text(format!("was a link {serial}\n")),
                    };
                    tree.insert(name, content);
                }
            }
            _ => {
                if free(tree, &path) {
                    tree.insert(path, Content::Link(format!("to {}", random.below(3))));
                }
            }
        }
    }
}

fn generated(sandbox: &Sandbox, seed: u64, commits: usize, sha256: bool) -> PathBuf {
    let mut random = Random(seed * 2_654_435_761 + 1);
    let mut import = Import::new(sandbox, &format!("g{seed}"), sha256);
    let mut trees: Vec<Files> = Vec::new();
    let mut serial = 0;
    let skewed = seed.is_multiple_of(3);
    for number in 0..commits {
        let mark = number + 1;
        let mut parents = Vec::new();
        if number > 0 {
            parents.push(mark - 1 - random.below((number as u64).min(5)) as usize);
            if random.below(4) == 0 {
                let other = mark - 1 - random.below((number as u64).min(12)) as usize;
                if !parents.contains(&other) {
                    parents.push(other);
                }
            }
        }
        let mut tree = parents.first().map_or_else(Files::new, |first| trees[first - 1].clone());
        if let Some(&other) = parents.get(1) {
            // a merge takes some of what the second parent has
            for (name, content) in trees[other - 1].clone() {
                if random.below(3) == 0 && !tree.keys().any(|have| have.starts_with(&format!("{name}/"))) {
                    let clash = name.match_indices('/').any(|(at, _)| tree.contains_key(&name[..at]));
                    if !clash {
                        tree.insert(name, content);
                    }
                }
            }
            for name in tree.keys().cloned().collect::<Vec<_>>() {
                if !trees[other - 1].contains_key(&name) && random.below(6) == 0 {
                    tree.remove(&name);
                }
            }
            if random.below(3) == 0 {
                change(&mut random, &mut tree, &mut serial);
            }
        } else {
            change(&mut random, &mut tree, &mut serial);
        }
        let mut date = 1_000_000_000 + number as i64 * 60;
        if skewed && random.below(8) == 0 {
            date += random.below(1200) as i64 - 600;
        } else if seed.is_multiple_of(7) {
            date = 1_000_000_000;
        }
        let made = import.commit(&parents, &tree, Some(date), &format!("commit {number}"));
        assert_eq!(made, mark);
        trees.push(tree);
    }
    import.done(commits)
}

#[test]
fn generated_histories_are_listed_as_git_lists_them() {
    let sandbox = Sandbox::new("history_generated");
    let rounds: u64 = std::env::var("SGD_GEN_ROUNDS").ok().and_then(|rounds| rounds.parse().ok()).unwrap_or(40);
    let (mut listed, mut renamed, mut copied) = (0, 0, 0);
    for seed in 1..=rounds {
        let folder = generated(&sandbox, seed, 90, seed % 11 == 4);
        if seed % 5 == 2 {
            run(&folder, &["commit-graph", "write", "--reachable"]);
        }
        let (git, location) = open(&folder);
        let ours = Ours { git: &git, location: &location };
        let tip = run(&folder, &["rev-parse", "HEAD"]).trim().to_string();
        let sizes: &[usize] = if seed % 4 == 0 { &[2, 200] } else { &[200] };
        for path in PATHS.iter().chain(&["d", "g", "g/h", "a.d"]) {
            check(&folder, &ours, &tip, path.as_bytes(), sizes);
            for (_, files) in gits(&folder, &tip, path.as_bytes(), true) {
                listed += 1;
                renamed += files.iter().filter(|file| file.code == 'R').count();
                copied += files.iter().filter(|file| file.code == 'C').count();
            }
        }
    }
    println!("{listed} entries, {renamed} renames, {copied} copies followed");
    assert!(rounds < 20 || (renamed > 20 && copied > 20), "{listed} {renamed} {copied}");
}

// ---- pages, places, refusals, cancel, damage, nothing written ----

#[test]
fn pages_and_places() {
    let sandbox = Sandbox::new("history_pages");
    let mut trees = Vec::new();
    let a = lines(40, "a");
    for number in 0..450 {
        let name = if number < 200 { "f" } else { "g" };
        trees.push(text(&[(name, &format!("{a}{number}\n")), ("o", &format!("{}\n", number / 100))]));
    }
    let folder = line(&sandbox, "r", &trees);
    let (git, location) = open(&folder);
    let ours = Ours { git: &git, location: &location };
    let whole = gits(&folder, "HEAD", b"g", true);
    assert_eq!(whole.len(), 450);
    assert_eq!(ours.all("HEAD", b"g", true, 200), whole);
    let slice = |number: usize| whole.iter().skip(number * 200).take(200).cloned().collect::<Listing>();
    let of = |entries: Vec<FileHistoryEntry>| -> Listing {
        entries.into_iter().map(|entry| (entry.commit, entry.files)).collect()
    };
    // a page by its number, from the place the one before gave, and again from that place
    let (first, second_at) = ours.page("HEAD", b"g", true, FileHistoryFrom::Page(0), 200);
    let second_at = second_at.unwrap();
    let (second, third_at) = ours.page("HEAD", b"g", true, FileHistoryFrom::Place(second_at.clone()), 200);
    let (third, end) = ours.page("HEAD", b"g", true, FileHistoryFrom::Place(third_at.clone().unwrap()), 200);
    assert!(end.is_none());
    for (number, entries) in [(0, first), (1, second), (2, third)] {
        assert_eq!(of(entries), slice(number), "page {number}");
        let (by_number, _) = ours.page("HEAD", b"g", true, FileHistoryFrom::Page(number), 200);
        assert_eq!(of(by_number), slice(number), "page {number}");
    }
    for _ in 0..2 {
        let (again, _) = ours.page("HEAD", b"g", true, FileHistoryFrom::Place(second_at.clone()), 200);
        assert_eq!(of(again), slice(1));
    }
    let (beyond, next) = ours.page("HEAD", b"g", true, FileHistoryFrom::Page(9), 200);
    assert!(beyond.is_empty() && next.is_none());
    // another question, or other settings, walk anew to the number of the place
    let (other, _) = ours.page("HEAD", b"o", true, FileHistoryFrom::Place(second_at.clone()), 2);
    assert_eq!(other.len(), 2);
    run(&folder, &["config", "log.showRoot", "false"]);
    let (changed, _) = ours.page("HEAD", b"g", true, FileHistoryFrom::Place(third_at.unwrap()), 200);
    assert_eq!(changed.len(), 49);
}

#[test]
fn the_search_looks_among_the_commits_of_the_file() {
    let sandbox = Sandbox::new("history_search");
    let folder = generated(&sandbox, 42, 90, false);
    let (git, location) = open(&folder);
    let tip = run(&folder, &["rev-parse", "HEAD"]).trim().to_string();
    let found = |path: &str, search: &str, size: usize| {
        let mut ids = Vec::new();
        let mut from = FileHistoryFrom::Page(0);
        loop {
            let request = FileHistoryRequest {
                tip: tip.clone(),
                path: path.as_bytes().to_vec(),
                follow: true,
                search: search.to_string(),
                from,
                page_size: size,
            };
            let page = git.file_history(&location, &request, &Cancel::new()).unwrap();
            ids.extend(page.entries.into_iter().map(|entry| entry.commit.id));
            let Some(place) = page.next else { return ids };
            from = FileHistoryFrom::Place(place);
        }
    };
    let mut narrowed = 0;
    for path in PATHS {
        let whole = found(path, "", 200);
        let one = whole.get(whole.len() / 2).map(|id| id[..10].to_string());
        for search in ["1", "commit 3", "nothing at all"].into_iter().chain(one.as_deref()) {
            let matching = git.history_search_page(&location, &tip, search, 0, 200).unwrap();
            let matching: Vec<String> = matching.items.into_iter().map(|commit| commit.id).collect();
            let expected: Vec<String> = whole.iter().filter(|id| matching.contains(id)).cloned().collect();
            for size in [1, 200] {
                assert_eq!(found(path, search, size), expected, "{path}: {search}");
            }
            narrowed += usize::from(!expected.is_empty() && expected.len() < whole.len());
        }
    }
    assert!(narrowed > 3, "{narrowed}");
}

#[test]
fn a_commit_graph_changes_nothing() {
    let sandbox = Sandbox::new("history_graph");
    for seed in 100..112 {
        let folder = generated(&sandbox, seed, 60, seed == 101);
        let (git, location) = open(&folder);
        let ours = Ours { git: &git, location: &location };
        let tip = run(&folder, &["rev-parse", "HEAD"]).trim().to_string();
        for (number, path) in ["a", "d/e", "g"].iter().enumerate() {
            // no graph, a whole one, one that lacks the newest commits, one with changed paths
            if number == 0 {
                run(&folder, &["commit-graph", "write", "--reachable"]);
            } else if number == 1 {
                run(&folder, &["commit-graph", "write", "--reachable", "--changed-paths"]);
            } else {
                run(&folder, &["commit", "-q", "--allow-empty", "-m", "after the graph"]);
            }
            let tip = if number == 2 { "HEAD" } else { tip.as_str() };
            check(&folder, &ours, tip, path.as_bytes(), &[200]);
        }
    }
}

fn request(path: &str) -> FileHistoryRequest {
    FileHistoryRequest {
        tip: "HEAD".to_string(),
        path: path.as_bytes().to_vec(),
        follow: true,
        search: String::new(),
        from: FileHistoryFrom::Page(0),
        page_size: 200,
    }
}

fn refusal(folder: &Path, request: &FileHistoryRequest) -> String {
    let (git, location) = open(folder);
    git.file_history(&location, request, &Cancel::new()).unwrap_err().to_string()
}

#[test]
fn what_is_not_answered_is_refused_by_name() {
    let sandbox = Sandbox::new("history_refused");
    let a = lines(40, "a");
    let trees = [text(&[("f", &a), ("p/x", "1\n")]), text(&[("f", &(a.clone() + "x\n")), ("p/x", "1\n")])];
    let replaced = line(&sandbox, "replaced", &trees);
    run(&replaced, &["replace", "HEAD~1", "HEAD"]);
    assert!(refusal(&replaced, &request("f")).contains("a replaced or grafted commit"));
    let grafted = line(&sandbox, "grafted", &trees);
    let head = run(&grafted, &["rev-parse", "HEAD"]).trim().to_string();
    std::fs::create_dir_all(grafted.join(".git/info")).unwrap();
    std::fs::write(grafted.join(".git/info/grafts"), format!("{head}\n")).unwrap();
    assert!(refusal(&grafted, &request("f")).contains("a replaced or grafted commit"));
    let folder = line(&sandbox, "copies", &[text(&[("p/x", &a)]), text(&[("p/x", &(a.clone() + "x\n")), ("p/y", &a)])]);
    run(&folder, &["config", "diff.renames", "copies"]);
    assert!(refusal(&folder, &request("p")).contains("diff.renames"));
    let folder = line(&sandbox, "ordered", &[text(&[("p/x", "1\n"), ("p/y", "1\n")])]);
    run(&folder, &["config", "diff.orderFile", "order"]);
    assert!(refusal(&folder, &request("p")).contains("diff.orderFile"));
    assert_eq!(
        open(&folder).0.file_history(&open(&folder).1, &request("p/x"), &Cancel::new()).unwrap().entries.len(),
        1
    );
    for path in ["", "/", "/f", "a//b", "./f", "a/../b", "..", "a\0b"] {
        let said = refusal(&folder, &request(path));
        assert!(said.contains("path inside the repository"), "{path:?}: {said}");
    }
    let unborn = checkout(&sandbox, "unborn", false);
    assert!(refusal(&unborn, &request("f")).contains("not a commit"));
}

#[test]
fn a_cancelled_read_ends_and_says_so() {
    let sandbox = Sandbox::new("history_cancel");
    let folder = line(&sandbox, "r", &[text(&[("f", "1\n")])]);
    let (git, location) = open(&folder);
    let cancel = Cancel::new();
    cancel.cancel();
    assert!(is_cancelled(&git.file_history(&location, &request("f"), &cancel).unwrap_err()));
}

#[test]
fn a_missing_or_spoiled_object_is_named() {
    let sandbox = Sandbox::new("history_damage");
    let a = lines(40, "a");
    let trees = [text(&[("d/f", &a)]), text(&[("d/f", &(a.clone() + "x\n"))]), text(&[("d/g", &(a.clone() + "y\n"))])];
    for (name, object, missing) in [
        ("commit_gone", "HEAD~1", true),
        ("commit_spoiled", "HEAD~1", false),
        ("tree_gone", "HEAD~1:d", true),
        ("tree_spoiled", "HEAD~1^{tree}", false),
        ("blob_gone", "HEAD~1:d/f", true),
    ] {
        let folder = line(&sandbox, name, &trees);
        let id = run(&folder, &["rev-parse", object]).trim().to_string();
        damage(&sandbox, &folder, &id, missing);
        let said = refusal(&folder, &request("d/g"));
        assert!(said.contains(&id), "{name}: {said}");
    }
}

/// The object `name` gets the bytes of the object `other`, so that its content is not that of its name. Gives its ID.
fn misname(sandbox: &Sandbox, folder: &Path, name: &str, other: &str) -> String {
    let [id, from] = [name, other].map(|name| run(folder, &["rev-parse", name]).trim().to_string());
    // (every object becomes a file of its own, and the one of `id` is taken away)
    damage(sandbox, folder, &id, true);
    let file = |id: &str| folder.join(".git/objects").join(&id[..2]).join(&id[2..]);
    std::fs::copy(file(&from), file(&id)).unwrap();
    id
}

#[test]
fn an_object_whose_content_is_not_that_of_its_name_is_shown_as_git_shows_it() {
    let sandbox = Sandbox::new("history_misnamed");
    let a = lines(40, "a");
    let more = |add: &str| a.clone() + add;
    let trees = [
        text(&[("d/f", &a), ("o", "1\n")]),
        text(&[("d/f", &more("x\n")), ("o", "1\n")]),
        text(&[("d/f", &more("x\n")), ("o", "2\n")]),
        text(&[("d/f", &more("x\ny\n")), ("o", "2\n")]),
    ];
    // Git looks at no name when it lists: a folder of a commit before, and its root, with the content of an older one
    for (case, name, other) in [("folder", "HEAD~1:d", "HEAD~3:d"), ("root", "HEAD~1^{tree}", "HEAD~3^{tree}")] {
        let folder = line(&sandbox, case, &trees);
        misname(&sandbox, &folder, name, other);
        check_paths(&folder, &["d/f"]);
    }
    // a commit that is walked past, with the content of another one of the same parent and folders
    let folder = line(&sandbox, "passed", &trees);
    let other = run(&folder, &["commit-tree", "-p", "HEAD~2", "-m", "other", "HEAD~1^{tree}"]);
    misname(&sandbox, &folder, "HEAD~1", other.trim());
    check_paths(&folder, &["d/f"]);
    // one that is listed: Git shows what is there, and the app reads what it shows with the look
    let folder = line(&sandbox, "listed", &trees);
    let other = run(&folder, &["commit-tree", "-p", "HEAD~3", "-m", "other", "HEAD~2^{tree}"]);
    let id = misname(&sandbox, &folder, "HEAD~2", other.trim());
    assert_eq!(gits(&folder, "HEAD", b"d/f", true).len(), 3);
    let said = refusal(&folder, &request("d/f"));
    assert!(said.contains(&id), "{said}");
    // a blob that a rename with changes is told by
    let folder = line(
        &sandbox,
        "content",
        &[text(&[("d/f", &a)]), text(&[("d/f", &more("x\n"))]), text(&[("d/g", &more("x\ny\n"))])],
    );
    misname(&sandbox, &folder, "HEAD~1:d/f", "HEAD~2:d/f");
    assert_eq!(gits(&folder, "HEAD", b"d/g", true).len(), 3);
    check_paths(&folder, &["d/g"]);
}

/// Every file of a folder with its size and time.
fn listing(folder: &Path) -> BTreeMap<PathBuf, (u64, std::time::SystemTime)> {
    let mut files = BTreeMap::new();
    let mut open = vec![folder.to_path_buf()];
    while let Some(directory) = open.pop() {
        for entry in std::fs::read_dir(directory).unwrap().flatten() {
            let file = std::fs::symlink_metadata(entry.path()).unwrap();
            if file.is_dir() {
                open.push(entry.path());
            }
            files.insert(entry.path(), (if file.is_dir() { 0 } else { file.len() }, file.modified().unwrap()));
        }
    }
    files
}

#[test]
fn nothing_is_written() {
    let sandbox = Sandbox::new("history_written");
    let folder = generated(&sandbox, 7, 60, false);
    run(&folder, &["commit-graph", "write", "--reachable"]);
    std::fs::write(folder.join(".gitattributes"), "* text=auto\n").unwrap();
    let before = listing(&folder);
    let (git, location) = open(&folder);
    let ours = Ours { git: &git, location: &location };
    for path in PATHS {
        ours.all("HEAD", path.as_bytes(), true, 2);
        ours.all("HEAD", path.as_bytes(), false, 200);
    }
    assert_eq!(listing(&folder), before);
}

#[test]
fn sha256_names_work() {
    let sandbox = Sandbox::new("history_sha256");
    for seed in [200, 201, 202] {
        let folder = generated(&sandbox, seed, 50, true);
        check_paths(&folder, &["a", "d/e", "g"]);
    }
}

/// Git shows the newest entry of such a history as a deletion; where that commit's own diff, renames paired, moved the
/// file on, the entry says where. `git show -M --name-status` of the commit has the same line.
#[test]
fn a_deletion_that_is_a_rename_says_where_the_file_went() {
    let sandbox = Sandbox::new("file_history_renamed_to");
    let folder = sandbox.init("repo");
    sandbox.write(&folder, "old.txt", &lines(30, "old"));
    sandbox.write(&folder, "gone.txt", &lines(30, "gone"));
    sandbox.commit(&folder, "Add two files");
    sandbox.write(&folder, "old.txt", &lines(31, "old"));
    sandbox.commit(&folder, "Grow one");
    run(&folder, &["mv", "old.txt", "new.txt"]);
    run(&folder, &["rm", "-q", "gone.txt"]);
    let moved = sandbox.commit(&folder, "Move one and remove the other");
    sandbox.write(&folder, "other.txt", "other\n");
    let tip = sandbox.commit(&folder, "Elsewhere");
    let shown = run(&folder, &["show", "-M", "--name-status", "--format=", &moved]);
    assert!(shown.lines().any(|line| line.starts_with('R') && line.ends_with("old.txt\tnew.txt")), "{shown}");
    for renames in ["true", "false"] {
        run(&folder, &["config", "diff.renames", renames]);
        let (git, location) = open(&folder);
        let ours = Ours { git: &git, location: &location };
        let (entries, _) = ours.page(&tip, b"old.txt", true, FileHistoryFrom::Page(0), 200);
        assert_eq!(entries[0].commit.id, moved);
        assert_eq!(entries[0].files, [CommitFile { path: "old.txt".into(), old_path: None, code: 'D' }]);
        assert_eq!(entries[0].renamed_to.as_deref(), Some("new.txt"), "diff.renames={renames}");
        assert!(entries[1..].iter().all(|entry| entry.renamed_to.is_none()));
        // Only the newest entry is asked about; a page that does not begin the history says nothing.
        let (entries, _) = ours.page(&tip, b"old.txt", true, FileHistoryFrom::Page(1), 1);
        assert!(entries.iter().all(|entry| entry.renamed_to.is_none()));
        // A file that is simply removed went nowhere, and the new name's history does not say it of itself.
        let (entries, _) = ours.page(&tip, b"gone.txt", true, FileHistoryFrom::Page(0), 200);
        assert_eq!(entries[0].files[0].code, 'D');
        assert!(entries[0].renamed_to.is_none());
        let (entries, _) = ours.page(&tip, b"new.txt", true, FileHistoryFrom::Page(0), 200);
        assert!(entries.iter().all(|entry| entry.renamed_to.is_none()));
    }
}
