//! G2 fix round 5: the recheck of 9e059aa (N1 to N7 and H1's test). The locks of a switch are told from a killed
//! switch's by identity and by a provably gone owner, never by a time; the temporary-file sweep names exact files; the
//! link walk starts at the checkout; a phantom "exists" is no lock; a drive-relative link target is resolved against the
//! checkout; reading denied on an edited file is "local changes".

use super::g2_common::*;
#[cfg(windows)]
use super::g2fix3_writer::can_make_links;
use super::g2fix3_writer::commit_all;
#[cfg(windows)]
use super::g2fix4::link_branch;
use super::support::*;
use sgd_core::Cancel;
use sgd_core::native_write::lock_owner::{file_identity, process_start};
use sgd_core::native_write::worktree_writer::temp_name_for;
use sgd_core::native_write::{set_failpoint, switch_branch};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub(super) fn wait_until(what: &str, seconds: u64, condition: impl Fn() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(start.elapsed() < Duration::from_secs(seconds), "waited for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Run by [`killed_switch`] in a process of its own: the switch to `edit` that stops, holding its locks, in the middle of
/// its writes. Without the variable it does nothing.
#[test]
fn child_switch_holding_locks() {
    let Ok(repo) = std::env::var("SGD_TEST_CHILD_REPO") else { return };
    let dir = PathBuf::from(repo);
    set_failpoint(Some(Box::new(|name| {
        if name == "worktree:writes" {
            loop {
                std::thread::sleep(Duration::from_secs(3600));
            }
        }
        None
    })));
    let _ = switch_branch(&native(), &location(&dir), "edit", &Cancel::new());
}

/// A real killed switch: a process that took the locks and wrote its record, killed in the middle of its writes. Its
/// id (the process has gone) is returned.
pub(super) fn killed_switch(dir: &Path) -> u32 {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["g2fix5::child_switch_holding_locks", "--exact", "--nocapture", "--test-threads=1"])
        .env("SGD_TEST_CHILD_REPO", dir)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("the child");
    let git = git_dir(dir);
    wait_until("the child to hold its locks", 120, || {
        git.join("HEAD.lock").exists()
            && git.join("index.lock").exists()
            && git.join("sgd-written").exists()
            && std::fs::read_to_string(git.join("sgd-switch-owner")).is_ok_and(|t| t.contains("index-lock"))
    });
    let id = child.id();
    child.kill().unwrap();
    child.wait().unwrap();
    id
}

/// A process that stays alive for the length of the test; killed by the guard.
pub(super) struct Sleeper(pub Child);

impl Sleeper {
    pub(super) fn start() -> Sleeper {
        #[cfg(windows)]
        let child = Command::new("ping").args(["-n", "120", "127.0.0.1"]).stdout(Stdio::null()).spawn();
        #[cfg(not(windows))]
        let child = Command::new("sleep").arg("120").spawn();
        Sleeper(child.expect("a process that stays"))
    }
}

impl Drop for Sleeper {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub(super) fn owner_text(dir: &Path) -> String {
    std::fs::read_to_string(git_dir(dir).join("sgd-switch-owner")).unwrap()
}

pub(super) fn set_owner_field(dir: &Path, key: &str, value: &str) {
    let text = owner_text(dir);
    let changed: String = text
        .lines()
        .map(|line| if line.starts_with(&format!("{key} ")) { format!("{key} {value}") } else { line.to_string() })
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    std::fs::write(git_dir(dir).join("sgd-switch-owner"), changed).unwrap();
}

pub(super) fn only_locks_left(dir: &Path) -> Vec<String> {
    lock_files(dir).into_iter().filter(|name| name.ends_with(".lock")).collect()
}

/// M2: a switch that was really killed is recognised by its owner file and the identity of its locks, and finished.
#[test]
fn m2_a_killed_switch_is_finished_by_the_next_try() {
    let sb = Sandbox::new("g2fix5_killed");
    let pair = Pair::new(&sb);
    add_edit_branch(&pair);
    git_ok(&pair.git, &["switch", "-q", "edit"]);
    let dead = killed_switch(&pair.native);
    write(&pair.native, &format!(".sgd-write-{dead}-0000000000000000.tmp"), "not listed: stays");
    switch_branch(&native(), &pair.location(), "edit", &Cancel::new()).expect("the next try finishes the switch");
    std::fs::remove_file(pair.native.join(format!(".sgd-write-{dead}-0000000000000000.tmp"))).unwrap();
    assert_same("killed switch finished", &pair);
    assert!(only_locks_left(&pair.native).is_empty(), "no lock is left");
    assert!(!git_dir(&pair.native).join("sgd-switch-owner").exists(), "no owner file is left");
}

/// N1: a second switch must not remove the lock of a switch that is running (NTFS gives a file made under a recently
/// deleted name the old file's creation time). X recovers a killed switch and waits at its writes; Y finds a live owner.
#[test]
fn n1_a_second_switch_never_removes_the_locks_of_a_running_one() {
    let sb = Sandbox::new("g2fix5_xy");
    let pair = Pair::new(&sb);
    add_edit_branch(&pair);
    git_ok(&pair.git, &["switch", "-q", "edit"]);
    killed_switch(&pair.native);
    let reached = Arc::new(AtomicBool::new(false));
    let release = Arc::new(AtomicBool::new(false));
    let x = {
        let (reached, release) = (reached.clone(), release.clone());
        let dir = pair.native.clone();
        std::thread::spawn(move || {
            set_failpoint(Some(Box::new(move |name| {
                if name == "worktree:writes" {
                    reached.store(true, Ordering::SeqCst);
                    while !release.load(Ordering::SeqCst) {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                }
                None
            })));
            let result = switch_branch(&native(), &location(&dir), "edit", &Cancel::new());
            set_failpoint(None);
            result
        })
    };
    wait_until("X to hold its locks", 120, || reached.load(Ordering::SeqCst));
    let head_lock_before = file_identity(&git_dir(&pair.native).join("HEAD.lock"));
    let before = snapshot(&pair.native);
    // Y switches to another branch while X is still writing
    let error = switch_branch(&native(), &pair.location(), "other", &Cancel::new()).expect_err("Y is refused");
    assert!(is_lock(&error), "{error:#}");
    assert_eq!(file_identity(&git_dir(&pair.native).join("HEAD.lock")), head_lock_before, "X's HEAD.lock is untouched");
    assert!(git_dir(&pair.native).join("index.lock").exists(), "X's index.lock is untouched");
    assert_eq!(snapshot(&pair.native), before, "Y changed nothing");
    release.store(true, Ordering::SeqCst);
    x.join().unwrap().expect("X finishes");
    assert_same("X's switch", &pair);
    assert!(only_locks_left(&pair.native).is_empty());
}

/// N2: nothing a clock says makes a lock somebody's to remove. A lock made after the dead switch's record, with the
/// owner file dated before or after, stays; so do locks of a planted owner file.
#[test]
fn n2_a_lock_that_is_not_provably_the_dead_switchs_is_never_removed() {
    for (what, later) in [("owner file dated later", true), ("owner file dated earlier", false)] {
        let sb = Sandbox::new("g2fix5_n2");
        let pair = Pair::new(&sb);
        add_edit_branch(&pair);
        killed_switch(&pair.native);
        let git = git_dir(&pair.native);
        // the dead switch's index.lock goes and somebody makes a new one (same name, another file)
        std::fs::remove_file(git.join("index.lock")).unwrap();
        std::fs::write(git.join("index.lock"), "somebody else's").unwrap();
        let owner = std::fs::File::options().write(true).open(git.join("sgd-switch-owner")).unwrap();
        let now = std::time::SystemTime::now();
        owner
            .set_modified(if later {
                now + Duration::from_secs(86_400 * 365)
            } else {
                now - Duration::from_secs(86_400 * 365)
            })
            .unwrap();
        drop(owner);
        let error = switch_branch(&native(), &pair.location(), "edit", &Cancel::new()).expect_err(what);
        assert!(is_lock(&error), "{what}: {error:#}");
        let text = format!("{error:#}");
        assert!(text.contains("HEAD.lock and index.lock"), "{what}: both locks are named: {text}");
        assert_eq!(std::fs::read_to_string(git.join("index.lock")).unwrap(), "somebody else's", "{what}");
        assert!(git.join("HEAD.lock").exists(), "{what}: the other lock stays too");
    }
    // a planted owner file: a process that is gone, locks that are not its own
    let sb = Sandbox::new("g2fix5_planted");
    let pair = Pair::new(&sb);
    add_edit_branch(&pair);
    let dead = {
        let mut child = super::common::command().arg("--version").stdout(Stdio::null()).spawn().unwrap();
        let id = child.id();
        child.wait().unwrap();
        id
    };
    let git = git_dir(&pair.native);
    std::fs::write(git.join("HEAD.lock"), "").unwrap();
    std::fs::write(git.join("index.lock"), "").unwrap();
    std::fs::write(
        git.join("sgd-switch-owner"),
        format!(
            "sgd-owner 1\nhost {}\npid {dead}\nstart 1\nnonce 00112233445566778899aabbccddeeff\nhead-lock 1:2\nindex-lock 1:3\n",
            sgd_core::native_write::lock_owner::host_name().unwrap_or_default()
        ),
    )
    .unwrap();
    let error = switch_branch(&native(), &pair.location(), "edit", &Cancel::new()).expect_err("planted");
    assert!(is_lock(&error), "{error:#}");
    assert!(git.join("HEAD.lock").exists() && git.join("index.lock").exists());
}

/// N1/N2: a process id that is reused is not alive: the same id with another start time is a gone owner; the same id
/// with the same start time is a live one.
#[test]
fn n1_a_reused_process_id_is_a_gone_owner_and_a_running_one_is_not() {
    let sleeper = Sleeper::start();
    let live = sleeper.0.id();
    let Some(true_start) = process_start(live) else {
        evidence("g2fix5 N1 reused id", "not run: this system does not tell a process's start time");
        return;
    };
    // the same id, the right start time: alive, the locks stay
    let sb = Sandbox::new("g2fix5_reuse_alive");
    let pair = Pair::new(&sb);
    add_edit_branch(&pair);
    killed_switch(&pair.native);
    set_owner_field(&pair.native, "pid", &live.to_string());
    set_owner_field(&pair.native, "start", &true_start.to_string());
    let error = switch_branch(&native(), &pair.location(), "edit", &Cancel::new()).expect_err("owner is alive");
    assert!(is_lock(&error), "{error:#}");
    assert!(git_dir(&pair.native).join("HEAD.lock").exists() && git_dir(&pair.native).join("index.lock").exists());
    // the same id, another start time: that id belonged to the killed switch; the locks are its own and go
    let sb = Sandbox::new("g2fix5_reuse_gone");
    let pair = Pair::new(&sb);
    add_edit_branch(&pair);
    git_ok(&pair.git, &["switch", "-q", "edit"]);
    killed_switch(&pair.native);
    set_owner_field(&pair.native, "pid", &live.to_string());
    set_owner_field(&pair.native, "start", &(true_start + 12_345).to_string());
    switch_branch(&native(), &pair.location(), "edit", &Cancel::new()).expect("a reused id is not an owner");
    assert_same("reused id", &pair);
}

/// N3: the sweep deletes only the temporary files the record lists by exact name, in plain folders, never a tracked
/// path; a refusal deletes nothing.
#[test]
fn n3_the_sweep_names_exact_files_and_a_tracked_file_is_never_swept() {
    let sb = Sandbox::new("g2fix5_n3");
    let pair = Pair::new(&sb);
    let dead = {
        let mut child = super::common::command().arg("--version").stdout(Stdio::null()).spawn().unwrap();
        let id = child.id();
        child.wait().unwrap();
        id
    };
    let tracked_name = temp_name_for(dead, "d/x.txt");
    pair.both(|d| {
        write(d, "d/x.txt", "x\n");
        write(d, &format!("d/{tracked_name}"), "tracked and mine\n");
        commit_all(d, T0 + 300, "d");
        git_ok(d, &["switch", "-q", "-c", "edit", "main"]);
        write(d, "a.txt", "a2\n");
        commit_all(d, T0 + 360, "edit");
        git_ok(d, &["switch", "-q", "main"]);
    });
    // a tracked file, edited, that has the name of a temporary file of the dead switch
    write(&pair.native, &format!("d/{tracked_name}"), "my edit\n");
    write(&pair.git, &format!("d/{tracked_name}"), "my edit\n");
    // a record naming d/x.txt: its temporary file is the tracked one's name
    let record = format!("sgd-written 1\nowner {dead}\n100644 0000000000000000000000000000000000000000 d/x.txt\n");
    std::fs::write(git_dir(&pair.native).join("sgd-written"), record).unwrap();
    git_ok(&pair.git, &["switch", "-q", "edit"]);
    switch_branch(&native(), &pair.location(), "edit", &Cancel::new()).expect("the switch");
    assert_eq!(read(&pair.native, &format!("d/{tracked_name}")), "my edit\n", "a tracked file is never swept");
    assert_same("n3 tracked", &pair);
}

/// N3: through a junction the sweep reaches nothing; a refusal deletes nothing.
#[test]
fn n3_a_link_in_the_way_stops_the_sweep_and_a_refusal_deletes_nothing() {
    let sb = Sandbox::new("g2fix5_n3_link");
    let pair = Pair::new(&sb);
    let dead = {
        let mut child = super::common::command().arg("--version").stdout(Stdio::null()).spawn().unwrap();
        let id = child.id();
        child.wait().unwrap();
        id
    };
    let outside = sb.path("outside");
    std::fs::create_dir_all(&outside).unwrap();
    let temp = temp_name_for(dead, "Docs/a.txt");
    std::fs::write(outside.join(&temp), "not ours to delete").unwrap();
    pair.both(|d| {
        git_ok(d, &["config", "core.ignorecase", "true"]);
        git_ok(d, &["switch", "-q", "-c", "t", "main"]);
        write(d, "Docs/a.txt", "a\n");
        git_ok(d, &["add", "Docs/a.txt"]);
        git_dated_ok(d, T0 + 500, &["commit", "-q", "-m", "docs"]);
        git_ok(d, &["switch", "-q", "main"]);
    });
    // the link comes after the branches: on a disk that ignores capitals it is in the way of `Docs`, and Git itself
    // would refuse to add a file through it
    let link = pair.native.join("docs");
    #[cfg(windows)]
    let made = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&link)
        .arg(&outside)
        .stdout(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(&outside, &link).is_ok();
    assert!(made, "a link for the test");
    std::fs::write(
        git_dir(&pair.native).join("sgd-written"),
        format!("sgd-written 1\nowner {dead}\n100644 0000000000000000000000000000000000000000 Docs/a.txt\n"),
    )
    .unwrap();
    let _ = switch_branch(&native(), &pair.location(), "t", &Cancel::new());
    assert_eq!(
        std::fs::read_to_string(outside.join(&temp)).unwrap(),
        "not ours to delete",
        "nothing outside is deleted"
    );
    #[cfg(windows)]
    let _ = std::fs::remove_dir(&link);
    #[cfg(unix)]
    let _ = std::fs::remove_file(&link);
}

/// N3: a record that lists a path below a junction does not make the sweep reach through it, when the move goes ahead.
#[test]
fn n3_the_sweep_does_not_go_through_a_junction_when_the_move_goes_ahead() {
    let sb = Sandbox::new("g2fix5_n3_link2");
    let pair = Pair::new(&sb);
    add_edit_branch(&pair);
    let dead = {
        let mut child = super::common::command().arg("--version").stdout(Stdio::null()).spawn().unwrap();
        let id = child.id();
        child.wait().unwrap();
        id
    };
    let outside = sb.path("outside2");
    std::fs::create_dir_all(&outside).unwrap();
    let temp = temp_name_for(dead, "lnk/a.txt");
    std::fs::write(outside.join(&temp), "not ours to delete").unwrap();
    let link = pair.native.join("lnk");
    #[cfg(windows)]
    let made = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&link)
        .arg(&outside)
        .stdout(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(&outside, &link).is_ok();
    assert!(made, "a link for the test");
    std::fs::write(
        git_dir(&pair.native).join("sgd-written"),
        format!("sgd-written 1\nowner {dead}\n100644 0000000000000000000000000000000000000000 lnk/a.txt\n"),
    )
    .unwrap();
    switch_branch(&native(), &pair.location(), "edit", &Cancel::new()).expect("the switch goes ahead");
    assert_eq!(
        std::fs::read_to_string(outside.join(&temp)).unwrap(),
        "not ours to delete",
        "nothing outside is deleted"
    );
    #[cfg(windows)]
    let _ = std::fs::remove_dir(&link);
    #[cfg(unix)]
    let _ = std::fs::remove_file(&link);
}

/// N3: the temporary file a record lists is swept when the move goes ahead; one it does not list is somebody's file.
#[test]
fn n3_a_listed_temporary_file_is_swept_and_an_unlisted_one_stays() {
    let sb = Sandbox::new("g2fix5_n3_listed");
    let pair = Pair::new(&sb);
    add_edit_branch(&pair);
    git_ok(&pair.git, &["switch", "-q", "edit"]);
    let dead = {
        let mut child = super::common::command().arg("--version").stdout(Stdio::null()).spawn().unwrap();
        let id = child.id();
        child.wait().unwrap();
        id
    };
    let listed = temp_name_for(dead, "a.txt");
    let unlisted = temp_name_for(dead, "b.txt");
    write(&pair.native, &listed, "half a file");
    write(&pair.native, &unlisted, "somebody's file with a name like ours");
    std::fs::write(
        git_dir(&pair.native).join("sgd-written"),
        format!("sgd-written 1\nowner {dead}\n100644 0000000000000000000000000000000000000000 a.txt\n"),
    )
    .unwrap();
    switch_branch(&native(), &pair.location(), "edit", &Cancel::new()).expect("the switch");
    let names = worktree_files(&pair.native);
    assert!(!names.contains(&listed), "the listed file is swept: {names}");
    assert!(names.contains(&unlisted), "the unlisted one is not: {names}");
}

/// N3: a link that a stopped move made under a temporary name is swept as a file is, and what it leads to stays.
#[test]
fn n3_a_listed_temporary_link_is_swept_and_not_what_it_leads_to() {
    let sb = Sandbox::new("g2fix5_n3_listed_link");
    let pair = Pair::new(&sb);
    if !super::g2fix3_writer::can_make_links(&pair.native) {
        evidence(
            "n3_a_listed_temporary_link_is_swept_and_not_what_it_leads_to",
            "not run: this account cannot make symbolic links",
        );
        return;
    }
    add_edit_branch(&pair);
    let dead = {
        let mut child = super::common::command().arg("--version").stdout(Stdio::null()).spawn().unwrap();
        let id = child.id();
        child.wait().unwrap();
        id
    };
    let outside = sb.path("outside3");
    std::fs::create_dir_all(outside.join("folder")).unwrap();
    std::fs::write(outside.join("file.txt"), "not ours").unwrap();
    std::fs::write(outside.join("folder/file.txt"), "not ours").unwrap();
    let [to_a_file, to_a_folder, to_nothing, unlisted] =
        ["a.txt", "b.txt", "c.txt", "not-listed.txt"].map(|path| temp_name_for(dead, path));
    let links = [(&to_a_file, "file.txt"), (&to_a_folder, "folder"), (&to_nothing, "nothing"), (&unlisted, "file.txt")];
    for (name, target) in links {
        let (target, link) = (outside.join(target), pair.native.join(name));
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        match target.is_dir() {
            true => std::os::windows::fs::symlink_dir(target, link).unwrap(),
            false => std::os::windows::fs::symlink_file(target, link).unwrap(),
        }
    }
    let listed: String =
        ["a.txt", "b.txt", "c.txt"].iter().map(|path| format!("120000 {} {path}\n", "0".repeat(40))).collect();
    std::fs::write(git_dir(&pair.native).join("sgd-written"), format!("sgd-written 1\nowner {dead}\n{listed}"))
        .unwrap();
    switch_branch(&native(), &pair.location(), "edit", &Cancel::new()).expect("the switch");
    let is_there = |name: &str| std::fs::symlink_metadata(pair.native.join(name)).is_ok();
    assert_eq!([&to_a_file, &to_a_folder, &to_nothing].map(|name| is_there(name)), [false; 3], "the listed links go");
    assert!(is_there(&unlisted), "a link that is not listed is somebody's");
    for file in ["file.txt", "folder/file.txt"] {
        assert_eq!(std::fs::read_to_string(outside.join(file)).unwrap(), "not ours", "{file}");
    }
}

/// N6 (Windows): a drive-relative link target is resolved against the checkout when the link is made.
#[cfg(windows)]
#[test]
fn n6_a_drive_relative_link_target_is_resolved_against_the_checkout() {
    let sb = Sandbox::new("g2fix5_n6");
    let pair = Pair::new(&sb);
    if !can_make_links(&pair.native) {
        evidence("g2fix5 N6", "not run: this account cannot make symbolic links");
        return;
    }
    link_branch(&pair, "t", "lnk", "C:../x");
    if !pair.native.to_string_lossy().starts_with("C:") {
        evidence("g2fix5 N6", "not run: the test folder is not on drive C");
        return;
    }
    // Git is started in the checkout, so its current folder is the checkout
    git_ok(&pair.git, &["switch", "-q", "t"]);
    switch_branch(&native(), &pair.location(), "t", &Cancel::new()).expect("the switch");
    // short and long spellings of the same folder are one: both sides are canonical
    let canonical = |path: &Path| {
        std::fs::canonicalize(path)
            .unwrap()
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .replace('\\', "/")
            .to_lowercase()
    };
    let target = |dir: &Path| {
        let link = std::fs::read_link(dir.join("lnk")).unwrap();
        format!("{}/x", canonical(link.parent().unwrap()))
    };
    let expected = |dir: &Path| format!("{}/x", canonical(dir.parent().unwrap()));
    assert_eq!(target(&pair.git), expected(&pair.git), "Git resolves it against the checkout");
    assert_eq!(target(&pair.native), expected(&pair.native), "so does this engine");
}

/// N7 (Windows): an edited file whose reading is denied is "local changes", as Git words it.
#[cfg(windows)]
#[test]
fn n7_an_edited_file_whose_reading_is_denied_gets_gits_wording() {
    let sb = Sandbox::new("g2fix5_n7");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        git_ok(d, &["switch", "-q", "-c", "t", "main"]);
        write(d, "a.txt", "a changed\n");
        commit_all(d, T0 + 500, "a changed");
        git_ok(d, &["switch", "-q", "main"]);
        write(d, "a.txt", "my own longer edit\n");
    });
    let Ok(user) = std::env::var("USERNAME") else { return };
    let acl = |dir: &Path, args: &[&str]| {
        Command::new("icacls")
            .arg(dir.join("a.txt"))
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    };
    let deny = format!("{user}:(R)");
    if !(acl(&pair.git, &["/deny", &deny]) && acl(&pair.native, &["/deny", &deny]))
        || std::fs::read(pair.native.join("a.txt")).is_ok()
    {
        acl(&pair.git, &["/remove:d", &user]);
        acl(&pair.native, &["/remove:d", &user]);
        evidence("g2fix5 N7", "not run: this account can read a file whatever its permissions say");
        return;
    }
    let oracle = git_try(&pair.git, &["switch", "-q", "t"]);
    let error = switch_branch(&native(), &pair.location(), "t", &Cancel::new()).expect_err("refused");
    acl(&pair.git, &["/remove:d", &user]);
    acl(&pair.native, &["/remove:d", &user]);
    assert!(!oracle.ok());
    assert!(oracle.text().contains("local changes"), "{}", oracle.text());
    let text = format!("{error:#}");
    assert!(text.contains("Your local changes") && text.contains("a.txt"), "{text}");
    assert_eq!(read(&pair.native, "a.txt"), "my own longer edit\n");
}
