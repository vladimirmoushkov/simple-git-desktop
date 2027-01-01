//! Another program runs `git repack` or `git gc` between the arrival of a fetch's pack and the references that name what is in it:
//! nothing of it is gone afterwards. The pack of a fetch has its `.keep` file until the references, their logs and FETCH_HEAD are
//! written; Git removes it a moment earlier. Git isn't asked here.
//! (What comes when all is asked for once more has its place in `native_whole_history`.)

mod common;

use common::{Sandbox, command, run};
use sgd_core::native_write::lock_owner::set_volume_allows_recovery;
use sgd_core::native_write::set_failpoint;
use sgd_core::{Cancel, Git};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::rc::Rc;

/// What deletes at once what nothing names.
const REPACKS: [&[&str]; 2] = [&["repack", "-a", "-d", "-q"], &["gc", "-q", "--prune=now"]];
/// Before the first reference is written, with every pack there.
const AT: &str = "fetch:references";
const ENDED: i32 = 77;
/// (for the submodule)
const SETTINGS: &str = "[protocol \"file\"]\n\tallow = always\n";

fn git() -> Git {
    common::native([])
}

fn text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn address(server: &Path) -> String {
    let path = text(server);
    format!("file://{}{path}", if path.starts_with('/') { "" } else { "/" })
}

/// A server with one commit, its clone `ours`, and then a second commit on the server.
struct Scene {
    sandbox: Sandbox,
    server: PathBuf,
    ours: PathBuf,
    tip: String,
}

impl Scene {
    fn new(name: &str) -> Scene {
        Scene::with(name, &[])
    }

    fn with(name: &str, options: &[&str]) -> Scene {
        common::begin_with(SETTINGS);
        let sandbox = Sandbox::new(name);
        let server = sandbox.init("server");
        run(&server, &["config", "uploadpack.allowFilter", "true"]);
        sandbox.write(&server, "a.txt", "one\n");
        sandbox.commit(&server, "one");
        let ours = sandbox.path(&["ours"]);
        run(
            &sandbox.root,
            &[&["clone", "--quiet"], options, &[address(&server).as_str(), text(&ours).as_str()]].concat(),
        );
        let tip = grow(&sandbox, &server, "two");
        Scene { sandbox, server, ours, tip }
    }

    fn fetch(&self) -> anyhow::Result<()> {
        let git = git();
        git.fetch(&git.open(&self.ours)?, &Cancel::new(), None)
    }
}

fn grow(sandbox: &Sandbox, server: &Path, word: &str) -> String {
    for number in 0..5 {
        sandbox.write(server, &format!("{word}/{number}.txt"), &format!("{word} {number}\n"));
    }
    sandbox.commit(server, word)
}

/// The names in the pack folder of `repo` that have this ending.
fn packs(repo: &Path, ending: &str) -> Vec<String> {
    let folder = run(repo, &["rev-parse", "--path-format=absolute", "--git-path", "objects/pack"]);
    let entries = std::fs::read_dir(folder.trim()).unwrap();
    let names = entries.map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned());
    let mut names: Vec<String> = names.filter(|name| name.ends_with(ending)).collect();
    names.sort();
    names
}

/// Git, which doesn't bring from the server what is missing in a partial clone.
fn asked(repo: &Path, args: &[&str]) -> Output {
    command().args(args).current_dir(repo).env("GIT_NO_LAZY_FETCH", "1").output().unwrap()
}

fn has(repo: &Path, id: &str) -> bool {
    asked(repo, &["cat-file", "-e", id]).status.success()
}

/// `tip` is there with all that it needs, Git finds no fault, and no pack is kept any more.
fn is_whole(repo: &Path, tip: &str, what: &str) {
    assert!(has(repo, tip), "{what}: {tip} is gone");
    let checked = asked(repo, &["fsck", "--connectivity-only"]);
    let said = String::from_utf8_lossy(&[checked.stdout, checked.stderr].concat()).into_owned();
    assert!(checked.status.success() && !said.contains("error"), "{what}: {said}");
    assert_eq!(packs(repo, ".keep"), [""; 0], "{what}");
}

/// The `.keep` files at the step [`AT`], and how many there were at each step from there on.
type Seen = (Vec<String>, Vec<(String, usize)>);

/// Runs `act`, and `git command` in `repo` when it is at the step [`AT`] for the first time. Returns what was kept then, and at
/// each step after that what was.
fn repacked_in_between(repo: &Path, command: &'static [&'static str], act: impl FnOnce()) -> Seen {
    let seen: Rc<RefCell<Seen>> = Rc::default();
    let (at, notes) = (repo.to_path_buf(), seen.clone());
    set_failpoint(Some(Box::new(move |step| {
        let mut notes = notes.borrow_mut();
        if !notes.1.is_empty() {
            notes.1.push((step.to_string(), packs(&at, ".keep").len()));
        } else if step == AT {
            notes.0 = packs(&at, ".keep");
            run(&at, command);
            notes.1.push((step.to_string(), packs(&at, ".keep").len()));
        }
        None
    })));
    act();
    set_failpoint(None);
    Rc::try_unwrap(seen).unwrap().into_inner()
}

#[test]
fn a_fetch_keeps_what_it_has_brought_until_its_references_are_written() {
    for (number, repack) in REPACKS.iter().enumerate() {
        let scene = Scene::new(&format!("kept_fetch_{number}"));
        let (kept, _) = repacked_in_between(&scene.ours, repack, || scene.fetch().unwrap());
        assert_eq!(kept.len(), 1, "{repack:?}");
        is_whole(&scene.ours, &scene.tip, &format!("{repack:?}"));
        assert_eq!(run(&scene.ours, &["rev-parse", "origin/main"]).trim(), scene.tip);
        // a fetch that brings nothing keeps nothing
        let steps: Rc<RefCell<Vec<String>>> = Rc::default();
        let seen = steps.clone();
        set_failpoint(Some(Box::new(move |step| {
            seen.borrow_mut().push(step.to_string());
            None
        })));
        scene.fetch().unwrap();
        set_failpoint(None);
        assert!(!steps.borrow().iter().any(|step| step == "pack:kept"), "{:?}", steps.borrow());
    }
}

/// (Before the merge begins nothing is kept any more. By then the references of the fetch are written and FETCH_HEAD names the
/// commits; the branch of the remote does, too, where a rule brings it.)
#[test]
fn a_pull_keeps_it_until_the_merge_begins() {
    for (number, repack) in REPACKS.iter().enumerate() {
        let scene = Scene::new(&format!("kept_pull_{number}"));
        let git = git();
        let (kept, after) = repacked_in_between(&scene.ours, repack, || {
            git.pull(&git.open(&scene.ours).unwrap(), None).unwrap();
        });
        assert_eq!(kept.len(), 1, "{repack:?}");
        is_whole(&scene.ours, &scene.tip, &format!("{repack:?}"));
        assert_eq!(run(&scene.ours, &["rev-parse", "HEAD"]).trim(), scene.tip);
        let first_file = after.iter().position(|(step, _)| step.starts_with("worktree:")).expect("no file was written");
        assert_eq!(after[first_file].1, 0, "{after:?}");
        assert_eq!(after[0].1, 1, "{after:?}");
    }
}

#[test]
fn so_does_the_fetch_in_a_linked_worktree() {
    let scene = Scene::new("kept_linked");
    run(&scene.ours, &["worktree", "add", "--quiet", "../linked"]);
    let linked = scene.sandbox.path(&["linked"]);
    for (number, repack) in REPACKS.iter().enumerate() {
        let tip = grow(&scene.sandbox, &scene.server, &format!("more{number}"));
        let (kept, _) = repacked_in_between(&linked, repack, || {
            let git = git();
            git.fetch(&git.open(&linked).unwrap(), &Cancel::new(), None).unwrap();
        });
        assert_eq!(kept.len(), 1, "{repack:?}");
        is_whole(&linked, &tip, &format!("{repack:?}"));
    }
}

#[test]
fn so_does_the_fetch_of_a_submodule() {
    let scene = Scene::new("kept_submodule");
    let top = scene.sandbox.init("top");
    run(&top, &["submodule", "add", "--quiet", &address(&scene.server), "lib"]);
    scene.sandbox.commit(&top, "with lib");
    for (number, repack) in REPACKS.iter().enumerate() {
        let tip = grow(&scene.sandbox, &scene.server, &format!("more{number}"));
        run(&top, &["update-index", "--cacheinfo", &format!("160000,{tip},lib")]);
        let (kept, _) = repacked_in_between(&top.join("lib"), repack, || {
            let (git, lib) = (git(), ["lib".to_string()]);
            git.check_out_recorded_submodules(&git.open(&top).unwrap(), &lib, None, &Cancel::new()).unwrap();
        });
        assert_eq!(kept.len(), 1, "{repack:?}");
        is_whole(&top.join("lib"), &tip, &format!("{repack:?}"));
    }
}

/// A tag of old history comes in a pack of its own, after the one with the new commits.
#[test]
fn every_pack_of_one_fetch_is_kept() {
    for (number, repack) in REPACKS.iter().enumerate() {
        let scene = Scene::new(&format!("kept_several_{number}"));
        run(&scene.server, &["tag", "-a", "-m", "of old history", "old", "HEAD~1"]);
        let (kept, _) = repacked_in_between(&scene.ours, repack, || scene.fetch().unwrap());
        assert_eq!(kept.len(), 2, "{repack:?}");
        is_whole(&scene.ours, &scene.tip, &format!("{repack:?}"));
        assert!(has(&scene.ours, "refs/tags/old^{tag}"), "{repack:?}");
    }
}

#[test]
fn a_pack_of_a_partial_clone_is_kept_and_marked_as_promised() {
    for (number, repack) in REPACKS.iter().enumerate() {
        let scene = Scene::with(&format!("kept_partial_{number}"), &["--filter=blob:none"]);
        let before = packs(&scene.ours, ".promisor");
        let (kept, _) = repacked_in_between(&scene.ours, repack, || {
            scene.fetch().unwrap();
        });
        assert_eq!(kept.len(), 1, "{repack:?}");
        assert!(!before.contains(&kept[0].replace(".keep", ".promisor")), "{repack:?}");
        is_whole(&scene.ours, &scene.tip, &format!("{repack:?}"));
    }
}

/// The server's `info/grafts` hides what comes before a commit: its pack lacks that, the second time, too.
#[test]
fn nothing_is_kept_of_a_download_that_is_refused() {
    let scene = Scene::new("kept_lacking");
    let tip = grow(&scene.sandbox, &scene.server, "three");
    std::fs::create_dir_all(scene.server.join(".git/info")).unwrap();
    std::fs::write(scene.server.join(".git/info/grafts"), format!("{tip}\n")).unwrap();
    let before = run(&scene.ours, &["for-each-ref"]);
    let kept = Rc::new(RefCell::new(0));
    let count = kept.clone();
    set_failpoint(Some(Box::new(move |step| {
        *count.borrow_mut() += usize::from(step == "pack:kept");
        None
    })));
    let error = scene.fetch().unwrap_err();
    set_failpoint(None);
    assert!(error.to_string().contains("did not send all necessary objects"), "{error:#}");
    assert!(*kept.borrow() > 0);
    assert_eq!(packs(&scene.ours, ".keep"), [""; 0]);
    assert_eq!(run(&scene.ours, &["for-each-ref"]), before);
    assert!(has(&scene.ours, &tip));
}

/// A clone needs no such file: while it works, its repository is in a hidden folder that only it knows.
#[test]
fn a_clone_has_nothing_at_its_place_before_it_is_whole() {
    let scene = Scene::new("kept_clone");
    let target = scene.sandbox.path(&["clones", "new"]);
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    let (place, seen) = (target.clone(), Rc::new(RefCell::new(0)));
    let count = seen.clone();
    set_failpoint(Some(Box::new(move |step| {
        if step == AT {
            assert!(!place.exists());
            *count.borrow_mut() += 1;
        }
        None
    })));
    git().clone_repository(&address(&scene.server), &target, &Cancel::new(), None).unwrap();
    set_failpoint(None);
    assert_eq!(*seen.borrow(), 1);
    is_whole(&target, &scene.tip, "clone");
}

#[test]
fn a_pack_that_cannot_be_kept_is_refused() {
    let scene = Scene::new("kept_refused");
    let before = (packs(&scene.ours, ""), run(&scene.ours, &["for-each-ref"]));
    set_failpoint(Some(Box::new(|step| (step == "pack:kept").then_some(false))));
    let error = scene.fetch().unwrap_err();
    set_failpoint(None);
    let said = format!("{error:#}");
    assert!(said.contains("cannot write ") && said.contains(".keep: injected failure"), "{said}");
    assert_eq!((packs(&scene.ours, ""), run(&scene.ours, &["for-each-ref"])), before);
    scene.fetch().unwrap();
    is_whole(&scene.ours, &scene.tip, "the next fetch");
}

/// Another program cleans up when the pack has its name and its index has not.
#[cfg(target_os = "linux")]
mod between_the_names {
    use super::*;
    use std::cell::Cell;
    use std::ffi::{CStr, c_char, c_int, c_void};
    use std::os::unix::ffi::OsStrExt;

    /// False: the index doesn't get its name.
    type Act = Box<dyn FnOnce(&Path) -> bool>;

    thread_local! {
        /// Runs once, before the next index gets its name.
        static BEFORE_THE_INDEX: RefCell<Option<Act>> = const { RefCell::new(None) };
        static REFUSED: Cell<bool> = const { Cell::new(false) };
    }

    unsafe extern "C" {
        fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    }

    type Name = unsafe extern "C" fn(*const c_char, *const c_char) -> c_int;

    fn system(name: &CStr) -> Name {
        const NEXT: *mut c_void = -1isize as *mut c_void;
        // SAFETY: both functions this is asked for take two names and return an int.
        unsafe { std::mem::transmute::<*mut c_void, Name>(dlsym(NEXT, name.as_ptr())) }
    }

    /// The system's, which libgit2 gives a finished file its name with. Where it fails, `rename` is tried.
    #[unsafe(no_mangle)]
    unsafe extern "C" fn link(from: *const c_char, to: *const c_char) -> c_int {
        // SAFETY: a name that ends with a zero, as the caller gives it to the system.
        let path = Path::new(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(to) }.to_bytes()));
        if path.extension().is_some_and(|ending| ending == "idx")
            && let Some(act) = BEFORE_THE_INDEX.with(|act| act.borrow_mut().take())
            && !act(path)
        {
            REFUSED.set(true);
            return -1;
        }
        // SAFETY: the names are passed on as they came.
        unsafe { system(c"link")(from, to) }
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn rename(from: *const c_char, to: *const c_char) -> c_int {
        if REFUSED.replace(false) {
            return -1;
        }
        // SAFETY: as above.
        unsafe { system(c"rename")(from, to) }
    }

    /// Fetches, with `command` between the two names.
    fn fetch(scene: &Scene, command: &'static [&'static str]) -> anyhow::Result<()> {
        let (ours, tip) = (scene.ours.clone(), scene.tip.clone());
        let ran = Rc::new(RefCell::new(false));
        let noted = ran.clone();
        BEFORE_THE_INDEX.set(Some(Box::new(move |index| {
            let there = || ["keep", "pack", "idx"].map(|ending| index.with_extension(ending).exists());
            assert_eq!(there(), [true, true, false], "{command:?}");
            run(&ours, command);
            assert_eq!(there(), [true, true, false], "{command:?}");
            assert!(!has(&ours, &tip));
            *noted.borrow_mut() = true;
            true
        })));
        let ended = scene.fetch();
        assert!(*ran.borrow(), "{command:?}");
        ended
    }

    #[test]
    fn nothing_of_the_pack_goes() {
        let commands: [&'static [&'static str]; 3] =
            [&["repack", "-a", "-d", "-q"], &["gc", "-q"], &["maintenance", "run", "--task=gc", "--quiet"]];
        for (number, command) in commands.into_iter().enumerate() {
            let scene = Scene::new(&format!("kept_names_{number}"));
            fetch(&scene, command).unwrap();
            is_whole(&scene.ours, &scene.tip, &format!("{command:?}"));
        }
    }

    /// `--prune=now` also takes the files that are being written, those of Git as well. The fetch is refused then.
    #[test]
    fn a_pack_whose_index_cannot_get_its_name_goes_again() {
        let scene = Scene::new("kept_no_index");
        let before = (packs(&scene.ours, ""), run(&scene.ours, &["for-each-ref"]));
        let error = fetch(&scene, &["gc", "-q", "--prune=now"]).unwrap_err();
        assert!(format!("{error:#}").contains("failed to rename"), "{error:#}");
        let after = packs(&scene.ours, "");
        assert!(after.iter().all(|name| !name.ends_with(".keep") && !name.starts_with("tmp_")), "{after:?}");
        assert_eq!(
            (packs(&scene.ours, ".pack").len(), packs(&scene.ours, ".idx").len()),
            (1, 1),
            "{before:?} {after:?}"
        );
        assert!(!has(&scene.ours, &scene.tip));
        scene.fetch().unwrap();
        is_whole(&scene.ours, &scene.tip, "the next fetch");
    }

    /// Git has received the same pack meanwhile and made an index of the older kind for it, and ours can't take its place.
    #[test]
    fn a_pack_that_somebody_else_has_made_an_index_for_stays() {
        let scene = Scene::new("kept_other_index");
        let (ours, made) = (scene.ours.clone(), Rc::new(RefCell::new(None)));
        let other = made.clone();
        BEFORE_THE_INDEX.set(Some(Box::new(move |index| {
            run(&ours, &["index-pack", "--index-version=1", &text(&index.with_extension("pack"))]);
            *other.borrow_mut() = Some((index.to_path_buf(), std::fs::read(index).unwrap()));
            false
        })));
        let error = scene.fetch().unwrap_err();
        assert!(format!("{error:#}").contains("failed to rename"), "{error:#}");
        let (index, bytes) = made.borrow_mut().take().unwrap();
        assert!(index.with_extension("pack").exists());
        assert!(std::fs::read(&index).unwrap() == bytes, "the other index stays");
        is_whole(&scene.ours, &scene.tip, "after the fetch that failed");
        scene.fetch().unwrap();
        assert_eq!(run(&scene.ours, &["rev-parse", "origin/main"]).trim(), scene.tip);
        is_whole(&scene.ours, &scene.tip, "the next fetch");
    }
}

#[test]
fn a_cancel_ends_it_at_once() {
    let scene = Scene::new("kept_cancel");
    let cancel = Cancel::new();
    let inner = cancel.clone();
    set_failpoint(Some(Box::new(move |step| {
        if step == "pack:kept" {
            inner.cancel();
        }
        None
    })));
    let git = git();
    let ended = git.fetch(&git.open(&scene.ours).unwrap(), &cancel, None);
    set_failpoint(None);
    assert!(sgd_core::is_cancelled(&ended.unwrap_err()));
    assert_eq!(packs(&scene.ours, ".keep"), [""; 0]);
    assert!(!run(&scene.ours, &["for-each-ref"]).contains(&scene.tip));
}

#[test]
fn the_fetch_after_a_kill_cleans_up_and_leaves_the_files_of_others() {
    for at in ["pack:kept", AT, "between the names"] {
        let scene = Scene::new("kept_kill");
        // somebody keeps the pack of the clone
        let theirs = packs(&scene.ours, ".pack")[0].replace(".pack", ".keep");
        let folder = scene.ours.join(".git/objects/pack");
        std::fs::write(folder.join(&theirs), "for the archive\n").unwrap();
        let ended = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "one_killed_fetch", "--ignored", "--nocapture"])
            .env("SGD_KILLED_AT", if at == "between the names" { AT } else { at })
            .env("SGD_OURS", &scene.ours)
            .output()
            .unwrap();
        assert_eq!(ended.status.code(), Some(ENDED), "{at}: {}", String::from_utf8_lossy(&ended.stdout));
        let left: Vec<String> = packs(&scene.ours, ".keep").into_iter().filter(|name| *name != theirs).collect();
        assert_eq!(left.len(), 1, "{at}");
        if at == "between the names" {
            // (the pack has its name first)
            let index = folder.join(left[0].replace(".keep", ".idx"));
            let mut rights = std::fs::metadata(&index).unwrap().permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            rights.set_readonly(false);
            std::fs::set_permissions(&index, rights).unwrap();
            std::fs::remove_file(index).unwrap();
        }
        if at == "pack:kept" {
            // Git's clean-up knows the names of the files that are not complete
            let temporary =
                || packs(&scene.ours, "").into_iter().filter(|name| !name.starts_with("pack-")).collect::<Vec<_>>();
            let names = temporary();
            assert!(names.len() == 2 && names.iter().all(|name| name.starts_with("tmp_pack_")), "{names:?}");
            run(&scene.ours, &["prune", "--expire=1.hour.ago"]);
            assert_eq!(temporary(), names);
            run(&scene.ours, &["prune", "--expire=now"]);
            assert_eq!(temporary(), [""; 0]);
        }
        assert_eq!(has(&scene.ours, &scene.tip), at == AT, "{at}");
        set_volume_allows_recovery(Some(true));
        // and what it left is not taken from it while it is needed
        let (kept, _) = repacked_in_between(&scene.ours, REPACKS[0], || scene.fetch().unwrap());
        set_volume_allows_recovery(None);
        assert_eq!(kept.len(), 2, "{at}: {kept:?}");
        assert_eq!(packs(&scene.ours, ".keep"), std::slice::from_ref(&theirs), "{at}");
        assert_eq!(std::fs::read_to_string(folder.join(&theirs)).unwrap(), "for the archive\n");
        std::fs::remove_file(folder.join(&theirs)).unwrap();
        is_whole(&scene.ours, &scene.tip, at);
    }
}

/// The fetch that ends in the middle, for the test above.
#[test]
#[ignore = "a part of the test above, which starts it"]
fn one_killed_fetch() {
    let given = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} is set by the test above"));
    let at = given("SGD_KILLED_AT");
    common::begin_with(SETTINGS);
    let git = git();
    set_failpoint(Some(Box::new(move |step| {
        if step == at {
            std::process::exit(ENDED);
        }
        None
    })));
    git.fetch(&git.open(Path::new(&given("SGD_OURS"))).unwrap(), &Cancel::new(), None).unwrap();
}

/// (Submodules with such names are refused.)
#[test]
fn with_sha256_names() {
    common::again_with_sha256_names(&["submodule"]);
}
