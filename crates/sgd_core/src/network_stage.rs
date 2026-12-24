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
    sweep_with(root, first_look())
}

/// `.sgd-<lower-case hex>`: the exact name of a staging folder (and, with the suffix, of its marker).
fn is_stage_name(name: &str) -> bool {
    name.strip_prefix(PREFIX).is_some_and(|id| {
        !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

/// `sweep` for a first look at `first_look` (the tests choose it).
fn sweep_with(root: &Path, first_look: SystemTime) -> Vec<String> {
    let Ok(entries) = fs::read_dir(root) else { return Vec::new() };
    let mut unsure: Vec<String> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !is_stage_name(&name) {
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
            if is_stage_name(stem) && !root.join(stem).exists() {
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
        "{} in {} {} named like the temporary folder of a clone but {} no marker of this app, so {} left alone.",
        unsure.join(", "),
        root.display(),
        if unsure.len() == 1 { "is" } else { "are" },
        if unsure.len() == 1 { "has" } else { "have" },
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

/// Set in the process that `in_own_process` starts.
#[cfg(test)]
pub(crate) const IN_OWN_PROCESS: &str = "SGD_TEST_IN_OWN_PROCESS";

/// Runs `body` of the test `test` (its path below the crate: `module::tests::name`) in a process of its own with the
/// private test environment. A clone makes the built-in engine claim libgit2's process-wide search paths from the
/// environment, and no other test of the library may find them taken by another configuration (the parity tests of the
/// command route align them to the installed Git): so a test that clones does it in a child process.
#[cfg(test)]
pub(crate) fn in_own_process(test: &str, body: impl FnOnce()) {
    if std::env::var_os(IN_OWN_PROCESS).is_some() {
        crate::index_tests::common::git_executable();
        body();
        return;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture", "--test-threads=1"])
        .env(IN_OWN_PROCESS, "1")
        .output()
        .unwrap();
    let said = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(output.status.success() && said.contains("running 1 test"), "{test} in its own process:\n{said}");
    // (the first line stands behind the name of the test)
    said.lines().filter_map(|line| line.split_once("EVIDENCE|")).for_each(|(_, line)| println!("EVIDENCE|{line}"));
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

    #[test]
    fn a_marked_dead_folder_is_removed_and_nothing_else_is() {
        let root = root("dead");
        let ours = leftover(&root, "abc123", true);
        let unmarked = leftover(&root, "def456", false);
        let other_name = root.join(".sgd-not-ours");
        fs::create_dir_all(&other_name).unwrap();
        let theirs = root.join("project");
        fs::create_dir_all(&theirs).unwrap();
        let notice = sweep_later(&root);
        assert!(!ours.exists() && !marker_of(&ours).exists());
        assert!(unmarked.exists(), "a folder without a marker is left");
        assert_eq!(notice.len(), 1, "{notice:?}");
        assert!(notice[0].starts_with(".sgd-def456 in "), "{notice:?}");
        assert!(!notice[0].contains("earlier clone"), "the notice claims what it cannot know: {notice:?}");
        assert!(notice[0].contains("named like") && notice[0].contains("left alone"), "{notice:?}");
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

    /// What a sweep must not do: touch anything outside the folder it removes. A hard link inside a dead folder to a
    /// read-only file elsewhere: the link goes, the file keeps its content and its read-only attribute.
    #[test]
    #[allow(clippy::permissions_set_readonly_false)]
    fn a_hard_link_in_a_dead_folder_does_not_change_the_file_it_leads_to() {
        let root = root("hardlink");
        let outside = root.join("outside.bin");
        fs::write(&outside, "precious").unwrap();
        let ours = leftover(&root, "abc123", true);
        // read-only first: the link then carries the attribute in its own directory entry, which is what a listing shows
        let mut permissions = fs::metadata(&outside).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&outside, permissions).unwrap();
        if fs::hard_link(&outside, ours.join(".git").join("objects").join("linked")).is_err() {
            println!("SKIPPED: no hard links here");
            let mut permissions = fs::metadata(&outside).unwrap().permissions();
            permissions.set_readonly(false);
            fs::set_permissions(&outside, permissions).unwrap();
            fs::remove_dir_all(&root).unwrap();
            return;
        }
        sweep_later(&root);
        assert!(!ours.exists(), "the dead folder was not removed");
        assert_eq!(fs::read_to_string(&outside).unwrap(), "precious");
        assert!(
            fs::metadata(&outside).unwrap().permissions().readonly(),
            "the sweep cleared a file outside its folder"
        );
        let mut permissions = fs::metadata(&outside).unwrap().permissions();
        permissions.set_readonly(false);
        fs::set_permissions(&outside, permissions).unwrap();
        fs::remove_dir_all(&root).unwrap();
    }

    /// A marker with the magic line and no folder is removed only when the whole name is a staging name.
    #[test]
    fn a_lone_marker_is_removed_only_when_the_name_is_a_staging_name() {
        let root = root("lone-marker");
        let (ours, theirs) =
            (root.join(format!("{PREFIX}abc123{OWNER_SUFFIX}")), root.join(format!("{PREFIX}notours{OWNER_SUFFIX}")));
        for marker in [&ours, &theirs] {
            fs::write(marker, format!("{MAGIC}1\n")).unwrap();
        }
        sweep_later(&root);
        assert!(!ours.exists(), "a marker of a staging name was kept");
        assert!(theirs.exists(), "a file that is not a staging marker was removed");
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
        in_own_process(
            "network_stage::tests::the_next_clone_into_the_same_parent_removes_the_folder_a_killed_one_left",
            body_the_next_clone_into_the_same_parent_removes_the_folder_a_killed_one_left,
        );
    }

    fn body_the_next_clone_into_the_same_parent_removes_the_folder_a_killed_one_left() {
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
        // as every other library test: libgit2's search paths are process-wide, and the first test to use them decides, so
        // the private test environment (HOME and the others of `tests/common`) is set up before the engine reads them
        crate::index_tests::common::git_executable();
        let git = crate::Git::native(Vec::new());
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

    /// The notice of the sweep (a folder that looks like ours and is not certain) reaches the person with the clone: the
    /// clone's own notes were once set over it.
    #[test]
    fn a_clone_keeps_the_notice_of_the_sweep() {
        in_own_process(
            "network_stage::tests::a_clone_keeps_the_notice_of_the_sweep",
            body_a_clone_keeps_the_notice_of_the_sweep,
        );
    }

    fn body_a_clone_keeps_the_notice_of_the_sweep() {
        let parent = root("notice");
        let unmarked = leftover(&parent, "abc123", false);
        let source = parent.join("source");
        let repo = git2::Repository::init(&source).unwrap();
        fs::write(source.join("a.txt"), "a\n").unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(Path::new("a.txt")).unwrap();
        index.write().unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let signature = git2::Signature::now("Ann", "ann@example.com").unwrap();
        repo.commit(Some("HEAD"), &signature, &signature, "one", &tree, &[]).unwrap();
        crate::index_tests::common::git_executable();
        let git = crate::Git::native(Vec::new());
        let target = parent.join("clone");
        let (_, notes) = git
            .clone_repository_noticing(&source.to_string_lossy(), &target, None, &crate::Cancel::new(), None)
            .unwrap();
        assert!(
            notes.iter().any(|note| note.starts_with(".sgd-abc123 in ") && note.contains("left alone")),
            "the notice of the sweep is lost: {notes:?}"
        );
        assert!(unmarked.exists(), "the folder is left where it is");
        assert!(target.join("a.txt").exists());
        fs::remove_dir_all(&parent).unwrap();
    }
}
