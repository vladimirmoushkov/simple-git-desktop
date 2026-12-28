//! An empty `credential.helper` switches saved sign-ins off: Git then asks nobody but the person. The same settings are used
//! by Git, whose made-up helper answers when it is asked, and by the engine, whose store in memory stands for that helper.

use super::*;
use sgd_core::{GitAuthentication, GitAuthenticationKind, RepositoryLocation};

/// A store that notes each question.
#[derive(Debug)]
struct Watched(Arc<Store>, Mutex<Vec<String>>);

impl Watched {
    fn over(store: &Arc<Store>) -> Arc<Watched> {
        Arc::new(Watched(store.clone(), Mutex::default()))
    }

    fn note(&self, what: &str) {
        self.1.lock().unwrap().push(what.to_string());
    }

    /// What it was asked since the last look.
    fn asked(&self) -> Vec<String> {
        std::mem::take(&mut self.1.lock().unwrap())
    }
}

impl CredentialStore for Watched {
    fn find(&self, service: &str) -> Result<Option<StoredCredential>, String> {
        self.note("find");
        self.0.find(service)
    }

    fn names(&self, prefix: &str) -> Result<Vec<(String, String)>, String> {
        self.note("names");
        self.0.names(prefix)
    }

    fn read(&self, service: &str, username: &str) -> Result<Option<StoredCredential>, String> {
        self.note("read");
        self.0.read(service, username)
    }

    fn writable(&self) -> bool {
        true
    }

    fn available(&self) -> bool {
        true
    }

    fn erase(&self, service: &str, username: &str) -> Result<(), String> {
        self.note("erase");
        self.0.erase(service, username)
    }

    fn save(&self, service: &str, credential: &StoredCredential) -> Result<(), String> {
        self.note("save");
        self.0.save(service, credential)
    }
}

fn watched(store: &Arc<Watched>) -> Git {
    let git = harness::git(harness::engine_variables());
    git.set_credential_store(store.clone());
    git
}

const HELPER: &str = "\thelper = \"!f() { cat > /dev/null; echo username=ann; echo password=pw-ann; }; f\"\n";

fn off(at: &str) -> String {
    match at {
        "" => "[credential]\n\thelper =\n".to_string(),
        _ => format!("[credential \"{at}\"]\n\thelper =\n"),
    }
}

/// A repository with the remote `address`, a branch that can be pushed, and `settings` at the end of its file.
fn repository(scratch: &Scratch, name: &str, address: &str, settings: &str) -> PathBuf {
    let work = scratch.work(name);
    run_git(&work, &["remote", "add", "origin", address]);
    commit(&work, "own.txt", name, "one of its own");
    run_git(&work, &["branch", "-M", name]);
    run_git(&work, &["config", &format!("branch.{name}.remote"), "origin"]);
    run_git(&work, &["config", &format!("branch.{name}.merge"), &format!("refs/heads/{name}")]);
    let file = work.join(".git").join("config");
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, format!("{text}[credential]\n{HELPER}{settings}")).unwrap();
    work
}

type Operation = (&'static str, fn(&Git, &RepositoryLocation) -> anyhow::Result<()>);

fn operations() -> [Operation; 3] {
    [
        ("fetch", |git, at| git.fetch(at, &Cancel::new(), None).map(drop)),
        ("ls-remote", |git, at| git.check_remote(at, "origin", &Cancel::new(), None).map(drop)),
        ("push", |git, at| {
            // (`repository` names the branch after its folder)
            let branch = at.command_directory().file_name().unwrap().to_str().unwrap();
            git.push(at, branch, None, None).map(drop)
        }),
    ]
}

fn need_of(error: &anyhow::Error) -> NeedsSignIn {
    needs_sign_in(error).unwrap_or_else(|| panic!("not a question: {error:#}")).clone()
}

fn is_not_saved(need: &NeedsSignIn) -> bool {
    matches!(need.place, SignInPlace::NotSaved { .. })
}

#[test]
fn the_person_is_asked_where_git_asks_no_helper() {
    gated!();
    let scratch = Scratch::new("csi_off");
    let server = served(&scratch, "csi-off", &["--user", "ann", "--password", "pw-ann"]);
    let (here, with_ann) = (service(&server), named(&server, "ann"));
    let host = format!("127.0.0.1:{}", server.port);
    // (the settings, the address, whether the person is asked)
    let rows = [
        (String::new(), &here, false),
        (off(""), &here, true),
        (off(""), &with_ann, true),
        (off(&here), &here, true),
        (off(&format!("{here}/a.git")), &here, true),
        (off(&format!("{here}/other.git")), &here, false),
        (off(&host), &here, true),
        (off("https://"), &here, false),
        (off(&with_ann), &here, false),
        (off(&with_ann), &with_ann, true),
        (off(&format!("{here}/a.git")) + "[credential]\n" + HELPER, &here, false),
        (off("") + &format!("[credential \"{here}\"]\n{HELPER}"), &here, false),
    ];
    for (row, (settings, address, asks)) in rows.iter().enumerate() {
        let address = format!("{address}/a.git");
        let theirs = repository(&scratch, &format!("theirs-{row}"), &address, settings);
        let ours = repository(&scratch, &format!("ours-{row}"), &address, settings);
        let store = Watched::over(&Store::with(&[(&here, "ann", "pw-ann")]));
        let location = watched(&store).open(&ours).unwrap();
        for (what, run) in operations() {
            let case = format!("{what} of {address} with\n{settings}");
            let branch = format!("theirs-{row}");
            let words: Vec<&str> = match what {
                "push" => vec!["push", "--quiet", "origin", &branch],
                _ => vec![what, "--quiet", "origin"],
            };
            let (helped, said) = harness::try_git(&theirs, &words);
            assert_eq!(helped, !asks, "{case}: {said}");
            assert!(helped || said.contains("could not read"), "{case}: {said}");
            // (one that knows nothing yet)
            let git = watched(&store);
            store.asked();
            let answer = no_launch(|| run(&git, &location));
            if helped {
                answer.unwrap_or_else(|error| panic!("{case}: {error:#}"));
                assert!(!store.asked().is_empty(), "{case}");
                continue;
            }
            let need = need_of(&answer.expect_err(&case));
            assert!(is_not_saved(&need), "{case}: {:?}", need.place);
            assert_eq!((need.reason, need.saved_refused), (SignInReason::NothingStored, false), "{case}");
            assert_eq!(need.username_locked, address.contains("ann@"), "{case}");
            assert_eq!((need.other_accounts.len(), &need.helper_not_used), (0, &None), "{case}");
            // a wrong answer, then the right one; the store hears of neither, whatever is said about saving
            git.choose_sign_in(&need, "ann", "wrong", true);
            let again = need_of(&no_launch(|| run(&git, &location)).expect_err(&case));
            assert!(is_not_saved(&again), "{case}: {:?}", again.place);
            assert_eq!((again.reason, again.saved_refused), (SignInReason::Rejected, false), "{case}");
            assert_eq!(git.finish_chosen_sign_in(&need, "ann", true, false).unwrap(), SaveOutcome::NotAsked);
            git.choose_sign_in(&again, "ann", "pw-ann", true);
            no_launch(|| run(&git, &location)).unwrap_or_else(|error| panic!("{case}: {error:#}"));
            assert_eq!(git.finish_chosen_sign_in(&again, "ann", true, true).unwrap(), SaveOutcome::NotAsked);
            // it is kept until the app closes
            no_launch(|| run(&git, &location)).unwrap_or_else(|error| panic!("{case}: {error:#}"));
            assert_eq!(store.asked(), Vec::<String>::new(), "{case}");
        }
        assert_eq!(store.0.saved(), [(here.clone(), "ann".to_string(), "pw-ann".to_string())]);
        assert!(!std::fs::read_to_string(ours.join(".git/config")).unwrap().contains("useHttpPath"));
    }
}

/// What is typed where they are off stays with that repository, and what was typed elsewhere for the server is not sent there.
#[test]
fn a_sign_in_that_is_not_saved_stays_with_its_repository() {
    gated!();
    let scratch = Scratch::new("csi_stays");
    let server = served(&scratch, "csi-stays", &["--user", "ann", "--password", "pw-ann"]);
    server.bare("b");
    let settings = off("");
    let first = repository(&scratch, "first", &address(&server), &settings);
    let second = repository(&scratch, "second", &format!("{}/b.git", service(&server)), &settings);
    let third = repository(&scratch, "third", &format!("{}/b.git", service(&server)), "");
    let store = Watched::over(&Store::with(&[]));
    let git = watched(&store);
    let fetch = |at: &Path| no_launch(|| git.fetch(&git.open(at).unwrap(), &Cancel::new(), None)).map(drop);

    let need = need_of(&fetch(&first).unwrap_err());
    git.choose_sign_in(&need, "ann", "pw-ann", false);
    fetch(&first).unwrap();
    let before = senders(&server).len();
    assert!(is_not_saved(&need_of(&fetch(&second).unwrap_err())));
    let need = need_of(&fetch(&third).unwrap_err());
    assert_eq!(need.place, SignInPlace::Server, "the helpers are on there");
    assert_eq!(senders(&server).len(), before, "a sign-in of another repository was sent");

    // typed for the server in the third, it does not reach the second
    git.choose_sign_in(&need, "ann", "pw-ann", false);
    fetch(&third).unwrap();
    let before = senders(&server).len();
    assert!(is_not_saved(&need_of(&fetch(&second).unwrap_err())));
    assert_eq!(senders(&server).len(), before, "the server's sign-in was sent");
}

/// What the person told this app about the one repository counts although the helpers are off: only that sign-in, and no
/// other one of the server when it is missing or refused.
#[test]
fn the_choice_for_a_repository_in_the_app_counts_more() {
    gated!();
    let scratch = Scratch::new("csi_choice");
    let both = ["--user", "ann", "--password", "pw-ann", "--second-user", "bob", "--second-password", "pw-bob"];
    let server = served(&scratch, "csi-choice", &both);
    let (here, bobs) = (service(&server), named(&server, "bob"));
    let account = GitAuthentication::new(GitAuthenticationKind::HttpsGcm);
    let fetch = |git: &Git, at: &Path, profile: Option<&GitAuthentication>| {
        let location = git.open(at).unwrap();
        no_launch(|| git.check_remote(&location, "origin", &Cancel::new(), profile)).map(drop)
    };
    let since = |before: usize| senders(&server)[before..].to_vec();

    // "HTTPS account" for this remote
    let work = repository(&scratch, "account", &format!("{bobs}/a.git"), &off(""));
    let store = Store::with(&[(&here, "ann", "pw-ann"), (&bobs, "bob", "pw-bob")]);
    let before = senders(&server).len();
    fetch(&engine(&store), &work, Some(&account)).unwrap();
    assert!(!since(before).is_empty() && since(before).iter().all(|user| user == "bob"), "{:?}", since(before));
    assert!(is_not_saved(&need_of(&fetch(&engine(&store), &work, None).unwrap_err())), "it was not chosen");
    for (entries, reason) in [
        (vec![(here.as_str(), "ann", "pw-ann")], SignInReason::NothingStored),
        (vec![(here.as_str(), "ann", "pw-ann"), (bobs.as_str(), "bob", "old")], SignInReason::Rejected),
    ] {
        let (store, before) = (Store::with(&entries), senders(&server).len());
        let git = engine(&store);
        let need = need_of(&fetch(&git, &work, Some(&account)).unwrap_err());
        assert_eq!((need.reason, &need.place), (reason, &SignInPlace::Server));
        assert!(since(before).iter().all(|user| user == "bob"), "{:?}", since(before));
        git.choose_sign_in(&need, "bob", "pw-bob", false);
        fetch(&git, &work, Some(&account)).unwrap();
        assert_eq!(git.finish_chosen_sign_in(&need, "bob", true, true).unwrap(), SaveOutcome::Saved);
        assert!(store.saved().contains(&(bobs.clone(), "bob".to_string(), "pw-bob".to_string())));
        // (taken back in the app, the Git settings count again)
        assert!(is_not_saved(&need_of(&fetch(&git, &work, None).unwrap_err())));
    }
    // without a name in the address it says no account
    let nameless = repository(&scratch, "nameless", &address(&server), &off(""));
    assert!(is_not_saved(&need_of(&fetch(&engine(&store), &nameless, Some(&account)).unwrap_err())));

    // "for this repository only"
    let work = repository(&scratch, "apart", &address(&server), &off(""));
    run_git(&work, &["config", &format!("credential.{here}.useHttpPath"), "true"]);
    let own = key(&server, "bob", "a.git");
    let before = senders(&server).len();
    fetch(&engine(&Store::with(&[(&here, "ann", "pw-ann"), (&own, "bob", "pw-bob")])), &work, None).unwrap();
    assert!(since(before).iter().all(|user| user == "bob"), "{:?}", since(before));
    let before = senders(&server).len();
    let need = need_of(&fetch(&engine(&Store::with(&[(&here, "ann", "pw-ann")])), &work, None).unwrap_err());
    assert!(matches!(need.place, SignInPlace::Repository { .. }), "{:?}", need.place);
    assert!(since(before).is_empty(), "{:?}", since(before));
}

/// A line without a value ends an operation where Git needs a sign-in, and no other.
#[test]
fn a_helper_line_without_a_value_counts_where_a_sign_in_is_needed() {
    gated!();
    let scratch = Scratch::new("csi_helper_alone");
    let open = served(&scratch, "csi-open", &[]);
    let server = served(&scratch, "csi-helper-alone", &["--user", "ann", "--password", "pw-ann"]);
    for (name, server, works) in [("open", &open, true), ("closed", &server, false)] {
        let work = repository(&scratch, name, &address(server), "\thelper\n");
        let (theirs, said) = harness::try_git(&work, &["fetch", "--quiet", "origin"]);
        assert_eq!(theirs, works, "{said}");
        let git = engine(&Store::with(&[(&service(server), "ann", "pw-ann")]));
        let ours = no_launch(|| git.fetch(&git.open(&work).unwrap(), &Cancel::new(), None));
        match ours {
            Ok(_) => assert!(works),
            Err(error) => {
                assert!(!works && needs_sign_in(&error).is_none(), "{error:#}");
                assert!(format!("{error:#}").contains("credential.helper"), "{error:#}");
            }
        }
    }
    assert!(senders(&server).is_empty(), "{:?}", senders(&server));
}

/// A clone: the person's own settings count. The repository gets no setting of it, and its large files and its next fetch
/// need no second answer.
#[test]
fn a_clone_asks_once_and_writes_nothing_about_it() {
    gated!();
    let scratch = Scratch::new("csi_off_clone");
    let server = with_large_files(&scratch, "csi-off-clone", None);
    let store = Watched::over(&Store::with(&[(&service(&server), BOB, "pw-bob")]));
    let settings = init().root.join("home").join(".gitconfig");
    let plain = std::fs::read_to_string(&settings).unwrap();
    std::fs::write(&settings, plain.clone() + "[credential]\n" + HELPER + &off("")).unwrap();
    let target = scratch.path("clone");
    let asked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let (theirs, said) = harness::try_git(&scratch.dir, &["clone", "--quiet", &address(&server), "theirs"]);
        assert!(!theirs && said.contains("could not read"), "{said}");
        let git = watched(&store);
        let need = question(&git, &address(&server), &target);
        assert!(matches!(need.place, SignInPlace::NotSaved { clone: true, .. }), "{:?}", need.place);
        assert_eq!((need.other_accounts.len(), &need.helper_not_used), (0, &None));
        // ann may not read it: the next question says no more about saving
        git.choose_sign_in(&need, "ann", "pw-ann", true);
        let other = question(&git, &address(&server), &target);
        assert_eq!((other.reason, other.other_accounts.len()), (SignInReason::NotShown, 0));
        assert!(matches!(other.place, SignInPlace::NotSaved { clone: true, .. }), "{:?}", other.place);
        git.choose_sign_in(&other, BOB, "pw-bob", true);
        let before = senders(&server).len();
        clone(&git, &address(&server), &target).unwrap();
        assert_eq!(git.finish_chosen_sign_in(&other, BOB, true, true).unwrap(), SaveOutcome::NotAsked);
        no_launch(|| git.fetch(&git.open(&target).unwrap(), &Cancel::new(), None)).unwrap();
        without_content(&target);
        download(&git, &target);
        only_bob_since(&server, before, "after the answer");
    }));
    std::fs::write(&settings, &plain).unwrap();
    asked.unwrap_or_else(|panic| std::panic::resume_unwind(panic));
    assert_eq!(store.asked(), Vec::<String>::new());
    let text = config_of(&target);
    assert!(text.contains(&format!("url = {}\n", address(&server))) && !text.contains("credential"), "{text}");
}

/// The large files: on the remote's server its address decides, on another one that of the files.
#[test]
fn the_address_that_counts_for_the_large_files_is_the_one_git_lfs_takes() {
    gated!();
    let scratch = Scratch::new("csi_off_lfs");
    let server = with_large_files(&scratch, "csi-off-lfs", None);
    let other = served(&scratch, "csi-off-elsewhere", &["--user", BOB, "--password", "pw-bob", "--lfs"]);
    std::fs::create_dir_all(other.root.join("lfs")).unwrap();
    std::fs::write(other.root.join("lfs").join(LARGE.0), LARGE.1).unwrap();
    let (here, there) = (service(&server), service(&other));
    let entries = [(here.as_str(), BOB, "pw-bob"), (there.as_str(), BOB, "pw-bob")];
    // (as measured with git-lfs 3.8.1 and a made-up helper; `lfs.url` or none, and the settings)
    for (row, (url, settings, asks)) in [
        ("", String::new(), false),
        ("", off(""), true),
        ("", off(&format!("{here}/a.git")), true),
        ("", off(&format!("{here}/a.git/info/lfs")), false),
        ("here", off(&format!("{here}/a.git")), true),
        ("here", off(&format!("{here}/files")), false),
        ("there", off(&here), false),
        ("there", off(&there), true),
        ("there", off(&format!("{there}/files")), true),
        ("there", off(&format!("{there}/files/info/lfs")), true),
    ]
    .into_iter()
    .enumerate()
    {
        let target = scratch.path(&format!("clone-{row}"));
        clone(&engine(&Store::with(&entries)), &address(&server), &target).unwrap();
        match url {
            "here" => drop(run_git(&target, &["config", "lfs.url", &format!("{here}/files/info/lfs")])),
            "there" => drop(run_git(&target, &["config", "lfs.url", &format!("{there}/files/info/lfs")])),
            _ => {}
        }
        let file = target.join(".git").join("config");
        std::fs::write(&file, config_of(&target) + "[credential]\n" + HELPER + &settings).unwrap();
        without_content(&target);
        let store = Watched::over(&Store::with(&entries));
        let git = watched(&store);
        let location = git.open(&target).unwrap();
        let got = no_launch(|| git.download_large_files(&location, None, &Cancel::new()));
        let case = format!("{url}, {settings}");
        if !asks {
            got.unwrap_or_else(|error| panic!("{case}: {error:#}"));
            continue;
        }
        let need = need_of(&got.expect_err(&case));
        assert!(is_not_saved(&need) && need.large_files.is_some(), "{case}: {need:?}");
        git.choose_sign_in(&need, BOB, "pw-bob", false);
        download(&git, &target);
        assert_eq!(git.finish_chosen_sign_in(&need, BOB, true, true).unwrap(), SaveOutcome::NotAsked);
        assert_eq!(store.asked(), Vec::<String>::new(), "{case}");
    }
}

/// A submodule is a repository of its own: what the superproject's file says about helpers does not count for it.
#[test]
fn a_submodule_s_own_settings_switch_the_helpers_off() {
    gated!();
    let scratch = Scratch::new("csi_off_module");
    let server = served(&scratch, "csi-off-module", &["--user", "ann", "--password", "pw-ann"]);
    let work = superproject(&scratch, &server, None);
    let file = work.join(".git").join("config");
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, text + &off("")).unwrap();
    let store = Watched::over(&Store::with(&[(&service(&server), "ann", "pw-ann")]));
    let git = watched(&store);
    let location = git.open(&work).unwrap();
    no_launch(|| git.initialize_submodules(&location, &["libs/lib".to_string()], None, &Cancel::new())).unwrap();
    assert!(!store.asked().is_empty(), "Git asks the helper there");
    let module = work.join("libs").join("lib");
    run_git(&module, &["config", "credential.helper", ""]);
    let git = watched(&store);
    let inside = git.open(&module).unwrap();
    store.asked();
    assert!(is_not_saved(&need_of(&no_launch(|| git.fetch(&inside, &Cancel::new(), None)).unwrap_err())));
    assert_eq!(store.asked(), Vec::<String>::new());
}
