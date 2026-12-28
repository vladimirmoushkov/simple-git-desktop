//! The format of a repository in an included file. Git takes `core.repositoryFormatVersion` and `extensions.*` from the
//! repository's own `config` alone and works on; libgit2 follows the include and would read the ids or the references wrongly.
//! Such a repository is refused when it is opened, with the name of the setting: a known difference.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use std::path::PathBuf;
use support::*;

const ONE: &str = "[core]\n\trepositoryformatversion = 1\n";

/// A repository with one commit whose `config` ends with an include of a file with the text `more`.
fn including(sandbox: &Sandbox, args: &[&str], more: &str) -> PathBuf {
    let d = sandbox.path("repo");
    std::fs::create_dir_all(&d).unwrap();
    git_ok(&d, &[&["init", "-q", "--initial-branch=main"], args].concat());
    write(&d, "f", "one\n");
    git_ok(&d, &["add", "f"]);
    git_dated_ok(&d, T0, &["commit", "-q", "-m", "one"]);
    std::fs::write(d.join(".git/more"), more).unwrap();
    let config = d.join(".git/config");
    let text = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, format!("{text}[include]\n\tpath = more\n")).unwrap();
    d
}

#[test]
fn a_format_that_only_an_included_file_names_is_refused_at_open() {
    let sha256: &[&str] = &["--object-format=sha256"];
    let extension = |name: &str, value: &str| format!("{ONE}[extensions]\n\t{name} = {value}\n");
    let mut failures = Vec::new();
    for (args, more, named) in [
        (&[][..], extension("objectformat", "sha256"), "core.repositoryformatversion is set in "),
        (&[], extension("refstorage", "reftable"), "core.repositoryformatversion is set in "),
        (sha256, extension("objectformat", "sha1"), "extensions.objectformat is set in "),
        (sha256, extension("refstorage", "reftable"), "extensions.refstorage is set in "),
        // (libgit2 refuses these itself)
        (&[], extension("nosuch", "1"), "nosuch"),
        (&[], "[core]\n\trepositoryformatversion = 9\n".to_string(), "version 9"),
        (sha256, "[core]\n\trepositoryformatversion = 0\n".to_string(), "version"),
    ] {
        let sandbox = Sandbox::new("included_format");
        let d = including(&sandbox, args, &more);
        assert_eq!(git_ok(&d, &["log", "--format=%s"]).trim(), "one", "Git goes on: {args:?}, {more:?}");
        match native().open(&d) {
            Ok(_) => failures.push(format!("{args:?}, {more:?}: opened")),
            Err(error) => {
                let error = format!("{error:#}");
                let file = if cfg!(windows) { r"\.git\more, a file that" } else { "/.git/more, a file that" };
                if !error.contains(named) || (named.contains(" is set in ") && !error.contains(file)) {
                    failures.push(format!("{args:?}, {more:?}: {error}"));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn an_included_file_that_says_the_same_or_nothing_about_the_format_is_no_obstacle() {
    for (args, more) in [
        (&[][..], "[user]\n\tname = Ann\n"),
        (&[], "[core]\n\trepositoryformatversion = 0\n"),
        (&["--object-format=sha256"], "[core]\n\trepositoryformatversion = 1\n[extensions]\n\tobjectformat = sha256\n"),
    ] {
        let sandbox = Sandbox::new("included_same");
        let d = including(&sandbox, args, more);
        let git = native();
        let at = git.open(&d).unwrap();
        assert!(git.status(&at).unwrap().changes.is_empty());
        assert_eq!(git.list_branch_tips(&at).unwrap()[0].tip, head_id(&d));
    }
}
