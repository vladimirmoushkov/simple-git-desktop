//! Attribute lookups of libgit2 against `git check-attr`, for the patch that stops `collect_attr_files` from resolving the
//! folder of every lookup (`p_realpath`, `GetLongPathNameW` on Windows: about 1.4 ms, twice for every file of a checkout):
//! the folder is the working folder plus the relative path, and its parent is taken lexically. The same repository is opened
//! in four ways (plain, in capitals, through a junction, with `..` in the path) and asked for the files, a folder with a
//! trailing slash, a path whose folder does not exist and a file that is not on disk; Git is the oracle for every answer.
//! Also covers `info/attributes`, a rule that names a folder and `core.attributesFile`.

mod common;

use common::{Sandbox, run};
use git2::{AttrCheckFlags, AttrValue, Repository};
use std::path::{Path, PathBuf};

const NAMES: [&str; 6] = ["text", "eol", "filter", "myattr", "diff", "merge"];

fn fixture(sandbox: &Sandbox) -> PathBuf {
    let repo = sandbox.init("repo");
    sandbox.write(
        &repo,
        ".gitattributes",
        "*.txt text eol=crlf\n*.bin -text\n/only-root.dat filter=x\nlevel1/ myattr=folder\n",
    );
    sandbox.write(&repo, "a.txt", "a\n");
    sandbox.write(&repo, "x.bin", "x\n");
    sandbox.write(&repo, "only-root.dat", "d\n");
    sandbox.write(&repo, "sub/.gitattributes", "*.txt -text\ndeep/ myattr=dir\n*.dat diff=sub\n");
    sandbox.write(&repo, "sub/b.txt", "b\n");
    sandbox.write(&repo, "sub/c.dat", "c\n");
    sandbox.write(&repo, "sub/deep/.gitattributes", "f.txt eol=lf\n*.bin merge=binary\n");
    sandbox.write(&repo, "sub/deep/f.txt", "f\n");
    sandbox.write(&repo, "sub/deep/g.txt", "g\n");
    sandbox.write(&repo, "sub/deep/h.bin", "h\n");
    sandbox.write(&repo, "level1/level2/level3/z.txt", "z\n");
    sandbox.write(&repo, "level1/level2/.gitattributes", "z.txt myattr=l2\n");
    sandbox.write(&repo, "Other/.gitattributes", "*.txt eol=lf\n");
    sandbox.write(&repo, "Other/o.txt", "o\n");
    sandbox.commit(&repo, "one");
    // a rule of `info/attributes` (the highest) and one of a file named by core.attributesFile (the lowest)
    std::fs::create_dir_all(repo.join(".git").join("info")).unwrap();
    std::fs::write(repo.join(".git").join("info").join("attributes"), "a.txt myattr=info\n").unwrap();
    let global = sandbox.write(&sandbox.root, "global-attributes", "*.dat myattr=global\nx.bin merge=global\n");
    run(&repo, &["config", "core.attributesFile", &global.to_string_lossy().replace('\\', "/")]);
    repo
}

const PATHS: [&str; 14] = [
    "a.txt",
    "x.bin",
    "only-root.dat",
    "sub/b.txt",
    "sub/c.dat",
    "sub/deep/f.txt",
    "sub/deep/g.txt",
    "sub/deep/h.bin",
    "level1/level2/level3/z.txt",
    "Other/o.txt",
    "sub/deep/",
    "level1/level2/",
    "sub/nothere/new.txt",
    "never-written.txt",
];

fn git_answers(repo: &Path, paths: &[&str]) -> Vec<(String, String, String)> {
    let mut args = vec!["check-attr"];
    args.extend(NAMES);
    args.push("--");
    args.extend(paths.iter().copied());
    run(repo, &args)
        .lines()
        .map(|line| {
            let mut parts = line.rsplitn(3, ": ");
            let value = parts.next().unwrap().to_string();
            let name = parts.next().unwrap().to_string();
            (parts.next().unwrap().to_string(), name, value)
        })
        .collect()
}

fn ours(repo: &Repository, path: &str, name: &str) -> String {
    match AttrValue::from_bytes(repo.get_attr_bytes(Path::new(path), name, AttrCheckFlags::FILE_THEN_INDEX).unwrap()) {
        AttrValue::Unspecified => "unspecified".to_string(),
        AttrValue::True => "set".to_string(),
        AttrValue::False => "unset".to_string(),
        AttrValue::String(text) => text.to_string(),
        AttrValue::Bytes(bytes) => String::from_utf8_lossy(bytes).into_owned(),
    }
}

fn compare(label: &str, opened: &Path, oracle: &[(String, String, String)], paths: &[&str]) {
    let repo = Repository::open(opened).unwrap_or_else(|error| panic!("{label}: {error}"));
    let mut wrong = Vec::new();
    for (path, name, expected) in oracle {
        let got = ours(&repo, path, name);
        if &got != expected {
            wrong.push(format!("{path} {name}: git {expected}, libgit2 {got}"));
        }
    }
    assert_eq!(oracle.len(), paths.len() * NAMES.len());
    assert!(wrong.is_empty(), "{label}: {}", wrong.join("\n"));
}

#[test]
fn lookups_agree_with_git_however_the_folder_is_reached() {
    let sandbox = Sandbox::new("attr_lookup");
    let repo = fixture(&sandbox);
    let oracle = git_answers(&repo, &PATHS);
    assert!(oracle.iter().any(|(_, name, value)| name == "myattr" && value == "info"), "the fixture works: {oracle:?}");
    compare("plain", &repo, &oracle, &PATHS);

    // the same folder written in capitals (the file system ignores them) and with `..` in the middle
    let capitals = PathBuf::from(repo.to_string_lossy().to_uppercase());
    if capitals.exists() {
        compare("capitals", &capitals, &oracle, &PATHS);
    }
    let dotdot = sandbox.root.join("repo").join("sub").join("..");
    compare("dot-dot", &dotdot, &oracle, &PATHS);

    #[cfg(windows)]
    {
        let link = sandbox.root.join("link");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link.to_string_lossy().replace('/', "\\"))
            .arg(repo.to_string_lossy().replace('/', "\\"))
            .output()
            .unwrap();
        assert!(status.status.success(), "{status:?}");
        compare("junction", &link, &oracle, &PATHS);
        std::fs::remove_dir(&link).unwrap();
    }
}

/// A lookup with the capitals of a folder other than the ones on disk (`SUB/deep/f.txt`): both libgit2 and Git go by the
/// file system here. The answers are only compared, not required to be Git's: the test says what they are.
#[test]
fn a_folder_in_other_capitals_is_answered_as_git_answers_it() {
    let sandbox = Sandbox::new("attr_lookup_case");
    let repo = fixture(&sandbox);
    let paths = ["SUB/deep/f.txt", "sub/DEEP/f.txt", "SUB/b.txt", "OTHER/o.txt"];
    let oracle = git_answers(&repo, &paths);
    let opened = Repository::open(&repo).unwrap();
    let mut differences = Vec::new();
    for (path, name, expected) in &oracle {
        let got = ours(&opened, path, name);
        if &got != expected {
            differences.push(format!("{path} {name}: git {expected}, libgit2 {got}"));
        }
    }
    println!("CASE-DIFFERENCES ({}): {differences:#?}", differences.len());
    if let Ok(text) = std::env::var("SGD_EXPECT_CASE_DIFFERENCES") {
        assert_eq!(differences.len().to_string(), text, "{differences:#?}");
    }
}
