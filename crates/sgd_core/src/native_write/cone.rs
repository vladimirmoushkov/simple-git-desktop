//! The pattern file of a sparse checkout in cone mode, read as a tree of folders. git-sparse-checkout's documentation has
//! two forms of lines for a folder, `/a/b/` for all of it and `!/a/b/*/` after that for its own files only; what else Git
//! accepts, and when it goes back to reading the file line by line as a `.gitignore`, was seen in runs of `git
//! sparse-checkout check-rules`. The twins are in tests/native_staging/sparse.rs.

use std::borrow::Cow;
use std::collections::HashMap;

/// A folder that a line names, or one on the way to it (of which nothing is asked).
#[derive(Default)]
struct Folder {
    /// How many lines ask for all of it and were not taken back: with `/a/` twice, one `!/a/*/` changes nothing for Git.
    whole: usize,
    /// A line took one of those back. What is left when it was the last are the folder's own files.
    is_narrowed: bool,
    folders: HashMap<Box<[u8]>, Folder>,
}

#[derive(Default)]
pub(crate) struct Cone {
    /// `/*` without a `!/*/` after it.
    everything: bool,
    /// `core.ignoreCase`; names are then kept in small letters.
    fold: bool,
    top: Folder,
}

/// A line that has one of the forms of cone mode.
enum Line {
    /// `/*`, or `!/*/` with false.
    Everything(bool),
    Whole(Vec<u8>),
    OwnFiles(Vec<u8>),
}

impl Cone {
    /// None when a line has another form: Git then reads the whole file as it reads a `.gitignore`. An error for what Git
    /// itself has no defined answer to.
    pub(super) fn parse(bytes: &[u8], fold: bool) -> Result<Option<Cone>, String> {
        let mut cone = Cone { fold, ..Cone::default() };
        for line in crate::ignore_lines::pattern_lines(bytes) {
            if ends_in_a_lone_backslash(line) {
                return Err("has a line that ends in a backslash".to_string());
            }
            let fits = match Line::read(line) {
                Some(Line::Everything(everything)) => {
                    cone.everything = everything;
                    true
                }
                // (what was narrowed cannot be widened again)
                Some(Line::Whole(path)) => {
                    let folder = cone.folder(&path);
                    folder.whole += 1;
                    !folder.is_narrowed
                }
                Some(Line::OwnFiles(path)) => {
                    let folder = cone.folder(&path);
                    folder.is_narrowed = true;
                    folder.whole.checked_sub(1).map(|left| folder.whole = left).is_some()
                }
                None => false,
            };
            if !fits {
                return Ok(None);
            }
        }
        Ok(Some(cone))
    }

    fn folder(&mut self, path: &[u8]) -> &mut Folder {
        let path = folded(path, self.fold);
        path.split(|c| *c == b'/').fold(&mut self.top, |above, name| above.folders.entry(name.into()).or_default())
    }

    /// Whether `path` is in the checkout; one with a `/` at its end is a folder, asked about as a file without a name in it.
    pub(super) fn contains(&self, path: &[u8]) -> bool {
        let Some(end) = path.iter().rposition(|c| *c == b'/').filter(|_| !self.everything) else {
            return true; // (the files of the top folder are always there)
        };
        let folders = folded(&path[..end], self.fold);
        let mut folder = &self.top;
        for name in folders.split(|c| *c == b'/') {
            match folder.folders.get(name) {
                Some(next) if next.whole > 0 => return true,
                Some(next) => folder = next,
                None => return false,
            }
        }
        folder.is_narrowed
    }
}

/// Git compares without regard to case in ASCII only.
fn folded(path: &[u8], fold: bool) -> Cow<'_, [u8]> {
    if fold && path.iter().any(u8::is_ascii_uppercase) {
        Cow::Owned(path.to_ascii_lowercase())
    } else {
        Cow::Borrowed(path)
    }
}

impl Line {
    fn read(line: &[u8]) -> Option<Line> {
        match line {
            b"/*" => return Some(Line::Everything(true)),
            b"!/*/" => return Some(Line::Everything(false)),
            // a folder of that name; anywhere else a star needs its backslash
            b"/*/" => return Some(Line::Whole(b"*".to_vec())),
            _ => {}
        }
        if let Some(narrowed) = line.strip_prefix(b"!") {
            let path = narrowed.strip_prefix(b"/")?.strip_suffix(b"/*/")?;
            return Some(Line::OwnFiles(unescaped(path)?));
        }
        let path = line.strip_prefix(b"/")?.strip_suffix(b"/")?;
        // Git takes `/a/\*/` for all of `a`, not for a folder named `*` in it
        let path = path.strip_suffix(br"/\*").filter(|above| !above.is_empty()).unwrap_or(path);
        Some(Line::Whole(unescaped(path)?))
    }
}

/// The name behind the backslashes; None for a pattern that could match several names, for a backslash Git would not have
/// written, and for no name.
fn unescaped(pattern: &[u8]) -> Option<Vec<u8>> {
    let mut name = Vec::with_capacity(pattern.len());
    let mut bytes = pattern.iter();
    while let Some(byte) = bytes.next() {
        name.push(match byte {
            b'\\' => *bytes.next().filter(|next| br"*?[\".contains(next))?,
            b'*' | b'?' | b'[' => return None,
            plain => *plain,
        });
    }
    (!name.is_empty()).then_some(name)
}

/// (Before the `/` at the end too, which Git takes off first.)
fn ends_in_a_lone_backslash(line: &[u8]) -> bool {
    line.strip_suffix(b"/").unwrap_or(line).iter().rev().take_while(|c| **c == b'\\').count() % 2 == 1
}
