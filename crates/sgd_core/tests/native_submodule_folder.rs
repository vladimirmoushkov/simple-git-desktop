//! A submodule whose folder is reached through a link is refused, as with Git 2.56.1, before anything is changed: in the
//! checkout and in the repository that the link leads to. On Windows the link is a junction.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::*;
use std::path::{Path, PathBuf};
use support::*;

const REFUSED: &str = "not to be a symbolic link";
/// What is said of an index with a path that starts at the root of the disk.
const NOT_READ: [&str; 2] = ["a file in it has an invalid name", "invalid data in index - invalid entry"];

#[test]
fn where_capitals_do_not_count() {
    common::again_on_both_disks_that_ignore_capitals(&[]);
}

#[cfg(unix)]
fn link(target: &Path, at: &Path) {
    std::os::unix::fs::symlink(target, at).unwrap();
}

#[cfg(windows)]
fn link(target: &Path, at: &Path) {
    let native = |path: &Path| path.display().to_string().replace('/', "\\");
    let mut made = std::process::Command::new("cmd");
    made.args(["/C", "mklink", "/J", &native(at), &native(target)]).stdout(std::process::Stdio::null());
    assert!(made.status().unwrap().success());
}

/// Every name below `folder` with its bytes; a link is named and not followed.
fn whole(folder: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let (mut found, mut folders) = (Vec::new(), vec![folder.to_path_buf()]);
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap().map(Result::unwrap) {
            let (path, kind) = (entry.path(), entry.file_type().unwrap());
            let bytes = if kind.is_file() { std::fs::read(&path).unwrap() } else { Vec::new() };
            if kind.is_dir() {
                folders.push(path.clone());
            }
            found.push((path, bytes));
        }
    }
    found.sort();
    found
}

/// The first name that differs, so that a failure doesn't print whole repositories.
fn assert_unchanged(before: &[(PathBuf, Vec<u8>)], folder: &Path, what: &str) {
    let after = whole(folder);
    let differs =
        before.iter().find(|one| !after.contains(one)).or_else(|| after.iter().find(|one| !before.contains(one)));
    assert!(differs.is_none(), "{what}: {} changed", differs.unwrap().0.display());
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Place {
    /// The submodule's folder is a link.
    At,
    /// A folder above it is one.
    Above,
    /// So, and it leads to a folder of the same checkout.
    Inside,
    /// The index has a path that starts at the root of the disk.
    #[cfg(unix)]
    Absolute,
}

#[cfg(unix)]
const PLACES: [Place; 4] = [Place::At, Place::Above, Place::Inside, Place::Absolute];
#[cfg(not(unix))]
const PLACES: [Place; 3] = [Place::At, Place::Above, Place::Inside];

struct Made {
    sb: Sandbox,
    dir: PathBuf,
    /// The repository that stands where the path leads.
    other: PathBuf,
    path: String,
    /// The recorded commit; `other` is at a later one, on its branch.
    one: String,
}

fn repository(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    git_ok(dir, &["init", "-q", "--initial-branch=main"]);
    git_ok(dir, &["config", "user.name", COMMITTER.0]);
    git_ok(dir, &["config", "user.email", COMMITTER.1]);
}

fn commit_all(dir: &Path, time: i64, message: &str) -> String {
    git_ok(dir, &["add", "-A"]);
    commit(dir, time, message)
}

/// What is staged.
fn commit(dir: &Path, time: i64, message: &str) -> String {
    git_dated_ok(dir, time, &["commit", "-q", "-m", message]);
    head_id(dir)
}

fn address(of: &Path) -> String {
    of.to_str().unwrap().replace('\\', "/")
}

/// The pointer to `commit` at `path` in the index of `dir`, and its lines in `.gitmodules`.
fn declare(dir: &Path, name: &str, path: &str, url: &str, commit: &str) {
    let modules = dir.join(".gitmodules");
    let before = std::fs::read_to_string(&modules).unwrap_or_default();
    std::fs::write(&modules, format!("{before}[submodule \"{name}\"]\n\tpath = {path}\n\turl = {url}\n")).unwrap();
    git_ok(dir, &["add", ".gitmodules"]);
    // (written past Git, and one that starts at the root past libgit2 too: another of its length is added, and put right in the file)
    let file = git_dir(dir).join("index");
    let added = path.strip_prefix('/').map_or(path.to_string(), |rest| format!("x{rest}"));
    let mut index = git2::Index::open(&file).unwrap();
    let zero = git2::IndexTime::new(0, 0);
    let id = git2::Oid::from_str(commit).unwrap();
    let mode = 0o160000;
    #[rustfmt::skip]
    index.add(&git2::IndexEntry {
        ctime: zero, mtime: zero, dev: 0, ino: 0, mode, uid: 0, gid: 0, file_size: 0, id, flags: 0, flags_extended: 0,
        path: added.as_bytes().to_vec(),
    }).unwrap();
    index.write().unwrap();
    if added != path {
        use sha1::Digest;
        let mut bytes = std::fs::read(&file).unwrap();
        let at = bytes.windows(added.len()).position(|found| found == added.as_bytes()).unwrap();
        bytes[at] = b'/';
        let end = bytes.len() - 20;
        let sum = sha1::Sha1::digest(&bytes[..end]);
        bytes[end..].copy_from_slice(&sum);
        std::fs::write(&file, bytes).unwrap();
    }
}

fn made(name: &str, place: Place) -> Made {
    allow_folders();
    let sb = Sandbox::new(name);
    let (served, newer, dir) = (sb.path("served"), sb.path("newer"), sb.path("repo"));
    repository(&served);
    write(&served, "a.txt", "a\n");
    let one = commit_all(&served, T0, "one");
    write(&served, "a.txt", "b\n");
    commit_all(&served, T0 + 1, "two");
    git_ok(&sb.root, &["clone", "-q", &address(&served), &address(&newer)]);
    git_ok(&newer, &["config", "user.name", COMMITTER.0]);
    git_ok(&newer, &["config", "user.email", COMMITTER.1]);
    write(&newer, "a.txt", "c\n");
    commit_all(&newer, T0 + 2, "three");
    repository(&dir);
    write(&dir, "k", "k\n");
    commit_all(&dir, T0, "first");
    let (other, path) = match place {
        Place::Inside => (dir.join("in").join("other"), "link/other".to_string()),
        Place::At => (sb.path("far").join("other"), "sub".to_string()),
        Place::Above => (sb.path("far").join("other"), "link/other".to_string()),
        #[cfg(unix)]
        Place::Absolute => (sb.path("far").join("other"), address(&sb.path("far").join("other"))),
    };
    std::fs::create_dir_all(other.parent().unwrap()).unwrap();
    git_ok(&sb.root, &["clone", "-q", &address(&served), &address(&other)]);
    match place {
        Place::At => link(&other, &dir.join("sub")),
        Place::Above | Place::Inside => link(other.parent().unwrap(), &dir.join("link")),
        #[cfg(unix)]
        Place::Absolute => {}
    }
    declare(&dir, "s", &path, &address(&newer), &one);
    Made { sb, dir, other, path, one }
}

fn register(dir: &Path, name: &str) {
    git_ok(dir, &["config", &format!("submodule.{name}.active"), "true"]);
    git_ok(dir, &["config", &format!("submodule.{name}.url"), "/registered"]);
}

type Call = fn(&Git, &RepositoryLocation, &str) -> anyhow::Result<()>;

const CALLS: [(&str, Call, &[&str]); 5] = [
    (
        "initialize",
        |git, at, path| git.initialize_submodules(at, &[path.to_string()], None, &Cancel::new()).map(drop),
        &["update", "--init", "--recursive"],
    ),
    (
        "check out the recorded commit",
        |git, at, path| git.check_out_recorded_submodules(at, &[path.to_string()], None, &Cancel::new()).map(drop),
        &["update", "--recursive"],
    ),
    (
        "check out the recorded commits of all",
        |git, at, _| git.check_out_recorded_submodules(at, &[], None, &Cancel::new()).map(drop),
        &["update", "--recursive"],
    ),
    (
        "check out the latest commit",
        |git, at, path| git.check_out_latest_submodule(at, path, None, &Cancel::new()).map(drop),
        &["update", "--remote"],
    ),
    ("take the address over", |git, at, path| git.sync_submodule_url(at, path), &["sync", "--recursive"]),
];

#[test]
fn a_submodule_reached_through_a_link_is_refused_and_nothing_is_changed() {
    for place in PLACES {
        for (what, call, git_args) in CALLS {
            for is_registered in [false, true] {
                let what = format!("{what}, {place:?}, registered: {is_registered}");
                let made = made("submodule_folder", place);
                if is_registered {
                    register(&made.dir, "s");
                }
                let (dir, other) = (whole(&made.dir), whole(&made.other));
                let answer = call(&native(), &location(&made.dir), &made.path);
                assert_unchanged(&other, &made.other, &what);
                assert_unchanged(&dir, &made.dir, &what);
                if Path::new(&made.path).is_absolute() {
                    // (the index is not read. What refuses the path itself has a row in `submodule_folder.rs`)
                    let error = answer.expect_err(&what).to_string();
                    assert!(NOT_READ.iter().any(|words| error.contains(words)), "{what}: {error}");
                    continue;
                }
                if is_registered || what.starts_with("initialize") {
                    let error = answer.expect_err(&what).to_string();
                    assert!(error.contains(REFUSED) && error.contains(&made.path), "{what}: {error}");
                }
                if is_registered && cfg!(unix) {
                    let said = git_try(&made.dir, &[&["submodule"], git_args].concat());
                    assert!(said.code != 0 && said.stderr.contains(REFUSED), "{what}: {}", said.stderr);
                    assert_unchanged(&other, &made.other, &format!("{what}, Git"));
                }
            }
        }
    }
}

/// Git clones the four others here, and a sync of it ends after the first two.
#[test]
fn one_of_five_behind_a_link_stops_the_call_before_the_first_change() {
    for (what, call, _) in CALLS {
        for is_registered in [false, true] {
            let made = made("submodule_folder_five", Place::Above);
            std::fs::write(made.dir.join(".gitmodules"), "").unwrap();
            for (name, path) in [("a", "x/a"), ("b", "x/b"), ("s", "x/link/other"), ("d", "x/d"), ("e", "x/e")] {
                declare(&made.dir, name, path, &address(&made.sb.path("served")), &made.one);
                if is_registered {
                    register(&made.dir, name);
                }
            }
            git_ok(&made.dir, &["update-index", "--force-remove", &made.path]);
            std::fs::create_dir(made.dir.join("x")).unwrap();
            std::fs::rename(made.dir.join("link"), made.dir.join("x/link")).unwrap();
            let (dir, other) = (whole(&made.dir), whole(&made.other));
            let answer = call(&native(), &location(&made.dir), "x");
            let what = format!("{what}, registered: {is_registered}");
            assert_unchanged(&other, &made.other, &what);
            assert_unchanged(&dir, &made.dir, &what);
            if is_registered || what.starts_with("initialize") {
                let error = answer.expect_err(&what).to_string();
                assert!(error.contains(REFUSED) && error.contains("x/link/other"), "{what}: {error}");
            }
        }
    }
}

/// The checkout of a submodule has a submodule behind a link: the message names it from the top.
#[test]
fn a_submodule_inside_another_one_is_looked_at_too() {
    for (what, call, _) in CALLS.into_iter().filter(|(what, ..)| !what.contains("latest")) {
        let made = made("submodule_folder_nested", Place::Above);
        register(&made.dir, "s");
        let inner = commit(&made.dir, T0 + 5, "with a submodule behind a link");
        let top = made.sb.path("top");
        repository(&top);
        declare(&top, "m", "m", &address(&made.dir), &inner);
        register(&top, "m");
        std::fs::rename(&made.dir, top.join("m")).unwrap();
        git_ok(&top.join("m"), &["config", "remote.origin.url", "/here"]);
        let (dir, other) = (whole(&top), whole(&made.other));
        let error = call(&native(), &location(&top), "m").expect_err(what).to_string();
        assert_unchanged(&other, &made.other, what);
        assert_unchanged(&dir, &top, what);
        assert!(error.contains(REFUSED) && error.contains("'m/link/other'"), "{what}: {error}");
    }
}

/// The folder above the submodule becomes a link while the submodule fetches. (Not on Windows: a hook's `ln` makes none.)
#[cfg(unix)]
#[test]
fn the_folder_is_looked_at_again_before_the_checkout() {
    for (what, call, _) in CALLS.into_iter().filter(|(what, ..)| what.contains("commit")) {
        let made = made("submodule_folder_again", Place::Above);
        std::fs::remove_file(made.dir.join("link")).or_else(|_| std::fs::remove_dir(made.dir.join("link"))).unwrap();
        std::fs::create_dir(made.dir.join("link")).unwrap();
        git_ok(&made.dir, &["submodule", "--quiet", "update", "--init"]);
        let inner = made.dir.join("link").join("other");
        // a commit that is not here yet
        let served = made.sb.path("newer");
        write(&served, "a.txt", "d\n");
        let four = commit_all(&served, T0 + 6, "four");
        git_ok(&made.dir, &["update-index", "--cacheinfo", &format!("160000,{four},{}", made.path)]);
        let (moved, far) = (made.dir.join("moved"), made.sb.path("far"));
        let folder = made.dir.join("link");
        let line = format!("mv '{0}' '{1}' && ln -s '{2}' '{0}'", address(&folder), address(&moved), address(&far));
        set_hook(&inner, &folder, &line);
        let other = whole(&made.other);
        let error = call(&native(), &location(&made.dir), &made.path).expect_err(what).to_string();
        assert!(folder.symlink_metadata().unwrap().file_type().is_symlink(), "{what}: the hook ran");
        assert_unchanged(&other, &made.other, what);
        assert_eq!(git_ok(&moved.join("other"), &["rev-parse", "HEAD"]).trim(), made.one, "{what}");
        assert!(error.contains(REFUSED), "{what}: {error}");
    }
}

#[cfg(unix)]
/// Runs `line` at the end of the fetch into the submodule at `inner`, unless `folder` is a link by then.
fn set_hook(inner: &Path, folder: &Path, line: &str) {
    let hooks = PathBuf::from(git_ok(inner, &["rev-parse", "--absolute-git-dir"]).trim()).join("hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    let text = format!("#!/bin/sh\n[ \"$1\" = committed ] || exit 0\n[ -L '{}' ] && exit 0\n{line}\n", address(folder));
    common::write_hook(hooks.join("reference-transaction"), text).unwrap();
}

/// The commit has a link and a submodule below the same name in other capitals.
#[test]
fn a_submodule_behind_a_link_in_other_capitals_is_never_followed() {
    let is_one_name = {
        let sb = Sandbox::new("submodule_folder_probe");
        std::fs::create_dir_all(sb.path("a")).unwrap();
        sb.path("A").exists()
    };
    for (what, call, _) in CALLS {
        let made = made("submodule_folder_capitals", Place::Above);
        git_ok(&made.dir, &["update-index", "--force-remove", &made.path]);
        std::fs::write(made.dir.join(".gitmodules"), "").unwrap();
        declare(&made.dir, "s", "LINK/other", &address(&made.sb.path("newer")), &made.one);
        register(&made.dir, "s");
        let (dir, other) = (whole(&made.dir), whole(&made.other));
        let answer = call(&native(), &location(&made.dir), "LINK/other");
        assert_unchanged(&other, &made.other, what);
        if is_one_name {
            assert_unchanged(&dir, &made.dir, what);
            let error = answer.expect_err(what).to_string();
            assert!(error.contains(REFUSED), "{what}: {error}");
        }
    }
}

/// A folder that cannot be looked into is said by name, and nothing is made.
#[cfg(unix)]
#[test]
fn a_folder_that_cannot_be_looked_into_is_refused_by_name() {
    use std::os::unix::fs::PermissionsExt;
    let made = made("submodule_folder_locked", Place::Above);
    std::fs::remove_file(made.dir.join("link")).unwrap();
    let locked = made.dir.join("link");
    std::fs::create_dir(&locked).unwrap();
    let set = |mode| std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(mode)).unwrap();
    set(0o000);
    if std::fs::read_dir(&locked).is_ok() {
        set(0o755);
        return common::not_run("this user may look into every folder");
    }
    for (what, call, _) in CALLS {
        set(0o755);
        register(&made.dir, "s");
        let before = whole(&made.dir);
        set(0o000);
        let answer = call(&native(), &location(&made.dir), &made.path);
        set(0o755);
        assert_unchanged(&before, &made.dir, what);
        let error = answer.expect_err(what).to_string();
        assert!(error.contains("link/other") && error.to_lowercase().contains("denied"), "{what}: {error}");
    }
}

/// What only reads takes nothing from behind the link either.
#[test]
fn the_lists_show_a_submodule_behind_a_link_as_one_that_is_not_checked_out() {
    for place in PLACES {
        let made = made("submodule_folder_lists", place);
        register(&made.dir, "s");
        let git = native();
        let at = location(&made.dir);
        if Path::new(&made.path).is_absolute() {
            // (the index is not read, so nothing is known)
            assert!(git.list_submodule_checkouts(&at).is_none(), "{place:?}");
            assert!(git.list_submodules(&at).is_none(), "{place:?}");
            continue;
        }
        assert!(git.list_submodule_checkouts(&at).unwrap().is_empty(), "{place:?}");
        let listed = git.list_submodules(&at).unwrap();
        assert_eq!(listed.len(), 1, "{place:?}");
        assert!(!listed[0].is_initialized() && listed[0].head.is_none(), "{place:?}: {:?}", listed[0]);
    }
}

#[test]
fn the_list_says_which_submodule_is_reached_through_a_link() {
    let made = made("submodule_folder_linked", Place::At);
    let far = made.sb.path("far");
    link(&far, &made.dir.join("above"));
    std::fs::create_dir(made.dir.join("plain")).unwrap();
    repository(&made.dir.join("there"));
    write(&made.dir.join("there"), "a.txt", "a\n");
    let there = commit_all(&made.dir.join("there"), T0, "one");
    for (name, path, commit) in [("a", "above/other", &made.one), ("p", "plain", &made.one), ("t", "there", &there)] {
        declare(&made.dir, name, path, "/nowhere", commit);
    }
    let listed = native().list_submodules(&location(&made.dir)).unwrap();
    let said: Vec<(&str, bool, bool)> =
        listed.iter().map(|one| (one.path.as_str(), one.linked, one.is_initialized())).collect();
    let expected =
        [("above/other", true, false), ("plain", false, false), ("sub", true, false), ("there", false, true)];
    assert_eq!(said, expected);
}

type Other = fn(&Git, &Made, &[Change]) -> anyhow::Result<()>;

/// The other calls that meet a submodule in the checkout, and whether they work with a link above it.
const OTHERS: [(&str, Other, bool); 7] = [
    ("stage", |git, made, changes| git.stage(&location(&made.dir), changes), false),
    ("unstage", |git, made, changes| git.unstage(&location(&made.dir), changes), true),
    ("stash", |git, made, _| git.stash(&location(&made.dir), None, false, &Cancel::new()).map(drop), false),
    ("switch", |git, made, _| git.switch(&location(&made.dir), "before", None, &Cancel::new()), false),
    (
        "remove",
        |git, made, _| git.remove_submodule(&location(&made.dir), &made.path, &Default::default()).map(drop),
        false,
    ),
    (
        "count what a removal loses",
        |git, made, _| git.lost_with_submodule(&location(&made.dir), &made.path).map(drop),
        false,
    ),
    (
        "count what stays with a removal",
        |git, made, _| git.stays_with_submodule(&location(&made.dir), &made.path, 10, &Cancel::new()).map(drop),
        false,
    ),
];

#[test]
fn the_other_calls_leave_what_is_behind_the_link_alone() {
    let mut wrong = Vec::new();
    for place in PLACES {
        for (what, call, works) in OTHERS {
            let what = format!("{what}, {place:?}");
            let made = made("submodule_folder_others", place);
            register(&made.dir, "s");
            git_ok(&made.dir, &["branch", "before"]);
            // (Git makes no commit of a path that starts at the root)
            git_try(&made.dir, &["commit", "-q", "-m", "with the submodule"]);
            let git = native();
            let status = git.status(&location(&made.dir));
            let mut changes: Vec<Change> = status
                .map(|status| status.changes.into_iter().filter(|change| change.path == made.path).collect())
                .unwrap_or_default();
            let listed = changes.clone();
            if changes.is_empty() {
                // (its removal, as the patch shows it)
                changes.push(deleted(&made.path));
            }
            let index = std::fs::read(made.dir.join(".git/index")).unwrap();
            let other = whole(&made.other);
            let answer = call(&git, &made, &changes);
            assert_unchanged(&other, &made.other, &what);
            if matches!(place, Place::Above | Place::Inside) {
                if answer.is_ok() != works {
                    wrong.push(format!("{what}: {answer:?}, listed as {listed:?}"));
                } else if !works && std::fs::read(made.dir.join(".git/index")).unwrap() != index {
                    wrong.push(format!("{what}: the index changed"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

fn deleted(path: &str) -> Change {
    Change {
        path: path.to_string(),
        old_path: None,
        index_code: '.',
        worktree_code: 'D',
        is_untracked: false,
        is_unmerged: false,
        is_submodule: true,
        changed_inside: false,
        commit_moved: false,
        head_object: None,
        index_object: None,
    }
}

/// With a junction in the submodule's own place it is refused as well, and a new repository behind one is staged as Git does.
#[cfg(windows)]
#[test]
fn staging_takes_no_commit_from_behind_a_junction_for_a_submodule() {
    let made = made("submodule_folder_junction", Place::At);
    let recorded = || git_ok(&made.dir, &["ls-files", "-s", "--", &made.path]);
    let before = recorded();
    let error = native().stage(&location(&made.dir), &[deleted(&made.path)]).expect_err("it was staged").to_string();
    assert!(error.contains(REFUSED) && error.contains("nothing was changed"), "{error}");
    assert_eq!(recorded(), before);
    // (`-f`: Git for Windows looks through the junction, and finds another commit there than the one that is staged)
    git_ok(&made.dir, &["rm", "-q", "-f", "--cached", &made.path]);
    let new = Change { is_untracked: true, index_code: '?', worktree_code: '?', ..deleted(&made.path) };
    native().stage(&location(&made.dir), &[new]).unwrap();
    assert!(recorded().contains(&head_id(&made.other)), "{}", recorded());
}

/// Git for Windows beside it, for the record.
#[cfg(windows)]
#[test]
#[ignore = "says what this Git does; for the probe"]
fn what_git_does_with_a_submodule_behind_a_junction() {
    println!("{}", git_ok(Path::new("."), &["--version"]));
    for place in PLACES {
        let made = made("submodule_folder_git", place);
        register(&made.dir, "s");
        println!("{place:?}: recorded {}, there {}", made.one, head_id(&made.other));
        println!("ours: {:?}", native().status(&location(&made.dir)).map(|status| status.changes));
        for args in [
            &["status", "--porcelain=v2"][..],
            &["diff", "--", &made.path],
            &["submodule", "update"],
            &["add", "--", &made.path],
            &["ls-files", "-s", "--", &made.path],
        ] {
            let said = git_try(&made.dir, args);
            println!("git {args:?}: {}\n{}{}", said.code, said.stdout, said.stderr);
        }
    }
}

#[test]
fn the_change_of_a_submodule_behind_a_link_is_its_removal() {
    for place in [Place::Above, Place::Inside] {
        let made = made("submodule_folder_patch", place);
        let request = DiffRequest {
            directory: made.dir.clone(),
            path: made.path.clone(),
            old_path: None,
            kind: DiffKind::Worktree,
            commit: None,
            parent: None,
            ignore_whitespace: false,
            full_context: false,
        };
        let patch = native().patch(&location(&made.dir), &request).unwrap();
        let ours: Vec<&str> = patch.iter().map(|line| line.text.as_str()).collect();
        if cfg!(unix) {
            let git = git_ok(&made.dir, &["diff", "--", &made.path]);
            assert_eq!(ours, git.lines().collect::<Vec<_>>(), "{place:?}");
        }
        assert!(ours.contains(&"deleted file mode 160000"), "{place:?}: {ours:?}");
    }
}

/// A submodule that is removed has a submodule of its own behind a link: the link goes, and nothing behind it is counted.
#[test]
fn a_removal_counts_nothing_behind_a_link_inside_the_submodule() {
    let made = made("submodule_folder_removal", Place::Above);
    let inner = commit(&made.dir, T0 + 5, "with a submodule behind a link");
    let top = made.sb.path("top");
    repository(&top);
    write(&top, "k", "k\n");
    declare(&top, "m", "m", &address(&made.dir), &inner);
    git_dated_ok(&top, T0 + 6, &["commit", "-q", "-m", "with m"]);
    git_ok(&top, &["submodule", "--quiet", "update", "--init", "m"]);
    // (with the empty folder of the submodule, which Git makes)
    let link_in_m = top.join("m").join("link");
    std::fs::remove_dir_all(&link_in_m).unwrap();
    link(made.other.parent().unwrap(), &link_in_m);
    write(&made.other, "a.txt", "mine\n");
    write(&made.other, "new.txt", "mine\n");
    let other = whole(&made.other);
    let git = native();
    let names = git_ok(&top.join("m"), &["status", "--porcelain", "--ignore-submodules=none"]);
    let lost = git.lost_with_submodule(&location(&top), "m").unwrap();
    assert!(lost.changed <= names.lines().count(), "{lost:?}\n{names}");
    git.remove_submodule(&location(&top), "m", &lost).unwrap();
    assert!(top.join("m").symlink_metadata().is_err());
    assert_unchanged(&other, &made.other, "remove");
}
