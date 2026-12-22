//! A repository of a format the engine does not work in (SHA-256 object names, references in a reftable) that is not the
//! one that was opened: inside the working folder, as a submodule, as the target of a push, as a source. Every call that
//! would write is refused by name before the first write; the repository it was called for and the other one keep every
//! byte. Where Git refuses too, the words are Git's.
//!
//! libgit2 1.9 refuses to open both formats, libgit2 2.0 opens both, so what these tests prove depends on the libgit2 the
//! engine is built with; they must pass with either.

mod common;

use common::{Sandbox, command, native, run};
use sgd_core::{Cancel, Change, Git, GitError, network_refused, unsupported};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Format {
    Sha256,
    Reftable,
}

const FORMATS: [Format; 2] = [Format::Sha256, Format::Reftable];

impl Format {
    fn option(self) -> &'static str {
        match self {
            Format::Sha256 => "--object-format=sha256",
            Format::Reftable => "--ref-format=reftable",
        }
    }

    /// The word by which a refusal names the format.
    fn word(self) -> &'static str {
        match self {
            Format::Sha256 => "SHA-256",
            Format::Reftable => "reftable",
        }
    }

    fn name(self, test: &str) -> String {
        format!("{test}_{self:?}").to_lowercase()
    }
}

fn engine() -> Git {
    // before the first repository is made: the submodule tests clone from folders
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        common::require_git_at_least(2, 56);
        let config = PathBuf::from(std::env::var_os("HOME").expect("the test home")).join(".gitconfig");
        let mut text = std::fs::read_to_string(&config).unwrap();
        text.push_str("[protocol \"file\"]\n\tallow = always\n");
        std::fs::write(&config, text).unwrap();
    });
    native([])
}

/// A repository of the format at `path` with one commit.
fn other(sandbox: &Sandbox, path: &Path, format: Format) {
    std::fs::create_dir_all(path).unwrap();
    run(path, &["init", "--quiet", "--initial-branch=main", format.option()]);
    run(path, &["config", "core.autocrlf", "false"]);
    sandbox.write(path, "inside.txt", "inside\n");
    sandbox.commit(path, "inside");
}

/// Every file and folder below a folder; for a file its time and its bytes.
type Snapshot = BTreeMap<PathBuf, Option<(SystemTime, Vec<u8>)>>;

/// A folder's own time is left out: Windows brings it up to date late, and taking and giving back `index.lock` changes
/// the one of `.git`. The times of files are asked of the files, because a listing's can be old too.
fn snapshot(folder: &Path) -> Snapshot {
    let mut found = BTreeMap::new();
    let mut folders = vec![folder.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let metadata = std::fs::metadata(&path).unwrap();
            if metadata.is_dir() {
                found.insert(path.clone(), None);
                folders.push(path);
            } else {
                let bytes = std::fs::read(&path).unwrap();
                found.insert(path, Some((metadata.modified().unwrap(), bytes)));
            }
        }
    }
    found
}

/// `after` is `before`; a difference names the paths only.
fn assert_unchanged(what: &str, before: &Snapshot, folder: &Path) {
    let after = snapshot(folder);
    let mut changed: Vec<&PathBuf> = before.iter().filter(|(p, v)| after.get(*p) != Some(v)).map(|(p, _)| p).collect();
    changed.extend(after.keys().filter(|path| !before.contains_key(*path)));
    assert!(changed.is_empty(), "{what}: changed {changed:#?}");
}

fn untracked(path: &str) -> Change {
    Change {
        path: path.to_string(),
        old_path: None,
        index_code: '?',
        worktree_code: '?',
        is_untracked: true,
        is_unmerged: false,
        is_submodule: false,
        changed_inside: false,
        commit_moved: false,
        head_object: None,
        index_object: None,
    }
}

/// `git add -A -- <paths>`: the exit code and what Git printed as errors.
fn git_add(checkout: &Path, paths: &[&str]) -> (i32, String) {
    let output = command().current_dir(checkout).args(["add", "-A", "--"]).args(paths).output().unwrap();
    (output.status.code().unwrap(), String::from_utf8(output.stderr).unwrap())
}

/// A checkout with a tracked file, a new file `new.txt` and `folder/inner`, a repository of the format.
fn with_embedded(sandbox: &Sandbox, name: &str, format: Format) -> PathBuf {
    let checkout = sandbox.init(name);
    sandbox.write(&checkout, "tracked.txt", "tracked\n");
    sandbox.commit(&checkout, "base");
    sandbox.write(&checkout, "new.txt", "new\n");
    other(sandbox, &checkout.join("folder").join("inner"), format);
    checkout
}

#[test]
fn a_sha256_repository_in_the_working_folder_is_refused_as_git_refuses_it() {
    let git = engine();
    let sandbox = Sandbox::new("embedded_sha256");
    let theirs = with_embedded(&sandbox, "theirs", Format::Sha256);
    let ours = with_embedded(&sandbox, "ours", Format::Sha256);
    let location = git.open(&ours).unwrap();
    let before = snapshot(&ours);
    for paths in [vec!["folder/inner"], vec!["folder"], vec!["new.txt", "folder/inner"]] {
        let index = std::fs::read(theirs.join(".git").join("index")).unwrap();
        let (code, said) = git_add(&theirs, &paths);
        assert_eq!(index, std::fs::read(theirs.join(".git").join("index")).unwrap(), "{paths:?}: Git's own index");
        let files: Vec<Change> = paths.iter().map(|path| untracked(path)).collect();
        let error = git.stage(&location, &files).expect_err("a pointer to a SHA-256 commit is not staged");
        let error = error.downcast_ref::<GitError>().unwrap_or_else(|| panic!("{paths:?}: {error}"));
        assert_eq!((code, error.exit_code), (128, 128), "{paths:?}: {said}");
        assert!(
            said.replace("\r\n", "\n").trim_end().ends_with(&error.message),
            "{paths:?}\nGit: {said}\nours: {error}"
        );
        assert_unchanged(&format!("{paths:?}"), &before, &ours);
    }
}

#[test]
fn a_reftable_repository_in_the_working_folder_is_refused_by_name() {
    let git = engine();
    let sandbox = Sandbox::new("embedded_reftable");
    let ours = with_embedded(&sandbox, "ours", Format::Reftable);
    let location = git.open(&ours).unwrap();
    let before = snapshot(&ours);
    for paths in [vec!["folder/inner"], vec!["folder"], vec!["new.txt", "folder/inner"]] {
        let files: Vec<Change> = paths.iter().map(|path| untracked(path)).collect();
        let error = git.stage(&location, &files).expect_err("not read yet, so not staged");
        assert!(unsupported(&error).is_some_and(|u| u.requirement.contains("reftable")), "{paths:?}: {error}");
        assert_unchanged(&format!("{paths:?}"), &before, &ours);
    }
    // Git stages the pointer: a known difference, until the engine reads reftables
    let (code, said) = git_add(&ours, &["folder/inner"]);
    assert_eq!(code, 0, "{said}");
    let head = run(&ours.join("folder").join("inner"), &["rev-parse", "HEAD"]);
    assert_eq!(run(&ours, &["ls-files", "-s", "folder"]), format!("160000 {} 0\tfolder/inner\n", head.trim()));
}

/// Git stages nothing for a path inside another repository, whatever its format.
#[test]
fn a_file_inside_another_repository_is_not_staged() {
    let git = engine();
    for format in FORMATS {
        let sandbox = Sandbox::new(&format.name("inside"));
        let theirs = with_embedded(&sandbox, "theirs", format);
        let ours = with_embedded(&sandbox, "ours", format);
        for checkout in [&theirs, &ours] {
            sandbox.write(&checkout.join("folder").join("inner"), "more.txt", "more\n");
        }
        let (code, said) = git_add(&theirs, &["folder/inner/more.txt"]);
        let location = git.open(&ours).unwrap();
        let result = git.stage(&location, &[untracked("folder/inner/more.txt")]);
        assert_eq!(code == 0, result.is_ok(), "{format:?}: Git: {code} {said}\nours: {result:?}");
        assert_eq!(run(&theirs, &["ls-files", "-s"]), run(&ours, &["ls-files", "-s"]), "{format:?}");
    }
}

/// `super` with the submodules `libs/first` (checked out at another commit than the recorded one) and `libs/second`, whose
/// repository is one of the format, with the same files and a commit of its own.
fn with_submodules(sandbox: &Sandbox, format: Format) -> PathBuf {
    let library = sandbox.init("library");
    sandbox.write(&library, "library.txt", "one\n");
    sandbox.commit(&library, "one");
    let address = library.to_string_lossy().replace('\\', "/");
    let checkout = sandbox.init("super");
    sandbox.write(&checkout, "readme.txt", "super\n");
    sandbox.commit(&checkout, "base");
    for name in ["libs/first", "libs/second"] {
        run(&checkout, &["submodule", "add", "--quiet", &address, name]);
    }
    sandbox.commit(&checkout, "submodules");
    sandbox.write(&library, "library.txt", "two\n");
    sandbox.commit(&library, "two");
    let first = checkout.join("libs").join("first");
    run(&first, &["pull", "--quiet"]);
    // another address in .gitmodules, so a sync has something to write
    let modules = std::fs::read_to_string(checkout.join(".gitmodules")).unwrap();
    std::fs::write(checkout.join(".gitmodules"), modules.replace(&address, &format!("{address}/."))).unwrap();
    // the second repository is replaced
    let made = sandbox.path(&["made"]);
    other(sandbox, &made, format);
    sandbox.write(&made, "library.txt", "one\n");
    std::fs::remove_file(made.join("inside.txt")).unwrap();
    sandbox.commit(&made, "library");
    run(&made, &["remote", "add", "origin", &address]);
    run(&made, &["config", "core.worktree", "../../../../libs/second"]);
    let gitdir = checkout.join(".git").join("modules").join("libs").join("second");
    common::try_delete(&gitdir);
    std::fs::rename(made.join(".git"), &gitdir).unwrap();
    // it is a working submodule for Git
    let second = checkout.join("libs").join("second");
    assert_eq!(run(&second, &["status", "--porcelain"]), "", "{format:?}");
    assert_eq!(run(&second, &["log", "--format=%s", "-1"]).trim(), "library", "{format:?}");
    checkout
}

#[test]
fn a_submodule_of_another_format_is_refused_before_the_first_write() {
    let git = engine();
    for format in FORMATS {
        let sandbox = Sandbox::new(&format.name("submodule"));
        let checkout = with_submodules(&sandbox, format);
        let location = git.open(&checkout).unwrap();
        let before = snapshot(&checkout);
        let none = Cancel::new();
        let both = ["libs/first".to_string(), "libs/second".to_string()];
        let second = &both[1..];
        type Call<'a> = Box<dyn Fn() -> anyhow::Result<()> + 'a>;
        let calls: [(&str, Call<'_>); 6] = [
            ("check out recorded", Box::new(|| git.check_out_recorded_submodules(&location, second, None, &none))),
            // the first one would move: it must not
            ("check out recorded, all", Box::new(|| git.check_out_recorded_submodules(&location, &[], None, &none))),
            ("check out latest", Box::new(|| git.check_out_latest_submodule(&location, &both[1], None, &none))),
            ("initialize", Box::new(|| git.initialize_submodules(&location, second, None, &none))),
            ("initialize both", Box::new(|| git.initialize_submodules(&location, &both, None, &none))),
            ("sync", Box::new(|| git.sync_submodule_url(&location, &both[1]))),
        ];
        for (what, call) in &calls {
            let what = format!("{format:?}, {what}");
            let error = call().expect_err(&what);
            assert!(unsupported(&error).is_some_and(|u| u.requirement.contains(format.word())), "{what}: {error}");
            assert_unchanged(&what, &before, &checkout);
        }
    }
}

/// `submodule deinit` leaves the repository in `.git/modules`; an initialize uses it again.
#[test]
fn a_left_behind_submodule_repository_of_another_format_is_refused_before_the_first_write() {
    let git = engine();
    for format in FORMATS {
        let sandbox = Sandbox::new(&format.name("left_behind"));
        let checkout = with_submodules(&sandbox, format);
        run(&checkout, &["submodule", "deinit", "--quiet", "--force", "libs/second"]);
        let location = git.open(&checkout).unwrap();
        let before = snapshot(&checkout);
        let both = ["libs/first".to_string(), "libs/second".to_string()];
        let error = git.initialize_submodules(&location, &both, None, &Cancel::new()).expect_err("refused");
        assert!(unsupported(&error).is_some_and(|u| u.requirement.contains(format.word())), "{format:?}: {error}");
        assert_unchanged(&format!("{format:?}"), &before, &checkout);
    }
}

#[test]
fn a_push_into_a_folder_of_another_format_is_refused_by_name() {
    let git = engine();
    for format in FORMATS {
        let sandbox = Sandbox::new(&format.name("push"));
        let checkout = sandbox.init("checkout");
        sandbox.write(&checkout, "a.txt", "a\n");
        sandbox.commit(&checkout, "a");
        let target = sandbox.path(&["target.git"]);
        std::fs::create_dir_all(&target).unwrap();
        run(&target, &["init", "--quiet", "--bare", "--initial-branch=main", format.option()]);
        run(&checkout, &["remote", "add", "origin", &target.to_string_lossy()]);
        let location = git.open(&checkout).unwrap();
        let (before, target_before) = (snapshot(&checkout), snapshot(&target));
        let error = git.push(&location, "main", Some("origin"), None).expect_err("refused");
        assert!(network_refused(&error).is_some(), "{format:?}: {error}");
        assert!(error.to_string().contains(format.word()), "{format:?}: {error}");
        assert_unchanged(&format!("{format:?}, here"), &before, &checkout);
        assert_unchanged(&format!("{format:?}, the target"), &target_before, &target);
    }
}

/// A SHA-256 repository as a source: nothing of it reaches a SHA-1 repository. (libgit2 itself refuses; the words are not
/// checked, and a reftable source is left out: it could be read rightly one day without a change here.)
#[test]
fn nothing_is_taken_from_a_sha256_folder() {
    let git = engine();
    let sandbox = Sandbox::new("source_sha256");
    let source = sandbox.path(&["source"]);
    other(&sandbox, &source, Format::Sha256);
    let checkout = sandbox.init("checkout");
    sandbox.write(&checkout, "a.txt", "a\n");
    sandbox.commit(&checkout, "a");
    run(&checkout, &["remote", "add", "origin", &source.to_string_lossy()]);
    let location = git.open(&checkout).unwrap();
    let objects = run(&checkout, &["cat-file", "--batch-all-objects", "--batch-check"]);
    let fetched = git.fetch(&location, &Cancel::new(), None);
    assert!(fetched.is_err(), "a fetch between formats");
    assert_eq!(objects, run(&checkout, &["cat-file", "--batch-all-objects", "--batch-check"]));
    assert_eq!(run(&checkout, &["for-each-ref", "refs/remotes"]), "");
    let clone = sandbox.path(&["clone"]);
    let cloned = git.clone_repository(&source.to_string_lossy(), &clone, &Cancel::new(), None);
    assert!(cloned.is_err(), "a clone of a SHA-256 repository");
    assert!(!clone.exists(), "the folder of the failed clone is still there");
}
