//! A repository of another user: what is asked before it is read, which folder an entry of `safe.directory` has to name for
//! every way of opening it, and that what was allowed stays open when the engine opens it again by its Git folder
//! (third_party/libgit2-sys/README.md, patch 130). Git 2.56.1 beside it. (Another owner needs root, so both are told.)

#[path = "common/mod.rs"]
mod common;
#[cfg(target_os = "linux")]
#[path = "common/other_owner.rs"]
mod other_owner;
#[cfg(target_os = "linux")]
#[path = "common/renaming_server.rs"]
mod renaming;
#[path = "native_local_writes/support.rs"]
mod support;

use git2::{ErrorCode, Repository};
use sgd_core::Cancel;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use support::*;

unsafe extern "C" {
    /// libgit2's own switch for its tests: who owns every folder it asks about (0: the truth, 16: another person).
    fn git_fs_path__set_owner(owner: std::ffi::c_int);
    /// What a name says on Windows: 1 for another computer, 0 for this one, or the letter of a drive.
    fn git_repository__place_of(path: *const std::ffi::c_char) -> std::ffi::c_int;
    /// Whether a name, or a link on its way, leads to another computer; 1 also for what isn't there.
    fn git_repository__share_on_the_way(path: *const std::ffi::c_char) -> std::ffi::c_int;
}

fn everything_is_anothers(yes: bool) {
    // SAFETY: a number that libgit2 reads; every test of this program holds a `Fixture`.
    unsafe { git_fs_path__set_owner(if yes { 16 } else { 0 }) };
}

fn leads_away(name: &str) -> bool {
    let text = std::ffi::CString::new(name).unwrap();
    // SAFETY: a text with its end, which is only read
    unsafe { git_repository__share_on_the_way(text.as_ptr()) == 1 }
}

/// The owner and the person's configuration are one for the process: one test at a time.
struct Fixture {
    _sb: Sandbox,
    root: String,
    _one: MutexGuard<'static, ()>,
}

/// The checkout `work` with the linked worktree `linked`; `bare.git`; `super` with the submodule `sub`; `pointing`, whose Git
/// folder is `elsewhere.git`; `stranger`; and `lent`, a linked worktree of `lender`.
const LENT: &str = "lender/.git/worktrees/lent";

impl Fixture {
    fn new(name: &str) -> Fixture {
        static ONE: Mutex<()> = Mutex::new(());
        let one = ONE.lock().unwrap_or_else(|broken| broken.into_inner());
        common::prepare();
        allow_folders();
        let sb = Sandbox::new(name);
        let root = slashes(&sb.path("").canonicalize().unwrap());
        let fixture = Fixture { _sb: sb, root, _one: one };
        let top = fixture.at("");
        for name in ["work", "super", "stranger", "lender"] {
            git_ok(&top, &["init", "-q", "--initial-branch=main", name]);
            let folder = fixture.at(name);
            for (key, value) in [("user.name", "a"), ("user.email", "a@example.com"), ("core.autocrlf", "false")] {
                git_ok(&folder, &["config", key, value]);
            }
            write(&folder, "below/file", "one\n");
            git_ok(&folder, &["add", "."]);
            git_dated_ok(&folder, T0, &["commit", "-q", "-m", "one"]);
        }
        let work = fixture.name("work");
        git_ok(&top, &["clone", "-q", "--bare", &work, "bare.git"]);
        git_ok(&fixture.at("work"), &["worktree", "add", "-q", "-b", "linked", &fixture.name("linked")]);
        git_ok(&fixture.at("super"), &["submodule", "--quiet", "add", &work, "sub"]);
        git_dated_ok(&fixture.at("super"), T0, &["commit", "-q", "-m", "sub"]);
        git_ok(&top, &["init", "-q", "--separate-git-dir", &fixture.name("elsewhere.git"), "pointing"]);
        git_ok(&fixture.at("stranger"), &["config", "core.worktree", &work]);
        git_ok(&fixture.at("lender"), &["worktree", "add", "-q", "-b", "lent", &fixture.name("lent")]);
        std::fs::write(fixture.at(LENT).join("gitdir"), format!("{work}/.git\n")).unwrap();
        fixture.allow(&[]);
        // (libgit2 reads the person's file of the engine that was asked last)
        native().open(&fixture.at("work")).unwrap();
        everything_is_anothers(true);
        fixture
    }

    fn at(&self, place: &str) -> PathBuf {
        PathBuf::from(self.name(place))
    }

    fn name(&self, place: &str) -> String {
        if place.is_empty() { self.root.clone() } else { format!("{}/{place}", self.root) }
    }

    /// The person's configuration, with these entries below the folder of the test.
    fn allow(&self, places: &[&str]) {
        self.allow_names(&places.iter().map(|place| self.name(place)).collect::<Vec<_>>());
    }

    fn allow_names(&self, names: &[String]) {
        let entries: String = names.iter().map(|name| format!("\tdirectory = {name}\n")).collect();
        set_global(&format!("[protocol \"file\"]\n\tallow = always\n[safe]\n{entries}"));
    }

    /// Whether libgit2 opens the repository at `place`, and nothing else is wrong with it.
    fn opens(&self, place: &str) -> bool {
        opens_at(&self.at(place))
    }

    /// The folder of the test by the name that it has for another computer. (Only Windows asks where a folder is. Elsewhere it
    /// is its own name, so that everything but the refusals is tried there, too.)
    fn on_the_network(&self) -> String {
        match self.root.split_once(":/") {
            Some((drive, rest)) if cfg!(windows) => format!("//localhost/{drive}$/{rest}"),
            _ => self.root.clone(),
        }
    }

    fn git_opens(&self, place: &str) -> bool {
        let other = [("GIT_TEST_ASSUME_DIFFERENT_OWNER".to_string(), "1".to_string())];
        let git = git_try_env(&self.at(place), &other, &["rev-parse", "--git-dir"]);
        assert!(git.ok() || git.stderr.contains("dubious ownership"), "{place}: {}", git.stderr);
        git.ok()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        everything_is_anothers(false);
        allow_folders();
    }
}

/// See [`Fixture::opens`].
fn opens_at(at: &Path) -> bool {
    match Repository::open(at) {
        Ok(_) => true,
        Err(error) if error.code() == ErrorCode::Owner => false,
        Err(error) => panic!("{}: {error}", at.display()),
    }
}

fn slashes(path: &Path) -> String {
    let text = path.display().to_string().replace('\\', "/");
    text.replace("//?/", "").trim_end_matches('/').to_string()
}

/// The folder it was found in. The two rows that Git does not have are for the opens that follow: what the checkout's name
/// allowed stays open by the Git folder.
#[test]
fn the_folder_it_was_found_in_is_the_name() {
    common::require_git_at_least(2, 56);
    let fixture = Fixture::new("again_names");
    // (the Git folders first: once a checkout was opened, its Git folder opens by the same entry, which is the next test)
    let ways: [(&str, &[&str], &[&str]); 13] = [
        ("work/.git", &["work/.git"], &["work"]),
        ("work/.git/worktrees/linked", &["work/.git/worktrees/linked"], &["linked"]),
        ("super/.git/modules/sub", &["super/.git/modules/sub"], &[]),
        ("elsewhere.git", &["elsewhere.git"], &[]),
        ("stranger/.git", &["stranger/.git"], &["stranger"]),
        (LENT, &[LENT], &[]),
        ("bare.git", &["bare.git"], &[]),
        ("work", &["work"], &[]),
        ("linked", &["linked"], &[]),
        ("super/sub", &["super/sub"], &[]),
        ("pointing", &["pointing"], &[]),
        ("stranger", &["stranger"], &[]),
        ("lent", &["lent"], &[]),
    ];
    let names: std::collections::BTreeSet<&str> =
        ways.iter().flat_map(|(way, git, more)| git.iter().chain(*more).chain([way])).copied().collect();
    let mut wrong = Vec::new();
    for (way, by_git, more) in ways {
        for name in names.iter().copied().chain([""]) {
            fixture.allow(&[name]);
            let wanted = by_git.contains(&name);
            if fixture.git_opens(way) != wanted {
                wrong.push(format!("the premise: Git, {way} with {name:?}, is not {wanted}"));
            }
            let ours = fixture.opens(way);
            if ours != (wanted || more.contains(&name)) {
                wrong.push(format!("{way} with {name:?}: {ours}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The entry has to name the folder it was found in, in whatever way: no other folder counts.
#[test]
fn no_other_folder_counts() {
    common::require_git_at_least(2, 56);
    let fixture = Fixture::new("again_named");
    #[cfg(unix)]
    std::os::unix::fs::symlink(fixture.at("work"), fixture.at("link")).unwrap();
    let below = format!("{}/below", fixture.name("work"));
    for (work, entries) in [
        (
            fixture.name("work"),
            &["work", "work/", "work//", "./work", "super/../work", "work/below/..", "link", "link/"][..],
        ),
        (below, &["work/below", "work/*", "work/./*", "link/*", "link/below"][..]),
    ] {
        everything_is_anothers(false);
        git_ok(&fixture.at("stranger/.git"), &["config", "core.worktree", &work]);
        std::fs::write(fixture.at(LENT).join("gitdir"), format!("{work}/.git\n")).unwrap();
        everything_is_anothers(true);
        for entry in entries.iter().filter(|entry| cfg!(unix) || !entry.contains("link")) {
            fixture.allow(&[entry]);
            for way in ["stranger", "stranger/.git", "lent", LENT] {
                assert!(!fixture.git_opens(way), "the premise: Git opens {way} with {entry}");
                assert!(!fixture.opens(way), "{way} is opened by an entry for {entry}");
                assert!(native().open(&fixture.at(way)).is_err(), "the engine opens {way} by an entry for {entry}");
            }
        }
        // the premise: with these entries the folder itself is open
        fixture.allow(&["work"]);
        assert!(fixture.opens("work") && fixture.git_opens("work"));
    }
}

/// The Git folder of a submodule, a separate one and the common one of a linked worktree do not say which checkout was
/// allowed. They open after it, and only as long as the entry is there and the checkout leads to them.
#[test]
fn a_git_folder_opens_after_its_checkout() {
    let fixture = Fixture::new("again_after");
    for (checkout, folder) in
        [("super/sub", "super/.git/modules/sub"), ("pointing", "elsewhere.git"), ("linked", "work/.git")]
    {
        fixture.allow(&[checkout]);
        assert!(!fixture.opens(folder), "{folder} before {checkout}");
        assert!(fixture.opens(checkout), "{checkout}");
        assert!(fixture.opens(folder), "{folder} after {checkout}");
        // the entry is taken out, and another one is not enough
        for entries in [&[][..], &["bare.git"]] {
            fixture.allow(entries);
            assert!(!fixture.opens(folder), "{folder} with {entries:?}");
        }
        fixture.allow(&[checkout]);
        assert!(fixture.opens(folder), "{folder} with the entry again");

        // the `.git` file leads elsewhere, and then back: only opening the checkout counts again
        let file = fixture.at(checkout).join(".git");
        let before = std::fs::read(&file).unwrap();
        std::fs::write(&file, format!("gitdir: {}\n", fixture.name("bare.git"))).unwrap();
        assert!(!fixture.opens(folder), "{folder}, and {checkout} leads elsewhere");
        std::fs::write(&file, before).unwrap();
        assert!(!fixture.opens(folder), "{folder}, and nobody has opened {checkout} since");
        assert!(fixture.opens(checkout) && fixture.opens(folder), "{folder} after {checkout} again");
    }

    // the Git folder of a linked worktree has another common folder now
    fixture.allow(&["linked"]);
    assert!(fixture.opens("linked") && fixture.opens("work/.git"));
    let file = fixture.at("work/.git/worktrees/linked/commondir");
    let before = std::fs::read(&file).unwrap();
    std::fs::write(&file, format!("{}\n", fixture.name("lender/.git"))).unwrap();
    assert!(!fixture.opens("work/.git"));
    std::fs::write(&file, before).unwrap();

    // a checkout that needs no entry is not remembered
    fixture.allow(&[]);
    everything_is_anothers(false);
    assert!(fixture.opens("pointing"));
    everything_is_anothers(true);
    fixture.allow(&["pointing"]);
    // (it was, with an entry, above: the `.git` file leads elsewhere for a moment to end that)
    let file = fixture.at("pointing/.git");
    let before = std::fs::read(&file).unwrap();
    std::fs::write(&file, format!("gitdir: {}\n", fixture.name("bare.git"))).unwrap();
    assert!(!fixture.opens("elsewhere.git"));
    std::fs::write(&file, before).unwrap();
    everything_is_anothers(false);
    assert!(fixture.opens("pointing"));
    everything_is_anothers(true);
    assert!(!fixture.opens("elsewhere.git"));
}

/// Git updates a submodule whose checkout is missing when only the superproject is allowed.
#[test]
fn the_git_folder_of_a_submodule_opens_after_its_superproject() {
    let fixture = Fixture::new("again_submodule");
    std::fs::remove_dir_all(fixture.at("super/sub")).unwrap();
    std::fs::create_dir(fixture.at("super/sub")).unwrap();
    fixture.allow(&["super"]);
    let folder = "super/.git/modules/sub";
    assert!(!fixture.opens(folder), "before the superproject");
    assert!(fixture.opens("super") && fixture.opens(folder), "after it");
    fixture.allow(&[]);
    assert!(!fixture.opens(folder), "the entry is taken out");

    // by its folder it needs an entry of its own
    fixture.allow(&["super"]);
    std::fs::write(fixture.at("super/sub/.git"), "gitdir: ../.git/modules/sub\n").unwrap();
    assert!(fixture.opens(folder) && !fixture.opens("super/sub"));

    // what a link leads to is not below the superproject
    #[cfg(unix)]
    {
        let modules = fixture.at("super/.git/modules");
        std::os::unix::fs::symlink(fixture.at("bare.git"), modules.join("led")).unwrap();
        assert!(!fixture.opens("super/.git/modules/led"), "a link to another repository");
        std::fs::rename(&modules, fixture.at("moved")).unwrap();
        std::os::unix::fs::symlink(fixture.at("moved"), &modules).unwrap();
        assert!(!fixture.opens(folder) && !fixture.opens("moved/sub"), "the folder `modules` is a link");
    }
}

/// The list is bounded: the checkout that was opened first goes. (Git folders that a copy makes, with nothing in them.)
#[test]
fn the_oldest_checkout_is_forgotten() {
    let fixture = Fixture::new("again_many");
    fixture.allow(&["many/*"]);
    let checkout = |i: usize| format!("many/{i}");
    let folder = |i: usize| format!("folders/{i}");
    for i in 0..70 {
        let to = fixture.at(&folder(i));
        std::fs::create_dir_all(to.join("objects")).unwrap();
        std::fs::create_dir_all(to.join("refs")).unwrap();
        std::fs::write(to.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(to.join("config"), "[core]\n\trepositoryformatversion = 0\n\tbare = false\n").unwrap();
        std::fs::create_dir_all(fixture.at(&checkout(i))).unwrap();
        std::fs::write(fixture.at(&checkout(i)).join(".git"), format!("gitdir: {}\n", fixture.name(&folder(i))))
            .unwrap();
    }
    for i in 0..64 {
        assert!(fixture.opens(&checkout(i)), "{i}");
    }
    assert!((0..64).all(|i| fixture.opens(&folder(i))));
    // the first is opened again, so that the second is the oldest
    assert!(fixture.opens(&checkout(0)) && fixture.opens(&checkout(64)));
    let open: Vec<usize> = (0..65).filter(|i| fixture.opens(&folder(*i))).collect();
    assert_eq!(open, (0..65).filter(|i| *i != 1).collect::<Vec<_>>());
}

/// Two threads open their own repositories, and a third one's are forgotten beside them.
#[test]
fn threads_open_side_by_side() {
    let fixture = Fixture::new("again_threads");
    fixture.allow(&["super/sub", "pointing", "linked"]);
    std::thread::scope(|scope| {
        for (checkout, folder) in [("super/sub", "super/.git/modules/sub"), ("pointing", "elsewhere.git")] {
            let fixture = &fixture;
            scope.spawn(move || {
                for turn in 0..200 {
                    assert!(fixture.opens(checkout) && fixture.opens(folder), "{folder}, turn {turn}");
                }
            });
        }
        let file = fixture.at("linked/.git");
        let before = std::fs::read(&file).unwrap();
        for _ in 0..50 {
            assert!(fixture.opens("linked"));
            std::fs::write(&file, format!("gitdir: {}\n", fixture.name("bare.git"))).unwrap();
            assert!(!fixture.opens("work/.git"));
            std::fs::write(&file, &before).unwrap();
        }
    });
}

/// The engine works in what the person has allowed by the name of the checkout, whichever way it opens it again.
#[test]
fn the_engine_works_where_only_the_checkout_is_allowed() {
    let fixture = Fixture::new("again_engine");
    let cancel = Cancel::new();
    let work = fixture.name("work");
    git_ok(&fixture.at("pointing"), &["-c", "protocol.file.allow=always", "pull", "-q", &work, "main"]);
    for (checkout, topic) in [("work", "one"), ("linked", "two"), ("super/sub", "three"), ("pointing", "four")] {
        fixture.allow(&[checkout]);
        let git = native_dated(T0 + 60);
        let folder = fixture.at(checkout);
        let step = |what: &str, done: anyhow::Result<()>| {
            done.unwrap_or_else(|error| panic!("{checkout}, {what}: {error:#}"));
        };
        let location = git.open(&folder).unwrap_or_else(|error| panic!("{checkout}: {error:#}"));
        write(&folder, "new", "two\n");
        let status = git.status(&location).unwrap_or_else(|error| panic!("{checkout}, status: {error:#}"));
        step("stage", git.stage(&location, &status.changes));
        step("commit", git.commit(&location, "two", None, None, &cancel));
        step("branch", git.create_branch(&location, topic));
        step("branch", git.create_branch(&location, &format!("{topic}-more")));
        write(&folder, "new", "three\n");
        step("stash", git.stash(&location, Some("three"), false, &cancel).map(drop));
        step("stashes", git.stashes(&location).map(|all| assert!(!all.is_empty(), "{checkout}")));
        step("worktrees", git.worktrees(&location).map(drop));
        step("switch", git.switch(&location, topic, None, &cancel));
    }
}

/// A source that belongs to another user stays refused, as before.
#[test]
fn nothing_is_fetched_from_another_users_folder() {
    let fixture = Fixture::new("again_source");
    fixture.allow(&["work"]);
    let work = Repository::open(fixture.at("work")).unwrap();
    let fetch = || work.remote_anonymous(&fixture.name("bare.git")).unwrap().fetch(&["HEAD"], None, None);
    let refused = fetch().unwrap_err();
    assert!(refused.message().contains("is not owned by current user"), "{refused}");
    fixture.allow(&["work", "bare.git"]);
    fetch().unwrap();
}

/// Windows, as with Git for Windows: a folder on another computer is not trusted by its owner. By its folder it needs an entry,
/// also through a `.git` file here that leads there. What belongs to a repository here does not when its Git folder is opened,
/// and nothing is needed to fetch from there; a push there needs the entry.
#[test]
fn a_folder_on_another_computer_needs_an_entry() {
    let fixture = Fixture::new("again_network");
    everything_is_anothers(false);
    let network = fixture.on_the_network();
    let there = |place: &str| format!("{network}/{place}");
    if !Path::new(&there("work")).is_dir() {
        return common::not_run(&format!("a folder on another computer: {network} can't be reached"));
    }
    let (needs, cancel) = (cfg!(windows), Cancel::new());
    fixture.allow_names(&["*".to_string()]);
    let work = fixture.at("work");
    for name in ["there", "there2"] {
        git_ok(&work, &["worktree", "add", "-q", "-b", name, &there(name)]);
    }
    std::fs::create_dir(fixture.at("led")).unwrap();
    std::fs::write(fixture.at("led/.git"), format!("gitdir: {}\n", there("elsewhere.git"))).unwrap();
    // a large file whose content is only in the folder of the remote, and a source whose history is cut off
    let content = "large\n";
    let id = "9bfce334a37bd1bc1d36b0370195b31fe9a9389dd43d0873891a3544ef1140a1";
    write(&work, ".gitattributes", "*.bin filter=lfs diff=lfs merge=lfs -text\n");
    write(
        &work,
        "a.bin",
        &format!("version https://git-lfs.github.com/spec/v1\noid sha256:{id}\nsize {}\n", content.len()),
    );
    git_ok(&work, &["add", "."]);
    git_dated_ok(&work, T0 + 60, &["commit", "-q", "-m", "two"]);
    git_ok(&work, &["push", "-q", &fixture.name("bare.git"), "main"]);
    write(&fixture.at("bare.git"), &format!("lfs/objects/{}/{}/{id}", &id[..2], &id[2..4]), content);
    git_ok(
        &fixture.at(""),
        &["clone", "-q", "--depth=1", &format!("file://{}", slash_first(&fixture.name("bare.git"))), "cut"],
    );

    let git_opens = |at: &str| git_try(Path::new(at), &["rev-parse", "--git-dir"]).ok();
    let led = fixture.name("led");
    let folders = ["work", "work/.git", "bare.git", "linked", "there"].map(there);
    for folder in folders.iter().chain([&led]) {
        fixture.allow(&[]);
        assert_eq!(
            (git_opens(folder), opens_at(Path::new(folder))),
            (!needs, !needs),
            "Git and ours, {folder} without an entry"
        );
        if needs && !folder.ends_with(".git") {
            let said = format!("{:#}", native().open(Path::new(folder)).unwrap_err());
            assert!(said.contains(&format!("{folder} is on another computer")), "{said}");
            assert!(said.ends_with(&format!("\ngit config --global --add safe.directory \"{folder}\"")), "{said}");
        }
        fixture.allow_names(std::slice::from_ref(folder));
        assert_eq!(
            (git_opens(folder), opens_at(Path::new(folder))),
            (true, true),
            "Git and ours, {folder} with its entry"
        );
    }

    // the worktree there of the repository here
    fixture.allow(&[]);
    assert!(fixture.opens("work/.git/worktrees/there"), "by its Git folder");
    let git = native_dated(T0 + 120);
    let location = git.open(&work).unwrap();
    let all = git.worktrees(&location).unwrap();
    let ours = all.iter().find(|worktree| slashes(&worktree.path).ends_with("/there")).expect("it is listed");
    let removed = git.remove_worktree(&location, ours);
    let by_git = git_try(&work, &["worktree", "remove", &there("there2")]);
    println!("EVIDENCE|remove a worktree there|Git {}|ours {removed:?}", by_git.text());
    assert_eq!(removed.is_ok(), by_git.ok(), "{removed:?}, Git: {}", by_git.text());

    // from there without an entry (the settings are those that `git lfs install` makes)
    let with_entries = |names: &[String]| {
        let clean = "clean = git-lfs clean -- %f\n\tsmudge = git-lfs smudge -- %f\n\tprocess = git-lfs filter-process";
        let entries: String = names.iter().map(|name| format!("\tdirectory = {name}\n")).collect();
        set_global(&format!("[filter \"lfs\"]\n\t{clean}\n\trequired = true\n[safe]\n{entries}"));
    };
    with_entries(&[]);
    let cloned = git.clone_repository(&there("bare.git"), &fixture.at("cloned"), &cancel, None).unwrap();
    git.download_large_files(&cloned, None, &cancel).unwrap();
    assert_eq!(read(&fixture.at("cloned"), "a.bin"), content, "the large file comes from there, too");
    git_ok(&fixture.at("pointing"), &["config", "remote.cut.url", &there("cut")]);
    git_ok(&fixture.at("pointing"), &["config", "remote.cut.fetch", "+refs/heads/*:refs/remotes/cut/*"]);
    let pointing = git.open(&fixture.at("pointing")).unwrap();
    let fetched = git.fetch(&pointing, &cancel, None);
    println!("EVIDENCE|fetch from a source that is cut off|{fetched:?}");
    fetched.unwrap();

    // and there with one: before that not a byte
    write(&fixture.at("cloned"), "b.bin", "more\n");
    let status = git.status(&cloned).unwrap();
    git.stage(&cloned, &status.changes).unwrap();
    git.commit(&cloned, "three", None, None, &cancel).unwrap();
    let id = "2396099c6c084fa4b9beac9f0d52cf3be9cf8d47040ef127883d532b5790cd74";
    let state = || {
        let object = fixture.at("bare.git").join("lfs/objects").join(&id[..2]).join(&id[2..4]).join(id);
        (git_ok(&fixture.at("bare.git"), &["rev-parse", "main"]), object.is_file())
    };
    let before = state();
    if needs {
        let said = format!("{:#}", git.push(&cloned, "main", None, None).unwrap_err());
        assert!(said.contains(&format!("{} is on another computer", there("bare.git"))), "{said}");
        assert_eq!(state(), before);
    }
    with_entries(&[there("bare.git")]);
    git.push(&cloned, "main", None, None).unwrap();
    let after = state();
    assert!(after.0 != before.0 && after.1 && !before.1, "{before:?}, {after:?}");
}

/// `/C:/x` of `C:/x`, for an address.
fn slash_first(name: &str) -> String {
    format!("{}{name}", if name.starts_with('/') { "" } else { "/" })
}

/// Windows: by the letter of a connected drive a repository needs an entry to be opened, but none for a push to it, as with Git.
/// The letter of a drive that leads to the top of `C:` through a share (`net use S: \\localhost\C$`) is in the variable.
#[cfg(windows)]
#[test]
fn a_push_by_the_letter_of_a_connected_drive_needs_no_entry() {
    let Some(letter) =
        std::env::var("SIMPLE_GIT_DESKTOP_TEST_CONNECTED_DRIVE").ok().filter(|letter| letter.ends_with(':'))
    else {
        return common::not_run("a push by a connected drive: SIMPLE_GIT_DESKTOP_TEST_CONNECTED_DRIVE names none");
    };
    let fixture = Fixture::new("again_letter");
    everything_is_anothers(false);
    let bare = format!("{letter}{}", &fixture.name("bare.git")[2..]);
    assert!(Path::new(&bare).is_dir(), "{bare}");
    fixture.allow(&[]);
    let git_opens = git_try(Path::new(&bare), &["rev-parse", "--git-dir"]).ok();
    assert_eq!((git_opens, opens_at(Path::new(&bare))), (false, false), "Git and ours, without an entry");
    let work = fixture.at("work");
    let main = || git_ok(&fixture.at("bare.git"), &["rev-parse", "main"]);
    git_dated_ok(&work, T0 + 60, &["commit", "-q", "--allow-empty", "-m", "two"]);
    git_ok(&work, &["push", "-q", &bare, "main"]);
    assert_eq!(main(), git_ok(&work, &["rev-parse", "main"]), "Git's push");
    git_dated_ok(&work, T0 + 120, &["commit", "-q", "--allow-empty", "-m", "three"]);
    git_ok(&work, &["remote", "add", "letter", &bare]);
    let git = native_dated(T0 + 180);
    git.push(&git.open(&work).unwrap(), "main", Some("letter"), None).unwrap();
    assert_eq!(main(), git_ok(&work, &["rev-parse", "main"]), "our push");
}

/// Windows: a link here to a folder on another computer needs an entry, too. One for the link or for its goal will do.
#[cfg(windows)]
#[test]
fn a_link_to_another_computer_needs_an_entry() {
    let fixture = Fixture::new("again_network_link");
    everything_is_anothers(false);
    let network = fixture.on_the_network();
    if !Path::new(&format!("{network}/work")).is_dir() {
        return common::not_run(&format!("a link to another computer: {network} can't be reached"));
    }
    if let Err(error) =
        std::os::windows::fs::symlink_dir(format!("{network}/work").replace('/', "\\"), fixture.at("link"))
    {
        return common::not_run(&format!("a link to another computer: no link can be made ({error})"));
    }
    let mut wrong = Vec::new();
    for (what, entries, is_opened) in [
        ("no entry", vec![], false),
        ("the link", vec![fixture.name("link")], true),
        ("the folder there", vec![format!("{network}/work")], true),
    ] {
        fixture.allow_names(&entries);
        for way in ["link", "link/below"] {
            let git = git_try(&fixture.at(way), &["rev-parse", "--git-dir"]);
            let ours = native().open(&fixture.at(way));
            if (git.ok(), ours.is_ok()) != (is_opened, is_opened) {
                wrong.push(format!("{way}, {what}: Git {}, ours {ours:?}", git.text()));
            }
        }
    }
    // By its Git folder a worktree here that is allowed is opened, and none on another computer.
    let there = format!("{network}/linked").replace('/', "\\");
    std::os::windows::fs::symlink_dir(there, fixture.at("link2")).unwrap();
    everything_is_anothers(true);
    for (name, is_opened) in [("linked", true), ("link2", false)] {
        if leads_away(&fixture.name(name)) == is_opened {
            wrong.push(format!("the way to {name}: another computer: {is_opened}"));
        }
        std::fs::write(fixture.at("work/.git/worktrees/linked/gitdir"), format!("{}/.git\n", fixture.name(name)))
            .unwrap();
        fixture.allow(&[name]);
        if fixture.opens("work/.git/worktrees/linked") != is_opened {
            wrong.push(format!("the Git folder whose worktree is {name}: not {is_opened}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_name_says_which_computer_it_is_on() {
    let letter = |sign: u8| std::ffi::c_int::from(sign);
    for (name, place) in [
        ("//host/share/x/", 1),
        (r"\\host\share\x", 1),
        ("//192.0.2.1/share/", 1),
        ("//localhost/C$/x/", 1),
        ("//?/UNC/host/share/x/", 1),
        (r"\\?\UNC\host\share\x", 1),
        ("//?/unc/host/share/x/", 1),
        ("//wsl.localhost/x/", 1),
        // devices: some of them lead to another computer, too
        ("//?/GLOBALROOT/Device/Mup/host/share/x", 1),
        ("//./pipe/x", 1),
        ("//?/", 1),
        ("//", 1),
        ("//?/Volume{0d5bd0c1-0000-0000-0000-100000000000}/x/", 0),
        (r"\\?\volume{0d5bd0c1-0000-0000-0000-100000000000}\x", 0),
        ("C:/x/", letter(b'C')),
        (r"s:\x", letter(b's')),
        ("//?/C:/x/", letter(b'C')),
        (r"\\?\S:\x", letter(b'S')),
        ("/x", 0),
        ("x/y", 0),
        ("Volume{1}/x", 0),
        ("C", 0),
        ("", 0),
    ] {
        let text = std::ffi::CString::new(name).unwrap();
        // SAFETY: a text with its end, which is only read
        assert_eq!(unsafe { git_repository__place_of(text.as_ptr()) }, place, "{name}");
    }
}

/// Each part of a name is looked at by itself. (Here the folder "on another computer" is one of the test's own by a name with two
/// slashes.)
#[cfg(unix)]
#[test]
fn each_part_of_a_name_is_looked_at_by_itself() {
    let fixture = Fixture::new("again_way");
    let work = fixture.name("work");
    for (link, goal) in [
        ("away", format!("/{work}")),
        ("long", format!("//?/UNC{work}")),
        ("beside", "work".to_string()),
        ("full", work.clone()),
        ("above", "./work/../beside/below".to_string()),
        ("work/up", "../linked".to_string()),
        ("chain", "full/up".to_string()),
        ("late", "chain/../away".to_string()),
        ("round", "round".to_string()),
        ("nowhere", "missing".to_string()),
    ] {
        std::os::unix::fs::symlink(goal, fixture.at(link)).unwrap();
    }
    std::fs::create_dir(fixture.at("dot.")).unwrap();
    for (name, wanted) in [
        ("", false),
        ("work", false),
        ("work/", false),
        ("work/.git", false),
        ("linked/.git", false),
        ("work/below/../.git", false),
        ("beside/.git", false),
        ("full/below/file", false),
        ("above/file", false),
        ("chain/.git", false),
        ("away", true),
        ("away/.git", true),
        ("long/.git", true),
        ("late/below", true),
        ("round/.git", true),
        ("nowhere", true),
        ("work/missing", true),
        ("dot.", true),
    ] {
        assert_eq!(leads_away(&fixture.name(name)), wanted, "{name}");
    }
    assert!(fixture.at("away/.git").is_dir() && leads_away(&format!("/{work}")) && leads_away("work"));
}

/// Windows, as Git 2.56.1 for Windows does it: what is made in a folder on another computer is made without an entry, and only
/// the next one who opens it needs one. The name is that of the share, and that of a connected drive (see above for the variable).
/// Elsewhere all of it goes, and the names of the test's own folder are used.
#[test]
fn what_is_made_on_another_computer_needs_no_entry() {
    let fixture = Fixture::new("again_network_made");
    everything_is_anothers(false);
    let network = fixture.on_the_network();
    let mut places = vec![network.clone()];
    if let Some(letter) = std::env::var("SIMPLE_GIT_DESKTOP_TEST_CONNECTED_DRIVE").ok().filter(|_| cfg!(windows)) {
        places.push(format!("{letter}{}", &fixture.root[2..]));
    }
    let (needs, cancel) = (cfg!(windows), Cancel::new());
    for (number, place) in places.iter().enumerate() {
        if !Path::new(place).join("work").is_dir() {
            return common::not_run(&format!("a folder on another computer: {place} can't be reached"));
        }
        let folder = |name: &str| PathBuf::from(format!("{place}/{name}{number}"));
        let opened = |folder: &Path| (git_try(folder, &["rev-parse", "--git-dir"]).ok(), native().open(folder).is_ok());
        fixture.allow(&[]);
        let git = native_dated(T0 + 60);

        git.initialize(&folder("new")).unwrap();
        git.clone_repository(&fixture.name("bare.git"), &folder("cloned"), &cancel, None).unwrap();
        assert!(folder("cloned").join("below/file").is_file(), "{place}: a clone has its files");
        let work = git.open(&fixture.at("work")).unwrap();
        for name in ["kept", "gone"] {
            let branch = format!("{name}{number}");
            git.add_worktree(&work, &folder(name), &branch, Some("main"), None, &cancel).unwrap();
        }
        for name in ["new", "cloned", "kept"] {
            assert_eq!(opened(&folder(name)), (!needs, !needs), "Git and ours, the next one who opens {name}, {place}");
        }

        // a worktree there is moved there, seen to be changed, and removed
        let of = |folder: &Path| {
            let end = format!("/{}", folder.file_name().unwrap().to_string_lossy());
            let all = git.worktrees(&work).unwrap();
            all.into_iter().find(|worktree| slashes(&worktree.path).ends_with(&end)).expect("it is listed")
        };
        git.move_worktree(&work, &of(&folder("gone")), &folder("moved")).unwrap();
        write(&folder("moved"), "below/file", "changed\n");
        let said = format!("{:#}", git.remove_worktree(&work, &of(&folder("moved"))).unwrap_err());
        assert!(said.contains("contains modified or untracked files"), "{said}");
        write(&folder("moved"), "below/file", &read(&fixture.at("work"), "below/file"));
        git.remove_worktree(&work, &of(&folder("moved"))).unwrap();
        assert!(!folder("moved").exists() && !folder("gone").exists());

        // with the entry of the folder the clone is worked in, by the name of the entry
        fixture.allow_names(&[slashes(&folder("cloned"))]);
        let cloned = git.open(&folder("cloned")).unwrap();
        write(&folder("cloned"), "b.txt", "b\n");
        let status = git.status(&cloned).unwrap();
        git.stage(&cloned, &status.changes).unwrap();
        git.commit(&cloned, "two", None, None, &cancel).unwrap();
    }
}

/// Nothing that was there before is taken for something that was just made.
#[test]
fn only_a_new_repository_is_a_new_one() {
    let fixture = Fixture::new("again_new");
    everything_is_anothers(false);
    let options = git2::RepositoryInitOptions::new();
    let before = read(&fixture.at("work"), ".git/config");
    let error = git2::AtWork::init(fixture.at("work"), &options).err().expect("it is there");
    assert_eq!(error.code(), ErrorCode::Exists, "{error}");
    assert_eq!(read(&fixture.at("work"), ".git/config"), before);

    let (repo, mut new) = git2::AtWork::init(fixture.at("new"), &options).unwrap();
    assert!(new.moved(fixture.at("work/.git")).is_err(), "it is still at its place");
    let made = repo.path().to_path_buf();
    drop(repo);
    std::fs::rename(made, fixture.at("led.git")).unwrap();
    assert!(new.moved(fixture.at("nothing")).is_err(), "nothing is there");
    new.moved(fixture.at("led.git")).unwrap();

    let work = Repository::open(fixture.at("work")).unwrap();
    assert!(git2::AtWork::worktree(&work, "linked").is_ok());
    for name in ["", ".", "..", "../../..", "linked/..", "other", "linked/../../../../stranger/.git"] {
        assert!(git2::AtWork::worktree(&work, name).is_err(), "{name:?}");
    }
}

/// Whose a repository is, is the first question, and where it is refused the answer comes at once.
#[cfg(unix)]
#[test]
fn the_question_comes_first() {
    let fixture = Fixture::new("again_first");
    let pipe = fixture.at("pipe");
    assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
    git_ok(&fixture.at("work"), &["config", "include.path", pipe.to_str().unwrap()]);
    for way in ["work", "work/.git", "linked", "work/.git/worktrees/linked"] {
        let (tell, told) = std::sync::mpsc::channel();
        let at = fixture.at(way);
        std::thread::spawn(move || tell.send(Repository::open(at).map(drop).map_err(|error| error.code())));
        let answer = told.recv_timeout(std::time::Duration::from_secs(60));
        assert_eq!(answer.expect("no answer in 60 seconds"), Err(ErrorCode::Owner), "{way}");
    }
}

/// The same rows where the system itself names another owner, for one folder at a time (`common/other_owner.c`).
#[cfg(target_os = "linux")]
#[test]
fn where_the_system_names_another_owner() {
    other_owner::again("told_by_the_system", 3);
}

#[cfg(target_os = "linux")]
struct Told(PathBuf);

#[cfg(target_os = "linux")]
impl Told {
    fn new() -> Told {
        Told(other_owner::folder())
    }

    /// (`x/`: the folder with all that is in it)
    fn others(&self, fixture: &Fixture, places: &[&str]) {
        other_owner::others(&places.iter().map(|place| fixture.name(place)).collect::<Vec<_>>());
    }

    /// The files below the folder of the test that `run` opens.
    fn opened(&self, fixture: &Fixture, run: impl FnOnce()) -> Vec<String> {
        let _ = std::fs::remove_file(self.0.join("opened"));
        std::fs::write(self.0.join("top"), &fixture.root).unwrap();
        run();
        std::fs::remove_file(self.0.join("top")).unwrap();
        let mut names: Vec<String> = Vec::new();
        for line in std::fs::read_to_string(self.0.join("opened")).unwrap_or_default().lines() {
            let name = line.strip_prefix(&fixture.root).unwrap().trim_start_matches('/').to_string();
            if !names.contains(&name) {
                names.push(name);
            }
        }
        names
    }
}

/// Which folder has to be ours: the same as for Git, and by a Git folder also the checkout it works on.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "started by where_the_system_names_another_owner"]
fn whose_it_is_told_by_the_system() {
    let (fixture, told) = (Fixture::new("again_whose"), Told::new());
    everything_is_anothers(false);
    let linked = "work/.git/worktrees/linked";
    let modules = "super/.git/modules/sub";
    // (the way, what belongs to another, whether Git opens it, whether we do)
    let rows = [
        ("work", "work", false, false),
        ("work", "work/.git", false, false),
        ("work", "work/.git/config", true, true),
        ("bare.git", "bare.git", false, false),
        ("work/.git", "work/.git", false, false),
        ("work/.git", "work", true, false),
        ("linked", "linked", false, false),
        ("linked", "linked/.git", false, false),
        ("linked", linked, false, false),
        ("linked", "work/.git", true, true),
        ("linked", "work", true, true),
        (linked, linked, false, false),
        (linked, "linked", true, false),
        (linked, "linked/.git", true, false),
        (linked, "work/.git", true, true),
        ("super/sub", "super/sub", false, false),
        ("super/sub", "super/sub/.git", false, false),
        ("super/sub", modules, false, false),
        ("super/sub", "super", true, true),
        (modules, modules, false, false),
        (modules, "super/sub", true, false),
        ("pointing", "pointing", false, false),
        ("pointing", "pointing/.git", false, false),
        ("pointing", "elsewhere.git", false, false),
        ("stranger", "work", true, true),
        ("lent", "work", true, true),
    ];
    let mut wrong = Vec::new();
    for (way, others, by_git, ours) in rows {
        told.others(&fixture, &[others]);
        let git = git_try(&fixture.at(way), &["rev-parse", "--git-dir"]);
        let found = (git.ok(), fixture.opens(way));
        if found != (by_git, ours) {
            wrong.push(format!("{way}, {others} is another's: Git {}, ours {}", found.0, found.1));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Before a repository is refused nothing in it is opened but the `.git` file and `commondir`, as with Git (which also opens
/// `HEAD`).
#[cfg(target_os = "linux")]
#[test]
#[ignore = "started by where_the_system_names_another_owner"]
fn what_comes_first_told_by_the_system() {
    let (fixture, told) = (Fixture::new("again_read"), Told::new());
    everything_is_anothers(false);
    let (linked, modules) = ("work/.git/worktrees/linked", "super/.git/modules/sub");
    let common = format!("{linked}/commondir");
    let rows: [(&str, &[&str], &[&str]); 8] = [
        ("work", &["work"], &[]),
        ("work", &["work/.git"], &[]),
        ("bare.git", &["bare.git"], &[]),
        ("linked", &["linked"], &["linked/.git", &common]),
        ("super/sub", &["super/sub"], &["super/sub/.git"]),
        ("pointing", &["elsewhere.git"], &["pointing/.git"]),
        (modules, &[modules], &[]),
        ("stranger", &["stranger", "stranger/.git"], &[]),
    ];
    for (way, others, read) in rows {
        told.others(&fixture, others);
        let opened = told.opened(&fixture, || assert!(!fixture.opens(way), "{way}"));
        assert_eq!(opened, read, "{way}");
        let git = told.opened(&fixture, || assert!(!git_try(&fixture.at(way), &["rev-parse", "--git-dir"]).ok()));
        let git: Vec<&String> = git.iter().filter(|name| !name.ends_with("HEAD")).collect();
        assert_eq!(git.len(), read.len(), "Git, {way}: {git:?}");
    }
    // Of a linked worktree's Git folder also `gitdir` is read when it is not ours, for the name of its checkout; and the `.git`
    // file there, which has to lead back.
    told.others(&fixture, &[linked]);
    let opened = told.opened(&fixture, || assert!(!fixture.opens(linked)));
    assert_eq!(opened, [&common, &format!("{linked}/gitdir"), "linked/.git"]);
    // The premise: with an entry the settings are read.
    fixture.allow(&["work"]);
    told.others(&fixture, &["work"]);
    let opened = told.opened(&fixture, || assert!(fixture.opens("work")));
    assert!(opened.contains(&"work/.git/config".to_string()), "{opened:?}");
}

/// A disk that gives every new file to another user, as a server with users of its own or a stick can: Git makes, moves and removes
/// what is there without an entry, and only the next one who opens it needs one. So do we.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "started by where_the_system_names_another_owner"]
fn what_is_made_told_by_the_system() {
    let (fixture, told, cancel) = (Fixture::new("again_made"), Told::new(), Cancel::new());
    everything_is_anothers(false);
    std::fs::create_dir(fixture.at("disk")).unwrap();
    told.others(&fixture, &["disk/"]);
    let git = native_dated(T0 + 60);
    let port = renaming::renaming_server(&fixture.at("bare.git"), &[]);
    let (file, server) = (format!("file://{}", fixture.name("bare.git")), format!("git://127.0.0.1:{port}/bare.git"));
    let opened = |name: &str| {
        let by_git = git_try(&fixture.at(name), &["rev-parse", "--git-dir"]);
        assert!(by_git.ok() || by_git.stderr.contains("dubious ownership"), "{name}: {}", by_git.text());
        let ours = git.open(&fixture.at(name)).map(drop).map_err(|error| format!("{error:#}"));
        assert!(ours.as_ref().err().is_none_or(|why| why.contains("another user")), "{name}: {ours:?}");
        (by_git.ok(), ours.is_ok())
    };

    // a new repository, and clones from a folder and from a server
    git_ok(&fixture.at(""), &["init", "-q", "disk/new-git"]);
    git.initialize(&fixture.at("disk/new")).unwrap();
    for (name, from) in [("file", &file), ("server", &server)] {
        git_ok(&fixture.at(""), &["clone", "-q", from, &format!("disk/{name}-git")]);
        git.clone_repository(from, &fixture.at(&format!("disk/{name}")), &cancel, None).unwrap();
        assert_eq!(read(&fixture.at(&format!("disk/{name}")), "below/file"), "one\n");
    }
    for name in ["new", "file", "server"] {
        for name in [format!("disk/{name}-git"), format!("disk/{name}")] {
            assert_eq!(opened(&name), (false, false), "the next one who opens {name}");
        }
    }

    // `init` again goes over one with Git; ours is refused as an opening is, and changes nothing
    git_ok(&fixture.at(""), &["init", "-q", "disk/new-git"]);
    let there = || {
        let names = std::fs::read_dir(fixture.at("disk/new/.git")).unwrap().flatten().map(|entry| entry.file_name());
        let mut names: Vec<_> = names.collect();
        names.sort();
        (read(&fixture.at("disk/new"), ".git/config"), names)
    };
    let before = there();
    let said = format!("{:#}", git.initialize(&fixture.at("disk/new")).unwrap_err());
    assert!(said.contains("another user"), "{said}");
    assert_eq!(there(), before);

    // worktrees there of a repository here, and of one there that has its entry
    for (number, main) in ["work", "disk/file"].into_iter().enumerate() {
        fixture.allow(&[main]);
        let home = fixture.at(main);
        let location = git.open(&home).unwrap();
        let place = |name: &str| fixture.name(&format!("disk/{name}{number}"));
        let by_git = |args: &[&str]| git_ok(&home, &[&["worktree"], args].concat());
        by_git(&["add", "-q", "-b", &format!("git{number}"), &place("git")]);
        let branch = format!("ours{number}");
        git.add_worktree(&location, Path::new(&place("ours")), &branch, Some("main"), None, &cancel).unwrap();
        for name in ["git", "ours"] {
            assert_eq!(read(Path::new(&place(name)), "below/file"), "one\n");
            assert_eq!(
                opened(&format!("disk/{name}{number}")),
                (false, false),
                "the next one who opens {name}, {main}"
            );
        }
        let listed = |name: &str| {
            let all = git.worktrees(&location).unwrap();
            all.into_iter().find(|worktree| slashes(&worktree.path) == place(name))
        };
        by_git(&["move", &place("git"), &place("git-moved")]);
        git.move_worktree(&location, &listed("ours").unwrap(), Path::new(&place("moved"))).unwrap();
        // (one that was changed is seen to be)
        for name in ["git-moved", "moved"] {
            write(Path::new(&place(name)), "below/file", "two\n");
        }
        let git_said = git_try(&home, &["worktree", "remove", &place("git-moved")]);
        assert!(git_said.stderr.contains("contains modified or untracked files"), "{}", git_said.text());
        let said = format!("{:#}", git.remove_worktree(&location, &listed("moved").unwrap()).unwrap_err());
        assert!(said.contains("contains modified or untracked files"), "{said}");
        for name in ["git-moved", "moved"] {
            write(Path::new(&place(name)), "below/file", "one\n");
        }
        by_git(&["remove", &place("git-moved")]);
        git.remove_worktree(&location, &listed("moved").unwrap()).unwrap();
        for name in ["git", "ours", "git-moved", "moved"] {
            assert!(!Path::new(&place(name)).exists() && listed(name).is_none(), "{name}, {main}");
        }
    }

    // a submodule there needs the entry of its own folder
    fixture.allow(&[]);
    git.clone_repository(&fixture.name("super"), &fixture.at("disk/super"), &cancel, None).unwrap();
    fixture.allow(&["disk/super"]);
    let location = git.open(&fixture.at("disk/super")).unwrap();
    let fill = || git.initialize_submodules(&location, &["sub".to_string()], None, &cancel);
    let said = format!("{:#}", fill().unwrap_err());
    assert!(said.contains(&fixture.name("disk/super/sub")), "{said}");
    assert_eq!(
        std::fs::read_dir(fixture.at("disk/super/sub")).unwrap().count(),
        0,
        "what was made for it is taken back"
    );
    assert!(!fixture.at("disk/super/.git/modules/sub").exists());
    fixture.allow(&["disk/super", "disk/super/sub"]);
    fill().unwrap();
    assert_eq!(read(&fixture.at("disk/super/sub"), "below/file"), "one\n");
}
