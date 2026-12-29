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
    allow_folders();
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
    let error = failed_add_beside(sup, address, step, write);
    assert!(!sup.join("libs").exists() && !sup.join(".git/modules/libs").exists(), "{error}");
    error
}

fn failed_add_beside(sup: &Path, address: &str, step: &'static str, write: impl Fn() + 'static) -> String {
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

/// A file of the new submodule that somebody saves before the add fails is theirs: it stays and is named, with the
/// repository that has what it was changed from. The files nobody touched go.
#[test]
fn a_failed_add_of_a_submodule_keeps_a_file_that_was_saved_in_it() {
    type Save = fn(&Path);
    let ways: [(&str, Save); 3] = [
        ("written in place", |file| append(file, "mine\n")),
        ("replaced, as editors do", |file| {
            let beside = file.with_file_name("save.tmp");
            std::fs::write(&beside, "a\nmine\n").unwrap();
            std::fs::rename(&beside, file).unwrap();
        }),
        ("of the same size and time", |file| {
            let time = std::fs::metadata(file).unwrap().modified().unwrap();
            let beside = file.with_file_name("save.tmp");
            std::fs::write(&beside, "c\n").unwrap();
            std::fs::File::options().write(true).open(&beside).unwrap().set_modified(time).unwrap();
            std::fs::rename(&beside, file).unwrap();
        }),
    ];
    // (Windows tells no identity with the size and the times)
    for (way, save) in ways.into_iter().take(if cfg!(unix) { 3 } else { 2 }) {
        for step in ["submodule-add:placed", "submodule-add:undo"] {
            let sandbox = Sandbox::new("takeback_add_saved");
            let (sup, far) = superproject(&sandbox, true, "");
            let far_folder = PathBuf::from(&far);
            write(&far_folder, "sub/b.txt", "b\n");
            write(&far_folder, "sub/deep/c.txt", "c\n");
            git_ok(&far_folder, &["add", "."]);
            git_dated_ok(&far_folder, T0 + 1, &["commit", "-q", "-m", "two"]);
            let (config, modules) = (text_of(&sup.join(".git/config")), text_of(&sup.join(".gitmodules")));
            let file = sup.join("libs/sub/b.txt");
            let theirs = file.clone();
            let error = failed_add_beside(&sup, &far, step, move || save(&theirs));
            let expected = if way.starts_with("of the same") { "c\n" } else { "mine\n" };
            assert!(text_of(&file).ends_with(expected), "{way}, {step}: {error}");
            assert!(error.contains("changed after they were written"), "{way}, {step}: {error}");
            assert!(error.replace('\\', "/").contains("libs/sub/b.txt"), "{way}, {step}: {error}");
            assert!(error.replace('\\', "/").contains(".git/modules/libs"), "{way}, {step}: {error}");
            for gone in ["libs/a.txt", "libs/sub/deep"] {
                assert!(!sup.join(gone).exists(), "{way}, {step}: {gone} was left");
                assert!(!error.replace('\\', "/").contains(gone), "{way}, {step}: {error}");
            }
            // the settings are taken back, and what the file was changed from is there
            assert_eq!(text_of(&sup.join(".git/config")), config, "{way}, {step}");
            assert_eq!(text_of(&sup.join(".gitmodules")), modules, "{way}, {step}");
            assert_eq!(git_ok(&sup.join("libs"), &["show", "HEAD:sub/b.txt"]), "b\n", "{way}, {step}");
            git_ok(&sup.join("libs"), &["fsck", "--strict"]);
        }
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
    const URL: &str = "https://user:pa/ss@word@example.com/r.git";
    let sandbox = Sandbox::new("takeback_add_value");
    let (sup, far) = superproject(&sandbox, true, "");
    let (config, module_file) = (sup.join(".git/config"), sup.join(".gitmodules"));
    let (before, modules) = (text_of(&config), text_of(&module_file));
    let (file, ours) = (config.clone(), far.clone());
    let error = failed_add(&sup, &far, "submodule-add:undo", move || {
        std::fs::write(&file, text_of(&file).replace(&format!("url = {ours}"), &format!("url = {URL}"))).unwrap();
    });
    assert_eq!(text_of(&config), format!("{before}[submodule \"libs\"]\n\turl = {URL}\n"), "{error}");
    assert!(error.contains("submodule.libs.url in the repository's configuration was set by another"), "{error}");
    // (an address can hold a password)
    assert!(!error.contains("word") && !error.contains("example.com"), "{error}");
    assert_eq!(text_of(&module_file), modules);
}

/// `.gitmodules` as a symbolic link: Git writes through it, then cannot stage it and leaves the clone behind. The add is
/// refused before anything is done, and the link, a dangling one too, stays a link.
#[cfg(unix)]
#[test]
fn an_add_of_a_submodule_is_refused_where_gitmodules_is_a_link() {
    for target_exists in [true, false] {
        let mut answers = Vec::new();
        for engine in ["git", "native"] {
            let sandbox = Sandbox::new("takeback_add_link");
            let (sup, far) = superproject(&sandbox, false, "");
            std::fs::remove_file(sup.join(".git/index.lock")).unwrap();
            let (link, real) = (sup.join(".gitmodules"), sup.join("real.txt"));
            if target_exists {
                std::fs::write(&real, "[submodule \"old\"]\n\tpath = old\n\turl = /old\n").unwrap();
            }
            std::os::unix::fs::symlink("real.txt", &link).unwrap();
            let before =
                (text_of(&real), text_of(&sup.join(".git/config")), std::fs::read(sup.join(".git/index")).unwrap());
            if engine == "git" {
                let out = git_try(&sup, &["submodule", "add", &far, "libs"]);
                let output = out.text();
                assert!(!out.ok(), "{output}");
                assert!(output.contains("invalid path '.gitmodules'"), "{output}");
                answers.push(link.symlink_metadata().unwrap().is_symlink());
                continue;
            }
            let result = native().add_submodule(&location(&sup), &far, "libs", None, None, &Cancel::new());
            let error = format!("{:#}", result.expect_err("the link cannot be staged"));
            assert!(error.contains("invalid path '.gitmodules'"), "{error}");
            let after =
                (text_of(&real), text_of(&sup.join(".git/config")), std::fs::read(sup.join(".git/index")).unwrap());
            assert_eq!(after, before);
            assert!(!sup.join("libs").exists() && !sup.join(".git/modules").exists());
            answers.push(link.symlink_metadata().unwrap().is_symlink());
        }
        assert_eq!(answers, [true, true]);
    }
}

/// Both files keep their modes, after the add as Git leaves them and after a failed one, and the lock file has the mode
/// before the text is in it.
#[cfg(unix)]
#[test]
fn an_add_of_a_submodule_keeps_the_modes_of_the_two_files() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |file: &Path| std::fs::metadata(file).unwrap().permissions().mode() & 0o777;
    for (config_mode, modules_mode) in [(0o600, 0o640), (0o640, 0o600), (0o444, 0o444)] {
        for engine in ["git", "native", "failed"] {
            let sandbox = Sandbox::new("takeback_add_modes");
            let (sup, far) = superproject(&sandbox, true, "");
            let files = [sup.join(".git/config"), sup.join(".gitmodules")];
            for (file, mode) in files.iter().zip([config_mode, modules_mode]) {
                std::fs::set_permissions(file, std::fs::Permissions::from_mode(mode)).unwrap();
            }
            if engine != "failed" {
                std::fs::remove_file(sup.join(".git/index.lock")).unwrap();
            }
            if engine == "git" {
                git_ok(&sup, &["submodule", "add", &far, "libs"]);
            } else {
                let locks = files.clone().map(|file| PathBuf::from(format!("{}.lock", file.display())));
                let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
                let list = seen.clone();
                set_failpoint(Some(Box::new(move |at| {
                    if at == "config:written" {
                        for (index, lock) in locks.iter().enumerate().filter(|(_, lock)| lock.exists()) {
                            list.borrow_mut()
                                .push((index, std::fs::metadata(lock).unwrap().permissions().mode() & 0o777));
                        }
                    }
                    None
                })));
                let result = native().add_submodule(&location(&sup), &far, "libs", None, None, &Cancel::new());
                set_failpoint(None);
                assert_eq!(result.is_ok(), engine == "native", "{result:?}");
                let writes = [(1, modules_mode), (0, config_mode), (0, config_mode), (1, modules_mode)];
                assert_eq!(*seen.borrow(), writes[..if engine == "native" { 2 } else { 4 }], "{engine}");
            }
            assert_eq!(files.each_ref().map(|file| mode(file)), [config_mode, modules_mode], "{engine}");
        }
    }
}

/// The repository of a submodule that comes back (Git keeps it in `modules`, without `core.worktree` after a switch to a
/// commit that does not have the submodule) is connected again: its configuration has Git's text and keeps its mode.
#[cfg(unix)]
#[test]
fn a_submodule_that_comes_back_keeps_the_mode_of_its_configuration() {
    use std::os::unix::fs::PermissionsExt;
    let mut answers = Vec::new();
    for engine in ["git", "native"] {
        let sandbox = Sandbox::new("takeback_reuse_mode");
        let (sup, far) = superproject(&sandbox, true, "");
        std::fs::remove_file(sup.join(".git/index.lock")).unwrap();
        git_ok(&sup, &["submodule", "add", &far, "libs"]);
        let config = sup.join(".git/modules/libs/config");
        git_ok(&sup, &["submodule", "deinit", "--force", "libs"]);
        git_ok(&sup, &["submodule", "init", "libs"]);
        git_try(&sup, &["config", "--file", config.to_str().unwrap(), "--unset", "core.worktree"]);
        assert!(!text_of(&config).contains("worktree"), "{}", text_of(&config));
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).unwrap();
        if engine == "git" {
            git_ok(&sup, &["submodule", "update", "--init", "libs"]);
        } else {
            let paths = ["libs".to_string()];
            native().initialize_submodules(&location(&sup), &paths, None, &Cancel::new()).unwrap();
        }
        assert!(sup.join("libs/a.txt").exists(), "{engine}");
        let mode = std::fs::metadata(&config).unwrap().permissions().mode() & 0o777;
        answers.push((mode, text_of(&config).replace(&far, "<far>")));
    }
    assert!(answers[0].0 == 0o600 && answers[0].1.contains("worktree = "), "{answers:?}");
    assert_eq!(answers[1], answers[0]);
}

/// A cancel as the settings are written, while another program holds `.git/config.lock` at the undo: the settings stay, and the first
/// line does not read like that of a cancel that left nothing.
#[test]
fn a_cancelled_add_of_a_submodule_whose_settings_cannot_be_taken_back_says_so() {
    let sandbox = Sandbox::new("takeback_add_cancelled");
    let (sup, far) = superproject(&sandbox, true, "");
    let (git, location) = (native(), location(&sup));
    let cancel = Cancel::new();
    let (at_settings, lock) = (cancel.clone(), sup.join(".git/config.lock"));
    // (after the clone the add writes `.gitmodules`, then its settings: the cancel comes with the second)
    let mut writes = None;
    set_failpoint(Some(Box::new(move |at| {
        match at {
            "submodule-add:placed" => writes = Some(0),
            "config:written" => {
                if let Some(count) = &mut writes {
                    *count += 1;
                    if *count == 2 {
                        at_settings.cancel();
                    }
                }
            }
            "submodule-add:undo" => std::fs::write(&lock, "").unwrap(),
            _ => {}
        }
        None
    })));
    let result = git.add_submodule(&location, &far, "libs", None, None, &cancel);
    set_failpoint(None);
    let error = format!("{:#}", result.expect_err("cancelled"));
    assert_eq!(
        error.lines().next(),
        Some("Cancelled, but not everything could be taken back. See Details."),
        "{error}"
    );
    assert!(error.contains("submodule.libs.url is still in the repository's configuration"), "{error}");
    assert!(!sup.join("libs").exists(), "{error}");
}
