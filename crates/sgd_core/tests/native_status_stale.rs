//! G2 recheck finding 3 (with N7): a tracked file whose stat data no longer fits its index entry is looked at again by
//! Git, converted as `convert_to_git` does (`text`, `eol`, `crlf`, `ident`, `core.autocrlf`) and compared with the
//! entry's blob. libgit2 decides with its own reading of those attributes, which differs from Git's, so the built-in
//! status answers this question itself (`native_stale`, with the shared converter) and names what it cannot do. What it
//! lists must equal `git status --porcelain=v2 --untracked-files=all` through the command Git (the oracle).

mod common;

use common::{Sandbox, run};
use sgd_core::{Git, RepositoryStatus};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

fn native() -> Git {
    common::git_executable(); // the shared test environment (HOME, XDG_CONFIG_HOME) is in place first
    common::native(Vec::new())
}

fn describe(status: &RepositoryStatus) -> String {
    let mut text = String::new();
    for change in &status.changes {
        text.push_str(&format!("{change:?}\n"));
    }
    text
}

fn read(checkout: &Path) -> (RepositoryStatus, RepositoryStatus) {
    let oracle = common::git();
    let location = oracle.open(checkout).expect("open (oracle)");
    let want = oracle.status_recursive(&location).expect("git status");
    let built_in = native();
    let location = built_in.open(checkout).expect("open");
    let got = built_in.status(&location).unwrap_or_else(|error| panic!("the built-in status failed: {error:#}"));
    assert!(built_in.cli_attempts().is_empty(), "{:?}", built_in.cli_attempts());
    (want, got)
}

fn assert_same(checkout: &Path, what: &str) -> RepositoryStatus {
    let (want, got) = read(checkout);
    assert_eq!(describe(&want), describe(&got), "{what}");
    assert!(got.unread.is_empty(), "{what}: unread {:?}", got.unread);
    got
}

/// A newer modification time, as an editor that rewrote the file leaves (the content is as it was).
fn touch(file: &Path) {
    let later = SystemTime::now() + Duration::from_secs(20);
    std::fs::File::options().write(true).open(file).expect("open the file").set_modified(later).expect("touch");
}

/// The files as `git checkout` writes them: converted for the working folder, the entries' stat data matching.
fn check_out_again(checkout: &Path, files: &[&str]) {
    for file in files {
        std::fs::remove_file(checkout.join(file)).expect("remove");
    }
    let mut arguments = vec!["checkout", "--quiet", "--"];
    arguments.extend(files);
    run(checkout, &arguments);
}

#[test]
fn n7_a_quoted_pattern_with_eol_crlf_is_clean_when_only_the_time_changed() {
    let sandbox = Sandbox::new("n7_quoted");
    let checkout = sandbox.init("repo");
    sandbox.write(&checkout, ".gitattributes", "\"my file.txt\" text eol=crlf\n");
    sandbox.write(&checkout, "my file.txt", "one\ntwo\n");
    sandbox.commit(&checkout, "base");
    check_out_again(&checkout, &["my file.txt"]);
    assert_eq!(std::fs::read(checkout.join("my file.txt")).unwrap(), b"one\r\ntwo\r\n", "the checkout converted it");
    assert_same(&checkout, "just checked out");
    touch(&checkout.join("my file.txt"));
    let status = assert_same(&checkout, "touched");
    assert!(status.changes.is_empty(), "{:?}", status.changes);
}

#[test]
fn n7_text_unset_later_makes_a_crlf_file_modified() {
    let sandbox = Sandbox::new("n7_unset");
    let checkout = sandbox.init_with("repo", true);
    sandbox.write_bytes(&checkout, "a.txt", b"one\r\ntwo\r\n");
    sandbox.commit(&checkout, "base");
    check_out_again(&checkout, &["a.txt"]);
    sandbox.write(&checkout, ".gitattributes", "a.txt -text\n");
    touch(&checkout.join("a.txt"));
    let status = assert_same(&checkout, "-text added, file touched");
    assert!(status.changes.iter().any(|change| change.path == "a.txt"), "{:?}", status.changes);
}

#[test]
fn n7_a_file_of_another_size_is_modified_without_being_read() {
    let sandbox = Sandbox::new("n7_size");
    let checkout = sandbox.init("repo");
    sandbox.write(&checkout, ".gitattributes", "\"my file.txt\" text eol=crlf\n");
    sandbox.write(&checkout, "my file.txt", "one\ntwo\n");
    sandbox.commit(&checkout, "base");
    check_out_again(&checkout, &["my file.txt"]);
    // The file as the blob has it: converted, it is the same content, but its size is no longer the entry's.
    sandbox.write(&checkout, "my file.txt", "one\ntwo\n");
    let status = assert_same(&checkout, "another size");
    assert!(status.changes.iter().any(|change| change.path == "my file.txt"), "{:?}", status.changes);
}

#[test]
fn n7_ident_is_collapsed_before_the_comparison() {
    let sandbox = Sandbox::new("n7_ident");
    let checkout = sandbox.init("repo");
    sandbox.write(&checkout, ".gitattributes", "*.id ident\n");
    sandbox.write(&checkout, "v.id", "$Id$\nbody\n");
    sandbox.commit(&checkout, "base");
    check_out_again(&checkout, &["v.id"]);
    assert!(String::from_utf8_lossy(&std::fs::read(checkout.join("v.id")).unwrap()).contains("$Id: "));
    touch(&checkout.join("v.id"));
    let status = assert_same(&checkout, "ident, touched");
    assert!(status.changes.is_empty(), "{:?}", status.changes);
}

#[test]
fn n7_a_filter_added_later_names_the_file_it_cannot_read() {
    let sandbox = Sandbox::new("n7_filter");
    let checkout = sandbox.init("repo");
    run(&checkout, &["config", "filter.up.clean", "cat"]);
    sandbox.write(&checkout, "x.bin", "payload\n");
    sandbox.write(&checkout, "y.txt", "plain\n");
    sandbox.commit(&checkout, "base");
    sandbox.write(&checkout, ".gitattributes", "*.bin filter=up\n");
    touch(&checkout.join("x.bin"));
    touch(&checkout.join("y.txt"));
    let (_, got) = read(&checkout);
    assert!(
        got.unread.iter().any(|unread| unread.path == "x.bin" && unread.reason.contains("filter")),
        "{:?}",
        got.unread
    );
    assert!(got.unread.iter().all(|unread| unread.path != "y.txt"), "{:?}", got.unread);
    // A filter the configuration has no command for is not run by Git: the file is read as plain text.
    run(&checkout, &["config", "--unset", "filter.up.clean"]);
    let status = assert_same(&checkout, "a filter without a command");
    assert!(status.changes.iter().all(|change| change.path != "x.bin"), "{:?}", status.changes);
}

#[test]
fn n7_a_tracked_file_below_an_ignored_folder_is_looked_at_too() {
    let sandbox = Sandbox::new("n7_ignored_folder");
    let checkout = sandbox.init_with("repo", true);
    sandbox.write(&checkout, ".gitignore", "out/\n");
    sandbox.write_bytes(&checkout, "out/a.txt", b"one\r\ntwo\r\n");
    run(&checkout, &["add", "-f", "out/a.txt"]);
    sandbox.commit(&checkout, "base");
    check_out_again(&checkout, &["out/a.txt"]);
    sandbox.write(&checkout, ".gitattributes", "out/a.txt -text\n");
    touch(&checkout.join("out/a.txt"));
    let status = assert_same(&checkout, "below an ignored folder");
    assert!(status.changes.iter().any(|change| change.path == "out/a.txt"), "{:?}", status.changes);
}

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

const ATTRIBUTES: [&str; 14] = [
    "",
    "text",
    "-text",
    "text=auto",
    "eol=lf",
    "eol=crlf",
    "text eol=crlf",
    "text eol=lf",
    "-text eol=crlf",
    "ident",
    "text ident",
    "binary",
    "crlf",
    "crlf=input",
];

const CONTENTS: [&[u8]; 6] = [
    b"one\ntwo\n",
    b"one\r\ntwo\r\n",
    b"one\r\ntwo\nthree\r\n",
    b"id $Id$\nbody\n",
    b"lone\rcarriage\n",
    b"bin\0ary\nfile\n",
];

#[test]
fn n7_generated_attributes_contents_and_edits_give_what_git_gives() {
    for (round, autocrlf) in ["false", "true", "input"].into_iter().enumerate() {
        let sandbox = Sandbox::new("n7_generated");
        let checkout: PathBuf = sandbox.init("repo");
        run(&checkout, &["config", "core.autocrlf", autocrlf]);
        let mut random = Random(0x9e37_79b9_7f4a_7c15 ^ ((round as u64 + 1) * 0x1234_5679));
        let files: Vec<String> = (0..30).map(|n| format!("d{}/f{n:02}.txt", n % 3)).collect();
        let first: Vec<usize> = files.iter().map(|_| random.below(ATTRIBUTES.len())).collect();
        let second: Vec<usize> = files
            .iter()
            .zip(&first)
            .map(|(_, before)| if random.below(3) == 0 { *before } else { random.below(ATTRIBUTES.len()) })
            .collect();
        let contents: Vec<usize> = files.iter().map(|_| random.below(CONTENTS.len())).collect();
        let edits: Vec<usize> = files.iter().map(|_| random.below(6)).collect();
        let lines = |choices: &[usize]| -> String {
            files
                .iter()
                .zip(choices)
                .filter(|(_, choice)| !ATTRIBUTES[**choice].is_empty())
                .map(|(file, choice)| format!("{file} {}\n", ATTRIBUTES[*choice]))
                .collect()
        };
        sandbox.write(&checkout, ".gitattributes", &lines(&first));
        for (file, content) in files.iter().zip(&contents) {
            sandbox.write_bytes(&checkout, file, CONTENTS[*content]);
        }
        sandbox.commit(&checkout, "base");
        let names: Vec<&str> = files.iter().map(String::as_str).collect();
        check_out_again(&checkout, &names);
        // The attributes change after the files were written, as a pulled `.gitattributes` does.
        sandbox.write(&checkout, ".gitattributes", &lines(&second));
        for ((file, edit), content) in files.iter().zip(&edits).zip(&contents) {
            let full = checkout.join(file);
            let text = std::fs::read(&full).unwrap();
            match edit {
                0 => {}
                1 | 2 => touch(&full),
                3 => {
                    std::fs::write(&full, &text).unwrap();
                    touch(&full);
                }
                4 => {
                    let lf = String::from_utf8_lossy(&text).replace("\r\n", "\n").into_bytes();
                    std::fs::write(&full, lf).unwrap();
                    touch(&full);
                }
                _ => {
                    let mut longer = text.clone();
                    longer.extend_from_slice(b"more\n");
                    std::fs::write(&full, longer).unwrap();
                    let _ = content;
                    touch(&full);
                }
            }
        }
        let (want, got) = read(&checkout);
        if describe(&want) != describe(&got) || !got.unread.is_empty() {
            let mut report = format!("autocrlf={autocrlf}\n.gitattributes now:\n{}\n", lines(&second));
            let ours: std::collections::BTreeSet<_> = got.changes.iter().map(|c| c.path.clone()).collect();
            let theirs: std::collections::BTreeSet<_> = want.changes.iter().map(|c| c.path.clone()).collect();
            for (n, file) in files.iter().enumerate() {
                if ours.contains(file) != theirs.contains(file) {
                    report.push_str(&format!(
                        "{file}: git {} ours {}; first {:?} now {:?}; content {:?}; edit {}\n",
                        theirs.contains(file),
                        ours.contains(file),
                        ATTRIBUTES[first[n]],
                        ATTRIBUTES[second[n]],
                        String::from_utf8_lossy(CONTENTS[contents[n]]),
                        edits[n]
                    ));
                }
            }
            report.push_str(&format!("unread: {:?}\n", got.unread));
            panic!("{report}");
        }
    }
}
