//! Where the built-in engine reads configuration, against `git config` of the installed Git (the oracle, which only
//! these tests run): scope precedence, includes (`includeIf "gitdir:"` and `"onbranch:"`), two repositories read
//! alternately, and a change of a configuration file seen by the next read. The process's `HOME` and
//! `XDG_CONFIG_HOME` are the test home (`common`), so the global files are shared by the tests of this binary: each
//! writes them under `FILES` and puts them back.
//!
//! One process has one libgit2 search-path set, so a context that names other files (`GIT_CONFIG_GLOBAL`,
//! `GIT_CONFIG_SYSTEM`, ...) is a test binary of its own: `config_context_global.rs`, `config_system_scope.rs`.

mod common;

use common::{Sandbox, run};
use sgd_core::{Git, RepositoryLocation};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

static FILES: Mutex<()> = Mutex::new(());

fn native() -> Git {
    common::git_executable();
    Git::native(Vec::new())
}

fn home() -> PathBuf {
    common::git_executable();
    PathBuf::from(std::env::var_os("HOME").expect("the test home"))
}

fn xdg_file() -> PathBuf {
    home().join(".config").join("git").join("config")
}

/// Puts the two global files back as the harness wrote them when dropped, and holds the lock meanwhile.
struct GlobalFiles {
    _lock: std::sync::MutexGuard<'static, ()>,
    home: String,
    xdg: Option<String>,
}

impl GlobalFiles {
    fn take() -> GlobalFiles {
        let lock = FILES.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let home = std::fs::read_to_string(home().join(".gitconfig")).unwrap();
        let xdg = std::fs::read_to_string(xdg_file()).ok();
        GlobalFiles { _lock: lock, home, xdg }
    }

    fn set_home(&self, text: &str) {
        std::fs::write(home().join(".gitconfig"), format!("{}{text}", self.home)).unwrap();
    }

    fn set_xdg(&self, text: &str) {
        std::fs::create_dir_all(xdg_file().parent().unwrap()).unwrap();
        std::fs::write(xdg_file(), text).unwrap();
    }
}

impl Drop for GlobalFiles {
    fn drop(&mut self) {
        std::fs::write(home().join(".gitconfig"), &self.home).unwrap();
        match &self.xdg {
            Some(text) => std::fs::write(xdg_file(), text).unwrap(),
            None => {
                let _ = std::fs::remove_file(xdg_file());
            }
        }
    }
}

/// `(value, scope)` of `key` as Git reads it in `directory` (None: unset). `--show-scope` gives the scope word.
fn git_value(directory: &Path, key: &str, global_only: bool) -> Option<(String, String)> {
    let mut command = std::process::Command::new(common::git_executable());
    command.current_dir(directory).arg("config");
    if global_only {
        // `--global` alone ignores `include` directives; the app's global read follows them.
        command.args(["--global", "--includes"]);
    }
    let output = command.args(["--show-scope", "--get", key]).output().expect("run git");
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim_end_matches(['\r', '\n']).to_string();
    let (scope, value) = text.split_once('\t').expect("scope and value");
    Some((value.to_string(), scope.to_string()))
}

fn assert_author_matches(git: &Git, location: Option<&RepositoryLocation>, directory: &Path, case: &str) {
    let author = git.configured_author(location).unwrap_or_else(|error| panic!("{case}: {error:#}"));
    for (key, ours, scope) in [
        ("user.name", &author.identity.name, &author.name_scope),
        ("user.email", &author.identity.email, &author.email_scope),
    ] {
        match git_value(directory, key, location.is_none()) {
            Some((value, git_scope)) => {
                assert_eq!(*ours, value, "{case}: {key}");
                assert_eq!(scope.as_deref(), Some(git_scope.as_str()), "{case}: {key} scope");
            }
            None => {
                assert!(ours.is_empty(), "{case}: {key} is {ours:?}, Git has none");
                assert!(scope.is_none(), "{case}: {key} scope");
            }
        }
    }
    assert!(git.cli_attempts().is_empty(), "{case}: {:?}", git.cli_attempts());
}

fn repo(sandbox: &Sandbox, name: &str) -> (PathBuf, RepositoryLocation) {
    let path = sandbox.init(name);
    sandbox.write(&path, "a.txt", "one\n");
    sandbox.commit(&path, "first");
    let location = native().open(&path).expect("open");
    (path, location)
}

#[test]
fn local_beats_global_beats_xdg_and_each_scope_is_named() {
    let files = GlobalFiles::take();
    let sandbox = Sandbox::new("config_precedence");
    let (path, location) = repo(&sandbox, "repo");
    let git = native();

    files.set_xdg("[user]\n\tname = Xdg Name\n\temail = xdg@example.com\n");
    files.set_home("");
    // The harness's ~/.gitconfig names "Core Tests": global beats the XDG file in Git's order.
    assert_author_matches(&git, Some(&location), &path, "global over xdg");
    assert_author_matches(&git, None, &path, "global only");

    files.set_home("[user]\n\temail = home@example.com\n");
    assert_author_matches(&git, Some(&location), &path, "home email");

    run(&path, &["config", "user.name", "Local Name"]);
    assert_author_matches(&git, Some(&location), &path, "local name");
    run(&path, &["config", "user.email", "local@example.com"]);
    assert_author_matches(&git, Some(&location), &path, "local both");
    // The global read ignores the local file.
    assert_author_matches(&git, None, &path, "global ignores local");
    run(&path, &["config", "--unset", "user.name"]);
    run(&path, &["config", "--unset", "user.email"]);
}

#[test]
fn nothing_set_is_empty_with_no_scope() {
    let files = GlobalFiles::take();
    let sandbox = Sandbox::new("config_nothing");
    let (path, location) = repo(&sandbox, "repo");
    std::fs::write(home().join(".gitconfig"), "[init]\n\tdefaultBranch = main\n").unwrap();
    files.set_xdg("");
    let git = native();
    assert_author_matches(&git, Some(&location), &path, "nothing");
    assert_author_matches(&git, None, &path, "nothing global");
}

#[test]
fn a_changed_configuration_file_is_seen_by_the_next_read() {
    let files = GlobalFiles::take();
    let sandbox = Sandbox::new("config_invalidation");
    let (path, location) = repo(&sandbox, "repo");
    let git = native();
    files.set_xdg("");
    files.set_home("[user]\n\tname = First\n\temail = first@example.com\n");
    assert_author_matches(&git, Some(&location), &path, "before");
    files.set_home("[user]\n\tname = Second Longer\n\temail = second@example.com\n");
    assert_author_matches(&git, Some(&location), &path, "after a change of the global file");
    run(&path, &["config", "user.name", "Local Now"]);
    assert_author_matches(&git, Some(&location), &path, "after a change of the local file");
    run(&path, &["config", "--unset", "user.name"]);
    assert_author_matches(&git, Some(&location), &path, "after it is removed again");
}

#[test]
fn two_repositories_are_read_at_once_each_with_its_own_configuration() {
    let _files = GlobalFiles::take();
    let sandbox = Sandbox::new("config_two_repositories");
    let (first, first_location) = repo(&sandbox, "first");
    let (second, second_location) = repo(&sandbox, "second");
    run(&first, &["config", "user.name", "First Local"]);
    run(&second, &["config", "user.name", "Second Local"]);
    let git = native();
    for round in 0..3 {
        assert_author_matches(&git, Some(&first_location), &first, &format!("first, round {round}"));
        assert_author_matches(&git, Some(&second_location), &second, &format!("second, round {round}"));
    }
    // Two Git instances, as two windows would have.
    let other = native();
    assert_author_matches(&other, Some(&second_location), &second, "other instance");
}

#[test]
fn include_if_gitdir_and_onbranch_are_followed_like_git() {
    let files = GlobalFiles::take();
    let sandbox = Sandbox::new("config_include_if");
    let (path, location) = repo(&sandbox, "work");
    let extra_gitdir = sandbox.write(&sandbox.root, "by-folder.cfg", "[user]\n\tname = By Folder\n");
    let extra_branch = sandbox.write(&sandbox.root, "by-branch.cfg", "[user]\n\temail = branch@example.com\n");
    let folder = format!("{}/", git_folder(&path));
    files.set_xdg("");
    files.set_home(&format!(
        "[includeIf \"gitdir:{folder}\"]\n\tpath = {}\n[includeIf \"onbranch:main\"]\n\tpath = {}\n",
        extra_gitdir.to_string_lossy().replace('\\', "/"),
        extra_branch.to_string_lossy().replace('\\', "/"),
    ));
    let git = native();
    assert_author_matches(&git, Some(&location), &path, "both conditions hold");
    run(&path, &["checkout", "--quiet", "-b", "other"]);
    assert_author_matches(&git, Some(&location), &path, "onbranch no longer holds");
    run(&path, &["checkout", "--quiet", "main"]);
    assert_author_matches(&git, Some(&location), &path, "onbranch holds again");
    // A folder the gitdir condition does not match.
    let (elsewhere, elsewhere_location) = repo(&sandbox, "elsewhere");
    assert_author_matches(&git, Some(&elsewhere_location), &elsewhere, "gitdir condition fails");
}

#[test]
fn the_search_folders_are_the_test_homes() {
    let _files = GlobalFiles::take();
    let git = native();
    let locations = git.locations().current().expect("known at once");
    assert!(locations.config_global.iter().any(|file| file.starts_with(home())), "{locations:?}");
    assert!(git.locations().confirmed().is_some());
    assert!(locations.git_version.is_none());
}

fn forward(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// The checkout's folder as Git spells it (long names, forward slashes), which is what `gitdir:` patterns are matched
/// against: the temporary folder may be reached through a short (8.3) name.
fn git_folder(path: &Path) -> String {
    run(path, &["rev-parse", "--show-toplevel"]).trim().to_string()
}

#[test]
fn include_if_gitdir_i_matches_ignoring_case_like_git() {
    let files = GlobalFiles::take();
    let sandbox = Sandbox::new("config_gitdir_i");
    let (path, location) = repo(&sandbox, "work");
    let extra = sandbox.write(&sandbox.root, "by-folder-i.cfg", "[user]\n\tname = By Folder I\n");
    let shouted = format!("{}/", git_folder(&path).to_uppercase());
    files.set_xdg("");
    files.set_home(&format!("[includeIf \"gitdir/i:{shouted}\"]\n\tpath = {}\n", forward(&extra)));
    let git = native();
    assert_author_matches(&git, Some(&location), &path, "gitdir/i with another case");
    // Not vacuous: Git itself follows the include here.
    assert_eq!(git_value(&path, "user.name", false).unwrap().0, "By Folder I");
    assert_eq!(git.configured_author(Some(&location)).unwrap().identity.name, "By Folder I");
}

#[test]
fn a_relative_include_path_is_relative_to_the_file_that_includes_it() {
    let files = GlobalFiles::take();
    let sandbox = Sandbox::new("config_relative_include");
    let (path, location) = repo(&sandbox, "work");
    let global_extra = home().join("relative-include-global.cfg");
    std::fs::write(&global_extra, "[user]\n\temail = relative-global@example.com\n").unwrap();
    // The repository's own configuration: relative to .git/config.
    let local_extra = path.join(".git").join("relative-include-local.cfg");
    std::fs::write(&local_extra, "[user]\n\tname = Relative Local\n").unwrap();
    files.set_xdg("");
    files.set_home("[include]\n\tpath = relative-include-global.cfg\n");
    run(&path, &["config", "include.path", "relative-include-local.cfg"]);
    let git = native();
    assert_author_matches(&git, Some(&location), &path, "relative includes");
    let author = git.configured_author(Some(&location)).unwrap();
    assert_eq!(author.identity.name, "Relative Local");
    assert_eq!(author.identity.email, "relative-global@example.com");
    assert_author_matches(&git, None, &path, "relative include, global only");
    let _ = std::fs::remove_file(&global_extra);
}

#[test]
fn include_if_gitdir_in_a_linked_worktree_matches_the_worktrees_git_directory_like_git() {
    let files = GlobalFiles::take();
    let sandbox = Sandbox::new("config_gitdir_linked");
    let (main, _) = repo(&sandbox, "main");
    let linked = sandbox.path(&["linked"]);
    run(&main, &["worktree", "add", "--quiet", "-b", "side", linked.to_str().unwrap()]);
    let by_main = sandbox.write(&sandbox.root, "by-main.cfg", "[user]\n\tname = By Main Folder\n");
    let by_linked = sandbox.write(&sandbox.root, "by-linked.cfg", "[user]\n\temail = by-linked@example.com\n");
    files.set_xdg("");
    // A linked worktree's git directory is `main/.git/worktrees/linked`: inside main's folder, outside its own.
    files.set_home(&format!(
        "[includeIf \"gitdir:{}/\"]\n\tpath = {}\n[includeIf \"gitdir:{}/\"]\n\tpath = {}\n",
        git_folder(&main),
        forward(&by_main),
        git_folder(&linked),
        forward(&by_linked),
    ));
    let git = native();
    for (directory, case) in [(&main, "main checkout"), (&linked, "linked worktree")] {
        let location = git.open(directory).expect("open");
        assert_author_matches(&git, Some(&location), directory, case);
    }
    // Not vacuous: Git matches the main folder's pattern for both checkouts (the linked worktree's git directory is
    // inside it) and the linked folder's pattern for neither.
    assert_eq!(git_value(&main, "user.name", false).unwrap().0, "By Main Folder");
    assert_eq!(git_value(&linked, "user.name", false).unwrap().0, "By Main Folder");
    assert!(git_value(&linked, "user.email", false).is_none_or(|(email, _)| email != "by-linked@example.com"));
}

/// G2: an `includeIf "hasconfig:remote.*.url:"` whose pattern matches no remote URL includes nothing in Git either, so
/// the engine ignores it instead of refusing every read of the repository.
#[test]
fn include_if_hasconfig_that_matches_no_remote_is_ignored_as_git_ignores_it() {
    let files = GlobalFiles::take();
    let sandbox = Sandbox::new("config_hasconfig_unmatched");
    let (path, location) = repo(&sandbox, "work");
    run(&path, &["remote", "add", "origin", "https://other.example.org/team/work.git"]);
    let extra = sandbox.write(&sandbox.root, "by-remote.cfg", "[user]\n\tname = By Remote\n");
    files.set_xdg("");
    files.set_home(&format!(
        "[user]\n\tname = Plain\n[includeIf \"hasconfig:remote.*.url:https://example.com/**\"]\n\tpath = {}\n",
        forward(&extra)
    ));
    assert_eq!(git_value(&path, "user.name", false).unwrap().0, "Plain");
    let git = native();
    git.open(&path).expect("an include that applies to no remote does not refuse the open");
    assert_eq!(git.configured_author(Some(&location)).expect("author").identity.name, "Plain");
    assert!(git.cli_attempts().is_empty());
}

#[test]
fn include_if_hasconfig_is_declined_not_ignored() {
    let files = GlobalFiles::take();
    let sandbox = Sandbox::new("config_hasconfig");
    let (path, location) = repo(&sandbox, "work");
    run(&path, &["remote", "add", "origin", "https://example.com/team/work.git"]);
    let extra = sandbox.write(&sandbox.root, "by-remote.cfg", "[user]\n\tname = By Remote\n");
    files.set_xdg("");
    files.set_home(&format!(
        "[includeIf \"hasconfig:remote.*.url:https://example.com/**\"]\n\tpath = {}\n",
        forward(&extra)
    ));
    // Git follows the include.
    assert_eq!(git_value(&path, "user.name", false).unwrap().0, "By Remote");
    // libgit2 1.9.7 does not: every read that would show the difference says so.
    let git = native();
    let error = git.open(&path).unwrap_err();
    let found = sgd_core::unsupported(&error).unwrap_or_else(|| panic!("{error:#}"));
    assert!(found.requirement.contains("hasconfig"), "{found:?}");
    let error = git.configured_author(Some(&location)).unwrap_err();
    assert!(sgd_core::unsupported(&error).is_some_and(|u| u.requirement.contains("hasconfig")), "{error:#}");
    // Without a repository there is no remote for the pattern to match, in Git as here: the include brings nothing.
    assert_eq!(git.configured_author(None).expect("a global-only read").identity.name, "Core Tests");
    assert!(git.cli_attempts().is_empty());
}

/// G2 recheck N8: `**` between slashes may match no folder (wildmatch.c with WM_PATHNAME), and a single `*` stays inside
/// one. The pattern of a `hasconfig:remote.*.url:` include is evaluated as Git evaluates it: an include that applies is
/// declined (libgit2 does not follow it), one that does not is ignored; deciding "does not apply" for one that does
/// would give a wrong e-mail address.
#[test]
fn include_if_hasconfig_patterns_are_evaluated_as_git_evaluates_them() {
    let files = GlobalFiles::take();
    let cases = [
        ("https://example.com/**/work.git", "https://example.com/work.git"),
        ("https://example.com/**/work.git", "https://example.com/a/b/work.git"),
        ("https://*/work.git", "https://example.com/work.git"),
        ("https://*/work.git", "https://example.com/team/work.git"),
        ("**/work.git", "https://example.com/work.git"),
        ("https://example.com/*", "https://example.com/team/work.git"),
        ("https://example.com/**", "https://example.com/team/work.git"),
        ("git@example.com:*.git", "git@example.com:team/work.git"),
        ("https://example.com/te?m/work.git", "https://example.com/team/work.git"),
        ("https://example.com/[tu]eam/work.git", "https://example.com/team/work.git"),
        ("https://example.com/\\*/work.git", "https://example.com/team/work.git"),
    ];
    for (number, (pattern, url)) in cases.into_iter().enumerate() {
        let sandbox = Sandbox::new(&format!("config_hasconfig_pattern_{number}"));
        let (path, _) = repo(&sandbox, "work");
        run(&path, &["remote", "add", "origin", url]);
        let extra = sandbox.write(&sandbox.root, "by-remote.cfg", "[user]\n\tname = By Remote\n");
        files.set_xdg("");
        files.set_home(&format!(
            "[user]\n\tname = Plain\n[includeIf \"hasconfig:remote.*.url:{pattern}\"]\n\tpath = {}\n",
            forward(&extra)
        ));
        let included = git_value(&path, "user.name", false).unwrap().0 == "By Remote";
        let git = native();
        let opened = git.open(&path);
        assert_eq!(opened.is_err(), included, "{pattern} against {url}: Git includes it: {included}");
        if !included {
            let location = opened.expect("an include that applies to no remote is ignored");
            assert_eq!(git.configured_author(Some(&location)).unwrap().identity.name, "Plain", "{pattern} {url}");
        }
    }
}
