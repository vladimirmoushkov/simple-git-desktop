//! The repository's configuration after Publish and after a clone, against Git: a file only its owner can read stays that
//! way (it can hold an address with a password), a new one is as readable as Git's, and somebody else's `config.lock` is
//! reported. (Only where files have modes.)
#![cfg(unix)]

mod common;

use common::{Sandbox, run};
use sgd_core::{Cancel, Git};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

fn native() -> Git {
    common::git_executable();
    common::native(vec![("GIT_CONFIG_NOSYSTEM".to_string(), "1".to_string())])
}

fn mode(clone: &Path) -> u32 {
    std::fs::metadata(clone.join(".git/config")).unwrap().permissions().mode() & 0o7777
}

fn config(clone: &Path) -> String {
    std::fs::read_to_string(clone.join(".git/config")).unwrap()
}

/// Two servers and a clone of each, with a branch `topic` that is not published. (Two, so that each clone publishes.)
fn twins(sandbox: &Sandbox) -> [PathBuf; 2] {
    let source = sandbox.init("source");
    sandbox.write(&source, "a.txt", "a\n");
    sandbox.commit(&source, "one");
    let server = sandbox.path(&["server"]);
    ["git", "ours"].map(|name| {
        let (server, clone) = (server.join(name), sandbox.path(&[name]));
        run(&sandbox.root, &["clone", "--quiet", "--bare", source.to_str().unwrap(), server.to_str().unwrap()]);
        run(&sandbox.root, &["clone", "--quiet", server.to_str().unwrap(), clone.to_str().unwrap()]);
        run(&clone, &["switch", "--quiet", "-c", "topic"]);
        // the same text in both
        run(&clone, &["config", "remote.origin.url", &format!("../server/{name}")]);
        clone
    })
}

#[test]
fn publishing_keeps_the_mode_of_the_configuration_as_git_does() {
    for wanted in [0o600, 0o640, 0o664] {
        let sandbox = Sandbox::new(&format!("private_publish_{wanted:o}"));
        let [git, ours] = twins(&sandbox);
        for clone in [&git, &ours] {
            std::fs::set_permissions(clone.join(".git/config"), std::fs::Permissions::from_mode(wanted)).unwrap();
        }
        run(&git, &["push", "--quiet", "--set-upstream", "origin", "topic"]);
        let engine = native();
        engine.push(&engine.open(&ours).unwrap(), "topic", Some("origin"), None).unwrap();
        assert_eq!(mode(&git), wanted, "Git keeps it");
        assert_eq!(format!("{:o}", mode(&ours)), format!("{wanted:o}"));
        assert_eq!(config(&git).replace("server/git", "server/ours"), config(&ours));
        assert!(!ours.join(".git/config.lock").exists());
    }
}

#[test]
fn publishing_says_that_somebody_holds_the_configuration_and_changes_nothing_of_it() {
    let sandbox = Sandbox::new("private_locked");
    let [git, ours] = twins(&sandbox);
    let before = config(&ours);
    for clone in [&git, &ours] {
        std::fs::write(clone.join(".git/config.lock"), "").unwrap();
    }
    let output =
        common::command().current_dir(&git).args(["push", "--quiet", "-u", "origin", "topic"]).output().unwrap();
    // (Git ends with success all the same, and so does the engine, which says it beside the result)
    assert!(output.status.success() && String::from_utf8_lossy(&output.stderr).contains("could not lock config file"));
    let engine = native();
    let at = engine.open(&ours).unwrap();
    let said = engine.push_noticing(&at, "topic", Some("origin"), None, &sgd_core::Cancel::new(), None).unwrap();
    assert!(
        said.len() == 1 && said[0].contains("topic was pushed") && said[0].contains("config.lock exists"),
        "{said:?}"
    );
    assert_eq!(config(&ours), before);
    for (clone, name) in [(&git, "git"), (&ours, "ours")] {
        assert_eq!(std::fs::read(clone.join(".git/config.lock")).unwrap(), b"", "it is not ours to remove");
        let server = sandbox.path(&["server"]).join(name);
        assert_eq!(run(&server, &["rev-parse", "topic"]), run(clone, &["rev-parse", "topic"]), "the push is done");
    }
}

#[test]
fn the_configuration_of_a_clone_is_as_readable_as_gits() {
    let sandbox = Sandbox::new("private_clone");
    let source = sandbox.init("source");
    for (name, commits) in [("empty", false), ("filled", true)] {
        if commits {
            sandbox.write(&source, "a.txt", "a\n");
            sandbox.commit(&source, "one");
        }
        let (git, ours) = (sandbox.path(&[&format!("{name}-git")]), sandbox.path(&[&format!("{name}-ours")]));
        run(&sandbox.root, &["clone", "--quiet", source.to_str().unwrap(), git.to_str().unwrap()]);
        native().clone_repository(source.to_str().unwrap(), &ours, &Cancel::new(), None).unwrap();
        assert_eq!(format!("{:o}", mode(&ours)), format!("{:o}", mode(&git)), "{name}");
    }
}
