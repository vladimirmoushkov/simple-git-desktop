//! Wave 2 of the built-in status: what it answers must equal `git status --porcelain=v2 --branch --untracked-files=all`
//! (read through the command Git, the oracle, with every submodule looked into), and what it cannot answer exactly it
//! declines with a reason. Git (the installed one) builds the fixtures and is the oracle; the built-in engine under test
//! never starts a program (`cli_attempts` stays empty).

mod common;

use common::{Sandbox, run};
use sgd_core::{Change, Git, RepositoryStatus};
use std::path::{Path, PathBuf};

fn native() -> Git {
    common::git_executable(); // the shared test environment (HOME, XDG_CONFIG_HOME) is in place first
    common::native(Vec::new())
}

fn describe(status: &RepositoryStatus) -> String {
    let mut text = format!(
        "{:?}|{:?}|{:?}|{}|{}|{:?}|{}",
        status.head,
        status.branch,
        status.upstream,
        status.ahead,
        status.behind,
        status.operation,
        status.submodule_content
    );
    for change in &status.changes {
        text.push_str(&format!("\n{change:?}"));
    }
    text
}

/// Git, with a failure allowed (a conflicting merge exits 1).
fn attempt(directory: &Path, args: &[&str]) -> bool {
    common::command()
        .current_dir(directory)
        .args(args)
        .env("LC_ALL", "C")
        .env("GIT_EDITOR", "true")
        .stdin(std::process::Stdio::null())
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// The built-in status of `checkout` must equal Git's, with no program started.
fn assert_same(checkout: &Path, what: &str) -> RepositoryStatus {
    let oracle = common::git();
    let location = oracle.open(checkout).expect("open (oracle)");
    let want = oracle.status_command(&location).expect("git status");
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

const TEXT: &str = "line one of the file\nline two of the file\nline three of the file\nline four of the file\n";

#[test]
fn staged_renames_pair_the_way_git_pairs_them() {
    let sandbox = Sandbox::new("w2_renames");
    let path = repo(
        &sandbox,
        &[("old name.txt", TEXT), ("dir/keep.txt", "keep\n"), ("dir/inner.txt", &format!("{TEXT}five\nsix\n"))],
    );
    run(&path, &["mv", "old name.txt", "new name.txt"]);
    assert_same(&path, "exact rename");
    std::fs::create_dir_all(path.join("moved")).unwrap();
    run(&path, &["mv", "dir/inner.txt", "moved/inner2.txt"]);
    sandbox.write(&path, "moved/inner2.txt", &format!("{TEXT}five\nsix\nseven\n"));
    run(&path, &["add", "-A"]);
    assert_same(&path, "a second rename, one of them with a change");
    sandbox.write(&path, "new name.txt", "changed after staging\n");
    assert_same(&path, "a staged rename edited afterwards");
    sandbox.write(&path, "unrelated.txt", "something entirely different\n");
    run(&path, &["add", "unrelated.txt"]);
    run(&path, &["rm", "--quiet", "-f", "dir/keep.txt"]);
    assert_same(&path, "an unrelated add and delete stay apart");
}

#[test]
fn rename_settings_are_followed() {
    let values = ["false", "true", "", "NO", "On", "0", "0k", "0x0", "2", "1k"];
    let settings = values.iter().flat_map(|value| [("status.renames", *value), ("diff.renames", *value)]);
    for (key, value) in settings {
        let sandbox = Sandbox::new("w2_rename_settings");
        let path = repo(&sandbox, &[("a.txt", TEXT)]);
        run(&path, &["config", key, value]);
        run(&path, &["mv", "a.txt", "b.txt"]);
        assert_same(&path, &format!("{key}={value}"));
    }
    let sandbox = Sandbox::new("w2_rename_copies");
    let path = repo(&sandbox, &[("a.txt", TEXT)]);
    run(&path, &["config", "status.renames", "copies"]);
    run(&path, &["mv", "a.txt", "b.txt"]);
    let got = assert_same(&path, "status.renames=copies with only a rename");
    assert!(got.notes.iter().any(|note| note.contains("copies")), "{:?}", got.notes);

    // a word that is no boolean stops Git, and the engine names the setting; the second setting is not looked at when
    // the first one is there
    run(&path, &["config", "diff.renames", "maybe"]);
    run(&path, &["config", "status.renames", "false"]);
    assert_same(&path, "status.renames=false over diff.renames=maybe");
    run(&path, &["config", "--unset", "status.renames"]);
    let status = common::command().current_dir(&path).args(["status", "--porcelain"]).output().unwrap();
    assert_eq!(status.status.code(), Some(128));
    let built_in = native();
    let refused = built_in.open(&path).and_then(|location| built_in.status(&location));
    assert!(refused.unwrap_err().to_string().contains("diff.renames"));
}

fn conflict_repo(sandbox: &Sandbox) -> PathBuf {
    let path = repo(
        sandbox,
        &[
            ("both.txt", "base\n"),
            ("ours-deleted.txt", "base\n"),
            ("theirs-deleted.txt", "base\n"),
            ("keep.txt", "k\n"),
        ],
    );
    run(&path, &["checkout", "--quiet", "-b", "other"]);
    sandbox.write(&path, "both.txt", "theirs\n");
    sandbox.write(&path, "ours-deleted.txt", "theirs changed\n");
    std::fs::remove_file(path.join("theirs-deleted.txt")).unwrap();
    sandbox.write(&path, "added-both.txt", "theirs add\n");
    sandbox.write(&path, "added-theirs.txt", "only theirs\n");
    sandbox.commit(&path, "other");
    run(&path, &["checkout", "--quiet", "main"]);
    sandbox.write(&path, "both.txt", "ours\n");
    std::fs::remove_file(path.join("ours-deleted.txt")).unwrap();
    sandbox.write(&path, "theirs-deleted.txt", "ours changed\n");
    sandbox.write(&path, "added-both.txt", "ours add\n");
    sandbox.write(&path, "added-ours.txt", "only ours\n");
    sandbox.commit(&path, "main");
    path
}

#[test]
fn a_merge_in_progress_lists_every_kind_of_conflict() {
    let sandbox = Sandbox::new("w2_merge");
    let path = conflict_repo(&sandbox);
    assert!(!attempt(&path, &["merge", "other"]), "the merge should conflict");
    let status = assert_same(&path, "a conflicted merge");
    assert!(status.changes.iter().any(|c| c.is_unmerged), "{status:?}");
    assert_eq!(status.operation.as_deref(), Some("Merge in progress"));
    // A resolved path leaves the list, the others stay.
    sandbox.write(&path, "both.txt", "resolved\n");
    run(&path, &["add", "both.txt"]);
    assert_same(&path, "one conflict resolved");
}

#[test]
fn cherry_pick_revert_and_rebase_stops_open() {
    let sandbox = Sandbox::new("w2_sequences");
    let path = conflict_repo(&sandbox);
    assert!(!attempt(&path, &["cherry-pick", "other"]), "the cherry-pick should conflict");
    let status = assert_same(&path, "a conflicted cherry-pick");
    assert_eq!(status.operation.as_deref(), Some("Cherry-pick in progress"));
    run(&path, &["cherry-pick", "--abort"]);
    assert!(!attempt(&path, &["rebase", "other"]), "the rebase should conflict");
    let status = assert_same(&path, "a conflicted rebase");
    assert!(status.operation.as_deref().is_some_and(|o| o.starts_with("Rebase")), "{status:?}");
    run(&path, &["rebase", "--abort"]);
    let sandbox = Sandbox::new("w2_revert");
    let path = repo(&sandbox, &[("a.txt", "one\n")]);
    sandbox.write(&path, "a.txt", "two\n");
    sandbox.commit(&path, "two");
    sandbox.write(&path, "a.txt", "three\n");
    sandbox.commit(&path, "three");
    assert!(!attempt(&path, &["revert", "HEAD~1"]), "the revert should conflict");
    let status = assert_same(&path, "a conflicted revert");
    assert_eq!(status.operation.as_deref(), Some("Revert in progress"));
}

#[test]
fn a_type_change_is_listed_as_git_lists_it() {
    let sandbox = Sandbox::new("w2_typechange");
    let path = repo(&sandbox, &[("a.txt", "one\n"), ("b.txt", "two\n")]);
    // A symbolic link recorded in the index without a link on disk: the working file is then a "type change".
    let id = common::run_input(&path, "a.txt", &["hash-object", "-w", "--stdin"]);
    run(&path, &["update-index", "--cacheinfo", &format!("120000,{},b.txt", id.trim())]);
    assert_same(&path, "a staged type change over a working file");
    sandbox.commit(&path, "link");
    assert_same(&path, "a regular file where the index has a link");
    run(&path, &["update-index", "--cacheinfo", &format!("100644,{},b.txt", id.trim())]);
    assert_same(&path, "a staged type change back to a file");
}

#[test]
fn an_untracked_nested_repository_is_listed_with_its_slash() {
    let sandbox = Sandbox::new("w2_nested");
    let path = repo(&sandbox, &[("a.txt", "one\n")]);
    let nested = path.join("vendor").join("lib");
    std::fs::create_dir_all(&nested).unwrap();
    run(&nested, &["init", "--quiet", "--initial-branch=main"]);
    sandbox.write(&nested, "x.txt", "x\n");
    sandbox.write(&path, "plain/file.txt", "plain\n");
    assert_same(&path, "an untracked nested repository");
    sandbox.commit(&nested, "x");
    assert_same(&path, "a nested repository with a commit");
}

fn submodule_fixture(sandbox: &Sandbox) -> (PathBuf, PathBuf) {
    let origin = sandbox.init("origin");
    sandbox.write(&origin, "lib.txt", "one\n");
    sandbox.commit(&origin, "one");
    sandbox.write(&origin, "lib.txt", "two\n");
    sandbox.commit(&origin, "two");
    let path = repo(sandbox, &[("a.txt", "one\n")]);
    run(&path, &["-c", "protocol.file.allow=always", "submodule", "add", "--quiet", origin.to_str().unwrap(), "sub"]);
    sandbox.commit(&path, "add the submodule");
    (path, origin)
}

#[test]
fn submodules_report_what_changed_inside_as_git_does() {
    let sandbox = Sandbox::new("w2_submodules");
    let (path, _origin) = submodule_fixture(&sandbox);
    assert_same(&path, "a clean submodule");
    let sub = path.join("sub");
    sandbox.write(&sub, "untracked.txt", "u\n");
    assert_same(&path, "an untracked file inside");
    sandbox.write(&sub, "lib.txt", "modified inside\n");
    assert_same(&path, "a modified file inside");
    run(&sub, &["checkout", "--quiet", "--", "lib.txt"]);
    std::fs::remove_file(sub.join("untracked.txt")).unwrap();
    run(&sub, &["checkout", "--quiet", "HEAD~1"]);
    assert_same(&path, "the checked-out commit moved");
    sandbox.write(&sub, "lib.txt", "moved and modified\n");
    assert_same(&path, "moved and modified");
    run(&sub, &["checkout", "--quiet", "--", "lib.txt"]);
    run(&path, &["add", "sub"]);
    assert_same(&path, "the new pointer staged");
    sandbox.commit(&path, "pointer");
    assert_same(&path, "the pointer committed");
}

/// B3 (reviewer A): with a rule that shows everything (`submodule.<name>.ignore = none`) the built-in status is the whole
/// status, and it equals `git status` that looks inside every submodule (`status_recursive`): this keeps one comparison
/// with Git's full status for what changed inside a submodule, which the tests above no longer make.
#[test]
fn a_rule_that_shows_everything_gives_the_whole_status_git_gives() {
    let sandbox = Sandbox::new("w2_submodules_whole");
    let (path, _origin) = submodule_fixture(&sandbox);
    run(&path, &["config", "submodule.sub.ignore", "none"]);
    let same = |what: &str| {
        let oracle = common::git();
        let location = oracle.open(&path).expect("open (oracle)");
        let want = oracle.status_recursive(&location).expect("git status");
        let built_in = native();
        let location = built_in.open(&path).expect("open");
        let got = built_in.status(&location).unwrap_or_else(|error| panic!("{what}: {error:#}"));
        assert_eq!(describe(&want), describe(&got), "{what}");
        assert!(got.submodule_content, "{what}: the whole status was not read");
        assert!(built_in.cli_attempts().is_empty(), "{what}: {:?}", built_in.cli_attempts());
    };
    same("a clean submodule");
    let sub = path.join("sub");
    sandbox.write(&sub, "untracked.txt", "u\n");
    same("an untracked file inside");
    sandbox.write(&sub, "lib.txt", "modified inside\n");
    same("a modified file inside");
    run(&sub, &["checkout", "--quiet", "--", "lib.txt"]);
    std::fs::remove_file(sub.join("untracked.txt")).unwrap();
    run(&sub, &["checkout", "--quiet", "HEAD~1"]);
    same("the checked-out commit moved");
    sandbox.write(&sub, "lib.txt", "moved and modified\n");
    same("moved and modified");
}

#[test]
fn a_submodule_added_removed_or_not_checked_out_matches_git() {
    let sandbox = Sandbox::new("w2_submodule_kinds");
    let origin = sandbox.init("origin");
    sandbox.write(&origin, "lib.txt", "one\n");
    sandbox.commit(&origin, "one");
    let path = repo(&sandbox, &[("a.txt", "one\n")]);
    run(&path, &["-c", "protocol.file.allow=always", "submodule", "add", "--quiet", origin.to_str().unwrap(), "added"]);
    assert_same(&path, "a staged new submodule");
    sandbox.commit(&path, "add");
    // A clone without --recursive: the folder is empty.
    let clone = sandbox.path(&["clone"]);
    run(&sandbox.root, &["clone", "--quiet", path.to_str().unwrap(), clone.to_str().unwrap()]);
    assert_same(&clone, "a submodule that is not checked out");
    run(&path, &["rm", "--quiet", "-f", "added"]);
    assert_same(&path, "a submodule removed from the index");
}

#[test]
fn a_nested_submodule_changed_inside_matches_git() {
    let sandbox = Sandbox::new("w2_nested_submodule");
    let inner = sandbox.init("inner");
    sandbox.write(&inner, "in.txt", "in\n");
    sandbox.commit(&inner, "in");
    let middle = sandbox.init("middle");
    sandbox.write(&middle, "mid.txt", "mid\n");
    sandbox.commit(&middle, "mid");
    run(
        &middle,
        &["-c", "protocol.file.allow=always", "submodule", "add", "--quiet", inner.to_str().unwrap(), "inner"],
    );
    sandbox.commit(&middle, "inner");
    let path = repo(&sandbox, &[("a.txt", "one\n")]);
    run(
        &path,
        &["-c", "protocol.file.allow=always", "submodule", "add", "--quiet", middle.to_str().unwrap(), "middle"],
    );
    run(&path, &["-c", "protocol.file.allow=always", "submodule", "update", "--init", "--recursive", "--quiet"]);
    sandbox.commit(&path, "middle");
    assert_same(&path, "clean nested submodules");
    sandbox.write(&path.join("middle").join("inner"), "in.txt", "changed deep inside\n");
    assert_same(&path, "a change two levels down");
}

#[test]
fn submodule_ignore_rules_are_followed_or_declined() {
    let sandbox = Sandbox::new("w2_submodule_ignore");
    let (path, _origin) = submodule_fixture(&sandbox);
    sandbox.write(&path.join("sub"), "lib.txt", "modified inside\n");
    // A rule is not applied: the row is listed in full and the status says so (`native_status_refusals.rs`).
    let noted = |what: &str| {
        let built_in = native();
        let location = built_in.open(&path).expect("open");
        let status = built_in.status(&location).unwrap_or_else(|error| panic!("{what}: {error:#}"));
        assert!(status.notes.iter().any(|note| note.starts_with("sub:")), "{what}: {:?}", status.notes);
        assert!(status.changes.iter().any(|c| c.path == "sub" && c.is_submodule), "{what}: {status:?}");
    };
    run(&path, &["config", "submodule.sub.ignore", "dirty"]);
    noted("submodule.sub.ignore=dirty");
    run(&path, &["config", "submodule.sub.ignore", "all"]);
    noted("submodule.sub.ignore=all");
    run(&path, &["config", "--unset", "submodule.sub.ignore"]);
    run(&path, &["config", "diff.ignoreSubmodules", "all"]);
    assert_same(&path, "diff.ignoreSubmodules=all: both leave the row out");
}

/// With "all" Git does not even say that the folder of a submodule is gone, or a file. What is staged is shown, and Stage
/// takes the submodule when it is named.
#[test]
fn a_submodule_ignored_altogether_can_be_gone() {
    let sandbox = Sandbox::new("w2_submodule_gone");
    let (path, _origin) = submodule_fixture(&sandbox);
    let texts = [".git/config", ".gitmodules"].map(|file| std::fs::read_to_string(path.join(file)).unwrap());
    let set = |general: &str, own: &str, shared: &str| {
        let line = |section: &str, key: &str, rule: &str| match rule {
            "" => String::new(),
            _ => format!("[{section}]\n\t{key} = {rule}\n"),
        };
        let sub = r#"submodule "sub""#;
        let rules = line("diff", "ignoreSubmodules", general) + &line(sub, "ignore", own);
        std::fs::write(path.join(".git/config"), format!("{}{rules}", texts[0])).unwrap();
        std::fs::write(path.join(".gitmodules"), format!("{}{}", texts[1], line(sub, "ignore", shared))).unwrap();
    };
    let mut gone: Option<Change> = None;
    for in_place in ["", "a file"] {
        std::fs::remove_dir_all(path.join("sub")).unwrap();
        if !in_place.is_empty() {
            sandbox.write(&path, "sub", in_place);
        }
        for general in ["", "none", "dirty", "all"] {
            for own in ["", "none", "dirty", "all"] {
                for shared in ["", "none", "all"] {
                    set(general, own, shared);
                    let what = format!("{in_place:?}: diff {general:?}, own {own:?}, .gitmodules {shared:?}");
                    let status = assert_same(&path, &what);
                    let most_specific = [own, shared, general].into_iter().find(|rule| !rule.is_empty());
                    let listed = status.changes.iter().find(|change| change.path == "sub").cloned();
                    assert_eq!(listed.is_some(), most_specific != Some("all"), "{what}");
                    gone = gone.or(listed);
                }
            }
        }
        if in_place.is_empty() {
            std::fs::create_dir(path.join("sub")).unwrap();
        }
    }
    // not declared: its own rule does not apply, the general one does
    std::fs::remove_file(path.join("sub")).unwrap();
    set("", "all", "");
    let declared = std::fs::read_to_string(path.join(".gitmodules")).unwrap();
    std::fs::write(path.join(".gitmodules"), declared.replace("path = sub", "path = elsewhere")).unwrap();
    let listed = |status: &RepositoryStatus| status.changes.iter().any(|change| change.path == "sub");
    assert!(listed(&assert_same(&path, "its own rule")));
    set("all", "", "");
    std::fs::write(path.join(".gitmodules"), declared.replace("path = sub", "path = elsewhere")).unwrap();
    assert!(!listed(&assert_same(&path, "the general rule")));
    set("", "all", "");
    let built_in = native();
    let location = built_in.open(&path).unwrap();
    // what is not listed is not staged with all the rest, and is not in the commit
    sandbox.write(&path, "a.txt", "changed\n");
    built_in.stage(&location, &built_in.status(&location).unwrap().changes).unwrap();
    run(&path, &["config", "user.name", "Test"]);
    run(&path, &["config", "user.email", "test@example.com"]);
    built_in.commit(&location, "everything listed", None, None, &Default::default()).unwrap();
    assert_eq!(run(&path, &["show", "--format=", "--name-only", "HEAD"]), "a.txt\n");
    assert!(run(&path, &["ls-tree", "HEAD", "sub"]).starts_with("160000 commit "));
    assert_same(&path, "after a commit of all that is listed");
    // by its name it is
    built_in.stage(&location, &[gone.unwrap()]).unwrap();
    assert_eq!(run(&path, &["ls-files", "--", "sub"]), "");
    let status = assert_same(&path, "its deletion is staged");
    assert!(status.changes.iter().any(|change| change.path == "sub" && change.index_code == 'D'), "{status:?}");
}

#[test]
fn big_and_version_4_indexes_match_git() {
    let sandbox = Sandbox::new("w2_big_index");
    let path = sandbox.init("repo");
    for number in 0..13_500 {
        sandbox.write(&path, &format!("d{}/f{number}.txt", number % 90), &format!("{number}\n"));
    }
    sandbox.commit(&path, "many");
    sandbox.write(&path, "d3/f3.txt", "changed\n");
    sandbox.write(&path, "d4/new.txt", "new\n");
    assert_same(&path, "more than 12,000 entries");
    run(&path, &["update-index", "--index-version", "4"]);
    assert_same(&path, "an index of version 4");
    run(&path, &["update-index", "--index-version", "3"]);
    assert_same(&path, "an index of version 3");
}

#[test]
fn flagged_index_entries_are_read_as_git_reads_them() {
    let sandbox = Sandbox::new("w2_flags");
    let path = repo(&sandbox, &[("a.txt", "one\n"), ("b.txt", "two\n"), ("c.txt", "three\n")]);
    run(&path, &["update-index", "--skip-worktree", "a.txt"]);
    sandbox.write(&path, "a.txt", "edited\n");
    assert_same(&path, "skip-worktree");
    run(&path, &["update-index", "--no-skip-worktree", "a.txt"]);
    run(&path, &["update-index", "--assume-unchanged", "b.txt"]);
    sandbox.write(&path, "b.txt", "edited\n");
    assert_same(&path, "assume-unchanged");
    run(&path, &["update-index", "--no-assume-unchanged", "b.txt"]);
    // An intent-to-add entry is named as unread; the other rows are Git's (`native_status_g2`).
    sandbox.write(&path, "new.txt", "n\n");
    run(&path, &["add", "--intent-to-add", "new.txt"]);
    let built_in = native();
    let location = built_in.open(&path).expect("open");
    let status = built_in.status(&location).expect("the status without the intent-to-add file");
    assert_eq!(status.unread.iter().map(|u| u.path.as_str()).collect::<Vec<_>>(), ["new.txt"], "{status:?}");
    assert!(status.unread[0].reason.contains("intent-to-add"), "{status:?}");
}

#[test]
fn excludes_and_attributes_files_from_the_configuration_are_followed() {
    let sandbox = Sandbox::new("w2_excludes");
    let path = repo(&sandbox, &[("a.txt", "one\r\ntwo\r\n"), ("b.bin", "bin\n")]);
    let excludes = sandbox.path(&["excludes"]);
    std::fs::write(&excludes, "*.tmp\nscratch/\n").unwrap();
    let attributes = sandbox.path(&["attributes"]);
    std::fs::write(&attributes, "*.txt text eol=crlf\n*.bin binary -diff merge=custom linguist-generated\n").unwrap();
    run(&path, &["config", "core.excludesFile", excludes.to_str().unwrap()]);
    run(&path, &["config", "core.attributesFile", attributes.to_str().unwrap()]);
    sandbox.write(&path, "x.tmp", "ignored\n");
    sandbox.write(&path, "scratch/y.txt", "ignored\n");
    sandbox.write(&path, "z.txt", "kept\n");
    sandbox.write(&path, "a.txt", "one\r\ntwo changed\r\n");
    assert_same(&path, "core.excludesFile and core.attributesFile");
    // A filter in the attributes file is Git's to apply: the file it converts is named as unread (a file of the same
    // size as it was, which Git reads; one of another size is modified to Git without being read, and a row here).
    sandbox.write(&path, "a.txt", "uno\r\ntwo\r\n");
    run(&path, &["config", "filter.shout.clean", "tr a-z A-Z"]);
    std::fs::write(&attributes, "*.txt filter=shout\n").unwrap();
    let built_in = native();
    let location = built_in.open(&path).expect("open");
    let status = built_in.status(&location).expect("the status without the converted file");
    assert_eq!(status.unread.iter().map(|u| u.path.as_str()).collect::<Vec<_>>(), ["a.txt"], "{status:?}");
}

#[test]
fn binary_and_other_harmless_attributes_no_longer_decline() {
    let sandbox = Sandbox::new("w2_harmless_attributes");
    let path = repo(
        &sandbox,
        &[
            (
                ".gitattributes",
                "*.png binary\n*.dat -diff -merge export-ignore\n* text=auto\n*.lock linguist-generated\n",
            ),
            ("a.png", "png\n"),
            ("b.dat", "dat\n"),
            ("c.txt", "text\n"),
        ],
    );
    sandbox.write(&path, "a.png", "png changed\n");
    sandbox.write(&path, "c.txt", "text\r\nchanged\r\n");
    assert_same(&path, "binary, -diff and linguist attributes");
    // A filter only Git applies: the file it converts is named as unread, the status stays (see `native_status_g2`).
    // The file has the size it was committed with, so Git has to read it.
    sandbox.write(&path, "c.txt", "TEXT\n");
    run(&path, &["config", "filter.shout.clean", "tr a-z A-Z"]);
    run(&path, &["config", "filter.shout.smudge", "cat"]);
    sandbox.write(&path, ".gitattributes", "*.txt filter=shout\n");
    let built_in = native();
    let location = built_in.open(&path).expect("open");
    let status = built_in.status(&location).expect("the status without the converted file");
    assert_eq!(status.unread.iter().map(|u| u.path.as_str()).collect::<Vec<_>>(), ["c.txt"], "{status:?}");
    assert!(status.unread[0].reason.contains("filter"), "{status:?}");
    assert!(status.changes.iter().all(|change| change.path != "c.txt"), "{status:?}");
}

#[test]
fn a_configured_filter_matters_only_where_an_attribute_uses_it() {
    let sandbox = Sandbox::new("w2_filter_config");
    let path = repo(&sandbox, &[("a.txt", "one\n")]);
    run(&path, &["config", "filter.shout.clean", "tr a-z A-Z"]);
    run(&path, &["config", "filter.shout.smudge", "cat"]);
    sandbox.write(&path, "a.txt", "two\n");
    assert_same(&path, "a filter that no attribute uses");
}

#[test]
fn worktree_specific_configuration_is_read() {
    let sandbox = Sandbox::new("w2_worktree_config");
    let path = repo(&sandbox, &[("a.txt", TEXT)]);
    run(&path, &["config", "extensions.worktreeConfig", "true"]);
    run(&path, &["config", "--worktree", "status.renames", "false"]);
    run(&path, &["mv", "a.txt", "b.txt"]);
    assert_same(&path, "status.renames=false in config.worktree");
}

#[test]
fn ahead_behind_a_gone_upstream_and_an_unborn_branch_with_upstream_match_git() {
    let sandbox = Sandbox::new("w2_tracking");
    let remote = sandbox.path(&["remote.git"]);
    run(&sandbox.root, &["init", "--quiet", "--bare", "--initial-branch=main", remote.to_str().unwrap()]);
    let path = repo(&sandbox, &[("a.txt", "1\n")]);
    run(&path, &["remote", "add", "origin", remote.to_str().unwrap()]);
    run(&path, &["push", "--quiet", "-u", "origin", "main"]);
    // Diverged, with a merge commit on the way.
    run(&path, &["checkout", "--quiet", "-b", "side"]);
    sandbox.write(&path, "s.txt", "s\n");
    sandbox.commit(&path, "side");
    run(&path, &["checkout", "--quiet", "main"]);
    for number in 0..15 {
        sandbox.write(&path, "a.txt", &format!("local {number}\n"));
        sandbox.commit(&path, "local");
    }
    run(&path, &["merge", "--quiet", "--no-ff", "-m", "merge", "side"]);
    let other = sandbox.path(&["other"]);
    run(&sandbox.root, &["clone", "--quiet", remote.to_str().unwrap(), other.to_str().unwrap()]);
    sandbox.write(&other, "o.txt", "o\n");
    sandbox.commit(&other, "elsewhere");
    run(&other, &["push", "--quiet", "origin", "main"]);
    run(&path, &["fetch", "--quiet", "origin"]);
    let status = assert_same(&path, "diverged from the upstream");
    assert!(status.ahead > 12 && status.behind == 1, "{status:?}");
    // The tracking reference is gone.
    run(&path, &["update-ref", "-d", "refs/remotes/origin/main"]);
    assert_same(&path, "an upstream that is gone");
    // An unborn branch that names an upstream.
    let unborn = sandbox.path(&["unborn"]);
    std::fs::create_dir_all(&unborn).unwrap();
    run(&unborn, &["init", "--quiet", "--initial-branch=main"]);
    run(&unborn, &["config", "branch.main.remote", "origin"]);
    run(&unborn, &["config", "branch.main.merge", "refs/heads/main"]);
    run(&unborn, &["remote", "add", "origin", remote.to_str().unwrap()]);
    assert_same(&unborn, "an unborn branch with an upstream");
}

#[test]
fn a_held_index_lock_does_not_stop_the_read() {
    let sandbox = Sandbox::new("w2_index_lock");
    let path = repo(&sandbox, &[("a.txt", "one\n")]);
    sandbox.write(&path, "a.txt", "two\n");
    std::fs::write(path.join(".git").join("index.lock"), "").unwrap();
    let built_in = native();
    let location = built_in.open(&path).unwrap();
    let status = built_in.status(&location).expect("a held lock is not a reason");
    assert_eq!(status.changes.len(), 1);
    assert!(path.join(".git").join("index.lock").exists(), "the read leaves the lock alone");
}

#[test]
fn renames_that_could_pair_either_way_are_paired_as_git_pairs_them_and_unique_ones_match_git() {
    let sandbox = Sandbox::new("w2_rename_ties");
    // Two deleted files with the same content and one added file with it: Git picks by name, libgit2 may not.
    let path = sandbox.init("tie");
    sandbox.write(&path, "a.txt", "same content\nsecond line\nthird line\n");
    sandbox.write(&path, "b.txt", "same content\nsecond line\nthird line\n");
    sandbox.commit(&path, "two identical files");
    run(&path, &["rm", "--quiet", "a.txt", "b.txt"]);
    sandbox.write(&path, "c.txt", "same content\nsecond line\nthird line\n");
    run(&path, &["add", "c.txt"]);
    assert_same(&path, "a tie: Git pairs by file name, then by order");
    // Distinct contents pair without doubt, whatever the order of the names.
    let path = sandbox.init("untied");
    sandbox.write(&path, "a.txt", "alpha alpha alpha\nalpha two\nalpha three\n");
    sandbox.write(&path, "b.txt", "beta beta beta\nbeta two\nbeta three\n");
    sandbox.commit(&path, "two files");
    run(&path, &["mv", "a.txt", "z.txt"]);
    run(&path, &["mv", "b.txt", "y.txt"]);
    assert_same(&path, "two renames");
}

#[test]
fn a_setting_without_a_value_is_a_boolean_true_and_does_not_panic() {
    // `[status] renames` alone means true; git2's `value()` panics on an entry with no value.
    for section in ["status", "diff"] {
        let sandbox = Sandbox::new("w2_valueless");
        let path = repo(&sandbox, &[("a.txt", TEXT)]);
        let config = path.join(".git").join("config");
        let mut text = std::fs::read_to_string(&config).unwrap();
        text.push_str(&format!("[{section}]\n\trenames\n"));
        std::fs::write(&config, text).unwrap();
        run(&path, &["mv", "a.txt", "b.txt"]);
        assert_same(&path, &format!("[{section}] renames with no value"));
    }
}

/// A folder with so many files that several workers share them (`native_ignore`): of each kind some, and then the whole folder
/// under another name.
#[test]
fn a_folder_with_very_many_files_matches_git() {
    let sandbox = Sandbox::new("w2_many_files");
    let path = repo(&sandbox, &[("other/a.txt", TEXT), (".gitignore", "*.log\n")]);
    for n in 0..1300 {
        sandbox.write(&path, &format!("big/f{n}.txt"), &format!("{n}\n"));
    }
    sandbox.write(&path, "big/in/deeper/t.txt", TEXT);
    sandbox.write(&path, "big/.gitignore", "left*\n!kept.log\n");
    sandbox.commit(&path, "many");
    assert_same(&path, "nothing changed");
    for n in 0..1300 {
        let file = path.join(format!("big/f{n}.txt"));
        match n % 97 {
            0 => drop(sandbox.write(&path, &format!("big/f{n}.txt"), &format!("changed {n}\n"))),
            1 => std::fs::remove_file(file).unwrap(),
            2 => {
                std::fs::remove_file(&file).unwrap();
                std::fs::create_dir(&file).unwrap();
                sandbox.write(&path, &format!("big/f{n}.txt/inside.txt"), "in\n");
            }
            3 => drop(sandbox.write(&path, &format!("big/new{n}.txt"), "new\n")),
            4 => drop(sandbox.write(&path, &format!("big/new{n}.log"), "ignored\n")),
            5 => drop(sandbox.write(&path, &format!("big/left{n}.txt"), "ignored\n")),
            _ => {}
        }
    }
    sandbox.write(&path, "big/kept.log", "not ignored\n");
    sandbox.write(&path, "big/in/deeper/t.txt", "changed\n");
    let status = assert_same(&path, "some of each kind");
    assert!(status.changes.iter().any(|change| change.path == "big/kept.log" && change.is_untracked));

    run(&path, &["reset", "--quiet", "--hard"]);
    run(&path, &["clean", "--quiet", "-fdx"]);
    run(&path, &["mv", "big", "moved"]);
    let status = assert_same(&path, "the whole folder under another name");
    assert_eq!(status.changes.len(), 1302);
    assert!(status.changes.iter().all(|change| change.old_path.is_some()));
    std::fs::rename(path.join("moved"), path.join("again")).unwrap();
    assert_same(&path, "and moved once more, not staged");
}
