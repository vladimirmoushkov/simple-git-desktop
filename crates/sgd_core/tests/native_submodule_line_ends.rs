//! The line ends of a submodule's files follow the person's own and the machine's configuration (`core.autocrlf`, `core.eol`), which
//! is where Git for Windows sets them: a repository that was just cloned has neither. Each case has a process of its own, since
//! libgit2's search paths are fixed by the first engine that sets them.

mod common;

use common::{Sandbox, run, run_with};
use sgd_core::{Cancel, Git};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// What the system file and the person's own file say, and whether `text.txt` gets CRLF. (Without `core.autocrlf` and
/// `core.eol` a file with `text` gets the line ends of the system.)
const CASES: &[(&str, &str, &str, bool)] = &[
    ("own-autocrlf", "", "[core]\n\tautocrlf = true\n", true),
    ("system-autocrlf", "[core]\n\tautocrlf = true\n", "", true),
    ("own-over-system", "[core]\n\tautocrlf = true\n", "[core]\n\tautocrlf = false\n", cfg!(windows)),
    ("own-eol", "", "[core]\n\teol = crlf\n", true),
    ("both", "[core]\n\teol = lf\n", "[core]\n\tautocrlf = true\n\teol = crlf\n", true),
];
const CASE: &str = "SGD_LINE_ENDS_CASE";

#[test]
fn a_submodule_gets_the_line_ends_of_the_global_and_system_configuration() {
    common::git_executable();
    for (name, ..) in CASES {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "one_case", "--ignored", "--nocapture"])
            .env(CASE, name)
            .output()
            .expect("start this program again");
        let said = String::from_utf8_lossy(&[output.stdout, output.stderr].concat()).into_owned();
        assert!(output.status.success() && said.contains("1 passed"), "{name}:\n{said}");
    }
}

fn slashed(path: &Path) -> String {
    path.to_str().unwrap().replace('\\', "/")
}

fn files_of(root: &Path) -> BTreeMap<String, String> {
    fn walk(base: &Path, folder: &Path, out: &mut BTreeMap<String, String>) {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                if path.file_name().unwrap() != ".git" {
                    walk(base, &path, out);
                }
            } else {
                let bytes = std::fs::read(&path).unwrap().escape_ascii().to_string();
                out.insert(slashed(path.strip_prefix(base).unwrap()), bytes);
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

/// Started by the test above, with the name of its case.
#[test]
#[ignore = "a part of a_submodule_gets_the_line_ends_of_the_global_and_system_configuration"]
fn one_case() {
    let case = std::env::var(CASE).expect("the case");
    let (_, system, own, converted) = *CASES.iter().find(|(name, ..)| *name == case).unwrap();
    let sandbox = Sandbox::new("submodule_line_ends");
    let version = |folder: &Path, number: usize| {
        sandbox.write(folder, "text.txt", &format!("one\nversion {number}\n"));
        sandbox.write(folder, "folder/more.txt", &format!("more\n{number}\n"));
        sandbox.commit(folder, &format!("version {number}"));
    };
    let library = sandbox.init("library");
    sandbox.write(&library, ".gitattributes", "*.txt text=auto\n*.sh text eol=lf\n*.raw -text\n");
    sandbox.write(&library, "run.sh", "#!/bin/sh\necho\n");
    sandbox.write(&library, "kept.raw", "a\nb\r\nc\n");
    sandbox.write_bytes(&library, "data.bin", b"\0\n\r\n\n");
    version(&library, 1);
    let origin = sandbox.init("origin");
    sandbox.write(&origin, "readme.txt", "a project\n");
    sandbox.commit(&origin, "first");
    let allow = ["-c", "protocol.file.allow=always"];
    run(&origin, &[&allow[..], &["submodule", "add", "--quiet", "-b", "main", &slashed(&library), "library"]].concat());
    sandbox.commit(&origin, "with the library");
    version(&library, 2);
    run(&origin.join("library"), &["pull", "--quiet"]);
    sandbox.commit(&origin, "the library moved");
    version(&library, 3);

    let system_file = sandbox.write(&sandbox.path(&["etc"]), "gitconfig", system);
    let own = format!("{own}[protocol \"file\"]\n\tallow = always\n[user]\n\tname = Ada\n\temail = ada@example.com\n");
    let own_file = sandbox.write(&sandbox.path(&["home"]), ".gitconfig", &own);
    let variables = [
        ("GIT_CONFIG_SYSTEM", slashed(&system_file)),
        ("GIT_CONFIG_NOSYSTEM", "0".to_string()),
        ("GIT_CONFIG_GLOBAL", slashed(&own_file)),
        ("GIT_AUTHOR_DATE", "1600200000 +0000".to_string()),
        ("GIT_COMMITTER_DATE", "1600200000 +0000".to_string()),
    ];
    let by_git = |folder: &Path, args: &[&str]| {
        let variables: Vec<(&str, &str)> = variables.iter().map(|(name, value)| (*name, value.as_str())).collect();
        run_with(&variables, folder, args)
    };
    // the superproject as the person cloned it, with the same settings
    let [ours, theirs]: [PathBuf; 2] = ["ours", "theirs"].map(|name| {
        let copy = sandbox.path(&[name]);
        by_git(&sandbox.root, &["clone", "--quiet", &slashed(&origin), &slashed(&copy)]);
        by_git(&copy, &["reset", "--quiet", "--hard", "HEAD~1"]);
        copy
    });
    let git: Git = common::native(variables.iter().map(|(name, value)| (name.to_string(), value.clone())));
    let place = git.open(&ours).unwrap();
    let same = |step: &str, number: usize| {
        let files = files_of(&ours);
        assert_eq!(files, files_of(&theirs), "{case}, {step}: the files");
        let end = if converted { "\\r\\n" } else { "\\n" };
        assert_eq!(files["library/text.txt"], format!("one{end}version {number}{end}"), "{case}, {step}");
        for folder in ["", "library", "second"].iter().filter(|folder| ours.join(folder).exists()) {
            for args in [&["status", "--porcelain"][..], &["ls-files", "--stage"], &["rev-parse", "HEAD"]] {
                let told = [&ours, &theirs].map(|copy| by_git(&copy.join(folder), args));
                assert_eq!(told[0], told[1], "{case}, {step}: {args:?} in '{folder}'");
            }
        }
    };
    let library_only = ["library".to_string()];

    git.initialize_submodules(&place, &library_only, None, &Cancel::new()).unwrap();
    by_git(&theirs, &["submodule", "update", "--init", "--quiet", "--", "library"]);
    same("initialize", 1);

    for copy in [&ours, &theirs] {
        by_git(copy, &["merge", "--quiet", "--ff-only", "origin/main"]);
    }
    git.check_out_recorded_submodules(&place, &library_only, None, &Cancel::new()).unwrap();
    by_git(&theirs, &["submodule", "update", "--quiet", "--", "library"]);
    same("the recorded commit", 2);

    git.check_out_latest_submodule(&place, "library", None, &Cancel::new()).unwrap();
    by_git(&theirs, &["submodule", "update", "--remote", "--quiet", "--", "library"]);
    same("the latest commit", 3);

    git.add_submodule(&place, &slashed(&library), "second", None, None, &Cancel::new()).unwrap();
    by_git(&theirs, &["submodule", "add", "--quiet", &slashed(&library), "second"]);
    same("a new one", 3);
}
