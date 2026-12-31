//! The submodules as sub-repositories: the list (from the index and the files of each submodule, no Git process),
//! what `.gitmodules` declares, the commits between what the superproject records and what is checked out, and how
//! many changes a submodule has inside. Every Git read here runs on demand (the user opens the list or a submodule).
//! Port of `GitRepository.SubmoduleDetails.cs`.

use crate::Git;
use crate::ancestry::Ancestry;
use crate::cancel::Cancel;
use crate::errors::unsupported_error;
use crate::model::*;
use crate::native;
use crate::object_id::Format;
use crate::parse::{ensure_object_id, is_object_id};
use crate::paths::full_path;
use crate::submodule_folder::{Stands, SubmoduleFolder};
use crate::submodules::{Gitlink, read_trimmed, submodule_git_directory, submodule_stamp, trim_separator};
use anyhow::Result;
use std::collections::HashMap;
use std::path::Path;

impl Git {
    /// Every submodule of the checkout, initialized or not, in path order: the index's gitlinks with their recorded
    /// commits, and each initialized one's HEAD read from its files. No Git process. Empty without `.gitmodules` or
    /// for a bare repository; `None` when the index cannot be read here (missing, split, an unknown format). One outside
    /// a sparse checkout is in the list only while it is checked out all the same: there is nothing to do for the others.
    /// C#: `ListSubmodules`.
    pub fn list_submodules(&self, checkout: &RepositoryLocation) -> Option<Vec<SubmoduleEntry>> {
        let Some(worktree) = &checkout.worktree_path else { return Some(Vec::new()) };
        let found = self.declared_gitlinks(checkout, worktree)?;
        let mut ordered: Vec<&Gitlink> = found.links.iter().collect();
        ordered.sort_by(|left, right| left.path.cmp(&right.path));
        let mut entries = Vec::with_capacity(ordered.len());
        for Gitlink { path, recorded, is_left_out } in ordered {
            let directory = full_path(worktree.join(path));
            // (one behind a link is not this checkout's: it is shown as not checked out)
            let folder = SubmoduleFolder::to_read(worktree, path);
            // (asked only where that gave nothing: the usual submodule is not looked at twice)
            let linked = folder.is_none()
                && !is_left_out
                && matches!(SubmoduleFolder::look(worktree, path), Ok(Stands::Link | Stands::BehindALink));
            entries.push(match folder.and_then(|folder| submodule_git_directory(&folder)) {
                Some(git_directory) => {
                    let (head, branch) = read_submodule_head(&git_directory);
                    let stamp = Some(submodule_stamp(&git_directory));
                    SubmoduleEntry {
                        path: path.clone(),
                        recorded: recorded.clone(),
                        directory,
                        git_directory: Some(git_directory),
                        head,
                        branch,
                        stamp,
                        linked,
                    }
                }
                None if *is_left_out => continue,
                None => SubmoduleEntry {
                    path: path.clone(),
                    recorded: recorded.clone(),
                    directory,
                    git_directory: None,
                    head: None,
                    branch: None,
                    stamp: None,
                    linked,
                },
            });
        }
        Some(entries)
    }

    /// `list_submodules` for the checkout at `worktree` (a superproject the app has not opened, such as the one of an
    /// open submodule). Files only; `None` when its Git directory or index cannot be read. C#: `ListSubmodulesOf`.
    pub fn list_submodules_of(&self, worktree: &Path) -> Option<Vec<SubmoduleEntry>> {
        let full = full_path(worktree);
        let git_directory = submodule_git_directory(&full)?;
        self.list_submodules(&RepositoryLocation {
            common_directory: git_directory.clone(),
            git_directory,
            worktree_path: Some(full),
            is_bare: false,
        })
    }

    /// What `.gitmodules` in the checkout declares (`git config --file .gitmodules`): name, path, URL and branch of
    /// each submodule. Empty without the file. C#: `ReadSubmoduleDeclarationsAsync`.
    pub fn read_submodule_declarations(
        &self,
        checkout: &RepositoryLocation,
        cancel: &Cancel,
    ) -> Result<Vec<SubmoduleDeclaration>> {
        let Some(worktree) = &checkout.worktree_path else { return Ok(Vec::new()) };
        if !worktree.join(".gitmodules").is_file() {
            return Ok(Vec::new());
        }
        cancel.check()?;
        // `.gitmodules` is a configuration file: its `submodule.*` entries, as `git config --null --get-regexp` prints.
        if let Some(text) = read_gitmodules_natively(&worktree.join(".gitmodules")) {
            return Ok(parse_declarations(&text));
        }
        Err(unsupported_error("read .gitmodules", ".gitmodules could not be read as a configuration file"))
    }

    /// How many changes the submodule's checkout has (modified, staged, deleted and untracked entries, an untracked folder
    /// counting once), up to `limit`. The whole status is read for it, so counting costs what the yes-or-no answer costs.
    /// C#: `CountChangesInsideAsync`.
    pub fn count_changes_inside(&self, submodule: &SubmoduleCheckout, limit: usize, cancel: &Cancel) -> Result<usize> {
        // a named step where a test makes the read fail or panic (`native_write::set_failpoint`)
        crate::native_write::failpoint("read:submodule-count")?;
        Ok(self.native_changes_inside(submodule, cancel)?.min(limit))
    }

    /// The number of changes inside a submodule, read in-process.
    pub(crate) fn native_changes_inside(&self, submodule: &SubmoduleCheckout, cancel: &Cancel) -> Result<usize> {
        cancel.check()?;
        let counted = native::count_changes_inside(self, &submodule.directory);
        cancel.check()?;
        counted.map_err(|decline| {
            crate::errors::unsupported_error("read the changes inside a submodule", decline.reason().to_string())
        })
    }

    /// Compares two commits of the submodule at `directory`: their subjects, how many commits each has that the other
    /// lacks (`git rev-list --left-right --count`), up to `limit` of each, and whether a remote-tracking branch has
    /// `to`. A commit the submodule does not have is reported as missing. C#: `CompareSubmoduleCommitsAsync`.
    pub fn compare_submodule_commits(
        &self,
        directory: &Path,
        from: &str,
        to: &str,
        limit: usize,
        cancel: &Cancel,
    ) -> Result<SubmoduleCommits> {
        ensure_object_id(from)?;
        ensure_object_id(to)?;
        cancel.check()?;
        if let Some(found) = self.try_compare_native(directory, from, to, limit, cancel) {
            return found;
        }
        Err(unsupported_error(
            "compare the commits of a submodule",
            "the commits could not be read here (a replaced or grafted commit, or a message in another encoding)",
        ))
    }

    /// `compare_submodule_commits` in-process. None where this read cannot answer.
    fn try_compare_native(
        &self,
        directory: &Path,
        from: &str,
        to: &str,
        limit: usize,
        cancel: &Cancel,
    ) -> Option<Result<SubmoduleCommits>> {
        use git2::Oid;
        let (lease, zulu) = native::reader_at(self, directory)?;
        let repo = lease.repository();
        let ids = Format::of(repo).ok()?;
        // (an id of the other length is no commit here: missing, as the zero id is)
        let named = |text: &str| ids.parse(text).unwrap_or(ids.zero());
        let (from_id, to_id) = (named(from), named(to));
        let present = |id: Oid| repo.find_commit(id).is_ok();
        let record = |id: Oid| native::commit_record(repo, id, zulu);
        let empty = |from: Option<Commit>, to: Option<Commit>, from_missing, to_missing| SubmoduleCommits {
            from,
            to,
            ahead: 0,
            behind: 0,
            ahead_commits: Vec::new(),
            behind_commits: Vec::new(),
            from_missing,
            to_missing,
            to_on_remote: None,
        };
        if cancel.check().is_err() {
            return Some(Err(anyhow::Error::new(cancel.check().unwrap_err())));
        }
        if from.eq_ignore_ascii_case(to) {
            return Some(Ok(if present(to_id) {
                let commit = record(to_id)?;
                empty(Some(commit.clone()), Some(commit), false, false)
            } else {
                empty(None, None, true, true)
            }));
        }
        let (has_from, has_to) = (present(from_id), present(to_id));
        if !(has_from && has_to) {
            let known = |id: Oid, has: bool| if has { record(id).map(Some) } else { Some(None) };
            return Some(Ok(empty(known(from_id, has_from)?, known(to_id, has_to)?, !has_from, !has_to)));
        }
        // `rev-list --left-right --count from...to`: the commits only `from` has are behind, only `to` has ahead.
        let mut walk = Ancestry::open(repo, cancel).ok()?;
        let (ahead, behind) = walk.apart(to_id, from_id).ok()?;
        let commits = |ids: Vec<Oid>| ids.into_iter().map(record).collect::<Option<Vec<Commit>>>();
        let ahead_commits =
            if ahead > 0 { commits(walk.range(to_id, &[from_id], limit).ok()?.ids)? } else { Vec::new() };
        let behind_commits =
            if behind > 0 { commits(walk.range(from_id, &[to_id], limit).ok()?.ids)? } else { Vec::new() };
        // Asked only when `to` has commits of its own: no remote-tracking branch containing it is an empty range. (Not known
        // when one of them cannot be read.)
        let tips = if ahead > 0 { native::remote_tips(repo)?.ok() } else { None };
        let to_on_remote = match tips {
            Some(tips) => Some(walk.range(to_id, &tips, 1).ok()?.total == 0),
            None => None,
        };
        if cancel.check().is_err() {
            return Some(Err(anyhow::Error::new(cancel.check().unwrap_err())));
        }
        Some(Ok(SubmoduleCommits {
            from: Some(record(from_id)?),
            to: Some(record(to_id)?),
            ahead,
            behind,
            ahead_commits,
            behind_commits,
            from_missing: false,
            to_missing: false,
            to_on_remote,
        }))
    }

    /// How far apart two commits of the submodule at `directory` are: the commits only `to` has (ahead) and those only
    /// `from` has (behind), one `git rev-list --left-right --count`. `None` when the submodule lacks one of them.
    /// C#: `CountSubmoduleDistanceAsync`; returns `(ahead, behind)`.
    pub fn count_submodule_distance(
        &self,
        directory: &Path,
        from: &str,
        to: &str,
        cancel: &Cancel,
    ) -> Result<Option<(usize, usize)>> {
        ensure_object_id(from)?;
        ensure_object_id(to)?;
        cancel.check()?;
        if let Some((lease, _)) = native::reader_at(self, directory)
            && let repo = lease.repository()
            && let Ok(ids) = Format::of(repo)
        {
            // (an id of the other length is no commit here)
            let (Ok(from_id), Ok(to_id)) = (ids.parse(from), ids.parse(to)) else { return Ok(None) };
            if repo.find_commit(from_id).is_err() || repo.find_commit(to_id).is_err() {
                return Ok(None);
            }
            if let Ok(apart) = Ancestry::open(repo, cancel).and_then(|mut walk| walk.apart(to_id, from_id)) {
                return Ok(Some(apart));
            }
            cancel.check()?;
        }
        Err(unsupported_error("compare the commits of a submodule", "the commits could not be read here"))
    }

    /// The commits a detached submodule checkout would leave behind if it moved: those reachable from its HEAD and
    /// from no branch, tag or remote-tracking branch. 0 on a branch (the branch keeps them) and without a commit.
    /// `None` when Git could not answer: an unreadable checkout must not read as "none would be lost".
    /// C#: `CountUnreferencedCommitsAsync`.
    pub fn count_unreferenced_commits(&self, submodule: &SubmoduleEntry, cancel: &Cancel) -> Result<Option<usize>> {
        if !submodule.is_initialized() || submodule.branch.is_some() {
            return Ok(Some(0));
        }
        cancel.check()?;
        if let Some((lease, _)) = native::reader_at(self, &submodule.directory) {
            // An unborn or unreadable HEAD is "could not answer", never "none would be lost".
            return Ok(native::count_unreferenced(lease.repository()));
        }
        Err(unsupported_error("count the commits a submodule would lose", "the submodule could not be read here"))
    }

    /// The superproject whose index records `worktree` as a submodule, from files only: the nearest folder above it
    /// with a `.git`, whose `.gitmodules` names the path and whose index has a gitlink there. `None` for a checkout
    /// that is not a submodule (or whose superproject cannot be read here). C#: `FindSuperproject`.
    pub fn find_superproject(&self, worktree: &Path) -> Option<SuperprojectLink> {
        let full = trim_separator(&full_path(worktree));
        let mut parent = full.parent();
        while let Some(folder) = parent {
            let dot_git = folder.join(".git");
            if !dot_git.is_dir() && !dot_git.is_file() {
                parent = folder.parent();
                continue;
            }
            let relative: Vec<String> = full
                .strip_prefix(folder)
                .ok()?
                .components()
                .map(|component| component.as_os_str().to_string_lossy().into_owned())
                .collect();
            let mut relative = relative.join("/");
            // asked first: a checkout that only lies inside another repository costs no look at that one's index
            let gitmodules = folder.join(".gitmodules");
            let metadata = std::fs::metadata(&gitmodules).ok().filter(|metadata| metadata.is_file())?;
            let git_directory = submodule_git_directory(folder)?;
            let found = self.gitlinks(&git_directory.join("index"))?;
            if !found.links.iter().any(|link| link.path == relative) {
                // The folder may be spelled another way than the index has it (the setting `core.worktree` in other
                // capitals, on a disk that ignores them): the entry that is this very folder names the submodule.
                let same = std::fs::canonicalize(&full).ok()?;
                // only entries with the folder's name are asked of the disk: there can be hundreds of submodules
                let name = same.file_name()?.to_string_lossy().to_lowercase();
                let is_full = |path: &str| {
                    path.rsplit('/').next().is_some_and(|last| last.to_lowercase() == name)
                        && std::fs::canonicalize(folder.join(path)).is_ok_and(|found| found == same)
                };
                relative = found.links.iter().find(|link| is_full(&link.path))?.path.clone();
            }
            if metadata.len() > 1 << 20
                || !String::from_utf8_lossy(&crate::held_file::read(&gitmodules).ok()?).contains(&relative)
            {
                return None;
            }
            return Some(SuperprojectLink { worktree: folder.to_path_buf(), path: relative });
        }
        None
    }
}

/// The commit a submodule's HEAD names, and its branch, from its files: HEAD, then a loose reference or
/// `packed-refs` in its common directory. `(None, branch)` for an unborn branch; `(None, None)` when the files do not
/// say (one that cannot be read, a damaged table, an unexpected HEAD). C#: `ReadSubmoduleHead`.
pub(crate) fn read_submodule_head(git_directory: &Path) -> (Option<String>, Option<String>) {
    read_head(git_directory).unwrap_or((None, None))
}

/// [`plain_head`] of the submodule in this folder, whose `.git` has to be a folder or a file with `gitdir: `, not a link, and
/// has to lead to a repository that Git takes for one.
pub(crate) fn plain_commit(folder: &Path) -> Option<String> {
    let dot_git = folder.join(".git");
    let found = dot_git.symlink_metadata().ok()?;
    let git_directory = if found.is_dir() {
        dot_git
    } else if found.is_file() {
        let text = crate::held_file::read(&dot_git).ok()?;
        let end = text.iter().rposition(|byte| !matches!(byte, b'\n' | b'\r'))? + 1;
        // (a blank at either end is part of the path)
        let path = text[..end].strip_prefix(b"gitdir: ").filter(|path| path.trim_ascii() == *path)?;
        full_path(folder.join(crate::paths::from_bytes(path)?))
    } else {
        return None;
    };
    let digits = plain_format(&git_directory)?.hex_len();
    plain_head(&git_directory).filter(|head| head.len() == digits)
}

/// How the ids of this Git folder are written, if Git takes it for a repository and its `config` has no extension but that one. In one
/// with a mistake in its `config` Git stops, one with a later format it passes over. Where `include` is set nothing is told: Git
/// leaves that out when it looks at the format.
fn plain_format(git_directory: &Path) -> Option<Format> {
    let look = |name: &str| git_directory.join(name).symlink_metadata();
    if !look("objects").ok()?.is_dir() || !look("refs").ok()?.is_dir() {
        return None;
    }
    match look("config") {
        Ok(found) if found.is_file() => {}
        Err(error) if crate::not_there::is_absent(&error) => return Some(Format::Sha1),
        _ => return None,
    }
    let config = git2::Config::open(&git_directory.join("config")).ok()?;
    let mut entries = config.entries(None).ok()?;
    let (mut version, mut format) = (None, Format::Sha1);
    while let Some(entry) = entries.next() {
        let entry = entry.ok().filter(|entry| entry.has_value())?;
        let value = entry.value_bytes();
        match entry.name_bytes() {
            b"core.repositoryformatversion" if version.is_none() => version = Some(value.to_vec()),
            b"core.repositoryformatversion" => return None,
            b"core.bare" if value != b"false" && value != b"true" => return None,
            b"extensions.objectformat" if value == b"sha256" => format = Format::Sha256,
            name if name.starts_with(b"extensions.") || name.starts_with(b"include") => return None,
            _ => {}
        }
    }
    match (version.as_deref(), format) {
        (None | Some(b"0"), Format::Sha1) | (Some(b"1"), _) => Some(format),
        _ => None,
    }
}

/// The commit that is checked out in the submodule with this Git directory, when its files say it plainly: an id in `HEAD`, or
/// the branch that `HEAD` names in a file of its own or, without that, in `packed-refs`. `None` for all else, so also for a table
/// of references, a linked worktree and anything that cannot be looked at: `packed-refs` can have an older commit of a branch
/// whose own file is out of reach. Nor for an id of zeros, or one after a blank: no commit to Git. For a caller that asks libgit2
/// then.
fn plain_head(git_directory: &Path) -> Option<String> {
    let is_id =
        |bytes: &[u8]| std::str::from_utf8(bytes).is_ok_and(is_object_id) && bytes.iter().any(|byte| *byte != b'0');
    let id = |bytes: &[u8]| std::str::from_utf8(bytes).ok().filter(|_| is_id(bytes)).map(str::to_lowercase);
    let read = |path: &Path| Some(crate::held_file::read(path).ok()?.trim_ascii_end().to_vec());
    let is_file = |path: &Path| match path.symlink_metadata() {
        Ok(found) if found.is_file() => Some(true),
        Err(error) if crate::not_there::is_absent(&error) => Some(false),
        _ => None,
    };
    if is_file(&git_directory.join("commondir"))? || !is_file(&git_directory.join("HEAD"))? {
        return None;
    }
    if crate::ref_store::uses_tables(git_directory).ok()? {
        return None;
    }
    let head = read(&git_directory.join("HEAD"))?;
    if let Some(id) = id(&head) {
        return Some(id);
    }
    let branch = head.strip_prefix(b"ref: ").filter(|name| name.starts_with(b"refs/heads/"))?;
    let name = std::str::from_utf8(branch).ok().filter(|name| git2::Reference::is_valid_name(name))?;
    let own = git_directory.join(name);
    if is_file(&own)? {
        return id(&read(&own)?);
    }
    let packed = git_directory.join("packed-refs");
    if !is_file(&packed)? {
        return None;
    }
    // (in a damaged table Git stops, also when the damage is in another line; and it relies on the order of the names)
    let packed = crate::held_file::read(&packed).ok()?;
    let (mut commit, mut last) = (None, [].as_slice());
    for (number, line) in packed.split_inclusive(|byte| *byte == b'\n').enumerate() {
        let line = line.strip_suffix(b"\n")?;
        if number == 0 && line.starts_with(b"#") {
            continue;
        }
        if let Some(peeled) = line.strip_prefix(b"^") {
            if last.is_empty() || !is_id(peeled) {
                return None;
            }
            continue;
        }
        let (target, name) = line.split_at_checked(line.iter().position(|byte| *byte == b' ')?)?;
        let name = &name[1..];
        if !is_id(target) || name <= last {
            return None;
        }
        if name == branch {
            commit = id(target);
        }
        last = name;
    }
    commit
}

/// `None` on an I/O error (C#: the `catch` of `ReadSubmoduleHead`).
fn read_head(git_directory: &Path) -> Option<(Option<String>, Option<String>)> {
    let head = crate::ref_store::head_bytes(git_directory).ok()?;
    let head = head.trim_ascii();
    let id = |bytes: &[u8]| std::str::from_utf8(bytes).ok().filter(|id| is_object_id(id)).map(str::to_lowercase);
    if let Some(id) = id(head) {
        return Some((Some(id), None));
    }
    // (the name of a branch is bytes: as text only to be shown)
    let Some(name) = head.strip_prefix(b"ref: ") else { return Some((None, None)) };
    let name = name.trim_ascii();
    let Some(branch) = name.strip_prefix(b"refs/heads/") else { return Some((None, None)) };
    let branch = String::from_utf8_lossy(branch).into_owned();
    let mut common = git_directory.to_path_buf();
    let common_file = git_directory.join("commondir");
    if common_file.is_file() {
        common = full_path(git_directory.join(crate::paths::from_bytes(&read_trimmed(&common_file)?)?));
    }
    if crate::ref_store::uses_tables(&common).ok()? {
        let value = crate::ref_store::record(&common, name).ok()?;
        return Some((value.and_then(|value| id(value.trim_ascii())), Some(branch)));
    }
    let loose = crate::paths::from_bytes(name).map(|name| common.join(name)).filter(|loose| loose.is_file());
    if let Some(loose) = loose {
        return Some((id(&read_trimmed(&loose)?), Some(branch)));
    }
    let packed = common.join("packed-refs");
    if packed.is_file() {
        let text = crate::held_file::read(&packed).ok()?;
        for line in text.split(|byte| *byte == b'\n') {
            // (a comment and the id of a tag's commit begin with `#` and `^`, which no id has)
            if let Some(space) = line.iter().position(|byte| *byte == b' ')
                && line[space + 1..].trim_ascii_end() == name
                && let Some(id) = id(&line[..space])
            {
                return Some((Some(id), Some(branch)));
            }
        }
    }
    Some((None, Some(branch)))
}

/// "submodule.<name>.<key>\nvalue\0" records; a name may hold dots, the key is after the last one.
/// C#: `ParseDeclarations`.
pub fn parse_declarations(output: &str) -> Vec<SubmoduleDeclaration> {
    const PREFIX: &str = "submodule.";
    let mut values: HashMap<String, HashMap<String, String>> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    for record in output.split('\0').filter(|record| !record.is_empty()) {
        let (key, value) = record.split_once('\n').unwrap_or((record, ""));
        let Some(dot) = key.rfind('.') else { continue };
        if !key.get(..PREFIX.len()).is_some_and(|start| start.eq_ignore_ascii_case(PREFIX)) || dot <= PREFIX.len() {
            continue;
        }
        let name = &key[PREFIX.len()..dot];
        let fields = values.entry(name.to_string()).or_insert_with(|| {
            order.push(name.to_string());
            HashMap::new()
        });
        fields.insert(key[dot + 1..].to_ascii_lowercase(), value.to_string());
    }
    order
        .into_iter()
        .filter(|name| values[name].contains_key("path"))
        .map(|name| {
            let fields = &values[&name];
            SubmoduleDeclaration {
                path: fields["path"].replace('\\', "/").trim_matches('/').to_string(),
                url: fields.get("url").cloned(),
                branch: fields.get("branch").cloned(),
                name,
            }
        })
        .collect()
}

/// The `submodule.*` entries of a `.gitmodules` file as `git config --file <it> --null --get-regexp ^submodule\.`
/// prints them: `name\nvalue\0`, or `name\0` for a key with no value. None when libgit2 cannot read the file.
fn read_gitmodules_natively(file: &Path) -> Option<String> {
    let config = git2::Config::open(file).ok()?;
    let mut text = String::new();
    config
        .entries(Some("^submodule\\."))
        .ok()?
        .for_each(|entry| {
            let Ok(name) = entry.name() else { return };
            text.push_str(name);
            if entry.has_value()
                && let Ok(value) = std::str::from_utf8(entry.value_bytes())
            {
                text.push('\n');
                text.push_str(value);
            }
            text.push('\0');
        })
        .ok()?;
    Some(text)
}

#[cfg(test)]
mod plain_head_tests {
    use super::{plain_commit, plain_head};
    use crate::index_tests::common::{Sandbox, run};
    use std::path::Path;

    const NOW: &str = "1111111111111111111111111111111111111111";
    const OLD: &str = "2222222222222222222222222222222222222222";

    /// A name with its text; `None` stands for a folder.
    type File<'a> = (&'a str, Option<String>);

    /// What makes the folder a repository, beside `HEAD`.
    fn rest() -> [File<'static>; 2] {
        [("objects", None), ("refs", None)]
    }

    /// A folder with the files of a repository that this look needs.
    fn folder(at: &Path, files: &[File<'_>]) {
        std::fs::create_dir_all(at).unwrap();
        for (name, text) in files {
            let file = at.join(name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            match text {
                Some(text) => std::fs::write(&file, text).unwrap(),
                None => std::fs::create_dir(&file).unwrap(),
            }
        }
    }

    /// What is said plainly is told, and for all else nothing: never an older commit, which would make a submodule that moved look
    /// unchanged.
    #[test]
    fn only_what_the_files_say_plainly_is_told() {
        let sandbox = Sandbox::new("plain_head");
        let text = |text: &str| Some(text.to_string());
        let (head, own, packed) = ("HEAD", "refs/heads/main", "packed-refs");
        let on_main = || (head, text("ref: refs/heads/main\n"));
        let old = || (packed, Some(format!("# pack-refs with: peeled\n{OLD} refs/heads/main\n")));
        let line = |line: String| (packed, Some(format!("# pack-refs with: peeled\n{line}\n^{OLD}\n")));
        let long = "3".repeat(64);
        let states: Vec<(&str, Vec<File>, Option<&str>)> = vec![
            ("an id", vec![(head, Some(format!("{NOW}\n"))), old()], Some(NOW)),
            ("an id of the other format", vec![(head, Some(format!("{long}\n")))], Some(&long)),
            ("a branch", vec![on_main(), (own, Some(format!("{NOW}\n")))], Some(NOW)),
            ("a branch, and an older one packed", vec![on_main(), (own, Some(format!("{NOW}\n"))), old()], Some(NOW)),
            ("a packed branch", vec![on_main(), line(format!("{NOW} refs/heads/main"))], Some(NOW)),
            ("another branch packed", vec![on_main(), line(format!("{NOW} refs/heads/x/refs/heads/main"))], None),
            ("a branch without a commit", vec![on_main()], None),
            ("a branch that is empty", vec![on_main(), (own, text("")), old()], None),
            ("a branch that is cut", vec![on_main(), (own, Some(NOW[..20].to_string())), old()], None),
            ("a branch that names another", vec![on_main(), (own, text("ref: refs/heads/x\n")), old()], None),
            ("a folder in the place of the branch", vec![on_main(), (own, None), old()], None),
            ("no HEAD", vec![(own, Some(NOW.to_string()))], None),
            ("a HEAD that is empty", vec![(head, text("")), old()], None),
            ("a HEAD that names no branch", vec![(head, text("ref: refs/tags/main")), old()], None),
            ("a folder in the place of packed-refs", vec![on_main(), (packed, None)], None),
            ("a packed line that is cut", vec![on_main(), line(format!("{} refs/heads/main", &NOW[1..]))], None),
            ("a packed line without an end", vec![on_main(), (packed, Some(format!("{NOW} refs/heads/main")))], None),
            ("another line that is damaged", vec![on_main(), line(format!("{NOW} refs/heads/main\njunk"))], None),
            ("an empty line", vec![on_main(), line(format!("{NOW} refs/heads/main\n"))], None),
            (
                "a branch packed twice",
                vec![on_main(), line([NOW, OLD].map(|id| format!("{id} refs/heads/main")).join("\n"))],
                None,
            ),
            (
                "names out of order",
                vec![
                    on_main(),
                    line([(NOW, "main"), (OLD, "a")].map(|(id, name)| format!("{id} refs/heads/{name}")).join("\n")),
                ],
                None,
            ),
            ("an id of zeros", vec![(head, Some("0".repeat(40)))], None),
            ("an id after a blank", vec![(head, Some(format!(" {NOW}\n")))], None),
            ("an id after a blank in the branch", vec![on_main(), (own, Some(format!(" {NOW}\n")))], None),
            (
                "a name that no branch has",
                vec![(head, text("ref: refs/heads/x.lock")), ("refs/heads/x.lock", Some(NOW.to_string()))],
                None,
            ),
            ("a linked worktree", vec![(head, Some(NOW.to_string())), ("commondir", text(".."))], None),
        ];
        for (number, (what, files, told)) in states.iter().enumerate() {
            let at = sandbox.path(&[&format!("{number}"), "git"]);
            folder(&at, files);
            assert_eq!(plain_head(&at).as_deref(), *told, "{what}");
        }
        assert_eq!(plain_head(&sandbox.path(&["none"])), None);
    }

    #[test]
    fn only_a_plain_git_folder_or_file_is_followed() {
        let sandbox = Sandbox::new("plain_commit");
        let real = sandbox.path(&["real"]);
        folder(&real, &rest());
        folder(&real, &[("HEAD", Some(NOW.to_string()))]);
        let with = |name: &str, text: &str| {
            let at = sandbox.path(&[name]);
            folder(&at, &[(".git", Some(text.to_string()))]);
            plain_commit(&at)
        };
        assert_eq!(with("file", "gitdir: ../real\n").as_deref(), Some(NOW));
        assert_eq!(with("without a blank", "gitdir:../real\n"), None);
        assert_eq!(with("with two", "gitdir:  ../real\n"), None);
        assert_eq!(with("with one after it", "gitdir: ../real \n"), None);
        assert_eq!(with("other words", "../real\n"), None);
        assert_eq!(with("empty", ""), None);
        assert_eq!(with("to nothing", "gitdir: ../none\n"), None);
        let own = sandbox.path(&["folder"]);
        folder(&own, &[(".git/HEAD", Some(NOW.to_string()))]);
        assert_eq!(plain_commit(&own), None, "no `objects` and `refs`");
        folder(&own.join(".git"), &rest());
        assert_eq!(plain_commit(&own).as_deref(), Some(NOW));
        assert_eq!(plain_commit(&sandbox.path(&["none"])), None);
        #[cfg(unix)]
        {
            let at = sandbox.path(&["link"]);
            std::fs::create_dir(&at).unwrap();
            std::os::unix::fs::symlink(&real, at.join(".git")).unwrap();
            assert_eq!(plain_commit(&at), None, "`.git` is a link");
        }
    }

    /// Beside Git: `tests/native_submodule_content.rs`.
    #[test]
    fn a_format_that_the_config_does_not_say_plainly_is_left_to_libgit2() {
        let sandbox = Sandbox::new("plain_repository");
        let said = |name: &str, config: Option<&str>| {
            let at = sandbox.path(&[name]);
            folder(&at.join(".git"), &rest());
            folder(&at.join(".git"), &[("HEAD", Some(NOW.to_string())), ("config", config.map(String::from))]);
            plain_commit(&at)
        };
        let sha256 = "[core]\n\trepositoryformatversion = 1\n[extensions]\n\tobjectFormat = sha256\n";
        let plain =
            ["", "[core]\n\trepositoryformatversion = 0\n\tbare = false\n", "[core]\n\trepositoryformatversion = 1\n"];
        for (number, plain) in plain.iter().enumerate() {
            assert_eq!(said(&format!("plain{number}"), Some(plain)).as_deref(), Some(NOW), "{plain}");
        }
        let others = [
            "[core",
            "[core]\n\trepositoryformatversion = 2\n",
            "[core]\n\trepositoryformatversion\n",
            "[core]\n\trepositoryformatversion = 0\n\trepositoryformatversion = 5\n",
            "[core]\n\tbare = other\n",
            "[core]\n\tworktree\n",
            "[extensions]\n\tobjectFormat = sha256\n",
            "[core]\n\trepositoryformatversion = 1\n[extensions]\n\tother = true\n",
            "[include]\n\tpath = more\n",
            "[includeIf \"gitdir:x\"]\n\tpath = more\n",
            // (its ids are longer)
            sha256,
        ];
        for (number, other) in others.iter().enumerate() {
            assert_eq!(said(&format!("other{number}"), Some(other)), None, "{other}");
        }
        assert_eq!(said("a folder", None), None);
        let at = sandbox.path(&["longer"]);
        folder(&at.join(".git"), &rest());
        let id = "3".repeat(64);
        folder(&at.join(".git"), &[("HEAD", Some(id.clone())), ("config", Some(sha256.to_string()))]);
        assert_eq!(plain_commit(&at), Some(id));
    }

    #[test]
    fn a_table_of_references_is_left_to_libgit2() {
        let sandbox = Sandbox::new("plain_head_table");
        let at = sandbox.path(&["table"]);
        std::fs::create_dir_all(&at).unwrap();
        run(&at, &["init", "--quiet", "--ref-format=reftable", "--initial-branch=main"]);
        run(&at, &["commit", "--quiet", "--allow-empty", "-m", "one"]);
        assert_eq!(plain_head(&at.join(".git")), None);
        // (also with a branch in files beside it, which nobody reads then)
        std::fs::write(at.join(".git/HEAD"), format!("{OLD}\n")).unwrap();
        assert_eq!(plain_head(&at.join(".git")), None);
    }

    /// What is out of reach is not taken for what is not there.
    #[cfg(unix)]
    #[test]
    fn a_branch_out_of_reach_is_not_looked_for_in_packed_refs() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let sandbox = Sandbox::new("plain_head_shut");
        let packed = format!("{OLD} refs/heads/main\n");
        let make = |name: &str| {
            let at = sandbox.path(&[name]);
            let files =
                [("HEAD", "ref: refs/heads/main\n"), ("refs/heads/main", NOW), ("packed-refs", packed.as_str())];
            folder(&at, &files.map(|(name, text)| (name, Some(text.to_string()))));
            assert_eq!(plain_head(&at).as_deref(), Some(NOW), "the fixture");
            at
        };
        for (shut, mode) in [("refs/heads", 0o000), ("refs/heads/main", 0o000), ("HEAD", 0o000)] {
            let at = make(&shut.replace('/', "-"));
            std::fs::set_permissions(at.join(shut), std::fs::Permissions::from_mode(mode)).unwrap();
            let is_shut = ["HEAD", "refs/heads/main"].iter().any(|name| crate::held_file::read(at.join(name)).is_err());
            let told = plain_head(&at);
            std::fs::set_permissions(at.join(shut), std::fs::Permissions::from_mode(0o755)).unwrap();
            if is_shut {
                assert_eq!(told, None, "{shut} is shut");
            } else {
                eprintln!("{shut}: this account can read everything, so nothing is out of reach");
            }
        }
        // a link in the place of a file: libgit2 and Git have rules of their own for it
        for name in ["HEAD", "refs/heads/main"] {
            let at = make(&format!("link-{}", name.replace('/', "-")));
            std::fs::rename(at.join(name), at.join("moved")).unwrap();
            symlink(at.join("moved"), at.join(name)).unwrap();
            assert_eq!(plain_head(&at), None, "{name} is a link");
        }
    }
}
