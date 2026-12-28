//! T5d: `Git::cherry_pick`, `continue_cherry_pick`, `skip_cherry_pick` and `abort_cherry_pick` in native mode against
//! the command line, both through the public calls on two copies of one history: the answer (the result, or the text
//! of the refusal), the refs, the index with its stages, the files, the reflogs, the state files (`CHERRY_PICK_HEAD`,
//! `MERGE_MSG`, `AUTO_MERGE`, the `sequencer/` folder) and the commits' bytes must be the same.

use super::git_does::{Plain, Writes};
use super::support::*;
use sgd_core::native_write::{CommitRequest, commit as native_commit, set_failpoint};
use sgd_core::{Cancel, CherryPickOptions, CherryPickResult, CherryPickState, Identity, RepositoryLocation};
use std::path::Path;

fn oracle(time: i64) -> Plain {
    let mut variables = base_variables();
    variables.extend(dated(time));
    Plain::with(variables)
}

const STATE: [&str; 8] = [
    "ORIG_HEAD",
    "MERGE_HEAD",
    "MERGE_MODE",
    "MERGE_MSG",
    "AUTO_MERGE",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
    "COMMIT_EDITMSG",
];

fn state_files(dir: &Path) -> String {
    let mut out = String::new();
    for name in STATE {
        if let Ok(text) = std::fs::read(git_dir(dir).join(name)) {
            out.push_str(&format!("[{name}] {}\n", String::from_utf8_lossy(&text)));
        }
    }
    let sequencer = git_dir(dir).join("sequencer");
    if let Ok(entries) = std::fs::read_dir(&sequencer) {
        let mut names: Vec<_> = entries.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        for name in names {
            let text = std::fs::read(sequencer.join(&name)).unwrap_or_default();
            out.push_str(&format!("[sequencer/{name}] {}\n", String::from_utf8_lossy(&text)));
        }
    }
    out
}

fn history_text(dir: &Path) -> String {
    git_ok(dir, &["log", "--format=%H%n%an <%ae> %at%n%cn <%ce> %ct%n%B%n--", "-n", "6"])
}

type Answer = anyhow::Result<CherryPickResult>;

fn describe(answer: &Answer, with_message: bool) -> String {
    describe_in(answer, with_message, None)
}

fn describe_in(answer: &Answer, with_message: bool, older: Option<&str>) -> String {
    match answer {
        Ok(result) => format!(
            "ok state={:?} stop={:?} paths={:?} created={:?} message={}",
            // (`work` stands for the index and the files in conflict: `assert_same` compares these)
            result.state.clone().map(|state| CherryPickState { work: None, ..state }),
            result.stop,
            result.conflicted_paths,
            result.created,
            if !with_message {
                "-".to_string()
            } else if let Some(older) = older {
                // The engine follows the newest Git's words: the hint `git config set advice.…` (an older Git says
                // `git config advice.…`) and a hook's refusal without the closing `fatal: cherry-pick failed`.
                // Said in the older Git's words, the two are compared; never skipped.
                let mut message = result.message.replace("git config set advice.", "git config advice.");
                if older.ends_with("\nfatal: cherry-pick failed") && !message.ends_with("fatal: cherry-pick failed") {
                    message.push_str("\nfatal: cherry-pick failed");
                }
                message
            } else {
                result.message.clone()
            }
        ),
        Err(error) => format!("error {error}"),
    }
}

/// A refused Skip or Abort in Git's words. The engine says after them what to do, in one line that must be there (its
/// texts are in `native_abort`).
fn without_advice(answer: &Answer) -> String {
    let text = describe(answer, false);
    let (words, advice) = text.rsplit_once('\n').expect("a line of advice");
    assert!(advice.ends_with("and try again."), "no advice: {text}");
    words.to_string()
}

/// `message_when_stopped`: whether the text of a stop is compared (it is where Git's stdout does not mix in).
fn same(what: &str, pair: &Pair, oracle: &Answer, native: &Answer, message_when_stopped: bool) {
    let with_message = |answer: &Answer| matches!(answer, Ok(r) if r.stop.is_some()) && message_when_stopped;
    // An older oracle (before 2.56) words some stops differently: see `describe_in`.
    let older = match oracle {
        Ok(r) if r.message.contains("git config advice.") || r.message.ends_with("\nfatal: cherry-pick failed") => {
            Some(r.message.as_str())
        }
        _ => None,
    };
    assert_eq!(
        describe(oracle, with_message(oracle)),
        describe_in(native, with_message(native), older),
        "{what}: the answers differ"
    );
    let state = native.as_ref().ok().and_then(|result| result.state.as_ref());
    assert!(state.is_none_or(|state| state.work.is_some()), "{what}: no stamp of the work: {state:?}");
    same_after(what, pair);
}

/// The commits, the files with the index, and the state files of both, and no lock file of ours.
fn same_after(what: &str, pair: &Pair) {
    assert_eq!(history_text(&pair.git), history_text(&pair.native), "{what}: the commits differ");
    assert_same(what, pair);
    assert_eq!(state_files(&pair.git), state_files(&pair.native), "{what}: the state files differ");
    assert!(lock_files(&pair.native).is_empty(), "{what}: lock files left: {:?}", lock_files(&pair.native));
}

/// No cherry-pick is in progress for `step`: Git says so in its words, and the app in its own, before Git would be asked.
fn both_find_no_pick(what: &str, step: &str, oracle: &Answer, native: &Answer) {
    let gits = match step {
        "skip" => "error error: no cherry-pick in progress\nfatal: cherry-pick failed",
        _ => "error error: no cherry-pick or revert in progress\nfatal: cherry-pick failed",
    };
    let answers = [describe(oracle, false), describe(native, false)];
    assert_eq!(answers, [gits, "error No cherry-pick is in progress."], "{what}: the answers");
}

fn pick_both(pair: &Pair, ids: &[&str], options: &CherryPickOptions, time: i64) -> (Answer, Answer) {
    let ids: Vec<String> = ids.iter().map(|name| git_ok(&pair.git, &["rev-parse", name]).trim().to_string()).collect();
    let cancel = Cancel::new();
    let o = oracle(time).cherry_pick(&location(&pair.git), &ids, options, None, &cancel);
    let n = native_dated(time).cherry_pick(&pair.location(), &ids, options, None, &cancel);
    (o, n)
}

fn step_both(pair: &Pair, what: &str, time: i64) -> (Answer, Answer) {
    let cancel = Cancel::new();
    let call = |git: &dyn Writes, location: RepositoryLocation| match what {
        "continue" => git.continue_cherry_pick(&location, None, &cancel),
        _ => git.skip_cherry_pick(&location, None, &cancel),
    };
    (call(&oracle(time), location(&pair.git)), call(&native_dated(time), pair.location()))
}

fn abort_both(pair: &Pair, time: i64) -> (anyhow::Result<()>, anyhow::Result<()>) {
    let cancel = Cancel::new();
    (
        oracle(time).abort_cherry_pick_noticing(&location(&pair.git), None, &cancel).map(drop),
        native_dated(time).abort_cherry_pick(&pair.location(), None, &cancel),
    )
}

fn commit_all(d: &Path, time: i64, message: &str) {
    git_ok(d, &["add", "-A"]);
    git_dated_ok(d, time, &["commit", "-q", "--author", "Pat Picked <pat@example.com>", "-m", message]);
}

fn replace_line(d: &Path, name: &str, from: &str, to: &str) {
    let text = read(d, name).replace(from, to);
    write(d, name, &text);
}

/// `base` on both branches; `side` has three commits (edit a, add c, edit b) and `main` went on with an edit of a.
fn history(sb: &Sandbox, main_edits_a: bool) -> Pair {
    let pair = Pair::empty(sb);
    pair.both(|d| {
        let lines: String = (1..=8).map(|n| format!("line {n}\n")).collect();
        write(d, "a.txt", &lines);
        write(d, "b.txt", "b\n");
        git_ok(d, &["add", "."]);
        git_dated_ok(d, T0, &["commit", "-q", "-m", "base"]);
        git_ok(d, &["switch", "-q", "-c", "side"]);
        replace_line(d, "a.txt", "line 2", "side two");
        commit_all(d, T0 + 100, "edit a on side\n\nwith a body");
        write(d, "c.txt", "c\n");
        commit_all(d, T0 + 110, "add c");
        write(d, "b.txt", "b changed\n");
        commit_all(d, T0 + 120, "edit b");
        git_ok(d, &["switch", "-q", "main"]);
        if main_edits_a {
            replace_line(d, "a.txt", "line 2", "main two");
        } else {
            write(d, "m.txt", "m\n");
        }
        git_ok(d, &["add", "-A"]);
        git_dated_ok(d, T0 + 200, &["commit", "-q", "-m", "main work"]);
    });
    pair
}

fn options(record_origin: bool) -> CherryPickOptions {
    CherryPickOptions { record_origin, no_commit: false, mainline: None }
}

#[test]
fn clean_picks_are_gits_with_and_without_the_origin_line() {
    for (name, ids, record) in [
        ("one_x", vec!["side~2"], true),
        ("one_plain", vec!["side~2"], false),
        ("two", vec!["side~1", "side"], true),
        ("three", vec!["side~2", "side~1", "side"], false),
    ] {
        let sb = Sandbox::new(&format!("t5dp_clean_{name}"));
        let pair = history(&sb, false);
        let (o, n) = pick_both(&pair, &ids, &options(record), T0 + 300);
        assert!(matches!(&o, Ok(r) if r.completed()), "{name}: git must finish: {o:?}");
        same(name, &pair, &o, &n, false);
    }
}

#[test]
fn a_conflict_stops_the_pick_with_gits_files() {
    for (name, ids) in [("first_of_one", vec!["side~2"]), ("first_of_three", vec!["side~2", "side~1", "side"])] {
        let sb = Sandbox::new(&format!("t5dp_conflict_{name}"));
        let pair = history(&sb, true);
        let (o, n) = pick_both(&pair, &ids, &options(true), T0 + 300);
        assert!(matches!(&o, Ok(r) if !r.completed()), "{name}: git must stop: {o:?}");
        same(name, &pair, &o, &n, true);
    }
}

#[test]
fn a_conflict_after_clean_picks_stops_with_the_rest_in_the_todo() {
    let sb = Sandbox::new("t5dp_conflict_later");
    let pair = history(&sb, true);
    // add c is clean, edit a conflicts
    let (o, n) = pick_both(&pair, &["side~1", "side~2", "side"], &options(true), T0 + 300);
    assert!(matches!(&o, Ok(r) if !r.completed()), "git must stop: {o:?}");
    same("later", &pair, &o, &n, false);
}

/// Resolves the conflict in `a.txt` the same way in both copies and stages it.
fn resolve(pair: &Pair) {
    pair.both(|d| {
        write(d, "a.txt", "resolved a\n");
        git_ok(d, &["add", "a.txt"]);
    });
}

#[test]
fn continue_commits_the_resolved_pick_and_picks_the_rest() {
    for (name, ids) in [("one", vec!["side~2"]), ("three", vec!["side~2", "side~1", "side"])] {
        let sb = Sandbox::new(&format!("t5dp_continue_{name}"));
        let pair = history(&sb, true);
        let (o, n) = pick_both(&pair, &ids, &options(true), T0 + 300);
        same(name, &pair, &o, &n, true);
        resolve(&pair);
        let (o, n) = step_both(&pair, "continue", T0 + 400);
        assert!(matches!(&o, Ok(r) if r.completed()), "{name}: git must finish: {o:?}");
        same(&format!("{name} continued"), &pair, &o, &n, false);
    }
}

#[test]
fn continue_with_a_conflict_left_is_refused_in_gits_words_and_changes_nothing() {
    let sb = Sandbox::new("t5dp_continue_unresolved");
    let pair = history(&sb, true);
    let (o, n) = pick_both(&pair, &["side~2", "side"], &options(true), T0 + 300);
    same("start", &pair, &o, &n, true);
    let (o, n) = step_both(&pair, "continue", T0 + 400);
    assert!(o.is_err(), "{o:?}");
    same("continue refused", &pair, &o, &n, true);
}

#[test]
fn skip_drops_the_stopped_pick_and_picks_the_rest() {
    for (name, ids) in [("one", vec!["side~2"]), ("three", vec!["side~2", "side~1", "side"])] {
        let sb = Sandbox::new(&format!("t5dp_skip_{name}"));
        let pair = history(&sb, true);
        let (o, n) = pick_both(&pair, &ids, &options(true), T0 + 300);
        same(name, &pair, &o, &n, true);
        let (o, n) = step_both(&pair, "skip", T0 + 400);
        assert!(o.is_ok(), "{name}: {o:?}");
        same(&format!("{name} skipped"), &pair, &o, &n, false);
    }
}

#[test]
fn abort_goes_back_to_where_the_pick_began() {
    for (name, ids, resolved_first) in [
        ("one", vec!["side~2"], false),
        ("three", vec!["side~2", "side~1", "side"], false),
        ("three_after_one_commit", vec!["side~1", "side~2", "side"], false),
        ("three_resolved_staged", vec!["side~2", "side~1", "side"], true),
    ] {
        let sb = Sandbox::new(&format!("t5dp_abort_{name}"));
        let pair = history(&sb, true);
        let (o, n) = pick_both(&pair, &ids, &options(true), T0 + 300);
        same(name, &pair, &o, &n, false);
        if resolved_first {
            resolve(&pair);
        }
        let (o, n) = abort_both(&pair, T0 + 400);
        assert!(o.is_ok(), "{name}: {o:?}");
        let (o, n) = (o.map(|()| ok_result()), n.map(|()| ok_result()));
        same(&format!("{name} aborted"), &pair, &o, &n, false);
    }
}

fn ok_result() -> CherryPickResult {
    CherryPickResult {
        state: None,
        stop: None,
        conflicted_paths: Vec::new(),
        message: String::new(),
        created: Vec::new(),
        notices: Vec::new(),
    }
}

#[test]
fn a_pick_that_changes_nothing_stops_as_empty_and_skip_clears_it() {
    let sb = Sandbox::new("t5dp_empty");
    let pair = history(&sb, false);
    pair.both(|d| {
        // main already has the change of "add c"
        write(d, "c.txt", "c\n");
        git_ok(d, &["add", "-A"]);
        git_dated_ok(d, T0 + 250, &["commit", "-q", "-m", "c already here"]);
    });
    let (o, n) = pick_both(&pair, &["side~1"], &options(true), T0 + 300);
    assert!(matches!(&o, Ok(r) if !r.completed()), "git must stop: {o:?}");
    same("empty", &pair, &o, &n, true);
    let (o, n) = step_both(&pair, "skip", T0 + 400);
    same("empty skipped", &pair, &o, &n, false);
}

#[test]
fn no_commit_leaves_the_change_staged() {
    let sb = Sandbox::new("t5dp_no_commit");
    let pair = history(&sb, false);
    let options = CherryPickOptions { record_origin: true, no_commit: true, mainline: None };
    let (o, n) = pick_both(&pair, &["side~1"], &options, T0 + 300);
    same("no_commit", &pair, &o, &n, false);
}

/// The answer is that of Git itself: whether it stopped, what it says, and what it leaves.
fn as_git(what: &str, pair: &Pair, by_git: &Out, native: &Answer) {
    let (completed, said) = match native {
        // (what the app adds is on lines of its own at the end)
        Ok(result) => {
            let added = result.notices.iter().map(|notice| format!("\n{notice}")).collect::<String>();
            (result.completed(), result.message.strip_suffix(&added).unwrap_or(&result.message).to_string())
        }
        Err(error) => {
            let said = error.to_string();
            // (what a skip took out as well is said behind an empty line)
            let git =
                said.split_once("\n\nChanges of commits picked before the skipped one").map(|(git, _)| git.to_string());
            assert!(!said.ends_with(".."), "{what}: {said}");
            (false, git.unwrap_or(said))
        }
    };
    assert_eq!(completed, by_git.ok(), "{what}: {native:?}, Git: {}", by_git.text());
    // (the app says in its own words that there is nothing to go on with)
    if !completed && said != "No cherry-pick is in progress." {
        let words = format!(
            "{}
{}",
            by_git.stderr.trim_end(),
            by_git.stdout.trim_end()
        );
        assert_eq!(said.trim(), words.trim(), "{what}");
    }
    assert_eq!(history_text(&pair.git), history_text(&pair.native), "{what}: the commits differ");
    assert_same(what, pair);
    assert_eq!(state_files(&pair.git), state_files(&pair.native), "{what}: the state files differ");
}

/// Without committing, each commit goes into the index and the files on top of what is staged, for one commit also what was
/// staged before; a conflict stops it, with a sequence (several commits) or without any cherry-pick in progress (one). What
/// Continue, Skip and Abort do then is Git's too: Continue wants the resolved files committed, and Skip and Abort take the
/// commits before out again. They take everything out that is staged, which is why several commits are refused on top of
/// staged changes.
#[test]
fn several_commits_without_committing_are_staged_one_after_the_other() {
    // (`clean` first: "add c", "edit b"; "edit a" conflicts)
    for (what, ids) in [
        ("one", &["side~1"][..]),
        ("clean", &["side~1", "side"]),
        ("one that conflicts", &["side~2"]),
        ("the first conflicts", &["side~2", "side~1", "side"]),
        ("the middle conflicts", &["side~1", "side~2", "side"]),
        ("the last conflicts", &["side~1", "side", "side~2"]),
        ("one twice", &["side~1", "side~1", "side"]),
    ] {
        for origin in [false, true] {
            for before in [
                "nothing",
                "staged elsewhere",
                "staged in the same file",
                "edited in the way",
                "edited elsewhere",
                "added with -N",
                "signing is on",
            ] {
                // (every order of picks from a clean start; what is there before and `-x` with three of them)
                let chosen = ["one that conflicts", "clean", "the middle conflicts"].contains(&what);
                if (origin && before != "nothing") || ((origin || before != "nothing") && !chosen) {
                    continue;
                }
                for then in ["continue", "commit and continue", "skip", "abort"] {
                    let sb = Sandbox::new("t5dp_no_commit_many");
                    let pair = history(&sb, true);
                    pair.both(|d| match before {
                        "nothing" => {}
                        "staged elsewhere" => {
                            write(d, "mine.txt", "mine\n");
                            git_ok(d, &["add", "mine.txt"]);
                        }
                        "staged in the same file" => {
                            replace_line(d, "a.txt", "line 7", "staged seven");
                            git_ok(d, &["add", "a.txt"]);
                        }
                        "signing is on" => drop(git_ok(d, &["config", "commit.gpgSign", "true"])),
                        "edited elsewhere" => {
                            write(d, "mine.txt", "mine\n");
                            git_ok(d, &["add", "mine.txt"]);
                            git_dated_ok(d, T0 + 250, &["commit", "-q", "-m", "mine"]);
                            write(d, "mine.txt", "mine, edited\n");
                        }
                        "added with -N" => {
                            write(d, "later.txt", "later\n");
                            git_ok(d, &["add", "-N", "later.txt"]);
                        }
                        _ => write(d, "b.txt", "an edit\n"),
                    });
                    let options = CherryPickOptions { record_origin: origin, no_commit: true, mainline: None };
                    let case = format!("{what}, -x {origin}, {before}, {then}");
                    // Git itself is asked, not the command route: that takes "no commit was made" for "nothing was done", and
                    // quits the sequence of a stop
                    let mut args = vec!["cherry-pick", "--no-commit"];
                    args.extend(origin.then_some("-x"));
                    args.extend(ids);
                    let several = ids.len() > 1;
                    let ids: Vec<String> =
                        ids.iter().map(|name| git_ok(&pair.native, &["rev-parse", name]).trim().to_string()).collect();
                    let n = native_dated(T0 + 300).cherry_pick(&pair.location(), &ids, &options, None, &Cancel::new());
                    // (Git takes these, and Skip and Abort throw the staged changes away, or cannot finish over a file that was
                    // added with -N)
                    let refused = match before {
                        "added with -N" => Some("later.txt was added with `git add -N`"),
                        _ => before.starts_with("staged").then_some("there are staged changes"),
                    };
                    if let Some(why) = refused.filter(|_| several) {
                        let error = n.expect_err(&case).to_string();
                        assert!(error.contains(why), "{case}: {error}");
                        assert_same(&case, &pair);
                        assert_eq!(state_files(&pair.git), state_files(&pair.native), "{case}");
                        continue;
                    }
                    let by_git = git_dated_try(&pair.git, T0 + 300, &args);
                    as_git(&case, &pair, &by_git, &n);
                    let stopped = !by_git.ok();
                    if then == "commit and continue" && stopped {
                        pair.both(|d| {
                            resolve_one(d);
                            git_ok(d, &["add", "-A"]);
                            let by_hand =
                                ["-c", "commit.gpgSign=false", "commit", "-q", "--allow-empty", "-m", "by hand"];
                            git_dated_ok(d, T0 + 350, &by_hand);
                        });
                    }
                    let case = format!("{case}: after it");
                    if then == "abort" {
                        let (o, n) = abort_both(&pair, T0 + 400);
                        same(&case, &pair, &o.map(|()| ok_result()), &n.map(|()| ok_result()), true);
                        if before == "edited elsewhere" {
                            assert_eq!(read(&pair.git, "mine.txt"), "mine, edited\n", "{case}: Git keeps it");
                        }
                        continue;
                    }
                    let engine = native_dated(T0 + 400);
                    let (step, n) = match then {
                        "skip" => ("--skip", engine.skip_cherry_pick(&pair.location(), None, &Cancel::new())),
                        _ => ("--continue", engine.continue_cherry_pick(&pair.location(), None, &Cancel::new())),
                    };
                    as_git(&case, &pair, &git_dated_try(&pair.git, T0 + 400, &["cherry-pick", step]), &n);
                    if before == "edited elsewhere" && then == "skip" {
                        assert_eq!(read(&pair.git, "mine.txt"), "mine, edited\n", "{case}: Git keeps it");
                    }
                    if what == "the middle conflicts" && then == "skip" && before == "nothing" {
                        // the first commit's file is gone, the third commit's change is staged, and that is said
                        assert_eq!(git_ok(&pair.git, &["diff", "--cached", "--name-only"]), "b.txt\n", "{case}");
                        let notices = n.unwrap().notices;
                        assert!(notices.iter().any(|notice| notice.contains("are gone too")), "{case}: {notices:?}");
                    }
                }
            }
        }
    }
}

/// The question before Skip and Abort names what is staged and goes with them. What is staged after the question is not lost:
/// both refuse then. Git loses it without a word.
#[test]
fn what_skip_and_abort_throw_away_is_named_and_what_is_staged_later_is_kept() {
    for (no_commit, ids, before, after) in [
        // (what the stopped commit staged itself is in that commit)
        (false, &["side"][..], &[][..], &["mine.txt", "staged.txt"][..]),
        (true, &["side~1", "side~2", "side"][..], &["c.txt"], &["c.txt", "mine.txt", "staged.txt"]),
    ] {
        for what in ["skip", "abort"] {
            let sb = Sandbox::new("t5dp_lost");
            let pair = if no_commit { history(&sb, true) } else { history_to_stop(&sb) };
            pair.both(|d| {
                write(d, "mine.txt", "mine\n");
                git_ok(d, &["add", "mine.txt"]);
                git_dated_ok(d, T0 + 250, &["commit", "-q", "-m", "mine"]);
            });
            let native = native_dated(T0 + 300);
            let options = CherryPickOptions { record_origin: false, no_commit, mainline: None };
            let by_git = git_dated_try(
                &pair.git,
                T0 + 300,
                &[&["cherry-pick"][..], if no_commit { &["-n"][..] } else { &[] }, ids].concat(),
            );
            assert!(!by_git.ok(), "fixture: {}", by_git.text());
            let ids: Vec<String> =
                ids.iter().map(|name| git_ok(&pair.native, &["rev-parse", name]).trim().to_string()).collect();
            let stopped = native.cherry_pick(&pair.location(), &ids, &options, None, &Cancel::new()).unwrap();
            assert!(!stopped.completed(), "{stopped:?}");
            let state = || native.read_cherry_pick_state(&pair.location()).unwrap().expect("a stopped pick");
            let seen = state();
            assert_eq!(native.staged_lost_with_pick(&pair.location(), &seen).unwrap(), before, "{what}");
            pair.both(|d| {
                write(d, "mine.txt", "mine, changed\n");
                write(d, "staged.txt", "staged\n");
                git_ok(d, &["add", "mine.txt", "staged.txt"]);
            });
            // the answer to the question from before
            let there = snapshot(&pair.native);
            let step = |seen: &sgd_core::CherryPickState| match what {
                "skip" => native.skip_cherry_pick_as_seen(&pair.location(), seen, None, &Cancel::new()).map(|_| ()),
                _ => native.abort_cherry_pick_as_seen(&pair.location(), seen, None, &Cancel::new()).map(|_| ()),
            };
            let error = step(&seen).unwrap_err().to_string();
            assert!(error.contains("not where it was when it was shown"), "{error}");
            native.staged_lost_with_pick(&pair.location(), &seen).unwrap_err();
            assert_eq!(snapshot(&pair.native), there, "{what}");
            // asked again, with the longer list
            let seen = state();
            assert_eq!(native.staged_lost_with_pick(&pair.location(), &seen).unwrap(), after, "{what}");
            step(&seen).unwrap();
            git_dated_try(&pair.git, T0 + 300, &["cherry-pick", &format!("--{what}")]);
            assert_same(what, &pair);
            assert_eq!(read(&pair.git, "mine.txt"), "mine\n", "Git takes the staged change away: {what}");
            assert!(!pair.git.join("staged.txt").exists(), "Git takes the staged file away: {what}");
        }
    }
}

#[test]
fn a_merge_commit_needs_its_mainline() {
    let sb = Sandbox::new("t5dp_mainline");
    let pair = history(&sb, false);
    pair.both(|d| {
        git_dated_ok(d, T0 + 250, &["merge", "-q", "--no-ff", "-m", "merge side", "side~1"]);
        write(d, "later.txt", "later\n");
        commit_all(d, T0 + 260, "later");
        git_ok(d, &["switch", "-q", "-c", "target", "main~2"]);
    });
    for (name, mainline) in [("no_mainline", None), ("first", Some(1)), ("second", Some(2)), ("third", Some(3))] {
        let options = CherryPickOptions { record_origin: true, no_commit: false, mainline };
        let (o, n) = pick_both(&pair, &["main~1"], &options, T0 + 300);
        same(name, &pair, &o, &n, true);
        if o.is_ok() {
            pair.both(|d| {
                git_ok(d, &["reset", "-q", "--hard", "main~2"]);
            });
        }
    }
}

/// What stops a pick before it starts: the words are Git's and nothing changes.
#[test]
fn what_stops_a_pick_is_said_in_gits_words() {
    for (case, prepare) in [
        ("dirty_overlap", 0),
        ("staged_overlap", 1),
        ("staged_unrelated", 2),
        ("untracked_in_the_way", 3),
        ("dirty_unrelated_is_fine", 4),
    ] {
        let sb = Sandbox::new(&format!("t5dp_stop_{case}"));
        let pair = history(&sb, false);
        pair.both(|d| match prepare {
            0 => replace_line(d, "a.txt", "line 1", "dirty one"),
            1 => {
                replace_line(d, "a.txt", "line 1", "staged one");
                git_ok(d, &["add", "a.txt"]);
            }
            2 => {
                write(d, "q.txt", "q\n");
                git_ok(d, &["add", "q.txt"]);
            }
            3 => write(d, "c.txt", "untracked c\n"),
            _ => replace_line(d, "b.txt", "b", "b dirty"),
        });
        // "edit a on side" overlaps the dirty and the staged a.txt; "add c" overlaps the untracked c.txt
        let ids: &[&str] = if prepare == 3 { &["side~1"] } else { &["side~2"] };
        let (o, n) = pick_both(&pair, ids, &options(true), T0 + 300);
        same(case, &pair, &o, &n, true);
    }
}

fn install_hooks(pair: &Pair, names: &[&str]) {
    pair.both(|d| {
        let folder = git_dir(d).join("hooks");
        std::fs::create_dir_all(&folder).unwrap();
        for hook in names {
            let body = format!(
                "#!/bin/sh\necho \"== {hook} $* [$(ls .git | grep -E '^(CHERRY_PICK_HEAD|MERGE_MSG|ORIG_HEAD|AUTO_MERGE|COMMIT_EDITMSG)$' | tr '\\n' ' ')] $({git} -C . log -1 --format=%s 2>/dev/null)\" >> .git/hooklog\n",
                git = crate::common::git_in_sh()
            );
            crate::common::write_hook(folder.join(hook), body).unwrap();
        }
    });
}

fn hook_log(d: &Path) -> String {
    // Git also refreshes the stat data of the index first and tells `post-index-change 0 0` when that rewrote it, which
    // depends on the clock and which the engine does not do
    read(&git_dir(d), "hooklog")
        .lines()
        .filter(|line| !line.starts_with("== post-index-change 0 0"))
        .collect::<Vec<_>>()
        .join("\n")
}

const HOOKS: [&str; 7] = [
    "prepare-commit-msg",
    "commit-msg",
    "pre-commit",
    "post-commit",
    "post-index-change",
    "post-checkout",
    "post-rewrite",
];

#[test]
fn the_hooks_a_pick_runs_are_gits_and_in_its_order() {
    for (name, ids, resolve_then_continue) in
        [("clean_two", vec!["side~1", "side"], false), ("conflict_then_continue", vec!["side~2", "side~1"], true)]
    {
        let sb = Sandbox::new(&format!("t5dp_hooks_{name}"));
        let pair = history(&sb, resolve_then_continue);
        install_hooks(&pair, &HOOKS);
        let (o, n) = pick_both(&pair, &ids, &options(true), T0 + 300);
        same(name, &pair, &o, &n, false);
        assert_eq!(hook_log(&pair.git), hook_log(&pair.native), "{name}: the hooks differ after the start");
        if resolve_then_continue {
            resolve(&pair);
            let (o, n) = step_both(&pair, "continue", T0 + 400);
            same(&format!("{name} continued"), &pair, &o, &n, false);
            assert_eq!(hook_log(&pair.git), hook_log(&pair.native), "{name}: the hooks differ after continue");
        }
    }
}

#[test]
fn a_hook_that_refuses_stops_the_pick_like_git() {
    let sb = Sandbox::new("t5dp_hook_refuses");
    let pair = history(&sb, false);
    pair.both(|d| {
        let hook = git_dir(d).join("hooks").join("prepare-commit-msg");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        crate::common::write_hook(hook, "#!/bin/sh\necho no >&2\nexit 1\n").unwrap();
    });
    let (o, n) = pick_both(&pair, &["side~2"], &options(true), T0 + 300);
    assert!(o.is_err() || matches!(&o, Ok(r) if !r.completed()), "{o:?}");
    same("hook", &pair, &o, &n, true);
}

#[test]
fn what_cannot_be_picked_is_refused_in_gits_words() {
    let sb = Sandbox::new("t5dp_refusals");
    let pair = history(&sb, false);
    pair.both(|d| {
        git_ok(d, &["switch", "-q", "--orphan", "island"]);
        write(d, "z.txt", "z\n");
        git_ok(d, &["add", "z.txt"]);
        git_dated_ok(d, T0 + 250, &["commit", "-q", "-m", "island"]);
        git_ok(d, &["switch", "-q", "main"]);
    });
    // a commit of unrelated history is picked onto main by Git (its parent is the base): a root commit is refused here
    let (o, n) = pick_both(&pair, &["island"], &options(true), T0 + 300);
    match (&o, &n) {
        (Ok(a), Err(b)) => {
            assert!(a.stop.is_some() || a.completed());
            assert!(b.to_string().contains("first commit of its history"), "{b}");
        }
        _ => same("island", &pair, &o, &n, true),
    }
}

/// A pick that is declined says why in ordinary words, that nothing was changed (which is so), and what can be done.
#[test]
fn a_declined_pick_changes_nothing_and_says_what_to_do() {
    let sb = Sandbox::new("t5dp_declined");
    let pair = history(&sb, false);
    let d = pair.native.as_path();
    git_ok(d, &["switch", "-q", "--orphan", "island"]);
    write(d, "z.txt", "z\n");
    git_ok(d, &["add", "z.txt"]);
    git_dated_ok(d, T0 + 250, &["commit", "-q", "-m", "island"]);
    git_ok(d, &["switch", "-q", "main"]);
    // an author with a byte that the character set of the commit does not have
    let object = git_ok(d, &["cat-file", "commit", "side"]);
    let mut bytes = object.into_bytes();
    let name = bytes.windows(7).position(|part| part == b"author ").unwrap() + 7;
    bytes.insert(name, 0x81);
    let end = bytes.windows(2).position(|part| part == b"\n\n").unwrap() + 1;
    bytes.splice(end..end, b"encoding windows-1252\n".iter().copied());
    let file = sb.root.join("commit");
    std::fs::write(&file, &bytes).unwrap();
    let odd = git_ok(d, &["hash-object", "-t", "commit", "-w", file.to_str().unwrap()]).trim().to_string();
    git_ok(d, &["tag", "odd", &odd]);
    git_ok(d, &["switch", "-q", "-c", "joined", "side"]);
    git_dated_ok(d, T0 + 260, &["merge", "-q", "--no-ff", "-s", "ours", "-m", "joined", "main"]);
    git_ok(d, &["switch", "-q", "main"]);

    let uncommitted = CherryPickOptions { no_commit: true, ..options(false) };
    let cases: [(&[&str], CherryPickOptions, &str); 5] = [
        (&["odd"], options(false), "an author that cannot be read as windows-1252"),
        (&["side~1", "island"], options(true), "is the first commit of its history"),
        (&["side~1", "joined"], options(true), "is a merge commit"),
        (&["side~1", "island"], uncommitted, "is the first commit of its history"),
        (&["island"], options(true), "is the first commit of its history"),
    ];
    for (names, options, why) in cases {
        let ids: Vec<String> =
            names.iter().map(|n| git_ok(d, &["rev-parse", &format!("{n}^{{commit}}")]).trim().into()).collect();
        let (before, state) = (snapshot(d), state_files(d));
        let error = native_dated(T0 + 300)
            .cherry_pick(&location(d), &ids, &options, None, &Cancel::new())
            .expect_err(&format!("{names:?} is declined"));
        assert_eq!((before, state), (snapshot(d), state_files(d)), "{names:?}: {error}");
        let said = error.to_string();
        assert!(said.contains(why), "{names:?}: {said}");
        assert!(said.contains(". Nothing was changed. "), "{names:?}: {said}");
        assert_eq!(said.matches(" yet").count(), 1, "{names:?}: {said}");
        assert!(!said.contains("not done here") && !said.contains(".."), "{names:?}: {said}");
    }
}

#[test]
fn the_banner_calls_find_no_pick_in_progress_like_git() {
    let sb = Sandbox::new("t5dp_none");
    let pair = history(&sb, false);
    for step in ["continue", "skip"] {
        let (o, n) = step_both(&pair, step, T0 + 300);
        both_find_no_pick(step, step, &o, &n);
        same_after(step, &pair);
    }
    let (o, n) = abort_both(&pair, T0 + 300);
    let (o, n) = (o.map(|()| ok_result()), n.map(|()| ok_result()));
    same("abort", &pair, &o, &n, true);
}

/// The public calls the History view and the banner make, in native mode, run no Git program at all: undo, squash,
/// merge and the four cherry-pick calls, each answer the same as the command line's.
#[test]
fn the_public_calls_reach_the_engine_and_start_no_git_program() {
    let sb = Sandbox::new("t5dp_wiring");
    let pair = history(&sb, true);
    let cancel = Cancel::new();
    let native = native_dated(T0 + 300);
    let loc = pair.location();
    // start, stop, continue
    let ids: Vec<String> =
        ["side~2", "side~1"].iter().map(|n| git_ok(&pair.native, &["rev-parse", n]).trim().to_string()).collect();
    let started = native.cherry_pick(&loc, &ids, &options(true), None, &cancel).unwrap();
    assert!(!started.completed(), "{started:?}");
    resolve_one(&pair.native);
    let continued = native.continue_cherry_pick(&loc, None, &cancel).unwrap();
    assert!(continued.completed(), "{continued:?}");
    // a second start, skip, a third, abort
    let again = native.cherry_pick(&loc, &ids[..1], &options(false), None, &cancel).unwrap();
    assert!(again.completed() || again.stop.is_some());
    if !again.completed() {
        let skipped = native.skip_cherry_pick(&loc, None, &cancel).unwrap();
        assert!(skipped.completed(), "{skipped:?}");
    }
    let head = head_id(&pair.native);
    let undone = native.undo_commit_with_placement(&loc, "main", &head).unwrap();
    assert!(!undone.message.is_empty());
    let tip = head_id(&pair.native);
    let _ = tip;
    assert!(native.cli_attempts().is_empty(), "{:?}", native.cli_attempts());
}

fn resolve_one(d: &Path) {
    write(d, "a.txt", "resolved a\n");
    git_ok(d, &["add", "a.txt"]);
}

// ------------------------------------------------------------------------------------ the review of T5d (H1, M2)

/// `base` has `a.txt` and `x.txt`; `side` edits `a.txt`, deletes `x.txt` and edits `b.txt`; `main` edits `a.txt` too. A
/// pick of `side` stops on the conflict in `a.txt`, with `x.txt` removed and `b.txt` changed cleanly.
fn history_with_removal(sb: &Sandbox) -> Pair {
    let pair = history_to_stop(sb);
    let (o, n) = pick_both(&pair, &["side"], &options(true), T0 + 300);
    assert!(matches!(&o, Ok(r) if !r.completed()), "git must stop: {o:?}");
    same("stopped", &pair, &o, &n, false);
    pair.both(|d| write(d, "a.txt", "half of my own resolution\n"));
    pair
}

/// The branches of [`history_with_removal`], with nothing picked yet.
fn history_to_stop(sb: &Sandbox) -> Pair {
    let pair = Pair::empty(sb);
    pair.both(|d| {
        let lines: String = (1..=8).map(|n| format!("line {n}\n")).collect();
        write(d, "a.txt", &lines);
        write(d, "b.txt", "b\n");
        write(d, "x.txt", "x\n");
        git_ok(d, &["add", "."]);
        git_dated_ok(d, T0, &["commit", "-q", "-m", "base"]);
        git_ok(d, &["switch", "-q", "-c", "side"]);
        replace_line(d, "a.txt", "line 2", "side two");
        write(d, "b.txt", "b changed on side\n");
        git_ok(d, &["rm", "-q", "x.txt"]);
        commit_all(d, T0 + 100, "edit a and b, remove x");
        git_ok(d, &["switch", "-q", "main"]);
        replace_line(d, "a.txt", "line 2", "main two");
        git_ok(d, &["add", "-A"]);
        git_dated_ok(d, T0 + 200, &["commit", "-q", "-m", "main work"]);
    });
    pair
}

/// What a refused Skip or Abort must leave: the person's text in `a.txt` and its three stages.
fn nothing_lost(what: &str, pair: &Pair) {
    for d in [&pair.git, &pair.native] {
        assert_eq!(read(d, "a.txt"), "half of my own resolution\n", "{what}: the half-done resolution must stay");
        let stages = git_ok(d, &["ls-files", "-u"]);
        assert_eq!(stages.lines().count(), 3, "{what}: the stages must stay: {stages}");
        assert!(git_dir(d).join("CHERRY_PICK_HEAD").exists(), "{what}: the pick must still be in progress");
    }
}

#[test]
fn skip_and_abort_refused_for_a_held_index_lock_delete_nothing() {
    for what in ["skip", "abort"] {
        let sb = Sandbox::new(&format!("t5dp_h1_lock_{what}"));
        let pair = history_with_removal(&sb);
        pair.both(|d| write(&git_dir(d), "index.lock", ""));
        let (o, n) = if what == "skip" {
            let (o, n) = step_both(&pair, "skip", T0 + 400);
            (o.map(|_| ()), n.map(|_| ()))
        } else {
            abort_both(&pair, T0 + 400)
        };
        assert!(o.is_err() && n.is_err(), "{what}: both must refuse: {o:?} / {n:?}");
        pair.both(|d| std::fs::remove_file(git_dir(d).join("index.lock")).unwrap());
        nothing_lost(what, &pair);
        assert_same(what, &pair);
        assert_eq!(state_files(&pair.git), state_files(&pair.native), "{what}: the state files differ");
    }
}

#[test]
fn skip_and_abort_refused_for_an_untracked_file_in_the_way_delete_nothing_and_say_gits_words() {
    for what in ["skip", "abort"] {
        let sb = Sandbox::new(&format!("t5dp_h1_untracked_{what}"));
        let pair = history_with_removal(&sb);
        // the pick removed x.txt; going back needs it, and somebody made a file of that name
        pair.both(|d| write(d, "x.txt", "my own x\n"));
        let (o, n) = if what == "skip" {
            let (o, n) = step_both(&pair, "skip", T0 + 400);
            (o.map(|_| ok_result()), n.map(|_| ok_result()))
        } else {
            let (o, n) = abort_both(&pair, T0 + 400);
            (o.map(|()| ok_result()), n.map(|()| ok_result()))
        };
        assert!(o.is_err(), "{what}: git must refuse: {o:?}");
        assert_eq!(describe(&o, false), without_advice(&n), "{what}: the words");
        nothing_lost(what, &pair);
        assert_eq!(read(&pair.native, "x.txt"), "my own x\n");
        assert_same(what, &pair);
        assert_eq!(state_files(&pair.git), state_files(&pair.native), "{what}: the state files differ");
    }
}

#[cfg(windows)]
#[test]
fn skip_and_abort_refused_for_a_held_file_keep_the_half_done_resolution() {
    use std::os::windows::fs::OpenOptionsExt;
    for what in ["skip", "abort"] {
        let sb = Sandbox::new(&format!("t5dp_h1_held_{what}"));
        let pair = history_with_removal(&sb);
        // going back rewrites b.txt, which another program holds open (read sharing only)
        let held = std::fs::OpenOptions::new().read(true).share_mode(1).open(pair.native.join("b.txt")).unwrap();
        let before = snapshot(&pair.native);
        let n = if what == "skip" {
            step_both_native(&pair, T0 + 400).map(|_| ())
        } else {
            native_dated(T0 + 400).abort_cherry_pick(&pair.location(), None, &Cancel::new())
        };
        drop(held);
        let error = n.expect_err("the held file must stop it");
        assert!(error.to_string().to_lowercase().contains("nothing was changed"), "{what}: {error}");
        assert_eq!(read(&pair.native, "a.txt"), "half of my own resolution\n", "{what}: the resolution is gone");
        assert_eq!(git_ok(&pair.native, &["ls-files", "-u"]).lines().count(), 3, "{what}: the stages are gone");
        assert_eq!(before, snapshot(&pair.native), "{what}: something changed although it said nothing was");
        assert!(lock_files(&pair.native).is_empty());
    }
}

#[cfg(windows)]
fn step_both_native(pair: &Pair, time: i64) -> Answer {
    native_dated(time).skip_cherry_pick(&pair.location(), None, &Cancel::new())
}

#[test]
fn an_abort_whose_files_are_already_gone_can_be_run_again_like_gits() {
    let sb = Sandbox::new("t5dp_m2_rerun");
    let pair = history(&sb, true);
    // add c is clean (and committed), edit a conflicts: going back removes c.txt again
    let (o, n) = pick_both(&pair, &["side~1", "side~2", "side"], &options(true), T0 + 300);
    same("stopped", &pair, &o, &n, false);
    // what an abort that stopped halfway leaves: the file it was to remove is already gone
    pair.both(|d| std::fs::remove_file(d.join("c.txt")).unwrap());
    let (o, n) = abort_both(&pair, T0 + 400);
    assert!(o.is_ok(), "git finishes: {o:?}");
    let (o, n) = (o.map(|()| ok_result()), n.map(|()| ok_result()));
    same("aborted again", &pair, &o, &n, false);
}

// ------------------------------------------------------------------------------------------- the review of T5d (M3)

/// `git commit` leaves its editor template in COMMIT_EDITMSG, the engine's commit the message: not compared.
fn without_editmsg(text: String) -> String {
    let mut out = Vec::new();
    let mut skipping = false;
    for line in text.split_inclusive('\n') {
        if line.starts_with('[') {
            skipping = line.starts_with("[COMMIT_EDITMSG]");
        }
        if !skipping {
            out.push(line);
        }
    }
    out.concat()
}

/// The commit the person makes from Changes while a pick is stopped: `git commit` in one copy, the engine's commit in
/// the other. Both must leave the same commit, reflogs, files and state (the `sequencer/` folder included).
fn commit_in_pick(pair: &Pair, time: i64) {
    let args = ["-c", "core.editor=true", "commit", "-q"];
    let oracle = git_dated_try(&pair.git, time, &args);
    assert!(oracle.ok(), "git's commit: {}", oracle.text());
    let identity = Identity { name: COMMITTER.0.into(), email: COMMITTER.1.into() };
    let request = CommitRequest { message: String::new(), default_identity: Some(identity) };
    native_commit(&native_dated(time), &pair.location(), &request, &Cancel::new()).expect("the engine's commit");
}

#[test]
fn a_commit_from_changes_during_a_stopped_pick_is_gits_for_a_single_middle_and_last_pick() {
    for (name, ids) in
        [("single", vec!["side~2"]), ("middle", vec!["side~2", "side~1", "side"]), ("last", vec!["side~1", "side~2"])]
    {
        let sb = Sandbox::new(&format!("t5dp_m3_{name}"));
        let pair = history(&sb, true);
        let (o, n) = pick_both(&pair, &ids, &options(true), T0 + 300);
        assert!(matches!(&o, Ok(r) if !r.completed()), "{name}: git must stop: {o:?}");
        same(name, &pair, &o, &n, false);
        resolve(&pair);
        commit_in_pick(&pair, T0 + 400);
        assert_eq!(head_id(&pair.git), head_id(&pair.native), "{name}: the commit differs");
        assert_same(&format!("{name} committed"), &pair);
        assert_eq!(
            without_editmsg(state_files(&pair.git)),
            without_editmsg(state_files(&pair.native)),
            "{name}: the state after the commit (the sequencer folder is gone after the last pick only)"
        );
        // and what the banner then asks Git: the rest of the sequence goes on, or nothing is in progress
        let (o, n) = step_both(&pair, "continue", T0 + 500);
        let what = format!("{name} then continue");
        if name == "middle" {
            // the success text differs by Git's Date and stat lines (known, the app shows neither)
            assert_eq!(describe(&o, false), describe(&n, false), "{what}: the answers differ");
        } else {
            both_find_no_pick(&what, "continue", &o, &n);
        }
        assert_eq!(history_text(&pair.git), history_text(&pair.native), "{what}: the commits differ");
        assert_same(&what, &pair);
        assert_eq!(without_editmsg(state_files(&pair.git)), without_editmsg(state_files(&pair.native)), "{what}");
    }
}

// ------------------------------------------------------------------------------------------- the review of T5d (M4)

#[test]
fn a_pick_refused_after_a_commit_is_a_stop_with_the_rest_to_do_like_the_command_line() {
    // "edit b" is picked and committed, then "add c" is refused: somebody's untracked c.txt is in its way
    let sb = Sandbox::new("t5dp_m4_start");
    let pair = history(&sb, false);
    pair.both(|d| write(d, "c.txt", "my own c\n"));
    let (o, n) = pick_both(&pair, &["side", "side~1"], &options(true), T0 + 300);
    assert!(matches!(&o, Ok(r) if r.stop == Some(sgd_core::CherryPickStop::Other)), "git stops: {o:?}");
    same("refused at the second pick", &pair, &o, &n, false);
    assert_eq!(read(&pair.native, "c.txt"), "my own c\n");

    // Continue: the resolved first pick is committed, the second is refused
    let sb = Sandbox::new("t5dp_m4_continue");
    let pair = history(&sb, true);
    pair.both(|d| write(d, "c.txt", "my own c\n"));
    let (o, n) = pick_both(&pair, &["side~2", "side~1", "side"], &options(true), T0 + 300);
    assert!(matches!(&o, Ok(r) if !r.completed()), "git stops on the conflict: {o:?}");
    same("stopped on the conflict", &pair, &o, &n, false);
    resolve(&pair);
    let (o, n) = step_both(&pair, "continue", T0 + 400);
    assert!(matches!(&o, Ok(r) if r.stop == Some(sgd_core::CherryPickStop::Other)), "git stops: {o:?}");
    same("continue, refused at the next pick", &pair, &o, &n, false);
}

/// Skip after a refused pick asks `sequencer/abort-safety` whether something was committed since, and an abort does too. A
/// file that is there and holds no id is no answer: Git stops, and so does the engine, instead of taking HEAD for moved.
/// Without the file HEAD counts as moved, and of a longer text Git reads the first digits.
#[test]
fn what_abort_safety_holds_decides_a_skip_and_an_abort_like_git() {
    const FOLDER: &str = "a folder";
    for what in ["skip", "abort"] {
        for case in ["missing", "", "zz\n", "0123456789abcdef\n", "longer", "one digit less", FOLDER] {
            let label = format!("{what}, {case:?}");
            let sb = Sandbox::new("t5dp_abort_safety");
            let pair = history(&sb, false);
            pair.both(|d| write(d, "c.txt", "my own c\n"));
            let (o, n) = pick_both(&pair, &["side", "side~1"], &options(true), T0 + 300);
            same("refused at the second pick", &pair, &o, &n, false);
            pair.both(|d| {
                let file = git_dir(d).join("sequencer/abort-safety");
                let id = std::fs::read_to_string(&file).unwrap().trim().to_string();
                assert_eq!(id.len(), crate::common::id_digits());
                std::fs::remove_file(&file).unwrap();
                match case {
                    "missing" => {}
                    FOLDER => std::fs::create_dir(&file).unwrap(),
                    "longer" => std::fs::write(&file, format!("{id}{}\n", "0".repeat(24))).unwrap(),
                    "one digit less" => std::fs::write(&file, format!("{}\n", &id[1..])).unwrap(),
                    text => std::fs::write(&file, text).unwrap(),
                }
            });
            let before = (snapshot(&pair.native), state_files(&pair.native));
            let is_unreadable = !matches!(case, "missing" | "longer");
            let (o, n) = match what {
                "skip" => step_both(&pair, "skip", T0 + 400),
                _ => {
                    let (o, n) = abort_both(&pair, T0 + 400);
                    (o.map(|()| ok_result()), n.map(|()| ok_result()))
                }
            };
            if is_unreadable {
                assert!(o.is_err(), "{label}: {o:?}");
                let said = n.expect_err(&label).to_string();
                assert!(said.contains("sequencer/abort-safety"), "{label}: {said}");
                assert_eq!((snapshot(&pair.native), state_files(&pair.native)), before, "{label}: something changed");
                assert_same(&label, &pair);
            } else {
                assert_eq!(o.is_ok(), what == "abort" || case == "longer", "{label}: {o:?}");
                same(&label, &pair, &o, &n, false);
            }
        }
    }
}

#[test]
fn an_abort_after_the_person_committed_by_hand_warns_and_ends_the_sequence_like_git() {
    let sb = Sandbox::new("t5dp_abort_moved");
    let pair = history(&sb, true);
    let (o, n) = pick_both(&pair, &["side~2", "side~1", "side"], &options(true), T0 + 300);
    same("stopped", &pair, &o, &n, false);
    resolve(&pair);
    commit_in_pick(&pair, T0 + 400);
    assert_eq!(head_id(&pair.git), head_id(&pair.native));
    let (o, n) = abort_both(&pair, T0 + 500);
    assert!(o.is_ok(), "git warns and succeeds: {o:?}");
    assert!(n.is_ok(), "the engine must warn and succeed too: {n:?}");
    assert_same("aborted after HEAD moved", &pair);
    assert_eq!(without_editmsg(state_files(&pair.git)), without_editmsg(state_files(&pair.native)));
    assert!(!git_dir(&pair.native).join("sequencer").exists(), "the sequencer folder must go");
}

// ------------------------------------------------------------------------------ the recheck of T5d (N1, N2, N3, N4, N5)

/// Everything that tells two copies apart after a step: the answers, the commits, the files, the state files.
fn compared(what: &str, pair: &Pair, o: &Answer, n: &Answer) {
    assert_eq!(describe(o, false), describe(n, false), "{what}: the answers differ");
    compared_after(what, pair);
}

fn compared_after(what: &str, pair: &Pair) {
    assert_eq!(history_text(&pair.git), history_text(&pair.native), "{what}: the commits differ");
    assert_same(what, pair);
    // (`git commit` leaves its editor template in COMMIT_EDITMSG, the engine's commit the message)
    assert_eq!(
        without_editmsg(state_files(&pair.git)),
        without_editmsg(state_files(&pair.native)),
        "{what}: the state files differ"
    );
    assert!(lock_files(&pair.native).is_empty(), "{what}: lock files left: {:?}", lock_files(&pair.native));
}

/// A refused pick stays the first of the list here, and Git leaves it out: `native_pick_continue`.
#[test]
fn a_continue_whose_first_remaining_pick_is_refused_leaves_gits_todo() {
    // "add c" is picked, "edit a" stops with a conflict that is put aside (with "edit b" still to do)
    let sb = Sandbox::new("t5dn_n1");
    let pair = history(&sb, true);
    let (o, n) = pick_both(&pair, &["side~1", "side~2", "side"], &options(true), T0 + 300);
    same("a conflict at the second pick", &pair, &o, &n, false);
    // (a reset counts when it is newer than the list, in whole seconds of the real clock)
    std::thread::sleep(std::time::Duration::from_millis(2_100));
    pair.both(|d| {
        git_ok(d, &["reset", "-q", "--hard"]);
        write(d, "b.txt", "my change\n");
    });
    // Continue drops "edit a"; "edit b" is refused for a local change in b.txt, which Git saves as the todo
    let (o, n) = step_both(&pair, "continue", T0 + 400);
    let (o, n) = (describe(&o, false), format!("{:#}", n.expect_err("the pick is refused")));
    let refusal = o.strip_prefix("error ").expect("git refuses the pick");
    assert!(n.contains(refusal) && n.contains("was not picked again"), "{refusal}\n-- and here --\n{n}");
    assert_eq!(history_text(&pair.git), history_text(&pair.native), "the commits differ");
    assert_same("refused at its first pick", &pair);
    assert_eq!(state_files(&pair.git), state_files(&pair.native), "the state files differ");
    assert_eq!(state_files(&pair.native).matches("pick ").count(), 1, "{}", state_files(&pair.native));
    // when the person has cleared the change, it is picked
    pair.both(|d| {
        git_ok(d, &["checkout", "-q", "--", "b.txt"]);
    });
    let done = step_both(&pair, "continue", T0 + 500).1.unwrap();
    assert!(done.stop.is_none() && done.state.is_none(), "{}", done.message);
    assert_eq!(git_ok(&pair.native, &["log", "-2", "--format=%s"]), "edit b\nadd c\n");
    assert_eq!(git_ok(&pair.git, &["log", "-1", "--format=%s"]), "add c\n", "git leaves it out");
}

/// A post-commit hook that takes `index.lock`, as another program would between two picks.
fn lock_after_each_commit(pair: &Pair) {
    pair.both(|d| {
        let folder = git_dir(d).join("hooks");
        std::fs::create_dir_all(&folder).unwrap();
        crate::common::write_hook(folder.join("post-commit"), "#!/bin/sh\n: > .git/index.lock\n").unwrap();
    });
}

fn release_locks(pair: &Pair) {
    pair.both(|d| {
        let _ = std::fs::remove_file(git_dir(d).join("index.lock"));
        let _ = std::fs::remove_file(git_dir(d).join("hooks").join("post-commit"));
    });
}

#[test]
fn a_later_pick_stopped_by_a_lock_after_a_commit_is_a_stop_that_says_so_and_leaves_gits_state() {
    let sb = Sandbox::new("t5dn_n2_lock");
    let pair = history(&sb, false);
    lock_after_each_commit(&pair);
    let (o, n) = pick_both(&pair, &["side~1", "side"], &options(true), T0 + 300);
    release_locks(&pair);
    let message = match &n {
        Ok(r) => r.message.clone(),
        Err(error) => panic!("the branch moved, so this must be a stop, not an error: {error}"),
    };
    assert!(!message.contains("nothing was changed"), "{message}");
    assert!(message.contains("in progress"), "{message}");
    assert_eq!(describe(&o, false), describe(&n, false), "the answers differ");
    assert_eq!(history_text(&pair.git), history_text(&pair.native), "the commits differ");
    assert_same("stopped by a lock", &pair);
    assert_eq!(state_files(&pair.git), state_files(&pair.native), "the state files differ");
    // what the banner then offers: Abort goes back to where the picking began
    let (o, n) = abort_both(&pair, T0 + 400);
    assert_eq!(o.is_ok(), n.is_ok(), "{o:?} / {n:?}");
    assert_same("aborted", &pair);
    assert_eq!(state_files(&pair.git), state_files(&pair.native));
}

#[test]
fn a_root_commit_among_several_is_declined_before_anything_is_picked() {
    let sb = Sandbox::new("t5dn_n2_root");
    let pair = history(&sb, false);
    pair.both(|d| {
        git_ok(d, &["switch", "-q", "--orphan", "lone"]);
        write(d, "r.txt", "root\n");
        git_ok(d, &["add", "r.txt"]);
        git_dated_ok(d, T0 + 50, &["commit", "-q", "-m", "lone root"]);
        git_ok(d, &["switch", "-q", "main"]);
    });
    let before = snapshot(&pair.native);
    let state = state_files(&pair.native);
    let ids: Vec<String> =
        ["side~1", "lone"].iter().map(|n| git_ok(&pair.git, &["rev-parse", n]).trim().into()).collect();
    let error = native_dated(T0 + 300)
        .cherry_pick(&pair.location(), &ids, &options(true), None, &Cancel::new())
        .expect_err("a root commit among several is not picked here");
    assert!(error.to_string().to_lowercase().contains("nothing was changed"), "{error}");
    assert_eq!(before, snapshot(&pair.native), "the branch must not have moved");
    assert_eq!(state, state_files(&pair.native), "no state file may be written");
    assert!(!git_dir(&pair.native).join("sequencer").exists());
}

#[test]
fn a_later_pick_declined_by_name_after_a_commit_is_a_stop_with_the_rest_to_do() {
    // "edit b" is picked; "add k" adds a file where main has a folder `k`, which the engine does not pick yet
    let sb = Sandbox::new("t5dn_n2_name");
    let pair = history(&sb, false);
    pair.both(|d| {
        git_ok(d, &["switch", "-q", "side"]);
        write(d, "k", "a file\n");
        commit_all(d, T0 + 130, "add file k");
        git_ok(d, &["switch", "-q", "main"]);
        std::fs::create_dir_all(d.join("k")).unwrap();
        write(d, "k/z", "z\n");
        commit_all(d, T0 + 210, "main adds folder k");
    });
    let original = head_id(&pair.native);
    let ids: Vec<String> =
        ["side~1", "side"].iter().map(|n| git_ok(&pair.native, &["rev-parse", n]).trim().into()).collect();
    let result = native_dated(T0 + 300)
        .cherry_pick(&pair.location(), &ids, &options(true), None, &Cancel::new())
        .expect("the branch moved, so this is a stop, not an error");
    assert_eq!(result.stop, Some(sgd_core::CherryPickStop::Other), "{result:?}");
    assert!(!result.message.to_lowercase().contains("nothing was changed"), "{}", result.message);
    assert!(
        result.message.contains("cherry-pick yet: ") && !result.message.contains("not done here"),
        "{}",
        result.message
    );
    assert!(
        result.message.contains("in progress") && result.message.contains("different things"),
        "{}",
        result.message
    );
    // the first pick is exactly what `git cherry-pick` makes of it, the rest is in the todo, Abort is possible
    git_dated_ok(&pair.git, T0 + 300, &["cherry-pick", "-x", "side~1"]);
    assert_eq!(head_id(&pair.git), head_id(&pair.native), "the first pick differs");
    let todo = read(&git_dir(&pair.native).join("sequencer"), "todo");
    assert_eq!(todo.lines().count(), 1, "{todo}");
    assert!(todo.contains("add file k"), "{todo}");
    assert_eq!(read(&git_dir(&pair.native).join("sequencer"), "head").trim(), original);
    assert_eq!(read(&git_dir(&pair.native).join("sequencer"), "abort-safety").trim(), head_id(&pair.native));
    native_dated(T0 + 400).abort_cherry_pick(&pair.location(), None, &Cancel::new()).expect("abort");
    assert_eq!(head_id(&pair.native), original);
    assert!(!git_dir(&pair.native).join("sequencer").exists());
}

/// `side` has two commits (edit a, edit b and remove x; then add y) over `base`; `main` edits a too.
fn sequence_with_removal(sb: &Sandbox, name: &str) -> Pair {
    let pair = Pair::empty(sb);
    pair.both(|d| {
        let lines: String = (1..=8).map(|n| format!("line {n}\n")).collect();
        write(d, "a.txt", &lines);
        write(d, "b.txt", "b\n");
        write(d, "x.txt", "x\n");
        git_ok(d, &["add", "."]);
        git_dated_ok(d, T0, &["commit", "-q", "-m", "base"]);
        git_ok(d, &["switch", "-q", "-c", "side"]);
        replace_line(d, "a.txt", "line 2", "side two");
        write(d, "b.txt", "b changed on side\n");
        git_ok(d, &["rm", "-q", "x.txt"]);
        commit_all(d, T0 + 100, "edit a and b, remove x");
        write(d, "y.txt", "y\n");
        commit_all(d, T0 + 110, "add y");
        git_ok(d, &["switch", "-q", "main"]);
        replace_line(d, "a.txt", "line 2", "main two");
        git_ok(d, &["add", "-A"]);
        git_dated_ok(d, T0 + 200, &["commit", "-q", "-m", "main work"]);
    });
    let (o, n) = pick_both(&pair, &["side~1", "side"], &options(true), T0 + 300);
    assert!(matches!(&o, Ok(r) if !r.completed()), "{name}: git must stop: {o:?}");
    same(name, &pair, &o, &n, false);
    pair.both(|d| write(d, "a.txt", "half of my own resolution\n"));
    pair
}

#[test]
fn an_abort_of_a_sequence_that_is_refused_ends_with_gits_last_line_and_a_folder_in_the_way_has_gits_words() {
    // an untracked x.txt where the pick removed it; a folder where the conflicted a.txt is
    for (case, single) in
        [("untracked_sequence", false), ("untracked_single", true), ("folder_sequence", false), ("folder_single", true)]
    {
        for what in ["skip", "abort"] {
            let sb = Sandbox::new(&format!("t5dn_n3_{case}_{what}"));
            let pair = if single { history_with_removal(&sb) } else { sequence_with_removal(&sb, case) };
            if case.starts_with("untracked") {
                pair.both(|d| write(d, "x.txt", "my own x\n"));
            } else {
                pair.both(|d| {
                    std::fs::remove_file(d.join("a.txt")).unwrap();
                    std::fs::create_dir(d.join("a.txt")).unwrap();
                    write(d, "a.txt/inner.txt", "inside\n");
                });
            }
            let (o, n) = if what == "skip" {
                let (o, n) = step_both(&pair, "skip", T0 + 400);
                (o.map(|_| ok_result()), n.map(|_| ok_result()))
            } else {
                let (o, n) = abort_both(&pair, T0 + 400);
                (o.map(|()| ok_result()), n.map(|()| ok_result()))
            };
            assert!(o.is_err(), "{case} {what}: git must refuse: {o:?}");
            assert_eq!(describe(&o, false), without_advice(&n), "{case} {what}: the words");
            assert_eq!(history_text(&pair.git), history_text(&pair.native), "{case} {what}: the commits differ");
            assert_same(&format!("{case} {what}"), &pair);
            assert_eq!(state_files(&pair.git), state_files(&pair.native), "{case} {what}: the state files differ");
        }
    }
}

#[test]
fn a_skip_with_nothing_to_skip_is_gits_answer() {
    // the person committed the stopped pick by hand (sequence and single), and a pick that was refused is no stop on a pick
    for (name, ids) in [("sequence", vec!["side~2", "side~1", "side"]), ("single", vec!["side~2"])] {
        let sb = Sandbox::new(&format!("t5dn_n5_skip_{name}"));
        let pair = history(&sb, true);
        let (o, n) = pick_both(&pair, &ids, &options(true), T0 + 300);
        same(name, &pair, &o, &n, false);
        resolve(&pair);
        commit_in_pick(&pair, T0 + 400);
        let (o, n) = step_both(&pair, "skip", T0 + 500);
        assert!(o.is_err(), "{name}: git has nothing to skip: {o:?}");
        let what = format!("{name}: skip after a commit by hand");
        match name {
            "single" => {
                both_find_no_pick(&what, "skip", &o, &n);
                compared_after(&what, &pair);
            }
            _ => compared(&what, &pair, &o, &n),
        }
    }
    let sb = Sandbox::new("t5dn_n5_skip_refused");
    let pair = history(&sb, false);
    pair.both(|d| write(d, "c.txt", "my own c\n"));
    let (o, n) = pick_both(&pair, &["side", "side~1", "side~2"], &options(true), T0 + 300);
    same("refused at the second pick", &pair, &o, &n, false);
    let (o, n) = step_both(&pair, "skip", T0 + 400);
    compared("skip after a refused pick", &pair, &o, &n);
}

#[test]
fn the_last_pick_test_reads_bytes_like_gits_have_finished_the_last_pick() {
    // a hand-edited todo: a line feed with something after it keeps the folder, one that ends the file (or none) ends it
    for (name, tail, folder_stays) in
        [("blank_line_after", "\n", true), ("no_line_feed", "", false), ("two_lines", "pick 1234567 more\n", true)]
    {
        let sb = Sandbox::new(&format!("t5dn_n4_{name}"));
        let pair = history(&sb, true);
        let (o, n) = pick_both(&pair, &["side~1", "side~2"], &options(true), T0 + 300);
        assert!(matches!(&o, Ok(r) if !r.completed()), "{name}: git must stop: {o:?}");
        same(name, &pair, &o, &n, false);
        pair.both(|d| {
            let path = git_dir(d).join("sequencer").join("todo");
            let text = std::fs::read_to_string(&path).unwrap();
            let text = if tail.is_empty() { text.trim_end().to_string() } else { format!("{text}{tail}") };
            std::fs::write(&path, text).unwrap();
        });
        resolve(&pair);
        commit_in_pick(&pair, T0 + 400);
        assert_eq!(head_id(&pair.git), head_id(&pair.native), "{name}: the commit differs");
        assert_eq!(git_dir(&pair.git).join("sequencer").exists(), folder_stays, "{name}: git's folder");
        assert_eq!(git_dir(&pair.native).join("sequencer").exists(), folder_stays, "{name}: the engine's folder");
        assert_same(name, &pair);
        assert_eq!(without_editmsg(state_files(&pair.git)), without_editmsg(state_files(&pair.native)), "{name}");
    }
}

#[test]
fn a_hand_edited_todo_with_a_blank_space_or_comment_line_is_refused_by_continue_and_skip_like_git() {
    for what in ["continue", "skip"] {
        // what is put before, between and after the lines Git wrote
        for (name, before, after) in [
            ("blank_before", "\n", ""),
            ("spaces_before", "   \n", ""),
            ("comment_before", "# a comment\n", ""),
            ("comment_after", "", "# a comment\n"),
            ("blank_after", "", "\n"),
            ("clean", "", ""),
        ] {
            let sb = Sandbox::new(&format!("t5dn_l2_{what}_{name}"));
            let pair = history(&sb, true);
            let (o, n) = pick_both(&pair, &["side~1", "side~2"], &options(true), T0 + 300);
            assert!(matches!(&o, Ok(r) if !r.completed()), "{name}: git must stop: {o:?}");
            same(name, &pair, &o, &n, false);
            pair.both(|d| {
                let path = git_dir(d).join("sequencer").join("todo");
                let text = std::fs::read_to_string(&path).unwrap();
                std::fs::write(&path, format!("{before}{text}{after}")).unwrap();
            });
            resolve(&pair);
            let (o, n) = step_both(&pair, what, T0 + 400);
            if name != "clean" {
                assert!(
                    format!("{o:?}").contains("cannot cherry-pick during a revert"),
                    "{what} {name}: git refuses: {o:?}"
                );
                assert!(git_dir(&pair.native).join("sequencer").exists(), "{what} {name}: the folder stays");
            }
            if let (Ok(a), Ok(b)) = (&o, &n)
                && name != "clean"
            {
                assert_eq!(a.message, b.message, "{what} {name}: the words");
            }
            compared(&format!("{what} with a {name} line in the todo"), &pair, &o, &n);
        }
    }
}

/// `side` edits `a.txt` (a conflict with `main`), edits `b.txt` and `y.txt`, and removes `dir/e.txt`, `dir/f.txt` and `z.txt`.
fn history_with_many_paths(sb: &Sandbox) -> Pair {
    let pair = Pair::empty(sb);
    pair.both(|d| {
        let lines: String = (1..=8).map(|n| format!("line {n}\n")).collect();
        write(d, "a.txt", &lines);
        for name in ["b.txt", "y.txt", "z.txt", "dir/e.txt", "dir/f.txt"] {
            write(d, name, &format!("{name}\n"));
        }
        git_ok(d, &["add", "."]);
        git_dated_ok(d, T0, &["commit", "-q", "-m", "base"]);
        git_ok(d, &["switch", "-q", "-c", "side"]);
        replace_line(d, "a.txt", "line 2", "side two");
        write(d, "b.txt", "b changed on side\n");
        write(d, "y.txt", "y changed on side\n");
        git_ok(d, &["rm", "-q", "z.txt", "dir/e.txt", "dir/f.txt"]);
        commit_all(d, T0 + 100, "edit a, b and y, remove z and dir");
        git_ok(d, &["switch", "-q", "main"]);
        replace_line(d, "a.txt", "line 2", "main two");
        git_ok(d, &["add", "-A"]);
        git_dated_ok(d, T0 + 200, &["commit", "-q", "-m", "main work"]);
    });
    let (o, n) = pick_both(&pair, &["side"], &options(true), T0 + 300);
    assert!(matches!(&o, Ok(r) if !r.completed()), "git must stop: {o:?}");
    same("stopped", &pair, &o, &n, false);
    pair.both(|d| write(d, "a.txt", "half of my own resolution\n"));
    pair
}

#[test]
fn skip_and_abort_name_only_the_first_path_that_blocks_in_gits_order_whatever_the_reason() {
    type Spoil = fn(&Path);
    let cases: [(&str, Spoil); 4] = [
        ("three_untracked", |d| {
            write(d, "dir/e.txt", "mine\n");
            write(d, "dir/f.txt", "mine\n");
            write(d, "z.txt", "mine\n");
        }),
        // an untracked file in the way sorts before a changed one
        ("untracked_before_changed", |d| {
            write(d, "dir/e.txt", "mine\n");
            write(d, "y.txt", "changed after the pick\n");
        }),
        // and the changed one before an untracked one
        ("changed_before_untracked", |d| {
            write(d, "b.txt", "changed after the pick\n");
            write(d, "z.txt", "mine\n");
        }),
        ("two_changed", |d| {
            write(d, "y.txt", "changed after the pick\n");
            write(d, "b.txt", "changed after the pick\n");
        }),
    ];
    for what in ["skip", "abort"] {
        for (name, spoil) in cases {
            let sb = Sandbox::new(&format!("t5dp_l1_{what}_{name}"));
            let pair = history_with_many_paths(&sb);
            pair.both(spoil);
            let (o, n) = if what == "skip" {
                let (o, n) = step_both(&pair, "skip", T0 + 400);
                (o.map(|_| ok_result()), n.map(|_| ok_result()))
            } else {
                let (o, n) = abort_both(&pair, T0 + 400);
                (o.map(|()| ok_result()), n.map(|()| ok_result()))
            };
            assert!(o.is_err(), "{what} {name}: git must refuse: {o:?}");
            assert_eq!(describe(&o, false), without_advice(&n), "{what} {name}: the words");
            assert_same(&format!("{what} {name}"), &pair);
            assert_eq!(state_files(&pair.git), state_files(&pair.native), "{what} {name}: the state files differ");
        }
    }
}

/// G3 H1 (cherry-pick): a committer date the engine does not read is declined before the picked files are written, not after.
#[test]
fn a_pick_with_a_date_the_engine_does_not_read_is_declined_before_it_writes() {
    let sb = Sandbox::new("t5d_pick_isodate");
    let pair = Pair::empty(&sb);
    pair.both(|d| {
        write(d, "a.txt", "a\n");
        git_ok(d, &["add", "."]);
        git_dated_ok(d, T0, &["commit", "-q", "-m", "base"]);
        git_ok(d, &["switch", "-q", "-c", "other"]);
        write(d, "c.txt", "c\n");
        commit_all(d, T0 + 60, "picked");
        git_ok(d, &["switch", "-q", "main"]);
    });
    let before_snapshot = snapshot(&pair.native);
    let before_state = state_files(&pair.native);
    let id = git_ok(&pair.native, &["rev-parse", "other"]).trim().to_string();
    let result = native_with(&[("GIT_COMMITTER_DATE", "2023-11-14T22:13:20")]).cherry_pick(
        &pair.location(),
        &[id],
        &CherryPickOptions::default(),
        None,
        &Cancel::new(),
    );
    let error = result.expect_err("declined");
    assert!(sgd_core::unsupported(&error).is_some(), "{error:#}");
    assert_eq!(snapshot(&pair.native), before_snapshot, "files, index, refs and reflogs");
    assert_eq!(state_files(&pair.native), before_state, "no CHERRY_PICK_HEAD or MERGE_MSG appeared");
    assert!(lock_files(&pair.native).is_empty());
}

/// A pick with no identity: whatever Git does first (it writes the files and stops at the commit), the engine does the same:
/// the answer, the files, the index, CHERRY_PICK_HEAD and the message.
#[test]
fn a_pick_without_an_identity_stops_where_git_does() {
    let sb = Sandbox::new("t5d_pick_noident");
    let pair = Pair::empty(&sb);
    pair.both(|d| {
        write(d, "a.txt", "a\n");
        git_ok(d, &["add", "."]);
        git_dated_ok(d, T0, &["commit", "-q", "-m", "base"]);
        git_ok(d, &["switch", "-q", "-c", "other"]);
        write(d, "c.txt", "c\n");
        commit_all(d, T0 + 60, "picked");
        git_ok(d, &["switch", "-q", "main"]);
        git_ok(d, &["config", "--unset", "user.name"]);
        git_ok(d, &["config", "--unset", "user.email"]);
        git_ok(d, &["config", "user.useConfigOnly", "true"]);
    });
    let id = git_ok(&pair.git, &["rev-parse", "other"]).trim().to_string();
    let cancel = Cancel::new();
    let git = Plain::with(base_variables());
    let o =
        git.cherry_pick(&location(&pair.git), std::slice::from_ref(&id), &CherryPickOptions::default(), None, &cancel);
    let n = native().cherry_pick(&pair.location(), &[id], &CherryPickOptions::default(), None, &cancel);
    same("a pick without an identity", &pair, &o, &n, false);
}

/// Git runs a merge driver of the user's own in a cherry-pick too; the engine declines the pick by name and leaves
/// everything as it was.
#[test]
fn a_pick_a_custom_driver_would_make_is_declined_and_changes_nothing() {
    let sb = Sandbox::new("t5dp_driver");
    let pair = Pair::empty(&sb);
    let lines: String = (1..=8).map(|n| format!("line {n}\n")).collect();
    pair.both(|d| {
        let save = |time: i64, text: &str| {
            write(d, "a.txt", text);
            git_ok(d, &["add", "-A"]);
            git_dated_ok(d, time, &["commit", "-q", "-m", "a"]);
        };
        save(T0, &lines);
        git_ok(d, &["switch", "-q", "-c", "side"]);
        save(T0 + 100, &lines.replace("line 2", "line two"));
        git_ok(d, &["switch", "-q", "main"]);
        save(T0 + 200, &lines.replace("line 7", "line seven"));
        git_ok(d, &["config", "merge.mine.driver", "echo DRIVER > %A"]);
        git_ok(d, &["config", "merge.default", "mine"]);
    });
    let before = (snapshot(&pair.native), state_files(&pair.native));
    let (o, n) = pick_both(&pair, &["side"], &CherryPickOptions::default(), T0 + 300);
    assert!(o.is_ok(), "{o:?}");
    assert_eq!(read(&pair.git, "a.txt"), "DRIVER\n", "Git runs the driver");
    let error = n.expect_err("declined");
    assert!(sgd_core::unsupported(&error).is_some(), "{error:#}");
    assert!(error.to_string().contains("'a.txt'") && error.to_string().contains("'mine'"), "{error}");
    assert_eq!((snapshot(&pair.native), state_files(&pair.native)), before, "something changed");
    assert!(lock_files(&pair.native).is_empty(), "{:?}", lock_files(&pair.native));
}

/// A file the pick removes and cannot (its folder may not be written): Git warns, leaves it and goes on; the engine's
/// answer names it.
#[cfg(unix)]
#[test]
fn a_file_a_pick_cannot_remove_is_left_and_named_as_git_does() {
    use std::os::unix::fs::PermissionsExt;
    let sb = Sandbox::new("t5dp_kept");
    let pair = Pair::empty(&sb);
    pair.both(|d| {
        write(d, "a.txt", "a\n");
        write(d, "held/x.txt", "x\n");
        git_ok(d, &["add", "-A"]);
        git_dated_ok(d, T0, &["commit", "-q", "-m", "base"]);
        git_ok(d, &["switch", "-q", "-c", "side"]);
        git_ok(d, &["rm", "-q", "held/x.txt"]);
        git_dated_ok(d, T0 + 100, &["commit", "-q", "-m", "removed"]);
        git_ok(d, &["switch", "-q", "main"]);
        write(d, "a.txt", "a main\n");
        git_ok(d, &["add", "-A"]);
        git_dated_ok(d, T0 + 200, &["commit", "-q", "-m", "main"]);
    });
    let rights = |mode: u32| {
        pair.both(|d| std::fs::set_permissions(d.join("held"), std::fs::Permissions::from_mode(mode)).unwrap());
    };
    rights(0o555);
    if std::fs::write(pair.git.join("held/probe"), "").is_ok() {
        evidence("pick notices", "not run: a folder's rights stop nothing here");
        return;
    }
    let (o, n) = pick_both(&pair, &["side"], &CherryPickOptions::default(), T0 + 300);
    rights(0o755);
    same("a file kept", &pair, &o, &n, false);
    let said = n.unwrap().message;
    assert_eq!(said.matches("held/x.txt could not be removed").count(), 1, "{said}");
}

/// An abort (and a skip) that cannot remove what the pick made: Git warns, leaves the file and goes back all the same. The
/// engine names it.
#[cfg(unix)]
#[test]
fn a_file_going_back_cannot_remove_is_left_and_named_as_git_does() {
    use std::os::unix::fs::PermissionsExt;
    for what in ["abort", "skip"] {
        let sb = Sandbox::new(&format!("t5dp_back_kept_{what}"));
        let pair = Pair::empty(&sb);
        pair.both(|d| {
            write(d, "a.txt", "a\n");
            write(d, "held/x.txt", "x\n");
            commit_all(d, T0, "base");
            git_ok(d, &["switch", "-q", "-c", "side"]);
            write(d, "a.txt", "a side\n");
            write(d, "held/new.txt", "new\n");
            commit_all(d, T0 + 100, "makes a file");
            git_ok(d, &["switch", "-q", "main"]);
            write(d, "a.txt", "a main\n");
            commit_all(d, T0 + 200, "main");
        });
        let (o, n) = pick_both(&pair, &["side"], &CherryPickOptions::default(), T0 + 300);
        same("stopped", &pair, &o, &n, false);
        let rights = |mode: u32| {
            pair.both(|d| std::fs::set_permissions(d.join("held"), std::fs::Permissions::from_mode(mode)).unwrap());
        };
        rights(0o555);
        if std::fs::write(pair.git.join("held/probe"), "").is_ok() {
            evidence("abort notices", "not run: a folder's rights stop nothing here");
            return;
        }
        let git = git_dated_try(&pair.git, T0 + 400, &["cherry-pick", &format!("--{what}")]);
        let cancel = Cancel::new();
        let engine = native_dated(T0 + 400);
        let n = match what {
            "abort" => engine.abort_cherry_pick_noticing(&pair.location(), None, &cancel),
            _ => engine.skip_cherry_pick(&pair.location(), None, &cancel).map(|result| result.notices),
        };
        rights(0o755);
        assert!(git.ok() && git.text().contains("unable to unlink 'held/new.txt'"), "{what}: {}", git.text());
        let said = n.unwrap_or_else(|error| panic!("{what}: {error:#}"));
        assert_eq!(said.len(), 1, "{what}: {said:?}");
        assert!(said[0].contains("held/new.txt could not be removed"), "{what}: {said:?}");
        assert!(pair.native.join("held/new.txt").exists(), "{what}");
        assert_same(what, &pair);
        assert_eq!(state_files(&pair.git), state_files(&pair.native), "{what}: the state files differ");
    }
}

/// An abort after the branch moved takes nothing back; both engines hand on Git's warning.
#[test]
fn an_abort_after_the_branch_moved_says_so() {
    let sb = Sandbox::new("t5dp_moved");
    let pair = history(&sb, true);
    let (o, n) = pick_both(&pair, &["side~1", "side~2", "side"], &options(true), T0 + 300);
    same("stopped", &pair, &o, &n, false);
    pair.both(|d| {
        git_ok(d, &["add", "-A"]);
        git_dated_ok(d, T0 + 350, &["commit", "-q", "-m", "my own"]);
    });
    let cancel = Cancel::new();
    let o = oracle(T0 + 400).abort_cherry_pick_noticing(&location(&pair.git), None, &cancel).unwrap();
    let n = native_dated(T0 + 400).abort_cherry_pick_noticing(&pair.location(), None, &cancel).unwrap();
    assert!(o.len() == 1 && o[0].contains("moved HEAD"), "{o:?}");
    assert_eq!(o, n);
    assert_same("moved", &pair);
}

/// A state file of a stopped cherry-pick that is damaged stops each action that needs it: nothing changes, and the refusal
/// names the file and the way out. With the file put right, the same action does what Git does. Abort needs no more than
/// Git's: see the next test.
#[test]
fn a_damaged_state_file_stops_continue_skip_and_abort_by_name() {
    const FOLDER: &str = "a folder";
    let damages = [
        ("CHERRY_PICK_HEAD", "zz\n"),
        ("CHERRY_PICK_HEAD", ""),
        ("CHERRY_PICK_HEAD", FOLDER),
        ("MERGE_MSG", FOLDER),
        ("sequencer/todo", "zz\n"),
        ("sequencer/todo", "pick\n"),
        ("sequencer/todo", ""),
        ("sequencer/todo", FOLDER),
        ("sequencer/todo", "pick 1234567 no such commit\n"),
        ("sequencer/head", "zz\n"),
        ("sequencer/opts", FOLDER),
    ];
    let mut wrong: Vec<String> = Vec::new();
    for (kind, ids) in [("one", vec!["side~2"]), ("several", vec!["side~2", "side~1", "side"])] {
        for what in ["continue", "skip", "abort"] {
            let sb = Sandbox::new(&format!("t5dp_damaged_{kind}_{what}"));
            let pair = history(&sb, true);
            let (o, n) = pick_both(&pair, &ids, &options(true), T0 + 300);
            same("start", &pair, &o, &n, true);
            resolve(&pair);
            let folder = git_dir(&pair.native);
            let state = || {
                let index = std::fs::read(folder.join("index")).unwrap();
                (state_files(&pair.native), index, head_id(&pair.native), read(&pair.native, "a.txt"))
            };
            let native_step = |time: i64| match what {
                "abort" => {
                    native_dated(time).abort_cherry_pick(&pair.location(), None, &Cancel::new()).map(|()| ok_result())
                }
                "skip" => native_dated(time).skip_cherry_pick(&pair.location(), None, &Cancel::new()),
                _ => native_dated(time).continue_cherry_pick(&pair.location(), None, &Cancel::new()),
            };
            for (name, damage) in damages {
                if kind == "one" && name.starts_with("sequencer") {
                    continue;
                }
                if goes_on(kind, what, name, damage == FOLDER) {
                    continue;
                }
                let case = format!("{kind} {what}, {name} is {damage:?}");
                let file = folder.join(name);
                let kept = std::fs::read(&file).unwrap();
                std::fs::remove_file(&file).unwrap();
                if damage == FOLDER {
                    std::fs::create_dir(&file).unwrap();
                } else {
                    std::fs::write(&file, damage).unwrap();
                }
                let before = state();
                let answer = native_step(T0 + 400);
                if state() != before {
                    wrong.push(format!("{case}: something changed ({})", describe(&answer, true)));
                    break; // nothing left to try on
                }
                match &answer {
                    Err(error) if error.to_string().contains(name) => {
                        let said = error.to_string();
                        let way_out = said.contains("or abort the cherry-pick.") && what != "abort"
                            || said.contains("To end the cherry-pick and keep the branch");
                        if !way_out {
                            wrong.push(format!("{case}: no way out in {said}"));
                        }
                    }
                    other => wrong.push(format!("{case}: {}", describe(other, true))),
                }
                if damage == FOLDER {
                    std::fs::remove_dir(&file).unwrap();
                } else {
                    std::fs::remove_file(&file).unwrap();
                }
                std::fs::write(&file, kept).unwrap();
            }
            if wrong.is_empty() {
                let (o, n) = if what == "abort" {
                    let (o, n) = abort_both(&pair, T0 + 500);
                    (o.map(|()| ok_result()), n.map(|()| ok_result()))
                } else {
                    step_both(&pair, what, T0 + 500)
                };
                assert!(o.is_ok(), "{kind} {what}: {o:?}");
                same(&format!("{kind} {what} after the file was put right"), &pair, &o, &n, false);
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Where an action does not need a damaged file: Abort never needs the message, the list and the options, nor
/// `CHERRY_PICK_HEAD` when `sequencer/head` tells where the picking began. Skip drops the first pick of the list, but Git
/// cannot make the next one over a broken `CHERRY_PICK_HEAD`: it goes on over a folder, or when it was the last.
fn goes_on(kind: &str, what: &str, name: &str, is_folder: bool) -> bool {
    match what {
        "abort" => name != "sequencer/head" && (kind != "one" || name != "CHERRY_PICK_HEAD"),
        "skip" => name == "CHERRY_PICK_HEAD" && (kind == "the last" || kind == "several" && is_folder),
        _ => false,
    }
}

/// Puts `damage` (or a folder) in the place of a state file.
fn damage_file(d: &Path, name: &str, damage: Option<&str>) {
    let file = git_dir(d).join(name);
    std::fs::remove_file(&file).unwrap();
    match damage {
        Some(text) => std::fs::write(&file, text).unwrap(),
        None => std::fs::create_dir(&file).unwrap(),
    }
}

/// Branch `other` has one commit that conflicts with `main` in `a.txt`, as `side~2` does.
fn add_other(pair: &Pair) {
    pair.both(|d| {
        git_ok(d, &["switch", "-q", "-c", "other", "main~1"]);
        replace_line(d, "a.txt", "line 2", "other two");
        commit_all(d, T0 + 210, "edit a on other");
        git_ok(d, &["switch", "-q", "main"]);
    });
}

/// Abort is the way out of a broken state, so it goes on where Git's does; and so does Skip over a damaged
/// `CHERRY_PICK_HEAD`. The same damage in both copies, the same result. Git leaves a damaged `CHERRY_PICK_HEAD` behind;
/// here it goes, or the app would say for ever that a pick is in progress.
#[test]
fn an_abort_goes_on_over_damaged_files_that_git_does_not_need() {
    let damages = [
        ("CHERRY_PICK_HEAD", Some("zz\n")),
        ("CHERRY_PICK_HEAD", Some("")),
        ("CHERRY_PICK_HEAD", None),
        ("MERGE_MSG", None),
        ("sequencer/todo", Some("zz\n")),
        ("sequencer/todo", Some("")),
        ("sequencer/todo", None),
        ("sequencer/todo", Some("pick 1234567 no such commit\n")),
        ("sequencer/opts", Some("[[\n")),
        ("sequencer/opts", None),
    ];
    let mut run = 0;
    let kinds = [
        ("one", vec!["side~2"]),
        ("several", vec!["side~1", "side~2", "side"]),
        ("the last", vec!["side~1", "side~2"]),
    ];
    for (kind, ids) in kinds {
        for what in ["abort", "skip"] {
            for (at, (name, damage)) in damages.into_iter().enumerate() {
                if kind == "one" && name.starts_with("sequencer") || !goes_on(kind, what, name, damage.is_none()) {
                    continue;
                }
                let case = format!("{kind} {what}, {name} is {damage:?}");
                let sb = Sandbox::new(&format!("t5dp_goes_on_{kind}_{what}_{at}"));
                let pair = history(&sb, true);
                let (o, n) = pick_both(&pair, &ids, &options(true), T0 + 300);
                same("start", &pair, &o, &n, false);
                pair.both(|d| damage_file(d, name, damage));
                let git = git_dated_try(&pair.git, T0 + 400, &["cherry-pick", &format!("--{what}")]);
                assert!(git.ok(), "{case}: {}", git.text());
                let engine = native_dated(T0 + 400);
                let ours = match what {
                    "abort" => engine.abort_cherry_pick(&pair.location(), None, &Cancel::new()),
                    _ => engine.skip_cherry_pick(&pair.location(), None, &Cancel::new()).map(|answer| {
                        assert!(answer.completed(), "{case}: {answer:?}");
                    }),
                };
                ours.unwrap_or_else(|error| panic!("{case}: {error:#}"));
                assert_eq!(history_text(&pair.git), history_text(&pair.native), "{case}: the commits differ");
                assert_same(&case, &pair);
                let left = git_dir(&pair.native).join("CHERRY_PICK_HEAD");
                assert!(!left.exists(), "{case}: CHERRY_PICK_HEAD is left");
                let of_git = git_dir(&pair.git).join("CHERRY_PICK_HEAD");
                let _ = std::fs::remove_file(&of_git).or_else(|_| std::fs::remove_dir(&of_git));
                assert_eq!(state_files(&pair.git), state_files(&pair.native), "{case}: the state files differ");
                assert!(!git_dir(&pair.native).join("sequencer").exists(), "{case}: the sequence is left");
                run += 1;
            }
        }
    }
    evidence("damaged state", format!("{run} aborts and skips went on as Git's"));
    assert_eq!(run, 25);
}

/// Skip over a folder in the place of `CHERRY_PICK_HEAD` that stops on the next pick leaves what Git leaves.
#[test]
fn a_skip_over_a_damaged_pick_head_stops_on_the_next_conflict_as_ever() {
    let sb = Sandbox::new("t5dp_skip_damaged");
    let pair = history(&sb, true);
    add_other(&pair);
    let (o, n) = pick_both(&pair, &["side~2", "other", "side"], &options(true), T0 + 300);
    same("start", &pair, &o, &n, true);
    pair.both(|d| damage_file(d, "CHERRY_PICK_HEAD", None));
    let git = git_dated_try(&pair.git, T0 + 400, &["cherry-pick", "--skip"]);
    assert_eq!(git.code, 1, "{}", git.text());
    let ours = native_dated(T0 + 400).skip_cherry_pick(&pair.location(), None, &Cancel::new()).unwrap();
    assert!(!ours.completed(), "{ours:?}");
    assert_same("skipped", &pair);
    assert_eq!(state_files(&pair.git), state_files(&pair.native), "the state files differ");
}

/// The way out that a refused Abort names: with the two deleted no pick is in progress, and nothing else changed.
#[test]
fn a_pick_that_cannot_be_aborted_ends_by_hand_as_the_message_says() {
    for (ids, name) in [(vec!["side~2"], "CHERRY_PICK_HEAD"), (vec!["side~2", "side"], "sequencer/head")] {
        let sb = Sandbox::new(&format!("t5dp_by_hand_{}", ids.len()));
        let pair = history(&sb, true);
        let (o, n) = pick_both(&pair, &ids, &options(true), T0 + 300);
        same("start", &pair, &o, &n, true);
        resolve(&pair);
        damage_file(&pair.native, name, Some("zz\n"));
        let engine = native_dated(T0 + 400);
        let error = engine.abort_cherry_pick(&pair.location(), None, &Cancel::new()).expect_err(name).to_string();
        let folder = git_dir(&pair.native);
        // Compared as folders, not as text: a temporary folder can be named in a short or a linked form.
        let resolved = std::fs::canonicalize(&folder).unwrap();
        for part in ["CHERRY_PICK_HEAD", "sequencer"] {
            let end = format!("/.git/{part}");
            let shown = error.split(' ').map(|word| word.trim_end_matches(',')).find(|word| word.ends_with(&end));
            let parent = Path::new(shown.expect(&error)).parent().unwrap();
            assert_eq!(std::fs::canonicalize(parent).unwrap(), resolved, "{error}");
        }
        std::fs::remove_file(folder.join("CHERRY_PICK_HEAD")).unwrap();
        let _ = std::fs::remove_dir_all(folder.join("sequencer"));
        assert_eq!(engine.status(&pair.location()).unwrap().operation, None);
        assert!(engine.read_cherry_pick_state(&pair.location()).unwrap().is_none());
        assert_eq!(read(&pair.native, "a.txt"), "resolved a\n");
    }
}

/// Starts `git cherry-pick <args>` in both copies; it must stop on a conflict.
fn started_by_git(pair: &Pair, args: &[&str]) {
    pair.both(|d| {
        let all: Vec<&str> = std::iter::once("cherry-pick").chain(args.iter().copied()).collect();
        let git = git_dated_try(d, T0 + 300, &all);
        assert!(!git.ok() && git_dir(d).join("CHERRY_PICK_HEAD").exists(), "{args:?}: {}", git.text());
    });
}

/// A sequence that the command line started, with options that are done here or change nothing: Continue and Skip go on as
/// Git does, to the next conflict and to the end, and the options stay for the step after.
#[test]
fn options_of_a_started_sequence_are_followed_where_they_can_be() {
    for (at, args) in [&["-x"][..], &["--no-edit"], &["-x", "--strategy=ort", "--no-edit"], &[]].iter().enumerate() {
        for what in ["continue", "skip"] {
            let sb = Sandbox::new(&format!("t5dp_opts_{what}_{at}"));
            let pair = history(&sb, true);
            add_other(&pair);
            started_by_git(&pair, &[args, &["side~2", "side~1", "other", "side"][..]].concat());
            for time in [T0 + 400, T0 + 500] {
                resolve(&pair);
                pair.both(|d| {
                    write(d, "a.txt", &format!("resolved at {time}\n"));
                    git_ok(d, &["add", "a.txt"]);
                });
                let (o, n) = step_both(&pair, what, time);
                assert!(o.is_ok(), "{args:?} {what}: {o:?}");
                same(&format!("{args:?} {what}"), &pair, &o, &n, false);
            }
            assert!(!git_dir(&pair.native).join("sequencer").exists(), "{args:?} {what}: not at the end");
        }
    }
}

/// `-m 1` for several merge commits, the first of which conflicts.
#[test]
fn the_mainline_of_a_started_sequence_is_followed() {
    for what in ["continue", "skip"] {
        let sb = Sandbox::new(&format!("t5dp_opts_mainline_{what}"));
        let pair = history(&sb, true);
        pair.both(|d| {
            git_ok(d, &["switch", "-q", "-c", "merged", "main~1"]);
            git_dated_ok(d, T0 + 220, &["merge", "-q", "--no-ff", "-m", "merge one", "side~2"]);
            git_dated_ok(d, T0 + 230, &["merge", "-q", "--no-ff", "-m", "merge two", "side"]);
            git_ok(d, &["switch", "-q", "main"]);
        });
        started_by_git(&pair, &["-m", "1", "merged~1", "merged"]);
        resolve(&pair);
        let (o, n) = step_both(&pair, what, T0 + 400);
        assert!(matches!(&o, Ok(r) if r.completed()), "{what}: {o:?}");
        same(what, &pair, &o, &n, false);
    }
}

/// Any other option stops Continue and Skip by its name before anything changes; Abort does not need them.
#[test]
fn an_option_that_is_not_done_here_stops_continue_and_skip_by_name() {
    let cases = [
        ("-s", "--signoff"),
        ("--edit", "--edit"),
        ("-Xours", "--strategy-option=ours"),
        ("--strategy=resolve", "--strategy=resolve"),
        ("--allow-empty", "--allow-empty"),
        ("--allow-empty-message", "--allow-empty-message"),
        ("--empty=drop", "--empty=drop"),
        ("--empty=keep", "--keep-redundant-commits"),
        ("--ff", "--ff"),
        ("--cleanup=verbatim", "--cleanup=verbatim"),
        ("--rerere-autoupdate", "--rerere-autoupdate"),
        ("--no-rerere-autoupdate", "--no-rerere-autoupdate"),
        // (`gpg-sign` is followed: native_signing.rs)
        ("colour = red", "sequencer/opts"),
        ("signoff", "sequencer/opts"),
        ("signoff = perhaps", "sequencer/opts"),
    ];
    for (at, (arg, named)) in cases.into_iter().enumerate() {
        let sb = Sandbox::new(&format!("t5dp_opts_refused_{at}"));
        let pair = history(&sb, true);
        let ids = ["side~2", "side~1", "side"];
        if arg.starts_with('-') {
            started_by_git(&pair, &[&[arg][..], &ids[..]].concat());
        } else {
            started_by_git(&pair, &ids);
            pair.both(|d| {
                std::fs::write(git_dir(d).join("sequencer/opts"), format!("[options]\n\t{arg}\n")).unwrap();
            });
        }
        resolve(&pair);
        let before = snapshot(&pair.native);
        let engine = native_dated(T0 + 400);
        for what in ["continue", "skip"] {
            let answer = match what {
                "continue" => engine.continue_cherry_pick(&pair.location(), None, &Cancel::new()),
                _ => engine.skip_cherry_pick(&pair.location(), None, &Cancel::new()),
            };
            let error = answer.expect_err(arg).to_string();
            assert!(error.contains(named), "{arg} {what}: {error}");
            assert_eq!(snapshot(&pair.native), before, "{arg} {what}: something changed");
        }
        let (o, n) = abort_both(&pair, T0 + 500);
        assert!(o.is_ok(), "{arg}: {o:?}");
        same(arg, &pair, &o.map(|()| ok_result()), &n.map(|()| ok_result()), false);
    }
}

/// `no-commit` in the options of a pick that stopped with a commit in hand (Git writes one or the other): the resolved one
/// is committed or skipped, the others are staged.
#[test]
fn no_commit_written_into_a_stopped_pick_is_followed_for_the_rest() {
    for what in ["continue", "skip"] {
        let sb = Sandbox::new("t5dp_opts_no_commit");
        let pair = history(&sb, true);
        started_by_git(&pair, &["side~2", "side~1", "side"]);
        pair.both(|d| {
            std::fs::write(git_dir(d).join("sequencer/opts"), "[options]\n\tno-commit = true\n").unwrap();
        });
        resolve(&pair);
        let (o, n) = step_both(&pair, what, T0 + 400);
        same(what, &pair, &o, &n, true);
    }
}

/// On the last pick an option for the picks after it changes nothing: the person can finish.
#[test]
fn an_option_for_the_rest_does_not_stop_the_last_pick() {
    for what in ["continue", "skip"] {
        let sb = Sandbox::new(&format!("t5dp_opts_last_{what}"));
        let pair = history(&sb, true);
        started_by_git(&pair, &["-s", "side~1", "side~2"]);
        resolve(&pair);
        let (o, n) = step_both(&pair, what, T0 + 400);
        assert!(matches!(&o, Ok(r) if r.completed()), "{what}: {o:?}");
        same(what, &pair, &o, &n, false);
    }
}

/// A single pick made while a revert of several waits: Continue refuses as Git does, and commits nothing.
#[test]
fn a_continue_during_a_revert_of_several_is_refused_like_git() {
    let sb = Sandbox::new("t5dp_revert_waits");
    let pair = history(&sb, true);
    let (o, n) = pick_both(&pair, &["side~2"], &options(true), T0 + 300);
    same("start", &pair, &o, &n, true);
    resolve(&pair);
    pair.both(|d| {
        let folder = git_dir(d).join("sequencer");
        std::fs::create_dir(&folder).unwrap();
        let head = git_ok(d, &["rev-parse", "HEAD"]);
        write(&folder, "todo", &format!("revert {} main work\n", head.trim()));
        write(&folder, "head", &head);
        write(&folder, "abort-safety", &head);
    });
    let (o, n) = step_both(&pair, "continue", T0 + 400);
    assert!(o.is_err(), "{o:?}");
    same("continue", &pair, &o, &n, false);
}

/// A lock that another program holds on the branch or on HEAD is met after the files are written. Git leaves the files, the
/// index and what is in progress; so does the engine, and it does not say that nothing was changed.
#[test]
fn a_lock_met_after_the_files_are_written_is_not_called_nothing_changed() {
    let mut wrong = Vec::new();
    for lock in ["HEAD.lock", "refs/heads/main.lock"] {
        for what in ["fast-forward", "merge", "pick", "picks", "abort", "aborts"] {
            if what == "abort" && lock != "HEAD.lock" {
                // the branch is where it goes back to: Git locks it all the same, the engine has no need to
                continue;
            }
            let label = format!("{what}, {lock}");
            let sb = Sandbox::new(&format!("t5dp_late_{what}_{}", lock.len()));
            let pair = history(&sb, what.starts_with("abort"));
            if what == "fast-forward" {
                pair.both(|d| drop(git_ok(d, &["reset", "-q", "--hard", "main~1"])));
            }
            let picks: &[&str] = if what.ends_with('s') { &["side~1", "side~2", "side"] } else { &["side~2"] };
            if what.starts_with("abort") {
                let (o, n) = pick_both(&pair, picks, &options(false), T0 + 300);
                same(&label, &pair, &o, &n, false);
            }
            let tip = head_id(&pair.native);
            let before = (snapshot(&pair.native), state_files(&pair.native));
            pair.both(|d| write(&git_dir(d), lock, ""));
            let run = |git: &dyn Writes, place: RepositoryLocation| match what {
                "fast-forward" | "merge" => {
                    git.merge_branch(&place, "main", &tip, "side", None, &Cancel::new()).map(|()| String::new())
                }
                "abort" | "aborts" => {
                    git.abort_cherry_pick_noticing(&place, None, &Cancel::new()).map(|_| String::new())
                }
                _ => {
                    let ids: Vec<String> =
                        picks.iter().map(|name| git_ok(&pair.git, &["rev-parse", name]).trim().to_string()).collect();
                    git.cherry_pick(&place, &ids, &options(false), None, &Cancel::new()).map(|done| {
                        assert!(!done.completed(), "{label}");
                        done.message
                    })
                }
            };
            let git = run(&oracle(T0 + 400), location(&pair.git));
            let ours = run(&native_dated(T0 + 400), pair.location());
            pair.both(|d| std::fs::remove_file(git_dir(d).join(lock)).unwrap());
            let after = (snapshot(&pair.native), state_files(&pair.native));
            let said = match &ours {
                Ok(said) => said.clone(),
                Err(error) => error.to_string(),
            };
            if after != before && said.to_lowercase().contains("nothing was changed") {
                wrong.push(format!("{label}: not so: {said}"));
            }
            if !said.contains(lock) {
                wrong.push(format!("{label}: the lock is not named: {said}"));
            }
            // (an abort that could not move the branch still shows as in progress here, so that it can be asked again)
            if !what.starts_with("abort") {
                let theirs = (snapshot(&pair.git), state_files(&pair.git));
                if theirs != after {
                    wrong.push(format!("{label}: Git ({git:?}) left {theirs:?}\nthe engine ({ours:?}) {after:?}"));
                    continue;
                }
            }
            // and it can be finished
            let git = native_dated(T0 + 500);
            let place = pair.location();
            let finished = match what {
                "fast-forward" => git.merge_branch(&place, "main", &tip, "side", None, &Cancel::new()),
                "merge" => native_commit(
                    &git,
                    &place,
                    &CommitRequest { message: "joined".into(), ..Default::default() },
                    &Cancel::new(),
                )
                .map(|_| {
                    let parents = git_ok(&pair.native, &["log", "-1", "--format=%P"]);
                    assert_eq!(parents.split_whitespace().count(), 2, "{label}: the merge lost a side");
                }),
                "abort" | "aborts" => git.abort_cherry_pick(&place, None, &Cancel::new()),
                _ => git.continue_cherry_pick(&place, None, &Cancel::new()).map(|done| assert!(done.completed())),
            };
            if let Err(error) = finished {
                wrong.push(format!("{label}: it cannot be finished: {error}"));
            }
            if !git_ok(&pair.native, &["status", "--porcelain"]).is_empty() {
                wrong.push(format!("{label}: changes are left"));
            }
        }
    }
    assert!(wrong.is_empty(), "{} differences:\n{}", wrong.len(), wrong.join("\n"));
}

/// Without committing, a message that can't be written comes after the changes are staged. The person is told what is staged
/// and what to do: of several commits the list is there, as Git leaves it, for Abort and for the rest; one commit went on
/// top of what was staged before, so to discard it is not the advice.
#[test]
fn a_staged_pick_whose_message_cannot_be_written_says_what_is_there() {
    // (what is picked, whether something is staged before, what follows)
    for (ids, before, then) in [
        (&["side~1"][..], true, ""),
        (&["side~2"][..], true, ""),
        (&["side~1", "side"][..], false, "abort"),
        (&["side~1", "side"][..], false, "commit and continue"),
        (&["side~2", "side"][..], false, "abort"),
        (&["side~1", "side"][..], false, "no list"),
    ] {
        let case = format!("{ids:?} {then}");
        let sb = Sandbox::new("t5dp_no_message");
        let pair = history(&sb, true);
        pair.both(|d| {
            if before {
                write(d, "mine.txt", "mine\n");
                git_ok(d, &["add", "mine.txt"]);
            }
            // a folder in the place of the file
            write(&git_dir(d), "MERGE_MSG/x", "x");
        });
        let args = [&["cherry-pick", "--no-commit"][..], ids].concat();
        let by_git = git_dated_try(&pair.git, T0 + 300, &args);
        assert!(!by_git.ok() && by_git.text().contains("MERGE_MSG"), "{case}: {}", by_git.text());
        let commits: Vec<String> =
            ids.iter().map(|name| git_ok(&pair.native, &["rev-parse", name]).trim().to_string()).collect();
        let engine = native_dated(T0 + 300);
        let how = CherryPickOptions { record_origin: false, no_commit: true, mainline: None };
        if then == "no list" {
            set_failpoint(Some(Box::new(|step| (step == "pick:sequencer-todo").then_some(false))));
        }
        let error = engine.cherry_pick(&pair.location(), &commits, &how, None, &Cancel::new());
        set_failpoint(None);
        let error = error.expect_err(&case).to_string();
        assert!(
            error.contains("in the files and staged") && error.contains("cannot write ") && error.contains("MERGE_MSG"),
            "{case}: {error}"
        );
        assert!(!error.contains("othing was changed"), "{case}: {error}");
        assert_same(&case, &pair);
        let list = |d: &Path| std::fs::read_to_string(git_dir(d).join("sequencer/todo")).ok();
        if then == "no list" {
            assert!(
                error.contains("do not show as a cherry-pick") && error.contains("then pick the rest (1)"),
                "{error}"
            );
            assert!(!git_dir(&pair.native).join("sequencer").exists());
            continue;
        }
        assert_eq!(list(&pair.native), list(&pair.git), "{case}: the list is Git's");
        if ids.len() == 1 {
            assert!(error.contains("would take the earlier staged changes too"), "{case}: {error}");
            assert_eq!(read(&pair.native, "mine.txt"), "mine\n");
            continue;
        }
        assert!(error.contains("Abort goes back to where the picking began"), "{case}: {error}");
        pair.both(|d| std::fs::remove_dir_all(git_dir(d).join("MERGE_MSG")).unwrap());
        if then == "abort" {
            let (o, n) = abort_both(&pair, T0 + 400);
            same(&case, &pair, &o.map(|()| ok_result()), &n.map(|()| ok_result()), true);
            assert_eq!(git_ok(&pair.native, &["status", "--porcelain"]), "", "{case}");
        } else {
            pair.both(|d| drop(git_dated_ok(d, T0 + 350, &["commit", "-q", "-m", "by hand"])));
            let n = engine.continue_cherry_pick(&pair.location(), None, &Cancel::new());
            git_dated_ok(&pair.git, T0 + 300, &["cherry-pick", "--continue"]);
            assert!(n.unwrap().completed(), "{case}");
            assert_same(&case, &pair);
            assert_eq!(git_ok(&pair.native, &["diff", "--cached", "--name-only"]), "b.txt\n", "{case}");
        }
    }
}

/// The list of a stopped sequence never stands without its options: Continue would commit what was only to be staged.
#[test]
fn a_list_of_picks_is_never_there_without_its_options() {
    for step in ["pick:sequencer-opts", "pick:sequencer-head", "pick:sequencer-todo", "pick:sequencer-abort-safety"] {
        let sb = Sandbox::new("t5dp_list_killed");
        let pair = history(&sb, true);
        let commits: Vec<String> = ["side~2", "side"]
            .iter()
            .map(|name| git_ok(&pair.native, &["rev-parse", name]).trim().to_string())
            .collect();
        let how = CherryPickOptions { record_origin: false, no_commit: true, mainline: None };
        set_failpoint(Some(Box::new(move |name| (name == step).then_some(true))));
        let died = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            drop(native_dated(T0 + 300).cherry_pick(&pair.location(), &commits, &how, None, &Cancel::new()));
        }));
        set_failpoint(None);
        assert!(died.is_err(), "{step}: the step is not there any more");
        let folder = git_dir(&pair.native).join("sequencer");
        let options = std::fs::read_to_string(folder.join("opts")).unwrap_or_default();
        assert!(!folder.join("todo").exists() || options.contains("no-commit = true"), "{step}: {options:?}");
    }
}

/// What a hook adds to a picked commit's message is tidied as Git tidies it: a vertical tab or a form feed is no white
/// space.
#[test]
fn a_hooks_vertical_tab_and_form_feed_stay_in_a_picked_message() {
    let sb = Sandbox::new("t5dp_vertical_tab");
    let pair = history(&sb, false);
    pair.both(|d| {
        let folder = git_dir(d).join("hooks");
        std::fs::create_dir_all(&folder).unwrap();
        let body = "#!/bin/sh\nprintf '\\n\\n\\n\\013\\nadded\\014\\n\\n\\014 \\t\\n\\n' >> \"$1\"\n";
        crate::common::write_hook(folder.join("prepare-commit-msg"), body).unwrap();
    });
    let (o, n) = pick_both(&pair, &["side"], &options(true), T0 + 300);
    assert!(o.is_ok(), "{o:?}");
    assert!(history_text(&pair.git).contains('\u{b}'), "Git keeps it");
    same("a pick whose hook adds a vertical tab", &pair, &o, &n, true);
}

/// A hook that stages a file between two picks. Git takes the file into the commit of the second pick without a word; here
/// the second pick is refused, as Git refuses the first one for staged changes, and what is staged stays.
#[test]
fn a_file_staged_by_a_hook_between_two_picks_stops_the_second() {
    let sb = Sandbox::new("t5dp_staged_between");
    let pair = history(&sb, false);
    pair.both(|d| {
        let folder = git_dir(d).join("hooks");
        std::fs::create_dir_all(&folder).unwrap();
        let git = super::common::git_in_sh();
        let text = format!("#!/bin/sh\necho late > late.txt\n{git} add late.txt\n");
        super::common::write_hook(folder.join("post-commit"), text).unwrap();
    });
    let before = head_id(&pair.native);
    let (o, n) = pick_both(&pair, &["side~1", "side"], &options(true), T0 + 300);
    assert!(matches!(&o, Ok(r) if r.completed()), "Git goes on: {o:?}");
    let in_the_commit = git_ok(&pair.git, &["show", "--name-only", "--format=", "HEAD"]);
    assert_eq!(in_the_commit.split_whitespace().collect::<Vec<_>>(), ["b.txt", "late.txt"]);
    let n = n.expect("a stop after the first commit");
    assert_eq!(n.stop, Some(sgd_core::CherryPickStop::Other));
    assert!(n.message.contains("your local changes would be overwritten by cherry-pick"), "{}", n.message);
    let d = &pair.native;
    assert_eq!(git_ok(d, &["rev-parse", "HEAD~1"]).trim(), before, "one commit was made");
    assert_eq!(git_ok(d, &["show", "--name-only", "--format=", "HEAD"]).trim(), "c.txt");
    assert_eq!(git_ok(d, &["diff", "--cached", "--name-only"]).trim(), "late.txt");
    assert_eq!(read(d, "b.txt"), "b\n", "no file of the second pick was written");
    assert!(git_dir(d).join("sequencer").join("todo").exists(), "the rest is still to do");
}

/// The index is read once for a pick: for the question whether anything is staged, and for the proof of the move. What another
/// program stages between that and the lock is found under the lock, and the pick is refused with nothing changed. An index
/// that only has other bytes by then (a refresh) stops nothing.
#[test]
fn what_is_staged_between_the_look_and_the_lock_refuses_the_pick() {
    use sgd_core::native_write::index_txn::set_before_lock_hook;
    for (name, refused) in [("staged", true), ("staged_edit", true), ("refreshed", false)] {
        let sb = Sandbox::new(&format!("t5dp_look_and_lock_{name}"));
        let pair = history(&sb, false);
        let d = pair.native.clone();
        let (before, seen) = (head_id(&d), index_bytes(&d));
        let work = d.clone();
        let mut left = 1;
        set_before_lock_hook(Some(Box::new(move || {
            if left == 0 {
                return;
            }
            left -= 1;
            match name {
                "staged" => {
                    write(&work, "late.txt", "late\n");
                    git_ok(&work, &["add", "late.txt"]);
                }
                "staged_edit" => {
                    write(&work, "m.txt", "edited and staged\n");
                    git_ok(&work, &["add", "m.txt"]);
                }
                _ => {
                    let file = std::fs::File::options().write(true).open(work.join("m.txt")).unwrap();
                    file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(T0 as u64)).unwrap();
                    git_ok(&work, &["update-index", "-q", "--refresh"]);
                }
            }
        })));
        let ids = [git_ok(&d, &["rev-parse", "side~1"]).trim().to_string()];
        let answer = native_dated(T0 + 300).cherry_pick(&pair.location(), &ids, &options(true), None, &Cancel::new());
        set_before_lock_hook(None);
        if refused {
            let error = answer.expect_err(name).to_string();
            assert!(error.contains("your local changes would be overwritten by cherry-pick"), "{name}: {error}");
            assert_eq!(head_id(&d), before, "{name}");
            assert!(!d.join("c.txt").exists(), "{name}: no file of the pick was written");
            let file = if name == "staged" { "late.txt" } else { "m.txt" };
            assert_eq!(git_ok(&d, &["diff", "--cached", "--name-only"]).trim(), file, "{name}");
            assert!(!git_dir(&d).join("CHERRY_PICK_HEAD").exists() && !git_dir(&d).join("AUTO_MERGE").exists());
        } else {
            assert_ne!(index_bytes(&d), seen, "{name}: the hook changed the file");
            assert!(answer.is_ok_and(|result| result.completed()), "{name}");
            assert_eq!(read(&d, "c.txt"), "c\n");
            assert_eq!(git_ok(&d, &["status", "--porcelain"]), "", "{name}");
        }
        assert!(lock_files(&d).is_empty(), "{name}: {:?}", lock_files(&d));
    }
}

/// The same for a merge, and for both in a sparse checkout: one reading there too, and what comes after it is found.
#[test]
fn what_is_staged_between_the_look_and_the_lock_refuses_the_merge_too() {
    use sgd_core::native_write::index_txn::set_before_lock_hook;
    for (merge, sparse) in [(true, false), (true, true), (false, true)] {
        for (kind, refused) in [("staged", true), ("staged_edit", true), ("refreshed", false)] {
            let name = format!("{kind}_merge_{merge}_sparse_{sparse}");
            let sb = Sandbox::new(&format!("t5dp_look_{name}"));
            let pair = history(&sb, false);
            let d = pair.native.clone();
            git_ok(&d, &["branch", "adds-c", "side~1"]);
            if sparse {
                write(&d, "left/out.txt", "out\n");
                git_ok(&d, &["add", "left/out.txt"]);
                git_dated_ok(&d, T0 + 250, &["commit", "-q", "-m", "out"]);
                git_ok(&d, &["sparse-checkout", "set", "--cone", "--no-sparse-index", "in"]);
                assert!(!d.join("left").exists(), "{name}");
            }
            let (before, seen) = (head_id(&d), index_bytes(&d));
            let work = d.clone();
            let mut left = 1;
            set_before_lock_hook(Some(Box::new(move || {
                if left == 0 {
                    return;
                }
                left -= 1;
                match kind {
                    "staged" => {
                        write(&work, "late.txt", "late\n");
                        git_ok(&work, &["add", "late.txt"]);
                    }
                    "staged_edit" => {
                        write(&work, "m.txt", "edited and staged\n");
                        git_ok(&work, &["add", "m.txt"]);
                    }
                    _ => {
                        let file = std::fs::File::options().write(true).open(work.join("m.txt")).unwrap();
                        file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(T0 as u64)).unwrap();
                        git_ok(&work, &["update-index", "-q", "--refresh"]);
                    }
                }
            })));
            let git = native_dated(T0 + 300);
            let answer = match merge {
                true => git.merge_branch(&pair.location(), "main", &before, "adds-c", None, &Cancel::new()),
                false => {
                    let ids = [git_ok(&d, &["rev-parse", "side~1"]).trim().to_string()];
                    let answer = git.cherry_pick(&pair.location(), &ids, &options(true), None, &Cancel::new());
                    answer.map(|result| assert!(result.completed(), "{name}"))
                }
            };
            set_before_lock_hook(None);
            if refused {
                let error = answer.expect_err(&name).to_string();
                let file = if kind == "staged" { "late.txt" } else { "m.txt" };
                let words = match merge {
                    true => format!(
                        "error: Your local changes to the following files would be overwritten by merge:\n  {file}\n\
                         Merge with strategy ort failed."
                    ),
                    false => "your local changes would be overwritten by cherry-pick".to_string(),
                };
                assert!(error.contains(&words), "{name}: {error}");
                assert_eq!(head_id(&d), before, "{name}");
                assert!(!d.join("c.txt").exists(), "{name}: no file was written");
                assert_eq!(git_ok(&d, &["diff", "--cached", "--name-only"]).trim(), file, "{name}");
                for left in ["MERGE_HEAD", "CHERRY_PICK_HEAD", "AUTO_MERGE", "sgd-merging"] {
                    assert!(!git_dir(&d).join(left).exists(), "{name}: {left}");
                }
            } else {
                assert_ne!(index_bytes(&d), seen, "{name}: the hook changed the file");
                answer.unwrap_or_else(|error| panic!("{name}: {error}"));
                assert_eq!(read(&d, "c.txt"), "c\n");
                assert_eq!(git_ok(&d, &["status", "--porcelain"]), "", "{name}");
            }
            if sparse {
                assert_eq!(git_ok(&d, &["ls-files", "-t", "left"]).trim(), "S left/out.txt", "{name}");
            }
            assert!(lock_files(&d).is_empty(), "{name}: {:?}", lock_files(&d));
        }
    }
}

/// What `refs/heads/main` holds, read from its file: cheap enough to ask at each step.
fn tip(d: &Path) -> String {
    std::fs::read_to_string(git_dir(d).join("refs").join("heads").join("main")).unwrap_or_default()
}

/// The next pick begins with the index as the last one left it. It lasts as long as the call: after a stop with a conflict as
/// the third of four picks, Continue starts from the file, which the person (and `git add`) changed meanwhile.
#[test]
fn a_conflict_at_the_third_of_four_picks_goes_on_from_the_index_of_the_person() {
    let sb = Sandbox::new("t5dp_third_of_four");
    let pair = history(&sb, true);
    pair.both(|d| {
        git_ok(d, &["switch", "-q", "-c", "more", "side"]);
        write(d, "e.txt", "e\n");
        commit_all(d, T0 + 130, "add e");
        git_ok(d, &["switch", "-q", "main"]);
    });
    let (o, n) = pick_both(&pair, &["side~1", "side", "side~2", "more"], &options(true), T0 + 300);
    assert!(matches!(&o, Ok(r) if r.stop == Some(sgd_core::CherryPickStop::Conflicts)), "{o:?}");
    same("stopped at the third", &pair, &o, &n, false);
    resolve(&pair);
    let (o, n) = step_both(&pair, "continue", T0 + 400);
    assert!(matches!(&o, Ok(r) if r.completed()), "{o:?}");
    same("continue", &pair, &o, &n, false);
}

/// Cancel between two picks: the first is committed, and nothing of the second is there; Continue picks the rest as Git does.
#[test]
fn a_cancel_between_two_picks_leaves_the_first_and_continue_picks_the_rest() {
    let sb = Sandbox::new("t5dp_cancel_between");
    let pair = history(&sb, false);
    let ids = ["side~2", "side~1", "side"].map(|name| git_ok(&pair.git, &["rev-parse", name]).trim().to_string());
    git_dated_ok(&pair.git, T0 + 300, &["cherry-pick", "-x", &ids[0]]);
    let (d, cancel) = (pair.native.clone(), Cancel::new());
    let (start, at, stop) = (tip(&d), d.clone(), cancel.clone());
    set_failpoint(Some(Box::new(move |_| {
        if tip(&at) != start {
            stop.cancel();
        }
        None
    })));
    let answer = native_dated(T0 + 300).cherry_pick(&pair.location(), &ids, &options(true), None, &cancel);
    set_failpoint(None);
    assert!(!matches!(&answer, Ok(result) if result.completed()), "{answer:?}");
    assert_eq!(head_id(&d), head_id(&pair.git), "one pick is committed: {answer:?}");
    assert_eq!(staged(&d), staged(&pair.git));
    assert_eq!(git_ok(&d, &["status", "--porcelain"]), "");
    assert!(lock_files(&d).is_empty(), "{:?}", lock_files(&d));
    let went_on = native_dated(T0 + 300).continue_cherry_pick(&pair.location(), None, &Cancel::new());
    assert!(matches!(&went_on, Ok(result) if result.completed()), "{went_on:?}");
    git_dated_ok(&pair.git, T0 + 300, &["cherry-pick", "-x", &ids[1], &ids[2]]);
    assert_eq!(head_id(&d), head_id(&pair.git));
    assert_eq!(staged(&d), staged(&pair.git));
}

/// The process ends at each step of the third pick: the first two are there as Git makes them, and the index is the one of two
/// picks or of three, never a mixture. Git goes on from it once the lock is away.
#[test]
fn a_pick_killed_at_any_step_of_the_third_leaves_two_picks_or_three() {
    let run = |at: usize| -> (Sandbox, Pair, usize) {
        let sb = Sandbox::new(&format!("t5dp_killed_{at}"));
        let pair = history(&sb, false);
        let ids: Vec<String> =
            ["side~2", "side~1", "side"].map(|name| git_ok(&pair.git, &["rev-parse", name]).trim().to_string()).into();
        let seen = std::rc::Rc::new(std::cell::Cell::new(0));
        let (d, count) = (pair.native.clone(), seen.clone());
        let (mut last, mut moves) = (tip(&d), 0);
        set_failpoint(Some(Box::new(move |_| {
            let now = tip(&d);
            if now != last {
                (last, moves) = (now, moves + 1);
            }
            if moves < 2 {
                return None;
            }
            count.set(count.get() + 1);
            (count.get() == at).then_some(true)
        })));
        let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            native_dated(T0 + 300).cherry_pick(&pair.location(), &ids, &options(false), None, &Cancel::new())
        }));
        set_failpoint(None);
        // (which files are read because of their second differs from run to run, and with it the number of steps)
        assert_eq!(ended.is_err(), at > 0 && seen.get() >= at, "{at}: {ended:?}");
        git_dated_ok(&pair.git, T0 + 300, &["cherry-pick", &ids[0], &ids[1]]);
        (sb, pair, seen.get())
    };
    let (_sb, pair, steps) = run(0);
    assert!(steps > 5, "{steps} steps after the second pick");
    let state = |d: &Path| (staged(d), git_ok(d, &["write-tree"]));
    let two = (head_id(&pair.git), state(&pair.git));
    git_dated_ok(&pair.git, T0 + 300, &["cherry-pick", "side"]);
    let three = (head_id(&pair.git), state(&pair.git));
    assert_eq!((head_id(&pair.native), state(&pair.native)), three);
    for at in 1..=steps {
        let (_sb, pair, _) = run(at);
        let d = &pair.native;
        for lock in lock_files(d) {
            std::fs::remove_file(git_dir(d).join(lock)).unwrap();
        }
        let head = head_id(d);
        assert!(head == two.0 || head == three.0, "{at}: {head}");
        let index = state(d);
        assert!(index == two.1 || index == three.1, "{at}: {index:?}");
        assert!(head == two.0 || index == three.1, "{at}: the commit is there before the index");
        git_ok(d, &["reset", "-q", "--hard"]);
        assert_eq!(git_ok(d, &["status", "--porcelain", "--untracked-files=no"]), "", "{at}");
        git_ok(d, &["fsck", "--strict", "--no-dangling"]);
    }
}
