//! Reference updates of the built-in fetch: which local references a fetch changes and why a change is refused,
//! as `git fetch` does it, and the one atomic transaction that applies
//! them. libgit2 only downloads the objects; this is the part that decides what the references become.

use crate::ancestry::Forward;
use crate::cancel::Cancel;
use crate::config_value::{self, Choose};
use crate::native_write::hooks::{HookSet, Strength};
use crate::network_current::{Current, found, id_of};
use crate::object_id::{Format, zero_beside};
use crate::ref_store::refs::Deletion;
use anyhow::Result;
use git2::{Oid, Repository, Signature};
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// One entry of a remote's reference advertisement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RemoteRef {
    pub name: String,
    pub oid: Oid,
    /// The branch a symbolic reference (HEAD) points at.
    pub symref_target: Option<String>,
    /// Whether the name was valid text. A name that is not UTF-8 is carried with replacement characters, to be shown;
    /// a reference of it cannot be written exactly, so a fetch leaves it out and says so.
    pub valid_text: bool,
}

/// `[+]src[:dst]` of a fetch refspec, with at most one `*` on each side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Spec {
    pub force: bool,
    pub src: String,
    pub dst: Option<String>,
    /// `^src`: references that match are left out of the fetch (and of what prune removes).
    pub negative: bool,
}

impl Spec {
    /// The negative rule for one reference.
    pub fn without(name: &str) -> Spec {
        Spec { force: false, src: name.to_string(), dst: None, negative: true }
    }

    /// A fetch rule: `@` is HEAD there, and so is an empty left side when there is a right one.
    pub fn of_fetch(text: &str) -> Option<Spec> {
        let (mark, rest) = text.split_at(usize::from(text.starts_with(['+', '^'])));
        match rest.split_once(':') {
            Some(("" | "@", place)) if !place.is_empty() => Spec::parse(&format!("{mark}HEAD:{place}")),
            None if rest == "@" => Spec::parse(&format!("{mark}HEAD")),
            _ => Spec::parse(text),
        }
    }

    pub fn parse(text: &str) -> Option<Spec> {
        if let Some(rest) = text.strip_prefix('^') {
            // a negative refspec has a source only, which may contain one `*`
            return (!rest.is_empty() && !rest.contains(':') && rest.matches('*').count() <= 1).then(|| Spec {
                force: false,
                src: rest.to_string(),
                dst: None,
                negative: true,
            });
        }
        let (force, rest) = match text.strip_prefix('+') {
            Some(rest) => (true, rest),
            None => (false, text),
        };
        let (src, dst) = match rest.split_once(':') {
            Some((src, dst)) => (src, (!dst.is_empty()).then(|| dst.to_string())),
            None => (rest, None),
        };
        if src.is_empty() {
            return None;
        }
        let spec = Spec { force, src: src.to_string(), dst, negative: false };
        if spec.src.matches('*').count() > 1
            || spec.dst.as_ref().is_some_and(|dst| dst.matches('*').count() != spec.src.matches('*').count())
        {
            return None;
        }
        Some(spec)
    }

    /// Whether the reference `name` is one this refspec's source selects.
    pub fn selects(&self, name: &str) -> bool {
        self.capture(name).is_some()
    }

    pub fn is_glob(&self) -> bool {
        self.src.contains('*')
    }

    /// Whether this is a negative refspec that leaves `name` out.
    pub fn excludes(&self, name: &str) -> bool {
        self.negative && self.capture(name).is_some()
    }

    /// The part of `name` the `*` of the source stands for; `Some("")` for an exact match.
    fn capture<'n>(&self, name: &'n str) -> Option<&'n str> {
        match self.src.split_once('*') {
            None => (name == self.src).then_some(""),
            Some((prefix, suffix)) => {
                let middle = name.strip_prefix(prefix)?.strip_suffix(suffix)?;
                (name.len() >= prefix.len() + suffix.len()).then_some(middle)
            }
        }
    }

    /// The local reference `name` (a remote reference) is stored in.
    pub fn local_name(&self, name: &str) -> Option<String> {
        let capture = self.capture(name)?;
        let dst = self.dst.as_ref()?;
        Some(dst.replacen('*', capture, 1))
    }

    /// The remote reference a local reference `local` is the copy of.
    pub fn remote_name(&self, local: &str) -> Option<String> {
        let dst = self.dst.as_ref()?;
        let capture = match dst.split_once('*') {
            None => (local == dst).then_some(""),
            Some((prefix, suffix)) => {
                let middle = local.strip_prefix(prefix)?.strip_suffix(suffix)?;
                (local.len() >= prefix.len() + suffix.len()).then_some(middle)
            }
        }?;
        Some(self.src.replacen('*', capture, 1))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TagMode {
    /// Tags that point into the history that is there after the fetch.
    Auto,
    All,
    No,
}

/// A local reference a fetch will set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Update {
    pub local: String,
    pub oid: Oid,
    pub force: bool,
    /// The remote reference it comes from.
    pub source: String,
}

/// A fetched object that is recorded in FETCH_HEAD, whether or not a local reference follows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Fetched {
    pub source: String,
    pub oid: Oid,
    /// The local reference this entry updates (None: it only goes to FETCH_HEAD, as a reference nothing follows). Git writes
    /// FETCH_HEAD and updates the references entry by entry, so an entry names the write that belongs to it.
    pub local: Option<String>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Plan {
    pub updates: Vec<Update>,
    pub fetched: Vec<Fetched>,
}

/// The advertisement without peeled entries (`refs/tags/x^{}`), which only say where a tag ends.
pub(crate) fn without_peeled(heads: &[RemoteRef]) -> Vec<&RemoteRef> {
    heads.iter().filter(|head| !head.name.ends_with("^{}")).collect()
}

/// The names to ask the server for beside negative rules, which libgit2 does not know: what the rules, `merges` and the tags
/// select and no negative rule leaves out. A tag on a branch that is left out is asked for all the same, as Git does (all
/// of it in `tests/native_tracking_behaviour.rs`, `compare_arrivals`). `is_here` tells whether an object is there, `has_ref`
/// whether a local reference is. `None` where nothing is left out: the rules can be asked for as they are,
/// if it need not be `by_name`.
pub(crate) fn names_to_ask(
    specs: &[Spec],
    heads: &[RemoteRef],
    merges: &[&String],
    tags: TagMode,
    is_here: &dyn Fn(Oid) -> bool,
    has_ref: &dyn Fn(&str) -> bool,
    by_name: bool,
) -> Option<Vec<String>> {
    let left_out = |name: &str| specs.iter().any(|spec| spec.excludes(name));
    let asked = |name: &str| selects(specs, merges, name) || (tags == TagMode::All && name.starts_with("refs/tags/"));
    let visible = without_peeled(heads);
    let (chosen, others): (Vec<&RemoteRef>, Vec<&RemoteRef>) = visible.into_iter().partition(|head| asked(&head.name));
    if !by_name && !chosen.iter().any(|head| left_out(&head.name)) {
        return None;
    }
    let first = if tags == TagMode::Auto { first_tags(specs, heads, merges, is_here) } else { HashSet::new() };
    let followed = others.into_iter().filter(|head| first.contains(head.name.as_str()) && !has_ref(&head.name));
    let names = chosen.iter().copied().chain(followed).map(|head| &head.name);
    let can_be_asked = |name: &&String| *name == "HEAD" || is_a_name(name);
    Some(names.filter(|name| !left_out(name)).filter(can_be_asked).cloned().collect())
}

/// Whether a rule or `merges` names this reference, left out or not.
pub(crate) fn selects(specs: &[Spec], merges: &[&String], name: &str) -> bool {
    specs.iter().any(|spec| !spec.negative && spec.selects(name)) || merges.iter().any(|merge| *merge == name)
}

/// The tags that Git follows before anything is downloaded, and notes before the others: on what the rules and `merges` name,
/// also where a negative rule leaves that out, and on what was here before (`is_here`). Not the ones that a negative rule
/// leaves out itself.
pub(crate) fn first_tags<'a>(
    specs: &[Spec],
    heads: &'a [RemoteRef],
    merges: &[&String],
    is_here: &dyn Fn(Oid) -> bool,
) -> HashSet<&'a str> {
    let visible = without_peeled(heads);
    let tips: HashSet<Oid> =
        visible.iter().filter(|head| selects(specs, merges, &head.name)).map(|head| head.oid).collect();
    let peeled = targets_of_tags(heads);
    visible
        .into_iter()
        .filter(|head| head.name.starts_with("refs/tags/"))
        .filter(|head| !specs.iter().any(|spec| spec.excludes(&head.name)))
        .filter(|head| {
            let target = *peeled.get(head.name.as_str()).unwrap_or(&head.oid);
            tips.contains(&target) || is_here(target)
        })
        .map(|head| head.name.as_str())
        .collect()
}

/// A reference of the list that the other side has and could not read: its id is all zeros (a server of Git lists it so, and
/// the transport for a folder; there a name that ends with `/` is a folder that could not be opened). The first one that is
/// asked for by a rule, by `merges` or, with `all_tags`, as a tag. It is not known what it is, so nothing may be written or
/// pruned: a fetch that is not about it goes on, as Git's does.
pub(crate) fn unreadable<'a>(
    specs: &[Spec],
    heads: &'a [RemoteRef],
    merges: &[&String],
    all_tags: bool,
) -> Option<&'a str> {
    let asked = |name: &str| {
        if specs.iter().any(|spec| spec.excludes(name)) {
            return false;
        }
        if !name.ends_with('/') {
            return selects(specs, merges, name) || (all_tags && name.starts_with("refs/tags/"));
        }
        // whether something in the folder could be asked for
        let inside = |pattern: &str| match pattern.split_once('*') {
            Some((start, _)) => start.starts_with(name) || name.starts_with(start),
            None => pattern.starts_with(name),
        };
        specs.iter().any(|spec| !spec.negative && inside(&spec.src))
            || merges.iter().any(|merge| inside(merge))
            || (all_tags && inside("refs/tags/*"))
    };
    heads.iter().find(|head| head.oid.is_zero() && asked(&head.name)).map(|head| head.name.as_str())
}

/// The commit each annotated tag finally points at.
fn targets_of_tags(heads: &[RemoteRef]) -> HashMap<&str, Oid> {
    heads.iter().filter_map(|head| head.name.strip_suffix("^{}").map(|name| (name, head.oid))).collect()
}

/// What the specs ask for, from the advertisement. `Err` is what Git says of a reference the remote does not have, and of
/// two that would be stored in one. `is_symbolic` tells whether a local reference is a symbolic one: a `*` never selects a remote
/// reference for it, as with Git (`tests/native_fetch_unchanged.rs`), so `refs/remotes/<name>/HEAD` stays what it is when
/// the remote has a branch `HEAD`.
pub(crate) fn plan(
    specs: &[Spec],
    merges: &[&String],
    heads: &[RemoteRef],
    tags: TagMode,
    is_symbolic: &dyn Fn(&str) -> bool,
) -> std::result::Result<Plan, String> {
    let visible = without_peeled(heads);
    let mut comes_from: HashMap<String, String> = HashMap::new();
    let negatives: Vec<&Spec> = specs.iter().filter(|spec| spec.negative).collect();
    let left_out = |name: &str| negatives.iter().any(|spec| spec.excludes(name));
    let mut plan = Plan::default();
    let mut seen_local = HashSet::new();
    // one entry per refspec that asks for the reference, as Git's reference map has: FETCH_HEAD holds a reference once for
    // each refspec that matches it (the later ones as `not-for-merge`)
    // (and one that is stored twice in one place by two of them is there once)
    let mut stored: HashSet<(String, String)> = HashSet::new();
    let mut add_fetched = |plan: &mut Plan, head: &RemoteRef, local: Option<String>| {
        if local.as_ref().is_none_or(|local| stored.insert((head.name.clone(), local.clone()))) {
            plan.fetched.push(Fetched { source: head.name.clone(), oid: head.oid, local });
        }
    };
    for spec in specs.iter().filter(|spec| !spec.negative) {
        let mut matched = false;
        for head in &visible {
            if spec.capture(&head.name).is_none() {
                continue;
            }
            // (a branch that a rule names and another leaves out is there all the same; one the remote lacks is an error)
            matched = true;
            if left_out(&head.name) {
                continue;
            }
            let local = spec.local_name(&head.name);
            if spec.is_glob() && local.as_deref().is_some_and(is_symbolic) {
                continue;
            }
            if let Some(local) = &local
                && let Some(other) = comes_from.insert(local.clone(), head.name.clone())
                && other != head.name
            {
                return Err(format!("Cannot fetch both {other} and {} to {local}", head.name));
            }
            add_fetched(&mut plan, head, local.clone());
            if let Some(local) = local
                && seen_local.insert(local.clone())
            {
                plan.updates.push(Update { local, oid: head.oid, force: spec.force, source: head.name.clone() });
            }
        }
        if !matched && !spec.is_glob() {
            return Err(format!("couldn't find remote ref {}", spec.src));
        }
    }
    // (what the branch follows and no rule brings; a tag comes once more with the tags)
    for merge in merges {
        if let Some(head) = visible.iter().find(|head| head.name == **merge) {
            add_fetched(&mut plan, head, None);
        }
    }
    if tags == TagMode::All {
        for head in &visible {
            if head.name.starts_with("refs/tags/") && !left_out(&head.name) && !is_symbolic(&head.name) {
                add_fetched(&mut plan, head, Some(head.name.clone()));
                if seen_local.insert(head.name.clone()) {
                    plan.updates.push(Update {
                        local: head.name.clone(),
                        oid: head.oid,
                        force: false,
                        source: head.name.clone(),
                    });
                }
            }
        }
    }
    Ok(plan)
}

/// Tags (`Auto` mode) the fetch also takes: a tag the repository does not have yet whose target is there after the
/// download. `exists` tells whether an object is in the repository, `has_ref` whether a reference is.
pub(crate) fn followed_tags(
    heads: &[RemoteRef],
    planned: &Plan,
    exists: &dyn Fn(Oid) -> bool,
    has_ref: &dyn Fn(&str) -> bool,
) -> Vec<Update> {
    let covered: HashSet<&str> = planned.updates.iter().map(|update| update.local.as_str()).collect();
    let peeled = targets_of_tags(heads);
    without_peeled(heads)
        .into_iter()
        .filter(|head| head.name.starts_with("refs/tags/"))
        .filter(|head| !covered.contains(head.name.as_str()) && !has_ref(&head.name))
        .filter(|head| exists(peeled.get(head.name.as_str()).copied().unwrap_or(head.oid)))
        .map(|head| Update { local: head.name.clone(), oid: head.oid, force: false, source: head.name.clone() })
        .collect()
}

/// The local references to delete (`--prune`): copies, by a refspec, of remote references the remote no longer has.
/// `locals` are the symbolic-free reference names of the repository. A reference that a pattern writes from a branch that is
/// left out stays (`keeps`); beside a rule that only names the branch it goes, as if the remote had no such branch.
pub(crate) fn stale(
    specs: &[Spec],
    heads: &[RemoteRef],
    locals: &[String],
    keeps: &dyn Fn(&str) -> bool,
) -> Vec<String> {
    let advertised: HashSet<&str> = without_peeled(heads).into_iter().map(|head| head.name.as_str()).collect();
    let mut stale = Vec::new();
    let mut seen = HashSet::new();
    let negatives: Vec<&Spec> = specs.iter().filter(|spec| spec.negative).collect();
    for spec in specs.iter().filter(|spec| spec.dst.is_some()) {
        for local in locals {
            if let Some(source) = spec.remote_name(local)
                && (!advertised.contains(source.as_str())
                    || negatives.iter().any(|negative| negative.excludes(&source)))
                && !keeps(local)
                && seen.insert(local)
            {
                stale.push(local.clone());
            }
        }
    }
    stale
}

// (libgit2 does not ask when it writes through a transaction)
pub(crate) use crate::ref_store::is_a_name;

pub(crate) fn bad_name(name: &str) -> anyhow::Error {
    crate::process::git_error(format!("error: refusing to update ref with bad name '{}'", name.escape_debug()), 1)
}

/// What Git says for those that are not; its transaction ends without a change then.
pub(crate) fn bad_names(updates: &[Update]) -> Option<anyhow::Error> {
    let bad: Vec<String> = updates
        .iter()
        .filter(|update| !is_a_name(&update.local))
        .map(|update| bad_name(&update.local).to_string())
        .collect();
    (!bad.is_empty()).then(|| crate::process::git_error(bad.join("\n"), 1))
}

/// How one reference changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Change {
    Unchanged,
    New,
    FastForward,
    Forced,
}

/// Why a reference cannot change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Refusal {
    NonFastForward,
    ClobbersTag,
}

/// How `update` changes a reference that is `old` now. The error: `old` itself or a commit between the two cannot be
/// read. Then nothing is written, also with a `+` or for a tag, as with Git (`native_missing_on_the_way`:
/// `a_fetch_...`).
pub(crate) fn classify(
    forward: &mut Forward,
    update: &Update,
    old: Option<Oid>,
) -> Result<std::result::Result<Change, Refusal>> {
    let Some(old) = old else { return Ok(Ok(Change::New)) };
    if old == update.oid {
        return Ok(Ok(Change::Unchanged));
    }
    if !forward.is_here(old) {
        return Err(crate::process::git_error(format!("error: {} does not point to a valid object!", update.local), 1));
    }
    let refusal = if update.local.starts_with("refs/tags/") {
        Refusal::ClobbersTag
    } else if forward.is_forward(old, update.oid)? {
        return Ok(Ok(Change::FastForward));
    } else {
        Refusal::NonFastForward
    };
    Ok(if update.force { Ok(Change::Forced) } else { Err(refusal) })
}

/// The reflog text Git writes for a fetch. `label` is "fetch <remote>", or the `GIT_REFLOG_ACTION` of the command that
/// fetches ("pull --ff-only --no-rebase").
pub(crate) fn reflog_message(label: &str, local: &str, change: Change) -> String {
    let what = match change {
        Change::FastForward => "fast-forward",
        Change::Forced => "forced-update",
        _ if local.starts_with("refs/tags/") => "storing tag",
        _ if local.starts_with("refs/heads/") || local.starts_with("refs/remotes/") => "storing head",
        _ => "storing ref",
    };
    format!("{label}: {what}")
}

/// Who a reflog entry is written by, as Git chooses it when it writes one (not strictly: no name is not an error):
/// `GIT_COMMITTER_NAME` and `GIT_COMMITTER_EMAIL`, then `committer.name` and `committer.email`, then `user.name` and
/// `user.email`, then `EMAIL` for the address, then the account the program runs as. (One that cannot be recorded was
/// refused by [`check_committer`] before anything was sent.)
pub(crate) fn committer(repo: &Repository) -> std::result::Result<Signature<'static>, git2::Error> {
    let config = repo.config().and_then(|mut config| config.snapshot()).ok();
    let text = |key: &str| config.as_ref().and_then(|config| config.get_string(key).ok());
    let from_config = |part: &str| {
        text(&format!("committer.{part}")).filter(|own| !own.is_empty()).or_else(|| text(&format!("user.{part}")))
    };
    let (name, email) =
        choose_ident(&|name| std::env::var(name).ok(), from_config("name"), from_config("email"), account_ident);
    Signature::now(&name, &email)
}

/// A fetch writes who made it into the reflogs. A name or address that is there and that this engine cannot record is
/// refused by its name, as for a commit, never replaced by the next one.
pub(crate) fn check_committer(git: &crate::Git, config: &git2::Config) -> Result<()> {
    use crate::native_write::identity::{Role, part};
    let name = part(git, config, Role::Committer, "name")?.unwrap_or_default();
    let email = part(git, config, Role::Committer, "email")?.unwrap_or_default();
    if name.is_empty() || email.is_empty() {
        // the account is asked then (`account_ident`)
        for names in [ACCOUNT_NAMES, HOST_NAMES] {
            config_value::first_variable(git, names).refused()?;
        }
    }
    Ok(())
}

/// The name and the address that the logs of a folder get for a push into it. `config`: the settings of the folder, which
/// `receive-pack` reads, not those of the repository that pushes. No name is no error, also with `user.useConfigOnly`.
pub(crate) fn committer_of_a_push(git: &crate::Git, config: &git2::Config) -> Result<(String, String)> {
    use crate::native_write::identity::{Role, part};
    let set = |found: Option<String>| found.filter(|text| !text.is_empty());
    let name = set(part(git, config, Role::Committer, "name")?);
    let email = set(part(git, config, Role::Committer, "email")?);
    Ok(match (name, email) {
        (Some(name), Some(email)) => (name, email),
        (name, email) => {
            let account = account_ident();
            (name.unwrap_or(account.0), email.unwrap_or(account.1))
        }
    })
}

/// The rule of `committer`, with its inputs given: `env` reads a variable, `account` gives the name and address of the
/// account the program runs as (read only when nothing else says).
fn choose_ident(
    env: &dyn Fn(&str) -> Option<String>,
    config_name: Option<String>,
    config_email: Option<String>,
    account: fn() -> (String, String),
) -> (String, String) {
    let set = |value: Option<String>| value.filter(|text| !text.trim().is_empty());
    let name = set(env("GIT_COMMITTER_NAME")).or(set(config_name));
    let email = set(env("GIT_COMMITTER_EMAIL")).or(set(config_email)).or(set(env("EMAIL")));
    match (name, email) {
        (Some(name), Some(email)) => (name, email),
        (name, email) => {
            let (account_name, account_email) = account();
            (name.unwrap_or(account_name), email.unwrap_or(account_email))
        }
    }
}

const ACCOUNT_NAMES: &[&str] = &["USERNAME", "USER", "LOGNAME"];
const HOST_NAMES: &[&str] = &["COMPUTERNAME", "HOSTNAME"];

/// What Git for Windows uses with nothing configured: the display name of the account and its user principal name, and
/// otherwise the user name and `user@host`. (Elsewhere: the login name, and `user@host`; not compiled or run here.)
fn account_ident() -> (String, String) {
    let first = |names: &[&str]| names.iter().find_map(|name| std::env::var(name).ok().filter(|text| !text.is_empty()));
    let user = first(ACCOUNT_NAMES).unwrap_or_else(|| "unknown".to_string());
    let host = first(HOST_NAMES).unwrap_or_else(|| "localhost".to_string());
    let host = if host.contains('.') { host } else { format!("{host}.(none)") };
    #[cfg(windows)]
    {
        let display = windows_account_name(3).unwrap_or_else(|| user.clone());
        let email = windows_account_name(8).unwrap_or_else(|| format!("{user}@{host}"));
        (display, email)
    }
    #[cfg(not(windows))]
    {
        let email = format!("{user}@{host}");
        (user, email)
    }
}

/// `GetUserNameExW`: format 3 is the display name, 8 the user principal name.
#[cfg(windows)]
fn windows_account_name(format: i32) -> Option<String> {
    #[link(name = "secur32")]
    unsafe extern "system" {
        fn GetUserNameExW(format: i32, buffer: *mut u16, size: *mut u32) -> u8;
    }
    let mut size: u32 = 512;
    let mut buffer = vec![0u16; size as usize];
    // SAFETY: `buffer` holds `size` UTF-16 units and the call writes at most that many, setting `size` to the count.
    let found = unsafe { GetUserNameExW(format, buffer.as_mut_ptr(), &mut size) };
    (found != 0).then(|| String::from_utf16_lossy(&buffer[..size as usize])).filter(|text| !text.trim().is_empty())
}

/// The reflogs of a clone, as Git writes them: one entry, `message`, for each of `names` (HEAD, the branch, and
/// `refs/remotes/origin/HEAD`), and none for the remote branches and the tags the clone's fetch made (its own, written
/// while it ran, are dropped). `packed_head`: what `refs/remotes/origin/HEAD` was before it became the link, when the server has a
/// branch called `HEAD`.
pub(crate) fn write_clone_logs(
    repo: &Repository,
    message: &str,
    oid: Oid,
    names: &[String],
    packed_head: Option<Oid>,
) -> std::result::Result<(), git2::Error> {
    let logs = repo.path().join("logs");
    if logs.symlink_metadata().is_ok() {
        std::fs::remove_dir_all(&logs).map_err(|error| git2::Error::from_str(&error.to_string()))?;
    }
    let who = committer(repo)?;
    for name in names {
        let mut log = repo.reflog(name)?;
        log.append(oid, &who, Some(message))?;
        log.write()?;
        // (libgit2 takes the old value from the entry before)
        if let Some(old) = packed_head.filter(|_| name == "refs/remotes/origin/HEAD") {
            let failed = |error: std::io::Error| git2::Error::from_str(&error.to_string());
            let path = logs.join(name);
            let mut line = std::fs::read(&path).map_err(failed)?;
            let old = old.to_string();
            line[..old.len()].copy_from_slice(old.as_bytes());
            crate::written::write(&path, line).map_err(failed)?;
        }
    }
    Ok(())
}

/// What `apply` did.
pub(crate) struct Applied {
    /// References that could not be kept on this system: a loose file of the same name in another capitalisation is in
    /// the way (`Main` beside `main`). They are named to the person, never dropped silently.
    pub unkept: Vec<String>,
    /// What else the person is told.
    pub note: Option<String>,
    /// A plain fetch writes what it can and then fails for the references it refused (a branch that is not a
    /// fast-forward) or could not write (one somebody holds a lock of): the error to return after FETCH_HEAD is written.
    pub rejected: Option<anyhow::Error>,
    /// One of them was refused by the rules. Git then leaves the remote's HEAD alone, and follows it
    /// when references only could not be written.
    pub refused: bool,
}

/// What a prune deletes, and what each of these references was when it was chosen.
#[derive(Default)]
pub(crate) struct Pruned {
    pub names: Vec<String>,
    pub were: HashMap<String, Oid>,
}

/// The server renamed `Topic` to `topic`: the new names whose file here is the copy, under the old name, that this fetch prunes.
/// The disk is asked, not a table of letters or a setting. By the new name; the old one with it.
fn respelled<'a>(common: &Path, updates: &'a [Update], deletes: &[String]) -> Result<HashMap<&'a str, String>> {
    let mut files = crate::ref_store::own_names::OwnNames::of_refs(common);
    let mut found = HashMap::new();
    if deletes.is_empty() || !files.merges() {
        return Ok(found);
    }
    let deletes: HashSet<&str> = deletes.iter().map(String::as_str).collect();
    for update in updates.iter().filter(|update| !crate::network_packed::is_not_a_file_name(&update.local)) {
        if let Some(listed) = files.listed(&update.local)?
            && listed != update.local
            && deletes.contains(listed.as_str())
        {
            found.insert(update.local.as_str(), listed);
        }
    }
    Ok(found)
}

/// The names there are and those of `updates`, by their folded form: what a name could be confused with. An error when that
/// cannot be known of one of `updates`, because its place is in, at or above a folder that cannot be opened.
fn known_names(repo: &Repository, updates: &[Update], folds: bool) -> Result<HashMap<String, HashSet<String>>> {
    use crate::network_packed as packed;
    let mut known: HashMap<String, HashSet<String>> = HashMap::new();
    let mut note = |name: &str| {
        known.entry(packed::file_key(name, folds)).or_default().insert(name.to_string());
    };
    for update in updates {
        note(&update.local);
    }
    // (before the library reads it: its error does not name the file, and it waits for no other program that holds it)
    let text = packed::read_file(repo.commondir())?.unwrap_or_default();
    let (names, shut) = crate::ref_store::names_and_shut(repo).map_err(|error| crate::native_write::fatal(&error))?;
    names.iter().for_each(|name| note(name));
    for folder in &shut {
        let within = packed::file_key(folder, folds);
        let is_near = |name: &str| {
            let name = packed::file_key(name, folds) + "/";
            name.starts_with(&within) || within.starts_with(&name)
        };
        if let Some(update) = updates.iter().find(|update| is_near(&update.local)) {
            return Err(crate::process::git_error(
                format!(
                    "fatal: {} cannot be written: the folder {folder} cannot be opened, and this disk can have one file \
                     for two names. No reference was changed.",
                    update.local
                ),
                128,
            ));
        }
    }
    for line in String::from_utf8_lossy(&text).lines() {
        if let Some((_, name)) = line.split_once(' ')
            && !line.starts_with(['#', '^'])
        {
            note(name);
        }
    }
    Ok(known)
}

/// With a `reference-transaction` hook: what a fetch leaves out, because one file here would answer for two names, or no file can
/// have the name, and Git's announcement of that is not reproduced. The other references are fetched as ever.
#[derive(Default)]
struct LeftOut {
    updates: HashSet<String>,
    deletes: HashSet<String>,
    /// Those that would have changed.
    named: Vec<String>,
    /// The same of those that no file can have.
    no_files: Vec<String>,
    /// Of these the ones that the prune would have deleted.
    kept: Vec<String>,
}

impl LeftOut {
    /// What the person is told, if anything was left out that would have changed.
    fn note(&self) -> Option<String> {
        let these = |names: &[String]| if names.len() == 1 { "This name" } else { "Each of these names" };
        let hook = "this app does not run the reference-transaction hook for that";
        let mut said = Vec::new();
        if !self.named.is_empty() {
            said.push(format!(
                "Not fetched: {}. {} differs from another one only in capitals or in how an accent is written, which can be one file \
                 here, and {hook}.",
                self.named.join(", "),
                these(&self.named)
            ));
        }
        for (what, names) in [("fetched", &self.no_files), ("deleted", &self.kept)] {
            if !names.is_empty() {
                said.push(format!(
                    "Not {what}: {}. {} cannot be a file name on this system, and {hook}.",
                    names.join(", "),
                    these(names)
                ));
            }
        }
        (!said.is_empty()).then(|| {
            said.push("Everything else was fetched. A fetch without that hook does the rest.".to_string());
            said.join(" ")
        })
    }
}

/// `is_impossible`: whether no file here can have the name. The disk is not asked for such a one (`aux` is a device).
fn left_out_for_the_hook(
    repo: &Repository,
    updates: &[Update],
    deletes: &[String],
    is_impossible: &dyn Fn(&str) -> bool,
) -> Result<LeftOut> {
    use crate::network_packed as packed;
    let common = repo.commondir();
    let (folds, merges) = (packed::ignores_case(repo), packed::merges_names(repo));
    let respelled = respelled(common, updates, deletes)?;
    let mut left_out = LeftOut::default();
    let has_impossible = updates.iter().map(|update| &update.local).chain(deletes).any(|name| is_impossible(name));
    if !merges && respelled.is_empty() && !has_impossible {
        return Ok(left_out);
    }
    for name in deletes.iter().filter(|name| is_impossible(name)) {
        left_out.deletes.insert(name.clone());
        left_out.kept.push(name.clone());
    }
    let known = if merges { known_names(repo, updates, folds)? } else { HashMap::new() };
    let mut here = crate::ref_store::own_names::ExactValues::read(repo)?;
    for update in updates {
        let name = &update.local;
        if is_impossible(name) {
            left_out.updates.insert(name.clone());
            if here.packed_id(name) != Some(update.oid) {
                left_out.no_files.push(name.clone());
            }
            continue;
        }
        let alike = known.get(&packed::file_key(name, folds)).filter(|names| names.len() > 1);
        let old_name = respelled.get(name.as_str());
        if (alike.is_none() && old_name.is_none()) || here.has_file(name)? {
            continue;
        }
        left_out.updates.insert(name.clone());
        let now = here.id(name)?;
        if now != Some(update.oid) {
            left_out.named.push(name.clone());
        }
        if now.is_none() {
            // (the old copy is all there is of the branch until the new name can be written)
            let is_like_it =
                |other: &&String| old_name == Some(*other) || alike.is_some_and(|names| names.contains(*other));
            left_out.deletes.extend(deletes.iter().filter(is_like_it).cloned());
        }
    }
    Ok(left_out)
}

/// Sets and deletes references: all of them, or none (but see `unkept`). References whose names are no file names here, or
/// that differ only in capitals from another one where the files do not, are written to `packed-refs` as Git's clone
/// writes them (see `network_packed`); the others go through one libgit2 transaction. With `stop`, or one whose name is
/// impossible, an atomic fetch ends before it begins; a plain one writes the others and fails then.
pub(crate) fn apply(
    repo: &Repository,
    label: &str,
    updates: &[Update],
    pruned: &Pruned,
    partial: bool,
    stop: Option<anyhow::Error>,
    cancel: &Cancel,
) -> Result<Applied> {
    use crate::network_packed as packed;
    let deletes = &pruned.names[..];
    let stop = stop.or_else(|| bad_names(updates));
    if !partial && let Some(error) = stop {
        return Err(error);
    }
    let sound: Vec<Update>;
    let updates = if updates.iter().all(|update| is_a_name(&update.local)) {
        updates
    } else {
        sound = updates.iter().filter(|update| is_a_name(&update.local)).cloned().collect();
        &sound
    };
    let common = repo.commondir().to_path_buf();
    let (folds, merges) = (packed::ignores_case(repo), packed::merges_names(repo));
    let known = if merges { known_names(repo, updates, folds)? } else { Default::default() };
    let confusable =
        |name: &str| merges && known.get(&packed::file_key(name, folds)).is_some_and(|names| names.len() > 1);
    // the only name of its kind that is fetched, whose file has the other spelling of an accent: the disk finds it for this one
    let is_its_file = |name: &str| {
        !name.is_ascii()
            && crate::same_names::both_accents()
            && !updates.iter().any(|other| other.local != name && crate::same_names::is_one_file(&other.local, name))
            && crate::ref_store::stored_alike(&common, name).is_ok_and(|stored| !stored.is_empty())
    };
    let respelled = respelled(&common, updates, deletes)?;
    let mut unkept: Vec<String> = Vec::new();
    let mut by_libgit2: Vec<&Update> = Vec::new();
    let mut by_file: Vec<&Update> = Vec::new();
    for update in updates {
        if packed::is_not_a_file_name(&update.local) {
            // no file can have this name (and `aux` would reach a device): no look at the file system
            by_file.push(update);
        } else if respelled.contains_key(update.local.as_str()) {
            // the deletion of the old name writes it
        } else if !confusable(&update.local) {
            by_libgit2.push(update);
        } else {
            match packed::loose_file(&common, &update.local) {
                // its own loose file: libgit2 writes it (and the other capitalisation goes to `packed-refs`)
                Some(true) => by_libgit2.push(update),
                Some(false) if is_its_file(&update.local) => by_libgit2.push(update),
                // the file of another spelling answers for this name: it cannot be kept here
                Some(false) => unkept.push(update.local.clone()),
                None => by_file.push(update),
            }
        }
    }
    let (packed_only, loose): (Vec<String>, Vec<String>) = deletes.iter().cloned().partition(|name| {
        packed::is_not_a_file_name(name) || (confusable(name) && packed::loose_file(&common, name) != Some(true))
    });
    let signature = committer(repo)
        .map_err(|error| crate::process::git_error(format!("fatal: {}", crate::config_value::said(&error)), 128))?;
    let mut deletion = lock_pruned(repo, &loose, &packed_only, &pruned.were)?;
    let mut forward = Forward::new(repo, cancel);
    let mut refused = Vec::new();
    // (decided under the lock of the file, which is one for both names)
    let mut moves: Vec<Move> = Vec::new();
    for update in updates {
        let Some(old_name) = respelled.get(update.local.as_str()) else { continue };
        let old = packed::read_packed(&common, Format::of_id(update.oid), &update.local)?;
        match classify(&mut forward, update, old)? {
            Ok(Change::Unchanged) => {}
            Ok(change) => {
                let message = reflog_message(label, &update.local, change);
                moves.push(Move { old_name, new_name: &update.local, old, new: update.oid, message });
            }
            Err(reason) => refused.push((update, reason)),
        }
    }
    if partial && let Some(deletion) = deletion.take() {
        // a plain fetch prunes first, a transaction of its own: an old name that is in the way of a new one is gone
        if let Err(error) = finish_pruned(repo, deletion, &moves) {
            let others = by_libgit2.iter().chain(&by_file).map(|update| (update.local.as_str(), update.oid));
            let all: Vec<(&str, Oid)> = of_moves(&moves).into_iter().chain(others).collect();
            return Err(half_done(repo, error, &all, deletes));
        }
    }
    // A reference that is what the remote has takes no part, as in Git: no lock, no write, no line in the reflog.
    let current = Current::read(repo)?;
    let mut unread = Ok(());
    let mut changes = |update: &&Update| match current.id(&update.local) {
        Ok(now) => now != Some(update.oid),
        Err(error) => {
            unread = Err(error);
            false
        }
    };
    by_libgit2.retain(&mut changes);
    by_file.retain(&mut changes);
    unread?;
    let mut transaction = repo.transaction().map_err(lock_error)?;
    let mut left_out = Vec::new();
    let mut locked: HashSet<&str> = HashSet::new();
    for update in &by_libgit2 {
        match lock(&mut transaction, &current, &update.local, partial)? {
            Some(why) => left_out.push(why),
            None => _ = locked.insert(&update.local),
        }
    }
    locks_are_held()?;
    // Decided under the locks: what each of the others is now.
    // (all locks are held, so for many of them one look at all references is as good as one at each)
    let now = (locked.len() > 100).then(|| Current::read(repo)).transpose()?;
    let to_file: HashSet<&str> = by_file.iter().map(|update| update.local.as_str()).collect();
    let mut writes = Vec::new();
    for update in updates {
        let name = update.local.as_str();
        let old = if to_file.contains(name) {
            packed::read_packed(&common, Format::of_id(update.oid), name)?
        } else if locked.contains(name) {
            now.as_ref().map_or_else(|| id_of(repo, name), |now| now.id(name))?
        } else {
            continue;
        };
        match classify(&mut forward, update, old)? {
            Ok(Change::Unchanged) => {}
            Ok(change) => writes.push((update, change, old)),
            Err(reason) => refused.push((update, reason)),
        }
    }
    // a plain fetch writes the others and then fails for these (`partial`); an atomic one writes nothing
    if !partial && !refused.is_empty() {
        return Err(rejected(&refused, &[]));
    }
    let stopped = stop.is_some();
    let rejected = and_rejected(stop, &refused, &left_out);
    let mut file_sets: Vec<packed::Set> = Vec::new();
    for (update, change, old) in &writes {
        if to_file.contains(update.local.as_str()) {
            file_sets.push((update.local.clone(), update.oid, *old));
            continue;
        }
        let message = reflog_message(label, &update.local, *change);
        transaction.set_target(&update.local, update.oid, Some(&signature), &message).map_err(lock_error)?;
    }
    transaction.commit().map_err(lock_error)?;
    // libgit2's transaction is committed already: what fails now says what is done and what is not, so that the next fetch is
    // understood
    let by_libgit2 = || {
        let done = writes.iter().filter(|(update, ..)| !to_file.contains(update.local.as_str()));
        done.map(|(update, ..)| (update.local.as_str(), update.oid)).collect::<Vec<_>>()
    };
    let packed_ones = || file_sets.iter().map(|(name, id, _)| (name.as_str(), *id)).collect::<Vec<_>>();
    if let Some(deletion) = deletion
        && let Err(error) = finish_pruned(repo, deletion, &moves)
    {
        return Err(half_done(repo, error, &[by_libgit2(), of_moves(&moves), packed_ones()].concat(), deletes));
    }
    if let Err(error) = packed::update(repo, &file_sets) {
        return Err(half_done(repo, error, &[by_libgit2(), of_moves(&moves), packed_ones()].concat(), deletes));
    }
    Ok(Applied { unkept, note: None, rejected, refused: stopped || !refused.is_empty() })
}

/// Writes the first references of a repository that has none, as Git's clone does (`REF_TRANSACTION_FLAG_INITIAL`): all of
/// them at once in `packed-refs`, with no file and no reflog of their own. So every name can be kept, also one that is no file
/// name here, that differs only in capitals from another, or that is a folder of another (`top` beside `top/ic`, which Git
/// takes in a clone and nowhere else). `None`: this repository is not such a one, and [`apply`] has to
/// write them.
pub(crate) fn write_first(repo: &Repository, updates: &[Update]) -> Result<Option<Applied>> {
    let none_yet = || repo.references().is_ok_and(|mut references| references.next().is_none());
    if crate::ref_store::has_tables(repo.commondir()) || repo.commondir().join("packed-refs").exists() || !none_yet() {
        return Ok(None);
    }
    for name in updates.iter().map(|update| update.local.as_str()) {
        // (no file system and no libgit2 looks at the names here)
        if !is_a_name(name) {
            return Err(crate::process::git_error(
                format!("fatal: cannot write the references: '{}' is not a valid name", name.escape_debug()),
                128,
            ));
        }
    }
    let set: Vec<crate::network_packed::Set> =
        updates.iter().map(|update| (update.local.clone(), update.oid, None)).collect();
    crate::network_packed::update(repo, &set)?;
    Ok(Some(Applied { unkept: Vec::new(), note: None, rejected: None, refused: false }))
}

/// A copy of a branch or tag that the server has under other capitals now.
struct Move<'a> {
    old_name: &'a str,
    new_name: &'a str,
    /// What the new name was already (packed), if anything.
    old: Option<Oid>,
    new: Oid,
    message: String,
}

fn of_moves<'a>(moves: &[Move<'a>]) -> Vec<(&'a str, Oid)> {
    moves.iter().map(|one| (one.new_name, one.new)).collect()
}

/// `error`, and what it stopped: which of the references that were to be written (`wanted`) have their commit, which have not, and
/// which of those to prune are still there. The repository is asked, name by name.
fn half_done(repo: &Repository, error: anyhow::Error, wanted: &[(&str, Oid)], deletes: &[String]) -> anyhow::Error {
    let mut here = match crate::ref_store::own_names::ExactValues::read(repo) {
        Ok(here) => here,
        Err(unread) => {
            let text = format!("{error:#}\nWhat was written cannot be told: {unread:#}\nFetch again to finish.");
            return crate::process::git_error(text, 1);
        }
    };
    let list = |names: &[&str]| match names.len() {
        0 => "none".to_string(),
        1..=8 => names.join(", "),
        count => format!("{}, and {} more", names[..8].join(", "), count - 8),
    };
    let (done, open): (Vec<&(&str, Oid)>, Vec<_>) =
        wanted.iter().partition(|(name, id)| here.id(name).is_ok_and(|now| now == Some(*id)));
    let names = |all: Vec<&(&'_ str, Oid)>| list(&all.iter().map(|(name, _)| *name).collect::<Vec<_>>());
    // (what cannot be read may be there)
    let left: Vec<&str> =
        deletes.iter().map(String::as_str).filter(|name| here.id(name).map_or(true, |now| now.is_some())).collect();
    crate::process::git_error(
        format!(
            "{error:#}\nThe references that are up to date: {}.\nThe references not written: {}.\nThe references to prune that are \
             still there: {}.\nFetch again to finish.",
            names(done),
            names(open),
            list(&left)
        ),
        1,
    )
}

/// The references a prune deletes, locked; `None` when there are none.
fn lock_pruned(
    repo: &Repository,
    loose: &[String],
    packed_only: &[String],
    were: &HashMap<String, Oid>,
) -> Result<Option<Deletion>> {
    if loose.is_empty() && packed_only.is_empty() {
        return Ok(None);
    }
    // (one no reference can have is in `packed-refs` only)
    let (loose, odd): (Vec<String>, Vec<String>) = loose.iter().cloned().partition(|name| is_a_name(name));
    let ids = crate::native_write::format_of(repo)?;
    Deletion::lock(repo.commondir(), ids, &loose, &[packed_only, &odd].concat(), were, "fetch").map(Some)
}

/// Deletes them, their reflogs first, as Git does: a reference without its log is less harm than a log without its
/// reference. The new name of one that is only spelled in another way starts a reflog of its own, as after Git's fetch.
fn finish_pruned(repo: &Repository, deletion: Deletion, moves: &[Move<'_>]) -> Result<()> {
    crate::ref_store::remove_logs(repo, deletion.own_names());
    let moved: Vec<(&str, &str, Oid)> = moves.iter().map(|one| (one.old_name, one.new_name, one.new)).collect();
    deletion.finish_moving(repo, &moved)?;
    let mut files = crate::ref_store::own_names::OwnNames::of_refs(repo.commondir());
    for one in moves {
        // (the old copy stayed, as another program had written it: the disk would take that one's log for this line)
        if files.listed(one.new_name).is_ok_and(|listed| listed.is_none_or(|listed| listed == one.new_name)) {
            add_log_line(repo, one.new_name, one.old, one.new, &one.message);
        }
    }
    Ok(())
}

/// Locks a reference that is to be written. With `leave_out` (a plain fetch) one that is locked by somebody else, or
/// that another one is in the way of, is left out: the answer is why. Git writes the others then, and fails at the end
/// of the fetch. An atomic fetch stops.
fn lock(
    transaction: &mut git2::Transaction<'_>,
    current: &Current<'_>,
    name: &str,
    leave_out: bool,
) -> Result<Option<String>> {
    // (for every caller)
    if !is_a_name(name) {
        return Err(bad_name(name));
    }
    let why = match current.in_the_way(name).map_err(|error| crate::native_write::fatal(&error))? {
        Some(other) => {
            format!("'{other}' exists; cannot create '{name}'\nhint: a stale branch may be in the way; try pruning.")
        }
        None => match transaction.lock_ref(name) {
            Ok(()) => return Ok(None),
            // (reftables have one lock for all)
            Err(error) if error.code() == git2::ErrorCode::Locked && !current.has_tables() => {
                crate::config_value::said(&error)
            }
            Err(error) => return Err(lock_error(error)),
        },
    };
    let text = format!("error: cannot lock ref '{name}': {why}");
    if leave_out { Ok(Some(text)) } else { Err(crate::process::git_error(text, 1)) }
}

/// What Git says when some references are not updated: `refused` by the rules, `left_out` because they could not be locked.
fn rejected(refused: &[(&Update, Refusal)], left_out: &[String]) -> anyhow::Error {
    let mut text = left_out.join("\n");
    if refused.is_empty() {
        return crate::process::git_error(text, 1);
    }
    if !text.is_empty() {
        text.push('\n');
    }
    for (update, reason) in refused {
        let why = match reason {
            Refusal::NonFastForward => "non-fast-forward",
            Refusal::ClobbersTag => "would clobber existing tag",
        };
        text.push_str(&format!(" ! [rejected]        {} -> {} ({why})\n", update.source, update.local));
    }
    text.push_str(
        "error: some local refs could not be updated; try running\n 'git remote prune' to remove any old, conflicting branches",
    );
    crate::process::git_error(text, 1)
}

/// What a plain fetch fails with after it wrote the others: `stop`, and what else was not updated.
fn and_rejected(
    stop: Option<anyhow::Error>,
    refused: &[(&Update, Refusal)],
    left_out: &[String],
) -> Option<anyhow::Error> {
    let others = (!refused.is_empty() || !left_out.is_empty()).then(|| rejected(refused, left_out));
    match (stop, others) {
        (Some(stop), Some(others)) => Some(crate::process::git_error(format!("{stop}\n{others}"), 1)),
        (stop, others) => stop.or(others),
    }
}

/// What Git says when a reference is no longer what it was when the fetch looked.
pub(crate) fn moved(name: &str, now: Option<Oid>, expected: Option<Oid>) -> String {
    let shown = |id: Option<Oid>| id.map(|id| id.to_string()).unwrap_or_default();
    let text = match now {
        Some(_) if expected.is_none() => "reference already exists".to_string(),
        Some(_) => format!("is at {} but expected {}", shown(now), shown(expected)),
        None => format!("unable to resolve reference '{name}'"),
    };
    format!("error: cannot lock ref '{name}': {text}")
}

/// (a test changes here what the references are read from)
fn locks_are_held() -> Result<()> {
    crate::native_write::failpoint("fetch:locked").map_err(|e| crate::process::git_error(format!("fatal: {e}"), 128))
}

fn lock_error(error: git2::Error) -> anyhow::Error {
    crate::process::git_error(
        format!(
            "error: cannot update the references: {}\nhint: a stale branch may be in the way; try pruning.",
            crate::config_value::said(&error)
        ),
        1,
    )
}

// ---- with a reference-transaction hook ------------------------------------------------------------------------------

/// A fetch that ended before every reference was written: the error, and how many FETCH_HEAD entries (in the order of
/// `fetched_order`) Git has written by then. Git writes an entry just before it updates that entry's reference.
pub(crate) struct Stopped {
    pub error: anyhow::Error,
    pub entries_written: usize,
}

/// One `reference-transaction` call for a line, `state` being prepared, committed or aborted.
/// The one place the fetch announces a state to the `reference-transaction` hook (the pull's and the submodules' calls
/// go through it as well), so that a shared announcer can replace it.
pub(crate) fn announce_bytes(
    hooks: &mut HookSet,
    state: &str,
    lines: &[u8],
    strength: Strength,
    cancel: &Cancel,
) -> Result<()> {
    crate::native_write::hooks::announce_state(hooks, state, lines, strength, cancel).map(|_| ())
}

pub(crate) fn announce(
    hooks: &mut HookSet,
    state: &str,
    lines: &str,
    strength: Strength,
    cancel: &Cancel,
) -> Result<()> {
    announce_bytes(hooks, state, lines.as_bytes(), strength, cancel)
}

/// How the references of one fetch are announced to the hook and written, by the command it stands for (Git 2.56).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Batching {
    /// `git fetch` (what a pull runs): the pruned references are a transaction of their own, then the updated ones are
    /// one; a reference that is refused (not a fast-forward) is left out, the others are written, and the fetch fails
    /// after FETCH_HEAD is written.
    Plain,
    /// `git fetch --atomic` (the Fetch): the pruned and the updated references are one transaction; a refusal of a
    /// reference or of a hook writes nothing and leaves FETCH_HEAD empty.
    Atomic,
}

fn update_line(old: Option<Oid>, update: &Update) -> String {
    format!(
        "{} {} {}\n",
        old.map(|id| id.to_string()).unwrap_or_else(|| zero_beside(update.oid).to_string()),
        update.oid,
        update.local
    )
}

/// The writes in the order Git makes them: one for each FETCH_HEAD entry that has a local reference (`fetched_order`: the
/// local name of each entry, in the order of the entries); a write no entry names comes last.
fn write_order(writes: &[(&Update, Change, Option<Oid>)], fetched_order: &[Option<&str>]) -> Vec<usize> {
    // (a plan has each local name once)
    let mut left: HashMap<&str, usize> =
        writes.iter().enumerate().map(|(index, (update, ..))| (update.local.as_str(), index)).collect();
    let mut order: Vec<usize> = fetched_order.iter().flatten().filter_map(|local| left.remove(local)).collect();
    order.extend((0..writes.len()).filter(|&index| left.contains_key(writes[index].0.local.as_str())));
    order
}

/// One call that can refuse (`preparing`, `prepared`): a refusal is followed by the `aborted` calls of `then`, in order.
/// (After a Cancel that came before `preparing` there is nothing to take back: the hook has not heard of the transaction.)
fn gate(
    hooks: &mut HookSet,
    state: &str,
    lines: &str,
    then: &[&str],
    cancel: &Cancel,
) -> std::result::Result<(), anyhow::Error> {
    if state == "preparing" {
        cancel.check()?;
    }
    announce(hooks, state, lines, Strength::Aborts, cancel).inspect_err(|_| {
        for aborted in then {
            let _ = announce(hooks, "aborted", aborted, Strength::Reports, &Cancel::new());
        }
    })
}

fn free(hooks: &mut HookSet, state: &str, lines: &str) {
    let _ = announce(hooks, state, lines, Strength::Reports, &Cancel::new());
}

/// A fetch with an active `reference-transaction` hook, as Git 2.56 runs it (see [`Batching`]). Every transaction is
/// `preparing`, `prepared`, the write, `committed`; a hook that exits non-zero on `preparing` or `prepared` stops the
/// fetch, with `aborted` after it. A pruned reference that is in `packed-refs` makes Git run the transaction of that
/// file inside the first (each call comes twice); with only loose references Git's inner one ends at once with `aborted`.
/// A fetch with nothing to write announces one transaction with no reference. A reference that is already up to date is
/// not announced. Names that cannot be files here are declined by name, before anything is written.
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_with_hooks(
    repo: &Repository,
    label: &str,
    updates: &[Update],
    pruned: &Pruned,
    fetched_order: &[Option<&str>],
    batching: Batching,
    bad: Option<anyhow::Error>,
    hooks: &mut HookSet,
    cancel: &Cancel,
) -> std::result::Result<Applied, Stopped> {
    use crate::network_packed as packed;
    let deletes = &pruned.names[..];
    let all_entries = fetched_order.len();
    let stop = |error: anyhow::Error, entries_written: usize| Stopped { error, entries_written };
    let common = repo.commondir().to_path_buf();
    let without =
        left_out_for_the_hook(repo, updates, deletes, &packed::is_not_a_file_name).map_err(|error| stop(error, 0))?;
    let updates: Vec<Update> =
        updates.iter().filter(|update| !without.updates.contains(&update.local)).cloned().collect();
    let updates = &updates[..];
    let deletes: Vec<String> = deletes.iter().filter(|name| !without.deletes.contains(*name)).cloned().collect();
    let deletes = &deletes[..];
    let note = without.note();
    let signature = committer(repo).map_err(|error| {
        stop(crate::process::git_error(format!("fatal: {}", crate::config_value::said(&error)), 128), 0)
    })?;
    // what each reference is now, and what would change
    let mut refused = Vec::new();
    let mut writes: Vec<(&Update, Change, Option<Oid>)> = Vec::new();
    let current = Current::read(repo).map_err(|error| stop(error, 0))?;
    let bad = bad.or_else(|| bad_names(updates));
    let mut forward = Forward::new(repo, cancel);
    for update in updates.iter().filter(|update| is_a_name(&update.local)) {
        let old = current.id(&update.local).map_err(|error| stop(error, 0))?;
        match classify(&mut forward, update, old).map_err(|error| stop(error, 0))? {
            Ok(Change::Unchanged) => {}
            Ok(change) => writes.push((update, change, old)),
            Err(reason) => refused.push((update, reason)),
        }
    }
    let order = write_order(&writes, fetched_order);
    let mut sorted_deletes: Vec<String> = deletes.to_vec();
    sorted_deletes.sort();
    let deletes = &sorted_deletes[..];
    let ids = crate::native_write::format_of(repo).map_err(|error| stop(error, 0))?;
    let zero = ids.zero_hex();
    let del: String = deletes.iter().map(|name| format!("{zero} {zero} {name}\n")).collect();
    let upd: String = order.iter().map(|&index| update_line(writes[index].2, writes[index].0)).collect();
    let mut any_packed = false;
    for name in deletes {
        any_packed |= packed::read_packed(&common, ids, name).map_err(|error| stop(error, 0))?.is_some();
    }
    let has_deletes = !deletes.is_empty();
    // `FETCH_HEAD`: an atomic fetch that stops has written none of it, a plain one has all (but when the prune stops it)
    let kept = if batching == Batching::Atomic { 0 } else { all_entries };
    let remove = |repo: &Repository| -> std::result::Result<(), anyhow::Error> {
        lock_pruned(repo, deletes, &[], &pruned.were)?.map_or(Ok(()), |deletion| finish_pruned(repo, deletion, &[]))
    };
    // (the answer: why references were left out, which only a plain fetch does)
    let write = |repo: &Repository, with_deletes: bool| -> std::result::Result<Vec<String>, anyhow::Error> {
        let leave_out = batching == Batching::Plain;
        let deletion = if with_deletes { lock_pruned(repo, deletes, &[], &pruned.were)? } else { None };
        let mut transaction = repo.transaction().map_err(lock_error)?;
        // (a plain fetch has pruned since)
        let now = (leave_out && has_deletes).then(|| Current::read(repo)).transpose()?;
        let mut left_out = Vec::new();
        let mut locked = Vec::new();
        for &index in &order {
            match lock(&mut transaction, now.as_ref().unwrap_or(&current), &writes[index].0.local, leave_out)? {
                Some(why) => left_out.push(why),
                None => locked.push(index),
            }
        }
        // The hook has seen what each reference was, and that it must still be under the lock. (Git asks it only of a branch
        // that it moves; a tag, or a branch that appeared since, it overwrites: tests/native_moved_before_the_lock.rs)
        locks_are_held()?;
        let seen = (locked.len() > 100).then(|| Current::read(repo)).transpose()?;
        let mut kept = Vec::new();
        for index in locked {
            let (update, _, old) = &writes[index];
            let now = seen.as_ref().map_or_else(|| id_of(repo, &update.local), |seen| seen.id(&update.local))?;
            if now == *old {
                kept.push(index);
            } else if leave_out {
                left_out.push(moved(&update.local, now, *old));
            } else {
                return Err(crate::process::git_error(moved(&update.local, now, *old), 1));
            }
        }
        for index in kept {
            let (update, change, _) = &writes[index];
            let message = reflog_message(label, &update.local, *change);
            transaction.set_target(&update.local, update.oid, Some(&signature), &message).map_err(lock_error)?;
        }
        transaction.commit().map_err(lock_error)?;
        deletion.map_or(Ok(()), |deletion| finish_pruned(repo, deletion, &[]))?;
        Ok(left_out)
    };
    let (mut rejected_error, mut stopped) = (None, false);
    match batching {
        Batching::Atomic => {
            let all = format!("{del}{upd}");
            if bad.is_some() || !refused.is_empty() {
                // Git ends the transaction before it prepares it
                if !all.is_empty() {
                    free(hooks, "aborted", &all);
                }
                return Err(stop(bad.unwrap_or_else(|| rejected(&refused, &[])), 0));
            }
            let at = |error| stop(error, kept);
            gate(hooks, "preparing", &all, &[all.as_str()], cancel).map_err(at)?;
            if has_deletes && any_packed {
                gate(hooks, "preparing", &del, &[del.as_str()], cancel).map_err(at)?;
                gate(hooks, "prepared", &del, &[del.as_str()], cancel).map_err(at)?;
            } else if has_deletes {
                free(hooks, "aborted", &del);
            }
            let both = [del.as_str(), all.as_str()];
            let one = [all.as_str()];
            let then: &[&str] = if has_deletes && any_packed { &both } else { &one };
            gate(hooks, "prepared", &all, then, cancel).map_err(at)?;
            if let Err(error) = cancel.check().map_err(anyhow::Error::from).and_then(|()| write(repo, true)) {
                if has_deletes && any_packed {
                    free(hooks, "aborted", &del);
                }
                free(hooks, "aborted", &all);
                return Err(stop(error, kept));
            }
            if has_deletes && any_packed {
                free(hooks, "committed", &del);
            }
            free(hooks, "committed", &all);
        }
        Batching::Plain => {
            if has_deletes {
                let at = |error| stop(error, 0);
                gate(hooks, "preparing", &del, &[del.as_str()], cancel).map_err(at)?;
                if any_packed {
                    gate(hooks, "preparing", &del, &[del.as_str()], cancel).map_err(at)?;
                    gate(hooks, "prepared", &del, &[del.as_str()], cancel).map_err(at)?;
                    gate(hooks, "prepared", &del, &[del.as_str(), del.as_str()], cancel).map_err(at)?;
                } else {
                    free(hooks, "aborted", &del);
                    gate(hooks, "prepared", &del, &[del.as_str()], cancel).map_err(at)?;
                }
                if let Err(error) = remove(repo) {
                    free(hooks, "aborted", &del);
                    return Err(stop(error, 0));
                }
                free(hooks, "committed", &del);
                if any_packed {
                    free(hooks, "committed", &del);
                }
            }
            let at = |error| stop(error, kept);
            gate(hooks, "preparing", &upd, &[upd.as_str()], cancel).map_err(at)?;
            gate(hooks, "prepared", &upd, &[upd.as_str()], cancel).map_err(at)?;
            let left_out = match cancel.check().map_err(anyhow::Error::from).and_then(|()| write(repo, false)) {
                Ok(left_out) => left_out,
                Err(error) => {
                    free(hooks, "aborted", &upd);
                    return Err(stop(error, kept));
                }
            };
            // (Git names those it left out here, too)
            free(hooks, "committed", &upd);
            stopped = bad.is_some();
            rejected_error = and_rejected(bad, &refused, &left_out);
        }
    }
    Ok(Applied { unkept: Vec::new(), note, rejected: rejected_error, refused: stopped || !refused.is_empty() })
}

/// `remote.<name>.followRemoteHEAD` (else `fetch.followRemoteHEAD`): what a fetch does with `refs/remotes/<name>/HEAD`
/// (Git 2.56).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FollowHead {
    /// Never touches it.
    Never,
    /// Creates it, as a link to the remote's own HEAD branch, when it is missing (the default).
    Create,
    /// Moves it to the remote's HEAD branch whenever that differs.
    Always,
    /// Creates it when it is missing; when it differs, says so and changes nothing (`warn`, and `warn-if-not-<branch>`,
    /// which keeps quiet while the remote's HEAD branch is `<branch>`).
    Warn(Option<String>),
}

impl FollowHead {
    /// The setting and, when its value is not one Git knows (the keywords are exact, `WARN` is not `warn`), the warning
    /// Git prints before it goes on with the default.
    pub(crate) fn of(config: &git2::Config, remote: &str) -> (FollowHead, Option<String>) {
        // (one that is not text is a word Git does not know)
        let read = |name: &str| crate::config_value::bytes(config, name).ok().flatten();
        let value = read(&format!("remote.{remote}.followRemoteHEAD")).or_else(|| read("fetch.followRemoteHEAD"));
        let value = value.map(|value| String::from_utf8_lossy(&value).into_owned());
        match value.as_deref() {
            None => (FollowHead::Create, None),
            Some("never") => (FollowHead::Never, None),
            Some("create") => (FollowHead::Create, None),
            Some("always") => (FollowHead::Always, None),
            Some("warn") => (FollowHead::Warn(None), None),
            Some(text) if text.starts_with("warn-if-not-") => {
                (FollowHead::Warn(Some(text["warn-if-not-".len()..].to_string())), None)
            }
            Some(text) => (
                FollowHead::Create,
                Some(format!(
                    "warning: unrecognized followRemoteHEAD value '{}' ignored",
                    crate::config_value::without_sign_in(text)
                )),
            ),
        }
    }
}

/// What `warn` says when `refs/remotes/<remote>/HEAD` is not where the remote's HEAD branch is: the advice (unless
/// `advice.fetchRemoteHEADWarn` is off) and the sentence (`native_fetch_differences`).
fn head_differs_warning(
    repo: &Repository,
    remote: &str,
    remote_branch: &str,
    current: &Option<String>,
    advice: bool,
) -> String {
    let mut text = String::new();
    let shown = crate::config_value::shown_address(remote);
    if advice {
        text.push_str(&format!(
            "The next line is about the branch that '{shown}' names as its default, and changes none of yours. It comes from \
the setting remote.{shown}.followRemoteHEAD or fetch.followRemoteHEAD; with the value warn-if-not-{remote_branch} it stays away \
until the default is another branch.\n"
        ));
    }
    let prefix = format!("refs/remotes/{remote}/");
    let local = match current {
        Some(target) => format!("here '{}' is noted for it", target.strip_prefix(&prefix).unwrap_or(target)),
        None => {
            let id = repo
                .find_reference(&format!("refs/remotes/{remote}/HEAD"))
                .ok()
                .and_then(|reference| reference.target())
                .map(|id| id.to_string())
                .unwrap_or_default();
            format!("here a single commit is noted for it, {id}")
        }
    };
    text.push_str(&format!("The default branch of '{shown}' is '{remote_branch}'; {local}."));
    text
}

/// The reflog's line for a remote's HEAD that was pointed at a branch (Git: "fetch"), which libgit2 writes for none but the
/// repository's own HEAD.
fn log_followed_head(repo: &Repository, name: &str, old: Option<Oid>) {
    if let Ok(new) = repo.refname_to_id(name) {
        add_log_line(repo, name, old, new, "fetch");
    }
}

/// A line in the reflog of a reference that was written past libgit2. As with every reflog, one that cannot be written stops
/// nothing. (Reftables hold theirs themselves.)
fn add_log_line(repo: &Repository, name: &str, old: Option<Oid>, new: Oid, message: &str) {
    use crate::ref_store::{log_file, log_identity};
    use std::io::Write;
    let common = repo.commondir();
    let (false, Ok(who)) = (crate::ref_store::has_tables(common), committer(repo)) else { return };
    let log = log_file(common, name);
    let Ok(config) = repo.config() else { return };
    let made = match config_value::text(&config, "core.logAllRefUpdates") {
        // (of tags only `always` makes one)
        Ok(Some(all)) if all.eq_ignore_ascii_case("always") => true,
        _ if name.starts_with("refs/tags/") => false,
        Ok(None) => !repo.is_bare(),
        Ok(setting) => crate::ref_store::logs_head(&setting),
        // (no value: true)
        Err(unusable) => unusable.why == config_value::Why::NoValue,
    };
    if !made && !log.is_file() {
        return;
    }
    if let Ok(mut file) = crate::native_write::sharing::open_log(&log) {
        let _ = writeln!(file, "{} {new} {}\t{message}", old.unwrap_or(zero_beside(new)), log_identity(&who));
    }
}

/// After a fetch of all of a remote's branches: `refs/remotes/<remote>/HEAD` follows the remote's HEAD branch, which is
/// `target` here (its remote-tracking branch). Git announces it to the `reference-transaction` hook as one more
/// transaction: `preparing` with the link as the new value (the line has no old value, it reads all zeros), and, when
/// the link is created or moved, `prepared` and `committed`; a hook that refuses stops the fetch (after FETCH_HEAD was
/// written) with `aborted`. Returns what `warn` has to say, if anything.
pub(crate) fn follow_remote_head(
    repo: &Repository,
    mut hooks: Option<&mut HookSet>,
    remote: &str,
    target: &str,
    mode: &FollowHead,
    cancel: &Cancel,
) -> Result<Option<String>> {
    if matches!(mode, FollowHead::Never) || repo.find_reference(target).is_err() {
        return Ok(None);
    }
    let zero = crate::native_write::format_of(repo)?.zero_hex();
    let name = format!("refs/remotes/{remote}/HEAD");
    let current = found(repo, &name)?.map(|reference| reference.symbolic_target().ok().flatten().map(str::to_string));
    if let FollowHead::Warn(quiet_for) = mode
        && let Some(now) = &current
        && now.as_deref() != Some(target)
    {
        // a link that points elsewhere: a word, and nothing changes; Git still asks the hook (`preparing` only)
        let remote_branch = target.strip_prefix(&format!("refs/remotes/{remote}/")).unwrap_or(target);
        if quiet_for.as_deref() == Some(remote_branch) {
            return Ok(None);
        }
        if let Some(hooks) = hooks.as_deref_mut() {
            let line = format!("{zero} ref:{target} {name}\n");
            gate(hooks, "preparing", &line, &[line.as_str()], cancel)?;
        }
        let advice =
            repo.config().ok().and_then(|config| config.get_bool("advice.fetchRemoteHEADWarn").ok()).unwrap_or(true);
        return Ok(Some(head_differs_warning(repo, remote, remote_branch, now, advice)));
    }
    let needs = match mode {
        // (also when it is right already: tests/native_fetch_hooks.rs)
        FollowHead::Always => true,
        _ => current.is_none(),
    };
    let line = format!("{zero} ref:{target} {name}\n");
    if let Some(hooks) = hooks.as_deref_mut() {
        gate(hooks, "preparing", &line, &[line.as_str()], cancel)?;
        if !needs {
            return Ok(None);
        }
        gate(hooks, "prepared", &line, &[line.as_str()], cancel)?;
    } else if !needs {
        return Ok(None);
    }
    let old = repo.refname_to_id(&name).ok();
    let written =
        repo.reference_symbolic(&name, target, true, "fetch: the remote's HEAD").map(|_| ()).map_err(|error| {
            crate::process::git_error(format!("error: cannot update {name}: {}", crate::config_value::said(&error)), 1)
        });
    if written.is_ok() {
        log_followed_head(repo, &name, old);
    }
    if let Some(hooks) = hooks {
        match &written {
            Ok(()) => free(hooks, "committed", &line),
            Err(_) => free(hooks, "aborted", &line),
        }
    }
    written.map(|()| None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oid(byte: u8) -> Oid {
        Oid::from_bytes(&[byte; 20]).unwrap()
    }

    fn head(name: &str, byte: u8) -> RemoteRef {
        RemoteRef { name: name.to_string(), oid: oid(byte), symref_target: None, valid_text: true }
    }

    fn specs(list: &[&str]) -> Vec<Spec> {
        list.iter().map(|text| Spec::parse(text).unwrap()).collect()
    }

    #[test]
    fn refspecs_map_names_both_ways() {
        let spec = Spec::parse("+refs/heads/*:refs/remotes/origin/*").unwrap();
        assert!(spec.force && spec.is_glob());
        assert_eq!(spec.local_name("refs/heads/feature/x").as_deref(), Some("refs/remotes/origin/feature/x"));
        assert_eq!(spec.local_name("refs/tags/v1"), None);
        assert_eq!(spec.remote_name("refs/remotes/origin/main").as_deref(), Some("refs/heads/main"));
        assert_eq!(spec.remote_name("refs/heads/main"), None);
        let exact = Spec::parse("refs/heads/main:refs/remotes/o/main").unwrap();
        assert!(!exact.force && !exact.is_glob());
        assert_eq!(exact.local_name("refs/heads/main").as_deref(), Some("refs/remotes/o/main"));
        assert_eq!(exact.local_name("refs/heads/other"), None);
        assert!(Spec::parse("refs/heads/*:refs/remotes/o/x").is_none());
        assert!(Spec::parse("").is_none());
        assert_eq!(Spec::parse("HEAD").unwrap().dst, None);
    }

    #[test]
    fn a_plan_lists_the_references_the_specs_match() {
        let heads = vec![
            head("HEAD", 1),
            head("refs/heads/main", 1),
            head("refs/heads/topic", 2),
            head("refs/tags/v1", 3),
            head("refs/tags/v1^{}", 4),
        ];
        let found =
            plan(&specs(&["+refs/heads/*:refs/remotes/origin/*"]), &[], &heads, TagMode::Auto, &|_| false).unwrap();
        let names: Vec<&str> = found.updates.iter().map(|update| update.local.as_str()).collect();
        assert_eq!(names, ["refs/remotes/origin/main", "refs/remotes/origin/topic"]);
        assert!(found.updates.iter().all(|update| update.force));
        assert_eq!(found.fetched.len(), 2);
        let all =
            plan(&specs(&["+refs/heads/*:refs/remotes/origin/*"]), &[], &heads, TagMode::All, &|_| false).unwrap();
        assert!(
            all.updates.iter().any(|update| update.local == "refs/tags/v1" && update.oid == oid(3) && !update.force)
        );
        assert_eq!(
            plan(&specs(&["refs/heads/missing:refs/remotes/o/missing"]), &[], &heads, TagMode::No, &|_| false),
            Err("couldn't find remote ref refs/heads/missing".to_string())
        );
        let head_only = plan(&specs(&["HEAD"]), &[], &heads, TagMode::No, &|_| false).unwrap();
        assert!(head_only.updates.is_empty());
        assert_eq!(head_only.fetched, vec![Fetched { source: "HEAD".into(), oid: oid(1), local: None }]);
    }

    #[test]
    fn a_negative_refspec_leaves_matching_references_out_of_the_plan_and_of_prune() {
        let heads = vec![head("refs/heads/main", 1), head("refs/heads/secret/x", 2), head("refs/tags/hidden", 3)];
        let list = specs(&["+refs/heads/*:refs/remotes/origin/*", "^refs/heads/secret/*", "^refs/tags/hidden"]);
        assert!(
            list[1].negative && list[1].dst.is_none() && Spec::parse("^a:b").is_none() && Spec::parse("^").is_none()
        );
        let found = plan(&list, &[], &heads, TagMode::All, &|_| false).unwrap();
        let names: Vec<&str> = found.updates.iter().map(|update| update.local.as_str()).collect();
        assert_eq!(names, ["refs/remotes/origin/main"]);
        assert_eq!(found.fetched.len(), 1);
        // a copy of an excluded reference that the remote no longer shows is not pruned (nor is any reference that matches)
        let locals: Vec<String> =
            ["refs/remotes/origin/secret/gone", "refs/remotes/origin/gone"].iter().map(|s| s.to_string()).collect();
        let texts =
            ["+refs/heads/*:refs/remotes/origin/*", "^refs/heads/secret/*", "^refs/tags/hidden"].map(str::as_bytes);
        let table = crate::native_write::remote_rules::Table::read(texts, Format::Sha1).unwrap();
        let keeps = |name: &str| table.keeps(name.as_bytes());
        assert_eq!(stale(&list, &[head("refs/heads/main", 1)], &locals, &keeps), ["refs/remotes/origin/gone"]);
    }

    #[test]
    fn tags_that_point_into_local_history_are_followed() {
        let heads = vec![
            head("refs/tags/v1", 3),
            head("refs/tags/v1^{}", 4),
            head("refs/tags/light", 5),
            head("refs/tags/far", 6),
        ];
        let nothing = Plan::default();
        let exists = |id: Oid| id == oid(4) || id == oid(5);
        let has_ref = |_: &str| false;
        let followed = followed_tags(&heads, &nothing, &exists, &has_ref);
        let names: Vec<&str> = followed.iter().map(|update| update.local.as_str()).collect();
        assert_eq!(names, ["refs/tags/v1", "refs/tags/light"]);
        // an existing tag is not touched
        let has_v1 = |name: &str| name == "refs/tags/v1";
        let again = followed_tags(&heads, &nothing, &exists, &has_v1);
        assert_eq!(again.len(), 1);
    }

    #[test]
    fn what_the_other_side_cannot_read_stops_who_asks_for_it() {
        let asked = |name: &str, rules: &[&str], merges: &[&str], all_tags: bool| {
            let merges: Vec<String> = merges.iter().map(|merge| merge.to_string()).collect();
            let merges: Vec<&String> = merges.iter().collect();
            let heads = [head("refs/heads/main", 1), head(name, 0)];
            unreadable(&specs(rules), &heads, &merges, all_tags).is_some()
        };
        let (all, main) = ("refs/heads/*:refs/remotes/origin/*", "refs/heads/main:refs/remotes/origin/main");
        assert!(asked("refs/heads/b", &[all], &[], false) && !asked("refs/heads/b", &[main], &[], false));
        assert!(asked("refs/heads/b", &[main], &["refs/heads/b"], false));
        assert!(!asked("refs/heads/b", &[all, "^refs/heads/b"], &[], false));
        assert!(asked("refs/tags/t", &[all], &[], true) && !asked("refs/tags/t", &[all], &[], false));
        // a folder that could not be opened: whatever could be in it
        assert!(asked("refs/heads/d/", &[all], &[], false) && asked("refs/heads/", &[all], &[], false));
        assert!(asked("refs/heads/d/", &["refs/heads/d/x*:refs/x/*"], &[], false));
        assert!(asked("refs/heads/", &[main], &[], false) && asked("refs/tags/v1/", &[main], &[], true));
        assert!(!asked("refs/heads/d/", &[main], &[], false) && !asked("refs/tags/v1/", &[all], &[], false));
        assert!(!asked("refs/heads/d/", &[all, "^refs/heads/d/*"], &[], false));
    }

    #[test]
    fn prune_finds_copies_of_references_the_remote_dropped() {
        let heads = vec![head("refs/heads/main", 1)];
        let locals: Vec<String> =
            ["refs/remotes/origin/main", "refs/remotes/origin/gone", "refs/remotes/other/x", "refs/heads/local"]
                .iter()
                .map(|s| s.to_string())
                .collect();
        let found = stale(&specs(&["+refs/heads/*:refs/remotes/origin/*"]), &heads, &locals, &|_| false);
        assert_eq!(found, ["refs/remotes/origin/gone"]);
    }

    fn account() -> (String, String) {
        ("Account Name".to_string(), "account@host.example".to_string())
    }

    #[test]
    fn the_reflog_identity_is_chosen_as_git_chooses_it() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| pairs.iter().find(|(key, _)| *key == name).map(|(_, value)| value.to_string())
        };
        let some = |text: &str| Some(text.to_string());
        // environment, then configuration, then EMAIL, then the account; one half does not drag the other along
        let both = env(&[("GIT_COMMITTER_NAME", "Env N"), ("GIT_COMMITTER_EMAIL", "env@example.com")]);
        assert_eq!(
            choose_ident(&both, some("Cfg"), some("cfg@example.com"), account),
            ("Env N".into(), "env@example.com".into())
        );
        let none = env(&[]);
        assert_eq!(
            choose_ident(&none, some("Cfg"), some("cfg@example.com"), account),
            ("Cfg".into(), "cfg@example.com".into())
        );
        let mail = env(&[("EMAIL", "mail@example.com")]);
        assert_eq!(choose_ident(&mail, some("Cfg"), None, account), ("Cfg".into(), "mail@example.com".into()));
        assert_eq!(choose_ident(&none, some("Cfg"), None, account), ("Cfg".into(), "account@host.example".into()));
        assert_eq!(
            choose_ident(&none, None, some("cfg@example.com"), account),
            ("Account Name".into(), "cfg@example.com".into())
        );
        assert_eq!(choose_ident(&none, None, None, account), ("Account Name".into(), "account@host.example".into()));
        // an empty value is not a value
        assert_eq!(
            choose_ident(&none, some("  "), some(""), account),
            ("Account Name".into(), "account@host.example".into())
        );
        assert!(account_ident().0 != "noreply@localhost" && !account_ident().1.contains("noreply"));
    }

    #[test]
    fn reflog_messages_follow_git() {
        assert_eq!(reflog_message("fetch origin", "refs/remotes/origin/x", Change::New), "fetch origin: storing head");
        assert_eq!(
            reflog_message("fetch origin", "refs/remotes/origin/x", Change::FastForward),
            "fetch origin: fast-forward"
        );
        assert_eq!(reflog_message("fetch origin", "refs/tags/v1", Change::New), "fetch origin: storing tag");
        // a pull's fetch writes the command's own action instead of "fetch <remote>"
        assert_eq!(
            reflog_message("pull --progress --ff-only --no-rebase", "refs/remotes/origin/x", Change::FastForward),
            "pull --progress --ff-only --no-rebase: fast-forward"
        );
        assert_eq!(
            reflog_message("fetch origin", "refs/remotes/origin/x", Change::Forced),
            "fetch origin: forced-update"
        );
    }

    /// With a hook, only the names that no file can have are left out, and named when they would have changed; the disk is not
    /// asked for them. (On Windows with a real fetch: tests/native_refnames.rs)
    #[test]
    fn with_a_hook_only_a_name_that_no_file_can_have_is_left_out() {
        let root = std::env::temp_dir().join(format!("simplegit-refs-hook-{}", crate::revisions::unique_name()));
        std::fs::create_dir_all(&root).unwrap();
        let repo = Repository::init(&root).unwrap();
        let old = Oid::from_str("1111111111111111111111111111111111111111").unwrap();
        let new = Oid::from_str("2222222222222222222222222222222222222222").unwrap();
        let full = |name: &str| format!("refs/remotes/origin/{name}");
        let text = format!("{old} {}\n{new} {}\n{old} {}\n", full("aux"), full("con"), full("nul"));
        std::fs::write(root.join(".git").join("packed-refs"), text).unwrap();
        let update = |name: &str| Update { local: full(name), oid: new, force: true, source: String::new() };
        let is_impossible = |name: &str| ["aux", "con", "nul", "prn"].iter().any(|last| name.ends_with(last));
        let updates = [update("aux"), update("con"), update("main"), update("prn")];
        let deletes = [full("nul"), full("gone")];
        let left_out = left_out_for_the_hook(&repo, &updates, &deletes, &is_impossible).unwrap();
        assert_eq!(left_out.updates, HashSet::from([full("aux"), full("con"), full("prn")]));
        assert_eq!(left_out.deletes, HashSet::from([full("nul")]));
        assert_eq!(left_out.no_files, [full("aux"), full("prn")], "con is what the server has");
        let said = left_out.note().unwrap();
        assert!(said.contains("Not fetched: refs/remotes/origin/aux, refs/remotes/origin/prn. Each"), "{said}");
        assert!(said.contains("Not deleted: refs/remotes/origin/nul. This name"), "{said}");
        let nothing = left_out_for_the_hook(&repo, &updates[2..3], &deletes[1..], &is_impossible).unwrap();
        assert!(nothing.updates.is_empty() && nothing.deletes.is_empty() && nothing.note().is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// With `packed-refs.lock` held, a name that cannot be a file fails, and the message says which references the
    /// transaction already wrote (it is committed) and which were not.
    #[cfg(windows)]
    #[test]
    fn a_held_packed_refs_lock_says_which_references_were_written() {
        let root = std::env::temp_dir().join(format!("simplegit-refs-lock-{}", crate::revisions::unique_name()));
        std::fs::create_dir_all(&root).unwrap();
        let repo = Repository::init(&root).unwrap();
        let signature = Signature::now("Ann", "ann@example.com").unwrap();
        let tree = repo.find_tree(repo.index().unwrap().write_tree().unwrap()).unwrap();
        let commit = repo.commit(Some("HEAD"), &signature, &signature, "one", &tree, &[]).unwrap();
        std::fs::write(root.join(".git").join("packed-refs.lock"), "").unwrap();
        let update = |name: &str| Update {
            local: format!("refs/remotes/origin/{name}"),
            oid: commit,
            force: true,
            source: format!("refs/heads/{name}"),
        };
        let error = apply(
            &repo,
            "fetch origin",
            &[update("main"), update("a<b")],
            &Pruned::default(),
            false,
            None,
            &Cancel::new(),
        )
        .err()
        .expect("the lock is held");
        let said = format!("{error:#}");
        assert!(said.contains("packed-refs.lock"), "{said}");
        assert!(said.contains("up to date: refs/remotes/origin/main"), "{said}");
        assert!(said.contains("not written") && said.contains("refs/remotes/origin/a<b"), "{said}");
        assert!(repo.find_reference("refs/remotes/origin/main").is_ok(), "the written reference is there");
        let _ = std::fs::remove_dir_all(&root);
    }
}
