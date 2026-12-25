//! What the engine's transport for a folder lists of the other repository. It takes the values as they come when the
//! references are walked; before, it looked every name up again. `by_name` is that older way: for each repository here the
//! list has to be the same one, or the same error. What can't be read is in it with an id of zeros (`native_damaged_source`).

mod common;
#[path = "common/formats.rs"]
mod formats;

use common::{Sandbox, native, run};
use formats::Kind;
use sgd_core::Cancel;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// (name, id, the name a symbolic one leads to)
type Entry = (String, String, Option<String>);

/// It leads to no reference: that is not a damage.
const NOWHERE: &str = "ref: refs/heads/nowhere\n";

const KINDS: [Kind; 3] = [Kind::FilesSha1, Kind::ReftableSha1, Kind::FilesSha256];

/// Every name is listed, sorted and looked up, HEAD first; an annotated tag has a second line with what it leads to. One that
/// can't be read has zeros for a fetch, and stops a push. A symbolic one is followed through five names at most, its own included,
/// and has the last one's name; it is left out when it leads nowhere (`a_symbolic_branch_that_leads_nowhere_is_left_out`).
fn by_name(folder: &Path, fetch: bool) -> Result<Vec<Entry>, git2::Error> {
    let repo = git2::Repository::open(folder)?;
    // (`names` leaves out the files it can't read)
    let mut names = std::collections::BTreeSet::new();
    for name in repo.references()?.names() {
        names.insert(name?.to_string());
    }
    let mut folders = vec![(repo.commondir().join("refs"), "refs".to_string())];
    while let Some((at, name)) = folders.pop() {
        for entry in std::fs::read_dir(at).unwrap().flatten() {
            let name = format!("{name}/{}", entry.file_name().to_str().unwrap());
            if entry.path().is_dir() {
                folders.push((entry.path(), name));
            } else if name.matches('/').count() > 1 {
                names.insert(name);
            }
        }
    }
    let read = |name: &str| -> Result<Vec<Entry>, git2::Error> {
        let mut reference = repo.find_reference(name)?;
        let mut names = 1;
        while let Some(next) = reference.symbolic_target()?.map(str::to_string) {
            names += 1;
            reference = match repo.find_reference(&next) {
                Ok(next) if names <= 5 => next,
                Ok(_) => return Ok(Vec::new()),
                Err(error) if matches!(error.code(), git2::ErrorCode::NotFound | git2::ErrorCode::InvalidSpec) => {
                    return Ok(Vec::new());
                }
                Err(error) => return Err(error),
            };
        }
        let id = reference.target().unwrap();
        let object = repo.find_object(id, None)?;
        let symbolic = (names > 1).then(|| reference.name().unwrap().to_string());
        let mut entries = vec![(name.to_string(), id.to_string(), symbolic)];
        if fetch && object.kind() == Some(git2::ObjectType::Tag) {
            entries.push((format!("{name}^{{}}"), object.peel(git2::ObjectType::Any)?.id().to_string(), None));
        }
        Ok(entries)
    };
    let mut entries = Vec::new();
    if fetch {
        repo.find_reference("HEAD")?;
        entries = read("HEAD").unwrap_or_else(|_| vec![unread("HEAD")]);
    }
    for name in names {
        match read(&name) {
            Ok(found) => entries.extend(found),
            Err(_) if fetch => entries.push(unread(&name)),
            Err(error) => return Err(error),
        }
    }
    Ok(entries)
}

fn unread(name: &str) -> Entry {
    (name.to_string(), "0".repeat(40), None)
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

/// What is broken in the other repository is in the list, but with no value. The dangerous one is a loose file that can't be read
/// in front of an older packed value: that value must not pass for the branch's.
#[test]
fn a_broken_reference_is_never_listed_with_an_older_value() {
    let sandbox = Sandbox::new("folder-list-broken");
    let whole = server(&sandbox, Kind::FilesSha1);
    let absent = "1234567890123456789012345678901234567890\n";
    let zeros = "0000000000000000000000000000000000000000\n";
    let cut = &id(&whole, "main")[..20];
    let (alone, hiding, tag) = ("refs/heads/alone", "refs/heads/packed", "refs/tags/annotated");
    let contents = ["", cut, "no id\n", absent, zeros, NOWHERE];
    let mut cases: Vec<(&str, &str)> =
        [alone, hiding, tag].iter().flat_map(|name| contents.iter().map(|content| (*name, *content))).collect();
    cases.extend([("HEAD", absent), ("HEAD", "no id\n")]);
    // lines of `packed-refs`
    cases.extend([("packed", "refs/zz/more"), ("packed", "refs/heads/z..z")]);
    for (name, content) in cases {
        let case = format!("{name}: {content:?}");
        let file = if name == "packed" { "packed-refs" } else { name };
        let file = whole.join(".git").join(file);
        let before = std::fs::read(&file).ok();
        let (name, new) = if name == "packed" {
            let value = if content == "refs/zz/more" { absent.trim().to_string() } else { id(&whole, "main") };
            (content, [before.as_deref().unwrap(), format!("{value} {content}\n").as_bytes()].concat())
        } else {
            (name, content.as_bytes().to_vec())
        };
        std::fs::write(&file, new).unwrap();
        match same(&whole, &case) {
            Err(error) => assert_eq!((name, content), ("HEAD", "no id\n"), "{case}: {error}"),
            Ok(entries) => {
                let found: Vec<&Entry> = entries.iter().filter(|entry| entry.0.starts_with(name)).collect();
                let broken = unread(name);
                assert_eq!(found, if content == NOWHERE { vec![] } else { vec![&broken] }, "{case}");
            }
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
    let entries = same(&whole, "a tag that leads to nothing").unwrap();
    assert!(entries.contains(&unread("refs/tags/leads-nowhere")), "{entries:?}");
}

/// A tag can be on a file or a folder. When the repository that fetches has such tags already, the next fetch from a folder goes on
/// as with Git; it ended with "object is not a committish".
#[test]
fn a_fetch_from_a_folder_goes_on_beside_a_tag_that_is_on_no_commit() {
    for kind in KINDS {
        let sandbox = Sandbox::new("folder-list-tag-on-a-file");
        let repo = server(&sandbox, kind);
        run(&repo, &["tag", "file", "main:f"]);
        run(&repo, &["tag", "folder", "main^{tree}"]);
        run(&repo, &["tag", "-a", "-m", "x", "note-on-a-file", "main:f"]);
        run(&repo, &["tag", "-a", "-m", "x", "note-on-a-folder", "main^{tree}"]);
        let [ours, theirs] = ["ours", "theirs"].map(|side| {
            let clone = sandbox.path(&[side]);
            run(&repo, &["clone", "--quiet", "--no-local", repo.to_str().unwrap(), clone.to_str().unwrap()]);
            clone
        });
        run(&repo, &["commit", "--quiet", "--allow-empty", "-m", "four"]);
        let refs = |at: &Path| run(at, &["for-each-ref", "--format=%(refname) %(objectname)"]);
        let before = refs(&ours);
        run(&theirs, &["fetch", "--quiet"]);
        let engine = native([]);
        engine.fetch(&engine.open(&ours).unwrap(), &Cancel::new(), None).unwrap();
        assert_ne!(refs(&ours), before);
        assert_eq!(refs(&ours), refs(&theirs));
        run(&ours, &["fsck", "--strict"]);
    }
}

/// Symbolic references that lead nowhere: to no reference, in a circle, to a name that can't be one, or through more names
/// than Git follows. Git leaves them out of the list, and a fetch, a clone and a push go on beside them; with `prune` the
/// branch goes here. What a chain leads to is its end, also for HEAD.
#[test]
fn a_symbolic_branch_that_leads_nowhere_is_left_out() {
    let nowhere = [
        ("no reference", &[("refs/heads/sym", "refs/heads/none")][..]),
        ("not a branch", &[("refs/heads/sym", "refs/other/none")]),
        ("itself", &[("refs/heads/sym", "refs/heads/sym")]),
        ("a circle", &[("refs/heads/sym", "refs/heads/back"), ("refs/heads/back", "refs/heads/sym")]),
        ("over another", &[("refs/heads/sym", "refs/heads/back"), ("refs/heads/back", "refs/heads/none")]),
        ("no name", &[("refs/heads/sym", "refs/heads/a..b")]),
        ("a circle with HEAD", &[("refs/heads/sym", "HEAD"), ("HEAD", "refs/heads/sym")]),
        ("HEAD, too", &[("refs/heads/sym", "refs/heads/none"), ("HEAD", "refs/heads/sym")]),
        (
            "through five names, as far as Git goes",
            &[
                ("refs/heads/sym", "refs/heads/s2"),
                ("refs/heads/s2", "refs/heads/s3"),
                ("refs/heads/s3", "refs/heads/s4"),
                ("refs/heads/s4", "refs/heads/main"),
            ],
        ),
        (
            "through six names",
            &[
                ("refs/heads/sym", "refs/heads/s2"),
                ("refs/heads/s2", "refs/heads/s3"),
                ("refs/heads/s3", "refs/heads/s4"),
                ("refs/heads/s4", "refs/heads/s5"),
                ("refs/heads/s5", "refs/heads/main"),
            ],
        ),
        (
            "HEAD through six names",
            &[
                ("HEAD", "refs/heads/s2"),
                ("refs/heads/s2", "refs/heads/s3"),
                ("refs/heads/s3", "refs/heads/s4"),
                ("refs/heads/s4", "refs/heads/s5"),
                ("refs/heads/s5", "refs/heads/main"),
            ],
        ),
        ("HEAD through three names", &[("HEAD", "refs/heads/s2"), ("refs/heads/s2", "refs/heads/packed")]),
    ];
    let engine = native([]);
    let mut differ = Vec::new();
    for (number, (case, symbolic)) in nowhere.iter().enumerate() {
        let sandbox = Sandbox::new(&format!("folder-list-nowhere-{number}"));
        let repo = server(&sandbox, Kind::FilesSha1);
        run(&repo, &["branch", "sym", "main"]);
        let [ours, theirs] = ["ours", "theirs"].map(|side| {
            let clone = sandbox.path(&[side]);
            run(&repo, &["clone", "--quiet", "--no-local", repo.to_str().unwrap(), clone.to_str().unwrap()]);
            run(&clone, &["config", "fetch.prune", "true"]);
            clone
        });
        run(&repo, &["commit", "--quiet", "--allow-empty", "-m", "four"]);
        for (name, target) in *symbolic {
            std::fs::write(repo.join(".git").join(name), format!("ref: {target}\n")).unwrap();
        }
        match same(&repo, case) {
            Ok(entries) if entries == of_git(&repo) => {}
            other => differ.push(format!("{case}: the list {other:#?}")),
        }

        let refs = |at: &Path| run(at, &["for-each-ref", "--format=%(refname) %(objectname) %(symref)"]);
        run(&theirs, &["fetch", "--quiet"]);
        let at = engine.open(&ours).unwrap();
        match engine.fetch(&at, &Cancel::new(), None) {
            Ok(()) if refs(&ours) == refs(&theirs) => {}
            other => differ.push(format!("{case}: fetch {other:?}\n{}\nGit's:\n{}", refs(&ours), refs(&theirs))),
        }

        let [ours, theirs] = ["our-clone", "their-clone"].map(|side| sandbox.path(&[side]));
        // (with protocol 2, Git's clone also hears where a HEAD without its branch leads; the engine speaks protocol 0)
        let old = ["-c", "protocol.version=0", "clone", "--quiet", "--no-local"];
        run(&sandbox.root, &[&old[..], &[repo.to_str().unwrap(), theirs.to_str().unwrap()]].concat());
        let look = |at: &Path| {
            (refs(at), std::fs::read_to_string(at.join(".git").join("HEAD")).unwrap(), at.join("f").exists())
        };
        match engine.clone_repository(repo.to_str().unwrap(), &ours, &Cancel::new(), None) {
            Ok(_) if look(&ours) == look(&theirs) => {}
            Ok(_) => differ.push(format!("{case}: clone {:#?}\nGit's: {:#?}", look(&ours), look(&theirs))),
            Err(error) => differ.push(format!("{case}: clone {error:#}")),
        }

        // a push into a bare one
        let bare = sandbox.path(&["bare.git"]);
        std::fs::rename(repo.join(".git"), &bare).unwrap();
        run(&bare, &["config", "core.bare", "true"]);
        let work = sandbox.path(&["ours"]);
        run(&work, &["remote", "set-url", "origin", bare.to_str().unwrap()]);
        run(&work, &["checkout", "--quiet", "-b", "pushed"]);
        run(&work, &["commit", "--quiet", "--allow-empty", "-m", "ours"]);
        let at = engine.open(&work).unwrap();
        match engine.push(&at, "pushed", Some("origin"), None) {
            Ok(_) if id(&bare, "refs/heads/pushed") == id(&work, "HEAD") => {}
            other => differ.push(format!("{case}: push {:?}", other.map(|_| ()))),
        }
    }
    assert!(differ.is_empty(), "{}", differ.join("\n"));
}

/// Another program moves, packs and deletes a branch while the list is made: each list has one of the branch's two values or
/// not the branch, or there is an error, and all else is whole. One of the two branches is alone in its folder, which comes and
/// goes with it. Neither is ever told as one that can't be read.
#[test]
fn a_branch_that_moves_meanwhile_is_listed_whole_or_not_at_all() {
    let sandbox = Sandbox::new("folder-list-moving");
    let repo = server(&sandbox, Kind::FilesSha1);
    let (one, two) = (id(&repo, "main"), id(&repo, "main~1"));
    let still = same(&repo, "before").unwrap();
    let names = ["refs/heads/moving", "refs/heads/moving-folder/x"];
    let over = AtomicBool::new(false);
    let mut seen = std::collections::BTreeMap::from([("an error", 0)]);
    let mut errors = std::collections::BTreeSet::new();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let other = git2::Repository::open(&repo).unwrap();
            while !over.load(Ordering::Relaxed) {
                // (a reader can hold the file on Windows: that round is left out)
                for name in names {
                    for id in [&one, &two] {
                        let _ = other.reference(name, common::oid(id), true, "");
                    }
                    if let Ok(mut reference) = other.find_reference(name) {
                        let _ = reference.delete();
                    }
                }
            }
        });
        let lists: Vec<_> = (0..2000).map(|_| listed(&repo, true)).collect();
        over.store(true, Ordering::Relaxed);
        for list in lists {
            let kind = match list {
                Err(error) => {
                    errors.insert(error.message().to_string());
                    "an error"
                }
                Ok(mut entries) => {
                    let moving: Vec<Entry> = entries.extract_if(.., |entry| entry.0.starts_with(names[0])).collect();
                    assert_eq!(entries, still);
                    for (name, id, symbolic) in &moving {
                        assert!(names.contains(&name.as_str()) && [&one, &two].contains(&id), "{moving:?}");
                        assert!(symbolic.is_none());
                    }
                    if moving.is_empty() { "neither" } else { "one or both" }
                }
            };
            *seen.entry(kind).or_insert(0) += 1;
        }
    });
    println!("EVIDENCE|lists that ended with an error: {} of 2000 {errors:?}; all: {seen:?}", seen["an error"]);
    assert!(seen["an error"] < 2000, "{errors:?}");
}
