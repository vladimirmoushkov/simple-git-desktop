//! A repository with `core.worktree` (every submodule Git makes has one: `worktree = ../../../<path>` in its Git
//! directory, and a `.git` file in its folder) opens without a Git program and reads what Git reads. Each case is
//! compared with the `git rev-parse` of the installed Git and, for what is read under that working folder (status,
//! ignored files, attributes, the branches), with Git's own answer. A `core.worktree` that names another folder than the
//! one the search found the repository in is the one case that is declined (`Unsupported`), never guessed.

mod common;

use common::{Sandbox, run, run_with};
use sgd_core::{Git, RepositoryLocation, unsupported};
use std::path::{Path, PathBuf};

fn native() -> Git {
    common::native(Vec::new())
}

fn same(left: &Path, right: &Path) -> bool {
    let key = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    key(left) == key(right)
}

/// `git rev-parse` from `directory`: common dir, git dir, bare, inside the working tree, top level.
fn oracle(environment: &[(&str, &str)], directory: &Path) -> Option<Vec<String>> {
    let output = common::command()
        .current_dir(directory)
        .args([
            "rev-parse",
            "--path-format=absolute",
            "--git-common-dir",
            "--absolute-git-dir",
            "--is-bare-repository",
            "--is-inside-work-tree",
            "--show-toplevel",
        ])
        .envs(environment.iter().copied())
        .output()
        .expect("run git");
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let lines: Vec<String> = text.lines().map(str::to_string).collect();
    (output.status.success() && lines.len() == 5).then_some(lines)
}

fn assert_same_as_git(location: &RepositoryLocation, expected: &[String], case: &str) {
    assert!(same(&location.common_directory, Path::new(&expected[0])), "{case}: common dir {location:?}");
    assert!(same(&location.git_directory, Path::new(&expected[1])), "{case}: git dir {location:?}");
    assert_eq!(location.is_bare, expected[2] == "true", "{case}: bare");
    assert_eq!(expected[3], "true", "{case}: Git says the folder is inside the working tree");
    let ours = location.worktree_path.as_deref().unwrap_or_else(|| panic!("{case}: no working folder"));
    assert!(same(ours, Path::new(&expected[4])), "{case}: working folder {ours:?} vs {}", expected[4]);
}

fn compare(git: &Git, path: &Path, case: &str) -> RepositoryLocation {
    let expected = oracle(&[], path).unwrap_or_else(|| panic!("{case}: Git itself failed here"));
    let location = git.open(path).unwrap_or_else(|error| panic!("{case}: {error:#}"));
    assert_same_as_git(&location, &expected, case);
    location
}

fn summary(status: &sgd_core::RepositoryStatus) -> Vec<String> {
    let mut lines: Vec<String> =
        status.changes.iter().map(|c| format!("{}{} {}", c.index_code, c.worktree_code, c.path)).collect();
    lines.sort();
    lines
}

/// The Git directory a submodule folder's `.git` file leads to.
fn git_directory_of(module: &Path) -> PathBuf {
    let line = std::fs::read_to_string(module.join(".git")).unwrap();
    module.join(line.trim().trim_start_matches("gitdir:").trim())
}

/// A superproject with one submodule made by Git's own `submodule add`.
fn superproject(sandbox: &Sandbox) -> (PathBuf, PathBuf) {
    let upstream = sandbox.init("upstream");
    sandbox.write(&upstream, "lib.txt", "one\n");
    sandbox.write(&upstream, "src/deep/a.txt", "deep\n");
    sandbox.commit(&upstream, "Start the library");
    let root = sandbox.init("super");
    sandbox.write(&root, "README.md", "# Super\n");
    sandbox.commit(&root, "Start the superproject");
    run(
        &root,
        &["-c", "protocol.file.allow=always", "submodule", "add", "--quiet", upstream.to_str().unwrap(), "libs/lib"],
    );
    run(&root, &["commit", "--quiet", "-m", "Add the submodule"]);
    let module = root.join("libs").join("lib");
    (root, module)
}

#[test]
fn a_submodule_made_by_git_opens_from_its_folder_and_from_below_it() {
    let sandbox = Sandbox::new("cwt_submodule");
    let (_root, module) = superproject(&sandbox);
    // (the Git directory's configuration really has the setting this test is about)
    let config = std::fs::read_to_string(git_directory_of(&module).join("config")).unwrap();
    assert!(config.contains("worktree ="), "Git did not write core.worktree: {config}");
    let git = native();
    compare(&git, &module, "the submodule's folder");
    compare(&git, &module.join("src"), "a folder below it");
    compare(&git, &module.join("src").join("deep"), "two folders below it");
    assert!(git.cli_attempts().is_empty(), "{:?}", git.cli_attempts());
}

#[test]
fn what_is_read_under_the_working_folder_is_what_git_reads() {
    let sandbox = Sandbox::new("cwt_reads");
    let (root, module) = superproject(&sandbox);
    let git_directory = git_directory_of(&module);
    // Ignore rules: the working folder's .gitignore, the Git directory's info/exclude.
    sandbox.write(&module, ".gitignore", "ignored-by-file.txt\n");
    std::fs::create_dir_all(git_directory.join("info")).unwrap();
    std::fs::write(git_directory.join("info").join("exclude"), "ignored-by-info.txt\n").unwrap();
    // Attributes: the working folder's .gitattributes, the Git directory's info/attributes.
    sandbox.write(&module, ".gitattributes", "*.crlf text eol=crlf\n");
    std::fs::write(git_directory.join("info").join("attributes"), "*.bin -text\n").unwrap();
    sandbox.write_bytes(&module, "a.crlf", b"line\r\nline\r\n");
    run(&module, &["add", ".gitattributes", "a.crlf", ".gitignore"]);
    run(&module, &["commit", "--quiet", "-m", "Rules"]);
    // Changes of every kind.
    sandbox.write(&module, "lib.txt", "edited\n");
    sandbox.write(&module, "untracked.txt", "new\n");
    sandbox.write(&module, "ignored-by-file.txt", "x\n");
    sandbox.write(&module, "ignored-by-info.txt", "x\n");
    sandbox.write_bytes(&module, "a.crlf", b"line\r\nline\r\nmore\r\n");
    sandbox.write_bytes(&module, "b.bin", b"x\r\ny\r\n");
    sandbox.write(&module, "src/deep/a.txt", "deep edited\n");
    sandbox.write(&module, "staged.txt", "staged\n");
    run(&module, &["add", "staged.txt"]);

    let built_in = native();
    let location = compare(&built_in, &module, "the submodule with changes");
    let ours = built_in.status(&location).expect("status under core.worktree");
    let expected = common::oracle::workspace_status(&module).expect("Git's status");
    assert_eq!(summary(&ours), summary(&expected));
    assert!(summary(&ours).iter().any(|line| line.ends_with("untracked.txt")), "{:?}", summary(&ours));
    assert!(!summary(&ours).iter().any(|line| line.contains("ignored-by")), "{:?}", summary(&ours));
    // The branches and the tips of the repository (they live in the Git directory, whatever the working folder is).
    let tips = built_in.list_branch_tips(&location).expect("branch tips under core.worktree");
    let expected_tips = common::oracle::branch_tips(&module);
    assert!(!expected_tips.is_empty(), "Git lists the submodule's branches");
    assert_eq!(format!("{tips:?}"), format!("{expected_tips:?}"));
    // The superproject sees the submodule as a changed entry, as it did before.
    let super_status = built_in.status(&built_in.open(&root).unwrap()).expect("the superproject's status");
    let super_expected = common::oracle::workspace_status(&root).unwrap();
    assert!(!super_expected.changes.is_empty(), "Git lists the submodule in the superproject");
    assert_eq!(summary(&super_status), summary(&super_expected));
    assert!(built_in.cli_attempts().is_empty(), "{:?}", built_in.cli_attempts());
}

#[test]
fn an_absolute_and_a_relative_core_worktree_that_name_the_folder_open_as_git_opens_them() {
    let sandbox = Sandbox::new("cwt_forms");
    let (_root, module) = superproject(&sandbox);
    let git = native();
    // The relative form Git wrote is already covered; rewrite it absolute, then relative with extra `..` and `.`.
    let forms = [
        module.to_str().unwrap().to_string(),
        module.to_str().unwrap().replace('\\', "/"),
        "../../../../libs/lib/".to_string(),
        "../../../../libs/./lib".to_string(),
        "../../../../libs/../libs/lib".to_string(),
    ];
    for form in forms {
        let file = git_directory_of(&module).join("config");
        run_with(&[], &sandbox.root, &["config", "--file", file.to_str().unwrap(), "core.worktree", &form]);
        let case = format!("core.worktree = {form}");
        let expected = oracle(&[], &module);
        let opened = git.open(&module);
        match (expected, opened) {
            (Some(expected), Ok(location)) => assert_same_as_git(&location, &expected, &case),
            (None, Err(error)) => assert!(unsupported(&error).is_none(), "{case}: {error:#}"),
            // Every form Git opens is opened, in the same folder: a supported form that is declined is a failure.
            (Some(_), Err(error)) => panic!("{case}: Git opens it and the engine does not: {error:#}"),
            (None, Ok(location)) => panic!("{case}: Git refuses and the engine opened {location:?}"),
        }
    }
    assert!(git.cli_attempts().is_empty());
}

#[test]
fn a_ceiling_folder_stops_the_search_for_a_submodule_as_it_does_for_git() {
    let sandbox = Sandbox::new("cwt_ceiling");
    let (_root, module) = superproject(&sandbox);
    let below = module.join("src");
    let ceiling = module.to_str().unwrap().to_string();
    let git = common::native([("GIT_CEILING_DIRECTORIES".to_string(), ceiling.clone())]);
    // Git must not climb into the ceiling folder itself: from below it nothing is found.
    assert!(oracle(&[("GIT_CEILING_DIRECTORIES", &ceiling)], &below).is_none());
    let error = git.open(&below).unwrap_err();
    assert!(unsupported(&error).is_none(), "{error:#}");
    // The folder itself is still opened, and a ceiling above it changes nothing.
    let expected = oracle(&[("GIT_CEILING_DIRECTORIES", &ceiling)], &module).expect("Git opens the folder");
    assert_same_as_git(&git.open(&module).unwrap(), &expected, "the folder at its ceiling");
    let above = sandbox.root.to_str().unwrap().to_string();
    let git = common::native([("GIT_CEILING_DIRECTORIES".to_string(), above.clone())]);
    let expected = oracle(&[("GIT_CEILING_DIRECTORIES", &above)], &below).expect("Git finds it");
    assert_same_as_git(&git.open(&below).unwrap(), &expected, "a ceiling above");
}

#[test]
fn a_core_worktree_that_names_another_folder_is_declined_and_nothing_else_is() {
    let sandbox = Sandbox::new("cwt_elsewhere");
    let (_root, module) = superproject(&sandbox);
    let elsewhere = sandbox.path(&["elsewhere"]);
    std::fs::create_dir_all(&elsewhere).unwrap();
    run_with(&[], &module, &["config", "core.worktree", elsewhere.to_str().unwrap()]);
    let git = native();
    let error = git.open(&module).unwrap_err();
    assert!(unsupported(&error).is_some(), "{error:#}");
    // The same for an ordinary checkout whose configuration points at another folder.
    let repo = sandbox.init("plain");
    sandbox.write(&repo, "a.txt", "one\n");
    sandbox.commit(&repo, "first");
    run_with(&[], &repo, &["config", "core.worktree", elsewhere.to_str().unwrap()]);
    let error = git.open(&repo).unwrap_err();
    assert!(unsupported(&error).is_some(), "{error:#}");
    // A linked worktree of a repository with core.worktree is declined as well (Git ignores the setting there).
    let main = sandbox.init("main");
    sandbox.write(&main, "a.txt", "one\n");
    sandbox.commit(&main, "first");
    let linked = sandbox.path(&["linked"]);
    run(&main, &["worktree", "add", "--quiet", "-b", "side", linked.to_str().unwrap()]);
    run_with(&[], &main, &["config", "core.worktree", main.to_str().unwrap()]);
    // Git opens it (it ignores the setting there), and so does the engine, in the same folder.
    let expected = oracle(&[], &linked).expect("Git opens the linked worktree");
    let location = git.open(&linked).unwrap_or_else(|error| panic!("a linked worktree is declined: {error:#}"));
    assert_same_as_git(&location, &expected, "a linked worktree");
    assert!(git.cli_attempts().is_empty());
}

#[test]
fn the_changes_inside_a_submodule_are_counted_as_git_lists_them() {
    let sandbox = Sandbox::new("cwt_count");
    let (root, module) = superproject(&sandbox);
    sandbox.write(&module, "lib.txt", "edited inside\n");
    sandbox.write(&module, "notes.txt", "untracked inside\n");
    sandbox.write(&module, "build/a.txt", "a\n");
    sandbox.write(&module, "build/b.txt", "b\n");
    let built_in = native();
    let cancel = sgd_core::Cancel::new();
    let checkout = built_in
        .list_submodules(&built_in.open(&root).unwrap())
        .unwrap()
        .into_iter()
        .find(|entry| entry.path == "libs/lib")
        .unwrap()
        .checkout()
        .unwrap();
    // What `git status` lists: the modified file, the untracked file and the untracked folder.
    let listed = run(&module, &["status", "--porcelain=v2", "-z", "--no-renames"]);
    let expected = listed.split('\0').filter(|record| !record.is_empty()).count();
    assert_eq!(expected, 3, "{listed:?}");
    assert_eq!(built_in.count_changes_inside(&checkout, 100, &cancel).unwrap(), expected);
    assert!(built_in.has_changes_inside(&checkout, &cancel).unwrap());
    assert!(built_in.cli_attempts().is_empty(), "{:?}", built_in.cli_attempts());
}

/// `core.worktree` in a worktree's own `config.worktree` (with `extensions.worktreeConfig`) is read after `config` and
/// wins, in the main checkout and in a linked worktree (there it is the only place the setting is read from). What the
/// engine does is Git's: open at the folder Git works in, or decline by name; never open at a folder Git does not use.
#[test]
fn a_core_worktree_in_config_worktree_is_read_as_git_reads_it() {
    let sandbox = Sandbox::new("cwt_config_worktree");
    let git = native();
    let elsewhere = sandbox.path(&["elsewhere"]);
    std::fs::create_dir_all(&elsewhere).unwrap();
    let make = |name: &str| {
        let main = sandbox.init(name);
        sandbox.write(&main, "a.txt", "one\n");
        sandbox.commit(&main, "first");
        run(&main, &["config", "extensions.worktreeConfig", "true"]);
        let linked = sandbox.path(&[&format!("{name}-linked")]);
        run(&main, &["worktree", "add", "--quiet", "-b", &format!("{name}-side"), linked.to_str().unwrap()]);
        (main, linked)
    };
    // the linked worktree's own file names another folder: Git works there (its top level), not in the linked folder
    let (main, linked) = make("lw-other");
    run(&linked, &["config", "--worktree", "core.worktree", elsewhere.to_str().unwrap()]);
    let expected = oracle(&[], &linked).expect("Git opens the linked worktree");
    assert!(same(Path::new(&expected[4]), &elsewhere), "Git's top level is the named folder: {expected:?}");
    match git.open(&linked) {
        Ok(location) => assert_same_as_git(&location, &expected, "a linked worktree naming another folder"),
        Err(error) => assert!(
            unsupported(&error).is_some() && reason(&error).contains("another folder"),
            "a named decline, not a failure: {error:#}"
        ),
    }
    // the linked worktree's own file names the linked folder: Git opens it there, so does the engine
    let (_main, linked) = make("lw-own");
    run(&linked, &["config", "--worktree", "core.worktree", linked.to_str().unwrap()]);
    let expected = oracle(&[], &linked).expect("Git opens the linked worktree");
    let location = git.open(&linked).unwrap_or_else(|error| panic!("a linked worktree naming itself: {error:#}"));
    assert_same_as_git(&location, &expected, "a linked worktree naming its own folder");
    // the main checkout's `config.worktree` names the checkout itself: Git opens it, so does the engine
    let (main_own, _linked) = make("mw-own");
    run(&main_own, &["config", "--worktree", "core.worktree", main_own.to_str().unwrap()]);
    let expected = oracle(&[], &main_own).expect("Git opens the checkout");
    let location = git.open(&main_own).unwrap_or_else(|error| panic!("the checkout naming itself: {error:#}"));
    assert_same_as_git(&location, &expected, "the main checkout naming its own folder");
    // the main checkout's `config.worktree` names another folder: a named decline in its own words
    let (main_other, _linked) = make("mw-other");
    run(&main_other, &["config", "--worktree", "core.worktree", elsewhere.to_str().unwrap()]);
    let error = git.open(&main_other).expect_err("another folder is declined");
    assert!(unsupported(&error).is_some() && reason(&error).contains("another folder"), "{error:#}");
    assert!(!reason(&error).contains("user or system"), "{error:#}");
    let _ = main;
    assert!(git.cli_attempts().is_empty(), "{:?}", git.cli_attempts());
}

/// With `extensions.worktreeConfig` on, Git reads `core.worktree` from the shared `config` in a linked worktree too (it
/// ignores it there when the extension is off). A linked worktree whose shared configuration names another folder is
/// worked in at that folder by Git: the engine must not open (and stage in) the linked folder.
#[test]
fn a_shared_core_worktree_reaches_a_linked_worktree_only_when_the_extension_is_on() {
    let sandbox = Sandbox::new("cwt_shared_extension");
    let git = native();
    let elsewhere = sandbox.path(&["elsewhere"]);
    std::fs::create_dir_all(&elsewhere).unwrap();
    let make = |name: &str, extension: bool| {
        let main = sandbox.init(name);
        sandbox.write(&main, "a.txt", "one\n");
        sandbox.commit(&main, "first");
        let linked = sandbox.path(&[&format!("{name}-linked")]);
        run(&main, &["worktree", "add", "--quiet", "-b", &format!("{name}-side"), linked.to_str().unwrap()]);
        if extension {
            run(&main, &["config", "extensions.worktreeConfig", "true"]);
        }
        run(&main, &["config", "core.worktree", elsewhere.to_str().unwrap()]);
        (main, linked)
    };
    // the extension is on: Git works in the folder the shared configuration names
    let (_main, linked) = make("on", true);
    let expected = oracle(&[], &linked).expect("Git works in the named folder");
    assert!(same(Path::new(&expected[4]), &elsewhere), "Git's top level is the named folder: {expected:?}");
    match git.open(&linked) {
        Ok(location) => assert_same_as_git(&location, &expected, "a shared core.worktree, extension on"),
        Err(error) => assert!(
            unsupported(&error).is_some() && reason(&error).contains("another folder"),
            "a named decline, not a failure: {error:#}"
        ),
    }
    // the extension is off: Git ignores the shared entry in a linked worktree and works in the linked folder
    let (_main, linked) = make("off", false);
    let expected = oracle(&[], &linked).expect("Git opens the linked worktree");
    assert!(same(Path::new(&expected[4]), &linked), "{expected:?}");
    let location = git.open(&linked).unwrap_or_else(|error| panic!("a linked worktree, extension off: {error:#}"));
    assert_same_as_git(&location, &expected, "a shared core.worktree, extension off");
    assert!(git.cli_attempts().is_empty(), "{:?}", git.cli_attempts());
}

/// The same rule for `core.bare`: a linked worktree of a bare repository, with the extension on and the shared
/// `core.bare=true`, is bare to Git (a work-tree command fails there); with the extension off, or `core.bare=false` in the
/// worktree's own file, Git works in the linked folder.
#[test]
fn a_shared_core_bare_reaches_a_linked_worktree_only_when_the_extension_is_on() {
    let sandbox = Sandbox::new("cwt_shared_bare");
    let git = native();
    let make = |name: &str| {
        let source = sandbox.init(&format!("{name}-source"));
        sandbox.write(&source, "a.txt", "one\n");
        sandbox.commit(&source, "first");
        let bare = sandbox.path(&[&format!("{name}.git")]);
        run(&source, &["clone", "--quiet", "--bare", source.to_str().unwrap(), bare.to_str().unwrap()]);
        let linked = sandbox.path(&[&format!("{name}-linked")]);
        run(&bare, &["worktree", "add", "--quiet", "-b", &format!("{name}-side"), linked.to_str().unwrap()]);
        (bare, linked)
    };
    // extension on, nothing in the worktree's own file: bare to Git
    let (bare, linked) = make("on");
    run(&bare, &["config", "extensions.worktreeConfig", "true"]);
    assert!(oracle(&[], &linked).is_none(), "Git cannot work in a work tree there");
    let error = git.open(&linked).expect_err("a linked worktree that is bare to Git is not opened");
    assert!(reason(&error).contains("must be run in a work tree"), "{error:#}");
    // extension on, `core.bare=false` in the worktree's own file: Git works in the linked folder
    run(&linked, &["config", "--worktree", "core.bare", "false"]);
    let expected = oracle(&[], &linked).expect("Git works in the linked worktree");
    let location = git.open(&linked).unwrap_or_else(|error| panic!("{error:#}"));
    assert_same_as_git(&location, &expected, "core.bare=false in config.worktree");
    // extension off: the linked folder
    let (_bare, linked) = make("off");
    let expected = oracle(&[], &linked).expect("Git works in the linked worktree");
    let location = git.open(&linked).unwrap_or_else(|error| panic!("{error:#}"));
    assert_same_as_git(&location, &expected, "extension off");
    assert!(git.cli_attempts().is_empty(), "{:?}", git.cli_attempts());
}

/// The reason an `Unsupported` carries.
fn reason(error: &anyhow::Error) -> String {
    format!("{error:#}")
}

#[test]
fn a_bare_repository_with_a_core_worktree_opens_bare_as_git_does() {
    let sandbox = Sandbox::new("cwt_bare");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "one\n");
    sandbox.commit(&repo, "first");
    let elsewhere = sandbox.path(&["elsewhere"]);
    std::fs::create_dir_all(&elsewhere).unwrap();
    run(&repo, &["config", "core.bare", "true"]);
    run_with(&[], &repo, &["config", "core.worktree", elsewhere.to_str().unwrap()]);
    // Git warns that the two "do not make sense" and takes the repository as bare, with no working folder
    assert_eq!(run(&repo, &["rev-parse", "--is-bare-repository"]).trim(), "true");
    let git = native();
    let location = git.open(&repo).unwrap_or_else(|error| panic!("a bare repository is declined: {error:#}"));
    assert!(location.is_bare && location.worktree_path.is_none(), "{location:?}");
    assert!(git.cli_attempts().is_empty());
}

#[test]
fn a_setting_that_cannot_be_read_is_declined_with_its_own_words() {
    let sandbox = Sandbox::new("cwt_wording");
    let git = native();
    // another folder
    let repo = sandbox.init("elsewhere-repo");
    sandbox.write(&repo, "a.txt", "one\n");
    sandbox.commit(&repo, "first");
    let elsewhere = sandbox.path(&["elsewhere"]);
    std::fs::create_dir_all(&elsewhere).unwrap();
    run_with(&[], &repo, &["config", "core.worktree", elsewhere.to_str().unwrap()]);
    let error = git.open(&repo).unwrap_err();
    assert!(unsupported(&error).is_some() && reason(&error).contains("another folder"), "{error:#}");
    // `worktree = .`: the Git directory itself (Git takes it as the working folder and shows `.git` as its top level)
    let odd = sandbox.init("dot-repo");
    sandbox.write(&odd, "a.txt", "one\n");
    sandbox.commit(&odd, "first");
    run_with(&[], &odd, &["config", "core.worktree", "."]);
    let error = git.open(&odd).unwrap_err();
    assert!(unsupported(&error).is_some(), "a named decline, not a generic failure: {error:#}");
    // an entry with no value (Git stops with "bad config line")
    let empty = sandbox.init("valueless-repo");
    sandbox.write(&empty, "a.txt", "one\n");
    sandbox.commit(&empty, "first");
    let config = empty.join(".git").join("config");
    let mut text = std::fs::read_to_string(&config).unwrap();
    text.push_str("[core]\n\tworktree\n");
    std::fs::write(&config, text).unwrap();
    let error = git.open(&empty).unwrap_err();
    assert!(unsupported(&error).is_some() && reason(&error).contains("without a value"), "{error:#}");
    assert!(!reason(&error).contains("another folder"), "{error:#}");
    assert!(git.cli_attempts().is_empty());
}

/// The working folder can be spelled otherwise than the superproject's index has the submodule (`core.worktree` keeps
/// its own capitals on macOS): the superproject is still found, and the submodule by the index's name.
#[cfg(unix)]
#[test]
fn a_submodule_spelled_another_way_still_finds_its_superproject() {
    let sandbox = Sandbox::new("cwt_super");
    let (root, module) = superproject(&sandbox);
    let mut spellings = vec![root.join("alias")];
    std::os::unix::fs::symlink("libs/lib", &spellings[0]).unwrap();
    if cfg!(target_os = "macos") {
        spellings.push(root.join("LIBS").join("LIB"));
    }
    let git = native();
    let expected = git.find_superproject(&module).expect("a submodule");
    for spelled in spellings {
        let found = git.find_superproject(&spelled).unwrap_or_else(|| panic!("{}", spelled.display()));
        assert_eq!((found.path.as_str(), &found.worktree), ("libs/lib", &expected.worktree), "{}", spelled.display());
    }
}

/// Git reports the folder `core.worktree` names by its `real_path`: `.` and `..` worked out, links followed.
#[test]
fn a_core_worktree_written_in_another_way_gives_the_working_folder_git_reports() {
    let sandbox = Sandbox::new("cwt_spelled");
    let (root, module) = superproject(&sandbox);
    let file = git_directory_of(&module).join("config");
    let absolute = module.to_str().unwrap().replace('\\', "/");
    let around = format!("{}/../../libs/./lib/", absolute);
    #[cfg_attr(not(unix), allow(unused_mut))] // (one more is added on Unix)
    let mut values = vec![absolute, around, "../../../../libs/../libs/lib".to_string()];
    #[cfg(unix)]
    {
        let link = sandbox.path(&["link"]);
        std::os::unix::fs::symlink(&root, &link).unwrap();
        values.push(format!("{}/libs/lib", link.to_str().unwrap()));
    }
    #[cfg(not(unix))]
    let _ = root;
    for value in values {
        run_with(&[], &sandbox.root, &["config", "--file", file.to_str().unwrap(), "core.worktree", &value]);
        let expected = oracle(&[], &module).unwrap_or_else(|| panic!("Git does not open {value}"));
        let location = native().open(&module).unwrap_or_else(|error| panic!("{value}: {error:#}"));
        assert_eq!(
            location.worktree_path.as_deref().map(|path| path.to_string_lossy().replace('\\', "/")),
            Some(expected[4].clone()),
            "{value}"
        );
    }
}

/// An absolute `core.worktree` spelled in another case than the folder has names that folder (the disk ignores the case on
/// Windows and macOS); Git's working folder is the one the disk spells on Windows and the setting's spelling on macOS.
#[cfg(any(windows, target_os = "macos"))]
#[test]
fn a_core_worktree_in_another_case_gives_the_working_folder_git_reports() {
    let sandbox = Sandbox::new("cwt_case");
    let (_root, module) = superproject(&sandbox);
    let spelled = module.to_str().unwrap().to_uppercase();
    let file = git_directory_of(&module).join("config");
    run_with(&[], &sandbox.root, &["config", "--file", file.to_str().unwrap(), "core.worktree", &spelled]);
    let expected = oracle(&[], &module).expect("Git opens it");
    let location = native().open(&module).unwrap_or_else(|error| panic!("{error:#}"));
    assert_eq!(
        location.worktree_path.as_deref().map(|path| path.to_string_lossy().replace('\\', "/")),
        Some(expected[4].clone()),
        "the working folder as Git reports it"
    );
}
