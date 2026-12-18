//! Port of `Selectors/SelectorItem.cs`: a two-line row in a selector flyout (title and a muted detail on the first line
//! with tags, a secondary line, row actions shown on hover and keyboard focus), the row action and the filter.
//! Built off the UI thread; immutable once built (the row actions are attached before the row is shared).

use gpui::SharedString;

use crate::commands::{CommandRegistry, NOT_AVAILABLE};

/// What every row of a selector has. C#: the members of the abstract `SelectorItem`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectorItem {
    /// Stable identity across reloads (a path, a branch name), for keeping the highlight.
    pub key: String,
    pub title: String,
    pub detail: Option<String>,
    pub subtitle: Option<String>,
    /// Text the filter matches against.
    pub search_text: String,
    pub tags: Vec<String>,
    /// The checked-out repository, worktree or branch.
    pub is_current: bool,
    /// Rows that cannot be chosen (a missing worktree) stay visible but cannot be accepted.
    pub is_enabled: bool,
    pub tooltip: Option<String>,
    /// Indented under the row above it (a submodule under its superproject in the repository flyout).
    pub is_nested: bool,
    pub actions: Vec<SelectorRowAction>,
}

impl SelectorItem {
    pub fn new(
        key: impl Into<String>,
        title: impl Into<String>,
        detail: Option<String>,
        subtitle: Option<String>,
    ) -> Self {
        let (key, title) = (key.into(), title.into());
        let search_text = [Some(title.as_str()), detail.as_deref(), subtitle.as_deref()]
            .into_iter()
            .flatten()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        Self {
            key,
            title,
            detail,
            subtitle,
            search_text,
            tags: Vec::new(),
            is_current: false,
            is_enabled: true,
            tooltip: None,
            is_nested: false,
            actions: Vec::new(),
        }
    }

    pub fn has_detail(&self) -> bool {
        self.detail.as_ref().is_some_and(|detail| !detail.is_empty())
    }

    pub fn has_subtitle(&self) -> bool {
        self.subtitle.as_ref().is_some_and(|subtitle| !subtitle.is_empty())
    }

    pub fn has_tags(&self) -> bool {
        !self.tags.is_empty()
    }

    pub fn has_actions(&self) -> bool {
        !self.actions.is_empty()
    }

    /// Accessible name: title, detail and tags, then "current" unless a tag already says so; each fact once.
    pub fn accessible_name(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        let current = (self.is_current && !self.tags.iter().any(|tag| tag.eq_ignore_ascii_case("Current")))
            .then(|| "current".to_string());
        for part in [Some(self.title.clone()), self.detail.clone()]
            .into_iter()
            .flatten()
            .chain(self.tags.clone())
            .chain(current)
        {
            if part.is_empty() || parts.iter().any(|seen| seen.eq_ignore_ascii_case(&part)) {
                continue;
            }
            parts.push(part);
        }
        parts.join(", ")
    }

    /// Attaches the row actions (commands receive this item as their target).
    pub fn set_actions<'a>(&mut self, commands: impl IntoIterator<Item = &'a str>) {
        self.actions = commands
            .into_iter()
            .map(|command| SelectorRowAction {
                command: SharedString::from(command.to_string()),
                item_title: self.title.clone(),
            })
            .collect();
    }
}

/// A row action: an app command bound to its row item. C#: `SelectorRowAction`. The view runs it through
/// `HeaderActions::run_row_action` with the row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectorRowAction {
    /// The command's id.
    pub command: SharedString,
    pub item_title: String,
}

impl SelectorRowAction {
    pub fn icon(&self, registry: &CommandRegistry) -> Option<SharedString> {
        registry.get(&self.command).and_then(|command| command.icon().cloned())
    }

    pub fn label(&self, registry: &CommandRegistry) -> SharedString {
        registry.get(&self.command).map(|command| command.label().clone()).unwrap_or_default()
    }

    /// "Lock orchard-hotfix"; "Lock…: Not available yet" for a command without a handler.
    pub fn tooltip(&self, registry: &CommandRegistry) -> String {
        match registry.get(&self.command) {
            Some(command) if command.is_implemented() => {
                format!("{} {}", command.label().trim_end_matches('…'), self.item_title)
            }
            Some(command) => format!("{}: {NOT_AVAILABLE}", command.label()),
            None => String::new(),
        }
    }

    pub fn accessible_name(&self, registry: &CommandRegistry) -> String {
        let label = self.label(registry);
        format!("{} {}", label.trim_end_matches('…'), self.item_title)
    }
}

/// Filtering for selector flyouts and searchable drop-down lists: every word must match; title matches rank first.
/// C#: `SelectorFilter`.
pub struct SelectorFilter;

impl SelectorFilter {
    pub fn apply<T: Clone>(items: &[T], filter: Option<&str>, item_of: impl Fn(&T) -> &SelectorItem) -> Vec<T> {
        Self::apply_by(items, filter, |item| {
            let item = item_of(item);
            (item.title.as_str(), item.search_text.as_str())
        })
    }

    /// The same rules for any rows: `texts` gives a row's title and the text searched, which includes the title. The
    /// matches come in rank order, rows of one rank in their order.
    pub fn apply_by<T: Clone>(items: &[T], filter: Option<&str>, texts: impl Fn(&T) -> (&str, &str)) -> Vec<T> {
        let text = filter.map(str::trim).unwrap_or("");
        if text.is_empty() {
            return items.to_vec();
        }
        let tokens: Vec<&str> = text.split_whitespace().collect();
        let mut matches: Vec<(usize, usize)> = Vec::new();
        for (index, item) in items.iter().enumerate() {
            let (title, search_text) = texts(item);
            if !tokens.iter().all(|token| contains_ignore_case(search_text, token)) {
                continue;
            }
            matches.push((Self::rank(title, text, &tokens), index));
        }
        matches.sort();
        matches.into_iter().map(|(_, index)| items[index].clone()).collect()
    }

    /// 0: title starts with the filter; 1: a title word starts with it (after a `/`, `-`, space or the like; any
    /// occurrence counts); 2: the title has every word; 3: elsewhere.
    fn rank(title: &str, text: &str, tokens: &[&str]) -> usize {
        let (lower_title, lower_text) = (title.to_lowercase(), text.to_lowercase());
        if lower_title.starts_with(&lower_text) {
            return 0;
        }
        if lower_title.match_indices(&lower_text).any(|(at, _)| {
            at > 0 && lower_title[..at].chars().next_back().is_some_and(|previous| !previous.is_alphanumeric())
        }) {
            return 1;
        }
        if tokens.iter().all(|token| contains_ignore_case(title, token)) {
            return 2;
        }
        3
    }
}

fn contains_ignore_case(text: &str, token: &str) -> bool {
    text.to_lowercase().contains(&token.to_lowercase())
}
