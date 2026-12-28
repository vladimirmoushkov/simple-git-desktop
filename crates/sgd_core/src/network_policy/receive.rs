//! What the settings of a folder ask of a push into it: `receive.*`, and the `transfer.*` that count for `receive-pack` too.
//! That program does not run for a push of this engine. So a setting is followed, or it is about something that this push does
//! not do, or the push is refused by its name before anything is sent. What Git 2.56.1 does with each one was found by running
//! it (`tests/native_push_settings.rs`).
//!
//! They count from the settings of the folder and of the person, as for Git, not from those of the repository that pushes.

use super::{Denial, unreadable_configuration};
use crate::config_value::{Read, Setting, Unusable, Why};
use crate::network_error::refused;
use crate::process::git_error;
use anyhow::Result;
use git2::{Config, ConfigEntry, ConfigLevel};

/// What happens to a branch that a worktree of the folder uses (`receive.denyCurrentBranch`).
enum InUse {
    Rejects,
    Goes,
    Warns,
    /// The files of the worktree are to follow, which is not done here.
    Updates(Said),
}

/// A setting, and where it is.
#[derive(Clone)]
struct Said {
    setting: Setting,
    place: &'static str,
}

impl Said {
    fn of(entry: &ConfigEntry<'_>) -> Said {
        let place = match entry.level() {
            ConfigLevel::Local | ConfigLevel::Worktree => "in its own settings",
            ConfigLevel::Global | ConfigLevel::XDG => "in your own Git settings",
            _ => "in the Git settings of this computer",
        };
        Said { setting: Setting::of(entry), place }
    }

    fn place(&self) -> String {
        match &self.setting.file {
            Some(file) => format!("{} ({file})", self.place),
            None => self.place.to_string(),
        }
    }

    /// The end of a push for a value that Git can't read either.
    fn wrong(&self, why: Unusable) -> anyhow::Error {
        git_error(format!("{why}\nThat is {}. Nothing was sent.", self.place()), 128)
    }

    /// `name`: as the documentation writes it.
    fn refused(&self, name: &str, folder: &str) -> anyhow::Error {
        refused(
            name,
            format!(
                "{name} is set for {folder}, {}. Git would follow it when it takes a push there. Simple Git Desktop writes \
                 into the repository itself and does not follow it, so nothing was sent.",
                self.place()
            ),
        )
    }
}

/// A number that can't be below zero.
fn count(setting: &Setting) -> Read<i32> {
    match setting.text()? {
        text if text.trim_ascii_start().starts_with('-') => {
            Err(setting.unusable(Why::NotNumber(text.to_string(), "invalid unit")))
        }
        _ => setting.number(),
    }
}

pub(super) struct Receive {
    /// `receive.denyNonFastForwards`: a branch only moves forward, also with force.
    pub denies_rewinds: bool,
    in_use: InUse,
    /// `receive.hideRefs` and `transfer.hideRefs`, in the order Git reads them.
    hidden: Vec<Said>,
}

impl Receive {
    /// `folder`: for a message. `from_a_shallow`: the repository that pushes has a history that is cut off.
    pub(super) fn read(config: &Config, folder: &str, from_a_shallow: bool) -> Result<Receive> {
        let mut found = Receive { denies_rewinds: false, in_use: InUse::Rejects, hidden: Vec::new() };
        // (what counts of these is known at the end)
        let (mut receive_checks, mut transfer_checks, mut limit) = (None, None, None);
        let (mut takes_shallow, mut lists_for_http) = (None, None);
        let mut entries = config.entries(Some("^(receive|transfer)\\.")).map_err(unreadable_configuration)?;
        while let Some(entry) = entries.next() {
            let entry = entry.map_err(unreadable_configuration)?;
            let key = entry.name_bytes().to_ascii_lowercase();
            let said = Said::of(entry);
            let setting = &said.setting;
            let flag = || setting.flag().map_err(|why| said.wrong(why));
            let only_if = |on: bool| on.then(|| said.clone());
            match key.as_slice() {
                b"receive.denynonfastforwards" => found.denies_rewinds = flag()?,
                b"receive.denycurrentbranch" => found.in_use = in_use(&said)?,
                // (nothing is deleted by a push of this engine, but a value that Git can't read stops each of its pushes)
                b"receive.denydeletecurrent" => drop(in_use(&said)?),
                b"receive.denydeletes"
                | b"receive.autogc"
                | b"receive.advertiseatomic"
                | b"receive.advertisepushoptions" => drop(flag()?),
                b"receive.keepalive" | b"receive.certnonceslop" => {
                    setting.number().map_err(|why| said.wrong(why))?;
                }
                b"receive.unpacklimit" | b"transfer.unpacklimit" => {
                    count(setting).map_err(|why| said.wrong(why))?;
                }
                b"receive.hiderefs" | b"transfer.hiderefs" => {
                    setting.bytes().map_err(|why| said.wrong(why))?;
                    found.hidden.push(said);
                }
                b"receive.fsckobjects" => receive_checks = Some(only_if(flag()?)),
                b"transfer.fsckobjects" => transfer_checks = Some(only_if(flag()?)),
                b"receive.shallowupdate" => takes_shallow = only_if(flag()?),
                b"receive.updateserverinfo" => lists_for_http = only_if(flag()?),
                b"receive.maxinputsize" => {
                    limit = match setting.number() {
                        Ok(limit) => only_if(limit != 0),
                        // (a larger one than this engine counts to, which Git can)
                        Err(Unusable { why: Why::NotNumber(_, "out of range"), .. }) => only_if(true),
                        Err(why) => return Err(said.wrong(why)),
                    }
                }
                key if key.starts_with(b"receive.") => return Err(said.refused(&setting.name, folder)),
                _ => {}
            }
        }
        let checks = match (receive_checks, transfer_checks) {
            (Some(own), _) => own.map(|said| (said, "receive.fsckObjects")),
            (None, transfer) => transfer.flatten().map(|said| (said, "transfer.fsckObjects")),
        };
        let others = [
            (takes_shallow.filter(|_| from_a_shallow), "receive.shallowUpdate"),
            (lists_for_http, "receive.updateServerInfo"),
            (limit, "receive.maxInputSize"),
        ];
        let mut refused = checks.into_iter().chain(others.into_iter().filter_map(|(said, name)| Some((said?, name))));
        match refused.next() {
            Some((said, name)) => Err(said.refused(name, folder)),
            None => Ok(found),
        }
    }

    /// The refusal of a push to `reference`, where the folder hides it: Git takes no push there. Of the entries that name it, or
    /// a folder that it is in, the last one counts.
    pub(super) fn check_hidden(&self, reference: &str, folder: &str) -> Result<()> {
        let last = self.hidden.iter().rev().find_map(|said| {
            let pattern = said.setting.value.as_deref()?;
            let (shows, pattern) = match pattern.strip_prefix(b"!") {
                Some(shown) => (true, shown),
                None => (false, pattern),
            };
            // (`^`: the whole name counts, not the one below a namespace. Without namespaces they are the same.)
            let pattern = pattern.strip_prefix(b"^").unwrap_or(pattern);
            let end = pattern.iter().rposition(|byte| *byte != b'/').map_or(0, |last| last + 1);
            let rest = reference.as_bytes().strip_prefix(&pattern[..end])?;
            (rest.is_empty() || rest[0] == b'/').then_some((shows, said))
        });
        let Some((false, said)) = last else { return Ok(()) };
        let name = match said.setting.name.starts_with("receive.") {
            true => "receive.hideRefs",
            false => "transfer.hideRefs",
        };
        let message = format!(
            "{name} hides {reference} in {folder}, {}. A push to a hidden reference is not taken there, so nothing was sent.",
            said.place()
        );
        Err(refused(name, message))
    }

    /// Why nothing can be pushed to `branch`, which a worktree uses.
    pub(super) fn of_a_used_one(&self, branch: &str, folder: &str) -> Option<Denial> {
        match &self.in_use {
            InUse::Rejects => Some(Denial::Rejected("branch is currently checked out".to_string())),
            InUse::Goes | InUse::Warns => None,
            InUse::Updates(said) => Some(Denial::Refused(refused(
                "receive.denyCurrentBranch",
                format!(
                    "The branch '{branch}' is checked out in a worktree of {folder}, and receive.denyCurrentBranch is \
                     updateInstead for it, {}: a push there also updates the worktree's files. Simple Git Desktop does not do \
                     that, so nothing was sent.",
                    said.place()
                ),
            ))),
        }
    }

    /// Whether Git warns of a push to a branch in use.
    pub(super) fn warns(&self) -> bool {
        matches!(self.in_use, InUse::Warns)
    }
}

/// The value of `receive.denyCurrentBranch` and `receive.denyDeleteCurrent`.
fn in_use(said: &Said) -> Result<InUse> {
    let value = said.setting.value.as_deref().unwrap_or(b"true").to_ascii_lowercase();
    Ok(match value.as_slice() {
        b"refuse" => InUse::Rejects,
        b"warn" => InUse::Warns,
        b"ignore" => InUse::Goes,
        b"updateinstead" => InUse::Updates(said.clone()),
        _ if said.setting.flag().map_err(|why| said.wrong(why))? => InUse::Rejects,
        _ => InUse::Goes,
    })
}
