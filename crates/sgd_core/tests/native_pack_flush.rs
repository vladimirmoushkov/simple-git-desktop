//! A pack that was downloaded is flushed, with its index and their folder, before a reference names a commit in it: on
//! every route, and as the first write of its process. Each route runs in a process of its own, because a local write
//! switches on more. What a crash leaves cannot be tested here; the order is.

mod common;

use common::{Sandbox, run, run_with};
use sgd_core::Cancel;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;

unsafe extern "C" {
    /// libgit2's count of its flushes (`util/posix.h`).
    #[allow(non_upper_case_globals)]
    static mut p_fsync__cnt: usize;
}

fn flushes() -> usize {
    // SAFETY: a counter; this process has one thread that writes.
    unsafe { std::ptr::read_volatile(&raw const p_fsync__cnt) }
}

const ROUTES: [&str; 8] = [
    "fetch",
    "fetch in a linked worktree",
    "pull",
    "clone",
    "submodule clone",
    "submodule update",
    "submodule add",
    "a second fetch",
];

fn text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Every reference file below `folder` that names `id`, and the packs with their indexes.
fn look(folder: &Path, id: &str, named: &mut Vec<PathBuf>, packs: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).unwrap().flatten() {
        let path = entry.path();
        if entry.file_type().unwrap().is_dir() {
            look(&path, id, named, packs);
            continue;
        }
        let place = text(&path);
        if place.contains("/objects/pack/pack-") {
            packs.push(path);
        } else if (place.contains("/refs/") && !place.contains("/logs/") || place.ends_with("/packed-refs"))
            && std::fs::read_to_string(&path).is_ok_and(|held| held.contains(id))
        {
            named.push(path);
        }
    }
}

#[test]
fn a_pack_is_flushed_before_a_reference_names_what_is_in_it() {
    let sandbox = Sandbox::new("pack_flush");
    let global = sandbox.path(&["global.gitconfig"]);
    std::fs::write(&global, "[protocol \"file\"]\n\tallow = always\n[user]\n\tname = A\n\temail = a@example.invalid\n")
        .unwrap();
    let git = |folder: &Path, args: &[&str]| run_with(&[("GIT_CONFIG_GLOBAL", text(&global).as_str())], folder, args);
    for (number, route) in ROUTES.iter().enumerate() {
        let top = sandbox.path(&[&format!("route{number}")]);
        let (origin, area) = (top.join("origin"), top.join("area"));
        std::fs::create_dir_all(&area).unwrap();
        git(&top, &["init", "-q", "-b", "main", "origin"]);
        std::fs::write(origin.join("a.txt"), "one\n").unwrap();
        git(&origin, &["add", "-A"]);
        git(&origin, &["commit", "-qm", "one"]);
        let address = format!("file://{}{}", if cfg!(windows) { "/" } else { "" }, text(&origin));
        let ours = area.join("ours");
        if route.starts_with("submodule") {
            git(&area, &["init", "-q", "-b", "main", "ours"]);
            if *route != "submodule add" {
                git(&ours, &["submodule", "add", "-q", &address, "lib"]);
                git(&ours, &["commit", "-qm", "with lib"]);
            }
            if *route == "submodule clone" {
                git(&ours, &["submodule", "deinit", "-f", "lib"]);
                std::fs::remove_dir_all(ours.join(".git/modules")).unwrap();
            }
        } else if *route != "clone" {
            git(&area, &["clone", "-q", &address, "ours"]);
        }
        if *route == "fetch in a linked worktree" {
            git(&ours, &["worktree", "add", "-q", "../linked"]);
        }
        std::fs::write(origin.join("b.txt"), "two\n").unwrap();
        git(&origin, &["add", "-A"]);
        git(&origin, &["commit", "-qm", "two"]);
        let tip = run(&origin, &["rev-parse", "HEAD"]).trim().to_string();
        if *route == "submodule update" {
            git(&ours, &["update-index", "--cacheinfo", &format!("160000,{tip},lib")]);
        }
        let done = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "one_route", "--ignored", "--nocapture"])
            .env("SGD_ROUTE", route)
            .env("SGD_AREA", &area)
            .env("SGD_ADDRESS", &address)
            .env("SGD_TIP", &tip)
            .env("SGD_GLOBAL", &global)
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&done.stdout).into_owned() + &String::from_utf8_lossy(&done.stderr);
        assert!(done.status.success() && said.contains("looked before the references"), "{route}: {said}");
    }
}

/// One route, for the test above.
#[test]
#[ignore = "a part of the test above, which starts it"]
fn one_route() {
    let given = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} is set by the test above"));
    let (route, area, tip) = (given("SGD_ROUTE"), PathBuf::from(given("SGD_AREA")), given("SGD_TIP"));
    let git = common::native(vec![("GIT_CONFIG_GLOBAL".to_string(), given("SGD_GLOBAL"))]);
    let ours = area.join("ours");
    let (cancel, lib) = (Cancel::new(), ["lib".to_string()]);
    let packs = || {
        let (mut named, mut packs) = (Vec::new(), Vec::new());
        look(&area, &tip, &mut named, &mut packs);
        (named, packs)
    };
    let had = packs().1.len();
    let before = flushes();
    let seen = Rc::new(RefCell::new(None));
    let (hook_area, hook_tip, hook_seen) = (area.clone(), tip.clone(), seen.clone());
    sgd_core::native_write::set_failpoint(Some(Box::new(move |step| {
        if step == "fetch:references" && hook_seen.borrow().is_none() {
            let (mut named, mut packs) = (Vec::new(), Vec::new());
            look(&hook_area, &hook_tip, &mut named, &mut packs);
            *hook_seen.borrow_mut() = Some((flushes() - before, named, packs.len()));
        }
        None
    })));
    match route.as_str() {
        "fetch" => git.fetch(&git.open(&ours).unwrap(), &cancel, None).unwrap(),
        "fetch in a linked worktree" => git.fetch(&git.open(&area.join("linked")).unwrap(), &cancel, None).unwrap(),
        "a second fetch" => {
            // (the first brings everything; the second downloads nothing and has nothing to flush)
            let at = git.open(&ours).unwrap();
            git.fetch(&at, &cancel, None).unwrap();
            let after_first = flushes();
            git.fetch(&at, &cancel, None).unwrap();
            assert_eq!(flushes(), after_first, "a fetch that brings nothing flushes");
        }
        "pull" => git.pull(&git.open(&ours).unwrap(), None).unwrap(),
        "clone" => drop(git.clone_repository(&given("SGD_ADDRESS"), &ours, &cancel, None).unwrap()),
        "submodule clone" => {
            git.initialize_submodules(&git.open(&ours).unwrap(), &lib, None, &cancel).unwrap();
        }
        "submodule update" => {
            git.check_out_recorded_submodules(&git.open(&ours).unwrap(), &lib, None, &cancel).unwrap();
        }
        "submodule add" => {
            let at = git.open(&ours).unwrap();
            git.add_submodule(&at, &given("SGD_ADDRESS"), "lib", None, None, &cancel).unwrap();
        }
        other => panic!("{other}"),
    }
    sgd_core::native_write::set_failpoint(None);
    let (flushed, named, there) = seen.borrow_mut().take().expect("the step before the references was not reached");
    println!("{route}: looked before the references, {flushed} flushes");
    assert!(there > had, "{route}: no pack was there yet");
    assert_eq!(named, Vec::<PathBuf>::new(), "{route}: a reference named the commit before the step");
    // the pack and its index, and their folder after each (Windows has no flush of a folder)
    assert_eq!(flushed, if cfg!(windows) { 2 } else { 4 }, "{route}");
    assert!(!packs().0.is_empty(), "{route}: no reference names the commit in the end");
}
