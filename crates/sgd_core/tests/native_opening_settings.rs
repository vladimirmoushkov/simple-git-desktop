//! Opening a repository reads its own settings once, for its format and for everything else (libgit2 patch 120). Files that they
//! include depend on the repository and are read as before; the settings that then count are those of `git config list`.
mod common;

use common::Sandbox;
use git2::Repository;
use std::path::Path;

fn git(folder: &Path, args: &[&str]) -> String {
    let output = common::command().arg("-C").arg(folder).args(args).output().unwrap();
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap()
}

/// The local settings in the order in which they count.
fn ours(repo: &Repository) -> Vec<String> {
    let config = repo.config().unwrap().open_level(git2::ConfigLevel::Local).unwrap();
    let mut entries = config.entries(None).unwrap();
    let mut found = Vec::new();
    while let Some(entry) = entries.next() {
        let entry = entry.unwrap();
        found.push(format!("{}={}", entry.name().unwrap(), entry.value().unwrap()));
    }
    found
}

fn gits(folder: &Path) -> Vec<String> {
    git(folder, &["config", "list", "--local", "--includes"]).lines().map(String::from).collect()
}

fn prepared(sb: &Sandbox, name: &str, args: &[&str]) -> std::path::PathBuf {
    let folder = sb.path(&[name]);
    std::fs::create_dir_all(&folder).unwrap();
    git(&folder, &[&["init", "-q", "-b", "main"], args].concat());
    folder
}

fn add(folder: &Path, text: &str) {
    let file = folder.join(".git/config");
    std::fs::write(&file, std::fs::read_to_string(&file).unwrap() + text).unwrap();
}

#[test]
fn the_settings_of_an_opened_repository_are_those_of_git() {
    let sb = Sandbox::new("opening-settings");
    for (name, args) in [("version-0", &[][..]), ("version-1", &["--object-format=sha256"][..])] {
        for (case, text) in [
            ("alone", "[some]\n\tvalue = one\n\tvalue = two\n"),
            ("include", "[some]\n\tvalue = one\n[include]\n\tpath = more\n[some]\n\tvalue = last\n"),
            ("this branch", "[includeIf \"onbranch:main\"]\n\tpath = more\n[some]\n\tvalue = last\n"),
            ("another branch", "[includeIf \"onbranch:other\"]\n\tpath = more\n"),
            ("this folder", "[includeIf \"gitdir:**/.git\"]\n\tpath = more\n"),
            ("a file that is not there", "[include]\n\tpath = missing\n"),
        ] {
            let folder = prepared(&sb, &format!("{name} {case}"), args);
            std::fs::write(folder.join(".git/more"), "[some]\n\tvalue = included\n").unwrap();
            add(&folder, text);
            let repo = Repository::open(&folder).unwrap();
            assert_eq!(ours(&repo), gits(&folder), "{name}, {case}");
            // what is written afterwards is seen, by the same handle
            repo.config().unwrap().set_str("other.value", "set").unwrap();
            assert_eq!(ours(&repo), gits(&folder), "{name}, {case}, after a write of ours");
            git(&folder, &["config", "set", "--append", "some.value", "from outside"]);
            assert_eq!(ours(&repo), gits(&folder), "{name}, {case}, after a write of Git's");
            std::fs::write(folder.join(".git/more"), "[some]\n\tvalue = included, and changed\n").unwrap();
            assert_eq!(ours(&repo), gits(&folder), "{name}, {case}, after a change of the included file");
        }
    }
}

/// What this thread has read from files so far.
#[cfg(target_os = "linux")]
fn bytes_read() -> u64 {
    let text = std::fs::read_to_string("/proc/thread-self/io").unwrap();
    text.lines().find_map(|line| line.strip_prefix("rchar: ")).unwrap().parse().unwrap()
}

#[cfg(target_os = "linux")]
#[test]
fn opening_a_repository_reads_its_settings_once() {
    let sb = Sandbox::new("opening-once");
    for (name, args) in [("version-0", &[][..]), ("version-1", &["--object-format=sha256"][..])] {
        let folder = prepared(&sb, name, args);
        let many: String = (0..5_000).map(|n| format!("[branch \"topic/{n}\"]\n\tremote = origin\n")).collect();
        add(&folder, &many);
        let before = bytes_read();
        let repo = Repository::open(&folder).unwrap();
        assert_eq!(repo.config().unwrap().get_string("branch.topic/4999.remote").unwrap(), "origin");
        let read = (bytes_read() - before) as usize;
        assert!((many.len()..many.len() * 3 / 2).contains(&read), "{name}: {read} bytes for a file of {}", many.len());
    }
}
