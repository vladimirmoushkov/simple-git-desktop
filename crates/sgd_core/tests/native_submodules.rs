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
    // the switch that refuses these writes in the app (T7b is not reviewed): the tests of the engine run them
    sgd_core::allow_unreviewed_submodule_writes(true);
    let empty = std::env::temp_dir().join(format!("simplegit-submodules-empty-{}", std::process::id()));
    std::fs::create_dir_all(&empty).unwrap();
    common::native(vec![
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

// ---- sync: the same bytes as Git ------------------------------------------------------------------------------------

/// Replaces the address in the working `.gitmodules` of `copy` (the file `sync` reads).
fn point_gitmodules_at(copy: &Path, address: &str) {
    let file = copy.join(".gitmodules");
    let text = std::fs::read_to_string(&file).unwrap();
    let rewritten: Vec<String> = text
        .lines()
        .map(
            |line| {
                if line.trim_start().starts_with("url = ") { format!("\turl = {address}") } else { line.to_string() }
            },
        )
        .collect();
    std::fs::write(&file, rewritten.join("\n") + "\n").unwrap();
}

#[test]
fn sync_matches_git_after_the_address_in_gitmodules_changed() {
    let fixture = fixture("sm_sync");
    let (oracle, ours) = (fixture.copy("oracle"), fixture.copy("ours"));
    let initialized = |copy: &Path| {
        run_with(
            &NO_SYSTEM,
            copy,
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
    };
    initialized(&oracle);
    initialized(&ours);
    let moved = text(&fixture.sandbox.path(&["lib-moved"]));
    for copy in [&oracle, &ours] {
        point_gitmodules_at(copy, &moved);
    }
    run_with(&NO_SYSTEM, &oracle, &["submodule", "sync", "--recursive", "--quiet", "--", "libs/lib"]);
    let git = native();
    git.sync_submodule_url(&location(&git, &ours), "libs/lib").expect("the engine syncs");
    assert_eq!(git.processes_started(), 0, "the engine started a Git program");
    assert_twins(&oracle, &ours);
    let configured = run(&ours, &["config", "--local", "submodule.libs/lib.url"]);
    assert_eq!(configured.trim(), moved);
    let nested = run(&ours.join("libs/lib"), &["config", "--local", "remote.origin.url"]);
    assert_eq!(nested.trim(), moved);
}

// ---- what a stranger's .gitmodules cannot make the engine do ---------------------------------------------------------

/// Writes `.gitmodules` of `copy` as `section` (one `[submodule ...]` block for `libs/lib`).
fn write_gitmodules(copy: &Path, name: &str, url: &str, update: Option<&str>) {
    let mut text = format!("[submodule \"{name}\"]\n\tpath = libs/lib\n\turl = {url}\n");
    if let Some(update) = update {
        text.push_str(&format!("\tupdate = {update}\n"));
    }
    std::fs::write(copy.join(".gitmodules"), text).unwrap();
}

/// A `.gitmodules` the engine must refuse. With `git_refuses` Git refuses it too, and what each leaves behind has to be the
/// same (Git registers the submodule before its clone is refused: that stays, as in Git): the configuration byte for byte,
/// no repository below `.git/modules`, no file in the folder. Without it (Git would run the command of `update`) the
/// engine refuses before it writes anything. No Git program is started by the engine either way.
fn refused(name: &str, module_name: &str, url: &str, update: Option<&str>, git_refuses: bool) {
    let fixture = fixture(name);
    let (oracle, ours) = (fixture.copy("oracle"), fixture.copy("ours"));
    write_gitmodules(&ours, module_name, url, update);
    let before = std::fs::read(ours.join(".git").join("config")).unwrap();
    if git_refuses {
        write_gitmodules(&oracle, module_name, url, update);
        let status = std::process::Command::new(common::git_executable())
            .current_dir(&oracle)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(["-c", "protocol.file.allow=always", "submodule", "update", "--init", "--quiet", "--", "libs/lib"])
            .output()
            .unwrap()
            .status;
        assert!(!status.success(), "{name}: Git did not refuse");
    }
    let git = native();
    let outcome = git.initialize_submodules(&location(&git, &ours), &["libs/lib".to_string()], None, &Cancel::new());
    let error = outcome.expect_err(&format!("{name}: the engine went on"));
    assert_eq!(git.processes_started(), 0, "{name}: a Git program was started");
    let after = std::fs::read(ours.join(".git").join("config")).unwrap();
    if git_refuses {
        assert_eq!(
            String::from_utf8_lossy(&std::fs::read(oracle.join(".git").join("config")).unwrap()),
            String::from_utf8_lossy(&after),
            "{name}: the configuration differs from Git's: {error:#}"
        );
    } else {
        assert_eq!(before, after, "{name}: the configuration changed: {error:#}");
    }
    assert!(!ours.join(".git").join("modules").exists(), "{name}: a repository was made: {error:#}");
    let folder = ours.join("libs").join("lib");
    assert!(
        std::fs::read_dir(&folder).map(|mut entries| entries.next().is_none()).unwrap_or(true),
        "{name}: files were written: {error:#}"
    );
}

#[test]
fn a_submodule_name_with_dot_dot_is_refused_before_anything_is_written() {
    refused("sm_ref_name", "../evil", "../lib", None, true);
}

#[test]
fn an_address_that_looks_like_an_option_is_refused_before_anything_is_written() {
    refused("sm_ref_option", "libs/lib", "--upload-pack=touch-pwned", None, true);
}

#[test]
fn an_address_of_a_remote_helper_is_refused_before_anything_is_written() {
    refused("sm_ref_helper", "libs/lib", "ext::sh -c touch% pwned", None, true);
}

#[test]
fn an_update_that_runs_a_command_is_refused_before_anything_is_written() {
    refused("sm_ref_command", "libs/lib", "../lib", Some("!touch pwned"), false);
}

// ---- add -------------------------------------------------------------------------------------------------------------

/// Adds `libs/extra` (the repository `inner`, which also has a branch `feat`) to both copies, Git to one and the engine to
/// the other, and compares what they leave: the superproject's configuration and `.gitmodules` byte for byte, the index,
/// the files, the `.git` file, and the submodule's repository.
fn add_matches_git(name: &str, branch: Option<&str>) {
    let fixture = fixture(name);
    let inner = fixture.sandbox.path(&["inner"]);
    run(&inner, &["checkout", "--quiet", "-b", "feat"]);
    fixture.sandbox.write(&inner, "feature.txt", "feature\n");
    fixture.sandbox.commit(&inner, "inner feature");
    run(&inner, &["checkout", "--quiet", "main"]);
    let (oracle, ours) = (fixture.copy("oracle"), fixture.copy("ours"));
    let address = text(&inner);
    let mut args = vec!["-c", "protocol.file.allow=always", "submodule", "add", "--quiet"];
    if let Some(branch) = branch {
        args.extend(["-b", branch]);
    }
    args.extend(["--", &address, "libs/extra"]);
    run_with(&NO_SYSTEM, &oracle, &args);
    let git = native();
    git.add_submodule(&location(&git, &ours), &address, "libs/extra", branch, None, &Cancel::new())
        .expect("the engine adds the submodule");
    assert_eq!(git.processes_started(), 0, "the engine started a Git program");
    for file in [".git/config", ".gitmodules"] {
        assert_eq!(
            String::from_utf8_lossy(&std::fs::read(oracle.join(file)).unwrap()),
            String::from_utf8_lossy(&std::fs::read(ours.join(file)).unwrap()),
            "{file}"
        );
    }
    assert_eq!(run(&oracle, &["ls-files", "--stage"]), run(&ours, &["ls-files", "--stage"]), "the index");
    assert_eq!(run(&oracle, &["status", "--porcelain"]), run(&ours, &["status", "--porcelain"]), "status");
    assert_eq!(files_of(&oracle), files_of(&ours), "the working files");
    let (a, b) = (oracle.join("libs/extra"), ours.join("libs/extra"));
    assert_eq!(std::fs::read(a.join(".git")).unwrap(), std::fs::read(b.join(".git")).unwrap(), ".git file");
    let (a_dir, b_dir) = (
        PathBuf::from(run(&a, &["rev-parse", "--absolute-git-dir"]).trim()),
        PathBuf::from(run(&b, &["rev-parse", "--absolute-git-dir"]).trim()),
    );
    assert_same(&dump(&a_dir), &dump(&b_dir), "libs/extra");
    assert_eq!(run(&a, &["symbolic-ref", "HEAD"]), run(&b, &["symbolic-ref", "HEAD"]), "HEAD");
    assert_eq!(run(&a, &["status", "--porcelain", "-b"]), run(&b, &["status", "--porcelain", "-b"]), "tracking");
}

#[test]
fn add_matches_git_for_the_default_branch() {
    add_matches_git("sm_add", None);
}

#[test]
fn add_matches_git_for_another_branch() {
    add_matches_git("sm_add_branch", Some("feat"));
}

/// What a refused add must leave alone: both configuration files, the index, the folders.
fn snapshot(copy: &Path) -> (String, String, String, bool, bool) {
    let text = |path: PathBuf| String::from_utf8_lossy(&std::fs::read(path).unwrap()).into_owned();
    (
        text(copy.join(".git").join("config")),
        text(copy.join(".gitmodules")),
        run(copy, &["ls-files", "--stage"]),
        copy.join("libs").join("extra").exists(),
        copy.join(".git").join("modules").join("libs").join("extra").exists(),
    )
}

fn refused_add(name: &str, address: &str, path: &str, prepare: impl Fn(&Path), words: &str) {
    let fixture = fixture(name);
    let ours = fixture.copy("ours");
    prepare(&ours);
    let before = snapshot(&ours);
    let git = native();
    let error = git
        .add_submodule(&location(&git, &ours), address, path, None, None, &Cancel::new())
        .expect_err(&format!("{name}: the engine went on"));
    let text = format!("{error:#}");
    assert!(text.contains(words), "{name}: {text}");
    assert_eq!(git.processes_started(), 0, "{name}");
    assert_eq!(snapshot(&ours), before, "{name}: something changed: {text}");
}

#[test]
fn add_refuses_an_address_that_is_neither_absolute_nor_relative() {
    refused_add("sm_add_r1", "somewhere", "libs/extra", |_| {}, "must be absolute or begin with ./|../");
}

#[test]
fn add_refuses_a_path_that_is_in_the_index_already() {
    let fixture_address = "../inner";
    refused_add("sm_add_r2", fixture_address, "libs/lib", |_| {}, "'libs/lib' already exists in the index");
}

#[test]
fn add_refuses_an_ignored_path_and_a_folder_that_is_not_empty() {
    refused_add(
        "sm_add_r3",
        "../inner",
        "libs/extra",
        |copy| std::fs::write(copy.join(".gitignore"), "libs/extra/\n").unwrap(),
        "ignored by one of your .gitignore files",
    );
    refused_add(
        "sm_add_r4",
        "../inner",
        "libs/extra",
        |copy| {
            std::fs::create_dir_all(copy.join("libs/extra")).unwrap();
            std::fs::write(copy.join("libs/extra/mine.txt"), "mine\n").unwrap();
        },
        "'libs/extra' already exists and is not a valid git repo",
    );
}

/// The index is locked by somebody else when the clone is done: the engine takes back the repository, the folder, the
/// `.gitmodules` as it was and both settings, and leaves the other writer's lock.
#[test]
fn a_failed_add_takes_back_exactly_what_it_made() {
    let fixture = fixture("sm_add_undo");
    let ours = fixture.copy("ours");
    let inner = text(&fixture.sandbox.path(&["inner"]));
    let before = snapshot(&ours);
    std::fs::write(ours.join(".git").join("index.lock"), "").unwrap();
    let git = native();
    let error = git
        .add_submodule(&location(&git, &ours), &inner, "libs/extra", None, None, &Cancel::new())
        .expect_err("the index is locked");
    assert!(format!("{error:#}").contains("index.lock"), "{error:#}");
    assert!(ours.join(".git").join("index.lock").exists(), "the other writer's lock was removed");
    std::fs::remove_file(ours.join(".git").join("index.lock")).unwrap();
    assert_eq!(snapshot(&ours), before, "the failed add left something: {error:#}");
    assert!(!ours.join("libs").join("extra").exists());
    // and the add works once the lock is gone
    git.add_submodule(&location(&git, &ours), &inner, "libs/extra", None, None, &Cancel::new()).unwrap();
    assert!(ours.join("libs/extra/inner.txt").is_file());
}

// ---- update: a populated submodule moves to another commit ---------------------------------------------------------

/// Both copies are cloned, and their submodules populated by Git (the old commits); then the libraries get a second
/// commit and the superproject records it, in both copies by the same `git pull` (the part that is not under test).
struct Moved {
    fixture: Fixture,
    oracle: PathBuf,
    ours: PathBuf,
}

fn moved(name: &str, advance_inner: bool, prepare: impl Fn(&Path)) -> Moved {
    let fixture = fixture(name);
    let (oracle, ours) = (fixture.copy("oracle"), fixture.copy("ours"));
    for copy in [&oracle, &ours] {
        run_with(
            &NO_SYSTEM,
            copy,
            &["-c", "protocol.file.allow=always", "submodule", "update", "--init", "--recursive", "--quiet"],
        );
    }
    let sandbox = &fixture.sandbox;
    let inner = sandbox.path(&["inner"]);
    let lib = sandbox.path(&["lib"]);
    if advance_inner {
        sandbox.write(&inner, "inner.txt", "inner changed\n");
        sandbox.write(&inner, "more/inner2.txt", "more\n");
        sandbox.commit(&inner, "inner two");
        // the library's own checkout of it
        let nested = lib.join("deep/inner");
        run(&nested, &["pull", "--quiet"]);
    }
    sandbox.write(&lib, "lib.txt", "lib\nsecond line\nthird line\n");
    sandbox.write(&lib, "docs/new.txt", "new\n");
    sandbox.commit(&lib, "lib three");
    let library = fixture.superproject.join("libs/lib");
    // made with the system configuration, as the fixture was, so that its files are not seen as changed
    run(&library, &["pull", "--quiet"]);
    run(&fixture.superproject, &["add", "libs/lib"]);
    run(&fixture.superproject, &["commit", "--quiet", "-m", "super three"]);
    for copy in [&oracle, &ours] {
        run_with(&NO_SYSTEM, copy, &["pull", "--quiet", "--ff-only"]);
        prepare(copy);
    }
    Moved { fixture, oracle, ours }
}

/// Git, run in `copy` (which must be under the temporary folder): whether it worked, and what it said on standard error.
fn try_git(copy: &Path, args: &[&str]) -> (bool, String) {
    let temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
    let inside = std::fs::canonicalize(copy).is_ok_and(|path| path.starts_with(&temp));
    assert!(inside, "{} is outside the temporary folder", copy.display());
    let output = std::process::Command::new(common::git_executable())
        .arg("-C")
        .arg(copy)
        .current_dir(copy)
        .args(args)
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove("GIT_CONFIG_GLOBAL")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CEILING_DIRECTORIES", temp.parent().unwrap_or(&temp))
        .output()
        .expect("run git");
    (output.status.success(), String::from_utf8_lossy(&output.stderr).replace("\r\n", "\n").trim().to_string())
}

fn git_update(copy: &Path, extra: &[&str]) -> (bool, String) {
    let mut args = vec!["-c", "protocol.file.allow=always", "submodule", "update", "--recursive"];
    args.extend_from_slice(extra);
    try_git(copy, &args)
}

#[test]
fn update_moves_a_populated_submodule_and_the_one_inside_it_as_git_does() {
    let m = moved("sm_update_moves", true, |_| {});
    let (worked, said) = git_update(&m.oracle, &["--", "libs/lib"]);
    assert!(worked, "{said}");
    let git = native();
    git.check_out_recorded_submodules(&location(&git, &m.ours), &["libs/lib".to_string()], None, &Cancel::new())
        .expect("the engine updates the submodule");
    assert_twins(&m.oracle, &m.ours);
    assert_eq!(
        std::fs::read_to_string(m.ours.join("libs/lib/deep/inner/more/inner2.txt")).unwrap().trim(),
        "more",
        "the nested submodule moved too"
    );
    assert_eq!(std::fs::read_to_string(m.ours.join("libs/lib/docs/new.txt")).unwrap().trim(), "new");
    // HEAD's bytes and the reflog line are compared in `dump`; say what they are, so the check cannot pass on nothing
    let head = std::fs::read(m.ours.join(".git/modules/libs/lib/HEAD")).unwrap();
    assert_eq!(head.len(), 41, "a detached HEAD is a 40-digit id and a line end");
    let log = std::fs::read_to_string(m.ours.join(".git/modules/libs/lib/logs/HEAD")).unwrap();
    assert!(log.lines().last().unwrap().contains("\tcheckout: moving from "), "{log}");
    drop(m.fixture);
}

/// The engine, with the places of Git for Windows (the hooks need its `sh`), and no system configuration file.
fn native_with_shell() -> Git {
    common::git_executable();
    sgd_core::allow_unreviewed_submodule_writes(true);
    let mut variables = vec![("GIT_CONFIG_NOSYSTEM".to_string(), "1".to_string())];
    for name in ["ProgramFiles", "LOCALAPPDATA"] {
        if let Ok(value) = std::env::var(name) {
            variables.push((name.to_string(), value));
        }
    }
    common::native(variables)
}

/// Hooks in the submodule's own Git folder that write what they were called with, and (the reference transaction) what they
/// read, into `hooklog` there.
fn install_hook_log(git_dir: &Path) {
    let log = text(&git_dir.join("hooklog"));
    for hook in ["reference-transaction", "post-checkout", "post-index-change"] {
        let cat = if hook == "reference-transaction" { format!("cat >> '{log}'\n") } else { String::new() };
        let body = format!("#!/bin/sh\nprintf '%s %s\\n' '{hook}' \"$*\" >> '{log}'\n{cat}");
        std::fs::create_dir_all(git_dir.join("hooks")).unwrap();
        std::fs::write(git_dir.join("hooks").join(hook), body).unwrap();
    }
}

/// What the hooks logged, one entry per call with the lines it read. Git announces `prepared` for HEAD after the files and
/// the index were written; this engine announces it before the first file, so that a hook that refuses leaves everything
/// as it was (the one known move, on the owner's list: the event is put where Git has it, nothing else moves).
fn hook_events(git_dir: &Path) -> Vec<String> {
    let log = std::fs::read_to_string(git_dir.join("hooklog")).unwrap_or_default();
    let mut events: Vec<String> = Vec::new();
    for line in log.lines().map(str::trim) {
        if line.starts_with("reference-transaction ") || line.starts_with("post-") {
            events.push(line.to_string());
        } else if let Some(last) = events.last_mut() {
            last.push_str(&format!(" | {line}"));
        }
    }
    // Git's checkout also announces and removes the pseudo reference AUTO_MERGE; the engine, which merges nothing, does not
    events.retain(|event| !event.contains("AUTO_MERGE"));
    let mut at = 0;
    while at < events.len() {
        let prepared = events[at].starts_with("reference-transaction prepared") && events[at].contains(" HEAD");
        let later = events[at + 1..].iter().position(|event| event.starts_with("post-index-change"));
        match (prepared, later) {
            (true, Some(offset)) => {
                let event = events.remove(at);
                events.insert(at + offset + 1, event);
            }
            _ => at += 1,
        }
    }
    events
}

#[test]
fn update_runs_the_hooks_of_the_move_as_git_does() {
    let m = moved("sm_update_hooks", false, |_| {});
    let modules = |copy: &Path| copy.join(".git/modules/libs/lib");
    for copy in [&m.oracle, &m.ours] {
        install_hook_log(&modules(copy));
    }
    let (worked, said) = git_update(&m.oracle, &["--", "libs/lib"]);
    assert!(worked, "{said}");
    let git = native_with_shell();
    git.check_out_recorded_submodules(&location(&git, &m.ours), &["libs/lib".to_string()], None, &Cancel::new())
        .expect("the engine updates the submodule");
    let (oracle, ours) = (hook_events(&modules(&m.oracle)), hook_events(&modules(&m.ours)));
    assert!(oracle.iter().any(|event| event.starts_with("post-checkout ")), "Git ran no post-checkout: {oracle:?}");
    assert_eq!(oracle, ours, "the hooks differ");
    drop(m.fixture);
}

#[test]
fn update_with_a_dirty_file_the_move_would_replace_is_refused_as_git_refuses() {
    let dirty = |copy: &Path| std::fs::write(copy.join("libs/lib/lib.txt"), "mine\n").unwrap();
    let m = moved("sm_update_dirty", false, dirty);
    let (worked, said) = git_update(&m.oracle, &["--", "libs/lib"]);
    assert!(!worked);
    let before = (files_of(&m.ours), run(&m.ours.join("libs/lib"), &["rev-parse", "HEAD"]));
    let git = native();
    let error = git
        .check_out_recorded_submodules(&location(&git, &m.ours), &["libs/lib".to_string()], None, &Cancel::new())
        .unwrap_err();
    let ours = format!("{error:#}");
    assert!(
        ours.contains("Your local changes to the following files would be overwritten by checkout:\n\tlib.txt\n"),
        "{ours}"
    );
    for line in ours.lines().filter(|line| !line.is_empty()) {
        assert!(said.contains(line), "Git did not say `{line}`:\n{said}\nthe engine said\n{ours}");
    }
    assert_eq!(before, (files_of(&m.ours), run(&m.ours.join("libs/lib"), &["rev-parse", "HEAD"])));
    assert_twins(&m.oracle, &m.ours);
    drop(m.fixture);
}

#[test]
fn update_with_an_untracked_file_in_the_way_is_refused_as_git_refuses() {
    let in_the_way = |copy: &Path| {
        std::fs::create_dir_all(copy.join("libs/lib/docs")).unwrap();
        std::fs::write(copy.join("libs/lib/docs/new.txt"), "mine\n").unwrap();
    };
    let m = moved("sm_update_untracked", false, in_the_way);
    let (worked, said) = git_update(&m.oracle, &["--", "libs/lib"]);
    assert!(!worked);
    let git = native();
    let error = git
        .check_out_recorded_submodules(&location(&git, &m.ours), &["libs/lib".to_string()], None, &Cancel::new())
        .unwrap_err();
    let ours = format!("{error:#}");
    assert!(
        ours.contains("untracked working tree files would be overwritten by checkout:\n\tdocs/new.txt\n"),
        "{ours}"
    );
    for line in ours.lines().filter(|line| !line.is_empty()) {
        assert!(said.contains(line), "Git did not say `{line}`:\n{said}\nthe engine said\n{ours}");
    }
    assert_eq!(std::fs::read_to_string(m.ours.join("libs/lib/docs/new.txt")).unwrap(), "mine\n");
    assert_twins(&m.oracle, &m.ours);
    drop(m.fixture);
}

#[test]
fn update_leaves_the_local_work_it_does_not_touch_and_moves_a_submodule_that_is_on_a_branch() {
    let work = |copy: &Path| {
        let library = copy.join("libs/lib");
        run(&library, &["checkout", "--quiet", "-b", "local"]);
        std::fs::write(library.join("loose.txt"), "untracked\n").unwrap();
    };
    let m = moved("sm_update_branch", false, work);
    let (worked, said) = git_update(&m.oracle, &["--", "libs/lib"]);
    assert!(worked, "{said}");
    let git = native();
    git.check_out_recorded_submodules(&location(&git, &m.ours), &["libs/lib".to_string()], None, &Cancel::new())
        .expect("the engine updates the submodule");
    assert_twins(&m.oracle, &m.ours);
    assert_eq!(std::fs::read_to_string(m.ours.join("libs/lib/loose.txt")).unwrap(), "untracked\n");
    assert_eq!(std::fs::read(m.ours.join(".git/modules/libs/lib/HEAD")).unwrap().len(), 41, "HEAD is detached");
    drop(m.fixture);
}

#[test]
fn update_remote_moves_a_submodule_to_the_tip_of_the_remote_branch_as_git_does() {
    let m = moved("sm_update_remote", false, |_| {});
    // the library gets a fourth commit that the superproject does not record
    let lib = m.fixture.sandbox.path(&["lib"]);
    m.fixture.sandbox.write(&lib, "lib.txt", "lib\nfourth\n");
    m.fixture.sandbox.commit(&lib, "lib four");
    let (worked, said) =
        try_git(&m.oracle, &["-c", "protocol.file.allow=always", "submodule", "update", "--remote", "--", "libs/lib"]);
    assert!(worked, "{said}");
    let git = native();
    git.check_out_latest_submodule(&location(&git, &m.ours), "libs/lib", None, &Cancel::new())
        .expect("the engine updates the submodule to the latest commit");
    assert_twins(&m.oracle, &m.ours);
    assert_eq!(std::fs::read_to_string(m.ours.join("libs/lib/lib.txt")).unwrap().trim(), "lib\nfourth");
    drop(m.fixture);
}
