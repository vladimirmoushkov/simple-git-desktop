//! The private folder a clone transfers into (`.sgd-<id>` beside the destination, or inside an empty destination) and the
//! marker that lets the next clone remove one that a crash or a kill left behind.
//!
//! A clone that ends by itself removes its folder, also when it fails or is cancelled. One whose process was killed
//! (or lost power) cannot. The folder is removed later only when it is certain to be ours and to be dead:
//!
//! * the name is exactly `.sgd-` and the hexadecimal digits `unique_name` makes, and it is a real folder (not a link);
//! * a marker file `.sgd-<id>.owner` beside it holds our magic line, so another program's folder of that name is not one;
//! * the marker is not locked: the clone that made it holds an exclusive lock on it for as long as it runs, so a clone of
//!   another running copy of the app (or of this one) keeps its folder, and the lock of a process that ended is gone;
//! * the marker is older than this process's first clone: nothing this run made is removed from here.
//!
//! The sweep runs at the start of the next clone into the same parent, in the folder where its own staging folder goes,
//! and nowhere else. A `.sgd-<id>` folder without a valid marker (left by a version that wrote none) is not removed; the
//! clone's notice names it.
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::SystemTime;

const PREFIX: &str = ".sgd-";
const OWNER_SUFFIX: &str = ".owner";
const MAGIC: &str = "simple-git-desktop clone staging folder v1\n";

/// When this process first looked at staging folders: a marker made after it is this run's.
static FIRST_LOOK: LazyLock<SystemTime> = LazyLock::new(SystemTime::now);

/// Tests only: the time that stands for this process's first look (the process of a test run has made staging folders
/// before the one that tests the sweep).
#[cfg(test)]
static FIRST_LOOK_FOR_TESTS: std::sync::Mutex<Option<SystemTime>> = std::sync::Mutex::new(None);

fn first_look() -> SystemTime {
    #[cfg(test)]
    if let Some(time) = *FIRST_LOOK_FOR_TESTS.lock().unwrap() {
        return time;
    }
    *FIRST_LOOK
}

/// The marker file of the staging folder `stage`.
pub(crate) fn marker_of(stage: &Path) -> PathBuf {
    let mut name = stage.file_name().unwrap_or_default().to_os_string();
    name.push(OWNER_SUFFIX);
    stage.with_file_name(name)
}

/// The staging folder being used: its marker is locked until this is dropped.
pub(crate) struct Stage {
    folder: PathBuf,
    marker: PathBuf,
    lock: Option<File>,
}

impl Stage {
    /// Creates the marker (locked) and then the folder `root/.sgd-<id>`. Fails if either exists.
    pub(crate) fn create(root: &Path) -> std::io::Result<Stage> {
        LazyLock::force(&FIRST_LOOK);
        let folder = root.join(format!("{PREFIX}{}", crate::revisions::unique_name()));
        let marker = marker_of(&folder);
        let mut file = OpenOptions::new().write(true).read(true).create_new(true).open(&marker)?;
        let made = (|| {
            file.write_all(format!("{MAGIC}{}\n", std::process::id()).as_bytes())?;
            file.lock()?;
            fs::create_dir(&folder)
        })();
        if let Err(error) = made {
            drop(file);
            let _ = fs::remove_file(&marker);
            return Err(error);
        }
        Ok(Stage { folder, marker, lock: Some(file) })
    }

    pub(crate) fn folder(&self) -> &Path {
        &self.folder
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        // The lock goes with the handle. The marker goes only with its folder: a folder that could not be removed keeps
        // it, so that a later clone may try again.
        drop(self.lock.take());
        if !self.folder.exists() {
            let _ = fs::remove_file(&self.marker);
        }
    }
}

/// Removes the staging folders in `root` that a killed clone left (see the module's rules). Returns the lines of a notice
/// for those that look like ours but are not certain (no valid marker): they are left where they are.
pub(crate) fn sweep(root: &Path) -> Vec<String> {
    let first_look = first_look();
    let Ok(entries) = fs::read_dir(root) else { return Vec::new() };
    let mut unsure: Vec<String> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(id) = name.strip_prefix(PREFIX) else { continue };
        if id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)) {
            continue;
        }
        let folder = entry.path();
        // a real folder only: never through a link
        let Ok(metadata) = folder.symlink_metadata() else { continue };
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            continue;
        }
        match certain_leftover(&folder, first_look) {
            Certainty::Dead => {
                crate::network::remove_clone(&folder);
                if !folder.exists() {
                    let _ = fs::remove_file(marker_of(&folder));
                }
            }
            Certainty::Alive => {}
            Certainty::Unsure => unsure.push(name),
        }
    }
    // a marker whose folder is gone (killed between the two creations): ours if it holds the magic and is not locked
    if let Ok(entries) = fs::read_dir(root) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(stem) = name.strip_suffix(OWNER_SUFFIX) else { continue };
            if stem.starts_with(PREFIX) && !root.join(stem).exists() {
                let marker = entry.path();
                if matches!(marker_state(&marker, first_look), Some(MarkerState::Dead)) {
                    let _ = fs::remove_file(&marker);
                }
            }
        }
    }
    if unsure.is_empty() {
        return Vec::new();
    }
    unsure.sort();
    vec![format!(
        "{} in {} {} left by an earlier clone that was interrupted, by a version of the app that did not mark them, \
         so {} not removed. They can be deleted.",
        unsure.join(", "),
        root.display(),
        if unsure.len() == 1 { "was" } else { "were" },
        if unsure.len() == 1 { "it was" } else { "they were" },
    )]
}

enum Certainty {
    /// Ours, and nothing runs in it: removable.
    Dead,
    /// Marked, but locked or made by this run: someone is using it.
    Alive,
    /// Looks like ours (the name) but is not marked: left alone.
    Unsure,
}

enum MarkerState {
    Dead,
    Alive,
}

fn certain_leftover(folder: &Path, first_look: SystemTime) -> Certainty {
    match marker_state(&marker_of(folder), first_look) {
        Some(MarkerState::Dead) => Certainty::Dead,
        Some(MarkerState::Alive) => Certainty::Alive,
        None => Certainty::Unsure,
    }
}

/// `None`: no marker, or one that is not ours.
fn marker_state(marker: &Path, first_look: SystemTime) -> Option<MarkerState> {
    let metadata = marker.symlink_metadata().ok()?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return None;
    }
    let mut file = OpenOptions::new().read(true).write(true).open(marker).ok()?;
    let mut text = String::new();
    // a locked file may refuse the read too (Windows): then somebody holds it
    if file.read_to_string(&mut text).is_err() {
        return Some(MarkerState::Alive);
    }
    if !text.starts_with(MAGIC) {
        return None;
    }
    match file.try_lock() {
        Ok(()) => {}
        Err(_) => return Some(MarkerState::Alive),
    }
    // made before this process looked at staging folders
    match metadata.modified() {
        Ok(modified) if modified < first_look => Some(MarkerState::Dead),
        _ => Some(MarkerState::Alive),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("simplegit-stage-{name}-{}", crate::revisions::unique_name()));
        fs::create_dir_all(&root).unwrap();
        root
    }

    /// Writes a marker and a folder as a killed clone leaves them (no lock held), made before this process looked.
    fn leftover(root: &Path, id: &str, marked: bool) -> PathBuf {
        let folder = root.join(format!("{PREFIX}{id}"));
        fs::create_dir_all(folder.join(".git").join("objects")).unwrap();
        fs::write(folder.join(".git").join("objects").join("x"), "x").unwrap();
        if marked {
            fs::write(marker_of(&folder), format!("{MAGIC}1\n")).unwrap();
        }
        folder
    }

    /// Sweeps as if this process had looked at staging folders after the leftovers were made.
    fn sweep_later(root: &Path) -> Vec<String> {
        std::thread::sleep(std::time::Duration::from_millis(30));
        sweep_with(root, SystemTime::now())
    }

    fn sweep_with(root: &Path, first_look: SystemTime) -> Vec<String> {
        // the same walk as `sweep` with another first-look time
        let entries: Vec<_> = fs::read_dir(root).unwrap().flatten().collect();
        let mut unsure = Vec::new();
        for entry in entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(id) = name.strip_prefix(PREFIX) else { continue };
            if name.ends_with(OWNER_SUFFIX) || id.is_empty() || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
                continue;
            }
            let folder = entry.path();
            match certain_leftover(&folder, first_look) {
                Certainty::Dead => {
                    crate::network::remove_clone(&folder);
                    let _ = fs::remove_file(marker_of(&folder));
                }
                Certainty::Alive => {}
                Certainty::Unsure => unsure.push(name),
            }
        }
        unsure
    }

    #[test]
    fn a_marked_dead_folder_is_removed_and_nothing_else_is() {
        let root = root("dead");
        let ours = leftover(&root, "abc123", true);
        let unmarked = leftover(&root, "def456", false);
        let other_name = root.join(".sgd-not-ours");
        fs::create_dir_all(&other_name).unwrap();
        let theirs = root.join("project");
        fs::create_dir_all(&theirs).unwrap();
        let unsure = sweep_later(&root);
        assert!(!ours.exists() && !marker_of(&ours).exists());
        assert!(unmarked.exists(), "a folder without a marker is left");
        assert_eq!(unsure, [".sgd-def456"]);
        assert!(other_name.exists() && theirs.exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_folder_whose_marker_is_locked_or_newer_than_this_run_is_kept() {
        let root = root("alive");
        let live = Stage::create(&root).unwrap();
        fs::write(live.folder().join("x"), "x").unwrap();
        let later = leftover(&root, "abc123", true);
        // the live stage: its marker is locked
        sweep_later(&root);
        assert!(live.folder().exists(), "a folder whose clone still runs was removed");
        assert!(!later.exists(), "the dead one beside it is removed");
        // this run's own, made after its first look: kept even when nobody holds the lock
        let mine = leftover(&root, "fed987", true);
        sweep_with(&root, SystemTime::now() - std::time::Duration::from_secs(3600));
        assert!(mine.exists(), "a marker newer than the first look was removed");
        drop(live);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_link_where_a_staging_folder_would_be_is_not_followed() {
        let root = root("link");
        let outside = root.join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("precious"), "x").unwrap();
        let link = root.join(".sgd-abc123");
        #[cfg(windows)]
        let linked = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link.to_string_lossy().replace('/', "\\"))
            .arg(outside.to_string_lossy().replace('/', "\\"))
            .output()
            .is_ok_and(|output| output.status.success());
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&outside, &link).is_ok();
        assert!(linked, "the system makes no link here");
        fs::write(marker_of(&link), format!("{MAGIC}1\n")).unwrap();
        sweep_later(&root);
        assert!(outside.join("precious").exists(), "the sweep went through a link");
        let _ = fs::remove_dir(&link).or_else(|_| fs::remove_file(&link));
        fs::remove_dir_all(&root).unwrap();
    }

    /// The child of the test below: makes a staging folder as a clone does, puts a file in it and ends without running any
    /// destructor, as a killed process does.
    #[test]
    fn a_clone_that_is_killed_here_leaves_its_folder() {
        let Some(root) = std::env::var_os("SGD_STAGE_KILLED_CHILD") else { return };
        let stage = Stage::create(Path::new(&root)).unwrap();
        fs::create_dir_all(stage.folder().join(".git")).unwrap();
        fs::write(stage.folder().join(".git").join("HEAD"), "ref: refs/heads/main\n").unwrap();
        std::process::exit(0);
    }

    /// The whole thing: a process that ends in the middle of a clone leaves its folder, and the next clone into the same
    /// parent removes it (and only it), then clones.
    #[test]
    fn the_next_clone_into_the_same_parent_removes_the_folder_a_killed_one_left() {
        let parent = root("killed");
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "network_stage::tests::a_clone_that_is_killed_here_leaves_its_folder", "--nocapture"])
            .env("SGD_STAGE_KILLED_CHILD", &parent)
            .output()
            .unwrap();
        assert!(output.status.success());
        let left: Vec<String> = fs::read_dir(&parent)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(left.len(), 2, "{left:?}");
        // this process (which has made staging folders in other tests) looks now, after the child made its own
        *FIRST_LOOK_FOR_TESTS.lock().unwrap() = Some(SystemTime::now() + std::time::Duration::from_millis(50));
        // another folder in the parent is the person's
        let mine = parent.join("my-notes");
        fs::create_dir_all(&mine).unwrap();
        // a source repository and a clone of it into the same parent
        let source = parent.join("source");
        let repo = git2::Repository::init(&source).unwrap();
        fs::write(source.join("a.txt"), "a\n").unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(Path::new("a.txt")).unwrap();
        index.write().unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let signature = git2::Signature::now("Ann", "ann@example.com").unwrap();
        repo.commit(Some("HEAD"), &signature, &signature, "one", &tree, &[]).unwrap();
        let empty = std::env::temp_dir().join(format!("simplegit-stage-empty-{}", std::process::id()));
        fs::create_dir_all(&empty).unwrap();
        let git = crate::Git::native(vec![
            ("ProgramFiles".to_string(), empty.display().to_string()),
            ("LOCALAPPDATA".to_string(), empty.display().to_string()),
        ]);
        let target = parent.join("clone");
        git.clone_repository(&source.to_string_lossy(), &target, &crate::Cancel::new(), None).unwrap();
        *FIRST_LOOK_FOR_TESTS.lock().unwrap() = None;
        assert!(target.join("a.txt").exists());
        let names: Vec<String> = fs::read_dir(&parent)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(names.iter().all(|name| !name.starts_with(PREFIX)), "a staging folder is left: {names:?}");
        assert!(mine.exists(), "the person's folder is gone");
        fs::remove_dir_all(&parent).unwrap();
    }
}
