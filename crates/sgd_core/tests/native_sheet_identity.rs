//! artifacts/nogit/design/behaviour-identity-reflog.md: the name and e-mail Git records for what it is given, and the
//! text of the reflog entry a stash message becomes. Every line of the sheet is a case here.

mod common;
mod sheet;

use common::{Sandbox, command, run};
use sgd_core::Cancel;
use sheet::shown;
use std::path::Path;

/// Ids that differ from Git today. (An empty e-mail is refused by name: Git records `<>`, which libgit2 cannot.)
const NAME_FAILS: &[&str] = &[];
const EMAIL_FAILS: &[&str] = &["m08", "m09"];
/// The names again, given as `user.name` of the repository instead of the variables.
const CONFIGURED_FAILS: &[&str] = &[];
const STASH_FAILS: &[&str] = &[];

/// Names with their values: variables, or settings.
type Named = &'static [(&'static str, &'static str)];

const NAMES: &[(&str, &str)] = &[
    ("i01", "A U Thor"),
    ("i02", " A "),
    ("i03", ".A."),
    ("i04", "A."),
    ("i05", "A, B."),
    ("i06", "<A>"),
    ("i07", "A<b>c"),
    ("i08", "A\nB"),
    ("i09", "A\n"),
    ("i10", "\nA"),
    ("i11", "A\tB"),
    ("i12", "A  B"),
    ("i13", "\tA\t"),
    ("i14", ",;:\"\\'"),
    ("i15", "'A'"),
    ("i16", "\"A\""),
    ("i17", "\\A\\"),
    ("i18", ":A:"),
    ("i19", ";A;"),
    ("i20", ""),
    ("i21", " "),
    ("i22", "..."),
    ("i23", "<>"),
    ("i24", "\u{e9}"),
    ("i25", "\u{a0}A\u{a0}"),
    ("i26", "A\r"),
    ("i27", "\x01A\x01"),
    ("i28", "A\x0b"),
    ("i29", "A\x7f"),
    ("i30", "A (B)"),
    ("i31", "-A-"),
    ("i32", "_A_"),
    ("i33", "A >"),
    ("i34", "> A"),
    ("i35", "A.\n."),
];

const EMAILS: &[(&str, &str)] = &[
    ("m01", "a@example.com"),
    ("m02", " a@example.com "),
    ("m03", "<a@example.com>"),
    ("m04", ".a@example.com."),
    ("m05", "a<b>@example.com"),
    ("m06", "a@example.com\n"),
    ("m07", "a @ example.com"),
    ("m08", ""),
    ("m09", " "),
    ("m10", "\"a\"@example.com"),
    ("m11", "'a@example.com'"),
    ("m12", "a@example.com,"),
    ("m13", ";a@example.com:"),
    ("m14", "a\\@example.com\\"),
    ("m15", "..."),
    ("m16", "a\tb@example.com"),
    ("m17", "\u{e9}@example.com"),
    ("m18", "no-at-sign"),
];

const STASHES: &[(&str, &str)] = &[
    ("g01", "plain"),
    ("g02", "two  spaces"),
    ("g03", "  around  "),
    ("g04", "one\ntwo"),
    ("g05", "one\n\ntwo"),
    ("g06", "one\ttwo"),
    ("g07", "one\r\ntwo"),
    ("g08", "one\rtwo"),
    ("g09", "one\x0btwo"),
    ("g10", "one\x0ctwo"),
    ("g11", "one\u{a0}two"),
    ("g12", "one \t \n two"),
    ("g13", "trailing\n"),
    ("g14", "\nleading"),
    ("g15", "\x0bleading and trailing\x0c"),
    ("g16", "one\x01two"),
    ("g17", "# not a comment\n# second"),
];

const DATE: &str = "1700000000 +0000";

/// The line of `commit` that starts with `field`, without the time.
fn person(repo: &Path, field: &str) -> Option<Vec<u8>> {
    let output = command().current_dir(repo).args(["cat-file", "commit", "HEAD"]).output().expect("git cat-file");
    let line = output.stdout.split(|b| *b == b'\n').find(|line| line.starts_with(field.as_bytes()))?;
    let line = &line[field.len()..];
    Some(line.strip_suffix(format!(" {DATE}").as_bytes()).unwrap_or(line).to_vec())
}

fn over_identities(table: &[(&str, &str)], mail: bool, failing: &[&str], want_failing: bool) {
    let sandbox = Sandbox::new("sheet_identity");
    let (mut lines, mut differences) = (Vec::new(), Vec::new());
    for (id, value) in table {
        if !sheet::takes(id, failing, want_failing) {
            continue;
        }
        let (name, email) = if mail { ("A", *value) } else { (*value, "a@example.com") };
        let variables = [
            ("GIT_AUTHOR_NAME", name),
            ("GIT_AUTHOR_EMAIL", email),
            ("GIT_COMMITTER_NAME", name),
            ("GIT_COMMITTER_EMAIL", email),
            ("GIT_AUTHOR_DATE", DATE),
            ("GIT_COMMITTER_DATE", DATE),
        ];
        let fresh = |side: &str| {
            let repo = sandbox.init(&format!("{side}-{id}"));
            sandbox.write(&repo, "a", "a\n");
            run(&repo, &["add", "a"]);
            repo
        };
        let theirs = fresh("theirs");
        let output = command()
            .current_dir(&theirs)
            .envs(variables)
            .args(["commit", "--quiet", "-m", "subject"])
            .output()
            .expect("git commit");
        let code = output.status.code().expect("an exit code");
        let want = (person(&theirs, "author "), person(&theirs, "committer "));
        let ours = fresh("ours");
        let built_in = common::native(variables.map(|(name, value)| (name.to_string(), value.to_string())));
        let location = built_in.open(&ours).unwrap();
        let result = built_in.commit(&location, "subject", None, None, &Cancel::new());
        let got = (person(&ours, "author "), person(&ours, "committer "));
        let cell = |line: &Option<Vec<u8>>| line.as_ref().map_or("no commit".to_string(), |line| shown(line));
        let said = format!("exit {code}, {}", cell(&want.0));
        lines.push(format!("| {id} | {} | {said} |", shown(value.as_bytes())));
        if result.is_ok() != (code == 0) || got != want {
            let error = result.err().map(|error| format!(" ({error:#})")).unwrap_or_default();
            differences.push(format!(
                "{id}: {value:?}: Git {said}, committer {}\n    built in {}, committer {}{error}",
                cell(&want.1),
                cell(&got.0),
                cell(&got.1)
            ));
        }
    }
    sheet::record(if mail { "identity-email" } else { "identity-name" }, &lines);
    sheet::verdict(differences);
}

/// `user.name` in the repository's configuration, no variable for a name.
fn over_configured_names(want_failing: bool) {
    let variables = [("GIT_AUTHOR_DATE", DATE), ("GIT_COMMITTER_DATE", DATE)];
    let built_in = common::native(variables.map(|(name, value)| (name.to_string(), value.to_string())));
    let sandbox = Sandbox::new("sheet_configured_identity");
    let (mut lines, mut differences) = (Vec::new(), Vec::new());
    for (name_id, value) in NAMES {
        let id = format!("j{}", &name_id[1..]);
        if !sheet::takes(&id, CONFIGURED_FAILS, want_failing) {
            continue;
        }
        let fresh = |side: &str| {
            let repo = sandbox.init(&format!("{side}-{id}"));
            run(&repo, &["config", "user.name", value]);
            run(&repo, &["config", "user.email", "a@example.com"]);
            sandbox.write(&repo, "a", "a\n");
            run(&repo, &["add", "a"]);
            repo
        };
        let theirs = fresh("theirs");
        let mut git = command();
        for name in ["GIT_AUTHOR_NAME", "GIT_AUTHOR_EMAIL", "GIT_COMMITTER_NAME", "GIT_COMMITTER_EMAIL"] {
            git.env_remove(name);
        }
        let output = git.current_dir(&theirs).envs(variables).args(["commit", "--quiet", "-m", "subject"]).output();
        let code = output.expect("git commit").status.code().expect("an exit code");
        let want = (person(&theirs, "author "), person(&theirs, "committer "));
        let ours = fresh("ours");
        let location = built_in.open(&ours).unwrap();
        let result = built_in.commit(&location, "subject", None, None, &Cancel::new());
        let got = (person(&ours, "author "), person(&ours, "committer "));
        let cell = |line: &Option<Vec<u8>>| line.as_ref().map_or("no commit".to_string(), |line| shown(line));
        let said = format!("exit {code}, {}", cell(&want.0));
        lines.push(format!("| {id} | {} | {said} |", shown(value.as_bytes())));
        if result.is_ok() != (code == 0) || got != want {
            let error = result.err().map(|error| format!(" ({error:#})")).unwrap_or_default();
            differences.push(format!("{id}: {value:?}: Git {said}\n    built in {}{error}", cell(&got.0)));
        }
    }
    sheet::record("identity-configured", &lines);
    sheet::verdict(differences);
}

fn over_stashes(want_failing: bool) {
    let variables = [
        ("GIT_AUTHOR_NAME", "A"),
        ("GIT_AUTHOR_EMAIL", "a@example.com"),
        ("GIT_COMMITTER_NAME", "C"),
        ("GIT_COMMITTER_EMAIL", "c@example.com"),
        ("GIT_AUTHOR_DATE", DATE),
        ("GIT_COMMITTER_DATE", DATE),
    ];
    let built_in = common::native(variables.map(|(name, value)| (name.to_string(), value.to_string())));
    let sandbox = Sandbox::new("sheet_reflog");
    let (mut lines, mut differences) = (Vec::new(), Vec::new());
    for (id, message) in STASHES {
        if !sheet::takes(id, STASH_FAILS, want_failing) {
            continue;
        }
        let mut sides = Vec::new();
        // the app takes the white space off both ends of a message before it hands it on, so the engine is compared
        // with Git given that; the sheet holds what Git does with the message as it is
        for side in ["theirs", "trimmed", "ours"] {
            let repo = sandbox.init(&format!("{side}-{id}"));
            sandbox.write(&repo, "a", "a\n");
            run(&repo, &["add", "a"]);
            let made = command().current_dir(&repo).envs(variables).args(["commit", "--quiet", "-m", "base"]).status();
            assert!(made.expect("git commit").success());
            sandbox.write(&repo, "a", "changed\n");
            let done = if side != "ours" {
                let given = if side == "trimmed" { message.trim() } else { message };
                let output = command()
                    .current_dir(&repo)
                    .envs(variables)
                    .args(["stash", "push", "--message", given])
                    .output()
                    .expect("git stash");
                output.status.success()
            } else {
                let location = built_in.open(&repo).unwrap();
                built_in.stash(&location, Some(message), false, &Cancel::new()).is_ok()
            };
            let log = std::fs::read(repo.join(".git/logs/refs/stash")).unwrap_or_default();
            // the entry's text follows the only tab that separates it from who and when
            let text = log.iter().position(|b| *b == b'\t').map(|at| log[at + 1..].to_vec()).unwrap_or_default();
            let listed = command().current_dir(&repo).args(["cat-file", "commit", "stash"]).output().expect("cat-file");
            let body =
                listed.stdout.windows(2).position(|pair| pair == b"\n\n").map(|at| listed.stdout[at + 2..].to_vec());
            sides.push((done, text, body.unwrap_or_default()));
        }
        let (theirs, trimmed, ours) = (&sides[0], &sides[1], &sides[2]);
        let said = format!("{}, {}", shown(&theirs.1), shown(&theirs.2));
        lines.push(format!("| {id} | {} | {said} |", shown(message.as_bytes())));
        if trimmed != ours {
            differences.push(format!(
                "{id}: {message:?}: Git, trimmed, {}, {}\n    built in {}, {} (done: {})",
                shown(&trimmed.1),
                shown(&trimmed.2),
                shown(&ours.1),
                shown(&ours.2),
                ours.0
            ));
        }
    }
    sheet::record("reflog-stash", &lines);
    sheet::verdict(differences);
}

#[test]
fn a_name_is_recorded_as_git_records_it() {
    over_identities(NAMES, false, NAME_FAILS, false);
}

#[test]
fn an_email_is_recorded_as_git_records_it() {
    over_identities(EMAILS, true, EMAIL_FAILS, false);
}

#[test]
#[ignore = "findings: the built-in commit refuses the empty e-mail that Git records for these lines of the sheet"]
fn an_email_is_recorded_as_git_records_it_findings() {
    over_identities(EMAILS, true, EMAIL_FAILS, true);
}

#[test]
fn a_configured_name_is_recorded_as_git_records_it() {
    over_configured_names(false);
}

/// Empty values, one at a time beside a configured `user.name` and `user.email`: who is asked next, and what stops. The
/// commit and the stash that Git makes are made with the same author and committer, and where Git stops nothing changes.
#[test]
fn an_empty_name_is_never_replaced_by_another_one() {
    let sandbox = Sandbox::new("sheet_empty_names");
    let cases: &[(&str, Named, Named)] = &[
        ("author-variable", &[("GIT_AUTHOR_NAME", "")], &[]),
        ("committer-variable", &[("GIT_COMMITTER_NAME", "")], &[]),
        ("nothing-left", &[("GIT_COMMITTER_NAME", "<>")], &[]),
        ("author-setting", &[], &[("author.name", ""), ("author.email", "")]),
        ("committer-setting", &[], &[("committer.name", ""), ("committer.email", "")]),
        ("user-setting", &[], &[("user.name", "")]),
        ("author-over-user", &[], &[("user.name", ""), ("author.name", "A"), ("committer.name", "C")]),
    ];
    for (case, variables, settings) in cases {
        let mut outcomes = Vec::new();
        for side in ["theirs", "ours"] {
            let repo = sandbox.init(&format!("{side}-{case}"));
            sandbox.write(&repo, "a", "a\n");
            sandbox.commit(&repo, "base");
            run(&repo, &["config", "user.name", "U"]);
            run(&repo, &["config", "user.email", "u@example.com"]);
            for (key, value) in *settings {
                run(&repo, &["config", key, value]);
            }
            let dates = [("GIT_AUTHOR_DATE", DATE), ("GIT_COMMITTER_DATE", DATE)];
            let given: Vec<(&str, &str)> = variables.iter().copied().chain(dates).collect();
            let built_in = common::native(given.iter().map(|(name, value)| (name.to_string(), value.to_string())));
            let location = built_in.open(&repo).unwrap();
            let git = |args: &[&str]| {
                let mut git = command();
                for name in ["GIT_AUTHOR_NAME", "GIT_AUTHOR_EMAIL", "GIT_COMMITTER_NAME", "GIT_COMMITTER_EMAIL"] {
                    git.env_remove(name);
                }
                git.current_dir(&repo).envs(given.iter().copied()).args(args).output().expect("git").status.success()
            };
            sandbox.write(&repo, "a", "staged\n");
            run(&repo, &["add", "a"]);
            let committed = match side {
                "theirs" => git(&["commit", "--quiet", "-m", "subject"]),
                _ => built_in.commit(&location, "subject", None, None, &Cancel::new()).is_ok(),
            };
            let commit = run(&repo, &["log", "-1", "--format=%an <%ae> %cn <%ce>"]);
            sandbox.write(&repo, "a", "changed\n");
            let stashed = match side {
                "theirs" => git(&["stash", "push", "--message", "m"]),
                _ => built_in.stash(&location, Some("m"), false, &Cancel::new()).is_ok(),
            };
            let listed = run(&repo, &["stash", "list", "--format=%an <%ae> %cn <%ce>"]);
            let kept = std::fs::read_to_string(repo.join("a")).unwrap();
            outcomes.push((committed, commit, stashed, listed, kept));
        }
        assert_eq!(outcomes[0], outcomes[1], "{case}: Git, then the built-in engine");
    }
}

#[test]
fn a_stash_message_is_recorded_as_git_records_it() {
    over_stashes(false);
}
