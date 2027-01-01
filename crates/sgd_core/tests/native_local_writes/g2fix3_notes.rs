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

/// A file of the person's lies where the index has a folder. Git names that file where the branch brings one there, and what was in
/// the folder where it doesn't. In the same words, and nothing is changed.
#[test]
fn a_file_in_the_place_of_a_folder_is_named_as_git_does() {
    let mut names = vec!["f/x.txt", "f/y.txt"];
    // (on Windows Git doesn't see a file above two folders that are missing)
    if !cfg!(windows) {
        names.push("f/deep/z.txt");
    }
    for branch in ["brings the file", "has no folder", "changes the folder", "leaves the folder"] {
        for person in ["new\n", "mine\n"] {
            let what = format!("the branch {branch}, the file is {person:?}");
            let sb = Sandbox::new("file_for_folder");
            let pair = Pair::new(&sb);
            pair.both(|d| {
                names.iter().for_each(|name| write(d, name, "x\n"));
                commit_all(d, T0 + 700, "a folder");
                git_ok(d, &["switch", "-q", "-c", "next"]);
                match branch {
                    "brings the file" => {
                        std::fs::remove_dir_all(d.join("f")).unwrap();
                        write(d, "f", "new\n");
                    }
                    "has no folder" => std::fs::remove_dir_all(d.join("f")).unwrap(),
                    "changes the folder" => write(d, "f/x.txt", "changed\n"),
                    _ => {}
                }
                write(d, "a.txt", "changed\n");
                commit_all(d, T0 + 701, "next");
                git_ok(d, &["switch", "-q", "main"]);
                std::fs::remove_dir_all(d.join("f")).unwrap();
                write(d, "f", person);
            });
            let git = git_try(&pair.git, &["switch", "-q", "next"]);
            let ours = switch_branch_with_notices(&native(), &pair.location(), "next", &Cancel::new());
            assert_eq!(git.ok(), ours.is_ok(), "{what}: {} / {ours:?}", git.text());
            if let Err(ours) = ours {
                assert_eq!(ours.to_string().trim(), git.stderr.trim(), "{what}");
            }
            assert_same(&what, &pair);
            assert_eq!(read(&pair.native, "f"), person, "{what}");
        }
    }
}

/// Only for the probe: what Git and the app do where two folders are missing below a file of the person's. Nothing is asked of it
/// but that nobody writes over the person's file.
#[test]
fn a_file_in_the_place_of_two_folders_is_shown() {
    for branch in ["brings the file", "has no folder", "changes the folder", "leaves the folder"] {
        for person in ["new\n", "mine\n"] {
            let what = format!("the branch {branch}, the file is {person:?}");
            let sb = Sandbox::new("file_for_two_folders");
            let pair = Pair::new(&sb);
            pair.both(|d| {
                write(d, "f/deep/z.txt", "x\n");
                commit_all(d, T0 + 700, "a folder");
                git_ok(d, &["switch", "-q", "-c", "next"]);
                match branch {
                    "brings the file" => {
                        std::fs::remove_dir_all(d.join("f")).unwrap();
                        write(d, "f", "new\n");
                    }
                    "has no folder" => std::fs::remove_dir_all(d.join("f")).unwrap(),
                    "changes the folder" => write(d, "f/deep/z.txt", "changed\n"),
                    _ => {}
                }
                write(d, "a.txt", "changed\n");
                commit_all(d, T0 + 701, "next");
                git_ok(d, &["switch", "-q", "main"]);
                std::fs::remove_dir_all(d.join("f")).unwrap();
                write(d, "f", person);
            });
            let git = git_try(&pair.git, &["switch", "-q", "next"]);
            let ours = switch_branch_with_notices(&native(), &pair.location(), "next", &Cancel::new());
            let after = |d: &std::path::Path| std::fs::read_to_string(d.join("f")).map_err(|error| error.kind());
            let (git_has, ours_has) = (after(&pair.git), after(&pair.native));
            println!("EVIDENCE|two folders, {what}|Git {} {git_has:?}|ours {ours:?} {ours_has:?}", git.text());
            assert_eq!(ours_has.as_deref().ok(), Some(person), "{what}");
        }
    }
}

/// What the branch `links` of [`branch_of_links`] has as links.
const LINKS: [&str; 4] = ["new", "was-another-link", "was-a-file", "was-a-folder"];

/// The branch `links` has a link where there is nothing, another link, a file and, `with_a_folder`, a folder. False: this account
/// can't make links.
fn branch_of_links(repo: &Path, with_a_folder: bool) -> bool {
    if !can_make_links(repo) {
        return false;
    }
    git_ok(repo, &["config", "core.symlinks", "true"]);
    write(repo, "was-a-file", "a file\n");
    write(repo, "was-a-folder/x.txt", "x\n");
    git_ok(repo, &["add", "was-a-file", "was-a-folder"]);
    stage_blob(repo, "120000", "was-another-link", "was-a-file");
    git_dated_ok(repo, T0 + 700, &["commit", "-q", "-m", "before"]);
    git_ok(repo, &["reset", "-q", "--hard"]);
    git_ok(repo, &["switch", "-q", "-c", "links"]);
    git_ok(repo, &["rm", "-q", "-r", "--cached", "was-a-file", "was-a-folder"]);
    for link in LINKS.into_iter().filter(|link| with_a_folder || *link != "was-a-folder") {
        stage_blob(repo, "120000", link, "a.txt");
    }
    git_dated_ok(repo, T0 + 701, &["commit", "-q", "-m", "links"]);
    git_ok(repo, &["switch", "-q", "-f", "main"]);
    true
}

fn temporary_names(repo: &Path) -> Vec<String> {
    let names = std::fs::read_dir(repo).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned());
    names.filter(|name| name.contains(".sgd-write-")).collect()
}

/// A link to a folder, which Windows removes in another way than a file: whether it is written or given up, no temporary name of it
/// stays, and what the old one and the new one lead to is as it was.
#[test]
fn a_link_to_a_folder_leaves_no_temporary_name() {
    const NAMES: [&str; 2] = ["new", "was-a-link"];
    for name in NAMES {
        for meanwhile in ["nothing", "a file before the look", "a file at the free name"] {
            let what = format!("{name}, {meanwhile}");
            let sb = Sandbox::new("link_to_a_folder");
            let pair = Pair::new(&sb);
            let repo = &pair.native;
            if !can_make_links(repo) {
                evidence(
                    "a_link_to_a_folder_leaves_no_temporary_name",
                    "not run: this account cannot make symbolic links",
                );
                return;
            }
            git_ok(repo, &["config", "core.symlinks", "true"]);
            for folder in ["folder", "other"] {
                write(repo, &format!("{folder}/inside.txt"), "inside\n");
            }
            commit_all(repo, T0 + 700, "folders");
            stage_blob(repo, "120000", "was-a-link", "other");
            git_dated_ok(repo, T0 + 701, &["commit", "-q", "-m", "a link"]);
            git_ok(repo, &["reset", "-q", "--hard"]);
            git_ok(repo, &["switch", "-q", "-c", "links"]);
            NAMES.iter().for_each(|link| stage_blob(repo, "120000", link, "folder"));
            git_dated_ok(repo, T0 + 702, &["commit", "-q", "-m", "links"]);
            git_ok(repo, &["switch", "-q", "-f", "main"]);
            assert!(repo.join("was-a-link/inside.txt").is_file(), "{what}: the premise, a link to a folder");
            let (theirs, place) = (repo.join(name), format!("worktree:place:{name}"));
            set_failpoint(Some(Box::new(move |at: &str| {
                let is_now = match meanwhile {
                    "a file before the look" => at == "worktree:writes",
                    "a file at the free name" => at == place,
                    _ => false,
                };
                if is_now {
                    let _ = std::fs::remove_file(&theirs).or_else(|_| std::fs::remove_dir(&theirs));
                    std::fs::write(&theirs, "theirs\n").unwrap();
                }
                None
            })));
            let done = switch_branch_with_notices(&native(), &pair.location(), "links", &Cancel::new());
            set_failpoint(None);
            let notices = done.unwrap();
            assert_eq!(temporary_names(repo), Vec::<String>::new(), "{what}");
            assert_eq!(notices.len(), usize::from(meanwhile != "nothing"), "{what}: {notices:?}");
            for link in NAMES {
                if link == name && meanwhile != "nothing" {
                    assert_eq!(read(repo, link), "theirs\n", "{what}: the other program's file");
                } else {
                    assert_eq!(std::fs::read_link(repo.join(link)).unwrap(), Path::new("folder"), "{what}: {link}");
                    assert!(repo.join(link).join("inside.txt").is_file(), "{what}: {link} leads to the folder");
                }
            }
            for folder in ["folder", "other"] {
                assert_eq!(read(repo, &format!("{folder}/inside.txt")), "inside\n", "{what}");
            }
        }
    }
}

const KILLED: &str = "SGD_TEST_LINKS_KILLED";

/// The part of the next test that dies: the switch to `links`, in a process of its own.
#[test]
fn killed_switch_to_links_child() {
    let Ok(what) = std::env::var(KILLED) else { return };
    let (step, folder) = what.split_once('|').unwrap();
    let step = step.to_string();
    set_failpoint(Some(Box::new(move |name| {
        if name == step {
            std::process::abort();
        }
        None
    })));
    let done = switch_branch_with_notices(&native(), &location(Path::new(folder)), "links", &Cancel::new());
    println!("ANSWER|{:?}", done.map_err(|error| error.to_string()));
}

/// The switch to `links`, killed at `step`.
fn kill_the_switch_to_links(repo: &Path, step: &str) {
    let died = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "g2fix3_notes::killed_switch_to_links_child"])
        .env(KILLED, format!("{step}|{}", repo.to_str().unwrap()))
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(!died.success(), "{step}: the child lived");
}

/// The app is killed when a link is there under its temporary name only. The next switch takes that one away, and all links are
/// there. (`native_kill` does it at every step, but not on Windows.)
#[test]
fn a_switch_killed_before_a_link_has_its_name_is_made_again() {
    let names: Vec<&str> = LINKS.into_iter().filter(|name| *name != "was-a-folder").collect();
    for name in &names {
        let sb = Sandbox::new(&format!("link_killed_{name}"));
        let pair = Pair::new(&sb);
        let repo = &pair.native;
        if !branch_of_links(repo, false) {
            evidence(
                "a_switch_killed_before_a_link_has_its_name_is_made_again",
                "not run: this account cannot make symbolic links",
            );
            return;
        }
        kill_the_switch_to_links(repo, &format!("worktree:place:{name}"));
        assert_eq!(temporary_names(repo).len(), 1, "{name}: the premise, a link under its temporary name");
        assert!(std::fs::symlink_metadata(repo.join(name)).is_err(), "{name}: the premise, the old one is gone");
        switch_branch_with_notices(&native(), &pair.location(), "links", &Cancel::new()).unwrap();
        assert_eq!(temporary_names(repo), Vec::<String>::new(), "{name}");
        for link in &names {
            assert_eq!(std::fs::read_link(repo.join(link)).unwrap(), Path::new("a.txt"), "{name}: {link}");
        }
        assert_eq!(git_ok(repo, &["status", "--porcelain"]), "", "{name}");
        assert!(lock_files(repo).iter().all(|name| !name.ends_with(".lock")), "{name}: {:?}", lock_files(repo));
    }
}

/// The app is killed when a folder has become a link already. The next switch is refused and names what is there, as Git refuses
/// it in that state; the link away, both go.
#[test]
fn a_folder_that_became_a_link_before_the_kill_is_named_as_git_does() {
    let sb = Sandbox::new("link_killed_folder");
    let pair = Pair::new(&sb);
    if !branch_of_links(&pair.native, true) {
        evidence(
            "a_folder_that_became_a_link_before_the_kill_is_named_as_git_does",
            "not run: this account cannot make symbolic links",
        );
        return;
    }
    // (Git's own index and files in the state that the kill leaves)
    assert!(branch_of_links(&pair.git, true));
    std::fs::remove_dir_all(pair.git.join("was-a-folder")).unwrap();
    kill_the_switch_to_links(&pair.native, "worktree:index");
    let link = pair.native.join("was-a-folder");
    assert_eq!(std::fs::read_link(&link).unwrap(), Path::new("a.txt"), "the premise, the link is there");
    copy_link(&link, &pair.git.join("was-a-folder"));
    let switch = || switch_branch_with_notices(&native(), &pair.location(), "links", &Cancel::new());
    let refused = switch().unwrap_err().to_string();
    assert!(refused.contains("was-a-folder/x.txt") && refused.contains("nothing was changed"), "{refused}");
    let git = git_try(&pair.git, &["switch", "-q", "links"]);
    assert!(!git.ok() && git.text().contains("was-a-folder"), "{}", git.text());
    for repo in [&pair.git, &pair.native] {
        let link = repo.join("was-a-folder");
        std::fs::remove_file(&link).or_else(|_| std::fs::remove_dir(&link)).unwrap();
    }
    git_ok(&pair.git, &["switch", "-q", "links"]);
    switch().unwrap();
    for name in LINKS {
        assert_eq!(std::fs::read_link(pair.native.join(name)).unwrap(), Path::new("a.txt"), "{name}");
    }
    assert_eq!(git_ok(&pair.native, &["status", "--porcelain"]), git_ok(&pair.git, &["status", "--porcelain"]));
}

fn copy_link(from: &Path, to: &Path) {
    let target = std::fs::read_link(from).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, to).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_file(target, to).unwrap();
}

/// A file that another program makes at the name of a link, after the old file went and before the link is there, stays and is
/// named; everything else is written.
#[test]
fn a_file_made_where_a_link_goes_stays() {
    for name in LINKS {
        let sb = Sandbox::new(&format!("link_taken_{name}"));
        let pair = Pair::new(&sb);
        let repo = &pair.native;
        if !branch_of_links(repo, true) {
            evidence("a_file_made_where_a_link_goes_stays", "not run: this account cannot make symbolic links");
            return;
        }
        let (theirs, step) = (repo.join(name), format!("worktree:place:{name}"));
        let is_reached = std::rc::Rc::new(std::cell::Cell::new(false));
        let reached = is_reached.clone();
        set_failpoint(Some(Box::new(move |at: &str| {
            if at == step {
                assert!(std::fs::symlink_metadata(&theirs).is_err(), "the old one is still there");
                std::fs::write(&theirs, "theirs\n").unwrap();
                reached.set(true);
            }
            None
        })));
        let done = switch_branch_with_notices(&native(), &pair.location(), "links", &Cancel::new());
        set_failpoint(None);
        let notices = done.unwrap().join("\n");
        assert!(is_reached.get(), "{name}: the step was not reached");
        assert!(notices.contains(&format!("{name} was made by another program")), "{name}: {notices}");
        assert!(!std::fs::symlink_metadata(repo.join(name)).unwrap().is_symlink());
        assert_eq!(read(repo, name), "theirs\n", "{name}: the other program's file");
        for other in LINKS.into_iter().filter(|other| *other != name) {
            assert_eq!(std::fs::read_link(repo.join(other)).unwrap(), Path::new("a.txt"), "{name}: {other}");
        }
        assert_eq!(temporary_names(repo), Vec::<String>::new(), "{name}");
    }
}
