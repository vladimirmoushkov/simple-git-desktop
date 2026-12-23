//! Port of `Header/SyncCardRules.cs`: the texts of the sync button's commits card and of its accessible summary, from
//! the status and the sync verb (`SyncRules`), as pure functions. The card and the button agree: its headers count
//! the commits the button counts (the status's ahead and behind), and a diverged branch is resolved in a terminal, as
//! the Resolve verb and the disabled Pull ("Git cannot fast-forward it") say.

use chrono::{DateTime, Utc};
use sgd_core::{Commit, GitCommitRange, GitSyncTips, RepositoryStatus, SYNC_COMMIT_LIMIT};

use super::sync_rules::{SyncState, SyncVerb, n0};
use crate::formatting::RelativeTimeFormatter;

/// What the sync button's commits card shows for a status (`SyncCardRules::kind_of`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncCardKind {
    /// Nothing is open: no card.
    Hidden,
    /// No remote, detached HEAD, remotes being read, a bare repository, an operation in progress: one line.
    Message,
    /// Tracking an upstream with nothing on either side (the Fetch verb).
    UpToDate,
    /// Commits to push (the Push verb).
    Ahead,
    /// Commits to pull (the Pull verb with a count).
    Behind,
    /// Both: the Resolve verb, because a fast-forward pull cannot combine them.
    Diverged,
    /// A branch without an upstream (the Publish verb): its commits that no remote has.
    Publish,
}

/// What the card reads when it opens; nothing is read for `SyncCardKind::Message`. C#: the `SyncCardNeeds` flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SyncCardNeeds(u8);

impl SyncCardNeeds {
    pub const NONE: Self = Self(0);
    /// `@{upstream}..HEAD`: what a push sends.
    pub const OUTGOING: Self = Self(1);
    /// `HEAD..@{upstream}`: what a pull brings.
    pub const INCOMING: Self = Self(2);
    /// `HEAD --not --remotes`: what no remote has (a branch without an upstream).
    pub const UNPUBLISHED: Self = Self(4);
    /// The time of the last fetch, and whether the upstream still resolves.
    pub const FETCH: Self = Self(8);

    pub fn has(self, flag: Self) -> bool {
        self.0 & flag.0 == flag.0
    }

    pub fn is_none(self) -> bool {
        self.0 == 0
    }
}

impl std::ops::BitOr for SyncCardNeeds {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

/// What one read of the card returned (any part may be missing when it was not needed). C#: `SyncCardData`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SyncCardData {
    pub outgoing: Option<GitCommitRange>,
    pub incoming: Option<GitCommitRange>,
    pub unpublished: Option<GitCommitRange>,
    pub fetched_at: Option<DateTime<Utc>>,
    pub tips: Option<GitSyncTips>,
}

impl SyncCardData {
    /// Holds every part `needs` asks for.
    pub fn covers(&self, needs: SyncCardNeeds) -> bool {
        (!needs.has(SyncCardNeeds::OUTGOING) || self.outgoing.is_some())
            && (!needs.has(SyncCardNeeds::INCOMING) || self.incoming.is_some())
            && (!needs.has(SyncCardNeeds::UNPUBLISHED) || self.unpublished.is_some())
            && (!needs.has(SyncCardNeeds::FETCH) || self.tips.is_some())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncCardRowKind {
    /// A commit: subject at the left, "author · id · age" at the right.
    Commit,
    /// The caption row under the commits: "and 4 more".
    More,
    /// One muted line in place of the commits: "Reading commits…", or the read failed.
    Note,
    /// Space kept for a commit that is still being read, so the card does not change height when it arrives.
    Blank,
}

/// One 28 px row of a card section. C#: `SyncCardRow`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncCardRow {
    pub kind: SyncCardRowKind,
    pub text: String,
    pub author: Option<String>,
    pub short_id: Option<String>,
    pub age: Option<String>,
}

impl SyncCardRow {
    pub fn new(kind: SyncCardRowKind, text: impl Into<String>) -> Self {
        Self { kind, text: text.into(), author: None, short_id: None, age: None }
    }

    pub fn is_commit(&self) -> bool {
        self.kind == SyncCardRowKind::Commit
    }

    pub fn is_more(&self) -> bool {
        self.kind == SyncCardRowKind::More
    }

    pub fn is_note(&self) -> bool {
        self.kind == SyncCardRowKind::Note
    }

    pub fn has_author(&self) -> bool {
        self.author.is_some()
    }

    /// "Mira Okafor · " before the short ID (rows of commits to pull).
    pub fn author_part(&self) -> String {
        self.author.as_ref().map(|author| format!("{author} · ")).unwrap_or_default()
    }

    /// " · 3 h" after the short ID.
    pub fn age_part(&self) -> String {
        self.age.as_ref().map(|age| format!(" · {age}")).unwrap_or_default()
    }
}

impl std::fmt::Display for SyncCardRow {
    /// The accessible text (C#: `ToString`).
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.kind == SyncCardRowKind::Commit {
            write!(
                f,
                "{}, {}{}{}",
                self.text,
                self.author_part(),
                self.short_id.as_deref().unwrap_or(""),
                self.age_part()
            )
        } else {
            f.write_str(&self.text)
        }
    }
}

/// "To push" or "To pull": the arrow icon, the header ("2 commits to push to origin/feature/x") and the rows. The
/// view shows the header as `lead` and the upstream's `name`, which trims in the middle like every branch name, so the
/// header stays one line. C#: `SyncCardSection`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncCardSection {
    pub icon: &'static str,
    pub header: String,
    pub rows: Vec<SyncCardRow>,
    pub is_first: bool,
    pub name: Option<String>,
}

impl SyncCardSection {
    /// A hairline above every section but the first.
    pub fn has_separator(&self) -> bool {
        !self.is_first
    }

    /// The header before the upstream's name ("2 commits to push to"), or the whole header when it names none.
    pub fn lead(&self) -> &str {
        match &self.name {
            Some(name) => match self.header.strip_suffix(&format!(" {name}")) {
                Some(lead) => lead,
                None => &self.header,
            },
            None => &self.header,
        }
    }

    pub fn has_name(&self) -> bool {
        self.name.is_some() && self.lead() != self.header
    }
}

/// The card's content: sections of commits, or one line (and for up to date a muted detail under it), and a muted
/// footer (diverged: what to do). C#: `SyncCardContent`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncCardContent {
    pub kind: SyncCardKind,
    pub sections: Vec<SyncCardSection>,
    pub line: Option<String>,
    pub detail: Option<String>,
    pub footer: Option<String>,
}

impl SyncCardContent {
    pub fn empty() -> Self {
        Self { kind: SyncCardKind::Hidden, sections: Vec::new(), line: None, detail: None, footer: None }
    }

    pub fn has_sections(&self) -> bool {
        !self.sections.is_empty()
    }

    pub fn has_line(&self) -> bool {
        self.line.is_some()
    }

    pub fn has_detail(&self) -> bool {
        self.detail.is_some()
    }

    pub fn has_footer(&self) -> bool {
        self.footer.is_some()
    }
}

/// C#: `SyncCardRules`.
pub struct SyncCardRules;

impl SyncCardRules {
    /// Commit rows per section; more show as "and N more".
    pub const ROW_LIMIT: usize = SYNC_COMMIT_LIMIT;

    pub const READING: &'static str = "Reading commits…";
    pub const READ_FAILED: &'static str = "The commits could not be read";
    pub const NOT_FETCHED: &'static str = "Not fetched yet";

    /// The diverged footer. Not "Pull first": Pull fast-forwards only, so it is disabled for a diverged branch and the
    /// verb is Resolve (open a terminal).
    pub const DIVERGED_ADVICE: &'static str = "Merge or rebase in a terminal, then push.";

    pub fn kind_of(verb: SyncVerb, status: Option<&RepositoryStatus>) -> SyncCardKind {
        let Some(status) = status else { return SyncCardKind::Hidden };
        match verb {
            SyncVerb::None => SyncCardKind::Hidden,
            SyncVerb::Push => SyncCardKind::Ahead,
            SyncVerb::Pull => SyncCardKind::Behind,
            // Fetch on a branch that tracks an upstream: level with it at the last fetch (a bare repository, a
            // detached HEAD and an unborn branch have no upstream; without remotes the verb is Add remote…).
            SyncVerb::Fetch
                if status.branch.is_some()
                    && status.upstream.is_some()
                    && status.ahead == 0
                    && status.behind == 0
                    && status.operation.is_none() =>
            {
                SyncCardKind::UpToDate
            }
            SyncVerb::Resolve
                if status.operation.is_none() && status.ahead > 0 && status.behind > 0 && status.upstream.is_some() =>
            {
                SyncCardKind::Diverged
            }
            SyncVerb::Publish => SyncCardKind::Publish,
            _ => SyncCardKind::Message,
        }
    }

    pub fn needs_of(kind: SyncCardKind) -> SyncCardNeeds {
        match kind {
            SyncCardKind::Ahead => SyncCardNeeds::OUTGOING,
            SyncCardKind::Behind => SyncCardNeeds::INCOMING,
            SyncCardKind::Diverged => SyncCardNeeds::OUTGOING | SyncCardNeeds::INCOMING,
            SyncCardKind::Publish => SyncCardNeeds::UNPUBLISHED,
            SyncCardKind::UpToDate => SyncCardNeeds::FETCH,
            _ => SyncCardNeeds::NONE,
        }
    }

    pub fn commits(count: usize) -> String {
        if count == 1 { "1 commit".to_string() } else { format!("{} commits", n0(count as i64)) }
    }

    pub fn to_push(count: usize, upstream: &str) -> String {
        format!("{} to push to {upstream}", Self::commits(count))
    }

    pub fn to_pull(count: usize, upstream: &str) -> String {
        format!("{} on {upstream}", Self::commits(count))
    }

    /// A branch without an upstream: "3 commits not on any remote" (before the read: "Commits not on any remote").
    pub fn not_on_any_remote(count: Option<usize>) -> String {
        match count {
            None => "Commits not on any remote".to_string(),
            Some(0) => "Every commit is on a remote".to_string(),
            Some(value) => format!("{} not on any remote", Self::commits(value)),
        }
    }

    pub fn more(count: usize) -> String {
        format!("and {} more", n0(count as i64))
    }

    pub fn up_to_date(upstream: &str) -> String {
        format!("Up to date with {upstream}")
    }

    /// The upstream is configured but its remote-tracking ref is gone (deleted on the remote and pruned).
    pub fn gone(upstream: &str) -> String {
        format!("{upstream} is gone")
    }

    pub fn fetched(at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> String {
        let Some(time) = at else { return Self::NOT_FETCHED.to_string() };
        let short = RelativeTimeFormatter::short(now - time);
        if short == "just now" { "Fetched just now".to_string() } else { format!("Fetched {short} ago") }
    }

    /// The one line for `SyncCardKind::Message`, in the words of the button's tooltip: its first line (the action:
    /// "Add a remote to publish this repository", "Merge in progress. Resolve any conflicts, then commit", "Reading remotes…"),
    /// except where that line is only the fallback Fetch and the state says more: "Detached HEAD", "Bare repository",
    /// and for a branch without commits the reason Push gives ("This branch has no commits yet").
    pub fn message(verb: SyncVerb, status: &RepositoryStatus, tooltip: &str, is_worktree: bool) -> String {
        let mut lines = tooltip.splitn(2, '\n');
        let first = lines.next().unwrap_or("");
        if verb != SyncVerb::Fetch {
            return first.to_string();
        }
        if !is_worktree {
            return "Bare repository".to_string();
        }
        if status.branch.is_none() {
            return "Detached HEAD".to_string();
        }
        if status.head.is_none() {
            return "This branch has no commits yet".to_string();
        }
        lines.next().unwrap_or(first).to_string()
    }

    /// The sync button's accessible help text: what the card says in one sentence. "2 commits to push to
    /// origin/feature/x", "3 commits to pull from origin/feature/x", "2 commits to push, 3 to pull from
    /// origin/feature/x", "Up to date with origin/main", and for the other states the card's line or the action.
    pub fn summary(
        kind: SyncCardKind,
        verb: SyncVerb,
        status: Option<&RepositoryStatus>,
        tooltip: &str,
        is_worktree: bool,
    ) -> String {
        let Some(status) = status else { return String::new() };
        if kind == SyncCardKind::Hidden {
            return String::new();
        }
        let upstream = status.upstream.clone().unwrap_or_else(|| "the upstream".to_string());
        match kind {
            SyncCardKind::Ahead => Self::to_push(status.ahead as usize, &upstream),
            SyncCardKind::Behind => format!("{} to pull from {upstream}", Self::commits(status.behind as usize)),
            SyncCardKind::Diverged => format!(
                "{} to push, {} to pull from {upstream}",
                Self::commits(status.ahead as usize),
                n0(status.behind)
            ),
            SyncCardKind::UpToDate => Self::up_to_date(&upstream),
            SyncCardKind::Publish => tooltip.split('\n').next().unwrap_or("").to_string(),
            _ => Self::message(verb, status, tooltip, is_worktree),
        }
    }

    /// The card for `state` and `status`. `data` is the read for this state (`None` while nothing usable has arrived:
    /// the rows keep their space blank, and after the reading delay the first says "Reading commits…" when
    /// `show_reading`); `failed` shows one muted line instead of the rows.
    pub fn build(
        state: &SyncState,
        status: Option<&RepositoryStatus>,
        is_worktree: bool,
        data: Option<&SyncCardData>,
        show_reading: bool,
        failed: bool,
        now: DateTime<Utc>,
    ) -> SyncCardContent {
        let kind = state.card;
        let Some(status) = status else { return SyncCardContent::empty() };
        if kind == SyncCardKind::Hidden {
            return SyncCardContent::empty();
        }
        let upstream = status.upstream.clone().unwrap_or_else(|| "the upstream".to_string());
        match kind {
            SyncCardKind::Message => {
                return SyncCardContent {
                    kind,
                    sections: Vec::new(),
                    line: Some(Self::message(state.verb, status, &state.tooltip, is_worktree)),
                    detail: None,
                    footer: None,
                };
            }
            SyncCardKind::UpToDate => {
                let gone = data.is_some_and(|data| data.tips.as_ref().is_some_and(|tips| tips.upstream.is_none()));
                let detail = match data.and_then(|data| data.tips.as_ref().map(|_| data)) {
                    None => {
                        if failed {
                            Self::READ_FAILED.to_string()
                        } else {
                            String::new()
                        }
                    }
                    Some(data) => Self::fetched(data.fetched_at, now),
                };
                return SyncCardContent {
                    kind,
                    sections: Vec::new(),
                    line: Some(if gone { Self::gone(&upstream) } else { Self::up_to_date(&upstream) }),
                    detail: Some(detail),
                    footer: None,
                };
            }
            _ => {}
        }

        // Diverged: what a pull brings first, then what a push sends (the order the user resolves them in).
        let mut sections: Vec<SyncCardSection> = Vec::with_capacity(2);
        if matches!(kind, SyncCardKind::Behind | SyncCardKind::Diverged) {
            let range = if failed { None } else { data.and_then(|data| data.incoming.as_ref()) };
            let first = sections.is_empty();
            let mut section = Self::section(
                "IconArrowDown",
                Self::to_pull(status.behind as usize, &upstream),
                status.behind as usize,
                range,
                true,
                show_reading,
                failed,
                now,
                first,
            );
            section.name = Some(upstream.clone());
            sections.push(section);
        }
        if matches!(kind, SyncCardKind::Ahead | SyncCardKind::Diverged) {
            let range = if failed { None } else { data.and_then(|data| data.outgoing.as_ref()) };
            let first = sections.is_empty();
            let mut section = Self::section(
                "IconArrowUp",
                Self::to_push(status.ahead as usize, &upstream),
                status.ahead as usize,
                range,
                false,
                show_reading,
                failed,
                now,
                first,
            );
            section.name = Some(upstream.clone());
            sections.push(section);
        }
        if kind == SyncCardKind::Publish {
            // The button shows no count without an upstream: the header counts what the read found.
            let range = if failed { None } else { data.and_then(|data| data.unpublished.as_ref()) };
            sections.push(Self::section(
                "IconArrowUp",
                Self::not_on_any_remote(range.map(|range| range.count)),
                range.map(|range| range.count).unwrap_or(1),
                range,
                false,
                show_reading,
                failed,
                now,
                true,
            ));
        }
        SyncCardContent {
            kind,
            sections,
            line: None,
            detail: None,
            footer: (kind == SyncCardKind::Diverged).then(|| Self::DIVERGED_ADVICE.to_string()),
        }
    }

    /// One section: the header counts `count` (the button's count); up to `ROW_LIMIT` commit rows and "and N more" for
    /// the rest. Until `range` arrives the rows stay blank at their final height, and the first section's first row
    /// reads "Reading commits…" once `show_reading`; a failed read shows one muted line in the first section instead
    /// of rows.
    #[allow(clippy::too_many_arguments)]
    fn section(
        icon: &'static str,
        header: String,
        count: usize,
        range: Option<&GitCommitRange>,
        with_author: bool,
        show_reading: bool,
        failed: bool,
        now: DateTime<Utc>,
        is_first: bool,
    ) -> SyncCardSection {
        let mut rows: Vec<SyncCardRow> = Vec::with_capacity(Self::ROW_LIMIT + 1);
        if failed {
            if is_first {
                rows.push(SyncCardRow::new(SyncCardRowKind::Note, Self::READ_FAILED));
            }
            return SyncCardSection { icon, header, rows, is_first, name: None };
        }
        if let Some(range) = range {
            for commit in range.commits.iter().take(Self::ROW_LIMIT) {
                rows.push(Self::row(commit, with_author, now));
            }
            if count > rows.len() {
                rows.push(SyncCardRow::new(SyncCardRowKind::More, Self::more(count - rows.len())));
            }
            return SyncCardSection { icon, header, rows, is_first, name: None };
        }
        let reserved = count.clamp(1, Self::ROW_LIMIT);
        for index in 0..reserved {
            rows.push(if index == 0 && is_first && show_reading {
                SyncCardRow::new(SyncCardRowKind::Note, Self::READING)
            } else {
                SyncCardRow::new(SyncCardRowKind::Blank, "")
            });
        }
        if count > Self::ROW_LIMIT {
            rows.push(SyncCardRow::new(SyncCardRowKind::More, ""));
        }
        SyncCardSection { icon, header, rows, is_first, name: None }
    }

    /// "Subject" with "a1b2c3d · 3 h", or "Mira Okafor · a1b2c3d · 2 h" for commits to pull.
    pub fn row(commit: &Commit, with_author: bool, now: DateTime<Utc>) -> SyncCardRow {
        let age = DateTime::parse_from_rfc3339(&commit.date)
            .ok()
            .map(|date| RelativeTimeFormatter::short(now - date.with_timezone(&Utc)));
        SyncCardRow {
            kind: SyncCardRowKind::Commit,
            text: if commit.subject.is_empty() { "(no message)".to_string() } else { commit.subject.clone() },
            author: with_author.then(|| commit.author.clone()),
            short_id: Some(commit.id.chars().take(7).collect()),
            age,
        }
    }
}
