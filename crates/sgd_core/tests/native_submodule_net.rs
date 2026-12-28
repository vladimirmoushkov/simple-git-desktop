//! A submodule that is not in the working folder yet, cloned over HTTP by the engine (T7b): the sign-in question, a saved
//! sign-in, Cancel, the time limits, a folder that is not empty, and what a failed call leaves. Same rules as `native_g2.rs`:
//! gated by `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`, no process started by the engine, a fake credential store.
#![cfg(any(windows, target_os = "linux", target_os = "macos"))]

#[path = "native_transport/harness.rs"]
mod harness;

use harness::{PASSWORD, Scratch, USER, count_launches, init, run_git, serial};
use sgd_core::{Cancel, CredentialStore, Git, StoredCredential, needs_sign_in, timed_out};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

macro_rules! gated {
    () => {
        if !harness::enabled() {
            println!("SKIPPED: set {} = 1 to run the transport tests", harness::GATE);
            return;
        }
        let _serial = serial();
    };
}

#[derive(Debug, Default)]
struct Store {
    entries: Mutex<Vec<(String, StoredCredential)>>,
}

impl Store {
    fn with(service: &str) -> Arc<Store> {
        let store = Store::default();
        store
            .entries
            .lock()
            .unwrap()
            .push((service.to_string(), StoredCredential { username: USER.to_string(), secret: PASSWORD.to_string() }));
        Arc::new(store)
    }
}

impl CredentialStore for Store {
    fn find(&self, service: &str) -> Result<Option<StoredCredential>, String> {
        Ok(self.entries.lock().unwrap().iter().find(|(known, _)| known == service).map(|(_, c)| c.clone()))
    }

    fn names(&self, prefix: &str) -> Result<Vec<(String, String)>, String> {
        let entries = self.entries.lock().unwrap();
        let fitting = entries.iter().filter(|(known, _)| known.starts_with(prefix));
        Ok(fitting.map(|(known, c)| (known.clone(), c.username.clone())).collect())
    }

    fn read(&self, service: &str, username: &str) -> Result<Option<StoredCredential>, String> {
        let entries = self.entries.lock().unwrap();
        Ok(entries.iter().find(|(known, c)| known == service && c.username == username).map(|(_, c)| c.clone()))
    }
}

fn engine() -> Git {
    init();
    harness::git(harness::engine_variables())
}

fn no_launch<T>(body: impl FnOnce() -> T) -> T {
    let attempts = Git::cli_attempts_total();
    let (value, launched) = count_launches(body);
    assert_eq!(launched, 0, "the engine started a process");
    assert_eq!(Git::cli_attempts_total(), attempts, "the engine tried the command line");
    value
}

/// A superproject whose submodule `libs/lib` lives at `address`, at the commit `recorded`.
fn superproject(scratch: &Scratch, address: &str, recorded: &str) -> PathBuf {
    let work = scratch.work("super");
    std::fs::write(
        work.join(".gitmodules"),
        format!("[submodule \"libs/lib\"]\n\tpath = libs/lib\n\turl = {address}\n"),
    )
    .unwrap();
    run_git(&work, &["update-index", "--add", "--cacheinfo", &format!("160000,{recorded},libs/lib")]);
    run_git(&work, &["add", ".gitmodules"]);
    run_git(&work, &["commit", "--quiet", "-m", "add a submodule"]);
    work
}

/// A server that wants a sign-in and holds a repository `lib` with one commit; returns it, the address and the commit.
fn served(scratch: &Scratch, name: &str) -> (harness::Server, String, String) {
    let server = harness::backend(name, &["--user", USER, "--password", PASSWORD]);
    let bare = server.bare("lib");
    let seed = scratch.work("seed");
    harness::commit(&seed, "lib.txt", "lib\n", "lib");
    run_git(&seed, &["push", "--quiet", bare.to_str().unwrap(), "main:main"]);
    let commit = run_git(&seed, &["rev-parse", "main"]);
    let address = format!("http://127.0.0.1:{}/lib.git", server.port);
    (server, address, commit)
}

fn nothing_left(work: &Path) {
    assert!(!work.join(".git").join("modules").exists(), "a repository was left in .git/modules");
    let folder = work.join("libs").join("lib");
    assert!(
        std::fs::read_dir(&folder).map(|mut entries| entries.next().is_none()).unwrap_or(true),
        "files were left in {}",
        folder.display()
    );
    let leftovers: Vec<_> = std::fs::read_dir(work.join(".git"))
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(".sgd-"))
        .collect();
    assert!(leftovers.is_empty(), "a staging folder was left");
}

#[test]
fn a_submodule_behind_a_sign_in_asks_and_leaves_nothing_when_it_is_not_given() {
    gated!();
    let scratch = Scratch::new("smn_ask");
    let (_server, address, commit) = served(&scratch, "smn-ask");
    let work = superproject(&scratch, &address, &commit);
    let git = engine();
    git.set_credential_store(Arc::new(Store::default()));
    let location = git.open(&work).unwrap();
    let error = no_launch(|| git.initialize_submodules(&location, &["libs/lib".to_string()], None, &Cancel::new()))
        .unwrap_err();
    assert!(needs_sign_in(&error).is_some(), "not a sign-in question: {error:#}");
    nothing_left(&work);
}

#[test]
fn a_saved_sign_in_clones_the_submodule_detached_at_the_recorded_commit() {
    gated!();
    let scratch = Scratch::new("smn_saved");
    let (server, address, commit) = served(&scratch, "smn-saved");
    let work = superproject(&scratch, &address, &commit);
    let git = engine();
    git.set_credential_store(Store::with(&format!("http://127.0.0.1:{}", server.port)));
    let location = git.open(&work).unwrap();
    no_launch(|| git.initialize_submodules(&location, &["libs/lib".to_string()], None, &Cancel::new())).unwrap();
    let folder = work.join("libs").join("lib");
    assert_eq!(std::fs::read_to_string(folder.join(".git")).unwrap(), "gitdir: ../../.git/modules/libs/lib\n");
    assert_eq!(run_git(&folder, &["rev-parse", "HEAD"]), commit);
    assert!(!harness::try_git(&folder, &["symbolic-ref", "-q", "HEAD"]).0, "HEAD is not detached");
    assert_eq!(std::fs::read_to_string(folder.join("lib.txt")).unwrap().replace("\r\n", "\n"), "lib\n");
    let config = run_git(&folder, &["config", "--list", "--local"]);
    assert!(config.contains("core.worktree=../../../../libs/lib"), "{config}");
    assert!(!config.contains(PASSWORD), "the password is in the configuration: {config}");
    assert_eq!(run_git(&work, &["config", "--local", "submodule.libs/lib.url"]), address);
    assert_eq!(run_git(&work, &["submodule", "status"]).split_whitespace().next().unwrap(), commit);
}

#[test]
fn cancel_stops_the_clone_of_a_submodule_and_takes_back_what_it_made() {
    gated!();
    let scratch = Scratch::new("smn_cancel");
    let (server, address, commit) = served(&scratch, "smn-cancel");
    let work = superproject(&scratch, &address, &commit);
    let git = engine();
    git.set_credential_store(Store::with(&format!("http://127.0.0.1:{}", server.port)));
    let location = git.open(&work).unwrap();
    let cancel = Cancel::new();
    let trigger = cancel.clone();
    // Cancel as soon as the engine reports that it connects
    let progress = move |_: sgd_core::Progress| trigger.cancel();
    let error = no_launch(|| git.initialize_submodules(&location, &["libs/lib".to_string()], Some(&progress), &cancel))
        .unwrap_err();
    assert!(sgd_core::is_cancelled(&error), "not cancelled: {error:#}");
    nothing_left(&work);
}

#[test]
fn a_server_that_never_answers_ends_the_clone_of_a_submodule_with_a_timeout() {
    gated!();
    let scratch = Scratch::new("smn_silent");
    let server = harness::fixture("smn-silent", &["--mode", "silent"]);
    let address = format!("http://127.0.0.1:{}/lib.git", server.port);
    let work = superproject(&scratch, &address, &"1".repeat(40));
    let git = engine();
    git.set_credential_store(Arc::new(Store::default()));
    git.set_network_timeouts(std::time::Duration::from_secs(3), std::time::Duration::from_secs(3));
    let location = git.open(&work).unwrap();
    let started = std::time::Instant::now();
    let error = no_launch(|| git.initialize_submodules(&location, &["libs/lib".to_string()], None, &Cancel::new()))
        .unwrap_err();
    assert!(timed_out(&error).is_some(), "not a timeout: {error:#}");
    assert!(started.elapsed() < std::time::Duration::from_secs(30));
    nothing_left(&work);
}

#[test]
fn a_folder_that_is_not_empty_is_refused_and_keeps_its_files() {
    gated!();
    let scratch = Scratch::new("smn_full");
    let (server, address, commit) = served(&scratch, "smn-full");
    let work = superproject(&scratch, &address, &commit);
    let folder = work.join("libs").join("lib");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("mine.txt"), "mine\n").unwrap();
    let git = engine();
    git.set_credential_store(Store::with(&format!("http://127.0.0.1:{}", server.port)));
    let location = git.open(&work).unwrap();
    let error = no_launch(|| git.initialize_submodules(&location, &["libs/lib".to_string()], None, &Cancel::new()))
        .unwrap_err();
    let text = format!("{error:#}");
    assert!(text.contains("not empty") || text.contains("already exists"), "{text}");
    assert_eq!(std::fs::read_to_string(folder.join("mine.txt")).unwrap(), "mine\n");
    assert!(!folder.join(".git").exists());
    assert!(!work.join(".git").join("modules").exists());
}
