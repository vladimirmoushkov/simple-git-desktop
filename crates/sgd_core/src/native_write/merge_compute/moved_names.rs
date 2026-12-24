//! Moved files that meet: a file that each side moved to a place of its own, and a file moved to a name where the other
//! side has put another one (added there, or moved there itself).
//!
//! What Git leaves of them is in `artifacts/nogit/design/rename-shapes-behaviour.md`; this is written from that sheet and from
//! the tests of `native_merge_bases`. In both shapes the moved file is first made one version ([`Version`]) from what the two
//! sides did to it, under whatever name:
//! - moved to two places, that version stands at both names;
//! - moved onto another file, it is its side's version of a file both sides added.
//!
//! The merge finds the meetings before anything is written ([`Meetings::add`], [`Meetings::check`]), takes their names out
//! of libgit2's result and puts the versions there as the commits have them ([`Meetings::settle_in`]). The versions
//! that have to be merged themselves can hold markers with the names of the two sides, which only the one who writes the
//! files knows: [`settled`] makes them.

use super::*;
use crate::native_write::merge_state::{Style, merge_texts, options_of};
use std::borrow::Cow;

/// A mode and a blob.
type File = (u32, Oid);

/// A moved file: what it was, and what each side has of it.
#[derive(Debug, Clone)]
struct Mover {
    from: Vec<u8>,
    base: File,
    /// Our side's and their side's version, each with its name; None where the side deleted the file.
    sides: [Option<(Vec<u8>, File)>; 2],
}

/// What one side puts at the name where two files meet.
#[derive(Debug, Clone)]
enum Brought {
    Added(File),
    Moved(Mover),
}

#[derive(Debug, Clone)]
enum Meeting {
    /// Moved to one place by our side and to another by theirs.
    TwoPlaces(Mover),
    /// Our side's file and their side's file at the name `at`.
    OnePlace { at: Vec<u8>, sides: Box<[Brought; 2]> },
}

/// The meetings of one merge.
#[derive(Debug, Clone, Default)]
pub(in crate::native_write) struct Meetings {
    found: Vec<Meeting>,
    /// The commit that is merged, picked or applied.
    pub their_commit: Option<Oid>,
}

/// A moved file made one.
struct Version {
    file: File,
    /// The text, where it is in neither side.
    text: Option<Vec<u8>>,
    /// Both sides changed the content, each in its way.
    merged: bool,
    conflicts: bool,
}

/// The files of a merge with the meetings settled.
pub(in crate::native_write) struct Settled<'a> {
    pub entries: Cow<'a, [MergedEntry]>,
    /// Lines for Git's report: the path each belongs to, and its text. Those of `first` go by the old names of the files.
    pub first: Vec<(Vec<u8>, String)>,
    pub not_merged: Vec<(Vec<u8>, String)>,
    pub auto_merged: Vec<Vec<u8>>,
    /// The names where one file is empty and gives way to the other: Git reports no conflict of two added files there.
    pub given_way: BTreeSet<Vec<u8>>,
    /// What the application adds to Git's words, behind the conflict of the path.
    pub only_there: Vec<(Vec<u8>, String)>,
}

fn is_file(file: &File) -> bool {
    kind_of(file.0) == 0
}

fn is_empty(file: &File) -> Result<bool> {
    Ok(crate::object_id::Format::of_id(file.1).hash(git2::ObjectType::Blob, b"")? == file.1)
}

/// The sides in the order ours, theirs: `one` is ours when `by_ours`.
fn in_order<T>(by_ours: bool, one: T, other: T) -> [T; 2] {
    if by_ours { [one, other] } else { [other, one] }
}

/// A file that `a` moved from `src` to `dst`, with what `b` did to it at its old name. None when that is more than an edit or
/// a deletion of the file itself, or the move is not a sure one.
fn mover(a: &Side, b: &Side, src: &[u8], dst: &[u8], by_ours: bool) -> Option<Mover> {
    let (base, moved) = (*a.deleted.get(src)?, *a.added.get(dst)?);
    let sure = a.firm.contains(&(src.to_vec(), dst.to_vec()));
    let elsewhere = b.renames.iter().any(|(old, _)| old == src);
    let beside = b.changed().into_iter().any(|path| path != src && related(path, src));
    if !sure || elsewhere || beside || b.typechanged.contains(src) || !is_file(&base) || !is_file(&moved) {
        return None;
    }
    let other = if b.deleted.contains_key(src) {
        None
    } else {
        // (only a file whose mode or content changed is in the lists)
        let file = match (b.modified.get(src), b.blobs.get(src)) {
            (Some((_, mode)), Some((_, id))) => (*mode, *id),
            (None, None) => base,
            _ => return None,
        };
        Some((src.to_vec(), file)).filter(|(_, file)| is_file(file)).map(Some)?
    };
    let sides = in_order(by_ours, Some((dst.to_vec(), moved)), other);
    Some(Mover { from: src.to_vec(), base, sides })
}

impl Meetings {
    pub(super) fn is_empty(&self) -> bool {
        self.found.is_empty()
    }

    /// Takes the move of `src` to `dst` by the side `a` (ours when `by_ours`), which `b` touched at one of its ends. False when
    /// it is none of the two shapes, and has to be refused.
    pub(super) fn add(&mut self, a: &Side, b: &Side, src: &[u8], dst: &[u8], by_ours: bool) -> bool {
        self.two_places(a, b, src, dst, by_ours) || self.one_place(a, b, src, dst, by_ours)
    }

    fn two_places(&mut self, a: &Side, b: &Side, src: &[u8], dst: &[u8], by_ours: bool) -> bool {
        let mut others = b.renames.iter().filter(|(old, _)| old == src);
        let (Some((_, other)), None) = (others.next(), others.next()) else { return false };
        let sure = |side: &Side, to: &[u8]| side.firm.contains(&(src.to_vec(), to.to_vec()));
        if other == dst || !sure(a, dst) || !sure(b, other) || touched(b, dst) || touched(a, other) {
            return false;
        }
        let (Some(base), Some(here), Some(there)) = (a.deleted.get(src), a.added.get(dst), b.added.get(other)) else {
            return false;
        };
        if ![base, here, there].into_iter().all(is_file) {
            return false;
        }
        // (it comes up once for each side)
        if by_ours {
            let sides = [Some((dst.to_vec(), *here)), Some((other.clone(), *there))];
            self.found.push(Meeting::TwoPlaces(Mover { from: src.to_vec(), base: *base, sides }));
        }
        true
    }

    fn one_place(&mut self, a: &Side, b: &Side, src: &[u8], dst: &[u8], by_ours: bool) -> bool {
        let Some(there) = b.added.get(dst).filter(|file| is_file(file)) else { return false };
        if b.changed().into_iter().any(|path| path != dst && related(path, dst)) {
            return false;
        }
        let Some(one) = mover(a, b, src, dst, by_ours) else { return false };
        let mut sources = b.renames.iter().filter(|(_, new)| new == dst);
        let other = match (sources.next(), sources.next()) {
            (None, _) => Brought::Added(*there),
            (Some((source, _)), None) => match mover(b, a, source, dst, !by_ours) {
                Some(other) => Brought::Moved(other),
                None => return false,
            },
            _ => return false,
        };
        let known = self.found.iter().any(|meeting| matches!(meeting, Meeting::OnePlace { at, .. } if at == dst));
        if !known {
            let sides = Box::new(in_order(by_ours, Brought::Moved(one), other));
            self.found.push(Meeting::OnePlace { at: dst.to_vec(), sides });
        }
        true
    }

    /// Every name of the meetings.
    fn names(&self) -> BTreeSet<&[u8]> {
        self.found.iter().flat_map(Meeting::names).collect()
    }

    /// Refuses what is not followed for a moved file.
    pub(super) fn check(
        &self,
        repo: &Repository,
        attributes: &MergeAttributes<'_>,
        default: Option<&[u8]>,
    ) -> std::result::Result<(), Refusal> {
        for meeting in &self.found {
            let names = meeting.names();
            for name in &names {
                let text = path_text(name);
                if std::str::from_utf8(name).is_err() {
                    return refuse(
                        "moved files meet",
                        format!("'{text}' was moved, and its name is not readable text"),
                    );
                }
                let asked = attributes.ask(name).and_then(|found| Ok((found, attributes.converts(name)?)));
                let (found, converts) = match asked {
                    Ok(asked) => asked,
                    Err(why) => return refuse("attributes", format!("how '{text}' is to be merged: {why}")),
                };
                if converts || found.marker_size || BuiltIn::of(&found.merge, default) != BuiltIn::Text {
                    return refuse(
                        "moved files meet",
                        format!(
                            "'{text}' was moved on one side and met by the other, and its attributes change how it is merged or written"
                        ),
                    );
                }
            }
            let distinct: BTreeSet<String> = names.iter().map(|name| folded(name)).collect();
            // (a setting that says neither yes nor no is taken for yes: that refuses)
            let ignores_case = || {
                let config = repo.config().ok();
                let flag = config.map(|config| crate::config_value::flag(&config, "core.ignorecase"));
                !matches!(flag, Some(Ok(None | Some(false))))
            };
            if distinct.len() < names.len() && ignores_case() {
                let text = path_text(&meeting.movers()[0].from);
                return refuse(
                    "case",
                    format!("'{text}' was moved to a name that differs from another only in capitals"),
                );
            }
            if let Meeting::OnePlace { at, sides } = meeting {
                for (mine, (this, other)) in [(0, (&sides[0], &sides[1])), (1, (&sides[1], &sides[0]))] {
                    let (Brought::Moved(moved), Brought::Added(added)) = (this, other) else { continue };
                    let version = |side: usize| moved.sides[side].as_ref().map(|(_, file)| file.1);
                    if version(mine) == Some(added.1) && version(1 - mine).is_some_and(|id| id != moved.base.1) {
                        let (from, at) = (path_text(&moved.from), path_text(at));
                        return refuse(
                            "moved files meet",
                            format!(
                                "one side moved '{from}' to '{at}', and the other has the same file at '{at}' and changed \
                                 '{from}': Git would drop that change"
                            ),
                        );
                    }
                }
            }
        }
        Ok(())
    }

    /// Puts the meetings into `index`, libgit2's merge, in the place of what it made of their names. Two files that turn out to
    /// be the same are settled here; they leave the list.
    pub(super) fn settle_in(
        &mut self,
        repo: &Repository,
        index: &mut Index,
        algorithm: Algorithm,
        auto_merged: &mut Vec<Vec<u8>>,
    ) -> Result<std::result::Result<(), Refusal>> {
        for name in self.names() {
            let path = crate::paths::from_bytes(name).ok_or_else(|| anyhow::anyhow!("a name cannot be looked up"))?;
            for stage in 0..4 {
                if index.get_path(&path, stage).is_some() {
                    index.remove(&path, stage)?;
                }
            }
        }
        let mut open = Vec::new();
        for meeting in std::mem::take(&mut self.found) {
            if let Meeting::OnePlace { at, sides } = &meeting {
                let found = match one_file(repo, at, sides, algorithm, auto_merged)? {
                    Ok(found) => found,
                    Err(refusal) => return Ok(Err(refusal)),
                };
                if let Some((mode, id)) = found {
                    let entry = MergedEntry { path: at.clone(), stage: 0, mode, id };
                    index.add(&crate::native_write::integrate::stage_entry(&entry))?;
                    continue;
                }
            }
            for entry in meeting.raw() {
                index.add(&crate::native_write::integrate::stage_entry(&entry))?;
            }
            open.push(meeting);
        }
        self.found = open;
        Ok(Ok(()))
    }

    /// Whether `path` is a name of a meeting that ended in a conflict.
    pub(super) fn holds(&self, path: &[u8]) -> bool {
        self.names().contains(path)
    }
}

/// The one file that the two at the name `at` are: they are the same, or one is empty and gives way to the other. None when
/// they are in conflict.
fn one_file(
    repo: &Repository,
    at: &[u8],
    sides: &[Brought; 2],
    algorithm: Algorithm,
    auto_merged: &mut Vec<Vec<u8>>,
) -> Result<std::result::Result<Option<File>, Refusal>> {
    // (whether two texts can be merged does not depend on what is written at the markers)
    let labels = Labels { ours: String::new(), theirs: String::new(), base: String::new(), longer: 1 };
    let (mut files, mut sources, mut open, mut deleted) = (Vec::new(), Vec::new(), None, false);
    for side in sides {
        let moved = match side {
            Brought::Added(file) => {
                files.push((*file, None));
                continue;
            }
            Brought::Moved(moved) => moved,
        };
        let Some(version) = moved.version(repo, &labels, Style::Merge, algorithm)? else {
            let (from, at) = (path_text(&moved.from), path_text(at));
            return Ok(refuse(
                "moved files meet",
                format!(
                    "both sides changed the binary file '{from}', and it was moved to '{at}', where the other side has a file too"
                ),
            ));
        };
        if version.conflicts {
            open = Some(&moved.from);
        }
        deleted |= moved.sides.iter().any(Option::is_none);
        if version.merged {
            sources.push(moved.from.clone());
        }
        files.push((version.file, version.text));
    }
    let empty = [is_empty(&files[0].0)?, is_empty(&files[1].0)?];
    let (same, modes) = (files[0].0 == files[1].0, files[0].0.0 == files[1].0.0);
    if !same && (!modes || empty == [false; 2]) {
        return Ok(Ok(None));
    }
    if let Some(from) = open {
        // Git ends such a merge without a conflict where the markers are in the moved file: it commits them
        let (from, at) = (path_text(from), path_text(at));
        return Ok(refuse(
            "moved files meet",
            format!(
                "'{from}' was moved to '{at}' and is in conflict itself, and the other side has an empty file at '{at}'"
            ),
        ));
    }
    if deleted {
        // (moved on one side and deleted on the other stays a conflict, whatever is beside it)
        return Ok(Ok(None));
    }
    let (file, text) = files.swap_remove(usize::from(empty[0]));
    if let Some(text) = text {
        repo.blob(&text)?;
    }
    // (what Git's report says: it merges nothing where the two are the same)
    auto_merged.retain(|path| path != at);
    auto_merged.extend(sources);
    if !same {
        auto_merged.push(at.to_vec());
    }
    Ok(Ok(Some(file)))
}

impl Meeting {
    fn movers(&self) -> Vec<&Mover> {
        match self {
            Meeting::TwoPlaces(moved) => vec![moved],
            Meeting::OnePlace { sides, .. } => sides
                .iter()
                .filter_map(|side| match side {
                    Brought::Moved(moved) => Some(moved),
                    Brought::Added(_) => None,
                })
                .collect(),
        }
    }

    fn names(&self) -> BTreeSet<&[u8]> {
        let mut names = BTreeSet::new();
        for moved in self.movers() {
            names.insert(moved.from.as_slice());
            names.extend(moved.sides.iter().flatten().map(|(name, _)| name.as_slice()));
        }
        names
    }

    /// The lines of the index, with the versions the commits have.
    fn raw(&self) -> Vec<MergedEntry> {
        let line = |path: &[u8], stage: u16, (mode, id): File| MergedEntry { path: path.to_vec(), stage, mode, id };
        match self {
            Meeting::TwoPlaces(moved) => {
                let mut lines = vec![line(&moved.from, 1, moved.base)];
                lines.extend(
                    (2..).zip(moved.sides.iter().flatten()).map(|(stage, (name, file))| line(name, stage, *file)),
                );
                lines
            }
            Meeting::OnePlace { at, sides } => (2..)
                .zip(sides.iter())
                .map(|(stage, side)| {
                    let file = match side {
                        Brought::Added(file) => *file,
                        // (the side that moved it is the one that has it at this name)
                        Brought::Moved(moved) => moved
                            .sides
                            .iter()
                            .flatten()
                            .find(|(name, _)| name == at)
                            .map_or(moved.base, |(_, file)| *file),
                    };
                    line(at, stage, file)
                })
                .collect(),
        }
    }
}

impl Mover {
    /// The file with what both sides did to it. None when it is binary and both changed it.
    fn version(
        &self,
        repo: &Repository,
        labels: &Labels,
        style: Style,
        algorithm: Algorithm,
    ) -> Result<Option<Version>> {
        let known = |file: File| Ok(Some(Version { file, text: None, merged: false, conflicts: false }));
        let [ours, theirs] = match &self.sides {
            [Some((_, ours)), Some((_, theirs))] => [*ours, *theirs],
            [Some((_, only)), None] | [None, Some((_, only))] => return known(*only),
            [None, None] => return known(self.base),
        };
        let mode = if ours.0 == self.base.0 { theirs.0 } else { ours.0 };
        if ours.1 == theirs.1 || theirs.1 == self.base.1 {
            return known((mode, ours.1));
        }
        if ours.1 == self.base.1 {
            return known((mode, theirs.1));
        }
        let blobs = [repo.find_blob(self.base.1)?, repo.find_blob(ours.1)?, repo.find_blob(theirs.1)?];
        let texts = blobs.each_ref().map(|blob| blob.content());
        // (Git looks at the first 8,000 bytes; a NUL behind them is refused like one before)
        if texts.iter().any(|text| text.contains(&0)) {
            return Ok(None);
        }
        let mut options = options_of(labels, style, algorithm)?;
        let result = merge_texts(texts, [0o100644; 3], &mut options)?;
        let text = result.content().to_vec();
        let id = crate::object_id::Format::of_id(self.base.1).hash(git2::ObjectType::Blob, &text)?;
        Ok(Some(Version { file: (mode, id), text: Some(text), merged: true, conflicts: !result.is_automergeable() }))
    }

    /// The labels of the two sides, each with its name of the file. The markers are one longer: they can stand between others.
    fn labels(&self, labels: &Labels) -> Labels {
        let name =
            |side: usize| self.sides[side].as_ref().map_or_else(|| path_text(&self.from), |(name, _)| path_text(name));
        Labels {
            ours: format!("{}:{}", labels.ours, name(0)),
            theirs: format!("{}:{}", labels.theirs, name(1)),
            base: format!("{}:{}", labels.base, path_text(&self.from)),
            longer: labels.longer + 1,
        }
    }
}

/// The entries of `computed` with every moved file made one, and what Git says about it. `labels` name the two sides at the
/// markers. The new blobs are written.
pub(in crate::native_write) fn settled<'a>(
    repo: &Repository,
    computed: &'a Computed,
    labels: &Labels,
    style: Style,
) -> Result<Settled<'a>> {
    let entries = Cow::Borrowed(computed.entries.as_slice());
    let mut settled = Settled {
        entries,
        first: Vec::new(),
        not_merged: Vec::new(),
        auto_merged: Vec::new(),
        given_way: BTreeSet::new(),
        only_there: Vec::new(),
    };
    for meeting in &computed.meetings.found {
        let mut movers = meeting.movers();
        movers.sort_by(|a, b| a.from.cmp(&b.from));
        for moved in movers {
            let named = moved.labels(labels);
            let from = path_text(&moved.from);
            let version = moved.version(repo, &named, style, computed.algorithm)?;
            if version.as_ref().is_none_or(|version| version.merged) {
                settled.auto_merged.push(moved.from.clone());
            }
            let Some(version) = version else {
                // each name keeps the version of its side
                let line = format!("warning: Cannot merge binary files: {from} ({} vs. {})", named.ours, named.theirs);
                settled.not_merged.push((moved.from.clone(), line));
                // ... but where only theirs changed the mode, both names have our content with that mode (A9 of the sheet;
                // `content_that_is_only_in_the_other_commit_is_named`)
                if let [Some((_, ours)), Some((name, theirs))] = &moved.sides
                    && ours.0 == moved.base.0
                    && theirs.0 != ours.0
                {
                    // (two equal versions: without a word the person would lose the other side's edit)
                    if let Some(commit) = computed.meetings.their_commit {
                        let (name, commit) = (path_text(name), &commit.to_string()[..7]);
                        let line = format!(
                            "Both files have the content of {}. The other version is only in commit {commit}, as {name}.",
                            labels.ours
                        );
                        settled.only_there.push((moved.from.clone(), line));
                    }
                    let names = moved.sides.iter().flatten().map(|(name, _)| name);
                    for (stage, name) in (2..).zip(names) {
                        let own = |entry: &&mut MergedEntry| entry.stage == stage && entry.path == *name;
                        for entry in settled.entries.to_mut().iter_mut().filter(own) {
                            (entry.mode, entry.id) = (theirs.0, ours.1);
                        }
                    }
                }
                continue;
            };
            if let Some(text) = &version.text {
                repo.blob(text)?;
            }
            let ours = moved.sides[0].as_ref().map(|(name, _)| name);
            let theirs = moved.sides[1].as_ref().map(|(name, _)| name);
            // the stages that this version is: our side's and their side's at two places, else the one that moved it
            for (stage, name) in [(2, ours), (3, theirs)] {
                let Some(name) = name.filter(|name| **name != moved.from) else { continue };
                for entry in
                    settled.entries.to_mut().iter_mut().filter(|entry| entry.stage == stage && entry.path == *name)
                {
                    (entry.mode, entry.id) = version.file;
                }
                let Meeting::OnePlace { at, .. } = meeting else { continue };
                let (mover, other) =
                    if stage == 2 { (&labels.ours, &labels.theirs) } else { (&labels.theirs, &labels.ours) };
                let to = path_text(at);
                if moved.sides.iter().any(Option::is_none) {
                    let line =
                        format!("CONFLICT (rename/delete): {from} renamed to {to} in {mover}, but deleted in {other}.");
                    settled.first.push((at.clone(), line));
                } else if version.conflicts {
                    let line = format!(
                        "CONFLICT (rename involved in collision): rename of {from} -> {to} has content conflicts AND collides \
                         with another path; this may result in nested conflict markers."
                    );
                    settled.first.push((at.clone(), line));
                }
            }
        }
    }
    for meeting in &computed.meetings.found {
        let Meeting::OnePlace { at, .. } = meeting else { continue };
        let files: Vec<File> =
            settled.entries.iter().filter(|entry| entry.path == *at).map(|entry| (entry.mode, entry.id)).collect();
        if let [ours, theirs] = files[..]
            && ours.0 == theirs.0
            && (is_empty(&ours)? || is_empty(&theirs)?)
        {
            settled.given_way.insert(at.clone());
        }
    }
    Ok(settled)
}
