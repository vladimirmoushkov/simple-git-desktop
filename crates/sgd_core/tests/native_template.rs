//! The template folder of a new repository (`GIT_TEMPLATE_DIR`, `init.templateDir`) against Git: what `init`, an `init` in
//! a repository that is there already, and a clone take from it. (Submodules, and the modes with each umask and value of
//! `core.sharedRepository`: tests/native_shared_repository.rs.)

mod common;

use sgd_core::{Cancel, Git};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

/// The engine reads one file of the person's settings for as long as the process lives: one test at a time writes it.
fn settings(text: &str) -> (MutexGuard<'static, ()>, PathBuf) {
    static TURN: Mutex<()> = Mutex::new(());
    static FOLDER: OnceLock<common::Sandbox> = OnceLock::new();
    let turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let file = FOLDER.get_or_init(|| common::Sandbox::new("template_settings")).path(&["global"]);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    set(&file, text);
    (turn, file)
}

fn set(global: &Path, text: &str) {
    std::fs::write(global, format!("[init]\n\tdefaultBranch = main\n{text}")).unwrap();
}

fn slashes(path: &Path) -> String {
    path.to_str().unwrap().replace('\\', "/")
}

struct Side {
    ours: bool,
    place: PathBuf,
    global: PathBuf,
    variable: Option<String>,
}

impl Side {
    fn git(&self, folder: &Path, args: &[&str]) -> Result<String, String> {
        let mut command = common::command();
        command.current_dir(folder).env("GIT_CONFIG_GLOBAL", &self.global).env_remove("GIT_TEMPLATE_DIR");
        command.envs(self.variable.iter().map(|value| ("GIT_TEMPLATE_DIR", value)));
        let done = command.args(args).output().unwrap();
        let said = String::from_utf8_lossy(&[done.stdout, done.stderr].concat()).into_owned();
        if done.status.success() { Ok(said) } else { Err(said) }
    }

    fn engine(&self) -> Git {
        let mut variables = vec![
            ("GIT_CONFIG_GLOBAL".to_string(), self.global.display().to_string()),
            ("GIT_CONFIG_NOSYSTEM".to_string(), "1".to_string()),
        ];
        variables.extend(self.variable.iter().map(|value| ("GIT_TEMPLATE_DIR".to_string(), value.clone())));
        Git::native(variables)
    }

    fn init(&self, name: &str) -> Result<(), String> {
        if !self.ours {
            return self.git(&self.place, &["init", "-q", name]).map(drop);
        }
        let made = sgd_core::native_write::init::init(&self.engine(), &self.place.join(name), "main");
        made.map(drop).map_err(|error| format!("{error:#}"))
    }

    fn clone(&self, from: &Path, name: &str) -> Result<(), String> {
        if !self.ours {
            return self.git(&self.place, &["clone", "-q", &slashes(from), name]).map(drop);
        }
        let made = self.engine().clone_repository(&slashes(from), &self.place.join(name), &Cancel::new(), None);
        made.map(drop).map_err(|error| format!("{error:#}"))
    }
}

/// What `work` answers for Git and for the engine, each in an empty folder.
fn both<T>(sandbox: &common::Sandbox, global: &Path, variable: Option<&str>, work: impl Fn(&Side) -> T) -> [T; 2] {
    [false, true].map(|ours| {
        let place = sandbox.path(&[if ours { "ours" } else { "git" }]);
        let _ = std::fs::remove_dir_all(&place);
        std::fs::create_dir_all(&place).unwrap();
        work(&Side { ours, place, global: global.to_path_buf(), variable: variable.map(str::to_string) })
    })
}

/// Everything below `git_dir` that can come from a template, one line each: name, kind, mode and content. (The folders
/// `hooks` and `info` are made by the engine always, by Git with the template: they count when something is in them.)
fn brought(git_dir: &Path) -> Vec<String> {
    fn walk(folder: &Path, top: &Path, found: &mut Vec<String>) {
        for entry in std::fs::read_dir(folder).unwrap().map(Result::unwrap) {
            let path = entry.path();
            let name = slashes(path.strip_prefix(top).unwrap());
            if ["objects", "refs", "logs", "HEAD", "config", "index", "packed-refs", "worktrees"]
                .contains(&name.as_str())
            {
                continue;
            }
            let meta = path.symlink_metadata().unwrap();
            let kind = if meta.is_dir() {
                if ["hooks", "info"].contains(&name.as_str()) && std::fs::read_dir(&path).unwrap().next().is_none() {
                    continue;
                }
                walk(&path, top, found);
                "folder".to_string()
            } else if meta.is_symlink() {
                format!("link to {}", std::fs::read_link(&path).unwrap().display())
            } else if meta.is_file() {
                format!("file {:?}", String::from_utf8_lossy(&std::fs::read(&path).unwrap()))
            } else {
                "something else".to_string()
            };
            #[cfg(unix)]
            let kind = format!("{:o} {kind}", std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o7777);
            found.push(format!("{name}: {kind}"));
        }
    }
    let mut found = Vec::new();
    walk(git_dir, git_dir, &mut found);
    found.sort();
    found
}

fn write(folder: &Path, name: &str, text: &str) {
    let file = folder.join(name);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, text).unwrap();
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
}

/// Its own name begins with a dot, as people's do; that does not count.
fn template(sandbox: &common::Sandbox) -> PathBuf {
    let folder = sandbox.path(&[".git-template"]);
    for name in
        ["description", "hooks/post-merge", "own/a", "own/deep/b", ".top", "own/.below", ".folder/f", "own/.folder/f"]
    {
        write(&folder, name, &format!("{name}\n"));
    }
    for name in ["empty", "own/none/in/it", ".nothing"] {
        std::fs::create_dir_all(folder.join(name)).unwrap();
    }
    #[cfg(unix)]
    {
        for (name, mode) in [("hooks/post-merge", 0o644), ("own/a", 0o601), ("own/deep/b", 0o400), ("own/deep", 0o700)]
        {
            set_mode(&folder.join(name), mode);
        }
        for (name, to) in [("link", "own/a"), ("own/broken", "nowhere"), ("to-folder", "own")] {
            std::os::unix::fs::symlink(to, folder.join(name)).unwrap();
        }
        unsafe extern "C" {
            fn mkfifo(path: *const std::ffi::c_char, mode: std::ffi::c_uint) -> std::ffi::c_int;
        }
        let pipe = std::ffi::CString::new(folder.join("own").join("pipe").to_str().unwrap()).unwrap();
        // SAFETY: a path that ends with a zero and lives for the call.
        assert_eq!(unsafe { mkfifo(pipe.as_ptr(), 0o644) }, 0);
    }
    folder
}

fn source(sandbox: &common::Sandbox) -> PathBuf {
    let folder = sandbox.init("source");
    sandbox.write(&folder, "f", "f\n");
    sandbox.commit(&folder, "a commit");
    folder
}

#[test]
fn a_new_repository_gets_from_the_template_what_git_takes() {
    let sandbox = common::Sandbox::new("template_all");
    let source = source(&sandbox);
    let (_turn, global) = settings(&format!("\ttemplateDir = {}\n", slashes(&template(&sandbox))));
    let made = |side: &Side| {
        side.init("made").unwrap();
        side.clone(&source, "cloned").unwrap();
        ["made", "cloned"].map(|name| brought(&side.place.join(name).join(".git")))
    };
    let [theirs, ours] = both(&sandbox, &global, None, made);
    assert!(theirs.iter().all(|found| found.len() > 8), "{theirs:#?}");
    assert!(!format!("{theirs:?}").contains("/."), "the premise about Git: {theirs:#?}");
    assert_eq!(theirs, ours);
}

/// Without a template folder nothing comes from the Git that is installed on this computer.
#[test]
fn without_a_template_folder_the_built_in_one_is_used() {
    let sandbox = common::Sandbox::new("template_none");
    let source = source(&sandbox);
    let (_turn, global) = settings("");
    let [_, ours] = both(&sandbox, &global, None, |side| {
        side.init("made").unwrap();
        side.clone(&source, "cloned").unwrap();
        ["made", "cloned"].map(|name| {
            let lines = brought(&side.place.join(name).join(".git"));
            let mut names: Vec<_> = lines.iter().map(|line| line.split(':').next().unwrap().to_string()).collect();
            names.sort();
            names
        })
    });
    let built_in = ["description", "hooks", "hooks/README.sample", "info", "info/exclude"];
    assert_eq!(ours, [built_in, built_in]);
}

#[test]
fn init_in_a_repository_that_is_there_adds_what_is_missing_and_changes_nothing() {
    let sandbox = common::Sandbox::new("template_again");
    let first = template(&sandbox);
    let second = sandbox.path(&["second"]);
    for name in ["description", "own/a", "own/added", "new/f", "new/none/f"] {
        write(&second, name, "of the second\n");
    }
    let (_turn, global) = settings("");
    for shared in ["umask", "group"] {
        let [theirs, ours] = both(&sandbox, &global, None, |side| {
            let git_dir = side.place.join("r").join(".git");
            set(&global, &format!("\ttemplateDir = {}\n", slashes(&first)));
            side.init("r").unwrap();
            std::fs::write(git_dir.join("description"), "mine\n").unwrap();
            set(&global, &format!("\ttemplateDir = {}\n", slashes(&second)));
            let folder = side.place.join("r");
            side.git(&folder, &["config", "core.sharedRepository", shared]).unwrap();
            let who = ["-c", "user.name=a", "-c", "user.email=a@example.invalid"];
            side.git(&folder, &[&who[..], &["commit", "-q", "--allow-empty", "-m", "x"]].concat()).unwrap();
            side.git(&folder, &["worktree", "add", "-q", "../linked"]).unwrap();
            side.init("r").unwrap();
            let after = brought(&git_dir);
            // (what a linked worktree is given goes into the folder of all)
            write(&second, "for-linked", "x\n");
            side.init("linked").unwrap();
            std::fs::remove_file(second.join("for-linked")).unwrap();
            (after, brought(&git_dir))
        });
        assert!(theirs.0.iter().any(|line| line.contains("mine")), "{theirs:#?}");
        assert!(theirs.0.iter().any(|line| line.contains("own/added")), "{theirs:#?}");
        assert!(theirs.1.iter().any(|line| line.contains("for-linked")), "{theirs:#?}");
        assert_eq!(theirs, ours, "{shared}");
    }
}

/// The variable comes before the setting, also when it is empty; an empty name asks for no files, and a folder that is not
/// there (or is a file) brings none.
#[test]
fn the_template_is_the_one_that_git_finds() {
    let sandbox = common::Sandbox::new("template_named");
    let source = source(&sandbox);
    let [one, two, none] = ["one", "two", "not-there"].map(|name| sandbox.path(&[name]));
    write(&one, "from-one", "x\n");
    write(&two, "from-two", "x\n");
    let [one, two, none] = [one, two, none].map(|path| slashes(&path));
    let file = format!("{one}/from-one");
    for (variable, setting, what) in [
        (None, one.as_str(), "from-one"),
        (Some(two.as_str()), one.as_str(), "from-two"),
        (Some(""), one.as_str(), ""),
        (None, "", ""),
        (None, none.as_str(), ""),
        (Some(none.as_str()), one.as_str(), ""),
        (None, file.as_str(), ""),
    ] {
        let (_turn, global) = settings(&format!("\ttemplateDir = \"{setting}\"\n"));
        let [theirs, ours] = both(&sandbox, &global, variable, |side| {
            side.init("made").unwrap();
            side.clone(&source, "cloned").unwrap();
            ["made", "cloned"].map(|name| brought(&side.place.join(name).join(".git")))
        });
        assert_eq!(theirs, ours, "{variable:?}, {setting}");
        assert!(
            ours.iter().all(|found| found.len() == usize::from(!what.is_empty())),
            "{variable:?}, {setting}: {ours:?}"
        );
        assert!(ours.concat().iter().all(|line| line.starts_with(what)), "{variable:?}, {setting}: {ours:?}");
    }
    // (a path that is not absolute begins at the new repository's folder)
    let (_turn, global) = settings("\ttemplateDir = near\n");
    let [theirs, ours] = both(&sandbox, &global, None, |side| {
        write(&side.place.join("r"), "near/found", "x\n");
        side.init("r").unwrap();
        brought(&side.place.join("r").join(".git"))
    });
    assert_eq!(theirs.len(), 1, "{theirs:?}");
    assert_eq!(theirs, ours);
}

#[test]
fn a_template_with_a_head_and_settings_of_its_own_counts_as_with_git() {
    let sandbox = common::Sandbox::new("template_head");
    let folder = sandbox.path(&["own"]);
    let (_turn, global) = settings(&format!("\ttemplateDir = {}\n", slashes(&folder)));
    for version in ["0", "9"] {
        write(&folder, "HEAD", "ref: refs/heads/theirs\n");
        write(&folder, "file", "x\n");
        write(
            &folder,
            "config",
            &format!("[core]\n\trepositoryFormatVersion = {version}\n\tbare = true\n[a]\n\tb = c\n"),
        );
        let [theirs, ours] = both(&sandbox, &global, None, |side| {
            side.init("r").unwrap();
            let folder = side.place.join("r");
            let asked = ["core.bare", "core.repositoryformatversion", "a.b"]
                .map(|name| side.git(&folder, &["config", "--local", name]).unwrap_or_default());
            (std::fs::read_to_string(folder.join(".git").join("HEAD")).unwrap(), asked, brought(&folder.join(".git")))
        });
        assert_eq!(theirs.2.len(), usize::from(version == "0"), "the premise about Git: {theirs:?}");
        assert_eq!(theirs, ours, "version {version}");
    }
}

/// A `config` of the template that gives no number for the format ends it with the file's name, as with Git; one that
/// gives an unknown format brings nothing.
#[test]
fn a_template_whose_format_cannot_be_read_ends_it_as_with_git() {
    let sandbox = common::Sandbox::new("template_format");
    let source = source(&sandbox);
    let folder = sandbox.path(&["own"]);
    write(&folder, "mark", "x\n");
    let (_turn, global) = settings(&format!("\ttemplateDir = {}\n", slashes(&folder)));
    for (text, goes, brings) in [
        ("[core]\n\trepositoryformatversion = -1\n", true, true),
        ("[core]\n\trepositoryformatversion = 1k\n", true, false),
        ("[core]\n\trepositoryformatversion = 99999999999\n", false, false),
        ("[core]\n\trepositoryformatversion = word\n", false, false),
        ("[core]\n\trepositoryformatversion\n", false, false),
        ("[core\n", false, false),
    ] {
        write(&folder, "config", text);
        let [theirs, ours] = both(&sandbox, &global, None, |side| {
            let said = [side.init("made"), side.clone(&source, "cloned")];
            let marks = ["made", "cloned"].map(|name| side.place.join(name).join(".git").join("mark").is_file());
            (said, marks)
        });
        assert_eq!(theirs.0.each_ref().map(Result::is_ok), [goes; 2], "the premise about Git, {text}: {theirs:?}");
        assert_eq!(theirs.1, [brings; 2], "the premise about Git, {text}: {theirs:?}");
        assert_eq!(ours.0.each_ref().map(Result::is_ok), [goes; 2], "{text}: {ours:?}");
        assert_eq!(ours.1, theirs.1, "{text}: {ours:?}");
        for said in ours.0.iter().filter_map(|said| said.as_ref().err()) {
            assert!(said.contains("config"), "{text}: {said}");
        }
        if !goes {
            for made in ["made", "cloned"] {
                assert!(!sandbox.path(&["ours", made]).join(".git").exists(), "{text}: {made} is half made");
            }
        }
    }
}

/// A file or folder that cannot be read ends it with its name, as with Git, and no half of a repository stays (Git leaves
/// one after `init`). When the whole folder cannot be read it counts as one that is not there.
#[cfg(unix)]
#[test]
fn a_template_that_cannot_be_read_leaves_no_half_of_a_repository() {
    let sandbox = common::Sandbox::new("template_closed");
    let source = source(&sandbox);
    let folder = sandbox.path(&["own"]);
    for name in ["a", "deep/b", "z"] {
        write(&folder, name, "x\n");
    }
    let (_turn, global) = settings(&format!("\ttemplateDir = {}\n", slashes(&folder)));
    for (name, mode) in [("a", 0o644), ("deep", 0o755), ("deep/b", 0o644), ("", 0o755)] {
        let closed = folder.join(name);
        set_mode(&closed, 0);
        if std::fs::read_dir(&closed).is_ok() || std::fs::read(&closed).is_ok() {
            set_mode(&closed, mode);
            println!("NOT RUN: this user may read everything");
            return;
        }
        let answers = both(&sandbox, &global, None, |side| {
            write(&side.place.join("there"), "mine", "x\n");
            [side.init("made/deep"), side.init("there"), side.clone(&source, "cloned")]
        });
        set_mode(&closed, mode);
        for (one, other) in answers[0].iter().zip(&answers[1]) {
            assert_eq!(one.is_ok(), name.is_empty(), "the premise about Git, {name}: {one:?}");
            assert_eq!(one.is_ok(), other.is_ok(), "{name}: Git {one:?}, ours {other:?}");
            if let Err(said) = other {
                assert!(said.contains(&*closed.to_string_lossy()), "{name}: {said}");
            }
        }
        let ours = sandbox.path(&["ours"]);
        for made in ["made", "cloned", "there/.git"] {
            assert_eq!(ours.join(made).exists(), name.is_empty(), "{name}: {made}");
        }
        assert_eq!(std::fs::read_to_string(ours.join("there").join("mine")).unwrap(), "x\n");
    }
}

/// What stands in the place of a template's folder: a file, or a link, which is followed as by Git.
#[test]
fn a_name_that_is_taken_in_the_repository_is_answered_as_by_git() {
    let sandbox = common::Sandbox::new("template_taken");
    let full = sandbox.path(&["full"]);
    write(&full, "hooks/h", "of the template\n");
    write(&full, "hooks/deep/z", "of the template\n");
    let bare = sandbox.path(&["bare"]);
    std::fs::create_dir_all(bare.join("hooks")).unwrap();
    let file = sandbox.path(&["file"]);
    write(&file, "hooks", "of the template\n");
    let (_turn, global) = settings("");
    let taken =
        if cfg!(unix) { &["file", "folder", "to-folder", "to-file", "to-nowhere"][..] } else { &["file", "folder"] };
    let mut answers = std::collections::BTreeSet::new();
    for template in [&full, &bare, &file] {
        for taken in taken {
            let [theirs, ours] = both(&sandbox, &global, None, |side| {
                set(&global, "\ttemplateDir =\n");
                side.init("r").unwrap();
                let (outside, hooks) = (side.place.join("outside"), side.place.join("r").join(".git").join("hooks"));
                write(&outside, "folder/mine", "mine\n");
                write(&outside, "file", "mine\n");
                // (the engine has made it)
                let _ = std::fs::remove_dir(&hooks);
                match *taken {
                    "file" => std::fs::write(&hooks, "mine\n").unwrap(),
                    "folder" => std::fs::create_dir(&hooks).unwrap(),
                    #[cfg(unix)]
                    link => {
                        let to = outside.join(link.strip_prefix("to-").unwrap());
                        std::os::unix::fs::symlink(Path::new("../../outside").join(to.file_name().unwrap()), &hooks)
                            .unwrap();
                    }
                    #[cfg(not(unix))]
                    _ => unreachable!(),
                }
                set(&global, &format!("\ttemplateDir = {}\n", slashes(template)));
                let answer = side.init("r");
                (answer.is_ok(), brought(&side.place.join("r").join(".git")), brought(&outside))
            });
            // (a known difference: macOS makes the folder that such a link names, so Git copies to a place outside the repository)
            if cfg!(target_os = "macos") && *taken == "to-nowhere" && theirs.0 && (!ours.0 || template == &bare) {
                assert_eq!(theirs.1, ours.1);
                assert!(!ours.2.iter().any(|found| found.starts_with("nowhere")), "{:?}", ours.2);
                continue;
            }
            // (and Git refuses there where an empty folder of the template meets a file; on Linux and Windows it goes on, as ours)
            if cfg!(target_os = "macos") && *taken == "file" && template == &bare && !theirs.0 && ours.0 {
                assert_eq!((&theirs.1, &theirs.2), (&ours.1, &ours.2), "nothing is brought, by neither");
                continue;
            }
            assert_eq!(theirs, ours, "{}, {taken}", template.display());
            answers.insert((theirs.0, theirs.2.len()));
        }
    }
    // (refused, taken without a word, and through a link into the folder outside)
    assert!(answers.len() >= if cfg!(unix) { 3 } else { 2 }, "the premise about Git: {answers:?}");
}

/// A template that holds the repository it is copied to: the copy ends, since `.git` is a name that stays out.
#[test]
fn a_template_that_holds_the_new_repository_comes_to_an_end() {
    let sandbox = common::Sandbox::new("template_above");
    let source = source(&sandbox);
    let (_turn, global) = settings("");
    let [theirs, ours] = both(&sandbox, &global, None, |side| {
        write(&side.place, "deep/file", "x\n");
        set(&global, &format!("\ttemplateDir = {}\n", slashes(&side.place)));
        let found = |name: &str| brought(&side.place.join(name).join(".git"));
        // (one below the template, one again, one that is its own template)
        side.init("deep/r").unwrap();
        let first = found("deep/r");
        side.init("deep/r").unwrap();
        let again = found("deep/r");
        set(&global, &format!("\ttemplateDir = {}\n", slashes(&side.place.join("deep"))));
        side.init("deep").unwrap();
        let own = found("deep");
        side.clone(&source, "deep/cloned").unwrap();
        // (Git has made the clone's own folder by then, and copies it, empty; the engine makes it at the end)
        let cloned: Vec<_> = found("deep/cloned").into_iter().filter(|line| !line.starts_with("cloned:")).collect();
        [first, again, own, cloned]
    });
    assert!(theirs[0].iter().any(|line| line.starts_with("deep/r:")), "the premise about Git: {theirs:#?}");
    assert_eq!(theirs, ours);
}

/// The template is the Git folder that the new submodule's own folder is made in. The copy has to end; the engine is
/// alone here, because Git 2.56.1 goes on until the name is too long for the system.
#[test]
fn a_template_that_is_the_git_folder_around_a_submodule_comes_to_an_end() {
    let sandbox = common::Sandbox::new("template_around_submodule");
    let origin = source(&sandbox);
    let (_turn, global) = settings("");
    let place = sandbox.path(&["ours"]);
    std::fs::create_dir_all(&place).unwrap();
    let side = Side { ours: true, place, global: global.clone(), variable: None };
    side.init("main").unwrap();
    let main = side.place.join("main");
    write(&main, ".git/mark", "x\n");
    set(&global, &format!("\ttemplateDir = {}\n[protocol \"file\"]\n\tallow = always\n", slashes(&main.join(".git"))));
    let (git, folder, address) = (side.engine(), main.clone(), slashes(&origin));
    let (tell, told) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let added = git
            .open(&folder)
            .and_then(|there| git.add_submodule(&there, &address, "library", None, None, &Cancel::new()));
        let _ = tell.send(added.map(drop).map_err(|error| format!("{error:#}")));
    });
    told.recv_timeout(std::time::Duration::from_secs(60)).expect("the copy does not end").unwrap();
    let modules = main.join(".git").join("modules");
    assert!(modules.join("library").join("mark").is_file(), "the template was not used");
    let inside = modules.join("library").join("modules");
    let again = std::fs::read_dir(&inside).map(|found| found.map(|entry| entry.unwrap().file_name()).collect());
    assert_eq!(again.unwrap_or_else(|_| Vec::new()), Vec::<std::ffi::OsString>::new(), "the copy went into itself");
}

/// With `core.sparseCheckout` on for every repository, the first checkout of a submodule follows the pattern file that its
/// repository has from the template folder; without one it has every file.
#[test]
fn a_new_submodule_is_laid_out_by_the_patterns_of_the_template() {
    let (_turn, global) = settings("");
    let sandbox = common::Sandbox::new("template_submodule_sparse");
    for (name, patterns, wanted) in [
        ("cone", Some("/*\n!/*/\n/in/\n"), "H in/a.txt\nS out/b.txt\nH top.txt\n"),
        ("none", None, "H in/a.txt\nH out/b.txt\nH top.txt\n"),
    ] {
        let place = sandbox.path(&[name]);
        std::fs::create_dir_all(&place).unwrap();
        set(&global, "[protocol \"file\"]\n\tallow = always\n[user]\n\tname = A\n\temail = a@example.com\n");
        let git = Side { ours: false, place: place.clone(), global: global.clone(), variable: None };
        let run =
            |folder: &Path, args: &[&str]| git.git(folder, args).unwrap_or_else(|said| panic!("{args:?}: {said}"));
        let (lib, base) = (place.join("lib"), place.join("base"));
        for folder in [&lib, &base] {
            std::fs::create_dir_all(folder).unwrap();
            run(folder, &["init", "-q"]);
        }
        for file in ["in/a.txt", "out/b.txt", "top.txt"] {
            std::fs::create_dir_all(lib.join(file).parent().unwrap()).unwrap();
            std::fs::write(lib.join(file), "text\n").unwrap();
        }
        run(&lib, &["add", "."]);
        run(&lib, &["commit", "-qm", "lib"]);
        run(&base, &["submodule", "--quiet", "add", &slashes(&lib), "sub"]);
        run(&base, &["commit", "-qm", "base"]);
        run(&place, &["clone", "-q", "base", "git"]);
        run(&place, &["clone", "-q", "base", "ours"]);
        let template = place.join("template");
        std::fs::create_dir_all(template.join("info")).unwrap();
        if let Some(patterns) = patterns {
            std::fs::write(template.join("info/sparse-checkout"), patterns).unwrap();
        }
        set(
            &global,
            &format!(
                "\ttemplateDir = {}\n[protocol \"file\"]\n\tallow = always\n[core]\n\tsparseCheckout = true\n",
                slashes(&template)
            ),
        );
        run(&place.join("git"), &["submodule", "--quiet", "update", "--init", "--", "sub"]);
        let engine = Side { ours: true, place: place.clone(), global: global.clone(), variable: None }.engine();
        let at = engine.open(&place.join("ours")).unwrap();
        let left_out = engine.initialize_submodules(&at, &["sub".to_string()], None, &Cancel::new()).unwrap();
        assert!(left_out.is_empty(), "{left_out:?}");
        for side in ["git", "ours"] {
            let sub = place.join(side).join("sub");
            assert_eq!(run(&sub, &["ls-files", "-t"]), wanted, "{name}, {side}");
            assert_eq!(sub.join("out/b.txt").exists(), patterns.is_none(), "{name}, {side}");
            assert_eq!(run(&sub, &["status", "--porcelain"]), "", "{name}, {side}");
            assert_eq!(run(&place.join(side), &["status", "--porcelain"]), "", "{name}, {side}");
        }
    }
}
