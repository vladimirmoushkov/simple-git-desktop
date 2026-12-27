//! Port of `SyncCardTests.cs`: `SyncCardRulesTests`, `SyncCardTimingTests` and `SyncCardReadsTests`.
//!
//! Left out of the timing tests: `A_slow_read_says_reading_after_150_ms_and_the_rows_replace_it`, the cancelled first
//! read of `A_refresh_reads_again_only_while_open_and_the_latest_read_wins` and the in-flight half of
//! `Another_checkout_never_shows_the_previous_rows…`. They hold a read open with a task completion source; the test
//! executor runs a background task on the test thread, so a read that waits would block the pump. Their rules
//! (the reading note, the generation and the cancel token) are the view model's own code paths, exercised by the
//! reader's immediate answers here and by the app's `--selfcheck` once the views exist. The scripted reader answers at
//! once and records what it was asked.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Duration as TimeDelta, TimeZone, Utc};
use gpui::{AppContext as _, Entity, TestAppContext};
use sgd_core::{Commit, Git, GitCommitRange, GitSyncTips, RepositoryLocation, RepositoryStatus};
use sgd_workspace::formatting::RelativeTimeFormatter;
use sgd_workspace::header::{
    SyncCardData, SyncCardKind, SyncCardNeeds, SyncCardReads, SyncCardRowKind, SyncCardRules, SyncRules, SyncState,
    SyncVerb,
};
use sgd_workspace::shell::{SyncCardReader, SyncCardViewModel};
use sgd_workspace::workflow::WorkspaceSession;

use common::{Harness, Sandbox, drain};

fn origin() -> Vec<String> {
    vec!["origin".to_string()]
}

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 7, 12, 0, 0).unwrap()
}

/// C#: `Status(ahead, behind, upstream = "origin/feature/x", branch = "feature/x", head, operation)`.
fn status(ahead: u32, behind: u32) -> RepositoryStatus {
    RepositoryStatus {
        head: Some("0123456789012345678901234567890123456789".into()),
        branch: Some("feature/x".into()),
        upstream: Some("origin/feature/x".into()),
        ahead,
        behind,
        ..RepositoryStatus::default()
    }
}

fn unpublished(mut status: RepositoryStatus) -> RepositoryStatus {
    status.upstream = None;
    status
}

fn commit(index: usize, author: &str, age: TimeDelta) -> Commit {
    let mut id = format!("a1b2c3d{index}");
    while id.len() < 40 {
        id.push('0');
    }
    Commit {
        id,
        parents: Vec::new(),
        author: author.into(),
        date: (now() - age).to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        subject: format!("Change {index}"),
    }
}

fn range(count: usize, author: &str) -> GitCommitRange {
    GitCommitRange {
        head: Some("h".into()),
        upstream: Some("u".into()),
        commits: (0..count.min(SyncCardRules::ROW_LIMIT))
            .map(|index| commit(index, author, TimeDelta::hours(3)))
            .collect(),
        count,
    }
}

fn build(
    status: &RepositoryStatus,
    data: Option<&SyncCardData>,
    remotes: Option<&[String]>,
    is_worktree: bool,
    show_reading: bool,
    failed: bool,
) -> sgd_workspace::header::SyncCardContent {
    let remotes = remotes.map(|r| r.to_vec()).unwrap_or_else(origin);
    let state = SyncRules::compute(Some(status), is_worktree, Some(&remotes));
    SyncCardRules::build(&state, Some(status), is_worktree, data, show_reading, failed, now())
}

fn simple(status: &RepositoryStatus, data: Option<&SyncCardData>) -> sgd_workspace::header::SyncCardContent {
    build(status, data, None, true, false, false)
}

fn data(outgoing: Option<GitCommitRange>, incoming: Option<GitCommitRange>) -> SyncCardData {
    SyncCardData { outgoing, incoming, ..SyncCardData::default() }
}

// ---------------------------------------------------------------------------------------------- rules

#[test]
fn headers_count_in_singular_and_plural() {
    for (count, push, pull, unpublished) in [
        (1, "1 commit to push to origin/feature/x", "1 commit on origin/feature/x", "1 commit not on any remote"),
        (2, "2 commits to push to origin/feature/x", "2 commits on origin/feature/x", "2 commits not on any remote"),
        (
            1200,
            "1,200 commits to push to origin/feature/x",
            "1,200 commits on origin/feature/x",
            "1,200 commits not on any remote",
        ),
    ] {
        assert_eq!(SyncCardRules::to_push(count, "origin/feature/x"), push);
        assert_eq!(SyncCardRules::to_pull(count, "origin/feature/x"), pull);
        assert_eq!(SyncCardRules::not_on_any_remote(Some(count)), unpublished);
        let more = if count == 1200 { "and 1,200 more".to_string() } else { format!("and {count} more") };
        assert_eq!(SyncCardRules::more(count), more);
    }
}

#[test]
fn the_card_follows_the_verb() {
    struct Case(u32, u32, Option<&'static str>, Option<&'static str>, Option<&'static str>, SyncCardKind);
    for Case(ahead, behind, upstream, branch, operation, kind) in [
        Case(1, 0, Some("origin/main"), Some("main"), None, SyncCardKind::Ahead),
        Case(0, 3, Some("origin/main"), Some("main"), None, SyncCardKind::Behind),
        Case(2, 3, Some("origin/main"), Some("main"), None, SyncCardKind::Diverged),
        Case(0, 0, Some("origin/main"), Some("main"), None, SyncCardKind::UpToDate),
        Case(0, 0, None, Some("main"), None, SyncCardKind::Publish),
        Case(0, 0, None, None, None, SyncCardKind::Message),
        Case(2, 3, Some("origin/main"), Some("main"), Some("Merge in progress"), SyncCardKind::Message),
    ] {
        let mut value = status(ahead, behind);
        value.upstream = upstream.map(String::from);
        value.branch = branch.map(String::from);
        value.operation = operation.map(String::from);
        assert_eq!(SyncRules::compute(Some(&value), true, Some(&origin())).card, kind, "{ahead} {behind} {upstream:?}");
    }
}

#[test]
fn ahead_lists_up_to_six_commits_with_id_and_age_and_counts_the_rest() {
    let content = simple(&status(10, 0), Some(&data(Some(range(10, "Alex Morgan")), None)));
    assert_eq!(content.sections.len(), 1);
    let section = &content.sections[0];
    assert_eq!(section.icon, "IconArrowUp");
    assert_eq!(section.header, "10 commits to push to origin/feature/x");
    // Shown as the lead and the upstream's name, which trims in the middle.
    assert_eq!(
        (section.lead(), section.name.as_deref(), section.has_name()),
        ("10 commits to push to", Some("origin/feature/x"), true)
    );
    assert_eq!(section.rows.len(), 7);
    assert!(section.rows.iter().take(6).all(|row| row.kind == SyncCardRowKind::Commit));
    assert_eq!(section.rows[0].text, "Change 0");
    assert_eq!(section.rows[0].short_id.as_deref(), Some("a1b2c3d"));
    assert_eq!(section.rows[0].author_part(), "");
    assert_eq!(section.rows[0].age_part(), " · 3 h");
    assert_eq!(section.rows[6].kind, SyncCardRowKind::More);
    assert_eq!(section.rows[6].text, "and 4 more");
    assert_eq!(content.footer, None);

    let two = simple(&status(2, 0), Some(&data(Some(range(2, "Alex Morgan")), None)));
    assert_eq!(two.sections[0].rows.len(), 2);
    assert!(!two.sections[0].rows.iter().any(|row| row.is_more()));
}

#[test]
fn behind_names_the_authors_of_the_commits_to_pull() {
    let content = simple(&status(0, 3), Some(&data(None, Some(range(3, "Mira Okafor")))));
    assert_eq!(content.sections.len(), 1);
    let section = &content.sections[0];
    assert_eq!(section.icon, "IconArrowDown");
    assert_eq!(section.header, "3 commits on origin/feature/x");
    assert_eq!(section.rows[0].author_part(), "Mira Okafor · ");
    assert_eq!(section.rows[0].to_string(), "Change 0, Mira Okafor · a1b2c3d · 3 h");
    let one = simple(&status(0, 1), Some(&data(None, Some(range(1, "Alex Morgan")))));
    assert_eq!(one.sections[0].header, "1 commit on origin/feature/x");
}

#[test]
fn diverged_shows_pull_first_and_says_what_the_resolve_verb_does() {
    let value = status(2, 3);
    let state = SyncRules::compute(Some(&value), true, Some(&origin()));
    let content = simple(&value, Some(&data(Some(range(2, "Alex Morgan")), Some(range(3, "Mira Okafor")))));
    let headers: Vec<&str> = content.sections.iter().map(|section| section.header.as_str()).collect();
    assert_eq!(headers, ["3 commits on origin/feature/x", "2 commits to push to origin/feature/x"]);
    assert!(content.sections[0].is_first);
    assert!(content.sections[1].has_separator());
    assert_eq!(content.footer.as_deref(), Some(SyncCardRules::DIVERGED_ADVICE));
    // The footer agrees with the button: Resolve opens a terminal, and Pull cannot fast-forward a diverged branch.
    assert_eq!(state.verb, SyncVerb::Resolve);
    assert!(!state.can_pull());
    assert!(state.pull_blocked.as_deref().unwrap().contains("cannot be fast-forwarded"));
    let footer = content.footer.unwrap();
    assert!(!footer.contains("Pull first"));
    assert!(footer.contains("terminal"));
}

#[test]
fn up_to_date_says_when_the_repository_last_fetched() {
    let mut value = status(0, 0);
    value.upstream = Some("origin/main".into());
    value.branch = Some("main".into());
    let tips = GitSyncTips { head: Some("h".into()), upstream: Some("u".into()) };
    let fetched = |at: Option<DateTime<Utc>>, tips: Option<GitSyncTips>| SyncCardData {
        fetched_at: at,
        tips,
        ..SyncCardData::default()
    };
    let content = simple(&value, Some(&fetched(Some(now() - TimeDelta::minutes(12)), Some(tips.clone()))));
    assert!(content.sections.is_empty());
    assert_eq!(content.line.as_deref(), Some("Up to date with origin/main"));
    assert_eq!(content.detail.as_deref(), Some("Fetched 12 min ago"));
    assert_eq!(
        simple(&value, Some(&fetched(Some(now() - TimeDelta::seconds(20)), Some(tips.clone())))).detail.as_deref(),
        Some("Fetched just now")
    );
    assert_eq!(
        simple(&value, Some(&fetched(Some(now() - TimeDelta::minutes(210)), Some(tips.clone())))).detail.as_deref(),
        Some("Fetched 3 h ago")
    );
    assert_eq!(simple(&value, Some(&fetched(None, Some(tips.clone())))).detail.as_deref(), Some("Not fetched yet"));
    // Before the read the detail keeps its line, empty.
    assert_eq!(simple(&value, None).detail.as_deref(), Some(""));
    // The upstream's ref is gone: not "up to date".
    let gone = GitSyncTips { upstream: None, ..tips };
    assert_eq!(simple(&value, Some(&fetched(None, Some(gone)))).line.as_deref(), Some("origin/main is gone"));
}

#[test]
fn publish_counts_the_commits_no_remote_has() {
    let value = unpublished(status(0, 0));
    let state = SyncRules::compute(Some(&value), true, Some(&origin()));
    assert_eq!(state.verb, SyncVerb::Publish);
    assert_eq!(state.counts, "");
    let none_upstream = GitCommitRange { upstream: None, ..range(3, "Alex Morgan") };
    let with = SyncCardData { unpublished: Some(none_upstream), ..SyncCardData::default() };
    assert_eq!(simple(&value, Some(&with)).sections[0].header, "3 commits not on any remote");
    let nothing = SyncCardData { unpublished: Some(GitCommitRange::default()), ..SyncCardData::default() };
    assert_eq!(simple(&value, Some(&nothing)).sections[0].header, "Every commit is on a remote");
    let before = simple(&value, None);
    assert_eq!(before.sections.len(), 1);
    assert_eq!(before.sections[0].header, "Commits not on any remote");
    assert_eq!((before.sections[0].lead(), before.sections[0].has_name()), ("Commits not on any remote", false));
}

#[test]
fn other_states_show_one_line_in_the_tooltip_words() {
    let line = |content: sgd_workspace::header::SyncCardContent| content.line;
    assert_eq!(
        line(build(&unpublished(status(0, 0)), None, Some(&[]), true, false, false)).as_deref(),
        Some("Add a remote to publish this repository")
    );
    let pending_status = unpublished(status(0, 0));
    let pending_state = SyncRules::compute(Some(&pending_status), true, None);
    assert_eq!(
        SyncCardRules::build(&pending_state, Some(&pending_status), true, None, false, false, now()).line.as_deref(),
        Some(SyncRules::READING_REMOTES)
    );
    let mut detached = unpublished(status(0, 0));
    detached.branch = None;
    assert_eq!(line(simple(&detached, None)).as_deref(), Some("Detached HEAD"));
    assert_eq!(line(build(&detached, None, None, false, false, false)).as_deref(), Some("Bare repository"));
    let mut merging = status(1, 1);
    merging.operation = Some("Merge in progress".into());
    assert_eq!(line(simple(&merging, None)).as_deref(), Some("Merge in progress. Commit to finish the merge"));
    merging.changes.push(sgd_core::Change {
        path: "a.txt".into(),
        old_path: None,
        index_code: 'U',
        worktree_code: 'U',
        is_untracked: false,
        is_unmerged: true,
        is_submodule: false,
        changed_inside: false,
        commit_moved: false,
        head_object: None,
        index_object: None,
    });
    assert_eq!(line(simple(&merging, None)).as_deref(), Some("Merge in progress. Resolve, then commit"));
    let mut empty = unpublished(status(0, 0));
    empty.head = None;
    assert_eq!(line(simple(&empty, None)).as_deref(), Some("This branch has no commits yet"));
    for content in [simple(&detached, None), build(&unpublished(status(0, 0)), None, Some(&[]), true, false, false)] {
        assert_eq!(content.kind, SyncCardKind::Message);
        assert!(content.sections.is_empty());
        assert_eq!(content.detail, None);
    }
}

#[test]
fn while_reading_the_rows_keep_their_height_and_a_failed_read_is_one_line() {
    let waiting = simple(&status(9, 0), None);
    assert_eq!(waiting.sections.len(), 1);
    assert_eq!(waiting.sections[0].rows.len(), 7);
    assert!(waiting.sections[0].rows.iter().take(6).all(|row| row.kind == SyncCardRowKind::Blank));
    assert!(waiting.sections[0].rows[6].is_more());
    let reading = build(&status(2, 0), None, None, true, true, false);
    let kinds: Vec<SyncCardRowKind> = reading.sections[0].rows.iter().map(|row| row.kind).collect();
    assert_eq!(kinds, [SyncCardRowKind::Note, SyncCardRowKind::Blank]);
    assert_eq!(reading.sections[0].rows[0].text, "Reading commits…");

    let both = data(Some(range(2, "Alex Morgan")), Some(range(3, "Alex Morgan")));
    let failed = build(&status(2, 3), Some(&both), None, true, false, true);
    let texts: Vec<&str> =
        failed.sections.iter().flat_map(|section| section.rows.iter()).map(|row| row.text.as_str()).collect();
    assert_eq!(texts, [SyncCardRules::READ_FAILED]);
    assert_eq!(failed.sections.len(), 2);
}

#[test]
fn the_summary_says_what_the_card_says() {
    let summary =
        |value: &RepositoryStatus, remotes: &[String]| SyncRules::compute(Some(value), true, Some(remotes)).summary;
    let remotes = origin();
    assert_eq!(summary(&status(2, 3), &remotes), "2 commits to push, 3 to pull from origin/feature/x");
    assert_eq!(summary(&status(1, 1), &remotes), "1 commit to push, 1 to pull from origin/feature/x");
    assert_eq!(summary(&status(1, 0), &remotes), "1 commit to push to origin/feature/x");
    assert_eq!(summary(&status(0, 3), &remotes), "3 commits to pull from origin/feature/x");
    assert_eq!(summary(&status(0, 0), &remotes), "Up to date with origin/feature/x");
    assert_eq!(summary(&unpublished(status(0, 0)), &remotes), "Publish feature/x to a remote and track it");
    let mut detached = unpublished(status(0, 0));
    detached.branch = None;
    assert_eq!(summary(&detached, &remotes), "Detached HEAD");
    assert_eq!(summary(&unpublished(status(0, 0)), &[]), "Add a remote to publish this repository");
    assert_eq!(SyncRules::compute(None, true, Some(&remotes)).summary, "");
}

#[test]
fn ages_are_short() {
    for (seconds, expected) in [
        (20, "just now"),
        (60 * 12, "12 min"),
        (3600 * 3, "3 h"),
        (86400 * 2, "2 d"),
        (86400 * 65, "2 mo"),
        (86400 * 800, "2 y"),
    ] {
        assert_eq!(RelativeTimeFormatter::short(TimeDelta::seconds(seconds)), expected);
    }
}

// ---------------------------------------------------------------------------------------------- timing

/// C#: `SyncCardTimingTests`: a card with a scripted reader and a session that needs no repository.
struct Card {
    card: Entity<SyncCardViewModel>,
    reads: Arc<Mutex<Vec<SyncCardNeeds>>>,
    answer: Arc<Mutex<Result<SyncCardData, String>>>,
    git: Git,
    _harness: Harness,
    _sandbox: Sandbox,
}

fn card_status(ahead: u32, behind: u32) -> RepositoryStatus {
    status(ahead, behind)
}

fn outgoing(count: usize) -> SyncCardData {
    SyncCardData {
        outgoing: Some(GitCommitRange {
            head: Some("0123456789012345678901234567890123456789".into()),
            upstream: Some("u".into()),
            commits: (0..count)
                .map(|index| Commit {
                    id: format!("{index}").chars().chain(std::iter::repeat('b')).take(40).collect(),
                    parents: Vec::new(),
                    author: "Alex Morgan".into(),
                    date: "2026-12-05T09:00:00Z".into(),
                    subject: format!("Local {index}"),
                })
                .collect(),
            count,
        }),
        tips: Some(GitSyncTips {
            head: Some("0123456789012345678901234567890123456789".into()),
            upstream: Some("u".into()),
        }),
        ..SyncCardData::default()
    }
}

impl Card {
    fn new(cx: &mut TestAppContext) -> Card {
        let sandbox = Sandbox::new("card");
        let repository = sandbox.repository("card", &[("a.txt", "a\n")]);
        let harness = Harness::open(cx, &repository);
        let controller = harness.controller.clone();
        let reads = Arc::new(Mutex::new(Vec::new()));
        let answer: Arc<Mutex<Result<SyncCardData, String>>> = Arc::new(Mutex::new(Ok(outgoing(2))));
        let reader: SyncCardReader = {
            let (reads, answer) = (reads.clone(), answer.clone());
            Arc::new(move |_, _, needs, _, _| {
                reads.lock().unwrap().push(needs);
                answer.lock().unwrap().clone().map_err(|message: String| anyhow::anyhow!(message))
            })
        };
        let card = cx.new(|_| SyncCardViewModel::new(controller, Some(reader)));
        let this = Card { card, reads, answer, git: common::git(), _harness: harness, _sandbox: sandbox };
        this.update(cx, 2, 0, "C:\\r");
        this
    }

    fn session(&self, ahead: u32, behind: u32, folder: &str) -> Rc<WorkspaceSession> {
        let location = RepositoryLocation {
            common_directory: format!("{folder}/.git").into(),
            git_directory: format!("{folder}/.git").into(),
            worktree_path: Some(folder.into()),
            is_bare: false,
        };
        Rc::new(WorkspaceSession {
            git: self.git.clone(),
            location,
            status: card_status(ahead, behind),
            repository_name: "r".into(),
            worktree_name: "r".into(),
            branch_name: "feature/x".into(),
            main_path: folder.into(),
            superproject: None,
        })
    }

    fn state(ahead: u32, behind: u32) -> SyncState {
        SyncRules::compute(Some(&card_status(ahead, behind)), true, Some(&origin()))
    }

    fn update(&self, cx: &mut TestAppContext, ahead: u32, behind: u32, folder: &str) {
        let (session, state) = (self.session(ahead, behind, folder), Self::state(ahead, behind));
        self.card.update(cx, |card, cx| card.update(Some(session), state, cx));
    }

    fn read_count(&self) -> usize {
        self.reads.lock().unwrap().len()
    }

    fn is_open(&self, cx: &mut TestAppContext) -> bool {
        self.card.read_with(cx, |card, _| card.is_open())
    }

    fn rows(&self, cx: &mut TestAppContext) -> Vec<sgd_workspace::header::SyncCardRow> {
        self.card.read_with(cx, |card, _| card.content().sections[0].rows.clone())
    }

    fn header(&self, cx: &mut TestAppContext) -> String {
        self.card.read_with(cx, |card, _| card.content().sections[0].header.clone())
    }

    /// C#: `Advance`.
    fn advance(&self, cx: &mut TestAppContext, milliseconds: u64) {
        cx.executor().advance_clock(Duration::from_millis(milliseconds));
        cx.run_until_parked();
    }

    /// The read starts on a worker and its answer comes back to the UI thread.
    fn settle(&self, cx: &mut TestAppContext) {
        drain(cx, 20);
        assert!(common::pump(cx, |cx| !self.card.read_with(cx, |card, _| card.is_reading())));
    }
}

use std::rc::Rc;

#[gpui::test]
fn resting_350_ms_on_the_segment_opens_it_and_leaving_both_closes_it_150_ms_later(cx: &mut TestAppContext) {
    let card = Card::new(cx);
    card.card.update(cx, |c, cx| c.pointer_entered_button(cx));
    card.advance(cx, 349);
    assert!(!card.is_open(cx));
    assert_eq!(card.read_count(), 0);
    card.advance(cx, 1);
    assert!(card.is_open(cx));
    card.settle(cx);
    assert_eq!(card.read_count(), 1);
    assert_eq!(card.reads.lock().unwrap()[0], SyncCardNeeds::OUTGOING);

    // From the segment onto the card within 150 ms: it stays.
    card.card.update(cx, |c, cx| c.pointer_exited_button(cx));
    card.advance(cx, 100);
    card.card.update(cx, |c, _| c.pointer_entered_card());
    card.advance(cx, 500);
    assert!(card.is_open(cx));
    card.card.update(cx, |c, cx| c.pointer_exited_card(cx));
    card.advance(cx, 149);
    assert!(card.is_open(cx));
    card.advance(cx, 1);
    assert!(!card.is_open(cx));
}

#[gpui::test]
fn a_short_visit_never_opens_it_and_reads_nothing(cx: &mut TestAppContext) {
    let card = Card::new(cx);
    card.card.update(cx, |c, cx| c.pointer_entered_button(cx));
    card.advance(cx, 300);
    card.card.update(cx, |c, cx| c.pointer_exited_button(cx));
    card.advance(cx, 1_000);
    assert!(!card.is_open(cx));
    card.settle(cx);
    assert_eq!(card.read_count(), 0);
}

#[gpui::test]
fn keyboard_focus_opens_it_after_600_ms_and_keeps_it_open(cx: &mut TestAppContext) {
    let card = Card::new(cx);
    card.card.update(cx, |c, cx| c.keyboard_focus_entered(cx));
    card.advance(cx, 599);
    assert!(!card.is_open(cx));
    card.advance(cx, 1);
    assert!(card.is_open(cx));
    card.advance(cx, 2_000);
    assert!(card.is_open(cx));
    card.card.update(cx, |c, cx| c.keyboard_focus_left(cx));
    card.advance(cx, 150);
    assert!(!card.is_open(cx));
}

#[gpui::test]
fn a_dismissed_card_reopens_only_after_the_pointer_left_and_came_back(cx: &mut TestAppContext) {
    let card = Card::new(cx);
    card.card.update(cx, |c, cx| c.pointer_entered_button(cx));
    card.advance(cx, 350);
    card.card.update(cx, |c, cx| c.dismiss(cx));
    assert!(!card.is_open(cx));
    card.advance(cx, 1_000);
    assert!(!card.is_open(cx));
    card.card.update(cx, |c, cx| c.pointer_exited_button(cx));
    card.card.update(cx, |c, cx| c.pointer_entered_button(cx));
    card.advance(cx, 350);
    assert!(card.is_open(cx));
}

#[gpui::test]
fn the_menu_and_the_card_are_never_open_together(cx: &mut TestAppContext) {
    let card = Card::new(cx);
    card.card.update(cx, |c, cx| c.pointer_entered_button(cx));
    card.advance(cx, 350);
    assert!(card.is_open(cx));
    card.card.update(cx, |c, cx| c.menu_opened(cx));
    assert!(!card.is_open(cx));
    card.card.update(cx, |c, cx| c.pointer_exited_button(cx));
    card.card.update(cx, |c, cx| c.pointer_entered_button(cx));
    card.advance(cx, 1_000);
    assert!(!card.is_open(cx));
    // Where the menu's overlay held the pointer, it comes back to the segment as the menu closes: no card.
    card.card.update(cx, |c, cx| c.pointer_exited_button(cx));
    card.card.update(cx, |c, cx| c.menu_closed(cx));
    card.card.update(cx, |c, cx| c.pointer_entered_button(cx));
    card.advance(cx, 1_000);
    assert!(!card.is_open(cx));
    // A later visit opens it again.
    card.card.update(cx, |c, cx| c.pointer_exited_button(cx));
    card.card.update(cx, |c, cx| c.pointer_entered_button(cx));
    card.advance(cx, 350);
    assert!(card.is_open(cx));
}

#[gpui::test]
fn a_failed_read_is_one_muted_line(cx: &mut TestAppContext) {
    let card = Card::new(cx);
    *card.answer.lock().unwrap() = Err("fatal: bad object".to_string());
    card.card.update(cx, |c, cx| c.pointer_entered_button(cx));
    card.advance(cx, 350);
    card.settle(cx);
    assert_eq!(card.read_count(), 1);
    let texts: Vec<String> = card.rows(cx).iter().map(|row| row.text.clone()).collect();
    assert_eq!(texts, [SyncCardRules::READ_FAILED]);
}

#[gpui::test]
fn the_rows_show_the_commits_the_read_answers(cx: &mut TestAppContext) {
    let card = Card::new(cx);
    card.card.update(cx, |c, cx| c.pointer_entered_button(cx));
    card.advance(cx, 350);
    card.settle(cx);
    let texts: Vec<String> = card.rows(cx).iter().map(|row| row.text.clone()).collect();
    assert_eq!(texts, ["Local 0", "Local 1"]);
}

#[gpui::test]
fn a_refresh_reads_again_only_while_open_and_the_latest_read_wins(cx: &mut TestAppContext) {
    let card = Card::new(cx);
    card.update(cx, 2, 0, "C:\\r");
    card.settle(cx);
    assert_eq!(card.read_count(), 0);
    card.card.update(cx, |c, cx| c.pointer_entered_button(cx));
    card.advance(cx, 350);
    card.settle(cx);
    assert_eq!(card.read_count(), 1);
    *card.answer.lock().unwrap() = Ok(outgoing(3));
    card.update(cx, 3, 0, "C:\\r");
    card.settle(cx);
    assert_eq!(card.read_count(), 2);
    assert_eq!(card.header(cx), "3 commits to push to origin/feature/x");
    assert_eq!(card.rows(cx).len(), 3);

    // Closed: a refresh reads nothing, and the next open shows the rows that still fit the status at once.
    card.card.update(cx, |c, cx| c.pointer_exited_button(cx));
    card.advance(cx, 150);
    assert!(!card.is_open(cx));
    card.update(cx, 3, 0, "C:\\r");
    card.settle(cx);
    assert_eq!(card.read_count(), 2);
    card.card.update(cx, |c, cx| c.pointer_entered_button(cx));
    card.advance(cx, 350);
    assert!(card.rows(cx).iter().all(|row| row.is_commit()), "rows that still fit show at once");
    card.settle(cx);
    assert_eq!(card.read_count(), 3);
}

#[gpui::test]
fn another_checkout_never_shows_the_previous_rows_and_nothing_open_closes_it(cx: &mut TestAppContext) {
    let card = Card::new(cx);
    card.card.update(cx, |c, cx| c.pointer_entered_button(cx));
    card.advance(cx, 350);
    card.settle(cx);
    assert!(card.rows(cx).iter().all(|row| row.is_commit()));

    // Another worktree with the same counts: its own read, blank rows until then.
    card.update(cx, 2, 0, "C:\\s");
    assert!(card.rows(cx).iter().all(|row| row.kind == SyncCardRowKind::Blank));
    card.settle(cx);
    assert_eq!(card.read_count(), 2);

    card.card.update(cx, |c, cx| c.update(None, SyncRules::compute(None, true, Some(&origin())), cx));
    assert!(!card.is_open(cx));
    card.card.update(cx, |c, cx| c.pointer_exited_button(cx));
    card.card.update(cx, |c, cx| c.pointer_entered_button(cx));
    card.advance(cx, 1_000);
    assert!(!card.is_open(cx));
}

// ---------------------------------------------------------------------------------------------- reads

fn session_of(git: &Git, path: &std::path::Path) -> WorkspaceSession {
    let location = git.open(path).expect("open the repository");
    let status = git.status(&location).expect("read the status");
    WorkspaceSession::new(git.clone(), location, status, path.display().to_string(), None)
}

fn published(sandbox: &Sandbox, name: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    let source = sandbox.repository(name, &[("README.md", &format!("# {name}\n"))]);
    let origin = sandbox.path(&[&format!("{name}-origin.git")]);
    common::run(&sandbox.root, &["init", "--bare", "--quiet", "--initial-branch=main", &origin.display().to_string()]);
    common::run(&source, &["remote", "add", "origin", &origin.display().to_string()]);
    common::run(&source, &["push", "--quiet", "-u", "origin", "main"]);
    (origin, source)
}

#[test]
fn reopening_over_an_unchanged_branch_reads_no_range_again() {
    let sandbox = Sandbox::new("cardreads");
    let (origin, clone) = published(&sandbox, "cardreads");
    sandbox.write(&clone, "a.txt", "1\n");
    sandbox.commit(&clone, "Local one");
    sandbox.write(&clone, "a.txt", "2\n");
    sandbox.commit(&clone, "Local two");
    let other = sandbox.path(&["cardreads-other"]);
    common::run(&sandbox.root, &["clone", "--quiet", &origin.display().to_string(), &other.display().to_string()]);
    common::run(
        &other,
        &[
            "-c",
            "user.name=Mira Okafor",
            "-c",
            "user.email=mira@example.com",
            "commit",
            "--quiet",
            "--allow-empty",
            "-m",
            "Remote one",
        ],
    );
    common::run(&other, &["push", "--quiet", "origin", "main"]);
    common::run(&clone, &["fetch", "--quiet"]);
    let git = common::git();
    let reads = SyncCardReads::new();
    let session = session_of(&git, &clone);
    assert_eq!((session.status.ahead, session.status.behind), (2, 1));
    let cancel = sgd_core::Cancel::new();
    let both = SyncCardNeeds::OUTGOING | SyncCardNeeds::INCOMING;

    let first = reads.read(&git, &session.location, both, 1, &cancel).unwrap();
    let subjects: Vec<&str> = first.outgoing.as_ref().unwrap().commits.iter().map(|c| c.subject.as_str()).collect();
    assert_eq!(subjects, ["Local two", "Local one"]);
    assert_eq!(first.incoming.as_ref().unwrap().commits.len(), 1);
    assert_eq!(first.incoming.as_ref().unwrap().commits[0].author, "Mira Okafor");
    assert_eq!(reads.range_reads(), 2);

    let again = reads.read(&git, &session.location, both, 2, &cancel).unwrap();
    assert_eq!(reads.range_reads(), 2);
    assert_eq!(again.outgoing, first.outgoing);

    // A new commit moves HEAD: the push side is read again.
    sandbox.write(&clone, "a.txt", "3\n");
    sandbox.commit(&clone, "Local three");
    let session = session_of(&git, &clone);
    let moved = reads.read(&git, &session.location, SyncCardNeeds::OUTGOING, 3, &cancel).unwrap();
    assert_eq!(moved.outgoing.unwrap().count, 3);
    assert_eq!(reads.range_reads(), 3);
}

#[test]
fn unpublished_commits_are_read_again_after_a_refresh() {
    let sandbox = Sandbox::new("cardpublish");
    let (_, clone) = published(&sandbox, "cardpublish");
    common::run(&clone, &["checkout", "--quiet", "-b", "feature/x"]);
    sandbox.write(&clone, "b.txt", "1\n");
    sandbox.commit(&clone, "Not published");
    let git = common::git();
    let reads = SyncCardReads::new();
    let session = session_of(&git, &clone);
    let cancel = sgd_core::Cancel::new();
    let first = reads.read(&git, &session.location, SyncCardNeeds::UNPUBLISHED, 5, &cancel).unwrap();
    let unpublished = first.unpublished.unwrap();
    assert_eq!(unpublished.commits.len(), 1);
    assert_eq!(unpublished.commits[0].subject, "Not published");
    reads.read(&git, &session.location, SyncCardNeeds::UNPUBLISHED, 5, &cancel).unwrap();
    assert_eq!(reads.range_reads(), 1);
    reads.read(&git, &session.location, SyncCardNeeds::UNPUBLISHED, 6, &cancel).unwrap();
    assert_eq!(reads.range_reads(), 2);
}

#[test]
fn up_to_date_reads_the_last_fetch_and_whether_the_upstream_resolves() {
    let sandbox = Sandbox::new("cardfetch");
    let (_, clone) = published(&sandbox, "cardfetch");
    let git = common::git();
    let reads = SyncCardReads::new();
    let session = session_of(&git, &clone);
    let cancel = sgd_core::Cancel::new();
    let before = reads.read(&git, &session.location, SyncCardNeeds::FETCH, 1, &cancel).unwrap();
    assert!(before.fetched_at.is_none());
    assert!(before.tips.as_ref().and_then(|tips| tips.upstream.as_ref()).is_some());
    common::run(&clone, &["fetch", "--quiet"]);
    let after = reads.read(&git, &session.location, SyncCardNeeds::FETCH, 2, &cancel).unwrap();
    assert!(after.fetched_at.is_some());
    assert_eq!(reads.range_reads(), 0);
}

/// A card whose reading finds the repository busy does not say that the commits could not be read: its rows go on
/// being read, and it reads again after the next refresh.
#[gpui::test]
fn a_busy_reading_of_the_card_is_done_again(cx: &mut TestAppContext) {
    let card = Card::new(cx);
    card._harness.controller.read_with(cx, |controller, _| controller.find_reading_busy_next("card"));
    card.card.update(cx, |c, cx| c.keyboard_focus_entered(cx));
    card.advance(cx, 600);
    card.settle(cx);
    assert!(card.is_open(cx));
    assert_eq!(card.read_count(), 0);
    let lines = |cx: &mut TestAppContext| card.card.read_with(cx, |c, _| format!("{:?}", c.content()));
    assert!(!lines(cx).contains(SyncCardRules::READ_FAILED), "{}", lines(cx));

    card.card.update(cx, |c, cx| c.read_again_if_busy(cx));
    card.settle(cx);
    assert_eq!(card.read_count(), 1);
    assert_eq!(card.rows(cx).len(), 2);
}
