//! Settings that come with the environment (`GIT_CONFIG_COUNT`, and `GIT_CONFIG_PARAMETERS`, which `git -c` hands to what it
//! starts, an alias too), beside Git. The engine does not follow them. One that could change what it does, or that protects the
//! person, is refused by name before anything is changed; it is never passed over.

mod common;

use common::{Sandbox, command, run, write_hook};
use sgd_core::{Cancel, Git};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;

fn setting(key: &str, value: &str) -> Vec<(String, String)> {
    [("GIT_CONFIG_COUNT", "1"), ("GIT_CONFIG_KEY_0", key), ("GIT_CONFIG_VALUE_0", value)]
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .into()
}

fn refusal(result: anyhow::Result<()>, what: &str) -> String {
    let error = result.expect_err(what);
    assert!(sgd_core::unsupported(&error).is_some(), "{what}: {error:#}");
    error.to_string()
}

fn files(folder: &Path) -> Vec<(PathBuf, Option<Vec<u8>>)> {
    let (mut found, mut open) = (Vec::new(), vec![folder.to_path_buf()]);
    while let Some(next) = open.pop() {
        for entry in std::fs::read_dir(&next).unwrap().flatten() {
            let (path, is_folder) = (entry.path(), entry.file_type().unwrap().is_dir());
            if is_folder {
                open.push(path.clone());
            }
            let bytes = (!is_folder).then(|| std::fs::read(&path).unwrap());
            found.push((path, bytes));
        }
    }
    found.sort();
    found
}

/// A server, a clone with a staged change and a hook of its own that lets a commit pass, and a folder with one that doesn't.
fn place(sandbox: &Sandbox) -> (PathBuf, PathBuf) {
    let server = sandbox.init("server");
    sandbox.write(&server, "a.txt", "1\n");
    sandbox.commit(&server, "one");
    let work = sandbox.path(&["work"]);
    run(&sandbox.root, &["clone", "--quiet", server.to_str().unwrap(), work.to_str().unwrap()]);
    sandbox.write(&server, "a.txt", "2\n");
    sandbox.commit(&server, "two");
    let hooks = sandbox.path(&["hooks"]);
    std::fs::create_dir_all(&hooks).unwrap();
    write_hook(hooks.join("pre-commit"), "#!/bin/sh\nexit 1\n").unwrap();
    sandbox.write(&work, "a.txt", "mine\n");
    run(&work, &["add", "a.txt"]);
    (work, hooks)
}

fn git_does(work: &Path, variables: &[(String, String)], args: &[&str]) -> bool {
    let variables = variables.iter().map(|(name, value)| (name, value));
    command().current_dir(work).envs(variables).args(args).output().unwrap().status.success()
}

#[test]
fn a_setting_of_the_environment_that_protects_is_not_passed_over() {
    let sandbox = Sandbox::new("environment_settings");
    let (work, hooks) = place(&sandbox);
    let hooks = hooks.to_string_lossy().replace('\\', "/");
    let commit = &["commit", "--dry-run", "--quiet"][..];
    let fetch = &["fetch", "--quiet", "--dry-run"][..];
    assert!(git_does(&work, &[], commit) && git_does(&work, &[], fetch), "the premise about Git");
    let commit = &["hook", "run", "pre-commit"][..];
    for (key, value, git_goes_on, args) in [
        ("core.hooksPath", &*hooks, false, commit),
        ("core.hooksPath", "/dev/null", false, commit),
        ("protocol.allow", "never", false, fetch),
        ("protocol.file.allow", "never", false, fetch),
        ("protocol.file.allow", "always", true, fetch),
    ] {
        let what = format!("{key}={value}");
        let variables = setting(key, value);
        // (Git runs the hook of that folder, or has none to run)
        assert_eq!(git_does(&work, &variables, args), git_goes_on, "{what}: the premise about Git");
        let before = files(&sandbox.root);
        let git = common::native(variables);
        let new = sandbox.path(&["new"]);
        for (action, result) in [("open", git.open(&work).map(drop)), ("init", git.initialize(&new).map(drop))] {
            let said = refusal(result, &format!("{what}, {action}"));
            assert!(said.contains("GIT_CONFIG_COUNT, which sets ") && said.contains(key), "{what}, {action}: {said}");
            assert!(said.contains("Start it without that variable"), "{what}, {action}: {said}");
            assert!(!said.contains(value), "{what}, {action}: {said}");
        }
        assert_eq!(files(&sandbox.root), before, "{what}: nothing was changed");
    }
}

/// An empty `credential.helper` switches off the helpers that the files name: Git sends no saved sign-in then.
#[test]
fn a_helper_that_the_environment_switches_off_is_not_passed_over() {
    let sandbox = Sandbox::new("environment_helper");
    let (work, _) = place(&sandbox);
    run(&work, &["config", "credential.helper", "!f() { echo username=someone; echo password=saved; }; f"]);
    let asked = |variables: Vec<(String, String)>| {
        let mut fill = command();
        fill.current_dir(&work).envs(variables).env("GIT_TERMINAL_PROMPT", "0").args(["credential", "fill"]);
        let mut fill = fill.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        fill.stdin.take().unwrap().write_all(b"protocol=https\nhost=example.invalid\n\n").unwrap();
        String::from_utf8(fill.wait_with_output().unwrap().stdout).unwrap()
    };
    let off = setting("credential.helper", "");
    assert!(asked(Vec::new()).contains("password=saved"), "the premise about Git");
    assert!(!asked(off.clone()).contains("password="), "the premise about Git");
    let before = files(&work);
    let said = refusal(common::native(off).open(&work).map(drop), "a helper that is switched off");
    assert!(said.contains("which sets credential.helper"), "{said}");
    assert_eq!(files(&work), before);
}

/// What Git hands to an alias, taken from an alias.
#[test]
fn a_setting_that_git_hands_to_an_alias_is_refused_by_name() {
    let sandbox = Sandbox::new("environment_alias");
    let (work, _) = place(&sandbox);
    let args = ["-c", "core.hooksPath=/dev/null", "-c", "alias.tell=!printenv GIT_CONFIG_PARAMETERS", "tell"];
    let handed = run(&work, &args).trim_end().to_string();
    assert!(handed.contains("core.hookspath") || handed.contains("core.hooksPath"), "{handed}");
    let before = files(&work);
    let git = common::native([("GIT_CONFIG_PARAMETERS".to_string(), handed)]);
    let said = refusal(git.open(&work).map(drop), "an alias");
    assert!(said.contains("GIT_CONFIG_PARAMETERS is set"), "{said}");
    assert_eq!(files(&work), before);
}

#[test]
fn a_setting_of_the_environment_that_changes_nothing_here_stops_nothing() {
    let sandbox = Sandbox::new("environment_harmless");
    let (work, _) = place(&sandbox);
    for (key, value) in [("core.fsmonitor", "true"), ("gc.auto", "0"), ("maintenance.auto", "false")] {
        let git: Git = common::native(setting(key, value));
        let here = git.open(&work).unwrap_or_else(|error| panic!("{key}: {error:#}"));
        assert_eq!(git.status(&here).unwrap().changes.len(), 1, "{key}");
    }
    let git = common::native(setting("core.fsmonitor", "true"));
    let here = git.open(&work).unwrap();
    git.commit(&here, "mine", None, None, &Cancel::new()).unwrap();
}

/// As tools set it for one server: the setting is named with its address, and what it says is not shown.
#[test]
fn a_helper_for_one_server_is_named_with_its_address() {
    let sandbox = Sandbox::new("environment_server");
    let (work, _) = place(&sandbox);
    let key = "credential.https://example.invalid.helper";
    let before = files(&work);
    let said = refusal(common::native(setting(key, "!tool sign-in")).open(&work).map(drop), key);
    assert!(said.contains(&format!("which sets {key}, and")) && !said.contains("tool sign-in"), "{said}");
    assert_eq!(files(&work), before);
}

/// Tools put a sign-in into the name of a setting: it is not shown.
#[test]
fn a_password_in_the_name_of_a_setting_is_not_shown() {
    let sandbox = Sandbox::new("environment_secret");
    let (work, _) = place(&sandbox);
    let git =
        common::native(setting("url.https://someone:s3cret@example.invalid/.insteadOf", "https://example.invalid/"));
    let said = refusal(git.open(&work).map(drop), "a rule for addresses");
    assert!(said.contains("example.invalid") && said.contains("insteadOf") && !said.contains("s3cret"), "{said}");
}
