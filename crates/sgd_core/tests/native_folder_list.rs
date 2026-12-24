//! What the engine's transport for a folder lists of the other repository. It takes the values as they come when the
//! references are walked; before, it looked every name up again. `by_name` is that older way: for each repository here the
//! list has to be the same one, or the same error.

mod common;
#[path = "common/formats.rs"]
mod formats;

use common::{Sandbox, native, run};
use formats::{Kind, snapshot};
use sgd_core::Cancel;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// (name, id, the name a symbolic one leads to)
type Entry = (String, String, Option<String>);

const KINDS: [Kind; 3] = [Kind::FilesSha1, Kind::ReftableSha1, Kind::FilesSha256];

/// Every name is listed, sorted and looked up, HEAD first; an annotated tag has a second line with what it leads to.
fn by_name(folder: &Path, fetch: bool) -> Result<Vec<Entry>, git2::Error> {
    let repo = git2::Repository::open(folder)?;
    let mut names = Vec::new();
    for name in repo.references()?.names() {
        names.push(name?.to_string());
    }
    names.sort();
    if fetch {
        names.insert(0, "HEAD".to_string());
    }
    let mut entries = Vec::new();
    for name in names {
        let reference = repo.find_reference(&name)?;
        let id = match reference.resolve() {
            Ok(resolved) => resolved.target().unwrap(),
            Err(error) if name == "HEAD" && error.code() == git2::ErrorCode::NotFound => continue,
            Err(error) => return Err(error),
        };
        entries.push((name.clone(), id.to_string(), reference.symbolic_target().ok().flatten().map(str::to_string)));
        let object = repo.find_object(id, None)?;
        if fetch && object.kind() == Some(git2::ObjectType::Tag) {
            entries.push((format!("{name}^{{}}"), object.peel(git2::ObjectType::Any)?.id().to_string(), None));
        }
    }
    Ok(entries)
}

fn listed(folder: &Path, fetch: bool) -> Result<Vec<Entry>, git2::Error> {
    let mut remote = git2::Remote::create_detached(folder.to_str().unwrap())?;
    remote.connect(if fetch { git2::Direction::Fetch } else { git2::Direction::Push })?;
    let entry = |head: &git2::RemoteHead<'_>| {
        (head.name().to_string(), head.oid().to_string(), head.symref_target().map(str::to_string))
    };
    Ok(remote.list()?.iter().map(entry).collect())
}

/// Both ways give the same, for a fetch and for a push; the answer for a fetch.
fn same(folder: &Path, case: &str) -> Result<Vec<Entry>, String> {
    let text = |answer: Result<Vec<Entry>, git2::Error>| answer.map_err(|error| error.message().to_string());
    for fetch in [false, true] {
        assert_eq!(text(listed(folder, fetch)), text(by_name(folder, fetch)), "{case}, fetch: {fetch}");
    }
    text(listed(folder, true))
}

fn id(repo: &Path, name: &str) -> String {
    run(repo, &["rev-parse", name]).trim().to_string()
}

/// `<sandbox>/<name>` with three commits on `main`, and references of every whole kind. With files as the store: packed
/// alone, loose alone, and both with different values.
fn server(sandbox: &Sandbox, kind: Kind) -> PathBuf {
    let repo = sandbox.path(&["server"]);
    formats::init(kind, &repo, &[]);
    for text in ["one", "two", "three"] {
        std::fs::write(repo.join("f"), text).unwrap();
        run(&repo, &["add", "f"]);
        run(&repo, &["commit", "--quiet", "-m", text]);
    }
    for args in [
        &["branch", "packed", "main~1"][..],
        &["branch", "both", "main~2"],
        &["branch", "größe", "main~1"],
        &["tag", "light", "main~1"],
        &["tag", "-a", "-m", "x", "annotated", "main~2"],
        &["tag", "-a", "-m", "x", "of-a-tag", "annotated"],
        &["tag", "-a", "-m", "x", "of-a-tree", "main^{tree}"],
        &["tag", "of-a-blob", "main:f"],
        &["update-ref", "refs/namespaces/n/refs/heads/main", "main~1"],
        &["update-ref", "refs/remotes/two/main", "main~1"],
        &["symbolic-ref", "refs/remotes/two/HEAD", "refs/remotes/two/main"],
        &["pack-refs", "--all"],
        &["branch", "-f", "both", "main~1"],
        &["branch", "loose", "main~2"],
        &["tag", "-a", "-m", "x", "loose-annotated", "main"],
        &["symbolic-ref", "refs/heads/leads-on", "refs/heads/both"],
    ] {
        run(&repo, args);
    }
    repo
}

/// Git's list in the same form (a peeled line and a symbolic reference are lines of their own there).
fn of_git(folder: &Path) -> Vec<Entry> {
    let mut symbolic = std::collections::BTreeMap::new();
    let mut entries = Vec::new();
    for line in run(folder, &["ls-remote", "--symref", "."]).lines() {
        let (value, name) = line.split_once('\t').unwrap();
        match value.strip_prefix("ref: ") {
            Some(target) => drop(symbolic.insert(name.to_string(), target.to_string())),
            None => entries.push((name.to_string(), value.to_string(), symbolic.get(name).cloned())),
        }
    }
    entries
}

#[test]
fn the_list_of_a_folder_has_every_kind_of_reference() {
    for kind in KINDS {
        let sandbox = Sandbox::new(&format!("folder-list-{}-{}", kind.ref_format(), kind.object_format()));
        let repo = server(&sandbox, kind);
        let case = format!("{kind:?}");
        let entries = same(&repo, &case).unwrap();
        assert_eq!(entries, of_git(&repo), "{case}: as Git lists them");
        assert_eq!(entries.len(), 20, "{case}: {entries:#?}");
        let value = |name: &str| entries.iter().find(|entry| entry.0 == name).unwrap().1.clone();
        assert_eq!(value("refs/heads/both"), id(&repo, "main~1"), "{case}: the newer value");
        assert_eq!(value("refs/tags/of-a-tag^{}"), id(&repo, "main~2"), "{case}");

        // a linked worktree has references of its own
        let side = sandbox.path(&["side"]);
        run(&repo, &["worktree", "add", "--quiet", "--detach", side.to_str().unwrap(), "main~1"]);
        run(&side, &["update-ref", "refs/worktree/own", "main~2"]);
        run(&side, &["update-ref", "refs/bisect/bad", "main~2"]);
        let theirs = same(&side, &format!("{case}, a linked worktree")).unwrap();
        assert!(theirs.iter().any(|entry| entry.0 == "refs/worktree/own"), "{case}: {theirs:#?}");
        let theirs = same(&repo, &format!("{case}, beside a linked worktree")).unwrap();
        assert!(!theirs.iter().any(|entry| entry.0 == "refs/worktree/own"), "{case}: {theirs:#?}");

        run(&repo, &["checkout", "--quiet", "--detach", "main~1"]);
        let detached = same(&repo, &format!("{case}, detached")).unwrap();
        assert_eq!(detached[0], ("HEAD".to_string(), id(&repo, "main~1"), None), "{case}");
        run(&repo, &["symbolic-ref", "HEAD", "refs/heads/unborn"]);
        let unborn = same(&repo, &format!("{case}, unborn")).unwrap();
        assert_ne!(unborn[0].0, "HEAD", "{case}");

        let empty = sandbox.path(&["empty"]);
        formats::init(kind, &empty, &["--bare"]);
        assert_eq!(same(&empty, &format!("{case}, empty")), Ok(Vec::new()));
    }
}

/// `packed-refs` tells what a tag leads to. That is not taken on trust: a wrong line changes nothing, nor does a file without
/// the header that says the lines are there.
#[test]
fn what_a_tag_leads_to_is_read_from_the_tag() {
    let sandbox = Sandbox::new("folder-list-peeled");
    let repo = server(&sandbox, Kind::FilesSha1);
    let whole = same(&repo, "whole").unwrap();
    let file = repo.join(".git").join("packed-refs");
    let text = std::fs::read_to_string(&file).unwrap();
    let (header, lines) = text.split_once('\n').unwrap();
    assert!(header.starts_with("# pack-refs") && header.contains(" peeled"), "{header}");
    let right = format!("^{}", id(&repo, "main~2"));
    assert!(lines.contains(&right));
    let without: String = lines.lines().filter(|line| !line.starts_with('^')).map(|line| format!("{line}\n")).collect();
    for (case, text) in [
        ("a wrong line", format!("{header}\n{}", lines.replace(&right, &format!("^{}", id(&repo, "main"))))),
        ("no line", format!("{header}\n{without}")),
        ("no header", without.clone()),
    ] {
        std::fs::write(&file, text).unwrap();
        assert_eq!(same(&repo, case).unwrap(), whole, "{case}");
    }
}

/// What is broken in the other repository is the same error as before or is left out as before, and a fetch that stops for it
/// changes nothing here. The dangerous one is a loose file that can't be read in front of an older packed value: that value
/// must not pass for the branch's.
#[test]
fn a_broken_reference_is_never_listed_with_an_older_value() {
    let sandbox = Sandbox::new("folder-list-broken");
    let whole = server(&sandbox, Kind::FilesSha1);
    let clone = sandbox.path(&["clone"]);
    run(&whole, &["clone", "--quiet", "--no-local", whole.to_str().unwrap(), clone.to_str().unwrap()]);
    run(&whole, &["commit", "--quiet", "--allow-empty", "-m", "four"]);
    let absent = "1234567890123456789012345678901234567890\n";
    let cut = &id(&whole, "main")[..20];
    let (alone, hiding) = ("refs/heads/alone", "refs/heads/packed");
    // (the file, its content, whether the fetch stops)
    for (name, content, stops) in [
        (alone, "", false),
        (alone, cut, false),
        (alone, "no id\n", false),
        (hiding, "", true),
        (hiding, cut, true),
        (hiding, "no id\n", true),
        (alone, absent, true),
        (hiding, absent, true),
        ("refs/tags/annotated", "no id\n", true),
        ("refs/tags/annotated", absent, true),
        (alone, "ref: refs/heads/nowhere\n", true),
        (hiding, "ref: refs/heads/nowhere\n", true),
        (alone, "ref: refs/heads/alone\n", true),
        ("HEAD", absent, true),
        ("HEAD", "no id\n", true),
        // lines of `packed-refs`
        ("packed absent", "refs/zz/more", true),
        ("packed name", "refs/heads/z..z", true),
    ] {
        let case = format!("{name}: {content:?}");
        let file = match name {
            "packed absent" | "packed name" => whole.join(".git").join("packed-refs"),
            _ => whole.join(".git").join(name),
        };
        let before = std::fs::read(&file).ok();
        let new = match name {
            "packed absent" => {
                [before.as_deref().unwrap(), format!("{} {content}\n", absent.trim()).as_bytes()].concat()
            }
            "packed name" => {
                [before.as_deref().unwrap(), format!("{} {content}\n", id(&whole, "main")).as_bytes()].concat()
            }
            _ => content.as_bytes().to_vec(),
        };
        std::fs::write(&file, new).unwrap();
        let answer = same(&whole, &case);
        assert_eq!(answer.is_err(), stops, "{case}: {answer:?}");
        if stops {
            let files = snapshot(&clone);
            let engine = native([]);
            let at = engine.open(&clone).unwrap();
            let error = engine.fetch(&at, &Cancel::new(), None).expect_err(&case);
            println!("{case}: {error:#}");
            assert_eq!(snapshot(&clone), files, "{case}: something changed");
        } else {
            assert!(!answer.unwrap().iter().any(|entry| entry.0 == name), "{case}");
        }
        match before {
            Some(bytes) => std::fs::write(&file, bytes).unwrap(),
            None => std::fs::remove_file(&file).unwrap(),
        }
        same(&whole, "whole again").unwrap();
    }

    // `packed-refs` says that it is sorted and is not, or has Windows' line ends: a search by name misses lines
    let file = whole.join(".git").join("packed-refs");
    let text = std::fs::read_to_string(&file).unwrap();
    let (header, lines) = text.split_once('\n').unwrap();
    assert!(header.contains(" sorted"), "{header}");
    let records: Vec<&str> = lines.split_inclusive('\n').filter(|line| !line.starts_with('^')).collect();
    let backwards: String = records.iter().rev().copied().collect();
    for (case, text) in [
        ("backwards", format!("{header}\n{backwards}")),
        ("backwards, not said to be sorted", backwards.clone()),
        ("line ends", format!("{header}\n{}", records.concat().replace('\n', "\r\n"))),
    ] {
        std::fs::write(&file, text).unwrap();
        println!("{case}: {:?}", same(&whole, case).map(|entries| entries.len()));
    }
    std::fs::write(&file, &text).unwrap();
    same(&whole, "whole again").unwrap();

    // the commit a tag leads to is gone
    let gone = id(&whole, "main");
    run(&whole, &["tag", "-a", "-m", "x", "leads-nowhere", "main"]);
    run(&whole, &["reset", "--quiet", "--hard", "main~1"]);
    let object = whole.join(".git").join("objects").join(&gone[..2]).join(&gone[2..]);
    std::fs::rename(&object, sandbox.path(&["aside"])).unwrap();
    assert!(same(&whole, "a tag that leads to nothing").is_err());
}

/// Another program moves, packs and deletes a branch while the list is made: each list has one of the branch's two values or
/// not the branch, or there is an error, and all else is whole.
#[test]
fn a_branch_that_moves_meanwhile_is_listed_whole_or_not_at_all() {
    let sandbox = Sandbox::new("folder-list-moving");
    let repo = server(&sandbox, Kind::FilesSha1);
    let (one, two) = (id(&repo, "main"), id(&repo, "main~1"));
    let still = same(&repo, "before").unwrap();
    let name = "refs/heads/moving";
    let over = AtomicBool::new(false);
    let mut seen = std::collections::BTreeMap::new();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let other = git2::Repository::open(&repo).unwrap();
            while !over.load(Ordering::Relaxed) {
                // (a reader can hold the file on Windows: that round is left out)
                for id in [&one, &two] {
                    let _ = other.reference(name, common::oid(id), true, "");
                }
                if let Ok(mut reference) = other.find_reference(name) {
                    let _ = reference.delete();
                }
            }
        });
        let lists: Vec<_> = (0..300).map(|_| listed(&repo, true)).collect();
        over.store(true, Ordering::Relaxed);
        for list in lists {
            let kind = match list {
                Err(_) => "an error",
                Ok(mut entries) => {
                    let moving: Vec<Entry> = entries.extract_if(.., |entry| entry.0.starts_with(name)).collect();
                    assert_eq!(entries, still);
                    match &moving[..] {
                        [] => "not there",
                        [(_, id, None)] if *id == one || *id == two => "there",
                        other => panic!("{other:?}"),
                    }
                }
            };
            *seen.entry(kind).or_insert(0) += 1;
        }
    });
    println!("{seen:?}");
    assert!(seen.keys().any(|kind| *kind != "an error"), "{seen:?}");
}
