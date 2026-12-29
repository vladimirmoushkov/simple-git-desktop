//! The History search: a commit ID first (in-process when possible), otherwise the commit messages. Port of the
//! search half of `StreamHistoryAsync` (`GitRepository.cs`); the `git log` selection is `Git::history_arguments`
//! (`settings.rs`, C#'s `HistoryArgumentsAsync`).

use crate::parse::parse_history;
use crate::process::RunOptions;
use crate::{Commit, Git, RepositoryLocation, StreamPage, looks_like_commit_id, native};
use anyhow::Result;

impl Git {
    /// One page of History from `tip` (a full object ID) narrowed by `search`. C#: `OpenHistory(location, tip,
    /// pageSize, search).ReadPageAsync(page)`. A blank search is `history_page`. Text that looks like a commit ID is
    /// answered in-process when libgit2 can (`last_route("history")` is then `"native"`), else by `rev-parse`; text
    /// that names no commit searches the messages: every word must match, ignoring case, and words of 4 to 24 ASCII
    /// letters also match with one letter missing, added, changed or two swapped.
    pub fn history_search_page(
        &self,
        location: &RepositoryLocation,
        tip: &str,
        search: &str,
        page: usize,
        page_size: usize,
    ) -> Result<StreamPage<Commit>> {
        crate::held_file::one_answer(self, location, "the history", || {
            self.history_search_page_once(location, tip, search, page, page_size)
        })
    }

    fn history_search_page_once(
        &self,
        location: &RepositoryLocation,
        tip: &str,
        search: &str,
        page: usize,
        page_size: usize,
    ) -> Result<StreamPage<Commit>> {
        let search = search.trim();
        if search.is_empty() {
            return self.history_page(location, tip, page, page_size);
        }
        crate::parse::ensure_object_id(tip)?;
        let page_size = page_size.max(1);
        if looks_like_commit_id(search)
            && let Some(commit) = native::try_read_commit_by_id(self, location, search)
        {
            self.used("history", true);
            let items = if page == 0 { vec![commit] } else { Vec::new() };
            return Ok(StreamPage { number: page, items, has_next: false });
        }
        let wanted = page_size + 1;
        let skip = page * page_size;
        let mut why = None;
        if self.read_options().history != native::ReadRoute::Command {
            let matcher = MessageSearch::new(search);
            match native::try_read_history(self, location, tip, skip, wanted, Some(&|message| matcher.matches(message)))
            {
                Ok(mut commits) => {
                    self.used("history", true);
                    let has_next = commits.len() > page_size;
                    commits.truncate(page_size);
                    return Ok(StreamPage { number: page, items: commits, has_next });
                }
                Err(reason) => why = reason,
            }
        }
        self.used("history", false);
        self.no_command_route("search the commit messages", || {
            why.unwrap_or_else(|| {
                "the messages could not be searched here (a replaced or grafted commit, a message in another encoding, \
                 or a setting that changes what Git shows)"
                    .to_string()
            })
        })?;
        let criteria = self.history_arguments(location, tip, Some(search))?;
        let mut args: Vec<String> =
            ["log", "-z", "--no-notes", "--format=%H%x00%P%x00%an%x00%aI%x00%s", "--encoding=UTF-8"]
                .iter()
                .map(|s| s.to_string())
                .collect();
        let skip = page * page_size;
        if skip > 0 {
            args.push(format!("--skip={skip}"));
        }
        // One more than the page tells whether there is a next page; a commit ID's own `--max-count=1` comes later
        // and wins.
        args.push(format!("--max-count={}", page_size + 1));
        args.extend(criteria);
        args.push("--".into());
        let result = self.run_with(location.command_directory(), &args, &RunOptions::default())?;
        result.ensure_success(&[])?;
        let mut commits = parse_history(&result.output);
        let has_next = commits.len() > page_size;
        commits.truncate(page_size);
        Ok(StreamPage { number: page, items: commits, has_next })
    }
}

/// The History search over commit messages, matching what `git log --extended-regexp --regexp-ignore-case
/// --all-match --grep=<term>...` matches for the patterns `Git::history_arguments` builds: every term must be found
/// in some line, ignoring ASCII case; a term of 4 to 24 letters is also found as a whole word one typing mistake away
/// (a letter changed, dropped, added or two letters swapped). Git runs with `LC_ALL=C`, so letters and word
/// characters are ASCII. Text with no word in it is searched as a fixed string.
pub(crate) struct MessageSearch {
    terms: Vec<Vec<u8>>,
    fixed: Option<Vec<u8>>,
}

impl MessageSearch {
    pub(crate) fn new(search: &str) -> MessageSearch {
        let mut terms: Vec<&str> = Vec::new();
        for term in search.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|t| !t.is_empty()) {
            if !terms.iter().any(|seen| seen.to_lowercase() == term.to_lowercase()) {
                terms.push(term);
            }
            if terms.len() == 12 {
                break;
            }
        }
        if terms.is_empty() {
            return MessageSearch { terms: Vec::new(), fixed: Some(search.as_bytes().to_ascii_lowercase()) };
        }
        MessageSearch { terms: terms.iter().map(|t| t.as_bytes().to_ascii_lowercase()).collect(), fixed: None }
    }

    pub(crate) fn matches(&self, message: &str) -> bool {
        let text = message.as_bytes().to_ascii_lowercase();
        if let Some(fixed) = &self.fixed {
            return contains(&text, fixed);
        }
        self.terms.iter().all(|term| text.split(|b| *b == b'\n').any(|line| line_matches(line, term)))
    }
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    needle.is_empty() || haystack.windows(needle.len()).any(|window| window == needle)
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// `term` (lower case) found in `line` (lower case): as written anywhere, or, for a fuzzy-eligible term, as a whole
/// word that is one mistake away.
fn line_matches(line: &[u8], term: &[u8]) -> bool {
    if contains(line, term) {
        return true;
    }
    if !(4..=24).contains(&term.len()) || !term.iter().all(u8::is_ascii_alphabetic) {
        return false;
    }
    line.split(|b| !is_word(*b)).any(|word| !word.is_empty() && one_mistake_away(word, term))
}

fn one_mistake_away(word: &[u8], term: &[u8]) -> bool {
    let (w, t) = (word.len(), term.len());
    if w == t {
        let differing: Vec<usize> = (0..t).filter(|&i| word[i] != term[i]).collect();
        return match differing.as_slice() {
            [] => true,
            // A letter changed (the new character must be a letter).
            [i] => word[*i].is_ascii_alphabetic(),
            // Two neighbours swapped.
            [i, j] => *j == i + 1 && word[*i] == term[*j] && word[*j] == term[*i],
            _ => false,
        };
    }
    if w + 1 == t {
        // One letter dropped.
        return (0..t)
            .any(|skip| word.iter().copied().eq(term.iter().enumerate().filter(|(i, _)| *i != skip).map(|(_, b)| *b)));
    }
    if w == t + 1 {
        // One letter added (any letter, anywhere).
        return (0..w).any(|skip| {
            word[skip].is_ascii_alphabetic()
                && term.iter().copied().eq(word.iter().enumerate().filter(|(i, _)| *i != skip).map(|(_, b)| *b))
        });
    }
    false
}
