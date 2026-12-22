//! A helper thread of the attribute pass that panics must never turn its files into "nothing to do": the files it had not
//! done are done again by the calling thread, so the clone holds Git's bytes. And conversion settings that Git itself
//! refuses (`core.safecrlf=bogus`) leave the files as libgit2 wrote them and name them in the notice.
//!
//! One test, in a binary of its own: it switches a process-wide test hook on, and edits the test home's global
//! configuration.

mod common;

use common::{Sandbox, run, run_with};
use sgd_core::{Cancel, Git};
use std::path::{Path, PathBuf};

const NO_SYSTEM: [(&str, &str); 2] = [("GIT_CONFIG_NOSYSTEM", "1"), ("GIT_LFS_SKIP_SMUDGE", "1")];

fn native() -> Git {
    common::git_executable();
    let empty = std::env::temp_dir().join(format!("simplegit-workerpanic-empty-{}", std::process::id()));
    std::fs::create_dir_all(&empty).unwrap();
    common::native(vec![
        ("ProgramFiles".to_string(), empty.display().to_string()),
        ("LOCALAPPDATA".to_string(), empty.display().to_string()),
    ])
}

fn text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn files_of(root: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, folder: &Path, out: &mut std::collections::BTreeMap<String, Vec<u8>>) {
        for entry in std::fs::read_dir(folder).unwrap().flatten() {
            let path = entry.path();
            if path.file_name().is_some_and(|name| name == ".git") {
                continue;
            }
            if entry.metadata().unwrap().is_dir() {
                walk(root, &path, out);
            } else {
                out.insert(text(path.strip_prefix(root).unwrap()), std::fs::read(&path).unwrap());
            }
        }
    }
    let mut out = Default::default();
    walk(root, root, &mut out);
    out
}

fn set_global(original: &str, extra: &str) {
    let home = PathBuf::from(std::env::var_os("HOME").expect("the test home"));
    std::fs::write(home.join(".gitconfig"), format!("{original}{extra}")).unwrap();
}

#[test]
fn a_panicking_helper_leaves_no_file_unconverted_and_refused_settings_are_named() {
    let sandbox = Sandbox::new("clone_worker_panic");
    let remote = sandbox.path(&["remote.git"]);
    run(&sandbox.root, &["init", "--quiet", "--bare", "--initial-branch=main", &text(&remote)]);
    let work = sandbox.init("work");
    run(&work, &["config", "core.autocrlf", "false"]);
    // enough files for several blocks of the pass; the attributes come in a later commit, so the files are stored as written
    for number in 0..400 {
        sandbox.write(&work, &format!("d{}/f{number}.txt", number % 9), "one\ntwo\n$Id$\n");
    }
    sandbox.commit(&work, "files");
    sandbox.write(&work, ".gitattributes", "* text eol=crlf\n*.txt ident\n");
    run(&work, &["add", ".gitattributes"]);
    run(&work, &["commit", "--quiet", "-m", "attributes"]);
    run(&work, &["remote", "add", "origin", &text(&remote)]);
    run(&work, &["push", "--quiet", "origin", "main"]);

    let home = PathBuf::from(std::env::var_os("HOME").expect("the test home"));
    let original = std::fs::read_to_string(home.join(".gitconfig")).unwrap();
    let oracle = sandbox.path(&["oracle"]);
    run_with(&NO_SYSTEM, &sandbox.root, &["clone", "--quiet", "--no-hardlinks", &text(&remote), &text(&oracle)]);
    let git = native();
    // this is about the pass that follows libgit2's checkout; the writer's own workers: `native_clone_writer`
    sgd_core::set_clone_own_writer_for_tests(Some(false));

    // 1. a helper thread dies with its block: the calling thread does the files again
    sgd_core::set_clone_worker_panic_for_tests(true);
    let ours = sandbox.path(&["ours"]);
    let outcome = git.clone_repository_noticing(&text(&remote), &ours, None, &Cancel::new(), None);
    sgd_core::set_clone_worker_panic_for_tests(false);
    let (_, notes) = outcome.expect("the clone");
    assert!(notes.iter().all(|line| !line.contains("could not be")), "{notes:?}");
    let (expected, got) = (files_of(&oracle), files_of(&ours));
    assert_eq!(expected.len(), got.len());
    let different: Vec<&String> = expected.keys().filter(|name| expected[*name] != got[*name]).collect();
    assert!(different.is_empty(), "{} files differ from Git's, the first: {:?}", different.len(), different.first());
    assert!(std::str::from_utf8(&got["d0/f0.txt"]).unwrap().contains("\r\n"), "the files were not converted");

    // 1b. a helper dies inside a rewrite, before it touched the file, after it emptied it and after it wrote half of the new content: no file is left empty or unconverted
    for at in [1u8, 2, 3] {
        sgd_core::set_clone_rewrite_panic_for_tests(at);
        let again = sandbox.path(&[&format!("rewrite{at}")]);
        let outcome = git.clone_repository_noticing(&text(&remote), &again, None, &Cancel::new(), None);
        sgd_core::set_clone_rewrite_panic_for_tests(0);
        let (_, notes) = outcome.expect("the clone");
        assert!(notes.iter().all(|line| !line.contains("could not be")), "at {at}: {notes:?}");
        let got = files_of(&again);
        let different: Vec<&String> = expected.keys().filter(|name| expected[*name] != got[*name]).collect();
        assert!(
            different.is_empty(),
            "at {at}: {} files differ from Git's, the first: {:?}",
            different.len(),
            different.first()
        );
    }

    // 2. conversion settings Git refuses: the files keep what libgit2 wrote, and the notice names them
    set_global(&original, "[core]\n\tsafecrlf = bogus\n");
    let refused = sandbox.path(&["refused"]);
    let outcome = git.clone_repository_noticing(&text(&remote), &refused, None, &Cancel::new(), None);
    set_global(&original, "");
    let (_, notes) = outcome.expect("the clone");
    let said = notes.join("\n");
    assert!(said.contains("d0/f0") && said.contains("could not be read"), "{said}");
}
