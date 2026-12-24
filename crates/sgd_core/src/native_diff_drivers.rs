//! What the `diff` attribute of a file and the drivers of `diff.<name>.*` say about its content: text, binary, or that
//! the content itself decides. The rules are Git's, as the twin `attributes_say_what_is_text` of
//! `native_rename_scores` shows them, and `the_driver_of_a_file_decides_what_its_patch_shows` of the library's tests.

use crate::config_value::{Setting as Value, settings_below};
use crate::native_patch::attributes::Setting;
use crate::process::Decline;
use std::collections::HashMap;

/// How the content of a file is taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ContentRule {
    Text,
    Binary,
    /// Binary when it has a NUL near its start.
    Look,
}

/// The drivers that need no setting (gitattributes(5), "Defining a custom hunk-header"; the twin
/// `the_drivers_git_brings`).
const BROUGHT_BY_GIT: [&str; 29] = [
    "ada", "bash", "bibtex", "cpp", "csharp", "css", "default", "dts", "elixir", "fortran", "fountain", "golang",
    "html", "ini", "java", "kotlin", "markdown", "matlab", "objc", "pascal", "perl", "php", "python", "r", "ruby",
    "rust", "scheme", "swift", "tex",
];

/// The driver of a file whose attribute names none, or one that is not known.
const FALLBACK: &str = "default";

/// The diff drivers of a configuration.
pub(crate) struct DiffDrivers {
    /// Every driver that has a setting of any kind.
    configured: HashMap<Vec<u8>, Configured>,
}

struct Configured {
    /// What its `binary` says; an error is kept for the file that needs it.
    rule: Result<ContentRule, String>,
    /// It has a `funcname` or `xfuncname`.
    names_functions: bool,
}

impl DiffDrivers {
    pub(crate) fn of(config: &git2::Config) -> Result<DiffDrivers, Decline> {
        let mut configured = HashMap::new();
        for (driver, key, value) in settings_below(config, "diff").map_err(|error| Decline::new(error.to_string()))? {
            let driver =
                configured.entry(driver).or_insert(Configured { rule: Ok(ContentRule::Look), names_functions: false });
            if key.eq_ignore_ascii_case(b"binary") {
                driver.rule = binary_setting(&value);
            }
            driver.names_functions |=
                [&b"funcname"[..], b"xfuncname"].iter().any(|name| key.eq_ignore_ascii_case(name));
        }
        Ok(DiffDrivers { configured })
    }

    /// The driver a file with this `diff` attribute goes by; None where the attribute itself says all.
    fn driver<'a>(&self, attribute: &'a Setting) -> Option<&'a str> {
        match attribute {
            Setting::Set | Setting::Unset => None,
            Setting::Value(name) if self.configured.contains_key(name.as_bytes()) => Some(name),
            Setting::Value(name) if BROUGHT_BY_GIT.contains(&name.as_str()) => Some(name),
            Setting::Value(_) | Setting::Unspecified => Some(FALLBACK),
        }
    }

    /// The rule for a file whose `diff` attribute is `attribute`.
    pub(crate) fn rule(&self, attribute: &Setting) -> Result<ContentRule, Decline> {
        match (attribute, self.driver(attribute)) {
            (Setting::Set, _) => Ok(ContentRule::Text),
            (Setting::Unset, _) => Ok(ContentRule::Binary),
            (_, driver) => {
                let configured = driver.and_then(|name| self.configured.get(name.as_bytes()));
                configured.map_or(Ok(ContentRule::Look), |driver| driver.rule.clone()).map_err(Decline::new)
            }
        }
    }

    /// The driver whose patterns choose the text after `@@` in the patch of such a file. None: Git's plain rule does.
    pub(crate) fn function_driver(&self, attribute: &Setting) -> Option<String> {
        let name = self.driver(attribute)?;
        // (`default` is the one that Git brings without patterns)
        let brought = name != FALLBACK && BROUGHT_BY_GIT.contains(&name);
        let has_patterns = brought || self.configured.get(name.as_bytes()).is_some_and(|driver| driver.names_functions);
        has_patterns.then(|| name.to_string())
    }
}

/// `diff.<name>.binary`: a boolean, or the word `auto`.
fn binary_setting(value: &Value) -> Result<ContentRule, String> {
    if value.bytes().is_ok_and(|text| text.eq_ignore_ascii_case(b"auto")) {
        return Ok(ContentRule::Look);
    }
    match value.flag() {
        Ok(true) => Ok(ContentRule::Binary),
        Ok(false) => Ok(ContentRule::Text),
        Err(error) => Err(error.to_string()),
    }
}
