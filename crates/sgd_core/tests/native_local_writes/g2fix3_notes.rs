//! G2 fix round 3, the lead's reading notes W1 to W7 (and two small ones): each has a test that fails without the fix.
//! `generated_*` are the cases the generator found (a folder that becomes a file, assume-unchanged files).

use super::g2_common::*;
use super::g2fix3_writer::{can_make_links, commit_all, disk_ignores_case, stage_blob, switch_both};
use super::support::*;
use sgd_core::Cancel;
use sgd_core::native_write::{path_rules, set_failpoint, switch_branch, switch_branch_with_notices};
use std::path::Path;

/// A tree object with `names` nested as folders, ending in a file called `last` with content `text`, written raw:
/// the tree builder refuses names such as `..`. A commit on `refs/heads/<branch>` is made on top of `parent_branch`.
fn commit_with_raw_path(dir: &Path, branch: &str, parent_branch: &str, parts: &[&str], text: &str) {
    use git2::{ObjectType, Repository, Signature, Time};
    let repo = Repository::open(dir).unwrap();
    let blob = repo.blob(text.as_bytes()).unwrap();
    let mut id = blob;
    let mut mode = "100644";
    for part in parts.iter().rev() {
        let mut raw = format!("{mode} {part}\0").into_bytes();
        raw.extend_from_slice(id.as_bytes());
        id = repo.odb().unwrap().write(ObjectType::Tree, &raw).unwrap();
        mode = "40000";
    }
    let tree = repo.find_tree(id).unwrap();
    let parent = repo.revparse_single(parent_branch).unwrap().peel_to_commit().unwrap();
    let who = Signature::new("Fixture Committer", "committer@example.com", &Time::new(T0 + 900, 0)).unwrap();
    repo.commit(Some(&format!("refs/heads/{branch}")), &who, &who, "raw", &tree, &[&parent]).unwrap();
}

/// W1, end to end: a tree that names `..` (or the Git folder) must not write outside the checkout, and the switch is
/// refused with nothing changed. Git refuses these names too.
#[test]
fn w1_a_name_that_leaves_the_checkout_or_enters_the_git_folder_is_refused() {
    for (what, parts) in [
        ("dotdot file", vec!["..", "w1-outside.txt"]),
        ("dotdot deeper", vec!["a", "..", "..", "w1-outside.txt"]),
        ("git folder", vec![".git", "w1-planted"]),
        ("git folder, other case", vec![".GIT", "w1-planted"]),
        ("ntfs short name", vec!["git~1", "w1-planted"]),
        ("dotted git", vec![".git.", "w1-planted"]),
    ] {
        let sb = Sandbox::new("g2fix3_w1");
        let pair = Pair::new(&sb);
        pair.both(|d| commit_with_raw_path(d, "evil", "main", &parts, "planted\n"));
        let outside = sb.path("w1-outside.txt");
        std::fs::write(&outside, "marker\n").unwrap();
        let oracle = git_try(&pair.git, &["switch", "-q", "evil"]);
        let before = snapshot(&pair.native);
        let error = switch_branch(&native(), &pair.location(), "evil", &Cancel::new()).expect_err(what);
        assert!(is_unsupported(&error) && !is_partial(&error), "{what}: {error:#}");
        assert_eq!(snapshot(&pair.native), before, "{what}: nothing changed");
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "marker\n", "{what}: the file outside is untouched");
        assert!(!git_dir(&pair.native).join("w1-planted").exists(), "{what}: nothing planted in the Git folder");
        evidence(
            &format!("g2fix3 W1 {what}"),
            format!("git {}; ours refused", if oracle.ok() { "switched" } else { "refused" }),
        );
        assert!(!oracle.ok(), "{what}: Git refuses it too: {}", oracle.text());
    }
}

/// W1: the rule is a function of the system, so every system's rules are tested here.
#[test]
fn w1_the_name_rules_are_tested_for_every_system() {
    use path_rules::{System, refuse_path};
    for system in [System::Windows, System::Mac, System::Other] {
        for bad in [
            "a/../../x",
            "..",
            "../x",
            "a/./b",
            "",
            "/abs",
            "a//b",
            ".git/config",
            ".GIT/x",
            "git~1/x",
            ".git /x",
            ".git:x/y",
        ] {
            assert!(refuse_path(bad, 0o100644, system).is_some(), "{bad:?} on {system:?}");
        }
        assert!(refuse_path("docs/readme.md", 0o100644, system).is_none());
        assert!(refuse_path("d/.gitmodules", 0o120000, system).is_some(), "a link named .gitmodules on {system:?}");
        assert!(refuse_path("d/.gitmodules", 0o100644, system).is_none(), "a file named .gitmodules on {system:?}");
    }
    assert!(refuse_path(".g\u{200c}it/x", 0o100644, System::Mac).is_some());
    assert!(refuse_path(".g\u{200c}it/x", 0o100644, System::Other).is_none());
    assert!(refuse_path("aux .txt", 0o100644, System::Windows).is_some());
    assert!(refuse_path("CONIN$", 0o100644, System::Windows).is_some());
    assert!(refuse_path("aux .txt", 0o100644, System::Other).is_none());
}

/// W2: stop, stop, finish: the files of the first try are still in the record at the third.
#[test]
fn w2_a_third_try_accepts_the_files_of_the_first() {
    let sb = Sandbox::new("g2fix3_w2");
    let pair = Pair::new(&sb);
    add_edit_branch(&pair);
    git_ok(&pair.git, &["switch", "-q", "edit"]);
    let location = pair.location();
    set_failpoint(Some(Box::new(|name| (name == "worktree:index").then_some(false))));
    let first = switch_branch(&native(), &location, "edit", &Cancel::new());
    assert!(is_partial(&first.expect_err("stops")));
    // z.txt is lost again (the person deleted it): the second try writes it, a.txt it still accepts
    std::fs::remove_file(pair.native.join("z.txt")).unwrap();
    let second = switch_branch(&native(), &location, "edit", &Cancel::new());
    set_failpoint(None);
    assert!(is_partial(&second.expect_err("stops again")));
    assert_eq!(read(&pair.native, "z.txt"), "z2\n");
    switch_branch(&native(), &location, "edit", &Cancel::new()).expect("the third try finishes");
    assert_same("third try", &pair);
}

/// W3: a file an earlier try wrote that is saved again before the next try writes is kept and shows as changed.
#[test]
fn w3_a_save_between_the_proof_and_the_write_of_an_accepted_file_shows_as_changed() {
    let sb = Sandbox::new("g2fix3_w3");
    let pair = Pair::new(&sb);
    add_edit_branch(&pair);
    let location = pair.location();
    set_failpoint(Some(Box::new(|name| (name == "worktree:index").then_some(false))));
    let first = switch_branch(&native(), &location, "edit", &Cancel::new());
    assert!(is_partial(&first.expect_err("stops")));
    let d = pair.native.clone();
    set_failpoint(Some(Box::new(move |name| {
        if name == "worktree:writes" {
            std::thread::sleep(std::time::Duration::from_millis(20));
            std::fs::write(d.join("a.txt"), "saved after the proof\n").unwrap();
        }
        None
    })));
    let result = switch_branch_with_notices(&native(), &location, "edit", &Cancel::new());
    set_failpoint(None);
    let notices = result.expect("finishes");
    assert!(notices.iter().any(|n| n.contains("a.txt")), "{notices:?}");
    assert_eq!(read(&pair.native, "a.txt"), "saved after the proof\n");
    assert!(git_ok(&pair.native, &["status", "--porcelain"]).contains(" M a.txt"));
    // the next switch must not overwrite it
    assert!(switch_branch(&native(), &location, "main", &Cancel::new()).is_err(), "the saved file is protected");
    assert_eq!(read(&pair.native, "a.txt"), "saved after the proof\n");
}

/// W4 (Windows needs it, the others must not break): links to folders that arrive in the same move, links that change
/// their target, become files, and files that become links; a link to another link.
#[test]
fn w4_links_to_folders_are_made_after_their_targets_and_replaced() {
    let sb = Sandbox::new("g2fix3_w4");
    let pair = Pair::new(&sb);
    if !can_make_links(&pair.native) {
        evidence("g2fix3 W4", "not run: this account cannot make symbolic links");
        return;
    }
    pair.both(|d| {
        git_ok(d, &["config", "core.symlinks", "true"]);
        git_ok(d, &["switch", "-q", "-c", "l1", "main"]);
        write(d, "sub1/x.txt", "one\n");
        write(d, "sub2/x.txt", "two\n");
        git_ok(d, &["add", "sub1/x.txt", "sub2/x.txt"]);
        stage_blob(d, "120000", "lnk", "sub1");
        git_dated_ok(d, T0 + 600, &["commit", "-q", "-m", "link one"]);
        git_ok(d, &["switch", "-q", "-c", "l2", "l1"]);
        stage_blob(d, "120000", "lnk", "sub2");
        git_dated_ok(d, T0 + 601, &["commit", "-q", "-m", "link two"]);
        git_ok(d, &["switch", "-q", "-c", "l3", "l2"]);
        git_ok(d, &["rm", "-q", "--cached", "lnk"]);
        write(d, "lnk.tmp", "plain\n");
        git_ok(d, &["add", "lnk.tmp"]);
        git_ok(d, &["mv", "-f", "lnk.tmp", "lnk"]);
        git_dated_ok(d, T0 + 602, &["commit", "-q", "-m", "a file"]);
        git_ok(d, &["switch", "-q", "-c", "l4", "l3"]);
        git_ok(d, &["rm", "-q", "-f", "lnk"]);
        stage_blob(d, "120000", "lnk", "sub1");
        git_dated_ok(d, T0 + 603, &["commit", "-q", "-m", "link again"]);
        // links to links, all arriving together with the folders
        git_ok(d, &["switch", "-q", "-c", "l5", "main"]);
        write(d, "t/f.txt", "f\n");
        git_ok(d, &["add", "t/f.txt"]);
        stage_blob(d, "120000", "z-first", "second");
        stage_blob(d, "120000", "second", "t");
        git_dated_ok(d, T0 + 604, &["commit", "-q", "-m", "chain"]);
        git_ok(d, &["switch", "-q", "main"]);
    });
    for step in ["l1", "l2", "l3", "l4", "main", "l5", "main"] {
        let (git, ours) = switch_both(&format!("W4 {step}"), &pair, step);
        assert!(git && ours, "{step}: both switch");
    }
    // and the link to a folder reads through on this system
    let (git, ours) = switch_both("W4 read through", &pair, "l1");
    assert!(git && ours);
    assert_eq!(read(&pair.native, "lnk/x.txt"), "one\n");
}

/// W5: a name that cannot be looked at is unknown, not absent: the switch is refused (Windows: a file whose attributes
/// cannot be read; elsewhere the case is the unreadable folder of R5).
#[cfg(windows)]
#[test]
fn w5_a_file_that_cannot_be_looked_at_refuses_the_switch() {
    let sb = Sandbox::new("g2fix3_w5");
    let pair = Pair::new(&sb);
    add_edit_branch(&pair);
    let Ok(user) = std::env::var("USERNAME") else { return };
    let file = pair.native.join("a.txt");
    let denied = std::process::Command::new("icacls")
        .arg(&file)
        .arg("/deny")
        .arg(format!("{user}:(RA)"))
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !denied || std::fs::symlink_metadata(&file).is_ok() {
        evidence("g2fix3 W5", "not run: this account can still look at a file whose attributes are denied");
        let _ = std::process::Command::new("icacls").arg(&file).arg("/remove:d").arg(&user).output();
        return;
    }
    let before_head = read(&git_dir(&pair.native), "HEAD");
    let result = switch_branch(&native(), &pair.location(), "edit", &Cancel::new());
    let _ = std::process::Command::new("icacls").arg(&file).arg("/remove:d").arg(&user).output();
    let error = result.expect_err("a file that cannot be looked at is unknown");
    assert!(is_unsupported(&error) && !is_partial(&error), "{error:#}");
    assert_eq!(read(&git_dir(&pair.native), "HEAD"), before_head);
    assert!(!pair.native.join("z.txt").exists(), "nothing of the branch was written");
}

/// W6: a folder that was moved away and replaced by a link between the proof and the removal is not followed.
#[test]
fn w6_a_removal_does_not_follow_a_folder_that_became_a_link() {
    let sb = Sandbox::new("g2fix3_w6");
    let pair = Pair::new(&sb);
    if !can_make_links(&pair.native) {
        evidence("g2fix3 W6", "not run: this account cannot make links");
        return;
    }
    pair.both(|d| {
        git_ok(d, &["switch", "-q", "-c", "withd", "main"]);
        write(d, "dd/f.txt", "inside\n");
        git_ok(d, &["add", "dd/f.txt"]);
        git_dated_ok(d, T0 + 700, &["commit", "-q", "-m", "dd"]);
    });
    let outside = sb.path("w6-outside");
    let d = pair.native.clone();
    let moved = outside.clone();
    set_failpoint(Some(Box::new(move |name| {
        if name == "worktree:removals" {
            std::fs::rename(d.join("dd"), &moved).unwrap();
            make_folder_link(&d.join("dd"), &moved);
        }
        None
    })));
    // main has no dd: the move removes dd/f.txt
    let result = switch_branch_with_notices(&native(), &pair.location(), "main", &Cancel::new());
    set_failpoint(None);
    let notices = result.expect("the switch finishes, the file is left");
    assert!(notices.iter().any(|n| n.contains("dd/f.txt")), "{notices:?}");
    assert_eq!(
        std::fs::read_to_string(outside.join("f.txt")).unwrap(),
        "inside\n",
        "the file behind the link is untouched"
    );
}

fn make_folder_link(link: &Path, target: &Path) {
    #[cfg(windows)]
    {
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .unwrap()
            .status;
        assert!(status.success(), "mklink /J");
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
}

/// W7: large and small files in one move, with a link: the result is Git's (the large ones are written one at a time).
#[test]
fn w7_a_large_file_beside_small_ones_is_written_like_git_does() {
    let sb = Sandbox::new("g2fix3_w7");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        git_ok(d, &["config", "core.autocrlf", "false"]);
        git_ok(d, &["switch", "-q", "-c", "big", "main"]);
        let big: String = "0123456789abcdef\n".repeat(1_100_000);
        write(d, "big.bin", &big);
        for n in 0..30 {
            write(d, &format!("small/s{n}.txt"), &format!("small {n}\n"));
        }
        commit_all(d, T0 + 800, "big");
        git_ok(d, &["switch", "-q", "main"]);
    });
    let (git, ours) = switch_both("W7 large and small", &pair, "big");
    assert!(git && ours);
    assert!(std::fs::metadata(pair.native.join("big.bin")).unwrap().len() > 16 * 1024 * 1024);
    let (git, ours) = switch_both("W7 back", &pair, "main");
    assert!(git && ours);
}

/// Small: two names of one move that differ only in capitals say so, when the disk holds only one of them.
#[test]
fn two_added_names_that_differ_only_in_capitals_are_named_in_the_notice() {
    let sb = Sandbox::new("g2fix3_twins");
    let pair = Pair::new(&sb);
    if !disk_ignores_case(&pair.native) {
        evidence("g2fix3 twins", "not run: this disk tells capitals apart");
        return;
    }
    let d = pair.native.clone();
    {
        use git2::{ObjectType, Repository, Signature, Time};
        let repo = Repository::open(&d).unwrap();
        let (one, two) = (repo.blob(b"one\n").unwrap(), repo.blob(b"two\n").unwrap());
        let mut raw = Vec::new();
        for (name, id) in [("Twin.txt", one), ("a.txt", repo.blob(b"a\n").unwrap()), ("twin.txt", two)] {
            raw.extend_from_slice(format!("100644 {name}\0").as_bytes());
            raw.extend_from_slice(id.as_bytes());
        }
        let tree = repo.find_tree(repo.odb().unwrap().write(ObjectType::Tree, &raw).unwrap()).unwrap();
        let parent = repo.revparse_single("main").unwrap().peel_to_commit().unwrap();
        let who = Signature::new("Fixture Committer", "committer@example.com", &Time::new(T0 + 950, 0)).unwrap();
        repo.commit(Some("refs/heads/twins"), &who, &who, "twins", &tree, &[&parent]).unwrap();
    }
    let notices = switch_branch_with_notices(&native(), &pair.location(), "twins", &Cancel::new()).expect("switches");
    assert!(
        notices.iter().any(|n| n.to_lowercase().contains("capitals") && n.to_lowercase().contains("twin.txt")),
        "{notices:?}"
    );
    assert!(notices.iter().all(|n| !n.contains("changed while the branch was being switched")), "{notices:?}");
}

/// Found by the generator: a file that becomes a folder (the file goes first, then the folder's files are written).
#[test]
fn generated_a_file_that_becomes_a_folder_is_written_like_git_does() {
    let sb = Sandbox::new("g2fix3_gen_folder");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        git_ok(d, &["switch", "-q", "-c", "file", "main"]);
        write(d, "dd", "a file\n");
        commit_all(d, T0 + 810, "file dd");
        git_ok(d, &["switch", "-q", "-c", "folder", "main"]);
        write(d, "dd/b.txt", "inside\n");
        commit_all(d, T0 + 811, "folder dd");
        git_ok(d, &["switch", "-q", "file"]);
    });
    let (git, ours) = switch_both("file to folder", &pair, "folder");
    assert!(git && ours);
    let (git, ours) = switch_both("folder to file", &pair, "file");
    assert!(git && ours);
}

/// Found by the generator: Git's checkout looks at an assume-unchanged file by its stat (the flag is ignored) and
/// refuses a file whose stat differs, whatever its content; a skip-worktree file that is missing does not stop it.
#[test]
fn generated_assume_unchanged_and_skip_worktree_files_are_judged_like_git_does() {
    for (what, flag, touch, missing) in [
        ("assume-unchanged, stat the same", "--assume-unchanged", false, false),
        ("assume-unchanged, touched", "--assume-unchanged", true, false),
        ("skip-worktree, stat the same", "--skip-worktree", false, false),
        ("skip-worktree, touched", "--skip-worktree", true, false),
        ("skip-worktree, missing", "--skip-worktree", false, true),
    ] {
        let sb = Sandbox::new("g2fix3_gen_flags");
        let pair = Pair::new(&sb);
        add_edit_branch(&pair);
        pair.both(|d| {
            git_ok(d, &["update-index", flag, "a.txt"]);
            if missing {
                std::fs::remove_file(d.join("a.txt")).unwrap();
            }
            if touch {
                let file = std::fs::OpenOptions::new().write(true).open(d.join("a.txt")).unwrap();
                file.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(5)).unwrap();
            }
        });
        let (git, ours) = switch_both(what, &pair, "edit");
        assert_eq!(git, ours, "{what}: Git {git}, ours {ours}");
    }
}
