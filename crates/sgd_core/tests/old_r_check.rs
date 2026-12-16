//! Temporary: the R1-R5 tests of round 3 run against the code of 0245f74 (libgit2's checkout), to show they fail there.
#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;
#[path = "native_local_writes/g2_common.rs"]
mod g2_common;


use crate::g2_common::*;
use crate::support::*;
use sgd_core::Cancel;
use sgd_core::native_write::{set_failpoint, switch_branch};
use std::path::Path;

pub(super) fn commit_all(d: &Path, time: i64, message: &str) {
    git_ok(d, &["add", "-A"]);
    git_dated_ok(d, time, &["commit", "-q", "-m", message]);
}

pub(super) fn switch_both(what: &str, pair: &Pair, target: &str) -> (bool, bool) {
    let oracle = git_try(&pair.git, &["switch", "-q", target]);
    let before = snapshot(&pair.native);
    let ours = switch_branch(&native(), &pair.location(), target, &Cancel::new());
    evidence(
        &format!("g2fix3 writer {what}"),
        format!(
            "git {}; ours {}",
            oracle.ok(),
            match &ours {
                Ok(()) => "true".to_string(),
                Err(error) => format!(
                    "false ({})",
                    format!("{error:#}").lines().next().unwrap_or("").chars().take(200).collect::<String>()
                ),
            }
        ),
    );
    if oracle.ok() {
        match &ours {
            Ok(()) => assert_same(what, pair),
            Err(error) => {
                assert!(is_unsupported(error) || !is_partial(error), "{what}: {error:#}");
                assert_eq!(snapshot(&pair.native), before, "{what}: a refusal changes nothing");
            }
        }
    } else {
        assert!(ours.is_err(), "{what}: Git refused ({}) and this engine went on", oracle.text());
        assert_eq!(snapshot(&pair.native), before, "{what}: a refusal changes nothing");
    }
    (oracle.ok(), ours.is_ok())
}

pub(super) fn disk_ignores_case(dir: &Path) -> bool {
    let probe = dir.join("CaseProbe.tmp");
    std::fs::write(&probe, "x").unwrap();
    let same = dir.join("caseprobe.tmp").exists();
    std::fs::remove_file(&probe).unwrap();
    same
}

#[cfg(windows)]
pub(super) fn can_make_links(dir: &Path) -> bool {
    let probe = dir.join("probe-target.tmp");
    std::fs::write(&probe, "x").unwrap();
    let link = dir.join("probe-link.tmp");
    let made = std::os::windows::fs::symlink_file(&probe, &link).is_ok();
    let _ = std::fs::remove_file(&link);
    let _ = std::fs::remove_file(&probe);
    made
}

#[cfg(not(windows))]
pub(super) fn can_make_links(_: &Path) -> bool {
    true
}

/// A tree entry for `path` (a link or a file) with `content`, staged in the index of `d`.
pub(super) fn stage_blob(d: &Path, mode: &str, path: &str, content: &str) {
    let blob = {
        let mut command = std::process::Command::new(crate::common::git_executable());
        command.current_dir(d).args(["hash-object", "-w", "--stdin"]);
        for (name, value) in base_variables() {
            command.env(name, value);
        }
        command.stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped());
        let mut child = command.spawn().unwrap();
        std::io::Write::write_all(child.stdin.as_mut().unwrap(), content.as_bytes()).unwrap();
        let output = child.wait_with_output().unwrap();
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    };
    git_ok(d, &["update-index", "--add", "--cacheinfo", &format!("{mode},{blob},{path}")]);
}

#[test]
fn r1_a_link_whose_target_has_a_folder_is_written_and_recognised() {
    let sb = Sandbox::new("g2fix3_r1");
    let pair = Pair::new(&sb);
    if !can_make_links(&pair.native) {
        evidence("g2fix3 writer R1", "not run: this account cannot make symbolic links");
        return;
    }
    pair.both(|d| {
        git_ok(d, &["config", "core.symlinks", "true"]);
        git_ok(d, &["switch", "-q", "-c", "t"]);
        write(d, "s/x1.txt", "x\n");
        git_ok(d, &["add", "s/x1.txt"]);
        stage_blob(d, "120000", "l", "s/x1.txt");
        git_dated_ok(d, T0 + 500, &["commit", "-q", "-m", "link"]);
        git_ok(d, &["switch", "-q", "main"]);
    });
    let (git, ours) = switch_both("R1 link with a folder", &pair, "t");
    assert!(git && ours, "both switch");
    // and back: the link is recognised as unchanged, so it can be removed
    let (git, ours) = switch_both("R1 link with a folder, back", &pair, "main");
    assert!(git && ours, "both switch back");
}

#[test]
fn r2_a_file_that_is_held_open_refuses_by_name_and_changes_nothing() {
    let sb = Sandbox::new("g2fix3_r2_held");
    let pair = Pair::new(&sb);
    add_edit_branch(&pair);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let before = snapshot(&pair.native);
        let handle = std::fs::OpenOptions::new().read(true).share_mode(1).open(pair.native.join("a.txt")).unwrap();
        let error = switch_branch(&native(), &pair.location(), "edit", &Cancel::new()).expect_err("held");
        assert!(is_unsupported(&error), "{error:#}");
        assert!(error.to_string().contains("a.txt"), "{error:#}");
        assert_eq!(snapshot(&pair.native), before, "nothing changed");
        drop(handle);
        let (git, ours) = switch_both("R2 held then let go", &pair, "edit");
        assert!(git && ours);
    }
    #[cfg(not(windows))]
    {
        evidence(
            "g2fix3 writer R2 held",
            "not run: another program's open file does not stop a replace on this system",
        );
        let (git, ours) = switch_both("R2 held (not held here)", &pair, "edit");
        assert!(git && ours);
    }
}




#[test]
fn r4_a_hard_link_keeps_the_old_content_like_git() {
    let sb = Sandbox::new("g2fix3_r4");
    let pair = Pair::new(&sb);
    add_edit_branch(&pair);
    pair.both(|d| {
        git_ok(d, &["config", "core.ignorecase", "false"]);
        std::fs::hard_link(d.join("a.txt"), d.join("alias.txt")).unwrap();
    });
    let (git, ours) = switch_both("R4 hard link", &pair, "edit");
    assert!(git && ours);
    assert_eq!(read(&pair.native, "a.txt"), "a2\n");
    assert_eq!(read(&pair.native, "alias.txt"), "a\n", "the other name keeps what it had");
}

#[test]
fn r5_a_folder_that_cannot_be_read_refuses_and_changes_nothing() {
    let sb = Sandbox::new("g2fix3_r5");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        write(d, "d/a.txt", "a\n");
        commit_all(d, T0 + 500, "folder");
        git_ok(d, &["switch", "-q", "-c", "t"]);
        git_ok(d, &["rm", "-q", "-r", "d"]);
        write(d, "d", "now a file\n");
        commit_all(d, T0 + 560, "file");
        git_ok(d, &["switch", "-q", "main"]);
        write(d, "d/secret/x.txt", "mine\n");
    });
    let secret = pair.native.join("d/secret");
    let before = worktree_files(&pair.native);
    let Some(guard) = Unreadable::make(&secret) else {
        evidence("g2fix3 writer R5", "not run: this account can read a folder whatever its permissions say");
        return;
    };
    let error = switch_branch(&native(), &pair.location(), "t", &Cancel::new()).expect_err("refused");
    drop(guard);
    assert!(is_unsupported(&error) && !is_partial(&error), "{error:#}");
    assert!(error.to_string().contains("could not be read"), "{error:#}");
    assert_eq!(worktree_files(&pair.native), before);
    assert_eq!(read(&pair.native, "d/a.txt"), "a\n", "the tracked file is still there");
    assert_eq!(read(&pair.native, "d/secret/x.txt"), "mine\n");
}

/// A folder made unreadable for the length of one test.
pub(super) struct Unreadable {
    path: std::path::PathBuf,
    #[cfg(windows)]
    user: String,
}

impl Unreadable {
    #[cfg(windows)]
    pub(super) fn make(path: &Path) -> Option<Unreadable> {
        let user = std::env::var("USERNAME").ok()?;
        let status = std::process::Command::new("icacls")
            .arg(path)
            .arg("/deny")
            .arg(format!("{user}:(RX)"))
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .ok()?;
        let guard = Unreadable { path: path.to_path_buf(), user };
        (status.success() && std::fs::read_dir(path).is_err()).then_some(guard)
    }

    #[cfg(unix)]
    pub(super) fn make(path: &Path) -> Option<Unreadable> {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000)).ok()?;
        let guard = Unreadable { path: path.to_path_buf() };
        std::fs::read_dir(path).is_err().then_some(guard)
    }
}

impl Drop for Unreadable {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            let _ = std::process::Command::new("icacls")
                .arg(&self.path)
                .arg("/remove:d")
                .arg(&self.user)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(0o755));
        }
    }
}

#[test]
fn a_file_or_folder_renamed_only_in_capitals_switches_when_the_old_one_is_clean() {
    let sb = Sandbox::new("g2fix3_caps");
    let pair = Pair::new(&sb);
    if !disk_ignores_case(&pair.native) {
        evidence("g2fix3 writer capitals", "not run: this file system tells capitals apart");
        return;
    }
    pair.both(|d| {
        git_ok(d, &["config", "core.ignorecase", "true"]);
        write(d, "Docs/Guide.txt", "guide\n");
        write(d, "Docs/sub/Deep.txt", "deep\n");
        write(d, "README", "readme\n");
        commit_all(d, T0 + 500, "caps");
        git_ok(d, &["switch", "-q", "-c", "t"]);
        git_ok(d, &["rm", "-q", "-r", "Docs", "README"]);
        write(d, "docs/guide.txt", "guide\n");
        write(d, "docs/sub/deep.txt", "deep\n");
        write(d, "readme", "readme\n");
        commit_all(d, T0 + 560, "lower");
        git_ok(d, &["switch", "-q", "main"]);
    });
    let (git, ours) = switch_both("capitals, clean", &pair, "t");
    assert!(git && ours, "both switch");
    let names = worktree_files(&pair.native);
    assert!(names.contains("docs/guide.txt") && names.contains("readme"), "{names}");
    // the way back
    let (git, ours) = switch_both("capitals, clean, back", &pair, "main");
    assert!(git && ours, "both switch back");
    // an edit in the old file keeps it from going
    let sb2 = Sandbox::new("g2fix3_caps_edit");
    let pair2 = Pair::new(&sb2);
    pair2.both(|d| {
        git_ok(d, &["config", "core.ignorecase", "true"]);
        write(d, "README", "readme\n");
        commit_all(d, T0 + 500, "caps");
        git_ok(d, &["switch", "-q", "-c", "t"]);
        git_ok(d, &["rm", "-q", "README"]);
        write(d, "readme", "readme\n");
        commit_all(d, T0 + 560, "lower");
        git_ok(d, &["switch", "-q", "main"]);
        write(d, "README", "my edit\n");
    });
    let (git, ours) = switch_both("capitals, edited", &pair2, "t");
    assert!(!git && !ours);
    assert_eq!(read(&pair2.native, "README"), "my edit\n");
}



