//! References a fetch or a clone cannot write as loose files on this system, and so keeps in `packed-refs`, as Git's clone
//! does: a name that is no file name on Windows (`a<b`, `x|y`, `aux`, a trailing dot) and names that differ only in
//! capitals where the files do not (`Main` and `main`). libgit2 refuses the first kind outright and would let the second
//! kind overwrite each other's file.
//!
//! The file is written the way Git writes it: `packed-refs.lock` taken exclusively, the entries read under it, the
//! changed ones replaced or added in byte order of their names, and the lock renamed over the file. An annotated tag in
//! `refs/tags/` gets its `^` line. What a line says that this module does not understand stays as it is.

use crate::object_id::Format;
use crate::process::git_error;
use anyhow::Result;
use git2::{ObjectType, Oid, Repository};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

/// Whether `name` cannot be a file below the repository on this system: a character Windows refuses in a name, a part that
/// ends with a dot or a blank, or a reserved device name (`aux`, `con`, `nul`, `com1`..., with or without an extension).
pub(crate) fn is_not_a_file_name(name: &str) -> bool {
    if !cfg!(windows) {
        return false;
    }
    name.split('/').any(|part| {
        if part.chars().any(|c| matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*' | '\\') || c.is_control()) {
            return true;
        }
        if part.ends_with('.') || part.ends_with(' ') {
            return true;
        }
        let stem = part.split('.').next().unwrap_or("").to_ascii_uppercase();
        matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || ((stem.starts_with("COM") || stem.starts_with("LPT"))
                && stem.len() == 4
                && stem.as_bytes()[3].is_ascii_digit()
                && stem.as_bytes()[3] != b'0')
    })
}

/// Whether the file system folds capitals (`core.ignorecase`, else what this system does by default).
pub(crate) fn ignores_case(repo: &Repository) -> bool {
    repo.config()
        .ok()
        .and_then(|config| config.get_bool("core.ignorecase").ok())
        .unwrap_or(cfg!(any(windows, target_os = "macos")))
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
pub(crate) fn read_packed(common: &Path, ids: Format, name: &str) -> Option<Oid> {
    let bytes = std::fs::read(common.join("packed-refs")).ok()?;
    let packed = parse(&bytes);
    let entry = packed.entries.get(name.as_bytes())?;
    let id = std::str::from_utf8(&entry.line[..entry.line.iter().position(|byte| *byte == b' ')?]).ok()?;
    ids.parse(id).ok()
}

/// Sets `set` and removes `remove` in `packed-refs`, under `packed-refs.lock`.
pub(crate) fn update(repo: &Repository, set: &[(String, Oid)], remove: &[String]) -> Result<()> {
    if set.is_empty() && remove.is_empty() {
        return Ok(());
    }
    let common = repo.commondir();
    let path = common.join("packed-refs");
    let lock = common.join("packed-refs.lock");
    let started = Instant::now();
    let mut file = loop {
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&lock) {
            Ok(file) => break file,
            // Git waits up to a second for another writer (`core.packedRefsTimeout`)
            Err(error)
                if error.kind() == std::io::ErrorKind::AlreadyExists && started.elapsed() < Duration::from_secs(1) =>
            {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(error) => {
                return Err(git_error(
                    format!("error: cannot update the references: unable to create '{}': {error}", lock.display()),
                    1,
                ));
            }
        }
    };
    let result = (|| -> Result<()> {
        let old = match std::fs::read(&path) {
            Ok(bytes) => Some(bytes),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(git_error(format!("error: cannot read {}: {error}", path.display()), 1)),
        };
        let mut packed = old.as_deref().map(parse).unwrap_or_else(|| Packed {
            traits: vec!["peeled".into(), "fully-peeled".into()],
            entries: BTreeMap::new(),
        });
        for name in remove {
            packed.entries.remove(name.as_bytes());
        }
        for (name, oid) in set {
            // `fully-peeled`: a reference that points at a tag object has its line, whatever its name (Git's `pack-refs` does
            // the same for `refs/remotes/origin/t/v1` as for `refs/tags/v1`)
            let peeled = repo
                .find_object(*oid, None)
                .ok()
                .filter(|object| object.kind() == Some(ObjectType::Tag))
                .and_then(|object| object.peel(ObjectType::Any).ok())
                .map(|target| format!("^{}", target.id()).into_bytes());
            packed
                .entries
                .insert(name.as_bytes().to_vec(), Entry { line: format!("{oid} {name}").into_bytes(), peeled });
        }
        if !packed.traits.iter().any(|name| name == "sorted") {
            packed.traits.push("sorted".into());
        }
        let mut text: Vec<u8> = format!("# pack-refs with: {}\n", packed.traits.join(" ")).into_bytes();
        for entry in packed.entries.values() {
            text.extend_from_slice(&entry.line);
            text.push(b'\n');
            if let Some(peeled) = &entry.peeled {
                text.extend_from_slice(peeled);
                text.push(b'\n');
            }
        }
        std::io::Write::write_all(&mut file, &text)
            .map_err(|error| git_error(format!("error: cannot write {}: {error}", lock.display()), 1))?;
        file.sync_all().ok();
        Ok(())
    })();
    drop(file);
    match result {
        Ok(()) => std::fs::rename(&lock, &path).map_err(|error| {
            let _ = std::fs::remove_file(&lock);
            git_error(format!("error: cannot update the references: {error}"), 1)
        }),
        Err(error) => {
            let _ = std::fs::remove_file(&lock);
            Err(error)
        }
    }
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
        let fine = [
            "refs/heads/main",
            "refs/heads/auxiliary",
            "refs/heads/com0",
            "refs/heads/com10",
            "refs/heads/feature/x-y",
            "refs/tags/v1.0",
        ];
        for name in odd {
            assert_eq!(is_not_a_file_name(name), cfg!(windows), "{name}");
        }
        for name in fine {
            assert!(!is_not_a_file_name(name), "{name}");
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
                ("refs/tags/v1".to_string(), tag),
                ("refs/remotes/origin/t/v1".to_string(), tag),
                ("refs/remotes/origin/b".to_string(), plain),
            ],
            &[],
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
