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
        sandbox.commit(&folder, text);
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
