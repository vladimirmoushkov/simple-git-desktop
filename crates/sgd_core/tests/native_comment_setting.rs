//! `core.commentString` and `core.commentChar` are one setting: the one Git reads last wins, whichever name it has and
//! whatever file it is in. A binary of its own: a case writes the global file, which the whole process shares.

mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use support::*;

fn append(path: &std::path::Path, text: &str) {
    let mut all = std::fs::read_to_string(path).unwrap_or_default();
    all.push_str(text);
    std::fs::write(path, all).unwrap();
}

#[test]
fn a_commit_strips_the_lines_git_strips() {
    const STRING: &str = "[core]\n\tcommentString = \";\"\n";
    const CHAR: &str = "[core]\n\tcommentChar = %\n";
    const INCLUDE: &str = "[include]\n\tpath = extra\n";
    // (name, global file, repository file, included file, worktree file)
    let cases: [(&str, &str, String, &str, &str); 8] = [
        ("string_then_char", "", [STRING, CHAR].concat(), "", ""),
        ("char_then_string", "", [CHAR, STRING].concat(), "", ""),
        ("string_global_char_local", STRING, CHAR.into(), "", ""),
        ("char_global_string_local", CHAR, STRING.into(), "", ""),
        ("string_included_after_char", "", [CHAR, INCLUDE].concat(), STRING, ""),
        ("char_after_included_string", "", [INCLUDE, CHAR].concat(), STRING, ""),
        ("string_in_worktree", "", CHAR.into(), "", STRING),
        ("char_in_worktree", "", STRING.into(), "", CHAR),
    ];
    for (index, (name, global, local, included, worktree)) in cases.iter().enumerate() {
        let sb = Sandbox::new(&format!("comment_setting_{name}"));
        let pair = Pair::new(&sb);
        std::fs::write(&environment().global, global).unwrap();
        pair.both(|d| {
            let git_dir = git_dir(d);
            git_ok(d, &["config", "commit.cleanup", "strip"]);
            if !worktree.is_empty() {
                git_ok(d, &["config", "extensions.worktreeConfig", "true"]);
                append(&git_dir.join("config.worktree"), worktree);
            }
            append(&git_dir.join("extra"), included);
            append(&git_dir.join("config"), local);
            write(d, "m.txt", "m\n");
            git_ok(d, &["add", "m.txt"]);
        });
        let message = "subject\n# hash\n; semicolon\n% percent\nbody\n";
        let (oracle, native) = commit_pair(&pair, message, T0 + 800 + index as i64);
        assert!(oracle.ok(), "{name}: git failed: {}", oracle.text());
        native.unwrap_or_else(|e| panic!("{name}: native commit failed: {e}"));
        let commit = |d: &std::path::Path| git_ok(d, &["cat-file", "-p", "HEAD"]);
        assert_eq!(commit(&pair.git), commit(&pair.native), "{name}");
    }
    std::fs::write(&environment().global, "").unwrap();
}
