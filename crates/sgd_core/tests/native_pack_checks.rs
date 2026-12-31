//! The head of each object of a pack is checked while the pack is taken in, as Git checks it, and one that is refused leaves
//! nothing behind (`third_party/libgit2-sys/README.md`, patch 46). Where an object of the repository can't be read, reading it is
//! an error, and a move that needs it stops where Git's does, with the branch where it was.

mod common;
#[path = "common/packs.rs"]
mod packs_by_hand;

use common::{Sandbox, command, run};
use packs_by_hand::{
    BLOB, BY_NAME, COMMIT, TREE, change, head, id_of, named, number, pack, packed, put_into_the_store, whole,
};
use sgd_core::{Cancel, DiffKind, DiffRequest, DiscardList, Keep, partial_write};
use std::io::Write;
use std::path::{Path, PathBuf};

fn with_head(kind: u8, size: usize, data: &[u8]) -> Vec<u8> {
    [head(kind, size), packed(data)].concat()
}

fn a_commit(message: &str) -> Vec<u8> {
    let tree = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
    let person = "A <a@example.com> 1 +0000";
    format!("tree {tree}\nauthor {person}\ncommitter {person}\n\n{message}\n").into_bytes()
}

/// Name, objects.
type Pack = (String, Vec<Vec<u8>>);

/// More than one piece of what is read at a time.
fn long() -> Vec<u8> {
    (0..60_000u32).flat_map(|n| n.wrapping_mul(2_654_435_761).to_be_bytes()).collect()
}

fn refused() -> Vec<Pack> {
    let mut all: Vec<Pack> = Vec::new();
    let tree = [b"100644 f\0".as_slice(), &id_of("blob", b"")].concat();
    for (what, kind, data) in [
        ("blob", BLOB, b"some text\n".to_vec()),
        ("long blob", BLOB, long()),
        ("tree", TREE, tree),
        ("commit", COMMIT, a_commit("one")),
    ] {
        let size = data.len();
        for row in [0, size / 2, size - 1, size + 1, size + 100_000] {
            all.push((format!("{what} of {size}, row {row}"), vec![with_head(kind, row, &data)]));
        }
        for row in [0, 5] {
            all.push((format!("{what}, row {row}"), vec![with_head(row, size, &data)]));
        }
    }
    all.push(("an empty blob".into(), vec![with_head(BLOB, 1, b"")]));
    let base = b"the base of a change\n";
    let delta = change(base, b"changed\n");
    let by_name = |size: usize, data: &[u8]| [head(BY_NAME, size), id_of("blob", base).to_vec(), packed(data)].concat();
    for row in [delta.len() - 1, delta.len() + 1] {
        all.push((format!("a change, row {row}"), vec![whole(BLOB, base), by_name(row, &delta)]));
    }
    let nothing = [number(base.len()), number(0)].concat();
    all.push(("a change, row a".into(), vec![whole(BLOB, base), named("blob", base, &nothing)]));
    all.push(("a change, row b".into(), vec![whole(BLOB, base), by_name(0, b"")]));
    all
}

fn good() -> Vec<Pack> {
    let base = b"the base of a change\n";
    vec![
        ("whole".into(), vec![whole(BLOB, &long()), whole(COMMIT, &a_commit("one")), whole(TREE, b"")]),
        ("empty".into(), vec![whole(BLOB, b"")]),
        ("a change".into(), vec![whole(BLOB, base), named("blob", base, &change(base, b"changed\n"))]),
    ]
}

fn files_of(bare: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(bare.join("objects/pack")).unwrap().map(|entry| entry.unwrap().path()).collect()
}

/// Takes `bytes` in, in pieces of `piece` bytes.
fn take_in(bare: &Path, bytes: &[u8], piece: usize, verify: bool) -> Result<String, String> {
    let repo = git2::Repository::init_bare(bare).unwrap();
    let odb = repo.odb().unwrap();
    let mut indexer = git2::Indexer::new(Some(&odb), &bare.join("objects/pack"), 0o444, verify).unwrap();
    for part in bytes.chunks(piece) {
        indexer.write_all(part).map_err(|error| error.to_string())?;
    }
    indexer.commit().map_err(|error| error.message().to_string())
}

#[test]
fn a_pack_is_checked_as_git_checks_it() {
    let sandbox = Sandbox::new("checked_packs");
    let mut wrong = Vec::new();
    let mut count = 0;
    let all = refused().into_iter().map(|made| (made, false)).chain(good().into_iter().map(|made| (made, true)));
    for ((name, objects), good) in all {
        let bytes = pack(&objects);
        let file = sandbox.path(&["made.pack"]);
        std::fs::write(&file, &bytes).unwrap();
        let gits = sandbox.path(&[&format!("git-{count}")]);
        git2::Repository::init_bare(&gits).unwrap();
        let output = command()
            .current_dir(&gits)
            .args(["index-pack", "--stdin"])
            .stdin(std::fs::File::open(&file).unwrap())
            .output()
            .unwrap();
        assert_eq!(output.status.success(), good, "Git, {name}: {}", String::from_utf8_lossy(&output.stderr));
        for (piece, verify) in [(bytes.len(), false), (bytes.len(), true), (65_515, false), (1, false)] {
            if piece == 1 && bytes.len() > 10_000 {
                continue;
            }
            count += 1;
            let bare = sandbox.path(&[&format!("ours-{count}")]);
            let ours = take_in(&bare, &bytes, piece, verify);
            let left = files_of(&bare);
            let right = match &ours {
                Ok(_) => good && left.len() == 2,
                Err(error) => !good && error.contains("the pack is damaged") && left.is_empty(),
            };
            if !right {
                wrong.push(format!("{name}, pieces of {piece}, looked at: {verify}: {ours:?}, left {left:?}"));
            }
        }
    }
    println!("{count} packs taken in");
    assert!(count > 100 && wrong.is_empty(), "wrong: {wrong:#?}");
}

const NEW: &[u8] = b"the new text of the file g\n";

/// `main`, and `side` with other files f, g and h, of which g cannot be read as `object` is what the store has of it.
fn with_an_unreadable_file(sandbox: &Sandbox, name: &str, object: &[u8]) -> (PathBuf, PathBuf) {
    let folder = sandbox.init(name);
    for file in ["f", "g", "h"] {
        sandbox.write(&folder, file, "old\n");
    }
    sandbox.commit(&folder, "one");
    run(&folder, &["branch", "-M", "main"]);
    run(&folder, &["switch", "--quiet", "-c", "side"]);
    for file in ["f", "g", "h"] {
        sandbox.write(&folder, file, if file == "g" { std::str::from_utf8(NEW).unwrap() } else { "new\n" });
    }
    sandbox.commit(&folder, "two");
    run(&folder, &["switch", "--quiet", "main"]);
    let pack = spoil(&folder, object);
    (folder, pack)
}

/// The store has `object` instead of the file with the text `NEW`.
fn spoil(folder: &Path, object: &[u8]) -> PathBuf {
    let id = git2::Oid::from_bytes(&id_of("blob", NEW)).unwrap().to_string();
    std::fs::remove_file(folder.join(".git/objects").join(&id[..2]).join(&id[2..])).unwrap();
    put_into_the_store(&folder.join(".git"), &[(id_of("blob", NEW), object.to_vec())])
}

/// The store has the file again.
fn mend(folder: &Path, pack: &Path) {
    for old in [pack, &pack.with_extension("idx")] {
        std::fs::remove_file(old).unwrap();
    }
    git2::Repository::open(folder).unwrap().blob(NEW).unwrap();
}

fn unreadable() -> Vec<(&'static str, Vec<u8>)> {
    let size = NEW.len();
    vec![
        ("first a", with_head(0, size, NEW)),
        ("first b", with_head(5, size, NEW)),
        ("second a", with_head(BLOB, size + 1, NEW)),
        ("second b", with_head(BLOB, size - 1, NEW)),
    ]
}

#[test]
fn an_object_that_cannot_be_read_is_an_error() {
    let sandbox = Sandbox::new("damaged_store");
    for (case, object) in unreadable() {
        let (folder, _) = with_an_unreadable_file(&sandbox, &case.replace(' ', "-"), &object);
        let id = git2::Oid::from_bytes(&id_of("blob", NEW)).unwrap();
        let repo = git2::Repository::open(&folder).unwrap();
        let odb = repo.odb().unwrap();
        assert!(odb.read(id).is_err() && repo.find_blob(id).is_err(), "{case}");
        if case.starts_with("first") {
            assert!(odb.read_header(id).is_err(), "{case}");
        }
        let engine = common::native(Vec::new());
        let location = engine.open(&folder).unwrap();
        let side = run(&folder, &["rev-parse", "side"]).trim().to_string();
        let request = DiffRequest {
            directory: folder.clone(),
            path: "g".into(),
            old_path: None,
            kind: DiffKind::Commit,
            commit: Some(side),
            parent: None,
            ignore_whitespace: false,
            full_context: false,
        };
        let error = engine.patch(&location, &request).err();
        println!("{case}: {error:?}");
        assert!(error.is_some(), "{case}");
    }
}

fn state(folder: &Path) -> (String, String, bool) {
    let head = run(folder, &["symbolic-ref", "HEAD"]).trim().to_string();
    (head, run(folder, &["rev-parse", "HEAD"]), folder.join(".git/index.lock").exists())
}

#[test]
fn a_move_that_needs_a_damaged_file_stops_as_gits_does() {
    let sandbox = Sandbox::new("damaged_move");
    for (case, object) in unreadable() {
        for merge in [false, true] {
            let name = |who: &str| format!("{who}-{}-{merge}", case.replace(' ', "-"));
            let (gits, _) = with_an_unreadable_file(&sandbox, &name("git"), &object);
            let before = state(&gits);
            let arguments: &[&str] = if merge { &["merge", "--ff-only", "side"] } else { &["switch", "side"] };
            let output = command().current_dir(&gits).args(arguments).output().unwrap();
            assert!(!output.status.success(), "Git, {case}");
            assert_eq!(state(&gits), before, "Git, {case}");

            let (ours, pack) = with_an_unreadable_file(&sandbox, &name("ours"), &object);
            let before = state(&ours);
            let engine = common::native(Vec::new());
            let go = || {
                let location = engine.open(&ours).unwrap();
                if merge {
                    engine.merge_branch(&location, "main", before.1.trim(), "side", None, &Cancel::new())
                } else {
                    engine.switch_noticing(&location, "side", None, &Cancel::new()).map(|_| ())
                }
            };
            let error = format!("{:#}", go().expect_err(case));
            println!("{case}, merge {merge}: {error}");
            assert_eq!(state(&ours), before, "{case}");

            // with the object back, the same move goes through
            mend(&ours, &pack);
            go().unwrap();
            assert_eq!(std::fs::read(ours.join("g")).unwrap(), NEW, "{case}");
            assert_eq!(run(&ours, &["status", "--porcelain"]), "", "{case}");
            assert_eq!(run(&ours, &["rev-parse", "HEAD"]), run(&ours, &["rev-parse", "side"]), "{case}");
        }
    }
}

/// Nothing is damaged here: the tree names a folder's object for the file g. Git's switch goes on and says so.
#[test]
fn a_move_goes_on_without_a_file_whose_object_is_a_folder() {
    let sandbox = Sandbox::new("another_kind");
    let made = |name: &str| {
        let folder = sandbox.init(name);
        for file in ["f", "g", "h"] {
            sandbox.write(&folder, file, "old\n");
        }
        sandbox.commit(&folder, "one");
        run(&folder, &["branch", "-M", "main"]);
        let repo = git2::Repository::open(&folder).unwrap();
        let new = repo.blob(b"new\n").unwrap();
        let top = repo.head().unwrap().peel_to_tree().unwrap().id();
        let entries = [("f", new), ("g", top), ("h", new)];
        let tree: Vec<u8> = entries
            .iter()
            .flat_map(|(file, id)| [format!("100644 {file}\0").as_bytes(), id.as_bytes()].concat())
            .collect();
        let tree = repo.odb().unwrap().write(git2::ObjectType::Tree, &tree).unwrap().to_string();
        let commit = run(&folder, &["commit-tree", "-p", "HEAD", "-m", "two", &tree]);
        run(&folder, &["branch", "side", commit.trim()]);
        folder
    };
    let moved = |folder: &Path| {
        assert_eq!(run(folder, &["branch", "--show-current"]).trim(), "side");
        for file in ["f", "h"] {
            assert_eq!(std::fs::read(folder.join(file)).unwrap(), b"new\n", "{file}");
        }
    };
    let gits = made("git");
    let output = command().current_dir(&gits).args(["switch", "side"]).output().unwrap();
    println!("Git: {:?} {}", output.status.code(), String::from_utf8_lossy(&output.stderr));
    assert!(output.status.success());
    moved(&gits);

    let ours = made("ours");
    let engine = common::native(Vec::new());
    let told = engine.switch_noticing(&engine.open(&ours).unwrap(), "side", None, &Cancel::new()).unwrap();
    println!("ours: {told:?}");
    assert!(told.len() == 1 && told[0].starts_with("g was not written"), "{told:?}");
    moved(&ours);
}

/// A repository in which `what` needs the file g with the text `NEW`.
fn that_needs_it(sandbox: &Sandbox, what: &str, name: &str) -> PathBuf {
    let write = |folder: &Path, f: &str, g: &str| {
        sandbox.write(folder, "f", f);
        sandbox.write(folder, "g", g);
    };
    let new = std::str::from_utf8(NEW).unwrap();
    let folder = sandbox.init(name);
    write(&folder, "old\n", if what == "abort" { new } else { "old\n" });
    sandbox.commit(&folder, "one");
    run(&folder, &["branch", "-M", "main"]);
    match what {
        "pull" => {
            let clone = sandbox.path(&[&format!("{name}-clone")]);
            run(&folder, &["clone", "--quiet", folder.to_str().unwrap(), clone.to_str().unwrap()]);
            write(&folder, "new\n", new);
            sandbox.commit(&folder, "two");
            run(&clone, &["fetch", "--quiet"]);
            return clone;
        }
        "abort" => {
            run(&folder, &["switch", "--quiet", "-c", "side"]);
            write(&folder, "side\n", "of the side\n");
            sandbox.commit(&folder, "side");
            run(&folder, &["switch", "--quiet", "main"]);
            sandbox.write(&folder, "f", "main\n");
            sandbox.commit(&folder, "main");
            assert!(!command().current_dir(&folder).args(["merge", "side"]).output().unwrap().status.success());
        }
        _ => {
            write(&folder, "new\n", new);
            run(&folder, &["stash", "--quiet"]);
        }
    }
    folder
}

/// A pull, the abort of a merge (Git's `reset --merge`) and a stash. What was going on is still going on afterwards, and is
/// finished when the object is back.
#[test]
fn a_pull_an_abort_and_a_stash_that_need_a_damaged_file_stop_as_gits_do() {
    let sandbox = Sandbox::new("damaged_others");
    let all = |folder: &Path| {
        let merging = folder.join(".git/MERGE_HEAD").exists();
        (state(folder), merging, run(folder, &["stash", "list"]), run(folder, &["ls-files", "--stage"]))
    };
    for (case, object) in unreadable() {
        for what in ["pull", "abort", "stash"] {
            let name = |who: &str| format!("{who}-{what}-{}", case.replace(' ', "-"));
            let gits = that_needs_it(&sandbox, what, &name("git"));
            spoil(&gits, &object);
            let before = all(&gits);
            let arguments: &[&str] = match what {
                "pull" => &["pull", "--ff-only"],
                "abort" => &["merge", "--abort"],
                _ => &["stash", "pop"],
            };
            let output = command().current_dir(&gits).args(arguments).output().unwrap();
            println!("{case}, {what}, Git: {:?} {}", output.status.code(), String::from_utf8_lossy(&output.stderr));
            assert!(!output.status.success(), "Git, {case}, {what}");
            assert_eq!(all(&gits), before, "Git, {case}, {what}");

            let ours = that_needs_it(&sandbox, what, &name("ours"));
            let pack = spoil(&ours, &object);
            let before = all(&ours);
            let engine = common::native(Vec::new());
            let go = || {
                let location = engine.open(&ours).unwrap();
                match what {
                    "pull" => engine.pull(&location, None),
                    "abort" => engine.abort_merge(&location, &[], None, &Cancel::new()).map(drop),
                    _ => {
                        let stashes = engine.stashes(&location).unwrap();
                        engine.apply_stash(&location, &stashes[0], true, &Cancel::new()).map(drop)
                    }
                }
            };
            let error = format!("{:#}", go().expect_err(case));
            println!("{case}, {what}, ours: {error}");
            // (where it is written, or before anything is changed)
            let end = match what {
                "pull" => "): g; the remote's commits were fetched, and your files and your branch are unchanged.",
                "abort" => "): g; nothing was changed.",
                _ => "): g. Nothing was changed.",
            };
            let named = ["he content of g cannot be read", "cannot be read (", end].map(|words| error.contains(words));
            assert!(named[0] || named[1] && named[2], "{case}, {what}: {error}");
            assert_eq!(all(&ours), before, "{case}, {what}");

            mend(&ours, &pack);
            go().unwrap();
            assert_eq!(std::fs::read(ours.join("g")).unwrap(), NEW, "{case}, {what}");
            let status = if what == "stash" { " M f\n M g\n" } else { "" };
            assert_eq!(run(&ours, &["status", "--porcelain"]), status, "{case}, {what}");
            assert!(!ours.join(".git/MERGE_HEAD").exists() && run(&ours, &["stash", "list"]).is_empty());
        }
    }
}

/// A discard writes what the index or the last commit has. Where that cannot be read, it stops: with nothing changed there is no
/// copy either, and after the first change the copy has all of it and the message says where it is, and what can be done: the
/// others go back without that file. With the object back it goes back too, and Git applies the first copy.
#[test]
fn a_discard_that_needs_a_damaged_file_stops_and_loses_nothing() {
    let sandbox = Sandbox::new("damaged_discard");
    let all = |folder: &Path| {
        let files = ["f", "g", "h", "new.txt"].map(|file| std::fs::read_to_string(folder.join(file)).ok());
        (state(folder), files, run(folder, &["ls-files", "--stage"]), run(folder, &["stash", "list"]))
    };
    let (mut unchanged, mut halfway) = (0, 0);
    for (case, object) in unreadable() {
        for (list, others) in
            [DiscardList::Unstaged, DiscardList::Staged].map(|list| [(list, false), (list, true)]).concat()
        {
            let what = format!("{case}, {list:?}, others {others}");
            let folder = sandbox.init(&what.replace([' ', ','], "-"));
            let new = std::str::from_utf8(NEW).unwrap();
            for (file, text) in [("f", "old\n"), ("g", new), ("h", "old\n")] {
                sandbox.write(&folder, file, text);
            }
            sandbox.commit(&folder, "one");
            let pack = spoil(&folder, &object);
            let chosen: &[&str] = if others { &["f", "g", "h", "new.txt"] } else { &["g"] };
            let mine = |file: &str| format!("mine in {file}\n");
            for file in chosen {
                sandbox.write(&folder, file, &mine(file));
            }
            if list == DiscardList::Staged {
                run(&folder, &["add", "--all"]);
            }
            let before = all(&folder);
            let engine = common::native(Vec::new());
            // (what the list shows, without `left_out`; false: it shows nothing else)
            let go = |left_out: &str| {
                let location = engine.open(&folder).unwrap();
                let mut rows = engine.status(&location).unwrap().changes;
                rows.retain(|row| row.path != left_out);
                if rows.is_empty() {
                    return Ok(false);
                }
                let seen = engine.discard_preview(&location, &rows, list)?;
                let keep = Keep::AsStash("Discarded: mine".into());
                engine.discard(&location, &seen, &keep, None, &Cancel::new()).map(|_| true)
            };
            let error = go("").expect_err(&what);
            let said = format!("{error:#}");
            println!("{what}: {said}");
            assert!(said.contains("cannot be read ("), "{what}: {said}");
            let now = all(&folder);
            let mut copies = 1;
            // (the branch and the index are as they were, and no lock is left)
            assert_eq!((&now.0, &now.2), (&before.0, &before.2), "{what}");
            assert_eq!(now.1[1].as_deref(), Some(mine("g").as_str()), "{what}: the file that could not go back");
            if now == before {
                unchanged += 1;
                assert!(
                    said.to_lowercase().contains("nothing was changed") && !said.contains("stash"),
                    "{what}: {said}"
                );
                assert!(partial_write(&error).is_none(), "{what}: {said}");
            } else {
                halfway += 1;
                assert!(others && partial_write(&error).is_some(), "{what}: {said}");
                let end = "The copy is in the stash list: \"On main: Discarded: mine\". Leave out the file that cannot be \
                           read, and discard again those of the chosen files that the list still shows. 'git fsck' in a \
                           terminal shows whether the repository is damaged.";
                assert!(said.ends_with(end) && said.contains("The content of g cannot be read ("), "{what}: {said}");
                assert_eq!(now.3.lines().count(), 1, "{what}: {}", now.3);
                for file in chosen {
                    let untracked = *file == "new.txt" && list == DiscardList::Unstaged;
                    let place = if untracked { "stash@{0}^3" } else { "stash@{0}" };
                    assert_eq!(run(&folder, &["show", &format!("{place}:{file}")]), mine(file), "{what}");
                }
                // as the message says, with the damage still there
                copies += usize::from(go("g").unwrap_or_else(|error| panic!("{what}, without g: {error:#}")));
                let files = all(&folder).1;
                let old = Some("old\n".to_string());
                assert_eq!(files, [old.clone(), Some(mine("g")), old, None], "{what}, without g");
                copies += 1;
            }

            mend(&folder, &pack);
            assert!(go("").unwrap_or_else(|error| panic!("{what}: {error:#}")), "{what}");
            assert_eq!(run(&folder, &["status", "--porcelain"]), "", "{what}");
            assert_eq!(std::fs::read(folder.join("g")).unwrap(), NEW, "{what}");
            // the copy that was made first is the older one
            assert_eq!(run(&folder, &["stash", "list"]).lines().count(), copies, "{what}");
            run(&folder, &["stash", "apply", "--quiet", &format!("stash@{{{}}}", copies - 1)]);
            for file in chosen {
                assert_eq!(std::fs::read_to_string(folder.join(file)).unwrap(), mine(file), "{what}");
            }
        }
    }
    println!("{unchanged} changed nothing, {halfway} stopped halfway");
    assert!(unchanged >= 8 && halfway >= 4, "{unchanged} changed nothing, {halfway} stopped halfway");
}

/// Git writes six modes, and reads every other one as one of them.
#[test]
fn every_mode_is_read_as_git_reads_it() {
    let sandbox = Sandbox::new("odd_modes");
    let folder = sandbox.init("one");
    let repo = git2::Repository::open(&folder).unwrap();
    let blob = repo.blob(b"text\n").unwrap();
    for mode in ["100600", "100000", "100666", "100700", "120777", "170000", "755", "100644", "100755"] {
        let entry = [format!("{mode} f\0").as_bytes(), blob.as_bytes()].concat();
        let tree = repo.odb().unwrap().write(git2::ObjectType::Tree, &entry).unwrap();
        let git = run(&folder, &["ls-tree", &tree.to_string()]);
        let git = u32::from_str_radix(git.split_whitespace().next().unwrap(), 8).unwrap();
        let diff = repo.diff_tree_to_tree(None, Some(&repo.find_tree(tree).unwrap()), None).unwrap();
        let ours = u32::from(diff.deltas().next().unwrap().new_file().mode());
        assert_eq!(ours, git, "{mode}");
    }
}
