//! Blame: who last changed each line of a file, in the checkout or in a commit, as `git blame --porcelain` answers
//! it (with `--no-textconv`: no program is run). The twins are `tests/native_blame.rs`; where the answers differ
//! from Git's is in docs/ARCHITECTURE.md, what is refused in docs/REFUSALS.md.

mod checkout;
mod mailmap;
mod settings;
mod walk;

use crate::model::RepositoryLocation;
use crate::native;
use crate::process::{git_error, unsupported_error};
use crate::{Cancel, Git};
use anyhow::Result;

/// Which file, as of when.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlameRequest {
    /// The file, from the top of the repository, with `/`.
    pub path: String,
    pub at: BlameAt,
    /// White space does not count (`-w`).
    pub ignore_whitespace: bool,
    /// Only these lines, 1-based and both included (`-L first,last`).
    pub lines: Option<(u32, u32)>,
    pub ignored: BlameIgnored,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlameAt {
    /// The file in the working folder, with what is not committed. In a repository without one: `HEAD`.
    Checkout,
    /// The file as a commit has it: its full id (or a tag's).
    Commit(String),
}

/// What to do about the commits that `blame.ignoreRevsFile` lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BlameIgnored {
    /// As Git. Where that needs Git's guess at the older commit of a line, the answer is [`BlameBehindIgnored`].
    #[default]
    AsGit,
    /// The list has no effect (`--ignore-revs-file ''`), and [`Blame::ignored`] says what that shows.
    Shown,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Blame {
    /// The file that was blamed, as Git would store it.
    pub text: Vec<u8>,
    /// The commit whose file it is; None for the working file.
    pub of: Option<BlameCommit>,
    /// In the order of the lines, every line of the request once.
    pub groups: Vec<BlameGroup>,
    /// Each commit once; a group names its place here.
    pub commits: Vec<BlameCommit>,
    /// With [`BlameIgnored::Shown`]: the listed commits that have lines here which Git would have given to older ones.
    pub ignored: Option<BlameIgnoredShown>,
}

/// Consecutive lines that came from consecutive lines of one commit's file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlameGroup {
    /// The first of the lines in [`Blame::text`], from 1.
    pub first_line: u32,
    pub lines: u32,
    pub commit: usize,
    /// The file's name in that commit, and the first of the lines there, from 1.
    pub path: String,
    pub original_line: u32,
    /// The commit and file the change was made from; None where the file began.
    pub previous: Option<BlamePrevious>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlamePrevious {
    pub commit: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlameCommit {
    /// The full id; zeros for what is not committed.
    pub id: String,
    /// Name and address of the author, after the mailmap.
    pub author: String,
    pub email: String,
    /// When the author wrote it: seconds since 1970, and the zone's distance from UTC in minutes.
    pub time: i64,
    pub offset_minutes: i32,
    pub summary: String,
    /// History ends here: a root commit or where a shallow clone was cut (`blame.showRoot` hides a root's).
    pub boundary: bool,
    pub uncommitted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlameIgnoredShown {
    pub commits: usize,
    /// The list that names the first of them, as the configuration names it.
    pub file: String,
}

/// What is found, while the history is still read.
pub enum BlameEvent<'a> {
    /// The text, before anything else. When it comes again, what came before it does not count.
    Text(&'a [u8]),
    /// The commit whose file the text is (not sent for the working file).
    Of(&'a BlameCommit),
    /// A commit, before the first group that names it (by its place, in the order of these events).
    Commit(&'a BlameCommit),
    /// Lines whose origin is known now. In no order, and neighbours may still join in the answer.
    Group(&'a BlameGroup),
}

/// A commit of `blame.ignoreRevsFile` has lines that Git would give to older commits by a guess that is not made
/// here. [`BlameIgnored::Shown`] answers without the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlameBehindIgnored {
    pub file: String,
}

impl std::fmt::Display for BlameBehindIgnored {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Simple Git Desktop can't look behind a commit that your settings ignore ({}) yet.", self.file)
    }
}

impl std::error::Error for BlameBehindIgnored {}

/// What is not committed cannot be compared, for the reason said: a commit can still be blamed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlameCheckoutNotShown {
    /// "this file goes through a filter"
    pub reason: &'static str,
}

impl std::fmt::Display for BlameCheckoutNotShown {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "What is not committed can't be shown: {}.", self.reason)
    }
}

impl std::error::Error for BlameCheckoutNotShown {}

const OPERATION: &str = "tell who changed the lines";

/// A version of the file above this size is not read: every version of it on the way is held and compared.
pub const BLAME_BYTE_LIMIT: u64 = 32 * 1024 * 1024;

impl Git {
    /// Who last changed each line of a file. `found` gets the answer in parts while the history is read; the whole
    /// answer is returned at the end. Nothing is written, no program is started.
    pub fn blame(
        &self,
        location: &RepositoryLocation,
        request: &BlameRequest,
        found: &mut dyn FnMut(BlameEvent<'_>),
        cancel: &Cancel,
    ) -> Result<Blame> {
        cancel.check()?;
        if let BlameAt::Commit(id) = &request.at
            && !crate::parse::is_object_id(id)
        {
            return Err(crate::cancel::invalid_argument("a full commit id is needed"));
        }
        if request.path.is_empty() || request.path.split('/').any(|part| matches!(part, "" | "." | "..")) {
            return Err(git_error(format!("fatal: '{}' is outside repository", request.path), 128));
        }
        crate::held_file::one_answer(self, location, "who changed the lines", || {
            self.blame_once(location, request, &mut *found, cancel)
        })
    }

    fn blame_once(
        &self,
        location: &RepositoryLocation,
        request: &BlameRequest,
        found: &mut dyn FnMut(BlameEvent<'_>),
        cancel: &Cancel,
    ) -> Result<Blame> {
        let checkout = match (&request.at, &location.worktree_path) {
            (BlameAt::Checkout, Some(worktree)) => Some(worktree.clone()),
            _ => None,
        };
        // (History's guards: grafts and replaced commits are refused, a shallow history ends where it was cut)
        let reader = native::history_reader(self, location);
        if reader.is_none() {
            return Err(unsupported_error(
                OPERATION,
                native::other_objects_in(self, location).unwrap_or_else(|| "the history cannot be read here".into()),
            ));
        }
        let lease = match &checkout {
            Some(worktree) => self
                .engine()
                .open(self, worktree, location)
                .ok_or_else(|| unsupported_error(OPERATION, "the repository could not be opened for reading"))?,
            None => reader.ok_or_else(|| unsupported_error(OPERATION, "the history cannot be read here"))?,
        };
        let repo = lease.repository();
        let config = crate::ignored_submodules::settings_of(self, location, repo)
            .ok_or_else(|| unsupported_error(OPERATION, "the repository's configuration could not be read"))?;
        walk::run(self, location, repo, &config, request, checkout.as_deref(), found, cancel)
    }
}
