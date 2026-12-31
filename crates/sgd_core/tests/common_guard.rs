//! The guard of the test helpers: Git runs only in the test's temporary folder and, for reading, on the generated scale
//! fixtures (`artifacts/fixtures/{medium,large}/repo`, or `SIMPLE_GIT_DESKTOP_SCALE_FIXTURES`). The fixture here is a small
//! one of the same shape in a temporary folder; the owner's fixtures and checkout are never read.

mod common;

use common::{Sandbox, as_installed, guard_allows, run};
use std::path::Path;

#[test]
fn the_guard_allows_reads_on_exactly_the_fixture_roots_and_refuses_everything_else() {
    let sandbox = Sandbox::new("common_guard");
    // a fixture of the same shape as `artifacts/fixtures/medium/repo` ...
    let fixtures = sandbox.path(&["fixtures"]);
    let repo = fixtures.join("medium").join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    run(&repo, &["init", "--quiet", "-b", "main"]);
    sandbox.write(&repo, "a.txt", "a\n");
    sandbox.commit(&repo, "one");
    std::fs::create_dir_all(repo.join("sub")).unwrap();
    // ... and a "temporary folder" that does not contain it, as the real fixtures lie outside the real one
    let elsewhere = sandbox.path(&["elsewhere"]);
    std::fs::create_dir_all(&elsewhere).unwrap();
    common::allow_scale_fixture_for_the_guard_test(&repo);

    // reads on the root: allowed. Writes, other commands and anything below the root: refused
    for read in ["log", "rev-parse", "rev-list", "diff-tree", "show", "cat-file", "ls-tree", "ls-files"] {
        assert!(guard_allows(&repo, &[read, "x"], &elsewhere), "{read} reads");
    }
    for write in ["commit", "add", "checkout", "config", "gc", "fetch", "reset", "worktree", "update-ref"] {
        assert!(!guard_allows(&repo, &[write, "x"], &elsewhere), "{write} writes");
    }
    assert!(!guard_allows(&repo, &[], &elsewhere));
    // Git's own options before the command are looked through, and `-C` moves the folder that is checked
    assert!(guard_allows(&repo, &["-c", "core.quotepath=false", "log", "-1"], &elsewhere));
    assert!(guard_allows(
        &repo,
        &["--no-optional-locks", "-c", "a.b=c", "-c", "d.e=f", "rev-parse", "HEAD"],
        &elsewhere
    ));
    assert!(guard_allows(&repo, &["-C", ".", "log"], &elsewhere));
    assert!(
        !guard_allows(&repo, &["-c", "core.quotepath=false", "commit", "-m", "x"], &elsewhere),
        "a write stays refused"
    );
    assert!(!guard_allows(&repo, &["-c", "a.b=c"], &elsewhere), "no command");
    assert!(!guard_allows(&repo, &["-c"], &elsewhere));
    assert!(!guard_allows(&repo, &["--paginate", "log"], &elsewhere), "an option that is not looked through");
    assert!(!guard_allows(&repo, &["-C", "sub", "log"], &elsewhere), "a folder below the root");
    assert!(!guard_allows(&repo, &["-C", "..", "log"], &elsewhere), "the folder above");
    assert!(!guard_allows(&repo, &["-C", &elsewhere.to_string_lossy(), "log"], &elsewhere), "another absolute folder");
    let owner_checkout = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
    assert!(!guard_allows(&repo, &["-C", &owner_checkout.to_string_lossy(), "-c", "a.b=c", "log"], &elsewhere));
    // inside the temporary folder everything stays allowed, `-C` to a folder outside it is not
    let temp = sandbox.root.parent().unwrap();
    assert!(guard_allows(&repo, &["-c", "a.b=c", "commit", "-m", "x"], temp));
    assert!(!guard_allows(&repo, &["-C", &owner_checkout.to_string_lossy(), "commit", "-m", "x"], temp));
    assert!(!guard_allows(&repo.join("sub"), &["log"], &elsewhere), "only the root itself");
    assert!(!guard_allows(&fixtures, &["log"], &elsewhere), "not the folder above it");
    assert!(!guard_allows(&fixtures.join("medium"), &["log"], &elsewhere));
    assert!(
        !guard_allows(&elsewhere, &["log"], &elsewhere),
        "not even the folder named as temporary: it holds no file of it"
    );

    // the owner's checkout (this crate lies in it) and its fixture folders, even for a read: refused
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    for owner in [
        manifest.to_path_buf(),
        manifest.join("..").join(".."),
        manifest.join("..").join("..").join("artifacts"),
        manifest.join("..").join("..").join("artifacts").join("fixtures"),
        manifest.join("..").join("..").join("artifacts").join("fixtures").join("medium"),
    ] {
        assert!(!guard_allows(&owner, &["log", "-1"], &elsewhere), "{} is refused", owner.display());
    }
    // and the real helper stops before it starts Git there
    let panicked = std::panic::catch_unwind(|| run(manifest, &["log", "-1", "--format=%H"])).is_err();
    assert!(panicked, "run() on the owner's checkout must refuse");
    // a relative folder is refused
    assert!(!guard_allows(Path::new("."), &["log"], &elsewhere));
}

/// The Git that is timed reads what the installer of Git for Windows sets, on Windows only; the other Gits of the tests never.
#[test]
fn only_a_timed_git_has_the_setting_of_the_installer() {
    let says = |variables: &[(String, String)]| {
        let mut command = common::command();
        command.args(["config", "--show-scope", "--get", "core.fscache"]).envs(variables.iter().cloned());
        String::from_utf8(command.output().expect("start git").stdout).unwrap()
    };
    assert_eq!(says(as_installed::of_the_installer()), "system\ttrue\n");
    assert_eq!(says(as_installed::variables()), if cfg!(windows) { "system\ttrue\n" } else { "" });
    assert_eq!(says(&[]), "");
}
