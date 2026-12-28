//! Folders on the disk that are as deep as a path is long: of references, a template, the ignore files, and empty ones
//! where a file has to go. Every walk works on a thread with half a megabyte of stack, the smallest that a background job
//! gets on any system, and gives what Git gives. (Deep trees in the objects: tests/native_deep_folders.rs.) Not on
//! Windows, where Git takes no path that is long enough.
#![cfg(unix)]

mod common;

use common::{Sandbox, run};
use sgd_core::{Cancel, IgnoreAnswer};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// The longest path that is made here (a system takes 4,096 bytes, macOS 1,024; a lock file and a longer folder need some).
const LONGEST: usize = if cfg!(target_os = "macos") { 900 } else { 3_800 };

/// `d/d/…/`, as deep as it can be below `top`.
fn deep(top: &Path) -> String {
    let count = (LONGEST - top.as_os_str().len()) / 2;
    assert!(count > if cfg!(target_os = "macos") { 300 } else { 1_700 }, "only {count} folders");
    "d/".repeat(count)
}

fn on_a_small_stack<T: Send>(job: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|scope| {
        let thread = std::thread::Builder::new().stack_size(512 * 1024);
        thread.spawn_scoped(scope, job).unwrap().join().expect("it ended well")
    })
}

/// Every folder below `top` and `top` itself, each before those in it, and every file.
fn everything(top: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let (mut folders, mut files, mut at) = (vec![top.to_path_buf()], Vec::new(), 0);
    while let Some(folder) = folders.get(at).cloned() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() { folders.push(entry.path()) } else { files.push(entry.path()) }
        }
        at += 1;
    }
    (folders, files)
}

/// A sandbox that is taken away folder by folder: the standard library's way opens all of them at once.
struct Bench(Sandbox);

impl Drop for Bench {
    fn drop(&mut self) {
        let (folders, files) = everything(&self.0.root);
        files.iter().for_each(|file| drop(std::fs::remove_file(file)));
        folders.iter().skip(1).rev().for_each(|folder| drop(std::fs::remove_dir(folder)));
    }
}

fn bench(name: &str) -> Bench {
    // Git keeps every folder on the way open, and a system may allow no more than 256 files (the app opens one after the
    // other)
    let mut files = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: only the limit of this process is raised, as far as the process may
    unsafe {
        assert_eq!(libc::getrlimit(libc::RLIMIT_NOFILE, &mut files), 0);
        files.rlim_cur = files.rlim_cur.max(files.rlim_max.min(8_192));
        assert_eq!(libc::setrlimit(libc::RLIMIT_NOFILE, &files), 0);
    }
    Bench(Sandbox::new(name))
}

/// A repository with two commits: the older and the newer.
fn repository(bench: &Bench, name: &str) -> (PathBuf, [String; 2]) {
    let work = bench.0.init(name);
    let ids = ["one", "two"].map(|text| {
        bench.0.write(&work, "a", text);
        bench.0.commit(&work, text)
    });
    (work, ids)
}

/// A branch whose file is that deep; its name.
fn deep_branch(work: &Path, id: &str) -> (String, PathBuf) {
    branch_in(work, &deep(&work.join(".git/refs/heads")), id)
}

/// The branch `x` in `folders`.
fn branch_in(work: &Path, folders: &str, id: &str) -> (String, PathBuf) {
    let name = format!("{folders}x");
    let file = work.join(".git/refs/heads").join(&name);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, format!("{id}\n")).unwrap();
    assert!(run(work, &["for-each-ref"]).contains(&name), "Git lists it");
    (name, file)
}

#[test]
fn a_change_of_a_deep_branch_is_seen() {
    let bench = bench("deep_stamp");
    let (work, [old, new]) = repository(&bench, "work");
    let (_, file) = deep_branch(&work, &old);
    let stamp = || {
        on_a_small_stack(|| {
            let engine = common::native(Vec::new());
            engine.read_repository_stamp(&engine.open(&work).unwrap())
        })
    };
    let before = stamp();
    assert_eq!(before.references, stamp().references);
    std::fs::write(&file, format!("{new}\n")).unwrap();
    assert_ne!(before.references, stamp().references);
}

#[test]
fn a_deep_branch_is_listed() {
    let bench = bench("deep_branches");
    let (work, [old, _]) = repository(&bench, "work");
    deep_branch(&work, &old);
    let ours: Vec<String> = on_a_small_stack(|| {
        let engine = common::native(Vec::new());
        let found = engine.branches(&engine.open(&work).unwrap()).unwrap();
        found.into_iter().map(|branch| branch.name).collect()
    });
    let git = run(&work, &["for-each-ref", "--format=%(refname:short)", "refs/heads"]);
    assert_eq!(ours, git.lines().collect::<Vec<_>>());
}

/// The names that are too long for libgit2 are read by the app itself: broken ones, one that leads to another, and packed
/// ones.
#[test]
fn deep_branches_of_every_kind_are_listed_as_git_lists_them() {
    every_kind_is_listed(&deep(&std::env::temp_dir()));
}

/// The same with names that libgit2 opens: beside a broken one its own list is asked. That one ended at the hundredth
/// folder, and there was no branch at all.
#[test]
fn branches_of_every_kind_in_300_folders_are_listed_as_git_lists_them() {
    every_kind_is_listed(&"d/".repeat(300));
}

fn every_kind_is_listed(folders: &str) {
    let bench = bench("deep_kinds");
    let (work, [old, new]) = repository(&bench, "work");
    let folders = &folders[..folders.len().min(deep(&work.join(".git/refs/heads")).len())];
    let (name, file) = branch_in(&work, folders, &old);
    let write = |last: &str, text: &str| std::fs::write(file.with_file_name(last), text).unwrap();
    write("upper", &format!("{}\n", new.to_uppercase()));
    write("bare", &new);
    write("short", &format!("{}\n", &new[..20]));
    write("longer", &format!("{new}0\n"));
    write("zeros", &format!("{}\n", "0".repeat(new.len())));
    write("empty", "");
    write("leads", "ref: refs/heads/main\n");
    write("x.lock", "");
    let compare = |what: &str, some: usize| {
        let ours: Vec<String> = on_a_small_stack(|| {
            let engine = common::native(Vec::new());
            let place = engine.open(&work).unwrap();
            let library = |all: git2::References<'_>| all.map(|one| one.map(drop)).collect::<Vec<_>>();
            let library = git2::Repository::open(&work).unwrap().references().map(library);
            println!("EVIDENCE|{what}|{} bytes|the library {library:?}", file.as_os_str().len());
            let found = engine.branches(&place).unwrap_or_else(|error| panic!("{what}: {error:#}"));
            found.into_iter().map(|branch| branch.name).collect()
        });
        // (the app shows no branch that only leads to another)
        let git = run(&work, &["for-each-ref", "--format=%(symref)%(refname:lstrip=2)", "refs/heads"]);
        let git: Vec<&str> = git.lines().filter(|name| !name.starts_with("refs/heads/main")).collect();
        let ends = |names: &[String]| names.iter().map(|name| name[name.len() - 4..].to_string()).collect::<Vec<_>>();
        println!("EVIDENCE|{what}|{:?}", ends(&ours));
        assert_eq!(ours, git, "{what}");
        assert_eq!(ours.len(), some, "{what}: {:?}", ends(&ours));
        assert!(ours.contains(&name), "{what}");
    };
    compare("files", 4);
    for last in ["short", "longer", "zeros", "empty", "x.lock"] {
        std::fs::remove_file(file.with_file_name(last)).unwrap();
    }
    run(&work, &["pack-refs", "--all"]);
    assert!(!file.exists(), "Git packed it");
    compare("packed", 4);
}

#[test]
fn a_fetch_beside_a_deep_branch_does_what_git_does() {
    let bench = bench("deep_fetch");
    let (source, _) = repository(&bench, "source");
    let [git, ours] = ["git", "ours"].map(|who| {
        let (work, [old, _]) = repository(&bench, who);
        deep_branch(&work, &old);
        run(&work, &["remote", "add", "origin", source.to_str().unwrap()]);
        work
    });
    run(&git, &["fetch", "--quiet", "origin"]);
    on_a_small_stack(|| {
        let engine = common::native(Vec::new());
        engine.fetch(&engine.open(&ours).unwrap(), &Cancel::new(), None).unwrap();
    });
    let names = |work: &Path| run(work, &["for-each-ref", "--format=%(refname)", "refs/remotes"]);
    assert_eq!(names(&ours), names(&git));
    assert!(names(&ours).contains("refs/remotes/origin/main"));
}

/// Every write asks first whether an object is replaced. Folders without a file are no replacement.
#[test]
fn a_commit_beside_deep_empty_folders_of_replacements() {
    let bench = bench("deep_replaced");
    let (work, [_, new]) = repository(&bench, "work");
    let replace = work.join(".git/refs/replace");
    std::fs::create_dir_all(replace.join(deep(&replace))).unwrap();
    on_a_small_stack(|| {
        let engine = common::native(Vec::new());
        engine.create_branch(&engine.open(&work).unwrap(), "made").unwrap();
    });
    assert_eq!(run(&work, &["rev-parse", "made"]).trim(), new);
}

/// The copy of the template and the rights of a shared repository, which are given to all of it.
#[test]
fn a_shared_repository_from_a_deep_template_is_gits() {
    // (in a process of its own: the engine reads one file of the person's settings for as long as a process lives)
    const ALONE: &str = "DEEP_TEMPLATE_ALONE";
    if std::env::var_os(ALONE).is_none() {
        let name = "a_shared_repository_from_a_deep_template_is_gits";
        let program = std::env::current_exe().unwrap();
        let done = std::process::Command::new(program).args(["--exact", name]).env(ALONE, "1").output().unwrap();
        let said = String::from_utf8_lossy(&[done.stdout, done.stderr].concat()).into_owned();
        assert!(done.status.success() && said.contains("1 passed"), "{said}");
        return;
    }
    let bench = bench("deep_template");
    let template = bench.0.path(&["template"]);
    // (the copy is in a longer folder)
    let below = &deep(&template)[60..];
    std::fs::create_dir_all(template.join(below)).unwrap();
    std::fs::write(template.join(below).join("file"), "text\n").unwrap();
    let global = bench.0.path(&["global"]);
    let folder = template.to_str().unwrap();
    std::fs::write(
        &global,
        format!("[init]\n\tdefaultBranch = main\n\ttemplateDir = {folder}\n[core]\n\tsharedRepository = group\n"),
    )
    .unwrap();
    let git = bench.0.path(&["git"]);
    let made = common::command().env("GIT_CONFIG_GLOBAL", &global).args(["init", "-q"]).arg(&git).output().unwrap();
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    let ours = bench.0.path(&["ours"]);
    on_a_small_stack(|| {
        let settings = [("GIT_CONFIG_GLOBAL", global.to_str().unwrap()), ("GIT_CONFIG_NOSYSTEM", "1")];
        let engine = common::native(settings.map(|(name, value)| (name.to_string(), value.to_string())));
        sgd_core::native_write::init::init(&engine, &ours, "main").unwrap();
    });
    let shown = |top: &Path| {
        let (folders, files) = everything(&top.join(".git/d"));
        let mode = |path: &PathBuf| {
            (path.strip_prefix(top).unwrap().to_path_buf(), path.metadata().unwrap().permissions().mode())
        };
        folders.iter().chain(&files).map(mode).collect::<Vec<_>>()
    };
    assert_eq!(shown(&ours), shown(&git));
    assert_eq!(std::fs::read_to_string(ours.join(".git").join(below).join("file")).unwrap(), "text\n");
}

#[test]
fn the_ignore_files_above_a_deep_path_are_asked() {
    let bench = bench("deep_ignore");
    let (work, _) = repository(&bench, "work");
    let below = deep(&work);
    std::fs::create_dir_all(work.join(&below)).unwrap();
    std::fs::write(work.join(".gitignore"), "*.log\n").unwrap();
    std::fs::write(work.join(&below).join(".gitignore"), "!kept.log\n").unwrap();
    let paths = ["a.log", "kept.log", "a.txt"].map(|name| format!("{below}{name}"));
    let answers = on_a_small_stack(|| {
        let engine = common::native(Vec::new());
        let bytes: Vec<Vec<u8>> = paths.iter().map(|path| path.clone().into_bytes()).collect();
        sgd_core::pattern_probe::ignored(&engine, &engine.open(&work).unwrap(), &bytes)
    });
    for (path, answer) in paths.iter().zip(answers) {
        let git = common::command().current_dir(&work).args(["check-ignore", "-q", path]).status().unwrap();
        let right = if git.success() { IgnoreAnswer::Ignored } else { IgnoreAnswer::NotIgnored };
        assert_eq!(answer, right, "{}", &path[path.len() - 10..]);
    }
}

/// A repository on `main`, whose branch `file` adds the files `a` and `x`.
fn with_a_file_to_come(bench: &Bench, name: &str) -> PathBuf {
    let work = bench.0.init(name);
    bench.0.write(&work, "first", "1");
    bench.0.commit(&work, "one");
    run(&work, &["switch", "--quiet", "-c", "file"]);
    bench.0.write(&work, "a", "a");
    bench.0.write(&work, "x", "a file");
    bench.0.commit(&work, "two");
    run(&work, &["switch", "--quiet", "main"]);
    work
}

#[test]
fn a_file_takes_the_place_of_deep_empty_folders() {
    let bench = bench("deep_empty");
    let [git, ours] = ["git", "ours"].map(|who| {
        let work = with_a_file_to_come(&bench, who);
        std::fs::create_dir_all(work.join("x").join(deep(&work.join("x")))).unwrap();
        work
    });
    run(&git, &["switch", "--quiet", "file"]);
    on_a_small_stack(|| {
        let engine = common::native(Vec::new());
        engine.switch(&engine.open(&ours).unwrap(), "file", None, &Cancel::new()).unwrap();
    });
    for work in [git, ours] {
        assert_eq!(std::fs::read_to_string(work.join("x")).unwrap(), "a file");
    }
}

/// Another program puts a file into one of the empty folders after the switch has looked at them, and before it writes
/// there: the file stays, the person is told, and the other folders are not taken away either.
#[test]
fn a_folder_that_got_a_file_meanwhile_is_left_whole() {
    let bench = bench("folder_got_a_file");
    let work = with_a_file_to_come(&bench, "work");
    let folder = work.join("x");
    (0..20).for_each(|at| std::fs::create_dir_all(folder.join(format!("{at}/in"))).unwrap());
    let theirs = folder.join("7/in/theirs");
    let engine = common::native(Vec::new());
    let place = engine.open(&work).unwrap();
    let (file, mut is_written) = (theirs.clone(), false);
    sgd_core::native_write::set_failpoint(Some(Box::new(move |step: &str| {
        if step == "worktree:create:a" && !is_written {
            std::fs::write(&file, "theirs").unwrap();
            is_written = true;
        }
        None
    })));
    let result = engine.switch_noticing(&place, "file", None, &Cancel::new());
    sgd_core::native_write::set_failpoint(None);
    let said = match result {
        Ok(notices) => notices.join("\n"),
        Err(error) => format!("{error:#}"),
    };
    println!("EVIDENCE|{said}");
    assert!(said.contains("x is a folder with files in it and was not replaced"), "{said}");
    assert_eq!(std::fs::read_to_string(&theirs).unwrap(), "theirs");
    let left = everything(&folder).0.len();
    assert_eq!(left, 41, "folders were taken away");
}
