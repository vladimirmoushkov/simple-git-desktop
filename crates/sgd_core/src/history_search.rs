//! The History search's pages on the command route. C#: `StreamHistoryAsync` with a search (`OpenHistory(..., search)`
//! and its `PagedStream`), read one page at a time.
//!
//! Deviation: the C# stream flushes matches as Git finds them (the list shows "3 matches so far"); here a page is
//! returned when Git has found all of it.

use crate::parse::parse_history;
use crate::process::RunOptions;
use crate::{Commit, Git, RepositoryLocation, StreamPage};
use anyhow::Result;

impl Git {
    /// Page `page` (0 = newest) of the commits reachable from `tip` that match `search` (a commit ID, or words matched
    /// in the message, see `history_arguments`), `page_size` per page.
    pub fn history_search_page(
        &self,
        location: &RepositoryLocation,
        tip: &str,
        search: &str,
        page: usize,
        page_size: usize,
    ) -> Result<StreamPage<Commit>> {
        let page_size = page_size.max(1);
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
        // One more than the page tells whether there is a next page; a commit ID match limits itself to one.
        if !criteria.iter().any(|arg| arg.starts_with("--max-count=")) {
            args.push(format!("--max-count={}", page_size + 1));
        }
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
