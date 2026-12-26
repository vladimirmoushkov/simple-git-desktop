//! G2 fix round 6: the recheck of 90b61c8. Locks are recovered only on a local volume with stable identities and only
//! from an owner on this computer; our own process id is told by its start time too; the refusal names the owner file;
//! the owner file's litter is swept by exact name; and every exclusive create works through a junction or folder link.

use super::g2_common::*;
use super::g2fix5::{Sleeper, killed_switch, only_locks_left, owner_text, set_owner_field};
use super::support::*;
use sgd_core::Cancel;
use sgd_core::native_write::lock_owner::{host_name, process_start, set_volume_allows_recovery};
use sgd_core::native_write::{set_failpoint, switch_branch};
use std::path::Path;
use std::process::Stdio;

/// Puts the volume answer back when the test ends, whichever way.
struct VolumeAnswer;

impl VolumeAnswer {
    fn set(answer: bool) -> VolumeAnswer {
        set_volume_allows_recovery(Some(answer));
        VolumeAnswer
    }
}

impl Drop for VolumeAnswer {
    fn drop(&mut self) {
        set_volume_allows_recovery(None);
    }
}

fn dead_pid() -> u32 {
    let mut child = super::common::command().arg("--version").stdout(Stdio::null()).spawn().unwrap();
    let id = child.id();
    child.wait().unwrap();
    id
}

/// A repository whose switch to `edit` was killed in the middle of its writes.
fn killed(name: &str) -> (Sandbox, Pair) {
    let sb = Sandbox::new(name);
    let pair = Pair::new(&sb);
    add_edit_branch(&pair);
    git_ok(&pair.git, &["switch", "-q", "edit"]);
    killed_switch(&pair.native);
    (sb, pair)
}

fn refused_with_everything_left(pair: &Pair, what: &str) {
    let before = snapshot(&pair.native);
    let error = switch_branch(&native(), &pair.location(), "edit", &Cancel::new()).expect_err(what);
    assert!(is_lock(&error), "{what}: {error:#}");
    let text = format!("{error:#}");
    assert!(
        text.contains("HEAD.lock and index.lock and sgd-switch-owner"),
        "{what}: names both locks and the owner file: {text}"
    );
    let git = git_dir(&pair.native);
    assert!(
        git.join("HEAD.lock").exists() && git.join("index.lock").exists() && git.join("sgd-switch-owner").exists(),
        "{what}"
    );
    assert_eq!(snapshot(&pair.native), before, "{what}: nothing changed");
}

/// Item 1: an owner on another computer (or on none that is named) is alive, whatever its process id says.
#[test]
fn an_owner_on_another_computer_is_never_recovered() {
    for (what, host) in [("another computer", "some-other-computer"), ("no computer named", "-")] {
        let (_sb, pair) = killed("g2fix6_host");
        set_owner_field(&pair.native, "host", host);
        refused_with_everything_left(&pair, what);
    }
    // the same, with the right computer, is recovered
    let (_sb, pair) = killed("g2fix6_host_same");
    assert!(owner_text(&pair.native).contains(&format!("host {}", host_name().unwrap())));
    switch_branch(&native(), &pair.location(), "edit", &Cancel::new()).expect("the same computer: recovered");
    assert_same("recovered", &pair);
    assert!(only_locks_left(&pair.native).is_empty());
}

/// Item 1: on a network volume, FAT, ReFS or anything that is not known to be stable nothing is recovered.
#[test]
fn nothing_is_recovered_on_a_volume_that_is_not_local_and_stable() {
    let (_sb, pair) = killed("g2fix6_volume");
    {
        let _network = VolumeAnswer::set(false);
        refused_with_everything_left(&pair, "a volume that is not local and stable");
    }
    // the system's own answer for the test folder: a local volume (the machine's temporary folder)
    switch_branch(&native(), &pair.location(), "edit", &Cancel::new()).expect("the local volume: recovered");
    assert_same("recovered", &pair);
}

/// Item 3: our own process id is "gone" when it was reused by a restart (another start time), and live when it is the
/// process that is running.
#[test]
fn our_own_process_id_is_told_by_its_start_time() {
    let Some(start) = process_start(std::process::id()) else {
        evidence("g2fix6 item 3", "not run: this system does not tell a process's start time");
        return;
    };
    let (_sb, pair) = killed("g2fix6_own_alive");
    set_owner_field(&pair.native, "pid", &std::process::id().to_string());
    set_owner_field(&pair.native, "start", &start.to_string());
    refused_with_everything_left(&pair, "the running process itself");
    let (_sb, pair) = killed("g2fix6_own_reused");
    set_owner_field(&pair.native, "pid", &std::process::id().to_string());
    set_owner_field(&pair.native, "start", &(start + 987_654).to_string());
    switch_branch(&native(), &pair.location(), "edit", &Cancel::new()).expect("a reused id of ours is a gone owner");
    assert_same("own id reused", &pair);
}

/// Item 4: an index.lock that has the recorded identity is recovered only where identities are stable, and the refusal
/// names the owner file (so that a person who removes the locks removes it too).
#[test]
fn the_refusal_names_the_owner_file_and_an_identity_alone_is_not_enough_off_a_stable_volume() {
    let (_sb, pair) = killed("g2fix6_names");
    let _volume = VolumeAnswer::set(false);
    refused_with_everything_left(&pair, "identity on an unstable volume");
}

/// The owner file has its name only when it is whole: at none of the steps before is there one, and what a kill there leaves
/// is swept. Where the disk gives no second name to a file, it is written in its place as before.
#[test]
fn a_switch_killed_while_it_writes_its_owner_file_leaves_none() {
    let sb = Sandbox::new("g2fix6_whole");
    let pair = Pair::new(&sb);
    add_edit_branch(&pair);
    let git = git_dir(&pair.native);
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let (note, folder) = (seen.clone(), git.clone());
    set_failpoint(Some(Box::new(move |step| {
        if step.starts_with("switch-owner") {
            let text = std::fs::read_to_string(folder.join("sgd-switch-owner")).ok();
            note.borrow_mut().push((step.to_string(), text.map(|text| text.contains("\nnonce "))));
        }
        (step == "switch-owner-second-name" && folder.join("no-second-names").exists()).then_some(false)
    })));
    let there = switch_branch(&native(), &pair.location(), "edit", &Cancel::new());
    std::fs::write(git.join("no-second-names"), "").unwrap();
    let back = switch_branch(&native(), &pair.location(), "main", &Cancel::new());
    set_failpoint(None);
    there.expect("the switch");
    back.expect("the switch where no file has two names");
    let before = [("switch-owner-made", None), ("switch-owner-written", None), ("switch-owner-second-name", None)];
    let after = [("switch-owner:HEAD.lock", Some(true)), ("switch-owner:index.lock", Some(true))];
    let wanted: Vec<_> = [&before[..], &after, &before, &after].concat();
    let wanted: Vec<_> = wanted.into_iter().map(|(step, whole)| (step.to_string(), whole)).collect();
    assert_eq!(*seen.borrow(), wanted);
    let left: Vec<_> = std::fs::read_dir(&git).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert!(!left.iter().any(|name| name.to_string_lossy().starts_with("sgd-switch-owner")), "{left:?}");
}

/// An owner file that is empty or cut off (an older version was killed while it wrote it): nobody can be asked for. It goes when
/// it is not new, no lock is about and the disk is this computer's; otherwise it stays, and the message says what to do.
#[test]
fn a_cut_off_owner_file_goes_only_when_nothing_shows_a_living_owner() {
    let whole =
        format!("sgd-owner 1\nhost {}\npid {}\nstart 1\nnonce 0011", host_name().unwrap_or_default(), dead_pid());
    for text in ["", "sgd-owner 1\nho", &whole] {
        for (age, lock, own_disk, goes) in
            [(60, false, true, true), (0, false, true, false), (60, true, true, false), (60, false, false, false)]
        {
            let case = format!("{text:?} {age} s, a lock {lock}, own disk {own_disk}");
            let sb = Sandbox::new("g2fix6_cut");
            let pair = Pair::new(&sb);
            add_edit_branch(&pair);
            let git = git_dir(&pair.native);
            let owner = git.join("sgd-switch-owner");
            std::fs::write(&owner, text).unwrap();
            let file = std::fs::File::options().write(true).open(&owner).unwrap();
            file.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(age)).unwrap();
            drop(file);
            if lock {
                std::fs::write(git.join("index.lock"), "").unwrap();
            }
            let _volume = VolumeAnswer::set(own_disk);
            let result = switch_branch(&native(), &pair.location(), "edit", &Cancel::new());
            if goes {
                result.unwrap_or_else(|error| panic!("{case}: {error:#}"));
                assert!(!owner.exists(), "{case}");
                continue;
            }
            let error = result.expect_err(&case);
            assert!(is_lock(&error), "{case}: {error:#}");
            assert_eq!(std::fs::read_to_string(&owner).unwrap(), text, "{case}");
            assert_eq!(git.join("index.lock").exists(), lock, "{case}");
            // following the message is enough
            std::fs::remove_file(&owner).unwrap();
            let _ = std::fs::remove_file(git.join("index.lock"));
            switch_branch(&native(), &pair.location(), "edit", &Cancel::new())
                .unwrap_or_else(|error| panic!("{case}: {error:#}"));
        }
    }
}

/// Item 5: what a killed recovery or save leaves is swept by exact name when its process is gone.
#[test]
fn the_litter_of_a_killed_recovery_is_swept_by_exact_name() {
    let sb = Sandbox::new("g2fix6_litter");
    let pair = Pair::new(&sb);
    add_edit_branch(&pair);
    let sleeper = Sleeper::start();
    let (dead, live) = (dead_pid(), sleeper.0.id());
    let git = git_dir(&pair.native);
    let names = [
        (format!("sgd-switch-owner.{dead}.stale"), false),
        (format!("sgd-switch-owner.{dead}.new"), false),
        (format!("sgd-switch-owner.{dead}-0011aabb.new"), false),
        (format!("sgd-switch-owner.{live}-0011aabb.new"), true),
        (format!("sgd-switch-owner.{live}.stale"), true),
        (format!("sgd-switch-owner.{live}.new"), true),
        ("sgd-switch-owner.notapid.stale".to_string(), true),
        (format!("sgd-switch-owner.{dead}.other"), true),
    ];
    for (name, _) in &names {
        std::fs::write(git.join(name), "x").unwrap();
    }
    git_ok(&pair.git, &["switch", "-q", "edit"]);
    switch_branch(&native(), &pair.location(), "edit", &Cancel::new()).expect("the switch");
    for (name, kept) in &names {
        assert_eq!(git.join(name).exists(), *kept, "{name}");
    }
    assert_same("switch", &pair);
}

/// A folder link (a junction on Windows, a symbolic link elsewhere, and a symbolic link to a folder too where this
/// account can make them) to `target` at `link`.
fn link_folder(link: &Path, target: &Path, symbolic: bool) -> bool {
    #[cfg(windows)]
    {
        let mode = if symbolic { "/D" } else { "/J" };
        std::process::Command::new("cmd")
            .args(["/C", "mklink", mode])
            .arg(link)
            .arg(target)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }
    #[cfg(unix)]
    {
        let _ = symbolic;
        std::os::unix::fs::symlink(target, link).is_ok()
    }
}

fn unlink_folder(link: &Path) {
    #[cfg(windows)]
    let _ = std::fs::remove_dir(link);
    #[cfg(unix)]
    let _ = std::fs::remove_file(link);
}

/// Runs `act` for Git and for the engine, each in a checkout reached through a junction or a folder link, and compares
/// the two checkouts. `Err` names what differs.
fn through_links(
    name: &str,
    git_args: &[&str],
    engine: impl Fn(&Pair, &Path) -> anyhow::Result<()>,
) -> Result<(), String> {
    for (what, symbolic) in [("junction", false), ("folder symlink", true)] {
        let sb = Sandbox::new(&format!("{name}_{}", if symbolic { "sym" } else { "junc" }));
        let pair = Pair::new(&sb);
        add_edit_branch(&pair);
        let (via_git, via_native) = (sb.path("via-git"), sb.path("via-native"));
        if !(link_folder(&via_git, &pair.git, symbolic) && link_folder(&via_native, &pair.native, symbolic)) {
            unlink_folder(&via_git);
            unlink_folder(&via_native);
            assert!(!symbolic, "a junction can always be made");
            evidence("g2fix6 item 2", format!("{what}: not run: this account cannot make it"));
            continue;
        }
        let oracle = git_try(&via_git, git_args);
        let result = engine(&pair, &via_native);
        unlink_folder(&via_git);
        unlink_folder(&via_native);
        if !oracle.ok() {
            return Err(format!("{what}: Git: {}", oracle.text()));
        }
        result.map_err(|error| format!("{what}: {error:#}"))?;
        assert_same(what, &pair);
        assert!(only_locks_left(&pair.native).is_empty(), "{what}");
        assert!(!git_dir(&pair.native).join("sgd-switch-owner").exists(), "{what}");
    }
    Ok(())
}

/// Item 2: a branch made in a checkout reached through a junction or a folder link is made as Git makes it (HEAD.lock,
/// the branch's lock file and the configuration's lock are all created exclusively through the link).
#[test]
fn a_branch_made_in_a_checkout_reached_through_a_folder_link_is_made_like_git() {
    let result = through_links("g2fix6_link_branch", &["switch", "-q", "-c", "feature-one"], |_, via| {
        sgd_core::native_write::create_branch(&native(), &location(via), "feature-one", &Cancel::new())
    });
    result.unwrap();
}

/// Item 2, the switch itself (owner file, HEAD.lock, index.lock and the temporary files of the writer).
#[test]
fn a_switch_in_a_checkout_reached_through_a_folder_link_is_done_like_git() {
    let result = through_links("g2fix6_link_switch", &["switch", "-q", "edit"], |_, via| {
        switch_branch(&native(), &location(via), "edit", &Cancel::new())
    });
    result.unwrap();
}

/// A linked worktree whose `.git` file names its Git folder through a junction (the main repository's `.git` is
/// reached by the junction): the switch is done like Git does it, and no lock passes through the junction.
#[test]
fn a_linked_worktree_whose_git_file_goes_through_a_junction_is_switched_like_git() {
    let sb = Sandbox::new("g2fix6_gitfile");
    let pair = Pair::new(&sb);
    let mut worktrees = Vec::new();
    for (name, main) in [("git", &pair.git), ("native", &pair.native)] {
        let wt = sb.path(&format!("wt-{name}"));
        git_ok(main, &["worktree", "add", "-q", "-b", "wtb", &wt.to_string_lossy(), "main"]);
        let junction = sb.path(&format!("jn-{name}"));
        assert!(link_folder(&junction, &main.join(".git"), false), "a junction can always be made");
        let admin = junction.join("worktrees").join(format!("wt-{name}"));
        let text = std::fs::read_to_string(wt.join(".git")).unwrap();
        assert!(text.starts_with("gitdir:"), "{text}");
        std::fs::write(wt.join(".git"), format!("gitdir: {}\n", admin.to_string_lossy().replace('\\', "/"))).unwrap();
        // Git itself works through the junction
        assert!(git_try(&wt, &["status", "--short"]).ok(), "Git reads the worktree through the junction");
        worktrees.push((wt, junction));
    }
    let oracle = git_try(&worktrees[0].0, &["switch", "-q", "other"]);
    let result = switch_branch(&native(), &location(&worktrees[1].0), "other", &Cancel::new());
    let (git_state, native_state) = (
        git_ok(&worktrees[0].0, &["rev-parse", "HEAD", "--abbrev-ref", "HEAD"]),
        git_ok(&worktrees[1].0, &["rev-parse", "HEAD", "--abbrev-ref", "HEAD"]),
    );
    let (git_files, native_files) = (worktree_files(&worktrees[0].0), worktree_files(&worktrees[1].0));
    for (_, junction) in &worktrees {
        unlink_folder(junction);
    }
    assert!(oracle.ok(), "{}", oracle.text());
    result.unwrap();
    assert_eq!(native_state, git_state);
    assert_eq!(native_files, git_files);
    assert!(only_locks_left(&pair.native).is_empty());
}

/// What a finished switch clears (`remove_branch_state`): the merge message and mode, a squash message, the merge
/// recorder's pointer and the `AUTO_MERGE` tree; and what it leaves (`ORIG_HEAD`, `FETCH_HEAD`, `COMMIT_EDITMSG`).
#[test]
fn a_switch_clears_the_merge_state_that_git_clears_and_no_other() {
    use sgd_core::native_write::create_branch;
    for what in ["switch", "create", "same branch"] {
        let sb = Sandbox::new("g2fix6_state");
        let pair = Pair::new(&sb);
        let plant = |d: &Path| {
            let tree = git_ok(d, &["rev-parse", "HEAD^{tree}"]);
            for name in
                ["SQUASH_MSG", "MERGE_MSG", "MERGE_MODE", "MERGE_RR", "ORIG_HEAD", "FETCH_HEAD", "COMMIT_EDITMSG"]
            {
                std::fs::write(git_dir(d).join(name), "planted\n").unwrap();
            }
            std::fs::write(git_dir(d).join("AUTO_MERGE"), tree).unwrap();
            std::fs::create_dir_all(git_dir(d).join("rr-cache")).unwrap();
            std::fs::write(git_dir(d).join("rr-cache").join("z"), "kept\n").unwrap();
        };
        plant(&pair.git);
        plant(&pair.native);
        match what {
            "switch" => {
                git_ok(&pair.git, &["switch", "-q", "other"]);
                switch_branch(&native(), &pair.location(), "other", &Cancel::new()).unwrap();
            }
            "create" => {
                git_ok(&pair.git, &["switch", "-q", "-c", "fresh"]);
                create_branch(&native(), &pair.location(), "fresh", &Cancel::new()).unwrap();
            }
            _ => {
                git_ok(&pair.git, &["switch", "-q", "main"]);
                switch_branch(&native(), &pair.location(), "main", &Cancel::new()).unwrap();
            }
        }
        assert_eq!(git_files(&pair.native), git_files(&pair.git), "{what}: the files of the Git folder");
        assert_same(what, &pair);
    }
}

/// A switch tells how far the files are: "Updating files", from the first report to every file done, never going back,
/// and never offering a cancel (once the files move, the move runs to its end).
#[test]
fn a_switch_reports_the_files_it_writes() {
    use sgd_core::native_write::switch_branch_with_progress;
    let sb = Sandbox::new("g2fix6_progress");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        git_ok(d, &["switch", "-q", "other"]);
        for i in 0..120 {
            write(d, &format!("many/f{i}.txt"), &format!("file {i}\n"));
        }
        git_ok(d, &["add", "-A"]);
        git_dated_ok(d, T0 + 300, &["commit", "-q", "-m", "many"]);
        git_ok(d, &["switch", "-q", "main"]);
    });
    git_ok(&pair.git, &["switch", "-q", "other"]);
    let reports = std::cell::RefCell::new(Vec::new());
    let notices = switch_branch_with_progress(
        &native(),
        &pair.location(),
        "other",
        Some(&|report| reports.borrow_mut().push(report)),
        &Cancel::new(),
    )
    .unwrap();
    assert!(notices.is_empty(), "{notices:?}");
    assert_same("switch with progress", &pair);
    let reports = reports.into_inner();
    assert!(!reports.is_empty());
    assert!(reports.iter().all(|r| r.phase == "Updating files" && !r.can_cancel && !r.is_remote), "{reports:?}");
    let counts: Vec<i64> = reports.iter().map(|r| r.completed.unwrap()).collect();
    assert_eq!(counts.first(), Some(&0), "{counts:?}");
    assert_eq!(counts.last(), Some(&121), "{counts:?}");
    assert!(counts.windows(2).all(|w| w[0] < w[1]), "{counts:?}");
    assert_eq!(reports.last().unwrap().percent, Some(100));
}
