//! G2 finding 1: a switch to a branch without the submodule must not delete the submodule's folder.

use super::g2_common::*;
use super::support::*;
use sgd_core::Cancel;
use sgd_core::native_write::switch_branch;

#[test]
fn switch_away_from_a_submodule_keeps_its_folder_or_refuses_before_changing_anything() {
    let sb = Sandbox::new("g2_f01");
    let pair = Pair::new(&sb);
    let src = submodule_source(&sb);
    add_submodule(&pair, &src);
    pair.both(|d| write(d, "sub/my-work.txt", "uncommitted work inside the submodule\n"));

    let oracle = git_try(&pair.git, &["switch", "-q", "nosub"]);
    evidence("g2 f01 git switch away from a submodule", oracle.text());
    assert!(oracle.ok(), "{}", oracle.text());
    assert!(pair.git.join("sub/my-work.txt").exists(), "Git leaves the submodule's folder in place");

    let before = snapshot(&pair.native);
    let result = switch_branch(&native(), &pair.location(), "nosub", &Cancel::new());
    assert!(
        pair.native.join("sub/my-work.txt").exists(),
        "the user's file inside the submodule folder must survive ({result:?})"
    );
    match result {
        Ok(()) => assert_same("switch away from a submodule", &pair),
        Err(error) => {
            assert!(is_unsupported(&error), "{error}");
            assert_eq!(snapshot(&pair.native), before, "a refusal changes nothing");
        }
    }
}
