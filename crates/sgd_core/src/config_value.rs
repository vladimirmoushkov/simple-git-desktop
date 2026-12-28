//! One reader for the settings and variables an operation depends on. **Not set** is only what libgit2 calls "not found":
//! a value that is not UTF-8 text, a setting without a value and a configuration that cannot be read are each an
//! [`Unusable`] that names the setting. (`config.get_string(..).ok()` says "not set" for all of them, and the operation
//! then does something else than Git, which works with bytes.)
//!
//! The caller chooses what an [`Unusable`] becomes ([`Choose`]): `.refused()?` in the network engine ("Nothing was sent"),
//! `.unsupported(operation)?` in a write ("nothing was changed"). It is no `std::error::Error`, so that a `?` alone does not
//! compile. Names are shown without the password an address in them may have.
//!
//! One setting: [`text`], [`bytes`], [`flag`]. All values of one: [`all`]. `<section>.<anything>.<key>`, whatever bytes
//! the part in the middle has: [`settings`]. The caller decides which of those matter; an odd one of another remote does
//! not.

use crate::Git;
use crate::paths::as_the_system_writes;
use git2::{Config, ConfigEntry, ErrorCode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Why {
    /// `[remote "x"] url` with no `=`. (For a [`flag`] that means true.)
    NoValue,
    NotText,
    NotBoolean(String),
    /// The value, and what is wrong with it.
    NotNumber(String, &'static str),
    /// The path pattern, and what is wrong with it.
    NotPattern(String, String),
    /// libgit2's reason.
    Unreadable(String),
}

/// A setting or variable that is there and says nothing this engine can use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Unusable {
    /// For a message: without a password.
    pub setting: String,
    pub why: Why,
}

pub(crate) type Read<T> = std::result::Result<T, Unusable>;

impl std::fmt::Display for Unusable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = &self.setting;
        match &self.why {
            Why::NoValue => write!(f, "fatal: missing value for '{name}'"),
            Why::NotText => write!(f, "The value of {name} can't be read: it is not UTF-8 text"),
            Why::NotBoolean(value) => write!(f, "fatal: bad boolean config value '{value}' for '{name}'"),
            Why::NotNumber(value, wrong) => {
                write!(f, "fatal: bad numeric config value '{value}' for '{name}': {wrong}")
            }
            Why::NotPattern(value, wrong) => {
                write!(f, "fatal: the path pattern '{value}' of '{name}' can't be used: {wrong}")
            }
            Why::Unreadable(reason) => write!(f, "fatal: the configuration can't be read ({name}): {reason}"),
        }
    }
}

impl Unusable {
    /// The refusal of a network operation, which has sent nothing yet.
    pub(crate) fn refused(self) -> anyhow::Error {
        let message = format!("{self}. Nothing was sent. Correct it, or remove it.");
        crate::network_error::refused(self.setting, message)
    }

    /// The refusal of a write, which has changed nothing yet. (Git stops at such a value as well: it is no way out.)
    pub(crate) fn unsupported(&self, operation: &str) -> anyhow::Error {
        crate::process::unsupported_error(operation, format!("{self}; nothing was changed. Correct it, or remove it"))
    }
}

/// What a value that cannot be used means to the operation.
pub(crate) trait Choose<T> {
    /// [`Unusable::refused`]
    fn refused(self) -> anyhow::Result<T>;
    /// [`Unusable::unsupported`]
    fn unsupported(self, operation: &str) -> anyhow::Result<T>;
}

impl<T> Choose<T> for Read<T> {
    fn refused(self) -> anyhow::Result<T> {
        self.map_err(Unusable::refused)
    }

    fn unsupported(self, operation: &str) -> anyhow::Result<T> {
        self.map_err(|unusable| unusable.unsupported(operation))
    }
}

/// One entry of the configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Setting {
    /// For a message: without a password.
    pub name: String,
    /// The part between the section and the key as it is written: the remote, the branch, the address.
    pub middle: Option<Vec<u8>>,
    /// None: the setting has no value.
    pub value: Option<Vec<u8>>,
    /// For a message: the file it is in ([`file_of`]).
    pub file: Option<String>,
}

impl Setting {
    pub(crate) fn of(entry: &ConfigEntry<'_>) -> Setting {
        let (_, middle, _) = parts(entry.name_bytes());
        Setting {
            name: shown(entry.name_bytes()),
            middle: middle.map(<[u8]>::to_vec),
            value: entry.has_value().then(|| entry.value_bytes().to_vec()),
            file: file_of(entry),
        }
    }

    pub(crate) fn unusable(&self, why: Why) -> Unusable {
        Unusable { setting: self.name.clone(), why }
    }

    pub(crate) fn bytes(&self) -> Read<&[u8]> {
        self.value.as_deref().ok_or_else(|| self.unusable(Why::NoValue))
    }

    pub(crate) fn text(&self) -> Read<&str> {
        std::str::from_utf8(self.bytes()?).map_err(|_| self.unusable(Why::NotText))
    }

    pub(crate) fn flag(&self) -> Read<bool> {
        if self.value.is_none() {
            return Ok(true);
        }
        let text = self.text()?;
        boolean(text).ok_or_else(|| self.unusable(Why::NotBoolean(text.to_string())))
    }

    pub(crate) fn number(&self) -> Read<i32> {
        let text = self.text()?;
        number(text).map_err(|wrong| self.unusable(Why::NotNumber(text.to_string(), wrong)))
    }
}

/// The section, the part between the first and the last dot, and the key.
fn parts(name: &[u8]) -> (&[u8], Option<&[u8]>, &[u8]) {
    let dot = |byte: &u8| *byte == b'.';
    match (name.iter().position(dot), name.iter().rposition(dot)) {
        (Some(first), Some(last)) if first < last => (&name[..first], Some(&name[first + 1..last]), &name[last + 1..]),
        (Some(only), _) => (&name[..only], None, &name[only + 1..]),
        _ => (name, None, b""),
    }
}

/// The name of a setting for a message. An address in it (`url.<base>.insteadOf`, `http.<url>.proxy`) loses its password,
/// one with a `/` in it too (which ends the host for every reader of addresses).
pub(crate) fn shown(name: &[u8]) -> String {
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    let (section, Some(middle), key) = parts(name) else { return text(name) };
    format!("{}.{}.{}", text(section), shown_address(&text(middle)), text(key))
}

/// An address, or what stands where one can stand (a remote's name, a rule), for a message: without its password. The user
/// of an ssh address stays: the person has to find it.
pub fn shown_address(address: &str) -> String {
    let Some((scheme, rest)) = address.split_once("://") else {
        // `user:password@host`, also with a path behind it. (Not `C:/a@b`.)
        let server = address.find('/').unwrap_or(address.len());
        let Some((user, behind)) = address[..server].split_once(':') else { return address.to_string() };
        let is_drive = user.len() == 1 && (behind.is_empty() || behind.starts_with('\\'));
        if is_drive {
            return address.to_string();
        }
        // a password with a `/` in it can't be told from a path
        if address[server..].contains('@') {
            return "the address of the remote".to_string();
        }
        // (the user's name can have an `@` of its own, as an e-mail address has; in `git@host:a` nothing is hidden)
        let sign_in = address[..server].rfind('@').filter(|end| *end > user.len()).map_or(0, |end| end + 1);
        return address[sign_in..].to_string();
    };
    let shown =
        if scheme.starts_with("http") { crate::network_conn::anonymize_url(address) } else { address.to_string() };
    if rest.rsplit_once('@').is_some_and(|(sign_in, _)| sign_in.contains(':')) {
        return without_sign_in(&shown);
    }
    shown
}

/// `text` without anything between the first `://` and the last `@` after it.
pub(crate) fn without_sign_in(text: &str) -> String {
    match text.split_once("://").map(|(before, rest)| (before, rest.rsplit_once('@'))) {
        Some((before, Some((_, after)))) => format!("{before}://{after}"),
        _ => text.to_string(),
    }
}

/// For a message: the file that this entry is in, as the system writes its name. None: that is not known.
pub(crate) fn file_of(entry: &ConfigEntry<'_>) -> Option<String> {
    entry.origin_path_bytes().map(|file| as_the_system_writes(&String::from_utf8_lossy(file)))
}

/// `text`, and where libgit2 says in which file of settings the mistake is, the name as `written` makes it:
/// `failed to parse config file: missing ']' in section header (in C:\Users\Ann/.gitconfig:3)`.
fn with_its_file(text: String, written: impl Fn(&str) -> String) -> String {
    match text.split_once(" (in ") {
        Some((what, place)) if what.starts_with("failed to parse config file: ") => {
            format!("{what} (in {}", written(place))
        }
        _ => text,
    }
}

/// libgit2's own words, which can have an address in them (a rule, a remote's name, a file), without its sign-in.
pub(crate) fn said(error: &git2::Error) -> String {
    let text = with_its_file(without_sign_in(error.message()), as_the_system_writes);
    // (of a lock file that is there it says the name, and leaves the place of the reason empty)
    match text.trim_end().strip_suffix(':') {
        Some(text) if error.code() == ErrorCode::Locked => format!(
            "{text}: the file exists.\nAnother program may be at work in this repository. If none is, a program that ended \
             too early has left the file: delete it and try again."
        ),
        _ => text,
    }
}

/// libgit2's reason can have the name of a setting in it, as it is written.
fn unreadable(name: &str, error: git2::Error) -> Unusable {
    Unusable { setting: shown(name.as_bytes()), why: Why::Unreadable(said(&error)) }
}

#[cfg(test)]
thread_local! {
    /// How often this thread asked for the settings as they are, for the tests that count it.
    pub(crate) static STATES_TAKEN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The settings as they are now, for several questions: what another program writes meanwhile changes no answer, and no question
/// looks at the files again. (What a hook can change is asked anew after it.)
pub(crate) fn as_they_are(repo: &git2::Repository) -> std::result::Result<Config, git2::Error> {
    #[cfg(test)]
    STATES_TAKEN.with(|taken| taken.set(taken.get() + 1));
    repo.config()?.snapshot()
}

/// The setting `name` that counts (the last one), or None when it is not set. The name is reported as the caller wrote it.
pub(crate) fn setting(config: &Config, name: &str) -> Read<Option<Setting>> {
    match config.get_entry(name) {
        Ok(entry) => Ok(Some(Setting { name: shown(name.as_bytes()), ..Setting::of(&entry) })),
        Err(error) if error.code() == ErrorCode::NotFound => Ok(None),
        Err(error) => Err(unreadable(name, error)),
    }
}

pub(crate) fn text(config: &Config, name: &str) -> Read<Option<String>> {
    setting(config, name)?.map(|found| found.text().map(String::from)).transpose()
}

/// For a value Git compares with a few words, or uses as bytes: one that is not text is then no error.
pub(crate) fn bytes(config: &Config, name: &str) -> Read<Option<Vec<u8>>> {
    setting(config, name)?.map(|found| found.bytes().map(<[u8]>::to_vec)).transpose()
}

/// A boolean setting. Without a value it is true, as in Git; a word Git does not know is an error, as in Git.
pub(crate) fn flag(config: &Config, name: &str) -> Read<Option<bool>> {
    setting(config, name)?.map(|found| found.flag()).transpose()
}

/// Every value of `name`, in the order Git reads them (the system's file first, the repository's last).
pub(crate) fn all(config: &Config, name: &str) -> Read<Vec<Setting>> {
    // (a look at one name is quick; the list of a name's values goes through a copy of all settings)
    if config.get_entry(name).is_err_and(|error| error.code() == ErrorCode::NotFound) {
        return Ok(Vec::new());
    }
    let mut entries = match config.multivar(name, None) {
        Ok(entries) => entries,
        Err(error) if error.code() == ErrorCode::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(unreadable(name, error)),
    };
    let mut found = Vec::new();
    while let Some(entry) = entries.next() {
        let entry = entry.map_err(|error| unreadable(name, error))?;
        found.push(Setting { name: shown(name.as_bytes()), ..Setting::of(entry) });
    }
    Ok(found)
}

/// Every value of the settings `names` (without a part in the middle), in the one order Git reads them, for settings of
/// which the later one counts.
pub(crate) fn any_of(config: &Config, names: &[&str]) -> Read<Vec<Setting>> {
    let mut found = Vec::new();
    let mut entries = config.entries(None).map_err(|error| unreadable(names[0], error))?;
    while let Some(entry) = entries.next() {
        let entry = entry.map_err(|error| unreadable(names[0], error))?;
        if let Some(name) = names.iter().find(|name| name.as_bytes().eq_ignore_ascii_case(entry.name_bytes())) {
            found.push(Setting { name: name.to_string(), ..Setting::of(entry) });
        }
    }
    Ok(found)
}

/// Every `<section>.<anything>.<key>`, and `<section>.<key>` itself, in the order Git reads them. Capitals in `section`
/// and `key` do not count; the names are reported as the caller wrote them.
pub(crate) fn settings(config: &Config, section: &str, key: &str) -> Read<Vec<Setting>> {
    select(config, section, None, key)
}

/// Every `<section>.<middle>.<key>`, in the order Git reads them. (Those of the other branches, of which there can be
/// thousands, are only passed over.)
pub(crate) fn settings_of(config: &Config, section: &str, middle: &[u8], key: &str) -> Read<Vec<Setting>> {
    select(config, section, Some(middle), key)
}

fn select(config: &Config, section: &str, middle: Option<&[u8]>, key: &str) -> Read<Vec<Setting>> {
    let wanted = format!("{section}.{key}");
    let mut found = Vec::new();
    let mut entries = config.entries(None).map_err(|error| unreadable(&wanted, error))?;
    while let Some(entry) = entries.next() {
        let entry = entry.map_err(|error| unreadable(&wanted, error))?;
        let (its_section, its_middle, its_key) = parts(entry.name_bytes());
        if its_section.eq_ignore_ascii_case(section.as_bytes())
            && its_key.eq_ignore_ascii_case(key.as_bytes())
            && (middle.is_none() || its_middle == middle)
        {
            let mut setting = Setting::of(entry);
            setting.name = match &setting.middle {
                Some(middle) => shown(&[section.as_bytes(), middle, key.as_bytes()].join(&b"."[..])),
                None => wanted.clone(),
            };
            found.push(setting);
        }
    }
    Ok(found)
}

/// The first answer that `seen` has for a setting, in the order Git reads them. (One look at each name. A pattern for
/// libgit2 takes six times as long, and the settings of two thousand branches are thousands of names.)
pub(crate) fn first<T>(
    config: &Config,
    mut seen: impl FnMut(&ConfigEntry<'_>) -> Option<T>,
) -> std::result::Result<Option<T>, git2::Error> {
    let mut entries = config.entries(None)?;
    while let Some(entry) = entries.next() {
        if let Some(answer) = seen(entry?) {
            return Ok(Some(answer));
        }
    }
    Ok(None)
}

/// Whether `name` is `submodule.<name>.ignore`.
pub(crate) fn is_submodule_ignore(name: &[u8]) -> bool {
    name.strip_prefix(b"submodule.").is_some_and(|rest| rest.ends_with(b".ignore"))
}

/// A setting as (the part in the middle of its name, the key, the setting).
pub(crate) type Below = (Vec<u8>, Vec<u8>, Setting);

/// Every `<section>.<anything>.<key>`, in the order Git reads them.
pub(crate) fn settings_below(config: &Config, section: &str) -> Read<Vec<Below>> {
    let mut found = Vec::new();
    let mut entries = config.entries(None).map_err(|error| unreadable(section, error))?;
    while let Some(entry) = entries.next() {
        let entry = entry.map_err(|error| unreadable(section, error))?;
        if let (its_section, Some(middle), key) = parts(entry.name_bytes())
            && its_section.eq_ignore_ascii_case(section.as_bytes())
        {
            let (middle, key) = (middle.to_vec(), key.to_vec());
            let name = shown(entry.name_bytes());
            found.push((middle, key, Setting { name, ..Setting::of(entry) }));
        }
    }
    Ok(found)
}

/// A variable of the environment (`Git::variable` says "not set" for one that is not text). An empty one is set.
pub(crate) fn variable(git: &Git, name: &str) -> Read<Option<String>> {
    match git.variable_os(name).map(std::ffi::OsString::into_string) {
        None => Ok(None),
        Some(Ok(value)) => Ok(Some(value)),
        Some(Err(_)) => Err(Unusable { setting: name.to_string(), why: Why::NotText }),
    }
}

/// The first of the variables `names` that is set and not empty. One that is not text is an error, not a reason to take the
/// next: that one could name somebody else.
pub(crate) fn first_variable(git: &Git, names: &[&str]) -> Read<Option<String>> {
    let set = |name: &&&str| git.variable_os(name).is_some_and(|value| !value.is_empty());
    names.iter().find(set).map_or(Ok(None), |name| variable(git, name))
}

/// A value that Git reads as a boolean where it may also be something else: the words in any capitals, nothing at all
/// for false, or a number (with `k`, `m`, `g`).
pub(crate) fn boolean(text: &str) -> Option<bool> {
    match text.to_ascii_lowercase().as_str() {
        "true" | "yes" | "on" => return Some(true),
        "" | "false" | "no" | "off" => return Some(false),
        _ => {}
    }
    number(text).ok().map(|number| number != 0)
}

/// A number as Git reads it from its configuration: decimal, `0x` or `0`, with `k`, `m` or `g`. The error is Git's word for it.
fn number(text: &str) -> Result<i32, &'static str> {
    const NONE: &str = "invalid unit";
    const LARGE: &str = "out of range";
    let text = text.trim_ascii_start();
    let (negative, digits) = match text.as_bytes().first().ok_or(NONE)? {
        b'-' => (true, &text[1..]),
        b'+' => (false, &text[1..]),
        _ => (false, text),
    };
    let (digits, unit) = match digits.char_indices().last().ok_or(NONE)? {
        (at, 'k' | 'K') => (&digits[..at], 1i64 << 10),
        (at, 'm' | 'M') => (&digits[..at], 1 << 20),
        (at, 'g' | 'G') => (&digits[..at], 1 << 30),
        _ => (digits, 1),
    };
    let (digits, radix) = match digits.strip_prefix("0x").or_else(|| digits.strip_prefix("0X")) {
        Some(hexadecimal) => (hexadecimal, 16),
        None if digits.len() > 1 && digits.starts_with('0') => (&digits[1..], 8),
        None => (digits, 10),
    };
    if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
        return Err(NONE);
    }
    let number = i64::from_str_radix(digits, radix).ok();
    let number = number.and_then(|number| number.checked_mul(if negative { -unit } else { unit }));
    number.and_then(|number| i32::try_from(number).ok()).ok_or(LARGE)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_config(name: &str, content: &[u8], check: impl FnOnce(&Config)) {
        let folder = std::env::temp_dir().join(format!("simplegit-config-value-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("config"), content).unwrap();
        check(&Config::open(&folder.join("config")).unwrap());
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// A look at each name takes those that the pattern took (`^submodule\..*\.ignore$`), and in the same order.
    #[test]
    fn the_names_that_say_which_submodules_are_ignored_are_those_of_the_pattern() {
        const TEXT: &[u8] = b"[submodule]\n\tignore = a\n[submodule \"\"]\n\tignore = b\n[Submodule \"One.x\"]\n\tIgnore = c\n\
            \turl = d\n[submodule \"two.ignore\"]\n\tpath = e\n[other \"x\"]\n\tignore = f\n[submodule \"three\"]\n\tignore\n";
        with_config("submodule-ignore", TEXT, |config| {
            let (mut by_pattern, mut by_name) = (Vec::new(), Vec::new());
            let mut entries = config.entries(Some("^submodule\\..*\\.ignore$")).unwrap();
            while let Some(entry) = entries.next() {
                by_pattern.push(entry.unwrap().name_bytes().to_vec());
            }
            let nothing = first(config, |entry| {
                by_name.extend(is_submodule_ignore(entry.name_bytes()).then(|| entry.name_bytes().to_vec()));
                None::<()>
            });
            assert!(matches!(nothing, Ok(None)));
            assert_eq!(by_name, by_pattern);
            assert_eq!(by_name.len(), 3);
            let of = |middle: &[u8]| settings_of(config, "submodule", middle, "ignore").unwrap().len();
            assert_eq!((of(b"One.x"), of(b"one.x")), (1, 0), "capitals count in the middle");
            assert_eq!(settings(config, "submodule", "ignore").unwrap().len(), 4);
        });
    }

    #[test]
    fn a_message_names_the_file_of_a_setting_as_the_system_writes_it() {
        with_config("file", b"[a]\n\tb = c\n", |config| {
            let file = config.get_entry("a.b").map(|entry| file_of(&entry)).unwrap().unwrap();
            assert!(std::path::Path::new(&file).is_file(), "{file}");
            assert!(file.ends_with(if cfg!(windows) { r"\config" } else { "/config" }), "{file}");
            assert!(!cfg!(windows) || !file.contains('/'), "{file}");
        });
        // libgit2's own words about a mistake in one
        let windows = |text: &str| with_its_file(text.to_string(), |file| file.replace('/', r"\"));
        let mistake = "failed to parse config file: missing ']' in section header (in ";
        for (file, named) in [
            (r"C:\Users\Ann/.gitconfig:3)", r"C:\Users\Ann\.gitconfig:3)"),
            ("D:/a (in b)/.git/config:3, column 7)", r"D:\a (in b)\.git\config:3, column 7)"),
        ] {
            assert_eq!(windows(&format!("{mistake}{file}")), format!("{mistake}{named}"));
        }
        for other in ["could not find 'a/b' (in the index)", "failed to parse config file: a/b"] {
            assert_eq!(windows(other), other);
        }
    }

    #[test]
    fn only_a_setting_that_is_not_there_is_not_set() {
        with_config("one", b"[a]\n\tgood = x\n\tempty =\n\tbare\n\tbytes = caf\xe9\n", |config| {
            assert_eq!(text(config, "a.none"), Ok(None));
            assert_eq!(text(config, "a.good"), Ok(Some("x".to_string())));
            assert_eq!(text(config, "a.empty"), Ok(Some(String::new())));
            let why = |name: &str| text(config, name).unwrap_err();
            assert_eq!(why("a.bare"), Unusable { setting: "a.bare".into(), why: Why::NoValue });
            assert_eq!(why("a.Bytes"), Unusable { setting: "a.Bytes".into(), why: Why::NotText });
            assert!(matches!(why("not a name").why, Why::Unreadable(_)));
            assert_eq!(bytes(config, "a.bytes"), Ok(Some(b"caf\xe9".to_vec())));
        });
    }

    #[test]
    fn a_flag_is_read_as_git_reads_it() {
        let content = b"[a]\n\tbare\n\tempty =\n\toff = Off\n\tword = maybe\n\tbytes = \xe9\n";
        with_config("flag", content, |config| {
            assert_eq!(flag(config, "a.none"), Ok(None));
            assert_eq!(flag(config, "a.bare"), Ok(Some(true)));
            assert_eq!(flag(config, "a.empty"), Ok(Some(false)));
            assert_eq!(flag(config, "a.off"), Ok(Some(false)));
            assert_eq!(flag(config, "a.word").unwrap_err().why, Why::NotBoolean("maybe".to_string()));
            assert_eq!(flag(config, "a.bytes").unwrap_err().why, Why::NotText);
        });
        for (word, value) in
            [("1", true), ("0", false), ("-1", true), ("2k", true), ("0x10", true), ("010", true), (" 1", true)]
        {
            assert_eq!(boolean(word), Some(value), "{word}");
        }
        for word in ["maybe", " ", "1 ", "k", "-", "08", "0x", "4g", "--1", "\u{e9}"] {
            assert_eq!(boolean(word), None, "{word}");
        }
    }

    #[test]
    fn every_value_counts_and_an_odd_name_is_still_there() {
        let content =
            b"[url \"https://me:secret@host/caf\xe9\"]\n\tinsteadOf = a:\n\tinsteadOf = \xe9\n[URL]\n\tinsteadof = b\n\
            [remote \"Two.Parts\"]\n\turl = one\n\turl = \xe9\n\turl = three\n[remote \"two.parts\"]\n\turl = other\n";
        with_config("many", content, |config| {
            let found = settings(config, "url", "insteadOf").unwrap();
            assert_eq!(found.len(), 3);
            assert_eq!(found[0].middle.as_deref(), Some(&b"https://me:secret@host/caf\xe9"[..]));
            assert_eq!(found[0].text(), Ok("a:"));
            assert_eq!(found[1].bytes(), Ok(&b"\xe9"[..]));
            assert_eq!(found[2].middle, None);
            let error = found[1].text().refused().unwrap_err();
            assert_eq!(crate::network_refused(&error).unwrap().setting, "url.https://host/caf\u{fffd}.insteadOf");
            assert!(!format!("{error:?}").contains("secret"), "{error:?}");

            assert_eq!(all(config, "remote.Two.Parts.url").unwrap().len(), 3);
            assert_eq!(all(config, "remote.two.parts.url").unwrap()[0].text(), Ok("other"));
            assert!(all(config, "remote.none.url").unwrap().is_empty());
        });
    }

    #[test]
    fn no_message_shows_a_password() {
        with_config("password", b"", |config| {
            // libgit2 repeats a name it does not take
            for address in ["https://me:secret@host/a", "https://me:sec/secret@host/a", "ssh://me:secret@host/a"] {
                let name = format!("url.{address}.not a key");
                let raw = config.get_entry(&name).err().unwrap();
                assert!(raw.message().contains("secret"), "the case shows nothing: {}", raw.message());
                let unusable = text(config, &name).unwrap_err();
                assert!(matches!(unusable.why, Why::Unreadable(_)) && !format!("{unusable:?}").contains("secret"));
                assert!(unusable.setting.contains("host/a"), "{unusable:?}");
                for error in [unusable.unsupported("commit"), unusable.refused()] {
                    assert!(!format!("{error:?} {error:#}").contains("secret"), "{error:?}");
                }
            }
        });
        assert_eq!(shown(b"url.ssh://git@host:22/a.insteadOf"), "url.ssh://git@host:22/a.insteadOf");
        assert_eq!(shown(b"url.a.insteadOf"), "url.a.insteadOf");
        for (address, seen) in [
            ("me:secret@host:a/b", "host:a/b"),
            ("me:secret@host/a/b", "host/a/b"),
            ("me:se@cret@host:a", "host:a"),
            ("file://me:secret@host/a", "file://host/a"),
            ("ssh://me:secret@host/a", "ssh://host/a"),
            ("x::https://me:secret@host/a", "x::https://host/a"),
            ("ssh://git@host/a", "ssh://git@host/a"),
            ("git@host:a", "git@host:a"),
            ("git@host:team/a", "git@host:team/a"),
            ("git@host:team/a@b", "the address of the remote"),
            ("me@example.com:secret@host:a", "host:a"),
            ("me@example.com:secret@host:a/b", "host:a/b"),
            ("me@example.com:sec/ret@host:a", "the address of the remote"),
            ("host:team/a", "host:team/a"),
            ("host:team/a@b", "the address of the remote"),
            ("me:sec/ret@host:a", "the address of the remote"),
            ("me:se@cr/et@host:a", "the address of the remote"),
            ("C:/a@b/c", "C:/a@b/c"),
            ("C:\\a@b\\c", "C:\\a@b\\c"),
            ("/a:b@c/d", "/a:b@c/d"),
            ("origin", "origin"),
        ] {
            assert_eq!(shown_address(address), seen);
        }
    }

    #[test]
    fn a_write_is_refused_by_the_name_of_the_setting() {
        let error = Unusable { setting: "a.b".to_string(), why: Why::NotText }.unsupported("commit");
        assert!(crate::process::unsupported(&error).is_some());
        assert!(error.to_string().contains("a.b"), "{error}");
    }

    /// Every answer is that of Git 2.56.1 for `http.maxRetries`.
    #[test]
    fn a_number_is_read_as_git_reads_it() {
        for (text, expected) in [
            ("3", Ok(3)),
            (" +3", Ok(3)),
            ("-1", Ok(-1)),
            ("010", Ok(8)),
            ("-0x2", Ok(-2)),
            ("1k", Ok(1024)),
            ("2147483647", Ok(i32::MAX)),
            ("2147483648", Err("out of range")),
            ("-2147483649", Err("out of range")),
            ("99999999999999999999", Err("out of range")),
            ("", Err("invalid unit")),
            ("-", Err("invalid unit")),
            ("k", Err("invalid unit")),
            ("0x", Err("invalid unit")),
            ("08", Err("invalid unit")),
            ("2 ", Err("invalid unit")),
            ("1kk", Err("invalid unit")),
            ("2.5", Err("invalid unit")),
            ("true", Err("invalid unit")),
        ] {
            assert_eq!(number(text), expected, "{text:?}");
        }
    }
}
