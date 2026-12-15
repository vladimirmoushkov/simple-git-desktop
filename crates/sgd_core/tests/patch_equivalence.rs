//! In-process patches must equal `git diff` with the same options. Port of `PatchEquivalenceTests.cs`.
//!
//! C# compares the in-process patch text with Git's output byte for byte. Here the public read (`Git::patch`, the
//! complete patch every view reads) is compared between the default route and the command route (`git diff` with
//! `PatchArguments`), line by line with carriage returns kept, and `last_route("patch")` says which route answered.
//! C#'s other line options (a line limit, carriage returns stripped) have no Rust counterpart: the app reads
//! complete patches only.

mod common;

use common::{Sandbox, run, run_input};
use sgd_core::{DiffKind, DiffRequest, Git, PatchLine, PatchLineKind, ReadOptions, ReadRoute, RepositoryLocation};
use std::path::{Path, PathBuf};

const FOUR_MIB: u64 = 4 * 1024 * 1024;

fn routes(native_patch_byte_limit: u64) -> (Git, Git) {
    let native = common::git();
    native.set_read_options(ReadOptions { native_patch_byte_limit, ..ReadOptions::default() });
    let command = common::git();
    command.set_read_options(ReadOptions { patch: ReadRoute::Command, ..ReadOptions::default() });
    (native, command)
}

fn request(
    location: &RepositoryLocation,
    path: &str,
    kind: DiffKind,
    commit: Option<&str>,
    parent: Option<&str>,
) -> DiffRequest {
    DiffRequest {
        directory: location.worktree_path.clone().expect("a checkout"),
        path: path.into(),
        old_path: None,
        kind,
        commit: commit.map(String::from),
        parent: parent.map(String::from),
        ignore_whitespace: false,
        full_context: false,
    }
}

/// The in-process patch when that route answered, compared with Git's; None when it declined.
fn compare(
    native: &Git,
    command: &Git,
    location: &RepositoryLocation,
    request: &DiffRequest,
) -> Option<Vec<PatchLine>> {
    let lines = native.patch(location, request).expect("patch");
    if native.last_route("patch") != Some("native") {
        return None;
    }
    let expected = command.patch(location, request).expect("git diff");
    assert_eq!(command.last_route("patch"), Some("command"));
    assert_eq!(expected, lines, "{request:?}");
    Some(lines)
}

/// Compares the patches of up to `files_per_commit` files of each of the last `max_commits` first-parent commits;
/// returns how many the in-process route answered.
fn compare_commit_patches(
    native: &Git,
    command: &Git,
    repo: &Path,
    max_commits: usize,
    files_per_commit: usize,
) -> usize {
    let location = native.open(repo).expect("open");
    let mut answered = 0;
    let log = run(repo, &["log", &format!("-{max_commits}"), "--first-parent", "--format=%H %P"]);
    for line in log.lines().filter(|line| !line.trim().is_empty()) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let (commit, parent) = (fields[0], fields.get(1).copied());
        let files = match parent {
            None => run(repo, &["diff-tree", "--root", "--no-commit-id", "-r", "--name-only", "-z", commit]),
            Some(parent) => run(repo, &["diff-tree", "-r", "--name-only", "-z", parent, commit]),
        };
        for file in files.split('\0').filter(|f| !f.is_empty()).take(files_per_commit) {
            let request = request(&location, file, DiffKind::Commit, Some(commit), parent);
            if compare(native, command, &location, &request).is_some() {
                answered += 1;
            }
        }
    }
    answered
}

fn lines(count: usize, line: impl Fn(usize) -> String) -> String {
    (0..count).map(|index| line(index) + "\n").collect()
}

/// A small deterministic generator (C# uses `new Random(12345)`; the words only need to vary).
struct Words(u64);

impl Words {
    fn next(&mut self, below: u64) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) % below
    }

    fn word(&mut self) -> String {
        let length = 2 + self.next(7);
        (0..length).map(|_| (b'a' + self.next(26) as u8) as char).collect()
    }
}

#[test]
fn commit_and_worktree_patches_match_git_for_special_cases() {
    let sandbox = Sandbox::new("commit_and_worktree_patches_match_git");
    let repo = sandbox.init("repo");
    let mut words = Words(12345);
    let functions: String = (0..400)
        .map(|index| {
            let line = if index % 17 == 0 {
                format!("function_{index}(int value)   {}", " ".repeat(index % 5)) // trailing spaces after the cut
            } else if index % 23 == 0 {
                let sentence: Vec<String> = (0..20).map(|_| words.word()).collect();
                format!("$variable{index} = {}", sentence.join(" "))
            } else if index % 29 == 0 {
                format!("_private{index} ünïcødé {} tail", "é".repeat(60)) // multibyte character at byte 80
            } else {
                format!("\tbody {index} {} {}", words.word(), words.word())
            };
            line + "\n"
        })
        .collect();
    sandbox.write(&repo, "src/functions.c", &functions);
    sandbox.write(&repo, "eol/crlf.txt", &lines(50, |index| format!("line {index}\r")));
    sandbox.write(&repo, "eol/no-newline.txt", "first\nsecond\nlast without newline");
    sandbox.write(&repo, "with space/file name.txt", &lines(30, |index| format!("space {index}")));
    sandbox.write(&repo, "unicode/Ünïcødé ファイル.txt", &lines(30, |index| format!("ユニコード {index}")));
    sandbox.write(
        &repo,
        "long/lines.txt",
        &lines(40, |index| ((b'a' + (index % 26) as u8) as char).to_string().repeat(10_000 + index * 7)),
    );
    sandbox.write(&repo, "deleted.txt", &lines(10, |index| format!("deleted {index}")));
    let original: String = (0..30_000).map(|index| format!("original line {index} {}\n", words.word())).collect();
    sandbox.write(&repo, "big/rewrite.txt", &original);
    sandbox.commit(&repo, "base");

    let mut edited: Vec<String> = functions.split('\n').map(String::from).collect();
    let mut index = 3;
    while index < edited.len() - 1 {
        edited[index].push_str(" changed");
        index += 31;
    }
    edited.insert(0, "inserted at the top".into());
    edited.drain(200..203);
    sandbox.write(&repo, "src/functions.c", &edited.join("\n"));
    sandbox.write(
        &repo,
        "eol/crlf.txt",
        &lines(52, |index| format!("line {}\r", if index == 7 { "seven".to_string() } else { index.to_string() })),
    );
    sandbox.write(&repo, "eol/no-newline.txt", "first\nchanged\nlast without newline\n");
    sandbox.write(&repo, "with space/file name.txt", &lines(31, |index| format!("space {}", index * 2)));
    sandbox.write(&repo, "unicode/Ünïcødé ファイル.txt", &lines(30, |index| format!("ユニコード {index} 変更")));
    sandbox.write(
        &repo,
        "long/lines.txt",
        &lines(40, |index| ((b'a' + (index % 26) as u8) as char).to_string().repeat(10_000 + index * 7 + index % 3)),
    );
    std::fs::remove_file(repo.join("deleted.txt")).unwrap();
    sandbox.write(&repo, "added.txt", &lines(12, |index| format!("added {index}")));
    let rewritten: String = (0..30_000).map(|index| format!("rewritten line {index} {}\n", words.word())).collect();
    sandbox.write(&repo, "big/rewrite.txt", &rewritten);
    sandbox.commit(&repo, "edits");

    sandbox.write(&repo, "eol/no-newline.txt", "first\nchanged\nnow without newline again");
    let blanked: Vec<&str> =
        edited.iter().enumerate().map(|(index, line)| if index % 97 == 5 { "" } else { line.as_str() }).collect();
    sandbox.write(&repo, "src/functions.c", &blanked.join("\n"));
    sandbox.commit(&repo, "more edits");

    let (native, command) = routes(FOUR_MIB);
    let answered = compare_commit_patches(&native, &command, &repo, 200, 12);
    assert!(answered >= 15, "native patches compared: {answered}");

    // Worktree patches (index -> working file), including CRLF content and a no-newline end.
    let location = native.open(&repo).unwrap();
    let worktree: Vec<String> = edited
        .iter()
        .enumerate()
        .map(|(index, line)| if index % 13 == 0 { format!("{line} worktree") } else { line.clone() })
        .collect();
    sandbox.write(&repo, "src/functions.c", &worktree.join("\n"));
    sandbox.write(
        &repo,
        "eol/crlf.txt",
        &lines(53, |index| format!("line {}\r", if index == 9 { "nine".to_string() } else { index.to_string() })),
    );
    sandbox.write(&repo, "eol/no-newline.txt", "first\nchanged in worktree");
    sandbox.write(&repo, "with space/file name.txt", &lines(31, |index| format!("space {}", index * 3)));
    let mut worktree_answered = 0;
    for file in ["src/functions.c", "eol/crlf.txt", "eol/no-newline.txt", "with space/file name.txt"] {
        let request = request(&location, file, DiffKind::Worktree, None, None);
        if compare(&native, &command, &location, &request).is_some() {
            worktree_answered += 1;
        }
    }
    assert!(worktree_answered >= 3, "native worktree patches compared: {worktree_answered}");
}

#[test]
fn complete_patches_keep_long_lines_and_carriage_returns_on_both_routes() {
    let sandbox = Sandbox::new("complete_patches_keep_long_lines_and_carriage_returns");
    let repo = sandbox.init("repo");
    let long = |extra: bool| {
        lines(6, |index| {
            let text = ((b'a' + index as u8) as char).to_string().repeat(10_000 + index * 3_000);
            if extra && index == 2 { text + "!" } else { text }
        })
    };
    sandbox.write(&repo, "long.txt", &long(false));
    sandbox.write(&repo, "eol.txt", "one\ntwo\nthree\n");
    let first = sandbox.commit(&repo, "base");
    sandbox.write(&repo, "long.txt", &long(true));
    sandbox.write(&repo, "eol.txt", "one\r\ntwo\nthree\n");
    let second = sandbox.commit(&repo, "edit");
    let (native, command) = routes(ReadOptions::default().native_patch_byte_limit);
    let location = native.open(&repo).unwrap();

    let long_patch = compare(
        &native,
        &command,
        &location,
        &request(&location, "long.txt", DiffKind::Commit, Some(&second), Some(&first)),
    )
    .expect("the in-process route answers");
    let complete_line = format!("{}!", "c".repeat(16_000));
    assert!(long_patch.iter().any(|line| line.text.ends_with(&complete_line)));
    assert!(!long_patch.iter().any(|line| line.text.ends_with("[line shortened]")));

    let eol_patch = compare(
        &native,
        &command,
        &location,
        &request(&location, "eol.txt", DiffKind::Commit, Some(&second), Some(&first)),
    )
    .expect("the in-process route answers");
    let has = |kind: PatchLineKind, old: Option<u32>, new: Option<u32>, text: &str| {
        eol_patch
            .iter()
            .any(|line| line.kind == kind && line.old_line == old && line.new_line == new && line.text == text)
    };
    assert!(has(PatchLineKind::Added, None, Some(1), "+one\r"), "{eol_patch:#?}");
    assert!(has(PatchLineKind::Removed, Some(1), None, "-one"), "{eol_patch:#?}");
}

#[test]
fn index_abbreviations_follow_the_object_count_and_stay_unique() {
    let sandbox = Sandbox::new("index_abbreviations_follow_the_object_count");
    let repo = sandbox.init("repo");
    // Enough packed objects for Git's automatic abbreviation to exceed seven digits (2^16 objects -> 9).
    let mut stream =
        String::from("commit refs/heads/main\ncommitter T <t@example.invalid> 1600000000 +0000\ndata 4\nmany\n");
    for index in 0..70_000 {
        let content = format!("{index}\n");
        stream.push_str(&format!(
            "M 100644 inline objects/{}/{index}.txt\ndata {}\n{content}\n",
            index / 1000,
            content.len()
        ));
    }
    stream.push('\n');
    run_input(&repo, &stream, &["fast-import", "--quiet"]);
    run(&repo, &["reset", "--quiet", "--hard", "main"]);
    sandbox.write(&repo, "objects/0/5.txt", "five changed\n");
    sandbox.write(&repo, "loose.txt", "a loose object\n");
    sandbox.commit(&repo, "loose objects next to packed ones");

    let (native, command) = routes(FOUR_MIB);
    assert!(compare_commit_patches(&native, &command, &repo, 2, 12) >= 2);
    // C# reads the cached length (`GitAbbreviation.Cached`); here the patch's own index line shows it.
    let location = native.open(&repo).unwrap();
    let head = run(&repo, &["rev-parse", "HEAD"]).trim().to_string();
    let parent = run(&repo, &["rev-parse", "HEAD~1"]).trim().to_string();
    let patch = compare(
        &native,
        &command,
        &location,
        &request(&location, "objects/0/5.txt", DiffKind::Commit, Some(&head), Some(&parent)),
    )
    .expect("the in-process route answers");
    let index_line = patch.iter().find(|line| line.text.starts_with("index ")).expect("an index line");
    let ids = index_line.text["index ".len()..].split(' ').next().unwrap();
    let (old, new) = ids.split_once("..").unwrap();
    assert_eq!((old.len(), new.len()), (9, 9), "{}", index_line.text);
}

fn fixture(tier: &str) -> PathBuf {
    let root = std::env::var_os("SIMPLE_GIT_DESKTOP_SCALE_FIXTURES")
        .filter(|root| !root.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../artifacts/fixtures"));
    root.join(tier).join("repo")
}

/// Read-only on the generated scale fixtures (`tools/README.md`, "Fixtures"); skipped when they are not present.
fn fixture_history_patches_match_git(tier: &str, commits: usize) {
    let repo = fixture(tier);
    if !repo.is_dir() {
        eprintln!("skipped: fixture {} is not present", repo.display());
        return;
    }
    let (native, command) = routes(FOUR_MIB);
    assert!(compare_commit_patches(&native, &command, &repo, commits, 12) > 0);
}

#[test]
fn fixture_history_patches_match_git_medium() {
    fixture_history_patches_match_git("medium", 40);
}

#[test]
fn fixture_history_patches_match_git_large() {
    fixture_history_patches_match_git("large", 16);
}

/// `diff.suppressBlankEmpty=true` makes Git print a blank context line as an empty line. The displayed patch must not
/// depend on it: the command route forces the option off (the parser reads an empty line as the end of a hunk), the
/// in-process routes answer it with the setting off, and an exported patch keeps the user's setting.
#[test]
fn suppress_blank_empty_does_not_change_the_displayed_patch() {
    let sandbox = Sandbox::new("suppress_blank_empty_display");
    let repo = sandbox.init("repo");
    let text: String = (1..=12).map(|n| if n % 4 == 0 { "\n".to_string() } else { format!("line {n}\n") }).collect();
    sandbox.write(&repo, "m.txt", &text);
    let root = sandbox.commit(&repo, "base");
    sandbox.write(&repo, "m.txt", &text.replace("line 2\n", "line two\n"));
    let second = sandbox.commit(&repo, "second");
    sandbox.write(&repo, "m.txt", &text.replace("line 2\n", "line two\n").replace("line 6\n", "line six\n"));

    let read = |setting: &str| {
        run(&repo, &["config", "diff.suppressBlankEmpty", setting]);
        // Fresh instances: nothing cached from the other setting.
        let (native, command) = routes(FOUR_MIB);
        let location = native.open(&repo).expect("open");
        let worktree = request(&location, "m.txt", DiffKind::Worktree, None, None);
        let commit = request(&location, "m.txt", DiffKind::Commit, Some(&second), Some(&root));
        let mut results = Vec::new();
        for request in [&worktree, &commit] {
            let by_command = command.patch(&location, request).expect("git diff");
            let by_default = native.patch(&location, request).expect("patch");
            results.push((by_command, by_default, native.last_route("patch").map(String::from)));
        }
        let mut exported = Vec::new();
        command.export_diff(&worktree, &mut exported, None).expect("export");
        (results, String::from_utf8_lossy(&exported).into_owned())
    };
    let (plain, plain_export) = read("false");
    let (suppressed, suppressed_export) = read("true");
    for ((plain_command, plain_default, _), (command, default, route)) in plain.iter().zip(&suppressed) {
        assert_eq!(plain_command, plain_default, "the default route equals Git's without the setting");
        assert_eq!(command, plain_command, "the command route does not depend on the setting");
        assert_eq!(default, plain_command, "the default route does not depend on the setting");
        assert_eq!(route.as_deref(), Some("native"), "the in-process route answers under the setting");
        assert!(
            command.iter().any(|line| line.kind == PatchLineKind::Context && line.text == " "),
            "the blank context line is a context line"
        );
    }
    assert!(plain_export.contains("\n \n"), "the control prints the blank context line with a space");
    assert!(
        suppressed_export.contains("\n\n") && !suppressed_export.contains("\n \n"),
        "an exported patch keeps the user's setting"
    );
}
