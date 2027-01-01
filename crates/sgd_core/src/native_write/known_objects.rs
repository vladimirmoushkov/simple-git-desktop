//! Which objects of a repository this process knows to be whole.
//!
//! The index asks for every entry whether its object is there and a blob, and opens and reads the object for that. When files are
//! staged, unstaged and staged again their objects are there already, and nothing about them has changed. So what was found
//! once is remembered, and the next staging doesn't open them.
//!
//! **What is known:** the id and the length of the single file of an object that this process has written itself, or has read from
//! its beginning to its end and found to be the content that is staged. A written one counts from the end of its staging on, when
//! the flush that the settings ask for is over as well. A staging that fails or is canceled teaches nothing.
//!
//! **What is asked each time:** whether the file is there (`git gc` can have taken it away) and has that length. If not, the id is
//! forgotten and the index asks as before, with the same words when the object is damaged. Another program can also have
//! written the same content in another length: the next staging reads that one, and knows it then.
//!
//! **Not noticed**, and not by Git either: damage that leaves the length as it is while the app runs, on a disk that went away and
//! came back, or by somebody who writes into the object. (After a crash of the system this process is gone, and all it knew.)
//!
//! Only for the repository's own object folder: never for a pack, and never for a folder that is borrowed from.

use super::stored::Stored;
use crate::object_id::Format;
use git2::{ObjectType, Odb, Oid};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};

/// So many ids are remembered, of all repositories together: they take about 6 MB. Then all are forgotten: to know which of them
/// were used last would cost more than to look at them once more.
const MOST: usize = 100_000;
/// To read a larger object to its end takes longer than to look at its beginning, as the index does.
const LARGEST: usize = 1024 * 1024;

type Place = (PathBuf, Format);

#[derive(Default)]
pub(super) struct All {
    places: HashMap<Arc<Place>, HashMap<Oid, u64>>,
    count: usize,
}

impl All {
    pub(super) fn get(&self, place: &Arc<Place>, id: Oid) -> Option<u64> {
        self.places.get(place)?.get(&id).copied()
    }

    pub(super) fn add(&mut self, place: &Arc<Place>, id: Oid, length: u64, most: usize) {
        if self.count >= most {
            *self = All::default();
        }
        let before = self.places.entry(place.clone()).or_default().insert(id, length);
        self.count += usize::from(before.is_none());
    }

    pub(super) fn forget(&mut self, place: &Arc<Place>, id: Oid) {
        let gone = self.places.get_mut(place).and_then(|ids| ids.remove(&id));
        self.count -= usize::from(gone.is_some());
    }
}

fn all() -> MutexGuard<'static, All> {
    static ALL: LazyLock<Mutex<All>> = LazyLock::new(Mutex::default);
    ALL.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The objects that were opened to see whether they are whole, by a staging or by the index: in which store, and which.
#[cfg(test)]
pub(super) static LOOKS: Mutex<Vec<(PathBuf, Oid)>> = Mutex::new(Vec::new());

/// What is known of one repository's objects.
#[derive(Clone)]
pub(crate) struct Known(Arc<Place>);

impl Known {
    /// `None`: the folder can't be told from another one, and nothing is known of it.
    pub(super) fn of(repo: &git2::Repository) -> Option<Known> {
        let folder = std::fs::canonicalize(repo.commondir().join("objects")).ok()?;
        Some(Known(Arc::new((folder, Format::of(repo).ok()?))))
    }

    /// The length of the single file of `id`. `None`: there is none, or it is empty.
    pub(super) fn length(&self, id: Oid) -> Option<u64> {
        let name = id.to_string();
        let file = self.0.0.join(&name[..2]).join(&name[2..]);
        let found = std::fs::symlink_metadata(file).ok()?;
        (found.is_file() && found.len() > 0).then_some(found.len())
    }

    fn remembered(&self, id: Oid) -> Option<u64> {
        all().get(&self.0, id)
    }

    /// Called before an object is opened for that question.
    pub(super) fn note_look(&self, _id: Oid) {
        #[cfg(test)]
        LOOKS.lock().unwrap_or_else(PoisonError::into_inner).push((self.0.0.clone(), _id));
    }

    /// Whether the object `id` is there and whole.
    pub(super) fn is_whole(&self, id: Oid) -> bool {
        let Some(length) = self.remembered(id) else { return false };
        let is_there = self.length(id) == Some(length);
        if !is_there {
            all().forget(&self.0, id);
        }
        is_there
    }

    /// Reads the object of `content`, which was there already, unless it is known. What is in a pack, can't be read or isn't
    /// `content` stays unknown, and the index asks for it.
    pub(super) fn learn(&self, odb: &Odb<'_>, blob: Stored, content: &[u8]) {
        let id = blob.id();
        if blob.is_written() || blob.is_in_a_pack() || content.len() > LARGEST || self.remembered(id).is_some() {
            return;
        }
        let Some(length) = self.length(id) else { return };
        self.note_look(id);
        let is_it = |found: git2::OdbObject<'_>| found.kind() == ObjectType::Blob && found.data() == content;
        if odb.read_unchecked(id).is_ok_and(is_it) {
            self.add([(id, length)]);
        }
    }

    /// These are whole, and as safe from a crash as they will be.
    pub(super) fn add(&self, ids: impl IntoIterator<Item = (Oid, u64)>) {
        let mut all = all();
        for (id, length) in ids {
            all.add(&self.0, id, length, MOST);
        }
    }
}
