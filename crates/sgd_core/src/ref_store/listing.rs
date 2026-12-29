//! The branches of a repository, without going through every other reference: libgit2 reads all of `packed-refs` into a table
//! and makes an object of each line, which with thousands of branches is most of a branch list.

use crate::object_id::Format;
use git2::{Oid, ReferenceType, Repository};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

/// A reference's full name and its id, or None for a symbolic one.
pub(crate) type Found = (String, Option<Oid>);

/// The same with a name that need not be text.
pub(crate) type Known = (Vec<u8>, Option<Oid>);

/// A folder that cannot be opened, and why.
type Shut = (PathBuf, std::io::Error);

/// What a list goes without, as Git's does.
#[derive(Default)]
struct Without {
    /// `None`: such a folder ends the list.
    shut: Option<Vec<Shut>>,
    /// The references that have a file and no id in it, or a file that cannot be read, and why. Git warns of each.
    broken: Vec<(String, String)>,
    /// What libgit2 said when it could not list them.
    why: Option<String>,
}

/// Where the local and the remote-tracking branches are.
pub(crate) const BRANCHES: [&str; 2] = ["refs/heads/", "refs/remotes/"];

/// Whether a reference can have this name.
pub(crate) fn is_a_name(name: &str) -> bool {
    name.starts_with("refs/") && git2::Reference::is_valid_name(name)
}

/// What a list does with a name, wherever it was read.
#[derive(Debug, PartialEq, Eq)]
enum Listed {
    Yes,
    /// No reference can have the name. The list goes on without it, as `git for-each-ref` does, which warns: a program that
    /// does not check names wrote it, and the other branches are all there.
    LeftOut,
    /// The name could lead to another file than its own, or to a folder: there is no list then (`git for-each-ref` ends too).
    Refused,
}

fn listed(name: &str) -> Listed {
    if is_a_name(name) {
        Listed::Yes
    } else if name.split('/').any(|part| matches!(part, "" | "." | "..")) {
        Listed::Refused
    } else {
        Listed::LeftOut
    }
}

/// The references below `folders` (`refs/heads/` and the like, one after the other in the alphabet), in no order. None when
/// they cannot be listed, or one has a name that is not text or not safe. A name that no reference can have is left out
/// (tests/native_broken_names.rs compares the lists with Git's).
///
/// None as well while another program holds the file of one of them (Windows): libgit2 leaves out what it cannot read, as Git
/// does, and a branch that is only held would look deleted.
///
/// The answer is libgit2's: what is not as Git writes it, or could be the same name twice, is left to libgit2.
pub(crate) fn branches_below(repo: &Repository, folders: &[&str]) -> Option<Vec<Found>> {
    list(repo, folders, &mut Without::default())
}

fn list(repo: &Repository, folders: &[&str], without: &mut Without) -> Option<Vec<Found>> {
    if let Some(found) = from_files(repo, folders, without) {
        return Some(found);
    }
    let is_held = || crate::held_file::one_is_held(repo.commondir(), folders);
    if is_held() {
        return None;
    }
    let mut found = of_libgit2(repo, folders, &mut without.why)?;
    let mut left = left_out(repo, folders, &found)?;
    // (a file that was held while libgit2 read, and is free again; or a branch that was just made)
    for _ in 0..2 {
        if left.good.is_empty() {
            break;
        }
        found = of_libgit2(repo, folders, &mut without.why)?;
        left = left_out(repo, folders, &found)?;
    }
    // (the file of a broken one hides the packed line of its name, as for Git)
    let broken: HashSet<String> = left.broken.iter().map(|one| spelled(&one.0)).collect();
    found.retain(|one| !broken.contains(&spelled(&one.0)));
    without.broken = left.broken;
    without.broken.extend(left.good.into_iter().map(|name| (name, "it is not in the list of the others".to_string())));
    (!is_held()).then_some(found)
}

fn of_libgit2(repo: &Repository, folders: &[&str], why: &mut Option<String>) -> Option<Vec<Found>> {
    #[cfg(test)]
    tests::around(true);
    let mut found = Vec::new();
    let mut unread = |error: git2::Error| *why = Some(crate::config_value::said(&error));
    for reference in repo.references().map_err(&mut unread).ok()? {
        let reference = reference.map_err(&mut unread).ok()?;
        let name = reference.name_bytes();
        if folders.iter().any(|folder| name.starts_with(folder.as_bytes())) {
            let target = reference.target().filter(|_| reference.kind() == Some(ReferenceType::Direct));
            let name = reference.name().ok()?;
            match listed(name) {
                Listed::Yes if target.is_some_and(|id| id.is_zero()) && repo.commondir().join(name).is_file() => {}
                Listed::Yes => found.push((name.to_string(), target)),
                Listed::LeftOut => {}
                Listed::Refused => return None,
            }
        }
    }
    #[cfg(test)]
    tests::around(false);
    Some(found)
}

/// A list can spell the accents of a name in another way than the file.
fn spelled(name: &str) -> String {
    match crate::same_names::both_accents() {
        true => crate::same_names::composed(name).into_owned(),
        false => name.to_string(),
    }
}

/// The references with a file of their own that libgit2's list does not have, though a reference can have the name. It has the
/// packed line of that name in the place of a file that it could not read.
#[derive(Default)]
struct LeftOut {
    /// Those that no list can have, and why.
    broken: Vec<(String, String)>,
    /// Those that can be read: the list is short.
    good: Vec<String>,
}

/// `None` while another program holds one of the files.
fn left_out(repo: &Repository, folders: &[&str], found: &[Found]) -> Option<LeftOut> {
    let common = repo.commondir();
    let mut left = LeftOut::default();
    if super::has_tables(common) {
        return Some(left);
    }
    let found: HashMap<String, Option<Oid>> = found.iter().map(|one| (spelled(&one.0), one.1)).collect();
    let ids = Format::of(repo).ok()?;
    for name in loose_below(common, folders) {
        match crate::held_file::read(common.join(&name)) {
            Ok(content) => match id_of(&content, ids) {
                Some(id) if id.is_zero() => left.broken.push((name, NO_ID.to_string())),
                target if found.get(&spelled(&name)) == Some(&target) => {}
                _ => left.good.push(name),
            },
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) if crate::native_patch::held_by_another(&error) => return None,
            Err(error) => left.broken.push((name, error.to_string())),
        }
    }
    Some(left)
}

/// [`branches_below`] for whoever says what only this repository has: every reference, or the reason why they are not all
/// known, which names the first that is broken or the folder. `None` when they cannot be listed here at all.
pub(crate) fn all_below(repo: &Repository, folders: &[&str]) -> Option<Result<Vec<Found>, String>> {
    let mut without = Without::default();
    let Some(found) = list(repo, folders, &mut without) else {
        return without.why.or_else(|| why_not_all(repo.commondir())).map(Err);
    };
    Some(match without.broken.into_iter().min() {
        Some((name, why)) => Err(format!("bad object {name}: {why}")),
        None => Ok(found),
    })
}

/// [`branches_below`] for a list that is only shown: what is in a folder that cannot be opened is left out, as Git does, and
/// the log says so, once. So it does of a broken reference. Nothing that is deleted or overwritten may be decided by this
/// list, and no count of what would be lost. The error is what libgit2 said, where it was asked.
pub(crate) fn branches_to_show(repo: &Repository, folders: &[&str]) -> Result<Vec<Found>, Option<String>> {
    static TOLD: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());
    let is_new = |what: PathBuf| TOLD.lock().unwrap_or_else(PoisonError::into_inner).insert(what);
    let mut without = Without::default();
    let found = list(repo, folders, &mut without).or_else(|| {
        without.shut = Some(Vec::new());
        let found = from_files(repo, folders, &mut without)?;
        // (held by another program for a moment: the branches in it would look deleted)
        let is_held = |shut: &[Shut]| shut.iter().any(|(_, error)| crate::native_patch::held_by_another(error));
        without.shut.as_ref().is_some_and(|shut| !shut.is_empty() && !is_held(shut)).then_some(found)
    });
    let Some(found) = found else { return Err(without.why) };
    for (folder, error) in without.shut.into_iter().flatten() {
        if is_new(folder.clone()) {
            log::warn!("the branches in {} are not shown: {error}", folder.display());
        }
    }
    for (name, why) in without.broken {
        if is_new(repo.commondir().join(&name)) {
            log::warn!("the reference {name} is not shown: {why}");
        }
    }
    Ok(found)
}

/// The references below `folder` that can be read, each with its id or `None` for a symbolic one. Only for a caller to whom
/// one that is missing makes something slower or larger, and never wrong: what both sides of a connection have, or where a
/// walk may end. Whoever decides about a loss takes [`all_below`] or the library's own list, which is an error then. An
/// error here: a folder cannot be opened, and what is beside it is not as Git writes it.
pub(crate) fn as_far_as_readable(repo: &Repository, folder: &str) -> Result<Vec<Known>, git2::Error> {
    let error = match repo.references_glob(&format!("{folder}*")) {
        Ok(all) => return Ok(all.flatten().map(|one| (one.name_bytes().to_vec(), one.target())).collect()),
        Err(error) => error,
    };
    let mut without = Without { shut: Some(Vec::new()), ..Default::default() };
    let found = from_files(repo, &[folder], &mut without).ok_or(error)?;
    Ok(found.into_iter().map(|(name, id)| (name.into_bytes(), id)).collect())
}

/// The names of the references, and the folders of references that cannot be opened (`refs/heads/x/`): for a caller that
/// compares names, and can tell whether such a folder matters to it. A file that another program holds, or that is damaged,
/// has its name as well: libgit2 opens each file and leaves out what it cannot read, so the folders are asked, too. (A lock
/// is no name, and an empty folder is none.)
pub(crate) fn names_and_shut(repo: &Repository) -> Result<(Vec<String>, Vec<String>), git2::Error> {
    let common = repo.commondir();
    #[cfg(test)]
    tests::around(true);
    let all: Result<Vec<String>, git2::Error> =
        repo.references().map(|mut all| all.names().filter_map(Result::ok).map(String::from).collect());
    #[cfg(test)]
    tests::around(false);
    let error = match all {
        Ok(mut names) => {
            if !super::has_tables(common) {
                let known: HashSet<String> = names.iter().cloned().collect();
                let in_files = loose_below(common, &["refs/"]).into_iter().map(|name| spelled(&name));
                names.extend(in_files.filter(|name| !known.contains(name)));
            }
            return Ok((names, Vec::new()));
        }
        Err(error) => error,
    };
    let (mut names, mut shut) = (Vec::new(), Some(Vec::new()));
    let is_read =
        !super::has_tables(common) && walk(&common.join("refs"), "refs/", &mut names, &mut shut, true).is_some();
    let place = |(folder, _): Shut| {
        let below = folder.strip_prefix(common).ok()?.to_str()?.replace('\\', "/");
        Some(format!("{below}/"))
    };
    let shut: Option<Vec<String>> = shut.into_iter().flatten().map(place).collect();
    let (Some(shut), Ok(packed)) = (shut, crate::network_packed::read_file(common)) else { return Err(error) };
    if !is_read || shut.is_empty() {
        return Err(error);
    }
    let mut names: Vec<String> = names.iter().map(|name| spelled(name)).collect();
    let packed = packed.unwrap_or_default();
    // (a name that is no text is left out, as above)
    let lines = packed.split(|byte| *byte == b'\n').filter_map(|line| std::str::from_utf8(line).ok());
    let lines = lines.filter(|line| !line.starts_with(['#', '^']));
    names.extend(lines.filter_map(|line| line.split_once(' ')).map(|(_, name)| name.to_string()));
    Ok((names, shut))
}

/// Why the references cannot all be listed, when that is so: it names the folder that cannot be opened.
pub(crate) fn why_not_all(common: &Path) -> Option<String> {
    let repo = Repository::open(common).ok()?;
    repo.references().err().map(|error| crate::config_value::said(&error))
}

/// The names under which the files hold the reference `full`, with its accents in one piece or in several, as they are written:
/// of a loose reference the names of its folders and its file, of a packed one the name in `packed-refs`. (A list of loose
/// references puts them together with `core.precomposeunicode`, and so can't tell.) Reftables hold each name for itself: there
/// the answer is empty, and so it is where no such disk can be.
pub(crate) fn stored_alike(common: &Path, full: &str) -> anyhow::Result<Vec<String>> {
    let mut found = files_alike(common, full)?;
    for name in packed_alike(common, full)? {
        if !found.contains(&name) {
            found.push(name);
        }
    }
    Ok(found)
}

/// Whether a write to the reference `full` would lead to a branch with the other spelling of its accents. `is_listed`: the
/// list of the references has `full`. A file that a list gives this name is its own, however it is spelled, and is written
/// as Git does. Without a file, the new one would answer for a packed name of the other spelling as well, which Git lets
/// happen (tests/native_typed_names.rs).
pub(crate) fn meets_another(common: &Path, full: &str, is_listed: bool) -> anyhow::Result<bool> {
    let is_another = |names: &[String]| names.iter().any(|name| name != full);
    let files = files_alike(common, full)?;
    Ok(if files.is_empty() { is_another(&packed_alike(common, full)?) } else { !is_listed && is_another(&files) })
}

fn files_alike(common: &Path, full: &str) -> anyhow::Result<Vec<String>> {
    use crate::same_names::{both_accents, composed};
    if full.is_ascii() || !both_accents() || super::has_tables(common) {
        return Ok(Vec::new());
    }
    let unreadable = |error: std::io::Error| {
        crate::process::git_error(
            format!("fatal: the branches and tags cannot be read ({error}); nothing was changed"),
            128,
        )
    };
    let mut found = vec![String::new()];
    for part in full.split('/') {
        let mut next = Vec::new();
        for above in &found {
            let entries = match std::fs::read_dir(common.join(above)) {
                Ok(entries) => entries,
                Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => continue,
                Err(error) => return Err(unreadable(error)),
            };
            for entry in entries {
                let name = entry.map_err(unreadable)?.file_name();
                let Some(name) = name.to_str().filter(|name| composed(name) == composed(part)) else { continue };
                next.push(if above.is_empty() { name.to_string() } else { format!("{above}/{name}") });
            }
        }
        found = next;
    }
    found.retain(|name| common.join(name).is_file());
    Ok(found)
}

fn packed_alike(common: &Path, full: &str) -> anyhow::Result<Vec<String>> {
    use crate::same_names::{both_accents, is_one_file};
    let mut found = Vec::new();
    if full.is_ascii() || !both_accents() || super::has_tables(common) {
        return Ok(found);
    }
    let packed = crate::network_packed::read_file(common)?.unwrap_or_default();
    for line in packed.split(|byte| *byte == b'\n').filter(|line| !line.starts_with(b"#") && !line.starts_with(b"^")) {
        if let Ok(line) = std::str::from_utf8(line)
            && let Some((_, name)) = line.trim_end().split_once(' ')
            && is_one_file(name, full)
        {
            found.push(name.to_string());
        }
    }
    Ok(found)
}

/// The branch `name`, as the files spell it, for a write that takes the reference away: its file goes under every spelling on a
/// disk of a Mac, its line in `packed-refs` only under its own, and the branch would come back. Two spellings in the files are
/// two references of which such a disk can keep one: that is refused.
pub(crate) fn one_spelling(repo: &Repository, name: &str, operation: &str) -> anyhow::Result<String> {
    let mut stored = stored_alike(repo.commondir(), &format!("refs/heads/{name}"))?;
    if stored.len() > 1 {
        return Err(crate::process::unsupported_error(
            operation,
            format!(
                "the branch '{name}' is stored under two spellings, with its accents in one piece and in several, and this disk \
                 takes them for one file; nothing was changed"
            ),
        ));
    }
    let only = stored.pop();
    Ok(only.and_then(|full| full.strip_prefix("refs/heads/").map(str::to_string)).unwrap_or_else(|| name.to_string()))
}

fn from_files(repo: &Repository, folders: &[&str], without: &mut Without) -> Option<Vec<Found>> {
    let common = repo.commondir();
    if super::has_tables(common) {
        return None;
    }
    // (first the files: `git pack-refs` writes the packed line before it deletes the file)
    let mut names = Vec::new();
    for folder in folders {
        walk(&common.join(folder.trim_end_matches('/')), folder, &mut names, &mut without.shut, true)?;
    }
    let folds = crate::network_packed::ignores_case(repo) || cfg!(any(windows, target_os = "macos"));
    if folds && !names.iter().all(|name| name.is_ascii()) {
        return None; // (a letter can be written in more than one way)
    }
    let mut found = Vec::with_capacity(names.len());
    let mut loose = HashSet::with_capacity(names.len());
    let mut broken = Vec::new();
    let ids = Format::of(repo).ok()?;
    for name in names {
        let known = if name.len() < TOO_LONG { repo.find_reference(&name).ok() } else { None };
        let target = match known {
            Some(reference) => match reference.kind()? {
                ReferenceType::Direct => Ok(Some(reference.target()?)),
                ReferenceType::Symbolic => Ok(None),
            },
            None => match crate::held_file::read(common.join(&name)) {
                Ok(content) => match id_of(&content, ids) {
                    // (it is a good one now: libgit2 is asked once more, for all)
                    target if name.len() < TOO_LONG && target.is_none_or(|id| !id.is_zero()) => return None,
                    target => Ok(target),
                },
                Err(error) if error.kind() == ErrorKind::NotFound => return None,
                Err(error) if crate::native_patch::held_by_another(&error) => return None,
                Err(error) => Err(error.to_string()),
            },
        };
        loose.insert(if folds { name.to_lowercase() } else { name.clone() });
        // (a file with zeros is a broken reference, and hides a packed one of its name, as for Git)
        match target {
            Ok(target) if !target.is_some_and(|id| id.is_zero()) => found.push((name, target)),
            Ok(_) => broken.push((name, NO_ID.to_string())),
            Err(why) => broken.push((name, why)),
        }
    }
    without.broken = broken;
    let packed = match crate::held_file::read(common.join("packed-refs")) {
        Ok(packed) => packed,
        Err(error) if error.kind() == ErrorKind::NotFound => return Some(found),
        Err(_) => return None,
    };
    let files = found.len();
    add_packed(&packed, ids, folders, &mut found)?;
    if loose.is_empty() {
        return Some(found);
    }
    let mut kept = found.split_off(files);
    if folds {
        // the same name with other capitals in both places: which of them there is, libgit2 says. (A broken file has its own
        // name, too: libgit2 would show the packed line that it hides)
        let broken = without.broken.iter().map(|one| one.0.as_str());
        let of_file: HashSet<&str> = found.iter().map(|one| one.0.as_str()).chain(broken).collect();
        if kept.iter().any(|one| loose.contains(&one.0.to_lowercase()) && !of_file.contains(one.0.as_str())) {
            return None;
        }
        kept.retain(|one| !of_file.contains(one.0.as_str()));
    } else {
        kept.retain(|one| !loose.contains(&one.0));
    }
    found.append(&mut kept);
    Some(found)
}

/// libgit2 opens no reference with a name of so many bytes (tests/native_deep_disk.rs).
pub(crate) const TOO_LONG: usize = 1024;

const NO_ID: &str = "its file holds no object id";

/// The id in the file of a reference: zeros when there is none, `None` when it leads to another reference.
fn id_of(content: &[u8], ids: Format) -> Option<Oid> {
    if content.starts_with(b"ref:") {
        return None;
    }
    let id = || {
        let (id, rest) = content.split_at_checked(ids.hex_len())?;
        let is_whole = rest.first().is_none_or(u8::is_ascii_whitespace);
        ids.parse(&std::str::from_utf8(id).ok()?.to_ascii_lowercase()).ok().filter(|_| is_whole)
    };
    Some(id().unwrap_or(ids.zero()))
}

/// The references below `folders` that have a file of their own, as far as they can be listed: without a link, and without a
/// name that is no text.
pub(crate) fn loose_below(common: &Path, folders: &[&str]) -> Vec<String> {
    let mut names = Vec::new();
    for folder in folders {
        let _ = walk(&common.join(folder.trim_end_matches('/')), folder, &mut names, &mut Some(Vec::new()), false);
    }
    names
}

/// Adds the names of the files below `folder`, without the locks and what else no reference can be called. A link and a name
/// that is no text end a walk that `is_whole`; another one goes on without them.
fn walk(
    folder: &Path,
    prefix: &str,
    names: &mut Vec<String>,
    shut: &mut Option<Vec<Shut>>,
    is_whole: bool,
) -> Option<()> {
    // (a list and no call for each folder: names come from other people, and a stack is small)
    let mut left = vec![(folder.to_path_buf(), prefix.to_string())];
    while let Some((folder, prefix)) = left.pop() {
        let entries = match crate::held_file::patiently(&folder, || std::fs::read_dir(&folder)) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => {
                shut.as_mut()?.push((folder, error));
                continue;
            }
        };
        for entry in entries {
            let known = entry.ok().and_then(|entry| {
                let name = format!("{prefix}{}", entry.file_name().to_str()?);
                let kind = entry.file_type().ok().filter(|kind| kind.is_dir() || kind.is_file())?;
                Some((entry, name, kind))
            });
            let (entry, name, kind) = match known {
                Some(known) => known,
                None if is_whole => return None,
                None => continue,
            };
            if kind.is_dir() {
                left.push((entry.path(), format!("{name}/")));
            } else if is_a_name(&name) {
                names.push(name); // (a lock is none; and a file's name is always a safe one)
            }
        }
    }
    Some(())
}

/// Adds the lines of `packed-refs` below `folders`. None when a line is not as Git writes it, or the names are not in order.
fn add_packed(packed: &[u8], ids: Format, folders: &[&str], found: &mut Vec<Found>) -> Option<()> {
    if !packed.is_empty() && !packed.ends_with(b"\n") {
        return None;
    }
    let mut before: &[u8] = b"";
    for line in packed.split(|byte| *byte == b'\n').filter(|line| !line.is_empty()) {
        if matches!(line[0], b'#' | b'^') {
            continue;
        }
        let (id, name) = line.split_at_checked(ids.hex_len())?;
        let name = name.strip_prefix(b" ")?;
        if name <= before || name.ends_with(b"\r") {
            return None;
        }
        before = name;
        if folders.iter().any(|folder| name.starts_with(folder.as_bytes())) {
            let id = ids.parse(std::str::from_utf8(id).ok()?).ok()?;
            let name = std::str::from_utf8(name).ok()?;
            match listed(name) {
                Listed::Yes => found.push((name.to_string(), Some(id))),
                Listed::LeftOut => {}
                Listed::Refused => return None,
            }
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    type Around = Box<dyn FnMut(bool)>;

    thread_local! {
        /// Done before (`true`) and after libgit2 lists the references.
        static AROUND: RefCell<Option<Around>> = const { RefCell::new(None) };
    }

    pub(super) fn around(is_before: bool) {
        AROUND.with_borrow_mut(|around| around.iter_mut().for_each(|around| around(is_before)));
    }

    /// Another program holds the file of a branch just as long as libgit2 reads, once or each time, and before and after it
    /// is free. (The link is what makes libgit2 list them.) The branch is in the list, or the list says it is not whole.
    #[cfg(unix)]
    #[test]
    fn a_branch_that_libgit2_could_not_read_for_a_moment_is_not_left_out_in_silence() {
        use crate::index_tests::common;
        use std::os::unix::fs::PermissionsExt;
        for times in [0, 1, 2, 9] {
            let sandbox = common::Sandbox::new("held_while_listed");
            let folder = sandbox.init("r");
            sandbox.write(&folder, "f", "one\n");
            sandbox.commit(&folder, "one");
            common::run(&folder, &["branch", "side"]);
            let place = folder.join(".git/refs/heads");
            std::os::unix::fs::symlink(place.join("side"), place.join("link")).unwrap();
            let file = place.join("side");
            std::fs::set_permissions(&file, PermissionsExt::from_mode(0o000)).unwrap();
            let is_shut = std::fs::read(&file).is_err();
            std::fs::set_permissions(&file, PermissionsExt::from_mode(0o600)).unwrap();
            if !is_shut {
                return; // (as root)
            }
            let mut left = 2 * times;
            AROUND.set(Some(Box::new(move |is_before| {
                let is_held = is_before && left > 0;
                left = (left - 1).max(0);
                std::fs::set_permissions(&file, PermissionsExt::from_mode(if is_held { 0o000 } else { 0o600 }))
                    .unwrap();
            })));
            let repo = Repository::open(&folder).unwrap();
            let mut without = Without::default();
            let found = list(&repo, &BRANCHES[..1], &mut without).unwrap();
            let all = all_below(&repo, &BRANCHES[..1]).unwrap();
            AROUND.set(None);
            let has_it = found.iter().any(|one| one.0 == "refs/heads/side");
            assert_eq!(has_it, times < 3, "{times}: {found:?}");
            assert_eq!(without.broken.iter().any(|one| one.0 == "refs/heads/side"), !has_it, "{times}");
            assert_eq!(all.is_ok(), has_it, "{times}: {all:?}");
        }
    }

    /// `Topic` is held while the names are compared, and free when `topic` from the server is written, whose file is the
    /// same one here: the commit of `Topic` stays. So it is with a rename that would give a folder other capitals.
    #[cfg(unix)]
    #[test]
    fn a_branch_that_is_held_while_names_are_compared_is_not_written_over() {
        const NAME: &str =
            "ref_store::listing::tests::a_branch_that_is_held_while_names_are_compared_is_not_written_over";
        // (a fetch claims libgit2's search paths, so it needs a process of its own on that disk, too)
        crate::index_tests::common::on_both_disks_that_ignore_capitals(NAME, || {
            crate::network_stage::in_own_process(NAME, held_while_compared)
        });
    }

    #[cfg(unix)]
    fn held_while_compared() {
        use crate::Cancel;
        use crate::index_tests::common;
        use std::os::unix::fs::PermissionsExt;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        common::git_executable();
        let sandbox = common::Sandbox::new("held_while_compared");
        let (server, work) = (sandbox.init("server"), sandbox.init("work"));
        for folder in [&server, &work] {
            sandbox.write(folder, "f", &format!("{}\n", folder.display()));
            sandbox.commit(folder, "one");
        }
        common::run(&server, &["branch", "topic"]);
        common::run(&work, &["remote", "add", "origin", server.to_str().unwrap()]);
        for name in ["refs/remotes/origin/Topic", "refs/heads/Feature/x", "refs/heads/Feature/y"] {
            common::run(&work, &["update-ref", name, "HEAD"]);
        }
        if work.join(".git/refs/remotes/origin/topic").exists() {
            let git = common::native(Vec::new());
            let place = git.open(&work).unwrap();
            let looks = Arc::new(AtomicUsize::new(0));
            let hold = |name: &str| {
                let (file, looks) = (work.join(".git").join(name), looks.clone());
                AROUND.set(Some(Box::new(move |is_before| {
                    looks.fetch_add(1, Ordering::Relaxed);
                    let mode = if is_before { 0o000 } else { 0o600 };
                    std::fs::set_permissions(&file, PermissionsExt::from_mode(mode)).unwrap();
                })));
            };
            let names = || common::run(&work, &["for-each-ref", "--format=%(refname) %(objectname)"]);
            let own = names();

            hold("refs/remotes/origin/Topic");
            let fetched = git.fetch(&place, &Cancel::new(), None).map_err(|error| format!("{error:#}"));
            AROUND.set(None);
            let after = names();
            let looked = looks.swap(0, Ordering::Relaxed);
            println!("EVIDENCE|{looked} looks|{fetched:?}|{}", after.replace('\n', ", "));
            assert!(looked > 0, "the names were compared");
            let topic = own.lines().find(|line| line.contains("/Topic ")).unwrap();
            assert!(after.lines().any(|line| line == topic), "{topic} was written over:\n{after}");

            hold("refs/heads/Feature/y");
            let renamed = crate::native_write::rename_branch(&git, &place, "Feature/x", "feature/x", &Cancel::new());
            AROUND.set(None);
            println!("EVIDENCE|{} looks|{renamed:?}", looks.load(Ordering::Relaxed));
            assert!(looks.load(Ordering::Relaxed) > 0, "the names were compared");
            assert!(renamed.is_err_and(|error| format!("{error:#}").contains("'Feature/y'")));
            assert_eq!(names(), after);
        } else {
            println!("NOT RUN: this disk tells capitals apart");
            assert_ne!(std::env::consts::OS, "linux", "the rig is at work there");
        }
    }

    #[test]
    fn a_write_does_not_hide_the_branch_with_the_other_spelling() {
        let folder = std::env::temp_dir().join(format!("sgd-alike-{}", crate::revisions::unique_name()));
        let (pieces, whole) = ("refs/heads/ce\u{301}", "refs/heads/c\u{e9}");
        std::fs::create_dir_all(folder.join("refs/heads")).unwrap();
        crate::same_names::AS_A_MAC.set(true);
        let meets = |name: &str, is_listed: bool| meets_another(&folder, name, is_listed).unwrap();
        assert!(!meets(pieces, false) && !meets(whole, false), "nothing is there");
        std::fs::write(folder.join(pieces), "1\n").unwrap();
        // the file: a list has it in one piece, and then it is written under this name; a name that no list has is not it
        assert!(!meets(pieces, false) && !meets(whole, true) && meets(whole, false));
        std::fs::write(folder.join("packed-refs"), format!("{} {pieces}\n", "1".repeat(40))).unwrap();
        assert!(!meets(whole, true), "the file has hidden the packed one before");
        std::fs::remove_file(folder.join(pieces)).unwrap();
        assert!(!meets(pieces, true) && meets(whole, false) && meets(whole, true), "packed only");
        crate::same_names::AS_A_MAC.set(false);
        assert!(cfg!(target_os = "macos") || !meets(whole, false), "elsewhere they are two names");
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_name_no_reference_can_have_is_left_out_without_the_slow_way() {
        let id = "1".repeat(40);
        let lines = |names: &[&str]| names.iter().map(|name| format!("{id} {name}\n")).collect::<String>();
        let read = |names: &[&str]| {
            let mut found = Vec::new();
            add_packed(lines(names).as_bytes(), Format::Sha1, &["refs/heads/"], &mut found)?;
            Some(found.into_iter().map(|one| one.0).collect::<Vec<_>>())
        };
        let names = ["refs/heads/a", "refs/heads/sp ace", "refs/heads/x.lock", "refs/heads/z"];
        assert_eq!(read(&names).unwrap(), ["refs/heads/a", "refs/heads/z"]);
        assert_eq!(read(&["refs/heads/a", "refs/heads/tr/"]), None);
        assert_eq!(
            read(&["refs/heads/a", "refs/tags/tr/"]).unwrap(),
            ["refs/heads/a"],
            "no branch: nothing is made of it"
        );
    }
}
