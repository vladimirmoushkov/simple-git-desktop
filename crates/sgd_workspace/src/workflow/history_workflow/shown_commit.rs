//! "Show in History" of a commit that is named elsewhere in the window (blame): its row where the list has it, else the
//! search for its ID; and in the commit the file it was named for.

use std::sync::Arc;

use gpui::Context;

use super::{CommitItem, FileItem, HistoryEvent, HistoryWorkflow};

/// The commit that is to be selected once its row is there.
pub(super) struct Wanted {
    id: String,
    path: String,
    /// Its ID was searched for: a list without it is the last word.
    searched: bool,
}

impl HistoryWorkflow {
    /// Selects commit `id` and in it the file `path`. The caller has shown the History view, whose first page may still
    /// be on its way: it is waited for, since the commit can be in it.
    pub fn show_commit(&mut self, id: &str, path: &str, cx: &mut Context<Self>) {
        if self.session.is_none() {
            return;
        }
        cx.emit(HistoryEvent::CommitsAsked);
        self.wanted = Some(Wanted { id: id.to_string(), path: path.to_string(), searched: false });
        if self.only.is_some() {
            // (the commits of one file are not where every commit can be; the first page finds it, or its ID is searched for)
            self.whole = None;
            self.search_text.clear();
            self.active_query = None;
            self.show_all_commits(cx);
        } else if !self.is_loading_commits || self.active_query.is_some() {
            self.find_wanted(cx);
        }
        cx.notify();
    }

    /// Rows are there: the wanted commit is selected, or searched for when they do not have it.
    pub(super) fn find_wanted(&mut self, cx: &mut Context<Self>) {
        let Some(mut wanted) = self.wanted.take() else { return };
        // (another search, or none, took the place of the one for its ID)
        if wanted.searched && self.active_query.as_deref() != Some(&wanted.id) {
            return;
        }
        let row = self.commits.iter().find(|row| row.commit.id == wanted.id).cloned();
        match row {
            Some(row) => {
                self.wanted_file = Some((wanted.id, wanted.path));
                self.set_selection(vec![row.clone()], Some(row), cx);
                // (the commit was selected already, and its files are listed)
                if !self.is_loading_files && !self.file_items.is_empty() {
                    if !self.file_filter.is_empty() {
                        self.set_file_filter("", cx);
                    }
                    let file = self.take_wanted_file();
                    if file.is_some() {
                        self.select_file(file, cx);
                    }
                }
            }
            None if !wanted.searched => {
                let id = wanted.id.clone();
                wanted.searched = true;
                self.wanted = Some(wanted);
                self.set_search_text(&id, cx);
                self.search(cx);
            }
            None => {}
        }
    }

    /// The file to select in the files that were just listed.
    pub(super) fn take_wanted_file(&mut self) -> Option<Arc<FileItem>> {
        let (id, path) = self.wanted_file.take()?;
        let of = |commit: &Arc<CommitItem>| commit.commit.id == id;
        self.selected_commit.as_ref().filter(|commit| of(commit))?;
        self.visible_files.iter().find(|file| file.path == path).cloned()
    }
}
