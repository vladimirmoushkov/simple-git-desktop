//! A push into a folder is stored by libgit2 itself (`transports/local.c`, patch 84 in `third_party/libgit2-sys/README.md`), and
//! no `receive-pack` looks at what came. This does. The pack is in a folder of its own below the receiver's `objects` then, and
//! no reference has changed. A new value is good when all is there that it leads to, by the rules of the receiver: its shallow
//! list, its grafts, its promisor packs, its alternates (`connectivity.rs`). What its own references reach counts as whole, as
//! with Git. The other values are rejected in Git's words, each by itself. `tests/native_push_into_folder.rs` has the cases.
//!
//! Where the folder has `receive.denyNonFastForwards`, a branch only moves forward. That is also decided here: the new commits
//! have arrived, and the history is the folder's, with what it replaces. The value it moves from is the one of the push's list,
//! as with Git, and the reference is written only if it still has that one (patch 87).
//!
//! libgit2 asks on the thread that pushes, so what it needs is kept per thread, as in `network_wait.rs`.

use crate::ancestry::{Ancestry, Forward};
use crate::cancel::Cancel;
use crate::config_value;
use crate::connectivity::{self, Lost};
use crate::errors::git_error;
use crate::object_id::Format;
use anyhow::Result;
use git2::{Oid, PackOutside, Repository};
use std::cell::RefCell;
use std::collections::HashSet;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::{Path, PathBuf};
use std::sync::Once;

const CHECK: c_int = 0;
const WRITES: c_int = 1;

const GOOD: c_int = 0;
const MISSING: c_int = 1;
const SHALLOW: c_int = 2;
/// Not a value of libgit2, which rejects each that is not `GOOD`: [`is_rewind`] says that it was for this.
const REWIND: c_int = 3;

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
    who_name: *const c_char,
    who_email: *const c_char,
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
    /// The folder takes no branch that moves otherwise than forward.
    denies_rewinds: bool,
    /// The name and the address for the folder's logs.
    who: Option<(CString, CString)>,
    /// The references of the push with the values that the folder listed.
    listed: Vec<(String, Oid)>,
    /// The branches that were rejected because they would not move forward.
    rewinds: Vec<Vec<u8>>,
}

thread_local! {
    static CHECKING: RefCell<Option<Checking>> = const { RefCell::new(None) };
}

/// The pushes of this thread are checked until this is dropped.
pub(crate) struct Checks {
    // (it must be dropped by the thread that made it)
    _here: std::marker::PhantomData<*const ()>,
}

/// `denies_rewinds`: `receive.denyNonFastForwards` of the folder. `who`: the name and the address that its logs get.
pub(crate) fn begin(source: &Repository, denies_rewinds: bool, who: &(String, String), cancel: &Cancel) -> Checks {
    static CALLBACK: Once = Once::new();
    // SAFETY: a plain function that lives as long as the process; it is set before the first push, as every push begins here.
    CALLBACK.call_once(|| unsafe { git_folder_push_set_callback(Some(asked)) });
    let checking = Checking {
        source: source.path().to_path_buf(),
        cancel: cancel.clone(),
        writes: false,
        failed: None,
        denies_rewinds,
        who: CString::new(who.0.as_str()).ok().zip(CString::new(who.1.as_str()).ok()),
        listed: Vec::new(),
        rewinds: Vec::new(),
    };
    CHECKING.with(|now| *now.borrow_mut() = Some(checking));
    Checks { _here: std::marker::PhantomData }
}

/// What the folder listed for the references of this thread's push, before anything is sent.
pub(crate) fn listed(values: Vec<(String, Oid)>) {
    CHECKING.with(|now| {
        if let Some(now) = now.borrow_mut().as_mut() {
            now.listed = values;
        }
    });
}

/// Whether the folder rejected `reference` because it would not move forward.
pub(crate) fn is_rewind(reference: &str) -> bool {
    CHECKING.with(|now| {
        now.borrow().as_ref().is_some_and(|now| now.rewinds.iter().any(|name| name == reference.as_bytes()))
    })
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
        let (source, cancel, forward) = CHECKING.with(|now| match now.borrow_mut().as_mut() {
            Some(now) => {
                now.writes |= what == WRITES;
                let forward = if now.denies_rewinds { now.listed.clone() } else { Vec::new() };
                (Some(now.source.clone()), now.cancel.clone(), forward)
            }
            None => (None, Cancel::new(), Vec::new()),
        });
        if what != CHECK {
            return what == WRITES;
        }
        // SAFETY: local.c gives a push whose texts and lists live as long as this call, with `count` entries in each list,
        // and nothing else uses them meanwhile.
        let push = unsafe { &mut *push };
        CHECKING.with(|now| {
            // (the texts stay where they are until the push has ended: [`Checks`])
            if let Some((name, email)) = now.borrow().as_ref().and_then(|now| now.who.as_ref()) {
                (push.who_name, push.who_email) = (name.as_ptr(), email.as_ptr());
            }
        });
        // SAFETY: as above
        let done = unsafe { check(push, source.as_deref(), &forward, &cancel) };
        match done {
            Ok(rewinds) => {
                CHECKING.with(|now| {
                    if let Some(now) = now.borrow_mut().as_mut() {
                        now.rewinds = rewinds;
                    }
                });
                true
            }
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

/// The branches that would not move forward are the answer; `forward` has the references that are asked for it.
///
/// # Safety
/// The pointers of `push` are valid, its lists have `count` entries.
unsafe fn check(
    push: &mut FolderPush,
    source: Option<&Path>,
    forward: &[(String, Oid)],
    cancel: &Cancel,
) -> Result<Vec<Vec<u8>>> {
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
        verdicts(&path(push.folder)?, arrived, &names, &ids, source, forward, cancel)?
    };
    // SAFETY: as above
    let answers = unsafe { std::slice::from_raw_parts_mut(push.verdicts, push.count) };
    answers.copy_from_slice(&verdicts);
    let rewinds = names.iter().zip(&verdicts).filter(|(_, verdict)| **verdict == REWIND);
    Ok(rewinds.map(|(name, _)| name.to_vec()).collect())
}

fn verdicts(
    folder: &Path,
    arrived: Option<(&Path, &PackOutside<'_>)>,
    names: &[&[u8]],
    ids: &[&[u8]],
    source: Option<&Path>,
    forward: &[(String, Oid)],
    cancel: &Cancel,
) -> Result<Vec<c_int>> {
    let failed = |error: git2::Error| git_error(format!("fatal: {}", config_value::said(&error)), 128);
    // (opened now: its references as they are at this moment)
    let repo = Repository::open_target(folder).map_err(failed)?;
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
    let mut walk = Forward::new(&repo, cancel);
    let mut of_whole = |name: &[u8], new: Oid| -> Result<c_int> {
        // (other references move as they like, also with the setting)
        let old = forward.iter().find(|(listed, _)| listed.as_bytes() == name && listed.starts_with("refs/heads/"));
        let old = old.map(|(_, old)| *old).filter(|old| !old.is_zero() && *old != new);
        Ok(if old.map_or(Ok(true), |old| walk.is_forward(old, new))? { GOOD } else { REWIND })
    };
    if lost(&ids)?.is_none() {
        return names.iter().zip(&ids).map(|(name, id)| of_whole(name, *id)).collect();
    }
    let cut = source.map_or_else(|| Ok(HashSet::new()), |source| behind_the_cuts(source, format, cancel))?;
    names
        .iter()
        .zip(&ids)
        .map(|(name, id)| {
            Ok(match lost(std::slice::from_ref(id))? {
                None => of_whole(name, *id)?,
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

    fn nobody() -> (String, String) {
        ("A".to_string(), "a@example.com".to_string())
    }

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
            let checks = begin(&work, false, &nobody(), &Cancel::new());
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

    /// `receive.denyNonFastForwards` is about branches: a tag and any other reference moves with force. (The app moves no tag of
    /// a remote, so that is asked here and not in `native_push_settings.rs`.)
    #[test]
    fn only_a_branch_has_to_move_forward() {
        let root = std::env::temp_dir().join(format!("simplegit-push-rewind-{}", crate::revisions::unique_name()));
        let work = Repository::init(root.join("work")).unwrap();
        let to = Repository::init_bare(root.join("to.git")).unwrap();
        let someone = Signature::new("A", "a@example.com", &git2::Time::new(1_700_000_000, 0)).unwrap();
        let tree = work.find_tree(work.treebuilder(None).unwrap().write().unwrap()).unwrap();
        let [one, other] = ["1", "2"].map(|text| work.commit(None, &someone, &someone, text, &tree, &[]).unwrap());
        let names = ["refs/heads/x", "refs/heads/y", "refs/tags/x", "refs/notes/x", "refs/changes/x"];
        let push = |id: Oid| {
            for name in names {
                work.reference(name, id, true, "").unwrap();
            }
            let rejected = RefCell::new(Vec::new());
            let mut callbacks = RemoteCallbacks::new();
            callbacks.push_negotiation(|updates| {
                listed(updates.iter().map(|to| (to.dst_refname().unwrap().to_string(), to.src())).collect());
                Ok(())
            });
            callbacks.push_update_reference(|name, status| {
                if status.is_some() {
                    rejected.borrow_mut().push((name.to_string(), is_rewind(name)));
                }
                Ok(())
            });
            let mut options = PushOptions::new();
            options.remote_callbacks(callbacks);
            let mut remote = work.remote_anonymous(to.path().to_str().unwrap()).unwrap();
            remote.push(&names.map(|name| format!("+{name}:{name}")), Some(&mut options)).unwrap();
            drop((remote, options));
            rejected.into_inner()
        };
        let there = || names.map(|name| to.refname_to_id(name).unwrap());
        {
            let _checks = begin(&work, true, &nobody(), &Cancel::new());
            assert_eq!(push(one), []);
            assert_eq!(there(), [one; 5]);
            assert_eq!(push(one), [], "what is there already");
            let branches = ["refs/heads/x", "refs/heads/y"].map(|name| (name.to_string(), true));
            assert_eq!(push(other), branches);
            assert_eq!(there(), [one, one, other, other, other]);
        }
        let _checks = begin(&work, false, &nobody(), &Cancel::new());
        assert_eq!(push(other), []);
        assert_eq!(there(), [other; 5]);
        drop(_checks);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
