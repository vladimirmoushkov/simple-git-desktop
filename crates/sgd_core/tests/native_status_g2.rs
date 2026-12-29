//! The G2 review's findings on the built-in status (`review-g2.md`, D1-D14): what it answers must equal
//! `git status --porcelain=v2 --branch --untracked-files=all` read through the command Git (the oracle), and what it
//! declines it declines for the file concerned, with a reason. The built-in engine never starts a program.

mod common;

use common::{Sandbox, run};
use sgd_core::{Git, RepositoryStatus};
use std::path::{Path, PathBuf};

fn native() -> Git {
    common::git_executable(); // the shared test environment (HOME, XDG_CONFIG_HOME) is in place first
    common::native(Vec::new())
}

fn describe(status: &RepositoryStatus) -> String {
    let mut text = format!(
        "{:?}|{:?}|{:?}|{}|{}|{:?}",
        status.head, status.branch, status.upstream, status.ahead, status.behind, status.operation
    );
    for change in &status.changes {
        text.push_str(&format!("\n{change:?}"));
    }
    text
}

/// The built-in status of `checkout` must equal Git's, with no program started.
fn assert_same(checkout: &Path, what: &str) -> RepositoryStatus {
    let want = common::oracle::workspace_status(checkout).expect("git status");
    let built_in = native();
    let location = built_in.open(checkout).expect("open");
    let got =
        built_in.status(&location).unwrap_or_else(|error| panic!("{what}: the built-in status failed: {error:#}"));
    assert_eq!(describe(&want), describe(&got), "{what}");
    assert!(built_in.cli_attempts().is_empty(), "{what}: {:?}", built_in.cli_attempts());
    got
}

fn repo(sandbox: &Sandbox, files: &[(&str, &str)]) -> PathBuf {
    let path = sandbox.init("repo");
    for (name, text) in files {
        sandbox.write(&path, name, text);
    }
    sandbox.commit(&path, "base");
    path
}

//@@ D4
/// D4: a new or cloned empty repository whose branch is not `init.defaultBranch` opens.
#[test]
fn d4_an_empty_repository_on_any_branch_name_has_a_status() {
    let sandbox = Sandbox::new("g2_d4");
    let path = sandbox.path(&["trunk-repo"]);
    std::fs::create_dir_all(&path).unwrap();
    run(&path, &["init", "--quiet", "--initial-branch=trunk"]);
    assert_same(&path, "an empty repository on trunk");
    sandbox.write(&path, "first.txt", "one\n");
    assert_same(&path, "an empty repository on trunk with an untracked file");
}

//@@ D5
/// The rows of `status` without those of `except`, as `describe` writes them.
fn describe_without(status: &RepositoryStatus, except: &[&str]) -> String {
    let mut copy = status.clone();
    copy.changes.retain(|change| !except.contains(&change.path.as_str()));
    describe(&copy)
}

/// The built-in status equals Git's for every path but `unread`, which it names (with a reason) instead of giving
/// a row: a refusal covers the file it concerns and nothing else.
fn assert_same_but(checkout: &Path, unread: &[&str], what: &str) -> RepositoryStatus {
    let want = common::oracle::workspace_status(checkout).expect("git status");
    let built_in = native();
    let location = built_in.open(checkout).expect("open");
    let got =
        built_in.status(&location).unwrap_or_else(|error| panic!("{what}: the built-in status failed: {error:#}"));
    assert_eq!(describe_without(&want, unread), describe_without(&got, unread), "{what}");
    let mut named: Vec<&str> = got.unread.iter().map(|path| path.path.as_str()).collect();
    named.sort_unstable();
    let mut expected = unread.to_vec();
    expected.sort_unstable();
    assert_eq!(named, expected, "{what}: the paths named as unread");
    assert!(got.unread.iter().all(|path| !path.reason.is_empty()), "{what}: {:?}", got.unread);
    assert!(got.changes.iter().all(|change| !unread.contains(&change.path.as_str())), "{what}: no row for them");
    assert!(built_in.cli_attempts().is_empty(), "{what}: {:?}", built_in.cli_attempts());
    got
}

//@@ D3
/// D3: `git rm --cached` of a file that is still there: a staged deletion and an untracked file, as Git lists them.
#[test]
fn d3_a_file_removed_from_the_index_and_still_there_is_two_rows() {
    let sandbox = Sandbox::new("g2_d3");
    let path = repo(&sandbox, &[("a", "one\n"), ("dir/b.txt", "two\n"), ("dir/c.txt", "three\n"), ("keep.txt", "k\n")]);
    run(&path, &["rm", "--cached", "--quiet", "a"]);
    let got = assert_same(&path, "rm --cached of a file");
    assert!(got.changes.iter().any(|c| c.path == "a" && c.index_code == 'D'), "{got:?}");
    assert!(got.changes.iter().any(|c| c.path == "a" && c.is_untracked), "{got:?}");
    run(&path, &["rm", "--cached", "--quiet", "-r", "dir"]);
    assert_same(&path, "rm --cached of a folder");
    sandbox.write(&path, "dir/b.txt", "edited\n");
    sandbox.write(&path, "keep.txt", "edited too\n");
    assert_same(&path, "and edits beside them");
    // Ignored afterwards: only the staged deletion is left.
    sandbox.write(&path, ".gitignore", "a\n");
    assert_same(&path, "the removed file ignored");
}

//@@ D5
fn blob(path: &Path, text: &str) -> String {
    common::run_input(path, text, &["hash-object", "-w", "--stdin"]).trim().to_string()
}

/// D5: a tracked symbolic link where `core.symlinks` is off (what `git init` writes on Windows) is a file holding the
/// link's text; the status is Git's.
#[test]
fn d5_a_tracked_symlink_with_core_symlinks_off_has_a_status() {
    let sandbox = Sandbox::new("g2_d5_symlink");
    let path = repo(&sandbox, &[("target.txt", "target\n"), ("other.txt", "other\n")]);
    run(&path, &["config", "core.symlinks", "false"]);
    let id = blob(&path, "target.txt");
    run(&path, &["update-index", "--add", "--cacheinfo", &format!("120000,{id},link")]);
    run(&path, &["commit", "--quiet", "-m", "a link"]);
    sandbox.write(&path, "link", "target.txt");
    assert_same(&path, "the link as a file with the link's text");
    sandbox.write(&path, "link", "somewhere/else");
    sandbox.write(&path, "other.txt", "edited\n");
    assert_same(&path, "the link's text edited");
    std::fs::remove_file(path.join("link")).unwrap();
    assert_same(&path, "the link's file deleted");
}

/// D5: assume-unchanged and skip-worktree entries: Git does not look at their working files; the status is Git's.
#[test]
fn d5_assume_unchanged_and_skip_worktree_entries_have_a_status() {
    let sandbox = Sandbox::new("g2_d5_flags");
    let path = repo(
        &sandbox,
        &[("assumed.txt", "a\n"), ("skipped.txt", "s\n"), ("deleted-assumed.txt", "d\n"), ("normal.txt", "n\n")],
    );
    run(&path, &["update-index", "--assume-unchanged", "assumed.txt", "deleted-assumed.txt"]);
    run(&path, &["update-index", "--skip-worktree", "skipped.txt"]);
    assert_same(&path, "flags set, nothing edited");
    sandbox.write(&path, "assumed.txt", "edited\n");
    sandbox.write(&path, "skipped.txt", "edited\n");
    sandbox.write(&path, "normal.txt", "edited\n");
    std::fs::remove_file(path.join("deleted-assumed.txt")).unwrap();
    assert_same(&path, "flagged files edited or deleted");
    run(&path, &["update-index", "--no-assume-unchanged", "assumed.txt"]);
    assert_same(&path, "one flag cleared");
}

/// D5: an intent-to-add entry is that file's problem only: it is named, and every other row is Git's.
#[test]
fn d5_an_intent_to_add_entry_is_refused_for_that_file_only() {
    let sandbox = Sandbox::new("g2_d5_intent");
    let path = repo(&sandbox, &[("a.txt", "a\n"), ("b.txt", "b\n")]);
    sandbox.write(&path, "new.txt", "new\n");
    run(&path, &["add", "-N", "new.txt"]);
    sandbox.write(&path, "a.txt", "edited\n");
    sandbox.write(&path, "untracked.txt", "u\n");
    assert_same_but(&path, &["new.txt"], "an intent-to-add file");
}

/// D5: a path that is not valid text is that file's problem only.
#[test]
fn d5_an_index_path_that_is_not_text_is_refused_for_that_file_only() {
    let sandbox = Sandbox::new("g2_d5_bytes");
    let path = repo(&sandbox, &[("a.txt", "a\n"), ("b.txt", "b\n")]);
    let id = blob(&path, "odd");
    // `update-index --index-info` reads the path as bytes, so a name no text holds can be put into the index.
    let mut line = format!("100644 {id}\t").into_bytes();
    line.extend_from_slice(b"odd-\xe9-name.txt\n");
    let mut child = common::command()
        .current_dir(&path)
        .args(["update-index", "--add", "--index-info"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()
        .expect("start git");
    std::io::Write::write_all(&mut child.stdin.take().unwrap(), &line).unwrap();
    assert!(child.wait().unwrap().success());
    sandbox.write(&path, "a.txt", "edited\n");
    let built_in = native();
    let location = built_in.open(&path).expect("open");
    let got = built_in.status(&location).expect("the status of the other files");
    assert!(got.changes.iter().any(|c| c.path == "a.txt"), "{got:?}");
    assert_eq!(got.unread.len(), 1, "{got:?}");
    assert!(got.unread[0].path.contains("odd-"), "{got:?}");
    assert!(built_in.cli_attempts().is_empty());
}

//@@ D2
fn attributes_repo(sandbox: &Sandbox) -> PathBuf {
    repo(
        sandbox,
        &[
            (".gitattributes", "*.psd filter=lfs diff=lfs merge=lfs -text\n*.raw -filter\n*.up filter=up\n"),
            ("a.txt", "a\n"),
            ("b.raw", "raw\n"),
            ("c.up", "lower\n"),
        ],
    )
}

//@@ D2
/// D2: a rule counts only for the files it matches: one that matches no file (or switches the filter off) changes
/// nothing, and a file it does match is named, the others keep their rows.
#[test]
fn d2_an_attribute_rule_concerns_the_files_it_matches() {
    let sandbox = Sandbox::new("g2_d2");
    let path = attributes_repo(&sandbox);
    sandbox.write(&path, "a.txt", "edited\n");
    sandbox.write(&path, "b.raw", "edited raw\n");
    sandbox.write(&path, "d.txt", "untracked\n");
    assert_same(&path, "a filter rule that matches no file, and a rule that switches the filter off");
    run(&path, &["config", "filter.up.clean", "cat"]);
    run(&path, &["config", "filter.up.smudge", "cat"]);
    // The same size, another time: Git reads the file through the filter, which only Git runs.
    sandbox.write(&path, "c.up", "LOWER\n");
    assert_same_but(&path, &["c.up"], "a file a configured filter applies to");
    // Another size: Git calls it modified without reading it (so without running the filter), as the built-in status.
    sandbox.write(&path, "c.up", "edited under a filter\n");
    assert_same(&path, "a file of another size under a configured filter");
    sandbox.write(&path, "c.up", "LOWER\n");
    // The filter is not configured: Git does nothing with the attribute.
    run(&path, &["config", "--unset", "filter.up.clean"]);
    run(&path, &["config", "--unset", "filter.up.smudge"]);
    assert_same(&path, "an attribute naming a filter that is not configured");
}

//@@ D8
/// D8: replace refs change what Git's status counts and shows; libgit2 ignores them, so the status is refused (the
/// checkout still opens, see D1).
#[test]
fn d8_a_replace_ref_refuses_the_status() {
    let sandbox = Sandbox::new("g2_d8");
    let path = repo(&sandbox, &[("a.txt", "one\n")]);
    sandbox.write(&path, "a.txt", "two\n");
    let second = sandbox.commit(&path, "second");
    sandbox.write(&path, "a.txt", "three\n");
    sandbox.commit(&path, "third");
    run(&path, &["replace", &second, "HEAD"]);
    let built_in = native();
    let location = built_in.open(&path).expect("open");
    let error = built_in.status(&location).expect_err("a replace ref");
    let found = sgd_core::unsupported(&error).unwrap_or_else(|| panic!("not Unsupported: {error:#}"));
    assert!(found.requirement.contains("replace"), "{found:?}");
    assert!(built_in.cli_attempts().is_empty());
}

//@@ D7
/// D7 (Windows): two tracked names that differ only in capitals are one file there; the status names both as unread
/// instead of listing a deletion Git does not.
#[cfg(windows)]
#[test]
fn d7_names_that_differ_only_in_case_are_refused_for_those_files() {
    let sandbox = Sandbox::new("g2_d7");
    let path = repo(&sandbox, &[("other.txt", "o\n")]);
    run(&path, &["config", "core.ignorecase", "true"]);
    let id = blob(&path, "readme\n");
    run(&path, &["update-index", "--add", "--cacheinfo", &format!("100644,{id},Readme.md")]);
    run(&path, &["update-index", "--add", "--cacheinfo", &format!("100644,{id},readme.md")]);
    sandbox.write(&path, "Readme.md", "readme\n");
    sandbox.write(&path, "other.txt", "edited\n");
    assert_same_but(&path, &["Readme.md", "readme.md"], "two names in two cases");
}

/// A junction in the place of a tracked folder (Windows): Git reads through it, so the tracked files that are there
/// are compared, the missing ones are deleted and a new one is untracked. libgit2 does not read through it and
/// called every tracked file below it deleted.
#[cfg(windows)]
#[test]
fn a_junction_in_the_place_of_a_tracked_folder_is_read_through_as_git_reads_it() {
    let sandbox = Sandbox::new("g2_junction_tracked");
    let path = repo(
        &sandbox,
        &[
            ("dir/a.txt", "one\n"),
            ("dir/b.txt", "two\n"),
            ("dir/d.txt", "same\n"),
            ("dir/sub/e.txt", "deeper\n"),
            ("top.txt", "t\n"),
        ],
    );
    let target = sandbox.path(&["elsewhere"]);
    std::fs::create_dir_all(target.join("sub")).unwrap();
    std::fs::write(target.join("a.txt"), "changed\n").unwrap();
    std::fs::write(target.join("d.txt"), "same\n").unwrap();
    std::fs::write(target.join("c.txt"), "new\n").unwrap();
    std::fs::write(target.join("sub/e.txt"), "deeper, changed\n").unwrap();
    std::fs::remove_dir_all(path.join("dir")).unwrap();
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(path.join("dir"))
        .arg(&target)
        .output()
        .expect("mklink");
    assert!(made.status.success(), "{made:?}");
    let got = assert_same(&path, "a junction where a tracked folder was");
    let rows: Vec<String> =
        got.changes.iter().map(|c| format!("{}{} {}", c.index_code, c.worktree_code, c.path)).collect();
    assert!(
        rows.iter().any(|r| r.ends_with("M dir/a.txt")) && rows.iter().any(|r| r.ends_with("D dir/b.txt")),
        "{rows:?}"
    );
}

//@@ D9
/// D9 (Windows): a junction named like an ignored folder is a folder to Git (ignored), a link to libgit2 (listed).
#[cfg(windows)]
#[test]
fn d9_a_junction_in_an_ignored_folder_name_is_not_listed() {
    let sandbox = Sandbox::new("g2_d9_junction");
    let path = repo(&sandbox, &[(".gitignore", "node_modules/\n"), ("a.txt", "a\n")]);
    let target = sandbox.path(&["elsewhere"]);
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(target.join("pkg.js"), "x\n").unwrap();
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(path.join("node_modules"))
        .arg(&target)
        .output()
        .expect("mklink");
    assert!(made.status.success(), "{made:?}");
    assert_same_but(&path, &["node_modules"], "a junction named like an ignored folder");
}

/// D9: a file under an ignored folder is ignored whatever a later `!` pattern says about its name, even where the
/// folder holds a tracked file.
/// libgit2 does not name a staged new file with this mark, in its status or in a comparison of the index with a tree.
#[test]
fn a_staged_new_file_that_is_marked_assume_unchanged_is_listed() {
    let sandbox = Sandbox::new("marked_new");
    let repo = repo(&sandbox, &[("a.txt", "a\n"), ("d/b.txt", "b\n"), ("d/c.txt", "c\n")]);
    run(&repo, &["update-index", "--assume-unchanged", "a.txt", "d/b.txt"]);
    assert_same(&repo, "nothing is staged");
    for path in ["new.txt", "d/new.txt", "e/new.txt", "d/e/new.txt"] {
        sandbox.write(&repo, path, path);
        run(&repo, &["add", path]);
        run(&repo, &["update-index", "--assume-unchanged", path]);
    }
    let status = assert_same(&repo, "four new ones");
    assert_eq!(status.changes.len(), 4, "{status:?}");
    sandbox.write(&repo, "e/new.txt", "changed, and nobody looks\n");
    run(&repo, &["mv", "d/b.txt", "moved.txt"]);
    assert_same(&repo, "a marked file moved");
    run(&repo, &["config", "status.renames", "false"]);
    assert_same(&repo, "the same as two rows");
    run(&repo, &["checkout", "-q", "--orphan", "empty"]);
    assert_same(&repo, "no commit yet");
}

/// Git pairs a deleted file with an unmerged one that has the same content in the folder, and has no row for the deleted one
/// then: a deletion nobody sees. To us it is deleted (a known difference).
#[test]
fn a_deleted_file_with_the_content_of_an_unmerged_one_keeps_its_row() {
    let sandbox = Sandbox::new("deleted_beside_unmerged");
    let repo = repo(&sandbox, &[("kept.txt", "the same words\n"), ("open.txt", "one\n"), ("other.txt", "two\n")]);
    let id = blob(&repo, "theirs\n");
    let gone = "0".repeat(id.len());
    let stages = format!("0 {gone} 0\topen.txt\n100644 {id} 3\topen.txt\n");
    common::run_input(&repo, &stages, &["update-index", "--index-info"]);
    std::fs::remove_file(repo.join("kept.txt")).unwrap();
    std::fs::remove_file(repo.join("other.txt")).unwrap();
    assert_same(&repo, "no content is the same");
    sandbox.write(&repo, "open.txt", "the same words\n");
    let paths = |status: &RepositoryStatus| status.changes.iter().map(|change| change.path.clone()).collect::<Vec<_>>();
    let theirs = common::oracle::workspace_status(&repo).unwrap();
    assert_eq!(paths(&theirs), ["other.txt", "open.txt"]);
    let git = native();
    let ours = git.status(&git.open(&repo).unwrap()).unwrap();
    assert_eq!(paths(&ours), ["kept.txt", "other.txt", "open.txt"]);

    // with something staged about it, Git has that half of the row
    let kept = blob(&repo, "the same words\n");
    run(&repo, &["update-index", "--cacheinfo", &format!("100755,{kept},kept.txt")]);
    let kept = |status: &RepositoryStatus| {
        let row = status.changes.iter().find(|change| change.path == "kept.txt").expect("a row");
        (row.index_code, row.worktree_code)
    };
    assert_eq!(kept(&common::oracle::workspace_status(&repo).unwrap()), ('M', '.'));
    assert!(run(&repo, &["status", "--no-renames", "--porcelain"]).contains("MD kept.txt"));
    let git = native();
    assert_eq!(kept(&git.status(&git.open(&repo).unwrap()).unwrap()), ('M', 'D'));
}

#[test]
fn d9_a_negated_pattern_does_not_unignore_the_files_of_an_ignored_folder() {
    let sandbox = Sandbox::new("g2_d9_negation");
    let path = repo(&sandbox, &[("top.txt", "t\n")]);
    sandbox.write(&path, ".gitignore", "*\n!*.txt\n!.gitignore\n");
    sandbox.write(&path, "sub/tracked.txt", "tracked\n");
    run(&path, &["add", "-f", "sub/tracked.txt", ".gitignore"]);
    run(&path, &["commit", "--quiet", "-m", "more"]);
    sandbox.write(&path, "sub/neighbour.txt", "n\n");
    sandbox.write(&path, "sub/tracked.txt", "edited\n");
    sandbox.write(&path, "free.txt", "f\n");
    assert_same(&path, "an ignored folder with a tracked file and a negated pattern");
}

//@@ D1
/// D1 (core part): a status the engine refuses still gives HEAD, the branch and the operation, with the reason.
#[test]
fn d1_a_refused_status_still_gives_head_and_the_branch() {
    let sandbox = Sandbox::new("g2_d1");
    let path = repo(&sandbox, &[("a.txt", "one\n")]);
    run(&path, &["config", "core.splitindex", "true"]);
    sandbox.write(&path, "a.txt", "two\n");
    let built_in = native();
    let location = built_in.open(&path).expect("open");
    assert!(built_in.status(&location).is_err(), "the status itself is refused");
    let got = built_in.status_or_refusal(&location).expect("the basics");
    assert_eq!(got.branch.as_deref(), Some("main"));
    assert_eq!(got.head.as_deref(), Some(run(&path, &["rev-parse", "HEAD"]).trim()));
    assert!(got.changes.is_empty() && got.unread.is_empty());
    assert!(got.refused.as_deref().is_some_and(|reason| reason.contains("split")), "{got:?}");
    assert!(built_in.cli_attempts().is_empty());
}

//@@ D6
/// A small deterministic generator (SplitMix64), so a failing case is reproduced by its seed.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }
}

/// The seed of this run: `SGD_RENAME_SEED` when set, else the clock. Printed, so a failure can be replayed.
fn seed(part: u64) -> u64 {
    let base = std::env::var("SGD_RENAME_SEED").ok().and_then(|text| text.parse::<u64>().ok()).unwrap_or_else(|| {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_millis() as u64)
    });
    println!("SGD_RENAME_SEED={base} part={part}");
    base.wrapping_add(part.wrapping_mul(0x1234_5678_9ABC))
}

fn lines_of(random: &mut Random, count: usize, tag: usize) -> Vec<String> {
    (0..count)
        .map(|i| {
            let words = 2 + random.below(6);
            let mut line = format!("file{tag} line{i}");
            for _ in 0..words {
                line.push_str(&format!(" w{}", random.below(40)));
            }
            line
        })
        .collect()
}

fn join(lines: &[String]) -> String {
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

/// One generated case: a base commit, then a random set of moves, edits, copies, deletions and additions, staged.
fn generate_case(random: &mut Random, root: &Path) -> Vec<(String, Option<String>)> {
    let dirs = ["", "a/", "b/", "c/d/", "lib/"];
    let names = ["main.py", "util.py", "parser.py", "notes.txt", "x.c", "data.json", "readme.md", "mod.rs"];
    let count = 2 + random.below(13);
    let mut files: Vec<(String, Vec<String>)> = Vec::new();
    for index in 0..count {
        let name = if random.chance(30) {
            names[random.below(names.len())].to_string()
        } else {
            format!("f{index}_{}", names[random.below(names.len())])
        };
        let path = format!("{}{}", dirs[random.below(dirs.len())], name);
        if files.iter().any(|(p, _)| *p == path) {
            continue;
        }
        let lines = match random.below(10) {
            0 => Vec::new(),
            1 => lines_of(random, 1, index),
            2 if !files.is_empty() => files[random.below(files.len())].1.clone(),
            _ => {
                let size = 6 + random.below(30);
                lines_of(random, size, index)
            }
        };
        files.push((path, lines));
    }
    for (path, lines) in &files {
        let full = root.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, if lines.is_empty() { String::new() } else { join(lines) }).unwrap();
    }
    run(root, &["add", "-A"]);
    run(root, &["commit", "--quiet", "-m", "base"]);
    let mut log = Vec::new();
    let mut occupied: Vec<String> = files.iter().map(|(p, _)| p.clone()).collect();
    for (path, lines) in files {
        match random.below(10) {
            0..=1 => {
                // Deleted.
                std::fs::remove_file(root.join(&path)).unwrap();
                log.push((path, None));
            }
            2..=5 => {
                // Moved, kept or with a new name, maybe edited.
                let basename = path.rsplit('/').next().unwrap().to_string();
                let new_name =
                    if random.chance(50) { basename } else { format!("n{}_{}", random.below(100), basename) };
                let new_path = format!("{}{}", dirs[random.below(dirs.len())], new_name);
                if occupied.contains(&new_path) {
                    continue;
                }
                let mut edited = lines.clone();
                if !edited.is_empty() && random.chance(60) {
                    let edits = 1 + random.below(edited.len().max(2) / 2 + 1);
                    for _ in 0..edits {
                        let at = random.below(edited.len());
                        edited[at] = format!("edited {} {}", random.below(1000), edited[at]);
                    }
                }
                std::fs::remove_file(root.join(&path)).unwrap();
                let full = root.join(&new_path);
                std::fs::create_dir_all(full.parent().unwrap()).unwrap();
                std::fs::write(full, if edited.is_empty() { String::new() } else { join(&edited) }).unwrap();
                occupied.push(new_path.clone());
                log.push((path, Some(new_path)));
            }
            6 => {
                // A copy: the file stays, and a second one with its content (maybe edited) is added.
                let new_path = format!("{}copy_{}", dirs[random.below(dirs.len())], path.rsplit('/').next().unwrap());
                if occupied.contains(&new_path) {
                    continue;
                }
                let mut edited = lines.clone();
                if !edited.is_empty() && random.chance(50) {
                    let at = random.below(edited.len());
                    edited[at] = format!("changed {}", edited[at]);
                }
                let full = root.join(&new_path);
                std::fs::create_dir_all(full.parent().unwrap()).unwrap();
                std::fs::write(full, if edited.is_empty() { String::new() } else { join(&edited) }).unwrap();
                occupied.push(new_path);
            }
            _ => {}
        }
    }
    if random.chance(40) {
        let size = 5 + random.below(10);
        let extra = lines_of(random, size, 9999);
        let path = format!("{}new_{}.txt", dirs[random.below(dirs.len())], random.below(100));
        if !occupied.contains(&path) {
            let full = root.join(&path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, join(&extra)).unwrap();
        }
    }
    run(root, &["add", "-A"]);
    log
}

fn compare_random_cases(part: u64, cases: usize) {
    let seed = seed(part);
    let mut random = Random(seed);
    let sandbox = Sandbox::new(&format!("g2_d6_random_{part}"));
    // the commits' files, over all cases: two empty lists every time would compare nothing
    let mut compared = 0;
    for case in 0..cases {
        let root = sandbox.path(&[&format!("case{case}")]);
        std::fs::create_dir_all(&root).unwrap();
        run(&root, &["init", "--quiet", "--initial-branch=main"]);
        run(&root, &["config", "core.autocrlf", "false"]);
        generate_case(&mut random, &root);
        let what = format!("random case {case} of part {part} (SGD_RENAME_SEED base {seed})");
        // SGD_RENAME_KEEP=<folder> keeps a copy of every generated case there, to look at a mismatch.
        if let Ok(keep) = std::env::var("SGD_RENAME_KEEP") {
            let target = Path::new(&keep).join(format!("part{part}-case{case}"));
            let _ = std::fs::remove_dir_all(&target);
            copy_tree(&root, &target);
        }
        assert_same(&root, &format!("{what}: the staged status"));
        run(&root, &["commit", "--quiet", "--allow-empty", "-m", "moves"]);
        let tip = run(&root, &["rev-parse", "HEAD"]).trim().to_string();
        let want = common::oracle::commit_files(&root, &tip, None).expect("git diff-tree");
        compared += want.len();
        let built_in = native();
        let location = built_in.open(&root).expect("open");
        let got = built_in.commit_files(&location, &tip, None).unwrap_or_else(|e| panic!("{what}: {e:#}"));
        assert_eq!(format!("{want:#?}"), format!("{got:#?}"), "{what}: the files of the commit");
        assert!(built_in.cli_attempts().is_empty(), "{what}: {:?}", built_in.cli_attempts());
        sgd_core_cleanup(&root);
    }
    assert!(compared > 0, "no case committed a file");
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            let _ = std::fs::copy(entry.path(), target);
        }
    }
}

fn sgd_core_cleanup(root: &Path) {
    common::try_delete(root);
}

macro_rules! random_part {
    ($name:ident, $part:expr) => {
        /// D6: staged renames and the files of a commit, generated at random, equal Git's (60 cases a part).
        #[test]
        fn $name() {
            compare_random_cases($part, 60);
        }
    };
}
random_part!(d6_random_cases_part_1, 1);
random_part!(d6_random_cases_part_2, 2);
random_part!(d6_random_cases_part_3, 3);
random_part!(d6_random_cases_part_4, 4);

fn write_many(sandbox: &Sandbox, root: &Path, files: &[(String, String)]) {
    for (name, text) in files {
        sandbox.write(root, name, text);
    }
}

/// D6: `src/parser.py` moves to `lib/parser.py` with some lines edited while a closer copy `lib/parser_old.py` is
/// added. Git 2.46.2 pairs the same file name when it is at least 75 % alike (6 edited lines: 75 %), and the closer
/// copy otherwise (7 or 8 edited lines); the review expected the file name to win always. Measured against Git.
#[test]
fn d6_a_name_match_wins_from_75_percent_and_a_closer_copy_below() {
    for (edited, name_wins) in [(5usize, true), (6, true), (7, false), (8, false)] {
        let sandbox = Sandbox::new(&format!("g2_d6_basename_{edited}"));
        let original: Vec<String> = (0..30).map(|i| format!("line number {i} of the parser source file")).collect();
        let path = repo(&sandbox, &[("src/parser.py", &join(&original))]);
        let mut moved = original.clone();
        for line in moved.iter_mut().take(edited) {
            line.push_str(" edited");
        }
        let mut closer = original.clone();
        closer[3].push_str(" slightly");
        std::fs::remove_file(path.join("src/parser.py")).unwrap();
        sandbox.write(&path, "lib/parser.py", &join(&moved));
        sandbox.write(&path, "lib/parser_old.py", &join(&closer));
        run(&path, &["add", "-A"]);
        let got = assert_same(&path, &format!("a name match against a closer copy, {edited} edited lines"));
        let winner = if name_wins { "lib/parser.py" } else { "lib/parser_old.py" };
        assert!(
            got.changes.iter().any(|c| c.path == winner && c.old_path.as_deref() == Some("src/parser.py")),
            "{edited}: {got:?}"
        );
    }
}

/// D6: moving 32 or more files, and two empty files, no longer refuses the status (and the answer is Git's).
#[test]
fn d6_many_moved_files_and_empty_files_have_a_status() {
    let sandbox = Sandbox::new("g2_d6_many");
    let mut random = Random(7);
    let mut files: Vec<(String, String)> =
        (0..60).map(|i| (format!("old/file{i}.txt"), join(&lines_of(&mut random, 12, i)))).collect();
    files.push(("empty1".into(), String::new()));
    files.push(("empty2".into(), String::new()));
    let path = sandbox.init("repo");
    write_many(&sandbox, &path, &files);
    sandbox.commit(&path, "base");
    std::fs::create_dir_all(path.join("new")).unwrap();
    for i in 0..60 {
        std::fs::rename(path.join(format!("old/file{i}.txt")), path.join(format!("new/renamed{i}.txt"))).unwrap();
    }
    std::fs::rename(path.join("empty1"), path.join("moved_empty1")).unwrap();
    std::fs::rename(path.join("empty2"), path.join("moved_empty2")).unwrap();
    run(&path, &["add", "-A"]);
    let got = assert_same(&path, "sixty files and two empty files moved");
    assert_eq!(got.changes.iter().filter(|c| c.index_code == 'R').count(), 62, "{got:?}");
}

/// D6: the rename limit. 250 files each renamed to a new name with an edit (so only the score pairs them).
#[test]
fn d6_the_rename_limit_is_git_s() {
    let sandbox = Sandbox::new("g2_d6_limit");
    let mut random = Random(11);
    let path = sandbox.init("repo");
    let mut texts = Vec::new();
    for i in 0..250 {
        let text = join(&lines_of(&mut random, 10, i));
        sandbox.write(&path, &format!("d/f{i}.txt"), &text);
        texts.push(text);
    }
    sandbox.commit(&path, "base");
    for (i, text) in texts.iter().enumerate() {
        std::fs::remove_file(path.join(format!("d/f{i}.txt"))).unwrap();
        sandbox.write(&path, &format!("e/g{i}.txt"), &format!("{text}one more line\n"));
    }
    run(&path, &["add", "-A"]);
    assert_same(&path, "250 renames with edits");
}

/// D6: a commit that adds 501 files and deletes one has its file list.
#[test]
fn d6_a_commit_with_501_added_files_and_one_deleted_has_its_files() {
    let sandbox = Sandbox::new("g2_d6_501");
    let path = repo(&sandbox, &[("gone.txt", "gone\nfor good\nand more text here\n")]);
    std::fs::remove_file(path.join("gone.txt")).unwrap();
    for i in 0..501 {
        sandbox.write(&path, &format!("many/f{i}.txt"), &format!("file {i}\n"));
    }
    let tip = sandbox.commit(&path, "many");
    let want = common::oracle::commit_files(&path, &tip, None).unwrap();
    assert_eq!(want.len(), 502, "every file of the commit");
    let built_in = native();
    let got = built_in.commit_files(&built_in.open(&path).unwrap(), &tip, None).expect("the files of the commit");
    assert_eq!(format!("{want:?}"), format!("{got:?}"));
    assert!(built_in.cli_attempts().is_empty());
}

//@@ D14
/// D14: `git mv` of a submodule is a rename, as Git lists it.
#[test]
fn d14_a_moved_submodule_is_a_rename() {
    let sandbox = Sandbox::new("g2_d14");
    let library = sandbox.init("library");
    sandbox.write(&library, "lib.txt", "library\n");
    sandbox.commit(&library, "lib");
    let path = repo(&sandbox, &[("a.txt", "a\n")]);
    run_file_allowed(&path, &["submodule", "add", "--quiet", library.to_str().unwrap(), "vendor/lib"]);
    run(&path, &["commit", "--quiet", "-m", "submodule"]);
    std::fs::create_dir_all(path.join("third")).unwrap();
    run_file_allowed(&path, &["mv", "vendor/lib", "third/lib"]);
    let got = assert_same(&path, "a submodule moved");
    assert!(got.changes.iter().any(|c| c.index_code == 'R' && c.path == "third/lib"), "{got:?}");
}

fn run_file_allowed(directory: &Path, args: &[&str]) -> String {
    let mut full = vec!["-c", "protocol.file.allow=always"];
    full.extend_from_slice(args);
    run(directory, &full)
}

/// A checkout copied from a disk that does not tell capitals apart: the setting says so, this disk does. Git looks for each
/// file under the name in the index and nowhere else.
#[test]
#[cfg(target_os = "linux")]
fn a_file_under_another_spelling_is_deleted_where_the_disk_tells_capitals_apart() {
    let sandbox = Sandbox::new("other_spelling");
    let files = [("One", "1\n"), ("Two", "2\n"), ("Lib/Three", "3\n"), ("Lib/Deep/Four", "4\n"), ("five", "5\n")];
    let repo = repo(&sandbox, &files);
    run(&repo, &["config", "core.ignorecase", "true"]);
    assert_same(&repo, "nothing changed");
    let rename = |from: &str, to: &str| std::fs::rename(repo.join(from), repo.join(to)).unwrap();
    rename("One", "ONE");
    let status = assert_same(&repo, "a renamed file");
    assert_eq!(status.changes.iter().map(|change| change.path.as_str()).collect::<Vec<_>>(), ["One"]);
    rename("Two", "TWO");
    sandbox.write(&repo, "TWO", "changed\n");
    rename("Lib", "LIB");
    sandbox.write(&repo, "LIB/new", "new\n");
    sandbox.write(&repo, "LIB/Deep/new", "new\n");
    sandbox.write(&repo, "neu", "new\n");
    assert_same(&repo, "a renamed folder too");
    sandbox.write(&repo, "Lib/Three", "3\n");
    assert_same(&repo, "both folders");
    sandbox.write(&repo, "Two", "2\n");
    sandbox.write(&repo, "FIVE", "another file\n");
    assert_same(&repo, "both files");
    std::fs::remove_file(repo.join("five")).unwrap();
    run(&repo, &["add", "One"]);
    assert_same(&repo, "one of them staged");
}

/// Links in the checkout (Windows). One that is tracked is a file, and so is a new one that was made for a file, whatever it
/// leads to. A new one that was made for a folder is named as not read where a folder is there, or where it leads to a full path:
/// what is behind that is not looked at.
#[cfg(windows)]
#[test]
fn a_link_in_the_checkout_is_listed_as_with_git() {
    use std::os::windows::fs::{symlink_dir, symlink_file};
    let sandbox = Sandbox::new("g2_links");
    let path = repo(&sandbox, &[("a.txt", "a\n"), ("d/f.txt", "f\n")]);
    let outside = sandbox.path(&["outside"]);
    std::fs::create_dir_all(&outside).unwrap();
    if let Err(error) = symlink_file("a.txt", path.join("tracked")) {
        eprintln!("not run: this account may not make links ({error})");
        return;
    }
    symlink_dir("d", path.join("tracked-folder")).unwrap();
    symlink_dir(outside.join("none"), path.join("tracked-full")).unwrap();
    run(&path, &["config", "core.symlinks", "true"]);
    run(&path, &["add", "tracked", "tracked-folder", "tracked-full"]);
    assert_same(&path, "links that are staged");
    run(&path, &["commit", "-q", "-m", "links"]);
    assert_same(&path, "links that are tracked");
    for (goal, name) in [("a.txt", "file"), ("none", "file-to-nothing"), ("d", "file-to-a-folder")] {
        symlink_file(goal, path.join(name)).unwrap();
    }
    symlink_file(&outside, path.join("file-to-a-full-path")).unwrap();
    symlink_dir("none", path.join("folder-to-nothing")).unwrap();
    let got = assert_same(&path, "new links");
    assert_eq!(got.changes.len(), 5, "{got:?}");
    symlink_dir("d", path.join("folder")).unwrap();
    symlink_dir(&outside, path.join("full")).unwrap();
    symlink_dir(outside.join("none"), path.join("full-to-nothing")).unwrap();
    assert_same_but(&path, &["folder", "full", "full-to-nothing"], "new links to folders");
}
