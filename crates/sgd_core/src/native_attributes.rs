//! Git's attributes, read the way Git reads them, for the engine's reads (included from `native_patch.rs`).
//!
//! One matcher answers for every file, so a repository's `.gitattributes` and a user's attributes file are read by the
//! same code. libgit2's lookup is not used: it does not parse quoted patterns, it applies lines Git ignores (a leading
//! `!`, an invalid attribute name such as a trailing `# note`), it reads `<xdg>/git/attributes` even when
//! `core.attributesFile` is set, and it forgets whether a line said `!name` ("unspecified on purpose") or nothing.
//!
//! What is reproduced (the lines are read in `attribute_lines`, the patterns in `path_rule`; the twins are in
//! `tests/native_patterns.rs` and `native_patch_recheck_tests.rs`):
//!
//! - The order of the files, lowest precedence first: the built-in `binary` macro, the system file, `core.attributesFile`
//!   or else `<xdg>/git/attributes`, the `.gitattributes` files from the top of the checkout down to the file's folder,
//!   `$GIT_DIR/info/attributes` (in the common folder of a linked worktree). A later line beats an earlier one, a file
//!   nearer the file beats one farther away, `-name`, `!name`, `name` and `name=value` each settle a name, and a name
//!   that is settled is not changed by a file of lower precedence.
//! - `[attr]` macros, accepted in the system, global, top-level and info files only (a macro line in a nested file is
//!   ignored), expanded only when the macro's own name is set (`binary`, `name` but not `-name` or `name=x`), and never
//!   overriding a name a line of higher precedence settled.
//! - Quoted patterns with C escapes, a leading `/`, `**`, brackets, trailing and escaped blanks, patterns that end in a
//!   slash (they name folders, and a file never matches them), `core.ignorecase`.
//! - Lines Git ignores: comments, lines of 2,048 bytes or more, a negative (`!`) pattern, a line with an invalid
//!   attribute name (all of its words are dropped), a UTF-8 byte order mark at the top of a file.
//!
//! What Git reads from where depends on the command: a top-level or nested `.gitattributes` is read from the working
//! folder, and from the index when it is missing there. `git diff` of two trees (and `diff-tree`, in some versions)
//! does not load the index, so for those comparisons a file that exists only in the index is a case this module
//! declines. Links (a `.gitattributes` that is a link) and files above the small-file limit are declined too, and so is
//! everything that moves the sources (`attr.tree`, a relative or `~user` path in `core.attributesFile`).
//!
//! `git diff` is run with `--no-ext-diff --no-textconv`, so of everything a `.gitattributes` line can say, only a few
//! names reach the text it prints: `diff` (`-diff` and the `binary` macro make the pair binary, `diff` set makes it text,
//! `diff=<driver>` names a driver whose `binary` setting does the same and whose function patterns choose the text after
//! `@@`: `native_diff_drivers`), and, for a side Git reads from the working folder, the conversion names
//! `native_convert` handles. Git applies `diff` only to regular files: a link or a submodule goes by the driver `default`.

use crate::attribute_lines::AttributeLines;
use crate::errors::Decline;
use crate::native::SMALL_WORKING_FILE_LIMIT;
use crate::path_rule::Asked;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

/// What an attribute value says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Setting {
    /// `name`
    Set,
    /// `-name`
    Unset,
    /// `!name`, or never mentioned
    Unspecified,
    /// `name=value`
    Value(String),
}

// ---------------------------------------------------------------------------------------------------------------
// Where the files are, and what reads the index

/// What Git does when a `.gitattributes` is missing from the working folder but the index has one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IndexFallback {
    /// The command loads the index and reads the index's copy (`git diff`, `git diff --cached`, `git check-attr`).
    Use,
    /// The command may or may not load the index (`git diff A B`, `diff-tree`, `diff --no-index`, by version): a file
    /// that exists only in the index is declined.
    DeclineWhenNeeded,
}

/// Which copy of a `.gitattributes` Git reads first, by the direction of the command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ReadOrder {
    /// `GIT_ATTR_CHECKIN`: the working file, and the index's copy when there is none. What `git add`, `git commit`
    /// and `git diff` do.
    #[default]
    FileThenIndex,
    /// `GIT_ATTR_CHECKOUT`: the index's copy, and the working file when the index has none. What `git checkout` and
    /// `git switch` do while they write files; the index is then the one the command is building (the target's).
    IndexThenFile,
    /// None at all: a repository without a working folder. Git takes no rule from an index it has, from the commits or from
    /// a file of that name in its own folder; `info/attributes` and the files outside count (`native_bare_patches`).
    Nowhere,
}

/// What the index holds for one path, as far as an attribute file is concerned.
pub(crate) enum IndexBlob {
    /// The index has no such entry (the working file is then read, in either order).
    Absent,
    /// The index will not have it and neither will the working folder (a checkout removes it before it writes):
    /// nothing is read. Only a caller that knows the result of a move returns this.
    Removed,
    Regular(Vec<u8>),
    /// An entry that is not a regular file (a link, a submodule): Git's reading of it is not reproduced.
    Other,
}

/// The index's copy of a file (stage 0, else the "ours" stage of a conflict).
pub(crate) trait IndexBlobs {
    fn attribute_blob(&self, path: &str) -> Result<IndexBlob, Decline>;
}

/// An index with no files (a repository that never staged anything, and tests).
#[allow(dead_code)] // the tests and the status read of another lane
pub(crate) struct NoIndex;

impl IndexBlobs for NoIndex {
    fn attribute_blob(&self, _path: &str) -> Result<IndexBlob, Decline> {
        Ok(IndexBlob::Absent)
    }
}

/// The index of a libgit2 handle (for a caller that has only the handle; see `Attributes::for_repository`).
#[allow(dead_code)]
pub(crate) struct Git2Index<'a>(pub &'a git2::Repository);

impl IndexBlobs for Git2Index<'_> {
    fn attribute_blob(&self, path: &str) -> Result<IndexBlob, Decline> {
        let index = self.0.index().map_err(|error| Decline::new(format!("the index could not be read ({error})")))?;
        let entry = index.get_path(Path::new(path), 0).or_else(|| index.get_path(Path::new(path), 2));
        let Some(entry) = entry else { return Ok(IndexBlob::Absent) };
        if entry.mode & 0o170000 != 0o100000 {
            return Ok(IndexBlob::Other);
        }
        let blob = super::blob_within(self.0, entry.id, SMALL_WORKING_FILE_LIMIT)
            .ok_or_else(|| Decline::new(format!("the index's {path} could not be read or is large")))?;
        Ok(IndexBlob::Regular(blob.content().to_vec()))
    }
}

/// The files attributes come from.
pub(crate) struct Sources {
    /// The selected Git's system file.
    pub system: Option<PathBuf>,
    /// `core.attributesFile`, or else `<xdg>/git/attributes`.
    pub global: Option<PathBuf>,
    /// `<common folder>/info/attributes`.
    pub info: Option<PathBuf>,
    /// The folder the `.gitattributes` files are read from.
    pub worktree: PathBuf,
    pub ignore_case: bool,
    pub fallback: IndexFallback,
    pub order: ReadOrder,
}

impl Sources {
    /// `xdg`: `<xdg>/git/attributes`, which Git reads only when `core.attributesFile` is not set.
    pub fn new(
        config: &git2::Config,
        system: Option<PathBuf>,
        xdg: Option<PathBuf>,
        info: Option<PathBuf>,
        worktree: PathBuf,
        fallback: IndexFallback,
    ) -> Result<Sources, Decline> {
        if config.get_entry("attr.tree").is_ok() {
            return Err(Decline::new("attr.tree names another source of attributes, which is not read"));
        }
        let ignore_case = config.get_bool("core.ignorecase").unwrap_or(false);
        let global = global_file(config, xdg)?;
        Ok(Sources { system, global, info, worktree, ignore_case, fallback, order: ReadOrder::FileThenIndex })
    }

    /// The same sources, read in another order (see [`ReadOrder`]).
    pub fn with_order(mut self, order: ReadOrder) -> Sources {
        self.order = order;
        self
    }
}

/// The user's attributes file: `core.attributesFile` when it is set (the XDG file is then not read), else the XDG file.
pub(crate) fn global_file(config: &git2::Config, xdg: Option<PathBuf>) -> Result<Option<PathBuf>, Decline> {
    named_file(config, "core.attributesFile", xdg)
}

/// A file a path-valued key names (`core.attributesFile`, `core.excludesFile`), or `xdg` when the key is not set.
pub(crate) fn named_file(config: &git2::Config, key: &str, xdg: Option<PathBuf>) -> Result<Option<PathBuf>, Decline> {
    let Ok(entry) = config.get_entry(key) else { return Ok(xdg) };
    if !entry.has_value() {
        return Err(Decline::new(format!("{key} has no value")));
    }
    let value =
        std::str::from_utf8(entry.value_bytes()).map_err(|_| Decline::new(format!("{key} is not text")))?.to_string();
    if value.is_empty() {
        return Ok(None);
    }
    let path = if let Some(rest) = value.strip_prefix("~/") {
        home_directory()
            .ok_or_else(|| Decline::new(format!("{key} starts with ~, and the home folder is not known")))?
            .join(rest)
    } else if value.starts_with('~') || value.starts_with("%(prefix)/") {
        return Err(Decline::new(format!("{key} has a form of path that is not read")));
    } else {
        PathBuf::from(&value)
    };
    if !path.is_absolute() {
        return Err(Decline::new(format!("{key} is a relative path, which Git resolves from its own folder")));
    }
    Ok(Some(path))
}

/// `$HOME`, else Git for Windows' fallbacks.
fn home_directory() -> Option<PathBuf> {
    let var = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
    if let Some(home) = var("HOME") {
        return Some(PathBuf::from(home));
    }
    if cfg!(windows) {
        if let (Some(drive), Some(path)) = (var("HOMEDRIVE"), var("HOMEPATH")) {
            let mut home = drive;
            home.push(path);
            return Some(PathBuf::from(home));
        }
        return var("USERPROFILE").map(PathBuf::from);
    }
    None
}

// ---------------------------------------------------------------------------------------------------------------
// The files of one path, and what they settle

fn parse_file(bytes: &[u8], macro_ok: bool, fold: bool, source: &Path) -> Result<AttributeLines, Decline> {
    if bytes.contains(&0) {
        return Err(Decline::new(format!("{} has a NUL byte", source.display())));
    }
    Ok(AttributeLines::read(bytes, macro_ok, fold))
}

/// One file of the stack: its rules and the folder its patterns are relative to ("" for the top and for the files outside
/// the checkout).
struct Frame {
    base: String,
    rules: Arc<AttributeLines>,
}

/// The settings of one path: every name some line settled (an explicit `!name` included).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Resolved {
    values: HashMap<String, Setting>,
}

impl Resolved {
    /// The setting of `name`; unspecified when no line settled it or one said `!name`.
    pub fn get(&self, name: &str) -> Setting {
        self.values.get(name).cloned().unwrap_or(Setting::Unspecified)
    }

    /// The same settings with nothing said about `name` (a `filter` the configuration has no command for, which Git
    /// does not run).
    pub fn without(&self, name: &str) -> Resolved {
        let mut values = self.values.clone();
        values.remove(name);
        Resolved { values }
    }

    /// Whether a line settled `name` (`!name` included).
    #[allow(dead_code)] // the tests
    pub fn mentions(&self, name: &str) -> bool {
        self.values.contains_key(name)
    }

    /// `git check-attr -a`: every name that is set, unset or has a value, sorted by name.
    #[allow(dead_code)] // the tests
    pub fn all(&self) -> Vec<(String, Setting)> {
        let mut all: Vec<(String, Setting)> = self
            .values
            .iter()
            .filter(|(_, value)| **value != Setting::Unspecified)
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();
        all.sort_by(|a, b| a.0.cmp(&b.0));
        all
    }
}

/// The macro Git has without any file.
fn builtin_rules() -> Arc<AttributeLines> {
    static BUILT_IN: OnceLock<Arc<AttributeLines>> = OnceLock::new();
    BUILT_IN.get_or_init(|| Arc::new(AttributeLines::read(b"[attr]binary -diff -merge -text", true, false))).clone()
}

/// `frames`: the file that decides first comes first.
fn evaluate(frames: &[Frame], path: impl AsRef<[u8]>) -> Resolved {
    let path = path.as_ref();
    let asked = Asked::new(path, path.ends_with(b"/"));
    let mut values = HashMap::new();
    for frame in frames {
        let asked = asked.within(frame.base.as_bytes());
        for states in frame.rules.matching(&asked) {
            settle(states, frames, &mut values);
        }
    }
    Resolved { values }
}

/// Gives each name of a line its setting, unless a line that counts more did. The last word of a line counts most, so it
/// is taken first; a macro stands for its own words at the place where it is named, before the words to its left. A
/// macro that names itself, or two that name each other, end because a name is settled once.
fn settle(states: &[(String, Setting)], frames: &[Frame], values: &mut HashMap<String, Setting>) {
    let mut unfinished = vec![states.iter()];
    while let Some(words) = unfinished.last_mut() {
        let Some((name, setting)) = words.next_back() else {
            unfinished.pop();
            continue;
        };
        if values.contains_key(name) {
            continue;
        }
        values.insert(name.clone(), setting.clone());
        if *setting == Setting::Set
            && let Some(meaning) = frames.iter().find_map(|frame| frame.rules.meaning(name))
        {
            unfinished.push(meaning.iter());
        }
    }
}

/// A reader of attributes for one checkout, with the parsed files kept for the next path.
pub(crate) struct Attributes {
    sources: Sources,
    cache: Mutex<HashMap<String, Arc<AttributeLines>>>,
    /// `.gitattributes` files whose working copy is not there to be read: `git checkout` unlinks a file before it
    /// asks for the attributes of it, so the index decides (see [`Attributes::with_unlinked`]).
    unlinked: Vec<String>,
}

impl Attributes {
    pub fn new(sources: Sources) -> Attributes {
        Attributes { sources, cache: Mutex::new(HashMap::new()), unlinked: Vec::new() }
    }

    /// The same reader where the working copy of each of these `.gitattributes` files (paths relative to the checkout)
    /// is treated as absent, whatever is on the disk: the index's copy (stage 0, else the "ours" stage) is read, and
    /// when the index has none the file has no rules. Every other file is read in the order of the sources.
    pub fn with_unlinked(mut self, paths: Vec<String>) -> Attributes {
        self.unlinked = paths;
        self
    }

    /// The attributes of a libgit2 handle's checkout, for a caller that has only the handle: the working folder, the
    /// index of the handle (use [`Git2Index`]) and `info/attributes` of its common folder. `system` and `xdg` are the
    /// selected Git's files.
    #[allow(dead_code)]
    pub fn for_repository(
        repo: &git2::Repository,
        config: &git2::Config,
        system: Option<PathBuf>,
        xdg: Option<PathBuf>,
    ) -> Result<Attributes, Decline> {
        let worktree = repo.workdir().ok_or_else(|| Decline::new("the repository has no working folder"))?;
        let info = Some(repo.commondir().join("info").join("attributes"));
        Ok(Attributes::new(Sources::new(config, system, xdg, info, worktree.to_path_buf(), IndexFallback::Use)?))
    }

    /// The next path below `directory` reads its `.gitattributes` again.
    pub fn forget(&self, directory: &str) {
        self.cache.lock().expect("the attribute cache is not poisoned").remove(&format!("dir:{directory}"));
    }

    #[allow(dead_code)]
    pub fn ignore_case(&self) -> bool {
        self.sources.ignore_case
    }

    fn cached(
        &self,
        key: &str,
        source: &Path,
        load: impl FnOnce() -> Result<Option<(Vec<u8>, bool)>, Decline>,
    ) -> Result<Arc<AttributeLines>, Decline> {
        if let Some(rules) = self.cache.lock().expect("the attribute cache is not poisoned").get(key) {
            return Ok(rules.clone());
        }
        let rules = match load()? {
            Some((bytes, macro_ok)) => Arc::new(parse_file(&bytes, macro_ok, self.sources.ignore_case, source)?),
            None => Arc::new(AttributeLines::default()),
        };
        self.cache.lock().expect("the attribute cache is not poisoned").insert(key.to_string(), rules.clone());
        Ok(rules)
    }

    fn outside_file(&self, key: &str, file: &Option<PathBuf>) -> Result<Option<Arc<AttributeLines>>, Decline> {
        let Some(file) = file else { return Ok(None) };
        let rules = self.cached(key, file, || Ok(read_plain(file)?.map(|bytes| (bytes, true))))?;
        Ok(Some(rules))
    }

    fn directory_file(&self, directory: &str, index: &dyn IndexBlobs) -> Result<Arc<AttributeLines>, Decline> {
        if self.sources.order == ReadOrder::Nowhere {
            return Ok(Arc::default());
        }
        let relative =
            if directory.is_empty() { ".gitattributes".to_string() } else { format!("{directory}/.gitattributes") };
        let file = self.sources.worktree.join(&relative);
        self.cached(&format!("dir:{directory}"), &file, || {
            if self.sources.order == ReadOrder::IndexThenFile || self.unlinked.contains(&relative) {
                let from_disk = self.sources.order == ReadOrder::IndexThenFile && !self.unlinked.contains(&relative);
                return match index.attribute_blob(&relative)? {
                    IndexBlob::Regular(bytes) => Ok(Some((bytes, directory.is_empty()))),
                    IndexBlob::Removed => Ok(None),
                    IndexBlob::Other => Err(Decline::new(format!(
                        "{relative} is a link or a submodule in the index, which is not read"
                    ))),
                    IndexBlob::Absent if from_disk => {
                        Ok(read_checked(&file)?.map(|bytes| (bytes, directory.is_empty())))
                    }
                    IndexBlob::Absent => Ok(None),
                };
            }
            if let Some(bytes) = read_checked(&file)? {
                return Ok(Some((bytes, directory.is_empty())));
            }
            match index.attribute_blob(&relative)? {
                IndexBlob::Absent | IndexBlob::Removed => Ok(None),
                IndexBlob::Other => {
                    Err(Decline::new(format!("{relative} is a link or a submodule in the index, which is not read")))
                }
                IndexBlob::Regular(bytes) => match self.sources.fallback {
                    IndexFallback::Use => Ok(Some((bytes, directory.is_empty()))),
                    IndexFallback::DeclineWhenNeeded => Err(Decline::new(format!(
                        "{relative} exists only in the index, which Git reads for some comparisons and not for others"
                    ))),
                },
            }
        })
    }

    /// The settings of `path` (relative to the checkout, with `/`, naming a file).
    pub fn resolve(&self, path: &str, index: &dyn IndexBlobs) -> Result<Resolved, Decline> {
        if path.is_empty()
            || path.starts_with('/')
            || path.split('/').any(|part| part.is_empty() || part == "." || part == "..")
        {
            return Err(Decline::new("the path is not a plain path inside the checkout"));
        }
        let directory = path.rfind('/').map_or("", |slash| &path[..slash]);
        Ok(self.of_folder(directory, index)?.resolve(path))
    }

    /// As [`Attributes::resolve`], for a name that need not be text. A folder with such a name must have no rules of its own.
    pub fn resolve_bytes(&self, path: &[u8], index: &dyn IndexBlobs) -> Result<Resolved, Decline> {
        if let Ok(path) = std::str::from_utf8(path) {
            return self.resolve(path, index);
        }
        let above = |path: &[u8]| path.iter().rposition(|byte| *byte == b'/').unwrap_or(0);
        let mut folder = &path[..above(path)];
        let known = loop {
            match std::str::from_utf8(folder) {
                Ok(folder) => break folder,
                Err(_) if self.sources.order == ReadOrder::Nowhere || self.has_no_file(folder) => {
                    folder = &folder[..above(folder)];
                }
                Err(_) => return Err(Decline::new("the attributes of a folder whose name is not text are not read")),
            }
        };
        Ok(evaluate(&self.of_folder(known, index)?.0, path))
    }

    /// Whether `folder`, whose name is not text, is known to have no `.gitattributes`. (Only where a name is bytes: elsewhere Git
    /// gives such a folder another name.)
    fn has_no_file(&self, folder: &[u8]) -> bool {
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::ffi::OsStrExt;
            let file = self.sources.worktree.join(std::ffi::OsStr::from_bytes(folder)).join(".gitattributes");
            std::fs::symlink_metadata(file).is_err_and(|error| crate::not_there::is_absent(&error))
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = folder;
            false
        }
    }

    /// What decides for the files directly in `directory` ("" for the top): for a caller with many files of one folder.
    pub fn of_folder(&self, directory: &str, index: &dyn IndexBlobs) -> Result<FolderRules, Decline> {
        let mut frames: Vec<Frame> = Vec::new();
        if let Some(rules) = self.outside_file("info", &self.sources.info)? {
            frames.push(Frame { base: String::new(), rules });
        }
        let mut above = Some(directory).filter(|directory| !directory.is_empty());
        while let Some(folder) = above {
            let rules = self.directory_file(folder, index)?;
            frames.push(Frame { base: folder.to_string(), rules });
            above = folder.rfind('/').map(|slash| &folder[..slash]);
        }
        frames.push(Frame { base: String::new(), rules: self.directory_file("", index)? });
        if let Some(rules) = self.outside_file("global", &self.sources.global)? {
            frames.push(Frame { base: String::new(), rules });
        }
        if let Some(rules) = self.outside_file("system", &self.sources.system)? {
            frames.push(Frame { base: String::new(), rules });
        }
        frames.push(Frame { base: String::new(), rules: builtin_rules() });
        Ok(FolderRules(frames))
    }
}

/// See [`Attributes::of_folder`].
pub(crate) struct FolderRules(Vec<Frame>);

impl FolderRules {
    /// Whether any line can give a file `name` this setting, whatever the file is called. If not, no file here has it.
    pub fn can_give(&self, name: &str, setting: &Setting) -> bool {
        self.0.iter().any(|frame| frame.rules.can_give(name, setting))
    }

    /// Whether a line for `path` gives it, or names a macro. If not, `path` does not have it. If so, [`FolderRules::resolve`]
    /// says whether another line counts more.
    pub fn may_give(&self, path: &str, name: &str, setting: &Setting) -> bool {
        let is_macro = |said: &str| self.0.iter().any(|frame| frame.rules.meaning(said).is_some());
        let asked = Asked::new(path.as_bytes(), false);
        self.0.iter().any(|frame| {
            let asked = asked.within(frame.base.as_bytes());
            let mut lines = frame.rules.matching(&asked);
            lines.any(|states| {
                states
                    .iter()
                    .any(|(said, value)| said == name && value == setting || *value == Setting::Set && is_macro(said))
            })
        })
    }

    /// The settings of `path`, a file directly in the folder.
    pub fn resolve(&self, path: &str) -> Resolved {
        evaluate(&self.0, path)
    }
}

/// A file Git opens with `fopen`: None when it is not there (or is not a file); links are followed.
fn read_plain(file: &Path) -> Result<Option<Vec<u8>>, Decline> {
    let metadata = match std::fs::metadata(file) {
        Ok(metadata) => metadata,
        Err(error) if crate::not_there::is_absent(&error) => return Ok(None),
        Err(error) => return Err(Decline::transient(format!("{} could not be read ({error})", file.display()))),
    };
    if !metadata.is_file() {
        return Ok(None);
    }
    if metadata.len() > SMALL_WORKING_FILE_LIMIT {
        return Err(Decline::new(format!("{} is larger than {} KiB", file.display(), SMALL_WORKING_FILE_LIMIT / 1024)));
    }
    match crate::plain_file::read(file) {
        Ok(bytes) => Ok(Some(bytes)),
        // Git warns and goes on as if the file were not there (`native_unreadable_rules.rs`); on Windows the same
        // answer can be another program holding it
        Err(error) if cfg!(unix) && error.kind() == std::io::ErrorKind::PermissionDenied => Ok(None),
        Err(error) => Err(Decline::transient(format!("{} could not be read ({error})", file.display()))),
    }
}

/// An in-tree `.gitattributes` (Git opens it without following links): None when it is missing; a link, a folder or a
/// large file is declined.
fn read_checked(file: &Path) -> Result<Option<Vec<u8>>, Decline> {
    let metadata = match std::fs::symlink_metadata(file) {
        Ok(metadata) => metadata,
        Err(error) if crate::not_there::is_absent(&error) => return Ok(None),
        Err(error) => return Err(Decline::transient(format!("{} could not be read ({error})", file.display()))),
    };
    if crate::links::is_link(&metadata) {
        return Err(Decline::new(format!("{} is a link, which Git does not read", file.display())));
    }
    if !metadata.is_file() {
        return Err(Decline::new(format!("{} is not a file", file.display())));
    }
    read_plain(file)
}

// ---------------------------------------------------------------------------------------------------------------
// Kept for the callers that read attribute files one at a time (the status read)

/// The settings of the names a diff or a conversion looks at that `file` (an attribute file at the top of the checkout)
/// makes for `path`, once per name and as the file alone settles them (a later line overrides an earlier one, macros as
/// Git expands them, `!name` kept as an explicit [`Setting::Unspecified`]). A file that does not exist makes none.
#[allow(dead_code)] // the status read of another lane calls it
pub(crate) fn file_settings(file: &Path, path: &str, ignore_case: bool) -> Result<Vec<(String, Setting)>, Decline> {
    const NAMES: [&str; 7] = ["diff", "text", "eol", "crlf", "filter", "ident", "working-tree-encoding"];
    let Some(bytes) = read_plain(file)? else { return Ok(Vec::new()) };
    let frames = [
        Frame { base: String::new(), rules: Arc::new(parse_file(&bytes, true, ignore_case, file)?) },
        Frame { base: String::new(), rules: builtin_rules() },
    ];
    let resolved = evaluate(&frames, path);
    Ok(NAMES.iter().filter(|name| resolved.mentions(name)).map(|name| (name.to_string(), resolved.get(name))).collect())
}

#[cfg(test)]
#[path = "native_attributes_tests.rs"]
mod tests;
