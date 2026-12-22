//! S7S3 F1 and F2: the proof's one open (the look, the stat check and the replace check) and the writer's delete on the
//! handle it looked with, at 1 and 8 writers, next to Git 2.56.1's own switch in its copy: read-only files replaced and
//! removed, a hard link, a junction (a link elsewhere) where a tracked file was, and a file another program holds open
//! without delete sharing (refused by name and nothing changed; Git has no such check and fails that file halfway).

use super::g2fix3_writer::{commit_all, switch_both};
use super::support::*;
#[cfg(windows)]
use sgd_core::Cancel;
#[cfg(windows)]
use sgd_core::native_write::switch_branch;
use sgd_core::native_write::worktree_writer::set_workers;
use std::path::{Path, PathBuf};

const FILES: usize = 240;
const GONE: usize = 60;
const READ_ONLY: usize = 20;

fn changed(n: usize) -> String {
    format!("sub{}/f{n}.txt", n % 6)
}

fn gone(n: usize) -> String {
    format!("old{}/gone{n}.txt", n % 3)
}

/// `main` with FILES files in six folders and GONE more in three; `next` changes every one of the first and removes
/// every one of the others. HEAD on `main`.
fn fixture(pair: &Pair) {
    pair.both(|d| {
        for n in 0..FILES {
            write(d, &changed(n), &format!("one {n}\n"));
        }
        for n in 0..GONE {
            write(d, &gone(n), &format!("gone {n}\n"));
        }
        commit_all(d, T0 + 300, "files");
        git_ok(d, &["switch", "-q", "-c", "next"]);
        for n in 0..FILES {
            write(d, &changed(n), &format!("two {n}\n"));
        }
        for n in 0..GONE {
            std::fs::remove_file(d.join(gone(n))).unwrap();
        }
        commit_all(d, T0 + 400, "next");
        git_ok(d, &["switch", "-q", "main"]);
    });
}

fn set_read_only(path: &Path, on: bool) {
    let mut permissions = std::fs::symlink_metadata(path).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(on);
    std::fs::set_permissions(path, permissions).unwrap();
}

/// The read-only files of a copy: the first READ_ONLY changed files and the first READ_ONLY/2 removed ones.
fn read_only_paths(d: &Path) -> Vec<PathBuf> {
    (0..READ_ONLY).map(|n| d.join(changed(n))).chain((0..READ_ONLY / 2).map(|n| d.join(gone(n)))).collect()
}

/// Which of the read-only paths are there and read-only, as `path:there:read-only` lines.
fn read_only_state(d: &Path) -> Vec<String> {
    read_only_paths(d)
        .iter()
        .map(|path| {
            let meta = std::fs::symlink_metadata(path);
            let name = path.strip_prefix(d).unwrap().to_string_lossy().replace('\\', "/");
            format!("{name}:{}:{}", meta.is_ok(), meta.is_ok_and(|meta| meta.permissions().readonly()))
        })
        .collect()
}

#[test]
fn read_only_files_are_replaced_and_removed_as_git_does_with_one_writer_and_with_eight() {
    for (turn, writers) in [1usize, 8].into_iter().enumerate() {
        let sb = Sandbox::new(&format!("f1f2_readonly_{turn}"));
        let pair = Pair::new(&sb);
        fixture(&pair);
        pair.both(|d| {
            for path in read_only_paths(d) {
                set_read_only(&path, true);
            }
        });
        set_workers(Some(writers));
        let (git, ours) = switch_both(&format!("F2 read-only files, {writers} writers"), &pair, "next");
        set_workers(None);
        assert!(git && ours, "{writers} writers: git {git}, ours {ours}");
        assert_eq!(read_only_state(&pair.native), read_only_state(&pair.git), "{writers} writers: as Git leaves them");
        assert_eq!(read(&pair.native, &changed(0)), "two 0\n");
    }
}

#[test]
fn a_hard_link_keeps_the_old_content_with_one_writer_and_with_eight() {
    for (turn, writers) in [1usize, 8].into_iter().enumerate() {
        let sb = Sandbox::new(&format!("f1f2_hardlink_{turn}"));
        let pair = Pair::new(&sb);
        fixture(&pair);
        pair.both(|d| std::fs::hard_link(d.join(changed(7)), d.join("alias.txt")).unwrap());
        set_workers(Some(writers));
        let (git, ours) = switch_both(&format!("F2 hard link, {writers} writers"), &pair, "next");
        set_workers(None);
        assert!(git && ours, "{writers} writers: git {git}, ours {ours}");
        assert_eq!(read(&pair.native, &changed(7)), "two 7\n");
        assert_eq!(read(&pair.native, "alias.txt"), "one 7\n", "{writers} writers: the other name keeps what it had");
    }
}

/// A folder link (a junction on Windows) put where a tracked file was: the look's open sees the link itself, never what
/// it points to, and the switch ends as Git's does (both refuse it as a local change); nothing outside is touched.
#[test]
fn a_link_where_a_tracked_file_was_is_seen_as_the_link_with_one_writer_and_with_eight() {
    for (turn, writers) in [1usize, 8].into_iter().enumerate() {
        let sb = Sandbox::new(&format!("f1f2_junction_{turn}"));
        let pair = Pair::new(&sb);
        fixture(&pair);
        let mut outside_folders = Vec::new();
        for (side, d) in [("git", &pair.git), ("native", &pair.native)] {
            let outside = sb.path(&format!("outside-{side}"));
            std::fs::create_dir_all(&outside).unwrap();
            std::fs::write(outside.join("keep.txt"), "outside\n").unwrap();
            let link = d.join(changed(11));
            std::fs::remove_file(&link).unwrap();
            if !link_folder(&link, &outside) {
                evidence("f1f2 junction", "not run: cannot make a folder link here");
                return;
            }
            outside_folders.push(outside);
        }
        set_workers(Some(writers));
        let (git, ours) = switch_both(&format!("F1 folder link where a file was, {writers} writers"), &pair, "next");
        set_workers(None);
        evidence("f1f2 junction", format!("{writers} writers: git {git}, ours {ours}"));
        for outside in &outside_folders {
            assert_eq!(std::fs::read_to_string(outside.join("keep.txt")).unwrap(), "outside\n", "nothing outside");
        }
    }
}

/// F1: a file held open without delete sharing is found by the look's own open: refused by name before anything is
/// written, read-only bits included, at 1 and 8 writers; once let go, the switch ends as Git's.
#[cfg(windows)]
#[test]
fn a_file_held_open_is_refused_by_name_and_nothing_changes_with_one_writer_and_with_eight() {
    use std::os::windows::fs::OpenOptionsExt;
    for (turn, writers) in [1usize, 8].into_iter().enumerate() {
        let sb = Sandbox::new(&format!("f1f2_held_{turn}"));
        let pair = Pair::new(&sb);
        fixture(&pair);
        pair.both(|d| {
            for path in read_only_paths(d) {
                set_read_only(&path, true);
            }
        });
        let before = snapshot(&pair.native);
        let bits = read_only_state(&pair.native);
        let held = changed(FILES - 5);
        let handle = std::fs::OpenOptions::new().read(true).share_mode(1).open(pair.native.join(&held)).unwrap();
        set_workers(Some(writers));
        let refused = switch_branch(&native(), &pair.location(), "next", &Cancel::new());
        set_workers(None);
        let error = refused.expect_err("a held file stops the switch");
        assert!(format!("{error:#}").contains(&held), "{writers} writers, named: {error:#}");
        assert_eq!(snapshot(&pair.native), before, "{writers} writers: nothing changed");
        assert_eq!(read_only_state(&pair.native), bits, "{writers} writers: the read-only bits as they were");
        drop(handle);
        set_workers(Some(writers));
        let (git, ours) = switch_both(&format!("F1 held then let go, {writers} writers"), &pair, "next");
        set_workers(None);
        assert!(git && ours, "{writers} writers: git {git}, ours {ours}");
    }
}

fn link_folder(link: &Path, target: &Path) -> bool {
    #[cfg(windows)]
    {
        // `cmd` reads a `/` in a path as the start of a switch
        let backslashed = |path: &Path| path.to_string_lossy().replace('/', "\\");
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(backslashed(link))
            .arg(backslashed(target))
            .stdout(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
}
