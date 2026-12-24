//! Rule files outside a sparse checkout. Git reads a `.gitignore` or a `.gitattributes` that is not on the disk from the
//! index: a `.gitignore` only when its entry has the skip-worktree bit (the control
//! in `only_a_missing_rule_file_with_the_bit_is_read_from_the_index`), a `.gitattributes` always
//! (`the_attributes_outside_the_checkout_still_convert`). A status that misses such a `.gitignore` shows ignored files as new
//! ones, and "Stage all" or a stash would take them.

mod common;

use common::{Sandbox, run, run_input};
use sgd_core::{Git, IgnoreAnswer, RepositoryStatus, WatchJournal};
use std::path::{Path, PathBuf};

fn native() -> Git {
    common::git_executable();
    common::native(Vec::new())
}

fn status_of(git: &Git, checkout: &Path) -> anyhow::Result<RepositoryStatus> {
    let location = git.open(checkout).expect("open");
    git.status(&location)
}

/// The built-in status equals Git's, and `paths_ignored` equals `git check-ignore`; the untracked paths are returned.
fn assert_same(checkout: &Path, asked: &[&str], what: &str) -> Vec<String> {
    let oracle = common::git();
    let location = oracle.open(checkout).expect("open (oracle)");
    let want = oracle.status_recursive(&location).expect("git status");
    let built_in = native();
    let got = status_of(&built_in, checkout).unwrap_or_else(|error| panic!("{what}: {error:#}"));
    assert_eq!(format!("{:#?}", want.changes), format!("{:#?}", got.changes), "{what}");
    let location = built_in.open(checkout).expect("open");
    for (path, answer) in asked.iter().zip(built_in.paths_ignored(&location, asked)) {
        let mut command = common::command();
        let code = command.current_dir(checkout).args(["check-ignore", "-q", path]).status().expect("git").code();
        let want = match code {
            Some(0) => IgnoreAnswer::Ignored,
            Some(1) => IgnoreAnswer::NotIgnored,
            other => panic!("{what}: git check-ignore {path}: {other:?}"),
        };
        assert_eq!(answer, want, "{what}: {path}");
    }
    assert!(built_in.cli_attempts().is_empty(), "{what}: {:?}", built_in.cli_attempts());
    got.changes.iter().filter(|change| change.is_untracked).map(|change| change.path.clone()).collect()
}

/// Gives `path` the skip-worktree bit and takes its file away, as a sparse checkout leaves it.
fn leave_out(checkout: &Path, path: &str) {
    run(checkout, &["update-index", "--skip-worktree", path]);
    std::fs::remove_file(checkout.join(path)).expect("remove");
}

/// Removes a loose object, which Git made read-only.
fn remove_object(object: &Path) {
    let mut permissions = std::fs::metadata(object).expect("the object is there").permissions();
    #[allow(clippy::permissions_set_readonly_false)] // Windows does not delete a read-only file
    permissions.set_readonly(false);
    std::fs::set_permissions(object, permissions).expect("permissions");
    std::fs::remove_file(object).expect("remove the object");
}

fn repository(sandbox: &Sandbox, format: &str, files: &[(&str, &str)]) -> PathBuf {
    let path = sandbox.path(&["repo"]);
    std::fs::create_dir_all(&path).expect("folder");
    run(&path, &["init", "-q", "-b", "main", &format!("--object-format={format}")]);
    run(&path, &["config", "user.name", "Test"]);
    run(&path, &["config", "user.email", "test@example.com"]);
    run(&path, &["config", "core.autocrlf", "false"]);
    for (name, text) in files {
        sandbox.write(&path, name, text);
    }
    sandbox.commit(&path, "base");
    path
}

#[test]
fn an_ignored_file_stays_ignored_when_its_gitignore_is_outside_the_checkout() {
    for format in ["sha1", "sha256"] {
        let sandbox = Sandbox::new("sparse_gitignore");
        let path = repository(&sandbox, format, &[("w/.gitignore", "*.key\n"), ("w/f.txt", "f\n"), ("top.txt", "t\n")]);
        run_input(&path, "/*\n!/w/.gitignore\n", &["sparse-checkout", "set", "--no-cone", "--stdin"]);
        assert!(!path.join("w/.gitignore").exists(), "the fixture leaves the rule file out");
        sandbox.write(&path, "w/secret.key", "secret\n");
        sandbox.write(&path, "w/new.txt", "new\n");
        let untracked = assert_same(&path, &["w/secret.key", "w/new.txt"], format);
        assert_eq!(untracked, ["w/new.txt"], "{format}");
    }
}

#[test]
fn nested_rule_files_outside_the_checkout_keep_their_order() {
    let sandbox = Sandbox::new("sparse_nested");
    let files = [
        (".gitignore", "*.log\nbuild/\n"),
        ("a/.gitignore", "!keep.log\n"),
        ("a/b/.gitignore", "*.tmp\n"),
        ("a/b/f.txt", "f\n"),
    ];
    let path = repository(&sandbox, "sha1", &files);
    for rules in [".gitignore", "a/.gitignore", "a/b/.gitignore"] {
        leave_out(&path, rules);
    }
    for file in ["x.log", "a/keep.log", "a/x.log", "a/b/keep.log", "a/b/x.tmp", "build/out.txt"] {
        sandbox.write(&path, file, "new\n");
    }
    let asked = ["x.log", "a/keep.log", "a/x.log", "a/b/keep.log", "a/b/x.tmp", "build/out.txt"];
    let untracked = assert_same(&path, &asked, "nested");
    assert_eq!(untracked, ["a/b/keep.log", "a/keep.log"]);
}

/// Controls: a rule file that is only deleted has no bit, and Git does not read it; one that is there is read from the disk.
#[test]
fn only_a_missing_rule_file_with_the_bit_is_read_from_the_index() {
    let sandbox = Sandbox::new("sparse_controls");
    let path =
        repository(&sandbox, "sha1", &[("a/.gitignore", "*.log\n"), ("b/.gitignore", "*.log\n"), ("b/f", "f\n")]);
    std::fs::remove_file(path.join("a/.gitignore")).expect("remove");
    run(&path, &["update-index", "--skip-worktree", "b/.gitignore"]);
    sandbox.write(&path, "b/.gitignore", "*.tmp\n");
    for file in ["a/x.log", "b/x.log", "b/x.tmp"] {
        sandbox.write(&path, file, "new\n");
    }
    let untracked = assert_same(&path, &["a/x.log", "b/x.log", "b/x.tmp"], "controls");
    assert_eq!(untracked, ["a/x.log", "b/x.log"]);
}

/// A path in a folder that is not on the disk is answered as well, from the index's rules.
#[test]
fn a_path_in_a_folder_that_is_not_there_is_answered_by_the_rules_in_the_index() {
    let sandbox = Sandbox::new("sparse_no_folder");
    let path = repository(&sandbox, "sha1", &[("w/.gitignore", "*.key\n"), ("top.txt", "t\n")]);
    leave_out(&path, "w/.gitignore");
    std::fs::remove_dir(path.join("w")).expect("the folder is empty");
    assert!(assert_same(&path, &["w/secret.key", "w/new.txt"], "no folder").is_empty());
}

/// The content of the rule file is not in the repository (a partial clone may lack it): refused by name where the rules
/// are needed, and no matter where the folder is not there.
#[test]
fn a_missing_rule_file_object_refuses_only_where_it_is_needed() {
    let sandbox = Sandbox::new("sparse_missing");
    let path = repository(&sandbox, "sha1", &[("w/.gitignore", "*.key\n"), ("top.txt", "t\n")]);
    leave_out(&path, "w/.gitignore");
    std::fs::remove_dir(path.join("w")).expect("the folder is empty");
    let id = run(&path, &["rev-parse", ":w/.gitignore"]);
    let object = path.join(".git/objects").join(&id.trim()[..2]).join(&id.trim()[2..]);
    remove_object(&object);
    let built_in = native();
    assert!(status_of(&built_in, &path).expect("the folder is not there").changes.is_empty());
    sandbox.write(&path, "w/secret.key", "secret\n");
    let error = status_of(&native(), &path).expect_err("the rules are not known");
    assert!(format!("{error:#}").contains("w/.gitignore"), "{error:#}");
}

/// The line-end rule of a `.gitattributes` outside the checkout still holds: a file with Windows line ends whose time
/// changed (its size did not: another size is a change for Git without a look at the content) is unchanged.
#[test]
fn the_attributes_outside_the_checkout_still_convert() {
    let sandbox = Sandbox::new("sparse_attributes");
    let files = [("w/.gitattributes", "*.txt text eol=crlf\n"), ("w/f.txt", "one\r\ntwo\r\n")];
    let path = repository(&sandbox, "sha1", &files);
    assert_eq!(run(&path, &["cat-file", "-s", ":w/f.txt"]).trim(), "8", "the fixture is stored with plain line ends");
    leave_out(&path, "w/.gitattributes");
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
    let touch =
        || std::fs::File::options().write(true).open(path.join("w/f.txt")).unwrap().set_modified(later).unwrap();
    touch();
    assert_same(&path, &[], "another time only");
    let clean = status_of(&native(), &path).expect("status");
    assert!(clean.changes.is_empty(), "{:?}", clean.changes);
    sandbox.write(&path, "w/f.txt", "one\r\ntwa\r\n");
    touch();
    assert_same(&path, &[], "changed");
    assert_eq!(status_of(&native(), &path).expect("status").changes.len(), 1);
}

/// The status from the watch's journal: the rules change in the index only (no file does), then the rule file appears on
/// the disk with other rules, then it goes again.
#[test]
fn a_status_from_the_journal_follows_the_rules_in_the_index() {
    let sandbox = Sandbox::new("sparse_journal");
    let path = repository(&sandbox, "sha1", &[("w/.gitignore", "*.key\n"), ("w/f.txt", "f\n")]);
    leave_out(&path, "w/.gitignore");
    sandbox.write(&path, "w/secret.key", "secret\n");
    sandbox.write(&path, "w/x.tmp", "temporary\n");
    let git = native();
    let location = git.open(&path).expect("open");
    let mut position = 0;
    let mut untracked = |paths: Option<&[&str]>| -> Vec<String> {
        let paths = paths.map(|paths| paths.iter().map(|path| path.to_string()).collect());
        let journal = WatchJournal { since: position, now: position + 1, paths };
        position += 1;
        let status = git.status_since(&location, &journal).expect("status");
        status.changes.iter().filter(|change| change.is_untracked).map(|change| change.path.clone()).collect()
    };
    assert_eq!(untracked(None), ["w/x.tmp"], "the first status");
    assert_eq!(untracked(Some(&[])), ["w/x.tmp"], "nothing changed");
    let id = run_input(&path, "*.tmp\n", &["hash-object", "-w", "--stdin"]);
    run(&path, &["update-index", "--cacheinfo", &format!("100644,{},w/.gitignore", id.trim())]);
    run(&path, &["update-index", "--skip-worktree", "w/.gitignore"]);
    assert_eq!(untracked(Some(&[])), ["w/secret.key"], "the index has other rules");
    sandbox.write(&path, "w/.gitignore", "*.key\n*.tmp\n");
    assert!(untracked(Some(&["w/.gitignore"])).is_empty(), "the file on the disk wins");
    std::fs::remove_file(path.join("w/.gitignore")).expect("remove");
    assert_eq!(untracked(Some(&["w/.gitignore"])), ["w/secret.key"], "the index again");
}

/// Git looks the rule file up in the index by the folder's exact name, also with `core.ignorecase`: a folder spelled
/// `W` where the index has `w` has no rules, and `w` has them.
#[test]
fn a_folder_spelled_otherwise_than_in_the_index_is_read_as_git_reads_it() {
    for fold in ["false", "true"] {
        let sandbox = Sandbox::new("sparse_spelling");
        let path = repository(&sandbox, "sha1", &[("w/.gitignore", "*.log\n"), ("w/a", "a\n"), ("top.txt", "t\n")]);
        run(&path, &["config", "core.ignorecase", fold]);
        run_input(&path, "/top.txt\n", &["sparse-checkout", "set", "--no-cone", "--stdin"]);
        let _ = std::fs::remove_dir(path.join("w"));
        assert_same(&path, &["W/x.log", "w/x.log"], fold);
        sandbox.write(&path, "W/x.log", "new\n");
        sandbox.write(&path, "W/y.txt", "new\n");
        assert_eq!(assert_same(&path, &["W/x.log", "w/x.log", "W/y.txt"], fold), ["W/x.log", "W/y.txt"], "{fold}");
    }
}

/// The rules of a folder that is not there, asked in a linked worktree (whose index and patterns are its own) and in a
/// submodule: each finds its objects through its own Git folder.
#[test]
fn a_linked_worktree_and_a_submodule_find_the_rules_of_a_folder_that_is_not_there() {
    for format in ["sha1", "sha256"] {
        let sandbox = Sandbox::new("sparse_linked");
        let path = repository(&sandbox, format, &[("w/.gitignore", "*.key\n"), ("w/f", "f\n"), ("top.txt", "t\n")]);
        let linked = sandbox.path(&["linked"]);
        run(&path, &["worktree", "add", "-q", "--detach", &linked.display().to_string()]);
        let super_project = sandbox.path(&["super"]);
        std::fs::create_dir_all(&super_project).expect("folder");
        run(&super_project, &["init", "-q", "-b", "main", &format!("--object-format={format}")]);
        let source = path.display().to_string();
        run(&super_project, &["-c", "protocol.file.allow=always", "submodule", "add", "-q", &source, "sub"]);
        for checkout in [linked, super_project.join("sub")] {
            let what = format!("{format} {}", checkout.display());
            run_input(&checkout, "/top.txt\n", &["sparse-checkout", "set", "--no-cone", "--stdin"]);
            assert!(!checkout.join("w").exists(), "{what}: the folder is not there");
            assert!(assert_same(&checkout, &["w/secret.key", "w/new.txt"], &what).is_empty());
            sandbox.write(&checkout, "w/secret.key", "secret\n");
            sandbox.write(&checkout, "w/new.txt", "new\n");
            assert_eq!(assert_same(&checkout, &["w/secret.key", "w/new.txt"], &what), ["w/new.txt"], "{what}");
        }
        // the main checkout has its own index, without the bits
        assert!(assert_same(&path, &["w/secret.key"], format).is_empty());
    }
}

struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % limit as u64) as usize
    }

    fn pick<'a>(&mut self, of: &[&'a str]) -> &'a str {
        of[self.below(of.len())]
    }
}

/// Random trees whose rule files are left out, there, or deleted: the status and `check-ignore` are Git's.
#[test]
fn generated_rule_files_in_and_outside_the_checkout_are_read_as_git_reads_them() {
    const RULES: &[&str] =
        &["*.o", "!x.o", "/a", "a/", "b/*", "!b/keep", "*", "!*.md", "keep", "**/c", "c/**", "!c/", "*.md"];
    const FOLDERS: &[&str] = &["", "a/", "a/b/", "b/", "c/", "a/c/"];
    const NAMES: &[&str] = &["x.o", "y.o", "keep", "n.md", "c"];
    let mut random = Random(0x51AB_5EED);
    let mut left_out = 0;
    for case in 0..60 {
        let sandbox = Sandbox::new("sparse_generated");
        let path = repository(&sandbox, if case % 4 == 0 { "sha256" } else { "sha1" }, &[("base.txt", "b\n")]);
        let mut shown = String::new();
        let mut rules = Vec::new();
        for folder in FOLDERS {
            if random.below(2) == 0 {
                let text: String = (0..1 + random.below(3)).map(|_| format!("{}\n", random.pick(RULES))).collect();
                shown.push_str(&format!("{folder}.gitignore {text:?}\n"));
                sandbox.write(&path, &format!("{folder}.gitignore"), &text);
                rules.push(format!("{folder}.gitignore"));
            }
        }
        run(&path, &["add", "-f", "-A", "."]);
        run(&path, &["commit", "-q", "--allow-empty", "-m", "rules"]);
        for file in &rules {
            match random.below(4) {
                0 => shown.push_str(&format!("{file} is there\n")),
                1 => std::fs::remove_file(path.join(file)).expect("remove"),
                _ => {
                    leave_out(&path, file);
                    left_out += 1;
                    shown.push_str(&format!("{file} is left out\n"));
                }
            }
        }
        if random.below(2) == 0 {
            run(&path, &["config", "core.sparseCheckout", "true"]);
        }
        let mut asked = Vec::new();
        for _ in 0..10 {
            let file = format!("{}{}", random.pick(FOLDERS), random.pick(NAMES));
            let blocked = asked.iter().any(|other: &String| {
                other.starts_with(&format!("{file}/")) || file.starts_with(&format!("{other}/")) || *other == file
            });
            if !blocked && !path.join(&file).exists() {
                sandbox.write(&path, &file, "new\n");
                asked.push(file);
            }
        }
        let asked: Vec<&str> = asked.iter().map(String::as_str).collect();
        assert_same(&path, &asked, &format!("case {case}\n{shown}{asked:?}"));
    }
    assert!(left_out > 40, "only {left_out} rule files were left out");
}
