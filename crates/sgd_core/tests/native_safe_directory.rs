//! Which repositories of another user an entry of `safe.directory` allows: Git 2.56.1 and the engine side by side
//! (third_party/libgit2-sys/README.md, patches 75 and 76). Where the engine is stricter than Git, the entry is in
//! `STRICTER`. (Another owner needs root, so both are told.)

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use support::*;

unsafe extern "C" {
    /// libgit2's own switch for its tests: who owns every folder it asks about (0: the truth, 16: another person).
    fn git_fs_path__set_owner(owner: std::ffi::c_int);
}

/// The owner and the person's configuration are one for the process: one test at a time.
struct Fixture {
    sb: Sandbox,
    root: String,
    before: String,
    _one: MutexGuard<'static, ()>,
}

const PLACES: [&str; 9] = [
    "real/work",
    "link/work",
    "real/work2",
    "real/wor",
    "real/sub/one",
    "real/bare.git",
    "real/inside.git/below",
    "linked",
    "HOME/own/r",
];

/// The home folder of this process: libgit2 asks the process for it, as it is with the app.
fn home() -> PathBuf {
    common::prepare();
    PathBuf::from(std::env::var_os("HOME").unwrap())
}

impl Fixture {
    fn new(name: &str) -> Fixture {
        static ONE: Mutex<()> = Mutex::new(());
        let one = ONE.lock().unwrap_or_else(|broken| broken.into_inner());
        let sb = Sandbox::new(name);
        let root = slashes(&sb.path("").canonicalize().unwrap());
        let before = std::fs::read_to_string(&environment().global).unwrap();
        let fixture = Fixture { sb, root, before, _one: one };
        for place in PLACES.iter().filter(|place| !["link/work", "linked"].contains(place)) {
            let folder = fixture.at(place);
            std::fs::create_dir_all(&folder).unwrap();
            git_ok(&folder, if place.ends_with(".git") { &["init", "-q", "--bare"] } else { &["init", "-q"] });
        }
        let work = fixture.at("real/work");
        // (see `the_persons_own_files_count`)
        git_ok(&work, &["config", "safe.directory", "*"]);
        git_dated_ok(&work, T0, &["commit", "-q", "--allow-empty", "-m", "one"]);
        git_ok(&work, &["worktree", "add", "-q", "../../linked"]);
        std::fs::create_dir(fixture.at("else")).unwrap();
        std::fs::write(fixture.at("file"), "").unwrap();
        fixture.link("real", "link");
        fixture.link("else", "real/away");
        #[cfg(unix)]
        for (to, link) in [("work", "real/w2"), ("missing", "dangling")] {
            std::os::unix::fs::symlink(to, fixture.at(link)).unwrap();
        }
        // SAFETY: a number that libgit2 reads; every test of this program holds a `Fixture`.
        unsafe { git_fs_path__set_owner(16) };
        fixture
    }

    fn link(&self, to: &str, link: &str) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(self.at(to), self.at(link)).unwrap();
        #[cfg(windows)]
        {
            let windows = |name: &str| self.at(name).display().to_string().replace('/', "\\");
            let mut command = std::process::Command::new("cmd");
            command.args(["/c", "mklink", "/J", &windows(link), &windows(to)]);
            assert!(command.output().unwrap().status.success());
        }
    }

    fn at(&self, place: &str) -> PathBuf {
        match place.strip_prefix("HOME/") {
            Some(inside) => home().join(inside),
            None => PathBuf::from(format!("{}/{place}", self.root)),
        }
    }

    /// The person's configuration with `lines`.
    fn configure(&self, lines: &str) {
        std::fs::write(&environment().global, format!("{}{lines}", self.before)).unwrap();
    }

    /// The configuration with one entry; `T` stands for the folder of the test.
    fn entry(&self, entry: &str) {
        let name = |path: &Path| path.file_name().unwrap().to_str().unwrap().to_string();
        let root = Path::new(&self.root);
        let from_home = format!("../../{}/{}", name(root.parent().unwrap()), name(root));
        let written = entry.replace("FROM_HOME", &from_home).replace("T/", &format!("{}/", self.root));
        self.configure(&format!("[safe]\n\tdirectory = \"{}\"\n", written.replace('\\', "\\\\")));
    }

    /// Whether Git and the engine open the repository at `place`.
    fn opens(&self, place: &str) -> (bool, bool) {
        let folder = self.at(place);
        let home = home().to_str().unwrap().to_string();
        let other = [("GIT_TEST_ASSUME_DIFFERENT_OWNER", "1"), ("HOME", &home), ("USERPROFILE", &home)];
        let other = other.map(|(key, value)| (key.to_string(), value.to_string()));
        let git = git_try_env(&folder, &other, &["rev-parse", "--git-dir"]).ok();
        (git, native().open(&folder).is_ok())
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        // SAFETY: as above.
        unsafe { git_fs_path__set_owner(0) };
        let _ = std::fs::write(&environment().global, &self.before);
        let _ = std::fs::remove_dir_all(home().join("own"));
        let _ = &self.sb;
    }
}

fn slashes(path: &Path) -> String {
    let text = path.display().to_string().replace('\\', "/");
    text.replace("//?/", "").trim_end_matches('/').to_string()
}

/// Git allows more with these: `.` (the folder Git was started in) and `:(optional)`, which are not a full path or below
/// `~/`, and a file in the middle of a path.
const STRICTER: &[&str] = &[".", ":(optional)T/real/work", "T/file/../real/work"];

/// With these both answer alike everywhere (but for one in other capitals on macOS).
const ALIKE: &[&str] = &[
    // other names of the same folder
    "T/link/work",
    "T/real/w2",
    "T/real/work/",
    "T/real/work//",
    "T/real//work",
    "T/real/./work",
    "T/real/work/.",
    "T/real/sub/../work",
    "T/link/*",
    "T/link/sub/*",
    "T/real//*",
    "T/real/sub/../*",
    "//*",
    "~/FROM_HOME/real/work",
    "~/FROM_HOME/real/*",
    "~/own/r",
    "~/own/*",
    "T/real/bare.git/",
    "%(prefix)/T/link/work",
    "%(prefix)/T/link/*",
    // its own name
    "T/real/work",
    "T/real/*",
    "T/*",
    "*",
    "/*",
    "T/real/bare.git",
    "T/linked",
    "T/real/sub/*",
    "T/real/inside.git/*",
    "%(prefix)/T/real/work",
    "%(prefix)/T/real/*",
    // what is below a folder
    "T/real/work/*",
    "T/link/work/*",
    "T/real/w2/*",
    "T/real/work/./*",
    "T/real/sub/one/*",
    "T/real/bare.git/*",
    "T/linked/*",
    "~/own/r/*",
    "%(prefix)/T/real/work/*",
    // a neighbour, the folder above, a beginning of the name, other capitals
    "T/real",
    "T/real/",
    "T/real/sub",
    "T/real/wor",
    "T/real/wor*",
    "T/real/w*",
    "T/real/*/",
    "T/real/**",
    "T/real/WORK",
    "T/real/work ",
    " T/real/work",
    "T/real/work/.git",
    "T/real/work/.git/*",
    "/",
    "~",
    "~/",
    "~/*x",
    "~nobody/x",
    "%(prefix)/*",
    // links that lead elsewhere or nowhere, and what is not there
    "T/real/away",
    "T/real/away/*",
    "T/dangling",
    "T/dangling/*",
    "T/nothing",
    "T/nothing/*",
    "T/nothing/../real/work",
    "T/real/work/nothing/..",
    "T/file",
    "T/file/*",
    // not whole
    "./*",
    "work",
    "real/work",
    "real/*",
    "../work",
    "",
];

#[test]
fn entries_count_as_with_git() {
    common::require_git_at_least(2, 56);
    let fixture = Fixture::new("safe_entries");
    fixture.configure("");
    for place in PLACES {
        assert_eq!(fixture.opens(place), (false, false), "the premise: {place}");
    }
    let (mut wrong, mut stricter) = (Vec::new(), BTreeSet::new());
    for entry in STRICTER.iter().chain(ALIKE) {
        fixture.entry(entry);
        let mut row = Vec::new();
        for place in PLACES {
            let (git, ours) = fixture.opens(place);
            // (macOS gives the folder's own letters for an entry in other capitals, where the disk does not tell them apart, and
            // Git keeps the entry's. It is the same folder.)
            let other_capitals = cfg!(target_os = "macos") && *entry == "T/real/WORK" && place.ends_with("/work");
            if ours && !git && !other_capitals {
                wrong.push(format!("{entry:?} allows {place}, and Git refuses it"));
            }
            if git && !ours {
                stricter.insert(*entry);
            }
            row.push(format!(
                "{place} {}",
                if git == ours { git.to_string() } else { format!("Git {git}, ours {ours}") }
            ));
        }
        println!("EVIDENCE|safe.directory|{entry}|{}", row.join("|"));
    }
    // (`T/dangling` and `T/real/w2` are links that only the tests on other systems make)
    if cfg!(target_os = "linux") {
        for entry in stricter.symmetric_difference(&STRICTER.iter().copied().collect()) {
            wrong.push(format!("{entry:?}: stricter than Git is {}", stricter.contains(entry)));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// An empty entry, and one without a value, take back all that stand before it.
#[test]
fn an_empty_entry_clears_the_list() {
    common::require_git_at_least(2, 56);
    let fixture = Fixture::new("safe_lists");
    let work = format!("directory = {}\n", fixture.at("real/work").display());
    for (lines, allowed) in [
        (vec![work.as_str()], true),
        (vec![&work, "directory =\n"], false),
        (vec![&work, "directory\n"], false),
        (vec!["directory = *\n", "directory =\n"], false),
        (vec!["directory = *\n", "directory\n"], false),
        (vec!["directory =\n", &work], true),
        (vec!["directory\n", &work], true),
        (vec!["directory\n"], false),
        (vec!["directory = /nothing/there\n", &work], true),
        (vec![&work, "directory = /nothing/there\n"], true),
    ] {
        fixture.configure(&format!("[safe]\n\t{}", lines.join("\t")));
        assert_eq!(fixture.opens("real/work"), (allowed, allowed), "{lines:?}");
    }
}

/// The entries are those of the person's own files.
#[test]
fn the_persons_own_files_count() {
    common::require_git_at_least(2, 56);
    let fixture = Fixture::new("safe_own_files");
    let work = fixture.at("real/work");
    let more = format!("[safe]\n\tdirectory = *\n\tdirectory = {}\n", work.display());
    for file in ["config", "config.worktree"] {
        let path = work.join(".git").join(file);
        let before = std::fs::read_to_string(&path).unwrap_or_default();
        std::fs::write(&path, format!("{before}[extensions]\n\tworktreeConfig = true\n{more}")).unwrap();
    }
    std::fs::write(work.join(".gitconfig"), &more).unwrap();
    fixture.configure("");
    for place in ["real/work", "link/work", "linked"] {
        assert_eq!(fixture.opens(place), (false, false), "{place}");
    }
}
