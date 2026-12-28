//! `core.sharedRepository` against Git: who may read and write what a write leaves in the Git folder. The same write is made
//! by Git and by the engine in two repositories that were made alike, and the modes of all files and folders are compared.
//! The rules in words: artifacts/nogit/design/shared-repository.md.
#![cfg(unix)]

mod common;

use sgd_core::{Cancel, Change, CherryPickOptions, Git};
use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// The umask is the whole process's, so one test of this program runs at a time.
static UMASK: Mutex<()> = Mutex::new(());

fn with_umask<T>(mask: u32, work: impl FnOnce() -> T) -> T {
    unsafe extern "C" {
        fn umask(mask: u32) -> u32;
    }
    struct Back(u32);
    impl Drop for Back {
        fn drop(&mut self) {
            // SAFETY: a system call that cannot fail.
            unsafe { umask(self.0) };
        }
    }
    // SAFETY: as above.
    let _back = Back(unsafe { umask(mask) });
    work()
}

/// Git in `folder`, with `global` for the person's settings; what it says.
fn git(folder: &Path, global: &Path, args: &[&str]) -> (i32, String) {
    let mut command = common::command();
    command.current_dir(folder).env("GIT_CONFIG_GLOBAL", global);
    for who in ["AUTHOR", "COMMITTER"] {
        command.env(format!("GIT_{who}_NAME"), "a").env(format!("GIT_{who}_EMAIL"), "a@example.invalid");
        command.env(format!("GIT_{who}_DATE"), "1700000000 +0000");
    }
    let done = command.args(args).output().unwrap();
    (done.status.code().unwrap_or(-1), String::from_utf8_lossy(&[done.stdout, done.stderr].concat()).into_owned())
}

fn ok(folder: &Path, global: &Path, args: &[&str]) -> String {
    let (code, said) = git(folder, global, args);
    assert_eq!(code, 0, "{args:?}: {said}");
    said
}

fn engine(global: &Path) -> Git {
    let mut variables = vec![
        ("GIT_CONFIG_GLOBAL".to_string(), global.display().to_string()),
        ("GIT_CONFIG_NOSYSTEM".to_string(), "1".to_string()),
    ];
    for who in ["AUTHOR", "COMMITTER"] {
        variables.push((format!("GIT_{who}_NAME"), "a".to_string()));
        variables.push((format!("GIT_{who}_EMAIL"), "a@example.invalid".to_string()));
    }
    Git::native(variables)
}

/// Mode, and what tells a file that was put in place anew, of everything below a folder.
type Modes = BTreeMap<String, (u32, u64)>;

fn modes(folder: &Path) -> Modes {
    fn walk(folder: &Path, top: &Path, found: &mut Modes) {
        for entry in std::fs::read_dir(folder).unwrap().map(Result::unwrap) {
            let path = entry.path();
            let meta = path.symlink_metadata().unwrap();
            if meta.is_dir() {
                walk(&path, top, found);
            }
            let name = path.strip_prefix(top).unwrap().to_str().unwrap().to_string();
            found.insert(name, (meta.permissions().mode() & 0o7777, meta.ino()));
        }
    }
    let mut found = Modes::new();
    walk(folder, folder, &mut found);
    found
}

/// What a file or folder of the object store is, whose name need not be the same on both sides; `None` for all others.
fn kind(name: &str) -> Option<String> {
    let (store, below) = name.rsplit_once("objects/")?;
    let what = match below.split_once('/') {
        _ if below.starts_with("info") => return None,
        None if below == "pack" => return None,
        None => "a folder of objects",
        Some(("pack", file)) if file.ends_with(".pack") => "a pack",
        Some(("pack", _)) => "a file beside a pack",
        Some(_) => "an object",
    };
    Some(format!("{store}objects: {what}"))
}

/// The modes of what `after` has in its object stores and `before` had not. (What the test prepared has modes of its own.)
fn new_in_stores(before: &Modes, after: &Modes) -> BTreeMap<String, BTreeSet<String>> {
    let mut found: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (name, (mode, inode)) in after {
        if let Some(kind) = kind(name)
            && before.get(name).is_none_or(|(_, old)| old != inode)
        {
            found.entry(kind).or_default().insert(format!("{mode:o}"));
        }
    }
    found
}

/// The kinds that both sides have and whose modes differ.
fn different_in_stores(
    theirs: &BTreeMap<String, BTreeSet<String>>,
    ours: &BTreeMap<String, BTreeSet<String>>,
) -> Vec<String> {
    let both = theirs.iter().filter_map(|(kind, modes)| Some((kind, modes, ours.get(kind)?)));
    both.filter(|(_, theirs, ours)| theirs != ours)
        .map(|(kind, theirs, ours)| format!("{kind}: Git {theirs:?}, ours {ours:?}"))
        .collect()
}

/// A template folder with modes of its own, so that nothing depends on the one this machine's Git came with.
fn template(sandbox: &common::Sandbox) -> PathBuf {
    let folder = sandbox.path(&["template"]);
    for name in ["hooks", "info", "own", "closed", "open", "empty"] {
        std::fs::create_dir_all(folder.join(name)).unwrap();
    }
    let set = |name: &str, mode: u32| {
        std::fs::set_permissions(folder.join(name), std::fs::Permissions::from_mode(mode)).unwrap()
    };
    for (name, mode) in
        [("description", 0o755), ("info/exclude", 0o644), ("hooks/a.sample", 0o755), ("hooks/b.sample", 0o644)]
            .into_iter()
            .chain([("closed/file", 0o600), ("open/file", 0o666)])
    {
        write(&folder, name, "x\n");
        set(name, mode);
    }
    for mode in [0o755, 0o711, 0o700, 0o777, 0o644, 0o640, 0o600, 0o666, 0o444, 0o655, 0o610, 0o601] {
        let name = format!("own/{mode:o}");
        write(&folder, &name, "x\n");
        set(&name, mode);
    }
    std::os::unix::fs::symlink("own/644", folder.join("link")).unwrap();
    set("closed", 0o700);
    set("open", 0o777);
    folder
}

fn write(folder: &Path, name: &str, text: &str) {
    std::fs::write(folder.join(name), text).unwrap();
}

struct Write {
    name: &'static str,
    /// What Git and the engine find.
    before: fn(&Path, &Path),
    git: &'static [&'static [&'static str]],
    ours: fn(&Git, &Path) -> anyhow::Result<()>,
}

fn id(folder: &Path, name: &str) -> String {
    git2::Repository::open(folder).unwrap().revparse_single(name).unwrap().id().to_string()
}

fn staged(folder: &Path, global: &Path) {
    write(folder, "new.txt", "new\n");
    ok(folder, global, &["add", "new.txt"]);
}

const WRITES: &[Write] = &[
    Write {
        name: "stage",
        before: |folder, _| write(folder, "new.txt", "new\n"),
        git: &[&["add", "-A"]],
        ours: |git, folder| {
            let at = git.open(folder)?;
            let found: Vec<Change> = git.status(&at)?.changes.into_iter().filter(Change::can_stage).collect();
            git.stage(&at, &found)
        },
    },
    Write {
        name: "commit",
        before: staged,
        git: &[&["commit", "-q", "-m", "x"]],
        ours: |git, folder| git.commit(&git.open(folder)?, "x", None, None, &Cancel::new()),
    },
    Write {
        name: "undo",
        before: |_, _| (),
        git: &[&["reset", "-q", "--soft", "HEAD~1"]],
        ours: |git, folder| git.undo_commit(&git.open(folder)?, "main", &id(folder, "HEAD")).map(drop),
    },
    Write {
        name: "a branch in a new folder",
        before: |_, _| (),
        git: &[&["switch", "-q", "-c", "deep/er/new"]],
        ours: |git, folder| git.create_branch(&git.open(folder)?, "deep/er/new"),
    },
    Write {
        name: "rename",
        before: |_, _| (),
        git: &[&["branch", "-m", "re/named"]],
        ours: |git, folder| {
            sgd_core::native_write::rename_branch(git, &git.open(folder)?, "main", "re/named", &Cancel::new())
        },
    },
    Write {
        name: "delete a packed branch",
        before: |folder, global| {
            ok(folder, global, &["branch", "joined"]);
            ok(folder, global, &["pack-refs", "--all"]);
        },
        git: &[&["branch", "-D", "joined"]],
        ours: |git, folder| git.delete_branch(&git.open(folder)?, "joined"),
    },
    Write {
        name: "switch",
        before: |_, _| (),
        git: &[&["switch", "-q", "side"]],
        ours: |git, folder| git.switch_noticing(&git.open(folder)?, "side", None, &Cancel::new()).map(drop),
    },
    Write {
        name: "stash",
        before: staged,
        git: &[&["stash", "push", "-q"]],
        ours: |git, folder| git.stash(&git.open(folder)?, None, false, &Cancel::new()).map(drop),
    },
    Write {
        name: "drop one of two stashes",
        before: |folder, global| {
            for text in ["one\n", "two\n"] {
                write(folder, "a.txt", text);
                ok(folder, global, &["stash", "push", "-q"]);
            }
        },
        git: &[&["stash", "drop", "-q"]],
        ours: |git, folder| {
            let at = git.open(folder)?;
            let first = git.stashes(&at)?.remove(0);
            git.drop_stash(&at, &first, &Cancel::new())
        },
    },
    Write {
        name: "a merge with a conflict",
        before: |_, _| (),
        git: &[&["merge", "-q", "side"]],
        ours: |git, folder| {
            let head = id(folder, "HEAD");
            git.merge_branch_noticing(&git.open(folder)?, "main", &head, "side", None, &Cancel::new()).map(drop)
        },
    },
    Write {
        name: "abort of a merge",
        before: |folder, global| assert_eq!(git(folder, global, &["merge", "-q", "side"]).0, 1),
        git: &[&["merge", "--abort"]],
        ours: |git, folder| {
            let at = git.open(folder)?;
            git.abort_merge(&at, &git.count_lost_with_merge(&at)?, None, &Cancel::new()).map(drop)
        },
    },
    Write {
        name: "picks that stop",
        before: |_, _| (),
        git: &[&["cherry-pick", "-x", "side", "other"]],
        ours: |git, folder| {
            let options = CherryPickOptions { record_origin: true, ..Default::default() };
            let picks = [id(folder, "side"), id(folder, "other")];
            git.cherry_pick(&git.open(folder)?, &picks, &options, None, &Cancel::new()).map(drop)
        },
    },
    Write {
        name: "fetch",
        before: |_, _| (),
        git: &[&["fetch", "-q"]],
        ours: |git, folder| git.fetch(&git.open(folder)?, &Cancel::new(), None),
    },
    Write {
        name: "a worktree that moves",
        before: |folder, global| drop(ok(folder, global, &["worktree", "add", "-q", "../linked", "side"])),
        git: &[&["worktree", "move", "../linked", "../moved"]],
        ours: |git, folder| {
            let at = git.open(folder)?;
            let linked = git.worktrees(&at)?.remove(1);
            git.move_worktree(&at, &linked, &folder.with_file_name("moved"))
        },
    },
    Write {
        name: "a worktree",
        before: |_, _| (),
        git: &[&["worktree", "add", "-q", "../linked", "side"]],
        ours: |git, folder| {
            let linked = folder.with_file_name("linked");
            git.add_worktree(&git.open(folder)?, &linked, "side", None, None, &Cancel::new())
        },
    },
    Write {
        name: "a submodule in a folder",
        before: |_, _| (),
        git: &[&["submodule", "--quiet", "add", "../origin", "deep/library"]],
        ours: |git, folder| {
            git.add_submodule(&git.open(folder)?, "../origin", "deep/library", None, None, &Cancel::new()).map(drop)
        },
    },
    Write {
        name: "a second submodule",
        before: |folder, global| drop(ok(folder, global, &["submodule", "--quiet", "add", "../origin", "library"])),
        git: &[&["submodule", "--quiet", "add", "../origin", "second"]],
        ours: |git, folder| {
            git.add_submodule(&git.open(folder)?, "../origin", "second", None, None, &Cancel::new()).map(drop)
        },
    },
    Write {
        name: "a submodule of a clone",
        before: |folder, global| {
            ok(folder, global, &["submodule", "--quiet", "add", "../origin", "deep/library"]);
            ok(folder, global, &["submodule", "--quiet", "deinit", "-f", "deep/library"]);
            std::fs::remove_dir_all(folder.join(".git/modules")).unwrap();
        },
        git: &[&["submodule", "--quiet", "update", "--init", "deep/library"]],
        ours: |git, folder| {
            let paths = ["deep/library".to_string()];
            git.initialize_submodules(&git.open(folder)?, &paths, None, &Cancel::new()).map(drop)
        },
    },
];

/// `main` and `side` change the same line, `other` another file; `origin` has one commit more. Made with the umask 022.
fn repository(place: &Path, global: &Path) -> PathBuf {
    std::fs::create_dir_all(place).unwrap();
    let (origin, folder) = (place.join("origin"), place.join("r"));
    ok(place, global, &["init", "-q", "-b", "main", "origin"]);
    write(&origin, "a.txt", "a\n");
    write(&origin, "b.txt", "b\n");
    ok(&origin, global, &["add", "."]);
    ok(&origin, global, &["commit", "-q", "-m", "base"]);
    ok(place, global, &["clone", "-q", "origin", "r"]);
    for (branch, file) in [("side", "a.txt"), ("other", "b.txt")] {
        ok(&folder, global, &["switch", "-q", "-c", branch, "origin/main"]);
        write(&folder, file, "theirs\n");
        ok(&folder, global, &["commit", "-q", "-a", "-m", branch]);
    }
    ok(&folder, global, &["switch", "-q", "main"]);
    write(&folder, "a.txt", "ours\n");
    ok(&folder, global, &["commit", "-q", "-a", "-m", "ours"]);
    write(&origin, "c.txt", "c\n");
    ok(&origin, global, &["add", "."]);
    ok(&origin, global, &["commit", "-q", "-m", "more"]);
    folder
}

/// The person's settings: one file for the whole program, since the engine reads one for as long as the process lives. The
/// tests write it while they hold [`UMASK`].
fn global_file(text: &str) -> PathBuf {
    static FOLDER: OnceLock<common::Sandbox> = OnceLock::new();
    let file = FOLDER.get_or_init(|| common::Sandbox::new("shared_settings")).path(&["global"]);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, text).unwrap();
    file
}

/// Each write with each kind of value. A file that Git leaves alone and the engine writes anew has the mode of the rule.
#[test]
fn every_write_leaves_the_modes_that_git_leaves() {
    let _one = UMASK.lock().unwrap_or_else(|held| held.into_inner());
    let sandbox = common::Sandbox::new("shared_writes");
    let global = global_file(&format!(
        "[maintenance]\n\tauto = false\n[gc]\n\tauto = 0\n[protocol \"file\"]\n\tallow = always\n[fetch]\n\tunpackLimit = 1\n[init]\n\ttemplateDir = {}\n",
        template(&sandbox).display()
    ));
    let mut different = Vec::new();
    // (value, umask, what a new file and a new folder of the repository have)
    for (value, mask, file, dir) in [
        ("umask", 0o027, 0o640, 0o750),
        ("group", 0o077, 0o660, 0o2770),
        ("group", 0o022, 0o664, 0o2775),
        ("all", 0o077, 0o664, 0o2775),
        ("0660", 0o022, 0o660, 0o2770),
        ("0600", 0o022, 0o600, 0o700),
        ("0666", 0o022, 0o666, 0o2777),
    ] {
        for one in WRITES {
            let case = format!("{value}, {mask:03o}, {}", one.name);
            let [theirs, ours] = ["git", "ours"].map(|side| {
                let place = sandbox.path(&[side]);
                let _ = std::fs::remove_dir_all(&place);
                let folder = with_umask(0o022, || repository(&place, &global));
                ok(&folder, &global, &["config", "core.sharedRepository", value]);
                with_umask(0o022, || (one.before)(&folder, &global));
                let before = modes(&place);
                with_umask(mask, || {
                    if side == "git" {
                        for args in one.git {
                            let (code, said) = git(&folder, &global, args);
                            assert!(code == 0 || said.contains("CONFLICT"), "{case}: {code} {said}");
                        }
                    } else if let Err(error) = (one.ours)(&engine(&global), &folder) {
                        assert!(one.name.contains("conflict"), "{case}: {error:#}");
                    }
                });
                (before, modes(&place))
            });
            let mut compared = 0;
            for (path, (mode, inode)) in theirs.1.iter().filter(|(path, _)| kind(path).is_none()) {
                let Some((our_mode, our_inode)) = ours.1.get(path) else { continue };
                compared += 1;
                let left_alone = theirs.0.get(path).is_some_and(|(old, old_inode)| old == mode && old_inode == inode);
                let anew = ours.0.get(path).is_none_or(|(_, old)| old != our_inode);
                let fits = [file, dir].contains(our_mode) && path.contains(".git/");
                if mode != our_mode && !(left_alone && anew && fits) {
                    different.push(format!("{case}: {path}: Git {mode:o}, ours {our_mode:o}"));
                }
            }
            assert!(compared > 40, "{case}: {compared} paths on both sides");
            let [theirs, ours] = [theirs, ours].map(|(before, after)| new_in_stores(&before, &after));
            if ["stage", "commit", "stash", "a merge with a conflict", "picks that stop", "fetch"].contains(&one.name) {
                // (each side has one that is new, and of the same kind: else nothing would be compared)
                let of_both = |what: &str| {
                    let kind = format!("r/.git/objects: {what}");
                    theirs.contains_key(&kind) && ours.contains_key(&kind)
                };
                assert!(of_both("an object") || of_both("a pack"), "{case}: Git {theirs:?}, ours {ours:?}");
            }
            different.extend(different_in_stores(&theirs, &ours).into_iter().map(|what| format!("{case}: {what}")));
        }
    }
    assert!(different.is_empty(), "{} modes differ:\n{}", different.len(), different.join("\n"));
}

/// The words of the setting, and the error for one that is none.
#[test]
fn every_value_means_what_it_means_to_git() {
    let _one = UMASK.lock().unwrap_or_else(|held| held.into_inner());
    let sandbox = common::Sandbox::new("shared_values");
    let global = global_file("");
    let mut different = Vec::new();
    for value in [
        "umask",
        "false",
        "no",
        "0",
        "",
        "group",
        "true",
        "yes",
        "1",
        "all",
        "world",
        "everybody",
        "2",
        "3",
        "0660",
        "660",
        "0640",
        "0600",
        "0400",
        "0440",
        "0460",
        "0666",
        "0755",
        "0777",
        "02770",
        "-1",
        "08",
        "0o660",
        "bogus",
        "GROUP",
        "TRUE",
        "+0660",
        "0660 ",
        "99999999999",
        "-0660",
        "4",
        "1k",
        "on",
        "off",
    ] {
        let [theirs, ours] = ["git", "ours"].map(|side| {
            let folder = sandbox.path(&[side]);
            let _ = std::fs::remove_dir_all(&folder);
            std::fs::create_dir_all(&folder).unwrap();
            ok(&folder, &global, &["init", "-q", "-b", "main"]);
            let head = "[user]\n\tname = a\n\temail = a@example.invalid\n";
            let config = std::fs::read_to_string(folder.join(".git/config")).unwrap();
            let line = format!("{config}{head}[core]\n\tsharedRepository = \"{value}\"\n");
            std::fs::write(folder.join(".git/config"), line).unwrap();
            write(&folder, "a.txt", "a\n");
            with_umask(0o027, || {
                if side == "git" {
                    let (code, said) = git(&folder, &global, &["add", "a.txt"]);
                    if code != 0 {
                        return Err(said);
                    }
                } else {
                    let git = engine(&global);
                    let stage = || {
                        let at = git.open(&folder)?;
                        let found = git.status(&at)?.changes;
                        git.stage(&at, &found)
                    };
                    if let Err(error) = stage() {
                        return Err(format!("{error:#}"));
                    }
                }
                // (one content, so its object has one name on both sides)
                Ok(modes(&folder.join(".git")).into_iter().map(|(path, (mode, _))| (path, mode)).collect::<Vec<_>>())
            })
        });
        let same = match (&theirs, &ours) {
            (Ok(theirs), Ok(ours)) => theirs == ours,
            // (the reason, without the file and the line that Git adds)
            (Err(theirs), Err(ours)) => {
                let reason = theirs.lines().next().unwrap_or("").trim_start_matches("fatal: ");
                ours.contains(reason.split(" in file").next().unwrap_or(reason))
            }
            _ => false,
        };
        if !same {
            different.push(format!("{value:?}: Git {theirs:?}\n    ours {ours:?}"));
        }
    }
    assert!(different.is_empty(), "{} values differ:\n{}", different.len(), different.join("\n"));
}

/// A repository that is new takes the setting from the person's own file, and keeps it as its own.
#[test]
fn a_new_repository_and_a_clone_are_shared_from_the_start() {
    let _one = UMASK.lock().unwrap_or_else(|held| held.into_inner());
    let sandbox = common::Sandbox::new("shared_new");
    let plain = global_file("");
    let origin = sandbox.path(&["origin"]);
    std::fs::create_dir_all(&origin).unwrap();
    ok(&origin, &plain, &["init", "-q", "-b", "main"]);
    write(&origin, "a.txt", "a\n");
    ok(&origin, &plain, &["add", "."]);
    ok(&origin, &plain, &["commit", "-q", "-m", "a"]);
    let from = format!("file://{}", origin.display());
    let template = template(&sandbox);
    let mut different = Vec::new();
    for (value, mask) in [
        ("group", 0o022),
        ("group", 0o077),
        ("all", 0o022),
        ("0660", 0o022),
        ("02770", 0o022),
        ("-1", 0o022),
        ("0600", 0o022),
        ("umask", 0o022),
        ("umask", 0o027),
        ("umask", 0o077),
    ] {
        let global = global_file(&format!(
            "[core]\n\tsharedRepository = {value}\n[init]\n\ttemplateDir = {}\n",
            template.display()
        ));
        for clone in [false, true] {
            let [theirs, ours] = ["git", "ours"].map(|side| {
                let place = sandbox.path(&[side]);
                let _ = std::fs::remove_dir_all(&place);
                std::fs::create_dir_all(&place).unwrap();
                let folder = place.join("new");
                with_umask(mask, || match (side, clone) {
                    ("git", false) => drop(ok(&place, &global, &["init", "-q", "-b", "main", "new"])),
                    ("git", true) => drop(ok(&place, &global, &["clone", "-q", &from, "new"])),
                    (_, false) => drop(sgd_core::native_write::init::init(&engine(&global), &folder, "main").unwrap()),
                    _ => engine(&global).clone_repository(&from, &folder, &Cancel::new(), None).map(drop).unwrap(),
                });
                let asked = ["core.sharedrepository", "receive.denynonfastforwards"]
                    .map(|name| git(&folder, &global, &["config", "--local", name]).1);
                (modes(&place), asked)
            });
            let case = format!("{value}, {mask:03o}, clone {clone}");
            assert_eq!(theirs.1, ours.1, "{case}: the settings");
            for name in modes(&template).keys() {
                for (side, found) in [("Git", &theirs.0), ("ours", &ours.0)] {
                    if !found.contains_key(&format!("new/.git/{name}")) {
                        different.push(format!("{case}: {side} has no {name}"));
                    }
                }
            }
            for (path, (mode, _)) in theirs.0.iter().filter(|(path, _)| kind(path).is_none()) {
                if let Some((our_mode, _)) = ours.0.get(path)
                    && mode != our_mode
                {
                    different.push(format!("{case}: {path}: Git {mode:o}, ours {our_mode:o}"));
                }
            }
            let [theirs, ours] = [theirs.0, ours.0].map(|after| new_in_stores(&Modes::new(), &after));
            different.extend(different_in_stores(&theirs, &ours).into_iter().map(|what| format!("{case}: {what}")));
        }
    }
    assert!(different.is_empty(), "{} modes differ:\n{}", different.len(), different.join("\n"));
}

/// What a push makes in a folder has the rights that the folder's own settings give, whatever the umask of the person is and the
/// settings of the repository that pushes. Two people push one after the other, each with an umask of their own: objects, new
/// folders for references, and logs.
#[test]
fn what_a_push_makes_in_a_folder_has_the_modes_of_the_folder() {
    let _one = UMASK.lock().unwrap_or_else(|held| held.into_inner());
    let sandbox = common::Sandbox::new("shared_push");
    let template = template(&sandbox);
    let mut different = Vec::new();
    for value in ["group", "all", "0660", "0600", "umask"] {
        for (first, second) in [(0o077, 0o022), (0o022, 0o077), (0o027, 0o027)] {
            // (Git would store so little without a pack)
            let global = global_file(&format!(
                "[gc]\n\tauto = 0\n[receive]\n\tunpackLimit = 1\n\tautogc = false\n[init]\n\ttemplateDir = {}\n",
                template.display()
            ));
            let [theirs, ours] = ["git", "ours"].map(|side| {
                let place = sandbox.path(&[side]);
                let _ = std::fs::remove_dir_all(&place);
                std::fs::create_dir_all(&place).unwrap();
                let (work, folder) = (place.join("w"), place.join("to.git"));
                with_umask(0o022, || {
                    ok(&place, &global, &["init", "-q", "-b", "main", "w"]);
                    // (this one counts for `w` alone)
                    ok(&work, &global, &["config", "core.sharedRepository", "0666"]);
                    ok(&work, &global, &["remote", "add", "origin", "../to.git"]);
                    ok(&work, &global, &["config", "push.followTags", "true"]);
                    ok(
                        &place,
                        &global,
                        &["init", "-q", "--bare", "-b", "main", &format!("--shared={value}"), "to.git"],
                    );
                    ok(&folder, &global, &["config", "core.logAllRefUpdates", "always"]);
                });
                let before = modes(&folder);
                for (turn, mask, branch) in
                    [(1, first, "main"), (2, second, "main"), (3, second, "deep/er/new"), (4, first, "deep/est")]
                {
                    write(&work, "a.txt", &format!("{turn}\n"));
                    ok(&work, &global, &["add", "."]);
                    ok(&work, &global, &["commit", "-q", "-m", "x"]);
                    ok(&work, &global, &["tag", "-a", "-m", "x", &format!("v/{turn}")]);
                    if branch != "main" {
                        ok(&work, &global, &["branch", "--no-track", branch]);
                    }
                    with_umask(mask, || match side {
                        "git" => drop(ok(&work, &global, &["push", "-q", "origin", branch])),
                        _ => {
                            let engine = engine(&global);
                            engine.push(&engine.open(&work).unwrap(), branch, Some("origin"), None).unwrap();
                        }
                    });
                }
                (before, modes(&folder))
            });
            let case = format!("{value}, {first:03o} and {second:03o}");
            let without_store = |found: &Modes| -> BTreeMap<String, String> {
                let of = |(path, (mode, _)): (&String, &(u32, u64))| (path.clone(), format!("{mode:o}"));
                found.iter().filter(|(path, _)| kind(path).is_none()).map(of).collect()
            };
            let (gits, own) = (without_store(&theirs.1), without_store(&ours.1));
            assert!(gits.contains_key("refs/heads/deep/er/new") && gits.contains_key("logs/refs/tags/v/4"), "{gits:?}");
            for path in gits.keys().chain(own.keys()).collect::<BTreeSet<_>>() {
                if gits.get(path) != own.get(path) {
                    different.push(format!("{case}: {path}: Git {:?}, ours {:?}", gits.get(path), own.get(path)));
                }
            }
            let [theirs, ours] = [theirs, ours].map(|(before, after)| new_in_stores(&before, &after));
            for what in ["objects: a pack", "objects: a file beside a pack"] {
                assert!(theirs.contains_key(what) && ours.contains_key(what), "{case}: Git {theirs:?}, ours {ours:?}");
            }
            different.extend(different_in_stores(&theirs, &ours).into_iter().map(|what| format!("{case}: {what}")));
        }
    }
    assert!(different.is_empty(), "{} modes differ:\n{}", different.len(), different.join("\n"));
}

/// git-lfs gives the rights of the setting and none of the umask's; Git adds them.
#[test]
fn the_objects_of_git_lfs_have_its_modes() {
    let _one = UMASK.lock().unwrap_or_else(|held| held.into_inner());
    let sandbox = common::Sandbox::new("shared_lfs");
    let global = global_file("[gc]\n\tauto = 0\n");
    let mut different = Vec::new();
    for (value, mask) in [
        ("umask", 0o027),
        ("group", 0o022),
        ("group", 0o077),
        ("all", 0o077),
        ("0660", 0o022),
        ("0640", 0o022),
        ("0600", 0o022),
    ] {
        let [theirs, ours] = ["git", "ours"].map(|side| {
            let place = sandbox.path(&[side]);
            let _ = std::fs::remove_dir_all(&place);
            std::fs::create_dir_all(&place).unwrap();
            with_umask(mask, || {
                ok(&place, &global, &["init", "-q", "-b", "main"]);
                for (key, set) in [("clean", "git-lfs clean -- %f"), ("smudge", "git-lfs smudge -- %f")] {
                    ok(&place, &global, &["config", &format!("filter.lfs.{key}"), set]);
                }
                ok(&place, &global, &["config", "core.sharedRepository", value]);
                write(&place, ".gitattributes", "*.bin filter=lfs -text\n");
                write(&place, "a.bin", &"large\n".repeat(1000));
                if side == "git" {
                    ok(&place, &global, &["add", "."]);
                } else {
                    let git = engine(&global);
                    let at = git.open(&place).unwrap();
                    let paths = git.status(&at).unwrap().changes;
                    git.stage(&at, &paths).unwrap();
                }
            });
            modes(&place.join(".git").join("lfs"))
        });
        let names = |side: &Modes| side.keys().filter(|name| name.starts_with("objects")).cloned().collect::<Vec<_>>();
        assert_eq!((names(&theirs), names(&ours).len()), (names(&ours), 4), "{value}, {mask:03o}");
        for (name, (mode, _)) in &theirs {
            if let Some((mine, _)) = ours.get(name)
                && mine != mode
            {
                different.push(format!("{value}, {mask:03o}: {name}: git-lfs {mode:o}, ours {mine:o}"));
            }
        }
    }
    assert!(different.is_empty(), "{}", different.join("\n"));
}
