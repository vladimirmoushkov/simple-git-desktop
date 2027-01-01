//! Before a move changes any file of the working folder: a proof, for every path it will write or remove, that nothing
//! can be lost. What cannot be proven is refused, by name, and nothing has been changed then.
//!
//! [`prove_move`] is the one way in. It runs every check (unmerged and staged entries, the files that name a filter,
//! submodules, conversion rules, capitals, the disk itself, files that cannot be replaced) and returns a
//! [`Token`](super::worktree_writer::Token); the writer takes only that token. It reads only; the index is the caller's
//! (locked) copy. Discard, restore, merge, cherry-pick and fast-forward use it the same way: describe the paths as
//! [`Change`]s, say which operation it is, and call [`prove_move`].
//!
//! The rules, for each [`Change`] (a path the move writes or removes):
//!
//! 1. **Look at the disk itself**, whatever `core.ignorecase` says. Every part of the path must exist with exactly the
//!    spelling a directory listing gives, or not exist at all. Another spelling (`docs` for `Docs`, `c.txt` for `C.TXT`,
//!    a composed `é` for a decomposed one) is refused. The one exception is a name that differs only in capitals from
//!    a tracked, unchanged file (or a folder of such files) that the same move removes: with `core.ignorecase` the old
//!    name goes first and the new one is written after it. And a folder that the index has in two spellings (`D/y` and
//!    `d/X`) is one folder where the disk ignores capitals, listed under one of them: that is a path's folder too
//!    ([`Spellings`]). (On macOS a listing gives a decomposed name as a composed one
//!    when `core.precomposeunicode` is on, as Git reads it.)
//! 2. A path that is **removed or replaced** must hold, on the disk, nothing, or a file of the same kind whose content
//!    is the index's: the stat the index has (not racy), else the content through Git's conversion.
//! 3. A path that is **added** must have nothing on the disk, or be one the index already has with the target's entry
//!    (Git then leaves the working file alone: those paths are not written). Anything else, an untracked file with the
//!    target's own content included, is refused as Git does; an *ignored* file is refused by name (Git would
//!    overwrite it). An earlier attempt's files are accepted when their content is the target's (see the record).
//! 4. A **folder that becomes a file**, a link or a submodule: everything below it must be a file the move removes
//!    (rule 2). Anything else in it, ignored files and embedded repositories included, is refused and listed.
//! 5. A parent that is a **link or a junction** is refused: nothing is written or deleted
//!    through it.
//! 6. Paths stay **bytes**: a path that is not UTF-8, or that Windows cannot hold (reserved names, a trailing dot or
//!    space, `:` and the like), and a `.git` component, are refused, never skipped. A folder that cannot be read is
//!    refused, never taken for an empty one.
//! 7. Every file that will be replaced or removed **can be** (on Windows: no other program holds it open), and every
//!    blob to write is in the repository.
//! 8. **Git LFS** (`worktree_lfs`): the content of every file to write is in the local store, whole, and the content of
//!    every file that goes is there too, or is put there now. This is the one thing the proof writes, and it does so last.
//!
//! A folder that only goes away (its tracked files are removed and nothing takes its place) may keep untracked or
//! ignored content: the writer removes tracked files and empty folders only, and Git leaves the folder as well.

use super::checkout_guards::{self, Change};
use super::guards::{self, FilterCheck, IndexView};
use super::index_txn::{PushedOut, Settings};
use super::path_rules::{self, System};
use super::sparse_move::Border;
use super::takeover::Taken;
use super::worktree_lfs;
use super::worktree_writer::{
    self as writer, GITLINK, Job, Kind, Looked, Prepared, Replace, SYMLINK, Seen, Token, can_replace, look_once,
    parallel, parallel_with, print_of, see,
};
use crate::Git;
use crate::errors::{Decline, git_error, unsupported_error};
use crate::lfs::leaving::State;
pub use crate::lfs::store::Reading;
use crate::links::is_link;
use crate::model::RepositoryLocation;
use crate::native_ignore::{IgnoreAnswer, IgnoreSetup};
use crate::native_patch::attributes::{IndexBlob, IndexBlobs, ReadOrder};
use crate::native_patch::convert::{Converter, Plan};
use crate::object_id::Format;
use anyhow::Result;
use git2::{Index, IndexEntry, Oid, Repository};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

const SPELLING: &str = "a name on the disk is spelled differently from the name in the repository";
pub(crate) const RENAME_IT: &str = "Rename it on the disk to the repository's name and try again";
const CASE_RENAME: &str = "the branch renames a file in capitals only, and the disk already has it spelled the new way, which this engine does not do yet (Git does)";
const LINKED: &str = "a folder in the path is a link or a junction";
const BYTES: &str = "a path that this system cannot hold exactly or that is not text";
const IGNORED: &str = "an ignored file would be overwritten (Git overwrites it, this engine does not yet)";
const SWAP: &str = "the move turns a folder into a file (or the reverse) at a name that an ignore rule matches, and this engine and Git may decide differently there";
const GONE_SWAP: &str = "a tracked file that is missing from the disk is replaced by a folder or by another kind of file, which this engine does not do";
const STAGED_SWAP: &str = "a staged change lies where a folder becomes a file (or a file a folder), which this engine does not handle like Git";
const IN_SUBMODULE: &str = "a folder becomes a submodule and holds files that are not tracked, which would stay in the submodule's folder, where no status shows them";
const SHAPE: &str = "what is on the disk is not the kind of thing the repository has at that path";
const UNREADABLE: &str = "a folder or file could not be read, so what it holds is unknown";
const UNREAD: &str =
    "a file that will be replaced or removed cannot be read, so it is not known whether it was changed";
const HELD: &str = "a file that will be replaced or removed is held open by another program";
const UNDECIDED: &str = "it cannot be told whether an ignore rule matches these, and this engine does not guess";
const BLOCKED: &str = "a file that will be replaced or removed cannot be replaced by this engine";
const TOO_LONG: &str = "Filename too long: a path is longer than Windows allows (core.longpaths is not on)";
/// One thread looks at so many objects before it asks whether others should help.
const OBJECTS_AT_ONCE: usize = 256;
/// So long a block of them takes when each is a file (about 3 ms); from a pack it takes 0.2 ms.
const SLOW_OBJECTS: std::time::Duration = std::time::Duration::from_millis(1);

/// The size of an object. Ok(None): it is not in the repository.
type Header = std::result::Result<Option<u64>, NotLooked>;

/// It is not known whether the object is there.
struct NotLooked;

/// Why an object that the move needs was not found, as far as its own file tells, or the pack that has it. (Whether it is found
/// is not decided here: a folder of the object store that cannot be entered holds nothing, for Git too.)
fn not_found(repo: &Repository, object: Oid) -> String {
    let id = object.to_string();
    let (folder, file) = id.split_at(2);
    let path = repo.commondir().join("objects").join(folder).join(file);
    match std::fs::File::open(&path) {
        Ok(_) => format!("the file of an object the move needs is damaged (objects/{folder}/{file})"),
        Err(e) if e.kind() != std::io::ErrorKind::PermissionDenied => {
            match repo.odb().and_then(|odb| odb.read_header(object)) {
                Err(error) if error.code() != git2::ErrorCode::NotFound => {
                    format!("the content of an object the move needs cannot be read ({})", error.message())
                }
                _ => crate::partial_clone::NOT_HERE.to_string(),
            }
        }
        Err(_) if path.symlink_metadata().is_ok() => {
            format!(
                "the file of an object the move needs cannot be opened (objects/{folder}/{file}: permission denied)"
            )
        }
        Err(_) => {
            format!(
                "an object the move needs was not found, and the folder objects/{folder} cannot be opened (permission denied)"
            )
        }
    }
}

/// Why the first of them was not found, and the paths of all.
fn why_absent(repo: &Repository, absent: Vec<(String, Oid)>) -> Option<(String, String)> {
    let why = not_found(repo, absent.first()?.1);
    let paths: Vec<String> = absent.into_iter().map(|(path, _)| path).collect();
    Some((why, shown(&paths)))
}

/// The words of Git's refusals, which differ by operation.
#[derive(Debug, Clone, Copy)]
pub struct Wording {
    /// "checkout": `... would be overwritten by <verb>:`.
    pub verb: &'static str,
    /// The last line after local changes.
    pub keep_advice: &'static str,
    /// The last line after untracked files in the way.
    pub move_advice: &'static str,
    /// The way out where the disk spells a name differently from the repository, without the period at its end.
    pub spelling_advice: &'static str,
    /// What was going on, for the notice about a file that changed under the writer: "<file> changed while <this> and
    /// was left as it is" ("the branch was being switched").
    pub during: &'static str,
    /// Why a submodule's folder is going: "the folder of the submodule X <this>, and it holds files" ("is not part of
    /// the branch you are switching to").
    pub submodule_gone: Option<&'static str>,
    /// A refusal for local changes or untracked files is one sentence that names the working folder
    /// (`fatal: '<folder>' contains modified or untracked files, use --force to delete it`), as `git worktree remove`
    /// says it, not Git's lists of files.
    pub whole_folder: bool,
    /// Which copy of `.gitattributes` decides how a file is written. `false`, a branch switch: the index's (the one the
    /// move builds) before the working file's, so an unstaged rule does not decide (test
    /// `a_switch_writes_files_by_the_line_ending_rules_of_the_target_as_git_does`). `true`, taking a side of a
    /// conflict: the working file's first, as `git add` reads it (test
    /// `a_gitattributes_file_that_differs_between_the_worktree_and_the_index_is_read_as_git_reads_it`). There a
    /// `.gitattributes` that is itself being written does not count its own working copy, and the index decides for it
    /// (test `a_conflicted_gitattributes_is_written_by_the_index_copy_of_itself`); see `prove_move_with`.
    pub working_file_attributes_first: bool,
}

impl Wording {
    /// The way back from a switch that stopped halfway.
    pub const WAY_BACK: Wording = Wording {
        verb: "the way back",
        keep_advice: "Please move them out of the repository's folder before you go back.",
        move_advice: "Please move or remove them before you go back.",
        spelling_advice: RENAME_IT,
        during: "the switch was being taken back",
        submodule_gone: None,
        whole_folder: false,
        working_file_attributes_first: false,
    };

    pub const SWITCH: Wording = Wording {
        verb: "checkout",
        keep_advice: "Please commit your changes or stash them before you switch branches.",
        move_advice: "Please move or remove them before you switch branches.",
        spelling_advice: RENAME_IT,
        during: "the branch was being switched",
        submodule_gone: None,
        whole_folder: false,
        working_file_attributes_first: false,
    };

    /// Removing a worktree (`git worktree remove`): Git does not list files, it says the folder "contains modified or
    /// untracked files, use --force to delete it" (`whole_folder`; the other texts are never shown).
    pub const REMOVE_WORKTREE: Wording = Wording {
        verb: "removal",
        keep_advice: "Please commit your changes or stash them before you remove the worktree.",
        move_advice: "Please move or remove them before you remove the worktree.",
        spelling_advice: RENAME_IT,
        during: "the worktree was being removed",
        submodule_gone: Some("belongs to the worktree you are removing"),
        whole_folder: true,
        working_file_attributes_first: false,
    };
}

/// What a move is, for [`prove_move`].
pub struct MoveRequest<'a> {
    pub git: &'a Git,
    pub location: &'a RepositoryLocation,
    /// The operation's name in refusals ("switch branches").
    pub operation: &'a str,
    pub wording: Wording,
    pub changes: &'a [Change],
    /// Cancel for the reading of large files, and what a second proof with this request need not read again.
    pub reading: Reading,
}

#[derive(Default)]
struct Found {
    spelling: Vec<String>,
    case_rename: Vec<String>,
    linked: Vec<String>,
    bytes: Vec<String>,
    ignored: Vec<String>,
    /// Untracked or ignored: told apart at the end, by the ignore reader, for the wording only (both refuse).
    unknown: Vec<String>,
    /// A folder on the disk where the branch brings a file, with what it holds that is not tracked: untracked or ignored
    /// is told apart at the end, and untracked files make Git name the folder ("directories would lose untracked
    /// files in them"), not the files.
    folders_unknown: Vec<(String, Vec<String>)>,
    shape: Vec<String>,
    /// What a folder holds that is not tracked, where the move brings a submodule.
    in_submodule: Vec<String>,
    swap: Vec<String>,
    gone_swap: Vec<String>,
    staged_swap: Vec<String>,
    unreadable: Vec<String>,
    undecided: Vec<String>,
    /// Staged changes the move would overwrite (Git lists them apart from `modified`).
    staged: Vec<String>,
    /// Untracked folders (embedded repositories) the move would replace by a file: Git's "directories would lose
    /// untracked files in them".
    untracked_dirs: Vec<String>,
    /// Tracked, changed on the disk: Git's "local changes ... would be overwritten".
    modified: Vec<String>,
    /// Tracked, and its reading is denied: whether it was changed is not known.
    unread: Vec<String>,
    /// Untracked, in the way: Git's "untracked working tree files would be overwritten".
    untracked: Vec<String>,
}

impl Found {
    fn is_empty(&self) -> bool {
        self.spelling.is_empty()
            && self.case_rename.is_empty()
            && self.linked.is_empty()
            && self.bytes.is_empty()
            && self.ignored.is_empty()
            && self.unknown.is_empty()
            && self.folders_unknown.is_empty()
            && self.shape.is_empty()
            && self.in_submodule.is_empty()
            && self.swap.is_empty()
            && self.gone_swap.is_empty()
            && self.staged_swap.is_empty()
            && self.unreadable.is_empty()
            && self.undecided.is_empty()
            && self.untracked_dirs.is_empty()
            && self.modified.is_empty()
            && self.unread.is_empty()
            && self.staged.is_empty()
            && self.untracked.is_empty()
    }

    /// Reasons that name a limit of this engine (checked before the disk is compared).
    fn has_limits(&self) -> bool {
        !(self.spelling.is_empty()
            && self.case_rename.is_empty()
            && self.linked.is_empty()
            && self.bytes.is_empty()
            && self.ignored.is_empty()
            && self.shape.is_empty()
            && self.in_submodule.is_empty()
            && self.swap.is_empty()
            && self.gone_swap.is_empty()
            && self.staged_swap.is_empty()
            && self.unreadable.is_empty()
            && self.undecided.is_empty())
    }
}

/// Git's wording for untracked files in the way (exit 1).
pub fn untracked_overwritten(paths: &[String], wording: &Wording) -> anyhow::Error {
    let mut list = String::new();
    for path in paths {
        list.push_str(&format!("\t{path}\n"));
    }
    git_error(
        format!(
            "error: The following untracked working tree files would be overwritten by {}:\n{list}{}\nAborting",
            wording.verb, wording.move_advice
        ),
        1,
    )
}

struct Listing {
    /// Those that [`Asked`] has, when there are many.
    names: HashSet<OsString>,
    /// It was not read to its end, because a look at a name itself has the same answer here (see [`Disk::list`]).
    tells_apart: bool,
    folded: OnceLock<HashMap<String, String>>,
}

impl Listing {
    /// The names by their small letters (ASCII). Of those that differ in nothing else the first in their order counts,
    /// whichever thread asks.
    fn folded(&self) -> &HashMap<String, String> {
        self.folded.get_or_init(|| {
            let mut folded: HashMap<String, String> = HashMap::with_capacity(self.names.len());
            for name in self.names.iter().filter_map(|name| name.to_str()) {
                let known = folded.entry(name.to_ascii_lowercase()).or_insert_with(|| name.to_string());
                if name < known.as_str() {
                    *known = name.to_string();
                }
            }
            folded
        })
    }
}

/// The names that the paths of a move have in them. A folder can have very many others, which are not kept: nobody asks for
/// them.
struct Asked<'a> {
    changes: &'a [Change],
    /// In small letters (ASCII). Made when a folder with many names comes.
    names: OnceLock<HashSet<Vec<u8>>>,
    /// So many names are kept without a question.
    few: usize,
    /// So many names are read in the time that Windows takes to answer for one (see [`Disk::by_name`]).
    price: usize,
    /// Whether a folder says that capitals don't count in it (the same).
    ignores_capitals: fn(&Path) -> bool,
    /// The folders in which the index has very many files ([`crowded`]).
    crowded: HashMap<String, usize>,
}

impl<'a> Asked<'a> {
    fn of(changes: &'a [Change]) -> Asked<'a> {
        let few = 4 * changes.len() + 1000;
        Asked { changes, names: OnceLock::new(), few, price: 40, ignores_capitals, crowded: HashMap::new() }
    }

    /// The same, for the working folder of `index`.
    fn of_index(changes: &'a [Change], index: &Index) -> Asked<'a> {
        let asked = Asked::of(changes);
        let crowded = if cfg!(windows) { crowded(index, asked.few) } else { HashMap::new() };
        Asked { crowded, ..asked }
    }

    /// Whether a look can ask for `name`, or for one that differs from it only in capitals. `small` is room to work in.
    fn has(&self, name: &OsStr, small: &mut Vec<u8>) -> bool {
        let names = self.names.get_or_init(|| {
            let parts = self.changes.iter().flat_map(|change| change.path.split('/'));
            parts.map(|part| part.to_ascii_lowercase().into_bytes()).collect()
        });
        // (one that is not text is no part of a path here)
        let Some(name) = name.to_str() else { return false };
        small.clear();
        small.extend(name.bytes().map(|byte| byte.to_ascii_lowercase()));
        names.contains(small.as_slice())
    }

    /// Whether none of the names can open a file that is listed under another one, but for capitals: accents have several
    /// spellings, and `LONGNA~1` can be the short name of a longer one.
    fn are_plain(&self) -> bool {
        self.changes.iter().all(|change| change.path.bytes().all(|byte| byte.is_ascii() && byte != b'~'))
    }
}

/// The folders in which the index has more than `many` files, by their paths in small letters (`.` is the working folder), each
/// with about how many at least. Only every `many`-th entry is looked at: the files of a folder stand together, so that one with
/// so many has at least one of these. What lies in its own folders can stand between them, and isn't counted.
fn crowded(index: &Index, many: usize) -> HashMap<String, usize> {
    let mut found: HashMap<String, usize> = HashMap::new();
    for entry in (0..index.len()).step_by(many.max(1)).filter_map(|at| index.get(at)) {
        let Ok(path) = std::str::from_utf8(&entry.path) else { continue };
        let folder = path.rsplit_once('/').map_or(".", |(folder, _)| folder);
        *found.entry(folder.to_ascii_lowercase()).or_default() += 1;
    }
    found.into_iter().filter(|(_, seen)| *seen > 1).map(|(folder, seen)| (folder, (seen - 1) * many)).collect()
}

/// Whether `folder` holds `name` and does not find it in other capitals. (Asked of the folder itself: on Linux it can be the
/// setting of one folder.)
fn tells_capitals_apart(folder: &Path, name: &str) -> bool {
    let swap =
        |byte: char| if byte.is_ascii_lowercase() { byte.to_ascii_uppercase() } else { byte.to_ascii_lowercase() };
    let other: String = name.chars().map(swap).collect();
    // (the name itself last: a file that went meanwhile says nothing)
    name != other
        && std::fs::symlink_metadata(folder.join(other)).is_err_and(|error| crate::not_there::is_absent(&error))
        && std::fs::symlink_metadata(folder.join(name)).is_ok()
}

/// The last name of `path` as the disk spells it, without opening the file, or the number of the system's error.
#[cfg(windows)]
fn name_on_disk(path: &Path) -> Result<OsString, i32> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW, WIN32_FIND_DATAW,
    };
    let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: a structure of plain numbers, for which zero is a value.
    let mut found: WIN32_FIND_DATAW = unsafe { std::mem::zeroed() };
    let to = std::ptr::from_mut(&mut found).cast();
    // SAFETY: the path ends with a zero, and `to` is the structure that is filled at this level.
    let handle =
        unsafe { FindFirstFileExW(path.as_ptr(), FindExInfoBasic, to, FindExSearchNameMatch, std::ptr::null(), 0) };
    if handle == INVALID_HANDLE_VALUE {
        return Err(std::io::Error::last_os_error().raw_os_error().unwrap_or(-1));
    }
    // SAFETY: the handle was opened just now.
    unsafe { FindClose(handle) };
    let end = found.cFileName.iter().position(|unit| *unit == 0).unwrap_or(found.cFileName.len());
    Ok(OsString::from_wide(&found.cFileName[..end]))
}

/// Whether `folder`, the path by which it was listed, says of itself that capitals don't count in it. An older Windows and
/// some file systems don't say it. (Nobody is kept from the folder meanwhile: the open shares everything.)
#[cfg(windows)]
fn ignores_capitals(folder: &Path) -> bool {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{FileCaseSensitiveInfo, GetFileInformationByHandleEx};
    // (for its attributes only, FILE_READ_ATTRIBUTES; it is a folder, FILE_FLAG_BACKUP_SEMANTICS)
    let open = std::fs::File::options().access_mode(0x80).custom_flags(0x0200_0000).open(folder);
    let Ok(open) = open else { return false };
    let mut flags = u32::MAX;
    let to = std::ptr::from_mut(&mut flags).cast();
    // SAFETY: the handle is open for the length of the call, and the answer is one number of four bytes.
    let said = unsafe { GetFileInformationByHandleEx(open.as_raw_handle(), FileCaseSensitiveInfo, to, 4) };
    said != 0 && flags & 1 == 0
}

#[cfg(not(windows))]
fn name_on_disk(_: &Path) -> Result<OsString, i32> {
    Err(-1)
}

#[cfg(not(windows))]
fn ignores_capitals(_: &Path) -> bool {
    false
}

enum Listed {
    Missing,
    Unreadable,
    Folder(Listing),
    /// What the disk said of each name that it was asked for ([`Disk::by_name`]): whether it is there. Nothing is known
    /// of another.
    Asked(HashMap<String, bool>),
}

/// What [`Disk::listing`] has for a name: the list, or whether it is there, as the disk said.
enum Known<'a> {
    Listing(&'a Listing),
    Asked(bool),
}

/// The folders that the threads of one look ahead have listed. Who needs a folder first lists it for all; the others wait
/// for that folder, and only those that need it.
///
/// Nobody waits for ever: a thread that panics while it lists leaves the place empty (`OnceLock`), and one that waited
/// lists the folder itself. The panic goes on in the calling thread when all are done. (A folder that is missing or cannot
/// be read is an answer like any other.)
#[derive(Default)]
struct SharedListings(Mutex<HashMap<Wanted, Arc<OnceLock<Arc<Listed>>>>>);

/// A folder, and whether all of its names are wanted ([`Disk::list`]).
type Wanted = (PathBuf, bool);

impl SharedListings {
    /// `whole`: see [`Disk::list`].
    fn get(&self, folder: &Path, whole: bool, list: impl FnOnce() -> Listed) -> Arc<Listed> {
        // (the other folders are free while this one is read)
        let place = {
            let mut folders = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            Arc::clone(folders.entry((folder.to_path_buf(), whole)).or_default())
        };
        Arc::clone(place.get_or_init(|| Arc::new(list())))
    }
}

struct Disk<'a> {
    workdir: &'a Path,
    ignorecase: bool,
    /// The names of a folder count with every accent in one piece (`same_names::listed`).
    composes: bool,
    listings: HashMap<PathBuf, Arc<Listed>>,
    /// Of a look ahead: the listings that its threads share.
    shared: Option<&'a SharedListings>,
    /// Parts of paths already judged: a folder (true) or something else.
    parts: HashMap<PathBuf, Part>,
    unreadable: Vec<String>,
    /// The folder name that the last `listing` call put (or would have put) on `unreadable`: a look made on another
    /// thread reports it, and the serial loop records it in its own order (see `prelook`).
    recorded: Option<String>,
    /// Exact paths of temporary files of an earlier stopped move (hidden from the comparison).
    stale: &'a HashSet<String>,
    asked: &'a Asked<'a>,
}

#[derive(Clone, Copy)]
enum Part {
    Dir,
    Linked,
    File,
}

// One value at a time, taken apart at once: a box would only add an allocation for each file.
#[allow(clippy::large_enum_variant)]
enum Look {
    /// Nothing there (or nothing below a part that is missing).
    Missing,
    /// There, with exactly this spelling: what one open found (the stat check and the replace check use it too).
    Exact(Looked),
    /// Something answers to the name, but no entry of the listing has this spelling.
    OtherSpelling,
    /// The same, and the entry differs only in ASCII capitals: this is the name the disk has (relative path).
    CaseOnly(String),
    /// A part above is a link or a junction; its path.
    Linked(String),
    /// A part above is a file where a folder would be needed; its path.
    FileAbove(String),
    /// A folder could not be read.
    Unreadable(String),
}

impl<'a> Disk<'a> {
    /// The names in `folder`, as the disk has them now.
    ///
    /// They are read to find a file that has the name in another spelling. A folder with very many is left after the first on
    /// Linux, where it tells the spellings apart and nobody asks for other capitals: each name is looked at anyway. (To
    /// read 100,000 names took 60 ms of a switch that changes 1,000 of them.)
    ///
    /// `whole`: every name is read and kept, however many there are.
    fn list(&self, folder: &Path, whole: bool) -> Listed {
        #[cfg(test)]
        LISTED.lock().unwrap().push(folder.to_path_buf());
        match std::fs::read_dir(folder) {
            Ok(entries) => {
                let mut names = HashSet::new();
                let here = self.relative(folder);
                let (mut failed, mut tells_apart) = (false, false);
                let (mut are_many, mut small) = (false, Vec::new());
                let crowd = self.asked.crowded.get(&here.to_ascii_lowercase()).filter(|_| !whole).copied();
                let mut ask_at = None;
                for (read, entry) in entries.enumerate() {
                    if (are_many || (read == 1 && crowd.is_some()))
                        && let Some(asked) = self.by_name(folder, &here, read, (are_many, crowd), &mut ask_at)
                    {
                        return Listed::Asked(asked);
                    }
                    match entry {
                        Ok(entry) => {
                            let name = entry.file_name();
                            // a temporary file of an earlier stopped move of ours, by its exact name (the record
                            // lists it), is not somebody's file
                            let hidden = !self.stale.is_empty()
                                && name.to_str().is_some_and(|n| {
                                    if here == "." {
                                        self.stale.contains(n)
                                    } else {
                                        self.stale.contains(&format!("{here}/{n}"))
                                    }
                                });
                            if !hidden {
                                let counts = name
                                    .to_str()
                                    .filter(|name| !name.is_ascii())
                                    .map(|name| crate::same_names::listed(folder, name, self.composes).into_owned());
                                let name = counts.map_or(name, OsString::from);
                                if !are_many || self.asked.has(&name, &mut small) {
                                    names.insert(name);
                                }
                                if !whole && !are_many && names.len() > self.asked.few {
                                    are_many = true;
                                    tells_apart = cfg!(target_os = "linux")
                                        && !self.ignorecase
                                        && self.stale.is_empty()
                                        && self.asked.are_plain()
                                        && names
                                            .iter()
                                            .filter_map(|name| name.to_str())
                                            .filter(|name| name.bytes().any(|byte| byte.is_ascii_alphabetic()))
                                            .take(3)
                                            .any(|name| tells_capitals_apart(folder, name));
                                    if tells_apart {
                                        break;
                                    }
                                    names.retain(|name| self.asked.has(name, &mut small));
                                }
                            }
                        }
                        Err(_) => failed = true,
                    }
                }
                match failed {
                    true => Listed::Unreadable,
                    false => Listed::Folder(Listing { names, tells_apart, folded: OnceLock::new() }),
                }
            }
            Err(error) if crate::not_there::is_absent(&error) => Listed::Missing,
            Err(_) => Listed::Unreadable,
        }
    }

    /// Of a folder with very many names, `read` of which are read, those that a look can ask for, each asked of the
    /// disk by itself, and whether it is there. For Windows, where capitals don't count, so that the look at a name
    /// doesn't tell how the disk spells it. It begins when as many names are read as the questions cost (`ask_at`): it
    /// never takes more than twice as long as the list.
    ///
    /// Where the index has more files in the folder than that (`crowd`), it begins after the first name. If the disk has few of
    /// them (a sparse checkout, files that were deleted), a short list would have done and the questions are asked for nothing:
    /// that costs their own time, and no more.
    ///
    /// The disk answers with the name as it spells it. Only that very name counts, and the answer that there is no such
    /// file, where the folder says that capitals don't count in it: in one where they do, the disk doesn't tell of a file
    /// whose name differs only in them. Whatever else it says, None: the list is read to its end. So it is with a name
    /// that Windows takes for a pattern or a device, or that can open a file with another one ([`Asked::are_plain`]), and
    /// with files of a stopped move, which the list hides.
    ///
    /// - A folder that may not be listed is refused as ever: the list is begun in every case, and has given its first
    ///   names here. An error further on in it is not met: of each name that is needed the system has said whether it
    ///   is there.
    /// - The names are those of the whole move, since the threads of a look ahead share what the first of them has
    ///   listed.
    /// - They are found by the folder's name whatever its capitals are: it can be listed in others than the paths have.
    fn by_name(
        &self,
        folder: &Path,
        here: &str,
        read: usize,
        (are_many, crowd): (bool, Option<usize>),
        ask_at: &mut Option<usize>,
    ) -> Option<HashMap<String, bool>> {
        if cfg!(not(windows)) || ask_at.is_some_and(|at| at != read) {
            return None;
        }
        let names = self.asked.changes.iter().filter_map(|change| {
            let below = match here {
                "." => Some(change.path.as_str()),
                _ => change.path.split_at_checked(here.len()).and_then(|(above, below)| {
                    above.eq_ignore_ascii_case(here).then(|| below.strip_prefix('/')).flatten()
                }),
            };
            below?.split('/').next()
        });
        let names: HashSet<&str> = names.collect();
        let price = names.len().saturating_mul(self.asked.price);
        let is_crowded = crowd.is_some_and(|files| files > price);
        if !are_many && !is_crowded {
            return None;
        }
        if ask_at.is_none() {
            let is_clear = |name: &&str| !path_rules::cannot_be_held(name, System::Windows);
            let can_ask = self.stale.is_empty() && self.asked.are_plain() && names.iter().all(is_clear);
            *ask_at = Some(match can_ask {
                true if is_crowded => read,
                true => read.max(price),
                false => usize::MAX,
            });
        }
        if *ask_at != Some(read) {
            return None;
        }
        let answer = |name: &str| match name_on_disk(&folder.join(name)) {
            Ok(there) if there == *name => Some((name.to_string(), true)),
            // (ERROR_FILE_NOT_FOUND)
            Err(2) => Some((name.to_string(), false)),
            _ => None,
        };
        let answers = names.into_iter().map(answer).collect::<Option<HashMap<_, _>>>()?;
        if answers.values().any(|is_there| !is_there) && !(self.asked.ignores_capitals)(folder) {
            return None;
        }
        #[cfg(test)]
        BY_NAME.lock().unwrap().push(folder.to_path_buf());
        Some(answers)
    }

    /// [`Disk::list`], once for all threads of a look ahead.
    fn list_for_all(&self, folder: &Path, whole: bool) -> Arc<Listed> {
        match self.shared {
            Some(shared) => shared.get(folder, whole, || self.list(folder, whole)),
            None => Arc::new(self.list(folder, whole)),
        }
    }

    /// What the folder's list knows of `part`, one of the names in it.
    fn listing(&mut self, folder: &Path, part: &str) -> Result<Option<Known<'_>>, String> {
        if !self.listings.contains_key(folder) {
            let listed = self.list_for_all(folder, false);
            self.listings.insert(folder.to_path_buf(), listed);
        }
        // (the disk wasn't asked for this name, whoever wants it: the folder is read after all)
        let is_known = |listed: &Listed| !matches!(listed, Listed::Asked(names) if !names.contains_key(part));
        if !self.listings.get(folder).is_some_and(|listed| is_known(listed)) {
            let listed = self.list_for_all(folder, true);
            self.listings.insert(folder.to_path_buf(), listed);
        }
        // (its name in words only for a refusal: this is asked for every part of every path)
        let name = match self.listings.get(folder).map(Arc::as_ref) {
            Some(Listed::Unreadable) => self.relative(folder),
            _ => String::new(),
        };
        match self.listings.get(folder).expect("just made").as_ref() {
            Listed::Missing => Ok(None),
            Listed::Unreadable => {
                if !self.unreadable.contains(&name) {
                    self.unreadable.push(name.clone());
                }
                self.recorded = Some(name.clone());
                Err(name)
            }
            Listed::Folder(listing) => Ok(Some(Known::Listing(listing))),
            Listed::Asked(names) => Ok(Some(Known::Asked(names[part]))),
        }
    }

    fn relative(&self, path: &Path) -> String {
        let text = path.strip_prefix(self.workdir).unwrap_or(path).to_string_lossy().replace('\\', "/");
        if text.is_empty() { ".".to_string() } else { text }
    }

    /// `replacing`: the change removes or replaces a file there, so the look's open also asks whether it can be deleted.
    fn look(&mut self, relative: &str, replacing: bool) -> Look {
        self.look_through(relative, replacing, None)
    }

    /// `spellings`: a folder may be listed under another spelling that the index has for it.
    fn look_through(&mut self, relative: &str, replacing: bool, spellings: Option<&Spellings>) -> Look {
        let parts: Vec<&str> = relative.split('/').collect();
        let mut current = self.workdir.to_path_buf();
        for (at, part) in parts.iter().enumerate() {
            let last = at + 1 == parts.len();
            let ignorecase = self.ignorecase;
            let mut listed_as = None;
            let exact = match self.listing(&current, part) {
                Err(name) => return Look::Unreadable(name),
                Ok(None) => return Look::Missing,
                Ok(Some(Known::Asked(is_there))) => is_there,
                Ok(Some(Known::Listing(listing))) => {
                    if listing.tells_apart || listing.names.contains(OsStr::new(part)) {
                        true
                    } else {
                        if ignorecase && let Some(actual) = listing.folded().get(&part.to_ascii_lowercase()) {
                            if !last
                                && spellings.is_some_and(|known| known.has(&parts[..at], actual))
                                && is_one_folder(&current, part, actual)
                            {
                                listed_as = Some(actual.clone());
                            }
                            let mut spelled: Vec<&str> = parts[..at].to_vec();
                            spelled.push(actual);
                            if listed_as.is_none() {
                                return Look::CaseOnly(spelled.join("/"));
                            }
                        }
                        listed_as.is_some()
                    }
                }
            };
            let next = current.join(listed_as.as_deref().unwrap_or(part));
            if !exact {
                return match std::fs::symlink_metadata(&next) {
                    Ok(_) => Look::OtherSpelling,
                    Err(error) if crate::not_there::is_absent(&error) => Look::Missing,
                    Err(_) => Look::Unreadable(self.relative(&next)),
                };
            }
            if last {
                let looked = look_once(&next, replacing);
                return match looked.seen.kind {
                    Kind::Missing => Look::Missing,
                    // a name that cannot be looked at is not "not there"
                    Kind::Unreadable => Look::Unreadable(self.relative(&next)),
                    _ => Look::Exact(looked),
                };
            }
            let known = match self.parts.get(&next) {
                Some(part) => *part,
                None => {
                    let judged = match std::fs::symlink_metadata(&next) {
                        Err(error) if crate::not_there::is_absent(&error) => return Look::Missing,
                        Err(_) => return Look::Unreadable(self.relative(&next)),
                        Ok(meta) if is_link(&meta) => Part::Linked,
                        Ok(meta) if meta.is_dir() => Part::Dir,
                        Ok(_) => Part::File,
                    };
                    self.parts.insert(next.clone(), judged);
                    judged
                }
            };
            match known {
                Part::Linked => return Look::Linked(parts[..=at].join("/")),
                Part::File => return Look::FileAbove(parts[..=at].join("/")),
                Part::Dir => current = next,
            }
        }
        Look::Missing
    }
}

/// The spellings that the index has for its folders, and the files that have one name but for capitals (ASCII, as Git counts with
/// `core.ignorecase`). Made only when a folder of a path is listed in other capitals.
struct Spellings {
    /// The folder above in small letters, and the name.
    folders: HashSet<(Vec<u8>, Vec<u8>)>,
    /// A path in small letters, where more than one spelling of it is in the index or in the changes.
    shared: HashSet<Vec<u8>>,
}

impl Spellings {
    fn of(index: &Index, changes: &[Change]) -> Spellings {
        let (mut folders, mut shared) = (HashSet::new(), HashSet::new());
        let mut files: HashMap<Vec<u8>, Vec<u8>> = HashMap::new();
        let mut add = |path: &[u8], is_tracked: bool| {
            let small = path.to_ascii_lowercase();
            let mut start = 0;
            for end in path.iter().enumerate().filter(|(_, byte)| **byte == b'/').map(|(end, _)| end) {
                if is_tracked {
                    folders.insert((small[..start].to_vec(), path[start..end].to_vec()));
                }
                start = end + 1;
            }
            if files.entry(small).or_insert_with(|| path.to_vec()) != path {
                shared.insert(path.to_ascii_lowercase());
            }
        };
        index.iter().for_each(|entry| add(&entry.path, true));
        changes.iter().for_each(|change| add(change.path.as_bytes(), false));
        Spellings { folders, shared }
    }

    /// Whether the index has a folder `name` in the folder `above`, whatever the capitals of that one are.
    fn has(&self, above: &[&str], name: &str) -> bool {
        let above: String = above.iter().map(|part| format!("{}/", part.to_ascii_lowercase())).collect();
        self.folders.contains(&(above.into_bytes(), name.as_bytes().to_vec()))
    }

    /// Whether no other path means the same file.
    fn is_alone(&self, path: &str) -> bool {
        !self.shared.contains(&path.as_bytes().to_ascii_lowercase())
    }
}

/// Whether the two names in `above` open the same folder. (Two folders of a disk that tells capitals apart are not, and a name that
/// opens nothing is none.)
fn is_one_folder(above: &Path, one: &str, other: &str) -> bool {
    let identity = |name: &str| super::lock_owner::file_identity(&above.join(name));
    identity(one).is_some_and(|one| identity(other) == Some(one))
}

/// What a change meets before the disk is looked at (see `prove_move_with`).
enum Gate<S> {
    /// Nothing to do for it.
    Skip,
    StagedSwap,
    Undecided,
    Swap,
    /// The disk is looked at; the index entry of the path.
    Reach(S),
}

/// How many paths make the look-ahead worth its threads.
const PRELOOK_MIN: usize = 256;

thread_local! {
    /// A test sets this on its own thread to make the look-ahead start at fewer paths (or never).
    static PRELOOK_AT: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// The number of paths from which the look-ahead runs: a test's override, else `SIMPLE_GIT_DESKTOP_PRELOOK_MIN` (so the
/// whole suites can run with the look-ahead on for every move), else [`PRELOOK_MIN`].
fn prelook_at() -> usize {
    if let Some(at) = PRELOOK_AT.with(std::cell::Cell::get) {
        return at;
    }
    static FROM_ENV: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *FROM_ENV.get_or_init(|| {
        std::env::var("SIMPLE_GIT_DESKTOP_PRELOOK_MIN").ok().and_then(|text| text.parse().ok()).unwrap_or(PRELOOK_MIN)
    })
}

/// For a test: the look-ahead starts at `at` paths on this thread (`usize::MAX` for never); `None` takes the default.
#[doc(hidden)]
pub fn set_prelook_at(at: Option<usize>) {
    PRELOOK_AT.with(|cell| cell.set(at));
}

static PRELOOKS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// For a test: how many moves have had their disk looked at ahead.
#[doc(hidden)]
pub fn prelook_runs() -> usize {
    PRELOOKS.load(std::sync::atomic::Ordering::Relaxed)
}

/// The disk looked at ahead of the proof's loop: every path the loop will look at (the same answer of `gate`, in the
/// loop's own order), grouped by the folder it is in (case-folded, so spellings of one folder are together) and taken in
/// chunks of 64 by the writer's workers, each with a `Disk` of its own; a folder is listed once for all of them
/// ([`SharedListings`]). The answers are `Look`s, indexed like `changes`; the loop records an unreadable folder itself, when
/// it takes the answer, so the order of that list is the serial one. Nothing is looked at ahead below [`prelook_at`] paths.
/// A path the loop does not reach is not looked at.
fn prelook<'a, S>(
    gate: &dyn Fn(&'a Change) -> Gate<S>,
    changes: &'a [Change],
    workdir: &Path,
    (ignorecase, composes): (bool, bool),
    stale: &HashSet<String>,
    asked: &Asked<'_>,
) -> Vec<Option<(Look, Option<String>)>> {
    let mut reached: Vec<usize> = Vec::new();
    let at = prelook_at();
    if changes.len() < at {
        return Vec::new();
    }
    for (position, change) in changes.iter().enumerate() {
        if matches!(gate(change), Gate::Reach(_)) {
            reached.push(position);
        }
    }
    if reached.len() < at {
        return Vec::new();
    }
    PRELOOKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // the paths of one folder together, in the order the folders first appear
    let key = |position: usize| -> String {
        let path = changes[position].path.as_str();
        path.rsplit_once('/').map_or(String::new(), |(folder, _)| folder.to_ascii_lowercase())
    };
    let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
    let mut index_of: HashMap<String, usize> = HashMap::new();
    for position in reached {
        let folder = key(position);
        let at = *index_of.entry(folder.clone()).or_insert_with(|| {
            groups.push((folder, Vec::new()));
            groups.len() - 1
        });
        groups[at].1.push(position);
    }
    let order: Vec<usize> = groups.into_iter().flat_map(|(_, positions)| positions).collect();
    let stop = AtomicBool::new(false);
    let shared = SharedListings::default();
    let answers = writer::parallel_chunked(
        &order,
        &stop,
        || Disk {
            workdir,
            ignorecase,
            composes,
            listings: HashMap::new(),
            shared: Some(&shared),
            parts: HashMap::new(),
            unreadable: Vec::new(),
            recorded: None,
            stale,
            asked,
        },
        |disk, &position| {
            let change = &changes[position];
            let look = disk.look(&change.path, replacing(change));
            (position, look, disk.recorded.take())
        },
        &|| {},
        64,
    );
    let mut out: Vec<Option<(Look, Option<String>)>> = Vec::new();
    out.resize_with(changes.len(), || None);
    for (position, look, recorded) in answers.into_iter().flatten() {
        out[position] = Some((look, recorded));
    }
    out
}

/// Whether `change` removes or replaces a file (not a submodule's folder): its look also asks whether it can be deleted.
fn replacing(change: &Change) -> bool {
    change.old.is_some_and(|(_, mode)| mode != GITLINK)
}

/// The spelling the disk has for `relative`: each part as the listing of its folder gives it (equal, or equal but for
/// ASCII capitals). `None` when a part is missing, a folder on the way is a link, or a listing cannot be read.
fn on_disk_spelling(workdir: &Path, relative: &str) -> Option<String> {
    let parts: Vec<&str> = relative.split('/').collect();
    let mut current = workdir.to_path_buf();
    let mut spelled: Vec<String> = Vec::new();
    for (at, part) in parts.iter().enumerate() {
        let mut found: Option<String> = None;
        for entry in std::fs::read_dir(&current).ok()? {
            let name = entry.ok()?.file_name().into_string().ok()?;
            if name == *part {
                found = Some(name);
                break;
            }
            if name.eq_ignore_ascii_case(part) {
                found = Some(name);
            }
        }
        let name = found?;
        current.push(&name);
        if at + 1 < parts.len() {
            let meta = std::fs::symlink_metadata(&current).ok()?;
            if is_link(&meta) || !meta.is_dir() {
                return None;
            }
        }
        spelled.push(name);
    }
    Some(spelled.join("/"))
}

/// Everything below `folder` (relative `relative`) that is not a file `covered` names: untracked and ignored files, and
/// embedded repositories (listed as the folder, not file by file, and flagged). Empty folders are nothing.
fn uncovered_below(
    folder: &Path,
    relative: &str,
    covered: &HashSet<&str>,
    out: &mut Vec<(String, bool)>,
    unreadable: &mut Vec<String>,
    (stale, composes): (&HashSet<String>, bool),
) {
    // the folders from the top down, each with the entries that are left in it (a list and no function that calls itself)
    let mut open = Vec::new();
    let mut next = Some((folder.to_path_buf(), relative.to_string()));
    loop {
        if let Some((folder, relative)) = next.take() {
            match std::fs::read_dir(&folder) {
                Ok(entries) => open.push((folder, relative, entries)),
                Err(error) if crate::not_there::is_absent(&error) => {}
                Err(_) => unreadable.push(relative),
            }
        }
        let Some((folder, relative, entries)) = open.last_mut() else { return };
        let Some(entry) = entries.next() else {
            open.pop();
            continue;
        };
        if out.len() >= 50 {
            return;
        }
        let Ok(entry) = entry else {
            unreadable.push(relative.clone());
            continue;
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = format!("{relative}/{}", crate::same_names::listed(folder, &name, composes));
        // a temporary file of an earlier stopped move of ours, by its exact name: not somebody's file
        if stale.contains(&path) {
            continue;
        }
        let meta = match std::fs::symlink_metadata(entry.path()) {
            Ok(meta) => meta,
            // gone since it was listed: nothing there
            Err(error) if crate::not_there::is_absent(&error) => continue,
            Err(_) => {
                unreadable.push(path);
                continue;
            }
        };
        if meta.is_dir() && !is_link(&meta) {
            if std::fs::symlink_metadata(entry.path().join(".git")).is_ok() {
                out.push((path, true));
            } else {
                next = Some((entry.path(), path));
            }
        } else if !covered.contains(path.as_str()) {
            out.push((path, false));
        }
    }
}

/// Whether `folder` is a repository whose HEAD is `id` (an embedded repository that is the submodule the target names).
pub(crate) fn names_commit(folder: &Path, id: Oid) -> bool {
    git2::Repository::open(folder).ok().and_then(|repo| repo.head().ok()?.target()).is_some_and(|head| head == id)
}

/// The fields of an index entry the clean check needs.
#[derive(Clone)]
pub(super) struct Entry {
    id: Oid,
    mode: u32,
    flags: u16,
    flags_extended: u16,
    size: u32,
    mtime: (i32, u32),
    ctime: (i32, u32),
    ino: u32,
}

impl Entry {
    fn of(entry: &IndexEntry) -> Entry {
        Entry {
            id: entry.id,
            mode: entry.mode,
            flags: entry.flags,
            flags_extended: entry.flags_extended,
            size: entry.file_size,
            mtime: (entry.mtime.seconds(), entry.mtime.nanoseconds()),
            ctime: (entry.ctime.seconds(), entry.ctime.nanoseconds()),
            ino: entry.ino,
        }
    }

    /// Marked assume-unchanged or skip-worktree: the file is judged by its stat data alone.
    fn not_looked_at(&self) -> bool {
        self.flags & 0x8000 != 0 || self.flags_extended & 0x4000 != 0
    }
}

impl From<&IndexEntry> for Entry {
    fn from(entry: &IndexEntry) -> Entry {
        Entry::of(entry)
    }
}

enum Stat {
    /// The stat is the index's and not racy: unchanged.
    Same,
    /// The stat differs from the index's: the content decides (for an assume-unchanged or skip-worktree file, which Git
    /// judges by its stat alone, it is a change).
    Differs,
    /// The stat is the index's as far as whole seconds tell, and cannot be trusted (the file was written in the second the
    /// index was, or its times differ below a second): the content decides, for every file.
    Racy,
    /// The kind (or the executable bit) differs: changed.
    Changed,
}

/// `looked`: the metadata the proof's look was made from (one open answers both); without it the path is looked at.
fn stat_check(
    path: &Path,
    looked: Option<&std::fs::Metadata>,
    entry: &Entry,
    seen: &Seen,
    filemode: bool,
    symlinks: bool,
    index_time: i64,
) -> Stat {
    let want_link = entry.mode == SYMLINK;
    let kind_ok = match seen.kind {
        Kind::File => !want_link || !symlinks,
        Kind::Link => want_link,
        _ => false,
    };
    if !kind_ok {
        return Stat::Changed;
    }
    let fresh;
    let meta = match looked {
        Some(meta) => meta,
        None => match std::fs::symlink_metadata(path) {
            Ok(meta) => {
                fresh = meta;
                &fresh
            }
            Err(_) => return Stat::Differs,
        },
    };
    #[cfg(unix)]
    if filemode && entry.mode & 0o170000 == 0o100000 && seen.kind == Kind::File {
        use std::os::unix::fs::PermissionsExt;
        if (entry.mode & 0o100 != 0) != (meta.permissions().mode() & 0o100 != 0) {
            return Stat::Changed;
        }
    }
    let _ = filemode;
    let now = writer::stat_of(meta);
    let ino_equal = entry.ino == 0 || now.ino == 0 || entry.ino == now.ino;
    if now.size != entry.size || now.mtime.0 != entry.mtime.0 || now.ctime.0 != entry.ctime.0 || !ino_equal {
        return Stat::Differs;
    }
    // The seconds are the entry's. An edit can still be in the file: made within that second, with the old modification time
    // set again (tests/native_same_second_edit.rs). Whatever does not speak against it makes the content decide.
    let before_the_index = i64::from(entry.mtime.0.max(entry.ctime.0)) < index_time;
    let same_times = now.mtime == entry.mtime && now.ctime == entry.ctime;
    // (the change time of the look belongs to `looked`: one open gave both)
    let changed = looked.and(seen.stamp).map(|(time, _)| time);
    if before_the_index && same_times && change_time_vouches(path, meta, changed) { Stat::Same } else { Stat::Racy }
}

/// Whether the equal times above mean an unchanged file: only when its change time is its modification time too. A write moves
/// both together, and no program sets the change time back, so when they differ something was set or done after the last write,
/// an edit perhaps. The change time of the index does not settle it: a clock of file times stands still for some milliseconds,
/// or a whole second on some file systems (then nothing vouches), and the index has the creation time on Windows.
#[cfg(unix)]
fn change_time_vouches(_: &Path, meta: &std::fs::Metadata, _: Option<i64>) -> bool {
    use std::os::unix::fs::MetadataExt;
    meta.ctime_nsec() != 0 && (meta.ctime(), meta.ctime_nsec()) == (meta.mtime(), meta.mtime_nsec())
}

/// The same. A file has to be open to tell its change time: `changed` is what the open that gave `meta` read, and only without it
/// the file is opened once more. An edit since then is the writer's to find, whose own look has another change time
/// (test `an_edit_after_the_first_look_is_seen_by_the_writer`).
#[cfg(windows)]
fn change_time_vouches(path: &Path, meta: &std::fs::Metadata, changed: Option<i64>) -> bool {
    use std::os::windows::fs::MetadataExt;
    const SECOND: u64 = 10_000_000; // (in the file system's 100 ns)
    let modified = meta.last_write_time();
    let changed = changed.map(i128::from).or_else(|| crate::native_lfs::change_stamp(path, meta));
    !modified.is_multiple_of(SECOND) && changed == Some(i128::from(modified))
}

#[cfg(not(any(unix, windows)))]
fn change_time_vouches(_: &Path, _: &std::fs::Metadata, _: Option<i64>) -> bool {
    false
}

/// Reads what a worker needs: the file's bytes as Git would put them in the repository, hashed.
pub(super) fn content_id(
    odb: &git2::Odb<'_>,
    converter: &Converter,
    workdir: &Path,
    path: &str,
    entry: &Entry,
    plan: Plan,
    symlinks: bool,
) -> Result<Oid, String> {
    let ids = Format::of_id(entry.id);
    let full = workdir.join(path);
    // (to open a pipe waits for whoever writes to it: `tests/native_special_files.rs`)
    if std::fs::symlink_metadata(&full).is_ok_and(|meta| crate::native_ignore::is_special(&meta.file_type())) {
        return Err(CHANGED_UNREAD.to_string());
    }
    if entry.mode == SYMLINK {
        let bytes = match std::fs::read_link(&full) {
            Ok(target) if symlinks => link_bytes(&target),
            _ => crate::plain_file::read(&full).map_err(|e| super::path_removal::reason(&e))?,
        };
        return ids.hash(git2::ObjectType::Blob, &bytes).map_err(|e| e.message().to_string());
    }
    // A file whose reading is denied is told apart from other failures: it is changed when nothing converts it and its
    // length is another, else nobody knows.
    let opened = crate::plain_file::open(&full);
    if let Err(error) = &opened {
        if crate::plain_file::is_other_kind(error) {
            return Err(CHANGED_UNREAD.to_string());
        }
        if error.kind() == std::io::ErrorKind::PermissionDenied {
            let length = std::fs::symlink_metadata(&full).ok().map(|meta| meta.len());
            let stored = odb.read_header(entry.id).ok().map(|(size, _)| size as u64);
            let another = plan.is_identity() && length.zip(stored).is_some_and(|(length, stored)| length != stored);
            return Err(if another { CHANGED_UNREAD } else { DENIED }.to_string());
        }
    }
    // A file that nothing converts is hashed as it is read, in pieces: no memory for it, whatever its size.
    if plan.is_identity() {
        let hashed = match opened {
            Ok(file) => ids.hash_open(git2::ObjectType::Blob, file, &full),
            Err(_) => ids.hash_file(git2::ObjectType::Blob, &full),
        };
        return hashed.map_err(|e| e.message().to_string());
    }
    drop(opened);
    // A converted file is read whole; the large ones one at a time, so that eight workers never hold eight of them.
    let _one_large_at_a_time = std::fs::symlink_metadata(&full)
        .ok()
        .filter(|meta| meta.len() > writer::LARGE_FILE)
        .map(|_| LARGE_READS.lock().unwrap_or_else(|poisoned| poisoned.into_inner()));
    let bytes = crate::plain_file::read(&full).map_err(|e| super::path_removal::reason(&e))?;
    let mut quiet = *converter;
    quiet.safecrlf = crate::native_patch::convert::SafeCrlf::Off;
    let id = entry.id;
    let mut from_index = || -> Result<Option<Vec<u8>>, String> {
        super::find_blob(odb, id).map(|blob| Some(blob.data().to_vec())).map_err(|e| e.message().to_string())
    };
    let converted = quiet.to_git(plan, path, bytes, &mut from_index).map_err(|stopped| format!("{stopped:?}"))?;
    ids.hash(git2::ObjectType::Blob, &converted).map_err(|e| e.message().to_string())
}

/// From this size on, a file that size and times call unchanged is not read before it is known that its blob may be a pointer
/// of Git LFS ([`worktree_lfs::may_be_pointers`]). A smaller one is compared with its blob at once: libgit2 follows a packed
/// object through its deltas for its size alone, one thread at a time, which takes longer than to read so small a file.
/// Not so on Windows, where opening a file is dear, with and without a virus scanner.
const BLOBS_ASKED_FROM: u64 = if cfg!(windows) { 0 } else { 4 * 1024 };

#[cfg(test)]
thread_local! {
    /// A test sets this on its own thread, to go the way of another system.
    static ASKED_FROM: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// [`BLOBS_ASKED_FROM`], or what `SIMPLE_GIT_DESKTOP_BLOBS_ASKED_FROM` says: with 0 the whole suites go the way of Windows on
/// any system.
fn blobs_asked_from() -> u64 {
    #[cfg(test)]
    if let Some(from) = ASKED_FROM.get() {
        return from;
    }
    static FROM_ENV: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *FROM_ENV.get_or_init(|| {
        let from = std::env::var("SIMPLE_GIT_DESKTOP_BLOBS_ASKED_FROM").ok();
        from.and_then(|text| text.parse().ok()).unwrap_or(BLOBS_ASKED_FROM)
    })
}

/// The working file is the blob of its entry, byte for byte or but for the CRs of its line ends, so whatever is in it is
/// in Git too. `false` says nothing. (Two contents made to have one id are no danger here: neither is the person's.) `buffer`
/// is the thread's own.
fn holds_its_blob(file: &Path, entry: &Entry, buffer: &mut Vec<u8>) -> bool {
    if u64::from(entry.size) > SMALL {
        return false;
    }
    let Some(length) = small_content(file, buffer) else { return false };
    if is_blob(entry.id, buffer, length) {
        return true;
    }
    let mut kept = HEADER;
    for at in HEADER..HEADER + length {
        if buffer[at] != b'\r' || at + 1 == HEADER + length || buffer[at + 1] != b'\n' {
            buffer[kept] = buffer[at];
            kept += 1;
        }
    }
    kept - HEADER != length && is_blob(entry.id, buffer, kept - HEADER)
}

/// Whether the `length` bytes after [`HEADER`] are the blob `id`. The bytes before them are written over.
fn is_blob(id: Oid, buffer: &mut [u8], length: usize) -> bool {
    let header = format!("blob {length}\0");
    let from = HEADER - header.len();
    buffer[from..HEADER].copy_from_slice(header.as_bytes());
    *Format::of_id(id).file_digest(&buffer[from..HEADER + length]) == *id.as_bytes()
}

/// The room before a content for what Git hashes in front of it: `blob <length>` and a zero.
const HEADER: usize = 32;

const SMALL: u64 = 64 * 1024;

/// Reads `file` behind [`HEADER`] and gives its length, when it is small by its own length: the index has the size of a file of
/// 4 GiB and more without its high bits.
fn small_content(file: &Path, buffer: &mut Vec<u8>) -> Option<usize> {
    use std::io::{ErrorKind, Read};
    #[cfg(test)]
    beside_tests::READ.fetch_add(1, Ordering::Relaxed);
    buffer.resize(HEADER + SMALL as usize + 1, 0);
    let mut file = std::fs::File::open(file).ok()?;
    let mut end = HEADER;
    while end < buffer.len() {
        match file.read(&mut buffer[end..]) {
            Ok(0) => return Some(end - HEADER),
            Ok(read) => end += read,
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
    None
}

/// The bytes the repository has for a link to `target`. A link made on Windows may be written with `\`, where the
/// repository always has `/`; elsewhere the bytes are the target's own, `\` and bytes that are not text among them.
pub(crate) fn link_bytes(target: &Path) -> Vec<u8> {
    #[cfg(unix)]
    {
        std::os::unix::ffi::OsStrExt::as_bytes(target.as_os_str()).to_vec()
    }
    #[cfg(not(unix))]
    {
        target.to_string_lossy().replace('\\', "/").into_bytes()
    }
}

/// What `content_id` answers for what is changed for certain without being read: a pipe, a socket or a device, and a file
/// of another length whose reading is denied.
const CHANGED_UNREAD: &str = "it is not to be read";
/// What it answers for any other file whose reading is denied.
const DENIED: &str = "its reading is denied";

/// Held while a file over the writer's size limit is read into memory for the comparison.
static LARGE_READS: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// What the move writes for `id`: the blob through the converter, or a link's target.
pub(super) fn expected_bytes(
    odb: &git2::Odb<'_>,
    converter: &Converter,
    plan: Plan,
    id: Oid,
    mode: u32,
) -> Option<Vec<u8>> {
    let blob = super::find_blob(odb, id).ok()?;
    if mode == SYMLINK {
        return Some(blob.data().to_vec());
    }
    Some(converter.to_worktree(plan, blob.data(), id).into_owned())
}

/// Asks whether a file of the working folder is what a checkout writes for an entry.
pub(super) struct AsWritten<'a> {
    odb: git2::Odb<'a>,
    workdir: &'a Path,
    converter: Converter,
    symlinks: bool,
    rules: FilterCheck<'a>,
    view: IndexView<'a>,
    lfs_is_ours: bool,
    reading: Reading,
}

impl<'a> AsWritten<'a> {
    pub(super) fn new(
        git: &Git,
        repo: &'a Repository,
        index: &'a Index,
        operation: &str,
        cancel: &crate::Cancel,
    ) -> Result<Self> {
        AsWritten::by(ReadOrder::FileThenIndex, git, repo, index, operation, cancel)
    }

    /// The same by the rules in this order: a checkout asks the index first.
    pub(super) fn by(
        order: ReadOrder,
        git: &Git,
        repo: &'a Repository,
        index: &'a Index,
        operation: &str,
        cancel: &crate::Cancel,
    ) -> Result<Self> {
        let config = repo.config().and_then(|mut config| config.snapshot()).map_err(|e| super::fatal(&e))?;
        let refused =
            |reason: String| unsupported_error(operation.to_string(), format!("{reason}; nothing was changed"));
        Ok(AsWritten {
            odb: repo.odb().map_err(|e| super::fatal(&e))?,
            workdir: repo.workdir().ok_or_else(|| refused("the repository has no working folder".to_string()))?,
            converter: Converter::from_config(&config).map_err(|reason| refused(reason.to_string()))?,
            symlinks: Settings::of(&config).symlinks,
            rules: FilterCheck::new(git, repo, operation, order)?,
            view: IndexView::new(repo, index),
            lfs_is_ours: crate::lfs::settings::foreign(&config).is_none(),
            reading: Reading::new(cancel),
        })
    }

    /// The rules for the file can be the other branch's by now, or not yet: the stored text counts as well.
    pub(super) fn plans(&self, path: &str, mode: u32) -> Vec<Plan> {
        let mut plans = vec![Plan::UNTOUCHED];
        if mode != SYMLINK
            && let Ok(resolved) = self.rules.resolve(path, &self.view)
            && let Ok(plan) = self.converter.plan(&worktree_lfs::without_lfs(resolved, self.lfs_is_ours).0)
        {
            plans.insert(0, plan);
        }
        plans
    }

    /// Whether the file is what a checkout writes for the entry.
    pub(super) fn holds(&self, path: &str, (id, mode): (Oid, u32)) -> Result<bool> {
        if mode == GITLINK {
            return Ok(false);
        }
        let is = self.plans(path, mode).into_iter().any(|plan| {
            expected_bytes(&self.odb, &self.converter, plan, id, mode)
                .is_some_and(|bytes| disk_holds(self.workdir, path, &bytes, self.symlinks, mode))
        });
        let full = self.workdir.join(path);
        let is = is
            || (mode != SYMLINK
                && self.lfs_is_ours
                && worktree_lfs::is_pointer(&self.odb, id)
                && worktree_lfs::holds(&self.odb, &self.converter, &full, id, Plan::UNTOUCHED, &self.reading));
        self.reading.check()?;
        Ok(is)
    }

    /// Whether the file is what a checkout by these rules writes for the entry. Unlike [`AsWritten::holds`], the stored text
    /// does not count where the rules convert it. (A pointer of Git LFS does, in the place of its content.)
    pub(super) fn is_exactly(&self, path: &str, (id, mode): (Oid, u32)) -> Result<bool> {
        if mode == GITLINK {
            return Ok(false);
        }
        let Ok(resolved) = self.rules.resolve(path, &self.view) else { return Ok(false) };
        let (resolved, is_large) = worktree_lfs::without_lfs(resolved, self.lfs_is_ours);
        let Ok(plan) = self.converter.plan(&resolved) else { return Ok(false) };
        let full = self.workdir.join(path);
        let is = if mode != SYMLINK && is_large && worktree_lfs::is_pointer(&self.odb, id) {
            worktree_lfs::holds(&self.odb, &self.converter, &full, id, plan, &self.reading)
        } else {
            expected_bytes(&self.odb, &self.converter, plan, id, mode)
                .is_some_and(|bytes| disk_holds(self.workdir, path, &bytes, self.symlinks, mode))
        };
        self.reading.check()?;
        Ok(is)
    }

    /// Whether the file has only the beginning of what a checkout writes for the entry: a write that was cut off with the
    /// process. (Links and Git LFS files are not written at their own names.)
    pub(super) fn is_begun(&self, path: &str, (id, mode): (Oid, u32)) -> bool {
        if mode == GITLINK || mode == SYMLINK {
            return false;
        }
        let full = self.workdir.join(path);
        let Ok(length) =
            std::fs::symlink_metadata(&full).map(|meta| if meta.is_file() { meta.len() } else { u64::MAX })
        else {
            return false;
        };
        let begins = |bytes: Vec<u8>| {
            length < bytes.len() as u64 && crate::plain_file::read(&full).is_ok_and(|now| bytes.starts_with(&now))
        };
        let expected = |plan| expected_bytes(&self.odb, &self.converter, plan, id, mode);
        self.plans(path, mode).into_iter().any(|plan| expected(plan).is_some_and(begins))
    }

    pub(super) fn is_folder(&self, path: &str) -> bool {
        std::fs::symlink_metadata(self.workdir.join(path)).is_ok_and(|meta| meta.is_dir())
    }

    pub(super) fn is_empty(&self, path: &str) -> bool {
        std::fs::symlink_metadata(self.workdir.join(path)).is_ok_and(|meta| meta.is_file() && meta.len() == 0)
    }

    /// Removes a file that was cut off ([`AsWritten::is_begun`]).
    pub(super) fn remove(&self, path: &str) -> Result<()> {
        match std::fs::remove_file(self.workdir.join(path)) {
            Err(error) if !crate::not_there::is_absent(&error) => {
                Err(git_error(format!("fatal: the unfinished file {path} could not be removed ({error})"), 128))
            }
            _ => Ok(()),
        }
    }

    pub(super) fn is_there(&self, path: &str) -> bool {
        std::fs::symlink_metadata(self.workdir.join(path)).is_ok()
    }
}

pub(super) fn disk_holds(workdir: &Path, path: &str, expected: &[u8], symlinks: bool, mode: u32) -> bool {
    let full = workdir.join(path);
    if mode == SYMLINK
        && symlinks
        && let Ok(target) = std::fs::read_link(&full)
    {
        return link_bytes(&target) == expected;
    }
    // compared as it is read: a large file is never held whole
    use std::io::Read;
    let Ok(mut file) = crate::plain_file::open(&full) else { return false };
    if file.metadata().map_or(true, |meta| meta.len() != expected.len() as u64) {
        return false;
    }
    let mut buffer = vec![0u8; 64 * 1024];
    let mut at = 0usize;
    loop {
        match file.read(&mut buffer) {
            Ok(0) => return at == expected.len(),
            Ok(count) => {
                if at + count > expected.len() || buffer[..count] != expected[at..at + count] {
                    return false;
                }
                at += count;
            }
            Err(_) => return false,
        }
    }
}

/// Proves the move of `request.changes` safe under `index` (the caller's locked copy) of `repo`, or refuses, and
/// returns the token the writer needs.
pub fn prove_move(request: &MoveRequest<'_>, repo: &Repository, index: &Index) -> Result<Token> {
    prove_move_with(request, repo, index, None, None)
}

/// Waits for a look at the blobs of the index that is proved, and gives those that may be pointers of Git LFS: every other one of a
/// file there is none. None: nothing is known.
pub(crate) type MayBePointers<'a> = &'a dyn Fn() -> Option<HashSet<Oid>>;

/// [`prove_move`] beside a look at the blobs. A file that looks unchanged is read only to learn whether its blob, which may be a
/// pointer, has to be asked for (`holds_its_blob`); here only the files of such blobs are read.
pub(crate) fn prove_move_beside(
    request: &MoveRequest<'_>,
    repo: &Repository,
    index: &Index,
    pointers: MayBePointers<'_>,
) -> Result<Token> {
    prove(request, repo, index, None, None, Some(pointers), None)
}

/// [`prove_move`] in a sparse checkout, where files also go and come because of the patterns.
pub(crate) fn prove_move_across(
    request: &MoveRequest<'_>,
    repo: &Repository,
    index: &Index,
    border: Option<&Border>,
) -> Result<Token> {
    prove_move_with(request, repo, index, None, border)
}

/// [`prove_move`] where the index that the attribute files are read from is not the one being proved: `attributes` is
/// the index Git itself would read them from (stage 0, else stage 2). "Take ours/theirs" proves a move over a private
/// copy of the index in which the path holds what is on the disk, and Git reads the attributes from the conflicted index.
pub(crate) fn prove_move_with(
    request: &MoveRequest<'_>,
    repo: &Repository,
    index: &Index,
    attributes: Option<&dyn IndexBlobs>,
    border: Option<&Border>,
) -> Result<Token> {
    prove(request, repo, index, attributes, border, None, None)
}

/// [`prove_move_across`] for an abort, which stored just now what is in the files in conflict: `taken`.
pub(super) fn prove_move_of_taken(
    request: &MoveRequest<'_>,
    repo: &Repository,
    index: &Index,
    border: Option<&Border>,
    taken: Option<&Taken>,
) -> Result<Token> {
    prove(request, repo, index, None, border, None, taken)
}

fn prove(
    request: &MoveRequest<'_>,
    repo: &Repository,
    index: &Index,
    attributes: Option<&dyn IndexBlobs>,
    border: Option<&Border>,
    pointers: Option<MayBePointers<'_>>,
    taken: Option<&Taken>,
) -> Result<Token> {
    let operation = request.operation;
    // what happens to files; without a border it is all that the target changes
    let changes = border.map_or(request.changes, Border::changes);
    let workdir = repo.workdir().ok_or_else(|| {
        unsupported_error(
            operation.to_string(),
            "the repository has no working folder; nothing was changed".to_string(),
        )
    })?;
    // The names come from trees, which are data from a server: before any other rule, and on every system, a name that
    // Git itself would not write (a `..` part, `.git` in any spelling) or that this system cannot hold refuses the
    // move. libgit2's checkout did this for us; the writer of this engine does not use it.
    let outside = border.map_or(&[][..], |_| request.changes);
    let named: BTreeSet<(String, &'static str)> =
        forbidden_names(repo, changes).into_iter().chain(forbidden_names(repo, outside)).collect();
    let named: Vec<String> =
        named.into_iter().map(|(path, problem)| format!("{} ({problem})", path.escape_debug())).collect();
    if !named.is_empty() {
        return Err(unsupported_error(
            operation.to_string(),
            format!("{}: {}; nothing was changed", BYTES, shown(&named)),
        ));
    }
    let config = repo.config().and_then(|mut c| c.snapshot()).map_err(|e| super::fatal(&e))?;
    let settings = Settings::of(&config);
    // Windows cannot create a long path unless `core.longpaths` is on: Git for Windows stops there ("Filename too
    // long"), so this refuses before a file is written
    {
        let long = too_long(workdir, &config, changes);
        if !long.is_empty() {
            return Err(unsupported_error(
                operation.to_string(),
                format!(
                    "{}: {}; nothing was changed. Git needs core.longpaths for these as well",
                    TOO_LONG,
                    shown(&long)
                ),
            ));
        }
    }
    let converter = Converter::from_config(&config)
        .map_err(|reason| unsupported_error(operation.to_string(), format!("{reason}; nothing was changed")))?;
    // the checks that need no look at the disk
    checkout_guards::refuse_unmerged(index)?;
    guards::refuse_attribute_files_naming_filters(repo, operation, changes)?;
    checkout_guards::refuse_submodule_removal(workdir, operation, request.wording.submodule_gone, changes)?;

    let git_dir = repo.path().to_path_buf();
    let ids = Format::of(repo).map_err(|error| {
        unsupported_error(operation.to_string(), format!("{}; nothing was changed", error.message()))
    })?;
    let earlier = writer::Record::load(&git_dir, ids);
    // (what the person changed since counts only for a switch that is tried again)
    let of_switch = operation == super::branches::SWITCH;
    let (record, wrote) = match earlier {
        Some(earlier) if of_switch && matches!(earlier.told, writer::Told::Switch(_)) => (earlier.files, earlier.wrote),
        Some(earlier) => (earlier.files, HashSet::new()),
        None => Default::default(),
    };
    let stale: HashSet<String> = writer::record_temps(&git_dir).into_iter().collect();
    let composes = crate::same_names::composes(&config);
    let asked = Asked::of_index(changes, index);
    let mut disk = Disk {
        workdir,
        ignorecase: settings.ignorecase,
        composes,
        listings: HashMap::new(),
        shared: None,
        parts: HashMap::new(),
        unreadable: Vec::new(),
        recorded: None,
        stale: &stale,
        asked: &asked,
    };
    // staged changes the move would overwrite: they are found here but refused together with the files changed in the
    // working folder, as Git does (the loop below leaves these paths alone)
    let mut found = Found {
        staged: checkout_guards::staged_conflicts(index, request.changes),
        modified: border.map_or_else(Vec::new, |border| border.refused().to_vec()),
        ..Found::default()
    };
    let staged_conflicts: HashSet<String> = found.staged.iter().cloned().collect();
    let removed: HashSet<&str> = changes
        .iter()
        .filter(|c| matches!(c.old, Some((_, mode)) if mode != GITLINK))
        .map(|c| c.path.as_str())
        .collect();
    let removed_only: HashSet<&str> = changes
        .iter()
        .filter(|c| c.new.is_none() && matches!(c.old, Some((_, mode)) if mode != GITLINK))
        .map(|c| c.path.as_str())
        .collect();
    let changing: HashSet<&str> = request.changes.iter().chain(changes).map(|change| change.path.as_str()).collect();
    // the folders the move removes files from and adds files to: a name in both roles changes between file and folder
    let folders = |wanted: bool| -> HashSet<&str> {
        let mut set = HashSet::new();
        for change in changes.iter().filter(|c| if wanted { c.old.is_some() } else { c.new.is_some() }) {
            let mut end = change.path.len();
            while let Some(at) = change.path[..end].rfind('/') {
                set.insert(&change.path[..at]);
                end = at;
            }
        }
        set
    };
    let added_files: HashSet<&str> =
        changes.iter().filter(|c| c.old.is_none() && c.new.is_some()).map(|c| c.path.as_str()).collect();
    let folders_leaving = folders(true);
    let folders_arriving = folders(false);

    let mut jobs: Vec<Job> = Vec::new();
    // what the look's one open found beyond the `Seen`: the metadata for the stat check and the replace answer, by path
    let mut looked_at: HashMap<&str, (Option<std::fs::Metadata>, Replace)> = HashMap::new();
    // jobs whose old file is on the disk and must be shown unchanged: index into `jobs`
    let mut to_check: Vec<usize> = Vec::new();
    // jobs whose target path has something on the disk that only an earlier attempt can explain
    let mut maybe_done: Vec<usize> = Vec::new();
    // in a sparse checkout: the same for a file that no earlier attempt explains
    let mut in_the_way: Vec<usize> = Vec::new();
    // files that go only because of the patterns and cannot
    let mut kept: Vec<String> = Vec::new();
    let may_stay = |path: &str| border.is_some_and(|border| border.may_stay(path));

    let rules = std::cell::OnceCell::new();
    // What happens to a change before the disk is looked at. The loop below and the look-ahead (`prelook`) both ask
    // this, so that the look-ahead looks at exactly the paths the loop will.
    let gate = |change: &Change| -> Gate<Option<(Oid, u32)>> {
        let path = change.path.as_str();
        if staged_conflicts.contains(path) {
            return Gate::Skip;
        }
        // rule 3, first half: the index already has the target's entry
        let staged = checkout_guards::exact_entry(index, path)
            .filter(|_| border.is_none_or(|border| !border.arrives(path)))
            .map(|entry| (entry.id, entry.mode));
        // (unless it is to be written again: a pointer that gets its content)
        if change.new.is_some() && staged == change.new && change.old != change.new {
            return Gate::Skip;
        }
        // a removal inside a folder that becomes a file, or of a file that becomes a folder, whose index entry is not
        // what the branch being left has (a staged deletion): the new entry would be left out
        if change.old.is_some() && change.new.is_none() && staged != change.old {
            let mut end = path.len();
            let mut below_a_file = false;
            while let Some(at) = path[..end].rfind('/') {
                below_a_file |= added_files.contains(&path[..at]);
                end = at;
            }
            if below_a_file || folders_arriving.contains(path) {
                return Gate::StagedSwap;
            }
        }
        // a folder that becomes a file, or a file that becomes a folder, at a name an ignore rule matches
        let turns = (change.old.is_none() && change.new.is_some() && folders_leaving.contains(path))
            || (change.new.is_none() && change.old.is_some() && folders_arriving.contains(path));
        if turns {
            // an answer that is an error is no answer: it is said so, not called "ignored"
            let Ok(rules) = rules.get_or_init(|| IgnoreSetup::of(request.git, request.location, repo)) else {
                return Gate::Undecided;
            };
            match (rules.excludes(path, false), rules.excludes(path, true)) {
                (Err(_), _) | (_, Err(_)) => return Gate::Undecided,
                (Ok(a), Ok(b)) if a || b => return Gate::Swap,
                _ => {}
            }
        }
        Gate::Reach(staged)
    };
    // An earlier try of this move that stopped halfway has removed the file at `path`: its record has what goes there, or
    // below it, and it is what this move puts there too.
    let taken_by_an_earlier_try = |path: &str| {
        changes.iter().any(|other| {
            let at_or_below =
                other.path.strip_prefix(path).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
            at_or_below && other.new.is_some() && record.get(&other.path).copied() == other.new
        })
    };
    // the disk looked at ahead of the loop, by several threads, for a long list of paths
    let mut spellings: Option<Spellings> = None;
    super::marks::mark("proof: rules read");
    let mut ahead = prelook(&gate, changes, workdir, (settings.ignorecase, composes), &stale, &asked);

    for (position, change) in changes.iter().enumerate() {
        let path = change.path.as_str();
        let staged = match gate(change) {
            Gate::Skip => continue,
            Gate::StagedSwap => {
                found.staged_swap.push(path.to_string());
                continue;
            }
            Gate::Undecided => {
                found.undecided.push(path.to_string());
                continue;
            }
            Gate::Swap => {
                found.swap.push(path.to_string());
                continue;
            }
            Gate::Reach(staged) => staged,
        };
        // rules 1 and 5, and what is on the disk
        let looked = match ahead.get_mut(position).and_then(Option::take) {
            Some((look, recorded)) => {
                // what the look would have put on the list, put there in the loop's own order
                if let Some(name) = recorded
                    && !disk.unreadable.contains(&name)
                {
                    disk.unreadable.push(name);
                }
                look
            }
            None => disk.look(path, replacing(change)),
        };
        // the folder has the other of two spellings that the index has for it: no name for it would be right for both
        let looked = match looked {
            Look::CaseOnly(there) if there.split('/').count() < path.split('/').count() => {
                let known = spellings.get_or_insert_with(|| Spellings::of(index, changes));
                match known.is_alone(path) {
                    true => disk.look_through(path, replacing(change), Some(known)),
                    false => Look::CaseOnly(there),
                }
            }
            looked => looked,
        };
        let seen = match looked {
            Look::Missing => None,
            Look::Exact(Looked { seen, meta, replace }) => {
                if replacing(change) {
                    looked_at.insert(path, (meta, replace));
                }
                Some(seen)
            }
            Look::OtherSpelling => {
                found.spelling.push(path.to_string());
                continue;
            }
            Look::CaseOnly(_) if change.new.is_none() && settings.ignorecase => {
                // a removal: the file the index names is on the disk under another spelling of capitals. On a disk that
                // does not tell capitals apart, the index's spelling opens exactly that file (the same kind, size and
                // time), and removing it is what Git does (`git rm`, `git worktree remove`).
                let same = on_disk_spelling(workdir, path).and_then(|on_disk| {
                    let (by_disk, by_index) = (see(&workdir.join(on_disk)), see(&workdir.join(path)));
                    (by_disk == by_index && !matches!(by_disk.kind, Kind::Missing | Kind::Unreadable | Kind::Link))
                        .then_some(by_disk)
                });
                match same {
                    Some(seen) => Some(seen),
                    None => {
                        found.spelling.push(path.to_string());
                        continue;
                    }
                }
            }
            Look::CaseOnly(actual) => {
                // the old name is a tracked file of this move, or a folder with only such files: it goes first
                let goes = settings.ignorecase && change.new.is_some() && {
                    let seen = see(&workdir.join(&actual));
                    if actual.split('/').count() == path.split('/').count() {
                        seen.kind == Kind::File && removed_only.contains(actual.as_str())
                    } else {
                        let mut listed = Vec::new();
                        let mut unreadable = Vec::new();
                        uncovered_below(
                            &workdir.join(&actual),
                            &actual,
                            &removed_only,
                            &mut listed,
                            &mut unreadable,
                            (&stale, composes),
                        );
                        seen.kind == Kind::Dir && listed.is_empty() && unreadable.is_empty()
                    }
                };
                if !goes {
                    found.spelling.push(path.to_string());
                    continue;
                }
                None
            }
            Look::Linked(link) => {
                // a link the move itself removes (a link that becomes a folder) goes first, as a file above does: its
                // own job judges it, and the removal takes only the link, never what it points to
                if change.new.is_some() && removed_only.contains(link.as_str()) {
                    None
                } else {
                    found.linked.push(path.to_string());
                    continue;
                }
            }
            // nothing is there to go, and the entry gets the bit
            Look::FileAbove(_) if may_stay(path) => continue,
            Look::FileAbove(file) => {
                // a file where a folder is needed: fine when the move removes that file (rule 2 judges it). A tracked file or
                // a submodule that was in the folder has changed for Git, also when the move removes it. But where the folder is to
                // become that very file, Git names the file, and so its own job judges it (a try that stopped may have written it)
                let becomes_it = change.new.is_none()
                    && change.old.is_some_and(|(_, mode)| mode != GITLINK)
                    && added_files.contains(file.as_str());
                if change.old.is_some() && !becomes_it {
                    found.modified.push(path.to_string());
                    continue;
                }
                if !becomes_it && !removed.contains(file.as_str()) {
                    found.unknown.push(file);
                    continue;
                }
                // the file goes first (its own job); this write waits for it, so what is there now is nothing
                None
            }
            Look::Unreadable(name) => {
                found.unreadable.push(name);
                continue;
            }
        };
        let Some(seen) = seen else {
            // (a submodule's folder that is not there leaves nothing to remove)
            if change.old.is_some_and(|(_, mode)| mode != GITLINK)
                && change.new.is_none()
                && folders_arriving.contains(path)
                && !taken_by_an_earlier_try(path)
            {
                found.gone_swap.push(path.to_string());
            }
            // a file that is missing from the disk and changes kind (file, link): the old entry cannot be replaced
            if let (Some((_, was)), Some((_, will))) = (change.old, change.new)
                && was & 0o170000 != will & 0o170000
                && !taken_by_an_earlier_try(path)
            {
                found.gone_swap.push(path.to_string());
            }
            // removal of something that is not there needs nothing; a write needs the job
            if change.new.is_some() || change.old.is_some() {
                jobs.push(Job {
                    path: path.to_string(),
                    old: change.old,
                    new: change.new,
                    seen: writer::MISSING,
                    plan: None,
                    already: false,
                    lfs: None,
                    size: 0,
                });
            }
            continue;
        };
        let is_dir = seen.kind == Kind::Dir;

        // rule 2: removed or replaced
        if let Some((_, old_mode)) = change.old {
            // the index must hold what the branch being left has: a staged deletion or change is somebody's work
            if staged != change.old {
                found.modified.push(path.to_string());
                continue;
            }
            if old_mode == GITLINK {
                // a submodule's folder: only an empty one, or one the target's entry takes over, goes (see the caller's
                // own check of removed submodules); nothing else to judge here
                if change.new.is_some_and(|(_, mode)| mode != GITLINK) && is_dir {
                    let mut inside = Vec::new();
                    uncovered_below(
                        &workdir.join(path),
                        path,
                        &removed,
                        &mut inside,
                        &mut found.unreadable,
                        (&stale, composes),
                    );
                    found.untracked.extend(inside.into_iter().map(|(p, _)| p));
                }
                jobs.push(Job {
                    path: path.to_string(),
                    old: change.old,
                    new: change.new,
                    seen,
                    plan: None,
                    already: false,
                    lfs: None,
                    size: 0,
                });
                continue;
            }
            if is_dir {
                if may_stay(path) {
                    kept.push(path.to_string());
                } else {
                    found.shape.push(format!("{path} (a folder is there)"));
                }
                continue;
            }
            jobs.push(Job {
                path: path.to_string(),
                old: change.old,
                new: change.new,
                seen,
                plan: None,
                already: false,
                lfs: None,
                size: 0,
            });
            to_check.push(jobs.len() - 1);
            continue;
        }

        // rules 3 and 4: added
        let Some((new_id, new_mode)) = change.new else { continue };
        if is_dir {
            if new_mode == GITLINK {
                // a folder where a submodule goes: the repository the entry names, or one that is empty once the move
                // has removed its own files. Git goes on over anything else in it; what is not tracked would then be
                // in the submodule's folder, where no status shows it
                let inside = workdir.join(path);
                if !names_commit(&inside, new_id) {
                    if std::fs::symlink_metadata(inside.join(".git")).is_ok() {
                        found.in_submodule.push(format!("{path} (a repository)"));
                    } else {
                        let mut listed = Vec::new();
                        uncovered_below(
                            &inside,
                            path,
                            &removed,
                            &mut listed,
                            &mut found.unreadable,
                            (&stale, composes),
                        );
                        found.in_submodule.extend(listed.into_iter().map(|(p, _)| p));
                    }
                }
            } else if std::fs::symlink_metadata(workdir.join(path).join(".git")).is_ok() {
                // an untracked folder that is a repository of its own: somebody's work, listed as the folder
                found.untracked_dirs.push(path.to_string());
            } else {
                let mut listed = Vec::new();
                uncovered_below(
                    &workdir.join(path),
                    path,
                    &removed,
                    &mut listed,
                    &mut found.unreadable,
                    (&stale, composes),
                );
                let mut loose = Vec::new();
                for (listed_path, repository) in listed {
                    // an embedded repository is somebody's work whatever an ignore rule says
                    if repository {
                        found.untracked.push(listed_path);
                    } else {
                        loose.push(listed_path);
                    }
                }
                if !loose.is_empty() {
                    found.folders_unknown.push((path.to_string(), loose));
                }
            }
            jobs.push(Job {
                path: path.to_string(),
                old: None,
                new: change.new,
                seen,
                plan: None,
                already: false,
                lfs: None,
                size: 0,
            });
        } else if staged.is_none() {
            // something untracked is there: only an earlier attempt of this very move may have put it there
            if record.get(path) == Some(&(new_id, new_mode)) {
                jobs.push(Job {
                    path: path.to_string(),
                    old: None,
                    new: change.new,
                    seen,
                    plan: None,
                    already: false,
                    lfs: None,
                    size: 0,
                });
                maybe_done.push(jobs.len() - 1);
            } else if let Some(old_spelling) = settings
                .ignorecase
                .then(|| {
                    changes.iter().find(|other| {
                        other.new.is_none()
                            && other.old.is_some()
                            && other.path != path
                            && other.path.eq_ignore_ascii_case(path)
                    })
                })
                .flatten()
            {
                // the branch renames a file in capitals only, and the disk already has it spelled the new way: Git
                // switches, and so could this engine, but it is not done yet: said as what it is, not as "untracked"
                found.case_rename.push(format!("{path} (renamed from {})", old_spelling.path));
            } else if border.is_some() {
                jobs.push(Job {
                    path: path.to_string(),
                    old: None,
                    new: change.new,
                    seen,
                    plan: None,
                    already: false,
                    lfs: None,
                    size: 0,
                });
                in_the_way.push(jobs.len() - 1);
            } else {
                found.unknown.push(path.to_string());
            }
        } else {
            // tracked in the index with something else than the target's entry: the staged-change guard's business
            found.modified.push(path.to_string());
        }
    }
    super::marks::mark("proof: names looked at");
    #[cfg(test)]
    if let Some(hook) = change_time_tests::AFTER_THE_LOOK.take() {
        hook();
    }
    found.unreadable.extend(std::mem::take(&mut disk.unreadable));
    if found.has_limits() {
        return Err(refusal(operation, &request.wording, workdir, found));
    }

    // the plans: how each file the move writes is converted, by the rules of the target (the index the move builds
    // first, then the working file), and how each file it replaces is compared, by the rules the files have now
    let written_order =
        if request.wording.working_file_attributes_first { ReadOrder::FileThenIndex } else { ReadOrder::IndexThenFile };
    // (all the rules of one proof are of the same moment)
    let rules = |order| FilterCheck::with_settings(request.git, repo, &config, operation, order);
    let written = rules(written_order)?;
    let mut leaving = rules(ReadOrder::FileThenIndex)?;
    let after = IndexView::after_switch(repo, index, request.changes);
    let own_index = IndexView::new(repo, index);
    let now: &dyn IndexBlobs = attributes.unwrap_or(&own_index);
    let written_view: &dyn IndexBlobs = attributes.unwrap_or(&after);
    // `git checkout` unlinks a file before it reads the attributes of it: where the file written is a `.gitattributes`
    // itself, its own working copy is read as absent and the index decides (stage 0, else 2, else no rules); every other
    // `.gitattributes` is read working-file-first, as `git add` reads it
    let own_attributes = match attributes {
        Some(_) if request.wording.working_file_attributes_first => {
            let own: Vec<String> = changes
                .iter()
                .filter(|change| change.path == ".gitattributes" || change.path.ends_with("/.gitattributes"))
                .map(|change| change.path.clone())
                .collect();
            // the file replaced is compared by the same rules, so that it and the entry recorded for it agree
            leaving = leaving.unlinked(own.clone());
            Some(rules(ReadOrder::FileThenIndex)?.unlinked(own))
        }
        _ => None,
    };
    // (`filter=lfs` with another program behind it is a filter like any other: refused below)
    let lfs_is_ours = crate::lfs::settings::foreign(&config).is_none();
    let mut unconverted: Vec<String> = Vec::new();
    // the files Git LFS writes (places in `jobs`)
    let mut written_lfs: Vec<usize> = Vec::new();
    for (at, job) in jobs.iter_mut().enumerate() {
        if let Some((_, mode)) = job.new
            && mode & 0o170000 == 0o100000
        {
            let resolved = match &own_attributes {
                Some(own) => own.resolve(&job.path, written_view),
                None => written.resolve(&job.path, written_view),
            }
            .map_err(|d| guards::undecided(operation, &d))?;
            let (resolved, lfs) = worktree_lfs::without_lfs(resolved, lfs_is_ours);
            match converter.plan(&resolved) {
                Ok(plan) => job.plan = Some(plan),
                Err(_) => unconverted.push(job.path.clone()),
            }
            if lfs {
                written_lfs.push(at);
            }
        }
    }
    if !unconverted.is_empty() {
        guards::refuse_named(operation, &unconverted)?;
    }

    super::marks::mark("proof: conversions known");
    // rule 2: the files that are replaced or removed show unchanged (stat first, content when the stat is not enough)
    let index_time = std::fs::metadata(git_dir.join("index"))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64);
    let candidates: Vec<(usize, Entry)> = to_check
        .iter()
        .filter_map(|&at| {
            let entry = checkout_guards::exact_entry(index, &jobs[at].path)?;
            Some((at, Entry::of(&entry)))
        })
        .collect();
    let stop = AtomicBool::new(false);
    let asked_from = if pointers.is_some() { 0 } else { blobs_asked_from() };
    let mut stats = parallel_with(&candidates, &stop, Vec::new, |buffer, (at, entry)| {
        let path = jobs[*at].path.as_str();
        let look = looked_at.get(path).and_then(|(meta, _)| meta.as_ref());
        // (stored just now by an abort, and nobody has written to it since: see `Taken`)
        let taken = taken.zip(look).filter(|(taken, look)| taken.has(path, entry.id, look));
        let checked = stat_check(
            &workdir.join(path),
            look,
            entry,
            &jobs[*at].seen,
            settings.filemode,
            settings.symlinks,
            taken.and_then(|(taken, look)| taken.second_of_the_lock(look)).unwrap_or(index_time),
        );
        // Marked assume-unchanged or skip-worktree: stat data that differ make it changed, whatever it holds, so the
        // move is refused before it can write over the file, as `git checkout` refuses it (test
        // `generated_assume_unchanged_and_skip_worktree_files_are_judged_like_git_does`)
        let stat = if entry.not_looked_at() && matches!(checked, Stat::Differs) { Stat::Changed } else { checked };
        // The same size and times say that Git takes it for unchanged, not that its content is anywhere else. Nothing in the
        // repository tells for certain that no file has a content of Git LFS: its folder, its setting and the rule can be gone
        // (tests/native_lfs_switch.rs, `the_only_copy_is_stored_also_when_nothing_else_tells_of_git_lfs`)
        let in_git = match stat {
            Stat::Same if entry.mode != SYMLINK && taken.is_none() => {
                let is_read_now = u64::from(entry.size) < asked_from;
                is_read_now.then(|| holds_its_blob(&workdir.join(path), entry, buffer))
            }
            _ => Some(true),
        };
        (stat, in_git)
    });
    let unsettled: Vec<usize> =
        (0..candidates.len()).filter(|&at| matches!(stats[at], Some((Stat::Same, None)))).collect();
    if !unsettled.is_empty() {
        let known = match pointers {
            Some(pointers) => pointers(),
            None => {
                let ids: Vec<Oid> = unsettled.iter().map(|&at| candidates[at].1.id).collect();
                Some(worktree_lfs::may_be_pointers(repo, &ids, &stop))
            }
        };
        let may_be_one = |id: &Oid| known.as_ref().is_none_or(|known| known.contains(id));
        let unread: Vec<usize> = unsettled.into_iter().filter(|&at| may_be_one(&candidates[at].1.id)).collect();
        let read = parallel_with(&unread, &stop, Vec::new, |buffer, &at| {
            let (job, entry) = &candidates[at];
            holds_its_blob(&workdir.join(&jobs[*job].path), entry, buffer)
        });
        for (at, holds) in unread.into_iter().zip(read) {
            if let Some((_, in_git)) = &mut stats[at] {
                *in_git = Some(holds.unwrap_or(false));
            }
        }
    }
    let odb = repo.odb().map_err(|e| super::fatal(&e))?;
    let mut hashed: Vec<(usize, Entry, Plan)> = Vec::new();
    // files that Git LFS compares with a pointer; a content that goes has to be in the store
    let mut hashed_lfs: Vec<(usize, Entry, Plan)> = Vec::new();
    for ((at, entry), stat) in candidates.iter().zip(stats) {
        match stat {
            Some((Stat::Same, in_git)) => {
                // (None: its blob was asked for already, and is none)
                if in_git == Some(false) && worktree_lfs::is_pointer(&odb, entry.id) {
                    let resolved =
                        leaving.resolve(&jobs[*at].path, now).map_err(|d| guards::undecided(operation, &d))?;
                    let plan = converter.plan(&worktree_lfs::without_lfs(resolved, lfs_is_ours).0);
                    let plan = plan.unwrap_or(Plan::UNTOUCHED);
                    hashed_lfs.push((*at, entry.clone(), plan));
                }
            }
            Some((Stat::Changed, _)) | None => found.modified.push(jobs[*at].path.clone()),
            Some((Stat::Differs | Stat::Racy, _)) => {
                let mut lfs = false;
                let plan = if entry.mode == SYMLINK {
                    Plan::UNTOUCHED
                } else {
                    let resolved =
                        leaving.resolve(&jobs[*at].path, now).map_err(|d| guards::undecided(operation, &d))?;
                    let (resolved, is_lfs) = worktree_lfs::without_lfs(resolved, lfs_is_ours);
                    lfs = is_lfs;
                    converter.plan(&resolved).map_err(|_| {
                        unsupported_error(
                            operation.to_string(),
                            format!("{} names a filter; nothing was changed", jobs[*at].path),
                        )
                    })?
                };
                (if lfs { &mut hashed_lfs } else { &mut hashed }).push((*at, entry.clone(), plan));
            }
        }
    }
    let objects = super::Objects::of(repo);
    let own = || objects.open().ok();
    let verdicts = writer::parallel_lent(
        hashed.iter().map(|(_, entry, _)| u64::from(entry.size)).sum(),
        &hashed,
        &stop,
        Some(repo.odb().ok()),
        own,
        |odb, (at, entry, plan)| {
            let Some(odb) = odb.as_ref() else {
                return Err("the objects could not be opened".to_string());
            };
            content_id(odb, &converter, workdir, &jobs[*at].path, entry, *plan, settings.symlinks)
                .map(|id| id == entry.id)
        },
        &|| {},
        1,
    );
    for ((at, _, _), verdict) in hashed.iter().zip(verdicts) {
        match verdict {
            Some(Ok(true)) => {}
            Some(Ok(false)) => found.modified.push(jobs[*at].path.clone()),
            Some(Err(reason)) if reason == CHANGED_UNREAD => found.modified.push(jobs[*at].path.clone()),
            Some(Err(reason)) if reason == DENIED => found.unread.push(jobs[*at].path.clone()),
            Some(Err(reason)) => {
                found.shape.push(format!("{} (its state could not be read: {reason})", jobs[*at].path));
            }
            None => {}
        }
    }
    let states = writer::parallel_lent(
        hashed_lfs.iter().map(|(_, entry, _)| u64::from(entry.size)).sum(),
        &hashed_lfs,
        &stop,
        Some(repo.odb().ok()),
        own,
        |odb, (at, entry, plan)| match odb.as_ref() {
            Some(odb) => {
                worktree_lfs::state(odb, &converter, &workdir.join(&jobs[*at].path), entry.id, *plan, &request.reading)
            }
            None => Err("the objects could not be opened".to_string()),
        },
        &|| {},
        1,
    );
    request.reading.check()?;
    let mut going: Vec<(usize, crate::lfs::pointer::Pointer)> = Vec::new();
    for ((at, _, _), state) in hashed_lfs.iter().zip(states) {
        match state {
            Some(Ok(State::Blob)) => {}
            Some(Ok(State::Content(pointer))) => going.push((*at, pointer)),
            Some(Ok(State::Changed)) | None => found.modified.push(jobs[*at].path.clone()),
            Some(Err(reason)) => {
                found.shape.push(format!("{} (its state could not be read: {reason})", jobs[*at].path));
            }
        }
    }
    // a changed file that an earlier attempt of this move wrote is accepted when it holds the target's content
    let lfs_paths: HashSet<String> = written_lfs.iter().map(|&at| jobs[at].path.clone()).collect();
    let is_written_lfs = |path: &str| lfs_paths.contains(path);
    let mut still_modified = Vec::new();
    let mut accepted: HashSet<String> = HashSet::new();
    let job_at: HashMap<&str, usize> = jobs.iter().enumerate().map(|(at, job)| (job.path.as_str(), at)).collect();
    // (one that was changed after it was written is the person's, on the text that this move brings: it stays)
    let mut edited: HashSet<String> = HashSet::new();
    let is_edited =
        |path: &str, new: Option<(Oid, u32)>| wrote.contains(path) && new.is_some() && record.get(path).copied() == new;
    let by_path: Vec<Option<&Job>> =
        found.modified.iter().map(|path| job_at.get(path.as_str()).map(|&at| &jobs[at])).collect();
    for (path, job) in std::mem::take(&mut found.modified).into_iter().zip(by_path) {
        let ok = job.is_some_and(|job| {
            job.new.is_some_and(|(id, mode)| {
                record.get(&path) == Some(&(id, mode)) && {
                    let plan = job.plan.unwrap_or(Plan::UNTOUCHED);
                    expected_bytes(&odb, &converter, plan, id, mode)
                        .is_some_and(|bytes| disk_holds(workdir, &path, &bytes, settings.symlinks, mode))
                        || (is_written_lfs(&path)
                            && worktree_lfs::holds(&odb, &converter, &workdir.join(&path), id, plan, &request.reading))
                }
            })
        });
        if ok {
            accepted.insert(path);
        } else if job.is_some_and(|job| is_edited(&path, job.new)) {
            accepted.insert(path.clone());
            edited.insert(path);
        } else {
            still_modified.push(path);
        }
    }
    found.modified = still_modified;
    for job in jobs.iter_mut() {
        if accepted.contains(&job.path) {
            job.already = true;
        }
    }
    // an untracked file of an earlier attempt: accepted only when it holds the target's content
    for at in maybe_done {
        let job = &jobs[at];
        let (id, mode) = job.new.expect("a target");
        let plan = job.plan.unwrap_or(Plan::UNTOUCHED);
        let same = expected_bytes(&odb, &converter, plan, id, mode)
            .is_some_and(|bytes| disk_holds(workdir, &job.path, &bytes, settings.symlinks, mode))
            || (is_written_lfs(&job.path)
                && worktree_lfs::holds(&odb, &converter, &workdir.join(&job.path), id, plan, &request.reading));
        if same || is_edited(&jobs[at].path, jobs[at].new) {
            jobs[at].already = true;
            if !same {
                edited.insert(jobs[at].path.clone());
            }
        } else {
            found.unknown.push(jobs[at].path.clone());
        }
    }
    // a file that a sparse checkout brings where one is: the same text stays and is told, an ignored file is replaced as
    // Git does, and any other is the person's
    let mut same: Vec<String> = Vec::new();
    let mut ignored: Vec<usize> = Vec::new();
    for at in in_the_way {
        let job = &jobs[at];
        let (id, mode) = job.new.expect("a target");
        let plan = job.plan.unwrap_or(Plan::UNTOUCHED);
        let holds_it = || {
            expected_bytes(&odb, &converter, plan, id, mode)
                .is_some_and(|bytes| disk_holds(workdir, &job.path, &bytes, settings.symlinks, mode))
                || (is_written_lfs(&job.path)
                    && worktree_lfs::holds(&odb, &converter, &workdir.join(&job.path), id, plan, &request.reading))
        };
        if mode != GITLINK && holds_it() {
            same.push(job.path.clone());
            jobs[at].already = true;
        } else if mode == GITLINK
            || !matches!(
                request.git.paths_ignored(request.location, &[job.path.as_str()]).as_slice(),
                [IgnoreAnswer::Ignored]
            )
        {
            found.unknown.push(job.path.clone());
        } else {
            ignored.push(at);
        }
    }
    // (ignored under this name, and tracked under another)
    let ignored: Vec<&str> = ignored.into_iter().map(|at| jobs[at].path.as_str()).collect();
    match crate::same_names::tracked_otherwise(repo, workdir, &ignored, index) {
        Ok(tracked) => found.spelling.extend(tracked.into_iter().map(|(path, _)| path)),
        Err(path) => found.spelling.push(path),
    }
    if border.is_some() {
        // changed files that only go because of the patterns stay
        let (stay, changed) = std::mem::take(&mut found.modified).into_iter().partition(|path| may_stay(path));
        found.modified = changed;
        kept.extend::<Vec<String>>(stay);
        let stays: HashSet<&str> = kept.iter().map(String::as_str).collect();
        // (`written_lfs` and `going` have places in `jobs`, which move up)
        let mut left = 0;
        let places: Vec<Option<usize>> = jobs
            .iter()
            .map(|job| {
                let goes_on = !stays.contains(job.path.as_str());
                left += usize::from(goes_on);
                goes_on.then(|| left - 1)
            })
            .collect();
        written_lfs = written_lfs.into_iter().filter_map(|at| places[at]).collect();
        going = going.into_iter().filter_map(|(at, pointer)| Some((places[at]?, pointer))).collect();
        jobs.retain(|job| !stays.contains(job.path.as_str()));
    }
    let notices = border.map_or_else(Vec::new, |border| border.notices(&kept, &same));
    request.reading.check()?;
    if !found.is_empty() {
        return Err(refusal_with_ignore(request, found));
    }
    // a staged file that the move does not name, and that would leave the index because a file and a folder cannot have one
    // name. Git's switch lets it go without a word
    if !index.is_empty() {
        let mut pushed_out = PushedOut::default();
        for change in changes.iter().filter(|change| change.new.is_some() && change.old.is_none()) {
            for entry in pushed_out.by(index, &change.path) {
                if !std::str::from_utf8(&entry.path).is_ok_and(|name| changing.contains(name)) {
                    found.staged_swap.push(String::from_utf8_lossy(&entry.path).into_owned());
                }
            }
        }
    }
    if !found.is_empty() {
        return Err(refusal(operation, &request.wording, workdir, found));
    }

    super::marks::mark("proof: files compared");
    // rule 7: everything the move needs is there, and every file it replaces or removes can be
    let mut absent: Vec<(String, Oid)> = Vec::new();
    let wanted: Vec<(usize, Oid)> = jobs
        .iter()
        .enumerate()
        .filter(|(_, job)| !job.already)
        .filter_map(|(at, job)| job.new.filter(|(_, mode)| *mode != GITLINK).map(|(id, _)| (at, id)))
        .collect();
    // the header answers both: the object is there, and how large it is (large files are written one at a time)
    let header = |odb: &git2::Odb<'_>, id: Oid| -> Header {
        if request.reading.is_cancelled() {
            stop.store(true, Ordering::Relaxed);
        }
        super::failpoint("move:object").map_err(|_| NotLooked)?;
        Ok(odb.read_header(id).ok().map(|(size, _)| size as u64))
    };
    // An object that is in no pack is a file to open, and several threads open many files sooner. One in a pack is found in less
    // time than threads cost. So this thread looks at block after block, and leaves the rest to them once a block took long.
    let mut headers: Vec<Option<Header>> = Vec::with_capacity(wanted.len());
    let mut is_slow = false;
    while headers.len() < wanted.len() && !is_slow && !stop.load(Ordering::Relaxed) {
        let begun = std::time::Instant::now();
        let block = &wanted[headers.len()..(headers.len() + OBJECTS_AT_ONCE).min(wanted.len())];
        headers.extend(block.iter().map(|(_, id)| Some(header(&odb, *id))));
        is_slow = begun.elapsed() >= SLOW_OBJECTS;
    }
    if headers.len() < wanted.len() {
        let look =
            |odb: &mut Option<git2::Odb<'_>>, (_, id): &(usize, Oid)| header(odb.as_ref().ok_or(NotLooked)?, *id);
        let rest = &wanted[headers.len()..];
        headers.extend(writer::parallel_lent(0, rest, &stop, Some(repo.odb().ok()), own, look, &|| {}, 64));
    }
    request.reading.check()?;
    for ((at, id), header) in wanted.iter().zip(headers) {
        match header {
            Some(Ok(Some(size))) => jobs[*at].size = size,
            Some(Ok(None)) => absent.push((jobs[*at].path.clone(), *id)),
            Some(Err(NotLooked)) | None => {
                return Err(crate::errors::unreadable_error(
                    operation,
                    format!("the object of {} could not be looked at; nothing was changed", jobs[*at].path),
                ));
            }
        }
    }
    if let Some((why, paths)) = why_absent(repo, absent) {
        return Err(crate::errors::unreadable_error(operation, format!("{why}: {paths}; nothing was changed")));
    }
    // (only Windows lets another program's open file stand in the way: see `can_replace`)
    let replaceable: Vec<&Job> = jobs
        .iter()
        .filter(|_| cfg!(windows))
        .filter(|job| matches!(job.seen.kind, Kind::File | Kind::Link) && !job.already)
        .collect();
    // the look's open answered it for most files (delete access given, or refused for sharing); the others are asked now
    let answers =
        parallel(&replaceable, &stop, |job| match looked_at.get(job.path.as_str()).map(|(_, replace)| *replace) {
            Some(Replace::Can) => Ok(()),
            Some(Replace::Held) => Err(writer::HELD_OPEN.to_string()),
            Some(Replace::Ask) | None => can_replace(&workdir.join(&job.path)),
        });
    let mut held: Vec<String> = Vec::new();
    let mut blocked: Vec<String> = Vec::new();
    for (job, answer) in replaceable.iter().zip(answers) {
        match answer {
            Some(Err(reason)) if reason == writer::HELD_OPEN => held.push(format!("{} ({reason})", job.path)),
            Some(Err(reason)) => blocked.push(format!("{} ({reason})", job.path)),
            _ => {}
        }
    }
    if !blocked.is_empty() {
        return Err(unsupported_error(
            operation.to_string(),
            format!("{}: {}; nothing was changed", BLOCKED, shown(&blocked)),
        ));
    }
    if !held.is_empty() {
        return Err(unsupported_error(
            operation.to_string(),
            format!(
                "{}: {}; nothing was changed. Close the program that has it open and try again",
                HELD,
                shown(&held)
            ),
        ));
    }

    super::marks::mark("proof: objects found");
    // Git LFS last: its contents are read, and those that only a file that goes has are put into the store
    if !written_lfs.is_empty() || !going.is_empty() {
        worktree_lfs::settle(
            request.git,
            repo,
            &converter,
            operation,
            &mut jobs,
            &written_lfs,
            &going,
            &request.reading,
        )?;
    }

    let prints = changes
        .iter()
        .map(|change| {
            (change.path.clone(), checkout_guards::exact_entry(index, &change.path).map(|entry| print_of(&entry)))
        })
        .collect();
    Ok(Token(Prepared {
        workdir: workdir.to_path_buf(),
        git_dir,
        objects,
        settings,
        converter,
        jobs,
        prints,
        stale_temps: stale.into_iter().collect(),
        during: request.wording.during,
        root_identity: super::lock_owner::file_identity(workdir),
        first_checkout: false,
        cancel: request.reading.cancel().clone(),
        leaves_the_index: false,
        notices,
        operation: operation.to_string(),
        told: writer::Told::Other,
        outside: Vec::new(),
        edited,
        keeps_emptied_folders: false,
        digests: HashMap::new(),
    }))
}

/// The names of a move that `repo`'s settings and this system forbid (rule 6): each with the reason.
fn forbidden_names(repo: &Repository, changes: &[Change]) -> Vec<(String, &'static str)> {
    // `core.protectNTFS` and `core.protectHFS` as Git reads them, over each system's default
    let protect = repo
        .config()
        .map(|config| path_rules::Protect::from_config(&config, System::here()))
        .unwrap_or(path_rules::Protect::default_for(System::here()));
    let problem = |change: &Change| {
        [change.old, change.new]
            .into_iter()
            .flatten()
            .find_map(|side| path_rules::refuse_path_with(&change.path, side.1, System::here(), protect))
    };
    changes.iter().filter_map(|change| Some((change.path.clone(), problem(change)?))).collect()
}

/// Whether the writer's own lock refuses a name of `changes` while Git's rules, as the configuration has them, let every
/// name through (`core.protectNTFS` is off).
pub(crate) fn only_the_writer_refuses(repo: &Repository, changes: &[Change]) -> bool {
    let locked = |change: &Change| {
        path_rules::alias_problem(&change.path).is_some() || !path_rules::only_plain_components(&change.path)
    };
    changes.iter().any(locked) && forbidden_names(repo, changes).is_empty()
}

/// Whether a name of `changes` is Git's own folder on Windows, by any of its spellings there (`GIT~1` is the short name
/// of `.git`). No route of a clone's files writes such a tree, whatever `core.protectNTFS` says: Git cannot either.
pub(crate) fn names_gits_folder_on_windows(changes: &[Change]) -> bool {
    cfg!(windows) && changes.iter().any(|change| change.path.split(['/', '\\']).any(path_rules::is_dot_git_anywhere))
}

/// The paths of the move that Windows cannot create in `workdir` (`core.longpaths` is not on).
fn too_long(workdir: &Path, config: &git2::Config, changes: &[Change]) -> Vec<String> {
    let longpaths = config.get_bool("core.longpaths").unwrap_or(false);
    let base = workdir.to_string_lossy();
    let base_len = base.trim_end_matches(['/', '\\']).encode_utf16().count();
    changes
        .iter()
        .filter(|c| matches!(c.new, Some((_, mode)) if mode != GITLINK))
        .filter(|c| path_rules::too_long_for(base_len, &c.path, System::here(), longpaths))
        .map(|c| c.path.clone())
        .collect()
}

/// What [`prove_first_checkout`] answers.
pub(crate) struct FirstCheckout {
    pub token: Token,
    /// Files that name a filter or an encoding: written as they are stored. The path, the attribute and its value.
    pub stored: Vec<(String, &'static str, String)>,
    /// Files whose conversion could not be decided, each with the reason: written as they are stored.
    pub undecided: Vec<String>,
}

/// What a tree has at a path: the id and the mode.
type EntryAt<'a> = Box<dyn Fn(&str) -> Option<(Oid, u32)> + 'a>;

/// The `.gitattributes` files of the tree that a first checkout writes, or that a switch goes to, as Git's checkout reads them:
/// from the index, by their exact names. Git doesn't look at the mode there, so the target of a link of that name is read as
/// its rules; a submodule has none. What is on the disk is not read.
pub(crate) struct TreeRules<'a> {
    repo: &'a Repository,
    entry: EntryAt<'a>,
}

impl<'a> TreeRules<'a> {
    pub(crate) fn of_tree(repo: &'a Repository, tree: &'a git2::Tree<'_>) -> TreeRules<'a> {
        let entry = |path: &str| {
            let found = tree.get_path(Path::new(path)).ok()?;
            Some((found.id(), found.filemode().cast_unsigned()))
        };
        TreeRules { repo, entry: Box::new(entry) }
    }
}

impl IndexBlobs for TreeRules<'_> {
    fn attribute_blob(&self, path: &str) -> Result<IndexBlob, Decline> {
        match (self.entry)(path) {
            None => Ok(IndexBlob::Removed),
            Some((_, mode)) if mode == GITLINK => Ok(IndexBlob::Removed),
            Some((id, _)) => {
                let small = self.repo.odb().and_then(|odb| odb.read_header(id)).is_ok_and(|(size, kind)| {
                    kind == git2::ObjectType::Blob && size as u64 <= crate::native::SMALL_WORKING_FILE_LIMIT
                });
                let blob = small.then(|| self.repo.find_blob(id).ok()).flatten();
                blob.map(|blob| IndexBlob::Regular(blob.content().to_vec()))
                    .ok_or_else(|| Decline::new(format!("{path} could not be read or is large")))
            }
        }
    }
}

/// The proof of a first checkout, a clone's or a new worktree's: `changes` adds every file of HEAD's tree to the working folder of `repo`, which
/// holds nothing but `.git` and has no index yet (`index` is the locked, empty copy). There is nothing of the user's to
/// lose, so no path is looked at and nothing is compared; what comes from the server is checked as for any move: every
/// name, before the first file is written, and every object. What Git converts and this engine does not is no reason to
/// refuse a clone: the file is written as stored, and the answer names it (a caller that refuses it asks before). With `lfs`
/// a Git LFS file gets its content, and one whose content is not here refuses; without, it is one of those as well.
/// `left_out`: files of the tree that a sparse checkout does not write. Their names are checked too, since the index gets
/// them, and an attribute file among them has its say about the others, as with Git.
pub(crate) fn prove_first_checkout(
    git: &Git,
    repo: &Repository,
    index: &Index,
    (changes, left_out): (&[Change], &[Change]),
    operation: &str,
    during: &'static str,
    lfs: Option<&Reading>,
) -> Result<FirstCheckout> {
    const NOTHING: &str = "no file was written";
    let workdir = repo
        .workdir()
        .ok_or_else(|| git_error(format!("fatal: the repository has no working folder; {NOTHING}"), 128))?;
    let mut named = forbidden_names(repo, changes);
    named.extend(forbidden_names(repo, left_out));
    if !named.is_empty() {
        let mut text = String::new();
        for (path, problem) in named.iter().take(5) {
            text.push_str(&format!("error: invalid path '{}' ({problem})\n", path.escape_debug()));
        }
        if named.len() > 5 {
            text.push_str(&format!("and {} more\n", named.len() - 5));
        }
        return Err(git_error(format!("{text}fatal: unable to checkout working tree; {NOTHING}"), 128));
    }
    // The writer's own lock, which no setting turns off (a name that is another file's on this system): said here, by
    // name, since the writer would stop at it.
    let aliases: Vec<String> = changes
        .iter()
        .filter_map(|change| {
            let problem = path_rules::alias_problem(&change.path)
                .or_else(|| (!path_rules::only_plain_components(&change.path)).then_some("not a plain name"))?;
            Some(format!("{} ({problem})", change.path.escape_debug()))
        })
        .collect();
    if !aliases.is_empty() {
        return Err(git_error(
            format!(
                "error: {} cannot be written safely, whatever core.protectNTFS says; {NOTHING}. Git writes such names \
                 when that setting is off",
                shown(&aliases)
            ),
            128,
        ));
    }
    let config = repo.config().and_then(|mut c| c.snapshot()).map_err(|e| super::fatal(&e))?;
    let long = too_long(workdir, &config, changes);
    if !long.is_empty() {
        return Err(git_error(
            format!("error: {TOO_LONG}: {}; {NOTHING}. Git needs core.longpaths for these as well", shown(&long)),
            128,
        ));
    }
    let root_identity = super::lock_owner::file_identity(workdir);
    let mut others: Vec<String> = Vec::new();
    for entry in std::fs::read_dir(workdir)? {
        let name = entry?.file_name();
        if name != ".git" {
            others.push(name.to_string_lossy().into_owned());
        }
    }
    if !others.is_empty() || !index.is_empty() {
        others.sort();
        let what = if others.is_empty() { "its index has entries".to_string() } else { shown(&others) };
        return Err(git_error(
            format!("fatal: another program put something in the new folder ({what}); {NOTHING}"),
            128,
        ));
    }

    // Every file is written once, with the bytes Git gives it by the rules of the tree being written.
    let mut stored = Vec::new();
    let mut undecided = Vec::new();
    let converter = Converter::from_config(&config);
    let attributes =
        FilterCheck::new(git, repo, operation, ReadOrder::IndexThenFile).map_err(|error| error.to_string());
    let files: HashMap<&str, (Oid, u32)> = changes
        .iter()
        .chain(left_out)
        .filter(|change| change.path == ".gitattributes" || change.path.ends_with("/.gitattributes"))
        .filter_map(|change| Some((change.path.as_str(), change.new?)))
        .collect();
    let rules = TreeRules { repo, entry: Box::new(|path| files.get(path).copied()) };
    let odb = repo.odb().map_err(|e| super::fatal(&e))?;
    let mut absent: Vec<(String, Oid)> = Vec::new();
    let lfs_is_ours = lfs.is_some() && crate::lfs::settings::foreign(&config).is_none();
    let mut written_lfs: Vec<usize> = Vec::new();
    let mut jobs: Vec<Job> = Vec::with_capacity(changes.len());
    for change in changes {
        let Some((id, mode)) = change.new else { continue };
        let mut plan = None;
        if mode & 0o170000 == 0o100000 {
            let planned = match (&converter, &attributes) {
                (Err(reason), _) | (_, Err(reason)) => Err(reason.clone()),
                (Ok(converter), Ok(attributes)) => attributes
                    .resolve(&change.path, &rules)
                    .map(|resolved| {
                        let (resolved, is_lfs) = worktree_lfs::without_lfs(resolved, lfs_is_ours);
                        if is_lfs {
                            written_lfs.push(jobs.len());
                        }
                        converter.plan(&resolved)
                    })
                    .map_err(|decline| decline.to_string()),
            };
            match planned {
                Ok(Ok(found)) => plan = Some(found),
                Ok(Err(unconverted)) => {
                    stored.push((change.path.clone(), unconverted.attribute, unconverted.value));
                }
                Err(reason) => undecided.push(format!("{}: {reason}", change.path)),
            }
        }
        let mut size = 0;
        if mode != GITLINK {
            // the object is there, and how large it is (large files are written one at a time)
            match odb.read_header(id) {
                Ok((found, _)) => size = found as u64,
                Err(_) => absent.push((change.path.clone(), id)),
            }
        }
        jobs.push(Job {
            path: change.path.clone(),
            old: None,
            new: change.new,
            seen: writer::MISSING,
            plan,
            size,
            already: false,
            lfs: None,
        });
    }
    if let Some((why, paths)) = why_absent(repo, absent) {
        return Err(git_error(format!("fatal: {why}: {paths}; {NOTHING}"), 128));
    }
    // (with settings Git refuses no file has a plan, so the converter of an empty configuration converts nothing)
    let converter = match converter {
        Ok(converter) => converter,
        Err(_) => git2::Config::new()
            .map_err(|e| super::fatal(&e))
            .and_then(|empty| Converter::from_config(&empty).map_err(|reason| git_error(reason, 128)))?,
    };
    if let Some(reading) = lfs
        && !written_lfs.is_empty()
    {
        worktree_lfs::settle(git, repo, &converter, operation, &mut jobs, &written_lfs, &[], reading)?;
    }
    let token = Token(Prepared {
        workdir: workdir.to_path_buf(),
        git_dir: repo.path().to_path_buf(),
        objects: super::Objects::of(repo),
        settings: Settings::of(&config),
        converter,
        jobs,
        prints: changes.iter().map(|change| (change.path.clone(), None)).collect(),
        stale_temps: Vec::new(),
        during,
        root_identity,
        first_checkout: true,
        cancel: lfs.map(|reading| reading.cancel().clone()).unwrap_or_default(),
        leaves_the_index: false,
        notices: Vec::new(),
        operation: operation.to_string(),
        told: writer::Told::Other,
        outside: Vec::new(),
        edited: HashSet::new(),
        keeps_emptied_folders: false,
        digests: HashMap::new(),
    });
    Ok(FirstCheckout { token, stored, undecided })
}

fn shown(paths: &[String]) -> String {
    let first: Vec<&str> = paths.iter().take(5).map(String::as_str).collect();
    format!("{}{}", first.join(", "), if paths.len() > 5 { ", ..." } else { "" })
}

fn refusal_with_ignore(request: &MoveRequest<'_>, mut found: Found) -> anyhow::Error {
    // Ignored against untracked is the ignore reader's answer (Git's own rules), used for the wording only: both
    // refuse. A path it cannot judge counts as ignored, the refusal that says this engine does not do it.
    if !found.unknown.is_empty() {
        let unknown = std::mem::take(&mut found.unknown);
        let asked: Vec<&str> = unknown.iter().map(String::as_str).collect();
        let answers = request.git.paths_ignored(request.location, &asked);
        for (path, answer) in unknown.into_iter().zip(answers) {
            match answer {
                IgnoreAnswer::NotIgnored => found.untracked.push(path),
                IgnoreAnswer::Ignored => found.ignored.push(path),
                IgnoreAnswer::CannotTell(_) => found.undecided.push(path),
            }
        }
    }
    if !found.folders_unknown.is_empty() {
        let folders = std::mem::take(&mut found.folders_unknown);
        let all: Vec<&str> = folders.iter().flat_map(|(_, files)| files.iter().map(String::as_str)).collect();
        let mut answers = request.git.paths_ignored(request.location, &all).into_iter();
        for (folder, files) in folders {
            let answers: Vec<IgnoreAnswer> = answers.by_ref().take(files.len()).collect();
            if answers.iter().any(|a| matches!(a, IgnoreAnswer::NotIgnored)) {
                found.untracked_dirs.push(folder);
            } else if answers.iter().any(|a| matches!(a, IgnoreAnswer::CannotTell(_))) {
                found.undecided.extend(files);
            } else {
                found.ignored.extend(files);
            }
        }
    }
    let workdir = request.location.worktree_path.as_deref().unwrap_or(&request.location.git_directory);
    refusal(request.operation, &request.wording, workdir, found)
}

fn refusal(operation: &str, wording: &Wording, workdir: &Path, found: Found) -> anyhow::Error {
    let mut reasons: Vec<String> = Vec::new();
    // each name once, in the order it was found
    let list = |what: &str, paths: &[String]| {
        let mut seen = HashSet::new();
        let unique: Vec<String> = paths.iter().filter(|p| seen.insert(p.as_str())).cloned().collect();
        format!("{what}: {}", shown(&unique))
    };
    if !found.spelling.is_empty() {
        reasons.push(list(SPELLING, &found.spelling));
    }
    if !found.case_rename.is_empty() {
        reasons.push(list(CASE_RENAME, &found.case_rename));
    }
    if !found.linked.is_empty() {
        reasons.push(list(LINKED, &found.linked));
    }
    if !found.bytes.is_empty() {
        reasons.push(list(BYTES, &found.bytes));
    }
    if !found.unreadable.is_empty() {
        reasons.push(list(UNREADABLE, &found.unreadable));
    }
    if !found.ignored.is_empty() {
        reasons.push(list(IGNORED, &found.ignored));
    }
    if !found.undecided.is_empty() {
        reasons.push(list(UNDECIDED, &found.undecided));
    }
    if !found.shape.is_empty() {
        reasons.push(list(SHAPE, &found.shape));
    }
    if !found.in_submodule.is_empty() {
        reasons.push(list(IN_SUBMODULE, &found.in_submodule));
    }
    if !found.swap.is_empty() {
        reasons.push(list(SWAP, &found.swap));
    }
    if !found.staged_swap.is_empty() {
        reasons.push(list(STAGED_SWAP, &found.staged_swap));
    }
    if !found.gone_swap.is_empty() {
        reasons.push(list(GONE_SWAP, &found.gone_swap));
    }
    if !reasons.is_empty() {
        let advice = if found.spelling.is_empty() { String::new() } else { format!(". {}", wording.spelling_advice) };
        return unsupported_error(
            operation.to_string(),
            format!("{}; nothing was changed{advice}", reasons.join("; ")),
        );
    }
    if !found.unread.is_empty() {
        // (the names stand in the sentence: the lists of Git's refusals are of files that are changed)
        let files = list(UNREAD, &found.unread);
        return git_error(
            format!("error: {files}. Allow your account to read it and try again.\nNothing was changed."),
            1,
        );
    }
    if wording.whole_folder {
        // `git worktree remove`: one sentence for local changes and untracked files alike, with the folder as Git
        // prints it (forward slashes)
        let folder = workdir.to_string_lossy().replace('\\', "/");
        return git_error(
            format!(
                "fatal: '{}' contains modified or untracked files, use --force to delete it\nNothing was deleted.",
                folder.trim_end_matches('/')
            ),
            128,
        );
    }
    // Git's lists, in its order: staged files and changed files (each with its own advice), the folders that would
    // lose untracked files, then the untracked files in the way; one "Aborting" at the end
    let (mut staged, mut modified) = (found.staged, found.modified);
    for list in [&mut staged, &mut modified] {
        list.sort();
        list.dedup();
    }
    let mut untracked = found.untracked;
    untracked.sort();
    untracked.dedup();
    let mut folders = found.untracked_dirs;
    folders.sort();
    folders.dedup();
    if folders.is_empty() && staged.is_empty() && modified.is_empty() {
        return untracked_overwritten(&untracked, wording);
    }
    let mut text = String::new();
    for paths in [&staged, &modified].into_iter().filter(|paths| !paths.is_empty()) {
        text.push_str(&format!(
            "error: Your local changes to the following files would be overwritten by {}:\n",
            wording.verb
        ));
        for path in paths {
            text.push_str(&format!("\t{path}\n"));
        }
        text.push_str(&format!("{}\n", wording.keep_advice));
    }
    if !folders.is_empty() {
        text.push_str("error: Updating the following directories would lose untracked files in them:\n");
        for folder in &folders {
            text.push_str(&format!("\t{folder}\n"));
        }
        if !untracked.is_empty() {
            text.push('\n');
        }
    }
    if !untracked.is_empty() {
        text.push_str(&format!(
            "error: The following untracked working tree files would be overwritten by {}:\n",
            wording.verb
        ));
        for path in &untracked {
            text.push_str(&format!("\t{path}\n"));
        }
        text.push_str(&format!("{}\n", wording.move_advice));
    } else if !folders.is_empty() {
        text.push('\n');
    }
    text.push_str("Aborting");
    git_error(text, 1)
}

#[cfg(test)]
mod small_content_tests {
    use super::*;

    #[test]
    fn only_a_file_that_is_small_itself_is_read() {
        let file = std::env::temp_dir().join(format!("sgd-small-{}", std::process::id()));
        let mut buffer = Vec::new();
        std::fs::write(&file, vec![7; SMALL as usize]).unwrap();
        assert_eq!(small_content(&file, &mut buffer), Some(SMALL as usize));
        // (without content: it takes no room)
        for length in [SMALL + 1, (1 << 32) + 1000] {
            std::fs::File::create(&file).unwrap().set_len(length).unwrap();
            assert_eq!(small_content(&file, &mut buffer), None, "{length}");
        }
        std::fs::remove_file(&file).unwrap();
    }

    /// One buffer for all of them, as a thread has it: nothing of the file before counts.
    #[test]
    fn a_file_is_its_blob_byte_for_byte_or_but_for_its_line_ends() {
        let file = std::env::temp_dir().join(format!("sgd-blob-{}", std::process::id()));
        let mut buffer = Vec::new();
        let cases: [(&[u8], &[u8], bool); 11] = [
            (b"one\ntwo\n", b"one\ntwo\n", true),
            (b"one\r\ntwo\r\n", b"one\ntwo\n", true),
            (b"one\r\ntwo\n", b"one\ntwo\n", true),
            (b"one\r\ntwo\r\n", b"one\r\ntwo\r\n", true),
            (b"one\ntwo\n", b"one\r\ntwo\r\n", false),
            (b"one\rtwo\r", b"onetwo", false),
            (b"one\r\r\n", b"one\n", false),
            (b"one", b"one\n", false),
            (b"", b"", true),
            (b"", b"one", false),
            (b"\r\n", b"\n", true),
        ];
        for format in [Format::Sha1, Format::Sha256] {
            for (at, (there, blob, wanted)) in cases.iter().enumerate() {
                std::fs::write(&file, there).unwrap();
                let id = format.hash(git2::ObjectType::Blob, blob).unwrap();
                let length = small_content(&file, &mut buffer).unwrap();
                let whole = is_blob(id, &mut buffer, length);
                assert_eq!(whole, there == blob, "{format:?} {at}");
                let size = there.len() as u32;
                let (mtime, ctime) = ((0, 0), (0, 0));
                let entry = Entry { id, mode: 0o100644, flags: 0, flags_extended: 0, size, mtime, ctime, ino: 0 };
                assert_eq!(holds_its_blob(&file, &entry, &mut buffer), *wanted, "{format:?} {at}");
            }
        }
        std::fs::remove_file(&file).unwrap();
    }
}

#[cfg(test)]
mod beside_tests {
    use super::*;
    use crate::index_tests::common::{self, Sandbox, run};
    use crate::lfs::only_here;
    use crate::native_write::Objects;

    /// How many files were read to compare them with their blobs, on all threads.
    pub(super) static READ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    #[test]
    fn a_proof_beside_a_look_at_every_blob_says_the_same_of_each_file() {
        crate::network_stage::in_own_process(
            "native_write::worktree_guard::beside_tests::a_proof_beside_a_look_at_every_blob_says_the_same_of_each_file",
            both_ways,
        );
    }

    fn pointer(oid: &str, size: usize) -> String {
        format!("version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize {size}\n")
    }

    fn both_ways() {
        let sandbox = Sandbox::new("beside");
        let repo = sandbox.init("repo");
        let write = |name: &str, bytes: &[u8]| drop(sandbox.write_bytes(&repo, name, bytes));
        let large = vec![b'x'; SMALL as usize + 1];
        write("large.big", &large);
        let small_one = pointer("5891b5b522d5df086d0ff0b110fbd9d21bb4fc7163af34d08286a2e846f6be03", 6); // (of "hello\n")
        let large_one = pointer(&crate::native_lfs::sha256(&repo.join("large.big"), &|| false).unwrap(), large.len());
        // (the name; whether it goes; whether its content is put into the store of Git LFS)
        let mut files = vec![
            ("plain.txt", true, false),
            ("line-ends.txt", true, false),
            ("large.txt", true, false),
            ("empty.txt", true, false),
            ("content.bin", true, true),
            ("large.big", true, true),
            ("pointer.bin", true, false),
            ("pointer-with-cr.bin", true, false),
            ("other-content.bin", false, false),
            ("assumed.txt", true, false),
            ("assumed-edited.txt", false, false),
            ("written-again.txt", true, false),
            ("pointer-again.bin", true, false),
            ("edited.txt", false, false),
            ("edited-content.bin", false, false),
            ("set-back.txt", false, false),
            ("gone.txt", true, false),
        ];
        for (name, ..) in files.iter().filter(|(name, ..)| name.ends_with(".txt")) {
            write(name, format!("{name}\n").as_bytes());
        }
        write("line-ends.txt", b"one\r\ntwo\r\n");
        write("large.txt", &large);
        write("empty.txt", b"");
        for (name, text) in
            [("content.bin", "hello\n"), ("edited-content.bin", "hello\n"), ("other-content.bin", "other\n")]
        {
            write(name, text.as_bytes());
        }
        write("pointer.bin", small_one.as_bytes());
        write("pointer-again.bin", small_one.as_bytes());
        write("pointer-with-cr.bin", small_one.replace('\n', "\r\n").as_bytes());
        let links = [("link", "plain.txt"), ("link-like-a-pointer", small_one.as_str())];
        let links = if cfg!(unix) { &links[..] } else { &[] };
        #[cfg(unix)]
        for (name, target) in links {
            std::os::unix::fs::symlink(target, repo.join(name)).unwrap();
        }
        files.extend(links.iter().map(|(name, _)| (*name, true, false)));
        // (rules that are gone afterwards: the files stay unchanged for Git)
        let rules = repo.join(".git/info/attributes");
        std::fs::create_dir_all(rules.parent().unwrap()).unwrap();
        std::fs::write(&rules, "*.bin filter=small\n*.big filter=large\nline-ends.txt text\n").unwrap();
        let small = format!("filter.small.clean=printf '{}'", small_one.replace('\n', "\\n"));
        let large = format!("filter.large.clean=printf '{}'", large_one.replace('\n', "\\n"));
        let git = |args: &[&str]| run(&repo, &[&["-c", &small, "-c", &large], args].concat());
        git(&["add", "."]);
        git(&["commit", "--quiet", "-m", "one"]);
        git(&["update-index", "--assume-unchanged", "assumed.txt", "assumed-edited.txt"]);
        std::thread::sleep(std::time::Duration::from_millis(1100));
        git(&["update-index", "-q", "--refresh", "--force-write-index"]);
        // (of a small object with a file of its own it is not asked whether it is a pointer: the working file is read)
        git(&["gc", "--quiet"]);
        std::fs::remove_file(&rules).unwrap();
        let modified = std::fs::metadata(repo.join("set-back.txt")).unwrap().modified().unwrap();
        for (name, text) in [
            ("assumed-edited.txt", "own text\n"),
            ("written-again.txt", "written-again.txt\n"),
            ("pointer-again.bin", &small_one),
            ("edited.txt", "own text\n"),
            ("edited-content.bin", "own text\n"),
            ("set-back.txt", "SET-BACK.txt\n"),
        ] {
            write(name, text.as_bytes());
        }
        std::fs::File::options().write(true).open(repo.join("set-back.txt")).unwrap().set_modified(modified).unwrap();
        std::fs::remove_file(repo.join("gone.txt")).unwrap();

        let engine = common::native([]);
        let location = engine.open(&repo).unwrap();
        let opened = Repository::open(&repo).unwrap();
        let index = opened.index().unwrap();
        let tracked = only_here::tracked(&index);
        let blobs = only_here::ask(&Objects::of(&opened), &tracked).unwrap().may_be_pointers();
        assert_eq!(blobs.len(), 2);
        let store = repo.join(".git/lfs/objects");
        // what a proof says of these files, what it stored, and how many of them it read to compare them with their blobs
        let ask = |names: &[&str], pointers: Option<MayBePointers<'_>>| {
            let _ = std::fs::remove_dir_all(&store);
            let old = |name: &&str| {
                let entry = index.get_path(Path::new(name), 0).unwrap();
                Change { path: name.to_string(), old: Some((entry.id, entry.mode)), new: None }
            };
            let changes: Vec<Change> = names.iter().map(old).collect();
            let request = MoveRequest {
                git: &engine,
                location: &location,
                operation: "remove a worktree",
                wording: Wording { whole_folder: false, ..Wording::REMOVE_WORKTREE },
                changes: &changes,
                reading: Reading::new(&crate::Cancel::new()),
            };
            let before = READ.load(Ordering::Relaxed);
            let said = prove(&request, &opened, &index, None, None, pointers, None);
            let read = READ.load(Ordering::Relaxed) - before;
            let said = said.map(|token| token.files_seen()).map_err(|error| format!("{error:#}"));
            let mut stored: Vec<String> = Vec::new();
            for one in std::fs::read_dir(&store).into_iter().flatten().flatten() {
                for two in std::fs::read_dir(one.path()).into_iter().flatten().flatten() {
                    let names = std::fs::read_dir(two.path()).into_iter().flatten().flatten();
                    stored.extend(names.map(|file| file.file_name().into_string().unwrap()));
                }
            }
            stored.sort();
            ((said, stored), read)
        };
        let known = || Some(blobs.clone());
        let unknown = || None;
        for (name, goes, is_stored) in &files {
            // (each is read that looks unchanged and is not large)
            ASKED_FROM.set(Some(u64::MAX));
            let (today, _) = ask(&[*name], None);
            assert_eq!((today.0.is_ok(), !today.1.is_empty()), (*goes, *is_stored), "{name}: {today:?}");
            assert_eq!(ask(&[*name], Some(&known)).0, today, "{name}");
            assert_eq!(ask(&[*name], Some(&unknown)).0, today, "{name}, not known");
            for from in [0, 10, BLOBS_ASKED_FROM] {
                ASKED_FROM.set(Some(from));
                assert_eq!(ask(&[*name], None).0, today, "{name}, its blob asked from {from} bytes on");
            }
        }
        // all of them at once, and all that go
        let all: Vec<&str> = files.iter().map(|(name, ..)| *name).collect();
        let going: Vec<&str> = files.iter().filter(|(_, goes, _)| *goes).map(|(name, ..)| *name).collect();
        for names in [all, going] {
            ASKED_FROM.set(Some(u64::MAX));
            let (today, read) = ask(&names, None);
            let (beside, read_beside) = ask(&names, Some(&known));
            assert_eq!(beside, today, "{names:?}");
            assert_eq!(ask(&names, Some(&unknown)), (today.clone(), read), "{names:?}, not known");
            // (the unchanged ones among those whose blob is a pointer)
            let small: HashSet<&str> =
                ["content.bin", "pointer.bin", "pointer-with-cr.bin", "other-content.bin"].into_iter().collect();
            assert_eq!(read_beside, names.iter().filter(|name| small.contains(*name)).count(), "{names:?}");
            assert!(read > read_beside, "{names:?}: {read}");
            ASKED_FROM.set(Some(0));
            assert_eq!(ask(&names, None), (today, read_beside), "{names:?}: asked first, no other file is read either");
        }
    }
}

#[cfg(test)]
mod change_time_tests {
    use super::*;

    /// How many files of a checkout the guard would read, because their change time is not their modification time.
    #[test]
    fn how_often_the_change_time_is_another() {
        crate::network_stage::in_own_process(
            "native_write::worktree_guard::change_time_tests::how_often_the_change_time_is_another",
            count_other_change_times,
        );
    }

    fn count_other_change_times() {
        use crate::index_tests::common::{self, Sandbox, run};
        let sandbox = Sandbox::new("change_times");
        let repo = sandbox.init("repo");
        for n in 0..200 {
            sandbox.write(&repo, &format!("f{n}.txt"), &format!("one {n}\n"));
        }
        sandbox.commit(&repo, "one");
        run(&repo, &["switch", "--quiet", "-c", "other"]);
        for n in 0..200 {
            sandbox.write(&repo, &format!("f{n}.txt"), &format!("other {n}\n"));
        }
        sandbox.commit(&repo, "other");
        let count = |what: &str| {
            let differ = |n: &i32| {
                let file = repo.join(format!("f{n}.txt"));
                !change_time_vouches(&file, &std::fs::symlink_metadata(&file).unwrap(), None)
            };
            println!("EVIDENCE|change time|{what}: {} of 200 differ", (0..200).filter(differ).count());
        };
        count("written by a program");
        run(&repo, &["switch", "--quiet", "main"]);
        count("checked out by Git");
        let git = common::native([]);
        let location = git.open(&repo).unwrap();
        crate::native_write::switch_branch(&git, &location, "other", &crate::Cancel::new()).unwrap();
        count("checked out by us");
        for n in 0..200 {
            std::fs::rename(repo.join(format!("f{n}.txt")), repo.join("other name")).unwrap();
            std::fs::rename(repo.join("other name"), repo.join(format!("f{n}.txt"))).unwrap();
        }
        count("renamed and back");
        run(&repo, &["switch", "--quiet", "main"]);
        for n in 0..200 {
            let file = repo.join(format!("f{n}.txt"));
            let before = std::fs::metadata(&file).unwrap().permissions();
            let mut other = before.clone();
            other.set_readonly(true);
            std::fs::set_permissions(&file, other).unwrap();
            std::fs::set_permissions(&file, before).unwrap();
        }
        count("with another attribute");
    }

    #[test]
    fn a_file_whose_modification_time_was_set_back_is_read() {
        let folder = std::env::temp_dir().join(format!("simplegit-change-time-{}", crate::revisions::unique_name()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("f.txt");
        std::fs::write(&file, "one").unwrap();
        let fresh = std::fs::symlink_metadata(&file).unwrap();
        let old = fresh.modified().unwrap();
        println!("EVIDENCE|a file just written is trusted: {}", change_time_vouches(&file, &fresh, None));
        std::thread::sleep(std::time::Duration::from_millis(60));
        std::fs::write(&file, "two").unwrap();
        std::fs::File::options().write(true).open(&file).unwrap().set_modified(old).unwrap();
        let edited = std::fs::symlink_metadata(&file).unwrap();
        assert_eq!((edited.len(), edited.modified().unwrap()), (fresh.len(), old), "fixture");
        assert!(!change_time_vouches(&file, &edited, None));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    thread_local! {
        /// Runs once, when a proof on this thread has looked at the names and has not asked for their times yet.
        pub(super) static AFTER_THE_LOOK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
            const { std::cell::RefCell::new(None) };
    }

    #[test]
    fn an_edit_after_the_first_look_is_seen_by_the_writer() {
        crate::network_stage::in_own_process(
            "native_write::worktree_guard::change_time_tests::an_edit_after_the_first_look_is_seen_by_the_writer",
            edit_after_the_first_look,
        );
    }

    /// The edit has the size of the file, and its modification time is put back: only the change time tells of it.
    fn edit_after_the_first_look() {
        use crate::index_tests::common::{self, Sandbox, run};
        let sandbox = Sandbox::new("first_look");
        let repo = sandbox.init("repo");
        run(&repo, &["config", "core.autocrlf", "false"]);
        for (branch, text) in [("main", "one\n"), ("other", "two\n")] {
            if branch == "other" {
                run(&repo, &["switch", "--quiet", "-c", "other"]);
            }
            for name in ["f.txt", "g.txt"] {
                sandbox.write(&repo, name, text);
            }
            sandbox.commit(&repo, branch);
        }
        run(&repo, &["switch", "--quiet", "main"]);
        std::thread::sleep(std::time::Duration::from_millis(1100));
        run(&repo, &["update-index", "-q", "--refresh", "--force-write-index"]);
        let file = repo.join("f.txt");
        let (is_edited, edited) = (std::rc::Rc::new(std::cell::Cell::new(false)), file.clone());
        let done = is_edited.clone();
        AFTER_THE_LOOK.set(Some(Box::new(move || {
            let before = std::fs::metadata(&edited).unwrap().modified().unwrap();
            std::fs::write(&edited, "own\n").unwrap();
            std::fs::File::options().write(true).open(&edited).unwrap().set_modified(before).unwrap();
            done.set(true);
        })));
        let git = common::native([]);
        let location = git.open(&repo).unwrap();
        let said = crate::native_write::switch_branch_with_notices(&git, &location, "other", &crate::Cancel::new());
        AFTER_THE_LOOK.set(None);
        let said = format!("{said:?}");
        assert!(is_edited.get(), "nothing was edited: {said}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "own\n", "{said}");
        assert!(said.contains("f.txt"), "{said}");
    }

    /// A link has times of its own, and those of what it leads to do not count.
    #[test]
    fn a_link_is_judged_by_its_own_change_time() {
        let folder = std::env::temp_dir().join(format!("simplegit-link-time-{}", crate::revisions::unique_name()));
        std::fs::create_dir_all(&folder).unwrap();
        let (link, target) = (folder.join("link"), folder.join("target"));
        std::fs::write(&target, "one").unwrap();
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink("target", &link);
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_file("target", &link);
        #[cfg(not(any(unix, windows)))]
        let made: std::io::Result<()> = Err(std::io::ErrorKind::Unsupported.into());
        if let Err(error) = made {
            eprintln!("NOT RUN: a link and its change time: no link can be made here ({error})");
            std::fs::remove_dir_all(&folder).unwrap();
            return;
        }
        let verdict = || {
            let looked = look_once(&link, true);
            let (changed, _) = looked.seen.stamp.expect("a change time");
            change_time_vouches(&link, &looked.meta.expect("metadata"), Some(changed))
        };
        let before = verdict();
        println!("EVIDENCE|a link just made is trusted: {before}");
        std::thread::sleep(std::time::Duration::from_millis(60));
        std::fs::write(&target, "another text").unwrap();
        assert_eq!(verdict(), before, "the target was written, not the link");
        std::fs::remove_dir_all(&folder).unwrap();
    }

    /// The look has the change time already: another program that keeps the file from being read changes nothing.
    #[cfg(windows)]
    #[test]
    fn the_first_look_tells_the_change_time_without_another_open() {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        let folder = std::env::temp_dir().join(format!("simplegit-look-time-{}", crate::revisions::unique_name()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("f.txt");
        std::fs::write(&file, "one").unwrap();
        // (others may write and delete it, not read it)
        let holder = std::fs::OpenOptions::new().read(true).share_mode(2 | 4).open(&file).unwrap();
        let looked = look_once(&file, true);
        let ((changed, _), meta) = (looked.seen.stamp.expect("a change time"), looked.meta.expect("metadata"));
        assert_eq!(crate::native_lfs::change_stamp(&file, &meta), None, "fixture: it cannot be read");
        assert!(!change_time_vouches(&file, &meta, None));
        let is_one_time = u64::try_from(changed) == Ok(meta.last_write_time());
        println!("EVIDENCE|a file just written has one time: {is_one_time}");
        assert_eq!(change_time_vouches(&file, &meta, Some(changed)), is_one_time);
        drop(holder);
        assert_eq!(crate::native_lfs::change_stamp(&file, &meta), Some(i128::from(changed)));
        std::fs::remove_dir_all(&folder).unwrap();
    }
}

/// The folders that were listed, in every test of this program: a test counts those below its own folder.
#[cfg(test)]
static LISTED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
/// Those of them whose names were asked one by one.
#[cfg(test)]
static BY_NAME: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

#[cfg(test)]
mod look_ahead_tests {
    use super::*;
    use std::collections::BTreeMap;

    const WORKERS: usize = 6;

    struct Folder(PathBuf);

    impl Folder {
        fn new() -> Folder {
            let top = std::env::temp_dir().join(format!("sgd-ahead-{}", crate::revisions::unique_name()));
            std::fs::create_dir_all(&top).unwrap();
            Folder(top)
        }

        fn with_files(&self, folder: &str, names: impl Iterator<Item = String>) {
            std::fs::create_dir_all(self.0.join(folder)).unwrap();
            names.for_each(|name| std::fs::write(self.0.join(folder).join(name), "x").unwrap());
        }

        /// What the look ahead answers for `paths`, by several threads, and the folders it listed.
        fn look(&self, paths: &[String], ignorecase: bool) -> (Vec<(Look, Option<String>)>, Vec<PathBuf>) {
            let change = |path: &String| Change { path: path.clone(), old: None, new: None };
            let changes: Vec<Change> = paths.iter().map(change).collect();
            writer::set_workers(Some(WORKERS));
            let (asked, stale) = (Asked::of(&changes), HashSet::new());
            let answers = prelook(&|_| Gate::Reach(()), &changes, &self.0, (ignorecase, false), &stale, &asked);
            writer::set_workers(None);
            let mut listed = LISTED.lock().unwrap().clone();
            listed.retain(|folder| folder.starts_with(&self.0));
            listed.sort();
            (answers.into_iter().map(Option::unwrap).collect(), listed)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// What the index says of its folders, from some of its entries: never more files than are in one, unless folders of its own
    /// stand between them, and nothing of a folder with few.
    #[test]
    fn a_folder_with_very_many_files_is_found_from_some_entries() {
        let time = git2::IndexTime::new(0, 0);
        let mut index = Format::Sha1.new_index().unwrap();
        let in_folder = |folder: &str, count: usize| (0..count).map(|n| format!("{folder}f{n:05}")).collect::<Vec<_>>();
        let folders =
            [("", 30), ("Big/Inner/", 2_500), ("big-2/", 1_001), ("big-3/", 900), ("many/a/", 90), ("many/b/", 90)];
        for path in folders.iter().flat_map(|(folder, count)| in_folder(folder, *count)) {
            let entry = git2::IndexEntry {
                ctime: time,
                mtime: time,
                dev: 0,
                ino: 0,
                mode: 0o100_644,
                uid: 0,
                gid: 0,
                file_size: 0,
                id: Format::Sha1.zero(),
                flags: 0,
                flags_extended: 0,
                path: path.into_bytes(),
            };
            index.add(&entry).unwrap();
        }
        let found = |many: usize| crowded(&index, many).into_iter().collect::<BTreeMap<String, usize>>();
        let big = ("big/inner".to_string(), 2_000);
        assert_eq!(found(1_000), BTreeMap::from([big]));
        for many in [7, 100, 333] {
            for (folder, count) in folders {
                let name = if folder.is_empty() { ".".to_string() } else { folder[..folder.len() - 1].to_lowercase() };
                let said = found(many).get(&name).copied();
                assert!(said.is_none_or(|said| said < count), "{folder}, {many}: {said:?}");
                assert!(said.is_some() || count <= 2 * many, "{folder}, {many}");
            }
        }
        assert_eq!(found(5_000), BTreeMap::new());
    }

    /// A folder of 100,000 files was listed by every thread for itself, which was half the time of a stash apply.
    #[test]
    fn a_folder_is_listed_once_for_all_threads() {
        let top = Folder::new();
        top.with_files("large", (0..3000).map(|n| format!("f{n}.txt")));
        // (the last 1500 names are not there, nor is the other folder)
        let mut paths: Vec<String> = (0..4500).map(|n| format!("large/f{n}.txt")).collect();
        paths.extend((0..500).map(|n| format!("gone/f{n}.txt")));
        let (answers, listed) = top.look(&paths, false);
        assert_eq!(listed, [top.0.clone(), top.0.join("large")]);
        for (n, (look, recorded)) in answers.iter().enumerate() {
            assert!(recorded.is_none(), "{n}");
            assert!(if n < 3000 { matches!(look, Look::Exact(_)) } else { matches!(look, Look::Missing) }, "{n}");
        }
    }

    /// Every thread has the same answer for it, so the loop names it once, at its own place in the order.
    #[cfg(unix)]
    #[test]
    fn a_folder_that_cannot_be_read_is_the_same_answer_for_all_threads() {
        use std::os::unix::fs::PermissionsExt;
        let top = Folder::new();
        top.with_files("closed", ["f0.txt".to_string()].into_iter());
        let mode = |bits| std::fs::set_permissions(top.0.join("closed"), PermissionsExt::from_mode(bits)).unwrap();
        mode(0o000);
        if std::fs::read_dir(top.0.join("closed")).is_ok() {
            eprintln!("not run: this account can read a folder whatever its permissions say");
            return;
        }
        let paths: Vec<String> = (0..2000).map(|n| format!("closed/f{n}.txt")).collect();
        let (answers, listed) = top.look(&paths, false);
        mode(0o755);
        assert_eq!(listed, [top.0.clone(), top.0.join("closed")]);
        for (look, recorded) in &answers {
            assert!(
                matches!(look, Look::Unreadable(name) if name == "closed") && recorded.as_deref() == Some("closed")
            );
        }
    }

    /// (Which of the two it was hung on the order of a hash set, and each thread had one of its own.)
    #[cfg(target_os = "linux")]
    #[test]
    fn of_two_names_that_differ_in_capitals_every_thread_takes_the_first() {
        let top = Folder::new();
        top.with_files("d", ["a.txt", "A.txt", "b.txt"].map(String::from).into_iter());
        let (answers, _) = top.look(&vec!["d/a.TXT".to_string(); 2000], true);
        assert!(answers.iter().all(|(look, _)| matches!(look, Look::CaseOnly(there) if there == "d/A.txt")));
    }

    /// The others were kept too: in a folder of 100,000 files that took a fifth of a switch between branches that differ in
    /// 1,000 of them. The answers are those of a folder with few names, which are all kept.
    #[cfg(target_os = "linux")]
    #[test]
    fn of_many_names_those_that_are_asked_for_are_kept() {
        let (few, many) = (Folder::new(), Folder::new());
        let wanted = ["a.txt", "B.txt", "b.TXT", "c.txt", "\u{e9}.txt"].map(String::from);
        few.with_files("d", wanted.clone().into_iter());
        many.with_files("d", (0..3000).map(|n| format!("other{n}.txt")).chain(wanted));
        for top in [&few, &many] {
            std::os::unix::fs::symlink("nowhere", top.0.join("d/link")).unwrap();
        }
        let paths = ["d/a.txt", "d/A.TXT", "d/b.txt", "d/c.txt", "d/gone", "d/a.txt/x", "d/link/x", "D/c.txt", "d"];
        let accents = ["d/\u{e9}.txt", "d/\u{c9}.txt"];
        let said = |look| match look {
            Look::Missing => "missing".to_string(),
            Look::Exact(looked) => format!("{:?}", looked.seen.kind),
            Look::CaseOnly(there) => format!("listed as {there}"),
            Look::FileAbove(there) => format!("below the file {there}"),
            Look::Linked(there) => format!("below the link {there}"),
            _ => "another answer".to_string(),
        };
        for (ignorecase, with_accents) in [(false, false), (false, true), (true, false), (true, true)] {
            let asked_for: Vec<&str> = paths.into_iter().chain(accents.into_iter().filter(|_| with_accents)).collect();
            let change = |path: &&str| Change { path: path.to_string(), old: None, new: None };
            let changes: Vec<Change> = asked_for.iter().map(change).collect();
            let (asked, stale) = (Asked::of(&changes), HashSet::new());
            let answers = [&few, &many].map(|top| {
                let mut disk = Disk {
                    workdir: &top.0,
                    ignorecase,
                    composes: false,
                    listings: HashMap::new(),
                    shared: None,
                    parts: HashMap::new(),
                    unreadable: Vec::new(),
                    recorded: None,
                    stale: &stale,
                    asked: &asked,
                };
                let answers: Vec<String> = asked_for.iter().map(|path| said(disk.look(path, false))).collect();
                let Some(Listed::Folder(listing)) = disk.listings.get(&top.0.join("d")).map(Arc::as_ref) else {
                    panic!("not listed")
                };
                (answers, listing.names.len(), listing.tells_apart)
            });
            let what = format!("ignorecase {ignorecase}, accents {with_accents}");
            assert_eq!(answers[0].0, answers[1].0, "{what}");
            // (a name with an accent can have two spellings, and other capitals are found only in the whole list)
            assert_eq!([answers[0].2, answers[1].2], [false, !ignorecase && !with_accents], "{what}");
            let kept = if with_accents { 6 } else { 5 };
            assert!(answers[1].2 || answers[1].1 == kept, "{what}: {} names", answers[1].1);
            let other = |name: &str| if ignorecase { format!("listed as {name}") } else { "missing".to_string() };
            let expected = [
                "File".to_string(),
                other("d/a.txt"),
                other("d/B.txt"),
                "File".to_string(),
                "missing".to_string(),
                "below the file d/a.txt".to_string(),
                "below the link d/link".to_string(),
                other("d"),
                "Dir".to_string(),
            ];
            assert_eq!(answers[1].0[..9], expected, "{what}");
            assert!(!with_accents || answers[1].0[9..] == ["File", "missing"], "{what}: {:?}", answers[1].0);
        }
    }

    #[cfg(windows)]
    fn disk<'a>(top: &'a Path, ignorecase: bool, stale: &'a HashSet<String>, asked: &'a Asked<'a>) -> Disk<'a> {
        Disk {
            workdir: top,
            ignorecase,
            composes: false,
            listings: HashMap::new(),
            shared: None,
            parts: HashMap::new(),
            unreadable: Vec::new(),
            recorded: None,
            stale,
            asked,
        }
    }

    #[cfg(windows)]
    fn said(look: Look) -> String {
        match look {
            Look::Missing => "missing".to_string(),
            Look::Exact(looked) => {
                // (only a look for a move that replaces the file has its metadata)
                let length = looked.meta.map_or("unknown".to_string(), |meta| meta.len().to_string());
                format!("{:?}, {length} bytes", looked.seen.kind)
            }
            Look::OtherSpelling => "another spelling".to_string(),
            Look::CaseOnly(there) => format!("listed as {there}"),
            Look::FileAbove(there) => format!("below the file {there}"),
            Look::Linked(there) => format!("below the link {there}"),
            Look::Unreadable(there) => format!("{there} cannot be read"),
        }
    }

    #[cfg(windows)]
    fn changes_of(paths: &[&str]) -> Vec<Change> {
        paths.iter().map(|path| Change { path: path.to_string(), old: None, new: None }).collect()
    }

    /// How often names of folders of this test were asked of the disk one by one.
    #[cfg(windows)]
    fn asked_of(top: &Path) -> usize {
        BY_NAME.lock().unwrap().iter().filter(|folder| folder.starts_with(top)).count()
    }

    /// What a look says of each of `paths`, by the whole list and with the names asked one by one, and whether they were.
    #[cfg(windows)]
    fn both_ways(
        top: &Path,
        paths: &[&str],
        ignorecase: bool,
        stale: &HashSet<String>,
        spellings: Option<&Spellings>,
    ) -> ([Vec<String>; 2], bool) {
        let (changes, before) = (changes_of(paths), asked_of(top));
        let answers = [(usize::MAX, usize::MAX), (0, 0)].map(|(few, price)| {
            let asked = Asked { few, price, ..Asked::of(&changes) };
            let mut disk = disk(top, ignorecase, stale, &asked);
            let answers = paths.iter().map(|path| said(disk.look_through(path, true, spellings))).collect();
            assert!(few == 0 || asked_of(top) == before, "the whole list was not read");
            answers
        });
        (answers, asked_of(top) > before)
    }

    /// The disk has another spelling of the folder than the paths, and the index has both: the names are asked for in
    /// the folder that is there.
    #[cfg(windows)]
    #[test]
    fn names_are_asked_for_in_a_folder_that_is_listed_in_other_capitals() {
        let top = Folder::new();
        ["Top/Folder", "\u{c4}"]
            .iter()
            .for_each(|folder| top.with_files(folder, ["a.txt", "b.txt"].map(String::from).into_iter()));
        let folders = [("", "Top"), ("top/", "Folder")].map(|(above, name)| (above.into(), name.into()));
        let known = Spellings { folders: folders.into_iter().collect(), shared: HashSet::new() };
        for (paths, is_by_name) in [
            (&["Top/folder/a.txt", "Top/folder/b.txt", "Top/folder/gone"][..], true),
            (&["top/folder/a.txt", "top/FOLDER/b.txt"], true),
            (&["top/folder/A.txt"], false),
            // (a folder that the disk finds by a name with another accent's capital: its list is read, as ever)
            (&["\u{e4}/a.txt", "\u{e4}/b.txt"], false),
            (&["\u{c4}/a.txt", "Top/folder/a.txt"], true),
        ] {
            let ([list, ask], _) = both_ways(&top.0, paths, true, &HashSet::new(), Some(&known));
            assert_eq!(ask, list, "{paths:?}");
            assert_eq!(list[0] == "File, 1 bytes", is_by_name, "{paths:?}: {list:?}");
            let folder = BY_NAME.lock().unwrap().iter().any(|folder| *folder == top.0.join("Top/Folder"));
            assert!(folder || !is_by_name, "{paths:?}: the folder was listed");
        }
    }

    /// A name that the disk was not asked for is not known, and the folder is read: it is never told as missing. (No
    /// caller looks for one now. It would be one of a later change, or of a folder whose name differs in more than
    /// ASCII capitals.)
    #[cfg(windows)]
    #[test]
    fn a_name_that_was_not_asked_for_is_looked_up_in_the_whole_list() {
        for first in [Some("d/a.txt"), None] {
            let top = Folder::new();
            top.with_files("d", ["a.txt", "b.txt", "c.txt"].map(String::from).into_iter());
            // (no folder is asked whose list ends with its first name)
            top.with_files("", ["beside".to_string()].into_iter());
            let (changes, stale) = (changes_of(&["d/a.txt"]), HashSet::new());
            let asked = Asked { few: 0, price: 0, ..Asked::of(&changes) };
            let mut disk = disk(&top.0, true, &stale, &asked);
            let mut look = |path: &str| said(disk.look(path, true));
            assert!(first.is_none_or(|path| look(path) == "File, 1 bytes"));
            assert_eq!(look("d/b.txt"), "File, 1 bytes", "{first:?}");
            assert_eq!(look("d/C.txt"), "listed as d/c.txt", "{first:?}");
            assert_eq!(look("d/gone.txt"), "missing", "{first:?}");
            assert_eq!(look("d/a.txt"), "File, 1 bytes", "{first:?}");
            // (the folder above and this one were asked, and this one was read then, once)
            assert_eq!(asked_of(&top.0), 2, "{first:?}");
            let read = LISTED.lock().unwrap().iter().filter(|folder| **folder == top.0.join("d")).count();
            assert_eq!(read, 2, "{first:?}");
        }
    }

    /// Where the folder doesn't say whether capitals count, "there is no such file" is no answer: it is listed.
    #[cfg(windows)]
    #[test]
    fn a_folder_that_does_not_say_whether_capitals_count_is_listed_for_a_missing_name() {
        let top = Folder::new();
        top.with_files("d", ["a.txt", "b.txt"].map(String::from).into_iter());
        let stale = HashSet::new();
        for (paths, says, is_by_name) in [
            (["d/a.txt", "d/b.txt"], false, true),
            (["d/a.txt", "d/gone"], false, false),
            (["d/a.txt", "d/gone"], true, true),
        ] {
            let (changes, before) = (changes_of(&paths), asked_of(&top.0.join("d")));
            let ignores_capitals: fn(&Path) -> bool = if says { super::ignores_capitals } else { |_| false };
            let asked = Asked { few: 0, price: 0, ignores_capitals, ..Asked::of(&changes) };
            let mut disk = disk(&top.0, true, &stale, &asked);
            let answers = paths.map(|path| said(disk.look(path, true)));
            let second = if paths[1] == "d/gone" { "missing" } else { "File, 1 bytes" };
            assert_eq!(answers, ["File, 1 bytes", second], "{paths:?}, {says}");
            assert_eq!(asked_of(&top.0.join("d")) > before, is_by_name, "{paths:?}, {says}");
        }
    }

    /// Where the index has more files in a folder than its names cost to ask, they are asked after the first name, however few the
    /// disk has. Where it has fewer, or where the disk's answer isn't clear, the list is read as without it.
    #[cfg(windows)]
    #[test]
    fn a_folder_with_very_many_files_in_the_index_is_asked_at_once() {
        let top = Folder::new();
        top.with_files("Full/er", ["a.txt", "b.txt", "c.txt"].map(String::from).into_iter());
        let (stale, folder) = (HashSet::new(), top.0.join("Full/er"));
        for (paths, files, is_by_name, answers) in [
            (["Full/er/a.txt", "Full/er/gone"], Some(81), true, ["File, 1 bytes", "missing"]),
            (["Full/er/a.txt", "Full/er/gone"], Some(80), false, ["File, 1 bytes", "missing"]),
            (["Full/er/a.txt", "Full/er/gone"], None, false, ["File, 1 bytes", "missing"]),
            (["Full/er/a.txt", "Full/er/B.txt"], Some(81), false, ["File, 1 bytes", "listed as Full/er/b.txt"]),
        ] {
            let (changes, before) = (changes_of(&paths), asked_of(&folder));
            let crowded = files.map(|files| ("full/er".to_string(), files)).into_iter().collect();
            let asked = Asked { crowded, ..Asked::of(&changes) };
            let mut disk = disk(&top.0, true, &stale, &asked);
            assert_eq!(paths.map(|path| said(disk.look(path, true))), answers, "{paths:?}, {files:?}");
            assert_eq!(asked_of(&folder) > before, is_by_name, "{paths:?}, {files:?}");
        }
    }

    /// The thread that comes first asks for the names of the whole move: the others take its list.
    #[cfg(windows)]
    #[test]
    fn the_names_that_were_asked_for_are_there_for_every_thread() {
        let top = Folder::new();
        top.with_files("d", ["a.txt", "b.txt", "C.txt"].map(String::from).into_iter());
        top.with_files("", ["beside".to_string()].into_iter());
        let paths = ["d/a.txt", "d/b.txt", "d/gone.txt"];
        let (changes, stale, shared) = (changes_of(&paths), HashSet::new(), SharedListings::default());
        let asked = Asked { few: 0, price: 0, ..Asked::of(&changes) };
        let answers = paths.map(|path| {
            let look = || said(Disk { shared: Some(&shared), ..disk(&top.0, true, &stale, &asked) }.look(path, true));
            std::thread::scope(|scope| scope.spawn(look).join().unwrap())
        });
        assert_eq!(answers, ["File, 1 bytes", "File, 1 bytes", "missing"]);
        // (the folder above, and this one, each once)
        assert_eq!(asked_of(&top.0), 2);
    }

    /// A folder that may not be listed is refused, whatever the disk would say about one of its names. (A denied right
    /// does not stop every account; a handle that shares nothing does.)
    #[cfg(windows)]
    #[test]
    fn a_folder_that_cannot_be_listed_is_not_asked_for_a_name() {
        use std::os::windows::fs::OpenOptionsExt;
        let top = Folder::new();
        top.with_files("d", ["a.txt".to_string()].into_iter());
        // (to read it, and a folder: FILE_FLAG_BACKUP_SEMANTICS)
        let holder =
            std::fs::File::options().read(true).share_mode(0).custom_flags(0x0200_0000).open(top.0.join("d")).unwrap();
        let ([list, ask], _) = both_ways(&top.0, &["d/a.txt"], true, &HashSet::new(), None);
        let of_the_folder = BY_NAME.lock().unwrap().iter().any(|folder| *folder == top.0.join("d"));
        println!(
            "EVIDENCE|a folder that cannot be listed, asked for a name: {:?}",
            name_on_disk(&top.0.join("d/a.txt"))
        );
        drop(holder);
        assert_eq!((&list, of_the_folder), (&ask, false));
        assert_eq!(list, ["d cannot be read"]);
    }

    /// In generated folders. One name that the disk spells otherwise, that is a pattern or a device to Windows, that
    /// ends with a dot or a space or has an accent, or a file of a stopped move, and the folder is listed.
    #[cfg(windows)]
    #[test]
    fn a_name_that_is_asked_of_the_disk_has_the_answer_of_the_list() {
        let top = Folder::new();
        let mut state = 1_u64;
        let mut upto = move |most: usize| {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) as usize % most
        };
        let plain = ["a", "b.txt", "a.txt", "long name of a file.text", "x-1", "folder", "under_score", "0"];
        let odd = [
            "a*",
            "?.txt",
            "a<",
            "a>",
            "a\"",
            "nul",
            "aux.txt",
            "a.",
            "a ",
            "a:b",
            "LONGNA~1",
            "\u{e9}.txt",
            "\u{c9}.TXT",
        ];
        let (mut by_name, mut listed) = (0, 0);
        for round in 0..300 {
            let folder = format!("d{round}");
            let spelled = |name: &str, upto: &mut dyn FnMut(usize) -> usize| match upto(12) {
                0 => name.to_ascii_uppercase(),
                _ => name.to_string(),
            };
            std::fs::create_dir(top.0.join(&folder)).unwrap();
            for name in plain.iter().chain(&odd[11..]) {
                let file = top.0.join(&folder).join(spelled(name, &mut upto));
                match (upto(3), *name) {
                    (0, _) => {}
                    (_, "folder") => std::fs::create_dir_all(file.join("below")).unwrap(),
                    (length, _) => std::fs::write(file, vec![b'x'; length]).unwrap(),
                }
            }
            let mut paths: Vec<String> = Vec::new();
            for _ in 0..1 + upto(8) {
                let name = spelled(plain[upto(plain.len())], &mut upto);
                let below = if name.eq_ignore_ascii_case("folder") || upto(8) == 0 { "/below" } else { "" };
                paths.push(format!("{folder}/{name}{below}"));
            }
            if upto(4) == 0 {
                paths.push(format!("{folder}/{}", odd[upto(odd.len())]));
            }
            let stale: HashSet<String> = paths.iter().filter(|_| upto(20) == 0).cloned().collect();
            let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
            for ignorecase in [true, false] {
                let ([list, ask], is_by_name) = both_ways(&top.0, &paths, ignorecase, &stale, None);
                assert_eq!(ask, list, "round {round}, ignorecase {ignorecase}: {paths:?}, stale {stale:?}");
                *(if is_by_name { &mut by_name } else { &mut listed }) += 1;
            }
        }
        println!("EVIDENCE|names asked of the disk: by name {by_name}, listed {listed}");
        assert!(by_name > 50 && listed > 50, "by name {by_name}, listed {listed}");
    }

    /// A file that is asked for by its short name is there under another one, whatever that short name looks like.
    #[cfg(windows)]
    #[test]
    fn a_short_name_is_another_spelling() {
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        let top = Folder::new();
        top.with_files("d", ["a file with a long name.text", "b"].map(String::from).into_iter());
        let file = top.0.join("d").join("a file with a long name.text");
        let path: Vec<u16> = file.as_os_str().encode_wide().chain([0]).collect();
        let mut short = vec![0_u16; 1024];
        // SAFETY: the path ends with a zero, and the length is that of the buffer.
        let length = unsafe {
            windows_sys::Win32::Storage::FileSystem::GetShortPathNameW(path.as_ptr(), short.as_mut_ptr(), 1024)
        };
        let short = PathBuf::from(OsString::from_wide(&short[..length as usize]));
        let name = short.file_name().unwrap().to_str().unwrap().to_string();
        assert_eq!(name_on_disk(&file), Ok("a file with a long name.text".into()));
        if name == "a file with a long name.text" {
            println!("EVIDENCE|not run: the disk of this machine keeps no short names");
            return;
        }
        println!("EVIDENCE|a short name of this machine: {name}");
        assert_eq!(name_on_disk(&top.0.join("d").join(&name)), Ok("a file with a long name.text".into()));
        let asked = format!("d/{name}");
        let ([list, ask], is_by_name) = both_ways(&top.0, &[&asked, "d/b"], true, &HashSet::new(), None);
        assert_eq!((ask, is_by_name), (list.clone(), false));
        assert_eq!(list[0], "another spelling");
    }

    /// Windows can make capitals count in one folder, which can have two files then whose names differ in nothing else.
    #[cfg(windows)]
    #[test]
    fn in_a_folder_where_capitals_count_each_name_has_the_answer_of_the_list() {
        use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
        use windows_sys::Win32::Storage::FileSystem::{FileCaseSensitiveInfo, SetFileInformationByHandle};
        let top = Folder::new();
        let folder = top.0.join("d");
        std::fs::create_dir(&folder).unwrap();
        // (to write its attributes, FILE_WRITE_ATTRIBUTES; it is a folder, FILE_FLAG_BACKUP_SEMANTICS)
        let open = std::fs::File::options().access_mode(0x100).custom_flags(0x0200_0000).open(&folder).unwrap();
        let on = 1_u32;
        // SAFETY: the handle is open for the length of the call, and the setting is one number of four bytes.
        let is_set = unsafe {
            let setting = std::ptr::from_ref(&on).cast();
            SetFileInformationByHandle(open.as_raw_handle(), FileCaseSensitiveInfo, setting, 4) != 0
        };
        drop(open);
        if !is_set {
            println!("EVIDENCE|not run: no folder of this machine can be told that capitals count");
            return;
        }
        for (length, name) in [(1, "a.txt"), (2, "A.txt"), (3, "b.txt"), (4, "C.TXT")] {
            std::fs::write(folder.join(name), vec![b'x'; length]).unwrap();
        }
        for paths in
            [&["d/a.txt", "d/A.txt", "d/b.txt"][..], &["d/A.TXT", "d/b.txt"], &["d/c.txt"], &["d/A.txt", "d/gone"]]
        {
            for ignorecase in [true, false] {
                let ([list, ask], is_by_name) = both_ways(&top.0, paths, ignorecase, &HashSet::new(), None);
                println!("EVIDENCE|capitals count, {paths:?}, ignorecase {ignorecase}: {list:?}, by name {is_by_name}");
                assert_eq!(ask, list, "{paths:?}, ignorecase {ignorecase}");
            }
        }
        let [exact, other, gone] = ["a.txt", "A.TXT", "gone"].map(|name| name_on_disk(&folder.join(name)));
        println!("EVIDENCE|capitals count, the disk is asked for a.txt: {exact:?}, A.TXT: {other:?}, gone: {gone:?}");
        assert_eq!((exact, gone), (Ok("a.txt".into()), Err(2)));
        assert!(!ignores_capitals(&folder) && ignores_capitals(&top.0), "what the folders say of themselves");
    }

    /// A folder that finds a file in other capitals has to be read to its end.
    #[test]
    fn a_folder_is_asked_whether_it_tells_capitals_apart() {
        let top = Folder::new();
        top.with_files("d", ["a.txt", "12.3"].map(String::from).into_iter());
        let folder = top.0.join("d");
        assert_eq!(tells_capitals_apart(&folder, "a.txt"), !folder.join("A.TXT").exists());
        // (without a letter, a file that is gone, and one that is there in both)
        assert!(!tells_capitals_apart(&folder, "12.3"));
        assert!(!tells_capitals_apart(&folder, "gone.txt"));
        std::fs::write(folder.join("A.TXT"), "x").unwrap();
        assert!(!tells_capitals_apart(&folder, "a.txt"));
    }

    #[test]
    fn a_thread_that_panics_while_it_lists_leaves_the_folder_to_the_next() {
        let shared = SharedListings::default();
        let folder = Path::new("large");
        let (begun, waits) = std::sync::mpsc::channel();
        let (answer, answered) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let first = scope.spawn(|| {
                shared.get(folder, false, || {
                    begun.send(()).unwrap();
                    // (time for the other one to wait for this answer)
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    panic!("a made-up panic while a folder is listed");
                })
            });
            waits.recv().unwrap();
            let shared = &shared;
            scope.spawn(move || answer.send(shared.get(folder, false, || Listed::Missing)));
            let got = answered.recv_timeout(std::time::Duration::from_secs(20)).expect("nobody waits for ever");
            assert!(matches!(*got, Listed::Missing));
            assert!(first.join().is_err(), "fixture");
        });
        // and it is there for all who come later
        assert!(matches!(*shared.get(folder, false, || unreachable!("listed again")), Listed::Missing));
    }
}

#[cfg(all(test, unix))]
mod spelling_tests {
    use super::*;

    /// A folder that lists its files with the accents in pieces, and a move that has their names in one piece.
    #[test]
    fn a_folder_with_only_files_of_the_move_holds_nothing_else() {
        let top = std::env::temp_dir().join(format!("sgd-below-{}", crate::revisions::unique_name()));
        std::fs::create_dir_all(top.join("d/in.e\u{301}")).unwrap();
        for name in ["d/file.e\u{301}", "d/in.e\u{301}/file.e\u{301}"] {
            std::fs::write(top.join(name), "x").unwrap();
        }
        let covered = HashSet::from(["d/file.\u{e9}", "d/in.\u{e9}/file.\u{e9}"]);
        let below = |composes| {
            let (mut listed, mut unreadable) = (Vec::new(), Vec::new());
            uncovered_below(&top.join("d"), "d", &covered, &mut listed, &mut unreadable, (&HashSet::new(), composes));
            assert!(unreadable.is_empty(), "{unreadable:?}");
            listed.sort();
            listed
        };
        crate::same_names::AS_A_MAC.set(true);
        let as_listed = below(false);
        let composed = below(true);
        std::fs::write(top.join("d/new.e\u{301}"), "x").unwrap();
        let with_new = below(true);
        crate::same_names::AS_A_MAC.set(false);
        std::fs::remove_dir_all(&top).unwrap();
        assert_eq!(as_listed.len(), 2, "without core.precomposeunicode they are other names");
        assert_eq!(composed, []);
        assert_eq!(with_new, [("d/new.\u{e9}".to_string(), false)]);
    }
}
