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
use sgd_core::{Cancel, Git, NOT_YET_WITH_CONDITION, Remote, RepositoryLocation, WriteKind};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

static FILES: Mutex<()> = Mutex::new(());

fn native() -> Git {
    common::native(Vec::new())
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
    let mut command = common::command();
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

/// The home folder that `~/` of a condition stands for. libgit2 looks for it once, when something first uses it.
fn libgit2_home() -> String {
    #[repr(C)]
    struct Text {
        start: *const std::ffi::c_char,
        room: usize,
        size: usize,
    }
    unsafe extern "C" {
        fn git_sysdir_get(out: *mut *const Text, which: std::ffi::c_int) -> std::ffi::c_int;
    }
    const HOME: std::ffi::c_int = 4;
    let mut found = std::ptr::null();
    // SAFETY: the text belongs to libgit2, which has started, ends with a zero byte, and nothing here sets it again
    unsafe {
        assert_eq!(git_sysdir_get(&mut found, HOME), 0);
        std::ffi::CStr::from_ptr((*found).start).to_string_lossy().into_owned()
    }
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

/// Git 2.56.1 includes for `includeIf "worktree:"` and `"worktree/i:"` by the real path of the working folder (the sheet
/// `artifacts/nogit/design/behaviour-include-worktree.md`): main and linked worktree, a path through a link, `./`, a
/// trailing slash, `*` and `**`, a folder whose name has brackets. Every case is compared with `git config`.
#[test]
fn include_if_worktree_is_followed_as_git_follows_it() {
    let files = GlobalFiles::take();
    let sandbox = Sandbox::new("config_worktree");
    let (main, main_location) = repo(&sandbox, "a[b]/Main");
    run(&main, &["commit", "--allow-empty", "-m", "one"]);
    let linked = sandbox.root.join("a[b]").join("linked");
    run(&main, &["worktree", "add", "-b", "other", &forward(&linked)]);
    std::fs::create_dir_all(main.join("sub")).unwrap();
    let extra = sandbox.write(&sandbox.root, "by-worktree.cfg", "[user]\n\tname = By Worktree\n");
    let root = forward(&std::fs::canonicalize(&sandbox.root).unwrap());
    let root = root.strip_prefix("//?/").unwrap_or(&root);
    files.set_xdg("");

    let mut checkouts = vec![(main.clone(), main_location.clone())];
    let location = native().open(&linked).expect("the linked worktree");
    checkouts.push((linked.clone(), location));
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(sandbox.root.join("a[b]"), sandbox.root.join("link")).unwrap();
        let through = sandbox.root.join("link").join("Main");
        let location = native().open(&through).expect("through a link");
        checkouts.push((through, location));
    }

    let conditions = [
        "worktree:ROOT/a\\[b]/Main",
        "worktree:ROOT/a\\[b]/Main/",
        "worktree:ROOT/a\\[b]/Main/.git",
        "worktree:ROOT/a\\[b]/",
        "worktree:ROOT/a\\[b]",
        "worktree:ROOT/*",
        "worktree:ROOT/**",
        "worktree:ROOT/*/linked",
        "worktree:ROOT/link/Main",
        "worktree:Main",
        "worktree:Main/",
        "worktree:main",
        "worktree/i:**/MAIN",
        "worktree:**/.git",
        "worktree:**/Main/**",
        "worktree:",
        "worktree:*",
        "worktree:/",
        "worktree:~",
    ];
    // `./` is the folder of the file that holds the condition: here the sandbox, whose name Git takes as it is.
    let beside = ["worktree:./", "worktree:./a\\[b]/", "worktree:./a\\[b]/linked", "worktree:./Main"];
    let mut included_somewhere = 0;
    for (condition, from_a_file_beside) in
        conditions.iter().map(|c| (*c, false)).chain(beside.iter().map(|c| (*c, true)))
    {
        // (`\\` once more: a subsection name in a configuration file)
        let section = format!(
            "[includeIf \"{}\"]\n\tpath = {}\n[user]\n\temail = after@example.com\n",
            condition.replace("ROOT", root).replace('\\', "\\\\"),
            forward(&extra)
        );
        let plain = "[user]\n\tname = Plain\n";
        if from_a_file_beside {
            let holder = sandbox.write(&sandbox.root, "holder.cfg", &section);
            files.set_home(&format!("{plain}[include]\n\tpath = {}\n", forward(&holder)));
        } else {
            files.set_home(&format!("{plain}{section}"));
        }
        for (path, location) in &checkouts {
            let expected = git_value(path, "user.name", false).unwrap().0;
            included_somewhere += usize::from(expected == "By Worktree");
            let found = native().configured_author(Some(location)).expect("author").identity;
            assert_eq!(found.name, expected, "{condition} in {}", path.display());
            assert_eq!(found.email, "after@example.com", "{condition}: what follows the condition is lost");
        }
        let inside = main.join("sub");
        let location = native().open(&inside).expect("from a folder below");
        let found = native().configured_author(Some(&location)).expect("author").identity.name;
        assert_eq!(found, git_value(&inside, "user.name", false).unwrap().0, "{condition} from below");
    }
    // (the third checkout, through a link, is not made on Windows)
    let least = if cfg!(windows) { 14 } else { 21 };
    assert!(included_somewhere >= least, "not vacuous: {included_somewhere}");
}

/// `~/` in a `worktree:` condition is the home folder's real path.
#[test]
fn include_if_worktree_below_the_home_folder_is_followed() {
    let files = GlobalFiles::take();
    let sandbox = Sandbox::new("config_worktree_home");
    let inside = home().join(format!("sgd-worktree-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&inside);
    std::fs::create_dir_all(&inside).unwrap();
    run(&inside, &["init", "-q", "-b", "main", "work"]);
    let path = inside.join("work");
    let location = native().open(&path).expect("open");
    let extra = sandbox.write(&sandbox.root, "by-worktree.cfg", "[user]\n\tname = By Worktree\n");
    files.set_xdg("");
    let folder = inside.file_name().unwrap().to_string_lossy().into_owned();
    // (libgit2 started before the harness had set HOME: then this program is wrong, not the condition)
    let (first, own) = (libgit2_home(), forward(&home()));
    let first = first.split(if cfg!(windows) { ';' } else { ':' }).next().unwrap().trim_end_matches('/');
    assert_eq!(first, own, "the home folder of libgit2 is not the one of the tests");
    for condition in [format!("worktree:~/{folder}/"), format!("worktree:~/{folder}/work"), "worktree:~/no/".into()] {
        files.set_home(&format!("[user]\n\tname = Plain\n[includeIf \"{condition}\"]\n\tpath = {}\n", forward(&extra)));
        let expected = git_value(&path, "user.name", false).unwrap().0;
        assert_eq!(expected == "By Worktree", !condition.ends_with("no/"), "{condition}");
        let found = native().configured_author(Some(&location)).expect("author").identity.name;
        assert_eq!(found, expected, "{condition}: home {first}, checkout {}, {}", path.display(), git_folder(&path));
    }
    let _ = std::fs::remove_dir_all(&inside);
}

/// Git 2.98.0 includes for `hostname:` (2.56.1, which these tests run, ignores it) and every Git that knows `worktree:`
/// expands `~name/`; neither is followed. The repository opens, and status and the author are read; every write is
/// refused by name, with the file and the condition. A word Git does not know is left alone.
#[test]
fn include_if_hostname_stops_writes_and_leaves_reading() {
    let files = GlobalFiles::take();
    let sandbox = Sandbox::new("config_unfollowed_conditions");
    let (path, location) = repo(&sandbox, "work");
    let extra = sandbox.write(&sandbox.root, "by-condition.cfg", "[user]\n\tname = By Condition\n");
    sandbox.write(&path, "a.txt", "two\n");
    files.set_xdg("");
    let global = |condition: &str| {
        files.set_home(&format!("[includeIf \"{condition}\"]\n\tpath = {}\n", forward(&extra)));
    };
    for condition in ["hostname:*", "worktree:~nobody/x"] {
        global(condition);
        let git = native();
        git.open(&path).unwrap_or_else(|error| panic!("{condition}: {error:#}"));
        let changes = git.status(&location).expect("status").changes;
        git.configured_author(Some(&location)).expect("author");
        assert_eq!(git.write_blocked(&location, WriteKind::Commit), Some(NOT_YET_WITH_CONDITION), "{condition}");
        let before = run(&path, &["status", "--porcelain"]);
        for (what, error) in [
            ("stage", git.stage(&location, &changes).unwrap_err()),
            ("fetch", git.fetch(&location, &Cancel::new(), None).unwrap_err()),
        ] {
            let found = sgd_core::unsupported(&error).unwrap_or_else(|| panic!("{what}: {error:#}"));
            assert!(found.requirement.contains(&format!("includeIf \"{condition}\"")), "{what}: {found:?}");
            assert!(found.requirement.contains(".gitconfig\""), "{what}: the file is not named: {found:?}");
        }
        assert_eq!(run(&path, &["status", "--porcelain"]), before);
        assert!(git.cli_attempts().is_empty());
    }
    for condition in ["nothing:x", "Hostname:*", "GITDIR:**"] {
        global(condition);
        let git = native();
        git.open(&path).expect("open");
        assert_eq!(git.write_blocked(&location, WriteKind::Commit), None, "{condition}");
    }
}

/// Nothing of the settings is kept from one operation to the next: a condition that comes or goes between two of them, whoever
/// wrote it and in whichever file, counts for the next one. One engine all along, as in the running app, and the write is asked
/// first, before a refresh could have looked.
#[test]
fn a_setting_that_changed_between_two_operations_counts_for_the_next() {
    use sgd_core::native_write::config_text::ConfigEdit;
    let files = GlobalFiles::take();
    files.set_xdg("");
    let sandbox = Sandbox::new("config_changed_between");
    let (path, location) = repo(&sandbox, "work");
    let common = location.common_directory.clone();
    run(&path, &["config", "extensions.worktreeConfig", "true"]);
    run(&path, &["config", "include.path", "brought"]);
    let linked = sandbox.path(&["linked"]);
    run(&path, &["worktree", "add", "-q", "-b", "linked", &linked.to_string_lossy()]);
    const KEY: &str = "includeIf.hostname:somewhere.path";
    const TEXT: &str = "[includeIf \"hostname:somewhere\"]\n\tpath = none\n";
    let by_us = |text: &dyn Fn(&ConfigEdit) -> String| {
        let edit = ConfigEdit::begin(&common, "test").unwrap();
        let text = text(&edit);
        edit.commit(&text).unwrap();
    };
    let own = std::cell::RefCell::new(String::new());
    type Change<'a> = (&'a str, &'a dyn Fn(), &'a dyn Fn());
    let changes: [Change; 7] = [
        ("Git", &|| _ = run(&path, &["config", KEY, "none"]), &|| _ = run(&path, &["config", "--unset", KEY])),
        (
            "us",
            &|| {
                by_us(&|edit| {
                    *own.borrow_mut() = edit.text().to_string();
                    format!("{}{TEXT}", edit.text())
                });
            },
            &|| by_us(&|_| own.borrow().clone()),
        ),
        ("an included file that was not there", &|| std::fs::write(common.join("brought"), TEXT).unwrap(), &|| {
            std::fs::remove_file(common.join("brought")).unwrap()
        }),
        (
            "an included file",
            &|| {
                std::fs::write(common.join("brought"), "[user]\n").unwrap();
                std::fs::write(common.join("brought"), TEXT).unwrap();
            },
            &|| std::fs::write(common.join("brought"), "[user]\n").unwrap(),
        ),
        ("the worktree's own file", &|| _ = run(&path, &["config", "--worktree", KEY, "none"]), &|| {
            _ = run(&path, &["config", "--worktree", "--unset", KEY])
        }),
        ("the person's file", &|| files.set_home(TEXT), &|| files.set_home("")),
        ("the person's other file", &|| files.set_xdg(TEXT), &|| files.set_xdg("")),
    ];
    let git = native();
    git.open(&path).unwrap();
    let beside = git.open(&linked).unwrap();
    let mut number = 0;
    // (then without the word `include` in the repository's file, where the text of the files is all that is asked)
    for with_include in [true, false] {
        if !with_include {
            run(&path, &["config", "--unset", "include.path"]);
        }
        for (name, put, take) in &changes {
            if !with_include && name.contains("included") {
                continue;
            }
            let name = format!("{name}, {with_include}");
            put();
            for (place, at) in [("main", &location), ("linked", &beside)] {
                let refused = git.create_branch(at, "refused").expect_err(&name);
                assert!(format!("{refused:#}").contains("hostname:somewhere"), "{name}, {place}: {refused:#}");
            }
            git.status(&location).unwrap();
            assert_eq!(git.write_blocked(&location, WriteKind::Commit), Some(NOT_YET_WITH_CONDITION), "{name}");
            take();
            git.status(&location).unwrap();
            assert_eq!(git.write_blocked(&location, WriteKind::Commit), None, "{name}: status");
            put();
            git.open(&path).unwrap();
            assert_eq!(git.write_blocked(&location, WriteKind::Commit), Some(NOT_YET_WITH_CONDITION), "{name}: open");
            take();
            for at in [&location, &beside] {
                number += 1;
                git.create_branch(at, &format!("made-{number}")).unwrap_or_else(|error| panic!("{name}: {error:#}"));
            }
        }
    }
    assert!(git.cli_attempts().is_empty());
}

/// What one configuration gives for `user.name`: a value, or that reading fails.
#[derive(Debug, PartialEq, Eq)]
enum Read {
    Name(String),
    Refused,
}

/// Git's answer in `path`, and the engine's by the app's own read of the author.
fn both_names(path: &Path) -> (Read, Read, String) {
    let output = common::command().current_dir(path).args(["config", "--get", "user.name"]).output().expect("run git");
    let theirs = match output.status.success() {
        true => Read::Name(String::from_utf8_lossy(&output.stdout).trim_end().to_string()),
        false => Read::Refused,
    };
    let git = native();
    let read = git.open(path).and_then(|location| git.configured_author(Some(&location)));
    assert!(git.cli_attempts().is_empty());
    match read {
        Ok(author) => (theirs, Read::Name(author.identity.name), String::new()),
        Err(error) => (theirs, Read::Refused, format!("{error:#}")),
    }
}

/// `includeIf "hasconfig:remote.*.url:"` includes what Git 2.56.1 includes, case by case (libgit2 patch 53). `%C` stands
/// for the condition's first words, `%I` for the file that names "By Remote", `%D` for the folder of the case. A URL in a
/// file that an `includeIf` brings in stops Git, and the engine, which names the file and the key and not the URL.
#[test]
fn include_if_hasconfig_is_followed_as_git_follows_it() {
    let files = GlobalFiles::take();
    let origin = |url: &str| format!("[remote \"origin\"]\n\turl = {url}\n");
    let on = |pattern: &str| format!("[includeIf \"%C{pattern}\"]\n\tpath = %I\n");
    let https = on("https://h/**");
    let secret = "[remote \"s\"]\n\turl = https://me:hunter2@h/x\n";
    // (name, the global file, the repository's file, what is added to the included file, other files)
    type Case = (&'static str, String, String, String, Vec<(&'static str, String)>);
    let case =
        |name, global: &str, local: String| -> Case { (name, global.to_string(), local, String::new(), Vec::new()) };
    let mut cases: Vec<Case> = vec![
        case("match", &https, origin("https://h/a.git")),
        case("no match", &https, origin("https://other/a.git")),
        case("no remote", &on("**"), String::new()),
        case("the second of two URLs", &https, format!("{}\turl = https://h/b\n", origin("https://x/a"))),
        case("pushurl only", &https, "[remote \"origin\"]\n\tpushurl = https://h/a\n".to_string()),
        case("the URL in the global file, before", &format!("{}{https}", origin("https://h/g")), String::new()),
        case("the URL in the global file, after", &format!("{https}{}", origin("https://h/g")), String::new()),
        case("a later line wins", &format!("{https}[user]\n\tname = Later\n"), origin("https://h/a")),
        case("an earlier line loses", &format!("[user]\n\tname = Earlier\n{https}"), origin("https://h/a")),
        case("the condition in the repository's file", "", format!("{}{https}", origin("https://h/a"))),
        case(
            "insteadOf, the URL as written",
            &format!("[url \"https://h/\"]\n\tinsteadOf = short:\n{}", on("short:**")),
            origin("short:a"),
        ),
        case(
            "insteadOf, the rewritten URL",
            &format!("[url \"https://h/\"]\n\tinsteadOf = short:\n{https}"),
            origin("short:a"),
        ),
        case("an empty URL after the matching one", &https, format!("{}\turl =\n", origin("https://h/a"))),
        case("only an empty URL", &on("**"), origin("\"\"")),
        case("ssh, ** after a colon", &on("git@host:**"), origin("git@host:team/a.git")),
        case("ssh, one level", &on("git@host:**"), origin("git@host:a.git")),
        case("ssh, two stars", &on("git@host:*/*"), origin("git@host:team/a.git")),
        case("a trailing slash", &on("https://h/"), origin("https://h/a")),
        case("a trailing slash on both", &on("https://h/"), origin("https://h/")),
        case("capitals", &on("https://H/**"), origin("https://h/a")),
        case(
            "capitals in the keyword",
            "[includeIf \"hasConfig:remote.*.url:**\"]\n\tpath = %I\n",
            origin("https://h/a"),
        ),
        case("an unknown name", "[includeIf \"hasconfig:user.email:**\"]\n\tpath = %I\n", origin("https://h/a")),
        case("a stack of stars", &on(&"*a".repeat(60)), origin(&"a".repeat(2000))),
        case("a stack of stars that fails", &on(&format!("{}b", "*a".repeat(200))), origin(&"a".repeat(3000))),
        case(
            "a long pattern that matches",
            &on("https://h/**/team-*/**/sub-?/**/work.git"),
            origin(&format!("https://h/{0}team-a/{0}sub-b/{0}work.git", "folder/".repeat(30))),
        ),
        case(
            "a long pattern that fails at its end",
            &on("https://h/**/team-*/**/sub-?/**/work.git"),
            origin(&format!("https://h/{0}team-a/{0}sub-b/{0}other.git", "folder/".repeat(30))),
        ),
        case("a missing included file", "[includeIf \"%C**\"]\n\tpath = %D/none\n", origin("https://h/a")),
    ];
    let more = |name, global: &str, local: String, included: &str, others: Vec<(&'static str, String)>| -> Case {
        (name, global.to_string(), local, included.to_string(), others)
    };
    let h = || origin("https://h/a");
    let by_url = "[remote \"u\"]\n\turl = https://h/u\n".to_string();
    cases.extend([
        more("a URL in the included file", &https, h(), secret, vec![]),
        more("a URL in the included file, no match", &https, origin("https://o/a"), secret, vec![]),
        more("pushurl in the included file", &https, h(), "[remote \"s\"]\n\tpushurl = https://s/x\n", vec![]),
        more(
            "a URL one include further",
            &https,
            h(),
            "[include]\n\tpath = %D/deeper\n",
            vec![("deeper", secret.to_string())],
        ),
        more(
            "a URL by a plain include",
            &format!("{https}[include]\n\tpath = %D/u\n"),
            String::new(),
            "",
            vec![("u", by_url.clone())],
        ),
        more(
            "a URL by a gitdir include",
            &format!("{https}[includeIf \"gitdir:**\"]\n\tpath = %D/u\n"),
            h(),
            "",
            vec![("u", by_url.clone())],
        ),
        more(
            "a URL by a gitdir include, without hasconfig",
            "[includeIf \"gitdir:**\"]\n\tpath = %D/u\n",
            h(),
            "",
            vec![("u", by_url.clone())],
        ),
        more(
            "a URL by a gitdir include that does not apply",
            &format!("{https}[includeIf \"gitdir:/nowhere/\"]\n\tpath = %D/u\n"),
            h(),
            "",
            vec![("u", by_url)],
        ),
        more(
            "hasconfig inside hasconfig",
            "[includeIf \"%Chttps://h/**\"]\n\tpath = %D/middle\n",
            h(),
            "",
            vec![("middle", https.clone())],
        ),
    ]);
    for (pattern, url) in [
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
    ] {
        cases.push(case("an address pattern", &on(pattern), origin(url)));
    }
    for (name, global, local, included, others) in cases {
        let sandbox = Sandbox::new("config_hasconfig");
        let (path, _) = repo(&sandbox, "work");
        let folder = forward(&sandbox.root);
        let included_file = sandbox.root.join("by-remote.cfg");
        let filled = |text: &str| {
            text.replace("%C", "hasconfig:remote.*.url:").replace("%I", &forward(&included_file)).replace("%D", &folder)
        };
        for (file, text) in &others {
            sandbox.write(&sandbox.root, file, &filled(text));
        }
        sandbox.write(&sandbox.root, "by-remote.cfg", &filled(&format!("[user]\n\tname = By Remote\n{included}")));
        files.set_xdg("");
        files.set_home(&format!("[user]\n\tname = Plain\n{}", filled(&global)));
        let config = path.join(".git").join("config");
        let kept = std::fs::read_to_string(&config).unwrap();
        std::fs::write(&config, format!("{kept}{}", filled(&local))).unwrap();
        let (theirs, ours, said) = both_names(&path);
        assert_eq!(ours, theirs, "{name}: {global} {local} {said}");
        if ours == Read::Refused {
            assert!(said.contains("remote.") && said.contains(".url"), "{name}: the key is not named: {said}");
            assert!(said.contains("by-remote.cfg") || said.contains("deeper") || said.contains("/u"), "{name}: {said}");
            assert!(!said.contains("hunter2") && !said.contains("https://"), "{name}: a URL is shown: {said}");
        }
    }
}

/// A pattern of `includeIf` with many `**` beside a long text is given up after twenty million steps, and then stands as
/// a condition that is not followed: the repository opens and reads, and no write is made. Git goes on trying, so it is
/// not asked.
#[test]
fn include_if_pattern_that_cannot_be_decided_stops_writes_and_leaves_reading() {
    let files = GlobalFiles::take();
    let sandbox = Sandbox::new("config_undecided");
    let (path, location) = repo(&sandbox, "work");
    files.set_xdg("");
    let extra = sandbox.write(&sandbox.root, "by.cfg", "[user]\n\tname = By\n");
    run(&path, &["remote", "add", "origin", &"a/".repeat(1500)]);
    sandbox.write(&path, "u.txt", "untracked\n");
    files.set_home(&format!(
        "[includeIf \"hasconfig:remote.*.url:{}b\"]\n\tpath = {}\n",
        "**/a/".repeat(100),
        forward(&extra)
    ));
    let git = native();
    let start = std::time::Instant::now();
    git.open(&path).expect("open");
    let opened = start.elapsed();
    let start = std::time::Instant::now();
    let changes = git.status(&location).expect("status").changes;
    let status = start.elapsed();
    assert_eq!(changes.len(), 1);
    assert_ne!(git.configured_author(Some(&location)).expect("author").identity.name, "By");
    assert_eq!(git.write_blocked(&location, WriteKind::Commit), Some(NOT_YET_WITH_CONDITION));
    let error = git.stage(&location, &changes).unwrap_err();
    let found = sgd_core::unsupported(&error).unwrap_or_else(|| panic!("{error:#}"));
    assert!(found.requirement.contains("includeIf \"hasconfig:remote.*.url:…\""), "{found:?}");
    assert!(found.requirement.contains("could not decide") && found.requirement.contains(".gitconfig\""), "{found:?}");
    assert!(git.cli_attempts().is_empty());
    let said = format!("EVIDENCE given up: open {opened:?}, status {status:?}: {}", found.requirement);
    writeln!(std::io::stderr(), "{said}").unwrap();
}

/// The empty and the shortest patterns of every condition include what Git 2.56.1 includes: in a working folder, a linked
/// worktree and a bare repository that lie in the home folder, beside the file that holds the conditions. One table.
/// Git's answer to "gitdir:." in a bare repository depends on how it was started there: those are marked as not decided.
#[test]
fn include_if_short_patterns_include_what_git_includes() {
    let files = GlobalFiles::take();
    let sandbox = Sandbox::new("config_short_patterns");
    let (seed, _) = repo(&sandbox, "seed");
    let folder = home().join(format!("short-patterns-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let (work, linked, bare) = (folder.join("work"), folder.join("linked"), folder.join("bare.git"));
    run(&folder, &["clone", "-q", &forward(&seed), "work"]);
    run(&work, &["worktree", "add", "-q", "-b", "other", &forward(&linked)]);
    run(&folder, &["clone", "-q", "--bare", &forward(&seed), "bare.git"]);
    for repository in [&work, &bare] {
        run(repository, &["remote", "set-url", "origin", "https://h/a"]);
    }
    let prefixes = ["gitdir:", "gitdir/i:", "onbranch:", "worktree:", "worktree/i:", "hasconfig:remote.*.url:"];
    let patterns = ["", "   ", "/", ".", "./", "~", "~/", "**"];
    let conditions: Vec<String> =
        prefixes.iter().flat_map(|prefix| patterns.iter().map(move |pattern| format!("{prefix}{pattern}"))).collect();
    let mut holder = String::new();
    for (number, condition) in conditions.iter().enumerate() {
        let included = folder.join(format!("c{number}"));
        std::fs::write(&included, format!("[probe]\n\tc{number} = yes\n")).unwrap();
        holder += &format!("[includeIf \"{condition}\"]\n\tpath = {}\n", forward(&included));
    }
    holder += "[probe]\n\tafter = yes\n";
    std::fs::write(folder.join("holder.cfg"), holder).unwrap();
    files.set_xdg("");
    files.set_home(&format!("[include]\n\tpath = {}\n", forward(&folder.join("holder.cfg"))));
    let named = |name: &str| match name.strip_prefix("probe.c").and_then(|n| n.parse::<usize>().ok()) {
        Some(number) => conditions[number].clone(),
        None => name.to_string(),
    };
    let mut differences = Vec::new();
    for (what, path) in [("working folder", &work), ("linked worktree", &linked), ("bare", &bare)] {
        let theirs: std::collections::BTreeSet<String> =
            run(path, &["config", "--name-only", "--get-regexp", "^probe\\."]).lines().map(&named).collect();
        let config = git2::Repository::open(path).and_then(|repository| repository.config()).expect(what);
        let mut ours = std::collections::BTreeSet::new();
        config
            .entries(Some("^probe\\."))
            .unwrap()
            .for_each(|entry| {
                ours.insert(named(entry.name().unwrap()));
            })
            .unwrap();
        let mut undecided = std::collections::BTreeSet::new();
        config
            .entries(Some("\\.sgdundecided$"))
            .unwrap()
            .for_each(|entry| {
                let name = entry.name().unwrap().strip_prefix("includeif.").unwrap();
                undecided.insert(name.strip_suffix(".sgdundecided").unwrap().to_string());
            })
            .unwrap();
        let expected: &[&str] = if what == "bare" { &["gitdir/i:.", "gitdir:."] } else { &[] };
        assert_eq!(undecided.iter().map(String::as_str).collect::<Vec<_>>(), expected, "{what}");
        writeln!(std::io::stderr(), "EVIDENCE {what}: Git includes {theirs:?}").unwrap();
        for name in theirs.difference(&ours).filter(|name| !undecided.contains(*name)) {
            differences.push(format!("{what}: only Git: {name:?}"));
        }
        for name in ours.difference(&theirs) {
            differences.push(format!("{what}: only ours: {name:?}"));
        }
    }
    std::fs::remove_dir_all(&folder).unwrap();
    assert!(differences.is_empty(), "{differences:#?}");
}

/// The rule of Windows, asked for on every system: a pattern that begins with a slash gets no `**/` in front and matches no
/// folder on a drive, as Git for Windows 2.56.1 answers for "gitdir:/". The patterns of the table above that name no folder
/// by `./` or `~/`, and longer ones.
#[test]
fn include_if_a_leading_slash_matches_no_folder_on_a_drive() {
    unsafe extern "C" {
        fn git_config__condition_matches(
            condition: *const std::ffi::c_char,
            path: *const std::ffi::c_char,
            case_insensitive: std::ffi::c_int,
            drives: std::ffi::c_int,
        ) -> std::ffi::c_int;
    }
    // (libgit2 has no memory to give before something has started it, and this test may be the first of the program. The
    // harness comes before it: libgit2 looks for the home folder when it starts, and keeps it for all tests)
    common::git_executable();
    drop(git2::Config::new().unwrap());
    let matches = |condition: &str, path: &str, any_case: bool, drives: bool| {
        let (condition, path) = (std::ffi::CString::new(condition).unwrap(), std::ffi::CString::new(path).unwrap());
        // SAFETY: both texts end with a zero byte and live until the call returns
        let answer =
            unsafe { git_config__condition_matches(condition.as_ptr(), path.as_ptr(), any_case.into(), drives.into()) };
        assert!(answer >= 0, "{condition:?} {path:?} is not decided");
        answer == 1
    };
    let (drive, share, unix) = ("C:/Users/x/work/.git", "//server/share/work/.git", "/home/x/work/.git");
    // (pattern, the folder, with the rule of Windows, matches with "gitdir:", with "gitdir/i:")
    let table = [
        ("", drive, true, true, true),
        ("   ", drive, true, false, false),
        ("/", drive, true, false, false),
        (".", drive, true, false, false),
        ("~", drive, true, false, false),
        ("**", drive, true, true, true),
        ("/Users/", drive, true, false, false),
        ("/Users/x/work/.git", drive, true, false, false),
        ("/**/work/.git", drive, true, false, false),
        ("Users/", drive, true, true, true),
        ("work/.git", drive, true, true, true),
        ("C:/", drive, true, true, true),
        ("C:/Users/", drive, true, true, true),
        ("c:/users/", drive, true, false, true),
        ("D:/", drive, true, false, false),
        ("/", share, true, true, true),
        ("//server/share/", share, true, true, true),
        ("//other/share/", share, true, false, false),
        ("", unix, false, true, true),
        ("   ", unix, false, false, false),
        ("/", unix, false, true, true),
        (".", unix, false, false, false),
        ("~", unix, false, false, false),
        ("**", unix, false, true, true),
        ("/home/", unix, false, true, true),
        ("/HOME/", unix, false, false, true),
        ("x/", unix, false, true, true),
    ];
    let wrong: Vec<_> = table
        .iter()
        .filter(|(condition, path, drives, exact, any_case)| {
            matches(condition, path, false, *drives) != *exact || matches(condition, path, true, *drives) != *any_case
        })
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The limit is one for all conditions of a read: after a pattern that used it up, the others of that file are not decided
/// either, an easy one too, so a hundred such lines cost what one does.
#[test]
fn include_if_patterns_of_one_read_share_their_limit() {
    let files = GlobalFiles::take();
    let sandbox = Sandbox::new("config_shared_limit");
    let (path, location) = repo(&sandbox, "work");
    files.set_xdg("");
    let extra = sandbox.write(&sandbox.root, "by.cfg", "[probe]\n\thit = yes\n");
    run(&path, &["remote", "add", "origin", &"a/".repeat(1500)]);
    let line = |condition: &str| format!("[includeIf \"{condition}\"]\n\tpath = {}\n", forward(&extra));
    let long = line(&format!("hasconfig:remote.*.url:{}b", "**/a/".repeat(100)));
    files.set_home(&format!("{}{}", long.repeat(100), line("gitdir:**")));
    let start = std::time::Instant::now();
    let config = git2::Repository::open(&path).and_then(|repository| repository.config()).expect("read");
    let taken = start.elapsed();
    assert!(config.get_string("probe.hit").is_err(), "the easy condition was still matched");
    let mut marked = 0;
    let mut easy = 0;
    config
        .entries(Some("\\.sgdundecided$"))
        .unwrap()
        .for_each(|entry| {
            marked += 1;
            easy += usize::from(entry.name().unwrap() == "includeif.gitdir:**.sgdundecided");
        })
        .unwrap();
    assert_eq!((marked, easy), (101, 1));
    let git = native();
    git.open(&path).expect("open");
    assert_eq!(git.write_blocked(&location, WriteKind::Commit), Some(NOT_YET_WITH_CONDITION));
    let said = format!("EVIDENCE a hundred such lines, one read: {taken:?}");
    writeln!(std::io::stderr(), "{said}").unwrap();
}

/// Beside `hasconfig:`, a remote URL without a value is refused by name, in the repository's file and in a global one.
/// Without such a line the repository opens, as with Git.
#[test]
fn include_if_hasconfig_with_a_url_without_a_value_is_refused() {
    let files = GlobalFiles::take();
    let sandbox = Sandbox::new("config_hasconfig_valueless");
    let (path, _) = repo(&sandbox, "work");
    let config = path.join(".git").join("config");
    let kept = std::fs::read_to_string(&config).unwrap();
    let valueless = "[remote \"o\"]\n\turl\n";
    let condition = "[includeIf \"hasconfig:remote.*.url:**\"]\n\tpath = none\n";
    files.set_xdg("");
    for (local, global) in [(valueless, condition.to_string()), ("", format!("{condition}{valueless}"))] {
        std::fs::write(&config, format!("{kept}{local}")).unwrap();
        files.set_home(&global);
        let error = native().open(&path).map(drop).unwrap_err();
        assert!(format!("{error:#}").contains("remote.o.url without a value"), "{error:#}");
    }
    for (local, global) in [(valueless, ""), ("", valueless)] {
        std::fs::write(&config, format!("{kept}{local}")).unwrap();
        files.set_home(global);
        assert_eq!(run(&path, &["rev-parse", "--is-inside-work-tree"]), "true\n");
        native().open(&path).unwrap_or_else(|error| panic!("{local}{global}: {error:#}"));
    }
}

/// Signing and the remote's settings come from the included file as `git config --get` has them; a command line's URL
/// is refused by name; outside a repository the global files count; a write goes to the file it means.
#[test]
fn include_if_hasconfig_reaches_what_a_person_sees_and_writes_stay_where_they_belong() {
    let files = GlobalFiles::take();
    let sandbox = Sandbox::new("config_hasconfig_seen");
    let (path, location) = repo(&sandbox, "work");
    run(&path, &["remote", "add", "origin", "https://h/team/work.git"]);
    let included = "[user]\n\tname = By Remote\n\temail = work@example.com\n\tsigningkey = ABCD\n[commit]\n\tgpgsign = true\n\
                    [remote \"origin\"]\n\tpushurl = https://h/push.git\n";
    let extra = sandbox.write(&sandbox.root, "by-remote.cfg", included);
    files.set_xdg("");
    files.set_home(&format!("[includeIf \"hasconfig:remote.*.url:https://h/**\"]\n\tpath = {}\n", forward(&extra)));
    let git = native();
    let author = git.configured_author(Some(&location)).expect("author").identity;
    assert_eq!((author.name.as_str(), author.email.as_str()), ("By Remote", "work@example.com"));
    let config = git2::Repository::open(&path).unwrap().config().unwrap();
    for key in
        ["user.name", "user.email", "user.signingkey", "commit.gpgsign", "remote.origin.pushurl", "remote.origin.url"]
    {
        let theirs = git_value(&path, key, false).map(|(value, _)| value);
        assert_eq!(config.get_string(key).ok(), theirs, "{key}");
    }
    let save = Remote { name: "origin".into(), url: "https://h/team/other.git".into(), account: String::new() };
    git.save_remote(&location, &save, false).expect("save the remote");
    let mut own =
        git2::Repository::open(&path).unwrap().config().unwrap().open_level(git2::ConfigLevel::Local).unwrap();
    own.set_str("user.email", "local@example.com").unwrap();
    assert_eq!(std::fs::read_to_string(&extra).unwrap(), included, "a write went into the included file");
    assert_eq!(git_value(&path, "user.email", false).unwrap().0, "local@example.com");
    assert_eq!(git.configured_author(Some(&location)).unwrap().identity.email, "local@example.com");

    let command_line = common::native([
        ("GIT_CONFIG_COUNT".to_string(), "1".to_string()),
        ("GIT_CONFIG_KEY_0".to_string(), "remote.c.url".to_string()),
        ("GIT_CONFIG_VALUE_0".to_string(), "https://h/c".to_string()),
    ]);
    let error = command_line.configured_author(Some(&location)).unwrap_err();
    assert!(format!("{error:#}").contains("remote.c.url"), "{error:#}");

    files.set_home(&format!(
        "[user]\n\tname = Plain\n[includeIf \"hasconfig:remote.*.url:https://h/**\"]\n\tpath = {}\n\
         [remote \"g\"]\n\turl = https://h/g\n",
        forward(&extra)
    ));
    let theirs = git_value(&sandbox.root, "user.name", true).unwrap().0;
    assert_eq!(native().configured_author(None).expect("global only").identity.name, theirs);
}

/// Without `HOME` (and `USERPROFILE`) Git passes over a `worktree:~/` condition, and so does libgit2: no error, and what
/// follows is read. The read is made in a process of its own, which starts without them.
#[test]
fn include_if_worktree_without_a_home_folder_is_passed_over() {
    const CHILD: &str = "SGD_NO_HOME_REPOSITORY";
    if let Some(path) = std::env::var_os(CHILD) {
        let repository = git2::Repository::open(path).expect("open without a home folder");
        let config = repository.config().expect("the configuration");
        assert_eq!(config.get_string("probe.after").expect("what follows"), "yes");
        assert!(config.get_string("probe.hit").is_err());
        return;
    }
    let sandbox = Sandbox::new("config_no_home");
    let (path, _) = repo(&sandbox, "work");
    let extra = sandbox.write(&sandbox.root, "by.cfg", "[probe]\n\thit = yes\n");
    let config = path.join(".git").join("config");
    let kept = std::fs::read_to_string(&config).unwrap();
    let condition = format!("[includeIf \"worktree:~/x/\"]\n\tpath = {}\n[probe]\n\tafter = yes\n", forward(&extra));
    std::fs::write(&config, format!("{kept}{condition}")).unwrap();
    let without = |command: &mut std::process::Command| {
        let output =
            command.env_remove("HOME").env_remove("USERPROFILE").env_remove("XDG_CONFIG_HOME").output().unwrap();
        (output.status.success(), String::from_utf8_lossy(&output.stdout).into_owned())
    };
    let theirs = without(common::command().current_dir(&path).args(["config", "--get", "probe.after"]));
    assert_eq!(theirs, (true, "yes\n".to_string()));
    assert!(!without(common::command().current_dir(&path).args(["config", "--get", "probe.hit"])).0);
    let name = "include_if_worktree_without_a_home_folder_is_passed_over";
    let mut child = std::process::Command::new(std::env::current_exe().unwrap());
    child.args([name, "--exact", "--nocapture"]).env(CHILD, &path);
    let (passed, said) = without(&mut child);
    assert!(passed && said.contains("1 passed"), "{said}");
}

/// A `hasconfig:` line in a file that the global file includes, and one in the `config.worktree` of a linked worktree:
/// both are followed, and a remote changed in the repository's file is seen by the next read of a running application.
/// What the included file sets hides a file from the status.
#[test]
fn include_if_hasconfig_in_an_included_file_and_in_config_worktree_is_read_again() {
    let files = GlobalFiles::take();
    let sandbox = Sandbox::new("config_hasconfig_deeper");
    let (main, main_location) = repo(&sandbox, "work");
    let linked = sandbox.root.join("linked");
    run(&main, &["worktree", "add", "-b", "other", &forward(&linked)]);
    run(&main, &["remote", "add", "origin", "https://h/a"]);
    let ignore = sandbox.write(&sandbox.root, "ignore", "u.txt\n");
    let hidden =
        sandbox.write(&sandbox.root, "hidden.cfg", &format!("[core]\n\texcludesFile = {}\n", forward(&ignore)));
    let on = format!("[includeIf \"hasconfig:remote.*.url:https://h/**\"]\n\tpath = {}\n", forward(&hidden));
    let holder = sandbox.write(&sandbox.root, "holder.cfg", &on);
    files.set_xdg("");
    let shown = |git: &Git, location: &RepositoryLocation, path: &Path| {
        let ours = git.status(location).expect("status").changes.len();
        let theirs = run(path, &["status", "--porcelain"]).lines().count();
        assert_eq!(ours, theirs, "{}", path.display());
        ours
    };
    for in_config_worktree in [false, true] {
        let (path, location) = match in_config_worktree {
            false => {
                files.set_home(&format!("[include]\n\tpath = {}\n", forward(&holder)));
                (main.clone(), main_location.clone())
            }
            true => {
                files.set_home("");
                run(&main, &["config", "extensions.worktreeConfig", "true"]);
                run(&linked, &["config", "--worktree", "include.path", &forward(&holder)]);
                (linked.clone(), native().open(&linked).expect("the linked worktree"))
            }
        };
        sandbox.write(&path, "u.txt", "untracked\n");
        let git = native();
        for (url, count) in [("https://h/a", 0), ("https://other/a", 1), ("https://h/b", 0)] {
            run(&main, &["remote", "set-url", "origin", url]);
            assert_eq!(shown(&git, &location, &path), count, "{url}, in config.worktree: {in_config_worktree}");
        }
        assert!(git.cli_attempts().is_empty());
    }
}

/// Files of `hasconfig:` that lead back to themselves end as Git ends them; two in a row are both read.
#[test]
fn include_if_hasconfig_in_a_circle_is_refused_as_git_stops() {
    let files = GlobalFiles::take();
    let sandbox = Sandbox::new("config_hasconfig_circle");
    let (path, _) = repo(&sandbox, "work");
    run(&path, &["remote", "add", "origin", "https://h/a"]);
    let (first, second) = (sandbox.root.join("first"), sandbox.root.join("second"));
    let on = |file: &Path| format!("[includeIf \"hasconfig:remote.*.url:https://h/**\"]\n\tpath = {}\n", forward(file));
    files.set_xdg("");
    files.set_home(&on(&first));
    std::fs::write(&first, format!("[probe]\n\ta = yes\n{}", on(&second))).unwrap();
    for (what, more, ends_well) in [
        ("two in a row", String::new(), true),
        ("back by hasconfig", on(&first), false),
        ("back by include", format!("[include]\n\tpath = {}\n", forward(&home().join(".gitconfig"))), false),
    ] {
        std::fs::write(&second, format!("[probe]\n\tb = yes\n{more}")).unwrap();
        let theirs = common::command().current_dir(&path).args(["config", "--get", "probe.b"]).output().unwrap();
        assert_eq!(theirs.status.success(), ends_well, "{what}: Git");
        match native().open(&path) {
            Ok(_) => {
                assert!(ends_well, "{what}");
                let config = git2::Repository::open(&path).unwrap().config().unwrap();
                assert_eq!(config.get_string("probe.b").unwrap(), "yes", "{what}");
            }
            Err(error) => {
                assert!(!ends_well && format!("{error:#}").contains("include depth"), "{what}: {error:#}");
            }
        }
    }
}

/// One handle that stays open sees a remote added, renamed, changed and removed, by Git and by libgit2, in the
/// repository's file, `config.worktree` and the global file: the URLs are collected again when any file is read again.
#[test]
fn include_if_hasconfig_follows_a_remote_that_changes_under_one_handle() {
    let files = GlobalFiles::take();
    let sandbox = Sandbox::new("config_hasconfig_reload");
    let (path, _) = repo(&sandbox, "work");
    let extra = sandbox.write(&sandbox.root, "by-remote.cfg", "[user]\n\tname = By Remote\n");
    files.set_xdg("");
    let global = format!(
        "[user]\n\tname = Plain\n[includeIf \"hasconfig:remote.*.url:https://h/**\"]\n\tpath = {}\n",
        forward(&extra)
    );
    files.set_home(&global);
    let repository = git2::Repository::open(&path).unwrap();
    let mut held = repository.config().unwrap();
    let check = |held: &git2::Config, step: &str, expected: &str| {
        assert_eq!(held.get_string("user.name").unwrap(), expected, "{step}");
        assert_eq!(git_value(&path, "user.name", false).unwrap().0, expected, "{step}: Git");
    };
    check(&held, "no remote", "Plain");
    run(&path, &["remote", "add", "origin", "https://h/a"]);
    check(&held, "added", "By Remote");
    run(&path, &["remote", "set-url", "origin", "https://other/a"]);
    check(&held, "changed", "Plain");
    run(&path, &["remote", "set-url", "origin", "https://h/b"]);
    check(&held, "changed back", "By Remote");
    run(&path, &["remote", "rename", "origin", "upstream"]);
    check(&held, "renamed", "By Remote");
    run(&path, &["remote", "remove", "upstream"]);
    check(&held, "removed", "Plain");
    held.set_str("remote.mine.url", "https://h/mine").unwrap();
    check(&held, "added by libgit2", "By Remote");
    held.set_str("remote.mine.url", "https://other/mine").unwrap();
    check(&held, "changed by libgit2", "Plain");
    held.set_str("remote.mine.url", "https://h/mine").unwrap();
    check(&held, "changed back by libgit2", "By Remote");
    held.remove("remote.mine.url").unwrap();
    check(&held, "removed by libgit2", "Plain");
    run(&path, &["config", "extensions.worktreeConfig", "true"]);
    run(&path, &["config", "--worktree", "remote.w.url", "https://h/w"]);
    // (a `config.worktree` that was not there when the handle was made is a level it does not have)
    check(&repository.config().unwrap(), "in config.worktree", "By Remote");
    let held = repository.config().unwrap();
    run(&path, &["config", "--worktree", "--unset", "remote.w.url"]);
    check(&held, "gone from config.worktree", "Plain");
    files.set_home(&format!("{global}[remote \"g\"]\n\turl = https://h/g\n"));
    check(&held, "added to the global file", "By Remote");
    files.set_home(&global);
    check(&held, "removed from the global file", "Plain");
}
