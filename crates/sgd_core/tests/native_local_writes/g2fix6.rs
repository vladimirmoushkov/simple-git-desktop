//! G2 fix round 6: the recheck of 90b61c8. Locks are recovered only on a local volume with stable identities and only
//! from an owner on this computer; our own process id is told by its start time too; the refusal names the owner file;
//! the owner file's litter is swept by exact name; and every exclusive create works through a junction or folder link.

use super::g2_common::*;
use super::g2fix5::{Sleeper, killed_switch, only_locks_left, owner_text, set_owner_field};
use super::support::*;
use sgd_core::Cancel;
use sgd_core::native_write::lock_owner::{host_name, process_start, set_volume_allows_recovery};
use sgd_core::native_write::switch_branch;
use std::path::Path;
use std::process::{Command, Stdio};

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
    let mut child =
        Command::new(super::common::git_executable()).arg("--version").stdout(Stdio::null()).spawn().unwrap();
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
        Command::new("cmd")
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
