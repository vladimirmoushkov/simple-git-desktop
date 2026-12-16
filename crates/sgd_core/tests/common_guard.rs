//! The guard of the test helpers: Git runs only in the test's temporary folder and, for reading, on the generated scale
//! fixtures (`artifacts/fixtures/{medium,large}/repo`, or `SIMPLE_GIT_DESKTOP_SCALE_FIXTURES`). The fixture here is a small
//! one of the same shape in a temporary folder; the owner's fixtures and checkout are never read.

mod common;

use common::{Sandbox, guard_allows, run};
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
