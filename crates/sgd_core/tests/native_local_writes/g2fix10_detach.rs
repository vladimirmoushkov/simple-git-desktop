//! `HeadLock::write_detached` (through `detach_head_for_tests`): HEAD is left as `git checkout --detach` leaves it.

use super::support::*;
use sgd_core::native_write::head::detach_head_for_tests;
use sgd_core::native_write::identity::Ident;

fn who() -> Ident {
    Ident { name: COMMITTER.0.to_string(), email: COMMITTER.1.to_string() }
}

fn oid(text: &str) -> git2::Oid {
    git2::Oid::from_str(text.trim()).unwrap()
}

fn head_log(admin: &std::path::Path) -> Vec<String> {
    std::fs::read_to_string(admin.join("logs").join("HEAD")).unwrap_or_default().lines().map(normalize_reflog).collect()
}

#[test]
fn a_detached_head_is_what_git_checkout_detach_writes() {
    let sb = Sandbox::new("g2fix10_detach");
    let pair = Pair::new(&sb);
    let target = git_ok(&pair.git, &["rev-parse", "other"]).trim().to_string();
    let old = git_ok(&pair.git, &["rev-parse", "HEAD"]).trim().to_string();
    git_ok(&pair.git, &["checkout", "-q", "--detach", &target]);
    detach_head_for_tests(
        &git_dir(&pair.native),
        oid(&old),
        oid(&target),
        &who(),
        &format!("checkout: moving from main to {target}"),
    )
    .unwrap();
    assert_eq!(
        std::fs::read(git_dir(&pair.git).join("HEAD")).unwrap(),
        std::fs::read(git_dir(&pair.native).join("HEAD")).unwrap()
    );
    assert_eq!(std::fs::read_to_string(git_dir(&pair.native).join("HEAD")).unwrap(), format!("{target}\n"));
    assert_eq!(head_log(&git_dir(&pair.git)), head_log(&git_dir(&pair.native)));
    assert!(!git_dir(&pair.native).join("HEAD.lock").exists());
    // a second detach, from a detached HEAD, is the same again
    let back = git_ok(&pair.git, &["rev-parse", "main"]).trim().to_string();
    git_ok(&pair.git, &["checkout", "-q", &back]);
    detach_head_for_tests(
        &git_dir(&pair.native),
        oid(&target),
        oid(&back),
        &who(),
        &format!("checkout: moving from {target} to {back}"),
    )
    .unwrap();
    assert_eq!(
        std::fs::read(git_dir(&pair.git).join("HEAD")).unwrap(),
        std::fs::read(git_dir(&pair.native).join("HEAD")).unwrap()
    );
    assert_eq!(head_log(&git_dir(&pair.git)), head_log(&git_dir(&pair.native)));
}

#[test]
fn a_held_head_lock_is_reported_and_left_alone() {
    let sb = Sandbox::new("g2fix10_held");
    let pair = Pair::new(&sb);
    let target = git_ok(&pair.native, &["rev-parse", "other"]).trim().to_string();
    let old = git_ok(&pair.native, &["rev-parse", "HEAD"]).trim().to_string();
    let admin = git_dir(&pair.native);
    let before = std::fs::read(admin.join("HEAD")).unwrap();
    let log_before = std::fs::read(admin.join("logs").join("HEAD")).ok();
    std::fs::write(admin.join("HEAD.lock"), "someone else\n").unwrap();
    let error = detach_head_for_tests(&admin, oid(&old), oid(&target), &who(), "checkout: moving").expect_err("held");
    assert!(sgd_core::native_write::lock_held(&error).is_some_and(|held| held.lock == "HEAD.lock"), "{error}");
    assert_eq!(std::fs::read(admin.join("HEAD")).unwrap(), before);
    assert_eq!(std::fs::read(admin.join("logs").join("HEAD")).ok(), log_before);
    assert_eq!(
        std::fs::read_to_string(admin.join("HEAD.lock")).unwrap(),
        "someone else\n",
        "the other lock is not touched"
    );
}

#[test]
fn a_worktrees_own_head_is_the_one_that_moves() {
    let sb = Sandbox::new("g2fix10_worktree");
    let pair = Pair::new(&sb);
    let mut admins = Vec::new();
    for d in [&pair.git, &pair.native] {
        let linked = sb.path(&format!("linked-{}", d.file_name().unwrap().to_string_lossy()));
        git_ok(d, &["worktree", "add", "-q", "-b", "wt", linked.to_str().unwrap(), "main"]);
        let admin = git_dir(d).join("worktrees").join(linked_name(&linked));
        admins.push((linked, admin));
    }
    let target = git_ok(&pair.git, &["rev-parse", "other"]).trim().to_string();
    let old = git_ok(&pair.git, &["rev-parse", "main"]).trim().to_string();
    git_ok(&admins[0].0, &["checkout", "-q", "--detach", &target]);
    let main_head = std::fs::read(git_dir(&pair.native).join("HEAD")).unwrap();
    detach_head_for_tests(
        &admins[1].1,
        oid(&old),
        oid(&target),
        &who(),
        &format!("checkout: moving from wt to {target}"),
    )
    .unwrap();
    assert_eq!(std::fs::read(admins[0].1.join("HEAD")).unwrap(), std::fs::read(admins[1].1.join("HEAD")).unwrap());
    assert_eq!(head_log(&admins[0].1), head_log(&admins[1].1));
    assert_eq!(std::fs::read(git_dir(&pair.native).join("HEAD")).unwrap(), main_head, "the main worktree's HEAD stays");
}

fn linked_name(folder: &std::path::Path) -> String {
    folder.file_name().unwrap().to_string_lossy().into_owned()
}
