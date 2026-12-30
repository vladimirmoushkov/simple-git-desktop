//! The built-in engine (`Git::native`) reads every comparison without a Git program, and what it reads is what `git
//! diff` prints (spec section 6, "Task 2. Comparison and line identity"). One fixture with a change of every kind a
//! Changes list or a History selection can ask about: each request is read by the built-in engine and by the Git program,
//! and the lines must be equal. The built-in engine's instance must record no
//! Git attempt, and the export of the same requests must equal what `git diff` writes, byte for byte.
//!
//! A request the built-in engine does not make is `Unsupported` with a reason and never an empty diff: those cases are
//! listed by name and counted, so a case that stops being answered shows as a failure here and not as a lost row.

mod common;

use common::{Sandbox, oracle, run, run_input};
use sgd_core::{Cancel, DiffKind, DiffRequest, FileText, Git, PatchLine, ReadOptions, RepositoryLocation, unsupported};
use std::path::{Path, PathBuf};
use std::process::Stdio;

struct World {
    _sandbox: Sandbox,
    path: PathBuf,
    native: Git,
    location: RepositoryLocation,
}

fn world(name: &str, build: impl FnOnce(&Sandbox, &Path)) -> World {
    let sandbox = Sandbox::new(name);
    let path = sandbox.init("repo");
    build(&sandbox, &path);
    common::git_executable(); // the shared test environment first
    let native = common::native(Vec::new());
    let location = native.open(&path).expect("open the checkout");
    World { _sandbox: sandbox, path, native, location }
}

fn request(world: &World, path: &str, kind: DiffKind) -> DiffRequest {
    DiffRequest {
        directory: world.location.worktree_path.clone().expect("a checkout"),
        path: path.into(),
        old_path: None,
        kind,
        commit: None,
        parent: None,
        ignore_whitespace: false,
        full_context: false,
    }
}

fn commit_request(world: &World, path: &str, commit: &str, parent: Option<&str>) -> DiffRequest {
    let mut request = request(world, path, DiffKind::Commit);
    request.commit = Some(commit.into());
    request.parent = parent.map(String::from);
    request
}

/// Cases of the sparse checkout where the side asked about holds no change.
const NOTHING_SHOWN: [&str; 3] = [
    "a staged file in the cone, working folder",
    "a collapsed folder's file, staged side",
    "a deeper file, staged side",
];

/// Both engines read `request`; the lines must be equal and the built-in engine must have started nothing.
fn same(world: &World, label: &str, request: &DiffRequest) -> Vec<PatchLine> {
    let expected = oracle::patch(request).unwrap_or_else(|e| panic!("{label}: {e}"));
    // Where there is nothing to show, the case says so; anywhere else two empty sides would compare nothing.
    let nothing = label.contains("(nothing)") || NOTHING_SHOWN.contains(&label);
    assert_eq!(expected.is_empty(), nothing, "{label}: what Git shows");
    let lines = world.native.patch(&world.location, request).unwrap_or_else(|e| panic!("{label}: native: {e:#}"));
    assert_eq!(lines, expected, "{label}: the lines differ from `git diff` ({request:?})");
    assert!(world.native.cli_attempts().is_empty(), "{label}: a Git program was asked for");
    assert_eq!(world.native.last_route("patch"), Some("native"), "{label}");
    // The export: the bytes Git writes.
    let mut exported = Vec::new();
    world.native.export_patch(&world.location, request, &mut exported, Some(&Cancel::new())).expect(label);
    let by_git = oracle::diff(request, false).unwrap_or_else(|e| panic!("{label}: export by git: {e}"));
    assert_eq!(String::from_utf8_lossy(&exported), String::from_utf8_lossy(&by_git), "{label}: the export differs");
    assert!(world.native.cli_attempts().is_empty(), "{label}: the export asked for a Git program");
    lines
}

fn text(n: usize) -> String {
    (1..=n).map(|i| format!("line {i}\n")).collect()
}

fn git_allow_failure(directory: &Path, args: &[&str]) {
    let status = common::command()
        .current_dir(directory)
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("start git");
    let _ = status;
}

#[test]
fn changes_comparisons_are_read_without_git() {
    let world = world("native_changes", |sandbox, path| {
        sandbox.write(path, "edited.txt", &text(30));
        sandbox.write(path, "staged.txt", &text(30));
        sandbox.write(path, "both.txt", &text(30));
        sandbox.write(path, "gone.txt", &text(5));
        sandbox.write(path, "removed.txt", &text(5));
        sandbox.write(path, "sub dir/with space.txt", &text(6));
        sandbox.write(path, "binary.dat", "x");
        std::fs::write(path.join("binary.dat"), [1u8, 0, 2, 3]).unwrap();
        sandbox.commit(path, "base");
        sandbox.write(path, "edited.txt", &text(30).replace("line 15\n", "line fifteen\n"));
        sandbox.write(path, "staged.txt", &text(30).replace("line 3\n", "line three\n"));
        sandbox.write(path, "both.txt", &text(30).replace("line 4\n", "line four\n"));
        run(path, &["add", "staged.txt", "both.txt"]);
        sandbox.write(
            path,
            "both.txt",
            &text(30).replace("line 4\n", "line four\n").replace("line 25\n", "line 25!\n"),
        );
        sandbox.write(path, "added.txt", "brand new\n");
        run(path, &["add", "added.txt"]);
        run(path, &["rm", "--quiet", "removed.txt"]);
        std::fs::remove_file(path.join("gone.txt")).unwrap();
        sandbox.write(path, "sub dir/with space.txt", &text(6).replace("line 2\n", "line 2 changed\n"));
        std::fs::write(path.join("binary.dat"), [1u8, 0, 2, 4]).unwrap();
        sandbox.write(path, "untracked.txt", "one\ntwo\n");
        sandbox.write(path, "empty.txt", "");
        sandbox.write(path, "nested/untracked too.txt", "x\n");
    });
    let cases: [(&str, DiffKind, &str); 14] = [
        ("unstaged edit", DiffKind::Worktree, "edited.txt"),
        ("staged edit", DiffKind::Index, "staged.txt"),
        ("staged part of a file edited again", DiffKind::Index, "both.txt"),
        ("unstaged part of a file staged before", DiffKind::Worktree, "both.txt"),
        ("staged add", DiffKind::Index, "added.txt"),
        ("staged delete", DiffKind::Index, "removed.txt"),
        ("unstaged delete", DiffKind::Worktree, "gone.txt"),
        ("a name with a space in a folder with one", DiffKind::Worktree, "sub dir/with space.txt"),
        ("binary", DiffKind::Worktree, "binary.dat"),
        ("untracked", DiffKind::Untracked, "untracked.txt"),
        ("untracked empty", DiffKind::Untracked, "empty.txt"),
        ("untracked in a new folder", DiffKind::Untracked, "nested/untracked too.txt"),
        ("an unchanged staged path (nothing)", DiffKind::Index, "edited.txt"),
        ("an unchanged unstaged path (nothing)", DiffKind::Worktree, "staged.txt"),
    ];
    for (label, kind, path) in cases {
        let mut request = request(&world, path, kind);
        same(&world, label, &request);
        request.full_context = true;
        same(&world, &format!("{label}, full context"), &request);
        request.full_context = false;
        request.ignore_whitespace = true;
        if kind != DiffKind::Untracked {
            same(&world, &format!("{label}, ignoring white space"), &request);
        }
    }
    // The first lines of a patch are not an empty answer: a real change has rows.
    let rows = same(&world, "rows", &request(&world, "edited.txt", DiffKind::Worktree));
    assert!(rows.len() > 5);
}

#[test]
fn history_stash_and_conflict_comparisons_are_read_without_git() {
    let world = world("native_history", |sandbox, path| {
        sandbox.write(path, "m.txt", &text(40));
        sandbox.write(path, "other.txt", &text(5));
        sandbox.commit(path, "root");
        run(path, &["checkout", "--quiet", "-b", "side"]);
        sandbox.write(path, "m.txt", &text(40).replace("line 3\n", "side three\n"));
        sandbox.write(path, "side-only.txt", "side\n");
        sandbox.commit(path, "side change");
        run(path, &["checkout", "--quiet", "main"]);
        sandbox.write(path, "m.txt", &text(40).replace("line 30\n", "main thirty\n"));
        sandbox.write(path, "main-only.txt", "main\n");
        sandbox.commit(path, "main change");
        run(path, &["merge", "--quiet", "--no-edit", "side"]);
        // A stash with a tracked change and an untracked file.
        sandbox.write(path, "other.txt", &text(5).replace("line 2\n", "stashed\n"));
        sandbox.write(path, "stashed-untracked.txt", "u\n");
        run(path, &["stash", "push", "--quiet", "--include-untracked", "-m", "work"]);
        // A conflict on another branch.
        run(path, &["checkout", "--quiet", "-b", "conflicting", "HEAD~2"]);
        sandbox.write(path, "m.txt", &text(40).replace("line 3\n", "conflicting three\n"));
        sandbox.commit(path, "conflicting");
        git_allow_failure(path, &["merge", "--no-edit", "side"]);
    });
    let id = |spec: &str| run(&world.path, &["rev-parse", spec]).trim().to_string();
    let (merge, first_parent, second_parent) = (id("main"), id("main^1"), id("main^2"));
    let root = id("main~2");
    let stash = id("refs/stash");
    let (stash_base, stash_untracked) = (id("refs/stash^1"), id("refs/stash^3"));

    same(&world, "a commit against its only parent", &commit_request(&world, "m.txt", &first_parent, Some(&root)));
    same(&world, "a commit with no parent given (one parent)", &commit_request(&world, "m.txt", &first_parent, None));
    same(&world, "a root commit", &commit_request(&world, "m.txt", &root, None));
    same(&world, "a merge against its first parent", &commit_request(&world, "m.txt", &merge, Some(&first_parent)));
    same(&world, "a merge against its second parent", &commit_request(&world, "m.txt", &merge, Some(&second_parent)));
    same(
        &world,
        "a file the merge brought from the second parent",
        &commit_request(&world, "side-only.txt", &merge, Some(&first_parent)),
    );
    same(&world, "a stash's tracked file", &commit_request(&world, "other.txt", &stash, Some(&stash_base)));
    same(&world, "a stash's untracked file", &commit_request(&world, "stashed-untracked.txt", &stash_untracked, None));
    let mut full = commit_request(&world, "m.txt", &merge, Some(&second_parent));
    full.full_context = true;
    same(&world, "a merge, full context", &full);

    let conflicted = request(&world, "m.txt", DiffKind::Conflict);
    let lines = same(&world, "a conflicted file against HEAD (markers are added lines)", &conflicted);
    assert!(lines.iter().any(|line| line.text.contains("<<<<<<<")), "the markers are rows");
}

#[test]
fn files_above_the_byte_budget_are_still_made_without_git() {
    let world = world("native_unsupported", |sandbox, path| {
        sandbox.write(path, "big.txt", &text(60_000));
        sandbox.write(path, "huge.txt", &text(450_000));
        sandbox.write(path, "ok.txt", "a\n");
        sandbox.commit(path, "base");
        sandbox.write(path, "big.txt", &text(60_000).replace("line 5\n", "line five\n"));
        sandbox.write(path, "huge.txt", &text(450_000).replace("line 5\n", "line five\n"));
        sandbox.write(path, "ok.txt", "b\n");
    });
    // The byte limit of the options is Git-process budget: without a Git program the file has nowhere else to go, so a text
    // file above it is compared here (up to core.bigFileThreshold) and equals `git diff`, for the display and for an export.
    world.native.set_read_options(ReadOptions { native_patch_byte_limit: 512 * 1024, ..ReadOptions::default() });
    same(&world, "control", &request(&world, "ok.txt", DiffKind::Worktree));
    for name in ["big.txt", "huge.txt"] {
        let lines = same(&world, name, &request(&world, name, DiffKind::Worktree));
        assert!(lines.len() > 5, "{name}: no rows");
    }
    world.native.set_read_options(ReadOptions::default());
    same(&world, "a 660 KB text file under the default limit", &request(&world, "big.txt", DiffKind::Worktree));
}

#[test]
fn an_export_stops_when_cancelled_and_when_the_destination_fails() {
    let world = world("native_export", |sandbox, path| {
        sandbox.write(path, "f.txt", &text(2000));
        sandbox.commit(path, "base");
        sandbox.write(path, "f.txt", &text(2000).replace("line ", "LINE "));
    });
    let request = request(&world, "f.txt", DiffKind::Worktree);
    // Cancelled before it starts: nothing is written.
    let cancel = Cancel::new();
    cancel.cancel();
    let mut written = Vec::new();
    let error =
        world.native.export_patch(&world.location, &request, &mut written, Some(&cancel)).expect_err("cancelled");
    assert!(sgd_core::is_cancelled(&error), "{error:#}");
    assert!(written.is_empty());
    // A destination that fails after some bytes: the error is the destination's.
    struct Failing(usize);
    impl std::io::Write for Failing {
        fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
            if self.0 == 0 {
                return Err(std::io::Error::other("the disk is full"));
            }
            let taken = buffer.len().min(self.0);
            self.0 -= taken;
            Ok(taken)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let error = world
        .native
        .export_patch(&world.location, &request, &mut Failing(1000), None)
        .expect_err("the destination fails");
    assert!(format!("{error:#}").contains("the disk is full"), "{error:#}");
    assert!(world.native.cli_attempts().is_empty());
}

/// Git's automatic abbreviation grows with the object count (2^16 objects -> 9 digits). A staged change, an untracked file
/// (the zero id's abbreviation) and an unstaged change in such a repository must print the same `index` line as Git.
#[test]
fn abbreviations_in_a_large_repository_match_git_for_every_kind() {
    let world = world("native_large_abbreviation", |sandbox, path| {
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
        run_input(path, &stream, &["fast-import", "--quiet"]);
        run(path, &["reset", "--quiet", "--hard", "main"]);
        sandbox.write(path, "objects/0/5.txt", "five staged\n");
        run(path, &["add", "objects/0/5.txt"]);
        sandbox.write(path, "objects/0/6.txt", "six edited\n");
        sandbox.write(path, "objects/1/7.txt", "seven staged\n");
        run(path, &["add", "objects/1/7.txt"]);
        sandbox.write(path, "objects/1/7.txt", "seven staged and edited\n");
        sandbox.write(path, "fresh.txt", "untracked\n");
        sandbox.write(path, "added.txt", "added\n");
        run(path, &["add", "added.txt"]);
    });
    let mut widest = 0;
    for (path, kind) in [
        ("objects/0/5.txt", DiffKind::Index),
        ("added.txt", DiffKind::Index),
        ("objects/0/6.txt", DiffKind::Worktree),
        ("objects/1/7.txt", DiffKind::Worktree),
        ("fresh.txt", DiffKind::Untracked),
    ] {
        let lines = same(&world, path, &request(&world, path, kind));
        let index = lines
            .iter()
            .find(|line| line.text.starts_with("index "))
            .unwrap_or_else(|| panic!("{path}: no index line"));
        let ids = index.text["index ".len()..].split(' ').next().unwrap();
        let (old, new) = ids.split_once("..").unwrap();
        assert_eq!(old.len(), new.len(), "{path}: {}", index.text);
        widest = widest.max(old.len());
    }
    assert!(widest >= 9, "the fixture is not large enough to lengthen the abbreviation ({widest})");
}

/// `core.safecrlf=true` makes `git add` refuse a conversion that would not round-trip, but `git diff` only warns and
/// prints the patch: the built-in engine prints the same lines and the same export, without a Git program.
#[test]
fn core_safecrlf_true_does_not_change_the_patch() {
    let world = world("native_safecrlf", |sandbox, path| {
        sandbox.write(path, "a.txt", "one\ntwo\n");
        sandbox.commit(path, "base");
        run(path, &["config", "core.autocrlf", "true"]);
        run(path, &["config", "core.safecrlf", "true"]);
        sandbox.write(path, "a.txt", "one\ntwo\nthree\n");
    });
    let request = request(&world, "a.txt", DiffKind::Worktree);
    let lines = same(&world, "safecrlf=true", &request);
    assert!(!lines.is_empty());
}

/// The older `crlf` attribute, which counts where `text` says nothing, and a word for `text` that Git does not know: the edited
/// file is compared as Git stores it.
#[test]
fn a_diff_follows_the_older_crlf_attribute_and_passes_over_unknown_words() {
    let world = world("native_older_attribute", |sandbox, path| {
        sandbox.write(
            path,
            ".gitattributes",
            "a.txt crlf\nb.txt -crlf\nc.txt crlf=input\nd.txt crlf=auto\ne.txt text=other\nf.txt text=other crlf\n\
             g.txt -crlf eol=lf\nh.txt -text crlf\n",
        );
        for name in ["a", "b", "c", "d", "e", "f", "g", "h"] {
            sandbox.write(path, &format!("{name}.txt"), "one\ntwo\n");
        }
        sandbox.commit(path, "base");
        for name in ["a", "b", "c", "d", "e", "f", "g", "h"] {
            sandbox.write_bytes(path, &format!("{name}.txt"), b"one\r\ntwo\r\nthree\r\n");
        }
    });
    for name in ["a", "b", "c", "d", "e", "f", "g", "h"] {
        let request = request(&world, &format!("{name}.txt"), DiffKind::Worktree);
        assert!(!same(&world, name, &request).is_empty());
    }
}

/// A `core.eol` that Git passes over, and `working-tree-encoding` in each form: only the one without a value is refused, which
/// stops Git, too.
#[test]
fn a_diff_goes_on_where_git_does_and_names_an_encoding_without_a_value() {
    for (number, line) in ["eol = banana", "eol", "eol = \"\""].into_iter().enumerate() {
        let world = world(&format!("native_eol_word_{number}"), |sandbox, path| {
            sandbox.write(path, ".gitattributes", "* text\n");
            sandbox.write(path, "a.txt", "one\ntwo\n");
            sandbox.commit(path, "base");
            sandbox.write_bytes(path, "a.txt", b"one\r\ntwo\r\nthree\r\n");
            let config = path.join(".git").join("config");
            let text = std::fs::read_to_string(&config).unwrap();
            std::fs::write(&config, format!("{text}[core]\n\t{line}\n")).unwrap();
        });
        assert!(!same(&world, line, &request(&world, "a.txt", DiffKind::Worktree)).is_empty());
    }
    let world = world("native_encoding_forms", |sandbox, path| {
        sandbox.write(
            path,
            ".gitattributes",
            "a.txt working-tree-encoding=\nb.txt -working-tree-encoding\nc.txt !working-tree-encoding\n\
             d.txt working-tree-encoding\ne.txt working-tree-encoding=UTF-8\nf.txt ident=x\ng.txt filter\n",
        );
        for name in ["a", "b", "c", "e", "f", "g"] {
            sandbox.write(path, &format!("{name}.txt"), "one\n");
        }
        sandbox.commit(path, "base");
        for name in ["a", "b", "c", "d", "e", "f", "g"] {
            sandbox.write(path, &format!("{name}.txt"), "one\ntwo $Id$\n");
        }
    });
    for name in ["a", "b", "c", "e", "f", "g"] {
        assert!(!same(&world, name, &request(&world, &format!("{name}.txt"), DiffKind::Worktree)).is_empty());
    }
    let request = request(&world, "d.txt", DiffKind::Untracked);
    oracle::patch(&request).expect_err("Git stops");
    let error = world.native.patch(&world.location, &request).expect_err("refused");
    assert!(format!("{error:#}").contains("names no encoding"), "{error:#}");
}

/// The user's `diff.suppressBlankEmpty=true` is part of an exported patch (the file a user sends on): the built-in
/// engine writes what Git writes, and the displayed patch does not depend on it.
#[test]
fn an_export_keeps_diff_suppress_blank_empty() {
    let world = world("native_suppress_blank_empty", |sandbox, path| {
        run(path, &["config", "diff.suppressBlankEmpty", "true"]);
        let text: String =
            (1..=12).map(|n| if n % 4 == 0 { "\n".to_string() } else { format!("line {n}\n") }).collect();
        sandbox.write(path, "m.txt", &text);
        sandbox.commit(path, "base");
        sandbox.write(path, "m.txt", &text.replace("line 2\n", "line two\n"));
    });
    let request = request(&world, "m.txt", DiffKind::Worktree);
    let mut exported = Vec::new();
    world.native.export_patch(&world.location, &request, &mut exported, None).expect("export");
    let by_git = oracle::diff(&request, false).expect("export by git");
    assert_eq!(String::from_utf8_lossy(&exported), String::from_utf8_lossy(&by_git));
    assert!(!String::from_utf8_lossy(&exported).contains("\n \n"), "the user's setting is kept in the export");
    assert!(world.native.cli_attempts().is_empty());
    // The display never depends on it: the lines equal Git's with the option forced off, and are answered in-process.
    let lines = world.native.patch(&world.location, &request).expect("the display is answered");
    assert!(!lines.is_empty());
    assert_eq!(lines, oracle::patch(&request).unwrap());
    assert!(world.native.cli_attempts().is_empty());
}

/// A name Git writes in quotes is shown with the header Git prints (the names cannot exist on Windows, so the case runs
/// on macOS and Linux).
#[cfg(not(windows))]
#[test]
fn a_name_git_quotes_is_shown_with_gits_header() {
    let world = world("native_quoted_name", |sandbox, path| {
        sandbox.write(path, "quote\"d.txt", "one\n");
        sandbox.commit(path, "base");
        sandbox.write(path, "quote\"d.txt", "one\ntwo\n");
    });
    let lines = same(&world, "a quoted name", &request(&world, "quote\"d.txt", DiffKind::Worktree));
    assert!(lines[0].text.contains(r#""a/quote\"d.txt""#), "{lines:?}");
}

/// A working file that another program holds open exclusively is "try again" (`Busy`), never "not supported", and the
/// reason is what the system said.
#[cfg(windows)]
#[test]
fn a_locked_working_file_is_busy_and_not_unsupported() {
    use std::os::windows::fs::OpenOptionsExt;
    let world = world("native_locked_file", |sandbox, path| {
        sandbox.write(path, "m.txt", &text(20));
        sandbox.commit(path, "base");
        sandbox.write(path, "m.txt", &text(20).replace("line 2\n", "line two\n"));
    });
    let request = request(&world, "m.txt", DiffKind::Worktree);
    let held =
        std::fs::OpenOptions::new().read(true).share_mode(0).open(world.path.join("m.txt")).expect("hold the file");
    let error = world.native.patch(&world.location, &request).expect_err("the file is held");
    assert!(unsupported(&error).is_none(), "a held file is not 'not supported': {error:#}");
    let busy = sgd_core::busy(&error).expect("Busy");
    assert!(busy.reason.contains("m.txt"), "{busy:?}");
    drop(held);
    world.native.patch(&world.location, &request).expect("the file is free again");
}

/// A working file that cannot be read (no permission) is that error, with the real reason.
#[cfg(unix)]
#[test]
fn an_unreadable_working_file_is_its_own_error() {
    use std::os::unix::fs::PermissionsExt;
    let world = world("native_unreadable_file", |sandbox, path| {
        sandbox.write(path, "m.txt", &text(20));
        sandbox.commit(path, "base");
        sandbox.write(path, "m.txt", &text(20).replace("line 2\n", "line two\n"));
    });
    let file = world.path.join("m.txt");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).expect("remove the rights");
    if std::fs::File::open(&file).is_ok() {
        return; // running as a user the mode does not stop
    }
    let error = world.native.patch(&world.location, &request(&world, "m.txt", DiffKind::Worktree)).expect_err("denied");
    assert!(unsupported(&error).is_none(), "{error:#}");
    assert!(format!("{error:#}").to_lowercase().contains("permission denied"), "{error:#}");
}

/// A cancellation between two chunks of an export stops it: part of the text was written, the error is the
/// cancellation, and the caller's temporary file is the one that is dropped.
#[test]
fn an_export_cancelled_midway_stops_after_some_bytes() {
    let world = world("native_export_midway", |sandbox, path| {
        sandbox.write(path, "big.txt", &text(10000));
        sandbox.commit(path, "base");
        sandbox.write(path, "big.txt", &text(10000).replace("line ", "LINE "));
    });
    let request = request(&world, "big.txt", DiffKind::Worktree);
    struct CancelsAfter<'a> {
        cancel: &'a Cancel,
        after: usize,
        written: usize,
    }
    impl std::io::Write for CancelsAfter<'_> {
        fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
            self.written += buffer.len();
            if self.written >= self.after {
                self.cancel.cancel();
            }
            Ok(buffer.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut full = Vec::new();
    world.native.export_patch(&world.location, &request, &mut full, None).expect("export");
    assert!(full.len() > 200 * 1024, "the fixture's patch is large: {}", full.len());
    let cancel = Cancel::new();
    let mut writer = CancelsAfter { cancel: &cancel, after: 64 * 1024, written: 0 };
    let error =
        world.native.export_patch(&world.location, &request, &mut writer, Some(&cancel)).expect_err("cancelled");
    assert!(sgd_core::is_cancelled(&error), "{error:#}");
    assert!(writer.written >= 64 * 1024 && writer.written < full.len(), "{} of {}", writer.written, full.len());
    assert!(world.native.cli_attempts().is_empty());
}

/// Names Git writes in quotes (a quote mark, a backslash, a tab, a line feed, a bell, DEL) and names with non-ASCII letters (which
/// the app's Git prints as they are, `core.quotepath=false`): the commit patch, a rename and a binary file are Git's lines and
/// Git's export, read without a Git program. The tree is built with plumbing, as another OS's checkout could have made it.
#[test]
fn names_git_quotes_are_read_without_git() {
    let names: [(&str, &str); 6] = [
        ("a quote mark", "say \"hi\".txt"),
        ("a tab", "tab\there.txt"),
        ("a line feed and a space", "line\nfeed and space.txt"),
        ("a backslash", "back\\slash.txt"),
        ("a bell and DEL", "bell\u{7}del\u{7f}.txt"),
        ("accented and wide letters in a folder", "caf\u{e9}/\u{65e5}\u{672c} name.txt"),
    ];
    let world = world("native_quoted_names", |_sandbox, path| {
        let add = |index_path: &str, text: &str, mode: &str| {
            let id = run_input(path, text, &["hash-object", "-w", "--stdin"]).trim().to_string();
            run(
                path,
                &[
                    "-c",
                    "core.protectNTFS=false",
                    "update-index",
                    "--add",
                    "--cacheinfo",
                    &format!("{mode},{id},{index_path}"),
                ],
            );
        };
        let first = [("a quote mark", "say \"hi\".txt")];
        let _ = first;
        for (_, name) in names {
            add(name, &text(8), "100644");
        }
        add("old name \"q\".txt", &text(12), "100644");
        add("bin\tary.dat", "x\0y\n", "100644");
        run(path, &["commit", "--quiet", "-m", "base"]);
        for (_, name) in names {
            add(name, &text(8).replace("line 3\n", "changed\n"), "100644");
        }
        run(path, &["rm", "--cached", "--quiet", "--", "old name \"q\".txt"]);
        let left = run(path, &["ls-files"]);
        assert!(!left.contains("old name"), "the old name is still in the index: {left}");
        add("new name \"q\".txt", &text(12), "100644");
        add("bin\tary.dat", "x\0z\n", "100644");
        run(path, &["commit", "--quiet", "-m", "second"]);
    });
    let (tip, parent) = (
        run(&world.path, &["rev-parse", "HEAD"]).trim().to_string(),
        run(&world.path, &["rev-parse", "HEAD~1"]).trim().to_string(),
    );
    for (label, name) in names {
        // a backslash separates folders on Windows, so a name with one is not a path there (and cannot be checked out)
        if cfg!(windows) && name.contains('\\') {
            continue;
        }
        same(&world, label, &commit_request(&world, name, &tip, Some(&parent)));
    }
    same(&world, "a binary file with a tab in its name", &commit_request(&world, "bin\tary.dat", &tip, Some(&parent)));
    let mut renamed = commit_request(&world, "new name \"q\".txt", &tip, Some(&parent));
    renamed.old_path = Some("old name \"q\".txt".into());
    same(&world, "a rename between names with quote marks", &renamed);
}

/// A text file above the fast-path limit (4 MiB) is compared here, not refused, and equals `git diff`; a side above
/// `core.bigFileThreshold` is printed as binary, as Git prints it.
#[test]
fn large_text_files_and_the_big_file_threshold_are_git_s() {
    let world = world("native_large_text", |sandbox, path| {
        sandbox.write(path, "big.txt", &text(700_000));
        sandbox.write(path, "mid.txt", &text(400));
        sandbox.commit(path, "base");
        sandbox.write(path, "big.txt", &text(700_000).replace("line 350000\n", "line changed\n"));
        sandbox.write(path, "mid.txt", &text(400).replace("line 200\n", "line changed\n"));
        run(path, &["add", "big.txt"]);
        sandbox.commit(path, "change");
        sandbox.write(path, "big.txt", &text(700_000).replace("line 12\n", "line twelve\n"));
        run(path, &["config", "core.bigFileThreshold", "1k"]);
    });
    let (tip, parent) = (
        run(&world.path, &["rev-parse", "HEAD"]).trim().to_string(),
        run(&world.path, &["rev-parse", "HEAD~1"]).trim().to_string(),
    );
    // above 1 KiB every side is "big": Git prints the pairs as binary
    same(&world, "a big file's commit (binary by threshold)", &commit_request(&world, "big.txt", &tip, Some(&parent)));
    same(
        &world,
        "a big file in the working folder (binary by threshold)",
        &request(&world, "big.txt", DiffKind::Worktree),
    );
    run(&world.path, &["config", "--unset", "core.bigFileThreshold"]);
    let lines =
        same(&world, "a text file of several MiB, commit", &commit_request(&world, "big.txt", &tip, Some(&parent)));
    assert!(lines.len() > 5, "no rows");
    same(&world, "a text file of several MiB, working folder", &request(&world, "big.txt", DiffKind::Worktree));
}

/// A sparse index (`sparse-checkout init --cone --sparse-index`) holds the folders outside the cone as one entry each
/// (the index's `sdir` extension). Files inside the cone, a staged change, a commit's file in a collapsed folder and
/// its staged side are read as Git reads them, without a Git program; a working-folder patch of a file in a collapsed
/// folder (a skip-worktree entry, which `git diff` leaves out) is refused by name.
#[test]
fn a_sparse_index_is_read_like_git() {
    let world = world("native_sparse_index", |sandbox, path| {
        sandbox.write(path, "root.txt", &text(10));
        sandbox.write(path, "in/cone.txt", &text(30));
        sandbox.write(path, "in/staged.txt", &text(30));
        sandbox.write(path, "out/far.txt", &text(30));
        sandbox.write(path, "out/deep/deeper.txt", &text(12));
        sandbox.write(path, "other/o.txt", &text(5));
        sandbox.commit(path, "base");
        sandbox.write(path, "out/far.txt", &text(30).replace("line 9\n", "line nine\n"));
        sandbox.commit(path, "second");
        run(path, &["sparse-checkout", "init", "--cone", "--sparse-index"]);
        run(path, &["sparse-checkout", "set", "in"]);
        let sparse = run(path, &["ls-files", "--sparse"]);
        assert!(sparse.lines().any(|line| line == "out/"), "the index is not sparse: {sparse}");
        sandbox.write(path, "in/cone.txt", &text(30).replace("line 15\n", "line fifteen\n"));
        sandbox.write(path, "in/staged.txt", &text(30).replace("line 3\n", "line three\n"));
        run(path, &["add", "in/staged.txt"]);
        sandbox.write(path, "in/new.txt", "new\n");
    });
    let sparse = std::fs::read(world.path.join(".git/index")).unwrap();
    assert!(sparse.windows(4).any(|w| w == b"sdir"), "no sdir extension in the index");
    let tip = run(&world.path, &["rev-parse", "HEAD"]).trim().to_string();
    let parent = run(&world.path, &["rev-parse", "HEAD~1"]).trim().to_string();
    same(&world, "a file in the cone, working folder", &request(&world, "in/cone.txt", DiffKind::Worktree));
    same(&world, "a staged file in the cone, working folder", &request(&world, "in/staged.txt", DiffKind::Worktree));
    same(&world, "a staged file in the cone, staged side", &request(&world, "in/staged.txt", DiffKind::Index));
    same(&world, "an untracked file in the cone", &request(&world, "in/new.txt", DiffKind::Untracked));
    same(&world, "a commit's file in a collapsed folder", &commit_request(&world, "out/far.txt", &tip, Some(&parent)));
    same(&world, "a collapsed folder's file, staged side", &request(&world, "out/far.txt", DiffKind::Index));
    same(&world, "a deeper file, staged side", &request(&world, "out/deep/deeper.txt", DiffKind::Index));
    // A file in a collapsed folder has no working-folder patch to read (skip-worktree): named, never an empty diff.
    let error = world
        .native
        .patch(&world.location, &request(&world, "out/far.txt", DiffKind::Worktree))
        .expect_err("a skip-worktree file");
    assert!(unsupported(&error).is_some(), "{error:#}");
    assert!(world.native.cli_attempts().is_empty());
}

#[test]
fn a_file_below_a_folder_that_is_a_file_now_is_shown_as_deleted() {
    for (name, deleted, in_the_way) in
        [("native_file_for_folder", "d/f.txt", "d"), ("native_file_for_folders", "a/b/f.txt", "a")]
    {
        let world = world(name, |sandbox, path| {
            sandbox.write(path, deleted, &text(3));
            sandbox.commit(path, "base");
            std::fs::remove_dir_all(path.join(in_the_way)).unwrap();
            sandbox.write(path, in_the_way, "a file now\n");
        });
        same(&world, "deleted below a file", &request(&world, deleted, DiffKind::Worktree));
        same(&world, "the file in the way", &request(&world, in_the_way, DiffKind::Untracked));
        let shown = world.native.file_text(&world.location, deleted, None, &Cancel::new()).expect("the whole file");
        assert_eq!(shown, FileText::Missing, "{deleted}");
    }
}
