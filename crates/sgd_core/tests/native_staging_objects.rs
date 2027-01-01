//! The objects that staging writes, or finds there already, while another program packs or clears objects away. That one
//! works in the middle of the staging: a large file is staged with the small one, and while it is written there is time.

mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::{Cancel, ConflictSide};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};
use support::*;

const SMALL: &str = "the content of the small file\n";
const DAY: u64 = 24 * 3600;

/// How many words of eight bytes the large file has: 48 MiB, and four times that where the other program was too slow for it.
const LARGE: [usize; 2] = [6 * 1024 * 1024, 24 * 1024 * 1024];

/// What `row` gives with the first large file whose staging took longer than the other program did.
fn in_time<T>(what: &str, row: impl Fn(usize) -> Option<T>) -> Option<T> {
    let done = LARGE.iter().find_map(|words| row(*words));
    if done.is_none() {
        common::not_run(&format!("{what}: the staging was over before the other program was done"));
    }
    done
}

/// A repository with one commit.
fn small_work(sb: &Sandbox, name: &str) -> PathBuf {
    let work = sb.path(name);
    std::fs::create_dir(&work).unwrap();
    git_ok(&work, &["init", "-q", "-b", "main"]);
    let settings =
        [("user.name", "T"), ("user.email", "t@example.com"), ("gc.auto", "0"), ("core.looseCompression", "9")];
    for (key, value) in settings {
        git_ok(&work, &["config", key, value]);
    }
    write(&work, "first", "first\n");
    git_ok(&work, &["add", "first"]);
    git_ok(&work, &["commit", "-q", "-m", "first"]);
    work
}

/// The same, and beside the commit a small file and a large one that is written before or after it.
fn work_with(sb: &Sandbox, name: &str, large: &str, words: usize) -> PathBuf {
    let work = small_work(sb, &format!("{name}_{words}"));
    write(&work, "m-small", SMALL);
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let content: Vec<u8> = std::iter::repeat_with(|| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state.to_le_bytes()
    })
    .take(words)
    .flatten()
    .collect();
    std::fs::write(work.join(large), content).unwrap();
    work
}

/// Whether a large object is being written. (The file itself is asked: on Windows a folder tells the size of a file only when it
/// is closed.)
fn is_writing(work: &Path) -> bool {
    let objects = work.join(".git/objects");
    let folders = std::fs::read_dir(&objects).unwrap().flatten().map(|entry| entry.path()).filter(|path| path.is_dir());
    let files =
        folders.chain([objects.clone()]).flat_map(|folder| std::fs::read_dir(folder).into_iter().flatten().flatten());
    files
        .filter(|file| file.file_name().to_string_lossy().starts_with("tmp_obj"))
        .any(|file| std::fs::metadata(file.path()).is_ok_and(|data| data.len() > 100_000))
}

/// Says that the staging is over, also when it panics: the other thread waits for that.
struct SaysOver<'a>(&'a AtomicBool);

impl Drop for SaysOver<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// Stages both files, with the engine or with `git add`, and does `meanwhile` while the large one is written. `None`: the
/// staging was over too early.
fn stage(work: &Path, with_git: bool, meanwhile: impl FnOnce() + Send) -> Option<Result<(), String>> {
    let is_over = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let other = scope.spawn(|| {
            while !is_writing(work) {
                if is_over.load(Ordering::SeqCst) {
                    return false;
                }
                std::thread::yield_now();
            }
            meanwhile();
            is_writing(work)
        });
        let over = SaysOver(&is_over);
        let done = if with_git {
            let out = git_try(work, &["add", "-A"]);
            if out.ok() { Ok(()) } else { Err(out.text()) }
        } else {
            let (engine, at) = (native(), location(work));
            let changes = engine.status(&at).unwrap().changes;
            assert_eq!(changes.len(), 2);
            engine.stage(&at, &changes).map_err(|error| format!("{error:#}"))
        };
        drop(over);
        other.join().unwrap().then_some(done)
    })
}

fn who(with_git: bool) -> &'static str {
    if with_git { "Git" } else { "the engine" }
}

fn loose(work: &Path, id: &str) -> PathBuf {
    work.join(".git/objects").join(&id[..2]).join(&id[2..])
}

fn make_writable(file: &Path) {
    let mut rights = std::fs::metadata(file).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    rights.set_readonly(false);
    std::fs::set_permissions(file, rights).unwrap();
}

/// The file is a hundred days old.
fn make_old(file: &Path) {
    make_writable(file);
    let old = SystemTime::now() - Duration::from_secs(100 * DAY);
    std::fs::File::options().write(true).open(file).unwrap().set_modified(old).unwrap();
}

fn is_young(file: &Path) -> bool {
    std::fs::metadata(file).unwrap().modified().unwrap() > SystemTime::now() - Duration::from_secs(DAY)
}

/// What is staged is there, right and whole.
fn assert_staged(work: &Path, what: &str) {
    assert_eq!(git_ok(work, &["cat-file", "blob", ":m-small"]), SMALL, "{what}");
    git_ok(work, &["fsck", "--full", "--strict"]);
    git_ok(work, &["commit", "-q", "-m", "second"]);
    assert_eq!(git_ok(work, &["status", "--porcelain"]), "", "{what}");
}

/// Another branch has the content as a file of its own, and it goes into a pack after the staging began.
#[test]
fn a_repack_during_the_staging_does_no_harm() {
    let sb = Sandbox::new("staging_repack");
    for with_git in [true, false] {
        let Some((work, id, done)) = in_time(who(with_git), |words| {
            let work = work_with(&sb, who(with_git), "a-large", words);
            git_ok(&work, &["switch", "-q", "-c", "other"]);
            git_ok(&work, &["add", "m-small"]);
            git_ok(&work, &["commit", "-q", "-m", "other"]);
            let id = git_ok(&work, &["rev-parse", "HEAD:m-small"]);
            git_ok(&work, &["switch", "-q", "main"]);
            write(&work, "m-small", SMALL);
            assert!(loose(&work, id.trim()).exists(), "fixture");
            let done = stage(&work, with_git, || {
                git_ok(&work, &["repack", "-adq"]);
                assert!(!loose(&work, id.trim()).exists(), "fixture");
            })?;
            Some((work, id, done))
        }) else {
            continue;
        };
        assert_eq!(done, Ok(()), "{}", who(with_git));
        assert_staged(&work, who(with_git));
        evidence(
            "staged during a repack",
            format!("{}: stored again {}", who(with_git), loose(&work, id.trim()).exists()),
        );
    }
}

/// The content is there already, in an old file or an old pack that nothing names. From the staging on it is young, so that
/// what clears old objects away meanwhile leaves it.
#[test]
fn an_old_object_that_is_staged_is_young_again() {
    let sb = Sandbox::new("staging_old");
    let mut wrong = Vec::new();
    for with_git in [true, false] {
        for packed in [false, true] {
            for clears in [&["prune", "--expire=30.days.ago"][..], &["gc", "--quiet", "--prune=30.days.ago"]] {
                let what = format!("{}, packed {packed}, {}", who(with_git), clears[0]);
                let Some((work, id, young, done)) = in_time(&what, |words| {
                    let work = work_with(&sb, &what.replace([' ', ','], "_"), "z-large", words);
                    let id = git_ok(&work, &["hash-object", "-w", "m-small"]).trim().to_string();
                    let mut file = loose(&work, &id);
                    if packed {
                        file = into_pack(&work, std::slice::from_ref(&id));
                    }
                    make_old(&file);
                    let mut young = false;
                    let done = stage(&work, with_git, || {
                        young = is_young(&file);
                        git_ok(&work, clears);
                    })?;
                    Some((work, id, young, done))
                }) else {
                    continue;
                };
                let there = git_try(&work, &["cat-file", "-e", &id]).ok();
                evidence("staged an old object", format!("{what}: young {young}, still there {there}, {done:?}"));
                if !young || !there || done.is_err() {
                    wrong.push(format!("{what}: young {young}, still there {there}, {done:?}"));
                    continue;
                }
                assert_staged(&work, &what);
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// An object is read-only. It is given its new time all the same, keeps the mark, and is not written again, also while another
/// program reads it and lets nobody else write into it. (It is known by its bytes: nobody here stores without compressing.)
#[test]
fn a_read_only_object_is_made_young_where_it_is() {
    let sb = Sandbox::new("staging_read_only");
    for with_git in [true, false] {
        for is_held in [false, true] {
            let what = format!("{}, held {is_held}", who(with_git));
            let work = small_work(&sb, &what.replace([' ', ','], "_"));
            write(&work, "m-small", "the content of the small file\n");
            let id =
                git_ok(&work, &["-c", "core.looseCompression=0", "hash-object", "-w", "m-small"]).trim().to_string();
            let file = loose(&work, &id);
            make_old(&file);
            let mut rights = std::fs::metadata(&file).unwrap().permissions();
            rights.set_readonly(true);
            std::fs::set_permissions(&file, rights).unwrap();
            let before = std::fs::read(&file).unwrap();
            let mut options = std::fs::File::options();
            #[cfg(windows)]
            std::os::windows::fs::OpenOptionsExt::share_mode(&mut options, 1); // FILE_SHARE_READ
            let held = is_held.then(|| options.read(true).open(&file).unwrap());
            if with_git {
                git_ok(&work, &["add", "-A"]);
            } else {
                let (engine, at) = (native(), location(&work));
                engine.stage(&at, &engine.status(&at).unwrap().changes).unwrap();
            }
            drop(held);
            let is_kept = std::fs::read(&file).unwrap() == before;
            let seen = (is_young(&file), is_kept, std::fs::metadata(&file).unwrap().permissions().readonly());
            evidence("staged a read-only object", format!("{what}: (young, as it was, read-only) {seen:?}"));
            if !with_git {
                assert_eq!(seen, (true, true, true), "{what}: (young, as it was, read-only)");
            }
            assert_staged(&work, &what);
        }
    }
}

/// The object is written and gone again before the index names it. The staging is refused, and the index is as it was.
#[test]
fn an_object_that_vanishes_before_the_index_names_it_stops_the_staging() {
    let sb = Sandbox::new("staging_vanished");
    for with_git in [true, false] {
        let Some((work, before, done)) = in_time(who(with_git), |words| {
            let work = work_with(&sb, who(with_git), "z-large", words);
            let id = git_ok(&work, &["hash-object", "m-small"]).trim().to_string();
            let before = index_bytes(&work);
            let done = stage(&work, with_git, || {
                let file = loose(&work, &id);
                make_writable(&file);
                std::fs::remove_file(&file).unwrap();
            })?;
            Some((work, before, done))
        }) else {
            continue;
        };
        evidence("the object vanished", format!("{}: {done:?}", who(with_git)));
        if !with_git {
            assert!(done.is_err());
            assert!(index_bytes(&work) == before, "the index changed");
            assert!(lock_files(&work).is_empty());
            // (and it goes when it is tried again)
            let (engine, at) = (native(), location(&work));
            engine.stage(&at, &engine.status(&at).unwrap().changes).unwrap();
            assert_staged(&work, "again");
        }
    }
}

/// Something is in the place of the object for a content, which `git hash-object -w` has stored there before.
fn put_in_place(file: &Path, bytes: &[u8]) {
    make_writable(file);
    std::fs::write(file, bytes).unwrap();
}

/// The bytes that are left of the good ones.
type Damage = Box<dyn Fn(&[u8]) -> Vec<u8>>;

/// What a crash, or a hand, can leave in the place of an object.
fn damages(work: &Path) -> Vec<(&'static str, Damage)> {
    let tree = std::fs::read(loose(work, git_ok(work, &["rev-parse", "HEAD^{tree}"]).trim())).unwrap();
    let commit = std::fs::read(loose(work, git_ok(work, &["rev-parse", "HEAD"]).trim())).unwrap();
    vec![
        ("empty", Box::new(|_: &[u8]| Vec::new())),
        ("zeros", Box::new(|good: &[u8]| vec![0; good.len()])),
        ("a tree", Box::new(move |_: &[u8]| tree.clone())),
        ("a commit", Box::new(move |_: &[u8]| commit.clone())),
        ("cut in the middle", Box::new(|good: &[u8]| good[..good.len() / 2].to_vec())),
    ]
}

/// The store takes a content for stored when there is a file of its name, and doesn't look into it. After a crash that file can
/// be empty or full of zeros. The index asks for it, and the staging is refused; with the bad object gone it is done. Git 2.56.1
/// says nothing and names the damaged object in its index: a known difference. (A cut one is noticed by neither: its beginning
/// is good.)
#[test]
fn a_damaged_object_that_is_there_for_the_content_stops_the_staging() {
    let sb = Sandbox::new("staging_damaged");
    let content = "the content of the small file, which is long enough to be cut in the middle\n".repeat(20);
    let kinds = damages(&small_work(&sb, "kinds")).into_iter().map(|(kind, _)| kind);
    for (at, kind) in kinds.enumerate() {
        for with_git in [true, false] {
            let what = format!("{}, {kind}", who(with_git));
            let work = small_work(&sb, &what.replace([' ', ','], "_"));
            write(&work, "m-small", &content);
            write(&work, "n-other", "another\n");
            let id = git_ok(&work, &["hash-object", "-w", "m-small"]).trim().to_string();
            let file = loose(&work, &id);
            let good = std::fs::read(&file).unwrap();
            put_in_place(&file, &damages(&work)[at].1(&good));
            let before = index_bytes(&work);
            let stage = || {
                if with_git {
                    let out = git_try(&work, &["add", "-A"]);
                    return if out.ok() { Ok(()) } else { Err(out.text()) };
                }
                let (engine, at) = (native(), location(&work));
                engine.stage(&at, &engine.status(&at).unwrap().changes).map_err(|error| format!("{error:#}"))
            };
            let done = stage();
            evidence("a damaged object was there", format!("{what}: {done:?}"));
            if with_git || kind == "cut in the middle" {
                assert_eq!(done, Ok(()), "{what}");
                assert_eq!(git_ok(&work, &["rev-parse", ":m-small"]).trim(), id, "{what}");
                assert!(!git_try(&work, &["cat-file", "blob", &id]).ok(), "{what}");
                continue;
            }
            let said = done.unwrap_err();
            assert!(said.contains("'m-small'") && said.contains(&id), "{what}: {said}");
            assert!(index_bytes(&work) == before, "{what}: the index changed");
            assert!(lock_files(&work).is_empty(), "{what}");
            std::fs::remove_file(&file).unwrap();
            stage().unwrap();
            git_ok(&work, &["fsck", "--full", "--strict"]);
            assert_eq!(git_ok(&work, &["cat-file", "blob", ":m-small"]), content, "{what}");
        }
    }
}

/// A side of a conflict is taken: the file with the markers goes into the store first, as `git add` would put it there.
#[test]
fn a_damaged_object_that_is_there_for_a_file_in_conflict_stops_the_taking_of_a_side() {
    let sb = Sandbox::new("side_damaged");
    for kind in ["empty", "zeros"] {
        let work = small_work(&sb, kind);
        git_ok(&work, &["switch", "-q", "-c", "theirs"]);
        write(&work, "first", "theirs\n");
        git_ok(&work, &["commit", "-qam", "theirs"]);
        git_ok(&work, &["switch", "-q", "main"]);
        write(&work, "first", "ours\n");
        git_ok(&work, &["commit", "-qam", "ours"]);
        assert!(!git_try(&work, &["merge", "theirs"]).ok(), "fixture");
        let id = git_ok(&work, &["hash-object", "-w", "first"]).trim().to_string();
        let file = loose(&work, &id);
        let length = std::fs::metadata(&file).unwrap().len() as usize;
        put_in_place(&file, &vec![0; if kind == "zeros" { length } else { 0 }]);
        let (index, marked) = (index_bytes(&work), std::fs::read(work.join("first")).unwrap());
        let take = || native().take_conflict_side(&location(&work), "first", ConflictSide::Theirs, &Cancel::new());
        let said = format!("{:#}", take().unwrap_err());
        evidence("a damaged object was there", format!("a side is taken, {kind}: {said}"));
        assert!(said.contains("'first'") && said.contains(&id), "{kind}: {said}");
        assert!(index_bytes(&work) == index, "{kind}: the index changed");
        assert_eq!(std::fs::read(work.join("first")).unwrap(), marked, "{kind}");
        assert!(lock_files(&work).is_empty(), "{kind}");
        std::fs::remove_file(&file).unwrap();
        take().unwrap();
        assert_eq!(git_ok(&work, &["status", "--porcelain"]), "M  first\n", "{kind}");
    }
}

/// Many files, some with one content: the second of them finds the object that the first has just written.
#[test]
fn files_with_one_new_content_are_staged_together() {
    let sb = Sandbox::new("staging_equal");
    let work = small_work(&sb, "work");
    for number in 0..200 {
        write(&work, &format!("f{number:03}"), &format!("content {}\n", number / 3));
    }
    let (engine, at) = (native(), location(&work));
    engine.stage(&at, &engine.status(&at).unwrap().changes).unwrap();
    git_ok(&work, &["fsck", "--full", "--strict"]);
    assert_eq!(git_ok(&work, &["ls-files"]).lines().count(), 201);
    assert_eq!(git_ok(&work, &["diff", "--name-only"]), "");
}

/// Puts the objects into a pack of their own and removes their files; the pack.
fn into_pack(work: &Path, ids: &[String]) -> PathBuf {
    let list = work.join(".git/list");
    std::fs::write(&list, ids.join("\n") + "\n").unwrap();
    let mut pack = common::command();
    pack.current_dir(work).args(["pack-objects", "-q", ".git/objects/pack/pack"]);
    let name = pack.stdin(std::fs::File::open(&list).unwrap()).output().unwrap();
    assert!(name.status.success());
    std::fs::remove_file(&list).unwrap();
    git_ok(work, &["prune-packed", "-q"]);
    assert!(ids.iter().all(|id| !loose(work, id).exists()), "fixture");
    work.join(format!(".git/objects/pack/pack-{}.pack", String::from_utf8(name.stdout).unwrap().trim()))
}

/// The abort of a merge keeps what somebody made of the files in conflict. It can be there already: here, in a pack, in a pack that
/// was fetched with a filter (`.promisor`), or where the objects are borrowed from. It is made young and written again just where
/// `git add` does that, so that what clears old objects away leaves it. (An object that this account may not make
/// young is written again. That takes a file of another account, which a test cannot make.)
#[test]
fn an_abort_makes_what_a_file_in_conflict_holds_young_as_git_add_does() {
    let sb = Sandbox::new("staging_abort");
    let places = ["its own file", "a pack", "a pack with a filter", "a file of the lender", "a pack of the lender"];
    for place in places {
        let [with_git, with_engine] = [true, false].map(|with_git| {
            let what = format!("{place}, {}", who(with_git));
            let work = small_work(&sb, &what.replace([' ', ','], "_"));
            for (branch, text) in [("main", "ours\n"), ("side", "theirs\n")] {
                git_ok(&work, &["switch", "-q", "-C", branch, "HEAD"]);
                write(&work, "first", text);
                git_ok(&work, &["commit", "-q", "-a", "-m", branch]);
                git_ok(&work, &["switch", "-q", "--detach", "HEAD^"]);
            }
            git_ok(&work, &["switch", "-q", "main"]);
            assert!(!git_try(&work, &["merge", "-q", "side"]).ok(), "fixture");
            write(&work, "first", "half resolved\n");
            let id = git_ok(&work, &["hash-object", "-w", "first"]).trim().to_string();
            let own = loose(&work, &id);
            let mut file = own.clone();
            if place.contains("lender") {
                let lender = small_work(&sb, &format!("{}_lender", what.replace([' ', ','], "_")));
                std::fs::copy(work.join("first"), lender.join("first")).unwrap();
                assert_eq!(git_ok(&lender, &["hash-object", "-w", "first"]).trim(), id, "fixture");
                make_writable(&own);
                std::fs::remove_file(&own).unwrap();
                let named = format!("{}\n", lender.join(".git/objects").display());
                std::fs::write(work.join(".git/objects/info/alternates"), named).unwrap();
                file = loose(&lender, &id);
                if place.contains("pack") {
                    file = into_pack(&lender, std::slice::from_ref(&id));
                }
            } else if place.contains("pack") {
                file = into_pack(&work, std::slice::from_ref(&id));
                if place.contains("filter") {
                    std::fs::write(file.with_extension("promisor"), "").unwrap();
                }
            }
            make_old(&file);
            if with_git {
                git_ok(&work, &["add", "first"]);
            } else {
                let (engine, at) = (native(), location(&work));
                let lost = engine.count_lost_with_merge(&at).unwrap();
                assert_eq!(lost, ["first"], "{what}");
                engine.abort_merge(&at, &lost, None, &sgd_core::Cancel::new()).unwrap();
                assert_eq!(std::fs::read_to_string(work.join("first")).unwrap(), "ours\n", "{what}");
                assert_eq!(git_ok(&work, &["status", "--porcelain"]), "", "{what}");
            }
            git_ok(&work, &["cat-file", "-e", &id]);
            let seen = (is_young(&file), own.exists());
            evidence("the content of a file in conflict", format!("{what}: young {}, a file here {}", seen.0, seen.1));
            seen
        });
        assert_eq!(with_engine, with_git, "{place}: (young, a file here)");
        assert!(with_engine.0 || with_engine.1, "{place}: only an old object is left");
    }
}

/// What a merge or a pick wrote into a file in conflict holds nothing of the person's: it is not named among what is lost, Git's
/// abort throws it away without a look, and here it is left as old as it is. That counts while `AUTO_MERGE` is there and is the one
/// of this merge, as for the list of what is lost, and for exactly that content.
#[test]
fn an_abort_leaves_what_the_merge_wrote_as_it_is() {
    let sb = Sandbox::new("staging_abort_left");
    type Edit = fn(&Path);
    let rows: [(&str, Edit, bool, bool); 7] = [
        ("as the merge left it", |_| {}, false, false),
        ("one byte more", |work| drop(append(work, "x")), true, true),
        ("one byte more and back", |work| append(work, "x").set_len(length(work) - 1).unwrap(), false, false),
        ("HEAD's side", |work| write(work, "first", "ours\n"), true, false),
        ("without AUTO_MERGE", |work| std::fs::remove_file(auto_merge(work)).unwrap(), true, true),
        ("with the AUTO_MERGE of an earlier merge", |work| make_old(&auto_merge(work)), true, true),
        ("with other line ends", with_crlf, false, false),
    ];
    for (what, edit, young, is_lost) in rows {
        for end in ["merge --abort", "cherry-pick --abort", "cherry-pick --skip"] {
            let what = format!("{what}, {end}");
            let work = small_work(&sb, &what.replace([' ', ',', '\''], "_"));
            for (branch, text) in [("main", "ours\n"), ("side", "theirs\n")] {
                git_ok(&work, &["switch", "-q", "-C", branch, "HEAD"]);
                write(&work, "first", text);
                git_ok(&work, &["commit", "-q", "-a", "-m", branch]);
                git_ok(&work, &["switch", "-q", "--detach", "HEAD^"]);
            }
            git_ok(&work, &["switch", "-q", "main"]);
            assert!(!git_try(&work, &[end.split(' ').next().unwrap(), "side"]).ok(), "fixture");
            assert!(auto_merge(&work).exists(), "fixture: {what}");
            edit(&work);
            let id = git_ok(&work, &["hash-object", "-w", "first"]).trim().to_string();
            make_old(&loose(&work, &id));

            let (engine, at, cancel) = (native(), location(&work), sgd_core::Cancel::new());
            let lost = if end.starts_with("merge") {
                let lost = engine.count_lost_with_merge(&at).unwrap();
                engine.abort_merge(&at, &lost, None, &cancel).unwrap();
                lost
            } else {
                let seen = engine.read_cherry_pick_for_show(&at).unwrap().unwrap();
                let lost = engine.lost_with_pick(&at, &seen).unwrap().in_conflict;
                match end {
                    "cherry-pick --abort" => engine.abort_cherry_pick(&at, None, &cancel).unwrap(),
                    _ => drop(engine.skip_cherry_pick(&at, None, &cancel).unwrap()),
                }
                lost
            };
            assert_eq!(lost, if is_lost { vec!["first"] } else { vec![] }, "{what}");
            assert_eq!(is_young(&loose(&work, &id)), young, "{what}: young");
            assert_eq!(std::fs::read_to_string(work.join("first")).unwrap().trim_end(), "ours", "{what}");
            assert_eq!(git_ok(&work, &["status", "--porcelain"]), "", "{what}");
            git_ok(&work, &["fsck", "--strict"]);
        }
    }
}

fn auto_merge(work: &Path) -> PathBuf {
    work.join(".git/AUTO_MERGE")
}

fn with_crlf(work: &Path) {
    git_ok(work, &["config", "core.autocrlf", "true"]);
    let text = std::fs::read_to_string(work.join("first")).unwrap();
    write(work, "first", &text.replace('\n', "\r\n"));
}

fn length(work: &Path) -> u64 {
    std::fs::metadata(work.join("first")).unwrap().len()
}

fn append(work: &Path, text: &str) -> std::fs::File {
    // (not opened to append: Windows cuts no file that was)
    let mut file = std::fs::File::options().write(true).open(work.join("first")).unwrap();
    std::io::Seek::seek(&mut file, std::io::SeekFrom::End(0)).unwrap();
    std::io::Write::write_all(&mut file, text.as_bytes()).unwrap();
    file
}

/// The trees of a commit or a stash are there already, in old files or an old pack that nothing names.
#[test]
fn an_old_tree_that_is_committed_is_young_again() {
    let sb = Sandbox::new("committing_old");
    let mut wrong = Vec::new();
    for with_git in [true, false] {
        for in_pack in [false, true] {
            for stash in [false, true] {
                let what = format!("{}, packed {in_pack}, stash {stash}", who(with_git));
                let work = small_work(&sb, &what.replace([' ', ','], "_"));
                write(&work, "dir/a", "changed\n");
                write(&work, "dir/sub/new", "new\n");
                git_ok(&work, &["add", "-A"]);
                // (the index does not remember them)
                let index = index_bytes(&work);
                let root = git_ok(&work, &["write-tree"]).trim().to_string();
                std::fs::write(work.join(".git/index"), index).unwrap();
                let below = |path: &str| git_ok(&work, &["rev-parse", &format!("{root}:{path}")]).trim().to_string();
                let trees = [root.clone(), below("dir"), below("dir/sub")];
                let files = match in_pack {
                    true => vec![into_pack(&work, &trees)],
                    false => trees.iter().map(|id| loose(&work, id)).collect(),
                };
                files.iter().for_each(|file| make_old(file));
                let (engine, at) = (native(), location(&work));
                let tree = match (stash, with_git) {
                    (false, true) => {
                        git_ok(&work, &["commit", "-q", "-m", "second"]);
                        "HEAD^{tree}"
                    }
                    (false, false) => {
                        engine.commit(&at, "second", None, None, &sgd_core::Cancel::new()).unwrap();
                        "HEAD^{tree}"
                    }
                    (true, true) => {
                        git_ok(&work, &["stash", "push", "-q"]);
                        "stash@{0}^2^{tree}"
                    }
                    (true, false) => {
                        engine.stash(&at, None, false, &sgd_core::Cancel::new()).unwrap();
                        "stash@{0}^2^{tree}"
                    }
                };
                assert_eq!(git_ok(&work, &["rev-parse", tree]).trim(), root, "{what}");
                let young: Vec<bool> = files.iter().map(|file| is_young(file)).collect();
                evidence("committed old trees", format!("{what}: young {young:?}"));
                if young.contains(&false) {
                    wrong.push(format!("{what}: young {young:?}"));
                }
                git_ok(&work, &["fsck", "--full", "--strict"]);
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Nothing can be written into the object folder, and the content is there already: here, or where the objects are borrowed
/// from. Staging it goes on. A new content is refused, and the message names the folder and the reason. (So is one that is
/// there and that this account may not make young. That takes a file of another account, which a test cannot make.)
#[cfg(unix)]
#[test]
fn a_content_that_is_there_is_staged_without_the_right_to_write_objects() {
    use std::os::unix::fs::PermissionsExt;
    fn rights(folder: &Path, mode: u32) {
        for below in std::fs::read_dir(folder).unwrap().flatten().filter(|entry| entry.path().is_dir()) {
            rights(&below.path(), mode);
        }
        std::fs::set_permissions(folder, std::fs::Permissions::from_mode(mode)).unwrap();
    }
    let sb = Sandbox::new("staging_no_right");
    for with_git in [true, false] {
        for (borrowed, new) in [(false, false), (true, false), (false, true)] {
            let what = format!("{}, borrowed {borrowed}, new {new}", who(with_git));
            let work = small_work(&sb, &what.replace([' ', ','], "_"));
            write(&work, "m-small", SMALL);
            let id = git_ok(&work, &["hash-object", "-w", "m-small"]).trim().to_string();
            if borrowed {
                let lender = small_work(&sb, &format!("{}_lender", who(with_git)));
                write(&lender, "m-small", SMALL);
                git_ok(&lender, &["hash-object", "-w", "m-small"]);
                std::fs::remove_file(loose(&work, &id)).unwrap();
                let named = format!("{}\n", lender.join(".git/objects").display());
                std::fs::write(work.join(".git/objects/info/alternates"), named).unwrap();
            }
            if new {
                std::fs::remove_file(loose(&work, &id)).unwrap();
            }
            let before = index_bytes(&work);
            let objects = work.join(".git/objects");
            rights(&objects, 0o555);
            let may_write = std::fs::write(objects.join("probe"), "").is_ok();
            let done = if with_git {
                let out = git_try(&work, &["add", "-A"]);
                if out.ok() { Ok(()) } else { Err(out.text()) }
            } else {
                let (engine, at) = (native(), location(&work));
                let changes = engine.status(&at).unwrap().changes;
                engine.stage(&at, &changes).map_err(|error| format!("{error:#}"))
            };
            rights(&objects, 0o755);
            assert!(!may_write, "not run: this account may write everywhere");
            if new {
                let said = done.unwrap_err();
                evidence("no right to write objects", format!("{what}: {said}"));
                assert!(said.contains("ermission"), "{said}");
                assert!(with_git || said.contains(".git/objects/"), "{said}");
                assert!(index_bytes(&work) == before, "{what}: the index changed");
                assert!(lock_files(&work).is_empty(), "{what}");
                continue;
            }
            assert_eq!(done, Ok(()), "{what}");
            assert_eq!(loose(&work, &id).exists(), !borrowed, "{what}");
            assert_staged(&work, &what);
        }
    }
}
