//! `**` right after other letters of a pattern (`a**/f`). Git's answer is measured by each test: in the folders
//! directly below the top whose names begin with the letters, and not further down.

mod common;

use common::{Sandbox, run};
use sgd_core::IgnoreAnswer;

#[test]
fn an_attribute_pattern_with_two_stars_after_letters_is_applied_as_git_applies_it() {
    let sandbox = Sandbox::new("double_star_attributes");
    let made: Vec<_> = ["theirs", "ours"]
        .iter()
        .map(|name| {
            let repo = sandbox.init(name);
            sandbox.write(&repo, ".gitattributes", "a**/f text\n");
            sandbox.commit(&repo, "attributes");
            for path in ["a/f", "ab/f", "a/x/f", "ab/x/y/f"] {
                sandbox.write(&repo, path, "one\r\ntwo\r\n");
            }
            repo
        })
        .collect();
    // where the attribute applies, the index gets the content with LF endings: the ids tell
    run(&made[0], &["add", "-A"]);
    let git = common::native(Vec::new());
    let location = git.open(&made[1]).unwrap();
    let changes = git.status(&location).unwrap().changes;
    git.stage(&location, &changes).unwrap();
    assert_eq!(run(&made[0], &["ls-files", "-s"]), run(&made[1], &["ls-files", "-s"]));
}

#[test]
fn an_ignore_pattern_with_two_stars_after_letters_is_applied_as_git_applies_it() {
    let sandbox = Sandbox::new("double_star_ignore");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, ".gitignore", "b**/f\n");
    let paths = ["b/f", "bb/f", "b/x/f", "bb/x/y/f"];
    for path in paths {
        sandbox.write(&repo, path, "x\n");
    }
    // (`check-ignore` ends with 1 when it names none; here it names some)
    let named = run(&repo, &["check-ignore", "--no-index", "b/f", "bb/f", "b/x/f", "bb/x/y/f"]);
    let theirs: Vec<bool> = paths.iter().map(|path| named.lines().any(|line| line == *path)).collect();
    let git = common::native(Vec::new());
    let location = git.open(&repo).unwrap();
    let ours: Vec<bool> = git
        .paths_ignored(&location, &paths)
        .into_iter()
        .map(|answer| match answer {
            IgnoreAnswer::Ignored => true,
            IgnoreAnswer::NotIgnored => false,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(theirs, ours, "{paths:?}");
}
