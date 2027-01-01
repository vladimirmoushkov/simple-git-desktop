//! The merge of two commits computed without writing anything to the working folder, the index or a ref, and without a
//! Git program. libgit2's `merge_commits` does the work; it does not merge exactly like Git's `ort`, so every case in
//! which the two are known to differ is refused by name *before* the merge is computed, and the rest is compared with
//! `git merge-tree --write-tree` on generated histories (`tests/native_merge_generated.rs`).
//!
//! The answer is a [`Computed`]: the merged index (stage 0 for clean paths, stages 1 to 3 for conflicted ones) and
//! the names of the conflicted paths. Nothing here writes a conflict marker; that, the state files and the working
//! folder come later.
//!
//! **Built from the changed folders** (S6): a merge of one merge base with no rename to look for is built from the two
//! sides' changed walks, as libgit2's merge of the whole trees builds it, without reading a folder that only one side
//! changed or neither did (Git's `ort` does the same: a folder one side kept is the other side's, unread). Its index
//! then has folder lines ([`MergedEntry`]); what it does not cover goes to libgit2's merge ([`FromChanges::merge`]
//! lists it). `SIMPLE_GIT_DESKTOP_MERGE_ROUTE=whole` (read once) switches it off: every merge is then libgit2's.
//!
//! **Refused** ([`Refusal::reason`] names the rule; every one of them is counted by the generated comparison):
//! - `unrelated`: the commits have no common ancestor (Git refuses too, without `--allow-unrelated-histories`).
//! - `settings`: a setting that changes how Git merges and is not reproduced: `merge.renormalize`,
//!   `merge.renames` or `diff.renames` of `copies` (a false value switches rename detection off, as in Git 2.56),
//!   `merge.renameLimit`, `diff.renameLimit`; and each of these that Git can't read either.
//! - `attributes`: a file that has to be merged by content (changed on both sides, or moved and met by a change) has a
//!   `merge` attribute that is not followed here. `merge`, `-merge` (the macro `binary` too), `text`, `binary` and `union`
//!   are followed where Git reads them, for a file that kept its name. Not followed: with `merge.renormalize`, for
//!   a moved file, and where libgit2 reads the files otherwise.
//! - `merge driver`: a file has to be merged by content and a merge driver of the user's own (`merge.<name>.*`) is set
//!   for it, by `merge.default` or a `merge` attribute the working folder or the index holds: Git runs that program,
//!   libgit2 would merge the file as text without a word. A name nothing defines is Git's text merge, as here.
//! - `directory rename`: one side moved a whole folder and the other side added a file to it (Git relocates the file or
//!   reports a conflict; libgit2 leaves it where it was).
//! - `similar files`: a file that could be the rename of more than one other file (not in a folder only one side changed,
//!   which is not read: see [`both_sides`]; the same holds for the rename limit).
//! - `rename meets change`: a rename, or a file a lot like the one it replaced, and the other side changed either end.
//!   A file that each side moved to a place of its own, and one moved onto another file, are laid out ([`moved_names`]).
//! - `moved files meet`: one of those with attributes of its own, a binary file that both sides changed, an empty file at the
//!   new name while the moved one is in conflict (Git commits the markers), or an edit that Git would drop.
//! - `kind change`: a path changed between file, link, folder and submodule, and the other side changed it too.
//! - `mode change`: the mode of a file changed on one side and the other side moved the file, or the file is binary and the
//!   two sides did not leave it the same.
//! - `many changes`: one side added and removed more paths than are looked at for renames, and the other side touched
//!   one of them.
//! - `submodule`: a submodule changed on both sides (Git may merge it by looking inside the submodule).
//! - `criss-cross`: more than one merge base, and merging the bases conflicts in something else than the text of a file,
//!   which goes on with its markers as in Git ([`conflicting_bases`]). (The bases are merged by the same rules, at
//!   every level: see [`merged_bases`]. What is refused there has its own reason. Bases of one date are merged in the
//!   order Git takes them; with a commit-graph, where that is not known, in every order: refused when that gives another
//!   tree.)
//! - `case`: core.ignorecase is on and two paths differ only in capitals, one of them a path the merge writes or a folder
//!   of one. A merge built from the changed folders does not read what one side did in a folder of its own, so this is
//!   asked for its result ([`case_clash`]), before anything is written. libgit2's merge follows `core.ignorecase` in its
//!   own index, so it is refused before it, for a path either side changed. A clash that is in the checkout already is
//!   merged, as Git merges it.

mod moved_names;

use super::checkout_guards::Change;
use super::kept_trees::{ByName, Folder, Raw, Together, Trees, in_a_tree};
use super::merge_state::Labels;
use super::tree_paths::TreePaths;
use crate::Cancel;
use crate::config_value;
use crate::native_patch::attributes::{Attributes, NoIndex, Setting};
use anyhow::Result;
use git2::{Delta, DiffFindOptions, DiffOptions, Index, MergeFileOptions, MergeOptions, Oid, Repository, Tree};
use moved_names::Meetings;
pub(super) use moved_names::settled;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Why a merge is not computed here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    /// The rule that refused (a short fixed name, counted by the generated comparison).
    pub reason: &'static str,
    /// What was found, for the person.
    pub detail: String,
    /// What the person can do, when it is not to use Git.
    pub advice: Option<&'static str>,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // (the operation, the last full stop and the way out are put around it: see `declined`)
        write!(f, "{}. Nothing was changed", self.detail)?;
        self.advice.map_or(Ok(()), |advice| write!(f, ". {advice}"))
    }
}

impl std::error::Error for Refusal {}

impl Refusal {
    /// As the error of `operation`.
    pub(crate) fn into_error(self, operation: &str) -> anyhow::Error {
        match self.advice {
            Some(LOOK_FOR_DAMAGE) => crate::errors::unreadable_error(operation, self.to_string()),
            _ => crate::errors::unsupported_error(operation, self.to_string()),
        }
    }
}

fn refuse<T>(reason: &'static str, detail: impl Into<String>) -> std::result::Result<T, Refusal> {
    Err(Refusal { reason, detail: detail.into(), advice: None })
}

/// A folder that cannot be read: what is in it may change the answer, so it isn't taken for an empty one.
const UNREAD: &str = "a folder cannot be read";

fn unread<T>(error: &git2::Error) -> std::result::Result<T, Refusal> {
    let detail = format!("a folder of the two sides cannot be read ({})", error.message());
    Err(Refusal { reason: UNREAD, detail, advice: Some(LOOK_FOR_DAMAGE) })
}

/// [`refuse`] where Git would stop too.
fn refuse_as_git<T>(
    reason: &'static str,
    detail: impl Into<String>,
    advice: &'static str,
) -> std::result::Result<T, Refusal> {
    Err(Refusal { reason, detail: detail.into(), advice: Some(advice) })
}

pub(super) const LOOK_FOR_DAMAGE: &str = "'git fsck' in a terminal shows whether the repository is damaged";

/// Returns a refusal unless its rule is in `skip` (only the measurement of what a rule costs skips any).
macro_rules! gate {
    ($skip:expr, $reason:expr, $detail:expr) => {
        if !$skip.contains(&$reason) {
            return refuse($reason, $detail);
        }
    };
}

/// One line of the merged index. A merge built from the changed folders also has folder lines: mode `0o040000`, stage
/// 0, the id of a tree the merge takes whole from one side (a folder neither side changed, or one that one side changed
/// and the other kept), standing for all of its files; [`Computed::files`] lists them.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct MergedEntry {
    pub path: Vec<u8>,
    pub stage: u16,
    pub mode: u32,
    pub id: Oid,
}

/// A file that one side moved, and what the other did to it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Moved {
    pub from: Vec<u8>,
    pub to: Vec<u8>,
    /// Our side moved it to `to`.
    pub by_ours: bool,
    /// Where the other side moved it.
    pub other: Option<Vec<u8>>,
    /// The other side deleted it.
    pub deleted: bool,
}

pub struct Computed {
    /// libgit2's merged index, when libgit2 made the merge; `None` when it was built from the changed folders.
    pub index: Option<Index>,
    /// The merge bases, as the first of them is shown in Git's messages.
    pub bases: Vec<Oid>,
    /// Every entry of the merged index, sorted (folder lines stand for the files under them).
    pub entries: Vec<MergedEntry>,
    /// The conflicted paths, sorted.
    pub conflicts: Vec<Vec<u8>>,
    /// The trees of our side, their side and the base: folders the merge left as one of them are not written again.
    pub known_trees: Vec<Oid>,
    /// Regular files both sides changed, each to another content: Git says `Auto-merging <path>` for each.
    pub auto_merged: Vec<Vec<u8>>,
    /// The files that one side moved and the other changed, deleted or moved elsewhere: a conflict there names both names.
    pub moves: Vec<Moved>,
    /// The moved files that met another file, or were moved to two places: `entries` has their versions as the commits have
    /// them, and [`moved_names::settled`] what Git leaves.
    pub(super) meetings: Meetings,
    /// The merge was built from the folders the two sides changed ([`Route::Changed`]), not by libgit2's merge.
    pub from_changes: bool,
    /// The diff the contents were merged with: a conflict is laid out with the same one.
    pub algorithm: Algorithm,
    /// The versions of files whose content conflicts, as the merge read them (up to [`KEPT_BYTES`]; the others are read
    /// again when the conflict is laid out).
    texts: BTreeMap<Oid, Vec<u8>>,
    /// The files whose attributes the merge asked for.
    asked: BTreeMap<Vec<u8>, Asked>,
}

/// What the attributes of a file merged by content say.
#[derive(Debug, Clone, Copy)]
struct Asked {
    built_in: BuiltIn,
    marker_size: bool,
}

/// A link without conflict in `entries` that Git would not have settled: both sides have another target than the base
/// there, and not the same one, or its target is none of a side's, there or at an end of one of the moves `renames`.
fn merged_link(
    repo: &Repository,
    entries: &[MergedEntry],
    [base, ours, theirs]: [&Tree<'_>; 3],
    renames: &[&(Vec<u8>, Vec<u8>)],
) -> Option<Vec<u8>> {
    let of_a_side = |link: &MergedEntry, path: &[u8]| {
        [ours, theirs].iter().any(|tip| entry_at(repo, tip, path).is_some_and(|(_, id)| id == link.id))
    };
    let mut links = entries.iter().filter(|entry| entry.stage == 0 && kind_of(entry.mode) == 1);
    let merged = links.find(|link| {
        let [b, o, t] = [base, ours, theirs].map(|tree| entry_at(repo, tree, &link.path));
        let both_changed = o.is_some() && t.is_some() && o != t && o != b && t != b;
        both_changed
            || !of_a_side(link, &link.path)
                && !renames.iter().any(|(from, to)| of_a_side(link, from) || of_a_side(link, to))
    })?;
    Some(merged.path.clone())
}

/// How many bytes of conflicting versions a merge keeps.
const KEPT_BYTES: usize = 64 << 20;

/// How a merge of one merge base with no rename to look for is built (S6, phase 2).
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// From the two sides' changed folders: a folder one side kept is taken whole from the other side, unread. What it
    /// does not cover goes to libgit2's merge (see `FromChanges::merge`).
    Changed,
    /// libgit2's merge of the whole trees, every folder read: the route before S6, kept as the switch's off position
    /// and for the comparison.
    Whole,
}

impl Route {
    /// The product's route: [`Route::Changed`], unless `SIMPLE_GIT_DESKTOP_MERGE_ROUTE` is `whole` (read once).
    fn configured() -> Route {
        static FROM_ENV: std::sync::OnceLock<Route> = std::sync::OnceLock::new();
        *FROM_ENV.get_or_init(|| match std::env::var("SIMPLE_GIT_DESKTOP_MERGE_ROUTE") {
            Ok(value) if value.trim().eq_ignore_ascii_case("whole") => Route::Whole,
            _ => Route::Changed,
        })
    }
}

impl Computed {
    /// The content of the blob `id`, a stage of a conflict.
    pub(super) fn text(&self, repo: &Repository, id: Oid) -> Result<std::borrow::Cow<'_, [u8]>> {
        Ok(match self.texts.get(&id) {
            Some(text) => text.into(),
            None => repo.find_blob(id)?.content().to_vec().into(),
        })
    }

    /// Whether Git leaves our side of the file at `path` as it is; `None` when the merge did not ask.
    pub(super) fn way(&self, path: &[u8]) -> Option<BuiltIn> {
        self.asked.get(path).map(|asked| asked.built_in)
    }

    pub fn is_clean(&self) -> bool {
        self.conflicts.is_empty()
    }

    /// `entries` as Git leaves them when the two sides are called `ours` and `theirs`: a moved file that met another holds
    /// its merged version, with those names at its markers.
    pub fn laid_out(&self, repo: &Repository, ours: &str, theirs: &str) -> Result<Vec<MergedEntry>> {
        let base = self.bases.first().copied();
        let labels = Labels { ours: ours.to_string(), ..Labels::for_merge(theirs, base, self.bases.len() > 1, 7) };
        Ok(settled(repo, self, &labels, super::merge_state::conflict_style(repo))?.entries.into_owned())
    }

    /// Writes the tree of a clean merge. `Index::write_tree_to` checks that every blob exists, which costs a file
    /// lookup for each of the files of the tree when the objects are loose (seconds, with 10,000 files); the entries come
    /// from commits, so the objects are known to be there.
    pub fn write_tree(&self, repo: &Repository) -> Result<Oid> {
        anyhow::ensure!(self.is_clean(), "a merge with conflicts has no tree");
        let entries: Vec<(&[u8], u32, Oid)> = self.entries.iter().map(|e| (e.path.as_slice(), e.mode, e.id)).collect();
        self.write_entries(repo, &entries)
    }

    /// The tree of `entries` (sorted by path, stage 0 only): the merged tree, or the tree of the working folder with
    /// the conflict markers in it.
    pub fn write_entries(&self, repo: &Repository, entries: &[(&[u8], u32, Oid)]) -> Result<Oid> {
        write_level(repo, entries, &self.known_trees)
    }

    /// The entries with every folder line replaced by the files under it (with their modes as the tree has them),
    /// sorted: what libgit2's index of the same merge holds. Reads every folder it lists; for tests and checks.
    pub fn files(&self, repo: &Repository) -> Result<Vec<MergedEntry>> {
        let mut out = Vec::new();
        for entry in &self.entries {
            if !is_folder(entry.mode) {
                out.push(entry.clone());
                continue;
            }
            let mut open = vec![(entry.id, entry.path.clone())];
            while let Some((id, folder)) = open.pop() {
                for entry in repo.find_tree(id)?.iter() {
                    let (path, mode) = (joined(&folder, entry.name_bytes()), entry.filemode_raw() as u32);
                    if is_folder(mode) {
                        open.push((entry.id(), path));
                    } else {
                        out.push(MergedEntry { path, stage: 0, mode, id: entry.id() });
                    }
                }
            }
        }
        out.sort();
        Ok(out)
    }
}

/// A result that holds a file and a folder of one name. It is found before anything is changed.
#[derive(Debug)]
pub struct BothNames(String);

impl std::fmt::Display for BothNames {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the result would hold '{}' both as a file and as a folder, which Git never writes", self.0)
    }
}

impl std::error::Error for BothNames {}

/// The tree of `entries` (paths relative to it, sorted), each directory written once, bottom up. The object is built
/// by hand: libgit2's tree builder looks each entry up in the object database, as `write_tree_to` does. `known` are
/// the trees of the same folder on our side, their side and the base: a folder that comes out as one of them is
/// reachable and exists, so it is not written (writing it would look it up and touch its file, which costs a file
/// operation for every folder of a large repository, as `ort` avoids by reusing the sides' trees).
///
/// (The folders are a list and no function that calls itself, here and in the other walks of this file: a job may have half a
/// megabyte of stack.)
fn write_level(repo: &Repository, entries: &[(&[u8], u32, Oid)], known: &[Oid]) -> Result<Oid> {
    /// A folder whose tree is being made: the entries `from..to` lie in it, below the first `skip` bytes of their paths.
    struct Open<'e, 'r> {
        name: &'e [u8],
        skip: usize,
        from: usize,
        to: usize,
        known: Vec<(Oid, Folder<'r>)>,
        level: Vec<Line<'e>>,
    }
    let trees = Trees::of(repo)?;
    let opened = |id: Oid| Some((id, Folder::open(repo, &trees, id).ok()?));
    let known = known.iter().filter_map(|id| opened(*id)).collect();
    let mut open = vec![Open { name: b"", skip: 0, from: 0, to: entries.len(), known, level: Vec::new() }];
    loop {
        let depth = open.len();
        let folder = open.last_mut().expect("the last one returns");
        if folder.from == folder.to {
            let id = write_lines(&trees, &mut folder.level, &folder.known)?;
            let name = folder.name;
            open.pop();
            let Some(above) = open.last_mut() else { return Ok(id) };
            above.level.push((name, TREE_MODE, id));
            continue;
        }
        let (path, mode, id) = entries[folder.from];
        let path = &path[folder.skip..];
        let Some(slash) = path.iter().position(|b| *b == b'/') else {
            folder.level.push((path, mode, id));
            folder.from += 1;
            continue;
        };
        crate::native::check_tree_depth(depth).map_err(anyhow::Error::msg)?;
        let name = &path[..slash];
        let (from, skip, name_and_slash) = (folder.from, folder.skip, &path[..=slash]);
        folder.from +=
            entries[from..folder.to].iter().take_while(|(path, ..)| path[skip..].starts_with(name_and_slash)).count();
        let below = folder.known.iter().filter_map(|(_, tree)| match tree.get(name)? {
            (id, mode) if is_folder(mode) => opened(id),
            _ => None,
        });
        let (known, skip, to) = (below.collect(), skip + slash + 1, folder.from);
        open.push(Open { name, skip, from, to, known, level: Vec::new() });
    }
}

/// A line of a tree: the name, the mode and the id.
type Line<'e> = (&'e [u8], u32, Oid);

/// The tree with these lines, written unless it is one of `known`.
fn write_lines(trees: &Trees<'_>, level: &mut [Line<'_>], known: &[(Oid, Folder<'_>)]) -> Result<Oid> {
    // Git writes no tree with a file and a folder of one name (`verify_cache`): it would hide one of them
    let mut names: Vec<&[u8]> = level.iter().map(|(name, ..)| *name).collect();
    names.sort_unstable();
    if let Some(pair) = names.windows(2).find(|pair| pair[0] == pair[1]) {
        let name = String::from_utf8(pair[0].to_vec()).unwrap_or_else(|_| pair[0].escape_ascii().to_string());
        return Err(anyhow::Error::new(BothNames(name)));
    }
    // (Git sorts a folder as if its name ended in `/`)
    level.sort_by(|a, b| in_a_tree((a.0, is_folder(a.1)), (b.0, is_folder(b.1))));
    let mut bytes: Vec<u8> =
        Vec::with_capacity(level.iter().map(|(name, _, id)| name.len() + id.as_bytes().len() + 8).sum());
    for (name, mode, id) in level.iter() {
        match mode {
            0o100644 => bytes.extend_from_slice(b"100644 "),
            mode => bytes.extend_from_slice(format!("{mode:o} ").as_bytes()),
        }
        bytes.extend_from_slice(name);
        bytes.push(0);
        bytes.extend_from_slice(id.as_bytes());
    }
    if let Some((id, _)) = known.iter().find(|(_, tree)| tree.is_text(&bytes)) {
        return Ok(*id);
    }
    Ok(trees.write(bytes)?)
}

/// The diff a content merge is made with. Near repeated lines the result depends on it: the layout of a conflict, whether
/// there is one, and also the text of a clean merge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Algorithm {
    Myers,
    Minimal,
    Patience,
    Histogram,
}

impl Algorithm {
    /// The diff that merges, cherry-picks and stash applies are made with: the one `diff.algorithm` names, else the
    /// histogram (test `a_clean_merge_has_gits_text_where_the_algorithms_differ`). A name that is none of them is
    /// refused, where `git merge` stops too (test `an_algorithm_git_does_not_know_is_declined_by_name`).
    pub fn of_merges(config: &git2::Config) -> std::result::Result<Algorithm, Refusal> {
        const KEY: &str = "diff.algorithm";
        let Ok(entry) = config.get_entry(KEY) else { return Ok(Algorithm::Histogram) };
        let value = if entry.has_value() { entry.value().unwrap_or("").to_ascii_lowercase() } else { String::new() };
        match value.as_str() {
            "myers" | "default" => Ok(Algorithm::Myers),
            "minimal" => Ok(Algorithm::Minimal),
            "patience" => Ok(Algorithm::Patience),
            "histogram" => Ok(Algorithm::Histogram),
            _ => refuse_as_git(
                "settings: diff.algorithm",
                format!("the setting diff.algorithm is {value:?}, which Git does not know"),
                "Correct the setting and try again",
            ),
        }
    }

    fn merge_options(self) -> MergeOptions {
        let mut options = MergeOptions::new();
        match self {
            Algorithm::Myers => {}
            Algorithm::Minimal => {
                options.minimal(true);
            }
            Algorithm::Patience => {
                options.patience(true);
            }
            Algorithm::Histogram => {
                options.histogram(true);
            }
        }
        options
    }

    pub(super) fn file_options(self) -> MergeFileOptions {
        let mut options = MergeFileOptions::new();
        match self {
            Algorithm::Myers => {}
            Algorithm::Minimal => {
                options.minimal(true);
            }
            Algorithm::Patience => {
                options.patience(true);
            }
            Algorithm::Histogram => {
                options.histogram(true);
            }
        }
        options
    }
}

/// The settings that change how Git merges, read once.
struct Settings {
    /// rename detection is on (`merge.renames`, else `diff.renames`)
    renames: bool,
    /// folders that moved are followed (`merge.directoryRenames` is `true` or `conflict`; the default is `conflict`)
    directory_renames: bool,
    /// `merge.renormalize`
    renormalize: bool,
    /// the most files Git pairs by content (`merge.renameLimit`, else `diff.renameLimit`)
    rename_limit: Option<(i64, &'static str)>,
    /// What libgit2 is told of the two limits.
    limits: Limits,
    /// `diff.algorithm`
    algorithm: Algorithm,
}

/// The rename limits libgit2 is told, so that all of a merge follows what was set when it began. (Test
/// `the_limits_libgit2_is_told_are_those_it_would_read`.)
#[derive(Clone, Copy)]
struct Limits {
    /// of a search in one side: `diff.renameLimit`
    side: usize,
    /// of the merge: `merge.renameLimit`, else `diff.renameLimit`
    merge: u32,
}

impl Limits {
    /// What a merge tells libgit2. A small limit would only make it miss moved files that Git finds, as it counts otherwise: where
    /// one matters to Git, the merge is refused ([`within_rename_limit`]). So it is told no less than without a setting.
    fn read(config: &git2::Config) -> Limits {
        let Limits { side, merge } = Limits::as_libgit2_reads(config);
        Limits { side: side.max(1_000), merge: merge.max(1_000) }
    }

    fn as_libgit2_reads(config: &git2::Config) -> Limits {
        // (0 counts as not set, and so does what is no number)
        let number = |key: &str| config.get_i32(key).ok().filter(|limit| *limit != 0);
        let diff = number("diff.renamelimit");
        Limits {
            // (a negative one is as good as none)
            side: diff.map_or(1_000, |limit| usize::try_from(limit).unwrap_or(usize::MAX)),
            merge: number("merge.renamelimit").or(diff).and_then(|limit| u32::try_from(limit).ok()).unwrap_or(1_000),
        }
    }
}

/// What decides how a merge goes, read once before its first step: also the merges of merge bases, however many they are,
/// follow what was set then. (Each attributes file is read when a file is asked for that it may name, and not again.)
struct Rules<'a> {
    /// See [`compute_without`].
    skip: &'a [&'a str],
    route: Route,
    settings: Settings,
    drivers: Drivers,
    attributes: MergeAttributes<'a>,
    /// How the conflicts of merge bases are marked.
    style: super::merge_state::Style,
    /// [`MOST_MARKED_LEVELS`], or fewer in a test.
    most_marked_levels: usize,
}

impl<'a> Rules<'a> {
    fn read(
        repo: &'a Repository,
        skip: &'a [&'a str],
        route: Route,
    ) -> Result<std::result::Result<Rules<'a>, Refusal>> {
        let Ok(config) = crate::config_value::as_they_are(repo) else {
            return Ok(refuse_as_git(
                "settings: unreadable",
                "the Git configuration cannot be read",
                "Correct it and try again",
            ));
        };
        let settings = match read_settings(&config, skip) {
            Ok(settings) => settings,
            Err(refusal) => return Ok(Err(refusal)),
        };
        Ok(Ok(Rules {
            skip,
            route,
            settings,
            drivers: Drivers::read(&config)?,
            attributes: MergeAttributes::new(repo),
            style: super::merge_state::conflict_style(repo),
            most_marked_levels: MOST_MARKED_LEVELS,
        }))
    }

    /// Whether libgit2, which has just merged and reads the attributes for itself, still finds what the merge began with, for
    /// the files of `paths`. (The settings it is told: [`Limits`] and `merge.default`.)
    fn are_libgit2s(&self, paths: &BTreeSet<Vec<u8>>) -> bool {
        self.skip.contains(&"attributes")
            || paths.iter().all(|path| match self.attributes.of(path) {
                Ok(_) => self.attributes.of_both(path).is_ok(),
                Err(_) => true,
            })
    }
}

/// A value that Git can't read either, in its words.
fn unreadable<T>(reason: &'static str, why: config_value::Unusable) -> std::result::Result<T, Refusal> {
    refuse_as_git(reason, why.to_string(), "Correct it, or remove it")
}

fn read_settings(config: &git2::Config, skip: &[&str]) -> std::result::Result<Settings, Refusal> {
    let mut settings = Settings {
        renames: true,
        directory_renames: true,
        renormalize: false,
        rename_limit: None,
        limits: Limits::read(config),
        algorithm: Algorithm::of_merges(config)?,
    };
    let read =
        |key: &str, reason: &'static str| config_value::setting(config, key).or_else(|why| unreadable(reason, why));
    let not_followed = |key: &str, value: &str| format!("the setting {key} is {value}, which is not followed here");
    let reason = "settings: merge.renormalize";
    if let Some(found) = read("merge.renormalize", reason)? {
        settings.renormalize = found.flag().or_else(|why| unreadable(reason, why))?;
    }
    // (a word Git does not know is `conflict` for it, and no value at all stops it)
    let reason = "settings: merge.directoryRenames";
    if let Some(found) = read("merge.directoryrenames", reason)? {
        found.bytes().or_else(|why| unreadable(reason, why))?;
        settings.directory_renames = found.flag() != Ok(false);
    }
    // Git 2.56 follows `merge.renames`, else `diff.renames`: false switches rename detection off (a rename met by an
    // edit is then a modify/delete conflict), as `merge`, `merge-tree` and `cherry-pick` do alike (probed). Git 2.46's
    // `merge` and `merge-tree` ignored a false value; the engine follows the newest Git, the one CI uses. Git reads both
    // in any case, and stops at one without a value. (`copies` looks for copies too: not reproduced where it counts.)
    let mut copies = None;
    for (key, reason) in [("diff.renames", "settings: diff.renames"), ("merge.renames", "settings: merge.renames")] {
        let Some(found) = read(key, reason)? else { continue };
        let word = found.text().or_else(|why| unreadable(reason, why))?;
        if ["copies", "copy"].iter().any(|copies| copies.eq_ignore_ascii_case(word)) {
            copies = Some((reason, not_followed(key, word)));
        } else {
            settings.renames = found.flag().or_else(|why| unreadable(reason, why))?;
            copies = None;
        }
    }
    if let Some((reason, detail)) = copies {
        gate!(skip, reason, detail);
    }
    for (key, reason) in
        [("diff.renamelimit", "settings: diff.renameLimit"), ("merge.renamelimit", "settings: merge.renameLimit")]
    {
        let Some(found) = read(key, reason)? else { continue };
        match found.number().or_else(|why| unreadable(reason, why))? {
            limit if limit > 0 => settings.rename_limit = Some((limit.into(), reason)),
            limit => gate!(skip, reason, not_followed(key, &limit.to_string())),
        }
    }
    Ok(settings)
}

/// Whether Git, with `limit` set, would stop pairing renames by content for this side (it then pairs only exact
/// copies): the counts it compares are those left after the exact pairs, so the counts of all added and deleted files
/// are an upper bound; when even they are within the limit, the limit changes nothing.
fn within_rename_limit(side: &Side, limit: i64) -> bool {
    let (adds, dels) = (side.added.len() as i64, side.deleted.len() as i64);
    (adds <= limit || dels <= limit) && adds.saturating_mul(dels) <= limit.saturating_mul(limit)
}

fn blob_text(repo: &Repository, id: Oid) -> Option<String> {
    repo.find_blob(id).ok().map(|b| String::from_utf8_lossy(b.content()).into_owned())
}

fn mentions_merge(text: &str) -> bool {
    text.lines().any(|line| {
        let line = line.trim();
        !line.starts_with('#')
            && line.split_whitespace().skip(1).any(|word| {
                let word = word.trim_start_matches(['-', '!']);
                word == "merge" || word.starts_with("merge=")
            })
    })
}

/// The first attributes file (any `.gitattributes` of the trees, `info/attributes`, the user's and the system's file) whose
/// text (bytes: a comment in another encoding hides no rule) `mentions` something of interest.
fn scan_attributes(
    repo: &Repository,
    trees: &[&Tree<'_>],
    mentions: fn(&str) -> bool,
) -> std::result::Result<Option<String>, git2::Error> {
    for tree in trees {
        let mut hit: Option<String> = None;
        let walked = tree.walk(git2::TreeWalkMode::PreOrder, |root, entry| {
            if entry.name().ok() == Some(".gitattributes")
                && entry.kind() == Some(git2::ObjectType::Blob)
                && let Some(text) = blob_text(repo, entry.id())
                && mentions(&text)
            {
                hit = Some(format!("{root}.gitattributes"));
                return git2::TreeWalkResult::Abort;
            }
            git2::TreeWalkResult::Ok
        });
        if hit.is_some() {
            return Ok(hit);
        }
        walked?;
    }
    let info = repo.path().join("info").join("attributes");
    let common = repo.commondir().join("info").join("attributes");
    let read = |path: &std::path::Path| std::fs::read(path).ok().map(|b| String::from_utf8_lossy(&b).into_owned());
    for path in [info, common] {
        if read(&path).is_some_and(|text| mentions(&text)) {
            return Ok(Some("info/attributes".to_string()));
        }
    }
    let mut files = crate::config_context::active_attribute_files();
    if let Ok(config) = crate::config_value::as_they_are(repo) {
        match config.get_path("core.attributesfile") {
            // it takes the place of the person's standard file
            Ok(file) => files = files.into_iter().filter(|(_, own)| !own).chain([(file, true)]).collect(),
            Err(error) if error.code() == git2::ErrorCode::NotFound => {}
            // Git may find the file (another user's folder, a name that is not UTF-8)
            Err(_) => return Ok(Some("core.attributesFile, which cannot be followed here, perhaps".to_string())),
        }
    }
    if files.iter().any(|(file, _)| read(file).is_some_and(|text| mentions(&text))) {
        return Ok(Some("the attributes file".to_string()));
    }
    Ok(None)
}

/// The attributes file that sets `conflict-marker-size`, for a merge that ends in a conflict: the markers here have Git's
/// usual size. Our own tree, the merged files and the files outside are looked at.
pub(super) fn marker_size_attribute(repo: &Repository, computed: &Computed) -> Result<Option<String>> {
    let mentions = |text: &str| {
        text.lines().map(str::trim).any(|line| {
            !line.starts_with('#')
                && line.split_whitespace().skip(1).any(|word| word.starts_with("conflict-marker-size"))
        })
    };
    let ours = repo.head().ok().and_then(|head| head.peel_to_tree().ok());
    let trees: Vec<&Tree<'_>> = ours.iter().collect();
    let asked = |path: &Vec<u8>| computed.asked.get(path);
    if let Some(path) =
        computed.conflicts.iter().find(|path| asked(path).is_some_and(|asked| asked.marker_size)).or_else(|| {
            let others = computed.conflicts.iter().filter(|path| asked(path).is_none());
            first_with_attribute(repo, others, "conflict-marker-size")
        })
    {
        return Ok(Some(format!("an attributes file (for {})", path_text(path))));
    }
    let found = scan_attributes(repo, &trees, mentions).map_err(|e| super::fatal(&e))?;
    Ok(found.or_else(|| {
        let mut files =
            computed.entries.iter().filter(|e| e.path.split(|b| *b == b'/').next_back() == Some(b".gitattributes"));
        files
            .find(|entry| blob_text(repo, entry.id).is_some_and(|text| mentions(&text)))
            .map(|entry| String::from_utf8_lossy(&entry.path).into_owned())
    }))
}

/// An `ident` or `filter` attribute (set, unset or given a value).
fn mentions_conversion(text: &str) -> bool {
    text.lines().any(|line| {
        let line = line.trim();
        !line.starts_with('#')
            && line.split_whitespace().skip(1).any(|word| {
                let word = word.trim_start_matches(['-', '!']);
                word == "ident" || word == "filter" || word.starts_with("filter=")
            })
    })
}

/// A `merge` attribute in any `.gitattributes` of the three trees, in `info/attributes` or in the user's attributes
/// file.
///
/// A merge attribute only picks how the versions of a file that both sides changed are merged, so the refusal is made only
/// when there is such a file: the same path edited or added on both sides, or a moved file whose source or destination the
/// other side touched.
fn refuse_merge_attributes(
    repo: &Repository,
    trees: &[&Tree<'_>],
    mine: &Side,
    theirs: &Side,
) -> std::result::Result<(), Refusal> {
    // what the attributes could change is asked first: the scan reads every folder of the trees
    if !needs_content_merge(mine, theirs) {
        return Ok(());
    }
    let Some(what) = scan_attributes(repo, trees, mentions_merge).or_else(|e| unread(&e))? else { return Ok(()) };
    refuse(
        "attributes",
        format!("the attributes file {what} sets how files are merged, which is not followed for these files"),
    )
}

/// The first of `paths` that has the attribute `name` where it is asked for as Git asks when it merges a file: in the
/// working folder's `.gitattributes` too, committed or not, and by a macro (`binary` is `-merge`). One that cannot be
/// asked for counts.
fn first_with_attribute<'p>(
    repo: &Repository,
    paths: impl IntoIterator<Item = &'p Vec<u8>>,
    name: &str,
) -> Option<&'p Vec<u8>> {
    paths.into_iter().find(|path| {
        let Some(path) = crate::paths::from_bytes(path) else { return true };
        !matches!(repo.get_attr_bytes(&path, name, git2::AttrCheckFlags::FILE_THEN_INDEX), Ok(None))
    })
}

/// The attributes of a file to be merged by content, as Git's merge reads them: from the working folder's
/// `.gitattributes` (never the index's, which its merge has none of), `info/attributes`, the person's and the system's
/// file.
struct MergeAttributes<'r> {
    repo: &'r Repository,
    /// `None`: a repository with no working folder.
    reader: Option<std::result::Result<Attributes, String>>,
    /// The answers so far: a merge asks for a file more than once.
    known: std::cell::RefCell<BTreeMap<Vec<u8>, std::result::Result<FileAttributes, String>>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileAttributes {
    merge: Setting,
    /// `conflict-marker-size` is set, to anything.
    marker_size: bool,
    /// `ident`, a `filter` or a `working-tree-encoding` applies.
    converts: bool,
}

impl MergeAttributes<'_> {
    fn new(repo: &Repository) -> MergeAttributes<'_> {
        let reader = repo.workdir().map(|_| {
            let files = crate::config_context::active_attribute_files();
            let file = |own: bool| files.iter().find(|(_, of)| *of == own).map(|(file, _)| file.clone());
            let config = repo.config().map_err(|error| crate::config_value::said(&error))?;
            Attributes::for_repository(repo, &config, file(false), file(true))
                .map_err(|decline| decline.reason().to_string())
        });
        MergeAttributes { repo, reader, known: Default::default() }
    }

    fn of(&self, path: &[u8]) -> std::result::Result<Setting, String> {
        if let Some(known) = self.known.borrow().get(path) {
            return known.clone().map(|known| known.merge);
        }
        let answer = self.ask(path);
        self.known.borrow_mut().insert(path.to_vec(), answer.clone());
        answer.map(|answer| answer.merge)
    }

    fn converts(&self, path: &[u8]) -> std::result::Result<bool, String> {
        self.of(path)?;
        Ok(self.known.borrow().get(path).is_none_or(|known| known.as_ref().is_ok_and(|known| known.converts)))
    }

    fn ask(&self, path: &[u8]) -> std::result::Result<FileAttributes, String> {
        match (&self.reader, std::str::from_utf8(path)) {
            (Some(Ok(reader)), Ok(path)) => {
                let found = reader.resolve(path, &NoIndex).map_err(|decline| decline.reason().to_string())?;
                let config = self.repo.config().map_err(|error| crate::config_value::said(&error))?;
                let found = crate::filter_commands::without_idle(&config, found);
                Ok(FileAttributes {
                    merge: found.get("merge"),
                    marker_size: found.get("conflict-marker-size") != Setting::Unspecified,
                    converts: crate::native_patch::convert::is_ident(&found)
                        || crate::native_patch::convert::unconverted(&found).is_some(),
                })
            }
            (Some(Err(reason)), _) => Err(reason.clone()),
            // the reader takes names that are text only: libgit2 is asked whether anything is set at all
            _ if self.by_libgit2(path)? == Setting::Unspecified => Ok(FileAttributes {
                merge: Setting::Unspecified,
                marker_size: first_with_attribute(self.repo, [&path.to_vec()], "conflict-marker-size").is_some(),
                converts: true,
            }),
            _ => Err("its merge attribute cannot be read as Git reads it".to_string()),
        }
    }

    /// The `merge` attribute libgit2's merge finds when it asks for itself, also in the index.
    fn by_libgit2(&self, path: &[u8]) -> std::result::Result<Setting, String> {
        let Some(path) = crate::paths::from_bytes(path) else { return Err("its name is not text".to_string()) };
        let value = self
            .repo
            .get_attr_bytes(&path, "merge", git2::AttrCheckFlags::FILE_THEN_INDEX)
            .map_err(|error| error.message().to_string())?;
        Ok(match git2::AttrValue::always_bytes(value) {
            git2::AttrValue::True => Setting::Set,
            git2::AttrValue::False => Setting::Unset,
            git2::AttrValue::Unspecified => Setting::Unspecified,
            git2::AttrValue::String(name) => Setting::Value(name.to_string()),
            git2::AttrValue::Bytes(name) => match std::str::from_utf8(name) {
                Ok(name) => Setting::Value(name.to_string()),
                Err(_) => return Err("its merge attribute is not text".to_string()),
            },
        })
    }

    /// [`MergeAttributes::of`] for a file that libgit2 merges: it must read the same, else why that cannot be had.
    fn of_both(&self, path: &[u8]) -> std::result::Result<Setting, String> {
        let ours = self.of(path)?;
        if ours != self.by_libgit2(path)? {
            return Err(
                "an attributes file is read in another way by Git (the index has one that the working folder has \
                        not, or a link)"
                    .to_string(),
            );
        }
        Ok(ours)
    }
}

/// How Git merges the content of a file, apart from a driver of the person's own ([`Drivers`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BuiltIn {
    Text,
    /// It does not: our side stays in the working folder and the file is in conflict.
    Binary,
    Union,
}

impl BuiltIn {
    /// What the `merge` attribute says of it, and `merge.default` where it says nothing.
    fn of(setting: &Setting, default: Option<&[u8]>) -> BuiltIn {
        let name = match setting {
            Setting::Set => return BuiltIn::Text,
            Setting::Unset => return BuiltIn::Binary,
            Setting::Unspecified => default.unwrap_or(b"text"),
            Setting::Value(name) => name.as_bytes(),
        };
        match name {
            b"binary" => BuiltIn::Binary,
            b"union" => BuiltIn::Union,
            // a name nothing defines is the text merge too
            _ => BuiltIn::Text,
        }
    }
}

/// What decides how the conflicts of one merge are laid out: the merge attributes and `merge.default`, read once.
pub(super) struct ContentRules<'r> {
    attributes: MergeAttributes<'r>,
    default: Option<Vec<u8>>,
}

impl ContentRules<'_> {
    pub(super) fn read(repo: &Repository) -> Result<ContentRules<'_>> {
        let config = crate::config_value::as_they_are(repo)?;
        Ok(ContentRules { attributes: MergeAttributes::new(repo), default: Drivers::read(&config)?.default })
    }

    /// The way Git merges the conflicted file at `path` by its merge attribute (or `merge.default`). The error is why that
    /// cannot be told.
    pub(super) fn way(&self, path: &[u8]) -> std::result::Result<BuiltIn, String> {
        self.attributes.of(path).map(|setting| BuiltIn::of(&setting, self.default.as_deref()))
    }
}

/// Refuses for the files of `paths`, which have to be merged by content, whose merge attribute is not followed here: the
/// built-in drivers are, for a file that kept its name (`at_their_name`) in a merge of one base without
/// `merge.renormalize` (Git then reads the merged `.gitattributes`).
fn refuse_attribute_of(
    drivers: &Drivers,
    attributes: &MergeAttributes<'_>,
    paths: &BTreeSet<Vec<u8>>,
    at_their_name: &BTreeSet<Vec<u8>>,
    renormalize: bool,
) -> std::result::Result<(), Refusal> {
    for path in paths {
        // (with `merge.renormalize` Git reads the merged `.gitattributes`: the index's, which libgit2 sees, may tell)
        let asked = if renormalize { attributes.of_both(path) } else { attributes.of(path) };
        let setting = match asked {
            Ok(setting) => setting,
            Err(why) => return refuse("attributes", format!("how '{}' is to be merged: {why}", path_text(path))),
        };
        let followed = match BuiltIn::of(&setting, drivers.default.as_deref()) {
            BuiltIn::Text => !renormalize || setting == Setting::Unspecified,
            BuiltIn::Binary | BuiltIn::Union => !renormalize && at_their_name.contains(path),
        };
        if !followed {
            return refuse(
                "attributes",
                format!(
                    "a merge attribute (or merge.default) is set for '{}', which is not followed here for this file",
                    path_text(path)
                ),
            );
        }
    }
    Ok(())
}

/// Whether some file has to be merged by content: changed (or added) on both sides, or moved on one side and touched
/// at either end on the other.
fn needs_content_merge(mine: &Side, theirs: &Side) -> bool {
    mine.modified.keys().any(|k| theirs.modified.contains_key(k))
        || mine.added.keys().any(|k| theirs.added.contains_key(k))
        || [(mine, theirs), (theirs, mine)]
            .into_iter()
            .any(|(a, b)| a.renames.iter().any(|(src, dst)| touched(b, src) || touched(b, dst)))
}

/// The merge drivers of the user's own: Git runs them as programs, which this engine does not.
struct Drivers {
    /// Every `<name>` with a `merge.<name>.<key>` setting: Git knows the driver then, over a built-in one of that name,
    /// and fails when no program is set for it.
    own: BTreeSet<Vec<u8>>,
    /// `merge.default`: the driver of a file without a `merge` attribute.
    default: Option<Vec<u8>>,
    /// `merge.default` without a value, which is an error to Git once it has to merge a file.
    broken: bool,
}

impl Drivers {
    fn read(config: &git2::Config) -> Result<Drivers> {
        let mut drivers = Drivers { own: BTreeSet::new(), default: None, broken: false };
        let mut entries = config.entries(None)?;
        while let Some(entry) = entries.next() {
            let entry = entry?;
            // the section and the key are in small letters, a subsection is as it was written
            let Some(rest) = entry.name_bytes().strip_prefix(b"merge.") else { continue };
            if let Some(at) = rest.iter().rposition(|b| *b == b'.') {
                drivers.own.insert(rest[..at].to_vec());
            } else if rest == b"default" {
                if entry.has_value() {
                    drivers.default = Some(entry.value_bytes().to_vec());
                } else {
                    drivers.broken = true;
                }
            }
        }
        Ok(drivers)
    }

    /// The driver of a file without a `merge` attribute, for libgit2: without the setting it is the text merge.
    /// (One without a value is refused before a file is merged.)
    fn for_libgit2(&self) -> std::ffi::CString {
        let name = self.default.as_deref().filter(|_| !self.broken).unwrap_or(b"text");
        std::ffi::CString::new(name).expect("a setting has no NUL")
    }

    /// Whether no file can meet one of them: nothing has to be asked for any path.
    fn none(&self) -> bool {
        self.own.is_empty() && !self.broken
    }

    /// The driver of the user's own that Git runs to merge the file at `path`, as Git looks it up: the `merge`
    /// attribute (the working folder's `.gitattributes` first, then the index's), set is the text merge, unset is the
    /// binary one, not named is `merge.default`.
    fn of(&self, repo: &Repository, path: &[u8]) -> Result<Option<String>> {
        #[cfg(unix)]
        let path = {
            use std::os::unix::ffi::OsStrExt;
            std::path::Path::new(std::ffi::OsStr::from_bytes(path))
        };
        #[cfg(not(unix))]
        let Ok(path) = std::str::from_utf8(path).map(std::path::Path::new) else {
            // its attributes cannot be asked for here
            return Ok(Some("?".to_string()));
        };
        let value = repo.get_attr_bytes(path, "merge", git2::AttrCheckFlags::FILE_THEN_INDEX)?;
        let name = match git2::AttrValue::always_bytes(value) {
            git2::AttrValue::True | git2::AttrValue::False => return Ok(None),
            git2::AttrValue::Unspecified => match &self.default {
                Some(name) => name.as_slice(),
                None => return Ok(None),
            },
            git2::AttrValue::Bytes(name) => name,
            git2::AttrValue::String(name) => name.as_bytes(),
        };
        Ok(self.own.contains(name).then(|| String::from_utf8_lossy(name).into_owned()))
    }

    /// Refuses when one of `paths`, files that have to be merged by content, has a driver of the user's own.
    fn refuse(&self, repo: &Repository, paths: &BTreeSet<Vec<u8>>) -> Result<std::result::Result<(), Refusal>> {
        for path in paths {
            if self.broken {
                return Ok(refuse_as_git(
                    "merge driver",
                    "the setting merge.default has no value, which stops Git too",
                    "Give it a value or remove it, and try again",
                ));
            }
            if let Some(name) = self.of(repo, path)? {
                return Ok(refuse(
                    "merge driver",
                    format!(
                        "'{}' is to be merged by a program of its own (the merge driver '{name}'), which is not run here",
                        path_text(path)
                    ),
                ));
            }
        }
        Ok(Ok(()))
    }
}

/// The new blob of a regular file whose content the side changed at its own name.
fn edited(side: &Side, path: &[u8]) -> Option<Oid> {
    let (old, new) = side.blobs.get(path)?;
    let (_, mode) = side.modified.get(path)?;
    (old != new && kind_of(*mode) == 0).then_some(*new)
}

/// The regular files both sides changed (or added), each to another content, at their own names: what Git merges by
/// content and says `Auto-merging` for. A file only one side gave a new content is taken as it is, also when the other
/// side changed its mode.
fn edited_on_both_sides(mine: &Side, theirs: &Side) -> BTreeSet<Vec<u8>> {
    let mut paths = BTreeSet::new();
    for path in mine.blobs.keys() {
        if let (Some(ours), Some(their)) = (edited(mine, path), edited(theirs, path))
            && ours != their
        {
            paths.insert(path.clone());
        }
    }
    for (path, (mode, id)) in &mine.added {
        if let Some((their_mode, their_id)) = theirs.added.get(path)
            && id != their_id
            && kind_of(*mode) == 0
            && kind_of(*their_mode) == 0
        {
            paths.insert(path.clone());
        }
    }
    paths
}

/// The files Git merges by content when it merges two sides of one base: [`edited_on_both_sides`], and both names of a
/// file that moved and met an edit.
fn merged_by_content(mine: &Side, theirs: &Side) -> BTreeSet<Vec<u8>> {
    let mut paths = edited_on_both_sides(mine, theirs);
    for (a, b) in [(mine, theirs), (theirs, mine)] {
        // whether the move also changed the content
        let changed = |side: &Side, src: &[u8], dst: &[u8]| {
            side.deleted.get(src).map(|(_, id)| id) != side.added.get(dst).map(|(_, id)| id)
        };
        for (src, dst) in &a.renames {
            let other =
                edited(b, src).is_some() || b.renames.iter().any(|(old, new)| old == src && changed(b, old, new));
            if (changed(a, src, dst) && other) || b.added.contains_key(dst) {
                paths.extend([src.clone(), dst.clone()]);
            }
        }
    }
    paths
}

/// (source, destination, the other side deleted the source)
type RenamePairs = Vec<(Vec<u8>, Vec<u8>, bool)>;

/// What one side did to the paths of the base, and the renames it may have made.
struct Side {
    added: BTreeMap<Vec<u8>, (u32, Oid)>,
    deleted: BTreeMap<Vec<u8>, (u32, Oid)>,
    /// path, (old mode, new mode)
    modified: BTreeMap<Vec<u8>, (u32, u32)>,
    typechanged: BTreeSet<Vec<u8>>,
    /// The old and new blob of each modified path (read only for a path whose mode changed, to see if it is binary:
    /// libgit2 does not merge a binary file whose mode and content both changed as Git does).
    blobs: BTreeMap<Vec<u8>, (Oid, Oid)>,
    /// (old, new) pairs that Git or libgit2 may see as a rename: identical blobs, or a score of 35 percent or more
    /// by Git's own measure, or a pair libgit2 finds at 30 percent
    renames: Vec<(Vec<u8>, Vec<u8>)>,
    /// a deleted blob that matches several added ones, or the reverse
    ambiguous: bool,
    /// More paths were added and deleted than are paired: `renames`, `ambiguous` and `firm` say nothing.
    unpaired: bool,
    /// The renames both Git and libgit2 are sure of: identical blobs, or a score of at least `FIRM` percent by Git's
    /// measure that libgit2 also finds at that threshold.
    firm: BTreeSet<(Vec<u8>, Vec<u8>)>,
    /// Every folder the changed walk opened (its path, `/` between names; "" for the top), with its entries in the base
    /// and in the tip: the folders whose tree differs, and nothing else.
    opened: BTreeMap<Vec<u8>, Opened>,
    /// The folders this side changed and the other left as the base has them, not opened: the merge takes them by their
    /// id (see [`both_sides`]). What changed in them is in none of the lists here.
    whole: BTreeSet<Vec<u8>>,
    /// The raw modes (before, after) of each path in `typechanged`: libgit2's rename search takes a kind change as a
    /// rename source when it was a file, and as a target when it became one.
    retyped: Vec<(u32, u32)>,
}

/// A folder's entries (name → raw mode and id) in the base and in the tip; empty where the folder is not there.
#[derive(Debug, Default)]
struct Opened {
    base: ByName,
    tip: ByName,
}

/// A folder's mode as Git writes it.
const TREE_MODE: u32 = 0o040000;

/// Whether a raw mode is a folder's, as libgit2's tree iterator tells (`S_ISDIR`: the kind bits only).
fn is_folder(mode: u32) -> bool {
    mode & 0o170000 == TREE_MODE
}

/// A submodule's entry.
const GITLINK_MODE: u32 = 0o160000;

impl Side {
    fn empty() -> Side {
        Side {
            added: BTreeMap::new(),
            deleted: BTreeMap::new(),
            modified: BTreeMap::new(),
            typechanged: BTreeSet::new(),
            blobs: BTreeMap::new(),
            renames: Vec::new(),
            ambiguous: false,
            unpaired: false,
            firm: BTreeSet::new(),
            opened: BTreeMap::new(),
            whole: BTreeSet::new(),
            retyped: Vec::new(),
        }
    }

    /// Every path the side added, deleted, modified or changed the kind of.
    fn changed(&self) -> BTreeSet<&Vec<u8>> {
        self.added
            .keys()
            .chain(self.deleted.keys())
            .chain(self.modified.keys())
            .chain(self.typechanged.iter())
            .collect()
    }
}

/// What changed between `base` and `tip` below `folder`, exactly as libgit2's tree diff with `include_typechange`
/// lists it (its tree iterators expand every folder and match paths byte for byte), but opening only the folders whose
/// tree differs: a folder with the same id on both sides holds no change, and is not read. Per path:
/// - the same raw mode and id (and not the zero id, which libgit2 counts as modified): no change;
/// - a folder on either side: its entries are compared below it (a folder that became a file is its files deleted and
///   the file added, and the reverse);
/// - a file, link or submodule on one side only: added or deleted;
/// - on both sides: a change of kind (`mode & 0o170000`) is a typechange, anything else a modification.
///
/// `other` is what the other side of the merge has at `folder`. A folder that is one in the base and here, and that the
/// other side has exactly as the base has it, is then not opened but listed in `whole`. `None`: every folder is opened.
fn changed_walk(repo: &Repository, base: Oid, tip: Oid, other: Option<Oid>, out: &mut Side) -> Result<()> {
    let trees = Trees::of(repo)?;
    let mut open: Vec<Below> = vec![(Vec::new(), 0, Some(base), Some(tip), other)];
    while let Some((path, depth, old, new, kept)) = open.pop() {
        crate::native::check_tree_depth(depth).map_err(anyhow::Error::msg)?;
        let [old, new, kept] = [old, new, kept].map(|id| id.map(|id| Folder::open(repo, &trees, id)).transpose());
        let (old, new, kept) = (old?, new?, kept?);
        open.extend(changed_in(old.as_ref(), new.as_ref(), other.map(|_| kept.as_ref()), &path, depth, out));
    }
    Ok(())
}

/// A folder to open: its path, how deep it is, and its tree in the base, the tip and the other side.
type Below = (Vec<u8>, usize, Option<Oid>, Option<Oid>, Option<Oid>);

/// What changed right in `folder`. Gives the folders below it to open, the first one last.
fn changed_in(
    base: Option<&Folder<'_>>,
    tip: Option<&Folder<'_>>,
    other: Option<Option<&Folder<'_>>>,
    folder: &[u8],
    depth: usize,
    out: &mut Side,
) -> Vec<Below> {
    let entries = |tree: Option<&Folder<'_>>| tree.map(|tree| ByName::of(tree, as_git_reads)).unwrap_or_default();
    let opened = Opened { base: entries(base), tip: entries(tip) };
    let mut below: Vec<Below> = Vec::new();
    for (name, [old, new]) in Together::of([&opened.base, &opened.tip]) {
        if old == new && old.is_some_and(|entry| entry.id.iter().any(|byte| *byte != 0)) {
            continue;
        }
        let (old, new) = (old.and_then(|entry| entry.leaf()), new.and_then(|entry| entry.leaf()));
        let mut path = folder.to_vec();
        if !path.is_empty() {
            path.push(b'/');
        }
        path.extend_from_slice(name);
        let folder_id = |entry: Option<(u32, Oid)>| entry.filter(|(mode, _)| is_folder(*mode)).map(|(_, id)| id);
        let (old_folder, new_folder) = (folder_id(old), folder_id(new));
        if old_folder.is_some() || new_folder.is_some() {
            let kept = other.flatten().and_then(|tree| tree.entry(name)).map(|(mode, id)| (as_git_reads(mode), id));
            if old_folder.is_some() && new_folder.is_some() && other.is_some() && kept == old {
                out.whole.insert(path);
                continue;
            }
            below.push((path.clone(), depth + 1, old_folder, new_folder, folder_id(kept)));
        }
        let file = |entry: Option<(u32, Oid)>| entry.filter(|(mode, _)| !is_folder(*mode));
        match (file(old), file(new)) {
            (None, None) => {}
            (Some(old), None) => {
                out.deleted.insert(path, old);
            }
            (None, Some(new)) => {
                out.added.insert(path, new);
            }
            (Some(old), Some(new)) if old.0 & 0o170000 != new.0 & 0o170000 => {
                out.typechanged.insert(path);
                out.retyped.push((old.0, new.0));
            }
            (Some(old), Some(new)) => {
                out.blobs.insert(path.clone(), (old.1, new.1));
                out.modified.insert(path, (old.0, new.0));
            }
        }
    }
    out.opened.insert(folder.to_vec(), opened);
    below.reverse();
    below
}

/// The mode Git reads for an entry of a tree: an early Git wrote others for files.
fn as_git_reads(mode: u32) -> u32 {
    match mode & 0o170000 {
        0o100000 if mode & 0o100 != 0 => 0o100755,
        0o100000 => 0o100644,
        _ => mode,
    }
}

/// `folder/name`, or `name` at the top.
fn joined(folder: &[u8], name: &[u8]) -> Vec<u8> {
    let mut path = folder.to_vec();
    if !path.is_empty() {
        path.push(b'/');
    }
    path.extend_from_slice(name);
    path
}

/// The modes libgit2's index keeps as they are (`index_create_mode`, and `valid_filemode` for conflicts): an entry of
/// another mode is rewritten (or refused) by libgit2, so a merge that has one goes to libgit2.
fn canonical(mode: u32) -> bool {
    matches!(mode, 0o100644 | 0o100755 | 0o120000 | 0o160000)
}

/// Whether the folders `side` changed are gone through entry by entry instead of being taken whole: `side` deleted a
/// file that the other side changed or deleted too (one end of a move that may matter), or removed a folder the other
/// side added a file to. This decides which old modes and empty folders stay in the merged tree, as `git merge` leaves
/// them (test `old_modes_and_empty_folders_are_kept_or_cleaned_as_git_does`). `merge.renames` is not asked.
fn opens_its_folders(side: &Side, other: &Side) -> bool {
    side.deleted.keys().any(|path| {
        other.modified.contains_key(path) || other.deleted.contains_key(path) || other.typechanged.contains(path)
    }) || side.opened.iter().any(|(folder, opened)| {
        added_to_a_removed_folder(opened, other.opened.get(folder))
            && side.deleted.keys().any(|path| path != folder && related(path, folder))
    })
}

/// Whether one side removed a folder (`removed`) and the other (`kept`) added a file right in it: Git then looks for
/// where the folder went, and opens every folder below it.
fn added_to_a_removed_folder(removed: &Opened, kept: Option<&Opened>) -> bool {
    !removed.base.is_empty()
        && removed.tip.is_empty()
        && kept.is_some_and(|kept| {
            kept.tip.iter().any(|entry| !is_folder(entry.mode) && kept.base.get(entry.name).is_none())
        })
}

/// The merge of one merge base with no rename to look for, built from what the two sides' changed walks opened
/// (S6, phase 2).
struct FromChanges<'a> {
    repo: &'a Repository,
    mine: &'a Side,
    theirs: &'a Side,
    /// Whether Git opens every folder our side, their side changed ([`opens_its_folders`]).
    opens: (bool, bool),
    /// the diff its contents are merged with
    algorithm: Algorithm,
    /// The merge attributes, and whether `merge.default` is set.
    attributes: &'a MergeAttributes<'a>,
    default: bool,
}

/// What [`FromChanges::merge`] gives.
#[derive(Default)]
struct Merged {
    entries: Vec<MergedEntry>,
    /// [`Computed::texts`], and the bytes in them.
    texts: BTreeMap<Oid, Vec<u8>>,
    kept: usize,
}

/// A folder being merged, the names in it that are left, and whether every folder below it is opened.
type OpenFolder<'a> = (Vec<u8>, Names<'a>, bool);

/// The names in a folder that is being merged.
struct Names<'a> {
    entries: Together<'a, 3>,
    /// Every folder below it is opened, or those that our side, their side changed.
    all: bool,
    opens: (bool, bool),
}

/// A name in a folder being merged, with its entries in the base, our side and their side.
struct Met<'a> {
    name: &'a [u8],
    entries: [Option<(u32, Oid)>; 3],
    /// The entry the merge takes, unless both sides changed it differently.
    taken: Option<Option<(u32, Oid)>>,
    /// Git opens the folder of this name (some side has one): its entries are merged one by one.
    opened: bool,
}

impl<'a> Iterator for Names<'a> {
    type Item = Met<'a>;

    fn next(&mut self) -> Option<Met<'a>> {
        let (name, [eb, eo, et]) = self.entries.next()?;
        let (all, opens) = (self.all, self.opens);
        let leaf = |entry: Option<Raw<'_>>| entry.and_then(|entry| entry.leaf());
        let (taken, opened) = if eo == eb {
            (Some(leaf(et)), et != eb && (all || opens.1))
        } else if et == eb {
            (Some(leaf(eo)), all || opens.0)
        } else if eo == et {
            (Some(leaf(eo)), true)
        } else {
            (None, true)
        };
        let opened = opened && [eb, eo, et].iter().flatten().any(|entry| is_folder(entry.mode));
        Some(Met { name, entries: [eb, eo, et].map(leaf), taken, opened })
    }
}

impl FromChanges<'_> {
    /// The names of `folder`, and whether every folder below it is opened (`all`, see [`FromChanges::merge`]).
    fn names(&self, folder: &[u8], all: bool, opens: (bool, bool)) -> Option<(Names<'_>, bool)> {
        let (mine, theirs) = (self.mine.opened.get(folder), self.theirs.opened.get(folder));
        let any = mine.or(theirs)?;
        // a side that did not open it has it as the base has it
        let (b, o, t) = (&any.base, mine.map_or(&any.base, |m| &m.tip), theirs.map_or(&any.base, |t| &t.tip));
        // (the top is no folder a side removed, also when the side has no file left)
        let all = all
            || !folder.is_empty()
                && (mine.is_some_and(|m| added_to_a_removed_folder(m, theirs))
                    || theirs.is_some_and(|t| added_to_a_removed_folder(t, mine)));
        Some((Names { entries: Together::of([b, o, t]), all, opens }, all))
    }

    /// How many paths Git looks at below `folder` when it opens the folders of `opens`.
    fn paths(&self, folder: &[u8], all: bool, opens: (bool, bool)) -> usize {
        let mut count = 0;
        let mut open = vec![(folder.to_vec(), all)];
        while let Some((folder, all)) = open.pop() {
            let Some((names, all)) = self.names(&folder, all, opens) else { continue };
            for met in names {
                count += 1;
                if met.opened {
                    open.push((joined(&folder, met.name), all));
                }
            }
        }
        count
    }

    /// Git looks for renames, and when opening the folders gave it three times the paths or more it starts again with
    /// the renames it found, and then takes the folders whole after all (measured with Git 2.56.1: the twin sweeps the
    /// limit). Without rename detection it does not start again.
    fn settle_opened_folders(&mut self, renames: bool) {
        let none = (false, false);
        if renames && self.opens != none && self.paths(b"", false, self.opens) >= 3 * self.paths(b"", false, none) {
            self.opens = none;
        }
    }

    /// Merges `folder` into `out`, without reading a folder the changed walks did not read. Per name, with its entries
    /// in the base, our side and their side:
    /// - the same on all three, or changed by one side: that entry, or nothing if the side deleted it (libgit2's trivial
    ///   and removal resolutions, file by file, give the same). A folder is one line, its tree kept as it is, where Git
    ///   keeps it (an old mode or an empty folder in it stays); where Git opens it, its entries are merged one by one,
    ///   so an empty folder goes, as in Git: a folder both sides changed alike, one of a side in `opens`, and one below
    ///   a removed folder the other side added to (`all`);
    /// - changed by both differently, folders on every side that has the name: their entries, the same way;
    /// - changed by both differently, regular files on every side that has it:
    ///   - on all three: libgit2's content merge (`git_merge_file_from_index`, which its text driver calls with the same
    ///     options): an automergeable result is written as a blob, with the mode it gives; otherwise stages 1,
    ///     2 and 3;
    ///   - deleted on one side (modify/delete): stage 1 and the other side's stage.
    ///
    /// `Err` names a case it does not cover; the merge then goes to libgit2: a name changed on both sides where a folder
    /// meets a file, link or submodule (libgit2 marks directory/file conflicts), a link or submodule changed on both
    /// sides to different entries, a file added on both sides with different content (libgit2 merges it with no
    /// ancestor, which its public call cannot), a file to merge by content that a driver may be set for (see
    /// `attributes`), and an entry of a mode `canonical` does not keep.
    fn merge(&self, out: &mut Merged) -> Result<std::result::Result<(), &'static str>> {
        // the folders from the top down, each with the names that are left in it
        let mut open = match self.open(Vec::new(), false) {
            Ok(top) => vec![top],
            Err(case) => return Ok(Err(case)),
        };
        while let Some((folder, names, all)) = open.last_mut() {
            let Some(met) = names.next() else {
                open.pop();
                continue;
            };
            let path = joined(folder, met.name);
            match self.merge_name(&path, met, out)? {
                Ok(false) => {}
                Ok(true) => match self.open(path, *all) {
                    Ok(below) => open.push(below),
                    Err(case) => return Ok(Err(case)),
                },
                Err(case) => return Ok(Err(case)),
            }
        }
        Ok(Ok(()))
    }

    /// The folder with the names in it, and whether every folder below it is opened.
    fn open(&self, folder: Vec<u8>, all: bool) -> std::result::Result<OpenFolder<'_>, &'static str> {
        if self.mine.whole.contains(&folder) || self.theirs.whole.contains(&folder) {
            // (not expected: what makes Git open such a folder made its side read completely)
            return Err("a folder that was not read");
        }
        let (names, all) = self.names(&folder, all, self.opens).ok_or("a folder no side opened")?;
        Ok((folder, names, all))
    }

    /// Merges the entries of one name. `Ok(true)`: it is a folder whose entries are merged one by one, now.
    fn merge_name(
        &self,
        path: &[u8],
        met: Met<'_>,
        out: &mut Merged,
    ) -> Result<std::result::Result<bool, &'static str>> {
        let Met { entries: [eb, eo, et], taken, opened, .. } = met;
        if let Some(taken) = taken {
            match taken {
                // its entries follow
                Some((mode, _)) if is_folder(mode) && opened => {}
                Some((mode, id)) if is_folder(mode) => {
                    out.entries.push(MergedEntry { path: path.to_vec(), stage: 0, mode: TREE_MODE, id });
                }
                Some((mode, id)) if canonical(mode) => {
                    out.entries.push(MergedEntry { path: path.to_vec(), stage: 0, mode, id });
                }
                Some(_) => return Ok(Err("an entry of a mode libgit2 rewrites")),
                None => {}
            }
            return Ok(Ok(opened));
        }
        let present: Vec<(u32, Oid)> = [eb, eo, et].into_iter().flatten().collect();
        if present.iter().all(|(mode, _)| is_folder(*mode)) {
            return Ok(Ok(true));
        }
        if !present.iter().all(|(mode, _)| matches!(mode, 0o100644 | 0o100755)) {
            return Ok(Err("a folder, link or submodule changed on both sides"));
        }
        let stage = |stage: u16, (mode, id): (u32, Oid)| MergedEntry { path: path.to_vec(), stage, mode, id };
        match (eb, eo, et) {
            // the content is one side's (the other changed only the mode): no file to merge, whatever its attributes say.
            // (only regular files come here: a folder, link or submodule on any side left above, so the ids are enough)
            (Some(eb), Some(eo), Some(et)) if eo.1 == et.1 || eo.1 == eb.1 || et.1 == eb.1 => {
                let id = if eo.1 == eb.1 { et.1 } else { eo.1 };
                // (of the two modes there are, a side that has not the base's changed it)
                let mode = if eo.0 == eb.0 { et.0 } else { eo.0 };
                out.entries.push(stage(0, (mode, id)));
            }
            (Some(eb), Some(eo), Some(et)) => {
                // (libgit2's merge asks for the driver itself: this one has the text driver only)
                if self.default || self.attributes.of(path) != Ok(Setting::Unspecified) {
                    return Ok(Err("a file a merge driver may be set for"));
                }
                let mut options = self.algorithm.file_options();
                let blobs = [self.repo.find_blob(eb.1)?, self.repo.find_blob(eo.1)?, self.repo.find_blob(et.1)?];
                let texts = [0, 1, 2].map(|at| blobs[at].content());
                let result = super::merge_state::merge_texts(texts, [eb.0, eo.0, et.0], &mut options)?;
                if result.is_automergeable() {
                    if !canonical(result.mode()) {
                        return Ok(Err("an entry of a mode libgit2 rewrites"));
                    }
                    let id = self.repo.blob(result.content())?;
                    out.entries.push(stage(0, (result.mode(), id)));
                } else {
                    for blob in &blobs {
                        if out.kept + blob.size() <= KEPT_BYTES && !out.texts.contains_key(&blob.id()) {
                            out.kept += blob.size();
                            out.texts.insert(blob.id(), blob.content().to_vec());
                        }
                    }
                    out.entries.extend([stage(1, eb), stage(2, eo), stage(3, et)]);
                }
            }
            (Some(eb), Some(eo), None) => out.entries.extend([stage(1, eb), stage(2, eo)]),
            (Some(eb), None, Some(et)) => out.entries.extend([stage(1, eb), stage(3, et)]),
            // a conflict whatever the contents: see `added_with_two_modes`
            (None, Some(eo), Some(et)) if eo.0 != et.0 => out.entries.extend([stage(2, eo), stage(3, et)]),
            _ => return Ok(Err("a file added on both sides")),
        }
        Ok(Ok(false))
    }
}

/// The entry at `path` (`/` between names) of `tree`: its raw mode and id. Only the folders on the way are read.
fn entry_at(repo: &Repository, tree: &Tree<'_>, path: &[u8]) -> Option<(u32, Oid)> {
    let mut parts = path.split(|b| *b == b'/').peekable();
    let mut current = tree.clone();
    while let Some(part) = parts.next() {
        let found = {
            let entry = current.get_name_bytes(part)?;
            (entry.filemode_raw() as u32, entry.id())
        };
        if parts.peek().is_none() {
            return Some(found);
        }
        if !is_folder(found.0) {
            return None;
        }
        current = repo.find_tree(found.1).ok()?;
    }
    None
}

/// How similar a pair must be, by Git's measure and by libgit2's, for both to call it a rename whatever their small
/// differences in counting (Git's threshold is 50).
const FIRM: u16 = 65;

fn kind_of(mode: u32) -> u8 {
    match mode & 0o170000 {
        0o120000 => 1,
        0o160000 => 2,
        _ => 0,
    }
}

/// How much of the larger of two files is found in both, in percent, as Git's `similarity index` counts it. Without the files'
/// attributes: what is text is seen from the content.
fn git_score(src: &[u8], dst: &[u8]) -> u32 {
    use crate::native_patch::similarity::{Content, Stock, percent};
    let look = || crate::native_diff_drivers::ContentRule::Look;
    let content = |bytes| Content { bytes, rule: &look };
    // (not `score` there: it gives 0 for sizes that rule out 50 %, and some callers ask for less)
    percent(Stock::of(content(src)).score(content(dst))) as u32
}

/// A tree of a merge. Most merges need nothing of it but its entries, which [`Trees`] keeps: libgit2 takes it apart anew, and
/// only for those who ask.
struct TopTree<'r> {
    repo: &'r Repository,
    id: Oid,
    read: std::cell::OnceCell<Tree<'r>>,
}

impl<'r> TopTree<'r> {
    fn of(repo: &'r Repository, id: Oid) -> TopTree<'r> {
        TopTree { repo, id, read: std::cell::OnceCell::new() }
    }

    fn tree(&self) -> std::result::Result<&Tree<'r>, git2::Error> {
        if self.read.get().is_none() {
            let _ = self.read.set(self.repo.find_tree(self.id)?);
        }
        self.read.get().ok_or_else(|| git2::Error::from_str("the tree was not kept"))
    }

    fn all<'t>(trees: &'t [TopTree<'r>; 3]) -> std::result::Result<[&'t Tree<'r>; 3], git2::Error> {
        let [base, ours, theirs] = trees;
        Ok([base.tree()?, ours.tree()?, theirs.tree()?])
    }
}

/// `renames`: the limit of the search for them, or none is made.
fn side(repo: &Repository, base: &TopTree<'_>, tip: &TopTree<'_>, renames: Option<usize>) -> Result<Side> {
    let mut out = Side::empty();
    changed_walk(repo, base.id, tip.id, None, &mut out)?;
    if let Some(limit) = renames { with_renames(repo, base, tip, out, limit) } else { Ok(out) }
}

/// The two sides of a merge of one base. With `whole`, a folder that only one side changed is not read: nothing in it
/// can meet a change of the other side, and the merge takes it by its id. A move with one end elsewhere could make its
/// content matter, so a side is read completely when, in the folders that were read, it deleted anything, changed the
/// kind of anything, or added or deleted a path the other side touched as well.
fn both_sides(
    repo: &Repository,
    [base, ours, theirs]: &[TopTree<'_>; 3],
    renames: Option<usize>,
    whole: bool,
) -> Result<(Side, Side)> {
    if !whole {
        return Ok((side(repo, base, ours, renames)?, side(repo, base, theirs, renames)?));
    }
    let walk = |tip: &TopTree<'_>, other: &TopTree<'_>| -> Result<Side> {
        let mut out = Side::empty();
        changed_walk(repo, base.id, tip.id, Some(other.id), &mut out)?;
        Ok(out)
    };
    let (mine, their) = (walk(ours, theirs)?, walk(theirs, ours)?);
    let content_matters = |a: &Side, b: &Side| {
        !a.whole.is_empty() && (!a.deleted.is_empty() || !a.typechanged.is_empty() || met_unpaired(a, b).is_some())
    };
    let (all_mine, all_their) = (content_matters(&mine, &their), content_matters(&their, &mine));
    let settle = |walked: Side, tip: &TopTree<'_>, all: bool| match (all, renames) {
        (true, _) => side(repo, base, tip, renames),
        (false, Some(limit)) => with_renames(repo, base, tip, walked, limit),
        (false, None) => Ok(walked),
    };
    Ok((settle(mine, ours, all_mine)?, settle(their, theirs, all_their)?))
}

/// `out`, the changed walk of `base` and `tip`, with the pairs that may be renames.
fn with_renames(repo: &Repository, base: &TopTree<'_>, tip: &TopTree<'_>, mut out: Side, limit: usize) -> Result<Side> {
    let mut options = DiffOptions::new();
    options.include_typechange(true);
    if out.added.len() * out.deleted.len() > 3000 {
        out.unpaired = true;
        return Ok(out);
    }
    // Without a pair to look at there is no rename to find. The pairs below are a deleted path and an added one;
    // libgit2's search (renames only: no copies, no broken rewrites; `is_rename_source` and `is_rename_target` in
    // `diff_tform.c`) pairs a source that was a file (deleted, or changed kind) with a target that is a file (added,
    // or changed kind).
    let file = |mode: u32| mode & 0o170000 == 0o100000;
    let sources = out.deleted.values().any(|(mode, _)| file(*mode)) || out.retyped.iter().any(|(old, _)| file(*old));
    let targets = out.added.values().any(|(mode, _)| file(*mode)) || out.retyped.iter().any(|(_, new)| file(*new));
    if (out.added.is_empty() || out.deleted.is_empty()) && !(sources && targets) {
        return Ok(out);
    }
    let mut seen_src: BTreeMap<&Vec<u8>, usize> = BTreeMap::new();
    let mut seen_dst: BTreeMap<&Vec<u8>, usize> = BTreeMap::new();
    for (src, (src_mode, src_id)) in &out.deleted {
        for (dst, (dst_mode, dst_id)) in &out.added {
            if kind_of(*src_mode) != kind_of(*dst_mode) {
                continue;
            }
            let exact = src_id == dst_id;
            let similar = !exact && kind_of(*src_mode) == 0 && {
                let (a, b) = (repo.find_blob(*src_id), repo.find_blob(*dst_id));
                matches!((a, b), (Ok(a), Ok(b)) if git_score(a.content(), b.content()) >= 35)
            };
            if exact || similar {
                out.renames.push((src.clone(), dst.clone()));
                *seen_src.entry(src).or_default() += 1;
                *seen_dst.entry(dst).or_default() += 1;
            }
        }
    }
    out.ambiguous = seen_src.values().chain(seen_dst.values()).any(|n| *n > 1);
    let (base, tip) = (base.tree()?, tip.tree()?);
    // what libgit2 pairs at a low threshold is a candidate too
    let mut diff = repo.diff_tree_to_tree(Some(base), Some(tip), Some(&mut options))?;
    let mut find = DiffFindOptions::new();
    find.renames(true).rename_threshold(30).copies(false).rename_limit(limit);
    diff.find_similar(Some(&mut find))?;
    for delta in diff.deltas() {
        if delta.status() == Delta::Renamed {
            let old = delta.old_file().path_bytes().map(<[u8]>::to_vec).unwrap_or_default();
            let new = delta.new_file().path_bytes().map(<[u8]>::to_vec).unwrap_or_default();
            if !out.renames.contains(&(old.clone(), new.clone())) {
                out.renames.push((old, new));
            }
        }
    }
    // which of them both measures are sure of
    let mut by_score: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    for (src, dst) in &out.renames {
        let (Some((src_mode, src_id)), Some((dst_mode, dst_id))) = (out.deleted.get(src), out.added.get(dst)) else {
            continue;
        };
        if kind_of(*src_mode) != 0 || kind_of(*dst_mode) != 0 {
            continue;
        }
        if src_id == dst_id {
            out.firm.insert((src.clone(), dst.clone()));
        } else if let (Ok(a), Ok(b)) = (repo.find_blob(*src_id), repo.find_blob(*dst_id))
            && git_score(a.content(), b.content()) >= u32::from(FIRM)
        {
            by_score.push((src.clone(), dst.clone()));
        }
    }
    if !by_score.is_empty() {
        let mut strict = repo.diff_tree_to_tree(Some(base), Some(tip), Some(&mut options))?;
        let mut find = DiffFindOptions::new();
        find.renames(true).rename_threshold(FIRM).copies(false).rename_limit(limit);
        strict.find_similar(Some(&mut find))?;
        for delta in strict.deltas() {
            if delta.status() == Delta::Renamed {
                let old = delta.old_file().path_bytes().map(<[u8]>::to_vec).unwrap_or_default();
                let new = delta.new_file().path_bytes().map(<[u8]>::to_vec).unwrap_or_default();
                if by_score.contains(&(old.clone(), new.clone())) {
                    out.firm.insert((old, new));
                }
            }
        }
    }
    Ok(out)
}

fn directory_of(path: &[u8]) -> &[u8] {
    match path.iter().rposition(|b| *b == b'/') {
        Some(at) => &path[..at],
        None => &[],
    }
}

fn path_text(path: &[u8]) -> String {
    String::from_utf8_lossy(path).into_owned()
}

fn files_under(tree: &Tree<'_>, folder: &[u8]) -> std::result::Result<BTreeSet<Vec<u8>>, git2::Error> {
    let mut files = BTreeSet::new();
    tree.walk(git2::TreeWalkMode::PreOrder, |root, entry| {
        if entry.kind() != Some(git2::ObjectType::Tree) {
            let mut name = root.as_bytes().to_vec();
            name.extend_from_slice(entry.name_bytes());
            if name.len() > folder.len() && name.starts_with(folder) && name[folder.len()] == b'/' {
                files.insert(name);
            }
        }
        git2::TreeWalkResult::Ok
    })?;
    Ok(files)
}

/// Renames of one side that moved folders, against what the other side added.
fn refuse_directory_renames(
    base: &TopTree<'_>,
    moved: &Side,
    moved_tree: &TopTree<'_>,
    other: &Side,
    skip: &[&str],
) -> std::result::Result<(), Refusal> {
    let mut old_folders: BTreeSet<Vec<u8>> = moved
        .renames
        .iter()
        .filter(|(old, new)| directory_of(old) != directory_of(new) && !directory_of(old).is_empty())
        .map(|(old, _)| directory_of(old).to_vec())
        .collect();
    // Git also moves a folder whose files this side's rename detection did not pair (binary or much changed files): so
    // every folder this side emptied while it added files elsewhere is a candidate
    if !moved.added.is_empty() {
        for old in moved.deleted.keys() {
            let mut folder = directory_of(old);
            while !folder.is_empty() {
                old_folders.insert(folder.to_vec());
                folder = directory_of(folder);
            }
        }
    }
    for folder in old_folders {
        // the folder is gone on the side that moved it when none of its base files is left there
        let files =
            |tree: &TopTree<'_>| tree.tree().and_then(|tree| files_under(tree, &folder)).or_else(|e| unread(&e));
        let (left, in_base) = (files(moved_tree)?, files(base)?);
        if in_base.is_empty() || !left.is_empty() {
            continue;
        }
        if let Some(added) =
            other.added.keys().find(|path| path.starts_with(&folder) && path.get(folder.len()) == Some(&b'/'))
        {
            gate!(
                skip,
                "directory rename",
                format!(
                    "the folder '{}' was moved on one side and '{}' was added to it on the other",
                    path_text(&folder),
                    path_text(added)
                )
            );
        }
    }
    Ok(())
}

fn related(a: &[u8], b: &[u8]) -> bool {
    a == b
        || (a.len() > b.len() && a.starts_with(b) && a[b.len()] == b'/')
        || (b.len() > a.len() && b.starts_with(a) && b[a.len()] == b'/')
}

fn touched(side: &Side, path: &[u8]) -> bool {
    side.added
        .keys()
        .chain(side.deleted.keys())
        .chain(side.modified.keys())
        .chain(side.typechanged.iter())
        .any(|p| related(p, path))
}

/// A path `a` added or deleted that `b` touched too ([`touched`], for many paths at once): whether the file moved would
/// matter to the merge.
fn met_unpaired<'a>(a: &'a Side, b: &Side) -> Option<&'a Vec<u8>> {
    let changed = b.changed();
    let mut above: BTreeSet<&[u8]> = BTreeSet::new();
    for path in &changed {
        let mut folder = directory_of(path);
        while !folder.is_empty() && above.insert(folder) {
            folder = directory_of(folder);
        }
    }
    a.deleted.keys().chain(a.added.keys()).find(|path| {
        let mut at = path.as_slice();
        while !at.is_empty() {
            if changed.contains(&at.to_vec()) {
                return true;
            }
            at = directory_of(at);
        }
        above.contains(path.as_slice())
    })
}

/// `merge.renormalize` makes Git convert the three versions of a file it has to merge to the repository's line endings
/// (and run `ident` and clean filters) before it merges them; libgit2 does not. Both give the same answer when no file
/// that both sides changed has a carriage return in any of its versions and no attribute asks for `ident` or a filter.
fn refuse_renormalized_changes(
    repo: &Repository,
    attributes: &MergeAttributes<'_>,
    trees: &[&Tree<'_>],
    mine: &Side,
    theirs: &Side,
) -> std::result::Result<(), Refusal> {
    if let Some(name) = scan_attributes(repo, trees, mentions_conversion).or_else(|e| unread(&e))? {
        return refuse(
            "settings: merge.renormalize",
            format!("the setting merge.renormalize is on, and {name} sets ident or a filter"),
        );
    }
    // Git writes the files of the result by the attributes it read during the merge (measured with 2.56.1: a moved file that
    // both sides edited is enough), so it does not follow an attributes file that the merge brings. One that our side
    // deleted still counts for it, from the base or the other side
    let brought =
        theirs.added.keys().chain(theirs.modified.keys()).chain(theirs.deleted.keys()).chain(&theirs.typechanged);
    if let Some(path) = brought.into_iter().find(|path| path.rsplit(|b| *b == b'/').next() == Some(b".gitattributes")) {
        return refuse(
            "settings: merge.renormalize",
            format!("the setting merge.renormalize is on, and the other side changed {}", path_text(path)),
        );
    }
    let mut dropped = mine.deleted.keys().chain(&mine.typechanged);
    if let Some(path) = dropped.find(|path| path.rsplit(|b| *b == b'/').next() == Some(b".gitattributes")) {
        return refuse(
            "settings: merge.renormalize",
            format!("the setting merge.renormalize is on, and your branch no longer has {}", path_text(path)),
        );
    }
    let mut paths: BTreeSet<Vec<u8>> =
        mine.modified.keys().filter(|k| theirs.modified.contains_key(*k)).cloned().collect();
    paths.extend(mine.added.keys().filter(|k| theirs.added.contains_key(*k)).cloned());
    // a moved file and the edit of its source, and a deleted file whose edit may be none once it is converted
    for (a, b) in [(mine, theirs), (theirs, mine)] {
        paths.extend(a.modified.keys().filter(|path| b.deleted.contains_key(*path)).cloned());
        for (src, dst) in &a.renames {
            if touched(b, src) || touched(b, dst) {
                paths.insert(src.clone());
                paths.insert(dst.clone());
            }
        }
    }
    let known: std::result::Result<Vec<TreePaths<'_>>, git2::Error> =
        trees.iter().map(|tree| TreePaths::of(repo, tree.id())).collect();
    let mut known = known.or_else(|error| unread(&error))?;
    for path in paths {
        let Ok(text) = std::str::from_utf8(&path) else {
            return refuse(
                "settings: merge.renormalize",
                "the setting merge.renormalize is on, and a file name is not readable text",
            );
        };
        // (the trees' attributes were looked at above: this asks the working folder's and those outside)
        if !attributes.converts(&path).is_ok_and(|converts| !converts) {
            return refuse(
                "settings: merge.renormalize",
                format!("the setting merge.renormalize is on, and an attribute may convert '{text}'"),
            );
        }
        for tree in &mut known {
            if let Ok(Some((id, mode))) = tree.get(text)
                && ![0o040_000, 0o160_000].contains(&mode)
                && let Ok(blob) = repo.find_blob(id)
                && blob.content().contains(&b'\r')
            {
                return refuse(
                    "settings: merge.renormalize",
                    format!("the setting merge.renormalize is on, and '{text}' has carriage returns"),
                );
            }
        }
    }
    Ok(())
}

/// The cases libgit2 and Git are known to merge differently, found from what each side did to the base.
///
/// Answers the renames that met an edit of their source (`(source, destination)`), which are merged, but whose conflicts
/// are laid out by Git at the destination: [`relocate_conflicts`] does that after the merge.
fn refuse_known_differences(
    repo: &Repository,
    mine: &Side,
    theirs: &Side,
    skip: &[&str],
) -> std::result::Result<(RenamePairs, Meetings), Refusal> {
    // whether either blob of a modified path has a NUL byte
    let binary = |side: &Side, path: &[u8]| {
        side.blobs.get(path).is_some_and(|(old, new)| {
            [old, new].iter().any(|id| repo.find_blob(**id).is_ok_and(|blob| blob.content().contains(&0)))
        })
    };
    let mut lifted: RenamePairs = Vec::new();
    let mut meetings = Meetings::default();
    for (a, b) in [(mine, theirs), (theirs, mine)] {
        if a.unpaired
            && let Some(path) = met_unpaired(a, b)
        {
            gate!(
                skip,
                "many changes",
                format!(
                    "one side added and deleted too many files to look for the ones that moved, and the other side \
                     changed '{}'",
                    path_text(path)
                )
            );
        }
    }
    if mine.ambiguous || theirs.ambiguous {
        gate!(skip, "similar files", "a moved file could come from more than one file");
    }
    for (a, b, by_ours) in [(mine, theirs, true), (theirs, mine, false)] {
        let who = if by_ours { "this branch" } else { "the other branch" };
        // a rename (or a file that is a lot like the one it replaced) against anything done at either end of it
        for (src, dst) in &a.renames {
            if touched(b, src) || touched(b, dst) {
                let reason = rename_meets(b, src, dst);
                if (reason == SOURCE_EDITED || reason == SOURCE_DELETED)
                    && a.firm.contains(&(src.clone(), dst.clone()))
                    && !touched(b, dst)
                {
                    // one side edited (or deleted) the file the other moved: the edit follows the file; a deletion is
                    // a conflict, laid out at the new name. libgit2 does not carry the mode of a file that was moved
                    // and made executable (or not) at once.
                    if a.deleted.get(src).map(|(mode, _)| mode) != a.added.get(dst).map(|(mode, _)| mode) {
                        gate!(
                            skip,
                            "mode change",
                            format!(
                                "'{}' was moved and made executable (or no longer), and the other side changed the file",
                                path_text(src)
                            )
                        );
                    }
                    lifted.push((src.clone(), dst.clone(), reason == SOURCE_DELETED));
                    continue;
                }
                if reason == BOTH_RENAMED && renamed_alike(a, b, src, dst) {
                    // both moved the file: to one place, or each to a place of its own without touching the content
                    continue;
                }
                if meetings.add(a, b, src, dst, by_ours) {
                    continue;
                }
                gate!(
                    skip,
                    reason,
                    format!(
                        "{who} moved '{}' to '{}', and the other side changed one of them",
                        path_text(src),
                        path_text(dst)
                    )
                );
            }
        }
        // the same path (or a folder and a file of that name) added on both sides as different kinds
        for (path, (mode, _)) in &a.added {
            for (other, (other_mode, _)) in &b.added {
                if (path == other && kind_of(*mode) != kind_of(*other_mode)) || (path != other && related(path, other))
                {
                    gate!(
                        skip,
                        "kind change",
                        format!(
                            "'{}' and '{}' were added on the two sides as different things (a file, a folder, a link or a submodule)",
                            path_text(path),
                            path_text(other)
                        )
                    );
                }
            }
        }
        // a path that changes kind (file, link, folder, submodule)
        let mut kinds: BTreeSet<Vec<u8>> = a.typechanged.clone();
        for path in a.added.keys() {
            if let Some(file) =
                a.deleted.keys().find(|d| d.len() < path.len() && path.starts_with(d) && path[d.len()] == b'/')
            {
                // a file became a folder: the file's path is the one that changed kind
                kinds.insert(file.clone());
            }
            if a.deleted.keys().any(|d| d.len() > path.len() && d.starts_with(path) && d[path.len()] == b'/') {
                // a folder became a file
                kinds.insert(path.clone());
            }
        }
        for path in &kinds {
            if touched(b, path) {
                gate!(
                    skip,
                    "kind change",
                    format!(
                        "'{}' became something else (a file, a folder, a link or a submodule), and the other side changed it too",
                        path_text(path)
                    )
                );
            }
        }
        // The mode of a file changed on one side and the other side moved it: Git carries the mode to the new name
        // (to both names, when both moved it), libgit2 does not; and a binary file whose mode changed on one side and
        // whose content changed on the other is a conflict to libgit2 (not one both sides left with one content and one
        // mode). Every other meeting of a mode change with an edit, a deletion or the same mode change is merged the
        // same way.
        for (path, (old, new)) in &a.modified {
            let alike = || {
                let content = |side: &Side| side.blobs.get(path).map(|(_, id)| *id);
                b.modified.get(path).is_some_and(|(_, mode)| mode == new)
                    && content(a).is_some()
                    && content(a) == content(b)
            };
            if old != new
                && (b.renames.iter().any(|(src, dst)| src == path || dst == path)
                    || (touched(b, path) && !alike() && (binary(a, path) || binary(b, path))))
            {
                gate!(
                    skip,
                    "mode change",
                    format!(
                        "'{}' was made executable (or no longer), and the other side moved or changed the file",
                        path_text(path)
                    )
                );
            }
        }
    }
    Ok((lifted, meetings))
}

const SOURCE_EDITED: &str = "rename meets change: source edited";
const SOURCE_DELETED: &str = "rename meets change: source deleted";
const BOTH_RENAMED: &str = "rename meets change: renamed on both sides";

/// Both sides moved `src`, `a` to `dst`. Merged like Git when both are sure moves and either they went to the same
/// place, or each went to a place of its own with the content untouched: Git then lists the base and the two names
/// (`rename/rename (1to2)`) as libgit2 does. When one side also edited the file, Git carries the edit to both names and
/// libgit2 does not.
fn renamed_alike(a: &Side, b: &Side, src: &[u8], dst: &[u8]) -> bool {
    let mut theirs = b.renames.iter().filter(|(old, _)| old == src);
    let (Some((_, other)), None) = (theirs.next(), theirs.next()) else { return false };
    if !a.firm.contains(&(src.to_vec(), dst.to_vec())) || !b.firm.contains(&(src.to_vec(), other.clone())) {
        return false;
    }
    // a move that also changes the mode is carried by Git to both names, and not by libgit2
    let same_mode = |side: &Side, to: &[u8]| matches!((side.deleted.get(src), side.added.get(to)), (Some((was, _)), Some((now, _))) if was == now);
    if !same_mode(a, dst) || !same_mode(b, other) {
        return false;
    }
    if dst == other.as_slice() {
        // one place: only when neither side changed the file as it moved it. With one edit libgit2 agrees with Git while
        // the edit is a small part of the file (one line in eight), and does not take the two for one move when it is
        // a large part (one line in four); with two edits it does not merge them
        let id = |side: &Side| side.added.get(dst).map(|(_, id)| *id);
        return id(a) == id(b);
    }
    let exact = |side: &Side, to: &[u8]| matches!((side.deleted.get(src), side.added.get(to)), (Some((_, was)), Some((_, now))) if was == now);
    exact(a, dst) && exact(b, other) && !touched(b, dst) && !touched(a, other)
}

/// Which kind of meeting a rename (`src` to `dst` on one side) has with what the other side `b` did.
fn rename_meets(b: &Side, src: &[u8], dst: &[u8]) -> &'static str {
    if b.renames.iter().any(|(old, _)| old == src) {
        BOTH_RENAMED
    } else if b.deleted.contains_key(src) {
        SOURCE_DELETED
    } else if b.modified.contains_key(src) {
        SOURCE_EDITED
    } else if b.added.keys().any(|p| related(p, dst)) {
        "rename meets change: destination taken"
    } else {
        "rename meets change: other"
    }
}

fn gitlink_paths(tree: &Tree<'_>) -> std::result::Result<BTreeMap<Vec<u8>, Oid>, Refusal> {
    let mut out = BTreeMap::new();
    let walked = tree.walk(git2::TreeWalkMode::PreOrder, |root, entry| {
        if entry.filemode() == 0o160000 {
            let mut name = root.as_bytes().to_vec();
            name.extend_from_slice(entry.name_bytes());
            out.insert(name, entry.id());
        }
        git2::TreeWalkResult::Ok
    });
    walked.or_else(|e| unread(&e))?;
    Ok(out)
}

fn refuse_submodule_changes(base: &Tree<'_>, ours: &Tree<'_>, theirs: &Tree<'_>) -> std::result::Result<(), Refusal> {
    let (b, o, t) = (gitlink_paths(base)?, gitlink_paths(ours)?, gitlink_paths(theirs)?);
    let paths: BTreeSet<&Vec<u8>> = b.keys().chain(o.keys()).chain(t.keys()).collect();
    for path in paths {
        let (vb, vo, vt) = (b.get(path), o.get(path), t.get(path));
        if vo != vb && vt != vb && vo != vt {
            return refuse("submodule", format!("both sides moved the submodule '{}'", path_text(path)));
        }
    }
    Ok(())
}

/// `refuse_submodule_changes` from the two sides of one merge base: a submodule both sides changed is a path both
/// changed, so only those are looked up. Same rule, same first path (both go in path order). A changed path's folder
/// was opened by each side that changed it, so its three entries are read from there; the trees are a fallback that
/// is not expected to be needed.
fn refuse_submodule_changes_in(
    repo: &Repository,
    [base, ours, theirs]: &[TopTree<'_>; 3],
    mine: &Side,
    theirs_side: &Side,
) -> std::result::Result<(), Refusal> {
    let (a, b) = (mine.changed(), theirs_side.changed());
    for path in a.intersection(&b) {
        let gitlink = |entry: Option<(u32, Oid)>| entry.filter(|(mode, _)| *mode == GITLINK_MODE).map(|(_, id)| id);
        let (folder, name) = match path.iter().rposition(|b| *b == b'/') {
            Some(at) => (&path[..at], &path[at + 1..]),
            None => (&path[..0], &path[..]),
        };
        let (vb, vo, vt) = match (mine.opened.get(folder), theirs_side.opened.get(folder)) {
            (Some(m), Some(t)) => (gitlink(m.base.get(name)), gitlink(m.tip.get(name)), gitlink(t.tip.get(name))),
            _ => {
                let link = |tree: &TopTree<'_>| gitlink(tree.tree().ok().and_then(|tree| entry_at(repo, tree, path)));
                (link(base), link(ours), link(theirs))
            }
        };
        if vo != vb && vt != vb && vo != vt {
            return refuse("submodule", format!("both sides moved the submodule '{}'", path_text(path)));
        }
    }
    Ok(())
}

/// With `core.ignorecase` on, a clash of names that differ only in capitals is refused when a changed path is part of
/// it (S6, decision 2): a clash the checkout already has, between paths neither side touched, is merged as Git merges
/// it. A clash of two full paths shows in the first folder where they part (the same spelling up to it), as two names
/// there; a changed path's folders were all opened by its side, so looking at the opened folders is enough. In each,
/// the names of the base, our side and their side (a folder one side did not open is the base's there) are grouped
/// by their lower case; a group of more than one spelling is a clash, and it is refused when an entry of the group
/// differs between the base and either side.
fn refuse_changed_case_collisions(repo: &Repository, mine: &Side, theirs: &Side) -> std::result::Result<(), Refusal> {
    let ignorecase = repo.config().ok().and_then(|c| c.get_bool("core.ignorecase").ok()).unwrap_or(false);
    if !ignorecase {
        return Ok(());
    }
    let empty = ByName::default();
    let folders: BTreeSet<&Vec<u8>> = mine.opened.keys().chain(theirs.opened.keys()).collect();
    for folder in folders {
        let (m, t) = (mine.opened.get(folder), theirs.opened.get(folder));
        let base = m.or(t).map(|opened| &opened.base).unwrap_or(&empty);
        let ours = m.map(|opened| &opened.tip).unwrap_or(base);
        let their = t.map(|opened| &opened.tip).unwrap_or(base);
        let all = || Together::of([base, ours, their]);
        let mut groups: BTreeMap<String, BTreeSet<&[u8]>> =
            all().filter(|(_, [b, o, t])| b != o || b != t).map(|(name, _)| (folded(name), BTreeSet::new())).collect();
        if groups.is_empty() {
            continue;
        }
        for (name, _) in all() {
            if let Some(names) = groups.get_mut(&folded(name)) {
                names.insert(name);
            }
        }
        for names in groups.values().filter(|names| names.len() > 1) {
            let changed = |name: &[u8]| base.get(name) != ours.get(name) || base.get(name) != their.get(name);
            if let Some(name) = names.iter().copied().find(|name| changed(name)) {
                let mut path = folder.clone();
                if !path.is_empty() {
                    path.push(b'/');
                }
                path.extend_from_slice(name);
                return refuse("case", format!("'{}' differs from another path only in capitals", path_text(&path)));
            }
        }
    }
    Ok(())
}

/// With `core.ignorecase` on: a path of `changes` (the move from HEAD to `result`, a merge's tree) that the move writes,
/// or a folder of it, and that has another name beside it in `result` which differs only in capitals. The disk may hold
/// only one of the two. Only the folders on the way to those paths are read, which the move reads too. Every caller that
/// writes a merge's result asks this before it writes anything.
pub(crate) fn case_clash(repo: &Repository, result: Oid, changes: &[Change]) -> Result<Option<Refusal>> {
    // (a value that is no boolean counts as on)
    if !crate::config_value::flag(&repo.config()?, "core.ignorecase").map_or(true, |value| value.unwrap_or(false)) {
        return Ok(None);
    }
    // folder -> the names in it on the way to a path that is written
    let mut written: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for change in changes.iter().filter(|change| change.new.is_some()) {
        let mut path = change.path.as_str();
        loop {
            let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
            // the folders above are there already when this name is
            if !written.entry(folder).or_default().insert(name) || folder.is_empty() {
                break;
            }
            path = folder;
        }
    }
    if written.is_empty() {
        return Ok(None);
    }
    let trees = Trees::of(repo)?;
    let mut paths = TreePaths::of(repo, result)?;
    for (folder, names) in written {
        let id = match paths.get(folder) {
            _ if folder.is_empty() => result,
            Ok(Some((id, mode))) if is_folder(mode) => id,
            _ => continue,
        };
        // a spelling in small letters -> how many names have it
        let mut spellings: HashMap<String, usize> = names.iter().map(|name| (folded(name.as_bytes()), 0)).collect();
        Folder::open(repo, &trees, id)?.for_each(|name, _| {
            if let Some(count) = spellings.get_mut(&folded(name)) {
                *count += 1;
            }
        });
        if let Some(name) = names.iter().find(|name| spellings.get(&folded(name.as_bytes())).is_some_and(|n| *n > 1)) {
            let path = joined(folder.as_bytes(), name.as_bytes());
            return Ok(refuse::<()>(
                "case",
                format!("'{}' differs from another path only in capitals", path_text(&path)),
            )
            .err());
        }
    }
    Ok(None)
}

/// A name in small letters, to find two that differ only in capitals.
fn folded(name: &[u8]) -> String {
    String::from_utf8_lossy(name).to_lowercase()
}

fn refuse_case_collisions(repo: &Repository, trees: &[&Tree<'_>]) -> std::result::Result<(), Refusal> {
    let ignorecase = repo.config().ok().and_then(|c| c.get_bool("core.ignorecase").ok()).unwrap_or(false);
    if !ignorecase {
        return Ok(());
    }
    let mut seen: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for tree in trees {
        let mut clash: Option<String> = None;
        let walked = tree.walk(git2::TreeWalkMode::PreOrder, |root, entry| {
            let mut name = root.as_bytes().to_vec();
            name.extend_from_slice(entry.name_bytes());
            let folded = String::from_utf8_lossy(&name).to_lowercase();
            match seen.get(&folded) {
                Some(existing) if *existing != name => {
                    clash = Some(path_text(&name));
                    return git2::TreeWalkResult::Abort;
                }
                Some(_) => {}
                None => {
                    seen.insert(folded, name);
                }
            }
            git2::TreeWalkResult::Ok
        });
        if let Some(name) = clash {
            return refuse("case", format!("'{name}' differs from another path only in capitals"));
        }
        walked.or_else(|e| unread(&e))?;
    }
    Ok(())
}

/// libgit2 lists a conflict of a moved and edited file at both names (the base and the edit that stayed at the old name,
/// the moved file at the new one); Git lists all three versions at the new name. Moves the entries. Answers `false`
/// when the conflict does not have the plain shape (then nothing is trusted).
fn relocate_conflicts(index: &mut Index, lifted: &[(Vec<u8>, Vec<u8>, bool)]) -> bool {
    use std::path::Path;
    for (src, dst, deleted) in lifted {
        let (Ok(src_text), Ok(dst_text)) = (std::str::from_utf8(src), std::str::from_utf8(dst)) else {
            return false;
        };
        let (src_path, dst_path) = (Path::new(src_text), Path::new(dst_text));
        let at_src: Vec<Option<git2::IndexEntry>> = (0..4).map(|stage| index.get_path(src_path, stage)).collect();
        let at_dst: Vec<Option<git2::IndexEntry>> = (0..4).map(|stage| index.get_path(dst_path, stage)).collect();
        if at_src.iter().all(Option::is_none) && at_dst[1].is_none() && at_dst[2].is_none() && at_dst[3].is_none() {
            // a move edited on the other side merges cleanly; a move met by a deletion is always a conflict (when
            // libgit2 did not see it as a move, the answer is not Git's)
            if *deleted {
                return false;
            }
            continue;
        }
        // the conflicted file: the base (and the edit of the side that did not move it, if it edited) are at the old name,
        // the moved version at the new one
        let moved_stage = if at_dst[2].is_some() { 2 } else { 3 };
        let other_stage = 5 - moved_stage;
        let plain = at_src[0].is_none()
            && at_src[1].is_some()
            && at_src[moved_stage].is_none()
            && at_dst[0].is_none()
            && at_dst[1].is_none()
            && at_dst[other_stage].is_none()
            && at_dst[moved_stage].is_some();
        if !plain {
            return false;
        }
        for stage in [1, other_stage] {
            if at_src[stage].is_none() {
                continue;
            }
            let Some(mut entry) = index.get_path(src_path, stage as i32) else { return false };
            if index.remove(src_path, stage as i32).is_err() {
                return false;
            }
            entry.path = dst.clone();
            entry.flags = (entry.flags & !0x0fff) | (dst.len().min(0x0fff) as u16);
            if index.add(&entry).is_err() {
                return false;
            }
        }
    }
    true
}

/// A file both sides added, one of them as a program: the conflict Git makes of it, whatever the contents. libgit2 takes the
/// program's mode, and the content when it is the same or one of them is empty.
fn added_with_two_modes(index: &mut Index, mine: &Side, theirs: &Side) -> Result<()> {
    for (path, ours) in &mine.added {
        let Some(their) = theirs.added.get(path) else { continue };
        if ours.0 == their.0 || kind_of(ours.0) != 0 || kind_of(their.0) != 0 {
            continue;
        }
        let Some(name) = crate::paths::from_bytes(path) else {
            anyhow::bail!("'{}' cannot be looked up", path_text(path))
        };
        for stage in 0..4 {
            if index.get_path(&name, stage).is_some() {
                index.remove(&name, stage)?;
            }
        }
        for (stage, (mode, id)) in [(2, *ours), (3, *their)] {
            index.add(&super::integrate::stage_entry(&MergedEntry { path: path.clone(), stage, mode, id }))?;
        }
    }
    Ok(())
}

/// A file (or link, or submodule) without conflict in `entries` (sorted) with another entry below its name. libgit2 looks
/// for these among neighbours only, and `f-` sorts between `f` and `f/a`.
fn file_and_folder(entries: &[MergedEntry]) -> Option<&[u8]> {
    let files: BTreeSet<&[u8]> = entries.iter().filter(|e| !is_folder(e.mode)).map(|e| e.path.as_slice()).collect();
    let settled: BTreeSet<&[u8]> = entries.iter().filter(|e| e.stage == 0).map(|e| e.path.as_slice()).collect();
    entries.iter().filter(|e| e.stage == 0).find_map(|entry| {
        let above = (0..entry.path.len()).filter(|at| entry.path[*at] == b'/').map(|at| &entry.path[..at]);
        above.into_iter().find(|folder| files.contains(folder) && settled.contains(folder))
    })
}

/// A path in `trees` with a file mode only an early Git wrote. Git keeps it in a folder it takes whole and writes the usual
/// one where it opens the folder; libgit2's merge does not tell which folders those are.
fn old_mode(repo: &Repository, trees: &[&Tree<'_>]) -> Result<Option<Vec<u8>>> {
    let mut seen = BTreeSet::new();
    for tree in trees {
        if !seen.insert(tree.id()) {
            continue;
        }
        // the folders from the top down: each with its path and the entry to look at
        let mut open = vec![((*tree).clone(), Vec::new(), 0)];
        while let Some((tree, folder, next)) = open.last_mut() {
            let Some(entry) = tree.get(*next) else {
                open.pop();
                continue;
            };
            *next += 1;
            let (path, mode, id) = (joined(folder, entry.name_bytes()), entry.filemode_raw() as u32, entry.id());
            drop(entry);
            if is_folder(mode) {
                let below = repo.find_tree(id)?;
                if seen.insert(below.id()) {
                    crate::native::check_tree_depth(open.len()).map_err(anyhow::Error::msg)?;
                    open.push((below, path, 0));
                }
            } else if !canonical(mode) {
                return Ok(Some(path));
            }
        }
    }
    Ok(None)
}

fn entries_of(index: &Index) -> Vec<MergedEntry> {
    let mut out: Vec<MergedEntry> = index
        .iter()
        .map(|e| MergedEntry { path: e.path.clone(), stage: (e.flags >> 12) & 3, mode: e.mode, id: e.id })
        .collect();
    out.sort();
    out
}

/// Merges `theirs` into `ours` in memory. The outer error is a failure of the repository; the inner one is a refusal.
pub fn compute(repo: &Repository, ours: Oid, theirs: Oid) -> Result<std::result::Result<Computed, Refusal>> {
    compute_unless(repo, ours, theirs, &Cancel::new())
}

/// [`compute`], which ends with an error when it is cancelled between the merges of merge bases.
pub(super) fn compute_unless(
    repo: &Repository,
    ours: Oid,
    theirs: Oid,
    cancel: &Cancel,
) -> Result<std::result::Result<Computed, Refusal>> {
    compute_inner(repo, None, ours, theirs, &[], Route::configured(), cancel)
}

/// [`compute`] with the merge base given instead of found (`git merge-tree --write-tree --merge-base=<base>`): the same
/// rules and the same refusals. A cherry-pick merges with the picked commit's parent as the base, a stash apply with
/// the stash's first parent. Our side may be a tree, as a pick that commits nothing merges into the index.
pub fn compute_with_base(
    repo: &Repository,
    base: Oid,
    ours: Oid,
    theirs: Oid,
) -> Result<std::result::Result<Computed, Refusal>> {
    compute_inner(repo, Some(base), ours, theirs, &[], Route::configured(), &Cancel::new())
}

/// [`compute`] (or, with `base`, [`compute_with_base`]) by the route given: for the comparison of the two routes.
#[doc(hidden)]
pub fn compute_by(
    repo: &Repository,
    base: Option<Oid>,
    ours: Oid,
    theirs: Oid,
    route: Route,
) -> Result<std::result::Result<Computed, Refusal>> {
    compute_inner(repo, base, ours, theirs, &[], route, &Cancel::new())
}

/// [`compute`] without the rules named in `skip`: for measuring, in the generated comparison, what each rule costs and
/// whether lifting it would be safe. The product never skips a rule.
#[doc(hidden)]
pub fn compute_without(
    repo: &Repository,
    ours: Oid,
    theirs: Oid,
    skip: &[&str],
) -> Result<std::result::Result<Computed, Refusal>> {
    compute_inner(repo, None, ours, theirs, skip, Route::configured(), &Cancel::new())
}

fn compute_inner(
    repo: &Repository,
    given_base: Option<Oid>,
    ours: Oid,
    theirs: Oid,
    skip: &[&str],
    route: Route,
    cancel: &Cancel,
) -> Result<std::result::Result<Computed, Refusal>> {
    let bases = match given_base {
        Some(base) => vec![base],
        None => merge_bases(repo, &[ours, theirs])?,
    };
    if bases.is_empty() {
        return Ok(refuse("unrelated", "the two histories have no commit in common"));
    }
    let rules = match Rules::read(repo, skip, route)? {
        Ok(rules) => rules,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let _keeping = super::kept_trees::keep(repo);
    let base = match bases.as_slice() {
        [one] => *one,
        several => match merged_bases(repo, several, [&Tip::Commit(ours), &Tip::Commit(theirs)], &rules, cancel)? {
            Ok(tree) => tree.id(),
            Err(refusal) => return Ok(Err(refusal)),
        },
    };
    let trees = top_trees(repo, [base, ours, theirs])?;
    let mut answer = compute_trees(repo, bases, trees, &rules)?;
    if let Ok(computed) = &mut answer {
        computed.meetings.their_commit = Some(theirs);
    }
    Ok(answer)
}

/// The trees of three commits (or trees), each of them read. What cannot be read is told in the words of libgit2, which name the
/// commit, and of the first one: so one after the other is asked for again.
fn top_trees(repo: &Repository, ids: [Oid; 3]) -> Result<[Oid; 3]> {
    let tree = |id: Oid| -> Result<Oid> {
        if repo.odb()?.read_header(id)?.1 == git2::ObjectType::Tree {
            return Ok(id);
        }
        let object = repo.find_object(id, None)?;
        Ok(match object.as_commit() {
            Some(commit) => commit.tree_id(),
            None => object.peel_to_tree()?.id(),
        })
    };
    let read = || -> Result<[Oid; 3]> {
        let [base, ours, theirs] = ids;
        let trees = [tree(base)?, tree(ours)?, tree(theirs)?];
        super::kept_trees::read_ahead(repo, &trees);
        for tree in trees {
            super::kept_trees::check(repo, tree)?;
        }
        Ok(trees)
    };
    read().or_else(|error| {
        for id in ids {
            repo.find_object(id, None)?.peel_to_tree()?;
        }
        Err(error)
    })
}

/// The best common ancestors of the first commit and a merge of the others.
fn merge_bases(repo: &Repository, commits: &[Oid]) -> Result<Vec<Oid>> {
    found_bases(repo.merge_bases_many(commits))
}

fn found_bases(found: std::result::Result<git2::oid_array::OidArray, git2::Error>) -> Result<Vec<Oid>> {
    match found {
        Ok(bases) => Ok(bases.iter().copied().collect()),
        Err(error) if error.code() == git2::ErrorCode::NotFound => Ok(Vec::new()),
        Err(error) => Err(error.into()),
    }
}

/// The one tree several merge bases are merged into before the two sides are merged over it: the first two over their
/// own merge base, that result with the third, and so on; a base that is not one commit is made the same way, a level
/// below. Where the text of a file conflicts, the merge goes on with the markers in it; another conflict is refused (see
/// [`conflicting_bases`]).
///
/// The bases are taken in the order [`orders_of_bases`] gives. Where it gives several, each must lead to the same tree,
/// or the merge is refused: the order can show in the result, which has to be that of `git merge` (test
/// `bases_of_one_date_are_merged_in_gits_order_or_refused`).
///
/// The levels are a list and not calls: histories can be merged into each other many times, and a thread's stack is small
/// (test `histories_merged_into_each_other_many_times_are_merged_on_a_small_stack`).
fn merged_bases<'r>(
    repo: &'r Repository,
    bases: &[Oid],
    tips: [&Tip; 2],
    rules: &Rules<'_>,
    cancel: &Cancel,
) -> Result<std::result::Result<Tree<'r>, Refusal>> {
    let mut levels = Vec::new();
    // (each search meets the commits of the ones before it)
    let mut search = repo.merge_base_search()?;
    match Level::new(repo, bases, tips)? {
        Ok(level) => levels.push(level),
        Err(refusal) => return Ok(Err(refusal)),
    }
    // the base of the merge that the last level waits for
    let mut base: Option<Tree<'r>> = None;
    loop {
        super::failpoint("merge:bases")?;
        cancel.check()?;
        let depth = levels.len();
        let Some(level) = levels.last_mut() else {
            return base.map(Ok).ok_or_else(|| anyhow::anyhow!("no merge bases"));
        };
        if let Some(base) = base.take()
            && let Err(refusal) = level.merge_next(repo, &base, depth, rules)?
        {
            return Ok(Err(refusal));
        }
        if let Some(next) = level.orders[level.turn].get(level.done.len()).copied() {
            level.below = found_bases(search.many(&[&[next][..], &level.done].concat()))?;
            match level.below.as_slice() {
                [] => {
                    return Ok(refuse(
                        "criss-cross: bases conflict",
                        "they were merged into each other before, and those merges have no commit in common",
                    ));
                }
                [one] => base = Some(tree_of(repo, *one)?),
                several => {
                    let below = Level::new(repo, several, [&level.made, &Tip::Commit(next)])?;
                    match below {
                        Ok(below) => levels.push(below),
                        Err(refusal) => return Ok(Err(refusal)),
                    }
                }
            }
            continue;
        }
        // the bases are merged in this order
        if level.found.as_ref().is_some_and(|other| other.id() != level.merged.id()) {
            return Ok(no_one_order("the result depends on which of them comes first"));
        }
        level.turn += 1;
        if let Some(order) = level.orders.get(level.turn) {
            let first = order[0];
            level.found = Some(std::mem::replace(&mut level.merged, tree_of(repo, first)?));
            (level.done, level.made) = (vec![first], Tip::Commit(first));
            continue;
        }
        base = levels.pop().map(|level| level.merged);
    }
}

/// The most levels of merge bases below which a conflict is marked: the markers grow by two with each, and their length is a
/// number of 16 bits. (Clean merges have any number of levels.)
const MOST_MARKED_LEVELS: usize = 30_000;

fn changed_meanwhile<T>() -> std::result::Result<T, Refusal> {
    refuse("settings: changed", "the settings or an attributes file changed while the merge was made; try again")
}

fn tree_of(repo: &Repository, commit: Oid) -> Result<Tree<'_>> {
    Ok(repo.find_commit(commit)?.tree()?)
}

fn no_one_order<T>(detail: &str) -> std::result::Result<T, Refusal> {
    refuse(
        "criss-cross: order of the bases",
        format!("they were merged into each other before, in commits of the same second, and {detail}"),
    )
}

/// Several merge bases while they are merged into one tree.
struct Level<'r> {
    orders: Vec<Vec<Oid>>,
    /// The order they are merged in now, and what the one before gave.
    turn: usize,
    found: Option<Tree<'r>>,
    /// Those that are merged in this order, their tree, and what stands for their merge.
    done: Vec<Oid>,
    merged: Tree<'r>,
    made: Tip,
    /// The merge bases of those and the next one.
    below: Vec<Oid>,
}

impl<'r> Level<'r> {
    fn new(repo: &'r Repository, bases: &[Oid], tips: [&Tip; 2]) -> Result<std::result::Result<Self, Refusal>> {
        let Some(orders) = orders_of_bases(repo, bases, tips)? else {
            return Ok(no_one_order("there are too many of those"));
        };
        let first = *orders.first().and_then(|order| order.first()).ok_or_else(|| anyhow::anyhow!("no merge bases"))?;
        let (merged, made) = (tree_of(repo, first)?, Tip::Commit(first));
        Ok(Ok(Level { orders, turn: 0, found: None, done: vec![first], merged, made, below: Vec::new() }))
    }

    /// Merges the next one over `base`. `depth` counts the levels, from 1.
    fn merge_next(
        &mut self,
        repo: &'r Repository,
        base: &Tree<'r>,
        depth: usize,
        rules: &Rules<'_>,
    ) -> Result<std::result::Result<(), Refusal>> {
        let next = self.orders[self.turn][self.done.len()];
        let below = std::mem::take(&mut self.below);
        let answer = compute_trees(repo, below, [base.id(), self.merged.id(), tree_of(repo, next)?.id()], rules)?;
        let made_tree = match answer {
            Ok(computed) if computed.is_clean() => match computed.write_tree(repo) {
                Ok(written) => written,
                Err(error) if error.is::<BothNames>() => {
                    return Ok(refuse("criss-cross: a file and a folder", format!("of the bases' own merge, {error}")));
                }
                Err(error) => return Err(error),
            },
            Ok(_) if depth > rules.most_marked_levels => {
                return Ok(refuse(
                    "criss-cross: too many levels",
                    format!(
                        "they were merged into each other before, more than {} times in a row, and conflict there",
                        rules.most_marked_levels
                    ),
                ));
            }
            Ok(computed) => match conflicting_bases(repo, &computed, depth as u16, rules)? {
                Ok(tree) => tree,
                Err(refusal) => return Ok(Err(refusal)),
            },
            Err(Refusal { reason, detail, advice }) => {
                const BEFORE: &str = "they were merged into each other before, and in those merges";
                let detail = match detail.starts_with(BEFORE) {
                    true => detail,
                    false => format!("{BEFORE} {detail}"),
                };
                return Ok(Err(Refusal { reason, detail, advice }));
            }
        };
        self.merged = repo.find_tree(made_tree)?;
        self.done.push(next);
        self.made = Tip::merged(std::mem::replace(&mut self.made, Tip::Commit(next)), Tip::Commit(next));
        Ok(Ok(()))
    }
}

/// The orders in which Git may take `bases`: by commit date, oldest first
/// (`merge_bases_of_generated_histories_come_in_gits_order`),
/// with those of one date in every order. `None` when that is more than [`MOST_ORDERS`]. A date Git may read in another
/// way than libgit2 (none, or outside what a commit-graph holds) could be any.
fn orders_of_bases(repo: &Repository, bases: &[Oid], tips: [&Tip; 2]) -> Result<Option<Vec<Vec<Oid>>>> {
    let mut dated: Vec<(i64, Oid)> = Vec::new();
    for id in bases {
        dated.push((repo.find_commit(*id)?.time().seconds(), *id));
    }
    let dates: BTreeSet<i64> = dated.iter().map(|(date, _)| *date).collect();
    if dates.len() < dated.len()
        && dates.iter().all(|date| READABLE_DATES.contains(date))
        && !has_commit_graph(repo)
        && let Some(order) = super::base_order::oldest_first(repo, tips, bases)?
    {
        return Ok(Some(vec![order]));
    }
    Ok(orders_by_date(dated))
}

/// See [`super::orders_of_merge_bases`].
pub(super) fn orders_of_merge_bases(repo: &Repository, tips: [Oid; 2]) -> Result<Option<Vec<Vec<Oid>>>> {
    let bases = merge_bases(repo, &tips)?;
    orders_of_bases(repo, &bases, [&Tip::Commit(tips[0]), &Tip::Commit(tips[1])])
}

/// The commit dates Git and libgit2 read alike, and a commit-graph holds.
const READABLE_DATES: std::ops::Range<i64> = 1..1 << 34;

/// A commit whose merge bases are asked: one of the repository, or a stand-in for the merge of two bases, which has
/// those two as parents, has no date and is not written to the repository.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum Tip {
    Commit(Oid),
    Merged(std::rc::Rc<StandIn>),
}

impl Tip {
    fn merged(ours: Tip, theirs: Tip) -> Tip {
        Tip::Merged(std::rc::Rc::new(StandIn(vec![ours, theirs])))
    }
}

/// The parents of a merge that is not written. Each one is only itself, as a commit of its own would be. (One can lead to
/// another, and that to a third, as many as there are bases: nothing here goes through them by calls.)
#[derive(Debug)]
pub(super) struct StandIn(pub(super) Vec<Tip>);

impl PartialEq for StandIn {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}

impl Eq for StandIn {}

impl std::hash::Hash for StandIn {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        std::ptr::from_ref(self).hash(state);
    }
}

impl Drop for StandIn {
    fn drop(&mut self) {
        let mut left = std::mem::take(&mut self.0);
        while let Some(tip) = left.pop() {
            if let Tip::Merged(parents) = tip
                && let Some(mut last) = std::rc::Rc::into_inner(parents)
            {
                left.append(&mut last.0);
            }
        }
    }
}

/// Whether a commit-graph is there that Git may read: in the repository or in one it borrows objects from.
fn has_commit_graph(repo: &Repository) -> bool {
    // (a value that says neither yes nor no is as if it were on)
    let off = |config: git2::Config| matches!(crate::config_value::flag(&config, "core.commitgraph"), Ok(Some(false)));
    if repo.config().is_ok_and(off) {
        return false;
    }
    let objects = repo.commondir().join("objects");
    let info = objects.join("info");
    let there = |path: std::path::PathBuf| std::fs::symlink_metadata(path).is_ok();
    // (a repository that borrows objects is not followed further)
    there(info.join("commit-graph"))
        || there(info.join("commit-graphs"))
        || there(info.join("alternates"))
        || std::env::var_os("GIT_ALTERNATE_OBJECT_DIRECTORIES").is_some()
}

/// The most orders of merge bases that are tried: each one is a merge of all of them.
const MOST_ORDERS: usize = 12;

fn orders_by_date(mut dated: Vec<(i64, Oid)>) -> Option<Vec<Vec<Oid>>> {
    if dated.iter().any(|(date, _)| !READABLE_DATES.contains(date)) {
        dated.iter_mut().for_each(|(date, _)| *date = 0);
    }
    dated.sort_by_key(|(date, _)| *date);
    let mut orders: Vec<Vec<Oid>> = vec![Vec::new()];
    for tied in dated.chunk_by(|a, b| a.0 == b.0) {
        // (counted before they are made: the orders so far, times those of this date)
        let count = (1..=tied.len()).try_fold(orders.len(), |count, n| count.checked_mul(n));
        if count.is_none_or(|count| count > MOST_ORDERS) {
            return None;
        }
        for _ in tied {
            // each order so far, followed by each of the tied ones it does not have
            orders = orders
                .iter()
                .flat_map(|order| {
                    let left = tied.iter().filter(|(_, id)| !order.contains(id));
                    left.map(|(_, id)| [order.as_slice(), &[*id]].concat())
                })
                .collect();
        }
    }
    Some(orders)
}

/// The tree of a merge of two merge bases that conflicts, `depth` levels below the merge asked for: each conflicting file
/// with its markers, which is what Git takes as the base above. Only where the text of regular files conflicts. Git has a
/// rule of its own for each of the others (the version of the base below for a deleted, a binary or a replaced file, new
/// names for a move): those are refused.
fn conflicting_bases(
    repo: &Repository,
    computed: &Computed,
    depth: u16,
    rules: &Rules<'_>,
) -> Result<std::result::Result<Oid, Refusal>> {
    let refused = |path: &[u8], what: &str| {
        Ok(refuse(
            "criss-cross: bases conflict",
            format!("they were merged into each other before, and in those merges '{}' {what}", path_text(path)),
        ))
    };
    for path in &computed.conflicts {
        if computed
            .moves
            .iter()
            .any(|moved| moved.from == *path || moved.to == *path || moved.other.as_ref() == Some(path))
            || computed.meetings.holds(path)
        {
            return refused(path, "was moved and conflicts");
        }
        let stages: Vec<&MergedEntry> = computed.entries.iter().filter(|entry| entry.path == *path).collect();
        if !(stages.iter().any(|entry| entry.stage == 2) && stages.iter().any(|entry| entry.stage == 3)) {
            return refused(path, "was deleted on one side and changed on the other");
        }
        if stages.iter().any(|entry| entry.stage == 0 || kind_of(entry.mode) != 0) {
            return refused(path, "conflicts and is not a file on every side");
        }
        match rules.attributes.of(path).map(|setting| BuiltIn::of(&setting, rules.drivers.default.as_deref())) {
            Ok(BuiltIn::Binary) => return refused(path, "conflicts and is not merged as text"),
            Ok(BuiltIn::Text | BuiltIn::Union) => {}
            Err(why) => return refused(path, &format!("conflicts, and its attributes cannot be read: {why}")),
        }
        for stage in &stages {
            if computed.text(repo, stage.id)?.contains(&0) {
                return refused(path, "conflicts and is binary");
            }
        }
        if std::str::from_utf8(path).is_err() {
            return refused(path, "conflicts, and its name is not readable text");
        }
    }
    if let (Some(path), Some(file)) = (computed.conflicts.first(), marker_size_attribute(repo, computed)?) {
        return refused(path, &format!("conflicts, and {file} sets conflict-marker-size, which is not followed here"));
    }
    let labels = Labels::for_bases(depth, computed.bases.first().copied(), computed.bases.len() > 1, 7);
    Ok(Ok(super::integrate::worked_tree(repo, computed, &labels, rules.style, "merge")?.tree))
}

/// The merge of two trees with the tree of their merge base; `bases` are the commits that one is made from.
fn compute_trees(
    repo: &Repository,
    bases: Vec<Oid>,
    trees: [Oid; 3],
    rules: &Rules<'_>,
) -> Result<std::result::Result<Computed, Refusal>> {
    if rules.route == Route::Changed
        && let Some(answer) = compute_reading(repo, &bases, trees, rules, true)?
    {
        return Ok(answer);
    }
    compute_reading(repo, &bases, trees, rules, false)?
        .ok_or_else(|| anyhow::anyhow!("the merge was not answered with every folder read"))
}

/// [`compute_trees`], with the folders only one side changed left unread (`whole`, see [`both_sides`]) or not. `None`
/// (only with `whole`): the merge is not built from the changed folders, so it is asked again with everything read.
fn compute_reading(
    repo: &Repository,
    bases: &[Oid],
    [base, ours, theirs]: [Oid; 3],
    rules: &Rules<'_>,
    whole: bool,
) -> Result<Option<std::result::Result<Computed, Refusal>>> {
    let Rules { skip, route, settings, drivers, attributes, .. } = rules;
    let route = *route;
    // (the answers are listed in the result: those of the merge of other trees do not belong there)
    attributes.known.borrow_mut().clear();
    // (what that setting does depends on files in every folder that changed: see `refuse_renormalized_changes`)
    if whole && settings.renormalize {
        return Ok(None);
    }
    if bases.len() > 1 && settings.renormalize && !skip.contains(&"settings: merge.renormalize") {
        return Ok(Some(refuse(
            "settings: merge.renormalize",
            "the setting merge.renormalize is on, and they were merged into each other before",
        )));
    }
    let trees = [base, ours, theirs].map(|id| TopTree::of(repo, id));
    // The two sides first: the checks of case and submodules read only what changed from them. A side that cannot
    // be read is refused as before, after the checks that came first then (they read every folder).
    let sides = both_sides(repo, &trees, settings.renames.then_some(settings.limits.side), whole);
    let (mine, theirs_side) = match sides {
        Ok(sides) => sides,
        Err(error) => {
            let read = TopTree::all(&trees)?;
            for check in [refuse_case_collisions(repo, &read), refuse_submodule_changes(read[0], read[1], read[2])] {
                if let Err(refusal) = check
                    && !skip.contains(&refusal.reason)
                    && refusal.reason != UNREAD
                {
                    return Ok(Some(Err(refusal)));
                }
            }
            return Ok(Some(refuse_as_git(
                "many changes",
                format!("a side cannot be read ({})", error.to_string().trim_start_matches("fatal: ")),
                LOOK_FOR_DAMAGE,
            )));
        }
    };
    super::marks::mark("sides read");
    for check in [
        // (a merge built from the changed folders is asked by its caller, for the result: see `case_clash`)
        if whole { Ok(()) } else { refuse_changed_case_collisions(repo, &mine, &theirs_side) },
        refuse_submodule_changes_in(repo, &trees, &mine, &theirs_side),
    ] {
        if let Err(refusal) = check
            && !skip.contains(&refusal.reason)
        {
            return Ok(Some(Err(refusal)));
        }
    }
    let mut auto_merged: Vec<Vec<u8>> = edited_on_both_sides(&mine, &theirs_side).into_iter().collect();
    let pairable = |side: &Side| !side.added.is_empty() && !side.deleted.is_empty();
    // libgit2 reads the files of a rename search even when no path was added and removed on the same side (the cost
    // grows with the files changed); with nothing to pair there are no renames to find
    let detect_renames = settings.renames && (pairable(&mine) || pairable(&theirs_side));
    // (without `merge.renormalize` Git reads none of the trees' attributes: each file is asked for below)
    if settings.renormalize
        && let Err(refusal) = refuse_merge_attributes(repo, &TopTree::all(&trees)?, &mine, &theirs_side)
        && !skip.contains(&refusal.reason)
    {
        return Ok(Some(Err(refusal)));
    }
    let by_content = merged_by_content(&mine, &theirs_side);
    if !drivers.none()
        && let Err(refusal) = drivers.refuse(repo, &by_content)?
        && !skip.contains(&refusal.reason)
    {
        return Ok(Some(Err(refusal)));
    }
    let at_their_name = edited_on_both_sides(&mine, &theirs_side);
    // (a link has no mode to change: one both sides changed is a conflict, see `merged_link`)
    // the files whose content one side changed and whose mode the other did
    let mode_only: Vec<Vec<u8>> = mine
        .modified
        .iter()
        .filter(|(path, (_, mode))| {
            kind_of(*mode) == 0 && theirs_side.modified.contains_key(*path) && !at_their_name.contains(*path)
        })
        .map(|(path, _)| path.clone())
        .collect();
    if let Err(refusal) = refuse_attribute_of(drivers, attributes, &by_content, &at_their_name, settings.renormalize)
        && !skip.contains(&refusal.reason)
    {
        return Ok(Some(Err(refusal)));
    }
    if let Some((limit, reason)) = settings.rename_limit
        && !(within_rename_limit(&mine, limit) && within_rename_limit(&theirs_side, limit))
        && !skip.contains(&reason)
    {
        return Ok(Some(refuse(
            reason,
            format!("more files were added and deleted than the rename limit in the settings ({limit}) allows"),
        )));
    }
    if settings.renormalize
        && let Err(refusal) = refuse_renormalized_changes(repo, attributes, &TopTree::all(&trees)?, &mine, &theirs_side)
        && !skip.contains(&refusal.reason)
    {
        return Ok(Some(Err(refusal)));
    }
    let (lifted, mut meetings) = match refuse_known_differences(repo, &mine, &theirs_side, skip) {
        Ok(found) => found,
        Err(refusal) => return Ok(Some(Err(refusal))),
    };
    if let Err(refusal) = meetings.check(repo, attributes, drivers.default.as_deref()) {
        return Ok(Some(Err(refusal)));
    }
    if settings.renames && settings.directory_renames {
        if let Err(refusal) = refuse_directory_renames(&trees[0], &mine, &trees[1], &theirs_side, skip) {
            return Ok(Some(Err(refusal)));
        }
        if let Err(refusal) = refuse_directory_renames(&trees[0], &theirs_side, &trees[2], &mine, skip) {
            return Ok(Some(Err(refusal)));
        }
    }
    let asked = attributes
        .known
        .borrow()
        .iter()
        .filter_map(|(path, found)| {
            let found = found.as_ref().ok()?;
            let built_in = BuiltIn::of(&found.merge, drivers.default.as_deref());
            Some((path.clone(), Asked { built_in, marker_size: found.marker_size }))
        })
        .collect();
    let known_trees = vec![ours, theirs, base];
    if route == Route::Changed && lifted.is_empty() && !detect_renames {
        let mut merged = Merged::default();
        let opens = (opens_its_folders(&mine, &theirs_side), opens_its_folders(&theirs_side, &mine));
        let mut merge = FromChanges {
            repo,
            mine: &mine,
            theirs: &theirs_side,
            opens,
            algorithm: settings.algorithm,
            attributes,
            default: drivers.default.is_some() || drivers.broken,
        };
        merge.settle_opened_folders(settings.renames);
        if merge.merge(&mut merged)?.is_ok() {
            let Merged { mut entries, texts, .. } = merged;
            entries.sort();
            let mut conflicts: Vec<Vec<u8>> = entries.iter().filter(|e| e.stage != 0).map(|e| e.path.clone()).collect();
            conflicts.dedup();
            return Ok(Some(Ok(Computed {
                index: None,
                bases: bases.to_vec(),
                entries,
                conflicts,
                known_trees,
                auto_merged,
                moves: Vec::new(),
                meetings: Meetings::default(),
                from_changes: true,
                algorithm: settings.algorithm,
                texts,
                asked,
            })));
        }
    }
    if !(mine.whole.is_empty() && theirs_side.whole.is_empty()) {
        return Ok(None);
    }
    // (libgit2 asks the attribute for a file whose mode changed on one side too, and makes a conflict of it)
    let conflicts = |path: &&Vec<u8>| {
        !attributes
            .of_both(path)
            .is_ok_and(|setting| BuiltIn::of(&setting, drivers.default.as_deref()) != BuiltIn::Binary)
    };
    if !skip.contains(&"mode change")
        && let Some(path) = mode_only.iter().find(conflicts)
    {
        return Ok(Some(refuse(
            "mode change",
            format!(
                "'{}' was made executable (or no longer) on one side, and its attributes say not to merge its text",
                path_text(path)
            ),
        )));
    }
    if !skip.contains(&"attributes") {
        for path in &by_content {
            if let Err(why) = attributes.of_both(path) {
                if MergeAttributes::new(repo).of(path) != attributes.of(path) {
                    return Ok(Some(changed_meanwhile()));
                }
                return Ok(Some(refuse("attributes", format!("how '{}' is to be merged: {why}", path_text(path)))));
            }
        }
    }
    // (libgit2 cannot even put such an entry in conflict)
    let trees @ [base_tree, our_tree, their_tree] = TopTree::all(&trees)?;
    if let Some(path) = old_mode(repo, &trees)? {
        return Ok(Some(refuse(
            "mode change",
            format!("'{}' has a file mode that only early versions of Git wrote", path_text(&path)),
        )));
    }
    let mut options = settings.algorithm.merge_options();
    options
        .find_renames(detect_renames)
        .rename_threshold(50)
        .target_limit(settings.limits.merge)
        .default_driver(drivers.for_libgit2());
    let mut index = repo.merge_trees(base_tree, our_tree, their_tree, Some(&options))?;
    if !rules.are_libgit2s(&by_content) && !skip.contains(&"settings: changed") {
        return Ok(Some(changed_meanwhile()));
    }
    added_with_two_modes(&mut index, &mine, &theirs_side)?;
    if !lifted.is_empty()
        && (index.has_conflicts() || lifted.iter().any(|l| l.2))
        && !relocate_conflicts(&mut index, &lifted)
    {
        return Ok(Some(refuse(
            "rename meets change: source edited, conflicting",
            "a file was moved on one side and edited on the other, and that conflict cannot be shown here",
        )));
    }
    if !meetings.is_empty()
        && let Err(refusal) = meetings.settle_in(repo, &mut index, settings.algorithm, &mut auto_merged)?
    {
        return Ok(Some(Err(refusal)));
    }
    let entries = entries_of(&index);
    // libgit2 merges the targets of a link both sides changed as text, by the attributes too; Git never does, it is a conflict
    let renames: Vec<_> = mine.renames.iter().chain(&theirs_side.renames).collect();
    if let Some(path) = merged_link(repo, &entries, trees, &renames)
        && !skip.contains(&"link")
    {
        return Ok(Some(refuse("link", format!("both sides changed the link '{}'", path_text(&path)))));
    }
    let mut conflicts: Vec<Vec<u8>> = entries.iter().filter(|e| e.stage != 0).map(|e| e.path.clone()).collect();
    conflicts.dedup();
    if let Some(path) = file_and_folder(&entries)
        && !skip.contains(&"kind change")
    {
        return Ok(Some(refuse(
            "kind change",
            format!("'{}' is a file on one side and a folder on the other", path_text(path)),
        )));
    }
    // a file moved and edited on one side, and edited on the other, is merged by content at its new name
    for (from, to, _) in lifted.iter().filter(|(_, _, deleted)| !deleted) {
        for (mover, other) in [(&mine, &theirs_side), (&theirs_side, &mine)] {
            if let (Some((_, old)), Some((_, moved)), Some((_, edited))) =
                (mover.deleted.get(from), mover.added.get(to), other.blobs.get(from))
                && moved != old
                && edited != old
                && moved != edited
            {
                auto_merged.push(to.clone());
            }
        }
    }
    let mut moves: Vec<Moved> = Vec::new();
    for (from, to, deleted) in lifted {
        moves.push(Moved { by_ours: mine.added.contains_key(&to), from, to, other: None, deleted });
    }
    // (one that both sides moved, each to a place of its own: the others are refused above)
    for (from, to) in &mine.renames {
        for (_, other) in theirs_side.renames.iter().filter(|(source, other)| source == from && other != to) {
            let (from, to, other) = (from.clone(), to.clone(), Some(other.clone()));
            moves.push(Moved { from, to, by_ours: true, other, deleted: false });
        }
    }
    Ok(Some(Ok(Computed {
        index: Some(index),
        bases: bases.to_vec(),
        entries,
        conflicts,
        known_trees,
        auto_merged,
        moves,
        meetings,
        from_changes: false,
        algorithm: settings.algorithm,
        texts: BTreeMap::new(),
        asked,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Text is what has no NUL in its first 8,000 bytes, as for Git's `similarity index`: only there a CR before LF does not count.
    /// (`native_rename_scores.rs` holds these rules against Git.)
    #[test]
    fn a_nul_behind_byte_8000_leaves_a_file_a_text() {
        let dos: Vec<u8> = (0..1_000).flat_map(|line| format!("line {line} of it\r\n").into_bytes()).collect();
        let unix: Vec<u8> = dos.iter().copied().filter(|byte| *byte != b'\r').collect();
        let with_nul = |text: &[u8], at: usize| {
            let mut text = text.to_vec();
            text[at] = 0;
            text
        };
        // (the lines are 16 to 18 bytes without their CR, and these scores are over the larger size)
        let score = |at: usize| git_score(&with_nul(&dos, at), &with_nul(&unix, at));
        assert!(git_score(&dos, &unix) > 90 && score(10) < 5 && score(9_000) > 90);
        assert_eq!((git_score(b"", b""), git_score(b"", b"a\n"), git_score(b"a\n", b"a\n")), (0, 0, 100));
        // a file and a piece of it, less than half as large: some callers ask for 35 %
        assert!((38..=40).contains(&git_score(&unix, &unix[..unix.len() * 2 / 5])));
    }

    /// The orders multiply over the dates; above the limit none is tried.
    #[test]
    fn merge_bases_of_one_date_are_tried_in_a_limited_number_of_orders() {
        let count = |ties: &[usize]| {
            let mut dated = Vec::new();
            for (date, tied) in ties.iter().enumerate() {
                for _ in 0..*tied {
                    let id = Oid::from_bytes(&[dated.len() as u8 + 1; 20]).unwrap();
                    dated.insert(0, (100 + date as i64, id));
                }
            }
            let orders = orders_by_date(dated.clone())?;
            let different: BTreeSet<_> = orders.iter().cloned().collect();
            assert_eq!(different.len(), orders.len());
            let date_of = |id: &Oid| dated.iter().find(|(_, other)| other == id).unwrap().0;
            for order in &orders {
                assert_eq!(order.len(), dated.len());
                assert!(order.is_sorted_by_key(date_of), "oldest first");
            }
            Some(orders.len())
        };
        for (ties, expected) in [
            (&[1][..], Some(1)),
            (&[1, 1, 1, 1, 1], Some(1)),
            (&[2, 1], Some(2)),
            (&[3], Some(6)),
            (&[2, 2, 2], Some(8)),
            (&[3, 2], Some(12)),
            (&[4], None),
            (&[2, 2, 2, 2], None),
            (&[3, 3], None),
            (&[40], None),
        ] {
            assert_eq!(count(ties), expected, "{ties:?}");
        }
    }

    /// A conflict of merge bases deeper than its markers can be counted is refused by name; one level less is marked. (The limit
    /// is the test's: Git itself merges 30,000 levels, which take long to make.)
    #[test]
    fn a_conflict_of_merge_bases_below_the_deepest_marked_level_is_refused() {
        let root = std::env::temp_dir().join(format!("simplegit-markedlevels-{}", crate::revisions::unique_name()));
        let repo = Repository::init(&root).unwrap();
        let commit = |text: &str, parents: &[Oid], when: i64| {
            let who = git2::Signature::new("A", "a@example.com", &git2::Time::new(1_700_000_000 + when, 0)).unwrap();
            let files = BTreeMap::from([("f".to_string(), (0o100644, repo.blob(text.as_bytes()).unwrap()))]);
            let tree = repo.find_tree(write_tree(&repo, &files)).unwrap();
            let parents: Vec<_> = parents.iter().map(|id| repo.find_commit(*id).unwrap()).collect();
            repo.commit(None, &who, &who, "c", &tree, &parents.iter().collect::<Vec<_>>()).unwrap()
        };
        let root_commit = commit("0\n", &[], 0);
        let mut tips = [commit("x\n", &[root_commit], 1), commit("y\n", &[root_commit], 2)];
        // three levels of two bases each, and the bases of every level conflict
        for level in 1..=3 {
            let [a, b] = tips;
            tips = [
                commit(&format!("x{level}\n"), &[a, b], 3 * level),
                commit(&format!("y{level}\n"), &[b, a], 3 * level + 1),
            ];
        }
        let merged = |most_marked_levels: usize| {
            let rules = Rules { most_marked_levels, ..Rules::read(&repo, &[], Route::configured()).unwrap().unwrap() };
            let bases = merge_bases(&repo, &tips).unwrap();
            assert_eq!(bases.len(), 2);
            let tips = tips.map(Tip::Commit);
            let tree = merged_bases(&repo, &bases, [&tips[0], &tips[1]], &rules, &Cancel::new()).unwrap()?;
            let blob = tree.get_name("f").unwrap().to_object(&repo).unwrap().peel_to_blob().unwrap();
            Ok::<_, Refusal>(String::from_utf8(blob.content().to_vec()).unwrap())
        };
        assert!(merged(3).unwrap().starts_with("<<<<<<<<< Temporary merge branch 1\n"));
        let refused = merged(2).unwrap_err();
        assert_eq!(refused.reason, "criss-cross: too many levels");
        assert!(refused.detail.contains("more than 2 times in a row"), "{}", refused.detail);
        drop(repo);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A merge and a search for moved files give the same with the limits and the driver they are told as with those they read
    /// from the settings themselves.
    #[test]
    fn the_limits_libgit2_is_told_are_those_it_would_read() {
        let root = std::env::temp_dir().join(format!("simplegit-limits-{}", crate::revisions::unique_name()));
        let repo = Repository::init(&root).unwrap();
        let tree = |folder: &str, first: &str, last: &str| {
            let mut files = Files::new();
            for n in 0..5 {
                let middle: String = (0..20).map(|line| format!("{n} line {line}\n")).collect();
                let id = repo.blob(format!("{first}{middle}{last}").as_bytes()).unwrap();
                files.insert(format!("{folder}/{n}"), (0o100644, id));
            }
            // (merged by content, and a conflict without a driver that says otherwise)
            files.insert("both".into(), (0o100644, repo.blob(format!("{first}{last}").as_bytes()).unwrap()));
            repo.find_tree(write_tree(&repo, &files)).unwrap()
        };
        let (base, ours, theirs) = (tree("a", "1\n", "2\n"), tree("b", "one\n", "2\n"), tree("a", "1\n", "two\n"));
        let config = root.join(".git/config");
        let plain = std::fs::read_to_string(&config).unwrap();
        let limits =
            ["", "=", "= 0", "= -1", "= -3", "= 1", "= 2", "= 4", "= 5", "= 6", "= 1k", "= 3g", "= many", "= 4x"];
        let drivers = ["text", "binary", "union", "not-there", "\"\""].map(|name| format!("= {name}"));
        let mut cases: Vec<String> = vec![String::new()];
        for diff in limits {
            cases.push(format!("[diff]\n\trenameLimit {diff}\n"));
            for merge in limits {
                cases.push(format!("[diff]\n\trenameLimit {diff}\n[merge]\n\trenameLimit {merge}\n"));
            }
        }
        cases.extend(limits.map(|merge| format!("[merge]\n\trenameLimit {merge}\n")));
        cases.extend(drivers.map(|driver| format!("[merge]\n\tdefault {driver}\n")));
        let (mut merges, mut searches) = (BTreeSet::new(), BTreeSet::new());
        for case in &cases {
            std::fs::write(&config, format!("{plain}{case}")).unwrap();
            let repo = Repository::open(&root).unwrap();
            let settings = crate::config_value::as_they_are(&repo).unwrap();
            let (told, driver) = (Limits::as_libgit2_reads(&settings), Drivers::read(&settings).unwrap().for_libgit2());
            let [with, without] = [true, false].map(|tell| {
                let mut options = git2::MergeOptions::new();
                options.find_renames(true).rename_threshold(50);
                if tell {
                    options.target_limit(told.merge).default_driver(driver.clone());
                }
                let index = repo.merge_trees(&base, &ours, &theirs, Some(&options)).unwrap();
                let merged: Vec<_> = index.iter().map(|entry| (entry.path, entry.flags >> 12 & 3, entry.id)).collect();
                let mut diff = repo.diff_tree_to_tree(Some(&base), Some(&ours), None).unwrap();
                let mut find = DiffFindOptions::new();
                find.renames(true).rename_threshold(30);
                if tell {
                    find.rename_limit(told.side);
                }
                diff.find_similar(Some(&mut find)).unwrap();
                let found: Vec<_> = diff
                    .deltas()
                    .map(|delta| (delta.status() as u32, delta.old_file().path_bytes().map(<[u8]>::to_vec)))
                    .collect();
                (merged, found)
            });
            assert_eq!(with, without, "{case:?}");
            merges.insert(with.0);
            searches.insert(with.1);
        }
        // (moved files found or not; one conflict and the drivers' ways)
        assert!(
            merges.len() >= 3 && searches.len() >= 2,
            "fixture: {} merges, {} searches",
            merges.len(),
            searches.len()
        );
        drop((base, ours, theirs));
        drop(repo);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Twin A of S6 phase 1: `side()`, built from the changed walk, against the side libgit2's tree diff gives (the code
    /// before the walk, kept here as the oracle), on random tree pairs. Also: every folder the walk opened differs
    /// between the two trees. `SGD_WALK_CASES` sets the number of pairs (400).
    #[test]
    fn the_changed_walk_lists_what_libgit2s_tree_diff_lists() {
        let root = std::env::temp_dir().join(format!("simplegit-changedwalk-{}", crate::revisions::unique_name()));
        let repo = Repository::init(&root).unwrap();
        let cases: u64 = std::env::var("SGD_WALK_CASES").ok().and_then(|text| text.parse().ok()).unwrap_or(400);
        let mut rng = Rng(0x5EED_CAFE);
        let (mut renames, mut typechanges, mut opened) = (0, 0, 0);
        for case in 0..cases {
            let base = random_files(&mut rng, &repo);
            let mut tip = base.clone();
            for _ in 0..1 + rng.below(6) {
                mutate(&mut rng, &repo, &mut tip);
            }
            let (base_tree, tip_tree) = (write_tree(&repo, &base), write_tree(&repo, &tip));
            let (base_tree, tip_tree) = (repo.find_tree(base_tree).unwrap(), repo.find_tree(tip_tree).unwrap());
            for detect in [false, true] {
                let whole = |tree: &Tree<'_>| TopTree::of(&repo, tree.id());
                let ours = side(&repo, &whole(&base_tree), &whole(&tip_tree), detect.then_some(1_000)).unwrap();
                let oracle = side_libgit2(&repo, &base_tree, &tip_tree, detect).unwrap();
                let shown = |side: &Side| {
                    format!(
                        "added {:?}\ndeleted {:?}\nmodified {:?}\ntypechanged {:?}\nblobs {:?}\nrenames {:?}\nambiguous {}\nfirm {:?}",
                        side.added,
                        side.deleted,
                        side.modified,
                        side.typechanged,
                        side.blobs,
                        side.renames,
                        side.ambiguous,
                        side.firm
                    )
                };
                assert_eq!(shown(&ours), shown(&oracle), "case {case} (detect {detect}): base {base:?}\ntip {tip:?}");
                renames += usize::from(detect && !ours.renames.is_empty());
                typechanges += usize::from(!ours.typechanged.is_empty());
                for folder in ours.opened.keys().filter(|folder| !folder.is_empty()) {
                    let id = |tree: &Tree<'_>| entry_at(&repo, tree, folder).filter(|(mode, _)| is_folder(*mode));
                    assert_ne!(
                        id(&base_tree),
                        id(&tip_tree),
                        "case {case}: the walk opened the unchanged folder {folder:?}"
                    );
                    opened += 1;
                }
            }
        }
        assert!(
            renames > 0 && typechanges > 0,
            "the random pairs had renames ({renames}) and kind changes ({typechanges})"
        );
        eprintln!(
            "EVIDENCE|changed walk|{cases} random tree pairs, each with and without rename detection: the same sides as \
             libgit2's tree diff; {renames} with renames, {typechanges} with kind changes, {opened} folders opened, each \
             one that differs"
        );
        drop(repo);
        let _ = std::fs::remove_dir_all(&root);
    }

    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }

    /// A path's entry: raw mode and id.
    type Files = BTreeMap<String, (i32, Oid)>;

    const NAMES: [&str; 10] = ["a", "b", "A", "B", "c.txt", "C.txt", "d", "sub", "x.y", "x"];
    const TEXTS: [&str; 5] = [
        "one\n",
        "two\n",
        "alpha one\nbeta two\ngamma three\ndelta four\nepsilon five\nzeta six\n",
        "alpha one\nbeta two\ngamma three\ndelta four\nepsilon five\nzeta SIX\n",
        "",
    ];

    fn random_path(rng: &mut Rng) -> String {
        let depth = 1 + rng.below(3) as usize;
        (0..depth).map(|_| NAMES[rng.below(NAMES.len() as u64) as usize]).collect::<Vec<_>>().join("/")
    }

    fn random_entry(rng: &mut Rng, repo: &Repository) -> (i32, Oid) {
        let text = TEXTS[rng.below(TEXTS.len() as u64) as usize];
        match rng.below(8) {
            0 => (0o120000, repo.blob(b"target/of/a/link").unwrap()),
            1 => (0o160000, Oid::from_bytes(&[(rng.below(3) + 1) as u8; 20]).unwrap()),
            2 => (0o100755, repo.blob(text.as_bytes()).unwrap()),
            _ => (0o100644, repo.blob(text.as_bytes()).unwrap()),
        }
    }

    /// Puts `entry` at `path`, removing what would stand in its way: a file where one of its folders goes, or the
    /// files of a folder where it goes.
    fn put(files: &mut Files, path: &str, entry: (i32, Oid)) {
        files.retain(|existing, _| {
            let folder_of_new =
                path.starts_with(existing.as_str()) && path.as_bytes().get(existing.len()) == Some(&b'/');
            let below_new = existing.starts_with(path) && existing.as_bytes().get(path.len()) == Some(&b'/');
            !folder_of_new && !below_new
        });
        files.insert(path.to_string(), entry);
    }

    fn random_files(rng: &mut Rng, repo: &Repository) -> Files {
        let mut files = Files::new();
        for _ in 0..3 + rng.below(12) {
            let (path, entry) = (random_path(rng), random_entry(rng, repo));
            put(&mut files, &path, entry);
        }
        files
    }

    fn pick(rng: &mut Rng, files: &Files) -> Option<String> {
        (!files.is_empty()).then(|| files.keys().nth(rng.below(files.len() as u64) as usize).unwrap().clone())
    }

    /// One random change: content, mode, kind, delete, add, move (also to other capitals), a folder made a file and a
    /// file made a folder.
    fn mutate(rng: &mut Rng, repo: &Repository, files: &mut Files) {
        let Some(path) = pick(rng, files) else {
            let (path, entry) = (random_path(rng), random_entry(rng, repo));
            put(files, &path, entry);
            return;
        };
        let (mode, id) = files[&path];
        match rng.below(9) {
            0 => {
                let text = TEXTS[rng.below(TEXTS.len() as u64) as usize];
                files.insert(path, (mode, repo.blob(format!("{text}changed {}\n", rng.below(3)).as_bytes()).unwrap()));
            }
            1 if mode == 0o100644 || mode == 0o100755 => {
                files.insert(path, (if mode == 0o100644 { 0o100755 } else { 0o100644 }, id));
            }
            2 => {
                let entry = random_entry(rng, repo);
                files.insert(path, entry);
            }
            3 => {
                files.remove(&path);
            }
            4 => {
                let (to, entry) = (random_path(rng), random_entry(rng, repo));
                put(files, &to, entry);
            }
            5 => {
                files.remove(&path);
                let to = random_path(rng);
                put(files, &to, (mode, id));
            }
            6 => {
                files.remove(&path);
                let to = if path.chars().any(|c| c.is_ascii_lowercase()) {
                    path.to_ascii_uppercase()
                } else {
                    path.to_ascii_lowercase()
                };
                put(files, &to, (mode, id));
            }
            7 => match path.rfind('/') {
                // the folder becomes a file
                Some(at) => {
                    let folder = path[..at].to_string();
                    let entry = random_entry(rng, repo);
                    put(files, &folder, entry);
                }
                None => {
                    files.remove(&path);
                }
            },
            _ => {
                // the file becomes a folder
                let entry = random_entry(rng, repo);
                put(files, &format!("{path}/{}", NAMES[rng.below(NAMES.len() as u64) as usize]), entry);
            }
        }
    }

    /// What is in a folder that cannot be read is not known: a submodule, or a name that differs only in capitals.
    #[test]
    fn a_folder_that_cannot_be_read_is_not_passed_over() {
        let root = std::env::temp_dir().join(format!("sgd-unread-{}", std::process::id()));
        let repo = Repository::init_bare(&root).unwrap();
        repo.config().unwrap().set_bool("core.ignorecase", true).unwrap();
        let blob = repo.blob(b"x").unwrap();
        let files: Files = ["a", "folder/f"].into_iter().map(|path| (path.to_string(), (0o100644, blob))).collect();
        let whole = repo.find_tree(write_tree(&repo, &files)).unwrap();
        let inner = whole.get_name("folder").unwrap().id();
        assert_eq!(refuse_submodule_changes(&whole, &whole, &whole), Ok(()));
        assert_eq!(refuse_case_collisions(&repo, &[&whole]), Ok(()));
        let name = inner.to_string();
        std::fs::remove_file(root.join("objects").join(&name[..2]).join(&name[2..])).unwrap();
        let repo = Repository::open(&root).unwrap();
        let whole = repo.find_tree(whole.id()).unwrap();
        for refusal in [
            refuse_submodule_changes(&whole, &whole, &whole).unwrap_err(),
            refuse_case_collisions(&repo, &[&whole]).unwrap_err(),
        ] {
            assert!(refusal.reason == UNREAD && refusal.detail.contains(&name), "{refusal}");
        }
        drop(whole);
        drop(repo);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A commit or its tree is not there: the merge says of the first such one what libgit2 says when it is asked for its tree.
    #[test]
    fn a_tree_that_is_missing_is_told_by_its_commit() {
        let root = std::env::temp_dir().join(format!("sgd-no-tree-{}", std::process::id()));
        let repo = Repository::init_bare(&root).unwrap();
        let who = git2::Signature::new("A", "a@example.com", &git2::Time::new(1_700_000_000, 0)).unwrap();
        let commit = |text: &str| {
            let files = Files::from([("f".to_string(), (0o100644, repo.blob(text.as_bytes()).unwrap()))]);
            let tree = repo.find_tree(write_tree(&repo, &files)).unwrap();
            (repo.commit(None, &who, &who, text, &tree, &[]).unwrap(), tree.id())
        };
        let made = ["base", "ours", "theirs"].map(commit);
        let [base, ours, theirs] = made.map(|(commit, _)| commit);
        let of = |id: Oid| {
            let name = id.to_string();
            root.join("objects").join(&name[..2]).join(&name[2..])
        };
        for missing in 1..1_u32 << 6 {
            let gone: Vec<Oid> = made
                .iter()
                .flat_map(|(commit, tree)| [*commit, *tree])
                .enumerate()
                .filter_map(|(n, id)| (missing >> n & 1 == 1).then_some(id))
                .collect();
            gone.iter().for_each(|id| std::fs::rename(of(*id), of(*id).with_extension("away")).unwrap());
            let new = || Repository::open(&root).unwrap();
            let asked = new();
            let said = [base, ours, theirs]
                .into_iter()
                .find_map(|id| asked.find_object(id, None).and_then(|object| object.peel_to_tree()).err())
                .expect("one is missing");
            let Err(error) = compute_with_base(&new(), base, ours, theirs) else { panic!("{missing:06b}: a merge") };
            assert_eq!(format!("{error:#}"), said.to_string(), "{missing:06b}");
            gone.iter().for_each(|id| std::fs::rename(of(*id).with_extension("away"), of(*id)).unwrap());
        }
        assert!(compute_with_base(&repo, base, ours, theirs).is_ok());
        drop(repo);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_file_and_a_folder_of_one_name_are_never_one_tree() {
        let folder = std::env::temp_dir().join(format!("sgd-both-names-{}", std::process::id()));
        let repo = Repository::init_bare(&folder).unwrap();
        let blob = repo.blob(b"x").unwrap();
        // (`d/h.c` sorts between the two)
        let paths: [&[u8]; 4] = [b"d/h", b"d/h.c", b"d/h/x", b"k"];
        let entries: Vec<(&[u8], u32, Oid)> = paths.iter().map(|path| (*path, 0o100644, blob)).collect();
        let error = write_level(&repo, &entries, &[]).expect_err("both names").to_string();
        let fine = write_level(&repo, &entries[1..], &[]);
        drop(repo);
        std::fs::remove_dir_all(&folder).unwrap();
        assert!(error.contains("'h' both as a file and as a folder"), "{error}");
        fine.unwrap();
    }

    fn write_tree(repo: &Repository, files: &Files) -> Oid {
        let mut children: BTreeMap<&str, Files> = BTreeMap::new();
        let mut builder = repo.treebuilder(None).unwrap();
        for (path, (mode, id)) in files {
            match path.split_once('/') {
                Some((folder, rest)) => {
                    children.entry(folder).or_default().insert(rest.to_string(), (*mode, *id));
                }
                None => {
                    builder.insert(path, *id, *mode).unwrap();
                }
            }
        }
        for (folder, files) in children {
            builder.insert(folder, write_tree(repo, &files), 0o040000).unwrap();
        }
        builder.write().unwrap()
    }

    /// The side as libgit2's tree diff gave it before S6 (the oracle).
    fn side_libgit2(repo: &Repository, base: &Tree<'_>, tip: &Tree<'_>, detect: bool) -> Result<Side> {
        let mut options = DiffOptions::new();
        options.include_typechange(true);
        let diff = repo.diff_tree_to_tree(Some(base), Some(tip), Some(&mut options))?;
        let mut out = Side::empty();
        for delta in diff.deltas() {
            let old = delta.old_file().path_bytes().map(<[u8]>::to_vec).unwrap_or_default();
            let new = delta.new_file().path_bytes().map(<[u8]>::to_vec).unwrap_or_default();
            let (old_mode, new_mode) = (u32::from(delta.old_file().mode()), u32::from(delta.new_file().mode()));
            match delta.status() {
                Delta::Added => {
                    out.added.insert(new, (new_mode, delta.new_file().id()));
                }
                Delta::Deleted => {
                    out.deleted.insert(old, (old_mode, delta.old_file().id()));
                }
                Delta::Typechange => {
                    out.typechanged.insert(new);
                }
                _ => {
                    out.blobs.insert(new.clone(), (delta.old_file().id(), delta.new_file().id()));
                    out.modified.insert(new, (old_mode, new_mode));
                }
            }
        }
        // the pairs that may be renames
        if !detect {
            return Ok(out);
        }
        if out.added.len() * out.deleted.len() > 3000 {
            return Ok(out);
        }
        let mut seen_src: BTreeMap<&Vec<u8>, usize> = BTreeMap::new();
        let mut seen_dst: BTreeMap<&Vec<u8>, usize> = BTreeMap::new();
        for (src, (src_mode, src_id)) in &out.deleted {
            for (dst, (dst_mode, dst_id)) in &out.added {
                if kind_of(*src_mode) != kind_of(*dst_mode) {
                    continue;
                }
                let exact = src_id == dst_id;
                let similar = !exact && kind_of(*src_mode) == 0 && {
                    let (a, b) = (repo.find_blob(*src_id), repo.find_blob(*dst_id));
                    matches!((a, b), (Ok(a), Ok(b)) if git_score(a.content(), b.content()) >= 35)
                };
                if exact || similar {
                    out.renames.push((src.clone(), dst.clone()));
                    *seen_src.entry(src).or_default() += 1;
                    *seen_dst.entry(dst).or_default() += 1;
                }
            }
        }
        out.ambiguous = seen_src.values().chain(seen_dst.values()).any(|n| *n > 1);
        // what libgit2 pairs at a low threshold is a candidate too
        let mut diff = repo.diff_tree_to_tree(Some(base), Some(tip), Some(&mut options))?;
        let mut find = DiffFindOptions::new();
        find.renames(true).rename_threshold(30).copies(false);
        diff.find_similar(Some(&mut find))?;
        for delta in diff.deltas() {
            if delta.status() == Delta::Renamed {
                let old = delta.old_file().path_bytes().map(<[u8]>::to_vec).unwrap_or_default();
                let new = delta.new_file().path_bytes().map(<[u8]>::to_vec).unwrap_or_default();
                if !out.renames.contains(&(old.clone(), new.clone())) {
                    out.renames.push((old, new));
                }
            }
        }
        // which of them both measures are sure of
        let mut by_score: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
        for (src, dst) in &out.renames {
            let (Some((src_mode, src_id)), Some((dst_mode, dst_id))) = (out.deleted.get(src), out.added.get(dst))
            else {
                continue;
            };
            if kind_of(*src_mode) != 0 || kind_of(*dst_mode) != 0 {
                continue;
            }
            if src_id == dst_id {
                out.firm.insert((src.clone(), dst.clone()));
            } else if let (Ok(a), Ok(b)) = (repo.find_blob(*src_id), repo.find_blob(*dst_id))
                && git_score(a.content(), b.content()) >= u32::from(FIRM)
            {
                by_score.push((src.clone(), dst.clone()));
            }
        }
        if !by_score.is_empty() {
            let mut strict = repo.diff_tree_to_tree(Some(base), Some(tip), Some(&mut options))?;
            let mut find = DiffFindOptions::new();
            find.renames(true).rename_threshold(FIRM).copies(false);
            strict.find_similar(Some(&mut find))?;
            for delta in strict.deltas() {
                if delta.status() == Delta::Renamed {
                    let old = delta.old_file().path_bytes().map(<[u8]>::to_vec).unwrap_or_default();
                    let new = delta.new_file().path_bytes().map(<[u8]>::to_vec).unwrap_or_default();
                    if by_score.contains(&(old.clone(), new.clone())) {
                        out.firm.insert((old, new));
                    }
                }
            }
        }
        Ok(out)
    }
}
