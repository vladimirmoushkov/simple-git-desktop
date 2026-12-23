//! What the references of a repository are now, read once for a whole fetch, as Git's fetch does (`fetch.c`,
//! `get_ref_map`: one walk over all references into a table). libgit2 looks a reference up by opening its file and then
//! searching `packed-refs`, which for thousands of references that are where they should be is most of a fetch.
//!
//! The answer is exactly libgit2's: only a name that surely has no loose file is answered from `packed-refs` here, any
//! other one is asked of libgit2. The loose names are listed before `packed-refs` is read, because `git pack-refs` writes
//! that file before it removes the loose ones. What this module does not understand (a link among the folders, a
//! `packed-refs` that is not as Git writes it, reftables) makes it ask libgit2 for every name.

use crate::object_id::Format;
use crate::ref_store::has_tables;
use git2::{Oid, ReferenceType, Repository};
use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::path::Path;

pub(crate) struct Current<'a> {
    repo: &'a Repository,
    /// `None`: every name is asked of libgit2.
    listed: Option<Listed>,
}

struct Listed {
    folds: bool,
    /// The names of the loose files, folded to small letters where the file system does not tell capitals apart.
    loose: HashSet<String>,
    packed: HashMap<String, Oid>,
    /// Every folder the names above are in, folded as `loose` is; made when it is asked for.
    folders: OnceCell<HashSet<String>>,
}

impl<'a> Current<'a> {
    pub fn read(repo: &'a Repository) -> Current<'a> {
        Current { repo, listed: list(repo) }
    }

    pub fn has_tables(&self) -> bool {
        has_tables(self.repo.commondir())
    }

    /// The object the reference `name` leads to; `None` when there is no such reference, or none that can be read.
    pub fn id(&self, name: &str) -> Option<Oid> {
        match &self.listed {
            Some(listed) if listed.has_no_file(name) => listed.packed.get(name).copied(),
            _ => self.repo.refname_to_id(name).ok(),
        }
    }

    /// Whether there is a reference `name`, wherever it leads.
    pub fn has(&self, name: &str) -> bool {
        match &self.listed {
            Some(listed) if listed.has_no_file(name) => listed.packed.contains_key(name),
            _ => self.repo.find_reference(name).is_ok(),
        }
    }

    /// What keeps a reference `name` from being written: a reference with the name of one of its folders, or, for a new one,
    /// references in a folder of its name. Git looks for them in `packed-refs` as well (`refs_verify_refnames_available`),
    /// where no file is in the way. (Reftables: their own writer looks.)
    pub fn in_the_way(&self, name: &str) -> Option<String> {
        if self.has_tables() {
            return None;
        }
        let above = name.match_indices('/').skip(1).map(|(at, _)| &name[..at]).find(|folder| self.has(folder));
        if above.is_some() {
            return above.map(str::to_string);
        }
        let below = self.id(name).is_none()
            && match &self.listed {
                Some(listed) => {
                    let name = if listed.folds { name.to_lowercase() } else { name.to_string() };
                    listed.folders.get_or_init(|| listed.folders()).contains(&name)
                }
                None => self
                    .repo
                    .references_glob(&format!("{name}/*"))
                    .is_ok_and(|mut references| references.next().is_some()),
            };
        below.then(|| format!("{name}/"))
    }

    /// Whether the reference `name` is a symbolic one, wherever it leads.
    pub fn is_symbolic(&self, name: &str) -> bool {
        match &self.listed {
            // (`packed-refs` holds none)
            Some(listed) if listed.has_no_file(name) => false,
            _ => self.repo.find_reference(name).is_ok_and(|found| found.kind() == Some(ReferenceType::Symbolic)),
        }
    }
}

impl Listed {
    fn folders(&self) -> HashSet<String> {
        let mut folders = HashSet::new();
        let mut add = |name: &str| {
            for (at, _) in name.rmatch_indices('/') {
                // (what is above a folder that is there is there, too)
                if folders.contains(&name[..at]) {
                    break;
                }
                folders.insert(name[..at].to_string());
            }
        };
        self.loose.iter().for_each(|name| add(name));
        for name in self.packed.keys() {
            if self.folds { add(&name.to_lowercase()) } else { add(name) }
        }
        folders
    }

    fn has_no_file(&self, name: &str) -> bool {
        // (references each worktree has of its own are in another folder)
        let shared = name.starts_with("refs/")
            && !["refs/bisect/", "refs/worktree/", "refs/rewritten/"].iter().any(|own| name.starts_with(own));
        // such a file system may also spell a letter in more than one way
        let plain = !self.folds || name.is_ascii();
        shared
            && plain
            && !if self.folds { self.loose.contains(&name.to_lowercase()) } else { self.loose.contains(name) }
    }
}

fn list(repo: &Repository) -> Option<Listed> {
    let common = repo.commondir();
    if has_tables(common) {
        return None;
    }
    let folds = crate::network_packed::ignores_case(repo) || cfg!(any(windows, target_os = "macos"));
    let mut loose = HashSet::new();
    walk(&common.join("refs"), "refs", folds, &mut loose)?;
    let packed = match std::fs::read(common.join("packed-refs")) {
        Ok(bytes) => packed(&bytes, Format::of(repo).ok()?)?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => HashMap::new(),
        Err(_) => return None,
    };
    Some(Listed { folds, loose, packed, folders: OnceCell::new() })
}

/// Adds the names of the files below `folder`. `None` when something is there that is neither a folder nor a file.
fn walk(folder: &Path, prefix: &str, folds: bool, loose: &mut HashSet<String>) -> Option<()> {
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        // (somebody else removed the empty folder meanwhile)
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Some(()),
        Err(_) => return None,
    };
    for entry in entries {
        let entry = entry.ok()?;
        let kind = entry.file_type().ok()?;
        // a name that is not text is no name anybody asks for here
        let Some(name) = entry.file_name().to_str().map(|name| format!("{prefix}/{name}")) else { continue };
        if kind.is_dir() {
            walk(&entry.path(), &name, folds, loose)?;
        } else if kind.is_file() {
            loose.insert(if folds { name.to_lowercase() } else { name });
        } else {
            return None;
        }
    }
    Some(())
}

/// The references in the text of `packed-refs`. `None` when a line is not as Git writes it.
fn packed(bytes: &[u8], ids: Format) -> Option<HashMap<String, Oid>> {
    let mut found = HashMap::with_capacity(bytes.len() / (ids.hex_len() + 24));
    if !bytes.is_empty() && !bytes.ends_with(b"\n") {
        return None;
    }
    for line in bytes.split(|byte| *byte == b'\n').filter(|line| !line.is_empty()) {
        if matches!(line[0], b'#' | b'^') {
            continue;
        }
        let (id, name) = line.split_at_checked(ids.hex_len())?;
        let name = name.strip_prefix(b" ")?;
        if name.ends_with(b"\r") {
            return None;
        }
        let id = ids.parse(std::str::from_utf8(id).ok()?).ok()?;
        // (a name that is not text: as above)
        if let Ok(name) = std::str::from_utf8(name)
            && found.insert(name.to_string(), id).is_some()
        {
            return None;
        }
    }
    Some(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every name is answered as libgit2 answers it, and from the list where that is the point.
    #[test]
    fn a_reference_is_what_libgit2_says_it_is() {
        let root = std::env::temp_dir().join(format!("simplegit-current-{}", crate::revisions::unique_name()));
        let repo = Repository::init(&root).unwrap();
        let common = repo.commondir().to_path_buf();
        let (a, b) = (repo.blob(b"a").unwrap(), repo.blob(b"b").unwrap());
        let loose = |name: &str, text: String| {
            let path = common.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        let names = [
            "refs/remotes/o/packed",
            "refs/remotes/o/both",
            "refs/remotes/o/broken",
            "refs/remotes/o/loose",
            "refs/remotes/o/HEAD",
            "refs/remotes/o/nowhere",
            "refs/remotes/o/missing",
            "refs/remotes/o",
            "refs/remotes/o/packed/below",
            "refs/remotes/o/PACKED",
            "refs/remotes/o/caf\u{e9}",
            "refs/tags/v1",
            "refs/bisect/bad",
            "HEAD",
        ];
        loose("refs/remotes/o/both", format!("{b}\n"));
        loose("refs/remotes/o/broken", "no id\n".into());
        loose("refs/remotes/o/loose", format!("{b}\n"));
        loose("refs/remotes/o/HEAD", "ref: refs/remotes/o/packed\n".into());
        loose("refs/remotes/o/nowhere", "ref: refs/remotes/o/gone\n".into());
        loose("refs/bisect/bad", format!("{b}\n"));
        let mut lines: Vec<String> = ["both", "broken", "caf\u{e9}", "packed"]
            .iter()
            .map(|name| format!("{a} refs/remotes/o/{name}\n"))
            .chain([format!("{a} refs/tags/v1\n^{b}\n")])
            .collect();
        lines.insert(0, "# pack-refs with: peeled fully-peeled sorted \n".into());
        let text = lines.concat();
        let same = |what: &str, listed: bool| {
            // (another handle: libgit2 keeps `packed-refs` in memory)
            let repo = Repository::open(&root).unwrap();
            let current = Current::read(&repo);
            assert_eq!(current.listed.is_some(), listed, "{what}");
            for name in names {
                assert_eq!(current.id(name), repo.refname_to_id(name).ok(), "{what}: {name}");
                assert_eq!(current.has(name), repo.find_reference(name).is_ok(), "{what}: {name}");
                let symbolic = ["refs/remotes/o/HEAD", "refs/remotes/o/nowhere", "HEAD"].contains(&name);
                assert_eq!(current.is_symbolic(name), symbolic, "{what}: {name}");
            }
            current.id("refs/remotes/o/packed")
        };
        assert_eq!(same("no packed-refs", true), None);
        std::fs::write(common.join("packed-refs"), &text).unwrap();
        assert_eq!(same("as Git writes it", true), Some(a));
        std::fs::write(common.join("packed-refs"), text.replace('\n', "\r\n")).unwrap();
        same("other line breaks", false);
        std::fs::write(common.join("packed-refs"), format!("{text}nothing Git knows\n")).unwrap();
        same("a line that is no reference", false);
        std::fs::write(common.join("packed-refs"), &text).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(common.join("refs/remotes/o"), common.join("refs/remotes/link")).unwrap();
            assert_eq!(same("a link among the folders", false), Some(a));
            assert_eq!(Current::read(&repo).id("refs/remotes/link/loose"), Some(b));
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
