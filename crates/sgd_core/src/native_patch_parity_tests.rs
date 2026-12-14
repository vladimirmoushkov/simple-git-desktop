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
use crate::parse::{parse_patch, split_patch_lines};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Environment {
    root: PathBuf,
    git: PathBuf,
}

/// HOME and XDG_CONFIG_HOME point into a private folder before Git or libgit2 first reads a configuration (the only
/// process-wide change, made once, as `tests/common` does). The system configuration stays as installed.
fn environment() -> &'static Environment {
    static ENVIRONMENT: OnceLock<Environment> = OnceLock::new();
    ENVIRONMENT.get_or_init(|| {
        let temp = std::env::temp_dir();
        // The long form of the folder: a temporary folder named with 8.3 short names (`C:\Users\NAME~1\...`) is not
        // the path Git and libgit2 report, and the in-process routes decline a checkout whose two spellings differ.
        // On Windows `canonicalize` adds the `\\?\` prefix, which is dropped again.
        let temp = std::fs::canonicalize(&temp).unwrap_or(temp);
        let temp = match temp.to_str().and_then(|text| text.strip_prefix(r"\\?\")) {
            Some(plain) if !plain.starts_with("UNC\\") => PathBuf::from(plain),
            _ => temp,
        };
        let root = temp.join(format!("simplegit-nativepatch-{}", std::process::id()));
        let home = root.join("home");
        std::fs::create_dir_all(home.join(".config").join("git")).expect("create the test home");
        std::fs::write(
            home.join(".gitconfig"),
            "[user]\n\tname = Patch Parity\n\temail = parity@example.com\n[init]\n\tdefaultBranch = main\n\
             [gc]\n\tauto = 0\n[maintenance]\n\tauto = false\n",
        )
        .expect("write the test .gitconfig");
        // SAFETY: runs once, before this module starts Git or reads a configuration.
        unsafe {
            std::env::set_var("HOME", &home);
            std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
            std::env::set_var("GIT_TERMINAL_PROMPT", "0");
        }
        let git = match std::env::var_os("SIMPLE_GIT_DESKTOP_TEST_GIT").filter(|v| !v.is_empty()) {
            Some(chosen) => PathBuf::from(chosen),
            None => {
                Git::find().expect("Git is required for these tests (it is the oracle).").executable.as_ref().clone()
            }
        };
        Environment { root, git }
    })
}

fn clear_read_only(path: &Path) {
    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.flatten() {
            let p = entry.path();
            if let Ok(meta) = std::fs::symlink_metadata(&p) {
                let mut permissions = meta.permissions();
                #[allow(clippy::permissions_set_readonly_false)]
                permissions.set_readonly(false);
                let _ = std::fs::set_permissions(&p, permissions);
                if meta.is_dir() {
                    clear_read_only(&p);
                }
            }
        }
    }
}

fn try_delete(path: &Path) {
    for _ in 0..5 {
        if !path.exists() {
            return;
        }
        clear_read_only(path);
        if std::fs::remove_dir_all(path).is_ok() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

struct Repo {
    root: PathBuf,
    git: Git,
}

impl Drop for Repo {
    fn drop(&mut self) {
        try_delete(&self.root);
    }
}

fn run_git(directory: &Path, args: &[&str], input: Option<&[u8]>) -> Vec<u8> {
    use std::io::Write;
    let mut command = Command::new(&environment().git);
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
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let root = environment().root.join(format!("{name}-{}", COUNTER.fetch_add(1, Ordering::Relaxed) + 1));
        std::fs::create_dir_all(&root).expect("create the repository folder");
        run_git(&root, &["init", "--quiet", "--initial-branch=main"], None);
        run_git(&root, &["config", "core.autocrlf", "false"], None);
        run_git(&root, &["config", "core.safecrlf", "false"], None);
        let git = Git::with_executable(environment().git.clone());
        // Where Git reads its configuration is known before the first read, so the in-process routes are allowed.
        git.locations().confirmed();
        Repo { root, git }
    }

    fn write(&self, relative: &str, content: &[u8]) {
        let full = self.root.join(relative);
        std::fs::create_dir_all(full.parent().expect("a folder")).expect("create the folder");
        std::fs::write(full, content).expect("write the file");
    }

    fn run(&self, args: &[&str]) -> String {
        String::from_utf8_lossy(&run_git(&self.root, args, None)).into_owned()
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

    /// What `Git::patch` reads today when no native route answers: `git diff` with `patch_arguments`.
    fn command_route(&self, request: &DiffRequest) -> Vec<u8> {
        let arguments = crate::patch_arguments(request).expect("the arguments");
        let mut command = Command::new(&environment().git);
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
    /// The native function must decline. `true`: Git's own output must be non-empty (so an empty answer would be wrong).
    NotHandled(bool),
}

/// Runs one case: `native` is what the function under test answered for `request`.
fn judge(repo: &Repo, label: &str, request: &DiffRequest, native: Option<String>, expect: Expect) {
    let git_bytes = repo.command_route(request);
    match (native, expect) {
        (Some(text), Expect::Match) => {
            assert!(!text.is_empty(), "{label}: the native route answered with an empty text");
            if text.as_bytes() != git_bytes.as_slice() {
                println!("PARITY {label}: MISMATCH");
                assert_eq!(text, String::from_utf8_lossy(&git_bytes), "{label}: bytes differ from `git diff`");
                panic!("{label}: bytes differ from `git diff` (not valid UTF-8 on one side)");
            }
            let git_text = String::from_utf8_lossy(&git_bytes).into_owned();
            let native_lines = parse_patch(&split_patch_lines(&text, 1024 * 1024));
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

fn staged(repo: &Repo, label: &str, request: &DiffRequest, expect: Expect) {
    let native = try_staged_patch(&repo.git, &repo.location(), request);
    judge(repo, &format!("staged/{label}"), request, native, expect);
}

fn untracked(repo: &Repo, label: &str, request: &DiffRequest, expect: Expect) {
    let native = try_untracked_patch(&repo.git, &repo.location(), request);
    judge(repo, &format!("untracked/{label}"), request, native, expect);
}

fn unstaged(repo: &Repo, label: &str, request: &DiffRequest, expect: Expect) {
    let native = try_small_working_patch(&repo.git, &repo.location(), request);
    judge(repo, &format!("unstaged/{label}"), request, native, expect);
}

fn committed(repo: &Repo, label: &str, request: &DiffRequest, expect: Expect) {
    let native = try_small_commit_patch(&repo.git, &repo.location(), request);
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
    staged(&repo, "ignore whitespace, whitespace-only change", &only, WHITESPACE_ONLY);
}

/// Whitespace-only change with `-w`: Git prints nothing, which the in-process route does not reproduce: it declines.
const WHITESPACE_ONLY: Expect = Expect::NotHandled(false);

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
    staged(&repo, "rename with its old path", &renamed, Expect::NotHandled(true));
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
fn staged_submodule_entry_is_not_handled() {
    let repo = Repo::new("staged-gitlink");
    repo.write("a.txt", b"a\n");
    repo.commit_all();
    repo.run(&["update-index", "--add", "--cacheinfo", "160000,1111111111111111111111111111111111111111,vendor/lib"]);
    staged(&repo, "gitlink added", &repo.request(DiffKind::Index, "vendor/lib"), Expect::NotHandled(true));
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
    let big = lines(40_000, "a line that makes the file long enough");
    assert!(big.len() as u64 > NATIVE_PATCH_BYTE_LIMIT);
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
    staged(&repo, "nothing staged for the path", &repo.request(DiffKind::Index, "same.txt"), Expect::NotHandled(false));
}

// ---------------------------------------------------------------------------------------------------------------
// Untracked: a new file against nothing (`git diff --no-index /dev/null <path>`).

#[test]
fn untracked_text_empty_and_names() {
    let repo = Repo::new("untracked-basic");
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
    unstaged(
        &repo,
        "deleted in the working tree",
        &repo.request(DiffKind::Worktree, "gone.txt"),
        Expect::NotHandled(true),
    );
    unstaged(&repo, "binary", &repo.request(DiffKind::Worktree, "bin.dat"), Expect::NotHandled(true));
    unstaged(&repo, "empty file gets text", &repo.request(DiffKind::Worktree, "empty.txt"), Expect::NotHandled(true));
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
