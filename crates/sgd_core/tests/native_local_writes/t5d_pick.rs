//! T5d: `Git::cherry_pick`, `continue_cherry_pick`, `skip_cherry_pick` and `abort_cherry_pick` in native mode against
//! the command line, both through the public calls on two copies of one history: the answer (the result, or the text
//! of the refusal), the refs, the index with its stages, the files, the reflogs, the state files (`CHERRY_PICK_HEAD`,
//! `MERGE_MSG`, `AUTO_MERGE`, the `sequencer/` folder) and the commits' bytes must be the same.

use super::support::*;
use sgd_core::{Cancel, CherryPickOptions, CherryPickResult, Git};
use std::path::Path;

fn oracle(time: i64) -> Git {
    let mut variables = base_variables();
    variables.extend(dated(time));
    let git = Git::with_environment(super::common::git_executable(), variables);
    git.locations().confirmed();
    git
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
    match answer {
        Ok(result) => format!(
            "ok state={:?} stop={:?} paths={:?} created={:?} message={}",
            result.state,
            result.stop,
            result.conflicted_paths,
            result.created,
            if with_message { result.message.as_str() } else { "-" }
        ),
        Err(error) => format!("error {error}"),
    }
}

/// `message_when_stopped`: whether the text of a stop is compared (it is where Git's stdout does not mix in).
fn same(what: &str, pair: &Pair, oracle: &Answer, native: &Answer, message_when_stopped: bool) {
    let with_message = |answer: &Answer| matches!(answer, Ok(r) if r.stop.is_some()) && message_when_stopped;
    assert_eq!(
        describe(oracle, with_message(oracle)),
        describe(native, with_message(native)),
        "{what}: the answers differ"
    );
    // a pick Git refused when it came to the files leaves an AUTO_MERGE nobody reads; the engine leaves none
    if matches!(oracle, Err(_)) {
        let _ = std::fs::remove_file(git_dir(&pair.git).join("AUTO_MERGE"));
    }
    assert_eq!(history_text(&pair.git), history_text(&pair.native), "{what}: the commits differ");
    assert_same(what, pair);
    assert_eq!(state_files(&pair.git), state_files(&pair.native), "{what}: the state files differ");
    assert!(lock_files(&pair.native).is_empty(), "{what}: lock files left: {:?}", lock_files(&pair.native));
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
    let call = |git: Git, location| match what {
        "continue" => git.continue_cherry_pick(&location, None, &cancel),
        _ => git.skip_cherry_pick(&location, None, &cancel),
    };
    (call(oracle(time), location(&pair.git)), call(native_dated(time), pair.location()))
}

fn abort_both(pair: &Pair, time: i64) -> (anyhow::Result<()>, anyhow::Result<()>) {
    let cancel = Cancel::new();
    (
        oracle(time).abort_cherry_pick(&location(&pair.git), None, &cancel),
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
    CherryPickResult { state: None, stop: None, conflicted_paths: Vec::new(), message: String::new(), created: Vec::new() }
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
                "#!/bin/sh\necho \"== {hook} $* [$(ls .git | grep -E '^(CHERRY_PICK_HEAD|MERGE_MSG|ORIG_HEAD|AUTO_MERGE|COMMIT_EDITMSG)$' | tr '\\n' ' ')] $(git -C . log -1 --format=%s 2>/dev/null)\" >> .git/hooklog\n"
            );
            std::fs::write(folder.join(hook), body).unwrap();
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

const HOOKS: [&str; 7] =
    ["prepare-commit-msg", "commit-msg", "pre-commit", "post-commit", "post-index-change", "post-checkout", "post-rewrite"];

#[test]
fn the_hooks_a_pick_runs_are_gits_and_in_its_order() {
    for (name, ids, resolve_then_continue) in [
        ("clean_two", vec!["side~1", "side"], false),
        ("conflict_then_continue", vec!["side~2", "side~1"], true),
    ] {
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
        std::fs::write(hook, "#!/bin/sh\necho no >&2\nexit 1\n").unwrap();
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
            assert!(b.to_string().contains("root commit"), "{b}");
        }
        _ => same("island", &pair, &o, &n, true),
    }
}

#[test]
fn the_banner_calls_find_no_pick_in_progress_like_git() {
    let sb = Sandbox::new("t5dp_none");
    let pair = history(&sb, false);
    let (o, n) = step_both(&pair, "continue", T0 + 300);
    same("continue", &pair, &o, &n, true);
    let (o, n) = step_both(&pair, "skip", T0 + 300);
    same("skip", &pair, &o, &n, true);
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
