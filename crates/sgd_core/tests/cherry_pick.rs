//! Cherry-pick against Git: start (oldest first, -x by default), the stops Git makes (conflicts, an empty commit, a merge
//! without a parent, local changes in the way), continue, skip and abort, the state read from Git's files (also for a
//! run started in a terminal), the commits HEAD lacks (patch IDs count), and the branch tips. Port of
//! `CherryPickTests.cs`.

mod common;

use common::Sandbox;
use sgd_core::{Cancel, CherryPickOptions, CherryPickStop, GitError, RepositoryLocation};
use std::collections::HashSet;
use std::path::Path;
use std::process::Stdio;

fn open(repo: &Path) -> (sgd_core::Git, RepositoryLocation) {
    let git = common::native([]);
    let location = git.open(repo).expect("open");
    (git, location)
}

/// As [`open`], over a command Git: the built-in engine refuses to pick a merge commit, by name.
/// (command route: goes with it)
fn open_on_the_route(repo: &Path) -> (sgd_core::Git, RepositoryLocation) {
    let git = common::git();
    let location = git.open(repo).expect("open");
    (git, location)
}

fn g(repo: &Path, args: &[&str]) -> String {
    common::run(repo, args).trim().to_string()
}

fn status(repo: &Path) -> String {
    g(repo, &["status", "--porcelain=v1", "--untracked-files=all"])
}

fn in_progress(repo: &Path) -> bool {
    repo.join(".git").join("CHERRY_PICK_HEAD").exists() || repo.join(".git").join("sequencer").is_dir()
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).expect("read").replace("\r\n", "\n")
}

/// Runs Git and reports whether it failed (`common::run` panics on failure; a conflict is the expected outcome here).
fn fails(repo: &Path, args: &[&str]) -> bool {
    let status = common::command()
        .current_dir(repo)
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("start git");
    !status.success()
}

fn picks(
    git: &sgd_core::Git,
    location: &RepositoryLocation,
    commits: &[&str],
    options: CherryPickOptions,
) -> sgd_core::CherryPickResult {
    let commits: Vec<String> = commits.iter().map(|c| c.to_string()).collect();
    git.cherry_pick(location, &commits, &options, None, &Cancel::new()).expect("cherry-pick")
}

fn log_subjects(repo: &Path, count: usize) -> Vec<String> {
    g(repo, &["log", "--format=%s", &format!("-{count}")]).split('\n').map(String::from).collect()
}

fn lines_of(text: &str) -> Vec<String> {
    text.split('\n').map(String::from).collect()
}

const LINES: &str = "a\nb\nc\nd\ne\nf\n";
const LINES_FROM_B: &str = "b\nc\nd\ne\nf\n";

/// main: base (f.txt, lines a to f), then "Main edits line a". feature (from base): "Add line d" appends a line (clean on
/// main, and far enough from line a that a copy has the same patch ID), "Edit line a" (conflicts with main), "Add g.txt"
/// (clean). Returns the three feature commits, oldest first.
fn diverged(sandbox: &Sandbox, repo: &Path) -> (String, String, String) {
    sandbox.write(repo, "f.txt", LINES);
    sandbox.commit(repo, "Base");
    g(repo, &["switch", "--quiet", "-c", "feature"]);
    sandbox.write(repo, "f.txt", &format!("{LINES}z\n"));
    let add_d = sandbox.commit(repo, "Add line d");
    sandbox.write(repo, "f.txt", &format!("a feature\n{LINES_FROM_B}z\n"));
    let edit_a = sandbox.commit(repo, "Edit line a");
    sandbox.write(repo, "g.txt", "g\n");
    let add_g = sandbox.commit(repo, "Add g.txt");
    g(repo, &["switch", "--quiet", "main"]);
    sandbox.write(repo, "f.txt", &format!("a main\n{LINES_FROM_B}"));
    sandbox.commit(repo, "Main edits line a");
    (add_d, edit_a, add_g)
}

/// other: "Other work", then a merge of side ("Side work"), then "Add y.txt".
fn with_merge(sandbox: &Sandbox, repo: &Path) -> (String, String) {
    sandbox.write(repo, "base.txt", "base\n");
    sandbox.commit(repo, "Base");
    g(repo, &["switch", "--quiet", "-c", "side"]);
    sandbox.write(repo, "side.txt", "side\n");
    sandbox.commit(repo, "Side work");
    g(repo, &["switch", "--quiet", "-c", "other", "main"]);
    sandbox.write(repo, "other.txt", "other\n");
    sandbox.commit(repo, "Other work");
    g(repo, &["merge", "--quiet", "--no-ff", "-m", "Merge side", "side"]);
    let merge = g(repo, &["rev-parse", "HEAD"]);
    sandbox.write(repo, "y.txt", "y\n");
    let add_y = sandbox.commit(repo, "Add y.txt");
    g(repo, &["switch", "--quiet", "main"]);
    (merge, add_y)
}

#[test]
fn commits_are_applied_in_the_order_given_each_recording_where_it_came_from() {
    let sandbox = Sandbox::new("commits_are_applied_in_the_order_given_each_recording_where_it_came_from");
    let repo = sandbox.init("repo");
    let (add_d, _, add_g) = diverged(&sandbox, &repo);
    let (git, location) = open(&repo);

    let result = picks(&git, &location, &[&add_d, &add_g], CherryPickOptions::default());

    assert!(result.completed());
    assert_eq!(log_subjects(&repo, 3), ["Add g.txt", "Add line d", "Main edits line a"]);
    assert_eq!(lines_of(&g(&repo, &["rev-list", "--reverse", "HEAD~2..HEAD"])), result.created);
    assert!(g(&repo, &["log", "-1", "--format=%B"]).ends_with(&format!("(cherry picked from commit {add_g})")));
    assert!(
        g(&repo, &["log", "-1", "--format=%B", "HEAD~1"]).ends_with(&format!("(cherry picked from commit {add_d})"))
    );
    assert_eq!(status(&repo), "");
    assert!(!in_progress(&repo));
    assert!(git.read_cherry_pick_state(&location).unwrap().is_none());
}

#[test]
fn without_record_origin_the_message_is_the_original() {
    let sandbox = Sandbox::new("without_record_origin_the_message_is_the_original");
    let repo = sandbox.init("repo");
    let (add_d, _, _) = diverged(&sandbox, &repo);
    let (git, location) = open(&repo);

    let options = CherryPickOptions { record_origin: false, ..Default::default() };
    assert!(picks(&git, &location, &[&add_d], options).completed());
    assert_eq!(g(&repo, &["log", "-1", "--format=%B"]), "Add line d");
}

#[test]
fn no_commit_stages_the_changes_of_every_commit_and_leaves_nothing_in_progress() {
    let sandbox = Sandbox::new("no_commit_stages_the_changes_of_every_commit_and_leaves_nothing_in_progress");
    let repo = sandbox.init("repo");
    let (add_d, _, add_g) = diverged(&sandbox, &repo);
    let (git, location) = open(&repo);
    let head = g(&repo, &["rev-parse", "HEAD"]);

    let options = CherryPickOptions { no_commit: true, ..Default::default() };
    assert!(picks(&git, &location, &[&add_d, &add_g], options).completed());
    assert_eq!(g(&repo, &["rev-parse", "HEAD"]), head);
    assert_eq!(status(&repo), "M  f.txt\nA  g.txt");
    assert!(!in_progress(&repo));
}

#[test]
fn a_conflict_stops_on_its_commit_and_continue_commits_the_resolution_with_the_original_message() {
    let sandbox =
        Sandbox::new("a_conflict_stops_on_its_commit_and_continue_commits_the_resolution_with_the_original_message");
    let repo = sandbox.init("repo");
    let (add_d, edit_a, add_g) = diverged(&sandbox, &repo);
    let original = g(&repo, &["rev-parse", "HEAD"]);
    let (git, location) = open(&repo);

    let result = picks(&git, &location, &[&add_d, &edit_a, &add_g], CherryPickOptions::default());

    assert!(!result.completed());
    assert_eq!(result.stop, Some(CherryPickStop::Conflicts));
    assert_eq!(result.conflicted_paths, ["f.txt"]);
    assert!(result.message.contains("could not apply"), "{}", result.message);
    let state = result.state.as_ref().unwrap();
    let current = state.current.as_ref().unwrap();
    assert_eq!(
        (state.pick_head.as_deref(), current.id.as_str(), current.subject.as_str()),
        (Some(edit_a.as_str()), edit_a.as_str(), "Edit line a")
    );
    assert_eq!(
        (state.original_head.as_deref(), state.record_origin, state.position(), state.total()),
        (Some(original.as_str()), true, 2, 3)
    );
    let applied: Vec<&str> = state.applied.iter().map(|c| c.subject.as_str()).collect();
    assert_eq!(applied, ["Add line d"]);
    assert_eq!(state.remaining.len(), 1);
    assert_eq!(state.remaining[0].subject, "Add g.txt");
    assert!(add_g.starts_with(&state.remaining[0].id));
    assert_eq!(git.status(&location).unwrap().operation.as_deref(), Some(sgd_core::CHERRY_PICK_IN_PROGRESS));
    let current_state = git.read_cherry_pick_state(&location).unwrap().unwrap();
    assert_eq!(
        (
            current_state.pick_head.as_deref(),
            current_state.position(),
            current_state.total(),
            current_state.original_head.as_deref()
        ),
        (Some(edit_a.as_str()), 2, 3, Some(original.as_str()))
    );

    sandbox.write(&repo, "f.txt", &format!("a main and feature\n{LINES_FROM_B}z\n"));
    g(&repo, &["add", "f.txt"]);
    let continued = git.continue_cherry_pick(&location, None, &Cancel::new()).unwrap();

    assert!(continued.completed(), "{}", continued.message);
    assert_eq!(lines_of(&g(&repo, &["rev-list", "--reverse", &format!("{original}..HEAD")])), continued.created);
    assert_eq!(continued.created.len(), 3);
    assert_eq!(log_subjects(&repo, 4), ["Add g.txt", "Edit line a", "Add line d", "Main edits line a"]);
    assert_eq!(
        g(&repo, &["log", "-1", "--format=%B", "HEAD~1"]),
        format!("Edit line a\n\n(cherry picked from commit {edit_a})")
    );
    assert_eq!(read(&repo.join("f.txt")), format!("a main and feature\n{LINES_FROM_B}z\n"));
    assert_eq!(status(&repo), "");
    assert!(!in_progress(&repo));
}

#[test]
fn continue_with_conflicts_left_fails_and_keeps_the_state() {
    let sandbox = Sandbox::new("continue_with_conflicts_left_fails_and_keeps_the_state");
    let repo = sandbox.init("repo");
    let (_, edit_a, _) = diverged(&sandbox, &repo);
    let (git, location) = open(&repo);
    assert_eq!(picks(&git, &location, &[&edit_a], CherryPickOptions::default()).stop, Some(CherryPickStop::Conflicts));

    let error = git.continue_cherry_pick(&location, None, &Cancel::new()).unwrap_err();
    assert!(error.downcast_ref::<GitError>().is_some(), "{error:?}");
    assert_eq!(git.read_cherry_pick_state(&location).unwrap().unwrap().pick_head.as_deref(), Some(edit_a.as_str()));
}

#[test]
fn skip_drops_the_stopped_commit_and_picks_the_rest() {
    let sandbox = Sandbox::new("skip_drops_the_stopped_commit_and_picks_the_rest");
    let repo = sandbox.init("repo");
    let (add_d, edit_a, add_g) = diverged(&sandbox, &repo);
    let (git, location) = open(&repo);
    let stopped = picks(&git, &location, &[&add_d, &edit_a, &add_g], CherryPickOptions::default());
    assert_eq!(stopped.stop, Some(CherryPickStop::Conflicts));

    let skipped = git.skip_cherry_pick(&location, None, &Cancel::new()).unwrap();

    assert!(skipped.completed(), "{}", skipped.message);
    assert_eq!(log_subjects(&repo, 3), ["Add g.txt", "Add line d", "Main edits line a"]);
    assert_eq!(status(&repo), "");
    assert!(!in_progress(&repo));
}

#[test]
fn abort_returns_the_branch_to_where_it_was() {
    let sandbox = Sandbox::new("abort_returns_the_branch_to_where_it_was");
    let repo = sandbox.init("repo");
    let (add_d, edit_a, add_g) = diverged(&sandbox, &repo);
    let original = g(&repo, &["rev-parse", "HEAD"]);
    let (git, location) = open(&repo);
    let stopped = picks(&git, &location, &[&add_d, &edit_a, &add_g], CherryPickOptions::default());
    assert_eq!(stopped.stop, Some(CherryPickStop::Conflicts));

    git.abort_cherry_pick(&location, None, &Cancel::new()).unwrap();

    assert_eq!(g(&repo, &["rev-parse", "HEAD"]), original);
    assert_eq!(status(&repo), "");
    assert!(!in_progress(&repo));
    assert!(git.skip_cherry_pick(&location, None, &Cancel::new()).unwrap_err().downcast_ref::<GitError>().is_some());
}

#[test]
fn taking_a_side_resolves_and_stages_the_path_and_a_deleted_side_stages_the_deletion() {
    use sgd_core::ConflictSide;

    let sandbox = Sandbox::new("taking_a_side_resolves_and_stages_the_path");
    let repo = sandbox.init("repo");
    let (_, edit_a, _) = diverged(&sandbox, &repo);
    g(&repo, &["switch", "--quiet", "-c", "remover", "feature~2"]);
    g(&repo, &["rm", "--quiet", "f.txt"]);
    let removal = sandbox.commit(&repo, "Remove f.txt");
    g(&repo, &["switch", "--quiet", "main"]);
    let (git, location) = open(&repo);
    let take = |side: ConflictSide| git.take_conflict_side(&location, "f.txt", side, &Cancel::new());

    assert_eq!(picks(&git, &location, &[&edit_a], CherryPickOptions::default()).stop, Some(CherryPickStop::Conflicts));
    take(ConflictSide::Theirs).unwrap();
    assert_eq!(status(&repo), "M  f.txt");
    assert_eq!(read(&repo.join("f.txt")), format!("a feature\n{LINES_FROM_B}z\n"));
    git.abort_cherry_pick(&location, None, &Cancel::new()).unwrap();

    // Deleted on the picked side, modified here: keeping this side keeps main's file (the commit becomes empty) and
    // taking the picked side's version deletes it.
    assert_eq!(picks(&git, &location, &[&removal], CherryPickOptions::default()).stop, Some(CherryPickStop::Conflicts));
    take(ConflictSide::Ours).unwrap();
    assert_eq!((status(&repo), repo.join("f.txt").exists()), (String::new(), true));
    git.abort_cherry_pick(&location, None, &Cancel::new()).unwrap();
    assert_eq!(picks(&git, &location, &[&removal], CherryPickOptions::default()).stop, Some(CherryPickStop::Conflicts));
    take(ConflictSide::Theirs).unwrap();
    assert_eq!((status(&repo), repo.join("f.txt").exists()), ("D  f.txt".to_string(), false));
    assert!(take(ConflictSide::Ours).is_err());
}

#[test]
fn a_commit_whose_change_is_already_there_stops_as_empty_and_skip_goes_on() {
    let sandbox = Sandbox::new("a_commit_whose_change_is_already_there_stops_as_empty_and_skip_goes_on");
    let repo = sandbox.init("repo");
    let (add_d, _, add_g) = diverged(&sandbox, &repo);
    let (git, location) = open(&repo);
    assert!(picks(&git, &location, &[&add_d], CherryPickOptions::default()).completed());

    // The same change again, then one that still applies: Git stops on the first ("is now empty").
    let result = picks(&git, &location, &[&add_d, &add_g], CherryPickOptions::default());

    assert_eq!(result.stop, Some(CherryPickStop::Empty));
    assert!(result.message.contains("The previous cherry-pick is now empty"), "{}", result.message);
    let state = result.state.as_ref().unwrap();
    assert_eq!((state.pick_head.as_deref(), state.position(), state.total()), (Some(add_d.as_str()), 1, 2));
    assert!(git.skip_cherry_pick(&location, None, &Cancel::new()).unwrap().completed());
    assert_eq!(log_subjects(&repo, 3), ["Add g.txt", "Add line d", "Main edits line a"]);
    assert!(!in_progress(&repo));
}

#[test]
fn a_merge_commit_is_applied_against_the_chosen_parent_also_beside_an_ordinary_commit() {
    let sandbox = Sandbox::new("a_merge_commit_is_applied_against_the_chosen_parent_also_beside_an_ordinary_commit");
    let repo = sandbox.init("repo");
    let (merge, add_y) = with_merge(&sandbox, &repo);
    let (git, location) = open_on_the_route(&repo);

    let options = CherryPickOptions { mainline: Some(1), ..Default::default() };
    let result = picks(&git, &location, &[&merge, &add_y], options);

    assert!(result.completed(), "{}", result.message);
    assert_eq!(log_subjects(&repo, 3), ["Add y.txt", "Merge side", "Base"]);
    // Against parent 1 the merge brings side's change; the copy is an ordinary commit.
    assert!(repo.join("side.txt").exists());
    assert_eq!(g(&repo, &["log", "-1", "--format=%P", "HEAD~1"]).split(' ').count(), 1);
}

#[test]
fn a_merge_commit_without_a_parent_is_refused_and_leaves_nothing_in_progress() {
    let sandbox = Sandbox::new("a_merge_commit_without_a_parent_is_refused_and_leaves_nothing_in_progress");
    let repo = sandbox.init("repo");
    let (merge, add_y) = with_merge(&sandbox, &repo);
    let head = g(&repo, &["rev-parse", "HEAD"]);
    let (git, location) = open_on_the_route(&repo);
    let start = |commits: &[&str]| {
        let commits: Vec<String> = commits.iter().map(|c| c.to_string()).collect();
        git.cherry_pick(&location, &commits, &CherryPickOptions::default(), None, &Cancel::new()).unwrap_err()
    };

    let single = start(&[&merge]);
    assert!(single.to_string().contains("is a merge but no -m option was given"), "{single}");
    // First in a sequence: Git refuses before the first commit and leaves an empty sequence, which Core removes.
    let first = start(&[&merge, &add_y]);
    assert!(first.to_string().contains("is a merge but no -m option was given"), "{first}");
    assert_eq!((g(&repo, &["rev-parse", "HEAD"]), in_progress(&repo)), (head, false));
    assert_eq!(git.status(&location).unwrap().operation, None);
}

#[test]
fn a_sequence_that_stops_before_a_merge_without_a_parent_is_read_as_in_progress_and_skip_goes_on() {
    let sandbox =
        Sandbox::new("a_sequence_that_stops_before_a_merge_without_a_parent_is_read_as_in_progress_and_skip_goes_on");
    let repo = sandbox.init("repo");
    let (merge, add_y) = with_merge(&sandbox, &repo);
    let head = g(&repo, &["rev-parse", "HEAD"]);
    let (git, location) = open_on_the_route(&repo);
    let other_work = g(&repo, &["rev-parse", "other~2"]);

    let result = picks(&git, &location, &[&other_work, &merge, &add_y], CherryPickOptions::default());

    assert_eq!(result.stop, Some(CherryPickStop::Other));
    assert!(result.message.contains("is a merge but no -m option was given"), "{}", result.message);
    let state = result.state.as_ref().unwrap();
    assert_eq!(state.pick_head, None);
    assert_eq!(state.current.as_ref().unwrap().id, merge);
    assert_eq!(state.original_head.as_deref(), Some(head.as_str()));
    assert_eq!(state.applied.len(), 1);
    assert_eq!(state.applied[0].subject, "Other work");
    assert_eq!((state.position(), state.total()), (2, 3));
    assert_eq!(git.status(&location).unwrap().operation.as_deref(), Some(sgd_core::CHERRY_PICK_IN_PROGRESS));

    assert!(git.skip_cherry_pick(&location, None, &Cancel::new()).unwrap().completed());
    assert_eq!(log_subjects(&repo, 3), ["Add y.txt", "Other work", "Base"]);
}

#[test]
fn staged_changes_refuse_the_start_and_stay_as_they_were() {
    let sandbox = Sandbox::new("staged_changes_refuse_the_start_and_stay_as_they_were");
    let repo = sandbox.init("repo");
    let (add_d, _, add_g) = diverged(&sandbox, &repo);
    sandbox.write(&repo, "staged.txt", "staged\n");
    g(&repo, &["add", "staged.txt"]);
    let head = g(&repo, &["rev-parse", "HEAD"]);
    let (git, location) = open(&repo);

    let commits = [add_d, add_g];
    let refused =
        git.cherry_pick(&location, &commits, &CherryPickOptions::default(), None, &Cancel::new()).unwrap_err();

    assert!(refused.to_string().contains("your local changes would be overwritten by cherry-pick"), "{refused}");
    assert_eq!(
        (g(&repo, &["rev-parse", "HEAD"]), status(&repo), in_progress(&repo)),
        (head, "A  staged.txt".to_string(), false)
    );
}

#[test]
fn an_untracked_file_in_the_way_refuses_the_start_and_names_it() {
    let sandbox = Sandbox::new("an_untracked_file_in_the_way_refuses_the_start_and_names_it");
    let repo = sandbox.init("repo");
    let (_, _, add_g) = diverged(&sandbox, &repo);
    sandbox.write(&repo, "g.txt", "mine\n");
    let (git, location) = open(&repo);

    let refused =
        git.cherry_pick(&location, &[add_g], &CherryPickOptions::default(), None, &Cancel::new()).unwrap_err();

    assert!(refused.to_string().contains("would be overwritten"), "{refused}");
    assert!(refused.to_string().contains("\tg.txt"), "{refused}");
    assert_eq!((status(&repo), read(&repo.join("g.txt"))), ("?? g.txt".to_string(), "mine\n".to_string()));
    assert!(!in_progress(&repo));
}

#[test]
fn a_cherry_pick_started_in_a_terminal_is_read_from_its_state_files() {
    let sandbox = Sandbox::new("a_cherry_pick_started_in_a_terminal_is_read_from_its_state_files");
    let repo = sandbox.init("repo");
    let (add_d, edit_a, add_g) = diverged(&sandbox, &repo);
    let (git, location) = open(&repo);
    assert!(git.read_cherry_pick_state(&location).unwrap().is_none());

    // Single commit: no sequencer, only CHERRY_PICK_HEAD (and MERGE_MSG with the -x line).
    assert!(fails(&repo, &["cherry-pick", "-x", &edit_a]));
    let single = git.read_cherry_pick_state(&location).unwrap().unwrap();
    assert_eq!(
        (
            single.pick_head.as_deref(),
            single.current.as_ref().unwrap().subject.as_str(),
            single.is_sequence(),
            single.record_origin,
            single.position(),
            single.total()
        ),
        (Some(edit_a.as_str()), "Edit line a", false, true, 1, 1)
    );
    g(&repo, &["cherry-pick", "--abort"]);

    // Without -x, a sequence: the options file says so.
    assert!(fails(&repo, &["cherry-pick", &add_d, &edit_a, &add_g]));
    let sequence = git.read_cherry_pick_state(&location).unwrap().unwrap();
    assert_eq!(
        (
            sequence.pick_head.as_deref(),
            sequence.is_sequence(),
            sequence.record_origin,
            sequence.position(),
            sequence.total()
        ),
        (Some(edit_a.as_str()), true, false, 2, 3)
    );
    git.abort_cherry_pick(&location, None, &Cancel::new()).unwrap();
    assert!(git.read_cherry_pick_state(&location).unwrap().is_none());
}

#[test]
fn a_revert_is_not_a_cherry_pick() {
    let sandbox = Sandbox::new("a_revert_is_not_a_cherry_pick");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "f.txt", "one\n");
    sandbox.commit(&repo, "One");
    sandbox.write(&repo, "f.txt", "two\n");
    let two = sandbox.commit(&repo, "Two");
    sandbox.write(&repo, "f.txt", "three\n");
    let three = sandbox.commit(&repo, "Three");
    let (git, location) = open(&repo);

    // Reverting "Two" under "Three" conflicts and leaves REVERT_HEAD and a revert sequence.
    assert!(fails(&repo, &["revert", "--no-edit", &two, &three]));
    assert!(git.read_cherry_pick_state(&location).unwrap().is_none());
    assert_eq!(git.status(&location).unwrap().operation.as_deref(), Some("Revert in progress"));
    g(&repo, &["revert", "--abort"]);
}

#[test]
fn missing_commits_leave_out_those_head_has_also_as_an_earlier_cherry_pick() {
    let sandbox = Sandbox::new("missing_commits_leave_out_those_head_has_also_as_an_earlier_cherry_pick");
    let repo = sandbox.init("repo");
    let (add_d, edit_a, add_g) = diverged(&sandbox, &repo);
    let (git, location) = open(&repo);
    assert!(picks(&git, &location, &[&add_d], CherryPickOptions::default()).completed());
    let head = g(&repo, &["rev-parse", "HEAD"]);
    let tip = g(&repo, &["rev-parse", "feature"]);
    let none = Cancel::new();

    let missing = git.list_missing_commits(&location, Some(&head), &tip, &none).unwrap();

    assert!(missing.complete);
    assert_eq!(missing.missing, HashSet::from([edit_a, add_g]));
    assert!(git.list_missing_commits(&location, Some(&head), &head, &none).unwrap().missing.is_empty());
    // Without a HEAD every commit of the tip is missing (the base included).
    assert_eq!(git.list_missing_commits(&location, None, &tip, &none).unwrap().missing.len(), 4);
}

#[test]
fn a_cancelled_listing_of_missing_commits_is_a_cancellation() {
    let sandbox = Sandbox::new("a_cancelled_listing_of_missing_commits_is_a_cancellation");
    let repo = sandbox.init("repo");
    let (_, _, _) = diverged(&sandbox, &repo);
    let (git, location) = open(&repo);
    let tip = g(&repo, &["rev-parse", "feature"]);
    let cancel = Cancel::new();
    cancel.cancel();
    let error = git.list_missing_commits(&location, None, &tip, &cancel).unwrap_err();
    assert!(sgd_core::is_cancelled(&error));
}

#[test]
fn branch_tips_list_local_branches_first_and_leave_out_symbolic_references() {
    let sandbox = Sandbox::new("branch_tips_list_local_branches_first_and_leave_out_symbolic_references");
    let origin = sandbox.init("origin");
    sandbox.write(&origin, "a.txt", "a\n");
    let first = sandbox.commit(&origin, "First");
    g(&origin, &["branch", "release"]);
    let clone = sandbox.path(&["clone"]);
    g(&sandbox.root, &["clone", "--quiet", origin.to_str().unwrap(), clone.to_str().unwrap()]);
    g(&clone, &["switch", "--quiet", "-c", "topic"]);
    let (git, location) = open(&clone);

    let tips = git.list_branch_tips(&location).unwrap();

    let named: Vec<(&str, bool)> = tips.iter().map(|tip| (tip.name.as_str(), tip.is_remote)).collect();
    assert_eq!(named, [("main", false), ("topic", false), ("origin/main", true), ("origin/release", true)]);
    assert!(tips.iter().all(|tip| tip.tip == first));
    let topic = tips.iter().find(|tip| tip.name == "topic").unwrap();
    assert_eq!(topic.worktree_path.as_deref(), Some(sgd_core_full_path(&clone).as_path()));
    assert_eq!(tips.last().unwrap().reference, "refs/remotes/origin/release");
}

/// The path as Git prints it: the temporary folder may be given in its short (8.3) form on Windows, which Git expands.
fn sgd_core_full_path(path: &Path) -> std::path::PathBuf {
    let resolved = std::fs::canonicalize(path).unwrap();
    let text = resolved.to_string_lossy();
    std::path::PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text).to_string())
}
