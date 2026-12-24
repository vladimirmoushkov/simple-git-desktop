//! libgit2's reftable backend, called directly: the engine still refuses reftable repositories, but whatever reads them
//! later must never take a store it cannot read for an empty one (third_party/libgit2-sys/README.md, patches 10 to 13 and 18).
//! Git makes every repository here, and Git is asked afterwards what is in it.

mod common;

use common::{Sandbox, run, run_with};
use git2::{ErrorCode, Oid, Repository};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// A reftable repository with three commits on `main`, made by Git in the folder `name`.
fn reftable_repository(sandbox: &Sandbox, name: &str) -> PathBuf {
    common::require_git_at_least(2, 45);
    let repo = sandbox.path(&[name]);
    std::fs::create_dir_all(&repo).unwrap();
    run(&repo, &["init", "--quiet", "--initial-branch=main", "--ref-format=reftable"]);
    run(&repo, &["config", "core.longpaths", "true"]);
    for i in 1..=3 {
        sandbox.write(&repo, "file.txt", &format!("line {i}\n"));
        sandbox.commit(&repo, &format!("commit {i}"));
    }
    repo
}

fn id_of(repo: &Path, name: &str) -> Oid {
    Oid::from_str(run(repo, &["rev-parse", name]).trim()).unwrap()
}

/// What Git lists below `refs/`, and what libgit2 lists: `<name> <id>`.
fn git_references(repo: &Path) -> BTreeSet<String> {
    run(repo, &["for-each-ref", "--format=%(refname) %(objectname)"]).lines().map(String::from).collect()
}

fn library_references(repo: &Repository) -> BTreeSet<String> {
    let references = repo.references().unwrap();
    references.flatten().map(|r| format!("{} {}", r.name().unwrap(), r.target().unwrap())).collect()
}

/// The files of a store, and the ones `tables.list` names (with `tables.list` itself).
fn stored_and_listed(store: &Path) -> (BTreeSet<String>, BTreeSet<String>) {
    let stored = std::fs::read_dir(store)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect::<BTreeSet<_>>();
    let mut listed: BTreeSet<String> =
        std::fs::read_to_string(store.join("tables.list")).unwrap().lines().map(String::from).collect();
    listed.insert("tables.list".to_string());
    (stored, listed)
}

/// Reads, writes, and lets Git confirm that every reference is still there.
fn reads_and_writes_like_git(checkout: &Path, store: &Path) {
    let head = id_of(checkout, "HEAD");
    let branch = run(checkout, &["symbolic-ref", "HEAD"]).trim().to_string();
    let before = git_references(checkout);
    {
        let repo = Repository::open(checkout).unwrap();
        let found = repo.head().unwrap();
        assert_eq!((found.name().unwrap(), found.target()), (branch.as_str(), Some(head)));
        assert_eq!(library_references(&repo), before);
        // enough writes for tables to be merged and the old ones deleted; `refs/worktree/` is in the worktree's own store
        for i in 0..8 {
            repo.reference(&format!("refs/tags/t{i}"), head, false, "").unwrap();
            repo.reference(&format!("refs/worktree/w{i}"), head, false, "").unwrap();
        }
    }
    let mut expected = before;
    for i in 0..8 {
        expected.insert(format!("refs/tags/t{i} {head}"));
        expected.insert(format!("refs/worktree/w{i} {head}"));
    }
    assert_eq!(git_references(checkout), expected);
    assert_eq!(run(checkout, &["symbolic-ref", "HEAD"]).trim(), branch);
    run(checkout, &["refs", "verify"]);
    let (stored, listed) = stored_and_listed(store);
    assert_eq!(stored, listed, "files that no list names were left behind");
}

// ------------------------------------------------------------------------------------- patch 11: paths on Windows

#[test]
fn a_path_with_an_umlaut_is_read_and_written() {
    let sandbox = Sandbox::new("reftable_umlaut");
    let repo = reftable_repository(&sandbox, "bücher-ö");
    reads_and_writes_like_git(&repo, &repo.join(".git").join("reftable"));
}

/// No single code page has all of these letters.
#[test]
fn a_path_outside_the_code_page_is_read_and_written() {
    let sandbox = Sandbox::new("reftable_code_page");
    let repo = reftable_repository(&sandbox, "Журнал-日本-ő");
    reads_and_writes_like_git(&repo, &repo.join(".git").join("reftable"));
}

/// The longest folder that libgit2 opens on Windows: 192 characters with the slash (patch 8). Its store's longest file
/// name still fits within 260, so patch 11 changes nothing here; a longer folder must be an error, not an empty store.
#[test]
fn the_longest_folder_that_opens_is_read_and_written_and_a_longer_one_is_an_error() {
    let sandbox = Sandbox::new("reftable_long");
    let main = reftable_repository(&sandbox, "repo");
    let linked = sandbox.path(&["linked"]);
    run(&main, &["worktree", "add", "--quiet", "-b", "side", linked.to_str().unwrap()]);
    let worktrees = main.join(".git").join("worktrees");
    let rename_to = |from: &Path, length: usize| {
        let admin = worktrees.join("w".repeat(length - worktrees.to_str().unwrap().chars().count() - 1));
        std::fs::rename(from, &admin).unwrap();
        std::fs::write(linked.join(".git"), format!("gitdir: {}\n", admin.to_str().unwrap().replace('\\', "/")))
            .unwrap();
        admin
    };
    let admin = rename_to(&worktrees.join("linked"), 191);
    reads_and_writes_like_git(&linked, &admin.join("reftable"));
    if cfg!(windows) {
        rename_to(&admin, 192);
        let error = Repository::open(&linked).err().expect("the folder is too long");
        assert!(error.message().starts_with("path too long"), "{error}");
    }
}

/// A write that looked nothing up first: the store libgit2 took for empty was replaced by a table with this tag only.
#[test]
fn a_tag_written_below_a_path_with_an_umlaut_keeps_the_other_references() {
    let sandbox = Sandbox::new("reftable_umlaut_tag");
    let repo = reftable_repository(&sandbox, "bücher-ö");
    let head = id_of(&repo, "HEAD");
    let mut expected = git_references(&repo);
    let written = Repository::open(&repo).unwrap().reference("refs/tags/one", head, false, "").map(|_| ());
    if written.is_ok() {
        expected.insert(format!("refs/tags/one {head}"));
    }
    assert_eq!(git_references(&repo), expected);
    assert_eq!(id_of(&repo, "HEAD"), head);
}

// --------------------------------------------------------------- patch 11: a store that cannot be read is not empty

/// The reads and a write on `repo` fail, and none of them says that a reference does not exist.
fn is_an_error_not_an_empty_store(repo: &Repository, id: Oid) {
    let errors = [
        ("head", repo.head().map(|_| ()).unwrap_err()),
        ("find_reference", repo.find_reference("refs/heads/main").map(|_| ()).unwrap_err()),
        ("a write", repo.reference("refs/tags/one", id, false, "").map(|_| ()).unwrap_err()),
        ("reflog", repo.reflog("HEAD").map(|_| ()).unwrap_err()),
    ];
    for (what, error) in errors {
        assert!(!matches!(error.code(), ErrorCode::NotFound | ErrorCode::UnbornBranch), "{what}: {error:?}");
    }
}

#[test]
fn a_list_that_is_not_empty_but_names_no_table_is_an_error() {
    let sandbox = Sandbox::new("reftable_blank_list");
    let repo = reftable_repository(&sandbox, "repo");
    let head = id_of(&repo, "HEAD");
    let list = repo.join(".git").join("reftable").join("tables.list");
    std::fs::write(&list, "\n\n").unwrap();
    is_an_error_not_an_empty_store(&Repository::open(&repo).unwrap(), head);
    assert_eq!(std::fs::read_to_string(&list).unwrap(), "\n\n", "the list was replaced");
}

#[test]
fn a_listed_table_that_is_missing_is_an_error() {
    let sandbox = Sandbox::new("reftable_missing_table");
    let repo = reftable_repository(&sandbox, "repo");
    let head = id_of(&repo, "HEAD");
    let store = repo.join(".git").join("reftable");
    let list = std::fs::read_to_string(store.join("tables.list")).unwrap();
    std::fs::write(store.join("tables.list"), format!("{list}0x000000000099-0x000000000099-00000000.ref\n")).unwrap();
    is_an_error_not_an_empty_store(&Repository::open(&repo).unwrap(), head);
}

/// Tables without their list: libgit2 took such a store for a new one, and the next write made a list without them.
#[test]
fn tables_whose_list_is_gone_or_empty_are_an_error() {
    let sandbox = Sandbox::new("reftable_no_list");
    for gone in [true, false] {
        let repo = reftable_repository(&sandbox, if gone { "gone" } else { "empty" });
        let head = id_of(&repo, "HEAD");
        let store = repo.join(".git").join("reftable");
        let list = store.join("tables.list");
        let names = std::fs::read(&list).unwrap();
        let before = git_references(&repo);
        if gone {
            std::fs::remove_file(&list).unwrap();
        } else {
            std::fs::write(&list, "").unwrap();
        }
        is_an_error_not_an_empty_store(&Repository::open(&repo).unwrap(), head);
        std::fs::write(&list, names).unwrap();
        assert_eq!(git_references(&repo), before, "gone {gone}");
    }
}

/// The list disappears, or loses its names, while a handle is open. Everything the handle had read is still in its
/// tables, and closing it (or reading again) must not delete them as tables that nobody lists any more.
#[test]
fn a_list_that_is_lost_is_an_error_and_no_table_is_deleted() {
    let sandbox = Sandbox::new("reftable_lost_list");
    let mut wrong = Vec::new();
    for (index, (blank, read_again)) in [(false, false), (false, true), (true, false), (true, true)].iter().enumerate()
    {
        let repo = reftable_repository(&sandbox, &format!("repo{index}"));
        let head = id_of(&repo, "HEAD");
        let store = repo.join(".git").join("reftable");
        let list = store.join("tables.list");
        let names = std::fs::read(&list).unwrap();
        let handle = Repository::open(&repo).unwrap();
        assert_eq!(handle.head().unwrap().target(), Some(head));
        if *blank {
            std::fs::write(&list, "\n\n").unwrap();
        } else {
            std::fs::remove_file(&list).unwrap();
        }
        let refused = !*read_again || handle.head().is_err_and(|e| e.code() == ErrorCode::GenericError);
        let wrote = *read_again && handle.reference("refs/tags/one", head, false, "").is_ok();
        drop(handle);
        std::fs::write(&list, &names).unwrap();
        let (stored, listed) = stored_and_listed(&store);
        if !refused || wrote || stored != listed {
            wrong.push(format!(
                "blank {blank}, read again {read_again}: refused {refused}, wrote {wrote}, left {stored:?}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

type Tables = std::collections::BTreeMap<String, Vec<u8>>;

/// The table files of a store and what is in them.
fn tables_of(store: &Path) -> Tables {
    let files = std::fs::read_dir(store).unwrap().map(|entry| entry.unwrap().path());
    files
        .filter(|path| path.extension().is_some_and(|extension| extension == "ref"))
        .map(|path| (path.file_name().unwrap().to_str().unwrap().to_string(), std::fs::read(&path).unwrap()))
        .collect()
}

/// `tables.list` loses its names, or some of them, while a handle has the tables open or before one is opened. No read, no
/// refused write and no closing of a handle may delete a table: with the old list put back, Git finds every reference.
/// A list without names, with a cut line or with a damaged name is an error. One that lacks a whole line looks like any other list, to Git too.
#[test]
fn a_list_that_is_emptied_or_cut_short_deletes_no_table() {
    fn cut(list: &Path, names: &str) {
        std::fs::write(list, &names[..names.len() - 6]).unwrap();
    }
    fn without(list: &Path, names: &str, line: usize) {
        let kept = names.lines().enumerate().filter(|(at, _)| *at != line).map(|(_, name)| format!("{name}\n"));
        let new = list.with_extension("new");
        std::fs::write(&new, kept.collect::<String>()).unwrap();
        std::fs::rename(&new, list).unwrap();
    }
    type Damage = fn(&Path, &str);
    let damages: [(&str, bool, Damage); 7] = [
        ("truncated in place", true, |list, _| std::fs::write(list, "").unwrap()),
        ("replaced by an empty file", true, |list, _| {
            let new = list.with_extension("new");
            std::fs::write(&new, "").unwrap();
            std::fs::rename(&new, list).unwrap();
        }),
        ("cut inside a line", true, cut),
        ("with a damaged name", true, |list, names| {
            let last = names.lines().last().unwrap();
            std::fs::write(list, names.replace(last, &last.replace(".ref", "x.ref"))).unwrap();
        }),
        ("without its first line", false, |list, names| without(list, names, 0)),
        ("without its second line", false, |list, names| without(list, names, 1)),
        ("without its last line", false, |list, names| without(list, names, names.lines().count() - 1)),
    ];
    let sandbox = Sandbox::new("reftable_short_list");
    let mut wrong = Vec::new();
    for (index, (what, is_error, damage)) in damages.iter().enumerate() {
        for open_before in [true, false] {
            let what = format!("{what}, {}", if open_before { "open handle" } else { "fresh handle" });
            let repo = reftable_repository(&sandbox, &format!("repo{index}{open_before}"));
            let head = id_of(&repo, "HEAD");
            for name in ["refs/heads/b1", "refs/heads/b2", "refs/tags/t1"] {
                // (a table of its own for each)
                let alone = [("GIT_TEST_REFTABLE_AUTOCOMPACTION", "false")];
                run_with(&alone, &repo, &["update-ref", name, "HEAD"]);
            }
            let store = repo.join(".git").join("reftable");
            let list = store.join("tables.list");
            let names = std::fs::read_to_string(&list).unwrap();
            assert!(names.lines().count() >= 4, "fixture: {names}");
            let (tables, references) = (tables_of(&store), git_references(&repo));
            let open = || {
                let handle = Repository::open(&repo).unwrap();
                assert_eq!(handle.head().unwrap().target(), Some(head));
                handle
            };
            let before = open_before.then(open);
            damage(&list, &names);
            let damaged = std::fs::read(&list).unwrap();
            let handle = before.unwrap_or_else(|| Repository::open(&repo).unwrap());
            // twice: after an error the store is opened anew
            for look in 1..=2 {
                let found = handle.head().map(|head| head.target());
                let listed = handle.references().map(|references| references.count());
                if *is_error {
                    let refused =
                        |error: Option<&git2::Error>| error.is_some_and(|e| e.code() == ErrorCode::GenericError);
                    if !refused(found.as_ref().err()) || !refused(listed.as_ref().err()) {
                        wrong.push(format!("{what}: look {look} gives {found:?} and {listed:?} references"));
                    }
                }
            }
            if *is_error && handle.reference("refs/tags/one", head, false, "").is_ok() {
                wrong.push(format!("{what}: a write starts a new store"));
            }
            drop(handle);
            if std::fs::read(&list).unwrap() != damaged {
                wrong.push(format!("{what}: the list was written"));
            }
            let left = tables_of(&store);
            if left != tables {
                wrong.push(format!("{what}: of {:?} there is {:?}", tables.keys(), left.keys()));
            }
            std::fs::write(&list, &names).unwrap();
            let again = common::command()
                .arg("-C")
                .arg(&repo)
                .args(["for-each-ref", "--format=%(refname) %(objectname)"])
                .output()
                .unwrap();
            let again: BTreeSet<String> = String::from_utf8_lossy(&again.stdout).lines().map(String::from).collect();
            if again != references {
                wrong.push(format!("{what}: with the list put back Git finds {again:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A handle that is open while Git replaces the tables reads on, and deletes none itself: Git's own compaction does.
#[test]
fn a_reader_deletes_no_table_that_is_not_listed_any_more() {
    let sandbox = Sandbox::new("reftable_reader");
    let repo = reftable_repository(&sandbox, "repo");
    let store = repo.join(".git").join("reftable");
    let head = id_of(&repo, "HEAD");
    let handle = Repository::open(&repo).unwrap();
    assert_eq!(handle.head().unwrap().target(), Some(head));
    let old = tables_of(&store);
    run(&repo, &["update-ref", "refs/heads/later", "HEAD"]);
    run(&repo, &["pack-refs"]);
    // as on Windows, where a table that is open elsewhere stays when it is replaced
    for (name, bytes) in &old {
        std::fs::write(store.join(name), bytes).unwrap();
    }
    assert_eq!(handle.find_reference("refs/heads/later").unwrap().target(), Some(head));
    drop(handle);
    let left = tables_of(&store);
    assert!(old.keys().all(|name| left.contains_key(name)), "deleted by a reader: {:?}", left.keys());
    // Git's next clean-up takes them
    run(&repo, &["pack-refs"]);
    let (stored, listed) = stored_and_listed(&store);
    assert_eq!(stored, listed);
}

// ----------------------------------------------------------------- patch 12: time zones, patterns, errors, a leak

#[test]
fn time_zones_of_the_reflog_are_hours_and_minutes() {
    let sandbox = Sandbox::new("reftable_zones");
    let repo = reftable_repository(&sandbox, "repo");
    let zones = [("+0000", 0), ("+0200", 120), ("+0530", 330), ("-0330", -210), ("-0045", -45), ("+1400", 840)];
    for (index, (zone, _)) in zones.iter().enumerate() {
        let date = format!("{} {zone}", 1_700_000_000 + index);
        run_with(&[("GIT_COMMITTER_DATE", &date)], &repo, &["commit", "--quiet", "--allow-empty", "-m", zone]);
    }
    let handle = Repository::open(&repo).unwrap();
    let log = handle.reflog("HEAD").unwrap();
    let read: Vec<(String, i32)> = log
        .iter()
        .take(zones.len())
        .map(|e| (e.message().unwrap().unwrap().replace("commit: ", ""), e.committer().when().offset_minutes()))
        .collect();
    let expected: Vec<(String, i32)> = zones.iter().rev().map(|(zone, minutes)| (zone.to_string(), *minutes)).collect();
    assert_eq!(read, expected);

    // and what libgit2 writes, Git reads: a log of its own for each zone
    for (index, (_, minutes)) in zones.iter().enumerate() {
        let name = format!("refs/notes/zone{index}");
        let time = git2::Time::new(1_700_000_000, *minutes);
        let who = git2::Signature::new("Ada Example", "ada@example.com", &time).unwrap();
        run(&repo, &["-c", "core.logAllRefUpdates=false", "update-ref", &name, "HEAD"]);
        let mut log = handle.reflog(&name).unwrap();
        assert_eq!(log.len(), 0);
        log.append(id_of(&repo, "HEAD"), &who, Some("one")).unwrap();
        log.write().unwrap();
    }
    for (index, (zone, _)) in zones.iter().enumerate() {
        let name = format!("refs/notes/zone{index}");
        let shown = run(&repo, &["log", "-g", "-1", "--date=raw", "--format=%gd", &name]);
        assert!(shown.trim().ends_with(&format!("@{{1700000000 {zone}}}")), "{zone}: {shown}");
    }
}

/// The names a pattern finds, for libgit2 and for Git.
#[track_caller]
fn finds_the_same(handle: &Repository, repo: &Path, pattern: &str, git_prefix: &str) {
    let found: BTreeSet<String> =
        handle.references_glob(pattern).unwrap().flatten().map(|r| r.name().unwrap().to_string()).collect();
    let expected: BTreeSet<String> =
        run(repo, &["for-each-ref", "--format=%(refname)", git_prefix]).lines().map(String::from).collect();
    assert!(!expected.is_empty());
    assert_eq!(found, expected, "{pattern}");
}

#[test]
fn a_pattern_finds_names_that_sort_before_the_star() {
    let sandbox = Sandbox::new("reftable_patterns");
    let repo = reftable_repository(&sandbox, "repo");
    for name in ["#42", "!urgent", "$cash", "%25", "&more", "'quoted'", "(draft)", "a", "team/#7", "team/x"] {
        run(&repo, &["update-ref", &format!("refs/heads/{name}"), "HEAD"]);
        run(&repo, &["update-ref", &format!("refs/tags/{name}"), "HEAD"]);
    }
    let linked = sandbox.path(&["linked"]);
    run(&repo, &["worktree", "add", "--quiet", "-b", "side", linked.to_str().unwrap()]);
    run(&linked, &["update-ref", "refs/worktree/#1", "HEAD"]);
    for checkout in [&repo, &linked] {
        let handle = Repository::open(checkout).unwrap();
        finds_the_same(&handle, checkout, "refs/heads/*", "refs/heads/");
        finds_the_same(&handle, checkout, "refs/heads/team/*", "refs/heads/team/");
        finds_the_same(&handle, checkout, "refs/heads/te?m/*", "refs/heads/team/");
        finds_the_same(&handle, checkout, "refs/heads/a", "refs/heads/a");
        finds_the_same(&handle, checkout, "refs/*", "refs/");
        // a pattern without a slash is taken below `refs/`
        finds_the_same(&handle, checkout, "tags*", "refs/tags/");
        finds_the_same(&handle, checkout, "*", "refs/");
    }
    finds_the_same(&Repository::open(&linked).unwrap(), &linked, "refs/worktree/*", "refs/worktree/");
}

/// Without the patch this process ends with an access violation: the backend said "done" and handed over no iterator.
#[test]
fn a_list_of_references_that_cannot_start_is_an_error() {
    let sandbox = Sandbox::new("reftable_iterator_error");
    let repo = reftable_repository(&sandbox, "repo");
    let store = repo.join(".git").join("reftable");
    std::fs::write(store.join("tables.list"), "0x000000000099-0x000000000099-00000000.ref\n").unwrap();
    let handle = Repository::open(&repo).unwrap();
    assert!(handle.references().is_err());
    assert!(handle.references_glob("refs/heads/*").is_err());
}

/// Each look at HEAD left the store's handle where nothing found it again, with the tables of that moment. Linux shows it: the
/// tables that Git has replaced since stay mapped, as deleted files.
#[cfg(target_os = "linux")]
#[test]
fn a_second_look_at_head_lets_go_of_the_tables_that_git_replaced() {
    let sandbox = Sandbox::new("reftable_head_handle");
    let repo = reftable_repository(&sandbox, "repo");
    let store = repo.join(".git").join("reftable");
    let mapped = || {
        let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
        maps.lines()
            .filter_map(|line| Some(line[line.find(store.to_str().unwrap())?..].to_string()))
            .collect::<Vec<_>>()
    };
    let handle = Repository::open(&repo).unwrap();
    let first = handle.head().unwrap().target();
    assert!(!mapped().is_empty(), "the tables are mapped while the handle is open");
    sandbox.commit(&repo, "one more");
    run(&repo, &["pack-refs"]);
    let second = handle.head().unwrap().target();
    assert_ne!(first, second);
    let stale: Vec<_> = mapped().into_iter().filter(|name| name.ends_with(" (deleted)")).collect();
    assert!(stale.is_empty(), "{stale:?}");
}

/// A store that could not be read again was lost with its tables still open. Linux shows what is mapped. (On Windows the
/// tables are read into memory, patch 27.)
#[cfg(target_os = "linux")]
#[test]
fn a_store_that_cannot_be_read_again_is_closed() {
    let sandbox = Sandbox::new("reftable_leak");
    let repo = reftable_repository(&sandbox, "repo");
    let store = repo.join(".git").join("reftable");
    let list = std::fs::read_to_string(store.join("tables.list")).unwrap();
    let handle = Repository::open(&repo).unwrap();
    handle.head().unwrap();
    let mapped = || std::fs::read_to_string("/proc/self/maps").unwrap().contains(store.to_str().unwrap());
    assert!(mapped(), "the tables are mapped while the handle is open");
    // the tables it has open are still listed, beside one that does not exist
    std::fs::write(store.join("tables.list"), format!("{list}0x000000000099-0x000000000099-00000000.ref\n")).unwrap();
    assert!(handle.head().is_err());
    drop(handle);
    assert!(!mapped(), "a table is still open");
}

// ------------------------------------------------------------------------------- patch 10: the indices of a written log

/// The update indices in the name of a table: the lowest and the highest.
fn limits(table: &str) -> (u64, u64) {
    let mut parts = table.trim_start_matches("0x").split("-0x").map(|p| p.split('-').next().unwrap());
    let mut next = || u64::from_str_radix(parts.next().unwrap(), 16).unwrap();
    (next(), next())
}

/// A log whose last entry is older than other writes. The commits after it are Git's own.
#[test]
fn a_written_reflog_keeps_the_order_of_the_store() {
    let sandbox = Sandbox::new("reftable_log_order");
    let repo = reftable_repository(&sandbox, "repo");
    run(&repo, &["branch", "topic"]);
    for i in 0..8 {
        run(&repo, &["branch", &format!("b{i}")]);
    }
    sandbox.write(&repo, "file.txt", "after the branches\n");
    sandbox.commit(&repo, "after the branches");
    let list = repo.join(".git").join("reftable").join("tables.list");
    let highest = std::fs::read_to_string(&list).unwrap().lines().map(|t| limits(t).1).max().unwrap();
    {
        let handle = Repository::open(&repo).unwrap();
        let id = handle.refname_to_id("refs/heads/topic").unwrap();
        let who = git2::Signature::now("Ada Example", "ada@example.com").unwrap();
        let mut log = handle.reflog("refs/heads/topic").unwrap();
        log.append(id, &who, Some("appended")).unwrap();
        log.write().unwrap();
    }
    let last = std::fs::read_to_string(&list).unwrap().lines().last().unwrap().to_string();
    let (low, high) = limits(&last);
    assert!(low <= high && high > highest, "{last} after index {highest:#x}");
    for i in 0..7 {
        sandbox.write(&repo, "file.txt", &format!("later {i}\n"));
        sandbox.commit(&repo, &format!("later {i}"));
    }
    let commits = run(&repo, &["log", "--format=%H"]);
    assert_eq!(run(&repo, &["reflog", "HEAD", "--format=%H"]), commits, "an entry of HEAD's log is lost");
    let topic = run(&repo, &["reflog", "topic", "--format=%gs"]);
    assert_eq!(topic.lines().collect::<Vec<_>>(), ["appended", "branch: Created from main"]);
    run(&repo, &["pack-refs"]);
}
