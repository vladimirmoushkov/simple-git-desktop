//! Sign-in help while cloning with the built-in engine (`Git::native`): the question after a 404 or a 403 that followed a
//! sign-in, the account that was typed where another one is saved, and what is said about a credential helper. Servers on
//! 127.0.0.1 and a stand-in store only, the harness of `native_transport.rs`; no operation starts a process.
//!
//! Opt-in like that program: `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`.
#![cfg(any(windows, target_os = "linux", target_os = "macos"))]

#[path = "native_transport/harness.rs"]
mod harness;

use harness::{Scratch, Server, commit, count_launches, init, run_git, serial};
use sgd_core::{
    Cancel, CredentialStore, Git, LargeFiles, NeedsSignIn, Progress, SaveOutcome, SignInPlace, SignInReason,
    StoredCredential, needs_sign_in,
};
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

// (after the macro, which they use)
#[path = "native_clone_sign_in/at_the_objects.rs"]
mod at_the_objects;
#[path = "native_clone_sign_in/helpers_off.rs"]
mod helpers_off;

/// A store in memory: (name, sign-in).
#[derive(Debug, Default)]
struct Store {
    entries: Mutex<Vec<(String, StoredCredential)>>,
    /// As a desktop without a password store.
    away: bool,
    /// As a store that does not let a sign-in go.
    locked: std::sync::atomic::AtomicBool,
}

impl Store {
    fn with(entries: &[(&str, &str, &str)]) -> Arc<Store> {
        let store = Store::default();
        for (service, user, secret) in entries {
            store.entries.lock().unwrap().push((service.to_string(), sign_in(user, secret)));
        }
        Arc::new(store)
    }

    fn saved(&self) -> Vec<(String, String, String)> {
        let entries = self.entries.lock().unwrap();
        let mut saved: Vec<_> =
            entries.iter().map(|(name, c)| (name.clone(), c.username.clone(), c.secret.clone())).collect();
        saved.sort();
        saved
    }
}

fn sign_in(user: &str, secret: &str) -> StoredCredential {
    StoredCredential { username: user.to_string(), secret: secret.to_string() }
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

    fn writable(&self) -> bool {
        true
    }

    fn available(&self) -> bool {
        !self.away
    }

    fn erase(&self, service: &str, username: &str) -> Result<(), String> {
        if self.locked.load(std::sync::atomic::Ordering::SeqCst) {
            return Err("the store is locked".to_string());
        }
        self.entries.lock().unwrap().retain(|(known, c)| known != service || c.username != username);
        Ok(())
    }

    fn save(&self, service: &str, credential: &StoredCredential) -> Result<(), String> {
        let mut entries = self.entries.lock().unwrap();
        entries.retain(|(known, _)| known != service);
        entries.push((service.to_string(), credential.clone()));
        Ok(())
    }
}

fn engine(store: &Arc<Store>) -> Git {
    init();
    let git = harness::git(harness::engine_variables());
    git.set_credential_store(store.clone());
    git
}

fn no_launch<T>(body: impl FnOnce() -> T) -> T {
    let attempts = Git::cli_attempts_total();
    let (value, launched) = count_launches(body);
    assert_eq!(launched, 0, "the engine started a process");
    assert_eq!(Git::cli_attempts_total(), attempts, "the engine tried the command line");
    value
}

/// A server with a repository `a.git`; `options` as the server script takes them.
fn served(scratch: &Scratch, name: &str, options: &[&str]) -> Server {
    let server = harness::backend(name, options);
    let bare = server.bare("a");
    let seed = scratch.work(&format!("seed-{name}"));
    commit(&seed, "b.txt", "b\n", "two");
    run_git(&seed, &["push", "--quiet", bare.to_str().unwrap(), "main"]);
    server
}

/// ann and bob are let in; only `reader` may read, the others get `status`.
fn two_accounts(scratch: &Scratch, name: &str, reader: &str, status: &str) -> Server {
    let options = [
        "--user",
        "ann",
        "--password",
        "pw-ann",
        "--second-user",
        "bob",
        "--second-password",
        "pw-bob",
        "--only-user",
        reader,
        "--otherwise",
        status,
    ];
    served(scratch, name, &options)
}

fn service(server: &Server) -> String {
    format!("http://127.0.0.1:{}", server.port)
}

fn address(server: &Server) -> String {
    format!("{}/a.git", service(server))
}

fn named(server: &Server, user: &str) -> String {
    format!("http://{user}@127.0.0.1:{}", server.port)
}

/// Who sent a sign-in with each request the server got.
fn senders(server: &Server) -> Vec<String> {
    let log = std::fs::read_to_string(format!("{}.users", server.log.display())).unwrap_or_default();
    log.lines().filter_map(|line| line.rsplit(' ').next().map(str::to_string)).collect()
}

fn clone(git: &Git, address: &str, target: &Path) -> anyhow::Result<sgd_core::RepositoryLocation> {
    no_launch(|| git.clone_repository(address, target, &Cancel::new(), None))
}

fn question(git: &Git, address: &str, target: &Path) -> NeedsSignIn {
    let error = clone(git, address, target).expect_err("the clone asked nothing");
    assert!(!target.exists(), "a clone that asked left something: {error:#}");
    needs_sign_in(&error).unwrap_or_else(|| panic!("not a question: {error:#}")).clone()
}

fn config_of(target: &Path) -> String {
    std::fs::read_to_string(target.join(".git").join("config")).unwrap()
}

fn another_account_reads(status: &str, reason: SignInReason, said: &str) {
    let scratch = Scratch::new(&format!("csi_{status}"));
    let server = two_accounts(&scratch, &format!("csi-{status}"), "bob", status);
    let store = Store::with(&[(&service(&server), "ann", "pw-ann")]);
    let git = engine(&store);
    let target = scratch.path("clone");
    let need = question(&git, &address(&server), &target);
    assert_eq!((need.reason, need.username.as_deref(), need.username_locked), (reason, Some("ann"), false));
    assert_eq!(need.other_accounts, Vec::<String>::new(), "ann was just sent");
    assert!(matches!(&need.place, SignInPlace::Choice { fixed: false, .. }), "{:?}", need.place);
    assert!(need.saved_refused, "ann is a saved one");
    let failure = need.failure.as_deref().unwrap();
    assert_eq!(
        failure,
        format!("fatal: unable to access '{}': {said}", address(&server)).replace("{host}", &need.host)
    );
    assert!(git.rejected_sign_ins().is_empty(), "ann's sign-in is good for other repositories");
    let sent_before = senders(&server).len();

    git.choose_sign_in(&need, "bob", "pw-bob", false);
    clone(&git, &address(&server), &target).unwrap();
    assert_eq!(senders(&server)[sent_before..].iter().filter(|user| *user == "ann").count(), 0, "ann was sent again");
    assert_eq!(git.finish_chosen_sign_in(&need, "bob", true, true).unwrap(), SaveOutcome::Saved);
    assert_eq!(
        store.saved(),
        [
            (service(&server), "ann".to_string(), "pw-ann".to_string()),
            (named(&server, "bob"), "bob".to_string(), "pw-bob".to_string()),
        ]
    );
    let origin = run_git(&target, &["remote", "get-url", "origin"]);
    assert_eq!(origin, format!("{}/a.git", named(&server, "bob")));
    assert!(!config_of(&target).contains("pw-bob"));

    // the next fetch sends bob, though ann is saved for the server
    let location = git.open(&target).unwrap();
    let fresh = engine(&store);
    let sent_before = senders(&server).len();
    no_launch(|| fresh.fetch(&location, &Cancel::new(), None)).unwrap();
    let sent = &senders(&server)[sent_before..];
    assert!(!sent.is_empty() && sent.iter().all(|user| user == "bob"), "{sent:?}");
}

#[test]
fn a_404_after_a_sign_in_asks_for_another_account_and_keeps_both() {
    gated!();
    another_account_reads(
        "404",
        SignInReason::NotShown,
        "{host} says there is no repository at this address, or that ann may not see it (HTTP 404).",
    );
}

#[test]
fn a_403_after_a_sign_in_asks_for_another_account_and_keeps_both() {
    gated!();
    another_account_reads("403", SignInReason::NotAllowed, "{host} does not let ann use this repository (HTTP 403).");
}

/// An account that may not read it either: asked again with its name, and nothing is saved.
#[test]
fn a_second_404_asks_again_and_saves_nothing() {
    gated!();
    let scratch = Scratch::new("csi_twice");
    let server = two_accounts(&scratch, "csi-twice", "cid", "404");
    let store = Store::with(&[(&service(&server), "ann", "pw-ann")]);
    let git = engine(&store);
    let target = scratch.path("clone");
    let need = question(&git, &address(&server), &target);
    git.choose_sign_in(&need, "bob", "pw-bob", false);
    let again = question(&git, &address(&server), &target);
    assert_eq!((again.reason, again.username.as_deref()), (SignInReason::NotShown, Some("bob")));
    assert_eq!(again.other_accounts, ["ann"]);
    assert!(!again.saved_refused);
    assert_eq!(git.finish_chosen_sign_in(&need, "bob", true, false).unwrap(), SaveOutcome::NotFinished);
    assert_eq!(store.saved().len(), 1);
}

/// A wrong password for the other account is told as that, and the account that may not see it is not sent once more.
#[test]
fn a_wrong_password_after_a_404_is_said_and_the_first_account_is_not_sent_again() {
    gated!();
    let scratch = Scratch::new("csi_wrong");
    let server = two_accounts(&scratch, "csi-wrong", "bob", "404");
    let store = Store::with(&[(&service(&server), "ann", "pw-ann")]);
    let git = engine(&store);
    let target = scratch.path("clone");
    let need = question(&git, &address(&server), &target);
    let before = senders(&server).len();
    git.choose_sign_in(&need, "bob", "not-the-password", false);
    let again = question(&git, &address(&server), &target);
    assert_eq!((again.reason, again.username.as_deref()), (SignInReason::Rejected, Some("bob")));
    assert!(!again.saved_refused);
    assert_eq!(senders(&server).len(), before, "ann was sent again");
    git.finish_chosen_sign_in(&need, "bob", true, false).unwrap();
    git.choose_sign_in(&again, "bob", "pw-bob", false);
    clone(&git, &address(&server), &target).unwrap();
    assert_eq!(git.finish_chosen_sign_in(&again, "bob", true, true).unwrap(), SaveOutcome::Saved);
    assert_eq!(store.saved().len(), 2);
}

/// The first answer opened nothing: it is not saved, and that is because the clone did not finish.
#[test]
fn an_answer_that_a_404_follows_is_not_said_to_be_refused() {
    gated!();
    let scratch = Scratch::new("csi_first");
    let server = two_accounts(&scratch, "csi-first", "bob", "404");
    let store = Arc::new(Store::default());
    let git = engine(&store);
    let target = scratch.path("clone");
    let need = question(&git, &address(&server), &target);
    assert_eq!(need.reason, SignInReason::NothingStored);
    git.choose_sign_in(&need, "ann", "pw-ann", false);
    assert_eq!(question(&git, &address(&server), &target).reason, SignInReason::NotShown);
    assert_eq!(git.finish_chosen_sign_in(&need, "ann", true, false).unwrap(), SaveOutcome::NotFinished);
    assert_eq!(store.saved().len(), 0);
}

/// Some servers take a token as the user name, with a fixed word as the password: such a name is no name for an address.
#[test]
fn a_token_given_as_the_user_name_is_not_written_into_the_repository() {
    gated!();
    let scratch = Scratch::new("csi_token");
    let token = "not-a-real-token";
    let server = served(&scratch, "csi-token", &["--user", token, "--password", "x-oauth-basic"]);
    let store = Store::with(&[(&named(&server, "ann"), "ann", "pw-ann")]);
    let git = engine(&store);
    let target = scratch.path("clone");
    let need = question(&git, &address(&server), &target);
    git.choose_sign_in(&need, token, "x-oauth-basic", true);
    clone(&git, &address(&server), &target).unwrap();
    assert_eq!(git.finish_chosen_sign_in(&need, token, true, true).unwrap(), SaveOutcome::Saved);
    assert_eq!(holding(&target, token), Vec::<PathBuf>::new());
    let git = engine(&store);
    no_launch(|| git.fetch(&git.open(&target).unwrap(), &Cancel::new(), None)).unwrap();
}

/// Without a sign-in there is nothing to take the place of.
#[test]
fn a_404_without_a_sign_in_is_no_question() {
    gated!();
    let scratch = Scratch::new("csi_plain");
    let server = served(&scratch, "csi-plain", &["--plain-status", "404"]);
    let git = engine(&Store::with(&[(&service(&server), "ann", "pw-ann")]));
    let error = clone(&git, &address(&server), &scratch.path("clone")).unwrap_err();
    assert!(needs_sign_in(&error).is_none(), "{error:#}");
    assert_eq!(senders(&server), Vec::<String>::new());
}

/// One account only: the clone's settings are byte for byte those of a clone with a saved sign-in.
#[test]
fn a_typed_sign_in_with_no_other_account_leaves_the_settings_as_they_are() {
    gated!();
    let scratch = Scratch::new("csi_one");
    let server = two_accounts(&scratch, "csi-one", "ann", "404");
    let saved = engine(&Store::with(&[(&service(&server), "ann", "pw-ann")]));
    let usual = scratch.path("usual");
    clone(&saved, &address(&server), &usual).unwrap();

    let store = Arc::new(Store::default());
    let git = engine(&store);
    let typed = scratch.path("typed");
    let need = question(&git, &address(&server), &typed);
    assert_eq!(need.reason, SignInReason::NothingStored);
    git.choose_sign_in(&need, "ann", "pw-ann", false);
    clone(&git, &address(&server), &typed).unwrap();
    assert_eq!(git.finish_chosen_sign_in(&need, "ann", true, true).unwrap(), SaveOutcome::Saved);
    assert_eq!(config_of(&typed), config_of(&usual));
}

/// A clone that does not finish keeps nothing of what was typed for it.
#[test]
fn a_clone_that_fails_after_the_answer_keeps_nothing() {
    gated!();
    let scratch = Scratch::new("csi_fails");
    let server = two_accounts(&scratch, "csi-fails", "bob", "404");
    let store = Store::with(&[(&service(&server), "ann", "pw-ann")]);
    let git = engine(&store);
    let target = scratch.path("clone");
    let need = question(&git, &address(&server), &target);
    git.choose_sign_in(&need, "bob", "pw-bob", false);
    let cancel = Cancel::new();
    let stop = |_: Progress| cancel.cancel();
    let error =
        no_launch(|| git.clone_repository_with_progress(&address(&server), &target, Some(&stop), &cancel, None))
            .unwrap_err();
    assert!(sgd_core::is_cancelled(&error), "{error:#}");
    assert_eq!(git.finish_chosen_sign_in(&need, "bob", true, false).unwrap(), SaveOutcome::NotFinished);
    assert_eq!(store.saved().len(), 1);
    // bob is forgotten: ann is sent again, and the same question comes
    assert_eq!(question(&git, &address(&server), &target).username.as_deref(), Some("ann"));
}

/// A submodule is not the person's own clone: a 404 is told, not asked about.
#[test]
fn a_404_for_a_submodule_is_no_question() {
    gated!();
    let scratch = Scratch::new("csi_submodule");
    let server = two_accounts(&scratch, "csi-submodule", "bob", "404");
    let work = superproject(&scratch, &server, None);
    let git = engine(&Store::with(&[(&service(&server), "ann", "pw-ann")]));
    let location = git.open(&work).unwrap();
    let error = no_launch(|| git.initialize_submodules(&location, &["libs/lib".to_string()], None, &Cancel::new()))
        .unwrap_err();
    assert!(needs_sign_in(&error).is_none(), "{error:#}");
    assert!(format!("{error:#}").contains("(HTTP 404)"), "{error:#}");
}

/// A superproject whose submodule `libs/lib` is the repository `a.git` of `server`, with `origin` as its remote when one
/// is given.
fn superproject(scratch: &Scratch, server: &Server, origin: Option<&str>) -> PathBuf {
    let work = scratch.work("super");
    let modules = format!("[submodule \"libs/lib\"]\n\tpath = libs/lib\n\turl = {}\n", address(server));
    std::fs::write(work.join(".gitmodules"), modules).unwrap();
    let recorded = run_git(&server.root.join("a.git"), &["rev-parse", "main"]);
    run_git(&work, &["update-index", "--add", "--cacheinfo", &format!("160000,{recorded},libs/lib")]);
    run_git(&work, &["add", ".gitmodules"]);
    run_git(&work, &["commit", "--quiet", "-m", "add a submodule"]);
    if let Some(origin) = origin {
        run_git(&work, &["remote", "add", "origin", origin]);
    }
    work
}

/// A submodule on the server of the superproject's remote sends the account that remote names first.
#[test]
fn a_submodule_sends_the_account_of_its_superproject_first() {
    gated!();
    let scratch = Scratch::new("csi_preferred");
    let server = two_accounts(&scratch, "csi-preferred", "bob", "404");
    let origin = format!("{}/super.git", named(&server, "bob"));
    let work = superproject(&scratch, &server, Some(&origin));
    let git = engine(&Store::with(&[(&service(&server), "ann", "pw-ann"), (&named(&server, "bob"), "bob", "pw-bob")]));
    let location = git.open(&work).unwrap();
    no_launch(|| git.initialize_submodules(&location, &["libs/lib".to_string()], None, &Cancel::new())).unwrap();
    let sent = senders(&server);
    assert!(!sent.is_empty() && sent.iter().all(|user| user == "bob"), "{sent:?}");
}

/// The first question of a clone names a credential helper that is not run, by one plain word only.
#[test]
fn a_credential_helper_that_is_not_run_is_said_without_its_value() {
    gated!();
    let scratch = Scratch::new("csi_helper");
    let server = two_accounts(&scratch, "csi-helper", "ann", "404");
    let named_one = "Your Git settings name a credential helper (\"store\"). This app does not run credential helpers, \
                     so a sign-in saved there is not used.";
    let unnamed = "Your Git settings name a credential helper. This app does not run credential helpers, so a sign-in \
                   saved there is not used.";
    let settings = init().root.join("home").join(".gitconfig");
    let plain = std::fs::read_to_string(&settings).unwrap();
    for (values, said) in [
        (vec!["store"], Some(named_one)),
        (vec!["!f() { echo password=not-a-real-secret; }"], Some(unnamed)),
        (vec!["manager"], None),
        (vec![""], None),
        (vec!["store", ""], None),
        (vec!["manager", "store"], Some(named_one)),
        // Git Credential Manager by its path, as its own setup writes it on macOS and Linux, and older ones on Windows
        (vec!["/usr/local/share/gcm-core/git-credential-manager"], None),
        (vec!["C:/Program\\\\ Files/Git/mingw64/bin/git-credential-manager.exe"], None),
        (vec!["!'/opt/tools/git-credential-manager-core'"], None),
        (vec!["/opt/git-credential-manager/not-that-one"], Some(unnamed)),
        // the helper for Windows whose sign-ins are in the store that is read here
        (vec!["wincred"], None),
    ] {
        // the person's own settings, in the home folder of these tests (libgit2 keeps to the places it was set up with)
        let mut text = plain.clone() + "[credential]\n";
        for value in &values {
            text.push_str(&format!("\thelper = \"{value}\"\n"));
        }
        std::fs::write(&settings, text).unwrap();
        let git = harness::git(harness::engine_variables());
        git.set_credential_store(Arc::new(Store::default()));
        let need = question(&git, &address(&server), &scratch.path("clone"));
        assert_eq!(need.helper_not_used.as_deref(), said, "{values:?}");
        assert!(!format!("{need:?} {need}").contains("not-a-real-secret"), "{values:?}");
    }
    std::fs::write(&settings, &plain).unwrap();
}

/// An account whose name has an `@`: it is escaped in addresses and not in the store's names.
const BOB: &str = "bob@corp.example";
const BOB_IN_ADDRESS: &str = "bob%40corp.example";
/// `printf 'large file\n' | sha256sum`, and the same for the other one.
const LARGE: (&str, &str) = ("429f3467c4c4e8362adacbf3e0bf9d5e1210cb876293612ed0af8bafe0e67541", "large file\n");
const MORE: (&str, &str) = ("b731f35e8dbefa2f1d2f69f488886dfe13b8bbc92427bcc25e68c46aef60588b", "another large file\n");

fn pointer((oid, content): (&str, &str)) -> String {
    format!("version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize {}\n", content.len())
}

/// ann and `BOB` are let in, only `BOB` may read; `a.git` has one large file, which the server holds.
fn with_large_files(scratch: &Scratch, name: &str, settings: Option<&str>) -> Server {
    let options = [
        "--user",
        "ann",
        "--password",
        "pw-ann",
        "--second-user",
        BOB,
        "--second-password",
        "pw-bob",
        "--only-user",
        BOB,
        "--lfs",
    ];
    let server = served(scratch, name, &options);
    let seed = scratch.path(&format!("seed-{name}"));
    commit(&seed, ".gitattributes", "*.bin filter=lfs diff=lfs merge=lfs -text\n", "attributes");
    if let Some(settings) = settings {
        commit(&seed, ".lfsconfig", settings, "lfsconfig");
    }
    commit(&seed, "a.bin", &pointer(LARGE), "large");
    run_git(&seed, &["push", "--quiet", server.root.join("a.git").to_str().unwrap(), "main"]);
    std::fs::create_dir_all(server.root.join("lfs")).unwrap();
    std::fs::write(server.root.join("lfs").join(LARGE.0), LARGE.1).unwrap();
    server
}

/// Puts `a.bin` back to its pointer and forgets the content, so that it has to be asked for again.
fn without_content(target: &Path) {
    let _ = std::fs::remove_dir_all(target.join(".git").join("lfs"));
    std::fs::write(target.join("a.bin"), pointer(LARGE)).unwrap();
}

/// What the server saw since `before` requests, all of it from `BOB`.
fn only_bob_since(server: &Server, before: usize, what: &str) {
    let sent = &senders(server)[before..];
    assert!(!sent.is_empty() && sent.iter().all(|user| user == BOB), "{what}: {sent:?}");
}

fn download(git: &Git, target: &Path) {
    let location = git.open(target).unwrap();
    no_launch(|| git.download_large_files(&location, None, &Cancel::new())).unwrap();
    assert_eq!(std::fs::read_to_string(target.join("a.bin")).unwrap(), LARGE.1);
}

/// Every file below `folder` that holds `secret`.
fn holding(folder: &Path, secret: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(holding(&path, secret));
        } else if std::fs::read(&path).unwrap().windows(secret.len()).any(|part| part == secret.as_bytes()) {
            found.push(path);
        }
    }
    found
}

/// Clones `server`'s `a.git` where ann is saved and only `BOB` may read, with `BOB` entered for this repository alone.
fn kept_apart(scratch: &Scratch, server: &Server) -> (Arc<Store>, PathBuf) {
    let store = Store::with(&[(&service(server), "ann", "pw-ann")]);
    let git = engine(&store);
    let target = scratch.path("clone");
    let need = question(&git, &address(server), &target);
    assert!(matches!(&need.place, SignInPlace::Choice { fixed: false, offered: true, .. }), "{:?}", need.place);
    git.choose_sign_in(&need, BOB, "pw-bob", true);
    clone(&git, &address(server), &target).unwrap();
    assert_eq!(git.finish_chosen_sign_in(&need, BOB, true, true).unwrap(), SaveOutcome::Saved);
    (store, target)
}

fn key(server: &Server, user: &str, path: &str) -> String {
    format!("{}/{path}", named(server, user))
}

#[test]
fn a_sign_in_for_this_repository_only_is_kept_under_its_path_and_used_by_every_operation() {
    gated!();
    let scratch = Scratch::new("csi_apart");
    let server = with_large_files(&scratch, "csi-apart", None);
    let (store, target) = kept_apart(&scratch, &server);
    assert_eq!(
        store.saved(),
        [
            (service(&server), "ann".to_string(), "pw-ann".to_string()),
            (key(&server, BOB, "a.git"), BOB.to_string(), "pw-bob".to_string()),
        ]
    );
    let config = config_of(&target);
    assert!(config.contains(&format!("[credential \"{}\"]\n\tuseHttpPath = true", service(&server))), "{config}");
    let origin = run_git(&target, &["remote", "get-url", "origin"]);
    assert_eq!(origin, format!("{}/a.git", named(&server, BOB_IN_ADDRESS)));
    assert_eq!(holding(&target, "pw-bob"), Vec::<PathBuf>::new());

    // a later run of the app
    let git = engine(&store);
    let location = git.open(&target).unwrap();
    let before = senders(&server).len();
    no_launch(|| git.fetch(&location, &Cancel::new(), None)).unwrap();
    no_launch(|| git.check_remote(&location, "origin", &Cancel::new(), None)).unwrap();
    only_bob_since(&server, before, "fetch and check");
    let before = senders(&server).len();
    without_content(&target);
    download(&git, &target);
    only_bob_since(&server, before, "download");

    let folder = target.join(".git").join("lfs").join("objects").join(&MORE.0[..2]).join(&MORE.0[2..4]);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join(MORE.0), MORE.1).unwrap();
    commit(&target, "b.bin", &pointer(MORE), "more");
    let before = senders(&server).len();
    no_launch(|| git.push(&location, "main", None, None)).unwrap();
    assert_eq!(std::fs::read_to_string(server.root.join("lfs").join(MORE.0)).unwrap(), MORE.1);
    only_bob_since(&server, before, "push with its large file");

    // moved, and in a second checkout
    let moved = scratch.path("moved");
    std::fs::rename(&target, &moved).unwrap();
    let linked = scratch.path("linked");
    run_git(&moved, &["worktree", "add", "--quiet", "--detach", linked.to_str().unwrap()]);
    for folder in [&moved, &linked] {
        let git = engine(&store);
        let before = senders(&server).len();
        no_launch(|| git.fetch(&git.open(folder).unwrap(), &Cancel::new(), None)).unwrap();
        only_bob_since(&server, before, "moved or linked");
    }
}

/// An answer that is not saved reaches the large files too, though another account is saved for the server.
#[test]
fn an_answer_that_is_not_saved_is_sent_for_the_large_files_as_well() {
    gated!();
    let scratch = Scratch::new("csi_unsaved");
    let server = with_large_files(&scratch, "csi-unsaved", None);
    let store = Store::with(&[(&service(&server), "ann", "pw-ann")]);
    let git = engine(&store);
    let target = scratch.path("clone");
    let need = question(&git, &address(&server), &target);
    git.choose_sign_in(&need, BOB, "pw-bob", false);
    clone(&git, &address(&server), &target).unwrap();
    assert_eq!(git.finish_chosen_sign_in(&need, BOB, false, true).unwrap(), SaveOutcome::NotAsked);
    assert_eq!(store.saved().len(), 1);
    assert!(!config_of(&target).contains("useHttpPath"));
    without_content(&target);
    let before = senders(&server).len();
    download(&git, &target);
    only_bob_since(&server, before, "download");
}

/// Kept apart: the server's sign-in never takes the place of one that is missing or refused.
#[test]
fn a_repository_kept_apart_asks_when_its_own_sign_in_is_gone_or_wrong() {
    gated!();
    let scratch = Scratch::new("csi_gone");
    let server = with_large_files(&scratch, "csi-gone", None);
    let (store, target) = kept_apart(&scratch, &server);
    let own = key(&server, BOB, "a.git");

    store.entries.lock().unwrap().retain(|(name, _)| *name != own);
    let git = engine(&store);
    let location = git.open(&target).unwrap();
    let before = senders(&server).len();
    let error = no_launch(|| git.fetch(&location, &Cancel::new(), None)).unwrap_err();
    let need = needs_sign_in(&error).unwrap_or_else(|| panic!("not a question: {error:#}"));
    assert!(matches!(&need.place, SignInPlace::Repository { .. }), "{:?}", need.place);
    assert_eq!(need.reason, SignInReason::NothingStored);
    assert_eq!(senders(&server).len(), before, "another sign-in was sent");

    store.entries.lock().unwrap().push((own.clone(), sign_in(BOB, "old-secret")));
    let git = engine(&store);
    let location = git.open(&target).unwrap();
    let error = no_launch(|| git.fetch(&location, &Cancel::new(), None)).unwrap_err();
    let need = needs_sign_in(&error).unwrap_or_else(|| panic!("not a question: {error:#}")).clone();
    assert_eq!((need.reason, need.saved_refused), (SignInReason::Rejected, true));
    git.choose_sign_in(&need, BOB, "pw-bob", false);
    no_launch(|| git.fetch(&location, &Cancel::new(), None)).unwrap();
    assert_eq!(git.finish_chosen_sign_in(&need, BOB, true, true).unwrap(), SaveOutcome::Saved);
    let saved: Vec<_> = store.saved().into_iter().map(|(name, _, secret)| (name, secret)).collect();
    assert_eq!(saved, [(service(&server), "pw-ann".to_string()), (own, "pw-bob".to_string())]);
}

/// A submodule on the superproject's server uses the superproject's sign-in; one elsewhere is asked for, and gets none.
#[test]
fn a_submodule_shares_the_sign_in_of_a_repository_kept_apart_on_the_same_server_only() {
    gated!();
    let scratch = Scratch::new("csi_shared");
    let server = two_accounts(&scratch, "csi-submodule", "bob", "404");
    let other = two_accounts(&scratch, "csi-elsewhere", "bob", "404");
    for (on, asks) in [(&server, false), (&other, true)] {
        let _ = std::fs::remove_dir_all(scratch.path("super"));
        let origin = format!("{}/super.git", named(&server, "bob"));
        let work = superproject(&scratch, on, Some(&origin));
        run_git(&work, &["config", &format!("credential.{}.useHttpPath", service(&server)), "true"]);
        let store = Store::with(&[
            (&service(&server), "ann", "pw-ann"),
            (&format!("{}/super.git", named(&server, "bob")), "bob", "pw-bob"),
        ]);
        let git = engine(&store);
        let location = git.open(&work).unwrap();
        let before = senders(on).len();
        let done = no_launch(|| git.initialize_submodules(&location, &["libs/lib".to_string()], None, &Cancel::new()));
        let sent = &senders(on)[before..];
        if asks {
            let error = done.unwrap_err();
            assert!(needs_sign_in(&error).is_some(), "{error:#}");
            assert_eq!(sent, Vec::<String>::new(), "a sign-in went to another server");
            let log = std::fs::read_to_string(&on.log).unwrap();
            assert!(!log.lines().any(|line| line.ends_with(" auth")), "{log}");
            continue;
        }
        done.unwrap();
        assert!(!sent.is_empty() && sent.iter().all(|user| user == "bob"), "{sent:?}");
        // the submodule and a second checkout of it keep to it later
        let library = work.join("libs").join("lib");
        let linked = scratch.path("linked-library");
        run_git(&library, &["worktree", "add", "--quiet", "--detach", linked.to_str().unwrap()]);
        for folder in [&library, &linked] {
            let git = engine(&store);
            let before = senders(on).len();
            no_launch(|| git.fetch(&git.open(folder).unwrap(), &Cancel::new(), None)).unwrap();
            let sent = &senders(on)[before..];
            assert!(!sent.is_empty() && sent.iter().all(|user| user == "bob"), "{sent:?}");
        }
    }
}

/// A server that only `.lfsconfig` names gets nothing before the person has answered for it.
#[test]
fn a_server_that_only_the_repository_names_gets_nothing_of_the_repository() {
    gated!();
    let scratch = Scratch::new("csi_named");
    let other = served(&scratch, "csi-strangers", &["--user", "eve", "--password", "pw-eve", "--lfs"]);
    let settings = format!("[lfs]\n\turl = {}/x.git/info/lfs\n", service(&other));
    let server = with_large_files(&scratch, "csi-named", Some(&settings));
    let (store, target) = kept_apart(&scratch, &server);
    let git = engine(&store);
    without_content(&target);
    let location = git.open(&target).unwrap();
    let error = no_launch(|| git.download_large_files(&location, None, &Cancel::new())).unwrap_err();
    let need = needs_sign_in(&error).unwrap_or_else(|| panic!("not a question: {error:#}"));
    assert_eq!(need.large_files, Some(LargeFiles::AskedByTheRepository));
    assert_eq!(need.place, SignInPlace::Server);
    let log = std::fs::read_to_string(&other.log).unwrap();
    assert!(!log.is_empty() && !log.lines().any(|line| line.ends_with(" auth")), "{log}");
}

/// `credential.useHttpPath` in the person's own settings changes nothing.
#[test]
fn use_http_path_outside_the_repository_is_as_before() {
    gated!();
    let scratch = Scratch::new("csi_global");
    let server = two_accounts(&scratch, "csi-global", "ann", "404");
    let settings = init().root.join("home").join(".gitconfig");
    let plain = std::fs::read_to_string(&settings).unwrap();
    std::fs::write(&settings, plain.clone() + "[credential]\n\tuseHttpPath = true\n").unwrap();
    let git = engine(&Store::with(&[(&service(&server), "ann", "pw-ann")]));
    let target = scratch.path("clone");
    let cloned = clone(&git, &address(&server), &target);
    std::fs::write(&settings, &plain).unwrap();
    cloned.unwrap();
    assert!(!config_of(&target).contains("useHttpPath"));
}

/// An address that `insteadOf` rewrites has no place for a name: the box is the only way, unless the address it becomes
/// names the account.
#[test]
fn an_alias_of_the_address_is_kept_apart_by_the_repository_alone() {
    gated!();
    let scratch = Scratch::new("csi_alias");
    let server = two_accounts(&scratch, "csi-alias", "bob", "404");
    let settings = init().root.join("home").join(".gitconfig");
    let plain = std::fs::read_to_string(&settings).unwrap();
    for (at, (typed, becomes, fixed)) in [
        ("mine:", format!("{}/", service(&server)), true),
        ("http://mirror.example/", format!("{}/", service(&server)), true),
        ("bobs:", format!("{}/", named(&server, "bob")), false),
    ]
    .into_iter()
    .enumerate()
    {
        std::fs::write(&settings, plain.clone() + &format!("[url \"{becomes}\"]\n\tinsteadOf = {typed}\n")).unwrap();
        let store = Store::with(&[(&service(&server), "ann", "pw-ann")]);
        let git = engine(&store);
        let target = scratch.path(&format!("clone{at}"));
        let address = format!("{typed}a.git");
        let error = clone(&git, &address, &target).unwrap_err();
        let need = needs_sign_in(&error).cloned();
        let ended = need.as_ref().map(|need| {
            git.choose_sign_in(need, "bob", "pw-bob", fixed);
            let cloned = clone(&git, &address, &target);
            let finished = git.finish_chosen_sign_in(need, "bob", true, cloned.is_ok()).unwrap();
            let later = cloned.and_then(|_| {
                let git = engine(&store);
                let before = senders(&server).len();
                no_launch(|| git.fetch(&git.open(&target)?, &Cancel::new(), None))?;
                Ok(senders(&server)[before..].to_vec())
            });
            (finished, later)
        });
        std::fs::write(&settings, &plain).unwrap();
        let (need, (finished, later)) = (need.unwrap_or_else(|| panic!("{typed}: {error:#}")), ended.unwrap());
        assert!(
            matches!(&need.place, SignInPlace::Choice { fixed: is, .. } if *is == fixed),
            "{typed}: {:?}",
            need.place
        );
        assert_eq!(finished, SaveOutcome::Saved, "{typed}");
        let sent = later.unwrap();
        assert!(!sent.is_empty() && sent.iter().all(|user| user == "bob"), "{typed}: {sent:?}");
        assert!(config_of(&target).contains(&format!("url = {address}\n")), "{typed}");
    }
}

/// A redirect to another path of the same server leaves the key of the address that was typed.
#[test]
fn a_redirect_on_the_same_server_keeps_the_sign_in_of_the_address() {
    gated!();
    let scratch = Scratch::new("csi_redirect");
    let options = ["--user", "bob", "--password", "pw-bob", "--redirect-from", "/moved.git", "--redirect-to", "/a.git"];
    let server = served(&scratch, "csi-redirect", &options);
    let work = scratch.work("work");
    run_git(&work, &["remote", "add", "origin", &format!("{}/moved.git", named(&server, "bob"))]);
    run_git(&work, &["config", &format!("credential.{}.useHttpPath", service(&server)), "true"]);
    let git = engine(&Store::with(&[(&key(&server, "bob", "moved.git"), "bob", "pw-bob")]));
    let location = git.open(&work).unwrap();
    no_launch(|| git.check_remote(&location, "origin", &Cancel::new(), None)).unwrap();
}

/// Without a password store there is nothing to keep apart.
#[test]
fn without_a_password_store_the_choice_is_not_offered() {
    gated!();
    let scratch = Scratch::new("csi_away");
    let server = two_accounts(&scratch, "csi-away", "ann", "404");
    let git = engine(&Arc::new(Store { away: true, ..Store::default() }));
    let need = question(&git, &address(&server), &scratch.path("clone"));
    assert!(matches!(&need.place, SignInPlace::Choice { offered: false, .. }), "{:?}", need.place);
}

/// Repository settings: the marker of a server with a port is written and taken back, and the sign-in of the repository
/// alone goes with it, never the one of the server.
#[test]
fn a_repository_s_own_sign_in_is_set_and_taken_back_in_its_settings() {
    init();
    let _serial = serial();
    let scratch = Scratch::new("csi_settings");
    let (key, global) = ("https://ann@host.example:8443/team/app.git", "https://ann@host.example:8443");
    let store = Store::with(&[(key, "ann", "pw-own"), (global, "ann", "pw-all")]);
    let git = engine(&store);
    let work = scratch.work("work");
    run_git(&work, &["remote", "add", "origin", "https://ann@host.example:8443/team/app.git"]);
    let location = git.open(&work).unwrap();
    let read = || git.repository_sign_in(&location, "origin").unwrap();

    let before = read();
    assert!(!before.apart);
    assert_eq!(before.server, "https://host.example:8443");
    assert_eq!(before.key.as_deref(), Some("https://host.example:8443/team/app.git"));
    assert_eq!(before.account, "ann");

    git.set_repository_sign_in(&location, "origin", true).unwrap();
    assert!(read().apart, "{}", config_of(&work));

    store.locked.store(true, std::sync::atomic::Ordering::SeqCst);
    let refused = git.set_repository_sign_in(&location, "origin", false).unwrap_err();
    assert!(refused.to_string().contains("the store is locked"), "{refused:#}");
    assert!(read().apart, "nothing changes: {}", config_of(&work));
    assert_eq!(store.saved().len(), 2);

    store.locked.store(false, std::sync::atomic::Ordering::SeqCst);
    git.set_repository_sign_in(&location, "origin", false).unwrap();
    assert!(!read().apart, "{}", config_of(&work));
    assert!(!config_of(&work).contains("useHttpPath = true"), "{}", config_of(&work));
    assert_eq!(store.saved(), [(global.to_string(), "ann".to_string(), "pw-all".to_string())]);
}

/// A kept-apart repository whose remote got another address leaves no sign-in behind for the former one, unless another
/// remote still has that address.
#[test]
fn the_former_address_s_sign_in_goes_unless_another_remote_has_it() {
    init();
    let _serial = serial();
    let scratch = Scratch::new("csi_former");
    let key = "https://ann@host.example/team/app.git";
    let address = "https://ann@host.example/team/app.git";
    let store = Store::with(&[(key, "ann", "pw-own")]);
    let git = engine(&store);
    let work = scratch.work("work");
    run_git(&work, &["remote", "add", "origin", address]);
    run_git(&work, &["remote", "add", "mirror", address]);
    let location = git.open(&work).unwrap();
    git.set_repository_sign_in(&location, "origin", true).unwrap();
    let former = git.repository_sign_in(&location, "origin").unwrap();

    run_git(&work, &["remote", "set-url", "origin", "https://ann@host.example/team/other.git"]);
    git.forget_former_sign_in(&location, &former).unwrap();
    assert_eq!(store.saved().len(), 1, "another remote has the address");

    run_git(&work, &["remote", "remove", "mirror"]);
    git.forget_former_sign_in(&location, &former).unwrap();
    assert!(store.saved().is_empty(), "{:?}", store.saved());
}

/// Two remotes of a repository kept apart, on one server: the sign-in of either is good for both, so forgetting it, or taking
/// the box back, leaves none of them.
#[test]
fn forgetting_the_sign_in_of_a_repository_covers_its_remotes_on_the_server() {
    init();
    let _serial = serial();
    let scratch = Scratch::new("csi_both");
    let entry = |user: &str, path: &str| format!("https://{user}@host.example/{path}.git");
    let (own, fork, mirror) = (entry("ann", "team/app"), entry("ann", "ann/app"), entry("cid", "mirror/app"));
    let elsewhere = "https://ann@other.example/team/app.git".to_string();
    let filled = || {
        let store = Store::with(&[
            (&own, "ann", "pw-own"),
            (&fork, "ann", "pw-own"),
            (&mirror, "cid", "pw-cid"),
            (&entry("eve", "team/app"), "eve", "pw-of-another-clone"),
            ("https://ann@host.example", "ann", "pw-all"),
            (&elsewhere, "ann", "pw-elsewhere"),
        ]);
        (engine(&store), store)
    };
    let left = |store: &Store| -> Vec<String> { store.saved().into_iter().map(|(name, ..)| name).collect() };
    let work = scratch.work("work");
    for (name, address) in [("origin", &own), ("fork", &fork), ("mirror", &mirror), ("other", &elsewhere)] {
        run_git(&work, &["remote", "add", name, address]);
    }
    let (git, store) = filled();
    let location = git.open(&work).unwrap();
    git.set_repository_sign_in(&location, "origin", true).unwrap();
    git.forget_repository_sign_in(&location, "fork").unwrap();
    let mut others =
        vec!["https://ann@host.example".to_string(), elsewhere.clone(), mirror.clone(), entry("eve", "team/app")];
    others.sort();
    assert_eq!(left(&store), others, "ann's of this repository");

    let (git, store) = filled();
    git.set_repository_sign_in(&location, "origin", false).unwrap();
    others.retain(|name| *name != mirror);
    assert_eq!(left(&store), others, "all of this repository's on the server");
}

/// The account is named in the address now, where any was good before: its sign-in stays.
#[test]
fn naming_the_account_in_the_address_keeps_its_sign_in() {
    init();
    let _serial = serial();
    let scratch = Scratch::new("csi_naming");
    let (ann, bob) = ("https://ann@host.example/team/app.git", "https://bob@host.example/team/app.git");
    let store = Store::with(&[(ann, "ann", "pw-ann"), (bob, "bob", "pw-bob")]);
    let git = engine(&store);
    let work = scratch.work("work");
    run_git(&work, &["remote", "add", "origin", "https://host.example/team/app.git"]);
    let location = git.open(&work).unwrap();
    git.set_repository_sign_in(&location, "origin", true).unwrap();
    let former = git.repository_sign_in(&location, "origin").unwrap();
    run_git(&work, &["remote", "set-url", "origin", ann]);
    git.forget_former_sign_in(&location, &former).unwrap();
    assert_eq!(store.saved(), [(ann.to_string(), "ann".to_string(), "pw-ann".to_string())]);
}

/// What Repository settings writes and takes back is byte for byte what `git config` makes of the same file.
#[test]
fn the_mark_of_a_repository_kept_apart_is_written_as_git_config_writes_it() {
    init();
    let _serial = serial();
    let scratch = Scratch::new("csi_bytes");
    let git = engine(&Arc::new(Store::default()));
    let key = "credential.https://host.example:8443.useHttpPath";
    for (at, more) in [
        "",
        "[credential \"https://host.example:8443\"]\n\tusername = ann\n",
        "[credential]\n\thelper = store\n[alias]\n\tx = y",
        "[credential \"https://host.example:8443\"]\n\tuseHttpPath = false\n",
    ]
    .iter()
    .enumerate()
    {
        let (work, twin) = (scratch.work(&format!("work{at}")), scratch.path(&format!("twin{at}")));
        run_git(&work, &["remote", "add", "origin", "https://host.example:8443/team/app.git"]);
        let config = work.join(".git").join("config");
        std::fs::write(&config, std::fs::read_to_string(&config).unwrap() + more).unwrap();
        std::fs::copy(&config, &twin).unwrap();
        let theirs = |arguments: &[&str]| {
            let mut all = vec!["config", "--file", twin.to_str().unwrap()];
            all.extend(arguments);
            run_git(&work, &all);
            std::fs::read_to_string(&twin).unwrap()
        };
        let location = git.open(&work).unwrap();
        git.set_repository_sign_in(&location, "origin", true).unwrap();
        assert_eq!(config_of(&work), theirs(&[key, "true"]), "ticked: {more:?}");
        git.set_repository_sign_in(&location, "origin", false).unwrap();
        assert_eq!(config_of(&work), theirs(&["--unset-all", key]), "taken back: {more:?}");
    }
}
