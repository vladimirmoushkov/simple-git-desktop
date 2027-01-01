//! Notes about working files that do not look as their index entry says and were read and found the same.
//!
//! Git's status writes such an entry anew, so that the file is not read again. Our status writes nothing: without the notes it
//! reads the file each time. That is one file here and there with an index Git wrote, but every file with an index whose writer
//! left the parts below a second out, and every file written in the second of the index.
//!
//! A note holds for the same entry id, the same conversion and the same size and times of the file. It is made only when both
//! times were older than [`RACY_MARGIN`](crate::native_lfs::RACY_MARGIN) when the file was looked at: a write after that moves
//! the change time, which no program can set back, so the note no longer fits.

use crate::native_patch::convert::Plan;
use git2::Oid;
use std::collections::HashMap;
use std::fs::Metadata;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

/// What a working file looked like, before it was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Seen {
    size: u64,
    modified: SystemTime,
    /// `native_lfs::change_stamp`; on Windows only asked where it is needed, as the file has to be opened for it.
    changed: Option<i128>,
}

impl Seen {
    pub(crate) fn of(metadata: &Metadata) -> Option<Seen> {
        let changed = if cfg!(unix) { crate::native_lfs::change_stamp(Path::new(""), metadata) } else { None };
        Some(Seen { size: metadata.len(), modified: metadata.modified().ok()?, changed })
    }

    /// With its change time, when both times are older than `begun` by the margin.
    #[cfg_attr(not(windows), allow(unused_variables, unused_mut))]
    pub(crate) fn settled(mut self, file: &Path, begun: SystemTime) -> Option<Seen> {
        if self.modified.checked_add(crate::native_lfs::RACY_MARGIN).is_none_or(|settled| settled > begun) {
            return None;
        }
        #[cfg(windows)]
        if self.changed.is_none() {
            self.changed = crate::native_lfs::change_stamp_of(&std::fs::File::open(file).ok()?);
        }
        crate::native_lfs::change_is_settled(self.changed?, begun).then_some(self)
    }
}

/// The file, as it was seen, is what this entry says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Note {
    pub seen: Seen,
    pub id: Oid,
    pub plan: Plan,
}

pub(crate) type Checkout = HashMap<String, Note>;

/// The notes of the checkouts read last, each no longer than the index (a status of the whole folder replaces them).
#[derive(Default)]
pub(crate) struct Notes {
    checkouts: Mutex<HashMap<PathBuf, Arc<Checkout>>>,
}

const CHECKOUTS: usize = 16;

impl Notes {
    pub(crate) fn of(&self, folder: &Path) -> Arc<Checkout> {
        self.checkouts.lock().unwrap().get(folder).cloned().unwrap_or_default()
    }

    /// Keeps the notes of a status: `whole` of the whole folder, else of some paths (the others keep theirs).
    pub(crate) fn keep(&self, folder: &Path, mut notes: Checkout, whole: bool) {
        let mut checkouts = self.checkouts.lock().unwrap();
        if notes.is_empty() {
            if whole {
                checkouts.remove(folder);
            }
            return;
        }
        if !whole && let Some(before) = checkouts.get(folder) {
            for (path, note) in before.iter() {
                notes.entry(path.clone()).or_insert(*note);
            }
        }
        if checkouts.len() >= CHECKOUTS && !checkouts.contains_key(folder) {
            checkouts.clear();
        }
        checkouts.insert(folder.to_path_buf(), Arc::new(notes));
    }
}
