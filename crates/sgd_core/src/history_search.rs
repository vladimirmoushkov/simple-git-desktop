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
        self.used("history", false);
        self.no_command_route("searching the commit messages", || {
            if looks_like_commit_id(search) {
                "the commit named by that ID could not be read in-process, and a message search needs a Git program"
                    .to_string()
            } else {
                "a message search is not read in-process yet".to_string()
            }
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
