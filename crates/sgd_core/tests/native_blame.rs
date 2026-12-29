//! Twins of blame (`Git::blame`) with `git blame --porcelain --no-textconv`: for every line the commit, the line and the
//! file name there, the commit and file before, and what is said of the commit; the groups; and the refusals and errors.

mod common;

use common::{Sandbox, run, run_with};
use sgd_core::{
    Blame, BlameAt, BlameBehindIgnored, BlameCheckoutNotShown, BlameEvent, BlameIgnored, BlameRequest, Cancel, Git,
};
use std::path::{Path, PathBuf};

fn native() -> Git {
    common::git_executable();
    common::native(Vec::new())
}

#[derive(Debug, Clone, Default)]
struct Asked {
    revision: Option<String>,
    white_space: bool,
    lines: Option<(u32, u32)>,
}

fn at(revision: &str) -> Asked {
    Asked { revision: Some(revision.to_string()), ..Asked::default() }
}

fn checkout() -> Asked {
    Asked::default()
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Line {
    commit: String,
    original: u32,
    path: String,
    previous: Option<(String, String)>,
    boundary: bool,
    author: String,
    email: String,
    time: i64,
    zone: String,
    summary: String,
    text: Vec<u8>,
}

/// (first line, lines, commit, first line there)
type Group = (u32, u32, String, u32);

/// What Git answers: each line and the groups, or the last line it says on failing.
fn commit_id(folder: &Path, revision: &str) -> String {
    run(folder, &["rev-parse", "--verify", &format!("{revision}^{{commit}}")]).trim().into()
}

fn git_blame(folder: &Path, path: &str, asked: &Asked) -> Result<(Vec<Line>, Vec<Group>), String> {
    let mut args = vec!["-c".to_string(), "core.quotePath=false".into(), "blame".into(), "--porcelain".into()];
    args.push("--no-textconv".into());
    if asked.white_space {
        args.push("-w".into());
    }
    if let Some((first, last)) = asked.lines {
        args.push("-L".into());
        args.push(format!("{first},{last}"));
    }
    // (by its full id, as the engine is asked: Git names it in its errors as it was given)
    args.extend(asked.revision.as_deref().map(|revision| commit_id(folder, revision)));
    args.push("--".into());
    args.push(path.to_string());
    let output = common::command().current_dir(folder).args(&args).output().expect("start git");
    if !output.status.success() {
        let said = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(said.lines().last().unwrap_or_default().to_string());
    }
    let mut lines = Vec::new();
    let mut groups = Vec::new();
    let mut commits: std::collections::HashMap<String, Line> = Default::default();
    let mut rest = output.stdout.split(|byte| *byte == b'\n').peekable();
    while let Some(header) = rest.next() {
        if header.is_empty() && rest.peek().is_none() {
            break;
        }
        let header = String::from_utf8_lossy(header).into_owned();
        let words: Vec<&str> = header.split(' ').collect();
        let id = words[0].to_string();
        let original: u32 = words[1].parse().expect("a line number");
        if let Some(count) = words.get(3) {
            groups.push((words[2].parse().unwrap(), count.parse().unwrap(), id.clone(), original));
        }
        let commit = commits.entry(id.clone()).or_insert_with(|| Line {
            commit: id.clone(),
            original: 0,
            path: String::new(),
            previous: None,
            boundary: false,
            author: String::new(),
            email: String::new(),
            time: 0,
            zone: String::new(),
            summary: String::new(),
            text: Vec::new(),
        });
        let mut before = None;
        let text = loop {
            let line = rest.next().expect("the content of the line");
            if let Some(text) = line.strip_prefix(b"\t") {
                break text.to_vec();
            }
            let line = String::from_utf8_lossy(line).into_owned();
            let (key, value) = line.split_once(' ').unwrap_or((&line, ""));
            match key {
                "author" => commit.author = value.to_string(),
                "author-mail" => {
                    commit.email =
                        value.strip_prefix('<').and_then(|value| value.strip_suffix('>')).unwrap_or(value).to_string();
                }
                "author-time" => commit.time = value.parse().unwrap(),
                // (Git's word where a commit has no whole date)
                "author-tz" => commit.zone = if value == "(unknown)" { "+0000" } else { value }.to_string(),
                "summary" => commit.summary = value.to_string(),
                "boundary" => commit.boundary = true,
                "previous" => {
                    let (id, path) = value.split_once(' ').unwrap();
                    before = Some((id.to_string(), path.to_string()));
                }
                // (a commit's next name: what was before it is said again, or there was nothing)
                "filename" => {
                    commit.path = value.to_string();
                    commit.previous = before.take();
                }
                _ => {}
            }
        };
        let mut line = commit.clone();
        line.original = original;
        line.text = text;
        if id.bytes().all(|byte| byte == b'0') {
            line.time = 0;
            line.zone.clear();
        }
        lines.push(line);
    }
    Ok((lines, groups))
}

fn zone(minutes: i32) -> String {
    format!("{}{:02}{:02}", if minutes < 0 { '-' } else { '+' }, minutes.abs() / 60, minutes.abs() % 60)
}

/// The engine's answer in the same terms.
fn lines_of(blame: &Blame, first_asked: u32) -> (Vec<Line>, Vec<Group>) {
    let text: Vec<&[u8]> = blame
        .text
        .split_inclusive(|byte| *byte == b'\n')
        .map(|line| line.strip_suffix(b"\n").unwrap_or(line))
        .collect();
    let mut lines = Vec::new();
    let mut groups = Vec::new();
    let mut next = first_asked;
    for group in &blame.groups {
        assert_eq!(group.first_line, next, "the groups are in order and leave nothing out");
        next += group.lines;
        let commit = &blame.commits[group.commit];
        groups.push((group.first_line, group.lines, commit.id.clone(), group.original_line));
        for offset in 0..group.lines {
            lines.push(Line {
                commit: commit.id.clone(),
                original: group.original_line + offset,
                path: group.path.clone(),
                previous: group.previous.as_ref().map(|previous| (previous.commit.clone(), previous.path.clone())),
                boundary: commit.boundary,
                author: commit.author.clone(),
                email: commit.email.clone(),
                time: if commit.uncommitted { 0 } else { commit.time },
                zone: if commit.uncommitted { String::new() } else { zone(commit.offset_minutes) },
                summary: commit.summary.clone(),
                text: text[(group.first_line - 1 + offset) as usize].to_vec(),
            });
        }
    }
    (lines, groups)
}

fn request(folder: &Path, path: &str, asked: &Asked, ignored: BlameIgnored) -> BlameRequest {
    let at = match &asked.revision {
        Some(revision) => BlameAt::Commit(commit_id(folder, revision)),
        None => BlameAt::Checkout,
    };
    BlameRequest { path: path.to_string(), at, ignore_whitespace: asked.white_space, lines: asked.lines, ignored }
}

fn ours_with(folder: &Path, path: &str, asked: &Asked, ignored: BlameIgnored) -> anyhow::Result<Blame> {
    let git = native();
    let location = git.open(folder).expect("a repository");
    let request = request(folder, path, asked, ignored);
    let mut heard: Vec<sgd_core::BlameGroup> = Vec::new();
    let mut texts = 0;
    let mut commits = Vec::new();
    let mut of = None;
    let answer = git.blame(
        &location,
        &request,
        &mut |event| match event {
            BlameEvent::Text(_) => {
                texts += 1;
                heard.clear();
                commits.clear();
                of = None;
            }
            BlameEvent::Of(commit) => of = Some(commit.clone()),
            BlameEvent::Commit(commit) => commits.push(commit.clone()),
            BlameEvent::Group(group) => {
                assert!(group.commit < commits.len(), "a commit is told before its lines");
                heard.push(group.clone());
            }
        },
        &Cancel::new(),
    )?;
    assert_eq!(texts, 1);
    // what was told on the way is the answer, but for neighbours that joined
    assert_eq!(commits, answer.commits);
    assert_eq!(of, answer.of);
    assert_eq!(answer.of.is_some(), matches!(request.at, BlameAt::Commit(_)) || location.worktree_path.is_none());
    let spread = |groups: &[sgd_core::BlameGroup]| {
        let mut lines: Vec<(u32, usize, String, u32)> = groups
            .iter()
            .flat_map(|g| (0..g.lines).map(|i| (g.first_line + i, g.commit, g.path.clone(), g.original_line + i)))
            .collect();
        lines.sort();
        lines
    };
    assert_eq!(spread(&heard), spread(&answer.groups));
    Ok(answer)
}

fn ours(folder: &Path, path: &str, asked: &Asked) -> anyhow::Result<Blame> {
    ours_with(folder, path, asked, BlameIgnored::AsGit)
}

/// Git's answer and the engine's are the same, line by line and group by group; or both fail with the same words.
fn same(folder: &Path, path: &str, asked: &Asked) -> Vec<Line> {
    let what = format!("{} {path} {asked:?}", folder.display());
    let git = git_blame(folder, path, asked);
    let engine = ours(folder, path, asked);
    match (git, engine) {
        (Ok((lines, groups)), Ok(blame)) => {
            let first = asked.lines.map_or(1, |(first, last)| first.min(last));
            let (our_lines, our_groups) = lines_of(&blame, first);
            for (at, (git, ours)) in lines.iter().zip(&our_lines).enumerate() {
                assert_eq!(ours, git, "line {} of {what}", at + 1);
            }
            assert_eq!(our_lines.len(), lines.len(), "{what}");
            assert_eq!(our_groups, groups, "{what}");
            lines
        }
        (Err(said), Err(error)) => {
            assert_eq!(format!("{error:#}").lines().last().unwrap_or_default(), said, "{what}");
            Vec::new()
        }
        (git, engine) => panic!("{what}: Git answers {git:?}, the engine {engine:?}"),
    }
}

/// A repository under a sandbox, with commits made by named people at dates that grow.
struct Repo {
    sandbox: Sandbox,
    folder: PathBuf,
    clock: std::cell::Cell<u64>,
}

impl Repo {
    fn new(name: &str) -> Repo {
        let sandbox = Sandbox::new(name);
        let folder = sandbox.init("repo");
        Repo { sandbox, folder, clock: std::cell::Cell::new(1_700_000_000) }
    }

    fn git(&self, args: &[&str]) -> String {
        run(&self.folder, args)
    }

    fn write(&self, path: &str, content: &str) {
        self.sandbox.write(&self.folder, path, content);
    }

    fn bytes(&self, path: &str, content: &[u8]) {
        self.sandbox.write_bytes(&self.folder, path, content);
    }

    fn date(&self) -> String {
        self.clock.set(self.clock.get() + 100);
        format!("@{} +0130", self.clock.get())
    }

    fn commit_as(&self, name: &str, email: &str, message: &str) -> String {
        let date = self.date();
        let environment = [
            ("GIT_AUTHOR_NAME", name),
            ("GIT_AUTHOR_EMAIL", email),
            ("GIT_AUTHOR_DATE", date.as_str()),
            ("GIT_COMMITTER_DATE", date.as_str()),
        ];
        self.git(&["add", "-A"]);
        run_with(&environment, &self.folder, &["commit", "-q", "--allow-empty", "-m", message]);
        self.git(&["rev-parse", "HEAD"]).trim().to_string()
    }

    fn commit(&self, message: &str) -> String {
        self.commit_as("Ann", "ann@example.com", message)
    }

    /// Writes the file and commits it.
    fn step(&self, path: &str, content: &str, message: &str) -> String {
        self.write(path, content);
        self.commit(message)
    }

    /// Merges `branch` without committing, whatever Git says.
    fn merge_open(&self, branch: &str) {
        let output = common::command()
            .current_dir(&self.folder)
            .args(["merge", "--no-ff", "--no-commit", branch])
            .output()
            .expect("start git");
        drop(output);
    }

    fn same(&self, path: &str, asked: &Asked) -> Vec<Line> {
        same(&self.folder, path, asked)
    }

    /// The same for `HEAD` and for the working folder.
    fn both(&self, path: &str) -> Vec<Line> {
        self.same(path, &at("HEAD"));
        self.same(path, &checkout())
    }
}

/// `count` numbered lines.
fn numbered(prefix: &str, count: usize) -> String {
    (1..=count).map(|at| format!("{prefix} {at}\n")).collect()
}

#[test]
fn a_file_and_its_authors() {
    let repo = Repo::new("blame-authors");
    repo.step("still.txt", "one\ntwo\n", "first");
    repo.step("f.txt", "a\nb\nc\nd\ne\n", "the file");
    repo.write("f.txt", "a\nB\nc\nd\ne\n");
    repo.commit_as("Bob Smith", "bob@example.com", "capital b\n\nand a body");
    repo.write("f.txt", "a\nB\nc\nx\ny\nd\ne\nf");
    repo.commit_as("Zo\u{eb}", "zoe@example.com", "more, and no line end");
    repo.both("still.txt");
    let lines = repo.both("f.txt");
    assert_eq!(lines.len(), 8);
    // only the line end added
    repo.step("f.txt", "a\nB\nc\nx\ny\nd\ne\nf\n", "line end");
    repo.both("f.txt");
    // lines taken out, and put back
    repo.step("f.txt", "a\nc\nf\n", "less");
    repo.step("f.txt", "a\nB\nc\nx\ny\nd\ne\nf\n", "again");
    repo.both("f.txt");
    repo.step("e.txt", "", "empty");
    repo.both("e.txt");
    repo.step("e.txt", "\n", "one blank line");
    repo.both("e.txt");
    // an older commit
    repo.same("f.txt", &at("HEAD~3"));
}

#[test]
fn the_summary_is_the_first_line_that_is_not_blank() {
    let repo = Repo::new("blame-summary");
    repo.write("f.txt", "1\n");
    repo.git(&["add", "-A"]);
    repo.git(&["commit", "-q", "--cleanup=verbatim", "-m", "\n \t\n  subject with spaces  \nsecond line\n"]);
    repo.write("f.txt", "1\n2\n");
    repo.git(&["add", "-A"]);
    repo.git(&["commit", "-q", "--allow-empty-message", "-m", ""]);
    repo.write("f.txt", "1\n2\n3\n");
    repo.git(&["add", "-A"]);
    repo.git(&["-c", "i18n.commitEncoding=ISO-8859-1", "commit", "-q", "-m", "caf\u{e9}"]);
    repo.both("f.txt");
}

#[test]
fn merges_hand_each_line_to_the_side_it_came_from() {
    let repo = Repo::new("blame-merges");
    repo.step("f.txt", &numbered("line", 20), "base");
    repo.git(&["branch", "side"]);
    repo.step("f.txt", &numbered("line", 20).replace("line 2\n", "main 2\n"), "main");
    repo.git(&["checkout", "-q", "side"]);
    repo.step("f.txt", &numbered("line", 20).replace("line 18\n", "side 18\n"), "side");
    repo.git(&["checkout", "-q", "main"]);
    repo.merge_open("side");
    let merged = numbered("line", 20).replace("line 2\n", "main 2\n").replace("line 18\n", "side 18\n");
    // the merge's own change
    repo.write("f.txt", &merged.replace("line 10\n", "merge 10\n"));
    repo.both("f.txt");
    repo.commit("merged");
    repo.both("f.txt");

    // both sides add the same, and the result is one side's file
    repo.git(&["branch", "twin"]);
    repo.step("g.txt", "g\nsame\n", "main adds");
    repo.git(&["checkout", "-q", "twin"]);
    repo.step("g.txt", "g\nsame\n", "twin adds");
    repo.git(&["checkout", "-q", "main"]);
    repo.merge_open("twin");
    repo.commit("merged twin");
    repo.both("g.txt");

    // three parents
    for branch in ["o1", "o2"] {
        repo.git(&["checkout", "-q", "-b", branch, "main"]);
        repo.step(&format!("{branch}.txt"), "x\n", branch);
    }
    repo.git(&["checkout", "-q", "main"]);
    repo.step("h.txt", "h\n", "h");
    repo.git(&["merge", "-q", "--no-ff", "-m", "octopus", "o1", "o2"]);
    repo.both("o2.txt");
    repo.both("f.txt");
}

#[test]
fn renames_are_followed_as_git_follows_them() {
    let repo = Repo::new("blame-renames");
    repo.step("a.txt", &numbered("line", 10), "a");
    repo.git(&["mv", "a.txt", "b.txt"]);
    repo.commit("renamed");
    repo.both("b.txt");
    repo.write("dir/c.txt", &numbered("line", 10).replace("line 3\n", "three\n"));
    std::fs::remove_file(repo.folder.join("b.txt")).unwrap();
    repo.commit("renamed again and changed");
    repo.both("dir/c.txt");
    // (renames off changes nothing for blame)
    repo.git(&["config", "diff.renames", "false"]);
    repo.git(&["config", "diff.renameLimit", "1"]);
    repo.both("dir/c.txt");

    // six lines of ten alike are followed, five are not
    for (name, kept) in [("six", 6), ("five", 5)] {
        repo.step(&format!("{name}.txt"), &numbered(name, 10), name);
        std::fs::remove_file(repo.folder.join(format!("{name}.txt"))).unwrap();
        let mut content = numbered(name, kept);
        content.push_str(&numbered("other words here", 10 - kept));
        repo.step(&format!("{name}-new.txt"), &content, "renamed much");
        repo.both(&format!("{name}-new.txt"));
    }

    // two deleted files and two new ones: each is looked for by itself
    repo.step("s.txt", &numbered("shared", 10), "s");
    std::fs::remove_file(repo.folder.join("s.txt")).unwrap();
    repo.write("t1.txt", &numbered("shared", 10).replace("shared 1\n", "x\n"));
    repo.write("t2.txt", &numbered("shared", 10));
    repo.commit("one file, two new");
    repo.both("t1.txt");
    repo.both("t2.txt");

    // an equal name in another folder wins over a better score
    repo.write("one/name.txt", &numbered("n", 20));
    repo.write("one/other.txt", &numbered("n", 20).replace("n 1\n", "o\n").replace("n 2\n", "p\n"));
    repo.commit("two");
    std::fs::remove_file(repo.folder.join("one/name.txt")).unwrap();
    std::fs::remove_file(repo.folder.join("one/other.txt")).unwrap();
    let mut content = numbered("n", 20);
    content = content.replace("n 1\n", "o\n").replace("n 2\n", "p\n").replace("n 3\n", "q\n");
    repo.step("two/name.txt", &content, "moved");
    repo.both("two/name.txt");

    // a moved file whose old name is used again is new
    repo.step("old.txt", &numbered("old", 10), "old");
    repo.git(&["mv", "old.txt", "moved.txt"]);
    repo.write("old.txt", "something else\n");
    repo.commit("moved and reused");
    repo.both("moved.txt");

    // deleted and made again; copied; made executable
    repo.step("back.txt", "1\n2\n", "there");
    std::fs::remove_file(repo.folder.join("back.txt")).unwrap();
    repo.commit("gone");
    repo.step("back.txt", "1\n2\n", "back");
    repo.both("back.txt");
    repo.step("copy.txt", &numbered("old", 10), "a copy");
    repo.both("copy.txt");
    repo.git(&["update-index", "--chmod=+x", "copy.txt"]);
    repo.git(&["commit", "-q", "-m", "executable"]);
    repo.same("copy.txt", &at("HEAD"));

    // a folder where the file was, and the file out of it
    repo.step("p", &numbered("p", 8), "p is a file");
    std::fs::remove_file(repo.folder.join("p")).unwrap();
    repo.step("p/x", &numbered("p", 8), "p is a folder");
    repo.both("p/x");
    std::fs::remove_dir_all(repo.folder.join("p")).unwrap();
    repo.step("p", &numbered("p", 8), "p is a file again");
    repo.both("p");
}

#[test]
fn renames_in_merges_and_dates_out_of_order() {
    let repo = Repo::new("blame-rename-merge");
    repo.step("a.txt", &numbered("line", 10), "base");
    repo.git(&["branch", "side"]);
    repo.git(&["mv", "a.txt", "b.txt"]);
    repo.commit("main renames");
    repo.git(&["checkout", "-q", "side"]);
    repo.step("a.txt", &numbered("line", 10).replace("line 9\n", "side 9\n"), "side edits");
    repo.git(&["checkout", "-q", "main"]);
    repo.merge_open("side");
    repo.both("b.txt");
    repo.commit("merged");
    repo.both("b.txt");
    // the side's name wins the other way round
    repo.git(&["checkout", "-q", "side"]);
    repo.git(&["merge", "-q", "--no-ff", "-m", "back", "main"]);
    repo.both("b.txt");

    // older dates on top
    repo.git(&["checkout", "-q", "main"]);
    repo.clock.set(1_000_000_000);
    repo.step("b.txt", &numbered("line", 12), "long ago");
    repo.git(&["checkout", "-q", "-b", "late", "HEAD~1"]);
    repo.clock.set(1_900_000_000);
    repo.step("b.txt", &format!("top\n{}", numbered("line", 10)), "far ahead");
    repo.git(&["checkout", "-q", "main"]);
    repo.clock.set(500_000_000);
    repo.merge_open("late");
    repo.commit("and merged");
    repo.both("b.txt");
}

#[test]
fn what_is_not_committed() {
    let repo = Repo::new("blame-uncommitted");
    repo.same("f.txt", &checkout());
    repo.write("f.txt", "1\n");
    repo.same("f.txt", &checkout());
    repo.step("f.txt", "1\n2\n3\n", "base");
    repo.write("f.txt", "1\nedited\n3\n");
    repo.same("f.txt", &checkout());
    repo.git(&["add", "-A"]);
    repo.write("f.txt", "1\nedited\n3\nmore\n");
    repo.same("f.txt", &checkout());
    // new in the index, and only meant to be added
    repo.write("new.txt", "n\n");
    repo.git(&["add", "new.txt"]);
    repo.same("new.txt", &checkout());
    repo.write("later.txt", "l\n");
    repo.git(&["add", "-N", "later.txt"]);
    repo.same("later.txt", &checkout());
    repo.write("loose.txt", "u\n");
    repo.same("loose.txt", &checkout());
    repo.same("nowhere.txt", &checkout());
    // taken out of the index, still there
    repo.commit("all");
    repo.git(&["rm", "-q", "--cached", "new.txt"]);
    repo.same("new.txt", &checkout());
    // staged rename, and the old name written again
    repo.git(&["mv", "f.txt", "g.txt"]);
    repo.same("g.txt", &checkout());
    repo.write("f.txt", "other\n");
    repo.same("g.txt", &checkout());
    repo.git(&["reset", "-q", "--hard"]);
    // gone from the folder, a folder in its place
    std::fs::remove_file(repo.folder.join("f.txt")).unwrap();
    repo.same("f.txt", &checkout());
    std::fs::create_dir(repo.folder.join("f.txt")).unwrap();
    repo.same("f.txt", &checkout());
    std::fs::remove_dir(repo.folder.join("f.txt")).unwrap();
    repo.git(&["checkout", "-q", "f.txt"]);
    repo.git(&["checkout", "-q", "--detach"]);
    repo.same("f.txt", &checkout());
    repo.same("nothing", &at("HEAD"));
    repo.write("d/e.txt", "1\n");
    repo.commit("a folder");
    repo.same("d", &at("HEAD"));
    repo.same("d", &checkout());
}

#[test]
fn a_merge_in_progress_and_conflicts() {
    let repo = Repo::new("blame-conflict");
    repo.step("f.txt", "1\n2\n3\n4\n5\n", "base");
    repo.git(&["branch", "side"]);
    repo.step("f.txt", "1\nmain\n3\n4\n5\n", "main");
    repo.git(&["checkout", "-q", "side"]);
    repo.write("f.txt", "1\nside\n3\n4\nfive\n");
    repo.write("only.txt", "theirs\n");
    repo.commit_as("Bob", "bob@example.com", "side");
    repo.git(&["checkout", "-q", "main"]);
    repo.merge_open("side");
    repo.same("f.txt", &checkout());
    repo.same("only.txt", &checkout());
    repo.write("f.txt", "1\nmain\nside\n3\n4\nfive\n");
    repo.same("f.txt", &checkout());
    repo.git(&["add", "-A"]);
    repo.same("f.txt", &checkout());
    repo.git(&["merge", "--abort"]);
    // a cherry-pick's other side is no parent
    let output = common::command().current_dir(&repo.folder).args(["cherry-pick", "side"]).output().unwrap();
    assert!(!output.status.success());
    repo.same("f.txt", &checkout());
}

#[test]
fn line_ends_and_ident_are_no_change() {
    let repo = Repo::new("blame-line-ends");
    repo.step("f.txt", "1\n2\n3\n", "base");
    repo.git(&["config", "core.autocrlf", "true"]);
    repo.git(&["config", "core.safecrlf", "true"]);
    repo.bytes("f.txt", b"1\r\n2\r\nthree\r\n");
    repo.same("f.txt", &checkout());
    repo.bytes("f.txt", b"1\r\n2\n3\r\n4");
    repo.same("f.txt", &checkout());
    repo.git(&["config", "core.autocrlf", "input"]);
    repo.same("f.txt", &checkout());
    repo.git(&["config", "core.autocrlf", "false"]);
    repo.same("f.txt", &checkout());
    repo.write(".gitattributes", "f.txt eol=crlf\n*.c ident\n");
    repo.same("f.txt", &checkout());
    // stored with CRLF already: it stays so
    repo.git(&["config", "core.autocrlf", "true"]);
    repo.write(".gitattributes", "*.c ident\n");
    repo.bytes("crlf.txt", b"a\r\nb\r\n");
    repo.git(&["-c", "core.autocrlf=false", "-c", "core.safecrlf=false", "add", "crlf.txt"]);
    repo.git(&["commit", "-q", "-m", "with CR"]);
    repo.same("crlf.txt", &checkout());
    // (with it Git refuses to add the mixed f.txt)
    repo.git(&["config", "core.safecrlf", "false"]);
    repo.write("a.c", "/* $Id$ */\nint x;\n");
    repo.commit("c");
    repo.write("a.c", "/* $Id: 0123456789012345678901234567890123456789 $ */\nint x;\n");
    repo.same("a.c", &checkout());
}

#[test]
fn a_filter_is_not_run_and_lfs_reads_as_a_pointer() {
    let repo = Repo::new("blame-filter");
    repo.write(".gitattributes", "*.f filter=shout\n*.e working-tree-encoding=UTF-16LE\n*.bin filter=lfs\n");
    repo.write("a.f", "x\n");
    repo.commit("base");
    repo.git(&["config", "filter.shout.clean", "tr a-z A-Z"]);
    let error = ours(&repo.folder, "a.f", &checkout()).unwrap_err();
    assert!(error.downcast_ref::<BlameCheckoutNotShown>().is_some(), "{error:#}");
    assert_eq!(format!("{error}"), "What is not committed can't be shown: this file goes through a filter.");
    // the commit is answered
    repo.same("a.f", &at("HEAD"));
    repo.bytes("u.e", b"a\0\n\0");
    repo.git(&["add", "u.e"]);
    repo.git(&["commit", "-q", "-m", "wide"]);
    let error = ours(&repo.folder, "u.e", &checkout()).unwrap_err();
    assert!(error.downcast_ref::<BlameCheckoutNotShown>().is_some(), "{error:#}");
    repo.same("u.e", &at("HEAD"));
    // Git LFS: the pointer is stored, as the comparison shows it
    repo.git(&["config", "filter.lfs.required", "false"]);
    repo.git(&["config", "filter.lfs.clean", "git-lfs clean -- %f"]);
    repo.write("p.bin", "version https://git-lfs.github.com/spec/v1\noid sha256:");
    let pointer = format!(
        "version https://git-lfs.github.com/spec/v1\noid sha256:{}\nsize 6\n",
        "5891b5b522d5df086d0ff0b110fbd9d21bb4fc7163af34d08286a2e846f6be03"
    );
    repo.write("p.bin", &pointer);
    repo.git(&["-c", "filter.lfs.clean=cat", "add", "p.bin"]);
    repo.git(&["commit", "-q", "-m", "pointer"]);
    repo.write("p.bin", "hello\n");
    let blame = ours(&repo.folder, "p.bin", &checkout()).unwrap();
    assert_eq!(String::from_utf8_lossy(&blame.text), pointer);
    assert!(blame.commits.iter().all(|commit| !commit.uncommitted), "{blame:?}");
}

#[test]
fn white_space_ranges_and_settings() {
    let repo = Repo::new("blame-options");
    repo.step("f.c", "int a;\nint b;\nif (x) {\ny();\n}\n", "base");
    repo.step("f.c", "int a ;\n\tint b;\r\n\nif(x){\n\ty();\n}\n", "reformatted");
    for white_space in [false, true] {
        repo.same("f.c", &Asked { white_space, ..at("HEAD") });
        repo.same("f.c", &Asked { white_space, ..checkout() });
    }
    for lines in [(1, 1), (2, 4), (4, 2), (3, 100), (6, 6), (7, 7), (7, 100), (0, 3), (3, 0)] {
        repo.same("f.c", &Asked { lines: Some(lines), ..at("HEAD") });
    }
    repo.step("e", "", "empty");
    repo.same("e", &Asked { lines: Some((1, 1)), ..at("HEAD") });
    // the root is the boundary unless the setting says otherwise
    repo.git(&["config", "blame.showRoot", "true"]);
    repo.same("f.c", &at("HEAD"));
    for (name, value) in [
        ("blame.showRoot", "maybe"),
        ("blame.blankBoundary", "maybe"),
        ("blame.markIgnoredLines", "maybe"),
        ("blame.markUnblamableLines", "maybe"),
        ("diff.indentHeuristic", "maybe"),
        ("diff.algorithm", "bogus"),
    ] {
        repo.git(&["config", name, value]);
        assert!(git_blame(&repo.folder, "f.c", &at("HEAD")).is_err(), "{name}");
        let error = ours(&repo.folder, "f.c", &at("HEAD")).unwrap_err();
        assert!(format!("{error:#}").to_ascii_lowercase().contains(&name.to_ascii_lowercase()), "{error:#}");
        repo.git(&["config", "--unset", name]);
    }
    repo.git(&["config", "blame.blankBoundary", "true"]);
    repo.git(&["config", "blame.showEmail", "true"]);
    repo.same("f.c", &at("HEAD"));
}

struct Random(u64);

impl Random {
    fn next(&mut self, below: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % below as u64) as usize
    }

    fn line(&mut self) -> String {
        const WORDS: [&str; 10] =
            ["a", "b", "", "}", "{", "  a", "\ta", "return;", "", "a long line that says nearly the same as others"];
        WORDS[self.next(WORDS.len())].to_string()
    }

    /// Some lines put in, taken out, changed, or a block copied.
    fn edit(&mut self, lines: &mut Vec<String>) {
        for _ in 0..1 + self.next(3) {
            let at = self.next(lines.len() + 1);
            match self.next(4) {
                0 => {
                    for _ in 0..1 + self.next(4) {
                        let line = self.line();
                        lines.insert(at, line);
                    }
                }
                1 => drop(lines.drain(at..(at + 1 + self.next(3)).min(lines.len()))),
                2 if !lines.is_empty() => {
                    let from = self.next(lines.len());
                    let block: Vec<String> = lines[from..(from + 2 + self.next(5)).min(lines.len())].to_vec();
                    lines.splice(at..at, block);
                }
                _ => {
                    if at < lines.len() {
                        lines[at] = self.line();
                    }
                }
            }
        }
    }
}

fn text(lines: &[String], end: bool) -> String {
    let mut text = lines.join("\n");
    if end && !lines.is_empty() {
        text.push('\n');
    }
    text
}

/// Histories of many small edits with branches, merges and renames; the same file asked for with each algorithm.
#[test]
fn generated_histories_are_answered_as_git_answers_them() {
    let seeds: u64 = std::env::var("SGD_BLAME_SEEDS").ok().and_then(|value| value.parse().ok()).unwrap_or(10);
    for seed in 0..seeds {
        let repo = Repo::new(&format!("blame-random-{seed}"));
        let mut random = Random(0x9e37_79b9_97f4_a7c1 ^ (seed + 1).wrapping_mul(0x2545_f491_4f6c_dd1d));
        let mut lines: Vec<String> = (0..if seed % 3 == 0 { 300 } else { 12 }).map(|_| random.line()).collect();
        let mut name = "f0".to_string();
        repo.step(&name, &text(&lines, true), "start");
        for step in 0..14 {
            random.edit(&mut lines);
            match random.next(6) {
                // a branch of its own edits, merged with a mix of both
                0 => {
                    repo.git(&["checkout", "-q", "-b", &format!("b{step}")]);
                    let mut theirs = lines.clone();
                    random.edit(&mut theirs);
                    repo.step(&name, &text(&theirs, true), "theirs");
                    repo.git(&["checkout", "-q", "main"]);
                    let mut ours = lines.clone();
                    random.edit(&mut ours);
                    repo.step(&name, &text(&ours, true), "ours");
                    repo.merge_open(&format!("b{step}"));
                    let cut = random.next(ours.len() + 1);
                    let mut mixed = ours[..cut].to_vec();
                    mixed.extend_from_slice(&theirs[random.next(theirs.len() + 1)..]);
                    lines = mixed;
                    repo.step(&name, &text(&lines, random.next(5) > 0), "merged");
                }
                1 => {
                    let new = format!("f{}", step + 1);
                    repo.git(&["mv", &name, &new]);
                    name = new;
                    repo.step(&name, &text(&lines, true), "renamed");
                }
                _ => {
                    repo.step(&name, &text(&lines, random.next(8) > 0), "edit");
                }
            }
        }
        for (algorithm, heuristic, white_space) in [
            ("myers", true, false),
            ("myers", false, false),
            ("minimal", true, false),
            ("patience", true, false),
            ("histogram", true, false),
            ("histogram", false, true),
            ("myers", true, true),
        ] {
            repo.git(&["config", "diff.algorithm", algorithm]);
            repo.git(&["config", "diff.indentHeuristic", if heuristic { "true" } else { "false" }]);
            repo.same(&name, &Asked { white_space, ..at("HEAD") });
        }
        random.edit(&mut lines);
        repo.write(&name, &text(&lines, true));
        repo.same(&name, &checkout());
    }
}

#[test]
fn the_mailmap_maps_as_git_maps_it() {
    let repo = Repo::new("blame-mailmap");
    let people = [
        ("Ann", "ann@example.com"),
        ("ann", "ANN@example.com"),
        ("Bob", "bob@example.com"),
        ("Cid", "cid@example.com"),
        ("Dee", "dee@example.com"),
        ("Eve", "eve@example.com"),
        ("Zo\u{eb}", "zoe@example.com"),
        ("Fay", ""),
    ];
    let mut content = String::new();
    for (name, email) in people {
        content.push_str(&format!("{name} <{email}>\n"));
        repo.write("f.txt", &content);
        repo.commit_as(name, email, name);
    }
    content.push_str("not committed\n");
    repo.write("f.txt", &content);
    let maps = [
        "Anne <ann@example.com>\n",
        "<bob@new.example> <BOB@example.com>\nRobert <bob@example.com>\n",
        "Cid Two <cid@two.example> Cid <cid@example.com>\n<cid@three.example> <cid@example.com>\n",
        "Cid One <one@example> CID <cid@example.com>\n<two@example> cid <cid@example.com>\n",
        "  # not a comment <eve@example.com>\n# Dee <dee@example.com>\n",
        "Dee  Dee   <dee@example.com> trailing words\r\n",
        "New <>\n<> <ann@example.com>\nUnclosed <eve@example.com\n",
        "<nothing@example> <>\n",
        "ZOE <zo@example> ZO\u{cb} <zoe@example.com>\n",
        "Spaced < spaced@example> < ann@example.com>\nUncommitted <u@example> <not.committed.yet>\n",
        "\u{feff}Bom <cid@example.com>\n",
        "A B <dee@example.com>\n<x@example> <dee@example.com>\nC <dee@example.com>",
        "<first@example> <ann@example.com>\nSecond <ann@example.com>\n<b@example> <bob@example.com>\nBee <c@example> <bob@example.com>\n",
        "N1 <n1@example> Cid <cid@example.com>\nN2 <n2@example> Cid <cid@example.com>\nPlain <cid@example.com>\n",
        "N1 <n1@example> Dee <dee@example.com>\n<n3@example> Dee <dee@example.com>\nN4 <n4@example> <dee@example.com>\n",
    ];
    for map in maps {
        repo.write(".mailmap", map);
        repo.same("f.txt", &checkout());
    }
    // the three places, the later over the earlier
    repo.write(".mailmap", "Folder <ann@example.com>\nFolder <bob@example.com>\nFolder <cid@example.com>\n");
    repo.git(&["add", ".mailmap"]);
    repo.git(&["commit", "-q", "-m", "map"]);
    repo.write("blob", "Blob <bob@example.com>\nBlob <cid@example.com>\n");
    let id = repo.git(&["hash-object", "-w", "blob"]).trim().to_string();
    repo.git(&["config", "mailmap.blob", &id]);
    repo.write("file-map", "File <cid@example.com>\n");
    repo.git(&["config", "mailmap.file", "file-map"]);
    repo.same("f.txt", &checkout());
    repo.same("f.txt", &at("HEAD~2"));
    repo.git(&["config", "mailmap.blob", "nowhere"]);
    repo.git(&["config", "mailmap.file", "nowhere"]);
    std::fs::remove_file(repo.folder.join(".mailmap")).unwrap();
    repo.same("f.txt", &checkout());
}

/// Commits that no `git commit` writes: lines that are there twice or in another order, people without an address, dates
/// that are none, a zero byte in the message.
#[test]
fn commits_of_other_programs_are_read_as_git_reads_them() {
    let repo = Repo::new("blame-odd-commits");
    let first = repo.step("f.txt", "0\n", "zero");
    let (author, committer) = ("author A <a@b> 1600000000 +0130", "committer C <c@d> 1600000001 +0000");
    let written: Vec<(String, &[u8])> = vec![
        (format!("{author}\n{committer}\nparent {first}"), b"a parent too late"),
        (format!("{author}\nauthor B <b@b> 1 +0000\n{committer}"), b"two authors"),
        (format!("{author}\n{committer}\ncommitter D <d@d> 1 +0000"), b"two committers"),
        (format!("{author}\n{committer}\nencoding ISO-8859-1\nencoding UTF-8"), b"caf\xe9"),
        (format!("{author}\n{committer}"), b"cut\0here\nbody"),
        (format!("author A <a@b>\n{committer}"), b"no date"),
        (format!("author A <a@b> x +0000\n{committer}"), b"a word for a date"),
        (format!("author A <a@b> -5 +0000\n{committer}"), b"before 1970"),
        (format!("author A <a@b> 1600000000\n{committer}"), b"no zone"),
        (format!("author A <a@b> 1600000000 0100\n{committer}"), b"a zone without its sign"),
        (format!("author A a@b 1600000000 +0000\n{committer}"), b"no address"),
        (format!("author A <a@b 1600000000 +0000\n{committer}"), b"half an address"),
        (format!("author <a@b> 1600000000 +0000\n{committer}"), b"no name"),
        (committer.to_string(), b"no author"),
        (author.to_string(), b"no committer"),
    ];
    let mut content = "0\n".to_string();
    let mut parent = first;
    for (number, (people, message)) in written.iter().enumerate() {
        content.push_str(&format!("{}\n", number + 1));
        repo.write("f.txt", &content);
        repo.git(&["add", "f.txt"]);
        let tree = repo.git(&["write-tree"]);
        let mut raw = format!("tree {}\nparent {parent}\n{people}\n\n", tree.trim()).into_bytes();
        raw.extend_from_slice(message);
        let file = repo.sandbox.path(&["commit"]);
        std::fs::write(&file, raw).unwrap();
        parent = repo.git(&["hash-object", "-t", "commit", "-w", "--literally", file.to_str().unwrap()]).trim().into();
        let lines = repo.same("f.txt", &at(&parent));
        assert_eq!(lines.last().unwrap().commit, parent, "{people}");
    }
}

/// A mailmap is in UTF-8: a name that a commit has in another character set is converted before it is looked up.
#[test]
fn a_mailmap_finds_names_of_other_character_sets() {
    let repo = Repo::new("blame-mailmap-charset");
    repo.write("f.txt", "1\n");
    repo.git(&["add", "f.txt"]);
    let tree = repo.git(&["write-tree"]);
    let commit = |encoding: &str, name: &[u8]| {
        let mut raw = format!("tree {}\nauthor ", tree.trim()).into_bytes();
        raw.extend_from_slice(name);
        raw.extend_from_slice(b" <z@example.com> 1600000000 +0000\ncommitter C <c@d> 1600000000 +0000\n");
        raw.extend_from_slice(format!("encoding {encoding}\n\n").as_bytes());
        raw.extend_from_slice(name);
        let file = repo.sandbox.path(&["commit"]);
        std::fs::write(&file, raw).unwrap();
        repo.git(&["hash-object", "-t", "commit", "-w", file.to_str().unwrap()]).trim().to_string()
    };
    repo.write(".mailmap", "Zoe One <one@example.com> Zo\u{eb} <z@example.com>\n");
    for encoding in ["ISO-8859-1", "windows-1252"] {
        let lines = repo.same("f.txt", &at(&commit(encoding, b"Zo\xeb")));
        assert_eq!((lines[0].author.as_str(), lines[0].email.as_str()), ("Zoe One", "one@example.com"));
        assert_eq!(lines[0].summary, "Zo\u{eb}");
    }
    // one that is not converted says so, as in History
    let blame = ours(&repo.folder, "f.txt", &at(&commit("KOI8-R", b"\xe9\xd7\xc1\xce"))).unwrap();
    assert_eq!(blame.commits[0].author, "\u{fffd}\u{fffd}\u{fffd}\u{fffd}");
    let said = &blame.commits[0].summary;
    assert!(
        said.ends_with("[message in KOI8-R, which this version cannot convert: shown with replacement characters]")
    );
}

#[test]
fn listed_commits_are_refused_only_where_git_would_guess() {
    let repo = Repo::new("blame-ignored");
    let base = repo.step("f.txt", "int a=1;\nint b=2;\n", "base");
    let format = repo.step("f.txt", "int a = 1;\nint b=2;\n", "format");
    let add = repo.step("g.txt", "new file\n", "adds a file");
    let list = |ids: &[&str]| repo.write("ignore", &ids.iter().map(|id| format!("{id}\n")).collect::<String>());
    list(&[&base, &add, "# a comment", "0000000000000000000000000000000000000001"]);
    repo.git(&["config", "blame.ignoreRevsFile", "ignore"]);
    // a commit that began the file, one that is nowhere, one that only added another file: nothing to guess
    repo.same("f.txt", &at("HEAD"));
    repo.same("g.txt", &at("HEAD"));
    list(&[&format]);
    let error = ours(&repo.folder, "f.txt", &at("HEAD")).unwrap_err();
    let behind = error.downcast_ref::<BlameBehindIgnored>().expect("its own kind");
    assert_eq!(behind.file, "ignore");
    // without the list, as `--ignore-revs-file ''`
    let shown = ours_with(&repo.folder, "f.txt", &at("HEAD"), BlameIgnored::Shown).unwrap();
    assert_eq!(shown.ignored.as_ref().map(|ignored| ignored.commits), Some(1));
    let git = repo.git(&["blame", "--porcelain", "--ignore-revs-file", "", "HEAD", "--", "f.txt"]);
    assert!(git.starts_with(&format!("{format} 1 1 1\n")), "{git}");
    assert_eq!(shown.commits[shown.groups[0].commit].id, format);
    // the list as Git reads it
    for text in [format!("{add} # why\n\n  {}\t\r\n", add.to_uppercase()), format!("{base}#x\n")] {
        repo.write("ignore", &text);
        repo.same("f.txt", &at("HEAD"));
    }
    for text in ["short\n".to_string(), format!("{format} more\n"), format!("{}\n", &format[..10])] {
        repo.write("ignore", &text);
        repo.same("f.txt", &at("HEAD"));
    }
    repo.bytes("ignore", format!("{add}\0 more\n").as_bytes());
    repo.same("f.txt", &at("HEAD"));
    repo.git(&["config", "blame.ignoreRevsFile", "nowhere"]);
    repo.same("f.txt", &at("HEAD"));
    // a list that may be missing, and one that is there
    for name in [":(optional)nowhere", ":(optional)ignore"] {
        repo.git(&["config", "blame.ignoreRevsFile", name]);
        repo.same("f.txt", &at("HEAD"));
    }
    repo.write("ignore", "short\n");
    repo.same("f.txt", &at("HEAD"));
    repo.git(&["config", "blame.ignoreRevsFile", "nowhere"]);
    repo.git(&["config", "--add", "blame.ignoreRevsFile", ""]);
    repo.same("f.txt", &at("HEAD"));
}

#[test]
fn other_repositories() {
    let repo = Repo::new("blame-other");
    repo.step("f.txt", "1\n", "one");
    repo.step("f.txt", "1\n2\n", "two");
    repo.step("f.txt", "1\n2\n3\n", "three");
    // shallow: history ends where it was cut
    let shallow = repo.sandbox.path(&["shallow"]);
    let from = format!("file://{}", repo.folder.display());
    run(&repo.folder, &["clone", "-q", "--depth", "2", &from, shallow.to_str().unwrap()]);
    same(&shallow, "f.txt", &at("HEAD"));
    same(&shallow, "f.txt", &checkout());
    // bare: HEAD
    let bare = repo.sandbox.path(&["bare.git"]);
    run(&repo.folder, &["clone", "-q", "--bare", ".", bare.to_str().unwrap()]);
    same(&bare, "f.txt", &checkout());
    // a linked worktree has its own HEAD and file
    let linked = repo.sandbox.path(&["linked"]);
    repo.git(&["worktree", "add", "-q", "-b", "other", linked.to_str().unwrap(), "HEAD~1"]);
    std::fs::write(linked.join("f.txt"), "1\nlinked\n").unwrap();
    same(&linked, "f.txt", &checkout());
    same(&linked, "f.txt", &at("HEAD"));
    // binary, and a link
    repo.bytes("b.bin", b"a\0b\nc\n");
    repo.commit("binary");
    repo.bytes("b.bin", b"a\0b\nC\n");
    repo.both("b.bin");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("f.txt", repo.folder.join("l")).unwrap();
        repo.commit("link");
        std::fs::remove_file(repo.folder.join("l")).unwrap();
        std::os::unix::fs::symlink("b.bin", repo.folder.join("l")).unwrap();
        repo.both("l");
        repo.commit("link moved");
        std::fs::remove_file(repo.folder.join("l")).unwrap();
        repo.step("l", "b.bin", "no longer a link");
        repo.both("l");
    }
    // a submodule
    let id = repo.git(&["rev-parse", "HEAD"]).trim().to_string();
    repo.git(&["update-index", "--add", "--cacheinfo", &format!("160000,{id},sub")]);
    repo.git(&["commit", "-q", "-m", "submodule"]);
    std::fs::create_dir(repo.folder.join("sub")).unwrap();
    repo.same("sub", &checkout());
    repo.same("sub", &at("HEAD"));

    // a merge with a side that has the submodule: no file of that name is known
    let side = repo.git(&["rev-parse", "HEAD"]);
    repo.git(&["rm", "-q", "--cached", "sub"]);
    repo.git(&["commit", "-q", "-m", "no submodule"]);
    std::fs::write(repo.folder.join(".git/MERGE_HEAD"), side).unwrap();
    repo.same("sub", &checkout());
    std::fs::remove_file(repo.folder.join(".git/MERGE_HEAD")).unwrap();
    repo.git(&["reset", "-q", "--hard", "HEAD~1"]);

    // a detached HEAD, and capitals that do not count
    repo.git(&["checkout", "-q", "--detach", "HEAD~1"]);
    repo.both("f.txt");
    repo.git(&["config", "core.ignorecase", "true"]);
    repo.both("f.txt");
    // no commit yet
    let unborn = Repo::new("blame-unborn");
    unborn.write("f.txt", "1\n");
    unborn.git(&["add", "f.txt"]);
    unborn.same("f.txt", &checkout());
    // sparse: a file that is checked out, and one that is not
    let sparse = Repo::new("blame-sparse");
    sparse.step("kept/a.txt", "a\n", "one");
    sparse.step("left/b.txt", "b\n", "two");
    sparse.git(&["sparse-checkout", "set", "kept"]);
    sparse.both("kept/a.txt");
    sparse.both("left/b.txt");
    // a name that was not UTF-8 text before is refused
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::ffi::OsStrExt;
        let odd = Repo::new("blame-odd-name");
        let old = odd.folder.join(std::ffi::OsStr::from_bytes(b"old\xff.txt"));
        std::fs::write(&old, "1\n2\n3\n").unwrap();
        odd.commit("odd");
        std::fs::rename(&old, odd.folder.join("new.txt")).unwrap();
        odd.commit("renamed");
        let error = ours(&odd.folder, "new.txt", &at("HEAD")).unwrap_err();
        assert!(format!("{error:#}").contains("not UTF-8"), "{error:#}");
    }
}

/// In a partial clone Git downloads an older version of the file when it needs it; here the person is told how to.
#[test]
fn a_version_that_was_not_downloaded_is_named_as_that() {
    let repo = Repo::new("blame-partial");
    repo.step("f.txt", "1\n", "one");
    repo.step("f.txt", "1\n2\n", "two");
    repo.git(&["config", "uploadpack.allowFilter", "true"]);
    let partial = repo.sandbox.path(&["partial"]);
    let from = format!("file://{}", repo.folder.display());
    run(&repo.folder, &["clone", "-q", "--filter=blob:none", &from, partial.to_str().unwrap()]);
    for asked in [at(&commit_id(&repo.folder, "HEAD")), checkout()] {
        let error = ours(&partial, "f.txt", &asked).unwrap_err();
        assert!(sgd_core::unsupported(&error).is_some(), "{error:#}");
        assert!(format!("{error:#}").contains("this repository is a partial clone"), "{error:#}");
    }
    assert!(run(&partial, &["rev-list", "--objects", "--missing=print", "HEAD"]).contains('?'), "nothing was fetched");
}

/// Replaced commits and grafts change what History shows, so it refuses them; blame follows History.
#[test]
fn replaced_commits_are_refused() {
    let repo = Repo::new("blame-replaced");
    repo.step("f.txt", "1\n", "one");
    repo.step("f.txt", "1\n2\n", "two");
    repo.git(&["replace", "--graft", "HEAD"]);
    let error = ours(&repo.folder, "f.txt", &at("HEAD")).unwrap_err();
    assert!(sgd_core::unsupported(&error).is_some(), "{error:#}");
}

/// Where there is a commit-graph, what a commit says of its tree, parents and date is read from it, as Git does: the
/// answers are Git's, with one file and with a chain of them, for merges of two and three parents, renames and dates
/// out of order.
#[test]
fn with_a_commit_graph_the_answers_are_the_same() {
    let repo = Repo::new("blame-graph");
    repo.step("a.txt", &numbered("line", 20), "base");
    repo.git(&["branch", "side"]);
    repo.git(&["mv", "a.txt", "b.txt"]);
    repo.commit("main renames");
    repo.git(&["commit-graph", "write", "--reachable", "--split"]);
    repo.git(&["checkout", "-q", "side"]);
    repo.clock.set(1_000_000_000);
    repo.step("a.txt", &numbered("line", 20).replace("line 18\n", "side 18\n"), "side, long ago");
    for branch in ["o1", "o2"] {
        repo.git(&["checkout", "-q", "-b", branch, "main"]);
        repo.clock.set(1_900_000_000);
        repo.step(&format!("{branch}.txt"), "x\n", branch);
    }
    repo.git(&["checkout", "-q", "main"]);
    repo.clock.set(1_700_001_000);
    repo.merge_open("side");
    repo.commit("merged");
    repo.git(&["merge", "-q", "--no-ff", "-m", "octopus", "o1", "o2"]);
    repo.git(&["commit-graph", "write", "--reachable", "--split=no-merge"]);
    // (and one that is in no graph)
    repo.step("b.txt", &numbered("line", 21).replace("line 18\n", "side 18\n"), "after");
    let chain = repo.folder.join(".git/objects/info/commit-graphs/commit-graph-chain");
    assert_eq!(std::fs::read_to_string(chain).expect("a chain").lines().count(), 2);
    for path in ["b.txt", "o1.txt", "o2.txt"] {
        repo.both(path);
    }
    repo.git(&["commit-graph", "write", "--reachable"]);
    repo.both("b.txt");
    repo.git(&["config", "core.commitGraph", "false"]);
    repo.both("b.txt");
}

/// Blame reads objects without looking whether they are those of their names (libgit2-sys patch 139); one that is
/// damaged in the store is still found out, by the compression's own checks, and said by its name.
#[test]
fn a_damaged_object_is_refused_by_its_name() {
    type Damage = fn(&mut Vec<u8>);
    let damages: [(&str, Damage); 3] = [
        ("its checksum", |bytes| *bytes.last_mut().unwrap() ^= 1),
        ("its middle", |bytes| {
            let middle = bytes.len() / 2;
            bytes[middle] ^= 0x10;
        }),
        ("its end", |bytes| bytes.truncate(bytes.len() / 2)),
    ];
    let old = numbered("line", 300);
    let new = old.replacen("line 150\n", "changed\n", 1);
    for (what, damage) in damages {
        for object in ["HEAD~1:f.txt", "HEAD~1^{tree}", "HEAD~1"] {
            let repo = Repo::new("blame-damaged");
            repo.step("f.txt", &old, "one");
            repo.step("f.txt", &new, "two");
            let id = repo.git(&["rev-parse", object]).trim().to_string();
            let head = commit_id(&repo.folder, "HEAD");
            let file = repo.folder.join(".git/objects").join(&id[..2]).join(&id[2..]);
            let mut bytes = std::fs::read(&file).unwrap();
            damage(&mut bytes);
            std::fs::remove_file(&file)
                .or_else(|_| {
                    let mut permissions = std::fs::metadata(&file)?.permissions();
                    #[allow(clippy::permissions_set_readonly_false)]
                    permissions.set_readonly(false);
                    std::fs::set_permissions(&file, permissions)?;
                    std::fs::remove_file(&file)
                })
                .unwrap();
            std::fs::write(&file, bytes).unwrap();
            let git = native();
            let location = git.open(&repo.folder).unwrap();
            let request = BlameRequest {
                path: "f.txt".into(),
                at: BlameAt::Commit(head),
                ignore_whitespace: false,
                lines: None,
                ignored: BlameIgnored::AsGit,
            };
            let error = match git.blame(&location, &request, &mut |_| {}, &Cancel::new()) {
                Ok(answer) => panic!("{what} of {object}: answered with {} groups", answer.groups.len()),
                Err(error) => error,
            };
            assert!(format!("{error:#}").contains(&id), "{what} of {object}: {error:#}");
        }
    }
}

#[test]
fn a_file_above_the_limit_is_refused() {
    let repo = Repo::new("blame-large");
    let line = "0123456789abcdef".repeat(64) + "\n";
    repo.step("f.txt", &line.repeat(32 * 1024 * 1024 / line.len() + 1), "large");
    let error = ours(&repo.folder, "f.txt", &at("HEAD")).unwrap_err();
    assert!(sgd_core::unsupported(&error).is_some(), "{error:#}");
    assert!(format!("{error:#}").contains("larger than 32 MiB"), "{error:#}");
}

#[test]
fn a_cancelled_blame_ends() {
    let repo = Repo::new("blame-cancel");
    repo.step("f.txt", "1\n", "one");
    repo.step("f.txt", "1\n2\n", "two");
    let git = native();
    let location = git.open(&repo.folder).unwrap();
    let cancel = Cancel::new();
    let request = request(&repo.folder, "f.txt", &at("HEAD"), BlameIgnored::AsGit);
    let stop = cancel.clone();
    let error = git.blame(&location, &request, &mut |_| stop.cancel(), &cancel).unwrap_err();
    assert!(sgd_core::is_cancelled(&error), "{error:#}");
}

#[test]
fn with_sha256_names() {
    common::these_with_sha256_names(
        &["renames", "what_is_not_committed", "a_merge_in_progress", "other_repositories", "with_a_commit_graph"],
        &[],
    );
}
