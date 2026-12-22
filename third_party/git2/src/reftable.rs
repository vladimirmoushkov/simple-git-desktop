//! Simple Git Desktop's patch: batches of references and their logs in a reftable repository, and reads of a store that
//! belongs to no open repository. libgit2's reference API has no words for them (`third_party/libgit2-sys/README.md`,
//! patch 9).
//!
//! Names, targets and the text of log lines are bytes: Git does not promise UTF-8 for any of them.

use std::ffi::{CStr, CString};
use std::num::NonZeroU64;
use std::path::Path;
use std::ptr;

use libc::{c_char, c_int, c_void};

use crate::util::Binding;
use crate::{raw, Buf, Error, IntoCString, ObjectFormat, Oid, Repository};

/// What a reference holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RefValue {
    /// An object, by its id.
    Id(Oid),
    /// Another reference, by its name.
    Symbolic(Vec<u8>),
}

/// What a reference must hold for a batch to be written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RefExpect {
    /// Anything, or nothing.
    Any,
    /// Nothing: the reference does not exist.
    Absent,
    /// Exactly this.
    Is(RefValue),
}

/// What a batch does with a reference.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RefChange {
    /// Nothing: the reference is only compared, or only its log changes.
    Keep,
    /// The reference gets this value and is made if need be.
    Set(RefValue),
    /// The reference goes. Its log stays unless `drop_log` is set.
    Delete,
}

/// A line of a reference's log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReftableLogLine {
    /// The line's place in the store. `None` in a batch: the line is appended. `Some`: it replaces the line with this key.
    pub key: Option<NonZeroU64>,
    /// The value before; zeros if there was none.
    pub old: Oid,
    /// The value after; zeros if there is none.
    pub new: Oid,
    /// The name of whoever changed it.
    pub name: Vec<u8>,
    /// Their address.
    pub email: Vec<u8>,
    /// The reason, one line. Git's own lines end with a line break, which is kept when reading.
    pub message: Vec<u8>,
    /// Seconds since 1970.
    pub time: i64,
    /// The time zone, in minutes east of UTC.
    pub offset: i32,
}

/// One reference in a batch.
#[derive(Clone, Debug)]
pub struct RefEdit {
    /// The full name.
    pub name: Vec<u8>,
    /// Compared under the store's lock.
    pub expect: RefExpect,
    /// The new value.
    pub change: RefChange,
    /// The reference whose whole log moves to this one (a renamed branch).
    pub log_from: Option<Vec<u8>>,
    /// Whether the log that is there is deleted.
    pub drop_log: bool,
    /// Lines to write, the oldest first.
    pub lines: Vec<ReftableLogLine>,
    /// Keys of single lines to delete.
    pub drop_keys: Vec<NonZeroU64>,
}

impl RefEdit {
    /// An edit that compares and changes nothing yet.
    pub fn new(name: impl Into<Vec<u8>>) -> RefEdit {
        RefEdit {
            name: name.into(),
            expect: RefExpect::Any,
            change: RefChange::Keep,
            log_from: None,
            drop_log: false,
            lines: Vec::new(),
            drop_keys: Vec::new(),
        }
    }
}

/// How tables are written: `reftable.*` and `core.sharedRepository`. Zero is the default everywhere.
#[derive(Clone, Copy, Debug, Default)]
pub struct ReftableOptions {
    /// How long to wait for another program's lock, in milliseconds (100 by default).
    pub lock_timeout_ms: u32,
    /// The permissions of new files.
    pub permissions: u32,
    /// `reftable.blockSize`
    pub block_size: u32,
    /// `reftable.restartInterval`
    pub restart_interval: u16,
    /// `reftable.geometricFactor`
    pub compaction_factor: u8,
    /// The opposite of `reftable.indexObjects`
    pub skip_index_objects: bool,
}

/// How much of a batch was written. When nothing was, there is an error instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum ReftableApplied {
    /// Everything.
    Done,
    /// The shared references and their logs were written, but not what belongs to the linked worktree's own store: for a
    /// commit, the line in HEAD's log. It must not be done again.
    WorktreeStoreNotWritten,
}

/// A batch that was refused. Nothing was changed.
#[derive(Debug)]
pub struct ReftableRefused {
    /// The place in the batch of the edit that was refused, if one was.
    pub edit: Option<usize>,
    /// The reason; its code is `Modified` when an expectation did not hold and `Locked` when another program is writing.
    pub error: Error,
}

impl From<Error> for ReftableRefused {
    fn from(error: Error) -> Self {
        ReftableRefused { edit: None, error }
    }
}

/// The C strings and arrays that a batch points at. They are only pushed to before any pointer into them is taken.
struct Owned {
    name: CString,
    expect_target: Option<CString>,
    target: Option<CString>,
    log_from: Option<CString>,
    texts: Vec<[CString; 3]>,
    lines: Vec<raw::git_reftable_log_line>,
    drop_keys: Vec<u64>,
}

fn optional(text: &Option<CString>) -> *const c_char {
    text.as_ref().map_or(ptr::null(), |text| text.as_ptr())
}

fn symbolic(value: &RefValue) -> Result<Option<CString>, Error> {
    match value {
        RefValue::Symbolic(target) => Ok(Some(CString::new(target.as_slice())?)),
        RefValue::Id(_) => Ok(None),
    }
}

/// The id as C has it; for a symbolic value zeros, which C does not read then.
fn raw_id(value: &RefValue) -> raw::git_oid {
    match value {
        RefValue::Id(id) => raw_oid(id),
        RefValue::Symbolic(_) => crate::util::zeroed_raw_oid(),
    }
}

fn raw_oid(id: &Oid) -> raw::git_oid {
    // SAFETY: `Oid::raw` is a pointer to the `git_oid` inside `id`, which is borrowed here; the value is copied.
    unsafe { *id.raw() }
}

impl Owned {
    fn new(edit: &RefEdit) -> Result<Owned, Error> {
        let mut texts = Vec::with_capacity(edit.lines.len());
        for line in &edit.lines {
            texts.push([
                CString::new(line.name.as_slice())?,
                CString::new(line.email.as_slice())?,
                CString::new(line.message.as_slice())?,
            ]);
        }
        let lines = edit
            .lines
            .iter()
            .zip(&texts)
            .map(|(line, [name, email, message])| raw::git_reftable_log_line {
                key: line.key.map_or(0, NonZeroU64::get),
                old_id: raw_oid(&line.old),
                new_id: raw_oid(&line.new),
                name: name.as_ptr(),
                email: email.as_ptr(),
                message: message.as_ptr(),
                time: line.time,
                offset: line.offset,
            })
            .collect();
        Ok(Owned {
            name: CString::new(edit.name.as_slice())?,
            expect_target: match &edit.expect {
                RefExpect::Is(value) => symbolic(value)?,
                RefExpect::Any | RefExpect::Absent => None,
            },
            target: match &edit.change {
                RefChange::Set(value) => symbolic(value)?,
                RefChange::Keep | RefChange::Delete => None,
            },
            log_from: edit.log_from.as_deref().map(CString::new).transpose()?,
            // moving the vector moves neither its elements' heap buffers nor the bytes the pointers above lead to
            texts,
            lines,
            drop_keys: edit.drop_keys.iter().map(|key| key.get()).collect(),
        })
    }

    fn raw(&self, edit: &RefEdit) -> raw::git_reftable_edit {
        let (expect, expect_id) = match &edit.expect {
            RefExpect::Any => (raw::GIT_REFTABLE_EXPECT_ANY, crate::util::zeroed_raw_oid()),
            RefExpect::Absent => (raw::GIT_REFTABLE_EXPECT_ABSENT, crate::util::zeroed_raw_oid()),
            RefExpect::Is(value @ RefValue::Id(_)) => (raw::GIT_REFTABLE_EXPECT_ID, raw_id(value)),
            RefExpect::Is(value) => (raw::GIT_REFTABLE_EXPECT_SYMBOLIC, raw_id(value)),
        };
        let (change, id) = match &edit.change {
            RefChange::Keep => (raw::GIT_REFTABLE_KEEP, crate::util::zeroed_raw_oid()),
            RefChange::Delete => (raw::GIT_REFTABLE_DELETE, crate::util::zeroed_raw_oid()),
            RefChange::Set(value @ RefValue::Id(_)) => (raw::GIT_REFTABLE_SET_ID, raw_id(value)),
            RefChange::Set(value) => (raw::GIT_REFTABLE_SET_SYMBOLIC, raw_id(value)),
        };
        debug_assert_eq!(self.texts.len(), self.lines.len());
        raw::git_reftable_edit {
            refname: self.name.as_ptr(),
            expect,
            change,
            expect_id,
            id,
            expect_target: optional(&self.expect_target),
            target: optional(&self.target),
            log_from: optional(&self.log_from),
            drop_log: c_int::from(edit.drop_log),
            lines: self.lines.as_ptr(),
            lines_len: self.lines.len(),
            drop_keys: self.drop_keys.as_ptr(),
            drop_keys_len: self.drop_keys.len(),
        }
    }
}

impl Repository {
    /// Apply all edits to this reftable repository: one table for each store, so that no other program sees half of it.
    /// Every expectation is compared while the stores are locked. After an error nothing has changed.
    pub fn reftable_apply(
        &self,
        edits: &[RefEdit],
        options: &ReftableOptions,
    ) -> Result<ReftableApplied, ReftableRefused> {
        let owned = edits.iter().map(Owned::new).collect::<Result<Vec<_>, _>>()?;
        let raw_edits: Vec<_> = owned.iter().zip(edits).map(|(owned, edit)| owned.raw(edit)).collect();
        let raw_options = raw::git_reftable_options {
            lock_timeout_ms: options.lock_timeout_ms.min(i32::MAX as u32) as libc::c_long,
            permissions: options.permissions,
            block_size: options.block_size,
            restart_interval: options.restart_interval,
            compaction_factor: options.compaction_factor,
            skip_index_objects: u8::from(options.skip_index_objects),
        };
        let mut failed = usize::MAX;
        // SAFETY: `self` keeps the repository open. `raw_edits` points only into `owned`, which is not changed after the
        // pointers were taken and lives past the call; the strings end with NUL, and every length is that of its array.
        // libgit2 only reads them, keeps none of them, and calls nothing of ours.
        let result = unsafe {
            raw::git_reftable_apply(&mut failed, Binding::raw(self), raw_edits.as_ptr(), raw_edits.len(), &raw_options)
        };
        match crate::call::c_try(result) {
            Ok(0) => Ok(ReftableApplied::Done),
            Ok(_) => Ok(ReftableApplied::WorktreeStoreNotWritten),
            Err(error) => Err(ReftableRefused { edit: (failed < edits.len()).then_some(failed), error }),
        }
    }
}

/// Read one reference from the store in the Git folder `folder`: a repository's, a submodule's or, for HEAD and the like, a
/// linked worktree's own. `None` if there is no such reference; a store that cannot be read is an error.
pub fn reftable_read(folder: &Path, format: ObjectFormat, name: &[u8]) -> Result<Option<RefValue>, Error> {
    crate::init();
    let folder = folder.into_c_string()?;
    let name = CString::new(name)?;
    let mut id = crate::util::zeroed_raw_oid();
    let target = Buf::new();
    // SAFETY: both strings end with NUL and outlive the call, `id` is ours to write, and `target` is an empty buffer that
    // libgit2 fills and that is freed when it is dropped.
    let result =
        unsafe { raw::git_reftable_read(&mut id, target.raw(), folder.as_ptr(), format.raw(), name.as_ptr()) };
    if result == raw::GIT_ENOTFOUND {
        return Ok(None);
    }
    crate::call::c_try(result)?;
    if !target.is_empty() {
        return Ok(Some(RefValue::Symbolic(target.to_vec())));
    }
    // SAFETY: `id` is a whole `git_oid`, written by libgit2 after it checked the format; `from_raw` copies it.
    Ok(Some(RefValue::Id(unsafe { Binding::from_raw(&id as *const _) })))
}

/// Read a reference's log, the newest line first; see [`reftable_read`]. Empty if there is none.
pub fn reftable_read_log(folder: &Path, format: ObjectFormat, name: &[u8]) -> Result<Vec<ReftableLogLine>, Error> {
    crate::init();
    let folder = folder.into_c_string()?;
    let name = CString::new(name)?;
    let mut lines: Vec<ReftableLogLine> = Vec::new();
    // SAFETY: both strings end with NUL and outlive the call. `payload` is the vector that `add_line` expects; nothing else
    // uses it until the call, which runs `add_line` on this thread only, has returned.
    let result = unsafe {
        raw::git_reftable_read_log(
            folder.as_ptr(),
            format.raw(),
            name.as_ptr(),
            Some(add_line),
            &mut lines as *mut Vec<ReftableLogLine> as *mut c_void,
        )
    };
    // a panic in `add_line` goes on here, not through C
    crate::panic::check();
    crate::call::c_try(result)?;
    Ok(lines)
}

extern "C" fn add_line(line: *const raw::git_reftable_log_line, payload: *mut c_void) -> c_int {
    let added = crate::panic::wrap(|| {
        // SAFETY: libgit2 calls this with a line that is valid until it returns, and with the payload of
        // `reftable_read_log`, whose vector nobody else touches meanwhile.
        let (line, lines) = unsafe { (&*line, &mut *(payload as *mut Vec<ReftableLogLine>)) };
        // SAFETY: a text is null or a string that ends with NUL and is valid as long as the line.
        let text = |text: *const c_char| match text.is_null() {
            true => Vec::new(),
            false => unsafe { CStr::from_ptr(text) }.to_bytes().to_vec(),
        };
        lines.push(ReftableLogLine {
            key: NonZeroU64::new(line.key),
            // SAFETY: both point at whole ids inside the line; `from_raw` copies them.
            old: unsafe { Binding::from_raw(&line.old_id as *const _) },
            new: unsafe { Binding::from_raw(&line.new_id as *const _) },
            name: text(line.name),
            email: text(line.email),
            message: text(line.message),
            time: line.time,
            offset: line.offset,
        });
    });
    match added {
        Some(()) => 0,
        None => -1,
    }
}
