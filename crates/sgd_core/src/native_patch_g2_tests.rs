//! The fixes of the G2 review, each against real Git (`Expect::Match` means byte for byte). Included from the parity
//! tests, whose `Repo` and `judge` it uses.

use super::*;

/// A tracked file taken through the unstaged, staged and commit routes: `before` committed, then `after` in the
/// working folder, staged, and committed. Every step is compared with Git.
fn through_every_route(repo: &Repo, label: &str, path: &str, before: &[u8], after: &[u8], expect: Expect) {
    repo.write(path, before);
    repo.commit_all();
    repo.write(path, after);
    unstaged(repo, &format!("{label}, unstaged"), &repo.request(DiffKind::Worktree, path), expect);
    repo.run(&["add", path]);
    staged(repo, &format!("{label}, staged"), &repo.request(DiffKind::Index, path), expect);
    repo.run(&["commit", "--quiet", "-m", "change"]);
    let commit = repo.run(&["rev-parse", "HEAD"]).trim().to_string();
    let mut request = repo.request(DiffKind::Commit, path);
    request.commit = Some(commit);
    committed(repo, &format!("{label}, committed"), &request, expect);
}

const BEFORE: &[u8] = b"one\ntwo\nthree\nfour\nfive\n";
const AFTER: &[u8] = b"one\ntwo\nTHREE\nfour\nfive\n";

/// A setting without a value is true (`[core] autocrlf` alone): libgit2's entry has no value, and reading it as text
/// panics. Git converts the CRLF file on its way in, and so must the in-process route.
#[test]
fn a_setting_without_a_value_is_true() {
    let repo = Repo::new("valueless-setting");
    repo.config("core.safecrlf", "false");
    repo.write("seed.txt", b"seed\n");
    repo.write("tracked.txt", b"one\ntwo\nthree\n");
    repo.commit_all();
    // `git config` cannot write a bare name: append it to the repository's own file.
    let path = repo.root.join(".git").join("config");
    let mut text = std::fs::read_to_string(&path).expect("read the configuration");
    text.push_str("[core]\n\tautocrlf\n");
    std::fs::write(&path, text).expect("write the configuration");
    repo.write("new.txt", b"x\r\ny\r\n");
    untracked(&repo, "a bare core.autocrlf", &repo.request(DiffKind::Untracked, "new.txt"), Expect::Match);
    repo.write("tracked.txt", b"one\r\nTWO\r\nthree\r\n");
    unstaged(&repo, "a bare core.autocrlf", &repo.request(DiffKind::Worktree, "tracked.txt"), Expect::Match);
}

/// What stops a conversion is an index blob that has CRLF and does not look binary, not one that has a CR: a blob that
/// looks binary (here a control character, and UTF-16 text) does not stop the conversion of the working file's line
/// endings.
#[test]
fn a_binary_looking_index_blob_does_not_stop_the_conversion() {
    let repo = Repo::new("index-blob-binary");
    repo.config("core.autocrlf", "false");
    repo.config("core.safecrlf", "false");
    repo.write("seed.txt", b"seed\n");
    repo.commit_all();
    let utf16: Vec<u8> = "ab\r\ncd\r\n".encode_utf16().flat_map(|unit| unit.to_le_bytes()).collect();
    for (name, blob) in [("control.txt", b"a\x01b\r\nkeep\r\n".to_vec()), ("utf16.txt", utf16)] {
        repo.stage_blob(name, &blob);
    }
    repo.run(&["commit", "--quiet", "-m", "blobs"]);
    repo.config("core.autocrlf", "true");
    repo.write("control.txt", b"plain\r\nkeep\r\n");
    repo.write("utf16.txt", b"plain\r\nkeep\r\n");
    for name in ["control.txt", "utf16.txt"] {
        unstaged(
            &repo,
            &format!("index blob that looks binary: {name}"),
            &repo.request(DiffKind::Worktree, name),
            Expect::Match,
        );
    }
}

/// Git looks at the owner's execute bit only.
#[test]
fn only_the_owners_execute_bit_makes_a_file_executable() {
    assert!(owner_executable(0o100755));
    assert!(owner_executable(0o100744));
    assert!(owner_executable(0o100700));
    assert!(!owner_executable(0o100644));
    assert!(!owner_executable(0o100010), "group alone");
    assert!(!owner_executable(0o100001), "others alone");
    assert!(!owner_executable(0o100654));
}

/// A rename that is declined says why it was declined, not a rename reason that does not apply.
#[test]
fn a_declined_rename_names_the_real_reason() {
    let repo = Repo::new("rename-reason");
    repo.keep_line_endings();
    // A carriage return that is not before a line feed is not reproduced (the preview's lines are split at line feeds).
    let lone_cr: Vec<u8> = (0..40).flat_map(|n| format!("line {n}\rtail\n").into_bytes()).collect();
    repo.write("old.txt", &lone_cr);
    repo.commit_all();
    repo.run(&["mv", "old.txt", "new.txt"]);
    repo.run(&["add", "-A"]);
    let mut request = repo.request(DiffKind::Index, "new.txt");
    request.old_path = Some("old.txt".into());
    let result = try_staged_patch(&repo.git, &repo.location(), &request, &Purpose::display(&repo.git));
    match result {
        Err(Stop::Unsupported(reason)) => {
            assert!(reason.contains("carriage return"), "the reason is the line ending: {reason}");
            assert!(!reason.contains("renamed"), "{reason}");
        }
        other => panic!("{other:?}"),
    }
    // A working-folder request that names an old path says what is true of it.
    let mut working = repo.request(DiffKind::Worktree, "new.txt");
    working.old_path = Some("old.txt".into());
    let result = try_small_working_patch(&repo.git, &repo.location(), &working, &Purpose::display(&repo.git));
    assert!(matches!(&result, Err(Stop::Unsupported(reason)) if reason.contains("renamed")), "{result:?}");
}

// ---------------------------------------------------------------------------------------------------------------
// D1: attributes decided per path and per attribute

/// `export-ignore`, `linguist-*`, `merge` and `whitespace` cannot change a diff: files they apply to are read like any
/// other.
#[test]
fn attributes_that_cannot_change_a_diff_are_ignored() {
    let repo = Repo::new("attributes-ignored");
    repo.keep_line_endings();
    repo.write(
        ".gitattributes",
        b"/tests export-ignore\nvendor/** linguist-vendored\n*.md merge=union whitespace=fix\n*.txt linguist-language=Text\n",
    );
    for path in ["tests/a.txt", "vendor/x/b.txt", "notes.md", "plain.txt"] {
        through_every_route(&repo, path, path, BEFORE, AFTER, Expect::Match);
    }
    repo.write("tests/new.txt", b"x\ny\n");
    untracked(&repo, "export-ignore folder", &repo.request(DiffKind::Untracked, "tests/new.txt"), Expect::Match);
    repo.write("vendor/new.txt", b"x\ny\n");
    untracked(&repo, "linguist-vendored", &repo.request(DiffKind::Untracked, "vendor/new.txt"), Expect::Match);
}

/// `-diff` and the `binary` macro make a binary diff.
#[test]
fn minus_diff_and_binary_make_a_binary_diff() {
    let repo = Repo::new("attributes-binary");
    repo.keep_line_endings();
    repo.write(".gitattributes", b"package-lock.json -diff\n*.png binary\n");
    for path in ["package-lock.json", "logo.png", "plain.txt"] {
        through_every_route(&repo, path, path, BEFORE, AFTER, Expect::Match);
    }
    repo.write("other.png", b"not a picture\n");
    untracked(&repo, "binary macro", &repo.request(DiffKind::Untracked, "other.png"), Expect::Match);
}

/// A diff driver only chooses the text after `@@` (`--no-textconv --no-ext-diff`): the preview shows the default
/// one, and an export, which must be Git's bytes, is left to Git.
#[test]
fn a_diff_driver_changes_only_the_function_text_and_an_export_is_declined() {
    let repo = Repo::new("attributes-driver");
    repo.keep_line_endings();
    repo.write(".gitattributes", b"*.cs text diff=csharp\n*.cfg diff=custom\n");
    repo.config("diff.custom.xfuncname", "^\\[.*\\]$");
    let before = "[a]\nx\ny\nz\nw\nv\nu\nt\ns\nr\nq\n".as_bytes();
    let after = "[a]\nx\ny\nz\nw\nv\nu\nt\ns\nr\nQ\n".as_bytes();
    through_every_route(&repo, "csharp driver", "Program.cs", before, after, Expect::FunctionText);
    through_every_route(&repo, "configured driver", "app.cfg", before, after, Expect::FunctionText);
    repo.write("app.cfg", [after, b"more\n"].concat().as_slice());
    repo.run(&["add", "app.cfg"]);
    let request = repo.request(DiffKind::Index, "app.cfg");
    let export = try_export_patch(&repo.git, &repo.location(), &request);
    assert!(
        matches!(&export, Err(Stop::Unsupported(reason)) if reason.contains("diff driver")),
        "an export must be Git's bytes: the function text comes from a driver, so it is declined: {export:?}"
    );
}

/// `diff` set shows binary-looking content as text, which libgit2 does not: declined for content with a NUL, answered
/// otherwise. `diff.<driver>.binary` does the same per driver.
#[test]
fn diff_set_and_driver_binary_settings() {
    let repo = Repo::new("attributes-diff-set");
    repo.keep_line_endings();
    repo.write(".gitattributes", b"*.dat diff\n*.cfg diff=custom\n*.bin diff=never\n");
    repo.config("diff.custom.binary", "true");
    repo.config("diff.never.binary", "false");
    through_every_route(&repo, "diff set, text content", "a.dat", BEFORE, AFTER, Expect::Match);
    through_every_route(&repo, "driver with binary=true", "b.cfg", BEFORE, AFTER, Expect::Match);
    through_every_route(&repo, "driver with binary=false, text content", "c.bin", BEFORE, AFTER, Expect::Match);
    repo.write("zero.dat", b"one\0two\n");
    repo.commit_all();
    repo.write("zero.dat", b"one\0TWO\n");
    unstaged(
        &repo,
        "diff set, content with a NUL",
        &repo.request(DiffKind::Worktree, "zero.dat"),
        Expect::NotHandled(true),
    );
    repo.write("zero.bin", b"one\0two\n");
    repo.commit_all();
    repo.write("zero.bin", b"one\0TWO\n");
    unstaged(
        &repo,
        "binary=false, content with a NUL",
        &repo.request(DiffKind::Worktree, "zero.bin"),
        Expect::NotHandled(true),
    );
}

/// Every form of the `diff` attribute with every form of `diff.<name>.binary`, and the drivers a file goes by that names
/// none (`default`): the patch of a text, of a content with a NUL, and of a link and a submodule, which go by `default` alone.
#[test]
fn the_driver_of_a_file_decides_what_its_patch_shows() {
    use Expect::{FunctionText, Match};
    let shown_as_text = Expect::NotHandled(true);
    const PATTERNS: &[(&str, &str)] = &[("diff.default.xfuncname", "^(al.*)")];
    // the attribute, the settings, and what is expected of a text and of a content with a NUL
    type Case = (&'static str, &'static [(&'static str, &'static str)], Expect, Expect);
    let cases: &[Case] = &[
        ("diff=foo", &[("diff.foo.binary", "auto")], Match, Match),
        ("diff=foo", &[("diff.foo.binary", "Auto")], Match, Match),
        ("diff=foo", &[("diff.foo.binary", "")], Match, shown_as_text),
        ("diff=foo", &[("diff.foo.binary", "2")], Match, Match),
        ("diff=foo", &[("diff.Foo.binary", "true")], Match, Match),
        ("diff=", &[], Match, Match),
        ("text", &[("diff.default.binary", "true")], Match, Match),
        ("text", &[("diff.default.binary", "false")], Match, shown_as_text),
        ("!diff", &[("diff.default.binary", "true")], Match, Match),
        ("diff=", &[("diff.default.binary", "true")], Match, Match),
        ("diff=foo", &[("diff.default.binary", "true")], Match, Match),
        ("diff=default", &[("diff.default.binary", "true")], Match, Match),
        ("diff", &[("diff.default.binary", "true")], Match, shown_as_text),
        ("-diff", &[("diff.default.binary", "false")], Match, Match),
        ("diff=foo", &[("diff.default.binary", "true"), ("diff.foo.other", "1")], Match, Match),
        ("diff=foo", &[("diff.default.binary", "true"), ("diff.foo.binary", "auto")], Match, Match),
        ("diff=cpp", &[("diff.default.binary", "true")], FunctionText, Match),
        ("diff=swift", &[("diff.default.binary", "true")], FunctionText, Match),
        ("diff=r", &[("diff.default.binary", "true")], FunctionText, Match),
        ("text", PATTERNS, FunctionText, Match),
        ("diff=foo", PATTERNS, FunctionText, Match),
        ("diff", PATTERNS, Match, shown_as_text),
        ("diff=foo", &[("diff.default.xfuncname", "^(al.*)"), ("diff.foo.binary", "auto")], Match, Match),
    ];
    let mut wrong = Vec::new();
    for (number, (attribute, settings, text, nul)) in cases.iter().enumerate() {
        let repo = Repo::new(&format!("patch-drivers-{number}"));
        repo.keep_line_endings();
        repo.write(".gitattributes", format!("* {attribute}\n").as_bytes());
        for (key, value) in *settings {
            repo.config(key, value);
        }
        let before = "alpha\nxhere\n .\n .\n .\n .\nold\n";
        let after = before.replace("old", "new");
        let named = format!("'{attribute}' {settings:?}");
        let mut judged = |what: &str, check: &dyn Fn()| {
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(check)).is_err() {
                wrong.push(format!("{named}: {what}"));
            }
        };
        judged("a text", &|| {
            through_every_route(&repo, &named, "a.txt", before.as_bytes(), after.as_bytes(), *text);
        });
        judged("a content with a NUL", &|| {
            through_every_route(&repo, &named, "b.dat", b"one\0two\n", b"one\0TWO\n", *nul);
        });
        judged("a link", &|| {
            repo.stage_symlink("link", "one");
            repo.run(&["commit", "--quiet", "-m", "a link"]);
            repo.stage_symlink("link", "two");
            staged(&repo, &named, &repo.request(DiffKind::Index, "link"), Match);
        });
        judged("a submodule", &|| {
            let point_to = |digit: &str| {
                repo.run(&["update-index", "--add", "--cacheinfo", &format!("160000,{},module", digit.repeat(40))]);
            };
            point_to("1");
            repo.run(&["commit", "--quiet", "-m", "a submodule"]);
            point_to("2");
            staged(&repo, &named, &repo.request(DiffKind::Index, "module"), Match);
        });
        judged("an export", &|| {
            repo.write("a.txt", before.as_bytes());
            repo.run(&["add", "a.txt"]);
            let request = repo.request(DiffKind::Index, "a.txt");
            let made = try_export_patch(&repo.git, &repo.location(), &request);
            match text {
                FunctionText => assert!(matches!(&made, Err(Stop::Unsupported(why)) if why.contains("diff driver"))),
                _ => assert_eq!(made.expect("an export"), repo.command_route(&request)),
            }
        });
    }
    assert!(wrong.is_empty(), "{} differ from Git:\n{}", wrong.len(), wrong.join("\n"));
}

/// Nested `.gitattributes` and `info/attributes` apply to their own paths only.
#[test]
fn nested_and_info_attributes_apply_to_their_own_paths() {
    let repo = Repo::new("attributes-nested");
    repo.keep_line_endings();
    repo.write("sub/.gitattributes", b"*.log -diff\n");
    repo.write(".git/info/attributes", b"*.tmp -diff\n");
    for path in ["sub/x.log", "x.log", "y.tmp", "sub/deeper/y.tmp"] {
        through_every_route(&repo, path, path, BEFORE, AFTER, Expect::Match);
    }
}

/// `core.attributesFile`: a rule that cannot change the diff is read past, one that makes it binary is followed, and one
/// that changes the conversion of a working file is applied as Git applies it (the file is read like a repository's).
#[test]
fn core_attributes_file() {
    let repo = Repo::new("attributes-core-file");
    repo.keep_line_endings();
    let outside = repo.root.parent().expect("a parent").join("global-attributes");
    std::fs::write(&outside, b"*.dat -diff\n*.txt linguist-language=Text\n*.crlf text eol=crlf\n").expect("write");
    repo.config("core.attributesfile", &outside.to_string_lossy().replace('\\', "/"));
    through_every_route(&repo, "an unrelated rule", "a.txt", BEFORE, AFTER, Expect::Match);
    through_every_route(&repo, "a -diff rule", "b.dat", BEFORE, AFTER, Expect::Match);
    repo.write("c.crlf", BEFORE);
    repo.commit_all();
    repo.write("c.crlf", AFTER);
    unstaged(&repo, "a text eol rule, unstaged", &repo.request(DiffKind::Worktree, "c.crlf"), Expect::Match);
    repo.run(&["add", "c.crlf"]);
    staged(&repo, "a text eol rule, staged", &repo.request(DiffKind::Index, "c.crlf"), Expect::Match);
}

/// The selected Git's own system file (Git for Windows' sets `diff=astextplain` for office documents) names a driver that
/// has no function patterns and is not binary: it changes nothing.
#[test]
fn the_system_attributes_file_is_read_past() {
    let repo = Repo::new("attributes-system");
    repo.keep_line_endings();
    through_every_route(&repo, "a .doc file", "report.doc", BEFORE, AFTER, Expect::Match);
    through_every_route(&repo, "a .pdf file", "paper.pdf", BEFORE, AFTER, Expect::Match);
}

// ---------------------------------------------------------------------------------------------------------------
// D5: only a real "no such entry" is absent

/// The answer of a commit read of `request`.
fn commit_answer(repo: &Repo, request: &DiffRequest) -> Route<Vec<u8>> {
    try_small_commit_patch(&repo.git, &repo.location(), request, &Purpose::display(&repo.git))
}

#[test]
fn a_missing_tree_object_is_not_an_absent_file() {
    let repo = Repo::new("missing-tree");
    repo.keep_line_endings();
    repo.write("dir/file.txt", BEFORE);
    repo.write("other.txt", b"x\n");
    repo.commit_all();
    repo.write("dir/file.txt", AFTER);
    let second = repo.commit_all();
    let mut request = repo.request(DiffKind::Commit, "dir/file.txt");
    request.commit = Some(second);
    // The folder `dir` of the parent commit: its tree object is gone (a damaged repository).
    let tree = repo.run(&["rev-parse", "HEAD~1:dir"]).trim().to_string();
    let loose = repo.root.join(".git").join("objects").join(&tree[..2]).join(&tree[2..]);
    let mut permissions = std::fs::metadata(&loose).expect("a loose tree object").permissions();
    // Git writes loose objects read-only, and a read-only file cannot be removed on Windows.
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    std::fs::set_permissions(&loose, permissions).expect("make it writable");
    std::fs::remove_file(&loose).expect("remove the tree object");
    let answer = commit_answer(&repo, &request);
    assert!(
        matches!(&answer, Err(Stop::Failed(reason)) if reason.contains("dir/file.txt")),
        "a tree that cannot be read must not be answered as 'the file is new', and is not a decline: {answer:?}"
    );
}

// ---------------------------------------------------------------------------------------------------------------
// D6: declines that were not needed

/// `core.safecrlf=true` does not stop `git diff`: Git warns on stderr and prints the patch.
#[test]
fn safecrlf_true_does_not_stop_the_patch() {
    for value in ["true", "warn", "false"] {
        let repo = Repo::new("safecrlf");
        repo.config("core.autocrlf", "false");
        repo.write("tracked.txt", b"one\ntwo\nthree\n");
        repo.commit_all();
        repo.config("core.autocrlf", "true");
        repo.config("core.safecrlf", value);
        repo.write("tracked.txt", b"one\nTWO\nthree\n");
        unstaged(
            &repo,
            &format!("safecrlf={value}, LF file under autocrlf=true"),
            &repo.request(DiffKind::Worktree, "tracked.txt"),
            Expect::Match,
        );
        repo.write("new.txt", b"x\ny\n");
        untracked(
            &repo,
            &format!("safecrlf={value}, untracked LF file under autocrlf=true"),
            &repo.request(DiffKind::Untracked, "new.txt"),
            Expect::Match,
        );
    }
    // A bare `safecrlf` is true as well.
    let repo = Repo::new("safecrlf-bare");
    repo.config("core.autocrlf", "false");
    repo.write("tracked.txt", b"one\ntwo\nthree\n");
    repo.commit_all();
    let path = repo.root.join(".git").join("config");
    let mut text = std::fs::read_to_string(&path).expect("read the configuration");
    text.push_str("[core]\n\tautocrlf = true\n[core]\n\tsafecrlf\n");
    std::fs::write(&path, text).expect("write the configuration");
    repo.write("tracked.txt", b"one\nTWO\nthree\n");
    unstaged(&repo, "a bare core.safecrlf", &repo.request(DiffKind::Worktree, "tracked.txt"), Expect::Match);
}

/// The preview is made with `diff.suppressBlankEmpty` off, as the command route forces it, so the setting does not
/// matter to it.
#[test]
fn suppress_blank_empty_does_not_stop_the_preview() {
    let repo = Repo::new("suppress-blank-preview");
    repo.keep_line_endings();
    repo.config("diff.suppressBlankEmpty", "true");
    repo.write("t.txt", b"one\n\ntwo\n\nthree\nfour\n");
    repo.commit_all();
    repo.write("t.txt", b"one\n\ntwo\n\nTHREE\nfour\n");
    unstaged(&repo, "blank context lines", &repo.request(DiffKind::Worktree, "t.txt"), Expect::Match);
    repo.run(&["add", "t.txt"]);
    staged(&repo, "blank context lines", &repo.request(DiffKind::Index, "t.txt"), Expect::Match);
}

/// `-w` of an untracked file: every line is added, and Git prints them all.
#[test]
fn an_untracked_file_with_ignore_whitespace() {
    let repo = Repo::new("untracked-w");
    repo.keep_line_endings();
    repo.write("seed.txt", b"seed\n");
    repo.commit_all();
    for (name, content) in [
        ("plain.txt", b"one\ntwo\n".as_slice()),
        ("blank-lines.txt", b"one\n\n   \ntwo\n"),
        ("only-blank.txt", b"   \n\t\n"),
        ("trailing.txt", b"one  \ntwo\t\n"),
        ("empty.txt", b""),
    ] {
        repo.write(name, content);
        let mut request = repo.request(DiffKind::Untracked, name);
        request.ignore_whitespace = true;
        untracked(&repo, &format!("ignore white space, {name}"), &request, Expect::Same);
    }
}

/// `core.filemode=true` on Windows: Git has no execute bit there. Compared with Git whatever the system.
#[test]
fn core_filemode_true_on_every_system() {
    let repo = Repo::new("filemode");
    repo.keep_line_endings();
    repo.config("core.filemode", "true");
    repo.write("run.sh", BEFORE);
    repo.write("tool.exe", BEFORE);
    repo.write("plain.txt", BEFORE);
    repo.commit_all();
    repo.run(&["update-index", "--chmod=+x", "run.sh"]);
    repo.run(&["commit", "--quiet", "-m", "mode"]);
    for name in ["run.sh", "tool.exe", "plain.txt"] {
        repo.write(name, AFTER);
        unstaged(&repo, &format!("core.filemode=true, {name}"), &repo.request(DiffKind::Worktree, name), Expect::Same);
    }
}

/// A multi-pack index lists the packs' objects: the index line's abbreviation is worked out from its object count.
#[test]
fn a_multi_pack_index_is_read() {
    let repo = Repo::new("midx");
    repo.keep_line_endings();
    repo.write("t.txt", BEFORE);
    repo.commit_all();
    repo.run(&["repack", "-a", "-d", "--quiet"]);
    repo.write("t.txt", AFTER);
    repo.write("u.txt", b"u\n");
    repo.commit_all();
    repo.run(&["repack", "-d", "--quiet"]);
    repo.run(&["multi-pack-index", "write"]);
    assert!(repo.root.join(".git/objects/pack/multi-pack-index").exists(), "the fixture has a multi-pack index");
    repo.write("t.txt", b"one\nTWO\nTHREE\nfour\nfive\n");
    unstaged(&repo, "multi-pack index", &repo.request(DiffKind::Worktree, "t.txt"), Expect::Match);
    repo.run(&["add", "t.txt"]);
    staged(&repo, "multi-pack index", &repo.request(DiffKind::Index, "t.txt"), Expect::Match);
}

/// A shallow clone: a commit whose parent is present is compared as Git does, and so is the boundary commit.
#[test]
fn a_shallow_clone_when_the_commits_exist() {
    let origin = Repo::new("shallow-origin");
    origin.keep_line_endings();
    origin.write("m.txt", BEFORE);
    origin.commit_all();
    origin.write("m.txt", AFTER);
    origin.commit_all();
    origin.write("m.txt", b"one\ntwo\nTHREE\nFOUR\nfive\n");
    origin.commit_all();
    let clone_root = origin.root.parent().expect("a parent").join("shallow");
    let url = format!("file:///{}", origin.root.to_string_lossy().replace('\\', "/").trim_start_matches('/'));
    origin.run(&["clone", "--quiet", "--depth", "2", &url, &clone_root.to_string_lossy()]);
    let shallow = Repo { root: clone_root, git: crate::config_context::unit_test_git(), _sandbox: origin._sandbox };
    shallow.config("core.autocrlf", "false");
    assert!(shallow.root.join(".git/shallow").exists(), "the fixture is shallow");
    let log = shallow.run(&["log", "--format=%H"]);
    let commits: Vec<&str> = log.lines().collect();
    assert_eq!(commits.len(), 2, "the clone has two commits");
    let make = |commit: &str, parent: Option<&str>| {
        let mut request = shallow.request(DiffKind::Commit, "m.txt");
        request.commit = Some(commit.to_string());
        request.parent = parent.map(str::to_string);
        request
    };
    committed(&shallow, "tip against its parent", &make(commits[0], None), Expect::Match);
    committed(&shallow, "tip with the parent named", &make(commits[0], Some(commits[1])), Expect::Match);
    committed(&shallow, "the boundary commit, a root as far as Git knows", &make(commits[1], None), Expect::Match);
}

/// Settings that change one file's diff, or its abbreviations, are applied and not declined.
#[test]
fn per_file_and_per_diff_settings_are_applied() {
    let repo = Repo::new("settings-applied");
    repo.keep_line_endings();
    let before = lines(30, "line");
    let after = before.replace("line 5\n", "LINE 5\n").replace("line 13\n", "LINE 13\n");
    repo.write("t.txt", before.as_bytes());
    repo.commit_all();
    repo.write("t.txt", after.as_bytes());
    for (key, value) in [
        ("diff.interHunkContext", "2"),
        ("core.abbrev", "4"),
        ("core.abbrev", "12"),
        ("core.abbrev", "no"),
        ("core.abbrev", "auto"),
        ("core.bigFileThreshold", "1m"),
    ] {
        repo.config(key, value);
        unstaged(&repo, &format!("{key}={value}"), &repo.request(DiffKind::Worktree, "t.txt"), Expect::Match);
    }
    repo.run(&["add", "t.txt"]);
    repo.config("core.abbrev", "9");
    staged(&repo, "core.abbrev=9, staged", &repo.request(DiffKind::Index, "t.txt"), Expect::Match);
    // A file larger than core.bigFileThreshold is binary to Git: the pair is printed as binary here too.
    repo.config("core.bigFileThreshold", "10");
    staged(&repo, "core.bigFileThreshold below the file", &repo.request(DiffKind::Index, "t.txt"), Expect::Match);
}
