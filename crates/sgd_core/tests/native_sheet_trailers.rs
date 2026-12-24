//! artifacts/nogit/design/behaviour-trailers.md: which messages Git takes to end in trailers, seen through the line
//! `git cherry-pick -x` (and `-s`) adds: directly below the message, or after an empty line. Every line of the sheet is
//! a case here. The engine has no `-s`; those columns hold Git's behaviour alone.

mod common;
mod sheet;

use common::{Sandbox, command, run, run_with};
use sgd_core::{Cancel, CherryPickOptions};
use sheet::shown;
use std::path::PathBuf;

/// Ids that differ from Git today (`-x`).
const FAILS: &[&str] = &[];
/// Ids where Git adds the `-x` line directly below the message; for the others an empty line comes first.
const X_DIRECT: &[&str] = &[
    "t03", "t04", "t05", "t08", "t09", "t10", "t13", "t15", "t16", "t18", "t19", "t20", "t23", "t24", "t30", "t31",
    "t34", "t38", "t39", "t40", "t41", "t45", "t46", "t47", "t48", "t51", "t53", "t54", "t56", "t57", "t58", "t60",
    "t61", "t63", "t64", "t65", "t66", "t67", "t68", "t69", "t71", "t73", "t74", "t75", "t82", "t83", "t84", "t86",
];
/// The same for `-s`.
const S_DIRECT: &[&str] = &[
    "t03", "t04", "t05", "t08", "t09", "t10", "t13", "t15", "t16", "t18", "t19", "t20", "t23", "t24", "t30", "t31",
    "t34", "t38", "t39", "t40", "t41", "t45", "t46", "t47", "t48", "t51", "t53", "t54", "t56", "t57", "t58", "t60",
    "t61", "t63", "t64", "t66", "t67", "t68", "t69", "t71", "t73", "t74", "t75", "t82", "t83", "t84", "t86",
];
/// Ids where `-s` adds nothing: the message ends in the very line already.
const S_NOTHING: &[&str] = &["t65"];

const MESSAGES: &[(&str, &str)] = &[
    ("t01", "subject\n"),
    ("t02", "subject\n\nbody\n"),
    ("t03", "subject\n\nSigned-off-by: A <a@example.com>\n"),
    ("t04", "subject\n\nAcked-by: B <b@example.com>\n"),
    ("t05", "subject\n\nKey: value\n"),
    ("t06", "Key: value\n"),
    ("t07", "subject\nKey: value\n"),
    ("t08", "subject\n\nKey : value\n"),
    ("t09", "subject\n\nkey:value\n"),
    ("t10", "subject\n\nkey\t: value\n"),
    ("t11", "subject\n\ntwo words: x\n"),
    ("t12", "subject\n\n: value\n"),
    ("t13", "subject\n\nkey-1: v\n"),
    ("t14", "subject\n\nkey_x: v\n"),
    ("t15", "subject\n\n-key: v\n"),
    ("t16", "subject\n\n1: v\n"),
    ("t17", "subject\n\nhttp://example.com/x\n"),
    ("t18", "subject\n\nURL: http://example.com/x\n"),
    ("t19", "subject\n\nsee: //x\n"),
    ("t20", "subject\n\nkey:\n"),
    ("t21", "subject\n\n key: v\n"),
    ("t22", "subject\n\n\tkey: v\n"),
    ("t23", "subject\n\nfoo: bar\n baz\n"),
    ("t24", "subject\n\nfoo: bar\n\tbaz\n"),
    ("t25", "subject\n\n baz\nfoo: bar\n"),
    ("t26", "subject\n\nplain text\n more text\n"),
    ("t27", "subject\n\nplain text\nfoo: bar\n"),
    ("t28", "subject\n\nfoo: bar\nplain text\n"),
    ("t29", "subject\n\nfoo: bar\none\ntwo\nthree\n"),
    ("t30", "subject\n\nSigned-off-by: A <a@example.com>\none\n"),
    ("t31", "subject\n\nSigned-off-by: A <a@example.com>\none\ntwo\nthree\n"),
    ("t32", "subject\n\nSigned-off-by: A <a@example.com>\none\ntwo\nthree\nfour\n"),
    ("t33", "subject\n\nSigned-off-by: A <a@example.com>\none\ntwo\nthree\nfour\nfive\nsix\nseven\n"),
    ("t34", "subject\n\none\ntwo\nthree\nSigned-off-by: A <a@example.com>\n"),
    ("t35", "subject\n\none\ntwo\nthree\nfour\nSigned-off-by: A <a@example.com>\n"),
    ("t36", "subject\n\nfoo: 1\nbar: 2\none\n"),
    ("t37", "subject\n\nfoo: 1\none\ntwo\n"),
    ("t38", "subject\n\nSigned-off-by: A <a@example.com>\none\n continued\n"),
    ("t39", "subject\n\n(cherry picked from commit 0123456789012345678901234567890123456789)\n"),
    ("t40", "subject\n\nplain\n(cherry picked from commit 0123456789012345678901234567890123456789)\n"),
    ("t41", "subject\n\n(cherry picked from commit x\n"),
    ("t42", "subject\n\nfoo: 1\n\n"),
    ("t43", "subject\n\nfoo: 1\n\n\n"),
    ("t44", "subject\n\nfoo: 1\n\nbar\n"),
    ("t45", "subject\n\nbody\n\nfoo: 1\n"),
    ("t46", "subject\n\nfoo: 1\n# said\n"),
    ("t47", "subject\n\n# said\nfoo: 1\n"),
    ("t48", "subject\n\nfoo: 1\n# said\n# again\n"),
    ("t49", "subject\n\nfoo: 1\n---\nrest\n"),
    ("t50", "subject\n\nfoo: 1\n\n---\nrest\n"),
    ("t51", "subject\r\n\r\nfoo: 1\r\n"),
    ("t52", "subject\n\n\u{e9}: v\n"),
    ("t53", "subject\n\nSigned-off-by: A\n"),
    ("t54", "subject\n\nSigned-off-by:A <a@example.com>\n"),
    ("t55", "subject\n\nsigned-off-by: A <a@example.com>\none\n"),
    ("t56", "subject\n\nfoo: 1"),
    ("t57", "subject\n\nfoo: 1   \n"),
    ("t58", "subject\n  \nfoo: 1\n"),
    ("t59", "subject\n\nfoo: 1\n  \n"),
    ("t60", "one\ntwo\n\nfoo: 1\n"),
    ("t61", "\n\nsubject\n\nfoo: 1\n"),
    ("t62", "subject\n\nConflicts:\n\tfile\n"),
    ("t63", "subject\n\nfoo: 1\n\nConflicts:\n\tfile\n"),
    ("t64", "subject\n\nfoo: 1\n\n# Conflicts:\n#\tfile\n"),
    ("t65", "subject\n\nSigned-off-by: C O Mitter <committer@example.com>\n"),
    ("t66", "subject\n\nSigned-off-by: C O Mitter <committer@example.com>\nfoo: 1\n"),
    ("t67", "s\n\nkey ://x\n"),
    ("t68", "s\n\nkey:/x\n"),
    ("t69", "s\n\nSigned-off-by: A <a@example.com>\nhttp://a\n"),
    ("t70", "s\n\nkey: 1\n# x\n more\n"),
    ("t71", "s\n\nSigned-off-by: A <a@example.com>\ntext\n a\n b\n"),
    ("t72", "s\n\nSigned-off-by: A <a@example.com>\ntext\n a\n b\n c\n"),
    ("t73", "s\n\n a\n b\n c\nSigned-off-by: A <a@example.com>\n"),
    ("t74", "# x\n\nfoo: 1\n"),
    ("t75", "s\n\nfoo: 1\n\n# x\nbar: 2\n"),
    ("t76", "s\n\nfoo: 1\n\u{b}\n"),
    ("t77", "s\n\u{c}\nfoo: 1\n"),
    ("t78", "s\n\nSigned-off-by:x\ntext\n"),
    ("t79", "subject\n\nbody\n\nConflicts:\n\tf\n\n\tg\n"),
    ("t80", "subject\n\nbody\n\nConflicts:\n# x\n\tf\n"),
    ("t81", "subject\n\nbody\n\nConflicts:\n\tf\n\nConflicts:\n\tg\n"),
    ("t82", "subject\n\nbody\n\nConflicts:\n\tf\nbar: 1\n"),
    ("t83", "subject\n\nbody\n\nConflicts: \n\tf\n"),
    ("t84", "subject\n\nbody\n\nConflicts:\n f\n"),
    ("t85", "subject\n\nbody\n\nConflicts:\n"),
    ("t86", "subject\n\nfoo: 1\nConflicts:\n\tf\n"),
    ("t87", "s\n\none  \n\ttwo\t\r\n"),
    ("t88", "s\n\n\n \n\t\nbody\n\n\n"),
    ("t89", "s\n\nbody\u{b}\nmore \u{c}\n"),
    ("t90", "s\n\n\u{b} \nbody\n \u{c}\n\nlast\n"),
    ("t91", "\u{c}\ns\n\nbody\n"),
];

const DATES: [(&str, &str); 2] = [("GIT_AUTHOR_DATE", "1700000000 +0000"), ("GIT_COMMITTER_DATE", "1700000000 +0000")];
const WHO: [(&str, &str); 6] = [
    ("GIT_AUTHOR_NAME", "A U Thor"),
    ("GIT_AUTHOR_EMAIL", "author@example.com"),
    ("GIT_COMMITTER_NAME", "C O Mitter"),
    ("GIT_COMMITTER_EMAIL", "committer@example.com"),
    ("GIT_AUTHOR_DATE", "1700000100 +0000"),
    ("GIT_COMMITTER_DATE", "1700000100 +0000"),
];

/// A repository on `main` and the id of a commit beside it that has `message`, byte for byte.
fn prepared(sandbox: &Sandbox, name: &str, message: &str) -> (PathBuf, String) {
    let repo = sandbox.init(name);
    sandbox.write(&repo, "a", "a\n");
    run(&repo, &["add", "a"]);
    run_with(&DATES, &repo, &["commit", "--quiet", "-m", "base"]);
    sandbox.write(&repo, "s", "s\n");
    run(&repo, &["add", "s"]);
    let tree = run(&repo, &["write-tree"]).trim().to_string();
    let file = sandbox.write(&repo, ".git/message", message);
    let commit =
        run_with(&DATES, &repo, &["commit-tree", &tree, "-p", "HEAD", "-F", file.to_str().unwrap()]).trim().to_string();
    run(&repo, &["reset", "--quiet", "--hard", "HEAD"]);
    (repo, commit)
}

fn message_of(repo: &std::path::Path) -> Vec<u8> {
    let output = command().current_dir(repo).args(["cat-file", "commit", "HEAD"]).output().expect("git cat-file");
    let body = output.stdout.windows(2).position(|pair| pair == b"\n\n").expect("a commit has a message");
    output.stdout[body + 2..].to_vec()
}

/// What Git did with the added line, from the whole message it made and the one it was given.
fn placed(made: &[u8], given: &str, line: &str) -> &'static str {
    let count = |text: &[u8]| text.windows(line.len()).filter(|window| *window == line.as_bytes()).count();
    if count(made) == count(given.as_bytes()) {
        return "nothing added";
    }
    let at = made.windows(line.len()).rposition(|window| window == line.as_bytes()).expect("the added line");
    if made[..at].ends_with(b"\n\n") { "after an empty line" } else { "directly" }
}

fn check() {
    let sandbox = Sandbox::new("sheet_trailers");
    let variables: Vec<(String, String)> =
        WHO.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect();
    let built_in = common::native(variables);
    let (mut lines, mut differences) = (Vec::new(), Vec::new());
    for (id, message) in MESSAGES {
        if !sheet::takes(id, FAILS, false) {
            continue;
        }
        let pick = |arguments: &[&str], name: &str| {
            let (repo, commit) = prepared(&sandbox, &format!("{name}-{id}"), message);
            let output = command()
                .current_dir(&repo)
                .envs(WHO)
                .arg("cherry-pick")
                .args(arguments)
                .arg(&commit)
                .output()
                .expect("git cherry-pick");
            (output.status.code().expect("an exit code"), message_of(&repo), commit)
        };
        let (x_code, x_made, commit) = pick(&["-x"], "x");
        let (_, s_made, _) = pick(&["-s"], "s");
        let x = placed(&x_made, message, "(cherry picked from commit ");
        let signature = "Signed-off-by: C O Mitter <committer@example.com>";
        let s = placed(&s_made, message, signature);
        lines.push(format!(
            "| {id} | {} | {x} | {} | {s} | {} |",
            shown(message.as_bytes()),
            shown(&x_made),
            shown(&s_made)
        ));
        if std::env::var_os("SGD_RECORD").is_none() {
            let expected = |direct: &[&str]| if direct.contains(id) { "directly" } else { "after an empty line" };
            assert_eq!(x, expected(X_DIRECT), "{id}: the sheet and Git differ for -x");
            let s_expected = if S_NOTHING.contains(id) { "nothing added" } else { expected(S_DIRECT) };
            assert_eq!(s, s_expected, "{id}: the sheet and Git differ for -s");
        }
        let (repo, same) = prepared(&sandbox, &format!("ours-{id}"), message);
        assert_eq!(commit, same);
        let location = built_in.open(&repo).unwrap();
        let options = CherryPickOptions::default();
        let result = built_in.cherry_pick(&location, &[same], &options, None, &Cancel::new());
        let made = message_of(&repo);
        if result.is_ok() != (x_code == 0) || made != x_made {
            let error = result.err().map(|error| format!(" ({error:#})")).unwrap_or_default();
            differences.push(format!("{id}: Git {}\n    built in {}{error}", shown(&x_made), shown(&made)));
        }
    }
    sheet::record("trailers", &lines);
    sheet::verdict(differences);
}

#[test]
fn a_picked_message_ends_as_git_ends_it() {
    check();
}
