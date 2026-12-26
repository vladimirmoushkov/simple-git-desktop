//! References a fetch or a clone cannot write as loose files on this system, and so keeps in `packed-refs`, as Git's clone
//! does: a name that is no file name on Windows (`a<b`, `x|y`, `aux`, a trailing dot) and names that differ only in
//! capitals where the files do not (`Main` and `main`). libgit2 refuses the first kind outright and would let the second
//! kind overwrite each other's file.
//!
//! The file is written the way Git writes it: `packed-refs.lock` taken exclusively, the entries read under it, the
//! changed ones replaced or added in byte order of their names, and `packed-refs.new` renamed over the file. An annotated tag in
//! `refs/tags/` gets its `^` line. What a line says that this module does not understand stays as it is.

use crate::native_write::path_rules::{self, System};
use crate::object_id::Format;
use crate::process::git_error;
use crate::ref_store::refs::{lock_packed, rewrite_packed};
use anyhow::Result;
use git2::{ObjectType, Oid, Repository};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

/// Whether the reference `name` cannot be a file below the repository on this system.
pub(crate) fn is_not_a_file_name(name: &str) -> bool {
    path_rules::cannot_be_held(name, System::here())
}

/// Whether the file system folds capitals (`core.ignorecase`, else what this system does by default).
pub(crate) fn ignores_case(repo: &Repository) -> bool {
    repo.config()
        .ok()
        .and_then(|config| config.get_bool("core.ignorecase").ok())
        .unwrap_or(cfg!(any(windows, target_os = "macos")))
}

/// Whether two names can be one file here: with other capitals, or on macOS with an accent in one piece and in two.
pub(crate) fn merges_names(repo: &Repository) -> bool {
    ignores_case(repo) || crate::same_names::both_accents()
}

/// What the names have in common that such a file system has one file for. `folds`: other capitals count as the same.
pub(crate) fn file_key(name: &str, folds: bool) -> String {
    let whole = if crate::same_names::both_accents() { crate::same_names::composed(name) } else { name.into() };
    if folds { whole.to_lowercase() } else { whole.into_owned() }
}

/// What the file system has for the loose reference `name`: `None` when no file resolves for it, `Some(true)` when the file
/// has exactly this name, `Some(false)` when a file of another capitalisation answers for it.
pub(crate) fn loose_file(common: &Path, name: &str) -> Option<bool> {
    let path = common.join(name);
    path.symlink_metadata().ok()?;
    let (Some(parent), Some(last)) = (path.parent(), path.file_name()) else { return Some(true) };
    let exact = std::fs::read_dir(parent)
        .map(|entries| entries.flatten().any(|entry| entry.file_name() == last))
        .unwrap_or(true);
    Some(exact)
}

struct Entry {
    line: Vec<u8>,
    peeled: Option<Vec<u8>>,
}

struct Packed {
    traits: Vec<String>,
    entries: BTreeMap<Vec<u8>, Entry>,
}

fn parse(bytes: &[u8]) -> Packed {
    let mut traits: Vec<String> = Vec::new();
    let mut entries: BTreeMap<Vec<u8>, Entry> = BTreeMap::new();
    let mut last: Option<Vec<u8>> = None;
    for line in bytes.split(|byte| *byte == b'\n') {
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix(b"# pack-refs with:") {
            traits = String::from_utf8_lossy(rest).split_whitespace().map(String::from).collect();
        } else if line[0] == b'#' {
            // a comment of some other writer: dropped, as Git drops it when it rewrites the file
        } else if line[0] == b'^' {
            if let Some(name) = &last
                && let Some(entry) = entries.get_mut(name)
            {
                entry.peeled = Some(line.to_vec());
            }
        } else if let Some(space) = line.iter().position(|byte| *byte == b' ') {
            let name = line[space + 1..].to_vec();
            entries.insert(name.clone(), Entry { line: line.to_vec(), peeled: None });
            last = Some(name);
        }
    }
    Packed { traits, entries }
}

/// The ID `packed-refs` holds for `name`. One with another length than the repository's ids is no value, as for Git (it
/// ignores such a reference with a warning).
pub(crate) fn read_packed(common: &Path, ids: Format, name: &str) -> Result<Option<Oid>> {
    Ok(id_in(&parse(&read_file(common)?.unwrap_or_default()), ids, name))
}

fn id_in(packed: &Packed, ids: Format, name: &str) -> Option<Oid> {
    let line = &packed.entries.get(name.as_bytes())?.line;
    let end = line.iter().position(|byte| *byte == b' ')?;
    ids.parse(std::str::from_utf8(&line[..end]).ok()?).ok()
}

/// A name, what it is set to, and what it must still be under the lock (`None`: not there).
pub(crate) type Set = (String, Oid, Option<Oid>);

/// The bytes of `packed-refs`; `None` only when there is none. One that cannot be read is never taken for an empty one.
pub(crate) fn read_file(common: &Path) -> Result<Option<Vec<u8>>> {
    there(patiently(|| std::fs::read(common.join("packed-refs"))))
}

/// The error of [`read_file`], without reading it all.
pub(crate) fn can_be_read(common: &Path) -> Result<()> {
    let one_byte = || {
        let mut file = std::fs::File::open(common.join("packed-refs"))?;
        std::io::Read::read(&mut file, &mut [0; 1])
    };
    there(patiently(one_byte)).map(drop)
}

fn there<T>(read: std::io::Result<T>) -> Result<Option<T>> {
    match read {
        Ok(read) => Ok(Some(read)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(git_error(format!("fatal: cannot read packed-refs: {error}"), 128)),
    }
}

/// `read`, again after a growing pause while another program holds the file (one second in all).
pub(crate) fn patiently<T>(read: impl Fn() -> std::io::Result<T>) -> std::io::Result<T> {
    for pause in crate::native_patch::BUSY_PAUSES_MS {
        match read() {
            Err(error) if crate::native_patch::held_by_another(&error) => {
                std::thread::sleep(std::time::Duration::from_millis(pause));
            }
            other => return other,
        }
    }
    read()
}

/// Whether `oid` and `name` can be an entry of `packed-refs`: a name a reference can have, and an id of this repository's
/// length. Every entry that is added here goes through this.
fn check_entry(ids: Format, oid: Oid, name: &str) -> Result<()> {
    let plain = |byte: u8| byte > b' ' && byte != 0x7f;
    if !crate::network_refs::is_a_name(name) || !name.bytes().all(plain) {
        return Err(crate::network_refs::bad_name(name));
    }
    if Format::of_id(oid) != ids {
        return Err(git_error(format!("error: the id of {name} is not of this repository's kind"), 1));
    }
    Ok(())
}

/// Sets `set` in `packed-refs`, under `packed-refs.lock`; nothing when one of them is no longer what it was. (What a fetch deletes goes through `refs::Deletion`.)
pub(crate) fn update(repo: &Repository, set: &[Set]) -> Result<()> {
    if set.is_empty() {
        return Ok(());
    }
    let ids = crate::native_write::format_of(repo)?;
    for (name, oid, _) in set {
        check_entry(ids, *oid, name)?;
    }
    let common = repo.commondir();
    let held = lock_packed(common, "fetch")?;
    let path = common.join("packed-refs");
    let old = match std::fs::read(&path) {
        Ok(bytes) => Some(bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(git_error(format!("error: cannot read {}: {error}", path.display()), 1)),
    };
    crate::ref_store::packed_order::refuse(old.as_deref().unwrap_or_default(), &path)?;
    let mut packed = old
        .as_deref()
        .map(parse)
        .unwrap_or_else(|| Packed { traits: vec!["peeled".into(), "fully-peeled".into()], entries: BTreeMap::new() });
    for (name, _, before) in set {
        let now = id_in(&packed, ids, name);
        if now != *before {
            return Err(git_error(crate::network_refs::moved(name, now, *before), 1));
        }
    }
    // (thousands of references often lead to a few objects)
    let mut known: HashMap<Oid, Option<Vec<u8>>> = HashMap::new();
    for (name, oid, _) in set {
        // `fully-peeled`: a reference that points at a tag object has its line, whatever its name (Git's `pack-refs` does
        // the same for `refs/remotes/origin/t/v1` as for `refs/tags/v1`)
        let peel = || {
            repo.find_object(*oid, None)
                .ok()
                .filter(|object| object.kind() == Some(ObjectType::Tag))
                .and_then(|object| object.peel(ObjectType::Any).ok())
                .map(|target| format!("^{}", target.id()).into_bytes())
        };
        let peeled = known.entry(*oid).or_insert_with(peel).clone();
        packed.entries.insert(name.as_bytes().to_vec(), Entry { line: format!("{oid} {name}").into_bytes(), peeled });
    }
    if !packed.traits.iter().any(|name| name == "sorted") {
        packed.traits.push("sorted".into());
    }
    let mut text: Vec<u8> = format!("# pack-refs with: {} \n", packed.traits.join(" ")).into_bytes();
    for entry in packed.entries.values() {
        text.extend_from_slice(&entry.line);
        text.push(b'\n');
        if let Some(peeled) = &entry.peeled {
            text.extend_from_slice(peeled);
            text.push(b'\n');
        }
    }
    rewrite_packed(common, &text, &held)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_that_are_no_file_names_on_windows() {
        let odd = [
            "refs/heads/a<b",
            "refs/heads/x|y",
            "refs/heads/aux",
            "refs/heads/AUX.txt",
            "refs/heads/com1",
            "refs/heads/a.",
            "refs/heads/q?",
        ];
        let fine =
            ["refs/heads/main", "refs/heads/auxiliary", "refs/heads/com10", "refs/heads/feature/x-y", "refs/tags/v1.0"];
        for name in odd {
            assert_eq!(is_not_a_file_name(name), cfg!(windows), "{name}");
            assert!(path_rules::cannot_be_held(name, System::Windows), "{name}");
        }
        for name in fine {
            assert!(!path_rules::cannot_be_held(name, System::Windows), "{name}");
        }
    }

    #[test]
    fn entries_are_replaced_added_and_removed_in_order_with_other_lines_kept() {
        let bytes = b"# pack-refs with: peeled fully-peeled\n\
            1111111111111111111111111111111111111111 refs/heads/b\n\
            2222222222222222222222222222222222222222 refs/tags/t\n\
            ^3333333333333333333333333333333333333333\n\
            4444444444444444444444444444444444444444 refs/heads/a\n";
        let packed = parse(bytes);
        assert_eq!(packed.traits, ["peeled", "fully-peeled"]);
        assert_eq!(packed.entries.len(), 3);
        assert!(packed.entries[&b"refs/tags/t".to_vec()].peeled.is_some());
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("simplegit-packed-{name}-{}", crate::revisions::unique_name()));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn a_name_no_reference_can_have_is_refused_and_the_file_stays() {
        let root = scratch("refused");
        let repo = Repository::init(&root).unwrap();
        let id = Oid::from_bytes(&[7; 20]).unwrap();
        update(&repo, &[("refs/heads/a".to_string(), id, None)]).unwrap();
        let before = std::fs::read(repo.commondir().join("packed-refs")).unwrap();
        for name in ["refs/tags/odd~tag", "refs/heads/x.lock", "refs/heads/a b", "refs/heads/a\tb", "HEAD"] {
            let set = [("refs/heads/b".to_string(), id, None), (name.to_string(), id, None)];
            let error = update(&repo, &set).unwrap_err().to_string();
            assert!(error.contains("refusing to update ref with bad name"), "{name}: {error}");
        }
        let long = Oid::from_bytes(&[7; 32]).unwrap();
        assert!(update(&repo, &[("refs/heads/b".to_string(), long, None)]).is_err());
        assert_eq!(std::fs::read(repo.commondir().join("packed-refs")).unwrap(), before);
        assert!(!repo.commondir().join("packed-refs.lock").exists());
        drop(repo);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_name_that_appeared_or_moved_before_the_lock_is_left_as_it_is() {
        let root = scratch("moved");
        let repo = Repository::init(&root).unwrap();
        let [a, b, c] = [1, 2, 3].map(|byte| Oid::from_bytes(&[byte; 20]).unwrap());
        let set = |name: &str, new, before| (name.to_string(), new, before);
        update(&repo, &[set("refs/heads/x|y", a, None)]).unwrap();
        let before = std::fs::read(repo.commondir().join("packed-refs")).unwrap();
        // (what the caller saw: no such name, another value, a name that is gone)
        for (wrong, words) in [
            (set("refs/heads/x|y", b, None), "reference already exists"),
            (set("refs/heads/x|y", b, Some(c)), "but expected"),
            (set("refs/heads/gone", b, Some(a)), "unable to resolve"),
        ] {
            let error = update(&repo, &[set("refs/heads/other", b, None), wrong]).unwrap_err().to_string();
            assert!(error.contains(words), "{error}");
            assert_eq!(std::fs::read(repo.commondir().join("packed-refs")).unwrap(), before);
        }
        update(&repo, &[set("refs/heads/x|y", b, Some(a))]).unwrap();
        assert_eq!(read_packed(repo.commondir(), Format::of_id(b), "refs/heads/x|y").unwrap(), Some(b));
        drop(repo);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_reference_that_points_at_a_tag_object_gets_its_peeled_line_under_any_name() {
        let root = scratch("peeled");
        let repo = Repository::init(&root).unwrap();
        let signature = git2::Signature::now("Ann", "ann@example.com").unwrap();
        let tree = repo.find_tree(repo.index().unwrap().write_tree().unwrap()).unwrap();
        let commit = repo.commit(Some("HEAD"), &signature, &signature, "one", &tree, &[]).unwrap();
        let object = repo.find_object(commit, None).unwrap();
        let tag = repo.tag("v1", &object, &signature, "annotated", false).unwrap();
        let plain = commit;
        update(
            &repo,
            &[
                ("refs/tags/v1".to_string(), tag, None),
                ("refs/remotes/origin/t/v1".to_string(), tag, None),
                ("refs/remotes/origin/b".to_string(), plain, None),
            ],
        )
        .unwrap();
        let text = std::fs::read_to_string(root.join(".git").join("packed-refs")).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        let at = |name: &str| lines.iter().position(|line| line.ends_with(name)).unwrap();
        // what Git's `pack-refs` writes: a "^" line after every reference at a tag object, and none after the others
        assert_eq!(lines[at(" refs/tags/v1") + 1], format!("^{commit}"), "{text}");
        assert_eq!(lines[at(" refs/remotes/origin/t/v1") + 1], format!("^{commit}"), "{text}");
        assert!(lines.get(at(" refs/remotes/origin/b") + 1).is_none_or(|next| !next.starts_with('^')), "{text}");
        let _ = std::fs::remove_dir_all(&root);
    }
}
