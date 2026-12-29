//! What would go with a repository's own folder: the commits that no remote branch has. For the places that delete such a
//! folder, or say that it stays (a submodule's repository in `.git/modules/<name>`, or in the Git folder of a linked worktree).
//!
//! The rule here is that an error is never "nothing": whatever cannot be read (a reference, a line of a reflog, a commit on the
//! way, an unfinished rebase) ends the count with an error that names it. Counting too much is allowed where the two cannot be told apart, too little
//! is not. So replaced and grafted commits are an error too: with other parents than they were written with, a commit that is
//! only here could seem to be part of a remote branch.
//!
//! It is right about what this repository knows of its remotes: the last fetch or push. The twins are in
//! tests/native_kept_commits.rs.

use crate::ancestry::Ancestry;
use crate::cancel::Cancel;
use crate::not_there::is_missing;
use crate::object_id::Format;
use crate::ref_store::{TOO_LONG, is_a_name};
use anyhow::{Context, Result, anyhow, bail};
use git2::{ErrorCode, ObjectType, Odb, Oid, Reference, Repository};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// What a repository holds that no remote branch has, as far as this repository knows (its last fetch).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeptCommits {
    /// Commits reached from a HEAD, any reference that is not a remote branch, a file of an unfinished merge or pick, or a
    /// stash's base, and from no remote branch.
    pub commits: AtMost,
    /// Entries of the stash. Their own commits are not in `commits`.
    pub stashes: AtMost,
    /// Commits that only a reflog or `ORIG_HEAD` still names. They need not be the person's own: after a forced push of
    /// somebody else, the reflog of the remote branch names what was there before.
    pub only_in_reflogs: AtMost,
}

/// A count that stopped at the limit: `more` says that there are more than `number`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AtMost {
    pub number: usize,
    pub more: bool,
}

impl AtMost {
    fn of(total: usize, limit: usize) -> AtMost {
        AtMost { number: total.min(limit), more: total > limit }
    }
}

impl KeptCommits {
    /// Nothing at all would be lost with this repository.
    pub fn is_empty(&self) -> bool {
        [self.commits, self.stashes, self.only_in_reflogs].iter().all(|count| count.number == 0 && !count.more)
    }
}

/// Counts what the repository in `git_directory` has and no remote branch does, each of the three numbers up to `limit`.
///
/// `git_directory` is the repository's own folder (`.git/modules/<name>`, `.git/worktrees/<id>/modules/<name>`); its working
/// folder is not needed. The repositories of submodules inside it are others, and not looked at. Nothing is written or locked.
pub fn count_kept_commits(git_directory: &Path, limit: usize, cancel: &Cancel) -> Result<KeptCommits> {
    if limit == 0 {
        bail!("The limit must be greater than zero.");
    }
    cancel.check()?;
    count(git_directory, limit, cancel)
        .with_context(|| format!("the commits in {} could not be counted", named(git_directory)))
}

fn count(git_directory: &Path, limit: usize, cancel: &Cancel) -> Result<KeptCommits> {
    refuse_other_kinds(git_directory)?;
    let repo = crate::native::open_without_folder(git_directory)?;
    let common = repo.commondir().to_path_buf();
    if is_there(&common.join("info").join("grafts"))? {
        bail!("it has grafted commits (info/grafts)");
    }
    if let Some(why) = crate::ref_store::why_replaced(&repo, "it has replaced objects (refs/replace)") {
        bail!(why);
    }
    crate::ref_store::packed_order::check(&common)?;
    let reader = Reader { ids: Format::of(&repo).map_err(|error| anyhow!("{error}"))?, odb: repo.odb()?, repo: &repo };

    let worktrees = folders_in(&common.join("worktrees"))?;
    for folder in [&common].into_iter().chain(&worktrees) {
        refuse_other_kinds(folder)?;
    }
    let Named { mut tips, remotes, stash, names } = reader.references()?;
    let in_tables = crate::ref_store::uses_tables(&common)?;
    if !in_tables {
        // libgit2 leaves out a file that holds no reference and a folder that it may not read, without a word
        reader.ids_in_files(&common.join("refs"))?;
    }
    reader.heads(git_directory, &common, &worktrees, &mut tips)?;
    let mut logged = Vec::new();
    for folder in [git_directory, &common].into_iter().chain(worktrees.iter().map(PathBuf::as_path)) {
        refuse_unfinished(folder)?;
        reader.beside_head(folder, &mut tips, &mut logged)?;
    }
    cancel.check()?;

    let mut stashed = Vec::new();
    if in_tables {
        let head = b"HEAD".to_vec();
        for name in names.iter().chain([&head]) {
            let into = if stash.is_some() && name == b"refs/stash" { &mut stashed } else { &mut logged };
            reader.log_in_table(&common, name, into)?;
        }
        for worktree in &worktrees {
            reader.log_in_table(worktree, b"HEAD", &mut logged)?;
        }
    } else {
        // (without the reference Git lists no stash: what its log names is counted with the other logs)
        let of_stash = stash.map(|_| common.join("logs").join("refs").join("stash"));
        for folder in [&common].into_iter().chain(&worktrees) {
            for file in files_below(&folder.join("logs"))? {
                let into = if of_stash.as_ref() == Some(&file) { &mut stashed } else { &mut logged };
                reader.log_in_file(&file, into)?;
            }
        }
    }
    cancel.check()?;

    // A stash is one entry for the person, and two or three commits for Git. What it was made on counts as a commit.
    let mut entries = Vec::new();
    for line in stashed {
        // (the value before is that of the line before, or of an entry that was dropped)
        entries.extend(reader.commit_if_there(line.new)?);
        logged.push(Line { old: line.old, new: line.old });
    }
    if let Some(newest) = stash
        && !entries.contains(&newest)
    {
        entries.push(newest);
    }
    for entry in &entries {
        tips.extend(repo.find_commit(*entry)?.parent_ids().next());
    }

    let mut known: HashSet<Oid> = tips.iter().chain(&remotes).chain(&entries).copied().collect();
    let others: Vec<Oid> = known.iter().copied().collect();
    let mut in_logs = Vec::new();
    for id in logged.iter().flat_map(|line| [line.old, line.new]) {
        if known.insert(id) {
            in_logs.extend(reader.commit_if_there(id)?);
        }
    }

    let mut walk = Ancestry::open(&repo, cancel)?;
    let commits = walk.count_up_to(&tips, &remotes, limit)?;
    let only_in_reflogs = walk.count_up_to(&in_logs, &others, limit)?;
    Ok(KeptCommits {
        commits: AtMost::of(commits, limit),
        stashes: AtMost::of(entries.len(), limit),
        only_in_reflogs: AtMost::of(only_in_reflogs, limit),
    })
}

/// The commits that the references name.
#[derive(Default)]
struct Named {
    /// of every reference that is neither a remote branch nor the stash
    tips: Vec<Oid>,
    remotes: Vec<Oid>,
    stash: Option<Oid>,
    names: Vec<Vec<u8>>,
}

/// The two ids of a reflog's line.
struct Line {
    old: Oid,
    new: Oid,
}

struct Reader<'r> {
    repo: &'r Repository,
    odb: Odb<'r>,
    ids: Format,
}

const REMOTES: &[u8] = b"refs/remotes/";

impl Reader<'_> {
    fn references(&self) -> Result<Named> {
        let mut named = Named::default();
        for reference in self.repo.references()? {
            let reference = reference?;
            let name = reference.name_bytes().to_vec();
            let shown = name.escape_ascii().to_string();
            let Some((leads_to, id)) = target(&reference).with_context(|| format!("the reference {shown}"))? else {
                named.names.push(name);
                continue;
            };
            if name.starts_with(REMOTES) {
                // (one that leads to a local branch says nothing about the remote; one whose object is not here hides nothing)
                if leads_to.starts_with(REMOTES) {
                    named.remotes.extend(self.commit_if_there(id)?);
                }
            } else {
                let commit = self.commit(id).with_context(|| format!("the reference {shown}"))?;
                if name == b"refs/stash" {
                    named.stash = commit;
                } else {
                    named.tips.extend(commit);
                }
            }
            named.names.push(name);
        }
        Ok(named)
    }

    /// The commits of the HEADs without a branch, and of the references that each linked worktree has for itself.
    fn heads(&self, git_directory: &Path, common: &Path, worktrees: &[PathBuf], tips: &mut Vec<Oid>) -> Result<()> {
        for folder in [git_directory, common].into_iter().chain(worktrees.iter().map(PathBuf::as_path)) {
            let file = folder.join("HEAD");
            match crate::ref_store::head_bytes(folder) {
                Ok(text) => {
                    if let Some(id) = self.id_in(&text, &file)? {
                        tips.extend(self.commit(id).with_context(|| named(&file))?);
                    }
                }
                // (a worktree that is being made, or was half removed)
                Err(error) if is_missing(&error) && folder != git_directory && folder != common => {}
                Err(error) => return Err(error).with_context(|| named(&file)),
            }
        }
        for worktree in worktrees {
            if crate::ref_store::uses_tables(worktree)? {
                let own = crate::native::open_without_folder(worktree)?;
                tips.extend(Reader { ids: self.ids, odb: own.odb()?, repo: &own }.references()?.tips);
                continue;
            }
            let folder = worktree.join("refs");
            for id in self.ids_in_files(&folder)? {
                tips.extend(self.commit(id).with_context(|| named(&folder))?);
            }
        }
        Ok(())
    }

    /// What is named beside HEAD in the Git folder of a worktree: without reflogs it can be the only name a commit has. What
    /// `FETCH_HEAD` names came from a remote.
    fn beside_head(&self, folder: &Path, tips: &mut Vec<Oid>, logged: &mut Vec<Line>) -> Result<()> {
        let mut found = Vec::new();
        for (file, is_folder) in entries_of(folder)? {
            let name = file.file_name().and_then(|name| name.to_str()).unwrap_or_default().to_string();
            if !is_folder && is_beside_head(&name) {
                match read_plain(&file) {
                    Ok(text) => found.push((name, file, text)),
                    Err(error) if is_missing(&error) => {}
                    Err(error) => return Err(error).with_context(|| named(&file)),
                }
            }
        }
        if crate::ref_store::uses_tables(folder)? {
            for name in IN_TABLES {
                if let Some(text) = crate::ref_store::record(folder, name.as_bytes())? {
                    found.push((name.to_string(), folder.join(name), text));
                }
            }
        }
        for (name, file, text) in found {
            // (`MERGE_HEAD` has a line for each side)
            for line in text.split(|byte| *byte == b'\n').filter(|line| !line.is_empty()) {
                let Some(id) = self.id_in(line, &file)? else { continue };
                if name == "ORIG_HEAD" {
                    // where HEAD was, as a reflog has it
                    logged.push(Line { old: id, new: id });
                } else {
                    tips.extend(self.commit(id).with_context(|| named(&file))?);
                }
            }
        }
        Ok(())
    }

    /// The ids in the files of references below `folder`; each file has to hold a reference.
    fn ids_in_files(&self, folder: &Path) -> Result<Vec<Oid>> {
        let mut ids = Vec::new();
        for file in files_below(folder)? {
            match read_plain(&file) {
                Ok(text) => ids.extend(self.id_in(&text, &file)?),
                // (packed or deleted since the folder was read)
                Err(error) if is_missing(&error) => {}
                Err(error) => return Err(error).with_context(|| named(&file)),
            }
        }
        Ok(ids)
    }

    /// The id that is the text of a reference's file; none for `ref: <name>`, which is looked at by itself.
    fn id_in(&self, text: &[u8], file: &Path) -> Result<Option<Oid>> {
        let text = text.trim_ascii_end();
        if text.starts_with(b"ref:") {
            return Ok(None);
        }
        let id = std::str::from_utf8(text).ok().and_then(|text| self.ids.parse(text).ok());
        id.map(Some).ok_or_else(|| anyhow!("{} holds no object id", file.display()))
    }

    /// The commit that `id` is or, as a tag, leads to; none for a file or a folder. An object that is not here is an error.
    fn commit(&self, mut id: Oid) -> Result<Option<Oid>> {
        loop {
            match self.odb.read_header(id)?.1 {
                ObjectType::Commit => return Ok(Some(id)),
                ObjectType::Tag => id = self.repo.find_tag(id)?.target_id(),
                _ => return Ok(None),
            }
        }
    }

    /// [`Reader::commit`], and none when there is no such object: it cannot be lost again.
    fn commit_if_there(&self, id: Oid) -> Result<Option<Oid>> {
        match self.odb.read_header(id) {
            Ok(_) => self.commit(id),
            Err(error) if error.code() == ErrorCode::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn log_in_file(&self, file: &Path, lines: &mut Vec<Line>) -> Result<()> {
        let text = read_plain(file).with_context(|| named(file))?;
        for line in text.split(|byte| *byte == b'\n').filter(|line| !line.is_empty()) {
            // (the rest, a name and a message, can be in any encoding)
            let both = line.get(..2 * self.ids.hex_len() + 1).and_then(|both| std::str::from_utf8(both).ok());
            let (old, new, _) = both
                .and_then(|both| self.ids.reflog_ids(both))
                .ok_or_else(|| anyhow!("{} has a line without two object ids", file.display()))?;
            lines.push(Line { old: self.ids.parse(old)?, new: self.ids.parse(new)? });
        }
        Ok(())
    }

    fn log_in_table(&self, folder: &Path, name: &[u8], lines: &mut Vec<Line>) -> Result<()> {
        if !crate::ref_store::uses_tables(folder)? {
            return Ok(());
        }
        let log = git2::reftable_read_log(folder, self.ids.to_git2(), name)
            .with_context(|| format!("the reflog of {}", name.escape_ascii()))?;
        lines.extend(log.into_iter().map(|line| Line { old: line.old, new: line.new }));
        Ok(())
    }
}

/// The name of the reference that `reference` leads to in the end, and its object. None for one that leads to a branch
/// without a commit.
fn target(reference: &Reference<'_>) -> Result<Option<(Vec<u8>, Oid)>> {
    // (libgit2 lists such a name and does not open it; the lookup below also refuses a name that no reference can have)
    if let Some(id) = reference.target()
        && reference.name().is_ok_and(|name| name.len() >= TOO_LONG && is_a_name(name))
    {
        return Ok(Some((reference.name_bytes().to_vec(), id)));
    }
    match reference.resolve() {
        Ok(last) => {
            let id = last.target().ok_or_else(|| anyhow!("leads to no object"))?;
            Ok(Some((last.name_bytes().to_vec(), id)))
        }
        Err(error) if error.code() == ErrorCode::NotFound && reference.symbolic_target_bytes().is_some() => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// The references beside HEAD that Git documents (gitglossary, "root ref" and "pseudoref"), where they are in a table.
const IN_TABLES: [&str; 7] = [
    "ORIG_HEAD",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
    "REBASE_HEAD",
    "BISECT_HEAD",
    "MERGE_AUTOSTASH",
    "NOTES_MERGE_PARTIAL",
];

/// Whether a file beside HEAD with this name holds commits.
fn is_beside_head(name: &str) -> bool {
    let is_capital = name.bytes().all(|byte| byte.is_ascii_uppercase() || byte == b'_');
    is_capital && name.ends_with("_HEAD") && name != "FETCH_HEAD" || IN_TABLES.contains(&name)
}

/// A read of a file here that is no file may wait for ever (a named pipe), in libgit2 too, so the names that are read are
/// looked at first. Others stay out of it: Git's file system monitor has a socket in this folder.
fn refuse_other_kinds(folder: &Path) -> Result<()> {
    for (path, _) in entries_of(folder)? {
        let name = path.file_name().and_then(|name| name.to_str()).unwrap_or_default();
        if ["HEAD", "commondir", "config", "config.worktree", "packed-refs", "shallow"].contains(&name)
            || is_beside_head(name)
        {
            refuse_other_kind(&path)?;
        }
    }
    files_below(&folder.join("refs")).map(drop)
}

fn refuse_other_kind(path: &Path) -> Result<()> {
    match std::fs::metadata(path) {
        Ok(kind) if !kind.is_file() => bail!("{} is not a file", named(path)),
        // (gone since, or a link to nothing, as HEAD can be one to a branch without a commit)
        Err(error) if !is_missing(&error) => Err(error).with_context(|| named(path)),
        _ => Ok(()),
    }
}

/// The bytes of a plain file; anything else in its place is an error, and is not waited for.
fn read_plain(path: &Path) -> std::io::Result<Vec<u8>> {
    crate::held_file::patiently(path, || crate::plain_file::read(path))
}

/// A rebase, or several picks, keep their commits in files of their own, some by the beginning of the id only.
fn refuse_unfinished(folder: &Path) -> Result<()> {
    for (name, what) in [
        ("rebase-merge", "a rebase"),
        ("rebase-apply", "a rebase or an applied series of patches"),
        ("sequencer", "a cherry-pick or a revert of several commits"),
    ] {
        if is_there(&folder.join(name))? {
            bail!("{what} is not finished in it ({})", named(&folder.join(name)));
        }
    }
    Ok(())
}

/// For a message.
fn named(path: &Path) -> String {
    path.display().to_string()
}

fn is_there(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(error) if is_missing(&error) => Ok(false),
        Err(error) => Err(error).with_context(|| named(path)),
    }
}

/// The entries of `folder` with whether each is a folder itself; none when it is not there.
fn entries_of(folder: &Path) -> Result<Vec<(PathBuf, bool)>> {
    let shown = || named(folder);
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if is_missing(&error) => return Ok(Vec::new()),
        Err(error) => return Err(error).with_context(shown),
    };
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry.with_context(shown)?;
        // (a link is followed to a file only: a folder behind one could lead back here, and is then an error when it is read)
        found.push((entry.path(), entry.file_type().with_context(shown)?.is_dir()));
    }
    Ok(found)
}

fn folders_in(folder: &Path) -> Result<Vec<PathBuf>> {
    Ok(entries_of(folder)?.into_iter().filter(|(_, is_folder)| *is_folder).map(|(path, _)| path).collect())
}

/// Every repository below `modules`, the folder in which a repository has those of its submodules (`.git/modules`), theirs
/// inside them included. A name with `/` puts one several folders deep. What only looks like the rest of a repository is in the
/// list too, for the count to say that it cannot be read.
pub fn repositories_in(modules: &Path) -> Result<Vec<PathBuf>> {
    let (mut found, mut open) = (Vec::new(), vec![modules.to_path_buf()]);
    while let Some(folder) = open.pop() {
        let entries = entries_of(&folder)?;
        let has = |name: &str, folder: bool| {
            entries.iter().any(|(path, is_folder)| *is_folder == folder && path.file_name().is_some_and(|n| n == name))
        };
        // (a submodule can be called `config` or `objects`: one folder of that name says nothing)
        let is_repository = ["HEAD", "config", "packed-refs"].iter().any(|name| has(name, false))
            || has("objects", true) && has("refs", true);
        if is_repository {
            open.push(folder.join("modules"));
            found.push(folder);
        } else {
            open.extend(entries.into_iter().filter(|(_, is_folder)| *is_folder).map(|(path, _)| path));
        }
    }
    found.sort();
    Ok(found)
}

/// The files of references, or of their logs, below `folder`. Without locks, and without what other programs leave in every
/// folder (`.DS_Store`): no reference can have such a name.
fn files_below(folder: &Path) -> Result<Vec<PathBuf>> {
    let (mut files, mut open) = (Vec::new(), vec![folder.to_path_buf()]);
    while let Some(folder) = open.pop() {
        for (path, is_folder) in entries_of(&folder)? {
            let name = path.file_name().unwrap_or_default().as_encoded_bytes();
            if name.starts_with(b".") || name.ends_with(b".lock") {
                continue;
            }
            if is_folder {
                open.push(path);
            } else {
                refuse_other_kind(&path)?;
                files.push(path);
            }
        }
    }
    Ok(files)
}
