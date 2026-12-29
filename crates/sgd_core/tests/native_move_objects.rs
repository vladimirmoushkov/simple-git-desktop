//! Before a switch changes anything it asks for every object that it is going to write. Many are looked at by several threads:
//! the answer is the same.

mod common;

use common::{Sandbox, run};
use sgd_core::native_write::set_failpoint;
use sgd_core::{Cancel, Git};
use std::path::{Path, PathBuf};

fn name(number: usize) -> String {
    format!("d{:02}/f{number:04}.txt", number / 40)
}

/// `side` changes `count` files; each object is a file of its own.
fn repository(sandbox: &Sandbox, count: usize) -> PathBuf {
    let folder = sandbox.init("repository");
    run(&folder, &["config", "gc.auto", "0"]);
    for text in ["main", "side"] {
        for number in 0..count {
            sandbox.write(&folder, &name(number), &format!("{text} {number}\n"));
        }
        run(&folder, &["add", "-A"]);
        // (a commit of another time has another name, and once in a while that lies in the folder a test closes)
        let when = [("GIT_AUTHOR_DATE", "1600000000 +0000"), ("GIT_COMMITTER_DATE", "1600000000 +0000")];
        common::run_with(&when, &folder, &["commit", "--quiet", "-m", text]);
        if text == "main" {
            run(&folder, &["switch", "--quiet", "-c", "side"]);
        }
    }
    run(&folder, &["switch", "--quiet", "main"]);
    folder
}

fn engine() -> Git {
    common::git_executable(); // the shared test environment is in place first
    common::native([])
}

fn switch(git: &Git, folder: &Path, cancel: &Cancel) -> anyhow::Result<()> {
    git.switch(&git.open(folder)?, "side", None, cancel)
}

/// Nothing was moved and no lock is left.
fn is_as_before(folder: &Path) {
    assert_eq!(run(folder, &["branch", "--show-current"]).trim(), "main");
    assert_eq!(run(folder, &["status", "--porcelain"]), "");
    for lock in ["HEAD.lock", "index.lock"] {
        assert!(!folder.join(".git").join(lock).exists(), "{lock}");
    }
}

#[test]
fn missing_objects_are_named_the_same_whoever_finds_them() {
    for (count, missing) in [(5, &[1, 3][..]), (900, &[611, 40, 899, 300, 301, 7, 520])] {
        let sandbox = Sandbox::new("move_objects_missing");
        let folder = repository(&sandbox, count);
        for number in missing {
            let id = run(&folder, &["rev-parse", &format!("side:{}", name(*number))]);
            let (folder_name, file) = id.trim().split_at(2);
            std::fs::remove_file(folder.join(".git").join("objects").join(folder_name).join(file)).unwrap();
        }
        let git = engine();
        // (with a hook every step runs on this thread, in order)
        set_failpoint(Some(Box::new(|_| None)));
        let one_thread = switch(&git, &folder, &Cancel::new());
        set_failpoint(None);
        let expected = format!("{:#}", one_thread.expect_err("objects are missing"));
        let mut sorted = missing.to_vec();
        sorted.sort_unstable();
        let mut first: Vec<String> = sorted.iter().take(5).map(|number| name(*number)).collect();
        if sorted.len() > 5 {
            first.push("...".to_string());
        }
        assert!(expected.contains(&format!("not in the repository: {}; nothing", first.join(", "))), "{expected}");
        for _ in 0..25 {
            let said = format!("{:#}", switch(&git, &folder, &Cancel::new()).expect_err("objects are missing"));
            assert_eq!(said, expected);
        }
        is_as_before(&folder);
    }
}

/// The refusal says what is wrong with the object's own file: it is damaged, or it or its folder cannot be opened. The object
/// is not found in each case, as before.
#[test]
fn an_object_that_is_there_but_cannot_be_read_is_not_called_absent() {
    let cases: &[&str] =
        if cfg!(unix) { &["damaged", "empty", "closed file", "closed folder"] } else { &["damaged", "empty"] };
    for case in cases {
        let sandbox = Sandbox::new("move_objects_unread");
        let folder = repository(&sandbox, 5);
        let id = run(&folder, &["rev-parse", &format!("side:{}", name(2))]);
        let (short, rest) = id.trim().split_at(2);
        let objects = folder.join(".git").join("objects").join(short);
        let file = objects.join(rest);
        let expected = match *case {
            "damaged" | "empty" => {
                std::fs::remove_file(&file).unwrap();
                std::fs::write(&file, if *case == "empty" { "" } else { "no object" }).unwrap();
                format!(
                    "the file of an object the move needs is damaged (objects/{short}/{rest}): {}; nothing",
                    name(2)
                )
            }
            "closed file" => {
                close(&file);
                format!("cannot be opened (objects/{short}/{rest}: permission denied): {}; nothing", name(2))
            }
            _ => {
                close(&objects);
                format!("the folder objects/{short} cannot be opened (permission denied): {}; nothing", name(2))
            }
        };
        if case.starts_with("closed") && std::fs::File::open(&file).is_ok() {
            eprintln!("skipped, not run: {case} (this user may open everything)");
            open(if *case == "closed file" { &file } else { &objects });
            continue;
        }
        let said = format!("{:#}", switch(&engine(), &folder, &Cancel::new()).expect_err(case));
        open(&file);
        open(&objects);
        open(&file);
        assert!(said.contains(&expected), "{case}: {said}");
        is_as_before(&folder);
    }
}

#[cfg(unix)]
fn close(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000)).unwrap();
}

#[cfg(unix)]
fn open(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    // (a file in a folder that is closed cannot be changed yet)
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
}

#[cfg(not(unix))]
fn close(_: &Path) {}

#[cfg(not(unix))]
fn open(_: &Path) {}

#[test]
fn a_cancel_an_error_and_a_panic_during_the_look_refuse_the_move() {
    for count in [5, 900] {
        let sandbox = Sandbox::new("move_objects_stop");
        let folder = repository(&sandbox, count);
        let git = engine();
        let at_the_third = |action: Box<dyn Fn() -> Option<bool>>| {
            let looks = std::cell::Cell::new(0);
            set_failpoint(Some(Box::new(move |step| {
                looks.set(looks.get() + u32::from(step == "move:object"));
                if step == "move:object" && looks.get() == 3 { action() } else { None }
            })));
        };
        let cancel = Cancel::new();
        let theirs = cancel.clone();
        at_the_third(Box::new(move || {
            theirs.cancel();
            None
        }));
        let error = switch(&git, &folder, &cancel).expect_err("cancelled");
        assert!(sgd_core::is_cancelled(&error), "{error:#}");
        is_as_before(&folder);

        at_the_third(Box::new(|| Some(false)));
        let said = format!("{:#}", switch(&git, &folder, &Cancel::new()).expect_err("not looked at"));
        assert!(said.contains(&name(2)) && said.contains("nothing was changed"), "{said}");
        is_as_before(&folder);

        at_the_third(Box::new(|| Some(true)));
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| switch(&git, &folder, &Cancel::new())));
        set_failpoint(None);
        assert!(!matches!(caught, Ok(Ok(()))), "a panic is no success");
        is_as_before(&folder);

        // (and without any of these it goes)
        switch(&git, &folder, &Cancel::new()).unwrap();
        assert_eq!(run(&folder, &["status", "--porcelain"]), "");
        assert_eq!(std::fs::read_to_string(folder.join(name(count - 1))).unwrap(), format!("side {}\n", count - 1));
    }
}
