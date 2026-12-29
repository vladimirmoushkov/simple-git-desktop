//! The mailmap (gitmailmap(5)): which name and address a commit's author is shown with, as Git maps them. libgit2's
//! reading differs from Git's (addresses in capitals, lines that replace only one part), so it is read here. The twin
//! `the_mailmap_maps_as_git_maps_it` has every form of a line.

use crate::{Cancel, Git};
use git2::{Config, ObjectType, Repository};
use std::collections::HashMap;
use std::path::Path;

/// A mailmap above this size is not read.
const LIMIT: u64 = 8 * 1024 * 1024;

/// A name and an address that a line puts in place of others.
type Replacement = (Option<Vec<u8>>, Option<Vec<u8>>);

#[derive(Default)]
struct Entry {
    name: Option<Vec<u8>>,
    email: Option<Vec<u8>>,
    /// By the old name in small letters: these replace the two above for that name.
    named: HashMap<Vec<u8>, Replacement>,
}

#[derive(Default)]
pub(super) struct Mailmap {
    /// By the old address in small letters.
    entries: HashMap<Vec<u8>, Entry>,
}

/// The text before the first `<`, what is between the brackets, and the rest.
fn pair(text: &[u8]) -> Option<(&[u8], &[u8], &[u8])> {
    let open = text.iter().position(|byte| *byte == b'<')?;
    let close = open + 1 + text[open + 1..].iter().position(|byte| *byte == b'>')?;
    Some((text[..open].trim_ascii(), &text[open + 1..close], &text[close + 1..]))
}

fn some(text: &[u8]) -> Option<Vec<u8>> {
    (!text.is_empty()).then(|| text.to_vec())
}

impl Mailmap {
    /// Adds the lines of one source; a later line wins over an earlier one.
    pub(super) fn add(&mut self, text: &[u8]) {
        for line in text.split(|byte| *byte == b'\n') {
            let line = line.split(|byte| *byte == 0).next().unwrap_or_default();
            if line.starts_with(b"#") {
                continue;
            }
            let Some((name, email, rest)) = pair(line) else { continue };
            if email.is_empty() {
                continue;
            }
            match pair(rest) {
                // `Name <address>`: the name of whoever has the address
                None => {
                    if name.is_empty() {
                        continue;
                    }
                    let entry = self.entries.entry(email.to_ascii_lowercase()).or_default();
                    entry.name = Some(name.to_vec());
                }
                // `[Name] <new> [OldName] <old>`
                Some((old_name, old_email, _)) => {
                    let entry = self.entries.entry(old_email.to_ascii_lowercase()).or_default();
                    if old_name.is_empty() {
                        entry.name = some(name).or(entry.name.take());
                        entry.email = Some(email.to_vec());
                    } else {
                        // (a later line for the same name and address replaces the whole of the earlier one)
                        entry.named.insert(old_name.to_ascii_lowercase(), (some(name), Some(email.to_vec())));
                    }
                }
            }
        }
    }

    /// The name and address that stand for these.
    pub(super) fn map<'a>(&'a self, name: &'a [u8], email: &'a [u8]) -> (&'a [u8], &'a [u8]) {
        let Some(entry) = self.entries.get(&email.to_ascii_lowercase()) else { return (name, email) };
        let (new_name, new_email) = match entry.named.get(&name.to_ascii_lowercase()) {
            Some((name, email)) => (name, email),
            None => (&entry.name, &entry.email),
        };
        (new_name.as_deref().unwrap_or(name), new_email.as_deref().unwrap_or(email))
    }

    /// The mailmap of the repository: the working folder's `.mailmap`, then `mailmap.blob`, then `mailmap.file`. A
    /// source that is not there or cannot be read adds nothing, as in Git.
    pub(super) fn read(
        git: &Git,
        repo: &Repository,
        config: &Config,
        worktree: Option<&Path>,
        cancel: &Cancel,
    ) -> Mailmap {
        let mut mailmap = Mailmap::default();
        let top = worktree.unwrap_or_else(|| repo.path());
        // (a link in the folder is not followed)
        if let Some(worktree) = worktree {
            let file = worktree.join(".mailmap");
            if std::fs::symlink_metadata(&file).is_ok_and(|found| found.is_file()) {
                mailmap.add_file(&file);
            }
        }
        if cancel.is_cancelled() {
            return mailmap;
        }
        let setting = |name: &str| crate::config_value::text(config, name).ok().flatten();
        let blob = setting("mailmap.blob").or_else(|| worktree.is_none().then(|| "HEAD:.mailmap".to_string()));
        if let Some(object) = blob.and_then(|blob| repo.revparse_single(&blob).ok())
            && object.kind() == Some(ObjectType::Blob)
            && repo.odb().and_then(|odb| odb.read_header(object.id())).is_ok_and(|(size, _)| size as u64 <= LIMIT)
            && let Some(blob) = object.as_blob()
        {
            mailmap.add(blob.content());
        }
        if let Some(file) = setting("mailmap.file").filter(|file| !file.is_empty())
            && let Some(path) = super::settings::path_of(git, &file, top)
        {
            mailmap.add_file(&path);
        }
        mailmap
    }

    fn add_file(&mut self, path: &Path) {
        let Ok(file) = crate::plain_file::open(path) else { return };
        let mut bytes = Vec::new();
        if std::io::Read::read_to_end(&mut std::io::Read::take(file, LIMIT + 1), &mut bytes).is_ok()
            && bytes.len() as u64 <= LIMIT
        {
            self.add(&bytes);
        }
    }
}
