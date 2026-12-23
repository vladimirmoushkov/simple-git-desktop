//! Who a commit or a reflog entry is by: Git's precedence, resolved before anything is written.
//!
//! Author: `GIT_AUTHOR_NAME`/`GIT_AUTHOR_EMAIL`, then `author.name`/`author.email`, then `user.name`/`user.email`, then
//! (email only) the `EMAIL` variable. Committer: the same with `committer.*` and `GIT_COMMITTER_*`. The app's chosen
//! identity (the commit composer's picker) travels like the CLI route sent it, as all four `GIT_*` variables, so it
//! wins over every configuration. Names and emails are trimmed of Git's "crud" and lose `<`, `>` and newlines. A
//! missing name or email is an error, never a guess from the account name (Git guesses; the app must not publish a
//! guess): `user.useConfigOnly` makes no difference here. Git records bytes; a name, address or date that is not UTF-8 text
//! cannot be passed on by this engine (a signature and a reflog entry take text) and is refused by the name of its setting.
//!
//! libgit2 takes a reflog entry's identity from `user.name`/`user.email` (or "unknown"), which is not what Git does
//! when `committer.*` or the environment name someone else. [`update_ref`] hands the resolved committer to libgit2
//! with the update itself: no file is written for it.

use crate::Git;
use crate::model::Identity;
use crate::process::git_error;
pub(crate) use crate::ref_store::update_ref;
use anyhow::Result;
use git2::{Config, Signature, Time};

/// What Git removes at both ends of a name or email (`strbuf_addstr_without_crud`).
fn crud(c: char) -> bool {
    c.is_ascii() && (c as u8 <= 32 || matches!(c, ',' | ':' | ';' | '<' | '>' | '"' | '\\' | '\''))
}

/// Git's `strbuf_addstr_without_crud` plus the removal of `<`, `>` and newlines inside.
pub(crate) fn clean(text: &str) -> String {
    text.trim_matches(crud).chars().filter(|c| !matches!(c, '<' | '>' | '\n')).collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ident {
    pub name: String,
    pub email: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Author,
    Committer,
}

impl Role {
    fn prefix(self) -> &'static str {
        match self {
            Role::Author => "author",
            Role::Committer => "committer",
        }
    }

    fn variable(self, part: &str) -> String {
        format!("GIT_{}_{}", if self == Role::Author { "AUTHOR" } else { "COMMITTER" }, part)
    }
}

/// The refusal for a setting or variable that says something Git records as it is and this engine cannot: it is never
/// passed over for the next one, which would name somebody else.
fn unreadable(what: &str, why: &str) -> anyhow::Error {
    crate::process::unsupported_error("record who made the change", format!("{what} {why}; nothing was changed"))
}

/// A variable that is set and not empty.
fn variable(git: &Git, name: &str) -> Result<Option<String>> {
    match git.variable_os(name).filter(|value| !value.is_empty()).map(std::ffi::OsString::into_string) {
        None => Ok(None),
        Some(Ok(value)) => Ok(Some(value)),
        Some(Err(_)) => Err(unreadable(name, "is not UTF-8 text")),
    }
}

fn setting(config: &Config, key: &str) -> Result<Option<String>> {
    match config.get_entry(key) {
        Err(error) if error.code() == git2::ErrorCode::NotFound => Ok(None),
        Err(error) => Err(unreadable(key, &format!("cannot be read ({})", error.message()))),
        Ok(entry) if !entry.has_value() => Err(unreadable(key, "is set without a value")),
        Ok(entry) => match entry.value() {
            Ok(value) => Ok(Some(value.to_string())),
            Err(_) => Err(unreadable(key, "is not UTF-8 text")),
        },
    }
}

/// The `part` ("name" or "email") of the identity for `role`: the first of the variables and settings Git asks that
/// says something.
pub(crate) fn part(git: &Git, config: &Config, role: Role, part: &str) -> Result<Option<String>> {
    if let Some(value) = variable(git, &role.variable(&part.to_ascii_uppercase()))? {
        return Ok(Some(value));
    }
    for key in [format!("{}.{part}", role.prefix()), format!("user.{part}")] {
        if let Some(value) = setting(config, &key)? {
            return Ok(Some(value));
        }
    }
    if part == "email" { variable(git, "EMAIL") } else { Ok(None) }
}

/// The identity for `role`, or Git's "Author identity unknown" error (exit 128).
pub(crate) fn resolve(git: &Git, config: &Config, default_identity: Option<&Identity>, role: Role) -> Result<Ident> {
    let (name, email) = match default_identity.filter(|i| i.is_complete()) {
        Some(identity) => (Some(identity.name.clone()), Some(identity.email.clone())),
        None => (part(git, config, role, "name")?, part(git, config, role, "email")?),
    };
    let name = name.map(|v| clean(&v)).filter(|v| !v.is_empty());
    let email = email.map(|v| clean(&v)).filter(|v| !v.is_empty());
    match (name, email) {
        (Some(name), Some(email)) => Ok(Ident { name, email }),
        (name, email) => Err(git_error(
            format!(
                "Author identity unknown\n\n*** Please tell me who you are.\n\nSet user.name and user.email in the \
                 repository settings (missing: {}).\n\nfatal: unable to auto-detect {}",
                match (&name, &email) {
                    (None, None) => "name and email",
                    (None, _) => "name",
                    _ => "email",
                },
                if email.is_none() { "email address" } else { "name" }
            ),
            128,
        )),
    }
}

/// The committer for a ref update's reflog: with no identity at all libgit2's own placeholder is used
/// (Git would guess one from the account; the app never publishes a guess). The caller resolves this *before* it
/// changes anything, so a missing identity never leaves a half-done switch. One that is there and cannot be recorded is
/// refused by its name.
pub(crate) fn reflog_committer(git: &Git, config: &Config, default_identity: Option<&Identity>) -> Result<Ident> {
    match resolve(git, config, default_identity, Role::Committer) {
        Err(error) if crate::process::unsupported(&error).is_some() => Err(error),
        found => Ok(found.unwrap_or(Ident { name: "unknown".to_string(), email: "unknown@unknown".to_string() })),
    }
}

/// A moment in Git's raw form: seconds since the epoch and the offset in minutes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Moment {
    pub seconds: i64,
    pub offset_minutes: i32,
}

/// `GIT_AUTHOR_DATE` / `GIT_COMMITTER_DATE`: the raw form (`1700000000 +0100`, with an optional `@`) and ISO 8601
/// (`2023-11-14T22:13:20+01:00` or `Z`). A date without a zone is a decline, never a guess: Git gives it the local
/// zone's offset at that moment, which is not reproduced. Any other form declines as well.
pub(crate) fn parse_date(text: &str) -> Option<Moment> {
    let text = text.trim();
    let raw = text.strip_prefix('@').unwrap_or(text);
    let mut parts = raw.split_whitespace();
    if let (Some(seconds), zone, None) = (parts.next(), parts.next(), parts.next())
        && let Ok(seconds) = seconds.parse::<i64>()
    {
        let offset = parse_zone(zone?)?;
        return Some(Moment { seconds, offset_minutes: offset });
    }
    parse_iso(text)
}

fn parse_zone(zone: &str) -> Option<i32> {
    let (sign, digits) = match zone.as_bytes().first()? {
        b'+' => (1, &zone[1..]),
        b'-' => (-1, &zone[1..]),
        _ => return None,
    };
    let digits: String = digits.chars().filter(|c| *c != ':').collect();
    if digits.len() != 4 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (h, m): (i32, i32) = (digits[..2].parse().ok()?, digits[2..].parse().ok()?);
    Some(sign * (h * 60 + m))
}

fn parse_iso(text: &str) -> Option<Moment> {
    let (date, rest) = text.split_once(['T', ' '])?;
    let mut d = date.split('-');
    let (y, mo, da): (i64, i64, i64) = (d.next()?.parse().ok()?, d.next()?.parse().ok()?, d.next()?.parse().ok()?);
    let split = rest.find(['Z', '+', '-']).unwrap_or(rest.len());
    let (clock, zone) = rest.split_at(split);
    let clock = clock.split('.').next()?;
    let mut c = clock.split(':');
    let (h, mi, s): (i64, i64, i64) =
        (c.next()?.parse().ok()?, c.next()?.parse().ok()?, c.next().unwrap_or("0").parse().ok()?);
    let offset = match zone {
        "Z" => 0,
        other => parse_zone(other)?,
    };
    if !(1..=12).contains(&mo) || !(1..=31).contains(&da) || h > 24 || mi > 59 || s > 60 {
        return None;
    }
    // days from civil (Howard Hinnant)
    let y = if mo <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if mo > 2 { mo - 3 } else { mo + 9 }) + 2) / 5 + da - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let seconds = days * 86_400 + h * 3600 + mi * 60 + s - i64::from(offset) * 60;
    Some(Moment { seconds, offset_minutes: offset })
}

/// The signature for a commit: the identity at `GIT_{role}_DATE` or now (local zone). An unreadable date is an error.
/// Refuses, before anything is written, a `GIT_AUTHOR_DATE` / `GIT_COMMITTER_DATE` (by `role`) that Git reads and this engine does not
/// (what `signature` would refuse later): a write that makes a commit after changing files must not find that out afterwards.
pub(crate) fn refuse_unreadable_date(git: &Git, role: Role) -> Result<()> {
    let named = role.variable("DATE");
    match variable(git, &named)?.filter(|v| !v.trim().is_empty()) {
        Some(text) if parse_date(&text).is_none() => Err(crate::process::unsupported_error(
            "commit",
            format!(
                "{named} is in a form that is not read here ({text:?}); use a raw `seconds +hhmm` date; nothing was changed"
            ),
        )),
        _ => Ok(()),
    }
}

pub(crate) fn signature(git: &Git, role: Role, ident: &Ident) -> Result<Signature<'static>> {
    let named = role.variable("DATE");
    let signature = match variable(git, &named)?.filter(|v| !v.trim().is_empty()) {
        Some(text) => {
            let Some(moment) = parse_date(&text) else {
                return Err(crate::process::unsupported_error(
                    "commit",
                    format!("{named} is in a form that is not read here ({text:?}); use a raw `seconds +hhmm` date"),
                ));
            };
            Signature::new(&ident.name, &ident.email, &Time::new(moment.seconds, moment.offset_minutes))
        }
        None => Signature::now(&ident.name, &ident.email),
    };
    signature.map_err(|e| git_error(format!("fatal: {}", e.message()), 128))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crud_is_trimmed_like_git() {
        assert_eq!(clean("  Ada Lovelace, "), "Ada Lovelace");
        // Git keeps a dot: "John Smith Jr." is a name
        assert_eq!(clean("John Smith Jr."), "John Smith Jr.");
        assert_eq!(clean(" .Ada. "), ".Ada.");
        assert_eq!(clean("<ada@example.com>"), "ada@example.com");
        assert_eq!(clean("A<d>a\nB"), "AdaB");
    }

    #[test]
    fn dates_are_read_in_the_raw_and_iso_forms() {
        assert_eq!(parse_date("1700000000 +0100"), Some(Moment { seconds: 1_700_000_000, offset_minutes: 60 }));
        assert_eq!(parse_date("@1700000000"), None);
        assert_eq!(parse_date("@1700000000 +0000"), Some(Moment { seconds: 1_700_000_000, offset_minutes: 0 }));
        assert_eq!(parse_date("2023-11-14T22:13:20"), None);
        assert_eq!(
            parse_date("2023-11-14T22:13:20+01:00"),
            Some(Moment { seconds: 1_700_000_000 - 3600, offset_minutes: 60 })
        );
        assert_eq!(parse_date("2023-11-14 22:13:20Z"), Some(Moment { seconds: 1_700_000_000, offset_minutes: 0 }));
        assert_eq!(parse_date("yesterday"), None);
    }
}
