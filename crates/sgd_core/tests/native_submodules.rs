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
    fixture_with(name, false)
}

/// `fixture`, and with `two`: a second library `libs/two` (a repository `two` with one file) beside `libs/lib`.
fn fixture_with(name: &str, two: bool) -> Fixture {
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
    if two {
        let other = sandbox.init("two");
        sandbox.write(&other, "two.txt", "two\n");
        sandbox.commit(&other, "two one");
        run(&superproject, &["submodule", "add", "--quiet", &text(&other), "libs/two"]);
        sandbox.commit(&superproject, "super two b");
    }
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
    // the references of each clone: packed, with the same files beside them and the same logs
    let files = |copy: &Path, name: &str| {
        let git = copy.join(".git/modules").join(name);
        let mut found = vec![std::fs::read_to_string(git.join("packed-refs")).unwrap_or("no packed-refs".into())];
        let mut stack = vec![git.join("refs"), git.join("logs")];
        while let Some(folder) = stack.pop() {
            for entry in std::fs::read_dir(folder).unwrap().flatten() {
                found.push(text(entry.path().strip_prefix(&git).unwrap()));
                if entry.path().is_dir() {
                    stack.push(entry.path());
                }
            }
        }
        found[1..].sort();
        found
    };
    for name in ["libs/lib", "libs/lib/modules/deep/inner"] {
        assert!(files(&oracle, name)[0].contains("refs/remotes/origin/"), "Git packs them");
        assert_eq!(files(&oracle, name), files(&ours, name), "{name}");
    }
}

// ---- sync: the same bytes as Git ------------------------------------------------------------------------------------

// ---- linked worktrees: each has repositories of its own for its submodules --------------------------------------------

const ALLOW: [&str; 2] = ["-c", "protocol.file.allow=always"];

/// How the submodule at `folder`, and the one inside it, stand: files, HEAD, address, working folder, repository.
fn standing(root: &Path, folder: &Path) -> String {
    let mut seen = String::new();
    for place in [folder.to_path_buf(), folder.join("deep/inner")] {
        if !place.join(".git").exists() {
            seen += "none\n";
            continue;
        }
        for args in [
            &["status", "--porcelain", "--branch"] as &[&str],
            &["rev-parse", "HEAD"],
            &["config", "remote.origin.url"],
            &["config", "core.worktree"],
            &["rev-parse", "--absolute-git-dir"],
            &["rev-parse", "--show-toplevel"],
        ] {
            seen += &run(&place, args);
        }
    }
    // (the two copies differ in their names alone)
    let root = text(&std::fs::canonicalize(root).unwrap()).replace("//?/", "");
    seen.replace(&root, "").replace("copy-a", "copy").replace("copy-b", "copy")
}

/// A copy with `libs/lib` in place (unless `bare_main`), files of the person's in it, and a linked worktree beside it.
fn with_linked(fixture: &Fixture, name: &str, initialized: bool) -> (PathBuf, PathBuf) {
    let copy = fixture.copy(name);
    if initialized {
        run_with(
            &NO_SYSTEM,
            &copy,
            &[&ALLOW[..], &["submodule", "--quiet", "update", "--init", "--recursive"]].concat(),
        );
        for file in ["libs/lib/lib.txt", "libs/lib/new.txt", "libs/lib/deep/inner/inner.txt"] {
            std::fs::write(copy.join(file), "mine\n").unwrap();
        }
    }
    let linked = fixture.sandbox.path(&[&format!("{name}-linked")]);
    run(&copy, &["worktree", "add", "--quiet", "-b", "other", &text(&linked)]);
    (copy, linked)
}

/// Every action on a submodule in a linked worktree works on the repository that belongs to that worktree, and what the
/// person changed in the main worktree's submodule still shows after each of them.
#[test]
fn the_submodules_of_a_linked_worktree_are_its_own_as_with_git() {
    for initialized in [true, false] {
        let fixture = fixture(&format!("sm_linked_{initialized}"));
        let root = &fixture.sandbox.root;
        let (by_git, by_ours) =
            (with_linked(&fixture, "copy-a", initialized), with_linked(&fixture, "copy-b", initialized));
        let git = native();
        let (never, lib) = (Cancel::new(), ["libs/lib".to_string()]);
        let main_before = standing(root, &by_ours.0.join("libs/lib"));
        assert_eq!(main_before.contains(" M lib.txt"), initialized, "{main_before}");
        let oracle = |args: &[&str]| {
            let (went, said) = try_git(&by_git.1, &[&ALLOW[..], args].concat());
            assert!(went, "{args:?}: {said}");
        };
        let same = |what: &str| {
            let (left, right) =
                (standing(root, &by_git.1.join("libs/lib")), standing(root, &by_ours.1.join("libs/lib")));
            assert_eq!(left, right, "{what}, {initialized}");
            assert!(
                what == "remove" || right.contains(".git/worktrees/copy-linked/modules/libs/lib"),
                "{what}: {right}"
            );
            assert_eq!(
                run(&by_git.1, &["status", "--porcelain"]),
                run(&by_ours.1, &["status", "--porcelain"]),
                "{what}"
            );
            for main in [&by_git.0, &by_ours.0] {
                assert_eq!(standing(root, &main.join("libs/lib")), main_before, "{what}, {initialized}, {main:?}");
            }
        };
        let at = location(&git, &by_ours.1);

        oracle(&["submodule", "--quiet", "update", "--init", "--recursive", "--", "libs/lib"]);
        git.initialize_submodules(&at, &lib, None, &never).unwrap();
        same("initialize");

        for linked in [&by_git.1, &by_ours.1] {
            run(&linked.join("libs/lib"), &["checkout", "--quiet", "--detach", "HEAD~1"]);
        }
        oracle(&["submodule", "--quiet", "update", "--recursive"]);
        git.check_out_recorded_submodules(&at, &[], None, &never).unwrap();
        same("update all");

        let library = root.join("lib");
        fixture.sandbox.write(&library, "later.txt", "later\n");
        fixture.sandbox.commit(&library, "lib three");
        oracle(&["submodule", "--quiet", "update", "--remote", "--", "libs/lib"]);
        git.check_out_latest_submodule(&at, "libs/lib", None, &never).unwrap();
        same("latest");

        let elsewhere = text(&root.join("elsewhere"));
        for linked in [&by_git.1, &by_ours.1] {
            run(linked, &["config", "-f", ".gitmodules", "submodule.libs/lib.url", &elsewhere]);
        }
        oracle(&["submodule", "--quiet", "sync", "--recursive", "--", "libs/lib"]);
        git.sync_submodule_url(&at, "libs/lib").unwrap();
        same("sync");

        for linked in [&by_git.1, &by_ours.1] {
            run(linked, &["checkout", "--quiet", ".gitmodules"]);
        }
        let inner = text(&root.join("inner"));
        oracle(&["submodule", "--quiet", "add", &inner, "second"]);
        git.add_submodule(&at, &inner, "second", None, None, &never).unwrap();
        same("add");
        let added = |linked: &Path| standing(root, &linked.join("second"));
        assert_eq!(added(&by_git.1), added(&by_ours.1));
        assert!(!by_ours.0.join(".git/modules/second").exists());

        // a worktree with a submodule stays, and so do the repositories of both
        for linked in [&by_git.1, &by_ours.1] {
            run(linked, &["reset", "--quiet", "--hard"]);
        }
        let (went, said) = try_git(&by_git.0, &["worktree", "remove", &text(&by_git.1)]);
        assert!(!went && said.contains("containing submodules"), "{said}");
        let main = location(&git, &by_ours.0);
        let worktree = git.worktrees(&main).unwrap().into_iter().find(|w| text(&w.path).ends_with("-linked")).unwrap();
        let error = git.remove_worktree(&main, &worktree).unwrap_err().to_string();
        assert!(error.contains("containing submodules"), "{error}");
        same("worktree remove");

        oracle(&["submodule", "--quiet", "update", "--recursive"]);
        git.check_out_recorded_submodules(&at, &[], None, &never).unwrap();
        same("recorded");
        oracle(&["submodule", "--quiet", "deinit", "--force", "--", "libs/lib"]);
        oracle(&["rm", "--quiet", "--", "libs/lib"]);
        git.remove_submodule(&at, "libs/lib", &Default::default()).unwrap();
        same("remove");

        // with force it goes, and takes only its own repositories along
        assert!(try_git(&by_git.0, &["worktree", "remove", "--force", &text(&by_git.1)]).0);
        git.remove_worktree_with(&main, &worktree, 1).unwrap();
        for (main, linked) in [&by_git, &by_ours] {
            assert!(!linked.exists() && !main.join(".git/worktrees/copy-b-linked/modules").exists());
            assert_eq!(standing(root, &main.join("libs/lib")), main_before, "{initialized}, {main:?}");
        }
    }
}

/// The repository of the main worktree's submodule names the folder in the linked worktree as its own. Every write is refused
/// by name, before the first change.
#[test]
fn a_submodule_repository_that_another_folder_uses_is_refused_by_name() {
    let fixture = fixture("sm_taken");
    let (main, linked) = with_linked(&fixture, "copy-a", true);
    let (folder, taken) = (main.join("libs/lib"), linked.join("libs/lib"));
    let gitdir = main.join(".git/modules/libs/lib");
    std::fs::create_dir_all(&taken).unwrap();
    std::fs::write(taken.join(".git"), format!("gitdir: {}\n", text(&gitdir))).unwrap();
    run(&main, &["config", "-f", &text(&gitdir.join("config")), "core.worktree", &text(&taken)]);
    run(&taken, &["reset", "--quiet", "--hard"]);
    assert_eq!(run(&folder, &["status", "--porcelain"]), "", "Git shows the other folder too");
    // (an address that Sync would write)
    run(
        &main,
        &["config", "-f", ".gitmodules", "submodule.libs/lib.url", &text(&fixture.sandbox.root.join("elsewhere"))],
    );
    let git = native();
    let (at, never, lib) = (location(&git, &main), Cancel::new(), ["libs/lib".to_string()]);
    let all = || (dump(&main.join(".git")), dump(&gitdir), files_of(&main), files_of(&linked));
    let refused = |what: &str, done: anyhow::Result<Vec<String>>| {
        let error = format!("{:#}", done.expect_err(what));
        assert!(error.contains("lib") && error.contains("core.worktree"), "{what}: {error}");
    };
    let before = all();
    refused("initialize", git.initialize_submodules(&at, &lib, None, &never));
    refused("recorded", git.check_out_recorded_submodules(&at, &lib, None, &never));
    refused("update all", git.check_out_recorded_submodules(&at, &[], None, &never));
    refused("latest", git.check_out_latest_submodule(&at, "libs/lib", None, &never));
    refused("sync", git.sync_submodule_url(&at, "libs/lib").map(|()| Vec::new()));
    run(&main, &["checkout", "--quiet", ".gitmodules"]);
    refused("count", git.lost_with_submodule(&at, "libs/lib").map(|_| Vec::new()));
    refused("remove", git.remove_submodule(&at, "libs/lib", &Default::default()));
    let after = all();
    assert_eq!((&before.0, &before.1, &before.3), (&after.0, &after.1, &after.3));
    assert_eq!(std::fs::read_to_string(folder.join("lib.txt")).unwrap(), "mine\n");
    // the folder of the main worktree is not in place: it does not take the repository back from the other one
    std::fs::remove_dir_all(&folder).unwrap();
    std::fs::create_dir(&folder).unwrap();
    let before = all();
    refused("initialize an empty folder", git.initialize_submodules(&at, &lib, None, &never));
    assert_eq!(before, all());
}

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

/// The address goes into three files and more, one after the other. When another program holds one of them, the refusal says
/// which have the new address already, and a second try does the rest as Git does. With the first one held, nothing changes.
#[test]
fn a_sync_that_stops_between_two_files_says_what_is_changed_and_the_next_try_does_the_rest() {
    let holds = [
        (".git/config.lock", &[][..]),
        (".git/modules/libs/lib/config.lock", &["the settings of this repository (for 'libs/lib')"]),
        (
            ".git/modules/libs/lib/modules/deep/inner/config.lock",
            &[
                "the settings of this repository (for 'libs/lib')",
                "'libs/lib' itself",
                "the settings of 'libs/lib' (for 'libs/lib/deep/inner')",
            ],
        ),
    ];
    for (held, done) in holds {
        let fixture = fixture("sm_sync_held");
        let twins = ["oracle", "ours"].map(|side| fixture.copy(side));
        let moved = text(&fixture.sandbox.path(&["lib-moved"]));
        for copy in &twins {
            let init = ["-c", "protocol.file.allow=always", "submodule", "--quiet", "update", "--init", "--recursive"];
            run_with(&NO_SYSTEM, copy, &init);
            point_gitmodules_at(copy, &moved);
        }
        let [oracle, ours] = &twins;
        let before = read(&ours.join(".git/config")).unwrap();
        let lock = ours.join(held);
        assert!(lock.parent().unwrap().is_dir(), "{held}: no such Git folder");
        std::fs::write(&lock, "somebody else's").unwrap();
        let git = native();
        let error = git.sync_submodule_url(&location(&git, ours), "libs/lib").expect_err(held);
        let said = format!("{error:#}");
        assert_eq!(sgd_core::native_write::partial_write(&error).is_some(), !done.is_empty(), "{held}: {said}");
        assert_eq!(read(&ours.join(".git/config")).unwrap() == before, done.is_empty(), "{held}: {said}");
        assert!(said.contains("config.lock"), "{held}: {said}");
        assert!(done.iter().all(|place| said.contains(place)), "{held}: {said}");
        assert_eq!(said.contains("nothing was changed"), done.is_empty(), "{held}: {said}");
        assert_eq!(said.contains("saved already in"), !done.is_empty(), "{held}: {said}");
        assert_eq!(said.matches("(for '").count() + said.matches("' itself").count(), done.len(), "{held}: {said}");
        assert_eq!(read(&lock).unwrap(), b"somebody else's");
        std::fs::remove_file(&lock).unwrap();
        git.sync_submodule_url(&location(&git, ours), "libs/lib").expect(held);
        run_with(&NO_SYSTEM, oracle, &["submodule", "sync", "--recursive", "--quiet", "--", "libs/lib"]);
        assert_twins(oracle, ours);
    }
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
        let status = common::command()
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
        "is ignored by a rule in a .gitignore file",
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

/// A new submodule in the place of a link, or behind one, whatever the link leads to: refused before the clone, as with Git.
#[cfg(unix)]
#[test]
fn add_refuses_a_link_and_a_folder_behind_one_as_git_does() {
    let fixture = fixture("sm_add_links");
    let outside = fixture.sandbox.path(&["outside"]);
    std::fs::create_dir_all(&outside).unwrap();
    let full = [outside.clone(), fixture.sandbox.path(&["none"])];
    let goals = ["d", "nothing", full[0].to_str().unwrap(), full[1].to_str().unwrap()];
    for (row, goal) in goals.into_iter().enumerate() {
        for path in ["l", "l/sub"] {
            let what = format!("{path}, {goal}");
            let sides = ["git", "ours"].map(|side| fixture.copy(&format!("{side}-{row}-{}", path.len())));
            for copy in &sides {
                std::fs::create_dir(copy.join("d")).unwrap();
                std::os::unix::fs::symlink(goal, copy.join("l")).unwrap();
            }
            let [oracle, ours] = &sides;
            let before = [snapshot(oracle), snapshot(ours)];
            let address = text(&fixture.sandbox.path(&["inner"]));
            let (fine, said) =
                try_git(oracle, &["-c", "protocol.file.allow=always", "submodule", "add", &address, path]);
            assert!(!fine && said.contains("not to be a symbolic link"), "{what}: {said}");
            let git = native();
            let answer = git.add_submodule(&location(&git, ours), &address, path, None, None, &Cancel::new());
            let error = format!("{:#}", answer.expect_err(&what));
            assert!(error.contains("not to be a symbolic link"), "{what}: {error}");
            assert_eq!([snapshot(oracle), snapshot(ours)], before, "{what}");
            for copy in &sides {
                let is_empty = |folder: &Path| std::fs::read_dir(folder).unwrap().next().is_none();
                assert!(is_empty(&copy.join("d")) && is_empty(&outside), "{what}");
                assert!(!copy.join(".git/modules/l").exists(), "{what}");
            }
        }
    }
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

/// The configuration with a value that is not UTF-8, which Git reads: the undo of a failed add still takes its two
/// settings out, and every other byte stays.
#[test]
fn a_failed_add_takes_its_settings_out_of_a_configuration_that_is_not_utf_8() {
    let fixture = fixture("sm_add_undo_latin1");
    let ours = fixture.copy("ours");
    let inner = text(&fixture.sandbox.path(&["inner"]));
    let file = ours.join(".git").join("config");
    let mut before = std::fs::read(&file).unwrap();
    before.extend_from_slice(b"[note]\n\tauthor = J\xf6rg\n");
    std::fs::write(&file, &before).unwrap();
    std::fs::write(ours.join(".git").join("index.lock"), "").unwrap();
    let git = native();
    let error = git
        .add_submodule(&location(&git, &ours), &inner, "libs/extra", None, None, &Cancel::new())
        .expect_err("the index is locked");
    assert!(format!("{error:#}").contains("index.lock"), "{error:#}");
    let after = std::fs::read(&file).unwrap();
    assert_eq!(after.escape_ascii().to_string(), before.escape_ascii().to_string(), "{error:#}");
}

/// The undo of a failed add cannot remove the settings (another program holds `config.lock` by then): the error names
/// what is still there.
#[test]
fn a_failed_add_names_the_settings_it_could_not_take_back() {
    let fixture = fixture("sm_add_undo_locked");
    let ours = fixture.copy("ours");
    let inner = text(&fixture.sandbox.path(&["inner"]));
    let lock = ours.join(".git").join("config.lock");
    std::fs::write(ours.join(".git").join("index.lock"), "").unwrap();
    let held = lock.clone();
    sgd_core::native_write::set_failpoint(Some(Box::new(move |name| {
        if name == "submodule-add:undo" {
            std::fs::write(&held, "").unwrap();
        }
        None
    })));
    let git = native();
    let result = git.add_submodule(&location(&git, &ours), &inner, "libs/extra", None, None, &Cancel::new());
    sgd_core::native_write::set_failpoint(None);
    let error = format!("{:#}", result.expect_err("the index is locked"));
    assert!(lock.exists(), "the other writer's lock was removed");
    for part in ["index.lock", "submodule.libs/extra.url", "submodule.libs/extra.active", "config.lock"] {
        assert!(error.contains(part), "{part} is not named: {error}");
    }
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
    moved_with(name, &Shape { advance_inner, ..Shape::default() }, prepare)
}

/// What the second commit of the libraries changes.
#[derive(Default)]
struct Shape {
    /// the library's own submodule gets a second commit too
    advance_inner: bool,
    /// the library's second commit is empty (the same tree)
    same_tree: bool,
    /// a second library `libs/two` that moves as well
    two: bool,
    /// the library's second commit sets `update = rebase` for its own submodule in its `.gitmodules`
    rebase_in_modules: bool,
    /// the superproject is pulled without fetching the libraries' new commits (`--no-recurse-submodules`)
    no_recurse: bool,
}

fn moved_with(name: &str, shape: &Shape, prepare: impl Fn(&Path)) -> Moved {
    let (advance_inner, two) = (shape.advance_inner, shape.two);
    let fixture = fixture_with(name, two);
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
    if shape.rebase_in_modules {
        run(&lib, &["config", "-f", ".gitmodules", "submodule.deep/inner.update", "rebase"]);
    }
    if shape.same_tree {
        run(&lib, &["commit", "--quiet", "--allow-empty", "-m", "lib three, the same tree"]);
    } else {
        sandbox.write(&lib, "lib.txt", "lib\nsecond line\nthird line\n");
        sandbox.write(&lib, "docs/new.txt", "new\n");
        sandbox.commit(&lib, "lib three");
    }
    let library = fixture.superproject.join("libs/lib");
    // made with the system configuration, as the fixture was, so that its files are not seen as changed
    run(&library, &["pull", "--quiet"]);
    run(&fixture.superproject, &["add", "libs/lib"]);
    if two {
        let other = sandbox.path(&["two"]);
        sandbox.write(&other, "two.txt", "two\nmore\n");
        sandbox.commit(&other, "two two");
        run(&fixture.superproject.join("libs/two"), &["pull", "--quiet"]);
        run(&fixture.superproject, &["add", "libs/two"]);
    }
    run(&fixture.superproject, &["commit", "--quiet", "-m", "super three"]);
    for copy in [&oracle, &ours] {
        let mut arguments = vec!["pull", "--quiet", "--ff-only"];
        if shape.no_recurse {
            arguments.push("--no-recurse-submodules");
        }
        run_with(&NO_SYSTEM, copy, &arguments);
        prepare(copy);
    }
    Moved { fixture, oracle, ours }
}

/// Git, run in `copy` (which must be under the temporary folder): whether it worked, and what it said on standard error.
fn try_git(copy: &Path, args: &[&str]) -> (bool, String) {
    let temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
    let inside = std::fs::canonicalize(copy).is_ok_and(|path| path.starts_with(&temp));
    assert!(inside, "{} is outside the temporary folder", copy.display());
    let output = common::command()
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
        crate::common::write_hook(git_dir.join("hooks").join(hook), body).unwrap();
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
    common::in_git_order(events, "")
}

#[test]
fn update_runs_the_hooks_of_the_move_as_git_does() {
    common::require_git_at_least(2, 56); // the hook calls are those of Git 2.56 (`preparing` first)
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

/// N10: a `post-checkout` hook of the submodule that fails. The move is done by then (HEAD, index and files are the new
/// ones); Git's `submodule update` prints the hook's output and exits 1, with the submodule left moved.
#[test]
fn update_with_a_failing_post_checkout_hook_leaves_the_move_and_fails_as_git_does() {
    let m = moved("sm_update_hook_fails", false, |_| {});
    let modules = |copy: &Path| copy.join(".git/modules/libs/lib");
    for copy in [&m.oracle, &m.ours] {
        std::fs::create_dir_all(modules(copy).join("hooks")).unwrap();
        crate::common::write_hook(
            modules(copy).join("hooks/post-checkout"),
            "#!/bin/sh\necho 'post-checkout says no' >&2\nexit 3\n",
        )
        .unwrap();
    }
    let (worked, said) = git_update(&m.oracle, &["--", "libs/lib"]);
    println!("Git: worked {worked}: {said}");
    assert!(!worked, "the hook's failure fails Git's update");
    let git = native_with_shell();
    let error = git
        .check_out_recorded_submodules(&location(&git, &m.ours), &["libs/lib".to_string()], None, &Cancel::new())
        .expect_err("the engine fails too");
    println!("ours: {error:#}");
    let failed = error.downcast_ref::<sgd_core::GitError>().expect("a Git-style error");
    assert_eq!(failed.exit_code, 1, "{error:#}");
    assert!(format!("{error:#}").contains("post-checkout says no"), "{error:#}");
    assert_twins(&m.oracle, &m.ours);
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

// ---- the review of T7b2: S1 to S7 ------------------------------------------------------------------------------------

/// A junction (Windows) or a symbolic link (elsewhere) at `link` that leads to the folder `target`.
fn link_folder(link: &Path, target: &Path) {
    #[cfg(windows)]
    {
        let plain = |path: &Path| PathBuf::from(path.to_string_lossy().replace('/', "\\"));
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(plain(link))
            .arg(plain(target))
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "mklink /J");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).unwrap();
    }
}

/// The library's own submodule is set to `update = rebase` and sits on a branch.
fn nested_on_a_branch_that_rebases(copy: &Path) {
    let library = copy.join("libs/lib");
    run(&library, &["config", "submodule.deep/inner.update", "rebase"]);
    run(&library.join("deep/inner"), &["checkout", "--quiet", "-b", "work"]);
}

/// S1: the superproject's new commit moves the library, whose new commit moves its own submodule, which is set to
/// `update = rebase`. Git moves the library and rebases the nested submodule's branch (HEAD stays on `work`). The engine
/// cannot rebase: it declines by name, and it does so before the library moved (what the nested submodule is recorded at
/// is read from the tree the library moves to, not from its index, which says nothing yet), so nothing is half done.
#[test]
fn a_nested_submodule_that_would_be_rebased_is_declined_before_anything_moves() {
    let m = moved("sm_s1_rebase", true, nested_on_a_branch_that_rebases);
    let (worked, said) = git_update(&m.oracle, &["--", "libs/lib"]);
    assert!(worked, "{said}");
    let nested = |copy: &Path| copy.join("libs/lib/deep/inner");
    assert_eq!(
        run(&nested(&m.oracle), &["symbolic-ref", "HEAD"]).trim(),
        "refs/heads/work",
        "Git rebases the branch and stays on it"
    );
    let state = |copy: &Path| {
        (
            files_of(copy),
            run(&copy.join("libs/lib"), &["rev-parse", "HEAD"]),
            run(&nested(copy), &["rev-parse", "HEAD", "work"]),
            run(&nested(copy), &["symbolic-ref", "HEAD"]),
        )
    };
    let before = state(&m.ours);
    let git = native();
    let error = git
        .check_out_recorded_submodules(&location(&git, &m.ours), &["libs/lib".to_string()], None, &Cancel::new())
        .expect_err("the engine does not rebase");
    let said = format!("{error:#}");
    assert!(sgd_core::unsupported(&error).is_some() && said.contains("deep/inner"), "{said}");
    assert_eq!(before, state(&m.ours), "something moved before the refusal");
    drop(m.fixture);
}

/// The same setting where nothing has to move (the nested submodule is at the recorded commit already) is no reason to
/// decline: Git does nothing for it, and so does the engine, whose result is Git's.
#[test]
fn a_rebasing_nested_submodule_that_is_at_its_recorded_commit_is_left_alone_as_git_leaves_it() {
    let m = moved("sm_s1_at_recorded", false, nested_on_a_branch_that_rebases);
    let (worked, said) = git_update(&m.oracle, &["--", "libs/lib"]);
    assert!(worked, "{said}");
    let git = native();
    git.check_out_recorded_submodules(&location(&git, &m.ours), &["libs/lib".to_string()], None, &Cancel::new())
        .expect("the engine updates the library");
    assert_twins(&m.oracle, &m.ours);
    assert_eq!(
        run(&m.ours.join("libs/lib/deep/inner"), &["symbolic-ref", "HEAD"]).trim(),
        "refs/heads/work",
        "the nested submodule stays on its branch"
    );
    drop(m.fixture);
}

/// S2: a submodule that is refused does not stop the update. Git refuses `libs/lib` (a local change the move would
/// replace), moves `libs/two`, and exits 1; the engine says the same and moves `libs/two` too.
#[test]
fn the_update_goes_on_past_a_submodule_it_refuses_as_git_does() {
    let dirty = |copy: &Path| std::fs::write(copy.join("libs/lib/lib.txt"), "mine\n").unwrap();
    let m = moved_with("sm_s2_goes_on", &Shape { two: true, ..Shape::default() }, dirty);
    let (worked, said) = git_update(&m.oracle, &[]);
    assert!(!worked, "Git refuses libs/lib: {said}");
    let recorded = run(&m.ours, &["rev-parse", "HEAD:libs/two"]);
    assert_eq!(
        run(&m.oracle.join("libs/two"), &["rev-parse", "HEAD"]).trim(),
        recorded.trim(),
        "Git moved libs/two past the refused one"
    );
    let lib_before = run(&m.ours.join("libs/lib"), &["rev-parse", "HEAD"]);
    let git = native();
    let error = git
        .check_out_recorded_submodules(&location(&git, &m.ours), &[], None, &Cancel::new())
        .expect_err("libs/lib is refused");
    let ours = format!("{error:#}");
    assert!(
        ours.contains("Your local changes to the following files would be overwritten by checkout:\n\tlib.txt\n"),
        "{ours}"
    );
    for line in ours.lines().filter(|line| !line.is_empty()) {
        assert!(said.contains(line), "Git did not say `{line}`:\n{said}\nthe engine said\n{ours}");
    }
    assert_eq!(run(&m.ours.join("libs/two"), &["rev-parse", "HEAD"]).trim(), recorded.trim(), "libs/two was not moved");
    assert_eq!(run(&m.ours.join("libs/lib"), &["rev-parse", "HEAD"]), lib_before, "the refused one moved");
    assert_eq!(std::fs::read_to_string(m.ours.join("libs/lib/lib.txt")).unwrap(), "mine\n");
    assert_eq!(
        std::fs::read_to_string(m.oracle.join("libs/two/two.txt")).unwrap(),
        std::fs::read_to_string(m.ours.join("libs/two/two.txt")).unwrap()
    );
    drop(m.fixture);
}

/// S3: a failed initialize of a library that has a submodule of its own takes back the nested submodule's empty folder as
/// well, and the next initialize works (it used to stop at "destination path ... already exists and is not an empty
/// directory").
#[test]
fn a_failed_initialize_of_a_library_with_a_submodule_of_its_own_takes_back_the_nested_folder() {
    let fixture = fixture("sm_s3_nested_undo");
    let ours = fixture.copy("ours");
    let git = native();
    let library = ours.join("libs/lib");
    let entries = |path: &Path| std::fs::read_dir(path).map(|entries| entries.count()).unwrap_or(0);
    assert_eq!(entries(&library), 0, "the folder of the submodule starts empty");
    sgd_core::native_write::set_failpoint(Some(Box::new(|name| (name == "worktree:index").then_some(false))));
    let outcome = git.initialize_submodules(&location(&git, &ours), &["libs/lib".to_string()], None, &Cancel::new());
    sgd_core::native_write::set_failpoint(None);
    let error = outcome.expect_err("the checkout of the library failed at its index");
    let said = format!("{error:#}");
    assert!(!said.contains("left in place"), "something was left behind: {said}");
    assert_eq!(entries(&library), 0, "the library's folder is not empty again: {said}");
    git.initialize_submodules(&location(&git, &ours), &["libs/lib".to_string()], None, &Cancel::new())
        .expect("the next initialize works");
    assert!(ours.join("libs/lib/deep/inner/inner.txt").is_file(), "the nested submodule is checked out");
}

/// S7: a panic (the process dying, here) in the first checkout of a new submodule is taken back like a failure; before, the
/// repository stayed with its HEAD at the recorded commit and the next initialize found nothing to do.
#[test]
fn a_panic_in_the_first_checkout_of_a_new_submodule_is_taken_back_and_the_next_initialize_works() {
    let fixture = fixture("sm_s7_panic");
    let ours = fixture.copy("ours");
    let git = native();
    sgd_core::native_write::set_failpoint(Some(Box::new(|name| (name == "worktree:writes").then_some(true))));
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        git.initialize_submodules(&location(&git, &ours), &["libs/lib".to_string()], None, &Cancel::new())
    }));
    sgd_core::native_write::set_failpoint(None);
    let result = outcome.expect("the panic is an error of the call");
    assert!(result.is_err(), "the checkout stopped");
    assert!(!ours.join("libs/lib/.git").exists(), "the half-made submodule is still there");
    git.initialize_submodules(&location(&git, &ours), &["libs/lib".to_string()], None, &Cancel::new())
        .expect("the next initialize works");
    assert!(ours.join("libs/lib/lib.txt").is_file(), "the second initialize wrote nothing");
    assert!(ours.join("libs/lib/deep/inner/inner.txt").is_file());
}

/// `git submodule deinit`, or somebody's hand, empties the folder of a submodule, and its repository stays, with its index.
/// Initialize and Update write every file again, whether that repository is at the recorded commit or at another. Where
/// the folder still has its `.git` file, Git leaves the deleted files deleted.
#[test]
fn a_submodule_whose_folder_was_emptied_gets_its_files_back_where_git_gives_them_back() {
    for (how, init) in [
        ("deinit", true),
        ("contents", true),
        ("contents", false),
        ("folder", false),
        ("files", true),
        ("files", false),
    ] {
        for moved in [false, true] {
            let fixture = fixture(&format!("sm_emptied_{how}_{init}_{moved}"));
            let (oracle, ours) = (fixture.copy("oracle"), fixture.copy("ours"));
            let update = ["submodule", "--quiet", "update", "--recursive", "--", "libs/lib"];
            let first = ["submodule", "--quiet", "update", "--init", "--recursive", "--", "libs/lib"];
            for copy in [&oracle, &ours] {
                run_with(&NO_SYSTEM, copy, &first);
                let folder = copy.join("libs/lib");
                if moved {
                    run(&folder, &["checkout", "--quiet", "HEAD~1"]);
                }
                match how {
                    "deinit" => drop(run(copy, &["submodule", "--quiet", "deinit", "--force", "libs/lib"])),
                    "files" => std::fs::remove_file(folder.join("lib.txt")).unwrap(),
                    _ => std::fs::remove_dir_all(&folder).unwrap(),
                }
                if how == "contents" {
                    std::fs::create_dir(&folder).unwrap();
                }
                assert!(!folder.join("lib.txt").exists());
            }
            run_with(&NO_SYSTEM, &oracle, if init { &first } else { &update });
            let git = native();
            let (at, paths) = (location(&git, &ours), ["libs/lib".to_string()]);
            let result = if init {
                git.initialize_submodules(&at, &paths, None, &Cancel::new())
            } else {
                git.check_out_recorded_submodules(&at, &paths, None, &Cancel::new())
            };
            result.unwrap_or_else(|error| panic!("{how}, init {init}, moved {moved}: {error:#}"));
            assert_eq!(oracle.join("libs/lib/lib.txt").is_file(), how != "files", "{how}, init {init}, moved {moved}");
            println!("{how}, init {init}, moved {moved}");
            assert_twins(&oracle, &ours);
        }
    }
}

/// Somebody put a file of their own into the emptied folder, with the name of a tracked one. Git's checkout replaces it. The
/// engine refuses by the folder's name, and the file and the repository stay as they are.
#[test]
fn a_file_put_into_an_emptied_submodule_folder_is_never_replaced() {
    for init in [true, false] {
        let fixture = fixture(&format!("sm_emptied_own_{init}"));
        let (oracle, ours) = (fixture.copy("oracle"), fixture.copy("ours"));
        let update = ["submodule", "--quiet", "update", "--init", "--", "libs/lib"];
        for copy in [&oracle, &ours] {
            run_with(&NO_SYSTEM, copy, &update);
            std::fs::remove_dir_all(copy.join("libs/lib")).unwrap();
            fixture.sandbox.write(copy, "libs/lib/lib.txt", "mine\n");
        }
        run_with(&NO_SYSTEM, &oracle, &update);
        assert_ne!(std::fs::read(oracle.join("libs/lib/lib.txt")).unwrap(), b"mine\n", "Git kept it");
        let modules = ours.join(".git/modules/libs/lib");
        let before = (files_of(&ours), files_of(&modules));
        let git = native();
        let (at, paths) = (location(&git, &ours), ["libs/lib".to_string()]);
        let result = if init {
            git.initialize_submodules(&at, &paths, None, &Cancel::new())
        } else {
            git.check_out_recorded_submodules(&at, &paths, None, &Cancel::new())
        };
        let error = format!("{:#}", result.unwrap_err());
        assert!(error.contains("libs/lib' already exists and is not an empty directory"), "{error}");
        assert_eq!((files_of(&ours), files_of(&modules)), before, "init {init}");
    }
}

/// The hooks of the repository that `deinit` kept run for that checkout as for Git's, and a `post-checkout` that fails is
/// an error after which the files stay.
#[test]
fn the_files_of_an_emptied_submodule_come_back_with_the_hooks_git_runs() {
    common::require_git_at_least(2, 56); // the hook calls are those of Git 2.56 (`preparing` first)
    for fails in [false, true] {
        let fixture = fixture(&format!("sm_emptied_hooks_{fails}"));
        let (oracle, ours) = (fixture.copy("oracle"), fixture.copy("ours"));
        let modules = |copy: &Path| copy.join(".git/modules/libs/lib");
        let update = ["submodule", "--quiet", "update", "--init", "--", "libs/lib"];
        for copy in [&oracle, &ours] {
            run_with(&NO_SYSTEM, copy, &update);
            run(copy, &["submodule", "--quiet", "deinit", "--force", "libs/lib"]);
            install_hook_log(&modules(copy));
            if fails {
                common::write_hook(modules(copy).join("hooks/post-checkout"), "#!/bin/sh\necho no >&2\nexit 1\n")
                    .unwrap();
            }
        }
        let (worked, said) = git_update(&oracle, &["--init", "--", "libs/lib"]);
        let git = native_with_shell();
        let result = git.initialize_submodules(&location(&git, &ours), &["libs/lib".to_string()], None, &Cancel::new());
        assert_eq!((worked, result.is_ok()), (!fails, !fails), "{said}\n{result:?}");
        assert_eq!(hook_events(&modules(&ours)), hook_events(&modules(&oracle)), "the hooks differ (right: Git's)");
        for copy in [&oracle, &ours] {
            assert!(copy.join("libs/lib/lib.txt").is_file() && copy.join("libs/lib/.git").is_file(), "fails {fails}");
        }
    }
}

/// S5: a move to a commit with the same tree changes no file, but Git writes its index and runs `post-index-change`.
#[test]
fn a_move_to_a_commit_with_the_same_tree_runs_the_index_hook_as_git_does() {
    common::require_git_at_least(2, 56); // the hook calls are those of Git 2.56 (`preparing` first)
    let m = moved_with("sm_s5_same_tree", &Shape { same_tree: true, ..Shape::default() }, |_| {});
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
    assert!(oracle.iter().any(|event| event.starts_with("post-index-change")), "Git ran no index hook: {oracle:?}");
    assert_eq!(oracle, ours, "the hooks differ");
    drop(m.fixture);
}

/// S6: a hook that was told `prepared` is told `aborted` when the checkout dies after it (a panic at the move of HEAD).
#[test]
fn a_panic_after_prepared_tells_the_hook_aborted() {
    let m = moved("sm_s6_panic", false, |_| {});
    let modules = m.ours.join(".git/modules/libs/lib");
    install_hook_log(&modules);
    let git = native_with_shell();
    sgd_core::native_write::set_failpoint(Some(Box::new(|name| (name == "submodule:head").then_some(true))));
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        git.check_out_recorded_submodules(&location(&git, &m.ours), &["libs/lib".to_string()], None, &Cancel::new())
    }));
    sgd_core::native_write::set_failpoint(None);
    assert!(outcome.is_err(), "the panic went on");
    let events = hook_events(&modules);
    let transactions: Vec<&String> = events.iter().filter(|event| event.starts_with("reference-transaction")).collect();
    assert_eq!(transactions.len(), 3, "{events:?}");
    assert!(transactions[0].starts_with("reference-transaction preparing"), "{events:?}");
    assert!(transactions[1].starts_with("reference-transaction prepared"), "{events:?}");
    assert!(transactions[2].starts_with("reference-transaction aborted"), "{events:?}");
    drop(m.fixture);
}

/// S4: a file the writer could not write (another program put a link in the way between the proof and the write) is no
/// success: the update says which file is missing. Nothing is written through the link.
#[test]
fn a_file_the_update_could_not_write_is_named_and_nothing_is_written_through_a_link() {
    let m = moved("sm_s4_notice", false, |_| {});
    let outside = m.fixture.sandbox.path(&["outside"]);
    std::fs::create_dir_all(&outside).unwrap();
    let docs = m.ours.join("libs/lib/docs");
    let (link, target) = (docs.clone(), outside.clone());
    let mut made = false;
    sgd_core::native_write::set_failpoint(Some(Box::new(move |name| {
        if name == "worktree:writes" && !made {
            made = true;
            link_folder(&link, &target);
        }
        None
    })));
    let git = native();
    let outcome =
        git.check_out_recorded_submodules(&location(&git, &m.ours), &["libs/lib".to_string()], None, &Cancel::new());
    sgd_core::native_write::set_failpoint(None);
    let error = outcome.expect_err("a file is missing");
    let said = format!("{error:#}");
    assert!(said.contains("docs/new.txt") || said.contains("docs\\new.txt"), "{said}");
    assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0, "something was written through the link");
    drop(m.fixture);
}

/// After a killed add or initialize the app takes its own `.git` file out of the submodule's folder, but not one behind a link
/// that is on the way to the folder by now.
#[test]
fn what_a_killed_add_or_initialize_left_is_not_taken_away_behind_a_link() {
    use sgd_core::native_write::lock_owner::{host_name, process_start};
    let me = std::process::id();
    let mark = format!(
        "sgd-owner 1\nhost {}\npid {me}\nstart {}\nnonce 00112233445566778899aabbccddeeff\n",
        host_name().unwrap_or("-".into()),
        process_start(me).map_or("-".into(), |start| start.to_string())
    );
    let mut wrong = Vec::new();
    for (adds, begun) in [(false, false), (false, true), (true, false), (true, true)] {
        let case = format!("add {adds}, only begun {begun}");
        let fixture = fixture("sm_left_behind_a_link");
        let copy = fixture.copy("ours");
        let git = native();
        let address = text(&fixture.sandbox.path(&["lib"]));
        let folder = if adds { "deep/second" } else { "libs/lib" };
        let run_it = || match adds {
            true => git.add_submodule(&location(&git, &copy), &address, folder, None, None, &Cancel::new()).map(|_| ()),
            false => git
                .initialize_submodules(&location(&git, &copy), &[folder.to_string()], None, &Cancel::new())
                .map(|_| ()),
        };
        run_it().unwrap_or_else(|error| panic!("{case}: {error:#}"));
        if adds {
            run(&copy, &["rm", "--quiet", "--cached", folder]);
            run(&copy, &["checkout", "--quiet", "HEAD", "--", ".gitmodules"]);
        }
        let gitdir = copy.join(".git/modules").join(folder);
        std::fs::write(gitdir.join(if adds { "sgd-adding" } else { "sgd-initializing" }), &mark).unwrap();
        let pointer = std::fs::read(copy.join(folder).join(".git")).unwrap();
        let (top, last) = folder.split_once('/').unwrap();
        std::fs::remove_dir_all(copy.join(top)).unwrap();
        let outside = fixture.sandbox.path(&["outside"]);
        let name = if begun { format!(".git.sgd-{me}-0") } else { ".git".to_string() };
        let bytes = if begun { &pointer[..9] } else { &pointer[..] };
        std::fs::create_dir_all(outside.join(last)).unwrap();
        std::fs::write(outside.join(last).join(&name), bytes).unwrap();
        link_folder(&copy.join(top), &outside);
        let result = run_it();
        if std::fs::read(outside.join(last).join(&name)).ok().as_deref() != Some(bytes) {
            wrong.push(format!("{case}: {result:?}"));
            continue;
        }
        assert_eq!(std::fs::read_dir(outside.join(last)).unwrap().count(), 1, "{case}: {result:?}");
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A new submodule with a file that could not be written is added, and the file is named.
#[cfg(unix)]
#[test]
fn a_file_that_a_new_submodule_lacks_is_named() {
    let fixture = fixture("sm_add_unwritten");
    let copy = fixture.copy("ours");
    let outside = fixture.sandbox.path(&["outside"]);
    std::fs::create_dir_all(&outside).unwrap();
    let inner = fixture.sandbox.path(&["inner"]);
    fixture.sandbox.write(&inner, "docs/new.txt", "new\n");
    fixture.sandbox.commit(&inner, "inner two");
    let (link, target) = (copy.join("second/docs"), outside.clone());
    let mut made = false;
    sgd_core::native_write::set_failpoint(Some(Box::new(move |name| {
        if name == "worktree:writes" && !made {
            made = true;
            link_folder(&link, &target);
        }
        None
    })));
    let git = native();
    let told = git.add_submodule(&location(&git, &copy), &text(&inner), "second", None, None, &Cancel::new());
    sgd_core::native_write::set_failpoint(None);
    let told = told.unwrap().join("\n");
    assert!(told.contains("docs/new.txt"), "{told}");
    assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0, "something was written through the link");
}

/// N4: a hook of the library that refuses `prepared` for the move of its HEAD stops the update with exit code 128, as
/// Git's checkout dies there: `libs/two`, which comes after it, is not moved in either.
#[test]
fn a_hook_that_refuses_the_move_of_a_submodule_s_head_stops_the_update_with_128_as_git_does() {
    common::require_git_at_least(2, 56);
    let refuse = |copy: &Path| {
        let hooks = copy.join(".git/modules/libs/lib/hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        crate::common::write_hook(
            hooks.join("reference-transaction"),
            "#!/bin/sh\n[ \"$1\" = prepared ] && exit 1\nexit 0\n",
        )
        .unwrap();
    };
    let m = moved_with("sm_n4_hook_refuses", &Shape { two: true, ..Shape::default() }, refuse);
    let (worked, said) = git_update(&m.oracle, &[]);
    assert!(!worked, "Git: {said}");
    let recorded = run(&m.ours, &["rev-parse", "HEAD:libs/two"]);
    assert_ne!(
        run(&m.oracle.join("libs/two"), &["rev-parse", "HEAD"]).trim(),
        recorded.trim(),
        "Git moved libs/two past the refused one"
    );
    let before = run(&m.ours.join("libs/two"), &["rev-parse", "HEAD"]);
    let git = native_with_shell();
    let error = git
        .check_out_recorded_submodules(&location(&git, &m.ours), &[], None, &Cancel::new())
        .expect_err("the hook refuses");
    let code = error.downcast_ref::<sgd_core::GitError>().map(|git| git.exit_code);
    assert_eq!(code, Some(128), "{error:#}");
    assert!(sgd_core::native_write::hook_failed(&error).is_some(), "the hook is named: {error:#}");
    assert_eq!(run(&m.ours.join("libs/two"), &["rev-parse", "HEAD"]), before, "libs/two was moved past the refusal");
    drop(m.fixture);
}

/// N5: the library's new commit sets `update = rebase` for its own submodule, which has to move and is on a branch. Git
/// rebases it. The engine reads the setting from the commit the library moves to, and declines before anything moves.
#[test]
fn an_update_setting_that_the_new_gitmodules_of_the_library_brings_is_declined_before_anything_moves() {
    let on_a_branch = |copy: &Path| {
        run(&copy.join("libs/lib/deep/inner"), &["checkout", "--quiet", "-b", "work"]);
    };
    let shape = Shape { advance_inner: true, rebase_in_modules: true, ..Shape::default() };
    let m = moved_with("sm_n5_new_modules", &shape, on_a_branch);
    let (worked, said) = git_update(&m.oracle, &["--", "libs/lib"]);
    assert!(worked, "{said}");
    let nested = |copy: &Path| copy.join("libs/lib/deep/inner");
    let state = |copy: &Path| {
        (
            files_of(copy),
            run(&copy.join("libs/lib"), &["rev-parse", "HEAD"]),
            run(&nested(copy), &["rev-parse", "HEAD", "work"]),
            run(&nested(copy), &["symbolic-ref", "HEAD"]),
        )
    };
    let before = state(&m.ours);
    let git = native();
    let error = git
        .check_out_recorded_submodules(&location(&git, &m.ours), &["libs/lib".to_string()], None, &Cancel::new())
        .expect_err("the engine does not rebase");
    let said = format!("{error:#}");
    assert!(sgd_core::unsupported(&error).is_some() && said.contains("deep/inner"), "{said}");
    assert_eq!(before, state(&m.ours), "something moved before the refusal");
    drop(m.fixture);
}

/// N6: the library's new commit is not fetched yet. What the library's submodule would be recorded at cannot be told, and
/// the refusal says that, instead of claiming it is not at the recorded commit. Nothing moves.
#[test]
fn a_library_commit_that_is_not_fetched_yet_is_named_as_the_reason_for_declining() {
    let shape = Shape { advance_inner: true, no_recurse: true, ..Shape::default() };
    let m = moved_with("sm_n6_not_fetched", &shape, nested_on_a_branch_that_rebases);
    let before = (files_of(&m.ours), run(&m.ours.join("libs/lib"), &["rev-parse", "HEAD"]));
    let git = native();
    let error = git
        .check_out_recorded_submodules(&location(&git, &m.ours), &["libs/lib".to_string()], None, &Cancel::new())
        .expect_err("the engine does not rebase");
    let said = format!("{error:#}");
    assert!(sgd_core::unsupported(&error).is_some() && said.contains("not fetched yet"), "{said}");
    assert_eq!(before, (files_of(&m.ours), run(&m.ours.join("libs/lib"), &["rev-parse", "HEAD"])));
    drop(m.fixture);
}

/// N9: the library's new commit is not fetched yet and a `reference-transaction` hook of the library refuses the fetch's
/// reference updates. Git's `submodule update` fetches, then (when the commit is still missing) asks for the commit itself
/// (no reference is updated by that); the engine ends the same way, with the same result in the folders.
#[test]
fn a_fetch_into_the_library_that_its_hook_refuses_ends_as_git_ends() {
    for only_remote_branches in [true, false] {
        a_hook_refuses_the_library_fetch(only_remote_branches);
    }
}

fn a_hook_refuses_the_library_fetch(only_remote_branches: bool) {
    let refuse = |copy: &Path| {
        let hooks = copy.join(".git/modules/libs/lib/hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        crate::common::write_hook(
            hooks.join("reference-transaction"),
            format!(
                "#!/bin/sh\ninput=$(cat)\nif [ \"$1\" = preparing ]; then {check}; fi\n",
                check = if only_remote_branches {
                    "case \"$input\" in *refs/remotes/*) echo 'hook says no' >&2; exit 1;; esac"
                } else {
                    "echo 'hook says no' >&2; exit 1"
                }
            ),
        )
        .unwrap();
    };
    let shape = Shape { no_recurse: true, ..Shape::default() };
    let m = moved_with(&format!("sm_n9_hook_refuses_fetch_{only_remote_branches}"), &shape, refuse);
    let (worked, said) = git_update(&m.oracle, &["--", "libs/lib"]);
    println!("Git: worked {worked}: {said}");
    let before = (files_of(&m.ours), run(&m.ours.join("libs/lib"), &["rev-parse", "HEAD"]));
    let git = native_with_shell();
    let result =
        git.check_out_recorded_submodules(&location(&git, &m.ours), &["libs/lib".to_string()], None, &Cancel::new());
    println!("ours: {result:?}");
    // The engine cannot ask for a commit by its id; it refuses by name, and the folders are as they were
    let error = result.expect_err("the engine does not go on after a refused fetch");
    assert!(sgd_core::unsupported(&error).is_some(), "{error:#}");
    assert_eq!(before, (files_of(&m.ours), run(&m.ours.join("libs/lib"), &["rev-parse", "HEAD"])), "something moved");
    drop(m.fixture);
}

/// N7: a refusal inside the library's own submodule names the path from the superproject and then says that the update
/// could not recurse into the library, as Git does.
#[test]
fn a_nested_refusal_names_the_path_from_the_superproject_as_git_does() {
    let dirty = |copy: &Path| std::fs::write(copy.join("libs/lib/deep/inner/inner.txt"), "mine\n").unwrap();
    let shape = Shape { advance_inner: true, ..Shape::default() };
    let m = moved_with("sm_n7_nested_path", &shape, dirty);
    let (worked, said) = git_update(&m.oracle, &["--", "libs/lib"]);
    assert!(!worked, "Git refuses: {said}");
    let git = native();
    let error = git
        .check_out_recorded_submodules(&location(&git, &m.ours), &["libs/lib".to_string()], None, &Cancel::new())
        .expect_err("the nested submodule is refused");
    let ours = format!("{error:#}");
    assert!(ours.contains("submodule path 'libs/lib/deep/inner'"), "{ours}");
    assert!(ours.contains("Failed to recurse into submodule path 'libs/lib'"), "{ours}");
    for line in ours.lines().filter(|line| !line.is_empty()) {
        assert!(said.contains(line), "Git did not say `{line}`:\n{said}\nthe engine said\n{ours}");
    }
    drop(m.fixture);
}

/// G3 H2: a file another program makes in the new submodule's folder while its clone runs, at a path the submodule tracks, is
/// refused by the first checkout ("untracked working tree files would be overwritten") and is still there afterwards: the
/// take-back removes what the engine wrote, never what the proof refused.
#[test]
fn a_file_made_during_the_clone_survives_the_take_back() {
    let fixture = fixture("sm_race_survives");
    let ours = fixture.copy("ours");
    let git = native();
    let library = ours.join("libs/lib");
    let theirs = library.join("lib.txt");
    let made = std::cell::Cell::new(false);
    let progress = |_: sgd_core::Progress| {
        if !made.get() && library.is_dir() {
            std::fs::write(&theirs, "work of another program\n").unwrap();
            made.set(true);
        }
    };
    let error = git
        .initialize_submodules(&location(&git, &ours), &["libs/lib".to_string()], Some(&progress), &Cancel::new())
        .expect_err("an untracked file is in the way");
    assert!(made.get(), "the file was never made");
    assert!(format!("{error:#}").contains("would be overwritten"), "{error:#}");
    assert_eq!(std::fs::read_to_string(&theirs).ok().as_deref(), Some("work of another program\n"), "{error:#}");
}

/// G3 L3: an add whose index save fails takes back what it made, and leaves a file it did not make (made by another program in the
/// new folder at a path the submodule does not track).
#[test]
fn a_failed_add_leaves_a_file_it_did_not_make() {
    let fixture = fixture("sm_add_keeps_other");
    let ours = fixture.copy("ours");
    let inner = text(&fixture.sandbox.path(&["inner"]));
    let git = native();
    let folder = ours.join("libs").join("extra");
    let note = folder.join("notes-from-another-program.txt");
    let made = std::cell::Cell::new(false);
    let progress = |_: sgd_core::Progress| {
        if !made.get() {
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(&note, "mine\n").unwrap();
            // the index is taken by another writer while the clone runs, so the add stops after its files are written
            std::fs::write(ours.join(".git").join("index.lock"), "").unwrap();
            made.set(true);
        }
    };
    let result = git.add_submodule(&location(&git, &ours), &inner, "libs/extra", None, Some(&progress), &Cancel::new());
    let _ = std::fs::remove_file(ours.join(".git").join("index.lock"));
    let error = result.expect_err("the add stops");
    assert!(made.get(), "the file was never made");
    assert_eq!(std::fs::read_to_string(&note).ok().as_deref(), Some("mine\n"), "{error:#}");
    assert!(!folder.join("inner.txt").exists(), "what the call wrote is taken back");
}

/// The next commit's `.gitmodules`; None when it has none or cannot be made.
fn next_gitmodules(copy: &Path) -> Option<String> {
    let answer = |args: &[&str]| {
        let output = common::command().current_dir(copy).args(args).output().unwrap();
        output.status.success().then(|| String::from_utf8_lossy(&output.stdout).into_owned())
    };
    let tree = answer(&["write-tree"])?;
    answer(&["cat-file", "blob", &format!("{}:.gitmodules", tree.trim())])
}

/// The settings, the file, the index, the folders with repositories, and what the next commit has.
fn standing_of(copy: &Path) -> [String; 5] {
    let file = |name: &str| read(&copy.join(name)).map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
    [
        format!("{:?}", file(".git/config")),
        format!("{:?}", file(".gitmodules")),
        run(copy, &["ls-files", "--stage"]),
        format!("{:?}", ["another", ".git/modules/another"].map(|name| copy.join(name).exists())),
        format!("{:?}", next_gitmodules(copy)),
    ]
}

/// Without `.gitmodules` on the disk the new section would stand alone, and the next commit would lose the addresses of the
/// other submodules. Git refuses that before the clone, and so does the engine. In conflict Git goes on and records it as
/// resolved; the engine refuses (a known difference).
#[test]
fn add_never_loses_the_sections_of_the_other_submodules() {
    let conflict = |copy: &Path| {
        let blob = run(copy, &["rev-parse", ":.gitmodules"]);
        run(copy, &["update-index", "--force-remove", ".gitmodules"]);
        let lines: String = (1..=3).map(|stage| format!("100644 {} {stage}\t.gitmodules\n", blob.trim())).collect();
        common::run_input(copy, &lines, &["update-index", "--index-info"]);
    };
    let missing = |copy: &Path| std::fs::remove_file(copy.join(".gitmodules")).unwrap();
    type Prepare<'a> = &'a dyn Fn(&Path);
    let cases: [(&str, Prepare, bool, &str); 6] = [
        ("missing", &|_| (), true, "make sure that the .gitmodules file is in the working tree"),
        (
            "its deletion is staged",
            &|copy| _ = run(copy, &["rm", "--quiet", "--cached", ".gitmodules"]),
            true,
            "Its deletion is staged",
        ),
        (
            "missing and marked skip-worktree",
            &|copy| _ = run(copy, &["update-index", "--skip-worktree", ".gitmodules"]),
            true,
            "make sure that the .gitmodules file is in the working tree",
        ),
        ("in conflict and missing", &conflict, true, "It is in conflict"),
        ("in conflict", &conflict, false, "is in conflict"),
        ("only in the index", &|copy| _ = run(copy, &["update-ref", "-d", "HEAD"]), true, "Bring the file back"),
    ];
    for (name, prepare, goes, words) in cases {
        let fixture = fixture_with(&format!("add_sections_{}", name.replace(' ', "_")), true);
        let twins = ["oracle", "ours"].map(|side| fixture.copy(side));
        let [oracle, ours] = &twins;
        for copy in &twins {
            prepare(copy);
            if goes {
                missing(copy);
            }
        }
        let address = text(&fixture.sandbox.path(&["inner"]));
        let before = [oracle, ours].map(|copy| standing_of(copy));
        let (by_git, said) =
            try_git(oracle, &["-c", "protocol.file.allow=always", "submodule", "add", &address, "another"]);
        assert_eq!(by_git, !goes, "{name}: {said}");
        if goes {
            assert!(
                said.contains("please make sure that the .gitmodules file is in the working tree"),
                "{name}: {said}"
            );
            assert_eq!(standing_of(oracle), before[0], "{name}: Git");
        } else {
            assert!(run(oracle, &["ls-files", "--unmerged"]).is_empty(), "{name}: Git records it as resolved");
        }
        let git = native();
        // (refused before anything is downloaded, not taken back afterwards)
        let was_cloned = std::rc::Rc::new(std::cell::Cell::new(false));
        let seen = was_cloned.clone();
        sgd_core::native_write::set_failpoint(Some(Box::new(move |step| {
            seen.set(seen.get() || step == "submodule-add:placed");
            None
        })));
        let answer = git.add_submodule(&location(&git, ours), &address, "another", None, None, &Cancel::new());
        sgd_core::native_write::set_failpoint(None);
        assert!(!was_cloned.get(), "{name}: it was cloned first");
        let error = format!("{:#}", answer.expect_err(name));
        assert!(error.contains(words), "{name}: {error}");
        assert_eq!(standing_of(ours), before[1], "{name}");
        assert!(!ours.join("another").exists(), "{name}");
    }
}

/// The file goes while the clone runs: what was made is taken back.
#[test]
fn add_looks_for_gitmodules_again_after_the_clone() {
    let fixture = fixture_with("add_sections_later", true);
    let ours = fixture.copy("ours");
    let file = ours.join(".gitmodules");
    let (gone, was) = (file.clone(), std::fs::read(&file).unwrap());
    sgd_core::native_write::set_failpoint(Some(Box::new(move |step| {
        if step == "submodule-add:placed" {
            std::fs::remove_file(&gone).unwrap();
        }
        None
    })));
    let before = standing_of(&ours);
    let git = native();
    let address = text(&fixture.sandbox.path(&["inner"]));
    let answer = git.add_submodule(&location(&git, &ours), &address, "another", None, None, &Cancel::new());
    sgd_core::native_write::set_failpoint(None);
    let error = format!("{:#}", answer.expect_err("the file is gone"));
    assert!(error.contains("make sure that the .gitmodules file is in the working tree"), "{error}");
    assert!(!file.exists() && !ours.join("another").exists());
    assert!(!ours.join(".git/modules/another").exists());
    std::fs::write(&file, was).unwrap();
    assert_eq!(standing_of(&ours), before);
}

/// Commits everything at a fixed time: the same commit in both copies, also when a second passes between them.
fn commit_with_one_name(folder: &Path) {
    let at = "1700000000 +0000";
    run(folder, &["add", "--all"]);
    let args = ["commit", "--quiet", "--allow-empty", "-m", "a commit of its own"];
    run_with(&[("GIT_AUTHOR_DATE", at), ("GIT_COMMITTER_DATE", at)], folder, &args);
}

/// What a write to the submodule `libs/two` leaves: its address in the settings and in its own repository, its commit, and the
/// index of the superproject.
fn two_of(copy: &Path) -> [String; 4] {
    let folder = copy.join("libs/two");
    let of = |at: &Path, args: &[&str]| {
        let output = common::command().current_dir(at).args(args).output().unwrap();
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    };
    let inside = |args: &[&str]| if folder.join(".git").exists() { of(&folder, args) } else { "not there".into() };
    [
        of(copy, &["config", "--get-regexp", r"^submodule\.libs/two\."]),
        inside(&["config", "--get", "remote.origin.url"]),
        inside(&["rev-parse", "HEAD"]),
        of(copy, &["ls-files", "--stage"]),
    ]
}

/// Initialize, check out the recorded and the latest commit, and sync the address: when `.gitmodules` is not on the disk
/// they go by the index, then by the last commit, as with Git. While it is in conflict the disk may have one side's address:
/// nothing changes with either program, and the engine says why.
#[test]
fn the_writes_read_gitmodules_where_git_does_and_never_take_one_side_of_a_conflict() {
    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Write {
        Initialize,
        Recorded,
        Latest,
        Sync,
    }
    use Write::*;
    let stages = |copy: &Path, addresses: [&str; 3], was: &str| {
        let file = std::fs::read_to_string(copy.join(".gitmodules")).unwrap();
        assert!(file.contains(was), "{file}");
        let mut lines = String::new();
        for (stage, address) in (1..).zip(addresses) {
            let blob = common::run_input(copy, &file.replace(was, address), &["hash-object", "-w", "--stdin"]);
            lines += &format!("100644 {} {stage}\t.gitmodules\n", blob.trim());
        }
        run(copy, &["update-index", "--force-remove", ".gitmodules"]);
        common::run_input(copy, &lines, &["update-index", "--index-info"]);
        std::fs::write(copy.join(".gitmodules"), file.replace(was, addresses[2])).unwrap();
    };
    let cases =
        ["there", "missing", "its deletion is staged", "three addresses", "one address", "in conflict and missing"];
    for write in [Initialize, Recorded, Latest, Sync] {
        for name in cases {
            let what = format!("{write:?}, {name}");
            let fixture = fixture_with(&format!("sm_reads_{write:?}_{}", name.replace(' ', "_")), true);
            let two = fixture.sandbox.path(&["two"]);
            let other = fixture.sandbox.path(&["other"]);
            run(&fixture.sandbox.root, &["clone", "--quiet", "--no-hardlinks", &text(&two), &text(&other)]);
            let twins = ["oracle", "ours"].map(|side| fixture.copy(side));
            let allow = ["-c", "protocol.file.allow=always"];
            for copy in &twins {
                if write != Initialize {
                    run(copy, &[&allow[..], &["submodule", "--quiet", "update", "--init", "libs/two"]].concat());
                    run(&copy.join("libs/two"), &["update-ref", "refs/heads/empty", "HEAD"]);
                }
                if write == Recorded {
                    let folder = copy.join("libs/two");
                    std::fs::write(folder.join("more.txt"), "more\n").unwrap();
                    commit_with_one_name(&folder);
                }
                if write == Sync {
                    run(copy, &["config", "submodule.libs/two.url", "/elsewhere"]);
                }
                let was = text(&two);
                match name {
                    "there" => {}
                    "its deletion is staged" => drop(run(copy, &["rm", "--quiet", "--cached", ".gitmodules"])),
                    "one address" => stages(copy, [was.as_str(); 3], &was),
                    "three addresses" | "in conflict and missing" => {
                        stages(copy, ["/base", "/ours", &text(&other)], &was)
                    }
                    _ => {}
                }
                if ["missing", "its deletion is staged", "in conflict and missing"].contains(&name) {
                    std::fs::remove_file(copy.join(".gitmodules")).unwrap();
                }
            }
            if write == Latest {
                fixture.sandbox.write(&two, "newer.txt", "newer\n");
                fixture.sandbox.commit(&two, "two, newer");
            }
            let [oracle, ours] = &twins;
            let before = two_of(ours);
            let args: &[&str] = match write {
                Initialize => &["submodule", "update", "--init", "libs/two"],
                Recorded => &["submodule", "update", "libs/two"],
                Latest => &["submodule", "update", "--remote", "libs/two"],
                Sync => &["submodule", "sync", "libs/two"],
            };
            let by_git = try_git(oracle, &[&allow[..], args].concat());
            let git = native();
            let (at, one, cancel) = (location(&git, ours), ["libs/two".to_string()], Cancel::new());
            let answer = match write {
                Initialize => git.initialize_submodules(&at, &one, None, &cancel).map(drop),
                Recorded => git.check_out_recorded_submodules(&at, &one, None, &cancel).map(drop),
                Latest => git.check_out_latest_submodule(&at, "libs/two", None, &cancel).map(drop),
                Sync => git.sync_submodule_url(&at, "libs/two"),
            };
            let now = two_of(ours);
            assert_eq!(two_of(oracle), now, "{what}: Git said {by_git:?}, the engine {answer:?}");
            if name.contains("conflict") || name.contains("address") {
                let error = format!("{:#}", answer.expect_err(&what));
                assert!(error.contains(".gitmodules is in conflict"), "{what}: {error}");
                assert_eq!(now, before, "{what}");
            } else {
                answer.unwrap_or_else(|error| panic!("{what}: {error:#}"));
                assert_ne!(now, before, "{what}: something had to change");
            }
        }
    }
}

/// A submodule's own `.gitmodules`: its working folder, its index and its last commit are asked, not the superproject's. While
/// it is in conflict nothing is changed, above it neither.
#[test]
fn the_gitmodules_of_a_submodule_is_read_in_the_submodule_as_git_does() {
    let allow = ["-c", "protocol.file.allow=always"];
    for write in ["initialize", "recorded", "sync"] {
        for name in ["there", "missing", "its deletion is staged", "in conflict", "in conflict and moving"] {
            if name.ends_with("moving") && write != "recorded" {
                continue;
            }
            let what = format!("{write}, {name}");
            let fixture = fixture(&format!("sm_nested_{write}_{}", name.replace(' ', "_")));
            let inner = text(&fixture.sandbox.path(&["inner"]));
            let twins = ["oracle", "ours"].map(|side| fixture.copy(side));
            for copy in &twins {
                let init: &[&str] = &["submodule", "--quiet", "update", "--init"];
                run(copy, &[&allow[..], init, if write == "initialize" { &[] } else { &["--recursive"] }].concat());
                let lib = copy.join("libs/lib");
                if write == "recorded" {
                    let folder = lib.join("deep/inner");
                    std::fs::write(folder.join("more.txt"), "more\n").unwrap();
                    commit_with_one_name(&folder);
                }
                if write == "sync" {
                    run(copy, &["config", "submodule.libs/lib.url", "/elsewhere"]);
                    run(&lib, &["config", "submodule.deep/inner.url", "/elsewhere"]);
                }
                let file = lib.join(".gitmodules");
                let was = std::fs::read_to_string(&file).unwrap();
                match name {
                    "missing" => std::fs::remove_file(&file).unwrap(),
                    "its deletion is staged" => drop(run(&lib, &["rm", "--quiet", "-f", ".gitmodules"])),
                    "in conflict" | "in conflict and moving" => {
                        if name.ends_with("moving") {
                            // (the library itself is at another commit than the recorded one)
                            commit_with_one_name(&lib);
                        }
                        let theirs = was.replace(&inner, "/theirs");
                        let mut lines = String::new();
                        for (stage, side) in (1..).zip([&was, &was, &theirs]) {
                            let blob = common::run_input(&lib, side, &["hash-object", "-w", "--stdin"]);
                            lines += &format!("100644 {} {stage}\t.gitmodules\n", blob.trim());
                        }
                        run(&lib, &["update-index", "--force-remove", ".gitmodules"]);
                        common::run_input(&lib, &lines, &["update-index", "--index-info"]);
                        std::fs::write(&file, theirs).unwrap();
                    }
                    _ => {}
                }
            }
            let [oracle, ours] = &twins;
            let state = |copy: &Path| {
                let lib = copy.join("libs/lib");
                let folder = lib.join("deep/inner");
                let of = |at: &Path, args: &[&str]| {
                    let output = common::command().current_dir(at).args(args).output().unwrap();
                    String::from_utf8_lossy(&output.stdout).trim().to_string()
                };
                let there = folder.join(".git").exists();
                let inside = |args: &[&str]| if there { of(&folder, args) } else { "not there".to_string() };
                [
                    of(copy, &["config", "--get-regexp", r"^submodule\."]),
                    of(&lib, &["config", "--get-regexp", r"^(submodule|remote)\."]),
                    of(&lib, &["ls-files", "--stage"]),
                    inside(&["config", "--get", "remote.origin.url"]),
                    inside(&["rev-parse", "HEAD"]),
                ]
            };
            // the settings of both repositories and the superproject's own files, to the byte
            let raw = |copy: &Path| {
                let names = [".git/config", ".gitmodules", ".git/index", ".git/modules/libs/lib/config"];
                names.map(|name| read(&copy.join(name)).unwrap())
            };
            let (before, bytes) = (state(ours), raw(ours));
            let args: &[&str] = match write {
                "initialize" => &["submodule", "update", "--init", "--recursive", "libs/lib"],
                "recorded" => &["submodule", "update", "--recursive", "libs/lib"],
                _ => &["submodule", "sync", "--recursive", "libs/lib"],
            };
            let by_git = try_git(oracle, &[&allow[..], args].concat());
            let git = native();
            let (at, one, cancel) = (location(&git, ours), ["libs/lib".to_string()], Cancel::new());
            let answer = match write {
                "initialize" => git.initialize_submodules(&at, &one, None, &cancel).map(drop),
                "recorded" => git.check_out_recorded_submodules(&at, &one, None, &cancel).map(drop),
                _ => git.sync_submodule_url(&at, "libs/lib"),
            };
            let now = state(ours);
            if name.starts_with("in conflict") {
                let error = format!("{:#}", answer.expect_err(&what));
                assert!(error.contains(".gitmodules of the submodule 'libs/lib' is in conflict"), "{what}: {error}");
                assert_eq!(now, before, "{what}");
                assert!(raw(ours) == bytes, "{what}: the superproject changed");
                if !name.ends_with("moving") {
                    assert_eq!(state(oracle)[1..], before[1..], "{what}: Git leaves the submodule in it alone too");
                }
            } else {
                answer.unwrap_or_else(|error| panic!("{what}: {error:#}"));
                assert_ne!(now, before, "{what}: something had to change");
                assert_eq!(state(oracle), now, "{what}: Git said {by_git:?}");
            }
        }
    }
}

/// A link in the place of `.gitmodules` is followed by these writes, as by Git; one that leads nowhere, and a folder, declare
/// nothing.
#[cfg(unix)]
#[test]
fn the_writes_do_as_git_where_gitmodules_is_a_link_or_a_folder() {
    let allow = ["-c", "protocol.file.allow=always"];
    for write in ["initialize", "recorded", "latest", "sync"] {
        for name in ["a link", "a link to nothing", "a folder"] {
            let what = format!("{write}, {name}");
            let fixture = fixture_with(&format!("sm_link_{write}_{}", name.replace(' ', "_")), true);
            let two = fixture.sandbox.path(&["two"]);
            let twins = ["oracle", "ours"].map(|side| fixture.copy(side));
            for copy in &twins {
                if write != "initialize" {
                    run(copy, &[&allow[..], &["submodule", "--quiet", "update", "--init", "libs/two"]].concat());
                }
                if write == "recorded" {
                    let folder = copy.join("libs/two");
                    std::fs::write(folder.join("more.txt"), "more\n").unwrap();
                    commit_with_one_name(&folder);
                }
                if write == "sync" {
                    run(copy, &["config", "submodule.libs/two.url", "/elsewhere"]);
                }
                let file = copy.join(".gitmodules");
                std::fs::rename(&file, copy.join("real")).unwrap();
                match name {
                    "a link" => std::os::unix::fs::symlink("real", &file).unwrap(),
                    "a link to nothing" => std::os::unix::fs::symlink("nowhere", &file).unwrap(),
                    _ => std::fs::create_dir(&file).unwrap(),
                }
            }
            if write == "latest" {
                fixture.sandbox.write(&two, "newer.txt", "newer\n");
                fixture.sandbox.commit(&two, "two, newer");
            }
            let [oracle, ours] = &twins;
            let before = two_of(ours);
            let args: &[&str] = match write {
                "initialize" => &["submodule", "update", "--init", "libs/two"],
                "recorded" => &["submodule", "update", "libs/two"],
                "latest" => &["submodule", "update", "--remote", "libs/two"],
                _ => &["submodule", "sync", "libs/two"],
            };
            let by_git = try_git(oracle, &[&allow[..], args].concat());
            let git = native();
            let (at, one, cancel) = (location(&git, ours), ["libs/two".to_string()], Cancel::new());
            let answer = match write {
                "initialize" => git.initialize_submodules(&at, &one, None, &cancel).map(drop),
                "recorded" => git.check_out_recorded_submodules(&at, &one, None, &cancel).map(drop),
                "latest" => git.check_out_latest_submodule(&at, "libs/two", None, &cancel).map(drop),
                _ => git.sync_submodule_url(&at, "libs/two"),
            };
            let now = two_of(ours);
            assert_eq!(two_of(oracle), now, "{what}: Git said {by_git:?}, the engine {answer:?}");
            assert_eq!(now != before, name == "a link", "{what}: {answer:?}");
            assert!(name != "a folder" || answer.is_err(), "{what}: {answer:?}");
        }
    }
}
