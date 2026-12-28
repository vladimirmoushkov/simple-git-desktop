//! Windows: another program holds a file of a repository that is being made (a virus scanner looks at each new one). A
//! clone, the clone of a submodule and a new repository wait for it, a second in all. When it stays held they end with its
//! name, and what they had made is gone. Elsewhere a file cannot be held: there a lock beside it stops the writes, so that
//! the same rows show what is taken back.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::Cancel;
use sgd_core::native_write::set_failpoint;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use support::*;

/// Longer than libgit2 waits by itself, and shorter than such an operation does.
const LONGER: Duration = Duration::from_millis(300);

/// Until the operation has given up, and is taking away what it made.
const GOOD: Duration = Duration::from_millis(2500);

/// What runs, the step before which the file is held, and the file in the folder of the new repository. (A template brings a
/// `config`, so that there is one before libgit2 makes the repository.)
const PLACES: [(&str, &str, &str); 22] = [
    ("clone", "clone:repository", "config"),
    ("clone", "clone:remote", "config"),
    ("clone", "clone:branch", "HEAD"),
    ("clone", "clone:branch", "packed-refs"),
    ("clone", "clone:settings", "config"),
    ("clone", "clone:head", "HEAD"),
    ("clone", "clone:origin-head", "HEAD"),
    ("clone", "clone:logs", "config"),
    ("clone", "clone:move", "HEAD"),
    ("clone of SHA-256", "clone:format", "config"),
    ("clone of an empty one", "clone:settings", "config"),
    ("clone without a HEAD", "clone:settings", "config"),
    ("clone without a HEAD", "clone:branch", "HEAD"),
    ("clone without a HEAD", "clone:head", "HEAD"),
    ("submodule", "clone:remote", "config"),
    ("submodule", "submodule:move", "HEAD"),
    ("submodule", "submodule:branch", "HEAD"),
    ("submodule", "submodule:settings", "config"),
    ("submodule", "submodule:head", "HEAD"),
    ("update", "submodule:detached", "HEAD"),
    ("new repository", "init:repository", "config"),
    ("new repository in a folder", "init:repository", "config"),
];

/// Folders as servers, a name for the first branch, and a template.
fn settings() {
    let template = environment().home.join("template");
    write(&template, "config", "[template]\n\tis = here\n");
    let template = template.display().to_string().replace('\\', "/");
    set_global(&format!(
        "[protocol \"file\"]\n\tallow = always\n[init]\n\tdefaultBranch = main\n\ttemplateDir = \"{template}\"\n"
    ));
}

/// The files called `name` below `top`, but for the references and what comes with them.
fn called(top: &Path, name: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut folders = vec![top.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap().flatten() {
            let (path, own) = (entry.path(), entry.file_name());
            if !entry.file_type().unwrap().is_dir() {
                found.extend((own == name).then_some(path));
            } else if !["logs", "refs", "objects", "hooks"].iter().any(|skipped| own == *skipped) {
                folders.push(path);
            }
        }
    }
    found
}

/// Everything below `top` with its contents.
fn all(top: &Path) -> Vec<(PathBuf, Option<Vec<u8>>)> {
    let mut found = Vec::new();
    let mut folders = vec![top.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap().flatten() {
            let path = entry.path();
            match entry.file_type().unwrap().is_dir() {
                true => folders.push(path.clone()),
                false => {
                    found.push((path.clone(), std::fs::read(&path).ok()));
                    continue;
                }
            }
            found.push((path, None));
        }
    }
    found.sort();
    found
}

/// Opens the file without sharing it, for `time`.
#[cfg(windows)]
fn hold(file: &Path, time: Duration) -> Option<JoinHandle<()>> {
    use std::os::windows::fs::OpenOptionsExt;
    // (a virus scanner can be there first)
    let open = |_| {
        let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(file).ok();
        held.or_else(|| {
            std::thread::sleep(Duration::from_millis(20));
            None
        })
    };
    let held = (0..50).find_map(open)?;
    Some(std::thread::spawn(move || {
        std::thread::sleep(time);
        drop(held);
    }))
}

/// Elsewhere a lock beside it stops the writes of the file for good.
#[cfg(not(windows))]
fn hold(file: &Path, time: Duration) -> Option<JoinHandle<()>> {
    if time == GOOD {
        std::fs::write(file.with_extension("lock"), "").ok()?;
    }
    Some(std::thread::spawn(|| ()))
}

fn server(top: &Path, format: &str, state: &str) -> PathBuf {
    let (work, bare) = (top.join("work"), top.join("server.git"));
    let format = format!("--object-format={format}");
    std::fs::create_dir_all(&work).unwrap();
    git_ok(&work, &["init", "-q", "--initial-branch=main", &format]);
    if state != "empty" {
        write(&work, "f", "one\n");
        git_ok(&work, &["add", "f"]);
        git_dated_ok(&work, T0, &["commit", "-q", "-m", "one"]);
        git_ok(&work, &["branch", "dev"]);
    }
    git_ok(top, &["clone", "-q", "--bare", "work", "server.git"]);
    if state == "no HEAD" {
        git_ok(&bare, &["symbolic-ref", "HEAD", "refs/heads/gone"]);
    }
    bare
}

#[test]
fn a_new_repository_waits_for_a_held_file_and_leaves_nothing_when_it_stays_held() {
    settings();
    let mut wrong = Vec::new();
    let mut held_rows = 0;
    for (operation, at_step, name) in PLACES {
        for time in [LONGER, GOOD] {
            let what = format!("{operation}, {at_step:?}, {name}, {time:?}");
            let sandbox = Sandbox::new("held_clone");
            let top = sandbox.path("top");
            std::fs::create_dir_all(&top).unwrap();
            let state = match operation {
                "clone of an empty one" => "empty",
                "clone without a HEAD" => "no HEAD",
                _ => "",
            };
            let server = server(&top, if operation == "clone of SHA-256" { "sha256" } else { "sha1" }, state);
            let place = sandbox.path("place");
            std::fs::create_dir_all(&place).unwrap();
            write(&place, "mine.txt", "mine\n");
            let address = server.to_str().unwrap().to_string();
            if ["submodule", "update"].contains(&operation) {
                git_ok(&place, &["init", "-q", "--initial-branch=main"]);
                git_ok(&place, &["add", "mine.txt"]);
                git_dated_ok(&place, T0, &["commit", "-q", "-m", "mine"]);
                if operation == "update" {
                    git_ok(&place, &["submodule", "--quiet", "add", &address, "lib"]);
                    git_dated_ok(&place, T0, &["commit", "-q", "-m", "lib"]);
                    std::fs::remove_dir_all(place.join(".git/modules/lib")).unwrap();
                    std::fs::remove_dir_all(place.join("lib")).unwrap();
                    std::fs::create_dir(place.join("lib")).unwrap();
                }
            }
            let known = called(&place, name);
            let before = all(&place);
            let git = native();
            let holder: Rc<RefCell<Option<JoinHandle<()>>>> = Rc::default();
            let find = {
                let place = place.clone();
                move || called(&place, name).into_iter().find(|file| !known.contains(file))
            };
            let slot = holder.clone();
            set_failpoint(Some(Box::new(move |step: &str| {
                if step == at_step && slot.borrow().is_none() {
                    *slot.borrow_mut() = find().and_then(|file| hold(&file, time));
                }
                None
            })));
            let begun = Instant::now();
            let answer = match operation {
                "submodule" => {
                    let at = location(&place);
                    git.add_submodule(&at, &address, "lib", Some("dev"), None, &Cancel::new()).map(drop)
                }
                "update" => {
                    let at = location(&place);
                    git.initialize_submodules(&at, &["lib".to_string()], None, &Cancel::new()).map(drop)
                }
                "new repository" => git.initialize(&place.join("new")).map(drop),
                "new repository in a folder" => git.initialize(&place).map(drop),
                _ => git.clone_repository(&address, &place.join("new"), &Cancel::new(), None).map(drop),
            };
            let took = begun.elapsed();
            set_failpoint(None);
            let was_held = holder.borrow_mut().take().is_some_and(|holder| holder.join().is_ok());
            let answer = answer.map_err(|error| format!("{error:#}"));
            evidence("held clone", format!("{what}: held {was_held}, after {took:?}: {answer:?}"));
            held_rows += usize::from(was_held);
            let is_right = match (time, cfg!(windows)) {
                (GOOD, true) => {
                    answer.as_ref().is_err_and(|said| said.contains(name) && said.contains("another program"))
                }
                (GOOD, false) => true,
                _ => answer.is_ok(),
            };
            if !is_right || !was_held || (answer.is_err() && all(&place) != before) {
                let after: Vec<PathBuf> = all(&place).into_iter().map(|(path, _)| path).collect();
                wrong.push(format!("{what}: held {was_held}, after {took:?}: {answer:?}, there is {after:?}"));
            }
            if answer.is_ok() && operation.starts_with("clone") {
                let settings = std::fs::read_to_string(place.join("new/.git/config")).unwrap();
                if !settings.contains("[remote \"origin\"]") || !settings.contains("[branch \"") {
                    wrong.push(format!("{what}: {settings}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}\n{}", wrong.len(), wrong.join("\n"));
    assert_eq!(held_rows, PLACES.len() * 2);
}
