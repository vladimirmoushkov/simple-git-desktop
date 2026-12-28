//! What a push that arrived has to say beside its result. The remote has the commits then, so nothing that goes wrong in this
//! repository afterwards is a failure of the push, as with Git: the branch of the remote that is noted here
//! (`refs/remotes/origin/main`) could not be moved, or the upstream of a published branch could not be saved. Git writes an
//! `error:` line and ends well. Without a word the person would go on seeing the commits as not pushed.

use crate::lfs::upload::Uploads;
use crate::native_patch::BUSY_PAUSES_MS;
use crate::native_write::is_locked;
use git2::{Oid, Repository};
use std::cell::{Cell, RefCell};
use std::time::Duration;

/// References that are named in one line.
const NAMED: usize = 3;

/// Goes through the runs of one push.
#[derive(Default)]
pub(crate) struct PushNotes {
    pub uploads: Uploads,
    /// The remote-tracking references that stayed as they were, and why.
    stayed: RefCell<Vec<(String, String)>>,
    /// The branch whose upstream was not saved, and why.
    without_upstream: RefCell<Option<(String, String)>>,
    /// What a folder that took the push warns of.
    pub warnings: RefCell<Vec<String>>,
    /// What `transfer.credentialsInUrl` has to say.
    pub password: RefCell<Option<String>>,
    /// How many of [`BUSY_PAUSES_MS`] were waited: all references of a push share them.
    waited: Cell<usize>,
}

impl PushNotes {
    /// Moves the reference `local` to what the remote took. A lock of another program, and on Windows a file that one has open,
    /// is mostly gone after a moment: it tries again for a second in all. Whether it went. Nothing is left open when it
    /// `is_there` already.
    pub(crate) fn move_reference(&self, repo: &Repository, local: &str, new: Oid, is_there: bool) -> bool {
        loop {
            let Err(error) = repo.reference(local, new, true, "update by push") else { return true };
            if is_there {
                return false;
            }
            let is_busy = is_locked(&error) || (cfg!(windows) && error.class() == git2::ErrorClass::Os);
            let pause = BUSY_PAUSES_MS.get(self.waited.get()).filter(|_| is_busy);
            let Some(pause) = pause else {
                let lock = format!("{local}.lock");
                let why = match is_locked(&error) {
                    true if repo.commondir().join(&lock).exists() => format!("{lock} exists"),
                    true => "another program is using it".to_string(),
                    false => crate::config_value::said(&error),
                };
                self.stays(local, &why);
                return false;
            };
            self.waited.set(self.waited.get() + 1);
            std::thread::sleep(Duration::from_millis(*pause));
        }
    }

    pub(crate) fn stays(&self, local: &str, why: &str) {
        let why = why.strip_prefix("fatal: ").unwrap_or(why).trim_end_matches('.').to_string();
        let mut stayed = self.stayed.borrow_mut();
        // (a push that runs again says it once)
        stayed.retain(|(name, _)| name != local);
        stayed.push((local.to_string(), why));
    }

    pub(crate) fn upstream_not_saved(&self, branch: &str, why: String) {
        self.without_upstream.replace(Some((branch.to_string(), why)));
    }

    /// The sentences for the person, none when all went as it should.
    pub(crate) fn lines(&self) -> Vec<String> {
        let mut lines = self.uploads.notices();
        let stayed = self.stayed.borrow();
        if !stayed.is_empty() {
            let named = stayed.iter().take(NAMED).map(|(name, why)| {
                let short = name.strip_prefix("refs/remotes/").or(name.strip_prefix("refs/")).unwrap_or(name);
                format!("{short} ({why})")
            });
            let mut names = named.collect::<Vec<_>>().join(", ");
            if stayed.len() > NAMED {
                names.push_str(&format!(" and {} more", stayed.len() - NAMED));
            }
            lines.push(format!(
                "The push arrived, but this repository could not note it for {names}. Fetch when that is over; until \
                 then the commits are shown as not pushed"
            ));
        }
        lines.extend(self.warnings.borrow().iter().cloned());
        lines.extend(self.password.borrow().clone());
        if let Some((branch, why)) = &*self.without_upstream.borrow() {
            lines.push(format!(
                "{branch} was pushed, but its upstream was not saved: {why}. Publish it again to save it"
            ));
        }
        lines
    }
}
