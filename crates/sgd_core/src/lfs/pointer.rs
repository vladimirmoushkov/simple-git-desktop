//! The pointer that Git holds in place of a file's content.
//!
//! [`decode`] says what git-lfs takes for a pointer, which is more than what it writes: its clean filter passes such
//! text through as it is, and its pre-push hook looks for the object it names. The rules were measured with git-lfs
//! 3.0.2 (`tests/native_lfs.rs` asks it again), the odd ones included: `ext-` lines may stand anywhere before the size,
//! an empty line is passed over and a line of blanks is not, and text of exactly 1024 bytes is no pointer.

use sha2::{Digest, Sha256};

/// Text of this many bytes or more is content, whatever it says.
pub(crate) const LIMIT: usize = 1024;

/// No pointer is shorter: the shortest version line, an oid and a size of one digit.
pub(crate) const SHORTEST: usize = "version http://git-media.io/v/2\noid sha256:\nsize 1".len() + 64;

const VERSION: &str = "https://git-lfs.github.com/spec/v1";
const OLD_VERSIONS: [&str; 2] = ["https://hawser.github.com/spec/v1", "http://git-media.io/v/2"];

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Pointer {
    /// The SHA-256 of the content: 64 digits, lower case. Safe as a file name.
    pub oid: String,
    pub size: u64,
    /// The pointer names extensions (programs of the person who made it).
    pub extended: bool,
}

/// The text git-lfs writes for a content.
pub(crate) fn text(oid: &str, size: u64) -> String {
    format!("version {VERSION}\noid sha256:{oid}\nsize {size}\n")
}

/// What git-lfs's clean filter makes of a content held in memory: a pointer and an empty file stay as they are.
pub(crate) fn clean(content: Vec<u8>) -> Vec<u8> {
    if content.is_empty() || decode(&content).is_some() {
        return content;
    }
    text(&hex(&Sha256::digest(&content)), content.len() as u64).into_bytes()
}

pub(crate) fn hex(digest: &[u8]) -> String {
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The pointer `bytes` are, as git-lfs reads them. None: they are content.
pub(crate) fn decode(bytes: &[u8]) -> Option<Pointer> {
    if bytes.len() >= LIMIT {
        return None;
    }
    let mut expected = ["version", "oid", "size"].into_iter().peekable();
    let (mut oid, mut size) = (None, None);
    let mut extensions: Vec<&[u8]> = Vec::new();
    for line in trimmed(bytes).split(|byte| *byte == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() {
            continue;
        }
        let at = line.iter().position(|byte| *byte == b' ')?;
        let (key, value) = (&line[..at], &line[at + 1..]);
        // (after the size nothing may follow)
        let next = *expected.peek()?;
        if key != next.as_bytes() {
            digest(value)?;
            let priority = extension_priority(key)?;
            if extensions.iter().any(|known| *known != key && extension_priority(known) == Some(priority)) {
                return None;
            }
            extensions.push(key);
            continue;
        }
        expected.next();
        match next {
            "version" => {
                let value = std::str::from_utf8(value).ok()?;
                if value != VERSION && !OLD_VERSIONS.contains(&value) {
                    return None;
                }
            }
            "oid" => oid = Some(digest(value)?),
            _ => size = Some(u64::try_from(std::str::from_utf8(value).ok()?.parse::<i64>().ok()?).ok()?),
        }
    }
    Some(Pointer { oid: oid?, size: size?, extended: !extensions.is_empty() })
}

/// `sha256:` and 64 digits in lower case.
fn digest(value: &[u8]) -> Option<String> {
    let digits = value.strip_prefix(b"sha256:")?;
    // id-lint: an LFS digest
    let fits = digits.len() == 64 && digits.iter().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b));
    if fits { std::str::from_utf8(digits).ok().map(str::to_string) } else { None }
}

/// The one digit of `ext-<digit>-<name>`. What follows the first character of the name is not looked at.
fn extension_priority(key: &[u8]) -> Option<u8> {
    match key.strip_prefix(b"ext-")? {
        [priority, b'-', first, ..]
            if priority.is_ascii_digit() && (first.is_ascii_alphanumeric() || *first == b'_') =>
        {
            Some(*priority)
        }
        _ => None,
    }
}

/// Without the blanks at both ends (those of Unicode; bytes that are no text are none).
fn trimmed(bytes: &[u8]) -> &[u8] {
    let blank = |bytes: &[u8]| {
        std::str::from_utf8(bytes).is_ok_and(|text| {
            let mut letters = text.chars();
            letters.next().is_some_and(char::is_whitespace) && letters.next().is_none()
        })
    };
    let mut rest = bytes;
    while let Some(length) = (1..=rest.len().min(3)).find(|length| blank(&rest[..*length])) {
        rest = &rest[length..];
    }
    while let Some(length) = (1..=rest.len().min(3)).find(|length| blank(&rest[rest.len() - *length..])) {
        rest = &rest[..rest.len() - length];
    }
    rest
}

#[cfg(test)]
#[path = "pointer_tests.rs"]
mod tests;
