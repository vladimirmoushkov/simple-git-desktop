//! L19: Git's setup reads `extensions.worktreeConfig`, `core.bare` and `core.worktree` from the repository's own `config`
//! without following `[include]`; libgit2's local level follows it. A value one of those keys has through an include
//! is therefore a setting Git does not see: the engine declines by name (never the wrong commit author, a false
//! "must be run in a work tree" or a checkout read as bare). Each case has its Git twin: what Git itself answers.

use super::support::*;
use sgd_core::native_write::{CommitRequest, commit};
use sgd_core::{Cancel, unsupported};
use std::path::Path;

/// Adds `[include] path = extra.inc` to the `config` of the Git folder `git_folder` and writes `extra.inc` with `text`.
fn through_include(git_folder: &Path, text: &str) {
    std::fs::write(git_folder.join("extra.inc"), text).unwrap();
    let config = git_folder.join("config");
    let mut content = std::fs::read_to_string(&config).unwrap();
    content.push_str("[include]\n\tpath = extra.inc\n");
    std::fs::write(&config, content).unwrap();
}

fn declined_by_name(error: &anyhow::Error) -> bool {
    unsupported(error).is_some() && format!("{error:#}").contains("[include]")
}

fn native_commit(dir: &Path, message: &str) -> anyhow::Result<sgd_core::native_write::CommitOutcome> {
    let request = CommitRequest { message: message.to_string(), default_identity: None };
    let git = native();
    // (opening the checkout is the first place the setting is seen)
    let location = git.open(dir)?;
    commit(&git, &location, &request, &Cancel::new())
}

/// `extensions.worktreeConfig` through an include: Git does not read `config.worktree`, so its commit has the
/// repository's own author; libgit2 would read `config.worktree` and write another one.
#[test]
fn an_extension_through_an_include_does_not_make_config_worktree_the_authors_source() {
    let sb = Sandbox::new("l19_author");
    let pair = Pair::new(&sb);
    // a location read before the include was added: the write itself must see the setting too
    let early = location(&pair.native);
    pair.both(|d| {
        through_include(&git_dir(d), "[extensions]\n\tworktreeConfig = true\n");
        std::fs::write(
            git_dir(d).join("config.worktree"),
            "[user]\n\tname = Worktree Author\n\temail = wt@example.com\n",
        )
        .unwrap();
        write(d, "n.txt", "n\n");
        git_ok(d, &["add", "n.txt"]);
    });
    // the Git twin: Git does not read `config.worktree` here, the author is the one of `config`
    git_ok(&pair.git, &["commit", "-q", "-m", "twin"]);
    assert_eq!(
        git_ok(&pair.git, &["log", "-1", "--format=%an <%ae>"]).trim(),
        "Fixture Committer <committer@example.com>"
    );
    // the engine: the same commit, or a decline in words, never "Worktree Author"
    match native_commit(&pair.native, "twin") {
        Ok(_) => assert_eq!(
            git_ok(&pair.native, &["log", "-1", "--format=%an <%ae>"]).trim(),
            "Fixture Committer <committer@example.com>"
        ),
        Err(error) => assert!(declined_by_name(&error), "a named decline: {error:#}"),
    }
    let error = native_commit(&pair.native, "again").expect_err("declined");
    assert!(declined_by_name(&error), "{error:#}");
    let request = CommitRequest { message: "early".to_string(), default_identity: None };
    let error = commit(&native(), &early, &request, &Cancel::new()).expect_err("the write declines too");
    assert!(declined_by_name(&error), "{error:#}");
    assert_eq!(git_ok(&pair.native, &["rev-list", "--count", "HEAD"]).trim(), "2", "nothing was written");
}

/// The same extension through an include, with a bare repository's `core.bare = true`: Git works in the linked worktree
/// (it does not see the extension); the engine must not say "must be run in a work tree".
#[test]
fn a_linked_worktree_of_a_bare_repository_is_not_called_bare_by_an_extension_through_an_include() {
    let sb = Sandbox::new("l19_linked_bare");
    let source = sb.path("source");
    std::fs::create_dir_all(&source).unwrap();
    git_ok(&source, &["init", "-q", "--initial-branch=main"]);
    git_ok(&source, &["config", "user.name", COMMITTER.0]);
    git_ok(&source, &["config", "user.email", COMMITTER.1]);
    write(&source, "a.txt", "a\n");
    git_ok(&source, &["add", "a.txt"]);
    git_dated_ok(&source, T0, &["commit", "-q", "-m", "first"]);
    let bare = sb.path("bare.git");
    git_ok(&sb.path("."), &["clone", "-q", "--bare", source.to_str().unwrap(), bare.to_str().unwrap()]);
    let linked = sb.path("linked");
    git_ok(&bare, &["worktree", "add", "-q", "-b", "side", linked.to_str().unwrap()]);
    through_include(&bare, "[extensions]\n\tworktreeConfig = true\n");
    // the Git twin: it works in the linked folder
    assert_eq!(git_ok(&linked, &["rev-parse", "--is-inside-work-tree"]).trim(), "true");
    match native().open(&linked) {
        Ok(location) => assert!(location.worktree_path.is_some() && !location.is_bare, "{location:?}"),
        Err(error) => assert!(declined_by_name(&error), "a named decline, not a false fatal: {error:#}"),
    }
    let error = native().open(&linked).expect_err("declined");
    assert!(declined_by_name(&error), "{error:#}");
}

/// `core.bare = true` through an include: Git takes the checkout as a checkout; the engine must not read it as bare.
#[test]
fn a_core_bare_through_an_include_does_not_make_the_checkout_bare() {
    let sb = Sandbox::new("l19_bare");
    let pair = Pair::new(&sb);
    through_include(&git_dir(&pair.native), "[core]\n\tbare = true\n");
    through_include(&git_dir(&pair.git), "[core]\n\tbare = true\n");
    // the Git twin
    assert_eq!(git_ok(&pair.git, &["rev-parse", "--is-bare-repository"]).trim(), "false");
    assert!(git_try(&pair.git, &["status", "--short"]).ok());
    match native().open(&pair.native) {
        Ok(location) => assert!(!location.is_bare && location.worktree_path.is_some(), "{location:?}"),
        Err(error) => assert!(declined_by_name(&error), "a named decline: {error:#}"),
    }
    let error = native().open(&pair.native).expect_err("declined");
    assert!(declined_by_name(&error), "{error:#}");
}

/// `core.worktree` through an include: Git does not see it and works in the checkout's own folder.
#[test]
fn a_core_worktree_through_an_include_is_a_setting_git_does_not_see() {
    let sb = Sandbox::new("l19_worktree");
    let pair = Pair::new(&sb);
    let elsewhere = sb.path("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    let text = format!("[core]\n\tworktree = {}\n", elsewhere.to_string_lossy().replace('\\', "/"));
    through_include(&git_dir(&pair.git), &text);
    through_include(&git_dir(&pair.native), &text);
    // the Git twin: the top level is the checkout itself
    let top = git_ok(&pair.git, &["rev-parse", "--show-toplevel"]);
    assert!(top.trim().replace('\\', "/").ends_with("/git"), "{top}");
    let error = native().open(&pair.native).expect_err("declined");
    assert!(declined_by_name(&error), "{error:#}");
}

/// An include of anything else still works: the author comes from the included file, as Git reads it.
#[test]
fn an_include_of_other_settings_is_still_read() {
    let sb = Sandbox::new("l19_plain_include");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        through_include(&git_dir(d), "[user]\n\tname = Included Author\n\temail = included@example.com\n");
        write(d, "n.txt", "n\n");
        git_ok(d, &["add", "n.txt"]);
    });
    git_ok(&pair.git, &["commit", "-q", "-m", "twin"]);
    let expected = git_ok(&pair.git, &["log", "-1", "--format=%an <%ae>"]);
    assert_eq!(expected.trim(), "Included Author <included@example.com>");
    native_commit(&pair.native, "twin").unwrap_or_else(|error| panic!("{error:#}"));
    assert_eq!(git_ok(&pair.native, &["log", "-1", "--format=%an <%ae>"]), expected);
}
