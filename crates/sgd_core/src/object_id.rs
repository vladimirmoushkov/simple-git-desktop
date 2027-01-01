//! Object ids of both lengths: SHA-1 (20 bytes, 40 digits) and SHA-256 (32 bytes, 64 digits). This is the only product
//! code that knows the two widths and the only one that calls git2's functions that would pick one silently: everything
//! else asks the repository's [`Format`]. `tests/object_id_lint.rs` keeps it so.
//!
//! An id that is there but has the wrong length is an error here, never "absent" and never filled up: libgit2 takes a
//! short text and pads it with zeros. A zero id comes from the format too, because in libgit2 2.0 the zero of one kind is
//! not equal to the zero of the other.

use git2::{Index, ObjectFormat, ObjectType, Odb, Oid, Repository};
use std::collections::HashSet;
use std::ops::Deref;
use std::path::Path;

/// How a repository names its objects. Our own type, because git2's `ObjectFormat` may grow values we do not know.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Format {
    Sha1,
    Sha256,
}

/// The `config` of the common folder of the repository with this Git folder, the only file Git takes an extension from, for
/// [`extension_in`]. It is empty when no extension can be there: when the file has neither the word `extensions` nor
/// `include`, in any capitals. Then the file is only read; to parse the sections of 2,000 branches takes some milliseconds,
/// and each write asks. What else is wrong in the file, the opening of the repository says.
///
/// One that is there and cannot be read is an error: libgit2 passes over it, and Git stops.
/// (`tests::the_words_find_every_extension`; `config.worktree` counts for no extension, as with Git.)
pub(crate) fn own_extensions(git_directory: &Path) -> Result<git2::Config, git2::Error> {
    let common = match crate::held_file::read(git_directory.join("commondir")) {
        Ok(bytes) => {
            let end = bytes.iter().rposition(|byte| !matches!(byte, b'\n' | b'\r')).map_or(0, |last| last + 1);
            let path = crate::paths::from_bytes(&bytes[..end]);
            git_directory.join(path.ok_or_else(|| git2::Error::from_str("commondir is no path on this system"))?)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => git_directory.to_path_buf(),
        Err(error) => return Err(git2::Error::from_str(&format!("commondir cannot be read ({error})"))),
    };
    let file = common.join("config");
    let text = match crate::held_file::read(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return git2::Config::new(),
        Err(error) => return Err(git2::Error::from_str(&format!("config cannot be read ({error})"))),
    };
    if !has_word(&text, b"extensions") && !has_word(&text, b"include") {
        return git2::Config::new();
    }
    #[cfg(test)]
    CONFIGURATIONS_PARSED.set(CONFIGURATIONS_PARSED.get() + 1);
    git2::Config::open(&file)
}

#[cfg(test)]
thread_local! {
    /// How often this thread parsed a `config` for its extensions.
    static CONFIGURATIONS_PARSED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The id in `bytes` that whoever cut them out took for one, by the repository's format: as long as an id of either format.
pub(crate) fn of_cut_out(bytes: &[u8]) -> Option<Oid> {
    let format = [Format::Sha1, Format::Sha256].into_iter().find(|format| format.raw_len() == bytes.len())?;
    format.id_of(bytes).ok()
}

/// Whether `text` begins with the digits of an id, of either format: the shorter one's digits are enough.
pub(crate) fn begins_with_an_id(text: &[u8]) -> bool {
    text.get(..Format::Sha1.hex_len()).is_some_and(|digits| digits.iter().all(u8::is_ascii_hexdigit))
}

/// Whether the text of a configuration file has this word (in small letters) somewhere, in any capitals. Then the file has to
/// be parsed: the word can also be in a comment or in a value.
pub(crate) fn has_word(text: &[u8], word: &[u8]) -> bool {
    text.windows(word.len()).any(|part| part[0] | 0x20 == word[0] && part.eq_ignore_ascii_case(word))
}

/// The value of `extensions.<name>` in a repository's [`own_extensions`], as Git takes it: such an extension counts from
/// `core.repositoryformatversion` 1 on, stops Git with 0, and is not looked at without a version.
pub(crate) fn extension_in(own: &Result<git2::Config, git2::Error>, name: &str) -> Result<Option<String>, git2::Error> {
    let own = match own {
        Ok(own) => own,
        Err(error) if error.code() == git2::ErrorCode::NotFound => return Ok(None), // no such file
        Err(error) => return Err(git2::Error::new(error.code(), error.class(), error.message())),
    };
    fn known<T>(value: Result<T, git2::Error>) -> Result<Option<T>, git2::Error> {
        match value {
            Err(error) if error.code() == git2::ErrorCode::NotFound => Ok(None),
            value => value.map(Some),
        }
    }
    let version = known(own.get_i32("core.repositoryformatversion"))?;
    let value = match known(own.get_entry(&format!("extensions.{name}")))? {
        Some(entry) if !entry.has_value() => {
            // (with every version, also with none)
            return Err(git2::Error::from_str(&format!("missing value for 'extensions.{name}'")));
        }
        Some(entry) => Some(entry.value()?.to_string()),
        None => None,
    };
    match (version, value) {
        (None, _) | (_, None) => Ok(None),
        (Some(0), Some(_)) => {
            Err(git2::Error::from_str(&format!("repo version is 0, but v1-only extension found: {name}")))
        }
        (Some(_), value) => Ok(value),
    }
}

/// What is wrong when an included file says another format than the repository's own `config`. Git takes the format from no
/// included file, but libgit2 does: it would read ids of the wrong length, or look for the references in the wrong place.
/// (`tests/native_included_format.rs`)
pub(crate) fn format_from_an_include(own: &git2::Config) -> Result<Option<String>, git2::Error> {
    const NAMES: [&str; 3] = ["core.repositoryformatversion", "extensions.objectformat", "extensions.refstorage"];
    // (no version is the version 0)
    let mut read = [Some(b"0".to_vec()), None, None];
    let mut meant = read.clone();
    let mut files = [const { None }; 3];
    // (one pass over all entries: a pattern for each name made the open of a repository with many branches a third slower)
    own.entries(None)?.for_each(|entry| {
        let Some(at) = NAMES.iter().position(|name| name.as_bytes() == entry.name_bytes()) else { return };
        let value = Some(if entry.has_value() { entry.value_bytes().to_vec() } else { Vec::new() });
        if entry.include_depth() == 0 {
            meant[at] = value.clone();
        }
        read[at] = value;
        files[at] = crate::config_value::file_of(entry);
    })?;
    let Some(at) = (0..NAMES.len()).find(|&at| read[at] != meant[at]) else { return Ok(None) };
    Ok(Some(format!(
        "{} is set in {}, a file that the repository's config includes. Git does not take this setting from an included file: \
         remove the line there",
        NAMES[at],
        files[at].as_deref().unwrap_or("another file")
    )))
}

/// Room for a raw id of any format.
pub(crate) const LONGEST_RAW: usize = Format::Sha256.raw_len();

impl Format {
    /// The repository's format. A kind that is not known here is an error, not SHA-1.
    pub fn of(repo: &Repository) -> Result<Format, git2::Error> {
        match repo.object_format() {
            ObjectFormat::Sha1 => Ok(Format::Sha1),
            ObjectFormat::Sha256 => Ok(Format::Sha256),
            other => Err(git2::Error::from_str(&format!("the object format '{other}' is not known"))),
        }
    }

    /// The format an id carries.
    pub fn of_id(id: Oid) -> Format {
        if id.as_bytes().len() == Format::Sha256.raw_len() { Format::Sha256 } else { Format::Sha1 }
    }

    /// The length of a raw id.
    pub const fn raw_len(self) -> usize {
        match self {
            Format::Sha1 => 20,
            Format::Sha256 => 32,
        }
    }

    /// The length of an id in hexadecimal digits.
    pub const fn hex_len(self) -> usize {
        self.raw_len() * 2
    }

    /// The length of a loose object's file name: its folder has the first two digits.
    pub const fn loose_name_len(self) -> usize {
        self.hex_len() - 2
    }

    /// The byte that names the hash in a multi-pack index (and in a commit-graph).
    pub const fn file_hash_id(self) -> u8 {
        match self {
            Format::Sha1 => 1,
            Format::Sha256 => 2,
        }
    }

    /// Whether `text` is a whole id in the digits Git writes (lower case).
    pub fn is_written_id(self, text: &str) -> bool {
        text.len() == self.hex_len() && text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    }

    /// The id written as `text`: exactly [`Format::hex_len`] hexadecimal digits, nothing around them.
    pub fn parse(self, text: &str) -> Result<Oid, git2::Error> {
        if text.len() != self.hex_len() {
            return Err(git2::Error::from_str(&format!(
                "'{text}' is not an object id: it has {} characters instead of {}",
                text.chars().count(),
                self.hex_len()
            )));
        }
        Oid::from_str_ext(text, self.to_git2())
    }

    /// The two ids at the start of a reflog line (`<old> <new> ...`) and what follows the second. None when the line has
    /// another form or ids of another length.
    pub fn reflog_ids(self, line: &str) -> Option<(&str, &str, &str)> {
        let is_id = |text: &str| text.bytes().all(|byte| byte.is_ascii_hexdigit());
        let (old, rest) = line.split_at_checked(self.hex_len())?;
        let (new, rest) = rest.strip_prefix(' ')?.split_at_checked(self.hex_len())?;
        (is_id(old) && is_id(new)).then_some((old, new, rest))
    }

    /// The id stored as `bytes`: exactly [`Format::raw_len`] of them.
    pub fn id_of(self, bytes: &[u8]) -> Result<Oid, git2::Error> {
        if bytes.len() != self.raw_len() {
            return Err(git2::Error::from_str(&format!(
                "an object id has {} bytes instead of {}",
                bytes.len(),
                self.raw_len()
            )));
        }
        Oid::from_bytes(bytes)
    }

    /// The two parts an index entry's id is kept in ([`IdHead`]). None: not [`Format::raw_len`] bytes.
    pub fn split(self, raw: &[u8]) -> Option<(IdHead, Option<IdTail>)> {
        let (head, tail) = raw.split_first_chunk().filter(|_| raw.len() == self.raw_len())?;
        Some((*head, tail.try_into().ok()))
    }

    /// The id whose parts [`Format::split`] gave.
    pub fn join(self, head: &IdHead, tail: Option<&IdTail>) -> Result<Oid, git2::Error> {
        match (self, tail) {
            (Format::Sha1, _) => self.id_of(head),
            (Format::Sha256, Some(tail)) => self.id_of(&[head.as_slice(), tail.as_slice()].concat()),
            (Format::Sha256, None) => Err(git2::Error::from_str("an object id lacks its last bytes")),
        }
    }

    /// The format of a repository without opening it: `extensions.objectFormat` in its [`own_extensions`].
    pub(crate) fn named_in(own: &Result<git2::Config, git2::Error>) -> Result<Format, git2::Error> {
        match extension_in(own, "objectformat")?.as_deref() {
            Some("sha1") | None => Ok(Format::Sha1),
            Some("sha256") => Ok(Format::Sha256),
            Some(other) => Err(git2::Error::from_str(&format!("the object format '{other}' is not known"))),
        }
    }

    /// "No object" in reflogs, hook input and diffs.
    pub const fn zero(self) -> Oid {
        match self {
            Format::Sha1 => Oid::ZERO_SHA1,
            Format::Sha256 => Oid::ZERO_SHA256,
        }
    }

    pub const fn zero_hex(self) -> &'static str {
        match self {
            Format::Sha1 => "0000000000000000000000000000000000000000",
            Format::Sha256 => "0000000000000000000000000000000000000000000000000000000000000000",
        }
    }

    /// The tree without entries, which Git knows without storing it.
    pub fn empty_tree(self) -> Oid {
        let id = match self {
            Format::Sha1 => "4b825dc642cb6eb9a060e54bf8d69288fbee4904",
            Format::Sha256 => "6ef19b41225c5369f1c104d45d8d85efa9b057b53b14b4b9b939dd74decc5321",
        };
        self.parse(id).expect("the constant is an id")
    }

    /// The id `bytes` have as an object of this kind; nothing is stored.
    pub fn hash(self, kind: ObjectType, bytes: &[u8]) -> Result<Oid, git2::Error> {
        Oid::hash_object_ext(kind, bytes, self.to_git2())
    }

    /// The same for a file's content as it is on the disk. Anything but a plain file is an error, and nobody waits for it.
    pub fn hash_file(self, kind: ObjectType, path: &Path) -> Result<Oid, git2::Error> {
        let file = crate::plain_file::open(path).map_err(|error| git2::Error::from_str(&error.to_string()))?;
        self.hash_open(kind, file, path)
    }

    /// [`Format::hash_file`] of a file that is open: `path` is where it was opened.
    pub fn hash_open(self, kind: ObjectType, file: std::fs::File, path: &Path) -> Result<Oid, git2::Error> {
        let failed = |error: std::io::Error| git2::Error::from_str(&error.to_string());
        let length = file.metadata().map_err(failed)?.len();
        if length <= crate::plain_file::HELD {
            return self.hash(kind, &crate::plain_file::content(file, length).map_err(failed)?);
        }
        // (by the open file: another one can have the name by now)
        Oid::hash_file_ext(kind, crate::plain_file::name_of_open(&file, path), self.to_git2())
    }

    /// An empty index in memory.
    pub fn new_index(self) -> Result<Index, git2::Error> {
        Index::new_ext(self.to_git2())
    }

    /// An index file without its repository. The file does not say its format.
    pub fn open_index(self, path: &Path) -> Result<Index, git2::Error> {
        Index::open_ext(path, self.to_git2())
    }

    /// The store of objects in `folder`, with its alternates and without a repository. The folder does not say its format.
    pub fn open_objects(self, folder: &Path) -> Result<Odb<'static>, git2::Error> {
        Odb::open_ext(folder, self.to_git2())
    }

    /// The checksum Git puts at the end of its own files (the index).
    pub fn file_digest(self, bytes: &[u8]) -> FileDigest {
        self.file_digest_unless(bytes, &|| false).expect("nothing stops it")
    }

    /// The same, or None as soon as `stops` says so. It is asked after each megabyte.
    pub fn file_digest_unless(self, bytes: &[u8], stops: &dyn Fn() -> bool) -> Option<FileDigest> {
        fn of<D: sha1::Digest>(bytes: &[u8], stops: &dyn Fn() -> bool) -> Option<D> {
            let mut hasher = D::new();
            for part in bytes.chunks(1 << 20) {
                hasher.update(part);
                if stops() {
                    return None;
                }
            }
            Some(hasher)
        }
        let mut digest = [0u8; MAX_RAW_LEN];
        match self {
            Format::Sha1 => digest[..Format::Sha1.raw_len()]
                .copy_from_slice(&sha1::Digest::finalize(of::<sha1::Sha1>(bytes, stops)?)),
            Format::Sha256 => digest.copy_from_slice(&sha1::Digest::finalize(of::<sha2::Sha256>(bytes, stops)?)),
        }
        Some(FileDigest { bytes: digest, len: self.raw_len() })
    }

    pub(crate) const fn to_git2(self) -> ObjectFormat {
        match self {
            Format::Sha1 => ObjectFormat::Sha1,
            Format::Sha256 => ObjectFormat::Sha256,
        }
    }
}

/// The zero id written beside `id`: the other column of a reflog line or of a hook's input, always of the same kind.
pub(crate) fn zero_beside(id: Oid) -> Oid {
    Format::of_id(id).zero()
}

/// Ids of one repository, stored at their own width: git2's `Oid` has room for a SHA-256 id and is 33 bytes, a set of a
/// million SHA-1 ids would grow by a half with it. The set that is not used holds nothing.
#[derive(Default)]
pub(crate) struct IdSet {
    sha1: HashSet<IdHead>,
    sha256: HashSet<[u8; MAX_RAW_LEN]>,
}

impl IdSet {
    pub fn new() -> IdSet {
        IdSet::default()
    }

    /// Adds the id; false when it was there.
    pub fn insert(&mut self, id: Oid) -> bool {
        let raw = id.as_bytes();
        match raw.try_into() {
            Ok(short) => self.sha1.insert(short),
            Err(_) => self.sha256.insert(raw.try_into().expect("an id has one of the two lengths")),
        }
    }

    pub fn contains(&self, id: &Oid) -> bool {
        let raw = id.as_bytes();
        if raw.len() == Format::Sha1.raw_len() { self.sha1.contains(raw) } else { self.sha256.contains(raw) }
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.sha1.len() + self.sha256.len()
    }
}

/// The part of an id that an index entry holds itself: all of a SHA-1 id. An index can have a million entries, so the
/// rest of a SHA-256 id is in a table of the file ([`crate::index::IndexFile`]) that costs nothing for SHA-1.
pub(crate) type IdHead = [u8; Format::Sha1.raw_len()];
pub(crate) type IdTail = [u8; Format::Sha256.raw_len() - Format::Sha1.raw_len()];

/// The longest raw id, for a buffer that is cut to the format's own length.
pub(crate) const MAX_RAW_LEN: usize = Format::Sha256.raw_len();

/// [`Format::file_digest`]'s answer, as a slice of the format's raw length.
#[derive(PartialEq, Eq)]
pub(crate) struct FileDigest {
    bytes: [u8; MAX_RAW_LEN],
    len: usize,
}

impl Deref for FileDigest {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FORMATS: [Format; 2] = [Format::Sha1, Format::Sha256];
    /// `printf hello | git hash-object --stdin` in a repository of each format.
    const HELLO: [&str; 2] = [
        "b6fc4c620b67d95f953a5c1c1230aaab5db5a1b0",
        "8aec4e4876f854f688d0ebfc8f37598f38e5fd6903cccc850ca36591175aeb60",
    ];

    /// The format of a linked worktree is that of the common folder: one that is not known is an error, never SHA-1.
    #[test]
    fn a_commondir_that_cannot_be_read_is_an_error() {
        let root = std::env::temp_dir().join(format!("sgd-commondir-{}", std::process::id()));
        let own = root.join("own");
        std::fs::create_dir_all(&own).unwrap();
        #[cfg(unix)]
        let name = <std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(b"gr\xf6sse");
        #[cfg(not(unix))]
        let name = std::ffi::OsStr::new("gr\u{f6}sse");
        // (macOS has no file names that are not UTF-8)
        let common = root.join(if cfg!(target_os = "macos") { std::ffi::OsStr::new("common") } else { name });
        std::fs::create_dir_all(&common).unwrap();
        let config = "[core]\n\trepositoryformatversion = 1\n[extensions]\n\tobjectFormat = sha256\n";
        std::fs::write(common.join("config"), config).unwrap();
        let mut text = b"../".to_vec();
        text.extend(common.file_name().unwrap().as_encoded_bytes());
        text.push(b'\n');
        std::fs::write(own.join("commondir"), text).unwrap();
        let read = Format::named_in(&own_extensions(&own)).map_err(|error| error.message().to_string());
        std::fs::remove_file(own.join("commondir")).unwrap();
        std::fs::create_dir(own.join("commondir")).unwrap();
        let unread = Format::named_in(&own_extensions(&own)).map_err(|error| error.message().to_string());
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(read, Ok(Format::Sha256));
        assert!(unread.as_ref().is_err_and(|error| error.contains("commondir cannot be read")), "{unread:?}");
    }

    #[test]
    fn only_an_id_of_the_whole_length_is_read() {
        for (format, id) in FORMATS.into_iter().zip(HELLO) {
            assert_eq!(format.parse(id).unwrap().to_string(), id);
            assert_eq!(format.parse(&id.to_uppercase()).unwrap().to_string(), id, "upper case is read as before");
            let long = format!("{id}0");
            for bad in ["", &id[..12], &id[..id.len() - 1], &long, &format!(" {}", &id[1..]), &id.replace('b', "g")] {
                assert!(format.parse(bad).is_err(), "{format:?}: {bad:?}");
            }
            assert!(format.is_written_id(id) && !format.is_written_id(&id.to_uppercase()));
            assert!(!format.is_written_id(&id[1..]) && !format.is_written_id(&long));
        }
        assert!(Format::Sha1.parse(HELLO[1]).is_err() && Format::Sha256.parse(HELLO[0]).is_err());
    }

    #[test]
    fn a_set_keeps_ids_at_their_own_width() {
        let ids = [HELLO[0], HELLO[1]].map(|id| FORMATS[usize::from(id != HELLO[0])].parse(id).unwrap());
        let mut set = IdSet::new();
        for (at, id) in ids.into_iter().enumerate() {
            assert!(!set.contains(&id));
            assert!(set.insert(id) && !set.insert(id));
            assert!(set.contains(&id));
            assert_eq!((set.len(), set.sha1.len(), set.sha256.len()), (at + 1, 1, at));
        }
        assert!(!set.contains(&Format::Sha1.zero()) && !set.contains(&Format::Sha256.zero()));
    }

    #[test]
    fn a_reflog_line_is_split_at_the_ids_of_its_format() {
        for (at, format) in FORMATS.into_iter().enumerate() {
            let (id, zero) = (HELLO[at], format.zero_hex());
            let line = format!("{zero} {id} A U Thor <a@example.com> 1 +0000\tone");
            let rest = " A U Thor <a@example.com> 1 +0000\tone";
            assert_eq!(format.reflog_ids(&line), Some((zero, id, rest)));
            assert_eq!(FORMATS[1 - at].reflog_ids(&line), None, "the ids of the other format");
            for wrong in ["", id, &line[1..], &line.replacen(' ', "\t", 1), &line.replacen('0', "g", 1), "é"] {
                assert_eq!(format.reflog_ids(wrong), None, "{wrong}");
            }
        }
    }

    #[test]
    fn raw_ids_have_the_length_of_their_format() {
        for format in FORMATS {
            let raw = vec![7u8; format.raw_len()];
            let id = format.id_of(&raw).unwrap();
            assert_eq!(id.as_bytes(), raw);
            assert_eq!(id.to_string().len(), format.hex_len());
            assert_eq!(Format::of_id(id), format);
            assert_eq!(zero_beside(id), format.zero());
            assert!(format.id_of(&raw[1..]).is_err());
            let (head, tail) = format.split(&raw).unwrap();
            assert_eq!(tail.is_some(), format == Format::Sha256, "a SHA-1 id is whole in its entry");
            assert_eq!(format.join(&head, tail.as_ref()).unwrap(), id);
            assert!(format.split(&raw[1..]).is_none() && format.split(&[&raw[..], &[7]].concat()).is_none());
        }
        assert!(Format::Sha1.id_of(&[7; 32]).is_err() && Format::Sha256.id_of(&[7; 20]).is_err());
    }

    #[test]
    fn the_known_ids_are_those_of_the_format() {
        for format in FORMATS {
            assert!(format.zero().is_zero());
            assert_eq!(format.zero().to_string(), format.zero_hex());
            assert_eq!(format.hash(ObjectType::Tree, b"").unwrap(), format.empty_tree());
        }
        assert_ne!(Format::Sha1.zero(), Format::Sha256.zero(), "a zero of the other kind is another id");
    }

    #[test]
    fn content_is_hashed_in_the_format() {
        let file = std::env::temp_dir().join(format!("simplegit-core-tests-object-id-{}", std::process::id()));
        std::fs::write(&file, "hello").unwrap();
        for (format, id) in FORMATS.into_iter().zip(HELLO) {
            assert_eq!(format.hash(ObjectType::Blob, b"hello").unwrap().to_string(), id);
            assert_eq!(format.hash_file(ObjectType::Blob, &file).unwrap().to_string(), id);
        }
        std::fs::remove_file(&file).unwrap();
        assert_eq!(Format::Sha1.file_digest(b"abc")[..4], [0xa9, 0x99, 0x3e, 0x36]);
        assert_eq!(Format::Sha256.file_digest(b"abc")[..4], [0xba, 0x78, 0x16, 0xbf]);
        assert_eq!(Format::Sha1.file_digest(b"abc").len(), 20);
    }

    /// A file that is not parsed gives the answer it would give parsed.
    #[test]
    fn the_words_find_every_extension() {
        let top = std::env::temp_dir().join(format!("sgd-extension-words-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        std::fs::create_dir_all(&top).unwrap();
        let config = top.join("config");
        let slashes = |name: &str| top.join(name).to_string_lossy().replace('\\', "/");
        std::fs::write(top.join("more"), "[extensions]\n\tobjectFormat = sha256\n\trefStorage = reftable\n").unwrap();
        // (no file that counts: a worktree's own settings are asked for no extension)
        std::fs::write(top.join("config.worktree"), "[extensions]\n\tobjectFormat = sha256\n").unwrap();
        const ONE: &str = "[core]\n\trepositoryFormatVersion = 1\n";
        let both = "objectFormat = sha256\n\trefStorage = reftable\n";
        // the text, whether it is parsed, and whether it names SHA-256 and the tables
        let mut rows: Vec<(String, bool, bool)> = Vec::new();
        for name in ["extensions", "Extensions", "EXTENSIONS", "eXTENSIONs"] {
            rows.push((format!("{ONE}[{name}]\n\t{both}"), true, true));
            rows.push((format!("{ONE}[ {name}]\n\t{both}"), true, false));
            rows.push((format!("{ONE}[{name} \"a\"]\n\t{both}"), true, false));
            rows.push((format!("\u{feff}[{name}]\n\t{both}{ONE}"), true, true));
            rows.push((format!("{ONE}[{name}] {both}").replace('\n', "\r\n"), true, true));
        }
        for name in ["include", "Include", "includeIf \"gitdir:**\"", "INCLUDEIF \"gitdir:**\""] {
            rows.push((format!("{ONE}[{name}]\n\tpath = {}\n", slashes("more")), true, !name.contains(' ')));
            rows.push((format!("{ONE}[{name}]\n\tpath = {}\n", slashes("none")), true, false));
        }
        for text in [
            "# extensions\n",
            "; [extensions] objectFormat = sha256\n",
            "[a]\n\tb = the extensions\n",
            "[extensions]\n",
        ] {
            rows.push((format!("{ONE}{text}"), true, false));
        }
        for text in
            ["", "\u{feff}", ONE, "[core]\n\tbare = false\n[branch \"extension\"]\n\tmerge = refs/heads/includ\n"]
        {
            rows.push((text.to_string(), false, false));
        }
        rows.push((format!("{ONE}[extension]\n\tobjectFormat = sha256\n[extens]\n[ions]\n"), false, false));
        // (what stops Git and libgit2: the version 0, and a name that is not known)
        rows.push((format!("[core]\n\trepositoryFormatVersion = 0\n[extensions]\n\t{both}"), true, false));
        rows.push((format!("{ONE}[extensions]\n\tobjectFormat = sha999\n\trefStorage\n"), true, false));
        let mut wrong = Vec::new();
        let answer = |own: &Result<git2::Config, git2::Error>| {
            (
                Format::named_in(own).map_err(|error| error.message().to_string()),
                crate::ref_store::tables_named_in(own).map_err(|error| error.message().to_string()),
            )
        };
        for (text, parsed, named) in &rows {
            std::fs::write(&config, text).unwrap();
            let before = CONFIGURATIONS_PARSED.get();
            let found = answer(&own_extensions(&top));
            let was_parsed = CONFIGURATIONS_PARSED.get() > before;
            let whole = answer(&git2::Config::open(&config));
            let says = found == (Ok(Format::Sha256), Ok(true));
            if found != whole || was_parsed != *parsed || says != *named {
                wrong.push(format!("{text:?}: {found:?}, parsed {whole:?} ({was_parsed})"));
            }
        }
        // no file; and one that cannot be read, which is never "no extension"
        std::fs::remove_file(&config).unwrap();
        assert_eq!(answer(&own_extensions(&top)), (Ok(Format::Sha1), Ok(false)));
        std::fs::create_dir(&config).unwrap();
        let found = answer(&own_extensions(&top));
        assert!(found.0.is_err_and(|error| error.starts_with("config cannot be read (")) && found.1.is_err());
        std::fs::remove_dir_all(&top).unwrap();
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[test]
    fn a_repository_tells_its_format() {
        let top = std::env::temp_dir().join(format!("simplegit-core-tests-object-format-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        for format in FORMATS {
            let mut options = git2::RepositoryInitOptions::new();
            options.bare(true).object_format(format.to_git2());
            let repo = Repository::init_opts(top.join(format!("{format:?}")), &options).unwrap();
            assert_eq!(Format::of(&repo).unwrap(), format);
            assert_eq!(Format::named_in(&own_extensions(repo.path())).unwrap(), format);
            let linked = repo.path().join("worktrees").join("one");
            std::fs::create_dir_all(&linked).unwrap();
            std::fs::write(linked.join("commondir"), "../..\n").unwrap();
            assert_eq!(
                Format::named_in(&own_extensions(&linked)).unwrap(),
                format,
                "a linked worktree has its repository's"
            );
        }
        std::fs::remove_dir_all(&top).unwrap();
    }
}
