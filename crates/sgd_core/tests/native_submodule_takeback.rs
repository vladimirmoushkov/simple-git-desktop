//! An add of a submodule that fails is taken back beside another program that writes the same two files, `.git/config` and
//! `.gitmodules`: what that program saved stays, and what the add wrote goes or is named.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::Cancel;
use sgd_core::native_write::set_failpoint;
use std::path::{Path, PathBuf};
use support::*;

/// A checkout with a submodule `old` in `.gitmodules` (or without that file) and `own` at the end of `.git/config`, whose
/// index is locked, so that an add fails after it wrote both files. Returns the checkout and the address to add.
fn superproject(sandbox: &Sandbox, modules: bool, own: &str) -> (PathBuf, String) {
    std::fs::write(&environment().global, "[protocol \"file\"]\n\tallow = always\n").unwrap();
    let [far, sup] = ["far", "sup"].map(|name| {
        let folder = sandbox.path(name);
        std::fs::create_dir_all(&folder).unwrap();
        git_ok(&folder, &["init", "-q", "--initial-branch=main"]);
        write(&folder, "a.txt", "a\n");
        folder
    });
    if modules {
        write(&sup, ".gitmodules", "[submodule \"old\"]\n\tpath = old\n\turl = /old\n");
    }
    for folder in [&far, &sup] {
        git_ok(folder, &["add", "."]);
        git_dated_ok(folder, T0, &["commit", "-q", "-m", "one"]);
    }
    append(&sup.join(".git/config"), own);
    std::fs::write(sup.join(".git/index.lock"), "").unwrap();
    (sup, far.to_str().unwrap().replace('\\', "/"))
}

fn append(file: &Path, text: &str) {
    let before = std::fs::read(file).unwrap_or_default();
    std::fs::write(file, [&before, text.as_bytes()].concat()).unwrap();
}

/// Adds `libs` while `write` is the other program at `step`; the add fails at the locked index. Returns the error.
fn failed_add(sup: &Path, address: &str, step: &'static str, write: impl Fn() + 'static) -> String {
    let (git, location) = (native(), location(sup));
    let seen = std::rc::Rc::new(std::cell::Cell::new(0));
    let count = seen.clone();
    set_failpoint(Some(Box::new(move |at| {
        if at == step {
            count.set(count.get() + 1);
            write();
        }
        None
    })));
    let result = git.add_submodule(&location, address, "libs", None, None, &Cancel::new());
    set_failpoint(None);
    assert_eq!(seen.get(), 1, "{step} was not reached once: {result:?}");
    let error = format!("{:#}", result.expect_err("the index is locked"));
    assert!(error.contains("index.lock"), "{error}");
    assert!(!sup.join("libs").exists() && !sup.join(".git/modules/libs").exists(), "{error}");
    error
}

fn text_of(file: &Path) -> String {
    std::fs::read_to_string(file).unwrap_or_else(|_| "(no file)".to_string())
}

const THEIRS: &str = "[their]\n\tsetting = new\n";
const THEIR_MODULE: &str = "[submodule \"theirs\"]\n\tpath = theirs\n\turl = /theirs\n";

/// What another program saves while the clone runs (minutes, for a large one) is there after the add was taken back.
#[test]
fn a_failed_add_of_a_submodule_keeps_what_was_saved_during_its_clone() {
    for modules in [true, false] {
        let sandbox = Sandbox::new("takeback_add_during");
        let (sup, far) = superproject(&sandbox, modules, "");
        let (config, module_file) = (sup.join(".git/config"), sup.join(".gitmodules"));
        // (one of the settings is the submodule's own address)
        let set = format!("{THEIRS}[submodule \"libs\"]\n\turl = /theirs\n");
        let expected = (format!("{}{set}", text_of(&config)), {
            let there = if modules { text_of(&module_file) } else { String::new() };
            format!("{there}{THEIR_MODULE}")
        });
        let files = (config.clone(), module_file.clone());
        let error = failed_add(&sup, &far, "submodule-add:placed", move || {
            append(&files.0, &set);
            append(&files.1, THEIR_MODULE);
        });
        assert_eq!((text_of(&config), text_of(&module_file)), expected, "{modules}: {error}");
    }
}

/// What another program saves after the add wrote its settings stays, and those go: a value that was replaced comes back.
/// `.gitmodules` is then left as it is and named.
#[test]
fn a_failed_add_of_a_submodule_keeps_what_was_saved_after_it_wrote() {
    for (modules, own) in [(true, ""), (false, ""), (true, "[submodule \"libs\"]\n\turl = /mine\n\tnote = J\n")] {
        let sandbox = Sandbox::new("takeback_add_after");
        let (sup, far) = superproject(&sandbox, modules, own);
        let (config, module_file) = (sup.join(".git/config"), sup.join(".gitmodules"));
        let expected = format!("{}{THEIRS}", text_of(&config));
        let files = (config.clone(), module_file.clone());
        let error = failed_add(&sup, &far, "submodule-add:undo", move || {
            append(&files.0, THEIRS);
            append(&files.1, THEIR_MODULE);
        });
        assert_eq!(text_of(&config), expected, "{modules}: {error}");
        assert!(text_of(&module_file).ends_with(THEIR_MODULE), "{modules}: {}", text_of(&module_file));
        assert!(error.contains(".gitmodules"), "{error}");
    }
}

/// Another program gives the submodule's address a value of its own after the add wrote it: that one stays, and is named.
#[test]
fn a_failed_add_of_a_submodule_keeps_an_address_that_somebody_else_has_set_since() {
    let sandbox = Sandbox::new("takeback_add_value");
    let (sup, far) = superproject(&sandbox, true, "");
    let (config, module_file) = (sup.join(".git/config"), sup.join(".gitmodules"));
    let (before, modules) = (text_of(&config), text_of(&module_file));
    let (file, ours) = (config.clone(), far.clone());
    let error = failed_add(&sup, &far, "submodule-add:undo", move || {
        std::fs::write(&file, text_of(&file).replace(&format!("url = {ours}"), "url = /theirs")).unwrap();
    });
    assert_eq!(text_of(&config), format!("{before}[submodule \"libs\"]\n\turl = /theirs\n"), "{error}");
    assert!(error.contains("submodule.libs.url = /theirs"), "{error}");
    assert_eq!(text_of(&module_file), modules);
}
