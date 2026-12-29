//! Submodules as sub-repositories: the list from files (recorded commit, initialized or not, HEAD and branch), what
//! `.gitmodules` declares, the commits between the recorded and the checked-out commit, the count of changes inside,
//! the superproject of a submodule checkout, and the writes (initialize, check out the recorded or the latest commit,
//! sync the URL, add, remove), each compared with what Git itself reports. Port of `SubmoduleRepositoryTests.cs`.
//!
//! The submodules' remotes are local folders, so the commands that clone from them need `protocol.file.allow=always`.
//! The tests give it to their own Git commands with `-c`; the library's Git gets a private global file that allows it
//! (`GIT_CONFIG_GLOBAL` in its own environment), as the C# tests' `CoreAsync` does.

mod common;

use common::{Sandbox, run};
use sgd_core::{Cancel, Git, RepositoryLocation, SubmoduleDeclaration, parse_declarations, submodule_path};
use std::path::{Path, PathBuf};

/// Local clones allowed, and no line-ending conversion in the clones: the library's Git runs without the system
/// configuration, so a checkout converted by the system's `core.autocrlf` would look modified to it.
const FILE_PROTOCOL: [&str; 4] = ["-c", "protocol.file.allow=always", "-c", "core.autocrlf=false"];
/// A superproject with three submodules cloned by `git submodule add` from local repositories (their Git directories
/// under `.git/modules`): `libs/web`, `libs/api` and `tools/lint`; `tools/lint` is deinitialized afterwards. Each
/// upstream has two commits on main.
fn superproject(sandbox: &Sandbox) -> (PathBuf, PathBuf) {
    let upstreams = sandbox.path(&["upstreams"]);
    for name in ["web", "api", "lint"] {
        let upstream = sandbox.init(&format!("upstreams/{name}"));
        sandbox.write(&upstream, "README.md", &format!("{name}\n"));
        sandbox.commit(&upstream, &format!("Start {name}"));
        sandbox.write(&upstream, "src/one.txt", &format!("{name} one\n"));
        sandbox.commit(&upstream, &format!("Add one to {name}"));
    }
    let sup = sandbox.init("super");
    sandbox.write(&sup, "README.md", "super\n");
    sandbox.commit(&sup, "Start");
    for (name, path) in [("web", "libs/web"), ("api", "libs/api"), ("lint", "tools/lint")] {
        let upstream = upstreams.join(name);
        let mut args = FILE_PROTOCOL.to_vec();
        args.extend(["submodule", "add", "--quiet", upstream.to_str().unwrap(), path]);
        run(&sup, &args);
    }
    sandbox.commit(&sup, "Add the submodules");
    run(&sup, &["submodule", "deinit", "--quiet", "--", "tools/lint"]);
    (sup, upstreams)
}

/// The library's Git with a private global file that allows local clones (C#: `CoreAsync`).
fn core(_sandbox: &Sandbox) -> Git {
    // One file for the whole program: libgit2's search paths are set once in a process.
    static GLOBAL: std::sync::OnceLock<(Sandbox, PathBuf)> = std::sync::OnceLock::new();
    let (_, global) = GLOBAL.get_or_init(|| {
        let home = Sandbox::new("submodules_global_file");
        let file = home.write(
            &home.root,
            "private.gitconfig",
            "[user]
	name = Core Tests
	email = core-tests@example.invalid
[init]
	defaultBranch = main
[advice]
	detachedHead = false
[protocol \"file\"]
	allow = always
",
        );
        (home, file)
    });
    common::native(vec![
        ("GIT_CONFIG_GLOBAL".to_string(), global.to_string_lossy().into_owned()),
        ("GIT_CONFIG_NOSYSTEM".to_string(), "1".to_string()),
    ])
}

fn head(directory: &Path) -> String {
    run(directory, &["rev-parse", "HEAD"]).trim().to_string()
}

fn open(git: &Git, path: &Path) -> RepositoryLocation {
    git.open(path).unwrap()
}

fn same_path(left: &Path, right: &Path) -> bool {
    match (std::fs::canonicalize(left), std::fs::canonicalize(right)) {
        (Ok(a), Ok(b)) => a == b,
        _ => left == right,
    }
}

fn texts(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

#[test]
fn the_list_comes_from_files_and_matches_git() {
    let sandbox = Sandbox::new("the_list_comes_from_files_and_matches_git");
    let (sup, _) = superproject(&sandbox);
    let web = sup.join("libs").join("web");
    run(&web, &["switch", "--quiet", "-c", "feature"]);
    sandbox.write(&web, "src/two.txt", "two\n");
    let moved = sandbox.commit(&web, "Two");
    // packed-refs only: the branch is read from packed-refs.
    run(&sup.join("libs").join("api"), &["pack-refs", "--all"]);

    let git = core(&sandbox);
    let location = open(&git, &sup);
    let list = git.list_submodules(&location).unwrap();
    assert_eq!(
        list.iter().map(|entry| entry.path.as_str()).collect::<Vec<_>>(),
        ["libs/api", "libs/web", "tools/lint"]
    );

    let staged = run(&sup, &["ls-files", "--stage", "--", "libs/web", "libs/api", "tools/lint"]);
    for line in staged.lines() {
        let fields: Vec<&str> = line.split([' ', '\t']).collect();
        let entry = list.iter().find(|entry| entry.path == fields[3]).unwrap();
        assert_eq!(entry.recorded, fields[1]);
    }

    let api = list.iter().find(|entry| entry.path == "libs/api").unwrap();
    assert!(api.is_initialized());
    assert_eq!(api.head.as_deref(), Some(head(&sup.join("libs").join("api")).as_str()));
    // `git submodule add` leaves the clone on its branch.
    assert_eq!(api.branch.as_deref(), Some("main"));
    assert_eq!(Some(&api.recorded), api.head.as_ref());
    assert_eq!(api.name(), "api");

    let web_entry = list.iter().find(|entry| entry.path == "libs/web").unwrap();
    assert_eq!(web_entry.head.as_deref(), Some(moved.as_str()));
    assert_eq!(web_entry.branch.as_deref(), Some("feature"));
    assert_ne!(Some(&web_entry.recorded), web_entry.head.as_ref());

    let lint = list.iter().find(|entry| entry.path == "tools/lint").unwrap();
    assert!(!lint.is_initialized());
    assert_eq!(lint.head, None);
    assert_eq!(lint.checkout(), None);

    // The initialized ones are what the "changed inside" scan reads.
    let mut checkouts: Vec<String> =
        git.list_submodule_checkouts(&location).unwrap().into_iter().map(|item| item.path).collect();
    checkouts.sort();
    assert_eq!(checkouts, ["libs/api", "libs/web"]);
}

#[test]
fn a_branch_in_packed_refs_is_read_from_there() {
    let sandbox = Sandbox::new("a_branch_in_packed_refs_is_read_from_there");
    let (sup, _) = superproject(&sandbox);
    let api = sup.join("libs").join("api");
    run(&api, &["switch", "--quiet", "-c", "packed"]);
    run(&api, &["pack-refs", "--all"]);
    let git = core(&sandbox);
    let list = git.list_submodules(&open(&git, &sup)).unwrap();
    let entry = list.iter().find(|item| item.path == "libs/api").unwrap();
    assert_eq!(entry.branch.as_deref(), Some("packed"));
    assert_eq!(entry.head.as_deref(), Some(head(&api).as_str()));
}

#[test]
fn compare_counts_and_lists_the_commits_between_recorded_and_checked_out() {
    let sandbox = Sandbox::new("compare_counts_and_lists_the_commits_between_recorded_and_checked_out");
    let (sup, _) = superproject(&sandbox);
    let web = sup.join("libs").join("web");
    let recorded = head(&web);
    let mut added = Vec::new();
    for index in 1..=3 {
        sandbox.write(&web, &format!("src/new{index}.txt"), &format!("{index}\n"));
        added.push(sandbox.commit(&web, &format!("New {index}")));
    }
    let git = core(&sandbox);
    let cancel = Cancel::new();
    let newest = added[2].clone();

    let ahead = git.compare_submodule_commits(&web, &recorded, &newest, 2, &cancel).unwrap();
    assert!(ahead.is_comparable());
    assert_eq!((ahead.ahead, ahead.behind), (3, 0));
    assert_eq!(
        ahead.ahead_commits.iter().map(|commit| commit.id.clone()).collect::<Vec<_>>(),
        [added[2].clone(), added[1].clone()]
    );
    assert_eq!(ahead.from.as_ref().unwrap().subject, "Add one to web");
    assert_eq!(ahead.to.as_ref().unwrap().subject, "New 3");
    // The new commits were made in the submodule and never pushed: no remote-tracking branch has them.
    assert_eq!(ahead.to_on_remote, Some(false));

    let back = git.compare_submodule_commits(&web, &newest, &recorded, 10, &cancel).unwrap();
    assert_eq!((back.ahead, back.behind), (0, 3));
    assert_eq!(back.behind_commits.len(), 3);
    // Nothing of its own: whether a remote has it is not asked (the recorded commit's history holds it).
    assert_eq!(back.to_on_remote, None);

    // The same commit: its subject, no distance.
    let same = git.compare_submodule_commits(&web, &recorded, &recorded, 10, &cancel).unwrap();
    assert!(same.is_comparable());
    assert_eq!((same.ahead, same.behind), (0, 0));
    assert_eq!(same.to.as_ref().unwrap().subject, "Add one to web");
    assert_eq!(same.from, same.to);

    // A commit others can fetch: the recorded one checked out on top of an upstream commit.
    run(&web, &["fetch", "--quiet", "origin"]);
    let parent = run(&web, &["rev-parse", "origin/main~1"]).trim().to_string();
    let pushed = git.compare_submodule_commits(&web, &parent, &recorded, 10, &cancel).unwrap();
    assert_eq!((pushed.ahead, pushed.behind), (1, 0));
    assert_eq!(pushed.to_on_remote, Some(true));

    let counted = run(&web, &["rev-list", "--left-right", "--count", &format!("{recorded}...{newest}")]);
    let expected: Vec<&str> = counted.trim().split('\t').collect();
    assert_eq!(expected[0], ahead.behind.to_string());
    assert_eq!(expected[1], ahead.ahead.to_string());

    // The distance alone: (ahead, behind).
    assert_eq!(git.count_submodule_distance(&web, &recorded, &newest, &cancel).unwrap(), Some((3, 0)));
    assert_eq!(git.count_submodule_distance(&web, &newest, &recorded, &cancel).unwrap(), Some((0, 3)));
    assert_eq!(
        git.count_submodule_distance(&web, "0123456789abcdef0123456789abcdef01234567", &newest, &cancel).unwrap(),
        None
    );
}

#[test]
fn compare_names_a_commit_the_submodule_does_not_have() {
    let sandbox = Sandbox::new("compare_names_a_commit_the_submodule_does_not_have");
    let (sup, _) = superproject(&sandbox);
    let web = sup.join("libs").join("web");
    let current = head(&web);
    let unknown = "0123456789abcdef0123456789abcdef01234567";
    let git = core(&sandbox);
    let result = git.compare_submodule_commits(&web, unknown, &current, 5, &Cancel::new()).unwrap();
    assert!(!result.is_comparable());
    assert!(result.from_missing);
    assert!(!result.to_missing);
    assert_eq!(result.from, None);
    assert_eq!(result.to.as_ref().unwrap().id, current);

    // Both missing.
    let neither = git
        .compare_submodule_commits(&web, unknown, "fedcba9876543210fedcba9876543210fedcba98", 5, &Cancel::new())
        .unwrap();
    assert!(neither.from_missing && neither.to_missing);
}

#[test]
fn changes_inside_are_counted_up_to_the_limit() {
    let sandbox = Sandbox::new("changes_inside_are_counted_up_to_the_limit");
    let (sup, _) = superproject(&sandbox);
    let api = sup.join("libs").join("api");
    sandbox.write(&api, "src/one.txt", "edited\n");
    sandbox.write(&api, "notes.txt", "new\n");
    sandbox.write(&api, "build/a.txt", "a\n");
    sandbox.write(&api, "build/b.txt", "b\n");
    let git = core(&sandbox);
    let cancel = Cancel::new();
    let checkout = git
        .list_submodules(&open(&git, &sup))
        .unwrap()
        .into_iter()
        .find(|entry| entry.path == "libs/api")
        .unwrap()
        .checkout()
        .unwrap();
    // Each entry git status lists (the modified file, the untracked file, the untracked folder), with the
    // configuration the library's Git has (the private file, no system file: line endings decide what is modified).
    let global = sandbox.path(&["private.gitconfig"]);
    let listed = common::run_with(
        &[("GIT_CONFIG_GLOBAL", global.to_str().unwrap()), ("GIT_CONFIG_NOSYSTEM", "1")],
        &api,
        &["status", "--porcelain=v2", "-z", "--no-renames"],
    );
    let expected = listed.split('\0').filter(|record| !record.is_empty()).count();
    assert!(expected >= 3);
    assert_eq!(git.count_changes_inside(&checkout, 100, &cancel).unwrap(), expected);
    assert_eq!(git.count_changes_inside(&checkout, 2, &cancel).unwrap(), 2);
    assert!(git.has_changes_inside(&checkout, &cancel).unwrap());
}

#[test]
fn declarations_come_from_gitmodules() {
    let sandbox = Sandbox::new("declarations_come_from_gitmodules");
    let (sup, _) = superproject(&sandbox);
    run(&sup, &["config", "--file", ".gitmodules", "submodule.libs/web.branch", "main"]);
    let git = core(&sandbox);
    let declarations = git.read_submodule_declarations(&open(&git, &sup), &Cancel::new()).unwrap();
    assert_eq!(
        declarations.iter().map(|item| item.path.as_str()).collect::<Vec<_>>(),
        ["libs/web", "libs/api", "tools/lint"]
    );
    let web = declarations.iter().find(|item| item.path == "libs/web").unwrap();
    assert_eq!(web.name, "libs/web");
    assert_eq!(web.branch.as_deref(), Some("main"));
    assert!(web.url.as_deref().unwrap().ends_with("web"));
    assert_eq!(declarations.iter().find(|item| item.path == "libs/api").unwrap().branch, None);

    // A name may hold dots; the key is after the last one.
    let parsed = parse_declarations("submodule.v1.2.path\nlib\0submodule.v1.2.url\nhttps://example.com/lib.git\0");
    assert_eq!(
        parsed,
        [SubmoduleDeclaration {
            name: "v1.2".into(),
            path: "lib".into(),
            url: Some("https://example.com/lib.git".into()),
            branch: None
        }]
    );
    // A section without a path is not a submodule; keys in any case; backslashes and edge slashes in a path.
    let parsed = parse_declarations(
        "submodule.a.url\nx\0submodule.b.PATH\n\\libs\\b/\0submodule.b.Branch\nmain\0other.c.path\nz\0",
    );
    assert_eq!(parsed.len(), 1);
    assert_eq!(
        (parsed[0].name.as_str(), parsed[0].path.as_str(), parsed[0].branch.as_deref()),
        ("b", "libs/b", Some("main"))
    );
}

#[test]
fn a_submodule_checkout_names_its_superproject() {
    let sandbox = Sandbox::new("a_submodule_checkout_names_its_superproject");
    let (sup, _) = superproject(&sandbox);
    let git = core(&sandbox);
    let web = sup.join("libs").join("web");
    let link = git.find_superproject(&web).expect("web is a submodule");
    assert!(same_path(&sup, &link.worktree));
    assert_eq!(link.path, "libs/web");
    assert_eq!(link.name(), "super");
    // Git agrees.
    assert!(same_path(&sup, Path::new(run(&web, &["rev-parse", "--show-superproject-working-tree"]).trim())));

    assert_eq!(git.find_superproject(&sup), None);
    // A folder inside the superproject that is not a submodule, and a repository nested without being a submodule.
    std::fs::create_dir_all(sup.join("docs")).unwrap();
    assert_eq!(git.find_superproject(&sup.join("docs")), None);
    let nested = sup.join("scratch");
    std::fs::create_dir_all(&nested).unwrap();
    run(&nested, &["init", "--quiet"]);
    assert_eq!(git.find_superproject(&nested), None);
}

#[test]
fn unreferenced_commits_are_counted_only_for_a_detached_checkout() {
    let sandbox = Sandbox::new("unreferenced_commits_are_counted_only_for_a_detached_checkout");
    let (sup, _) = superproject(&sandbox);
    let web = sup.join("libs").join("web");
    run(&web, &["checkout", "--quiet", "--detach"]);
    sandbox.write(&web, "loose.txt", "loose\n");
    sandbox.commit(&web, "On no branch");
    let git = core(&sandbox);
    let cancel = Cancel::new();
    let location = open(&git, &sup);
    let find =
        |git: &Git| git.list_submodules(&location).unwrap().into_iter().find(|entry| entry.path == "libs/web").unwrap();
    let detached = find(&git);
    assert_eq!(detached.branch, None);
    assert_eq!(git.count_unreferenced_commits(&detached, &cancel).unwrap(), Some(1));
    // A checkout Git cannot count answers unknown, not zero.
    run(&web, &["checkout", "--quiet", "--orphan", "empty"]);
    assert_eq!(git.count_unreferenced_commits(&detached, &cancel).unwrap(), None);
    run(&web, &["switch", "--quiet", "-c", "keep"]);
    let on_branch = find(&git);
    assert_eq!(git.count_unreferenced_commits(&on_branch, &cancel).unwrap(), Some(0));
    // An uninitialized submodule has nothing to count.
    let lint = git.list_submodules(&location).unwrap().into_iter().find(|entry| entry.path == "tools/lint").unwrap();
    assert_eq!(git.count_unreferenced_commits(&lint, &cancel).unwrap(), Some(0));
}

#[test]
fn a_submodule_path_stays_inside_the_checkout() {
    assert!(submodule_path("C:/elsewhere").is_err());
    assert!(submodule_path("../outside").is_err());
    assert_eq!(submodule_path(" /libs\\a/ ").unwrap(), "libs/a");
}

#[test]
fn a_cancelled_read_stops_before_git_starts() {
    let sandbox = Sandbox::new("a_cancelled_read_stops_before_git_starts");
    let (sup, _) = superproject(&sandbox);
    let git = core(&sandbox);
    let location = open(&git, &sup);
    let cancel = Cancel::new();
    cancel.cancel();
    let error = git.read_submodule_declarations(&location, &cancel).unwrap_err();
    assert!(sgd_core::is_cancelled(&error));
    let web = sup.join("libs").join("web");
    let error = git.compare_submodule_commits(&web, &head(&web), &head(&web), 1, &cancel).unwrap_err();
    assert!(sgd_core::is_cancelled(&error));
}

// ---------------------------------------------------------------------------------------------------- the writes

#[test]
fn initialize_clones_and_checks_out_the_recorded_commit() {
    let sandbox = Sandbox::new("initialize_clones_and_checks_out_the_recorded_commit");
    let (sup, _) = superproject(&sandbox);
    let git = core(&sandbox);
    let location = open(&git, &sup);
    git.initialize_submodules(&location, &texts(&["tools/lint"]), None, &Cancel::new()).unwrap();

    let lint = git.list_submodules(&location).unwrap().into_iter().find(|entry| entry.path == "tools/lint").unwrap();
    assert!(lint.is_initialized());
    assert_eq!(lint.head.as_ref(), Some(&lint.recorded));
    assert_eq!(lint.recorded, head(&sup.join("tools").join("lint")));
    assert!(
        run(&sup, &["config", "--name-only", "--get-regexp", "^submodule\\."]).contains("submodule.tools/lint.url")
    );
    assert!(git.status(&location).unwrap().changes.is_empty());

    assert!(git.initialize_submodules(&location, &[], None, &Cancel::new()).is_err());
}

#[test]
fn check_out_recorded_and_latest_move_the_submodule_as_git_does() {
    let sandbox = Sandbox::new("check_out_recorded_and_latest_move_the_submodule_as_git_does");
    let (sup, upstreams) = superproject(&sandbox);
    let web = sup.join("libs").join("web");
    let recorded = head(&web);
    // A local commit in the submodule moves it away from the recorded commit.
    sandbox.write(&web, "local.txt", "local\n");
    sandbox.commit(&web, "Local");
    // The upstream moves on.
    let upstream = upstreams.join("web");
    sandbox.write(&upstream, "src/three.txt", "three\n");
    let latest = sandbox.commit(&upstream, "Three upstream");

    let git = core(&sandbox);
    let cancel = Cancel::new();
    let location = open(&git, &sup);
    git.check_out_recorded_submodules(&location, &texts(&["libs/web"]), None, &cancel).unwrap();
    assert_eq!(head(&web), recorded);
    assert!(git.status(&location).unwrap().changes.is_empty());

    git.check_out_latest_submodule(&location, "libs/web", None, &cancel).unwrap();
    assert_eq!(head(&web), latest);
    let changes = git.status(&location).unwrap().changes;
    assert_eq!(changes.len(), 1);
    assert!(changes[0].path == "libs/web" && changes[0].is_submodule && changes[0].worktree_code == 'M');

    // Every initialized submodule back to its recorded commit (an empty list means all of them).
    git.check_out_recorded_submodules(&location, &[], None, &cancel).unwrap();
    assert_eq!(head(&web), recorded);
    let lint = git.list_submodules(&location).unwrap().into_iter().find(|entry| entry.path == "tools/lint").unwrap();
    assert!(!lint.is_initialized());
}

#[test]
fn sync_copies_the_url_from_gitmodules() {
    let sandbox = Sandbox::new("sync_copies_the_url_from_gitmodules");
    let (sup, upstreams) = superproject(&sandbox);
    let moved = upstreams.join("web-moved");
    std::fs::rename(upstreams.join("web"), &moved).unwrap();
    let moved_text = moved.to_str().unwrap();
    run(&sup, &["config", "--file", ".gitmodules", "submodule.libs/web.url", moved_text]);
    let git = core(&sandbox);
    let location = open(&git, &sup);
    git.sync_submodule_url(&location, "libs/web").unwrap();
    assert_eq!(run(&sup, &["config", "submodule.libs/web.url"]).trim(), moved_text);
    assert_eq!(run(&sup.join("libs").join("web"), &["config", "remote.origin.url"]).trim(), moved_text);
}

/// A person saves new files in both places of a submodule while its repository is downloaded, then cancels the add.
#[test]
fn cancelling_a_submodule_add_preserves_new_files_in_both_destinations() {
    let sandbox = Sandbox::new("cancel_add_files");
    let source = sandbox.init("upstreams/big");
    // (some MB that do not compress, so that the download reports while it runs)
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    for file in 0..8 {
        let data: Vec<u8> = std::iter::repeat_with(|| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state.to_le_bytes()
        })
        .take(125_000)
        .flatten()
        .collect();
        sandbox.write_bytes(&source, &format!("data/{file}.bin"), &data);
    }
    sandbox.commit(&source, "big");
    let sup = sandbox.init("super");
    sandbox.commit(&sup, "Start");
    let git = core(&sandbox);
    let location = open(&git, &sup);
    let folder = sup.join("libs/web");
    let modules = location.git_directory.join("modules/libs/web");
    let index = run(&sup, &["ls-files", "--stage"]);
    let config = std::fs::read_to_string(location.common_directory.join("config")).unwrap();

    // adds `source` at `relative` and cancels at the first report of the download; `meanwhile` runs just before
    let address = source.to_str().unwrap();
    let cancelled_add = |relative: &str, meanwhile: &dyn Fn()| {
        let cancel = Cancel::new();
        let progress = |report: sgd_core::Progress| {
            if report.phase == "Receiving objects" && report.can_cancel && !cancel.is_cancelled() {
                meanwhile();
                cancel.cancel();
            }
        };
        let error = git.add_submodule(&location, address, relative, None, Some(&progress), &cancel).unwrap_err();
        assert!(cancel.is_cancelled(), "{error:?}");
        error
    };

    let error = cancelled_add("libs/web", &|| {
        sandbox.write(&folder, "notes/draft.txt", "unfinished work\n");
        sandbox.write(&modules, "notes/review.txt", "keep this too\n");
    });
    assert_eq!(std::fs::read(folder.join("notes/draft.txt")).unwrap(), b"unfinished work\n");
    assert_eq!(std::fs::read(modules.join("notes/review.txt")).unwrap(), b"keep this too\n");
    assert_eq!(run(&sup, &["ls-files", "--stage"]), index);
    assert!(!sup.join(".gitmodules").exists());
    assert_eq!(std::fs::read_to_string(location.common_directory.join("config")).unwrap(), config);
    let said = format!("{error:#}").replace('\\', "/");
    assert!(said.contains("These paths were left in place. Review them before retrying."), "{said:?}");
    // named: the folder of the call's own that stays because of the file in it. The checkout folder is made only after
    // the download, so the one there now is the person's and not the call's.
    let holds = modules.parent().unwrap().to_string_lossy().replace('\\', "/");
    assert_eq!(said.lines().next(), Some("Cancelled, but not everything could be taken back. See Details."));
    let named = said.split_once("before retrying.\n\n").unwrap().1;
    assert!(named.lines().count() == 1 && named.ends_with(&holds), "one line, {holds}: {said:?}");
    assert!(!said.contains("libs/web"), "{said:?}");

    // once the person has moved them away, the same add goes through
    std::fs::remove_dir_all(&folder).unwrap();
    std::fs::remove_dir_all(&modules).unwrap();
    git.add_submodule(&location, address, "libs/web", None, None, &Cancel::new()).unwrap();
    assert!(folder.join("data/0.bin").is_file());

    // with nothing of anybody else in them, a cancel stays the plain cancel
    let error = cancelled_add("libs/other", &|| {});
    assert!(sgd_core::is_cancelled(&error), "{error:?}");
    assert!(!format!("{error:#}").contains("left in place"), "{error:#}");
    assert!(!sup.join("libs/other").exists());
    assert!(!location.git_directory.join("modules/libs/other").exists());

    // an empty folder that the person made before the add is not the call's, and stays
    std::fs::create_dir_all(sup.join("given/web")).unwrap();
    let error = cancelled_add("given/web", &|| {});
    assert!(sgd_core::is_cancelled(&error), "{error:?}");
    assert!(sup.join("given/web").is_dir());
    assert!(!location.git_directory.join("modules/given").exists());
    // (nor when the add fails after its files began: a branch that the source does not have)
    git.add_submodule(&location, address, "given/web", Some("none"), None, &Cancel::new()).unwrap_err();
    assert_eq!(std::fs::read_dir(sup.join("given/web")).expect("the person's folder").count(), 0);
    assert!(!location.git_directory.join("modules/given").exists());
    git.add_submodule(&location, address, "given/web", None, None, &Cancel::new()).unwrap();
    assert!(sup.join("given/web/data/0.bin").is_file());
}

#[test]
fn add_and_remove_leave_what_git_leaves() {
    let sandbox = Sandbox::new("add_and_remove_leave_what_git_leaves");
    let (sup, _) = superproject(&sandbox);
    let extra = sandbox.init("upstreams/extra");
    sandbox.write(&extra, "README.md", "extra\n");
    let tip = sandbox.commit(&extra, "Start extra");
    run(&extra, &["branch", "stable"]);
    let git = core(&sandbox);
    let cancel = Cancel::new();
    let location = open(&git, &sup);

    git.add_submodule(&location, extra.to_str().unwrap(), "libs\\extra", Some("stable"), None, &cancel).unwrap();
    assert_eq!(head(&sup.join("libs").join("extra")), tip);
    assert!(run(&sup, &["config", "--file", ".gitmodules", "submodule.libs/extra.url"]).trim().ends_with("extra"));
    assert_eq!(run(&sup, &["config", "--file", ".gitmodules", "submodule.libs/extra.branch"]).trim(), "stable");
    let mut staged: Vec<String> = run(&sup, &["diff", "--cached", "--name-only"]).lines().map(str::to_string).collect();
    staged.sort();
    assert_eq!(staged, [".gitmodules", "libs/extra"]);
    assert!(
        git.list_submodules(&location)
            .unwrap()
            .iter()
            .any(|entry| entry.path == "libs/extra" && entry.is_initialized())
    );

    git.remove_submodule(&location, "libs/web", &Default::default()).unwrap();
    let web = sup.join("libs").join("web");
    assert!(!(web.is_dir() && std::fs::read_dir(&web).unwrap().next().is_some()));
    assert_eq!(run(&sup, &["ls-files", "--", "libs/web"]).trim(), "");
    assert!(!run(&sup, &["show", ":.gitmodules"]).contains("libs/web"));
    assert!(git.list_submodules(&location).unwrap().iter().all(|entry| entry.path != "libs/web"));
    // Git keeps the submodule's own repository, so its commits are not lost.
    assert!(sup.join(".git").join("modules").join("libs").join("web").is_dir());

    assert!(git.add_submodule(&location, extra.to_str().unwrap(), "../outside", None, None, &cancel).is_err());
    assert!(git.add_submodule(&location, "  ", "libs/blank", None, None, &cancel).is_err());
}
