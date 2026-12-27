//! Initialise and configure.

use super::support::*;
use sgd_core::Cancel;
use sgd_core::native_write::{ConfigScope, get_config, init, init_with_step, set_config};

fn config_list(dir: &std::path::Path) -> Vec<String> {
    let mut lines: Vec<String> = git_ok(dir, &["config", "--local", "--list"]).lines().map(str::to_string).collect();
    lines.sort();
    lines
}

fn layout(dir: &std::path::Path) -> Vec<String> {
    let mut files = git_files(dir);
    files.retain(|n| !n.ends_with(".sample"));
    files
}

#[test]
fn init_matches_git() {
    let sb = Sandbox::new("init_matches");
    let (g, n) = (sb.path("g"), sb.path("n"));
    git_ok(&sb.root, &["init", "-q", "--initial-branch=main", "--", g.to_str().unwrap()]);
    let location = init(&native(), &n, "main").expect("native init");
    assert_eq!(location.worktree_path.as_deref().map(|p| p.canonicalize().unwrap()), Some(n.canonicalize().unwrap()));
    assert_eq!(read(&git_dir(&g), "HEAD"), read(&git_dir(&n), "HEAD"));
    let (cg, cn) = (config_list(&g), config_list(&n));
    evidence("init config git", cg.join(" ; "));
    evidence("init config native", cn.join(" ; "));
    assert_eq!(cg, cn, "the repository configuration must be the same");
    let (lg, ln) = (layout(&g), layout(&n));
    evidence("init layout git", lg.join(" "));
    evidence("init layout native", ln.join(" "));
    assert_eq!(lg, ln, "the files of .git (without sample hooks) must be the same");
    assert!(git_try(&n, &["status"]).ok());
    assert_eq!(git_ok(&n, &["symbolic-ref", "HEAD"]).trim(), "refs/heads/main");
    // a first commit in it works with Git
    write(&n, "a.txt", "a\n");
    git_ok(&n, &["add", "a.txt"]);
    git_dated_ok(&n, T0, &["commit", "-q", "-m", "first"]);
}

#[test]
fn init_creates_missing_folders_and_reopens_an_existing_repository() {
    let sb = Sandbox::new("init_reopen");
    let deep = sb.path("one/two/three");
    init(&native(), &deep, "main").expect("init in new folders");
    assert!(deep.join(".git").is_dir());
    write(&deep, "a.txt", "a\n");
    git_ok(&deep, &["add", "a.txt"]);
    git_dated_ok(&deep, T0, &["commit", "-q", "-m", "first"]);
    let before = head_id(&deep);
    init(&native(), &deep, "main").expect("init again");
    assert_eq!(head_id(&deep), before, "an existing repository is reopened, not reset");
    assert_eq!(git_ok(&deep, &["log", "--format=%s"]).trim(), "first");
}

#[test]
fn a_failed_init_removes_only_what_it_made() {
    let sb = Sandbox::new("init_failure");
    // a folder with a file in it: the folder and the file stay, `.git` made by the call goes
    let existing = sb.path("existing");
    write(&existing, "keep.txt", "mine\n");
    let error = init(&native(), &existing, "bad..name").expect_err("an invalid branch name must fail");
    evidence("init failure message", error);
    assert_eq!(read(&existing, "keep.txt"), "mine\n");
    assert!(!existing.join(".git").exists(), "the half-made .git must be gone");
    // a folder the call would have made goes too
    let fresh = sb.path("fresh/inner");
    init(&native(), &fresh, "bad..name").expect_err("the same failure");
    assert!(!fresh.exists(), "the folder the call made must be gone");
    assert!(!sb.path("fresh").exists(), "no folder the call made may stay");
    // a path that is a file is refused and the file stays
    let file = sb.path("file.txt");
    std::fs::write(&file, "x").unwrap();
    init(&native(), &file, "main").expect_err("a file is not a folder");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "x");
}

#[test]
fn a_failure_after_the_creation_removes_everything_the_call_made() {
    let sb = Sandbox::new("init_after_create");
    let target = sb.path("one/two");
    let error = init_with_step(&native(), &target, "main", &mut |path| {
        assert!(path.join(".git").exists(), "the repository exists when the step runs");
        Err(anyhow::anyhow!("injected failure"))
    })
    .expect_err("the step fails");
    assert!(error.to_string().contains("injected failure"));
    assert!(!sb.path("one").exists(), "the folders the call made are gone");
    assert!(sb.root.exists(), "a folder that was there before stays");
}

#[test]
fn a_failure_after_the_creation_keeps_a_folder_that_held_files() {
    let sb = Sandbox::new("init_after_create_existing");
    let existing = sb.path("existing");
    write(&existing, "keep.txt", "mine\n");
    init_with_step(&native(), &existing, "main", &mut |_| Err(anyhow::anyhow!("injected failure"))).expect_err("fails");
    assert_eq!(read(&existing, "keep.txt"), "mine\n");
    assert!(!existing.join(".git").exists());
}

#[test]
fn local_config_is_written_and_read_back_by_git() {
    let sb = Sandbox::new("config_scopes");
    let location = init(&native(), &sb.path("r"), "main").unwrap();
    let dir = sb.path("r");
    let values = [
        ("plain", "Ada Lovelace"),
        ("hash", "a # not a comment"),
        ("semi", "a ; not a comment"),
        ("quote", "she said \"hi\""),
        ("backslash", "C:\\dev\\x"),
        ("spaces", "  padded  "),
        ("newline", "line1\nline2"),
        ("tab", "a\tb"),
        ("empty", ""),
    ];
    for (name, value) in values {
        let key = format!("test.{name}");
        assert!(!set_config(&native(), Some(&location), ConfigScope::Local, &key, Some(value)).unwrap());
        let local = git_try(&dir, &["config", "--local", "--get", &key]);
        assert!(local.ok(), "{name}: {}", local.text());
        assert_eq!(local.stdout.trim_end_matches('\n'), value, "local value {name:?}");
        assert_eq!(get_config(&native(), Some(&location), ConfigScope::Local, &key).unwrap().as_deref(), Some(value));
    }
    // the scopes are separate files
    assert!(git_try(&dir, &["config", "--local", "--get", "test.plain"]).ok());
    set_config(&native(), Some(&location), ConfigScope::Local, "only.local", Some("1")).unwrap();
    assert!(!git_try(&dir, &["config", "--global", "--get", "only.local"]).ok());
    // unset: removes, and a missing key is not an error
    assert!(set_config(&native(), Some(&location), ConfigScope::Local, "only.local", None).unwrap());
    assert!(!set_config(&native(), Some(&location), ConfigScope::Local, "only.local", None).unwrap());
    assert!(!git_try(&dir, &["config", "--local", "--get", "only.local"]).ok());
    // other entries survive
    assert_eq!(git_ok(&dir, &["config", "--local", "--get", "core.bare"]).trim(), "false");
    // a lock held by another program is reported, not removed
    let lock = git_dir(&dir).join("config.lock");
    std::fs::write(&lock, "").unwrap();
    let error =
        set_config(&native(), Some(&location), ConfigScope::Local, "test.locked", Some("x")).expect_err("locked");
    assert!(sgd_core::native_write::lock_held(&error).is_some(), "{error}");
    assert!(lock.exists(), "somebody else's lock must stay");
}

/// A new repository has SHA-1 names and its references in files. Where Git would make another one, none is made and the
/// reason is said; a value that Git does not know stops the engine as it stops Git; an existing repository is opened.
#[test]
fn a_format_that_cannot_be_created_is_refused_by_name() {
    let variables: [(&str, &str, bool); 8] = [
        ("GIT_DEFAULT_HASH", "sha1", true),
        ("GIT_DEFAULT_HASH", "sha256", false),
        ("GIT_DEFAULT_HASH", "SHA256", false),
        ("GIT_DEFAULT_HASH", "", false),
        ("GIT_DEFAULT_REF_FORMAT", "files", true),
        ("GIT_DEFAULT_REF_FORMAT", "reftable", false),
        ("GIT_DEFAULT_REF_FORMAT", "zz", false),
        ("GIT_DEFAULT_REF_FORMAT", "", false),
    ];
    for (name, value, is_made) in variables {
        let label = format!("{name}={value}");
        let sb = Sandbox::new("init_formats");
        let (g, n, old) = (sb.path("g"), sb.path("n"), sb.path("old"));
        git_ok(&sb.root, &["init", "-q", "--object-format=sha1", "--ref-format=files", "--", old.to_str().unwrap()]);
        let engine = native_with(&[(name, value)]);
        let ours = init(&engine, &n, "main");
        assert_eq!(ours.is_ok(), is_made, "{label}: {ours:?}");
        assert_eq!(n.exists(), is_made, "{label}: a folder was left or is missing");
        let mut command = crate::common::command();
        command.current_dir(&sb.root).env(name, value);
        let git = command.args(["init", "-q", "--initial-branch=main", "--"]).arg(&g).output().unwrap();
        let said = String::from_utf8_lossy(&git.stderr).trim().to_string();
        match (&ours, git.status.success()) {
            (Ok(_), true) => assert_eq!(config_list(&g), config_list(&n), "{label}"),
            (Err(error), true) => {
                let asked = sgd_core::unsupported(error).unwrap_or_else(|| panic!("{label}: {error:#}"));
                assert!(asked.requirement.contains(name), "{label}: {asked:?}");
                assert!(
                    config_list(&g).iter().any(|line| line.starts_with("extensions.")),
                    "{label}: Git makes the same"
                );
            }
            (Err(error), false) => assert_eq!(error.to_string().trim(), said, "{label}"),
            (Ok(_), false) => panic!("{label}: Git refuses: {said}"),
        }
        // a clone has the object format of its source; the variable only has to name one
        let (g, n) = (sb.path("g-copy"), sb.path("n-copy"));
        let mut command = crate::common::command();
        command.current_dir(&sb.root).env(name, value).args(["clone", "--quiet"]).args([&old, &g]);
        let git = command.output().unwrap();
        let said = String::from_utf8_lossy(&git.stderr).trim().to_string();
        let ours = engine.clone_repository(old.to_str().unwrap(), &n, &sgd_core::Cancel::new(), None);
        assert_eq!(n.exists(), ours.is_ok(), "{label}: a clone's folder was left or is missing");
        match (&ours, git.status.success()) {
            (Ok(_), true) => assert_eq!(config_list(&g), config_list(&n), "{label}: a clone"),
            (Err(error), true) => {
                let asked = sgd_core::unsupported(error).unwrap_or_else(|| panic!("{label}, a clone: {error:#}"));
                assert!(asked.requirement.contains(name), "{label}, a clone: {asked:?}");
                assert!(config_list(&g).iter().any(|line| line == "extensions.refstorage=reftable"), "{label}");
            }
            (Err(error), false) => assert_eq!(error.to_string().trim(), said, "{label}: a clone"),
            (Ok(_), false) => panic!("{label}: Git refuses the clone: {said}"),
        }
        // one that is there already is opened, unless the variable says nothing Git knows
        let again =
            crate::common::command().current_dir(&sb.root).env(name, value).arg("init").arg(&old).output().unwrap();
        assert_eq!(init(&engine, &old, "main").is_ok(), again.status.success(), "{label}: again");
    }
}

/// The names that Git 2.98.0 has for the format of the references of a new repository count like the older ones, and so do the
/// variables that say it for every repository. With `SGD_GIT_NEWER=<a Git 2.98.0>` that Git is asked what it makes.
#[test]
fn a_reftable_asked_for_by_a_newer_name_is_refused_by_name() {
    const NEWER: &str = "GIT_DEFAULT_REF_STORAGE_FORMAT";
    const OLDER: &str = "GIT_DEFAULT_REF_FORMAT";
    const BACKEND: &str = "GIT_REFERENCE_BACKEND";
    const STORAGE: &str = "GIT_REF_STORAGE_FORMAT";
    // the variables, which one a refusal names (none: the repository is made), and whether one that exists opens
    type Case<'a> = (&'a [(&'a str, &'a str)], &'a str, bool);
    let cases: [Case<'_>; 15] = [
        (&[(NEWER, "files")], "", true),
        (&[(NEWER, "reftable")], NEWER, true),
        (&[(NEWER, "zz")], NEWER, true),
        (&[(NEWER, "")], NEWER, true),
        (&[(NEWER, "reftable"), (OLDER, "files")], NEWER, true),
        (&[(NEWER, "files"), (OLDER, "files")], "", true),
        (&[(NEWER, "files"), (OLDER, "reftable")], OLDER, true),
        (&[(STORAGE, "files")], "", true),
        (&[(STORAGE, "reftable")], STORAGE, false),
        (&[(STORAGE, "zz")], STORAGE, false),
        (&[(STORAGE, "")], STORAGE, false),
        (&[(BACKEND, "files")], "", true),
        (&[(BACKEND, "reftable")], BACKEND, false),
        (&[(BACKEND, "zz")], BACKEND, false),
        (&[(BACKEND, "files"), (STORAGE, "reftable")], STORAGE, false),
    ];
    for (variables, named, opens) in cases {
        let sb = Sandbox::new("init_newer_names");
        let old = sb.path("old");
        git_ok(&sb.root, &["init", "-q", "--ref-format=files", "--", old.to_str().unwrap()]);
        let engine = native_with(variables);
        // (Git 2.98.0 takes the newer name where the two disagree, and makes files)
        let is_strict = variables == [(NEWER, "files"), (OLDER, "reftable")];
        let made = init(&engine, &sb.path("n"), "main").map(drop);
        let cloned = engine.clone_repository(old.to_str().unwrap(), &sb.path("n-copy"), &Cancel::new(), None);
        let calls: [(&str, anyhow::Result<()>, &[&str]); 2] =
            [("n", made, &["init", "-q", "newer"]), ("n-copy", cloned.map(drop), &["clone", "-q", "old", "newer"])];
        for (folder, ours, by_git) in calls {
            let what = format!("{variables:?}, {}", by_git[0]);
            assert_eq!(ours.is_ok(), named.is_empty(), "{what}: {ours:?}");
            assert_eq!(sb.path(folder).exists(), named.is_empty(), "{what}: a folder was left or is missing");
            if let Err(error) = &ours {
                assert!(error.to_string().contains(named), "{what}: {error:#}");
            }
            if let Some(mut newer) = crate::common::newer_command().filter(|_| !is_strict) {
                let _ = std::fs::remove_dir_all(sb.path("newer"));
                let output = newer.current_dir(&sb.root).envs(variables.iter().copied()).args(by_git).output().unwrap();
                let same = output.status.success()
                    && !config_list(&sb.path("newer")).iter().any(|line| line.starts_with("extensions."));
                assert_eq!(same, named.is_empty(), "{what}: Git 2.98.0: {output:?}");
            }
        }
        let again = init(&engine, &old, "main");
        assert_eq!(again.is_ok(), opens, "{variables:?}, again: {again:?}");
        if let Some(mut newer) = crate::common::newer_command() {
            let output =
                newer.current_dir(&sb.root).envs(variables.iter().copied()).args(["init", "-q", "old"]).output();
            assert_eq!(output.unwrap().status.success(), opens, "{variables:?}: Git 2.98.0, again");
        }
    }
}
