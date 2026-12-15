//! Who a commit or a reflog entry is by: Git's precedence, resolved before anything is written.
//!
//! Author: `GIT_AUTHOR_NAME`/`GIT_AUTHOR_EMAIL`, then `author.name`/`author.email`, then `user.name`/`user.email`, then
//! (email only) the `EMAIL` variable. Committer: the same with `committer.*` and `GIT_COMMITTER_*`. The app's chosen
//! identity (the commit composer's picker) travels like the CLI route sent it, as all four `GIT_*` variables, so it
//! wins over every configuration. Names and emails are trimmed of Git's "crud" and lose `<`, `>` and newlines. A
//! missing name or email is an error, never a guess from the account name (Git guesses; the app must not publish a
//! guess): `user.useConfigOnly` makes no difference here.
//!
//! libgit2 takes a reflog entry's identity from `user.name`/`user.email` (or "unknown"), which is not what Git does
//! when `committer.*` or the environment name someone else. `ReflogIdentity` hands the resolved committer to libgit2
//! for the length of one write.

use crate::Git;
use crate::model::Identity;
use crate::process::git_error;
use anyhow::Result;
use git2::{Config, Repository, Signature, Time};
use std::path::PathBuf;

/// What Git removes at both ends of a name or email (`strbuf_addstr_without_crud`).
fn crud(c: char) -> bool {
    c.is_ascii() && (c as u8 <= 32 || matches!(c, '.' | ',' | ':' | ';' | '<' | '>' | '"' | '\\' | '\''))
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

fn config_string(config: &Config, key: &str) -> Option<String> {
    config.get_string(key).ok()
}

/// The identity for `role`, or Git's "Author identity unknown" error (exit 128).
pub(crate) fn resolve(git: &Git, config: &Config, default_identity: Option<&Identity>, role: Role) -> Result<Ident> {
    let from_app = default_identity.filter(|i| i.is_complete());
    let pick = |env_part: &str, key_part: &str| -> Option<String> {
        if let Some(identity) = from_app {
            return Some(if env_part == "NAME" { identity.name.clone() } else { identity.email.clone() });
        }
        git.variable(&role.variable(env_part))
            .filter(|v| !v.is_empty())
            .or_else(|| config_string(config, &format!("{}.{key_part}", role.prefix())))
            .or_else(|| config_string(config, &format!("user.{key_part}")))
            .or_else(|| (env_part == "EMAIL").then(|| git.variable("EMAIL")).flatten().filter(|v| !v.is_empty()))
    };
    let name = pick("NAME", "name").map(|v| clean(&v)).filter(|v| !v.is_empty());
    let email = pick("EMAIL", "email").map(|v| clean(&v)).filter(|v| !v.is_empty());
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

/// The committer for a ref update's reflog, never failing: with no identity at all libgit2's own placeholder is used
/// (Git would guess one from the account; the app never publishes a guess). The caller resolves this *before* it
/// changes anything, so a missing identity never leaves a half-done switch.
pub(crate) fn reflog_committer(git: &Git, config: &Config, default_identity: Option<&Identity>) -> Ident {
    resolve(git, config, default_identity, Role::Committer)
        .unwrap_or(Ident { name: "unknown".to_string(), email: "unknown@unknown".to_string() })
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
pub(crate) fn signature(git: &Git, role: Role, ident: &Ident) -> Result<Signature<'static>> {
    let variable = role.variable("DATE");
    let signature = match git.variable(&variable).filter(|v| !v.trim().is_empty()) {
        Some(text) => {
            let Some(moment) = parse_date(&text) else {
                return Err(crate::process::unsupported_error(
                    "commit",
                    format!("{variable} is in a form that is not read yet ({text:?}); use a raw `seconds +hhmm` date"),
                ));
            };
            Signature::new(&ident.name, &ident.email, &Time::new(moment.seconds, moment.offset_minutes))
        }
        None => Signature::now(&ident.name, &ident.email),
    };
    signature.map_err(|e| git_error(format!("fatal: {}", e.message()), 128))
}

/// The signature of `ident` at the current time (for ref updates made through a transaction).
pub(crate) fn signature_now(ident: &Ident) -> Result<Signature<'static>> {
    Signature::now(&ident.name, &ident.email).map_err(|e| git_error(format!("fatal: {}", e.message()), 128))
}

/// Hands the resolved committer to libgit2 for one write, and takes it back. libgit2 reads `user.name` and
/// `user.email` from its configuration for a reflog entry; this adds them at the application level of this handle
/// only (a small file, written with every value quoted and escaped, in a folder of our own under the temporary
/// folder). The file is removed when the guard drops, and files a crash left are swept (older than a day) on the way.
pub(crate) struct ReflogIdentity {
    file: PathBuf,
}

impl Drop for ReflogIdentity {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.file);
    }
}

fn quoted(value: &str) -> String {
    let mut out = String::from("\"");
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => {}
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

impl ReflogIdentity {
    pub(crate) fn apply(repo: &Repository, ident: &Ident) -> Result<ReflogIdentity> {
        static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let folder = std::env::temp_dir().join("SimpleGitDesktop-identity");
        std::fs::create_dir_all(&folder).map_err(|e| git_error(format!("fatal: {e}"), 128))?;
        sweep(&folder);
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let file = folder.join(format!("ident-{}-{n}.cfg", std::process::id()));
        std::fs::write(
            &file,
            format!("[user]\n\tname = {}\n\temail = {}\n", quoted(&ident.name), quoted(&ident.email)),
        )
        .map_err(|e| git_error(format!("fatal: {e}"), 128))?;
        let guard = ReflogIdentity { file: file.clone() };
        let mut config = repo.config().map_err(|e| super::fatal(&e))?;
        config.add_file(&file, git2::ConfigLevel::App, true).map_err(|e| super::fatal(&e))?;
        Ok(guard)
    }
}

fn sweep(folder: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(folder) else { return };
    for entry in entries.flatten() {
        let old = entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
        if old.is_some_and(|age| age.as_secs() > 24 * 3600) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crud_is_trimmed_like_git() {
        assert_eq!(clean("  Ada Lovelace. "), "Ada Lovelace");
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

    #[test]
    fn quoted_values_survive_the_configuration_parser() {
        assert_eq!(quoted("A \"B\" \\ C"), "\"A \\\"B\\\" \\\\ C\"");
    }
}
