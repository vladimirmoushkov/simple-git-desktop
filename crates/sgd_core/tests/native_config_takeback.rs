//! A call that set a new branch's upstream and then fails puts the configuration back byte for byte, also when the
//! file is not UTF-8 (Git reads such a file) and held settings of a branch of that name before.

mod common;

use common::{Sandbox, run};
use sgd_core::native_write::{create_branch, set_failpoint, switch_branch};
use sgd_core::{Cancel, Git};
use std::path::{Path, PathBuf};

/// A name in Latin-1, and what a branch `side` that is gone left behind.
const LEFT: &[u8] = b"[user]\n\tcity = K\xf6ln\n[branch \"side\"]\n\tremote = old\n\tdescription = J\xf6rg's\n";

fn native() -> Git {
    common::native(Vec::new())
}

/// A clone whose branch `side` is on the remote only, with [`LEFT`] in its configuration; and that file's bytes.
fn clone(sandbox: &Sandbox) -> (PathBuf, Vec<u8>) {
    let origin = sandbox.init("origin");
    sandbox.write(&origin, "a.txt", "a\n");
    sandbox.commit(&origin, "one");
    run(&origin, &["checkout", "--quiet", "-b", "side"]);
    sandbox.write(&origin, "b.txt", "b\n");
    sandbox.commit(&origin, "two");
    run(&origin, &["checkout", "--quiet", "main"]);
    let copy = sandbox.path(&["copy"]);
    run(&origin, &["clone", "--quiet", origin.to_str().unwrap(), copy.to_str().unwrap()]);
    let file = copy.join(".git").join("config");
    let bytes = [std::fs::read(&file).unwrap().as_slice(), LEFT].concat();
    std::fs::write(&file, &bytes).unwrap();
    (copy, bytes)
}

/// Fails the step `name` of `call`; then the configuration is `before`.
fn taken_back(copy: &Path, before: &[u8], name: &'static str, call: impl FnOnce() -> anyhow::Result<()>) {
    set_failpoint(Some(Box::new(move |step| (step == name).then_some(false))));
    let result = call();
    set_failpoint(None);
    let error = format!("{:#}", result.expect_err("the step fails"));
    assert!(error.contains(name), "{error}");
    let after = std::fs::read(copy.join(".git").join("config")).unwrap();
    assert_eq!(after.escape_ascii().to_string(), before.escape_ascii().to_string(), "{error}");
}

#[test]
fn a_failed_branch_creation_puts_a_configuration_that_is_not_utf_8_back() {
    let sandbox = Sandbox::new("takeback_create");
    let (copy, _) = clone(&sandbox);
    run(&copy, &["config", "branch.autosetupmerge", "always"]);
    let before = std::fs::read(copy.join(".git").join("config")).unwrap();
    let git = native();
    let location = git.open(&copy).unwrap();
    taken_back(&copy, &before, "create:head", || create_branch(&git, &location, "side", &Cancel::new()));
}

#[test]
fn a_failed_switch_to_a_remote_branch_puts_a_configuration_that_is_not_utf_8_back() {
    let sandbox = Sandbox::new("takeback_switch");
    let (copy, before) = clone(&sandbox);
    let git = native();
    let location = git.open(&copy).unwrap();
    taken_back(&copy, &before, "worktree:index", || switch_branch(&git, &location, "side", &Cancel::new()));
}

#[test]
fn a_failed_worktree_add_puts_a_configuration_that_is_not_utf_8_back() {
    let sandbox = Sandbox::new("takeback_worktree");
    let (copy, before) = clone(&sandbox);
    let git = native();
    let location = git.open(&copy).unwrap();
    let folder = sandbox.path(&["side-folder"]);
    taken_back(&copy, &before, "add:checkout", || {
        git.add_worktree(&location, &folder, "side", Some("origin/side"), None, &Cancel::new())
    });
    assert!(!folder.exists());
}

/// Another program writes the configuration while a branch is made that fails later: before the branch's settings are
/// written, between that and the undo, and to one of these settings. What it saved stays, with what the branch had
/// before; only what the call wrote goes. A setting that stays is named, without its value when that is an address.
#[test]
fn a_failed_branch_keeps_what_another_program_saved_meanwhile() {
    const THEIRS: &str = "[their]\n\tsetting = new\n[branch \"side\"]\n\tnote = theirs\n";
    const URL: &str = "https://user:secret@example.com/r.git";
    let calls =
        [("create:upstream", "create:head"), ("switch:upstream", "worktree:index"), ("add:settings", "add:checkout")];
    for (before_ours, after_ours) in calls {
        for case in ["before our write", "after our write", "our setting"] {
            let sandbox = Sandbox::new("takeback_meanwhile");
            let (copy, _) = clone(&sandbox);
            if after_ours == "create:head" {
                run(&copy, &["config", "branch.autosetupmerge", "always"]);
            }
            let file = copy.join(".git").join("config");
            let before = std::fs::read(&file).unwrap();
            let expected = match case {
                "our setting" => {
                    let at = before.windows(5).rposition(|part| part == b"= old").unwrap();
                    [&before[..at], format!("= {URL}").as_bytes(), &before[at + 5..]].concat()
                }
                _ => [before.as_slice(), THEIRS.as_bytes()].concat(),
            };
            let git = native();
            let location = git.open(&copy).unwrap();
            let theirs_at = if case == "before our write" { before_ours } else { after_ours };
            let (written, folder) = (file.clone(), copy.clone());
            set_failpoint(Some(Box::new(move |at| {
                if at == theirs_at {
                    if case == "our setting" {
                        run(&folder, &["config", "branch.side.remote", URL]);
                    } else {
                        let now = std::fs::read(&written).unwrap();
                        std::fs::write(&written, [now.as_slice(), THEIRS.as_bytes()].concat()).unwrap();
                    }
                }
                (at == after_ours).then_some(false)
            })));
            let folder = sandbox.path(&["side-folder"]);
            let result = match after_ours {
                "create:head" => create_branch(&git, &location, "side", &Cancel::new()),
                "worktree:index" => switch_branch(&git, &location, "side", &Cancel::new()),
                _ => git.add_worktree(&location, &folder, "side", Some("origin/side"), None, &Cancel::new()),
            };
            set_failpoint(None);
            let what = format!("{after_ours}, {case}");
            let error = format!("{:#}", result.expect_err(&what));
            assert!(error.contains(after_ours), "{what}: {error}");
            let after = std::fs::read(&file).unwrap();
            assert_eq!(after.escape_ascii().to_string(), expected.escape_ascii().to_string(), "{what}: {error}");
            assert_eq!(error.contains("branch.side.remote"), case == "our setting", "{what}: {error}");
            assert!(!error.contains("secret") && !error.contains("example.com"), "{what}: {error}");
            assert!(run(&copy, &["branch", "--list", "side"]).trim().is_empty(), "{what}: the branch is there");
        }
    }
}

/// A configuration that only its owner can read stays so when a new branch gets its settings, and has Git's text.
#[cfg(unix)]
#[test]
fn a_new_branchs_settings_keep_the_mode_of_the_configuration() {
    use std::os::unix::fs::PermissionsExt;
    let sandbox = Sandbox::new("takeback_mode");
    let (copy, _) = clone(&sandbox);
    run(&copy, &["config", "branch.autosetupmerge", "always"]);
    let (file, git) = (copy.join(".git").join("config"), native());
    let location = git.open(&copy).unwrap();
    let before = std::fs::read(&file).unwrap();
    for call in ["create", "switch", "worktree"] {
        let mut answers = Vec::new();
        for engine in ["git", "native"] {
            std::fs::write(&file, &before).unwrap();
            if call == "worktree" {
                // (refused for a new worktree)
                run(&copy, &["config", "--unset", "branch.autosetupmerge"]);
            }
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
            let folder = sandbox.path(&["side-folder"]);
            match (engine, call) {
                ("git", "create") => drop(run(&copy, &["switch", "--quiet", "--create", "side"])),
                ("git", "switch") => drop(run(&copy, &["switch", "--quiet", "side"])),
                ("git", _) => {
                    let path = folder.to_str().unwrap();
                    run(&copy, &["worktree", "add", "--quiet", "-b", "side", path, "origin/side"]);
                }
                (_, "create") => create_branch(&git, &location, "side", &Cancel::new()).unwrap(),
                (_, "switch") => switch_branch(&git, &location, "side", &Cancel::new()).unwrap(),
                _ => git.add_worktree(&location, &folder, "side", Some("origin/side"), None, &Cancel::new()).unwrap(),
            }
            let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
            answers.push((mode, std::fs::read(&file).unwrap().escape_ascii().to_string()));
            // back to where it started
            if folder.exists() {
                run(&copy, &["worktree", "remove", "--force", folder.to_str().unwrap()]);
            }
            run(&copy, &["checkout", "--quiet", "main"]);
            run(&copy, &["branch", "--quiet", "-D", "side"]);
        }
        assert_eq!(answers[1], answers[0], "{call}");
        assert_eq!(answers[0].0, 0o600, "{call}");
    }
}
