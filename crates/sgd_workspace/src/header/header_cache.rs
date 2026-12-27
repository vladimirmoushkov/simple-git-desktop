//! The title bar's caches, shared with worker threads (C#: `TitleBarViewModel`'s `_inventory`, `_details` and
//! `_remotes`, written with `Volatile`): the open repository's inventory (branches, worktrees, remotes), its branch
//! details (upstreams, remote-tracking branches) and its remotes. A dialog opens at once with what is cached and reads
//! the rest behind it; the sync button uses the remotes. Each entry belongs to one repository (its common directory)
//! and is ignored for another.

use std::sync::{Arc, Mutex};

use sgd_core::{BranchDetails, BranchParts, Cancel, Git, RepositoryInventory, RepositoryLocation};

use crate::settings::PathKeys;

#[derive(Default)]
pub struct HeaderCache {
    inventory: Mutex<Option<(String, RepositoryInventory)>>,
    details: Mutex<Option<(String, BranchDetails)>>,
    remotes: Mutex<Option<(String, Arc<Vec<String>>)>>,
}

fn common_of(location: &RepositoryLocation) -> String {
    location.common_directory.to_string_lossy().into_owned()
}

impl HeaderCache {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// The inventory as last read for `common_directory`, or `None`.
    pub fn inventory(&self, common_directory: &str) -> Option<RepositoryInventory> {
        let cached = self.inventory.lock().expect("the inventory cache is not poisoned");
        cached
            .as_ref()
            .filter(|(common, _)| PathKeys::same(Some(common), Some(common_directory)))
            .map(|(_, i)| i.clone())
    }

    /// The upstreams and remote-tracking branches as last read for `common_directory`, or `None`.
    pub fn details(&self, common_directory: &str) -> Option<BranchDetails> {
        let cached = self.details.lock().expect("the details cache is not poisoned");
        cached
            .as_ref()
            .filter(|(common, _)| PathKeys::same(Some(common), Some(common_directory)))
            .map(|(_, d)| d.clone())
    }

    /// The repository's remotes, or `None` while they are being read (or belong to another repository).
    pub fn remotes(&self, common_directory: &str) -> Option<Arc<Vec<String>>> {
        let cached = self.remotes.lock().expect("the remotes cache is not poisoned");
        cached
            .as_ref()
            .filter(|(common, _)| PathKeys::same(Some(common), Some(common_directory)))
            .map(|(_, r)| r.clone())
    }

    pub fn set_remotes(&self, common_directory: &str, names: Arc<Vec<String>>) {
        *self.remotes.lock().expect("the remotes cache is not poisoned") = Some((common_directory.to_string(), names));
    }

    /// Forgets the inventory (after remotes were edited: the next read starts over).
    pub fn forget_inventory(&self) {
        *self.inventory.lock().expect("the inventory cache is not poisoned") = None;
    }

    /// Branches, worktrees and remotes of the repository of `location`. Core compares its file-system stamp with the
    /// cached inventory's and returns the cached one when nothing that affects them changed (no Git process, no
    /// repository read); otherwise it reads them again. Worker threads. C#: `InventoryAsync`.
    pub fn read_inventory(&self, git: &Git, location: &RepositoryLocation) -> anyhow::Result<RepositoryInventory> {
        let common = common_of(location);
        let previous = self.inventory(&common);
        let inventory = git.read_inventory(location, previous.as_ref())?;
        *self.inventory.lock().expect("the inventory cache is not poisoned") = Some((common, inventory.clone()));
        Ok(inventory)
    }

    /// The branches with their upstreams and the remote-tracking ones, all from one read of the references, and caches
    /// them. Worker threads. C#: `ReadBranchDetailsAsync`.
    pub fn read_branches(
        &self,
        git: &Git,
        location: &RepositoryLocation,
        cancel: &Cancel,
    ) -> anyhow::Result<(RepositoryInventory, BranchDetails)> {
        let read = git.read_branches(location, BranchParts { details: true, tips: false }, cancel)?;
        let details = read.details.expect("the details were asked for");
        let common = common_of(location);
        *self.inventory.lock().expect("the inventory cache is not poisoned") =
            Some((common.clone(), read.inventory.clone()));
        *self.details.lock().expect("the details cache is not poisoned") = Some((common, details.clone()));
        Ok((read.inventory, details))
    }
}
