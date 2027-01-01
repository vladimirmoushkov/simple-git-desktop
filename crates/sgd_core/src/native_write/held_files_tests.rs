//! What is kept open, and what becomes of a file that somebody touches meanwhile: each time with the handles of the proof's look
//! and without them, and both end the same.

use super::*;

/// However a move ends, nothing stays open, and no more is kept than there is room for.
#[test]
fn no_more_is_kept_than_there_is_room_for_and_nothing_stays() {
    let sandbox = crate::index_tests::common::Sandbox::new("held_files");
    let open = |name: &str| {
        let path = sandbox.path(&[name]);
        std::fs::write(&path, name).unwrap();
        File::open(path).unwrap()
    };
    let held = HeldFiles::at(Some(OsString::from("x")), 2);
    for name in ["a", "b", "c"] {
        held.keep(name, open(name));
    }
    assert!(!held.has_room());
    assert_eq!(held.files().len(), 2, "two have room");
    held.close("a");
    held.close("never there");
    assert_eq!(held.files().len(), 1);
    let_go();
    assert_eq!(held.files().len(), 0, "a program may begin");
    held.keep("b", open("b"));
    assert_eq!(held.files().len(), 0, "and nothing is kept after it");
    let none = HeldFiles::none();
    none.keep("a", open("a"));
    assert_eq!((none.has_room(), none.files().len()), (false, 0));
}

/// A move that is over is not asked any more.
#[test]
fn the_list_of_moves_does_not_grow() {
    for _ in 0..3 {
        drop(HeldFiles::at(Some(OsString::from("x")), 1));
    }
    let _one = HeldFiles::at(Some(OsString::from("x")), 1);
    assert_eq!(OPEN.with_borrow(Vec::len), 1);
}

/// Only on Windows is anything kept open. The moves are made on every system, and end the same there too.
mod moves {
    use super::*;
    use crate::config_context::unit_test_git;
    use crate::index_tests::common::{Sandbox, run, write_hook};
    use crate::native_write::checkout_guards::Change;
    use crate::native_write::worktree_guard::{MoveRequest, Wording, prove_move};
    use crate::native_write::worktree_writer::{self, Token};
    use git2::{Index, Repository};
    use std::path::PathBuf;

    const USED_BY_ANOTHER: i32 = 32;
    /// The old files of the move that are kept open.
    const KEPT: usize = if cfg!(windows) { 6 } else { 0 };
    /// (each has a file of the same name in `folder`, too)
    const NAMES: [&str; 3] = ["changes.txt", "goes.txt", "becomes/a/folder.txt"];

    struct Scene {
        _sandbox: Sandbox,
        folder: PathBuf,
        repo: Repository,
        index: Index,
        changes: Vec<Change>,
        engine: crate::Git,
    }

    fn all() -> impl Iterator<Item = String> {
        NAMES.iter().flat_map(|name| [name.to_string(), format!("folder/{name}")])
    }

    /// A move that changes, deletes and replaces files which the index knows by their times.
    fn scene(name: &str) -> Scene {
        let sandbox = Sandbox::new(&format!("held_{name}"));
        let folder = sandbox.init("repo");
        for path in all() {
            sandbox.write(&folder, &path, &format!("old {path}\n"));
        }
        sandbox.commit(&folder, "one");
        run(&folder, &["switch", "--quiet", "-c", "next"]);
        for top in ["", "folder/"] {
            sandbox.write(&folder, &format!("{top}changes.txt"), "the new text\n");
            run(&folder, &["rm", "--quiet", "-r", &format!("{top}goes.txt"), &format!("{top}becomes")]);
            sandbox.write(&folder, &format!("{top}becomes"), "a file now\n");
        }
        sandbox.commit(&folder, "two");
        run(&folder, &["switch", "--quiet", "-"]);
        std::thread::sleep(std::time::Duration::from_millis(1100));
        run(&folder, &["update-index", "-q", "--refresh", "--force-write-index"]);
        let repo = Repository::open(&folder).unwrap();
        let index = repo.index().unwrap();
        let tree = |name: &str| repo.revparse_single(name).unwrap().peel_to_tree().unwrap();
        let side = |file: git2::DiffFile<'_>| file.exists().then(|| (file.id(), u32::from(file.mode())));
        let diff = repo.diff_tree_to_tree(Some(&tree("HEAD")), Some(&tree("next")), None).unwrap();
        let changes = diff.deltas().map(|delta| Change {
            path: delta.new_file().path().unwrap().to_str().unwrap().replace('\\', "/"),
            old: side(delta.old_file()),
            new: side(delta.new_file()),
        });
        let changes: Vec<Change> = changes.collect();
        drop(diff);
        assert_eq!(changes.len(), 8, "{changes:?}");
        Scene { _sandbox: sandbox, folder, index, changes, engine: unit_test_git(), repo }
    }

    impl Scene {
        fn prove(&self, reading: crate::Cancel) -> anyhow::Result<Token> {
            let location = self.engine.open(&self.folder).unwrap();
            let request = MoveRequest {
                git: &self.engine,
                location: &location,
                operation: "switch to another branch",
                wording: Wording::SWITCH,
                changes: &self.changes,
                reading: crate::lfs::store::Reading::new(&reading),
            };
            prove_move(&request, &self.repo, &self.index)
        }

        /// What the move says, and every file afterwards.
        fn end(&mut self, token: Token) -> (Vec<String>, Vec<(String, String)>) {
            let applied = worktree_writer::apply(token, &self.repo, &mut self.index);
            let said = applied.map_or_else(|stopped| vec![format!("{stopped:?}")], |applied| applied.notices);
            let mut files = Vec::new();
            let mut folders = vec![self.folder.clone()];
            while let Some(folder) = folders.pop() {
                for entry in std::fs::read_dir(folder).unwrap().flatten().filter(|entry| entry.file_name() != ".git") {
                    if entry.file_type().unwrap().is_dir() {
                        folders.push(entry.path());
                    } else {
                        let name = entry.path().strip_prefix(&self.folder).unwrap().display().to_string();
                        let name = name.replace('\\', "/");
                        files.push((name, std::fs::read_to_string(entry.path()).unwrap()));
                    }
                }
            }
            files.sort();
            (said, files)
        }
    }

    /// Opens `path` as most programs do: nobody may delete it meanwhile.
    fn as_others_do(path: &Path) -> std::io::Result<File> {
        let mut options = File::options();
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::share_mode(&mut options, 1 | 2);
        options.read(true).open(path)
    }

    /// The move when somebody does `meanwhile` after the proof, with the handles and without.
    fn the_same(name: &str, meanwhile: impl Fn(&Path) -> std::io::Result<()>) {
        let run = |with_handles: bool| {
            let mut scene = scene(&format!("{name}_{with_handles}"));
            let token = scene.prove(crate::Cancel::new()).unwrap();
            let held = Arc::clone(&token.0.held);
            assert_eq!(held.files().len(), KEPT, "{name}");
            if !with_handles {
                let_go();
            }
            assert_eq!(held.files().len(), if with_handles { KEPT } else { 0 }, "{name}");
            let did = meanwhile(&scene.folder).map_err(|error| error.raw_os_error());
            let ended = scene.end(token);
            let used = held.used.load(Ordering::Relaxed);
            println!("EVIDENCE|held files, {name}, {with_handles}|{did:?}; through the handle: {used}; {ended:?}");
            (did, ended, used)
        };
        let (with, without) = (run(true), run(false));
        assert_eq!(without.2, 0);
        assert!(without.0.is_ok(), "{name}: {:?}", without.0);
        if with.0.is_ok() {
            assert_eq!(with.1, without.1, "{name}");
        } else {
            // (the system did not let the other program do it: then it is as if nobody had done anything)
            assert_eq!(with.1.0, Vec::<String>::new(), "{name}");
            assert_eq!(with.2, KEPT, "{name}");
        }
    }

    #[test]
    fn all_old_files_go_through_their_handles() {
        let mut scene = scene("all");
        let token = scene.prove(crate::Cancel::new()).unwrap();
        let held = Arc::clone(&token.0.held);
        let (said, files) = scene.end(token);
        assert_eq!(said, Vec::<String>::new());
        assert_eq!(held.used.load(Ordering::Relaxed), KEPT, "each was deleted through the handle of the proof's look");
        let (new, file) = ("the new text\n".to_string(), "a file now\n".to_string());
        let wanted =
            [("becomes", &file), ("changes.txt", &new), ("folder/becomes", &file), ("folder/changes.txt", &new)];
        assert_eq!(files, wanted.map(|(name, text)| (name.to_string(), text.clone())));
    }

    #[cfg_attr(not(windows), ignore = "half a minute, and without handles both ways are the same one")]
    #[test]
    fn what_somebody_does_meanwhile_ends_as_without_the_handles() {
        the_same("nothing", |_| Ok(()));
        for name in ["changes.txt", "folder/goes.txt"] {
            let short = name.replace('/', "_");
            the_same(&format!("renamed_{short}"), |folder| {
                std::fs::rename(folder.join(name), folder.join("somewhere-else.txt"))
            });
            the_same(&format!("replaced_{short}"), |folder| {
                std::fs::write(folder.join("theirs.tmp"), "theirs\n")?;
                let replaced = std::fs::rename(folder.join("theirs.tmp"), folder.join(name));
                let _ = std::fs::remove_file(folder.join("theirs.tmp"));
                replaced
            });
            the_same(&format!("saved_{short}"), |folder| std::fs::write(folder.join(name), "saved in place\n"));
            the_same(&format!("saved_as_long_{short}"), |folder| {
                std::fs::write(folder.join(name), format!("new {name}\n"))
            });
            the_same(&format!("deleted_{short}"), |folder| std::fs::remove_file(folder.join(name)));
            the_same(&format!("made_again_{short}"), |folder| {
                std::fs::remove_file(folder.join(name))?;
                std::fs::write(folder.join(name), format!("old {name}\n"))
            });
            the_same(&format!("capitals_{short}"), |folder| {
                std::fs::rename(folder.join(name), folder.join(name.to_uppercase().replace("FOLDER", "folder")))
            });
        }
        the_same("folder_renamed", |folder| std::fs::rename(folder.join("folder"), folder.join("moved")));
    }

    /// While the file is open here, a program that does not share the deletion gets its error. The move goes on and loses nothing.
    #[test]
    fn another_program_gets_its_error_and_the_move_goes_on() {
        let mut scene = scene("another");
        let token = scene.prove(crate::Cancel::new()).unwrap();
        let path = scene.folder.join("changes.txt");
        let theirs = as_others_do(&path).err().and_then(|error| error.raw_os_error());
        assert_eq!(theirs, cfg!(windows).then_some(USED_BY_ANOTHER));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "old changes.txt\n");
        let (said, _) = scene.end(token);
        assert_eq!(said, Vec::<String>::new());
        as_others_do(&path).unwrap();
    }

    /// Nothing of the move is open after it was refused or cancelled, or after a panic, nor while a program runs.
    #[test]
    fn a_file_can_be_opened_by_anybody_afterwards() {
        let free = |scene: &Scene, when: &str| {
            for path in all().filter(|path| path != "goes.txt") {
                as_others_do(&scene.folder.join(&path)).unwrap_or_else(|error| panic!("{when}: {path}: {error}"));
            }
        };
        let scene = scene("afterwards");
        std::fs::write(scene.folder.join("goes.txt"), "an edit\n").unwrap();
        assert!(scene.prove(crate::Cancel::new()).is_err());
        free(&scene, "refused");
        std::fs::write(scene.folder.join("goes.txt"), "old goes.txt\n").unwrap();
        run(&scene.folder, &["update-index", "-q", "--refresh"]);
        let token = scene.prove(crate::Cancel::new()).unwrap();
        assert_eq!(as_others_do(&scene.folder.join("changes.txt")).is_err(), cfg!(windows));
        drop(token);
        free(&scene, "cancelled");
        let token = scene.prove(crate::Cancel::new()).unwrap();
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _token = token;
            panic!("on purpose");
        }));
        assert!(panicked.is_err());
        free(&scene, "a panic");
        let token = scene.prove(crate::Cancel::new()).unwrap();
        let_go();
        free(&scene, "a program runs");
        drop(token);
    }

    /// Above the limit a file is closed after its look and goes as it did before: the move ends the same.
    #[test]
    fn a_move_of_more_files_than_are_kept_ends_the_same() {
        let ended = [MOST, 2, 0].map(|most| {
            LIMIT.set(most);
            let mut scene = scene(&format!("limit_{most}"));
            let token = scene.prove(crate::Cancel::new()).unwrap();
            let held = Arc::clone(&token.0.held);
            let kept = if cfg!(windows) { most.min(6) } else { 0 };
            assert_eq!(held.files().len(), kept);
            let ended = scene.end(token);
            assert_eq!(held.used.load(Ordering::Relaxed), kept);
            ended
        });
        LIMIT.set(MOST);
        assert_eq!(ended[0].0, Vec::<String>::new());
        assert_eq!(ended[1], ended[0]);
        assert_eq!(ended[2], ended[0]);
    }

    /// A program of the person's that is started meanwhile finds every file free: a hook opens one without sharing its deletion.
    #[test]
    fn a_hook_can_open_the_old_files() {
        let scene = scene("hook");
        let text = |path: PathBuf| path.display().to_string().replace('\\', "/");
        let (file, said) = (text(scene.folder.join("changes.txt")), text(scene.folder.join(".git/hook-said")));
        let open = match cfg!(windows) {
            true => format!(
                "powershell.exe -NoProfile -NonInteractive -Command \"[IO.File]::Open('{file}', 'Open', 'Read', 'Read').Close()\""
            ),
            false => format!("cat '{file}'"),
        };
        let hook = format!(
            "#!/bin/sh\n[ \"$1\" = prepared ] || exit 0\n\
             {open} >>'{said}' 2>&1 || exit 1\n\
             echo opened >>'{said}'\n"
        );
        let hooks = scene.folder.join(".git/hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        write_hook(hooks.join("reference-transaction"), hook).unwrap();
        let location = scene.engine.open(&scene.folder).unwrap();
        let done = scene.engine.switch(&location, "next", None, &crate::Cancel::new());
        let said = std::fs::read_to_string(&said).unwrap_or_default();
        println!("EVIDENCE|held files, a hook|{done:?}; {said}");
        done.unwrap();
        assert!(said.contains("opened"), "{said}");
        assert_eq!(std::fs::read_to_string(scene.folder.join("changes.txt")).unwrap(), "the new text\n");
    }

    #[cfg(windows)]
    #[test]
    fn no_program_inherits_a_handle() {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::{GetHandleInformation, HANDLE_FLAG_INHERIT};
        let scene = scene("inherited");
        let token = scene.prove(crate::Cancel::new()).unwrap();
        for file in token.0.held.files().values() {
            let mut flags = 0;
            // SAFETY: an open handle and a place for its flags.
            assert_ne!(unsafe { GetHandleInformation(file.as_raw_handle(), &mut flags) }, 0);
            assert_eq!(flags & HANDLE_FLAG_INHERIT, 0);
        }
    }
}
