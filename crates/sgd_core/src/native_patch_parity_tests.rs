//! Parity of the native diff inputs with the command route (`git diff` built by `patch_arguments`, parsed by the same
//! parser `Git::patch` uses). Lane B, no-Git migration, spec section 6 steps 2-4.
//!
//! Every case states what it expects:
//! - `Match`: the native text must equal Git's output byte for byte, and the parsed `PatchLine` sequences must be
//!   equal;
//! - `NotHandled`: the native function must answer `None` (the caller then uses another route). It must never answer
//!   with an empty or different text. Where Git's own output is not empty, that is asserted too, so an empty answer
//!   would have been wrong.
//!
//! A case is never counted as a pass because it was skipped or declined: a declined `Match` case fails, and so does an
//! answered `NotHandled` case. Each case prints `PARITY <label>: <result>` (run with `--nocapture` to collect the table).
//!
//! These are unit tests of the crate, not `tests/native_patch_parity.rs`, because the functions are `pub(crate)` and
//! `lib.rs` (not part of this lane's files) does not export `native_patch`.

use super::*;
use crate::index_tests::common;
use crate::parse::{parse_patch, split_patch_lines};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// One disposable repository. The process-wide test environment (HOME, XDG_CONFIG_HOME, the temporary root with the
/// long path names, the Git executable) is `tests/common`'s, the same for every test of this binary. No configuration is
/// set here: a case that needs one (`core.autocrlf=false` for CRLF in the blobs, for example) sets it itself, so the
/// others run under the machine's own system configuration (Git for Windows: `core.autocrlf=true`).
struct Repo {
    root: PathBuf,
    git: Git,
    _sandbox: common::Sandbox,
}

fn run_git(directory: &Path, args: &[&str], input: Option<&[u8]>) -> Vec<u8> {
    use std::io::Write;
    let mut command = Command::new(common::git_executable());
    command.current_dir(directory).args(args).env("LC_ALL", "C").env("GIT_OPTIONAL_LOCKS", "0");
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
        child.stdin.take().expect("stdin").write_all(input).expect("write to git");
    }
    let output = child.wait_with_output().expect("wait for git");
    assert!(
        output.status.success(),
        "git {} failed ({:?}): {}",
        args.join(" "),
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

impl Repo {
    fn new(name: &str) -> Repo {
        let sandbox = common::Sandbox::new(name);
        let root = sandbox.path(&["repo"]);
        std::fs::create_dir_all(&root).expect("create the repository folder");
        run_git(&root, &["init", "--quiet", "--initial-branch=main"], None);
        let git = common::git();
        Repo { root, git, _sandbox: sandbox }
    }

    /// The largest side the display reads in-process, for the cases that need a small file to be "large".
    fn display_limit(&self, bytes: u64) {
        self.git.set_read_options(ReadOptions { native_patch_byte_limit: bytes, ..ReadOptions::default() });
    }

    /// A repository setting (`git config`), for the cases that need one.
    fn config(&self, key: &str, value: &str) {
        self.run(&["config", key, value]);
    }

    /// CRLF must reach the index and the working files unconverted, whatever the system configuration says.
    fn keep_line_endings(&self) {
        self.config("core.autocrlf", "false");
        self.config("core.safecrlf", "false");
    }

    fn write(&self, relative: &str, content: &[u8]) {
        let full = self.root.join(relative);
        std::fs::create_dir_all(full.parent().expect("a folder")).expect("create the folder");
        std::fs::write(full, content).expect("write the file");
    }

    fn run(&self, args: &[&str]) -> String {
        String::from_utf8_lossy(&run_git(&self.root, args, None)).into_owned()
    }

    /// A Git command that may exit with a failure (a merge that stops at a conflict).
    fn run_allowing_failure(&self, args: &[&str]) {
        let mut command = Command::new(common::git_executable());
        command.current_dir(&self.root).args(args).env("LC_ALL", "C").stdin(Stdio::null());
        command.stdout(Stdio::null()).stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        let _ = command.status().expect("start git");
    }

    fn commit_all(&self) -> String {
        self.run(&["add", "-A"]);
        self.run(&["commit", "--quiet", "--allow-empty", "-m", "base"]);
        self.run(&["rev-parse", "HEAD"]).trim().to_string()
    }

    /// An index entry for a symbolic link without creating one (links need rights or developer mode on Windows).
    fn stage_symlink(&self, path: &str, target: &str) {
        let blob = String::from_utf8(run_git(&self.root, &["hash-object", "-w", "--stdin"], Some(target.as_bytes())))
            .expect("an id")
            .trim()
            .to_string();
        self.run(&["update-index", "--add", "--cacheinfo", &format!("120000,{blob},{path}")]);
    }

    /// An index entry holding `bytes` exactly (no conversion), without touching the working file.
    fn stage_blob(&self, path: &str, bytes: &[u8]) {
        let blob = String::from_utf8(run_git(&self.root, &["hash-object", "-w", "--stdin"], Some(bytes)))
            .expect("an id")
            .trim()
            .to_string();
        self.run(&["update-index", "--add", "--cacheinfo", &format!("100644,{blob},{path}")]);
    }

    fn request(&self, kind: DiffKind, path: &str) -> DiffRequest {
        DiffRequest {
            directory: self.root.clone(),
            path: path.into(),
            old_path: None,
            kind,
            commit: None,
            parent: None,
            ignore_whitespace: false,
            full_context: false,
        }
    }

    fn location(&self) -> RepositoryLocation {
        self.git.open(&self.root).expect("open the checkout")
    }

    /// What `Git::patch` reads today when no native route answers: `git diff` with `display_arguments`.
    fn command_route(&self, request: &DiffRequest) -> Vec<u8> {
        let arguments = crate::display_arguments(request).expect("the arguments");
        let mut command = Command::new(common::git_executable());
        command
            .current_dir(&request.directory)
            .args(["--no-pager", "-c", "color.ui=false", "-c", "core.quotepath=false", "--literal-pathspecs"])
            .args(&arguments)
            .env("LC_ALL", "C")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        let output = command.output().expect("run git diff");
        let allowed: &[i32] = if request.kind == DiffKind::Untracked { &[0, 1] } else { &[0] };
        assert!(
            output.status.code().is_some_and(|code| allowed.contains(&code)),
            "git diff failed ({:?}): {}",
            output.status.code(),
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Expect {
    Match,
    /// Git's output is empty (nothing differs) and the native route must say so with an empty text, which is not the
    /// same as "not handled".
    Empty,
    /// `Match` where Git prints a patch, `Empty` where Git prints nothing: the case is about what Git does with the
    /// content, not about whether there is a difference.
    Same,
    /// Git's patch, except that the text after `@@ ... @@` in the hunk headers may be the default one: a diff driver
    /// (`diff=csharp`) chooses it in Git, and a preview does not reproduce that.
    FunctionText,
    /// The native function must decline. `true`: Git's own output must be non-empty (so an empty answer would be wrong).
    NotHandled(bool),
}

/// Runs one case: `native` is what the function under test answered for `request`.
fn judge(repo: &Repo, label: &str, request: &DiffRequest, native: Option<Vec<u8>>, expect: Expect) {
    let git_bytes = repo.command_route(request);
    let expect = match expect {
        Expect::Same if git_bytes.is_empty() => Expect::Empty,
        Expect::Same => Expect::Match,
        other => other,
    };
    match (native, expect) {
        (Some(text), Expect::Empty) => {
            assert!(git_bytes.is_empty(), "{label}: Git printed {} bytes, the case expected none", git_bytes.len());
            assert!(text.is_empty(), "{label}: Git prints nothing, the native route answered {} bytes", text.len());
            println!("PARITY {label}: match (both empty)");
        }
        (None, Expect::Empty) => {
            println!("PARITY {label}: DECLINED");
            panic!("{label}: expected an empty native answer (Git prints nothing), got 'not handled'");
        }
        (_, Expect::Same) => unreachable!("resolved above"),
        (Some(text), Expect::FunctionText) => {
            let git_text = String::from_utf8_lossy(&git_bytes).into_owned();
            assert_eq!(
                without_function_text(&String::from_utf8_lossy(&text)),
                without_function_text(&git_text),
                "{label}: differs from `git diff` by more than the text after the hunk headers"
            );
            println!("PARITY {label}: match except the function text");
        }
        (None, Expect::FunctionText) => {
            println!("PARITY {label}: DECLINED");
            panic!("{label}: expected an answer with the default function text, got 'not handled'");
        }
        (Some(text), Expect::Match) => {
            assert!(!text.is_empty(), "{label}: the native route answered with an empty text");
            if text != git_bytes {
                println!("PARITY {label}: MISMATCH");
                assert_eq!(
                    String::from_utf8_lossy(&text),
                    String::from_utf8_lossy(&git_bytes),
                    "{label}: bytes differ from `git diff`"
                );
                panic!("{label}: bytes differ from `git diff` (not valid UTF-8 on one side)");
            }
            let git_text = String::from_utf8_lossy(&git_bytes).into_owned();
            let native_lines = parse_patch(&split_patch_lines(&String::from_utf8_lossy(&text), 1024 * 1024));
            let git_lines = parse_patch(&split_patch_lines(&git_text, 1024 * 1024));
            assert_eq!(native_lines, git_lines, "{label}: parsed PatchLine sequences differ");
            println!("PARITY {label}: match ({} bytes, {} lines)", text.len(), git_lines.len());
        }
        (None, Expect::NotHandled(non_empty)) => {
            if non_empty {
                assert!(
                    !git_bytes.is_empty(),
                    "{label}: Git's output is empty, so 'not handled' is not what to assert"
                );
            }
            println!("PARITY {label}: not handled (as expected; Git printed {} bytes)", git_bytes.len());
        }
        (None, Expect::Match) => {
            println!("PARITY {label}: DECLINED");
            panic!("{label}: expected a byte-identical native answer, got 'not handled'");
        }
        (Some(text), Expect::NotHandled(_)) => {
            println!("PARITY {label}: ANSWERED");
            panic!("{label}: expected 'not handled', but the native route answered ({} bytes)", text.len());
        }
    }
}

/// `text` with what follows `@@ -a,b +c,d @@` in every hunk header removed.
fn without_function_text(text: &str) -> String {
    text.split_inclusive('\n')
        .map(|line| match line.strip_prefix("@@ ").and_then(|rest| rest.find(" @@")) {
            Some(close) => format!("{}\n", &line[..3 + close + 3]),
            None => line.to_string(),
        })
        .collect()
}

/// What a route answered: the text, or None where it said it does not reproduce the file. A route that failed or was
/// busy is not a decline: it ends the test.
fn answer(route: Route<Vec<u8>>) -> Option<Vec<u8>> {
    match route {
        Ok(text) => Some(text),
        Err(Stop::Unsupported(reason)) => {
            println!("declined: {reason}");
            None
        }
        Err(other) => panic!("the route failed instead of declining: {other:?}"),
    }
}

fn staged(repo: &Repo, label: &str, request: &DiffRequest, expect: Expect) {
    let native = answer(try_staged_patch(&repo.git, &repo.location(), request, &Purpose::display(&repo.git)));
    judge(repo, &format!("staged/{label}"), request, native, expect);
}

fn untracked(repo: &Repo, label: &str, request: &DiffRequest, expect: Expect) {
    let native = answer(try_untracked_patch(&repo.git, &repo.location(), request, &Purpose::display(&repo.git)));
    judge(repo, &format!("untracked/{label}"), request, native, expect);
}

fn unstaged(repo: &Repo, label: &str, request: &DiffRequest, expect: Expect) {
    let native = answer(try_small_working_patch(&repo.git, &repo.location(), request, &Purpose::display(&repo.git)));
    judge(repo, &format!("unstaged/{label}"), request, native, expect);
}

fn conflicted(repo: &Repo, label: &str, request: &DiffRequest, expect: Expect) {
    let native = answer(try_conflict_patch(&repo.git, &repo.location(), request, &Purpose::display(&repo.git)));
    judge(repo, &format!("conflict/{label}"), request, native, expect);
}

fn committed(repo: &Repo, label: &str, request: &DiffRequest, expect: Expect) {
    let native = answer(try_small_commit_patch(&repo.git, &repo.location(), request, &Purpose::display(&repo.git)));
    judge(repo, &format!("commit/{label}"), request, native, expect);
}

fn lines(count: usize, prefix: &str) -> String {
    (1..=count).map(|n| format!("{prefix} {n}\n")).collect()
}

fn source_lines() -> String {
    let mut text = String::new();
    for n in 1..=24 {
        text.push_str(&format!("fn function_{n}() {{\n    let value = {n};\n    value + 1\n}}\n\n"));
    }
    text
}

// ---------------------------------------------------------------------------------------------------------------
// Staged: HEAD tree against the index.

#[test]
fn staged_added_modified_deleted_text() {
    let repo = Repo::new("staged-basic");
    repo.write("modified.txt", source_lines().as_bytes());
    repo.write("deleted.txt", lines(8, "gone").as_bytes());
    repo.commit_all();
    repo.write("added.txt", lines(5, "new").as_bytes());
    let changed =
        source_lines().replace("let value = 3;", "let value = 33;").replace("let value = 20;", "let value = 2000;");
    repo.write("modified.txt", changed.as_bytes());
    repo.run(&["rm", "--quiet", "deleted.txt"]);
    repo.run(&["add", "-A"]);
    staged(&repo, "added text", &repo.request(DiffKind::Index, "added.txt"), Expect::Match);
    staged(&repo, "modified text (function context)", &repo.request(DiffKind::Index, "modified.txt"), Expect::Match);
    staged(&repo, "deleted text", &repo.request(DiffKind::Index, "deleted.txt"), Expect::Match);
    let mut full = repo.request(DiffKind::Index, "modified.txt");
    full.full_context = true;
    staged(&repo, "modified text, full context", &full, Expect::Match);
}

#[test]
fn staged_ignore_whitespace() {
    let repo = Repo::new("staged-whitespace");
    repo.write("w.txt", b"alpha\nbeta  gamma\ndelta\nepsilon\n");
    repo.write("only.txt", b"one\ntwo three\nfour\n");
    repo.commit_all();
    repo.write("w.txt", b"alpha\nbeta gamma   \ndelta changed\nepsilon\n");
    repo.write("only.txt", b"one\ntwo  three\nfour\n");
    repo.run(&["add", "-A"]);
    let mut request = repo.request(DiffKind::Index, "w.txt");
    request.ignore_whitespace = true;
    staged(&repo, "ignore whitespace, a real change too", &request, Expect::Match);
    let mut only = repo.request(DiffKind::Index, "only.txt");
    only.ignore_whitespace = true;
    staged(&repo, "ignore whitespace, whitespace-only change", &only, Expect::Empty);
}

#[test]
fn staged_empty_files() {
    let repo = Repo::new("staged-empty");
    repo.write("was-empty.txt", b"");
    repo.write("becomes-empty.txt", b"one\ntwo\n");
    repo.write("removed-empty.txt", b"");
    repo.commit_all();
    repo.write("new-empty.txt", b"");
    repo.write("was-empty.txt", b"now text\n");
    repo.write("becomes-empty.txt", b"");
    repo.run(&["rm", "--quiet", "removed-empty.txt"]);
    repo.run(&["add", "-A"]);
    staged(&repo, "empty file added", &repo.request(DiffKind::Index, "new-empty.txt"), Expect::Match);
    staged(&repo, "empty to text", &repo.request(DiffKind::Index, "was-empty.txt"), Expect::Match);
    staged(&repo, "text to empty", &repo.request(DiffKind::Index, "becomes-empty.txt"), Expect::Match);
    staged(&repo, "empty file deleted", &repo.request(DiffKind::Index, "removed-empty.txt"), Expect::Match);
}

#[test]
fn staged_line_endings_and_final_newline() {
    let repo = Repo::new("staged-eol");
    repo.keep_line_endings();
    repo.write("crlf.txt", b"first\r\nsecond\r\nthird\r\n");
    repo.write("no-newline.txt", b"one\ntwo\nthree");
    repo.write("mixed.txt", b"lf\r\ncrlf\nlf again\n");
    repo.commit_all();
    repo.write("crlf.txt", b"first\r\nSECOND\r\nthird\r\nfourth\r\n");
    repo.write("no-newline.txt", b"one\ntwo\nthree\nfour");
    repo.write("mixed.txt", b"lf\r\nCRLF\nlf again\n");
    repo.write("new-crlf.txt", b"a\r\nb\r\n");
    repo.write("new-no-newline.txt", b"only line");
    repo.run(&["add", "-A"]);
    staged(&repo, "CRLF modified", &repo.request(DiffKind::Index, "crlf.txt"), Expect::Match);
    staged(&repo, "no final newline modified", &repo.request(DiffKind::Index, "no-newline.txt"), Expect::Match);
    staged(&repo, "mixed line endings", &repo.request(DiffKind::Index, "mixed.txt"), Expect::Match);
    staged(&repo, "CRLF added", &repo.request(DiffKind::Index, "new-crlf.txt"), Expect::Match);
    staged(&repo, "no final newline added", &repo.request(DiffKind::Index, "new-no-newline.txt"), Expect::Match);
}

#[test]
fn staged_unicode_and_spaces() {
    let repo = Repo::new("staged-unicode");
    repo.write("na\u{ef}ve caf\u{e9} \u{65e5}\u{672c}.txt", b"one\ntwo\n");
    repo.write("sub folder/\u{43f}\u{440}\u{438}\u{43c}\u{435}\u{440}.txt", b"x\ny\n");
    repo.commit_all();
    repo.write("na\u{ef}ve caf\u{e9} \u{65e5}\u{672c}.txt", b"one\ntwo\nthree\n");
    repo.write("sub folder/\u{43f}\u{440}\u{438}\u{43c}\u{435}\u{440}.txt", b"x\nz\n");
    repo.run(&["add", "-A"]);
    staged(
        &repo,
        "unicode name with spaces",
        &repo.request(DiffKind::Index, "na\u{ef}ve caf\u{e9} \u{65e5}\u{672c}.txt"),
        Expect::Match,
    );
    staged(
        &repo,
        "unicode name in a folder with a space",
        &repo.request(DiffKind::Index, "sub folder/\u{43f}\u{440}\u{438}\u{43c}\u{435}\u{440}.txt"),
        Expect::Match,
    );
}

/// Names Git quotes (a double quote, a backslash, a control character) cannot exist on Windows, so this case is
/// not run there: it is reported as not runnable, never as a pass.
#[cfg(not(windows))]
#[test]
fn staged_quoted_path_is_not_handled() {
    let repo = Repo::new("staged-quoted");
    repo.write("quote\"d.txt", b"one\n");
    repo.commit_all();
    repo.write("quote\"d.txt", b"one\ntwo\n");
    repo.run(&["add", "-A"]);
    staged(&repo, "quoted path", &repo.request(DiffKind::Index, "quote\"d.txt"), Expect::NotHandled(true));
}

#[test]
fn staged_rename_and_copy() {
    let repo = Repo::new("staged-rename");
    let body = source_lines();
    repo.write("old-name.txt", body.as_bytes());
    repo.write("original.txt", body.as_bytes());
    repo.commit_all();
    repo.run(&["mv", "old-name.txt", "new-name.txt"]);
    repo.write("new-name.txt", body.replace("let value = 7;", "let value = 77;").as_bytes());
    repo.write("copy.txt", body.as_bytes());
    repo.run(&["add", "-A"]);
    let mut renamed = repo.request(DiffKind::Index, "new-name.txt");
    renamed.old_path = Some("old-name.txt".into());
    staged(&repo, "rename with its old path", &renamed, Expect::Match);
    staged(
        &repo,
        "rename, only the new path asked (Git shows an add)",
        &repo.request(DiffKind::Index, "new-name.txt"),
        Expect::Match,
    );
    staged(&repo, "copy (no -C: Git shows an add)", &repo.request(DiffKind::Index, "copy.txt"), Expect::Match);
    let mut copied = repo.request(DiffKind::Index, "copy.txt");
    copied.old_path = Some("original.txt".into());
    staged(&repo, "copy with an old path", &copied, Expect::NotHandled(false));
}

/// Renames in a staged change and in a commit: the similarity index, the rename header, the two-block fallback below
/// 50 %, mode changes, binary files, names with spaces, and the pairs that are not renames.
#[test]
fn renames_in_staged_changes_and_commits() {
    let repo = Repo::new("renames");
    repo.keep_line_endings();
    let body = source_lines();
    let edited = body.replace("let value = 7;", "let value = 77;");
    let rewritten: String = (1..=60).map(|n| format!("completely different line number {n}\n")).collect();
    repo.write("exact-old.txt", body.as_bytes());
    repo.write("edited-old.txt", body.as_bytes());
    repo.write("rewritten-old.txt", body.as_bytes());
    repo.write("a-mode-old.sh", body.as_bytes());
    repo.write("with space old.txt", body.as_bytes());
    repo.write("binary-old.dat", &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9]);
    repo.write("binary-edited-old.dat", &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]);
    repo.write("empty-old.txt", b"");
    repo.write("dir/one/file.txt", body.as_bytes());
    repo.write("z-late-old.txt", body.as_bytes());
    let parent = repo.commit_all();
    repo.run(&["mv", "exact-old.txt", "exact-new.txt"]);
    repo.run(&["mv", "edited-old.txt", "edited-new.txt"]);
    repo.write("edited-new.txt", edited.as_bytes());
    repo.run(&["mv", "rewritten-old.txt", "rewritten-new.txt"]);
    repo.write("rewritten-new.txt", rewritten.as_bytes());
    repo.run(&["mv", "a-mode-old.sh", "a-mode-new.sh"]);
    repo.run(&["update-index", "--add", "--chmod=+x", "a-mode-new.sh"]);
    repo.run(&["mv", "with space old.txt", "with space new.txt"]);
    repo.run(&["mv", "binary-old.dat", "binary-new.dat"]);
    repo.run(&["mv", "binary-edited-old.dat", "binary-edited-new.dat"]);
    repo.write("binary-edited-new.dat", &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 99]);
    repo.run(&["mv", "empty-old.txt", "empty-new.txt"]);
    std::fs::create_dir_all(repo.root.join("dir/two")).unwrap();
    repo.run(&["mv", "dir/one/file.txt", "dir/two/file.txt"]);
    repo.run(&["mv", "z-late-old.txt", "a-early-new.txt"]);
    repo.run(&["add", "-A"]);
    let pairs = [
        ("exact", "exact-old.txt", "exact-new.txt", Expect::Match),
        ("edited", "edited-old.txt", "edited-new.txt", Expect::Match),
        ("rewritten, below 50 percent", "rewritten-old.txt", "rewritten-new.txt", Expect::Match),
        ("mode change", "a-mode-old.sh", "a-mode-new.sh", Expect::Match),
        ("names with spaces", "with space old.txt", "with space new.txt", Expect::Match),
        ("binary, exact", "binary-old.dat", "binary-new.dat", Expect::Match),
        ("binary, edited", "binary-edited-old.dat", "binary-edited-new.dat", Expect::Match),
        ("empty file", "empty-old.txt", "empty-new.txt", Expect::Match),
        ("moved to another folder", "dir/one/file.txt", "dir/two/file.txt", Expect::Match),
        ("new name sorts first", "z-late-old.txt", "a-early-new.txt", Expect::Match),
    ];
    for (label, old, new, expect) in pairs {
        let mut request = repo.request(DiffKind::Index, new);
        request.old_path = Some(old.into());
        staged(&repo, &format!("rename {label}"), &request, expect);
        let mut ignoring = request.clone();
        ignoring.full_context = true;
        if matches!(expect, Expect::Match) {
            staged(&repo, &format!("rename {label}, full context"), &ignoring, expect);
        }
    }
    let commit = repo.commit_all();
    for (label, old, new, expect) in pairs {
        let mut request = repo.request(DiffKind::Commit, new);
        request.commit = Some(commit.clone());
        request.parent = Some(parent.clone());
        request.old_path = Some(old.into());
        committed(&repo, &format!("rename {label}"), &request, expect);
    }
}

#[test]
fn staged_modes_and_symlinks() {
    let repo = Repo::new("staged-modes");
    repo.write("script.sh", b"#!/bin/sh\necho hi\n");
    repo.write("plain.txt", b"text\n");
    repo.write("exec-and-edit.sh", b"#!/bin/sh\necho one\n");
    repo.commit_all();
    repo.run(&["update-index", "--chmod=+x", "script.sh"]);
    repo.write("exec-and-edit.sh", b"#!/bin/sh\necho two\n");
    repo.run(&["add", "exec-and-edit.sh"]);
    repo.run(&["update-index", "--chmod=+x", "exec-and-edit.sh"]);
    repo.write("new-exec.sh", b"#!/bin/sh\n");
    repo.run(&["add", "new-exec.sh"]);
    repo.run(&["update-index", "--chmod=+x", "new-exec.sh"]);
    repo.stage_symlink("link-new", "plain.txt");
    staged(&repo, "mode-only change", &repo.request(DiffKind::Index, "script.sh"), Expect::Match);
    staged(&repo, "mode change with content change", &repo.request(DiffKind::Index, "exec-and-edit.sh"), Expect::Match);
    staged(&repo, "executable file added", &repo.request(DiffKind::Index, "new-exec.sh"), Expect::Match);
    staged(&repo, "symlink added", &repo.request(DiffKind::Index, "link-new"), Expect::Match);
    repo.run(&["commit", "--quiet", "-m", "modes"]);
    repo.stage_symlink("link-new", "other.txt");
    staged(&repo, "symlink target changed", &repo.request(DiffKind::Index, "link-new"), Expect::Match);
    // File to symlink: Git prints a deletion and an addition for one path (a type change).
    repo.run(&["update-index", "--force-remove", "plain.txt"]);
    repo.stage_symlink("plain.txt", "elsewhere.txt");
    staged(
        &repo,
        "file replaced by a symlink (type change)",
        &repo.request(DiffKind::Index, "plain.txt"),
        Expect::NotHandled(true),
    );
}

#[test]
fn staged_submodule_entry_shows_the_pointer() {
    let repo = Repo::new("staged-gitlink");
    repo.write("a.txt", b"a\n");
    repo.commit_all();
    repo.run(&["update-index", "--add", "--cacheinfo", "160000,1111111111111111111111111111111111111111,vendor/lib"]);
    staged(&repo, "gitlink added", &repo.request(DiffKind::Index, "vendor/lib"), Expect::Match);
}

#[test]
fn staged_binary() {
    let repo = Repo::new("staged-binary");
    repo.write("image.bin", &[0x89, b'P', b'N', b'G', 0, 1, 2, 3, 4, 5]);
    repo.write("text-then-binary.dat", b"was text\n");
    repo.commit_all();
    repo.write("image.bin", &[0x89, b'P', b'N', b'G', 0, 9, 9, 9, 9, 9, 9]);
    repo.write("text-then-binary.dat", &[b'a', 0, b'b']);
    repo.write("new.bin", &[0, 0, 0, 0]);
    repo.run(&["add", "-A"]);
    staged(&repo, "binary modified", &repo.request(DiffKind::Index, "image.bin"), Expect::Match);
    staged(&repo, "binary added", &repo.request(DiffKind::Index, "new.bin"), Expect::Match);
    staged(&repo, "text became binary", &repo.request(DiffKind::Index, "text-then-binary.dat"), Expect::Match);
}

#[test]
fn staged_over_the_limit_is_not_handled() {
    let repo = Repo::new("staged-large");
    repo.display_limit(512 * 1024);
    let big = lines(40_000, "a line that makes the file long enough");
    assert!(big.len() as u64 > 512 * 1024);
    repo.write("big.txt", big.as_bytes());
    repo.commit_all();
    repo.write("big.txt", format!("{big}one more line\n").as_bytes());
    repo.write("big-new.txt", big.as_bytes());
    repo.run(&["add", "-A"]);
    staged(&repo, "over the limit, modified", &repo.request(DiffKind::Index, "big.txt"), Expect::NotHandled(true));
    staged(&repo, "over the limit, added", &repo.request(DiffKind::Index, "big-new.txt"), Expect::NotHandled(true));
}

#[test]
fn staged_unborn_head() {
    let repo = Repo::new("staged-unborn");
    repo.write("first.txt", b"one\ntwo\n");
    repo.write("empty.txt", b"");
    repo.run(&["add", "-A"]);
    staged(&repo, "unborn HEAD, text added", &repo.request(DiffKind::Index, "first.txt"), Expect::Match);
    staged(&repo, "unborn HEAD, empty file added", &repo.request(DiffKind::Index, "empty.txt"), Expect::Match);
}

#[test]
fn staged_intent_to_add_and_unchanged_are_not_handled() {
    let repo = Repo::new("staged-ita");
    repo.write("same.txt", b"same\n");
    repo.commit_all();
    repo.write("ita.txt", b"later\n");
    repo.run(&["add", "-N", "ita.txt"]);
    staged(&repo, "intent to add", &repo.request(DiffKind::Index, "ita.txt"), Expect::NotHandled(false));
    staged(&repo, "nothing staged for the path", &repo.request(DiffKind::Index, "same.txt"), Expect::Empty);
}

// ---------------------------------------------------------------------------------------------------------------
// Untracked: a new file against nothing (`git diff --no-index /dev/null <path>`).

#[test]
fn untracked_text_empty_and_names() {
    let repo = Repo::new("untracked-basic");
    repo.keep_line_endings();
    repo.write("seed.txt", b"seed\n");
    repo.commit_all();
    repo.write("new.txt", lines(7, "new line").as_bytes());
    repo.write("one-line.txt", b"just one\n");
    repo.write("empty.txt", b"");
    repo.write("crlf.txt", b"a\r\nb\r\nc\r\n");
    repo.write("no-newline.txt", b"alpha\nbeta");
    repo.write("na\u{ef}ve \u{65e5}\u{672c}.txt", b"x\ny\n");
    repo.write("sub/deep folder/f.txt", b"deep\n");
    for (label, path) in [
        ("text", "new.txt"),
        ("one line", "one-line.txt"),
        ("empty file", "empty.txt"),
        ("CRLF", "crlf.txt"),
        ("no final newline", "no-newline.txt"),
        ("unicode name", "na\u{ef}ve \u{65e5}\u{672c}.txt"),
        ("name with a folder and a space", "sub/deep folder/f.txt"),
    ] {
        untracked(&repo, label, &repo.request(DiffKind::Untracked, path), Expect::Match);
    }
}

#[test]
fn untracked_binary_unborn_and_limit() {
    let repo = Repo::new("untracked-more");
    repo.display_limit(512 * 1024);
    repo.write("data.bin", &[1, 2, 0, 3, 4]);
    repo.write("text.txt", b"one\n");
    let big = lines(40_000, "a line that makes the file long enough");
    repo.write("big.txt", big.as_bytes());
    untracked(&repo, "binary (unborn HEAD)", &repo.request(DiffKind::Untracked, "data.bin"), Expect::Match);
    untracked(&repo, "text (unborn HEAD)", &repo.request(DiffKind::Untracked, "text.txt"), Expect::Match);
    untracked(&repo, "over the limit", &repo.request(DiffKind::Untracked, "big.txt"), Expect::NotHandled(true));
}

#[cfg(not(windows))]
#[test]
fn untracked_unix_only_cases() {
    use std::os::unix::fs::PermissionsExt;
    let repo = Repo::new("untracked-unix");
    repo.write("seed.txt", b"seed\n");
    repo.commit_all();
    repo.write("run.sh", b"#!/bin/sh\n");
    std::fs::set_permissions(repo.root.join("run.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    repo.write("quote\"d.txt", b"one\n");
    std::os::unix::fs::symlink("seed.txt", repo.root.join("link")).unwrap();
    untracked(&repo, "executable", &repo.request(DiffKind::Untracked, "run.sh"), Expect::Match);
    untracked(&repo, "quoted path", &repo.request(DiffKind::Untracked, "quote\"d.txt"), Expect::NotHandled(true));
    untracked(&repo, "symlink", &repo.request(DiffKind::Untracked, "link"), Expect::NotHandled(true));
}

// ---------------------------------------------------------------------------------------------------------------
// The existing paths, reviewed through the same comparison (not wired differently, only measured).

#[test]
fn existing_unstaged_path() {
    let repo = Repo::new("unstaged");
    repo.display_limit(512 * 1024);
    repo.keep_line_endings();
    repo.write("m.txt", source_lines().as_bytes());
    repo.write("gone.txt", b"one\n");
    repo.write("crlf.txt", b"a\r\nb\r\n");
    repo.write("exec.sh", b"#!/bin/sh\n");
    repo.write("bin.dat", &[1, 0, 2]);
    repo.write("empty.txt", b"");
    repo.write("big.txt", lines(40_000, "a line that makes the file long enough").as_bytes());
    repo.commit_all();
    repo.write("m.txt", source_lines().replace("let value = 5;", "let value = 55;").as_bytes());
    std::fs::remove_file(repo.root.join("gone.txt")).unwrap();
    repo.write("crlf.txt", b"a\r\nB\r\n");
    repo.write("bin.dat", &[1, 0, 3]);
    repo.write("empty.txt", b"now text\n");
    repo.write(
        "big.txt",
        format!("{}one more line\n", lines(40_000, "a line that makes the file long enough")).as_bytes(),
    );
    unstaged(&repo, "modified text", &repo.request(DiffKind::Worktree, "m.txt"), Expect::Match);
    unstaged(&repo, "CRLF modified", &repo.request(DiffKind::Worktree, "crlf.txt"), Expect::Match);
    unstaged(&repo, "deleted in the working tree", &repo.request(DiffKind::Worktree, "gone.txt"), Expect::Match);
    unstaged(&repo, "binary", &repo.request(DiffKind::Worktree, "bin.dat"), Expect::Match);
    unstaged(&repo, "empty file gets text", &repo.request(DiffKind::Worktree, "empty.txt"), Expect::Match);
    unstaged(&repo, "over the limit", &repo.request(DiffKind::Worktree, "big.txt"), Expect::NotHandled(true));
}

#[test]
fn existing_commit_path() {
    let repo = Repo::new("commits");
    repo.write("m.txt", source_lines().as_bytes());
    repo.write("gone.txt", b"one\ntwo\n");
    let root = repo.commit_all();
    repo.write("m.txt", source_lines().replace("let value = 5;", "let value = 55;").as_bytes());
    repo.write("added.txt", b"new\n");
    repo.run(&["rm", "--quiet", "gone.txt"]);
    let second = repo.commit_all();
    let make = |commit: &str, parent: Option<&str>, path: &str| {
        let mut request = repo.request(DiffKind::Commit, path);
        request.commit = Some(commit.to_string());
        request.parent = parent.map(str::to_string);
        request
    };
    committed(&repo, "modified", &make(&second, None, "m.txt"), Expect::Match);
    committed(&repo, "added", &make(&second, None, "added.txt"), Expect::Match);
    committed(&repo, "deleted", &make(&second, None, "gone.txt"), Expect::Match);
    committed(&repo, "root commit (against the empty tree)", &make(&root, None, "m.txt"), Expect::Match);
    committed(&repo, "explicit parent", &make(&second, Some(&root), "m.txt"), Expect::Match);
}

// ---------------------------------------------------------------------------------------------------------------
// Conversion, configuration and attribute cases (review G1: D1, D2 and the parity gaps).

/// Git converts a file on its way into the repository, even for `diff --no-index`: CRLF becomes LF under
/// `core.autocrlf=true|input` and under `text`/`eol` attributes. The native route hashes and diffs raw bytes, so it
/// must decline whenever a carriage return could be converted.
/// Content as written to the working file, and whether the preview parser takes it as text (a lone carriage return is
/// not: Git still prints it, the in-process route declines).
const CONVERSION_CONTENT: [(&str, &[u8], bool); 8] = [
    ("crlf", b"a\r\nb\r\nc\r\n", true),
    ("lf", b"a\nb\nc\n", true),
    ("mixed", b"a\r\nb\nc\r\n", true),
    ("crlf-no-final-newline", b"a\r\nb", true),
    ("blank-crlf-lines", b"\r\n\r\n", true),
    ("nul-and-crlf", b"a\0b\r\n", true),
    ("lone-cr", b"a\r\nb\rc\r\n", false),
    ("crlf-with-tab-and-accents", "d\u{e9}j\u{e0}\tvu\r\nx\r\n".as_bytes(), true),
];

const CONVERSION_ATTRIBUTES: [&str; 9] = [
    "",
    "* text=auto\n",
    "*.txt text\n",
    "*.txt -text\n",
    "*.txt eol=crlf\n",
    "*.txt eol=lf\n",
    "* text=auto eol=crlf\n",
    "* text=auto eol=lf\n",
    "*.txt text=auto\n*.txt -text\n",
];

/// Git converts a working file on its way in (`core.autocrlf`, `text`, `eol`) even for an untracked file: the new
/// file's patch and its blob id are those of the converted content. `native_convert` must give the same, for every
/// content, setting and attribute combination, byte for byte.
#[test]
fn untracked_conversion_matches_git() {
    for autocrlf in ["false", "true", "input"] {
        for attributes in CONVERSION_ATTRIBUTES {
            let repo = Repo::new("untracked-conversion");
            repo.config("core.autocrlf", autocrlf);
            repo.config("core.safecrlf", "false");
            if !attributes.is_empty() {
                repo.write(".gitattributes", attributes.as_bytes());
            }
            repo.write("seed.txt", b"seed\n");
            repo.commit_all();
            for (name, bytes, plain) in CONVERSION_CONTENT {
                repo.write(&format!("{name}.txt"), bytes);
                untracked(
                    &repo,
                    &format!("{name}, core.autocrlf={autocrlf}, attributes {attributes:?}"),
                    &repo.request(DiffKind::Untracked, &format!("{name}.txt")),
                    if plain { Expect::Match } else { Expect::NotHandled(true) },
                );
            }
        }
    }
}

/// The same matrix for an edited tracked file (the index holds what `git add` stored under the same settings).
#[test]
fn unstaged_conversion_matches_git() {
    for autocrlf in ["false", "true", "input"] {
        for attributes in CONVERSION_ATTRIBUTES {
            let repo = Repo::new("unstaged-conversion");
            repo.config("core.autocrlf", autocrlf);
            repo.config("core.safecrlf", "false");
            if !attributes.is_empty() {
                repo.write(".gitattributes", attributes.as_bytes());
            }
            for (name, _, _) in CONVERSION_CONTENT {
                repo.write(&format!("{name}.txt"), b"first\nsecond\nthird\n");
            }
            repo.commit_all();
            for (name, bytes, plain) in CONVERSION_CONTENT {
                repo.write(&format!("{name}.txt"), bytes);
                unstaged(
                    &repo,
                    &format!("{name}, core.autocrlf={autocrlf}, attributes {attributes:?}"),
                    &repo.request(DiffKind::Worktree, &format!("{name}.txt")),
                    if plain { Expect::Same } else { Expect::NotHandled(true) },
                );
            }
        }
    }
}

/// A committed file that already has CRLF in the index is not converted by an `auto` setting (`has_crlf_in_index`):
/// the working side keeps its carriage returns, both for a tracked file and when the index entry is a conflict stage.
#[test]
fn files_with_carriage_returns_in_the_index_are_not_converted() {
    for autocrlf in ["true", "input"] {
        for attributes in ["", "* text=auto\n", "*.txt text\n"] {
            let repo = Repo::new("index-has-cr");
            repo.config("core.autocrlf", "false");
            repo.config("core.safecrlf", "false");
            if !attributes.is_empty() {
                repo.write(".gitattributes", attributes.as_bytes());
            }
            repo.write("kept.txt", b"one\r\ntwo\r\nthree\r\n");
            repo.commit_all();
            repo.config("core.autocrlf", autocrlf);
            repo.write("kept.txt", b"one\r\nTWO\r\nthree\r\n");
            unstaged(
                &repo,
                &format!("CR blob in the index, core.autocrlf={autocrlf}, attributes {attributes:?}"),
                &repo.request(DiffKind::Worktree, "kept.txt"),
                Expect::Same,
            );
        }
    }
}

/// A conflicted file against HEAD (the markers are added lines): modified on both sides, deleted on one, added on both,
/// and with a conversion setting that changes the working file's line endings.
#[test]
fn conflicted_files_against_head() {
    for autocrlf in ["false", "true"] {
        let repo = Repo::new("conflicts");
        repo.config("core.autocrlf", autocrlf);
        repo.config("core.safecrlf", "false");
        repo.write("both.txt", source_lines().as_bytes());
        repo.write("deleted-here.txt", b"one\ntwo\nthree\n");
        repo.write("deleted-there.txt", b"one\ntwo\nthree\n");
        repo.commit_all();
        repo.run(&["checkout", "--quiet", "-b", "other"]);
        repo.write("both.txt", source_lines().replace("let value = 3;", "let value = 33;").as_bytes());
        repo.write("deleted-here.txt", b"one\nTWO\nthree\n");
        repo.run(&["rm", "--quiet", "deleted-there.txt"]);
        repo.write("added-by-both.txt", b"their line\n");
        repo.commit_all();
        repo.run(&["checkout", "--quiet", "main"]);
        repo.write("both.txt", source_lines().replace("let value = 3;", "let value = 3000;").as_bytes());
        repo.run(&["rm", "--quiet", "deleted-here.txt"]);
        repo.write("deleted-there.txt", b"one\ntwo changed\nthree\n");
        repo.write("added-by-both.txt", b"our line\n");
        repo.commit_all();
        repo.run_allowing_failure(&["merge", "--no-edit", "other"]);
        for name in ["both.txt", "deleted-here.txt", "deleted-there.txt", "added-by-both.txt"] {
            let mut request = repo.request(DiffKind::Conflict, name);
            conflicted(&repo, &format!("{name}, core.autocrlf={autocrlf}"), &request, Expect::Same);
            request.full_context = true;
            conflicted(&repo, &format!("{name}, full context, core.autocrlf={autocrlf}"), &request, Expect::Same);
        }
    }
    // A conflict with CRLF markers (the working file was written by the merge as the index blobs are).
    let repo = Repo::new("conflict-crlf");
    repo.config("core.autocrlf", "true");
    repo.config("core.safecrlf", "false");
    repo.write("w.txt", b"a\r\nb\r\nc\r\n");
    repo.commit_all();
    repo.run(&["checkout", "--quiet", "-b", "other"]);
    repo.write("w.txt", b"a\r\nTHEIRS\r\nc\r\n");
    repo.commit_all();
    repo.run(&["checkout", "--quiet", "main"]);
    repo.write("w.txt", b"a\r\nOURS\r\nc\r\n");
    repo.commit_all();
    repo.run_allowing_failure(&["merge", "--no-edit", "other"]);
    conflicted(&repo, "CRLF working file with markers", &repo.request(DiffKind::Conflict, "w.txt"), Expect::Same);
}

/// Unstaged mode changes and executable files (Unix only: Windows has no executable bit to set; reported as not
/// runnable there, never as a pass).
#[cfg(not(windows))]
#[test]
fn unstaged_modes_and_links() {
    use std::os::unix::fs::PermissionsExt;
    let repo = Repo::new("unstaged-modes");
    repo.keep_line_endings();
    repo.write("script.sh", b"#!/bin/sh\necho one\n");
    repo.write("tool.sh", b"#!/bin/sh\necho one\n");
    repo.write("plain.txt", b"text\n");
    repo.commit_all();
    let chmod = |name: &str, mode: u32| {
        std::fs::set_permissions(repo.root.join(name), std::fs::Permissions::from_mode(mode)).unwrap();
    };
    chmod("script.sh", 0o755);
    chmod("tool.sh", 0o755);
    repo.write("tool.sh", b"#!/bin/sh\necho two\n");
    unstaged(&repo, "mode only", &repo.request(DiffKind::Worktree, "script.sh"), Expect::Match);
    unstaged(&repo, "mode and content", &repo.request(DiffKind::Worktree, "tool.sh"), Expect::Match);
    repo.config("core.filemode", "false");
    unstaged(&repo, "mode only, core.filemode=false", &repo.request(DiffKind::Worktree, "script.sh"), Expect::Empty);
    unstaged(
        &repo,
        "mode and content, core.filemode=false",
        &repo.request(DiffKind::Worktree, "tool.sh"),
        Expect::Match,
    );
    // A link where a file was: not made in-process.
    std::fs::remove_file(repo.root.join("plain.txt")).unwrap();
    std::os::unix::fs::symlink("target.txt", repo.root.join("plain.txt")).unwrap();
    unstaged(
        &repo,
        "a link in place of a file",
        &repo.request(DiffKind::Worktree, "plain.txt"),
        Expect::NotHandled(true),
    );
}

/// The staged side is made of blobs, already converted by `git add`: the conversion rules do not matter to it.
#[test]
fn staged_under_conversion_settings() {
    let repo = Repo::new("staged-autocrlf");
    repo.config("core.autocrlf", "true");
    repo.config("core.safecrlf", "false");
    repo.write("seed.txt", b"seed\n");
    repo.commit_all();
    repo.write("crlf.txt", b"a\r\nb\r\n");
    repo.run(&["add", "crlf.txt"]);
    staged(&repo, "CRLF file added, core.autocrlf=true", &repo.request(DiffKind::Index, "crlf.txt"), Expect::Match);
    let attributes = Repo::new("staged-text-auto");
    attributes.keep_line_endings();
    attributes.write(".gitattributes", b"* text=auto\n");
    attributes.write("t.txt", b"one\ntwo\n");
    attributes.commit_all();
    attributes.write("t.txt", b"one\r\nTWO\r\n");
    attributes.run(&["add", "t.txt"]);
    staged(&attributes, "CRLF edit, `* text=auto`", &attributes.request(DiffKind::Index, "t.txt"), Expect::Match);
}

/// The existing unstaged route, with a CRLF working file under `core.autocrlf`: Git's exact bytes (libgit2
/// applies the same conversion), as measured.
#[test]
fn existing_unstaged_path_with_autocrlf() {
    for value in ["true", "input"] {
        let repo = Repo::new("unstaged-autocrlf");
        repo.config("core.autocrlf", value);
        repo.config("core.safecrlf", "false");
        repo.write("crlf.txt", b"a\r\nb\r\nc\r\n");
        repo.commit_all();
        repo.write("crlf.txt", b"a\r\nB\r\nc\r\n");
        unstaged(
            &repo,
            &format!("CRLF working file, core.autocrlf={value}"),
            &repo.request(DiffKind::Worktree, "crlf.txt"),
            Expect::Match,
        );
    }
}

/// `diff.suppressBlankEmpty=true`: Git prints a blank context line as an empty line, libgit2 as a single space. Every
/// native route must decline (the command route forces the option off, see `tests/patch_equivalence.rs`).
#[test]
fn suppress_blank_empty_does_not_change_the_preview() {
    let repo = Repo::new("blank-context");
    repo.config("diff.suppressBlankEmpty", "true");
    repo.write("m.txt", source_lines().as_bytes());
    let root = repo.commit_all();
    repo.write("m.txt", source_lines().replace("let value = 5;", "let value = 55;").as_bytes());
    unstaged(
        &repo,
        "blank context line, suppressBlankEmpty",
        &repo.request(DiffKind::Worktree, "m.txt"),
        Expect::Match,
    );
    repo.run(&["add", "m.txt"]);
    staged(&repo, "blank context line, suppressBlankEmpty", &repo.request(DiffKind::Index, "m.txt"), Expect::Match);
    repo.run(&["commit", "--quiet", "-m", "second"]);
    let second = repo.run(&["rev-parse", "HEAD"]).trim().to_string();
    let mut request = repo.request(DiffKind::Commit, "m.txt");
    request.commit = Some(second);
    request.parent = Some(root);
    committed(&repo, "blank context line, suppressBlankEmpty", &request, Expect::Match);
}

#[test]
fn staged_and_unstaged_changes_of_one_file() {
    let repo = Repo::new("staged-and-unstaged");
    repo.write("m.txt", source_lines().as_bytes());
    repo.commit_all();
    repo.write("m.txt", source_lines().replace("let value = 3;", "let value = 33;").as_bytes());
    repo.run(&["add", "m.txt"]);
    repo.write(
        "m.txt",
        source_lines()
            .replace("let value = 3;", "let value = 33;")
            .replace("let value = 20;", "let value = 200;")
            .as_bytes(),
    );
    staged(
        &repo,
        "the staged half of a file with unstaged edits",
        &repo.request(DiffKind::Index, "m.txt"),
        Expect::Match,
    );
    unstaged(&repo, "the unstaged half of a staged file", &repo.request(DiffKind::Worktree, "m.txt"), Expect::Match);
}

#[test]
fn staged_case_only_rename() {
    let repo = Repo::new("staged-case-rename");
    repo.config("core.ignorecase", "true");
    repo.write("case.txt", source_lines().as_bytes());
    repo.commit_all();
    std::fs::rename(repo.root.join("case.txt"), repo.root.join("tmp-case.txt")).unwrap();
    std::fs::rename(repo.root.join("tmp-case.txt"), repo.root.join("Case.txt")).unwrap();
    repo.run(&["rm", "--cached", "--quiet", "case.txt"]);
    repo.run(&["add", "Case.txt"]);
    staged(&repo, "case-only rename, the new name", &repo.request(DiffKind::Index, "Case.txt"), Expect::Match);
    staged(&repo, "case-only rename, the old name", &repo.request(DiffKind::Index, "case.txt"), Expect::Match);
    let mut pair = repo.request(DiffKind::Index, "Case.txt");
    pair.old_path = Some("case.txt".into());
    // A pair of the two names is an exact rename now: the in-process route answers it as Git does.
    staged(&repo, "case-only rename, both names", &pair, Expect::Match);
}

#[test]
fn staged_gitlink_modified_and_deleted_show_the_pointer() {
    let repo = Repo::new("staged-gitlink-more");
    repo.write("a.txt", b"a\n");
    repo.commit_all();
    repo.run(&["update-index", "--add", "--cacheinfo", "160000,1111111111111111111111111111111111111111,vendor/lib"]);
    repo.run(&["commit", "--quiet", "-m", "with a submodule"]);
    repo.run(&["update-index", "--cacheinfo", "160000,2222222222222222222222222222222222222222,vendor/lib"]);
    staged(&repo, "gitlink modified", &repo.request(DiffKind::Index, "vendor/lib"), Expect::Match);
    repo.run(&["commit", "--quiet", "-m", "moved the submodule"]);
    repo.run(&["update-index", "--force-remove", "vendor/lib"]);
    staged(&repo, "gitlink deleted", &repo.request(DiffKind::Index, "vendor/lib"), Expect::Match);
}

#[test]
fn untracked_full_context_and_ignore_whitespace() {
    let repo = Repo::new("untracked-options");
    repo.write("seed.txt", b"seed\n");
    repo.commit_all();
    repo.write("new.txt", b"one\n  two\n\nfour  \n");
    let mut full = repo.request(DiffKind::Untracked, "new.txt");
    full.full_context = true;
    untracked(&repo, "full context", &full, Expect::Match);
    let mut whitespace = repo.request(DiffKind::Untracked, "new.txt");
    whitespace.ignore_whitespace = true;
    untracked(&repo, "ignore whitespace", &whitespace, Expect::Same);
}

/// `attr.tree` names a tree-ish whose `.gitattributes` Git applies too; libgit2 ignores the setting. With a branch whose
/// `.gitattributes` says `* text=auto`, Git converts a CRLF file and a native answer would not: every route declines
/// (the in-process readers cannot see the tree's rule).
#[test]
fn attr_tree_is_declined() {
    let repo = Repo::new("attr-tree");
    repo.keep_line_endings();
    repo.write("t.txt", b"a\nb\nc\n");
    repo.commit_all();
    repo.run(&["switch", "--quiet", "-c", "attrs"]);
    repo.write(".gitattributes", b"* text=auto\n");
    repo.commit_all();
    repo.run(&["switch", "--quiet", "main"]);
    repo.config("attr.tree", "attrs");
    repo.write("t.txt", b"a\r\nB\r\nc\r\n");
    unstaged(
        &repo,
        "attr.tree names a branch with `* text=auto`",
        &repo.request(DiffKind::Worktree, "t.txt"),
        Expect::NotHandled(true),
    );
    repo.write("new.txt", b"x\r\ny\r\n");
    untracked(
        &repo,
        "attr.tree names a branch with `* text=auto`",
        &repo.request(DiffKind::Untracked, "new.txt"),
        Expect::NotHandled(true),
    );
    repo.run(&["add", "t.txt"]);
    staged(
        &repo,
        "attr.tree names a branch with `* text=auto`",
        &repo.request(DiffKind::Index, "t.txt"),
        Expect::NotHandled(true),
    );
}

/// Holds `path` open without sharing (a read of it fails with a sharing violation) for `hold`, on a thread of its own;
/// returns when the hold is in place.
#[cfg(windows)]
fn hold_file(path: &Path, hold: std::time::Duration) -> std::thread::JoinHandle<()> {
    use std::os::windows::fs::OpenOptionsExt;
    let (held, wait) = std::sync::mpsc::channel();
    let path = path.to_path_buf();
    let thread = std::thread::spawn(move || {
        let file = std::fs::OpenOptions::new().read(true).share_mode(0).open(&path).expect("hold the file");
        held.send(()).expect("say so");
        std::thread::sleep(hold);
        drop(file);
    });
    wait.recv().expect("the hold is in place");
    thread
}

/// A file an antivirus scan or an editor holds for a moment is read a little later, as Git reads it, not shown as "in
/// use": the pauses between the tries cover 300 ms.
#[cfg(windows)]
#[test]
fn a_working_file_held_for_300_ms_is_still_diffed() {
    let repo = Repo::new("held-300");
    repo.write("held.txt", b"one\ntwo\nthree\n");
    repo.commit_all();
    repo.write("held.txt", b"one\n2\nthree\n");
    let request = repo.request(DiffKind::Worktree, "held.txt");
    let thread = hold_file(&repo.root.join("held.txt"), std::time::Duration::from_millis(300));
    let started = std::time::Instant::now();
    let text = try_patch(&repo.git, &repo.location(), &request).expect("the diff answers after the hold ends");
    thread.join().unwrap();
    assert!(text.contains("-two") && text.contains("+2"), "{text}");
    assert!(started.elapsed() < std::time::Duration::from_millis(1500), "{:?}", started.elapsed());
}

/// A file that stays held is `Busy` after about a second, never a hang and never "not supported".
#[cfg(windows)]
#[test]
fn a_working_file_that_stays_held_is_busy_after_about_a_second() {
    let repo = Repo::new("held-long");
    repo.write("held.txt", b"one\ntwo\n");
    repo.commit_all();
    repo.write("held.txt", b"one\n2\n");
    let request = repo.request(DiffKind::Worktree, "held.txt");
    let thread = hold_file(&repo.root.join("held.txt"), std::time::Duration::from_millis(2500));
    let started = std::time::Instant::now();
    let result = try_patch(&repo.git, &repo.location(), &request);
    let waited = started.elapsed();
    thread.join().unwrap();
    assert!(matches!(result, Err(Stop::Busy(_))), "{result:?}");
    assert!(
        waited >= std::time::Duration::from_millis(900) && waited < std::time::Duration::from_millis(2400),
        "{waited:?}"
    );
}

#[path = "native_patch_g2_tests.rs"]
mod g2;

#[path = "native_patch_part2_tests.rs"]
mod part2;

#[path = "native_patch_recheck_tests.rs"]
mod recheck;
