//! Submodules without a Git program (T7b, first half): `initialize_submodules`, `check_out_recorded_submodules` and
//! `sync_submodule_url` for a submodule that is not in the working folder yet. Every test makes two copies of one
//! superproject, lets the installed Git change one and the engine the other, and compares what is on disk: the
//! configuration files byte for byte, HEAD, the references, the objects, the `.git` file and the checked out files.
//! A submodule's address here is a local path, so every repository (and the one Git runs for the oracle) is allowed
//! `protocol.file.allow=always` in its own configuration, as the person who clones from disk has to.

mod common;

use common::{Sandbox, run, run_with};

/// The engine is started without the system configuration of the installed Git (no Git for Windows folder to read it
/// from), so the oracle runs without it as well: a system `core.autocrlf` would change its files alone.
const NO_SYSTEM: [(&str, &str); 1] = [("GIT_CONFIG_NOSYSTEM", "1")];
use sgd_core::{Cancel, Git, RepositoryLocation};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn native() -> Git {
    common::git_executable();
    let empty = std::env::temp_dir().join(format!("simplegit-submodules-empty-{}", std::process::id()));
    std::fs::create_dir_all(&empty).unwrap();
    Git::native(vec![
        ("ProgramFiles".to_string(), empty.display().to_string()),
        ("LOCALAPPDATA".to_string(), empty.display().to_string()),
    ])
}

fn text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Git reads `protocol.file.allow` for a submodule's clone from the global configuration and `-c`, not from the
/// superproject's own (the clone runs outside it), and so does the engine. This test binary allows it globally, once,
/// before the first test reads the configuration (the refusal tests are another binary, where nothing is allowed).
fn allow_file(_directory: &Path) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let _ = common::git_executable();
        let home = PathBuf::from(std::env::var_os("HOME").expect("the test home"));
        let path = home.join(".gitconfig");
        let mut text = std::fs::read_to_string(&path).unwrap_or_default();
        text.push_str("[protocol \"file\"]\n\tallow = always\n");
        std::fs::write(&path, text).unwrap();
    });
}

/// `inner`, `lib` (which has `inner` as its submodule) and `super` (which has `lib` at `libs/lib`).
struct Fixture {
    sandbox: Sandbox,
    superproject: PathBuf,
}

fn fixture(name: &str) -> Fixture {
    let sandbox = Sandbox::new(name);
    allow_file(&sandbox.root);
    let inner = sandbox.init("inner");
    sandbox.write(&inner, "inner.txt", "inner\n");
    sandbox.commit(&inner, "inner one");
    let lib = sandbox.init("lib");
    sandbox.write(&lib, "lib.txt", "lib\nsecond line\n");
    sandbox.commit(&lib, "lib one");
    run(&lib, &["submodule", "add", "--quiet", &text(&inner), "deep/inner"]);
    sandbox.commit(&lib, "lib two");
    let superproject = sandbox.init("super");
    sandbox.write(&superproject, "readme.txt", "super\n");
    sandbox.commit(&superproject, "super one");
    run(&superproject, &["submodule", "add", "--quiet", &text(&lib), "libs/lib"]);
    sandbox.commit(&superproject, "super two");
    Fixture { sandbox, superproject }
}

impl Fixture {
    /// A clone of the superproject, with the submodules not yet checked out.
    fn copy(&self, name: &str) -> PathBuf {
        allow_file(&self.superproject);
        let path = self.sandbox.path(&[name]);
        run_with(
            &NO_SYSTEM,
            &self.sandbox.root,
            &["clone", "--quiet", "--no-hardlinks", &text(&self.superproject), &text(&path)],
        );
        path
    }
}

fn read(path: &Path) -> Option<Vec<u8>> {
    std::fs::read(path).ok()
}

/// What Git keeps for one repository folder that two correct runs must share: the configuration and HEAD as bytes, the
/// references, and the set of objects. Times, pack names, the index's stat data and the template files (`description`, `info/exclude`, hook samples: Git copies
/// its own, libgit2 writes its own) are not compared.
fn dump(git_dir: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    // The submodule's own configuration is compared by what it says (libgit2 writes the [core] keys of a new repository in
    // another order than Git); the superproject's, which the engine edits, is compared byte for byte in `assert_twins`.
    let listed = run(git_dir, &["config", "--file", "config", "--list"]);
    let mut entries: Vec<&str> = listed.lines().collect();
    entries.sort_unstable();
    out.insert("config entries".to_string(), entries.join("\n"));
    for name in ["HEAD", "commondir", "gitdir"] {
        out.insert(
            name.to_string(),
            read(&git_dir.join(name)).map(|b| format!("{:?}", String::from_utf8_lossy(&b))).unwrap_or_default(),
        );
    }
    out.insert("refs".to_string(), run(git_dir, &["for-each-ref", "--format=%(refname) %(objectname)"]));
    let objects = run(git_dir, &["cat-file", "--batch-all-objects", "--batch-check"]);
    let mut lines: Vec<&str> = objects.lines().collect();
    lines.sort_unstable();
    out.insert("objects".to_string(), lines.join("\n"));
    let log =
        read(&git_dir.join("logs").join("HEAD")).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    // "<old> <new> Name <mail> <time> <zone>\t<message>": the times are dropped
    let log: Vec<String> = log
        .lines()
        .map(|line| {
            let (head, message) = line.split_once('\t').unwrap_or((line, ""));
            let mut parts: Vec<&str> = head.split(' ').collect();
            parts.truncate(parts.len().saturating_sub(2));
            format!("{}\t{}", parts.join(" "), message)
        })
        .collect();
    out.insert("logs/HEAD".to_string(), log.join("\n"));
    out
}

fn files_of(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = path.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
            if entry.file_name() == ".git" && path.is_dir() {
                continue;
            }
            if path.is_dir() {
                walk(base, &path, out);
            } else {
                out.insert(name, std::fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

fn assert_same(left: &BTreeMap<String, String>, right: &BTreeMap<String, String>, what: &str) {
    for key in left.keys().chain(right.keys()) {
        assert_eq!(left.get(key), right.get(key), "{what}: {key}");
    }
}

fn location(git: &Git, path: &Path) -> RepositoryLocation {
    git.open(path).unwrap()
}

/// Everything the two copies must have in common after the same submodule command.
fn assert_twins(oracle: &Path, ours: &Path) {
    assert_eq!(
        std::fs::read(oracle.join(".git").join("config")).unwrap(),
        std::fs::read(ours.join(".git").join("config")).unwrap(),
        "the superproject's configuration"
    );
    assert_eq!(files_of(oracle), files_of(ours), "the working files");
    for relative in ["libs/lib", "libs/lib/deep/inner"] {
        let (a, b) = (oracle.join(relative), ours.join(relative));
        assert_eq!(std::fs::read(a.join(".git")).ok(), std::fs::read(b.join(".git")).ok(), "{relative}/.git");
        if !a.join(".git").exists() {
            continue;
        }
        let (a_dir, b_dir) = (
            PathBuf::from(run(&a, &["rev-parse", "--absolute-git-dir"]).trim()),
            PathBuf::from(run(&b, &["rev-parse", "--absolute-git-dir"]).trim()),
        );
        assert_same(&dump(&a_dir), &dump(&b_dir), relative);
        assert_eq!(run(&a, &["rev-parse", "HEAD"]), run(&b, &["rev-parse", "HEAD"]), "{relative} HEAD");
        assert_eq!(run(&a, &["ls-files", "--stage"]), run(&b, &["ls-files", "--stage"]), "{relative} index entries");
        assert_eq!(run(&a, &["status", "--porcelain"]), run(&b, &["status", "--porcelain"]), "{relative} status");
    }
}

#[test]
fn initialize_matches_git_for_a_submodule_with_a_submodule_of_its_own() {
    let fixture = fixture("sm_init");
    let (oracle, ours) = (fixture.copy("oracle"), fixture.copy("ours"));
    run_with(
        &NO_SYSTEM,
        &oracle,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "update",
            "--init",
            "--recursive",
            "--quiet",
            "--",
            "libs/lib",
        ],
    );
    let git = native();
    git.initialize_submodules(&location(&git, &ours), &["libs/lib".to_string()], None, &Cancel::new())
        .expect("the engine initializes the submodule");
    assert_twins(&oracle, &ours);
    assert!(ours.join("libs/lib/deep/inner/inner.txt").is_file(), "the nested submodule is checked out");
}
