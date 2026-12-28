//! Opening a repository without a Git program (`Git::native`), case by case against `git rev-parse` of the installed
//! Git, which only these tests run (the oracle). Each case compares the git directory, the common directory, the
//! working folder and bare-ness; the cases that Git rejects compare the failure's kind.

mod common;

use common::{Sandbox, run, run_with};
use sgd_core::{Git, RepositoryLocation, unsupported};
use std::path::{Path, PathBuf};

fn native() -> Git {
    common::git_executable(); // the shared test environment (HOME, XDG_CONFIG_HOME) is in place first
    common::native(Vec::new())
}

/// Two paths name the same place (long or short names, case on Windows, either slash).
fn same(left: &Path, right: &Path) -> bool {
    let key = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    key(left) == key(right)
}

struct Answer {
    common: PathBuf,
    git_directory: PathBuf,
    bare: bool,
    top_level: Option<PathBuf>,
}

/// What `git rev-parse` says from `directory`, or None when Git fails.
fn oracle(environment: &[(&str, &str)], directory: &Path) -> Option<Answer> {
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
    let lines: Vec<&str> = text.lines().collect();
    // Inside a bare repository Git exits 128 at `--show-toplevel` after printing the first four answers.
    if lines.len() >= 4 && lines[2] == "true" && lines[3] == "false" {
        return Some(Answer { common: lines[0].into(), git_directory: lines[1].into(), bare: true, top_level: None });
    }
    if !output.status.success() || lines.len() != 5 {
        return None;
    }
    Some(Answer {
        common: lines[0].into(),
        git_directory: lines[1].into(),
        bare: false,
        top_level: Some(lines[4].into()),
    })
}

fn assert_same_as_git(location: &RepositoryLocation, expected: &Answer, case: &str) {
    assert!(same(&location.git_directory, &expected.git_directory), "{case}: git dir {location:?}");
    assert!(same(&location.common_directory, &expected.common), "{case}: common dir {location:?}");
    assert_eq!(location.is_bare, expected.bare, "{case}: bare");
    match (&location.worktree_path, &expected.top_level) {
        (Some(ours), Some(theirs)) => assert!(same(ours, theirs), "{case}: working folder {ours:?} vs {theirs:?}"),
        (None, None) => {}
        (ours, theirs) => panic!("{case}: working folder {ours:?} vs {theirs:?}"),
    }
}

fn compare(path: &Path, case: &str) {
    let git = native();
    let expected = oracle(&[], path).unwrap_or_else(|| panic!("{case}: Git itself failed here"));
    let location = git.open(path).unwrap_or_else(|error| panic!("{case}: {error:#}"));
    assert_same_as_git(&location, &expected, case);
    assert!(git.cli_attempts().is_empty(), "{case}: {:?}", git.cli_attempts());
}

#[test]
fn an_ordinary_checkout() {
    let sandbox = Sandbox::new("open_ordinary");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "one\n");
    sandbox.commit(&repo, "first");
    compare(&repo, "ordinary");
}

#[test]
fn a_subfolder_opens_the_checkout_above() {
    let sandbox = Sandbox::new("open_subfolder");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "deep/er/a.txt", "one\n");
    sandbox.commit(&repo, "first");
    compare(&repo.join("deep").join("er"), "subfolder");
}

#[test]
fn a_linked_worktree_has_its_own_git_directory_and_the_common_one() {
    let sandbox = Sandbox::new("open_linked");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "one\n");
    sandbox.commit(&repo, "first");
    let linked = sandbox.path(&["linked"]);
    run(&repo, &["worktree", "add", "--quiet", "-b", "side", linked.to_str().unwrap()]);
    compare(&linked, "linked");
    compare(&repo, "main of a repository with a linked worktree");
    let location = native().open(&linked).unwrap();
    assert!(!same(&location.git_directory, &location.common_directory));
}

#[test]
fn a_dot_git_file_points_at_a_separate_git_directory() {
    let sandbox = Sandbox::new("open_dot_git_file");
    let repo = sandbox.path(&["repo"]);
    std::fs::create_dir_all(&repo).unwrap();
    let elsewhere = sandbox.path(&["elsewhere.git"]);
    run(&repo, &["init", "--quiet", "--initial-branch=main", "--separate-git-dir", elsewhere.to_str().unwrap()]);
    assert!(repo.join(".git").is_file());
    compare(&repo, ".git file");
}

#[test]
fn a_bare_repository() {
    let sandbox = Sandbox::new("open_bare");
    let bare = sandbox.path(&["bare.git"]);
    std::fs::create_dir_all(&bare).unwrap();
    run(&bare, &["init", "--quiet", "--bare", "--initial-branch=main"]);
    compare(&bare, "bare");
    assert!(native().open(&bare).unwrap().worktree_path.is_none());
}

#[test]
fn an_unborn_branch_and_a_detached_head() {
    let sandbox = Sandbox::new("open_unborn_detached");
    let repo = sandbox.init("repo");
    compare(&repo, "unborn");
    sandbox.write(&repo, "a.txt", "one\n");
    let id = sandbox.commit(&repo, "first");
    run(&repo, &["checkout", "--quiet", "--detach", &id]);
    compare(&repo, "detached");
}

#[test]
fn a_folder_that_is_not_a_repository_fails_as_git_does() {
    let sandbox = Sandbox::new("open_not_a_repository");
    let plain = sandbox.path(&["plain"]);
    std::fs::create_dir_all(&plain).unwrap();
    // The tests' folders sit under the temporary folder, which is not inside a repository.
    assert!(oracle(&[], &plain).is_none(), "Git found a repository above the temporary folder");
    let git = native();
    let error = git.open(&plain).unwrap_err();
    assert!(unsupported(&error).is_none(), "{error:#}");
    let git_error = error.downcast_ref::<sgd_core::GitError>().expect("a Git error");
    assert_eq!(git_error.exit_code, 128);
    assert!(git_error.message.contains("not a git repository"), "{}", git_error.message);
    assert!(git.cli_attempts().is_empty());
}

#[test]
fn a_missing_path_fails_without_a_process() {
    let sandbox = Sandbox::new("open_missing");
    let git = native();
    let error = git.open(&sandbox.path(&["not-there"])).unwrap_err();
    assert!(unsupported(&error).is_none(), "{error:#}");
    assert!(git.cli_attempts().is_empty());
}

#[test]
fn an_extension_libgit2_does_not_know_is_unsupported_not_guessed() {
    let sandbox = Sandbox::new("open_extension");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "one\n");
    sandbox.commit(&repo, "first");
    run(&repo, &["config", "core.repositoryformatversion", "1"]);
    run(&repo, &["config", "extensions.handWrittenByATest", "true"]);
    let git = native();
    let error = git.open(&repo).unwrap_err();
    let found = unsupported(&error).unwrap_or_else(|| panic!("{error:#}"));
    assert_eq!(found.operation, "open this repository");
    assert!(git.cli_attempts().is_empty());
}

/// `extensions.objectStorage` (Git 2.98.0) is refused by name in a repository of version 1 and of version 0, by the
/// folder itself, a linked worktree and a submodule. With `SGD_GIT_NEWER=<a Git 2.98.0>` that Git writes the settings.
#[test]
fn an_object_storage_setting_is_refused_on_every_way_in() {
    let newer = std::env::var_os("SGD_GIT_NEWER");
    for version in ["1", "0"] {
        let sandbox = Sandbox::new("open_object_storage");
        let library = sandbox.init("library");
        sandbox.write(&library, "l.txt", "l\n");
        sandbox.commit(&library, "library");
        let main = sandbox.init("main");
        sandbox.write(&main, "a.txt", "one\n");
        sandbox.commit(&main, "first");
        let address = library.to_string_lossy().replace('\\', "/");
        run(&main, &["-c", "protocol.file.allow=always", "submodule", "add", "-q", &address, "sub"]);
        sandbox.commit(&main, "submodule");
        let linked = sandbox.path(&["linked"]);
        run(&main, &["worktree", "add", "-q", "-b", "other", &linked.to_string_lossy()]);

        let set = |folder: &std::path::Path| {
            for (key, value) in [("core.repositoryformatversion", version), ("extensions.objectStorage", "files")] {
                match &newer {
                    Some(git) => {
                        let mut command = std::process::Command::new(git);
                        command.arg("-C").arg(folder).args(["config", key, value]);
                        assert!(command.status().expect("the newer Git").success(), "{key}");
                    }
                    None => {
                        run(folder, &["config", key, value]);
                    }
                }
            }
        };
        let submodule = main.join("sub");
        set(&submodule);
        let refused = |folder: &std::path::Path| {
            let git = native();
            let error = git.open(folder).map(drop).expect_err(version);
            let found = unsupported(&error).unwrap_or_else(|| panic!("{version}: {error:#}"));
            assert!(found.requirement.contains("extensions.objectstorage"), "{version}: {found:?}");
            assert!(git.cli_attempts().is_empty());
        };
        refused(&submodule);
        let git = native();
        let location = git.open(&main).expect("the superproject is an ordinary repository");
        match git.status(&location) {
            Ok(status) => eprintln!("EVIDENCE version {version}: status of the superproject: {:?}", status.changes),
            Err(error) => eprintln!("EVIDENCE version {version}: status of the superproject: {error:#}"),
        }
        set(&main);
        refused(&main);
        refused(&linked);
    }
}

/// `GIT_REFERENCE_BACKEND` (Git 2.56) and `GIT_REF_STORAGE_FORMAT` (Git 2.98.0) send Git to other references than those the
/// repository's configuration names, or stop it. The opening is refused by name then, with nothing changed. The name of the
/// repository's own format, without a place, changes nothing. With `SGD_GIT_NEWER=<a Git 2.98.0>` that Git is asked too.
#[test]
fn a_variable_that_names_other_references_is_refused_at_the_opening() {
    common::require_git_at_least(2, 56);
    let sandbox = Sandbox::new("open_other_references");
    for (own, other) in [("files", "reftable"), ("reftable", "files")] {
        let repo = sandbox.path(&[own]);
        run(
            &sandbox.root,
            &["init", "-q", "--initial-branch=main", "--ref-format", own, "--", &repo.to_string_lossy()],
        );
        sandbox.write(&repo, "a.txt", "a\n");
        sandbox.commit(&repo, "one");
        let place = |folder: &Path| format!("{own}://{}", folder.display().to_string().replace('\\', "/"));
        // the value, whether the repository opens, and whether Git finds its branch
        let cases = [
            (own.to_string(), true, true),
            (format!("{own}://"), true, true),
            (other.to_string(), false, false),
            (String::new(), false, false),
            ("zz".to_string(), false, false),
            (format!("{own}:"), false, false),
            (own.to_uppercase(), false, false),
            (place(&repo.join(".git")), false, true),
            (place(&sandbox.path(&["elsewhere"])), false, false),
        ];
        for name in ["GIT_REFERENCE_BACKEND", "GIT_REF_STORAGE_FORMAT"] {
            for (value, opens, found) in &cases {
                let what = format!("{own}: {name}='{value}'");
                let old = (name == "GIT_REFERENCE_BACKEND").then(common::command);
                for mut asked in old.into_iter().chain(common::newer_command()) {
                    let asked = asked.current_dir(&repo).env(name, value).args(["for-each-ref", "refs/heads"]);
                    let output = asked.output().unwrap();
                    let lists = output.status.success() && !output.stdout.is_empty();
                    assert_eq!(lists, *found, "{what}: the premise about {asked:?}: {output:?}");
                }
                let git = common::native([(name.to_string(), value.clone())]);
                let before = git_folder(&repo);
                let ours = [("opened", git.open(&repo)), ("made again", git.initialize(&repo))];
                for (how, ours) in ours {
                    if *opens {
                        let location = ours.unwrap_or_else(|error| panic!("{what}, {how}: {error:#}"));
                        assert_eq!(git.status(&location).unwrap().branch.as_deref(), Some("main"), "{what}");
                        continue;
                    }
                    let error = ours.map(drop).expect_err(&what);
                    let reason = &unsupported(&error).unwrap_or_else(|| panic!("{what}, {how}: {error:#}")).requirement;
                    let says = ["was started with", name, &format!("'{value}'"), "nothing was changed"];
                    assert!(says.iter().all(|words| reason.contains(words)), "{what}, {how}: {reason}");
                }
                assert_eq!(git_folder(&repo), before, "{what}");
                assert!(git.cli_attempts().is_empty());
            }
        }
    }
}

/// Every file of the Git folder, with its bytes.
fn git_folder(repo: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    let mut found = std::collections::BTreeMap::new();
    let mut folders = vec![repo.join(".git")];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                let bytes = std::fs::read(&path).unwrap();
                found.insert(path, bytes);
            }
        }
    }
    found
}

#[test]
fn a_repository_with_sha256_object_names_opens() {
    let sandbox = Sandbox::new("open_sha256");
    let repo = sandbox.path(&["repo"]);
    std::fs::create_dir_all(&repo).unwrap();
    let made = common::command()
        .current_dir(&repo)
        .args(["init", "--quiet", "--object-format=sha256"])
        .status()
        .map(|status| status.success())
        .unwrap_or(false);
    // Git 2.29 and later make sha256 repositories, and the app needs 2.36: not being able to is the test machine's
    // fault, said loudly. A skipped case is never counted as a pass.
    assert!(
        made,
        "this Git cannot make a sha256 repository (git init --object-format=sha256); the app needs Git 2.36+"
    );
    let location = native().open(&repo).unwrap();
    assert_eq!(Some(location), crate::common::oracle::location(&repo, &[]));
    // a format nobody knows is refused, not taken for one of the two
    run(&repo, &["config", "extensions.objectFormat", "sha999"]);
    assert!(native().open(&repo).is_err());
}

/// A repository with a reftable is opened as Git opens it; a store nobody knows, one in another place, and a version that
/// has no extensions are refused, as Git refuses them.
#[test]
fn a_reftable_repository_is_opened_and_another_store_is_not_guessed() {
    let sandbox = Sandbox::new("open_reftable");
    let repo = sandbox.path(&["repo"]);
    std::fs::create_dir_all(&repo).unwrap();
    run(&repo, &["init", "--quiet", "--ref-format=reftable"]); // (needs Git 2.45)
    sandbox.write(&repo, "a.txt", "one\n");
    sandbox.commit(&repo, "first");
    let location = native().open(&repo).unwrap();
    assert_eq!(Some(location), crate::common::oracle::location(&repo, &[]));
    let config = repo.join(".git").join("config");
    let good = std::fs::read_to_string(&config).unwrap();
    let elsewhere =
        format!("refstorage = reftable://{}", sandbox.path(&["store"]).to_string_lossy().replace('\\', "/"));
    for (from, to) in [
        ("refstorage = reftable", "refstorage = nothing-known"),
        ("refstorage = reftable", elsewhere.as_str()),
        ("repositoryformatversion = 1", "repositoryformatversion = 0"),
    ] {
        let changed = good.to_lowercase().replace(from, to);
        assert_ne!(changed, good.to_lowercase(), "{good}");
        std::fs::write(&config, changed).unwrap();
        let theirs = common::command().current_dir(&repo).args(["rev-parse", "HEAD^{commit}"]).output().unwrap();
        assert!(!theirs.status.success(), "{to}: Git reads it");
        let error = native().open(&repo).expect_err(to);
        println!("{to}: {error:#}");
    }
    // the same for the object format, which is written too
    let repo = sandbox.path(&["sha256"]);
    std::fs::create_dir_all(&repo).unwrap();
    run(&repo, &["init", "--quiet", "--object-format=sha256"]);
    native().open(&repo).unwrap();
    run(&repo, &["config", "core.repositoryformatversion", "0"]);
    let error = native().open(&repo).expect_err("version 0").to_string();
    assert!(error.contains("v1-only extension found: objectformat"), "{error}");
}

/// `core.repositoryformatversion` decides whether an extension counts: without a version Git ignores it, and goes on with
/// SHA-1 names and files; 0, no value and a version that is not known stop it. A write reads the configuration again, so it
/// has to come to the same answer.
#[test]
fn an_extension_counts_as_git_counts_it() {
    let git = native();
    let mut opened = Vec::new();
    for extension in
        ["", "\tobjectFormat = sha256\n", "\trefStorage = reftable\n", "\tobjectFormat\n", "\trefStorage\n"]
    {
        for version in [
            "",
            "\trepositoryformatversion\n",
            "\trepositoryformatversion =\n",
            "\trepositoryformatversion = 0\n",
            "\trepositoryformatversion = 2\n",
        ] {
            let what = format!("{extension:?} with {version:?}");
            let sandbox = Sandbox::new("open_versions");
            let repo = sandbox.init("repo");
            sandbox.write(&repo, "a.txt", "one\n");
            sandbox.commit(&repo, "first");
            let config = repo.join(".git").join("config");
            let kept = std::fs::read_to_string(&config).unwrap();
            let kept: String = kept
                .lines()
                .filter(|line| !line.contains("repositoryformatversion"))
                .map(|line| format!("{line}\n"))
                .collect();
            let extensions = if extension.is_empty() { String::new() } else { format!("[extensions]\n{extension}") };
            std::fs::write(&config, format!("{kept}[core]\n{version}{extensions}")).unwrap();
            let theirs = common::command().current_dir(&repo).args(["rev-parse", "HEAD^{commit}"]).output().unwrap();
            let ours = git.open(&repo);
            assert_eq!(
                ours.is_ok(),
                theirs.status.success(),
                "{what}: {}\n{ours:?}",
                String::from_utf8_lossy(&theirs.stderr)
            );
            let Ok(location) = ours else { continue };
            opened.push(what.clone());
            sandbox.write(&repo, "a.txt", "two\n");
            // (what the open remembered is forgotten under the write lock)
            let changes = git.status(&location).unwrap().changes;
            git.stage(&location, &changes).unwrap_or_else(|error| panic!("{what}: {error:#}"));
            assert_eq!(run(&repo, &["diff", "--cached", "--name-only"]), "a.txt\n", "{what}");
            assert_eq!(run(&repo, &["ls-files", "-s"]).split(' ').nth(1).unwrap().len(), 40, "{what}");
            git.create_branch(&location, "new").unwrap_or_else(|error| panic!("{what}: {error:#}"));
            run(&repo, &["fsck", "--strict"]);
        }
    }
    assert_eq!(opened.len(), 4, "{opened:#?}"); // no version at all, three times, and 0 without an extension
    // no configuration file at all
    let sandbox = Sandbox::new("open_no_config");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "one\n");
    sandbox.commit(&repo, "first");
    std::fs::remove_file(repo.join(".git").join("config")).unwrap();
    let head = run(&repo, &["rev-parse", "HEAD"]);
    let location = git.open(&repo).unwrap();
    assert_eq!(git.status(&location).unwrap().head.as_deref(), Some(head.trim()));
    git.create_branch(&location, "new").unwrap();
    assert_eq!(run(&repo, &["rev-parse", "new"]), head);
}

#[test]
fn git_ceiling_directories_stop_the_search_like_git() {
    let sandbox = Sandbox::new("open_ceiling");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "sub/a.txt", "one\n");
    sandbox.commit(&repo, "first");
    let sub = repo.join("sub");
    let ceiling = repo.to_str().unwrap().to_string();
    let git = common::native([("GIT_CEILING_DIRECTORIES".to_string(), ceiling.clone())]);
    // Git must not climb into the ceiling folder itself, so the subfolder finds nothing.
    assert!(oracle(&[("GIT_CEILING_DIRECTORIES", &ceiling)], &sub).is_none());
    let error = git.open(&sub).unwrap_err();
    assert!(unsupported(&error).is_none(), "{error:#}");
    // The checkout's own folder is still opened.
    let expected = oracle(&[("GIT_CEILING_DIRECTORIES", &ceiling)], &repo);
    let location = git.open(&repo);
    assert_eq!(expected.is_some(), location.is_ok(), "{location:?}");
    // A ceiling above the checkout changes nothing.
    let above = sandbox.root.to_str().unwrap().to_string();
    let git = common::native([("GIT_CEILING_DIRECTORIES".to_string(), above.clone())]);
    let expected = oracle(&[("GIT_CEILING_DIRECTORIES", &above)], &sub).expect("Git finds it");
    assert_same_as_git(&git.open(&sub).unwrap(), &expected, "ceiling above");
}

#[test]
fn core_worktree_is_unsupported_not_guessed() {
    let sandbox = Sandbox::new("open_core_worktree");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "one\n");
    sandbox.commit(&repo, "first");
    let elsewhere = sandbox.path(&["elsewhere"]);
    std::fs::create_dir_all(&elsewhere).unwrap();
    run_with(&[], &repo, &["config", "core.worktree", elsewhere.to_str().unwrap()]);
    let error = native().open(&repo).unwrap_err();
    assert!(unsupported(&error).is_some(), "{error:#}");
}

#[test]
fn a_dot_git_file_pointing_at_a_missing_git_directory_fails_as_git_fails() {
    let sandbox = Sandbox::new("open_dot_git_missing_target");
    let broken = sandbox.path(&["broken"]);
    std::fs::create_dir_all(&broken).unwrap();
    let missing = sandbox.path(&["not-there.git"]);
    std::fs::write(broken.join(".git"), format!("gitdir: {}\n", missing.display().to_string().replace('\\', "/")))
        .unwrap();
    assert!(oracle(&[], &broken).is_none(), "Git opened a checkout whose git directory is missing");
    let git = native();
    let error = git.open(&broken).unwrap_err();
    assert!(unsupported(&error).is_none(), "{error:#}");
    assert!(git.cli_attempts().is_empty());
}

#[test]
fn core_bare_true_in_a_normal_layout_opens_as_git_does() {
    let sandbox = Sandbox::new("open_core_bare_normal_layout");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "one\n");
    sandbox.commit(&repo, "first");
    run(&repo, &["config", "core.bare", "true"]);
    // Git treats it as a bare repository with no working folder, from the checkout's folder too.
    compare(&repo, "core.bare=true next to a working folder");
    assert!(native().open(&repo).unwrap().worktree_path.is_none());
}

#[test]
fn a_held_index_lock_does_not_keep_a_checkout_from_opening_or_reading() {
    let sandbox = Sandbox::new("open_index_lock");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "one\n");
    sandbox.commit(&repo, "first");
    sandbox.write(&repo, "a.txt", "two\n");
    sandbox.write(&repo, "new.txt", "new\n");
    let summary = |status: &sgd_core::RepositoryStatus| -> Vec<String> {
        status.changes.iter().map(|c| format!("{}{} {}", c.index_code, c.worktree_code, c.path)).collect()
    };
    // Another program (an editor's `git status`, a commit in progress) holds the lock.
    let lock = repo.join(".git").join("index.lock");
    std::fs::write(&lock, "").unwrap();
    let git = native();
    let location = git.open(&repo).expect("open while the lock is held");
    let held = git.status(&location).expect("a held lock is not 'not supported'");
    let expected = summary(&common::oracle::workspace_status(&repo).expect("Git's own status"));
    assert_eq!(summary(&held), expected);
    assert_eq!(expected, [".M a.txt", "?? new.txt"].map(String::from));
    // It goes away: the next read is the same, nothing to recover from.
    std::fs::remove_file(&lock).unwrap();
    assert_eq!(summary(&git.status(&location).unwrap()), expected);
    assert!(git.cli_attempts().is_empty(), "{:?}", git.cli_attempts());
}
