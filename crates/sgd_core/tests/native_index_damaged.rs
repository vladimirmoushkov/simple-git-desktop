//! An index that is damaged, or of a kind that is not read: the status and the writes refuse it, change nothing and say what
//! helps, and that does help.

mod common;

use common::{Sandbox, run};
use sgd_core::Cancel;
use std::path::Path;

/// (a submodule is served from a folder)
fn begin() {
    common::begin_with("[protocol \"file\"]\n\tallow = always\n");
}

/// The exit code of Git and all it said.
fn git(repo: &Path, arguments: &[&str]) -> (Option<i32>, String) {
    let quiet = ["-c", "advice.sparseIndexExpanded=false"];
    let done = common::command().current_dir(repo).args(quiet).args(arguments).output().unwrap();
    let said = [done.stdout, done.stderr].concat();
    (done.status.code(), String::from_utf8_lossy(&said).into_owned())
}

#[test]
fn a_damaged_index_is_refused_with_what_helps() {
    begin();
    let sandbox = Sandbox::new("index_damaged");
    for (format, sum) in [("sha1", 20), ("sha256", 32)] {
        type Damage = Box<dyn Fn(&mut Vec<u8>)>;
        let at = |place: usize| -> Damage { Box::new(move |bytes| bytes[place] ^= 1) };
        let cut = |keep: usize| -> Damage { Box::new(move |bytes| bytes.truncate(keep)) };
        // (what is damaged, how, whether what is staged can be kept, whether it is right afterwards)
        let damages: [(&str, Damage, bool, bool); 8] = [
            ("checksum", Box::new(|bytes| *bytes.last_mut().unwrap() ^= 1), true, true),
            ("time of an entry", at(12 + 3), true, true),
            ("id of an entry", at(12 + 40 + 3), true, false),
            ("number of entries", at(8 + 3), false, false),
            ("signature", at(0), false, false),
            ("empty", cut(0), false, false),
            ("cut in the header", cut(10), false, false),
            ("cut in an entry", cut(12 + 40 + sum), false, false),
        ];
        for (what, damage, kept, whole) in damages {
            let what = format!("{format}, {what}");
            let repo = sandbox.path(&[&what.replace([',', ' '], "-")]);
            std::fs::create_dir_all(&repo).unwrap();
            run(&repo, &["init", "-q", "-b", "main", &format!("--object-format={format}")]);
            for name in ["a", "b", "c"] {
                sandbox.write(&repo, name, name);
            }
            run(&repo, &["add", "-A"]);
            run(&repo, &["commit", "-qm", "first"]);
            sandbox.write(&repo, "b", "staged");
            run(&repo, &["add", "b"]);
            let engine = common::native([]);
            let location = engine.open(&repo).unwrap();
            sandbox.write(&repo, "c", "to stage");
            let staged = run(&repo, &["ls-files", "--stage"]);
            let changes: Vec<_> =
                engine.status(&location).unwrap().changes.into_iter().filter(|change| change.path == "c").collect();
            assert_eq!(changes.len(), 1, "the fixture");
            let index = repo.join(".git/index");
            let mut bytes = std::fs::read(&index).unwrap();
            damage(&mut bytes);
            std::fs::write(&index, &bytes).unwrap();

            // (another program object: this one has read the index before)
            let status = common::native([]).status(&location).expect_err(&what).to_string();
            let stage = engine.stage(&location, &changes).expect_err(&what).to_string();
            assert!(stage.contains("nothing was changed"), "{what}: {stage}");
            assert_eq!(std::fs::read(&index).unwrap(), bytes, "{what}: the index is as it was");
            assert!(!repo.join(".git/index.lock").exists(), "{what}");

            let (code, said) = git(&repo, &["--no-optional-locks", "status", "--porcelain"]);
            // (cut in an entry, Git takes the rest of the file for entries: it lists `a` as renamed to `./`)
            let nonsense = said.contains("a -> ./");
            assert_eq!(code == Some(0) && !nonsense, kept, "{what}, Git: {code:?} {said}");
            for refusal in [&status, &stage] {
                assert_eq!(refusal.contains("`git update-index --force-write-index`"), kept, "{what}: {refusal}");
                assert_eq!(refusal.contains("`git diff --cached`"), kept, "{what}: {refusal}");
                assert_eq!(refusal.contains("run `git reset`"), !kept, "{what}: {refusal}");
            }
            // what the refusal says is done
            if kept {
                run(&repo, &["update-index", "--force-write-index"]);
                assert_eq!(run(&repo, &["ls-files", "--stage"]) == staged, whole, "{what}");
            } else {
                std::fs::remove_file(&index).unwrap();
                git(&repo, &["reset"]);
            }
            for (name, text) in [("a", "a"), ("b", "staged"), ("c", "to stage")] {
                assert_eq!(std::fs::read_to_string(repo.join(name)).unwrap(), text, "{what}");
            }
            engine.stage(&location, &changes).unwrap_or_else(|error| panic!("{what}: {error}"));
            run(&repo, &["diff", "--exit-code", "--", "c"]);
        }
    }
}

/// A large index, whose checksum is computed on a second thread, is refused in the words of a small one, whatever is damaged.
#[test]
fn a_large_damaged_index_is_refused_in_the_words_of_a_small_one() {
    begin();
    const LARGE: usize = 15_000;
    let sandbox = Sandbox::new("index_damaged_large");
    for format in ["sha1", "sha256"] {
        type Damage = fn(&mut Vec<u8>);
        let damages: [(&str, Damage); 5] = [
            ("the checksum", |bytes| *bytes.last_mut().unwrap() ^= 1),
            ("the time of an entry", |bytes| bytes[12 + 3] ^= 1),
            ("the number of entries, and so the checksum", |bytes| bytes[8] = 1),
            ("the version, and so the checksum", |bytes| bytes[7] = 9),
            ("half of it", |bytes| bytes.truncate(bytes.len() / 2)),
        ];
        let said = [3, LARGE].map(|entries| {
            let repo = sandbox.path(&[&format!("{format}-{entries}")]);
            std::fs::create_dir_all(&repo).unwrap();
            run(&repo, &["init", "-q", "-b", "main", &format!("--object-format={format}")]);
            sandbox.write(&repo, "a", "a");
            run(&repo, &["add", "a"]);
            let id = run(&repo, &["rev-parse", ":a"]);
            let line = |at: usize| format!("100644 {}\tfolder{}/file-{at:06}\n", id.trim(), at % 9);
            common::run_input(&repo, &(0..entries).map(line).collect::<String>(), &["update-index", "--index-info"]);
            let index = repo.join(".git/index");
            let whole = std::fs::read(&index).unwrap();
            assert_eq!(whole.len() > 1 << 20, entries == LARGE, "{}", whole.len());
            let engine = common::native([]);
            let location = engine.open(&repo).unwrap();
            assert_eq!(engine.status(&location).unwrap().changes.len(), entries + 1, "{format}");
            damages.map(|(what, damage)| {
                let mut bytes = whole.clone();
                damage(&mut bytes);
                std::fs::write(&index, &bytes).unwrap();
                let said = common::native([]).status(&location).expect_err(what).to_string();
                assert_eq!(std::fs::read(&index).unwrap(), bytes, "{what}: the index is as it was");
                (what, said.replace(&repo.display().to_string(), "<repo>"))
            })
        });
        assert_eq!(said[0], said[1], "{format}");
    }
}

/// What is done with submodules says the same, and changes nothing either.
#[test]
fn an_action_on_a_submodule_says_what_helps() {
    begin();
    let sandbox = Sandbox::new("index_damaged_submodule");
    let served = sandbox.init("served");
    sandbox.write(&served, "a", "a");
    sandbox.commit(&served, "one");
    type Action = fn(&sgd_core::Git, &sgd_core::RepositoryLocation, &str) -> anyhow::Result<()>;
    let actions: [(&str, Action); 6] = [
        ("initialize", |git, at, _| git.initialize_submodules(at, &["lib".into()], None, &Cancel::new()).map(drop)),
        ("recorded", |git, at, _| git.check_out_recorded_submodules(at, &[], None, &Cancel::new()).map(drop)),
        ("latest", |git, at, _| git.check_out_latest_submodule(at, "lib", None, &Cancel::new()).map(drop)),
        ("address", |git, at, _| git.sync_submodule_url(at, "lib")),
        ("add", |git, at, from| git.add_submodule(at, from, "more", None, None, &Cancel::new()).map(drop)),
        ("remove", |git, at, _| git.remove_submodule(at, "lib", &Default::default()).map(drop)),
    ];
    for (kind, says) in [("damaged", "`git update-index --force-write-index`"), ("split", "is a split index")] {
        let top = sandbox.init(&format!("top-{kind}"));
        let address = served.to_str().unwrap().replace('\\', "/");
        run(&top, &["submodule", "--quiet", "add", &address, "lib"]);
        sandbox.commit(&top, "with lib");
        let engine = common::native([]);
        let location = engine.open(&top).unwrap();
        let index = top.join(".git/index");
        if kind == "split" {
            run(&top, &["update-index", "--split-index"]);
        } else {
            let mut bytes = std::fs::read(&index).unwrap();
            *bytes.last_mut().unwrap() ^= 1;
            std::fs::write(&index, bytes).unwrap();
        }
        let before = std::fs::read(&index).unwrap();
        for (what, action) in actions {
            let error = action(&engine, &location, &address).expect_err(what).to_string();
            assert!(error.contains(says), "{kind}, {what}: {error}");
            assert_eq!(std::fs::read(&index).unwrap(), before, "{kind}, {what}");
            assert!(!top.join("more").exists(), "{kind}, {what}");
        }
    }
}

/// Every file below `folder` with its text, but for Git's own.
fn files(folder: &Path, below: &str, found: &mut Vec<(String, String)>) {
    for entry in std::fs::read_dir(folder.join(below)).unwrap().flatten() {
        let name = format!("{below}{}", entry.file_name().to_str().unwrap());
        if entry.path().is_dir() {
            if name != ".git" {
                files(folder, &format!("{name}/"), found);
            }
        } else {
            found.push((name, std::fs::read_to_string(entry.path()).unwrap()));
        }
    }
    found.sort();
}

/// The refusal names two commands. Typed as they are, they change nothing but the form of the index: what is staged, the
/// changes, the sparse checkout and the ignored files outside it stay.
#[test]
fn an_index_of_a_kind_that_is_not_read_is_refused_with_what_helps() {
    begin();
    let sandbox = Sandbox::new("index_of_a_kind");
    type Commands = &'static [&'static [&'static str]];
    // (the name, what the refusal says, what is typed before something is staged, and after it)
    type Kind = (&'static str, &'static str, Commands, Commands);
    let sparse: Commands = &[&["sparse-checkout", "set", "--cone", "--sparse-index", "in"]];
    let split_from_now: Commands = &[&["config", "core.splitIndex", "true"]];
    let kinds: [Kind; 4] = [
        ("sparse", "a sparse index", sparse, &[]),
        ("split", "a split index", &[&["update-index", "--split-index"]], &[]),
        ("split by the setting", "a split index", split_from_now, &[]),
        ("to be split", "core.splitIndex is on", &[], split_from_now),
    ];
    for (kind, reason, first, then) in kinds {
        for format in ["sha1", "sha256"] {
            let what = format!("{kind}, {format}");
            let repo = sandbox.path(&[&what.replace([',', ' '], "-")]);
            std::fs::create_dir_all(&repo).unwrap();
            run(&repo, &["init", "-q", "-b", "main", &format!("--object-format={format}")]);
            for name in ["in/a", "in/b", "out/c", "out/deep/d"] {
                sandbox.write(&repo, name, name);
            }
            sandbox.write(&repo, ".gitignore", "*.log\n");
            run(&repo, &["add", "-A"]);
            run(&repo, &["commit", "-qm", "first"]);
            sandbox.write(&repo, "in/a", "staged");
            let engine = common::native([]);
            let location = engine.open(&repo).unwrap();
            let changes = engine.status(&location).unwrap().changes;
            assert_eq!(changes.len(), 1, "the fixture");
            first.iter().for_each(|arguments| drop(run(&repo, arguments)));
            run(&repo, &["add", "in/a"]);
            then.iter().for_each(|arguments| drop(run(&repo, arguments)));
            sandbox.write(&repo, "in/a", "and changed");
            sandbox.write(&repo, "out/ignored.log", "of the person's");
            let looks = || {
                let mut found = Vec::new();
                files(&repo, "", &mut found);
                let asked = |arguments: &[&str]| git(&repo, arguments).1;
                let staged = asked(&["ls-files", "--stage", "-t"]);
                (found, staged, asked(&["status", "--porcelain", "--ignored"]), asked(&["sparse-checkout", "list"]))
            };
            let before = looks();
            let index = std::fs::read(repo.join(".git/index")).unwrap();

            let status = engine.status(&location).expect_err(&what).to_string();
            assert!(status.contains(reason), "{what}: {status}");
            // (an index that is whole can be written)
            let stage = then.is_empty().then(|| engine.stage(&location, &changes).expect_err(&what).to_string());
            assert!(stage.iter().all(|stage| stage.contains("nothing was changed")), "{what}: {stage:?}");
            assert_eq!(std::fs::read(repo.join(".git/index")).unwrap(), index, "{what}: the index is as it was");

            let commands: Vec<&str> = status.split('`').skip(1).step_by(2).collect();
            assert_eq!(commands.len(), 2, "{what}: {status}");
            for command in &commands {
                assert!(stage.iter().all(|stage| stage.contains(command)), "{what}: {stage:?}");
                let words: Vec<&str> = command.split(' ').collect();
                assert_eq!(words[0], "git", "{what}: {status}");
                run(&repo, &words[1..]);
            }
            assert_eq!(looks(), before, "{what}");
            let seen = common::native([]).status(&location).unwrap_or_else(|error| panic!("{what}: {error}"));
            assert_eq!(seen.changes.iter().map(|change| &change.path[..]).collect::<Vec<_>>(), ["in/a"], "{what}");
            // and what Git writes from now on is read too
            run(&repo, &["commit", "-qam", "second"]);
            assert!(common::native([]).status(&location).unwrap().changes.is_empty(), "{what}");
        }
    }
}
