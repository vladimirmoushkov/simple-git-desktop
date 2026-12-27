//! A push into a folder is stored by libgit2 itself (`transports/local.c`, patch 84 in `third_party/libgit2-sys/README.md`), and
//! no `receive-pack` looks at what came. This does. The pack is in a folder of its own below the receiver's `objects` then, and
//! no reference has changed. A new value is good when all is there that it leads to, by the rules of the receiver: its shallow
//! list, its grafts, its promisor packs, its alternates (`connectivity.rs`). What its own references reach counts as whole, as
//! with Git. The other values are rejected in Git's words, each by itself. `tests/native_push_into_folder.rs` has the cases.
//!
//! libgit2 asks on the thread that pushes, so what it needs is kept per thread, as in `network_wait.rs`.

use crate::ancestry::Ancestry;
use crate::cancel::Cancel;
use crate::config_value;
use crate::connectivity::{self, Lost};
use crate::object_id::Format;
use crate::process::git_error;
use anyhow::Result;
use git2::{Oid, PackOutside, Repository};
use std::cell::RefCell;
use std::collections::HashSet;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::path::{Path, PathBuf};
use std::sync::Once;

const CHECK: c_int = 0;
const WRITES: c_int = 1;

const GOOD: c_int = 0;
const MISSING: c_int = 1;
const SHALLOW: c_int = 2;

/// `git_folder_push` in `git2/sys/transport.h`.
#[repr(C)]
struct FolderPush {
    folder: *const c_char,
    incoming: *const c_char,
    outside: *mut c_void,
    count: usize,
    names: *const *const c_char,
    ids: *const *const c_char,
    verdicts: *mut c_int,
}

type Callback = extern "C" fn(c_int, *mut FolderPush) -> c_int;

unsafe extern "C" {
    fn git_folder_push_set_callback(callback: Option<Callback>);
}

struct Checking {
    /// The repository that pushes.
    source: PathBuf,
    cancel: Cancel,
    /// The references are written from now on.
    writes: bool,
    failed: Option<anyhow::Error>,
}

thread_local! {
    static CHECKING: RefCell<Option<Checking>> = const { RefCell::new(None) };
}

/// The pushes of this thread are checked until this is dropped.
pub(crate) struct Checks {
    // (it must be dropped by the thread that made it)
    _here: std::marker::PhantomData<*const ()>,
}

pub(crate) fn begin(source: &Repository, cancel: &Cancel) -> Checks {
    static CALLBACK: Once = Once::new();
    // SAFETY: a plain function that lives as long as the process; it is set before the first push, as every push begins here.
    CALLBACK.call_once(|| unsafe { git_folder_push_set_callback(Some(asked)) });
    let checking =
        Checking { source: source.path().to_path_buf(), cancel: cancel.clone(), writes: false, failed: None };
    CHECKING.with(|now| *now.borrow_mut() = Some(checking));
    Checks { _here: std::marker::PhantomData }
}

impl Checks {
    /// Whether a reference of the folder can have changed.
    pub(crate) fn began_to_write(&self) -> bool {
        CHECKING.with(|now| now.borrow().as_ref().is_none_or(|now| now.writes))
    }

    /// Why the check could not be made.
    pub(crate) fn failed(&self) -> Option<anyhow::Error> {
        CHECKING.with(|now| now.borrow_mut().as_mut().and_then(|now| now.failed.take()))
    }
}

impl Drop for Checks {
    fn drop(&mut self) {
        let _ = CHECKING.try_with(|now| now.borrow_mut().take());
    }
}

/// 0, or -1: then no reference is written.
extern "C" fn asked(what: c_int, push: *mut FolderPush) -> c_int {
    // (never a panic into C)
    let answer = std::panic::catch_unwind(|| {
        // (a push that nobody announced with [`begin`], as a test's own, is checked as well: only the wording for a source that
        // is cut off needs the source)
        let (source, cancel) = CHECKING.with(|now| match now.borrow_mut().as_mut() {
            Some(now) => {
                now.writes |= what == WRITES;
                (Some(now.source.clone()), now.cancel.clone())
            }
            None => (None, Cancel::new()),
        });
        if what != CHECK {
            return what == WRITES;
        }
        // SAFETY: local.c gives a push whose texts and lists live as long as this call, with `count` entries in each list,
        // and nothing else uses them meanwhile.
        let done = unsafe {
            let push = &mut *push;
            check(push, source.as_deref(), &cancel)
        };
        match done {
            Ok(()) => true,
            Err(error) => {
                CHECKING.with(|now| {
                    if let Some(now) = now.borrow_mut().as_mut() {
                        now.failed = Some(error);
                    }
                });
                false
            }
        }
    });
    if answer.unwrap_or(false) { 0 } else { -1 }
}

/// # Safety
/// The pointers of `push` are valid, its lists have `count` entries.
unsafe fn check(push: &mut FolderPush, source: Option<&Path>, cancel: &Cancel) -> Result<()> {
    let texts = |list: *const *const c_char| -> Vec<&[u8]> {
        // SAFETY: as above
        (0..push.count).map(|n| unsafe { CStr::from_ptr(*list.add(n)) }.to_bytes()).collect()
    };
    let path = |text: *const c_char| -> Result<PathBuf> {
        // SAFETY: as above
        let text = unsafe { CStr::from_ptr(text) }.to_bytes();
        crate::paths::from_bytes(text).ok_or_else(|| git_error("fatal: the folder's name can't be read", 128))
    };
    let (names, ids) = (texts(push.names), texts(push.ids));
    // SAFETY: local.c keeps it until this returns
    let outside = (!push.outside.is_null()).then(|| unsafe { PackOutside::borrowed(push.outside.cast()) });
    let verdicts = {
        let incoming = if push.incoming.is_null() { None } else { Some(path(push.incoming)?) };
        let arrived = incoming.as_deref().zip(outside.as_ref());
        verdicts(&path(push.folder)?, arrived, &names, &ids, source, cancel)?
    };
    // SAFETY: as above
    let answers = unsafe { std::slice::from_raw_parts_mut(push.verdicts, push.count) };
    answers.copy_from_slice(&verdicts);
    Ok(())
}

fn verdicts(
    folder: &Path,
    arrived: Option<(&Path, &PackOutside<'_>)>,
    names: &[&[u8]],
    ids: &[&[u8]],
    source: Option<&Path>,
    cancel: &Cancel,
) -> Result<Vec<c_int>> {
    let failed = |error: git2::Error| git_error(format!("fatal: {}", config_value::said(&error)), 128);
    // (opened now: its references as they are at this moment)
    let repo = Repository::open(folder).map_err(failed)?;
    let format = Format::of(&repo).map_err(failed)?;
    let odb = repo.odb().map_err(failed)?;
    if let Some((incoming, _)) = arrived {
        let incoming = incoming.to_str().ok_or_else(|| git_error("fatal: the folder's name is not text", 128))?;
        odb.add_disk_alternate(incoming).map_err(failed)?;
    }
    let ids: Vec<Oid> = ids
        .iter()
        .map(|id| std::str::from_utf8(id).ok().and_then(|id| format.parse(id).ok()))
        .collect::<Option<_>>()
        .ok_or_else(|| git_error("fatal: the push has an id that is none", 128))?;
    let near: HashSet<Oid> = names
        .iter()
        .filter_map(|name| repo.find_reference(std::str::from_utf8(name).ok()?).ok()?.resolve().ok()?.target())
        .collect();
    let tips = || {
        // (one that is missing here makes the walk longer)
        let known = crate::ref_store::as_far_as_readable(&repo, "refs/").unwrap_or_default();
        let mut tips: HashSet<Oid> = known.into_iter().filter_map(|(_, id)| id).collect();
        tips.extend(repo.refname_to_id("HEAD").ok());
        Ok(tips)
    };
    let packs = arrived.map(|(incoming, outside)| (outside, incoming.join("pack")));
    let arrived = packs.as_ref().map(|(outside, packs)| (*outside, packs.as_path()));
    // (A partial clone may lack what an object from its promisor remote names, and nothing else. A fetch takes an unsure answer
    // for promised after it has asked again; here nobody can be asked, and Git rejects it: `into_a_partial_folder`.)
    let lost = |wanted: &[Oid]| connectivity::lost(&repo, wanted, arrived, &near, &tips, cancel);
    if lost(&ids)?.is_none() {
        return Ok(vec![GOOD; ids.len()]);
    }
    let cut = source.map_or_else(|| Ok(HashSet::new()), |source| behind_the_cuts(source, format, cancel))?;
    ids.iter()
        .map(|id| {
            Ok(match lost(std::slice::from_ref(id))? {
                None => GOOD,
                Some(Lost::Missing(missing)) if cut.contains(&missing) => SHALLOW,
                Some(_) => MISSING,
            })
        })
        .collect()
}

/// The parents that the pushing repository leaves out, where its history is cut off (`shallow`).
fn behind_the_cuts(source: &Path, format: Format, cancel: &Cancel) -> Result<HashSet<Oid>> {
    let failed = |error: git2::Error| git_error(format!("fatal: {}", config_value::said(&error)), 128);
    let repo = Repository::open(source).map_err(failed)?;
    let odb = repo.odb().map_err(failed)?;
    let (_, grafts) = Ancestry::open(&repo, cancel)?.into_changed();
    let mut behind = HashSet::new();
    for (id, _) in grafts.iter().filter(|(_, parents)| parents.is_empty()) {
        if let Ok(object) = odb.read(*id)
            && let Some(found) = crate::pack_commits::header(object.data(), format)
        {
            behind.extend(found.parents);
        }
    }
    Ok(behind)
}

#[cfg(test)]
mod tests {
    use super::*;
    use git2::{PushOptions, RemoteCallbacks, Signature};

    /// The callback stays for the whole process: a push of other code, that nobody announced, is checked by it as well.
    #[test]
    fn a_push_that_nobody_announced_is_checked_too() {
        let root = std::env::temp_dir().join(format!("simplegit-push-check-{}", crate::revisions::unique_name()));
        let work = Repository::init(root.join("work")).unwrap();
        let someone = Signature::new("A", "a@example.com", &git2::Time::new(1_700_000_000, 0)).unwrap();
        let tree = work.find_tree(work.treebuilder(None).unwrap().write().unwrap()).unwrap();
        let first = work.commit(None, &someone, &someone, "1", &tree, &[]).unwrap();
        let parent = work.find_commit(first).unwrap();
        let second = work.commit(None, &someone, &someone, "2", &tree, &[&parent]).unwrap();
        // what the folder says of the push of `id`, and what it has then
        let push = |work: &Repository, id: Oid, name: &str| {
            let to = Repository::init_bare(root.join(name)).unwrap();
            work.reference("refs/heads/x", id, true, "").unwrap();
            let said = RefCell::new(None);
            let mut callbacks = RemoteCallbacks::new();
            callbacks.push_update_reference(|_, status| {
                *said.borrow_mut() = status.map(String::from);
                Ok(())
            });
            let mut options = PushOptions::new();
            options.remote_callbacks(callbacks);
            let mut remote = work.remote_anonymous(to.path().to_str().unwrap()).unwrap();
            remote.push(&["refs/heads/x"], Some(&mut options)).unwrap();
            drop((remote, options));
            (said.into_inner(), to.refname_to_id("refs/heads/x").ok())
        };
        {
            let checks = begin(&work, &Cancel::new());
            assert_eq!(push(&work, second, "announced.git"), (None, Some(second)));
            assert!(checks.began_to_write());
        }
        assert_eq!(push(&work, second, "whole.git"), (None, Some(second)));
        // (the history is cut off here, so the parent stays behind)
        std::fs::write(work.path().join("shallow"), format!("{second}\n")).unwrap();
        let work = Repository::open(work.path()).unwrap();
        assert!(work.is_shallow());
        assert_eq!(push(&work, second, "cut.git"), (Some("missing necessary objects".to_string()), None));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
