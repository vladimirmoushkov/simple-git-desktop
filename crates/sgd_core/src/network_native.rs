//! Clone, fetch, push and force-with-lease of the built-in engine, on libgit2's own transports (WinHTTP, SecureTransport
//! or OpenSSL for HTTPS; libssh2 for SSH; its local transport for paths). No Git program is looked for or started.
//!
//! The pieces: [`crate::network_conn`] connects and signs in, [`crate::network_policy`] refuses what libgit2 cannot do,
//! [`crate::network_refs`] decides what the references become, [`crate::network_pull`] moves the branch, the index and the
//! working folder when a pull has to fast-forward. Here is the order of things.
//!
//! Fetch downloads the objects first (libgit2 `Remote::download`, cancellable through its progress callback), then
//! checks that nothing was cancelled and changes every reference in one transaction. A cancellation before the transfer,
//! during the pack or after the download leaves every reference as it was; after the download the complete pack stays in
//! the object store, as it does when Git is stopped there.
//!
//! Push can be stopped only until the negotiation ends (`push_negotiation`): that is where the remote's current values
//! are known, so it is also where a fast-forward check and a force-with-lease check are made. Once the pack is on its
//! way the call reports `can_cancel: false`, a cancellation request is ignored, and the outcome (done or an error naming
//! what the remote refused) is never reported as "nothing changed".

use crate::Git;
use crate::ancestry::{Forward, leads_to};
use crate::cancel::{Cancel, invalid_argument};
use crate::config_value::{self, Choose, Read, Setting, Unusable, Why};
use crate::connectivity::Lost;
use crate::errors::{GitError, git_error, unsupported_error};
use crate::model::{PushPlan, PushQuestion, PushTarget, RemoteRewrite, RepositoryLocation};
use crate::native_write::commit::transaction_line;
use crate::native_write::config_text::ConfigEdit;
use crate::native_write::guards::{UseKind, UsesOf, folder_of, used_branches};
use crate::native_write::hooks::{HookSet, RefTransaction, Strength};
use crate::native_write::init::{Made, check_formats};
use crate::native_write::remote_rules::{self, Found, Table};
use crate::network_auth::service_of;
use crate::network_conn::Link;
use crate::network_current::Current;
use crate::network_error::{PushEnd, PushUnsure, http_status};
use crate::network_policy::protections::{check_passwords, has_password};
use crate::network_policy::{Denial, allowed_address, check_local_push_target, local_path, repository_address};
use crate::network_push_notes::PushNotes;
use crate::network_refs::{self, Plan, RemoteRef, Spec, TagMode, Update, apply, followed_tags, plan, stale};
use crate::network_sign_in_scope::{repository_key, scope_for};
use crate::object_id::Format;
use crate::parse::{ensure_object_id, operation};
use crate::paths::full_path;
use crate::progress::{Progress, parse_progress};
use crate::repository::require_worktree;
use crate::transport::{AuthenticationProfiles, GitAuthentication, authentication_for};
use anyhow::Result;
use git2::build::CheckoutBuilder;
use git2::{AtWork, AutotagOption, Config, FetchOptions, Oid, PushOptions, Repository};
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

/// What a transfer into a staging folder needs besides the address and the folders (see [`Git::clone_to_stage`]).
#[derive(Clone, Copy)]
pub(crate) struct CloneOptions<'a> {
    pub progress: Option<&'a dyn Fn(Progress)>,
    pub cancel: &'a Cancel,
    pub profile: Option<&'a GitAuthentication>,
    /// The value of `GIT_PROTOCOL_FROM_USER` for the policy: a submodule clone is not the person's own request (`Some(false)`).
    pub from_user: Option<bool>,
    /// The new repository takes the object format of its source; else a source with SHA-256 names is refused.
    pub follow_format: bool,
    /// The settings of the repository that a submodule is cloned for: `transfer.credentialsInUrl` counts there too. (Git goes
    /// by the settings of the person and the system only.)
    pub above: Option<&'a Config>,
}

/// The working state of one network operation.
struct Engine<'a> {
    git: &'a Git,
    repo: Repository,
    config: Config,
    cancel: &'a Cancel,
    location: &'a RepositoryLocation,
    progress: Option<&'a dyn Fn(Progress)>,
    /// What the operation has to say to the person when it ends (references left out): shown beside the result.
    notices: std::cell::RefCell<Vec<String>>,
    /// What the last fetch saw of the remote: its HEAD and its branches (for a clone made by this engine).
    seen: std::cell::RefCell<Option<Seen>>,
    /// The references that the last fetch left out, because the history of the remote is cut off there (`network_cuts.rs`).
    behind_an_end: std::cell::RefCell<HashSet<String>>,
    /// A clone's own fetch takes every tag in the first transfer, as `git clone` does (no later request for tags the pack
    /// did not carry), whatever `remote.<name>.tagopt` says.
    all_tags: std::cell::Cell<bool>,
    /// `GIT_PROTOCOL_FROM_USER` for this fetch's protocol check: a submodule's clone or update is not the person's own request.
    from_user: Option<bool>,
    /// The repository is a clone's, still empty, and takes the object format of the server.
    follow_format: bool,
    /// The fetch is that of the person's own clone.
    persons_clone: bool,
    /// Git's `GIT_REFLOG_ACTION` while a pull runs ("pull --ff-only --no-rebase"): the fetch of a pull writes it, instead of
    /// "fetch <remote>", into the reflogs of the references it updates.
    action: Option<String>,
    /// `core.fsync` of the repository counts while this lives.
    _flushes: crate::native_write::flush::Scope,
    _sharing: crate::native_write::sharing::Scope,
}

/// The remote's HEAD and branches, as the last `fetch` read them (`total`: how many references it showed).
struct Seen {
    head: Option<RemoteRef>,
    branches: Vec<(String, Oid)>,
    total: usize,
}

pub(crate) fn open_repository(git: &Git, location: &RepositoryLocation) -> Result<Repository> {
    git.config_context()
        .activate()
        .map_err(|reason| unsupported_error("reach a remote", reason.reason().to_string()))?;
    // The checkout may be reached through a junction or a link: libgit2 then creates its files (the pack of a fetch, with
    // an exclusive create) by that path, which some systems answer with "The file exists". The resolved folder is the same
    // folder.
    Repository::open(crate::native_write::resolved_folder(location.command_directory()))
        .map_err(|error| git_error(format!("fatal: {}", crate::config_value::said(&error)), 128))
}

pub(crate) fn is_missing_remote(name: &str) -> anyhow::Error {
    let name = config_value::shown_address(name);
    git_error(
        format!(
            "fatal: '{name}' does not appear to be a git repository\nfatal: Could not read from remote repository.\n\n\
             Please make sure you have the correct access rights\nand the repository exists."
        ),
        128,
    )
}

/// The refspec that libgit2 says is none, without the sign-in of an address that was pasted there.
fn invalid_refspec(error: &git2::Error) -> Option<String> {
    let spec = error.message().strip_prefix('\'')?.strip_suffix("' is not a valid refspec.")?;
    Some(config_value::without_sign_in(spec).escape_debug().to_string())
}

/// The `url.<base>.<suffix>` rules: each base with its values, the bases in the order they were first named. All of it is
/// bytes, as in Git: a rule that is not text and does not fit an address does not matter to it.
fn url_rules(config: &Config, suffix: &str) -> Read<Vec<(Vec<u8>, Vec<Setting>)>> {
    let mut rules: Vec<(Vec<u8>, Vec<Setting>)> = Vec::new();
    for setting in config_value::settings(config, "url", suffix)? {
        // (Git and libgit2 end at a rule without a value)
        setting.bytes()?;
        let Some(base) = setting.middle.clone() else { continue };
        match rules.iter_mut().find(|(known, _)| *known == base) {
            Some((_, values)) => values.push(setting),
            None => rules.push((base, vec![setting])),
        }
    }
    Ok(rules)
}

/// The replacement of the longest `url.<base>.<suffix>` prefix that `address` starts with, as Git does it: of two
/// equally long prefixes the one whose base was named first wins, and an empty value starts every address. Git goes on
/// with the bytes this gives; when they are not text, the setting they come from is refused by name (`from` is the
/// address's own).
fn replace_prefix(config: &Config, address: &[u8], from: &str, suffix: &str) -> Read<Option<String>> {
    let rules = url_rules(config, suffix)?;
    let mut best: Option<(&[u8], &[u8], &Setting)> = None;
    for (base, values) in &rules {
        for setting in values {
            if let Some(rest) = address.strip_prefix(setting.bytes()?)
                && best.is_none_or(|(_, longest, _)| rest.len() < longest.len())
            {
                best = Some((base, rest, setting));
            }
        }
    }
    let Some((base, rest, rule)) = best else { return Ok(None) };
    match String::from_utf8([base, rest].concat()) {
        Ok(text) => Ok(Some(text)),
        Err(_) if std::str::from_utf8(address).is_err() && std::str::from_utf8(base).is_ok() => {
            Err(Unusable { setting: from.to_string(), why: Why::NotText })
        }
        Err(_) => Err(rule.unusable(Why::NotText)),
    }
}

/// `url.<base>.insteadOf` applied to an address (the longest matching prefix wins).
pub(crate) fn instead_of(config: &Config, url: &str) -> Read<String> {
    Ok(replace_prefix(config, url.as_bytes(), url, "insteadof")?.unwrap_or_else(|| url.to_string()))
}

/// The same for an address that something is sent to: `pushInsteadOf` counts before `insteadOf`.
pub(crate) fn push_instead_of(config: &Config, url: &str) -> Read<String> {
    match replace_prefix(config, url.as_bytes(), url, "pushinsteadof")? {
        Some(address) => Ok(address),
        None => instead_of(config, url),
    }
}

/// `remote.<name>.url` or `.pushurl` as Git lists them: an empty value empties the list before it.
fn address_list(config: &Config, key: &str) -> Read<Vec<Setting>> {
    let mut values = config_value::all(config, key)?;
    for value in &values {
        value.bytes()?;
    }
    if let Some(last_empty) = values.iter().rposition(|value| value.value.as_deref() == Some(b"")) {
        values.drain(..=last_empty);
    }
    Ok(values)
}

/// The address Git makes of a setting with `insteadOf`.
fn rewritten(config: &Config, setting: &Setting) -> Read<String> {
    match replace_prefix(config, setting.bytes()?, &setting.name, "insteadof")? {
        Some(address) => Ok(address),
        None => setting.text().map(String::from),
    }
}

/// The address Git fetches from: the first of `remote.<name>.url`, after `insteadOf`. The
/// others, and the ones to push to, do not matter to a fetch. (libgit2 reports the last one.)
pub(crate) fn fetch_address(config: &Config, name: &str) -> Read<Option<String>> {
    let urls = address_list(config, &format!("remote.{name}.url"))?;
    urls.first().map(|url| rewritten(config, url)).transpose()
}

/// The addresses Git pushes to, all of them: the `pushurl`s after `insteadOf` (`pushInsteadOf` never touches them);
/// without one, the `url`s a `pushInsteadOf` rule matches as they are written, those only; without such a rule, the `url`s
/// after `insteadOf`. One that cannot be read is an error, never left out: the push would go somewhere else.
pub(crate) fn push_addresses(config: &Config, name: &str) -> Read<Vec<String>> {
    let own = address_list(config, &format!("remote.{name}.pushurl"))?;
    if !own.is_empty() {
        return own.iter().map(|url| rewritten(config, url)).collect();
    }
    let urls = address_list(config, &format!("remote.{name}.url"))?;
    let mut matched = Vec::new();
    for url in &urls {
        matched.extend(replace_prefix(config, url.bytes()?, &url.name, "pushinsteadof")?);
    }
    if !matched.is_empty() {
        return Ok(matched);
    }
    urls.iter().map(|url| rewritten(config, url)).collect()
}

/// `remote.<name>.fetch`, every one of them.
fn fetch_refspecs(remote: &git2::Remote<'_>, name: &str) -> Result<Vec<String>> {
    let specs = remote
        .fetch_refspecs()
        .map_err(|error| git_error(format!("fatal: {}", crate::config_value::said(&error)), 128))?;
    let not_text =
        || Unusable { setting: config_value::shown(format!("remote.{name}.fetch").as_bytes()), why: Why::NotText };
    let texts: Read<Vec<String>> =
        specs.iter_bytes().map(|spec| String::from_utf8(spec.to_vec()).map_err(|_| not_text())).collect();
    texts.refused()
}

/// A name that is no configured remote but names a place: `.`, a path or an address.
fn is_anonymous_remote(name: &str) -> bool {
    name == "." || name.contains(['/', '\\', ':']) || Path::new(name).exists()
}

/// The settings `branch.<name>.<key>` of a branch, whose name may be any bytes.
fn branch_settings(config: &Config, branch: &[u8], key: &str) -> Read<Vec<Setting>> {
    config_value::settings_of(config, "branch", branch, key)
}

/// `branch.<name>.remote`, when it is set and not empty.
fn remote_of(config: &Config, branch: &[u8]) -> Read<Option<Setting>> {
    let last = branch_settings(config, branch, "remote")?.pop();
    Ok(match last {
        Some(setting) if !setting.bytes()?.is_empty() => Some(setting),
        _ => None,
    })
}

/// What `branch.<name>.remote` and `.merge` say about a branch: the remote and the branch it follows there.
fn upstream_of(config: &Config, branch: &str) -> Read<Option<(String, String)>> {
    let Some(remote) = remote_of(config, branch.as_bytes())? else { return Ok(None) };
    // Git tracks the first `branch.<name>.merge` value it reads; libgit2's `get_string` gives the last.
    let merges = branch_settings(config, branch.as_bytes(), "merge")?;
    let Some(merge) = merges.first() else { return Ok(None) };
    let (remote, merge) = (remote.text()?, merge.text()?);
    Ok((remote != "." && merge.starts_with("refs/heads/")).then(|| (remote.to_string(), merge.to_string())))
}

/// Whether a push of `branch` to its upstream has to be asked about first, `configured` being the remotes there are.
/// Git's `push.default` as it is by default (`simple`) refuses a push to a branch of another name; `upstream` (or its
/// old word `tracking`) is the person saying they want that. A word Git does not know counts as not saying so.
fn push_plan(config: &Config, branch: &str, configured: &[String]) -> Read<PushPlan> {
    let mut push_remote = branch_settings(config, branch.as_bytes(), "pushremote")?.pop();
    if push_remote.is_none() {
        push_remote = config_value::all(config, "remote.pushdefault")?.pop();
    }
    let push_remote = push_remote.map(|setting| setting.text().map(String::from)).transpose()?;
    let preferred_remote = push_remote.clone().filter(|name| configured.contains(name));
    let merges = branch_settings(config, branch.as_bytes(), "merge")?;
    let (Some(remote), Some(merge)) = (remote_of(config, branch.as_bytes())?, merges.first()) else {
        return Ok(PushPlan { ask: None, preferred_remote });
    };
    let (remote, reference) = (remote.text()?.to_string(), merge.text()?.to_string());
    let settings_remote =
        push_remote.filter(|name| *name != remote).map(|name| (name.clone(), configured.contains(&name)));
    let other_name = remote == "." || reference != format!("refs/heads/{branch}");
    let mut to_the_upstream = false;
    for value in config_value::all(config, "push.default")? {
        let word = value.text().ok();
        let known = ["nothing", "matching", "simple", "upstream", "tracking", "current"];
        if !word.is_some_and(|word| known.contains(&word)) {
            to_the_upstream = false;
            break;
        }
        to_the_upstream = matches!(word, Some("upstream" | "tracking"));
    }
    let ask = settings_remote.is_some() || (other_name && !to_the_upstream);
    let ask = ask.then_some(PushQuestion { remote, reference, settings_remote });
    Ok(PushPlan { ask, preferred_remote })
}

/// Every `branch.<name>.merge` value in the order the files give them. Git follows all of them (`git fetch` marks each
/// one for merge); a value-less `merge` is Git's own fatal error, never a guess.
fn merge_values(config: &Config, branch: &[u8]) -> Read<Vec<Setting>> {
    let values = branch_settings(config, branch, "merge")?;
    for value in &values {
        value.bytes()?;
    }
    Ok(values)
}

/// The name of the current branch, in the bytes Git has: they decide which `branch.<name>` settings are its own.
fn current_branch(repo: &Repository) -> Option<Vec<u8>> {
    let head = repo.find_reference("HEAD").ok()?;
    head.symbolic_target_bytes()?.strip_prefix(b"refs/heads/").map(<[u8]>::to_vec)
}

/// The remote a fetch uses when none is named: the current branch's, else the only one, else `origin`.
fn default_remote(repo: &Repository, config: &Config) -> Result<Option<String>> {
    if let Some(branch) = current_branch(repo)
        && let Some(remote) = remote_of(config, &branch).refused()?
    {
        return Ok(Some(remote.text().refused()?.to_string()));
    }
    only_or_origin(repo)
}

/// The remote to ask for large files: that of the branch whose files are wanted, else that of the current one, else
/// `remote.lfsdefault`, else the only one, else `origin`. (git-lfs begins with the current branch: while it switches, that is
/// the one that is left.) What a setting names counts when it is a remote with an address.
pub(crate) fn remote_for_large_files(
    repo: &Repository,
    config: &Config,
    wanted: Option<&str>,
) -> Result<Option<String>> {
    let is_one =
        |name: &str| fetch_address(config, name).refused().map(|address| address.is_some_and(|a| !a.is_empty()));
    let of_current = current_branch(repo).map(|branch| remote_of(config, &branch).refused()).transpose()?.flatten();
    let of_current = of_current.map(|remote| remote.text().map(String::from).refused()).transpose()?;
    let default = config_value::text(config, "remote.lfsdefault").refused()?;
    for name in [wanted.map(String::from), of_current, default].into_iter().flatten() {
        if is_one(&name)? {
            return Ok(Some(name));
        }
    }
    let last = only_or_origin(repo)?;
    Ok(match last {
        Some(name) if is_one(&name)? => Some(name),
        _ => None,
    })
}

/// Without a remote that has an address: the names under which the configuration can still say where the large files are
/// (`remote.<name>.lfsurl`), in the order of [`remote_for_large_files`].
pub(crate) fn names_for_large_files(repo: &Repository, config: &Config, wanted: Option<&str>) -> Result<Vec<String>> {
    let mut names: Vec<String> = wanted.map(String::from).into_iter().collect();
    if let Some(branch) = current_branch(repo)
        && let Some(remote) = remote_of(config, &branch).refused()?
    {
        names.push(remote.text().refused()?.to_string());
    }
    names.extend(config_value::text(config, "remote.lfsdefault").refused()?);
    names.push("origin".to_string());
    Ok(names)
}

/// `branch.<name>.remote` of a branch here, as text.
pub(crate) fn remote_of_branch(config: &Config, branch: &str) -> Result<Option<String>> {
    remote_of(config, branch.as_bytes()).refused()?.map(|remote| remote.text().map(String::from).refused()).transpose()
}

fn only_or_origin(repo: &Repository) -> Result<Option<String>> {
    let names =
        repo.remotes().map_err(|error| git_error(format!("fatal: {}", crate::config_value::said(&error)), 128))?;
    let names: Vec<&[u8]> = names.iter_bytes().collect();
    Ok(match names.as_slice() {
        [only] => match std::str::from_utf8(only) {
            Ok(name) => Some(name.to_string()),
            Err(_) => {
                let setting = config_value::shown(&[b"remote.", *only, b".url"].concat());
                return Err(Unusable { setting, why: Why::NotText }.refused());
            }
        },
        _ if names.contains(&&b"origin"[..]) => Some("origin".to_string()),
        _ => None,
    })
}

/// While it lives, a pack that is stored gets Git's mark (`.promisor`): what is missing for it can be had from the remote.
/// Without the mark `git fsck` calls that broken (`native_built_on::a_fetch_into_a_partial_clone_brings_what_gits_brings`).
struct Promised<'r>(git2::Odb<'r>);

impl<'r> Promised<'r> {
    fn from_now_on(repo: &'r Repository) -> Result<Promised<'r>> {
        let odb = repo.odb().map_err(|error| git_error(format!("fatal: {}", config_value::said(&error)), 128))?;
        odb.set_promisor(true);
        Ok(Promised(odb))
    }
}

impl Drop for Promised<'_> {
    fn drop(&mut self) {
        self.0.set_promisor(false);
    }
}

impl<'a> Engine<'a> {
    fn new(
        git: &'a Git,
        location: &'a RepositoryLocation,
        cancel: &'a Cancel,
        progress: Option<&'a dyn Fn(Progress)>,
    ) -> Result<Engine<'a>> {
        let repo = open_repository(git, location)?;
        let config = repo
            .config()
            .and_then(|mut config| config.snapshot())
            .map_err(|error| git_error(format!("fatal: {}", crate::config_value::said(&error)), 128))?;
        crate::network_policy::check_values_present(&config)?;
        let flushes = crate::native_write::flush::enter();
        crate::native_write::flush::read(&config, "reach a remote")?;
        let sharing = crate::native_write::sharing::enter();
        crate::native_write::sharing::read(&repo, &config, "reach a remote")?;
        crate::native_write::flush::references_as_git();
        Ok(Engine {
            git,
            repo,
            config,
            cancel,
            location,
            progress,
            notices: Default::default(),
            seen: Default::default(),
            behind_an_end: Default::default(),
            all_tags: Default::default(),
            from_user: None,
            follow_format: false,
            persons_clone: false,
            action: None,
            _flushes: flushes,
            _sharing: sharing,
        })
    }

    fn report(&self, progress: Progress) {
        if let Some(report) = self.progress {
            report(progress);
        }
    }

    fn on_transfer(&self, stats: &git2::Progress<'_>) -> bool {
        let total = stats.total_objects();
        let received = stats.received_objects();
        let (phase, completed, of) = if received < total || stats.total_deltas() == 0 {
            ("Receiving objects", received, total)
        } else {
            ("Resolving deltas", stats.indexed_deltas(), stats.total_deltas())
        };
        let percent = (of > 0).then(|| (completed * 100 / of) as i32);
        self.report(Progress {
            phase: phase.to_string(),
            percent,
            completed: Some(completed as i64),
            total: Some(of as i64),
            can_cancel: true,
            is_remote: false,
            detail: None,
        });
        !self.cancel.is_cancelled()
    }

    fn on_sideband(&self, data: &[u8]) -> bool {
        let text = String::from_utf8_lossy(data);
        for line in text.split(['\r', '\n']).filter(|line| !line.trim().is_empty()) {
            let line = format!("remote: {}", line.trim_end());
            match parse_progress(&line) {
                Some(parsed) => self.report(Progress {
                    phase: format!("remote: {}", parsed.phase),
                    percent: parsed.percent,
                    completed: parsed.completed,
                    total: parsed.total,
                    can_cancel: true,
                    is_remote: true,
                    detail: None,
                }),
                None => {
                    self.report(Progress { detail: Some(line.clone()), ..Progress::phase(Progress::CONNECTING, true) })
                }
            }
        }
        !self.cancel.is_cancelled()
    }

    // ---- pull ---------------------------------------------------------------------------------------------------

    /// The merge heads the fetch recorded in FETCH_HEAD (the lines Git does not mark `not-for-merge`).
    /// A line that does not start with an id of this repository's length is passed over, as Git does.
    fn merge_heads(&self) -> Result<Vec<Oid>> {
        let ids = Format::of(&self.repo)?;
        let path = self.repo.path().join("FETCH_HEAD");
        match std::fs::read(&path) {
            Ok(entries) => Ok(heads_to_merge(&entries, ids)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(git_error(format!("error: cannot open '{}': {error}", path.display()), 128)),
        }
    }

    /// What `git pull --ff-only --no-rebase` decides after its fetch (None: there is nothing to bring), and what it says when it
    /// refuses (`native_pull`).
    fn decide_pull(&self, tip_before: Option<Oid>) -> Result<Option<crate::network_pull::Going>> {
        let name = current_branch(&self.repo);
        let heads = self.merge_heads()?;
        let branch = name.as_ref().map(|name| String::from_utf8_lossy(name).into_owned());
        if heads.is_empty() {
            let (Some(name), Some(branch)) = (name, branch) else {
                return Err(git_error(
                    "No branch is checked out, so there is none to pull into. Switch to a branch, then pull again.\n",
                    1,
                ));
            };
            if let Some(merge) = merge_values(&self.config, &name).refused()?.first() {
                if let Ok(merge) = merge.text()
                    && self.behind_an_end.borrow().contains(merge)
                {
                    return Err(git_error(
                        format!(
                            "'{merge}' was not fetched: the remote has only recent history. Your branch was left as it is. Pull from a repository with the whole history."
                        ),
                        1,
                    ));
                }
                return Err(git_error(
                    format!(
                        "The branch that this one follows, '{}', is not on the remote any more, or never was: it may have been deleted or \
renamed there. Your branch was left as it is.",
                        config_value::without_sign_in(&String::from_utf8_lossy(
                            merge.value.as_deref().unwrap_or_default()
                        ))
                    ),
                    1,
                ));
            }
            let remote = default_remote(&self.repo, &self.config)?.unwrap_or_else(|| "<remote>".to_string());
            return Err(git_error(
                format!(
                    "This branch follows no branch of a remote, so there is nothing to pull. Publish it to a remote ('{}', for \
example): from then on '{branch}' follows the branch that is made there.\n",
                    config_value::shown_address(&remote)
                ),
                1,
            ));
        }
        if heads.len() > 1 {
            return Err(git_error("fatal: Cannot fast-forward to multiple branches.", 128));
        }
        crate::network_pull::refuse_cherry_pick(&self.repo)?;
        // an annotated tag as the upstream is merged as the commit it points at
        let target = self
            .repo
            .find_object(heads[0], None)
            .and_then(|object| object.peel_to_commit())
            .map(|commit| commit.id())
            .unwrap_or(heads[0]);
        let head = self.repo.head().ok().and_then(|head| head.target());
        let Some(head) = head else {
            return Err(unsupported_error(
                "pull".to_string(),
                "a branch with no commit yet cannot be pulled by this engine".to_string(),
            ));
        };
        if tip_before != Some(head) {
            return Err(unsupported_error(
                "pull".to_string(),
                "the current branch was moved while the fetch ran, which Git reports as \"fetch updated the current branch \
                 head\" and goes on from; this engine does not. Nothing was changed beyond the fetch"
                    .to_string(),
            ));
        }
        if leads_to(&self.repo, head, target, self.cancel)? {
            // Already up to date. Git's merge still writes ORIG_HEAD
            if branch.is_some() {
                crate::network_pull::record_up_to_date(self.git, self.location, head, self.cancel)?;
            }
            return Ok(None);
        }
        if leads_to(&self.repo, target, head, self.cancel)? {
            // A fast-forward: the branch, the index and the working folder move to the fetched commit (see `network_pull`).
            let Some(branch) = branch else {
                return Err(unsupported_error(
                    "pull".to_string(),
                    "HEAD is not on a branch, and this engine moves only a branch; nothing was changed beyond the fetch"
                        .to_string(),
                ));
            };
            let action = self.action.clone().unwrap_or_else(|| "pull".to_string());
            return Ok(Some(crate::network_pull::Going { branch, head, target, action, notes: Vec::new() }));
        }
        let advice = self.config.get_bool("advice.diverging").unwrap_or(true)
            && self.config.get_bool("advice.default").unwrap_or(true);
        // (a paragraph of its own before Git's line, which is what the status row says)
        let hint = match advice {
            false => "",
            true if self.asks_to_rebase(name.as_deref()) => {
                "This branch and its upstream have diverged. What was fetched is here. Your Git settings ask a pull to \
rebase, which the app does not do: Merge in the sync button makes a merge commit instead.\n\n"
            }
            true => {
                "This branch and its upstream have diverged. What was fetched is here; Merge in the sync button joins \
the two.\n\n"
            }
        };
        Err(git_error(format!("{hint}fatal: Not possible to fast-forward, aborting."), 128))
    }

    /// Whether `branch.<name>.rebase`, else `pull.rebase`, asks a pull to rebase. The app's pull does not
    /// (`--no-rebase`), so this only words what it says; a setting that cannot be read asks for nothing.
    fn asks_to_rebase(&self, branch: Option<&[u8]>) -> bool {
        let own = branch.and_then(|branch| branch_settings(&self.config, branch, "rebase").ok()?.pop());
        let Some(setting) = own.or_else(|| config_value::all(&self.config, "pull.rebase").ok()?.pop()) else {
            return false;
        };
        setting.flag().unwrap_or_else(|_| matches!(setting.text(), Ok("merges" | "interactive" | "m" | "i")))
    }

    // ---- fetch --------------------------------------------------------------------------------------------------

    fn fetch(&self, remote: Option<&str>, profiles: Option<&AuthenticationProfiles>) -> Result<()> {
        // (a rule that is none, of any remote, comes before the question which remote is meant)
        remote_rules::check_all(&self.config, Format::of(&self.repo)?)?;
        let name = match remote {
            Some(name) => name.to_string(),
            None => default_remote(&self.repo, &self.config)?.ok_or_else(|| {
                git_error(
                    "fatal: No remote repository specified.  Please, specify either a URL or a remote name from \
                     which new revisions should be fetched.",
                    128,
                )
            })?,
        };
        let profile = authentication_for(profiles, Some(&name));
        self.fetch_named(name, profile)
    }

    /// The fetch of the remote `name` (or an address) with `profile`.
    fn fetch_named(&self, name: String, profile: Option<&GitAuthentication>) -> Result<()> {
        // The merge references of the current branch, when it follows this remote: Git marks every one for merge. A
        // value-less setting stops here, before anything is sent.
        let followed = self.merges_of(&name)?;
        let saved = self.repo.find_remote(&name).is_ok();
        let typed_address = !saved && is_anonymous_remote(&name);
        // A reference whose name is not text is left out of the fetch of a saved remote and named in a warning. From an
        // address nothing else would be fetched.
        let mut merges_of = Vec::new();
        for merge in &followed {
            match merge.text() {
                Ok(merge) => merges_of.push(merge.to_string()),
                Err(_) if saved => {}
                Err(odd) => return Err(odd.refused()),
            }
        }
        // A `reference-transaction` hook sees every reference the fetch writes, as Git runs it (in a clone it is told
        // when the repository is in its place: `first_hooks`).
        let mut hooks = (!self.all_tags.get())
            .then(|| HookSet::locate(self.git, &self.repo, "fetch"))
            .transpose()?
            .filter(|hooks| hooks.is_active("reference-transaction"));
        if let Some(hooks) = hooks.as_mut() {
            hooks.ensure_runnable("fetch", &["reference-transaction"])?;
        }
        let (url, specs): (String, Vec<String>) = match self.repo.find_remote(&name) {
            Ok(remote) => {
                let url = fetch_address(&self.config, &name).refused()?.ok_or_else(|| is_missing_remote(&name))?;
                (url, fetch_refspecs(&remote, &name)?)
            }
            // (libgit2 opens no remote that has such a rule)
            Err(error) if invalid_refspec(&error).is_some() => {
                let spec = invalid_refspec(&error).unwrap_or_default();
                return Err(git_error(format!("fatal: invalid refspec '{spec}'"), 128));
            }
            // `branch.<name>.remote` may be `.` (this repository) or an address: an anonymous remote that fetches the
            // branch's merge reference (else HEAD) into FETCH_HEAD only
            Err(_) if is_anonymous_remote(&name) => {
                let url = if name == "." {
                    self.repo.commondir().to_string_lossy().into_owned()
                } else {
                    instead_of(&self.config, &name).refused()?
                };
                let merges = merges_of.clone();
                (url, if merges.is_empty() { vec!["HEAD".to_string()] } else { merges })
            }
            Err(_) => return Err(is_missing_remote(&name)),
        };
        // FETCH_HEAD shows the address as it is written in the configuration
        let written = url.clone();
        let tags = match config_value::bytes(&self.config, &format!("remote.{name}.tagopt")).refused()?.as_deref() {
            _ if self.all_tags.get() => TagMode::All,
            Some(b"--tags") => TagMode::All,
            Some(b"--no-tags") => TagMode::No,
            _ => TagMode::Auto,
        };
        // (both are read, so a word Git does not know is an error in either)
        let flag = |own: &str, general: &str| -> Read<bool> {
            let own = config_value::flag(&self.config, &format!("remote.{name}.{own}"))?;
            Ok(own.or(config_value::flag(&self.config, general)?).unwrap_or(false))
        };
        let (prune, prune_tags) =
            (flag("prune", "fetch.prune").refused()?, flag("pruneTags", "fetch.pruneTags").refused()?);
        // (it is about a saved remote)
        let prune_tags = prune_tags && saved;
        let url = self.connected_address(url)?;
        crate::network_policy::check_transfer_settings(&self.config, false, true)?;
        crate::network_policy::check_remote_side_program(&self.config, &name, &url, false)?;
        self.notices.borrow_mut().extend(self.passwords_in_addresses(&name, &url)?);
        network_refs::check_committer(self.git, &self.config)?;
        let mut link = Link::new(self.git, &self.config, &url, profile, self.cancel)?;
        self.notices.borrow_mut().extend(link.notice());
        link.start_in(&self.repo);
        link.signs_in_for(scope_for(&self.repo, &self.config, &link.connect_url)?);
        if self.persons_clone {
            let typed = config_value::bytes(&self.config, &format!("remote.{name}.url")).refused()?;
            link.is_the_persons_clone(typed.as_deref() != Some(url.as_bytes()));
        }
        link.choose_proxy(&self.config, &name)?;
        let anonymous_merges = self.repo.find_remote(&name).is_err() && !merges_of.is_empty();
        let mut rules: Vec<&[u8]> = specs.iter().map(|text| text.as_bytes()).collect();
        if prune_tags {
            rules.push(TAGS.as_bytes());
        }
        // (one that is no rule stops the fetch, as Git's: what it was meant to leave out would be fetched)
        let table = Table::read(rules, Format::of(&self.repo)?)?;
        let has_rules = !specs.is_empty();
        let mut specs: Vec<Spec> = specs.iter().filter_map(|text| Spec::of_fetch(text)).collect();
        // `pruneTags` is a rule for the tags like any other: it fetches them, too, whatever `tagOpt` says and also without
        // `prune` (`native_tracking_behaviour`, g1)
        if prune_tags {
            specs.push(Spec::parse(TAGS).expect("a refspec"));
        }
        // (without a rule it is what the branch follows, or else HEAD)
        if specs.is_empty() && merges_of.is_empty() {
            specs.push(Spec::parse("HEAD").expect("HEAD is a refspec"));
        }
        // (Git finds it after the download, and has emptied FETCH_HEAD by then)
        if let Some(name) = crate::network_current::broken(&self.repo)? {
            return Err(git_error(
                format!(
                    "fatal: bad object {name}\nIts file in the repository's folder is damaged, or names an object that is not \
                     there. Nothing was fetched."
                ),
                128,
            ));
        }
        let _promised = if crate::partial_clone::is_promisor(&self.config, &name).refused()? {
            Some(Promised::from_now_on(&self.repo)?)
        } else {
            None
        };
        // (until the references name what arrives. In a clone nobody can find it before it is complete and moved to its place)
        let _kept = (!self.all_tags.get())
            .then(|| crate::native_write::kept_packs::of_a_fetch(&self.repo))
            .transpose()
            .map_err(|error| git_error(format!("fatal: {}", config_value::said(&error)), 128))?;
        let arrived = self
            .repo
            .odb()
            .and_then(git2::Odb::follow_packs)
            .map_err(|error| git_error(format!("fatal: {}", config_value::said(&error)), 128))?;
        self.cancel.check()?;
        self.report(Progress::phase(Progress::CONNECTING, true));
        let mut anonymous = self
            .repo
            .remote_anonymous_exact(&link.connect_url)
            .map_err(|error| git_error(format!("fatal: {}", crate::config_value::said(&error)), 128))?;
        // (only a clone begins where a shallow remote does: a fetch would make a whole repository shallow)
        anonymous.take_cuts(self.all_tags.get());
        // (a new repository without any object: all is asked for, with no look for each)
        if self.all_tags.get() && has_no_object(self.repo.commondir()) {
            anonymous.ask_for_all(true);
        }
        // A merge reference the fetch refspecs do not cover is fetched into FETCH_HEAD only, as Git does, unless a negative
        // one leaves it out.
        let covers = |spec: &Spec, merge: &str| spec.excludes(merge) || (!spec.negative && spec.selects(merge));
        let extra_merges: Vec<&String> =
            merges_of.iter().filter(|merge| !specs.iter().any(|spec| covers(spec, merge))).collect();
        // (what is on a branch that is left out: its tags are followed all the same)
        let all_merges: Vec<&String> = merges_of.iter().collect();
        // (tags are followed when something is stored)
        let tags = match tags {
            TagMode::Auto if !specs.iter().any(|spec| spec.dst.is_some()) => TagMode::No,
            tags => tags,
        };
        // (another handle than the engine's: it goes on without the packs that arrive)
        let before = (tags == TagMode::Auto).then(|| self.objects_so_far()).flatten();
        let is_here = |id: Oid| before.as_ref().is_some_and(|odb| odb.exists_ext(id, git2::OdbLookupFlags::NO_REFRESH));
        // What the other side can't read is not what it hasn't got: nothing is written then, and nothing pruned.
        let all_tags = tags == TagMode::All || prune_tags;
        let unreadable = |heads: &[RemoteRef]| match network_refs::unreadable(&specs, heads, &extra_merges, all_tags) {
            Some(name) => Err(cannot_be_read_there(name)),
            // (a clone needs the commit of HEAD, too)
            None if self.all_tags.get() && heads.iter().any(|head| head.name == "HEAD" && head.oid.is_zero()) => {
                Err(cannot_be_read_there("HEAD"))
            }
            None => Ok(()),
        };
        // libgit2 does not know negative rules, and an empty list means HEAD to it. Beside a negative rule the first request
        // is for nothing: it brings the list of the server's references, and the names are chosen from that, on the same
        // connection. Every other fetch asks at once.
        let mut chosen = None;
        let source = if self.all_tags.get() { None } else { crate::network_policy::local_path(&url) };
        let ends = source.as_deref().map(crate::network_cuts::ends_of).unwrap_or_default();
        // The rules, and a negative one for each reference that is left out because the source's history ends before what is here.
        // (A prune goes by the rules alone: such a reference is on the remote, and stays here.)
        let mut open_specs = specs.clone();
        let mut behind = HashSet::new();
        if specs.iter().any(|spec| spec.negative) || !ends.is_empty() {
            self.download(&mut anonymous, &link, &[NO_REFERENCE.to_string()], AutotagOption::None)?;
            let current = Current::read(&self.repo)?;
            let heads = remote_heads(&anonymous)?;
            unreadable(&heads)?;
            let heads: Vec<RemoteRef> = heads.into_iter().filter(|head| head.valid_text).collect();
            if let Some(source) = source.as_deref().filter(|_| !ends.is_empty()) {
                behind = crate::network_cuts::behind_an_end(source, &ends, &heads, &self.repo, self.cancel)?;
                open_specs.extend(behind.iter().map(|name| Spec::without(name)));
            }
            let has_ref = |name: &str| current.has(name);
            let by_name = !behind.is_empty();
            chosen = network_refs::names_to_ask(&open_specs, &heads, &all_merges, tags, &is_here, &has_ref, by_name);
        }
        match chosen {
            Some(names) if names.is_empty() => {}
            Some(names) => self.download(&mut anonymous, &link, &names, AutotagOption::None)?,
            None => {
                let mut wanted: Vec<String> = specs.iter().filter(|spec| !spec.negative).map(spec_text).collect();
                wanted.extend(extra_merges.iter().map(|merge| merge.to_string()));
                let mut option = AutotagOption::Auto;
                if tags == TagMode::All {
                    wanted.push("refs/tags/*:refs/tags/*".to_string());
                    option = AutotagOption::All;
                }
                // (a clone is detached at the commit of a HEAD that no branch or tag may lead to)
                if self.all_tags.get() {
                    wanted.push("HEAD".to_string());
                }
                // (only negative rules that leave out nothing)
                if !wanted.is_empty()
                    && let Err(error) = self.download(&mut anonymous, &link, &wanted, option)
                {
                    self.cancel.check()?;
                    // (an id of zeros was asked for; the list says whose it is)
                    if anonymous.connected() {
                        remote_heads(&anonymous).map_or(Ok(()), |heads| unreadable(&heads))?;
                    }
                    return Err(error);
                }
            }
        }
        let mut brought = anonymous.stats().received_objects() > 0;
        let heads = remote_heads(&anonymous)?;
        unreadable(&heads)?;
        // A reference whose name is not valid text cannot be written exactly (a Rust string and libgit2's file names are
        // UTF-8): it is left out, and the person is told which.
        let left_out: Vec<String> =
            heads.iter().filter(|head| !head.valid_text).map(|head| head.name.clone()).collect();
        let mut heads: Vec<RemoteRef> = heads.into_iter().filter(|head| head.valid_text).collect();
        for head in &mut heads {
            // (Git ignores a HEAD that leads to no possible name)
            head.symref_target.take_if(|target| !network_refs::is_a_name(target));
        }
        *self.seen.borrow_mut() = Some(Seen {
            head: heads.iter().find(|head| head.name == "HEAD").cloned(),
            branches: heads
                .iter()
                .filter(|head| network_refs::is_a_name(&head.name))
                .filter_map(|head| head.name.strip_prefix("refs/heads/").map(|name| (name.to_string(), head.oid)))
                .collect(),
            total: heads.len() + left_out.len(),
        });
        let leave_out = |left_out: &[String], why: &str| {
            if left_out.is_empty() {
                return;
            }
            let text = format!(
                "{} not fetched, because the name {why}: {}.",
                if left_out.len() == 1 {
                    "1 reference was".to_string()
                } else {
                    format!("{} references were", left_out.len())
                },
                left_out.join(", ")
            );
            self.report(Progress { detail: Some(format!("warning: {text}")), ..Progress::phase("Fetching", true) });
            self.notices.borrow_mut().push(text);
        };
        leave_out(&left_out, "is not valid text");
        let open_merges: Vec<&String> =
            extra_merges.iter().copied().filter(|merge| !behind.contains(merge.as_str())).collect();
        let open_heads: Vec<RemoteRef> = heads.iter().filter(|head| !behind.contains(&head.name)).cloned().collect();
        let named = |name: &str| network_refs::selects(&specs, &all_merges, name);
        // (a tag is followed when what it is on was asked for)
        let with_tags = tags == TagMode::All || (tags == TagMode::Auto && behind.iter().any(|name| named(name)));
        let mut wanted: Vec<&str> = behind
            .iter()
            .map(String::as_str)
            .filter(|name| !name.ends_with("^{}") && !specs.iter().any(|spec| spec.excludes(name)))
            .filter(|name| named(name) || (with_tags && name.starts_with("refs/tags/")))
            .collect();
        wanted.sort_unstable();
        if !wanted.is_empty() {
            let text = format!(
                "Not fetched: {}. The remote has only recent history; fetch from a repository with the whole history.",
                wanted.join(", ")
            );
            self.report(Progress { detail: Some(format!("warning: {text}")), ..Progress::phase("Fetching", true) });
            self.notices.borrow_mut().push(text);
        }
        *self.behind_an_end.borrow_mut() = behind.clone();
        // A merge reference the remote does not have is skipped as long as another one is there (Git's own rule).
        if anonymous_merges && specs.iter().any(|spec| heads.iter().any(|head| head.name == spec.src)) {
            specs.retain(|spec| heads.iter().any(|head| head.name == spec.src));
        }
        let current = Current::read(&self.repo)?;
        if let Some(name) = current.impossible() {
            return Err(git_error(format!("fatal: bad object {}", name.escape_debug()), 128));
        }
        // (the link is looked at again after the branches are written: one that is damaged stops the fetch before, as Git's)
        let remote_head = format!("refs/remotes/{name}/HEAD");
        if !typed_address && network_refs::is_a_name(&remote_head) {
            crate::network_current::found(&self.repo, &remote_head)?;
        }
        let mut plan = plan(&open_specs, &open_merges, &heads, tags, &|name| current.is_symbolic(name))
            .map_err(|why| git_error(format!("fatal: {why}"), 128))?;
        // What a refspec would store under a name no reference can have (`a~b`) is left out ("* Ignoring funny ref ...
        // locally"). A tag that is followed below is not, and stops the fetch where the references are written, as Git's.
        let odd: Vec<String> = plan
            .updates
            .extract_if(.., |update| !network_refs::is_a_name(&update.local))
            .map(|update| update.source.escape_debug().to_string())
            .collect();
        plan.fetched.retain(|fetched| fetched.local.as_deref().is_none_or(network_refs::is_a_name));
        leave_out(&odd, "is not one a reference can have");
        if self.all_tags.get()
            && let Some(head) = heads.iter().find(|head| head.name == "HEAD")
            && !plan.fetched.iter().any(|fetched| fetched.source == "HEAD")
        {
            plan.fetched.push(network_refs::Fetched { source: "HEAD".to_string(), oid: head.oid, local: None });
        }
        let (own_fetched, own_updates) = (plan.fetched.len(), plan.updates.len());
        let mut again = false;
        let lost = loop {
            if tags == TagMode::Auto {
                let odb = self
                    .repo
                    .odb()
                    .map_err(|error| git_error(format!("fatal: {}", config_value::said(&error)), 128))?;
                let exists = |id: Oid| odb.exists(id);
                let has_ref = |name: &str| current.has(name);
                // (a negative rule does not count here: it left the tag out of what was asked for, and its target is there
                // now)
                let mut followed = followed_tags(&open_heads, &plan, &exists, &has_ref);
                // (only for new tags: it looks at every tag of the server)
                if followed.len() > 1 {
                    let first = network_refs::first_tags(&open_specs, &open_heads, &all_merges, &is_here);
                    followed.sort_by_key(|update| !first.contains(update.source.as_str()));
                }
                let missing: Vec<String> = followed
                    .iter()
                    .filter(|update| !odb.exists(update.oid))
                    .map(|update| format!("{0}:{0}", update.local))
                    .collect();
                if !missing.is_empty() {
                    // Tags of old history are not in the pack: ask for them on a connection of their own.
                    self.cancel.check()?;
                    let _ = anonymous.disconnect();
                    self.download(&mut anonymous, &link, &missing, AutotagOption::None)?;
                }
                for update in followed {
                    plan.fetched.push(network_refs::Fetched {
                        source: update.source.clone(),
                        oid: update.oid,
                        local: Some(update.local.clone()),
                    });
                    plan.updates.push(update);
                }
            }
            brought |= anonymous.stats().received_objects() > 0;
            self.report(Progress {
                phase: "Checking connectivity".to_string(),
                can_cancel: true,
                ..Progress::phase("", true)
            });
            let lost = self.lost(&plan, &current, &arrived)?;
            if again || !matches!(lost, Some(Lost::Missing(_) | Lost::Unsure(_))) {
                break lost;
            }
            let _ = anonymous.disconnect();
            if link.ended_badly().is_some() {
                break lost;
            }
            // Objects can be here without what they need. libgit2 does not ask for what is here, so all is asked for once
            // more; what the references reach is still not sent. The tags of what arrives are followed then, too.
            again = true;
            self.cancel.check()?;
            let sources = plan.fetched.iter().map(|fetched| fetched.source.as_str());
            let sources: BTreeSet<&str> =
                sources.chain(plan.updates.iter().map(|update| update.source.as_str())).collect();
            let text = |name: &&str| if *name == "HEAD" { "HEAD".to_string() } else { format!("{name}:{name}") };
            let names: Vec<String> = sources.iter().map(text).collect();
            anonymous.ask_for_all(true);
            self.download(&mut anonymous, &link, &names, AutotagOption::None)?;
            brought |= anonymous.stats().received_objects() > 0;
            plan.fetched.truncate(own_fetched);
            plan.updates.truncate(own_updates);
        };
        let _ = anonymous.disconnect();
        let failed = match (link.ended_badly(), lost) {
            (Some(said), _) if self.all_tags.get() => {
                Some((format!("{said}\nfatal: remote transport reported error"), 128))
            }
            (Some(said), _) => Some((format!("{said} after the download. No reference was changed."), 1)),
            // (what is still unsure after that is taken for promised)
            (None, None | Some(Lost::Unsure(_))) => None,
            (None, Some(Lost::Missing(id))) => Some((
                format!(
                    "fatal: the remote did not send all necessary objects: {id} is missing. No reference was changed."
                ),
                128,
            )),
            (None, Some(Lost::Damaged(id, why))) => {
                Some((format!("fatal: the object {id} is here, but damaged ({why}). No reference was changed."), 128))
            }
            (None, Some(Lost::TooDeep(id, why))) => {
                Some((format!("fatal: the folder {id} cannot be read: {why}. No reference was changed."), 128))
            }
        };
        if let Some((said, code)) = failed {
            // Git's fetch changes no reference then and leaves the FETCH_HEAD it emptied; the objects stay
            // (a clone has none)
            if !self.all_tags.get() && self.config.get_bool("fetch.writeFetchHEAD").unwrap_or(true) {
                self.write_fetch_head_entries(&[], 0)?;
            }
            return Err(git_error(said, code));
        }
        // The download is complete. A request to stop now (it can still be made until the references change) leaves
        // the references as they were; the complete pack stays, as it does when Git is stopped at this point.
        self.cancel.check()?;
        self.guard_current_branch(&plan)?;
        self.report(Progress::phase(Progress::FINISHING, false));
        // (`pruneTags` alone removes nothing)
        let deletes = if prune {
            let locals = self.local_references(&current)?;
            let planned: HashSet<&str> = plan.updates.iter().map(|update| update.local.as_str()).collect();
            let keeps = |name: &str| table.keeps(name.as_bytes());
            let mut deletes = stale(&specs, &heads, &locals, &keeps);
            deletes.retain(|name| !planned.contains(name.as_str()));
            // (a list can give a stored name with its accents put together: that is a branch of the remote, not an old one)
            let common = self.repo.commondir();
            let is_planned = |name: &str| {
                planned.iter().any(|new| crate::same_names::is_one_file(new, name))
                    && crate::ref_store::stored_alike(common, name).is_ok_and(|all| !all.iter().any(|one| one == name))
            };
            deletes.retain(|name| name.is_ascii() || !crate::same_names::both_accents() || !is_planned(name));
            // (one that cannot be read stops the fetch before anything is written; Git deletes none then, either)
            deletes.iter().try_for_each(|name| current.id(name).map(drop))?;
            // (the exact name's: the disk can answer with the file of another one)
            let mut were = HashMap::new();
            if !deletes.is_empty() {
                let mut here = crate::ref_store::own_names::ExactValues::read(&self.repo)?;
                for name in &deletes {
                    if let Some(id) = here.id(name)? {
                        were.insert(name.clone(), id);
                    }
                }
            }
            network_refs::Pruned { names: deletes, were }
        } else {
            network_refs::Pruned::default()
        };
        let label = self.action.clone().unwrap_or_else(|| format!("fetch {}", config_value::shown_address(&name)));
        // what FETCH_HEAD gets, in the order Git writes it and updates the references
        let shown = if typed_address {
            crate::network_conn::anonymize_url(&name)
        } else {
            crate::network_conn::anonymize_url(&written)
        };
        let write_head = self.config.get_bool("fetch.writeFetchHEAD").unwrap_or(true);
        // With no followed branch it is the first rule's that is merged, when that rule names one (a pull merges it, too)
        let first = specs.first().filter(|first| followed.is_empty() && !first.negative && !first.is_glob());
        // (a tag that is followed can still come as a tag when a negative rule leaves it out: that is not to merge it)
        let mut to_merge = first.map_or_else(|| merges_of.clone(), |first| vec![first.src.clone()]);
        to_merge.retain(|merge| !open_specs.iter().any(|spec| spec.excludes(merge)));
        let mut entries = fetch_head_entries(&shown, &plan, &to_merge);
        // A followed tag whose name no reference can have: Git asks for it when it has something to bring, does not find such
        // a reference, and is not yet at FETCH_HEAD. With everything there already it goes on to the references.
        let odd: Vec<Update> = plan.updates.extract_if(.., |update| !network_refs::is_a_name(&update.local)).collect();
        let stop = if odd.is_empty() {
            None
        } else if brought {
            entries.clear();
            plan.updates.clear();
            let lines: Vec<String> =
                odd.iter().map(|tag| format!("error: no such remote ref {}", tag.source.escape_debug())).collect();
            Some(git_error(lines.join("\n"), 1))
        } else {
            network_refs::bad_names(&odd)
        };
        // the Fetch is `git fetch --atomic`; the fetch inside a pull is Git's plain fetch
        let batching =
            if self.action.is_some() { network_refs::Batching::Plain } else { network_refs::Batching::Atomic };
        // (a test looks here at what is on the disk before a reference names it)
        crate::native_write::failpoint("fetch:references")
            .map_err(|error| git_error(format!("fatal: {error}"), 128))?;
        // a clone's references are the first ones of its repository
        let first = if self.all_tags.get() { network_refs::write_first(&self.repo, &plan.updates)? } else { None };
        let applied = match (first, hooks.as_mut()) {
            (Some(first), _) => first,
            (None, Some(hooks)) => {
                let order: Vec<Option<&str>> = entries.iter().map(|(local, _)| local.as_deref()).collect();
                match network_refs::apply_with_hooks(
                    &self.repo,
                    &label,
                    &plan.updates,
                    &deletes,
                    &order,
                    batching,
                    stop,
                    hooks,
                    self.cancel,
                ) {
                    Ok(applied) => applied,
                    Err(stopped) => {
                        // Git has truncated FETCH_HEAD by now, and wrote what its stop left of it
                        if write_head {
                            self.write_fetch_head_entries(&entries, stopped.entries_written)?;
                        }
                        return Err(stopped.error);
                    }
                }
            }
            (None, None) => {
                let partial = batching == network_refs::Batching::Plain;
                match apply(&self.repo, &label, &plan.updates, &deletes, partial, stop, self.cancel) {
                    Ok(applied) => applied,
                    Err(error) => {
                        // Git has truncated FETCH_HEAD when it starts: a fetch that writes nothing leaves it empty
                        if write_head {
                            self.write_fetch_head_entries(&entries, 0)?;
                        }
                        return Err(error);
                    }
                }
            }
        };
        if let Some(text) = &applied.note {
            self.report(Progress { detail: Some(format!("warning: {text}")), ..Progress::phase("Fetching", true) });
            self.notices.borrow_mut().push(text.clone());
        }
        if !applied.unkept.is_empty() {
            let text = format!(
                "{} not kept, because another one whose name differs only in {} already has the file: {}.",
                if applied.unkept.len() == 1 {
                    "1 reference was".to_string()
                } else {
                    format!("{} references were", applied.unkept.len())
                },
                if cfg!(target_os = "macos") && applied.unkept.iter().any(|name| !name.is_ascii()) {
                    "capitals or in how an accent is written"
                } else {
                    "capitals"
                },
                applied.unkept.join(", ")
            );
            self.report(Progress { detail: Some(format!("warning: {text}")), ..Progress::phase("Fetching", true) });
            self.notices.borrow_mut().push(text);
        }
        if write_head {
            self.write_fetch_head_entries(&entries, entries.len())?;
        }
        if applied.refused
            && let Some(error) = applied.rejected
        {
            return Err(error);
        }
        // `refs/remotes/<name>/HEAD` leads to the remote's HEAD branch, when a rule or the followed branch asks for that one
        // (also when another rule leaves it out) and `refs/remotes/<name>/<branch>` is there. Where the rules store the
        // branches in another place there is no such reference, and no HEAD is made (`native_tracking_behaviour`, n13). None is
        // made either for a remote without any rule.
        if !self.all_tags.get()
            && has_rules
            && !typed_address
            && self.repo.find_remote(&name).is_ok()
            && let Some(branch) = heads
                .iter()
                .find(|head| head.name == "HEAD")
                .and_then(|head| head.symref_target.as_deref())
                .and_then(|target| target.strip_prefix("refs/heads/"))
            && let full = format!("refs/heads/{branch}")
            && (merges_of.contains(&full) || specs.iter().any(|spec| !spec.negative && spec.selects(&full)))
        {
            let local = format!("refs/remotes/{name}/{branch}");
            let (mode, unrecognized) = network_refs::FollowHead::of(&self.config, &name);
            let mut said: Vec<String> = unrecognized.into_iter().collect();
            let followed =
                network_refs::follow_remote_head(&self.repo, hooks.as_mut(), &name, &local, &mode, self.cancel);
            match followed {
                // Cancel ended the hook, or came before it. All that was asked for is written by now, so the fetch is done, and
                // to say "canceled" would be wrong. The link stays as it was; the next fetch sees to it.
                Err(error) if crate::is_cancelled(&error) => {}
                followed => said.extend(followed?),
            }
            for text in said {
                self.report(Progress { detail: Some(text.clone()), ..Progress::phase("Fetching", true) });
                self.notices.borrow_mut().push(text);
            }
        }
        // (what could not be written: Git fails for it after all the rest is done)
        applied.rejected.map_or(Ok(()), Err)
    }

    /// "Test connection": connects to a saved remote, or to an address that is not saved as a remote yet, and reads
    /// the references it advertises. Nothing else is sent: no wants, no pack, nothing is written here. The
    /// authentication of the form (`profile`) applies as it does to a fetch; the sign-in flow, the timeouts and Cancel
    /// are the engine's own.
    fn check(&self, name: &str, profile: Option<&GitAuthentication>) -> Result<()> {
        self.check_heads(name, profile).map(|_| ())
    }

    /// `check`, with the references the remote advertised.
    fn check_heads(&self, name: &str, profile: Option<&GitAuthentication>) -> Result<Vec<RemoteRef>> {
        let saved = self.repo.find_remote(name).is_ok();
        let url = if saved {
            fetch_address(&self.config, name).refused()?.ok_or_else(|| is_missing_remote(name))?
        } else if is_anonymous_remote(name) {
            if name == "." {
                self.repo.commondir().to_string_lossy().into_owned()
            } else {
                instead_of(&self.config, name).refused()?
            }
        } else {
            return Err(is_missing_remote(name));
        };
        let url = self.connected_address(url)?;
        crate::network_policy::check_transfer_settings(&self.config, false, true)?;
        crate::network_policy::check_remote_side_program(&self.config, name, &url, false)?;
        self.passwords_in_addresses(name, &url)?;
        let mut link = Link::new(self.git, &self.config, &url, profile, self.cancel)?;
        link.start_in(&self.repo);
        link.signs_in_for(scope_for(&self.repo, &self.config, &link.connect_url)?);
        link.choose_proxy(&self.config, name)?;
        self.cancel.check()?;
        let mut anonymous = self
            .repo
            .remote_anonymous_exact(&link.connect_url)
            .map_err(|error| git_error(format!("fatal: {}", crate::config_value::said(&error)), 128))?;
        // libgit2 connects and reads the advertisement; a name no reference has leaves it nothing to ask for (an empty
        // list would make it fetch HEAD), so no pack is requested and nothing else is sent.
        let asked = self.download(
            &mut anonymous,
            &link,
            &["refs/simple-git-desktop/no-such-reference".to_string()],
            AutotagOption::None,
        );
        // The other object format: libgit2 refuses before it asks for anything, and the connection is still open. `git
        // ls-remote` lists such a server; here the answer is what a fetch would say, as the check is about whether the remote
        // works. (On a closed connection the format is not known, and reads as SHA-1.)
        if asked.is_err() && anonymous.connected() {
            let client = self.repo.object_format();
            if let Some(server) = anonymous.object_format().ok().filter(|server| *server != client) {
                return Err(git_error(format!("fatal: mismatched algorithms: client {client}; server {server}"), 128));
            }
        }
        asked?;
        let heads = remote_heads(&anonymous)?;
        let _ = anonymous.disconnect();
        Ok(heads)
    }

    /// What `transfer.credentialsInUrl` says about the addresses of the remote `name`: a sentence for the person, or an error.
    /// Git looks at every `url` after `insteadOf`, also when a push goes to another address. `used`, where this transfer goes,
    /// is looked at too: Git lets a `pushurl`, and what `pushInsteadOf` makes, pass with a password.
    fn passwords_in_addresses(&self, name: &str, used: &str) -> Result<Option<String>> {
        let setting = |key: &str| config_value::shown(format!("remote.{name}.{key}").as_bytes());
        let urls = address_list(&self.config, &format!("remote.{name}.url")).refused()?;
        let is_written =
            |address: &Setting| std::str::from_utf8(address.bytes().unwrap_or_default()).is_ok_and(has_password);
        // (one that is not text is refused where it is used)
        let found = urls.iter().find(|url| rewritten(&self.config, url).is_ok_and(|address| has_password(&address)));
        let place = match found {
            Some(url) if is_written(url) => Some(format!("The address in {}", setting("url"))),
            Some(_) => Some(format!("The address that a rule of insteadOf makes of {}", setting("url"))),
            None if !has_password(used) => None,
            None if urls.is_empty() => Some("The address of the remote".to_string()),
            None => Some(match address_list(&self.config, &format!("remote.{name}.pushurl")).refused()?.is_empty() {
                true => format!("The address that a rule of pushInsteadOf makes of {}", setting("url")),
                false => format!("The address in {}", setting("pushurl")),
            }),
        };
        check_passwords(&self.config, place)
    }

    /// The address to connect to, if its transport is allowed. A relative local path names a place from the worktree's top
    /// folder, as Git reads it, whatever folder the app runs in, and a local address leads to the repository that Git finds there.
    fn connected_address(&self, url: String) -> Result<String> {
        allowed_address(self.git, &self.config, self.from_user, url, |url| {
            repository_address(match local_path(&url) {
                Some(path) if path.is_relative() && !url.contains("://") => {
                    full_path(self.repo.workdir().unwrap_or(self.repo.path()).join(path)).to_string_lossy().into_owned()
                }
                _ => url,
            })
        })
    }

    /// Git refuses to fetch into a branch any worktree of the repository uses: checked out, in a rebase or a bisect.
    fn guard_current_branch(&self, plan: &Plan) -> Result<()> {
        // (read once, and only for a fetch that updates branches: a mirror can have thousands)
        let mut used = None;
        for update in &plan.updates {
            let Some(branch) = update.local.strip_prefix("refs/heads/") else { continue };
            let used = match &mut used {
                Some(used) => used,
                None => used.insert(used_branches(&self.repo, true, UsesOf::Branch)?),
            };
            let mut uses = used.of(branch)?;
            if self.action.is_some() {
                // Git's pull passes --update-head-ok and goes on after "fetch updated the current branch head"
                uses.retain(|found| found.kind == UseKind::CheckedOut);
            }
            let Some(last) = uses.last() else { continue };
            let (reference, at) = (&update.local, folder_of(Some(last)));
            if self.action.is_some() {
                return Err(unsupported_error(
                    "pull".to_string(),
                    format!(
                        "the fetch would update '{reference}', the branch checked out at '{at}', which Git's pull allows and \
                         this engine does not; nothing was changed"
                    ),
                ));
            }
            return Err(git_error(
                format!("fatal: refusing to fetch into branch '{reference}' checked out at '{at}'"),
                128,
            ));
        }
        Ok(())
    }

    /// What the references that `plan` writes, and FETCH_HEAD, would need and is not here. (`connectivity.rs`)
    fn lost(&self, plan: &Plan, current: &Current<'_>, arrived: &git2::PackOutside<'_>) -> Result<Option<Lost>> {
        let failed = |error: git2::Error| git_error(format!("fatal: {}", config_value::said(&error)), 128);
        // (also what a reference is at already: that one can be broken)
        let odb = self.repo.odb().map_err(failed)?;
        if let Some(update) = plan.updates.iter().find(|update| !odb.exists(update.oid)) {
            return Ok(Some(Lost::Missing(update.oid)));
        }
        // A reference that stays where it is needs no look. (One that cannot be read is told of where it is written.)
        let stays = |update: &Update| current.id(&update.local).is_ok_and(|id| id == Some(update.oid));
        let mut wanted: Vec<Oid> =
            plan.updates.iter().filter(|update| !stays(update)).map(|update| update.oid).collect();
        wanted.extend(plan.fetched.iter().filter(|fetched| fetched.local.is_none()).map(|fetched| fetched.oid));
        if wanted.is_empty() {
            return Ok(None);
        }
        wanted.sort_unstable();
        wanted.dedup();
        let near = plan.updates.iter().filter_map(|update| current.id(&update.local).ok()?).collect();
        let tips = || {
            // (one that is missing here makes the walk longer)
            let known = crate::ref_store::as_far_as_readable(&self.repo, "refs/").unwrap_or_default();
            let mut tips: HashSet<Oid> = known.into_iter().filter_map(|(_, id)| id).collect();
            // (a detached one)
            tips.extend(self.repo.refname_to_id("HEAD").ok());
            Ok(tips)
        };
        let packs = self.repo.commondir().join("objects/pack");
        crate::connectivity::lost(&self.repo, &wanted, Some((arrived, &packs)), &near, &tips, self.cancel)
    }

    /// The names of the references that are no links, also of those that cannot be read.
    fn local_references(&self, current: &Current<'_>) -> Result<Vec<String>> {
        let failed = |error: git2::Error| git_error(format!("fatal: {}", crate::config_value::said(&error)), 128);
        let mut references = self.repo.references().map_err(failed)?;
        // (a name that is not text belongs to no rule here)
        let names = references.names().filter_map(std::result::Result::ok).map(String::from);
        Ok(names.filter(|name| !current.is_symbolic(name)).collect())
    }

    /// The object store as it is now: what arrives later in packs is not in it. `None` when it can't be opened, which only
    /// changes the order in which tags are noted.
    fn objects_so_far(&self) -> Option<git2::Odb<'static>> {
        let odb = git2::Odb::new_ext(self.repo.object_format()).ok()?;
        odb.add_disk_alternate(self.repo.commondir().join("objects").to_str()?).ok()?;
        Some(odb)
    }

    fn download(
        &self,
        remote: &mut git2::Remote<'_>,
        link: &Link<'_>,
        specs: &[String],
        tags: AutotagOption,
    ) -> Result<()> {
        link.new_connection();
        let mut callbacks = link.callbacks();
        callbacks.transfer_progress(|stats| {
            link.confirm_sent();
            self.on_transfer(&stats)
        });
        callbacks.sideband_progress(|data| self.on_sideband(data));
        let mut options = FetchOptions::new();
        options.remote_callbacks(callbacks);
        options.proxy_options(link.proxy()?);
        options.follow_redirects(link.redirects());
        options.download_tags(tags);
        options.custom_headers(&link.headers()).map_err(|error| link.map_error(error))?;
        let mut answer = remote.download(specs, Some(&mut options));
        // libgit2 finds the other object format before it asks for anything, and the connection is still open: a clone goes
        // on with it, in the server's format. (On a closed connection the format is not known, and reads as SHA-1.)
        if answer.is_err()
            && self.follow_format
            && !self.cancel.is_cancelled()
            && remote.connected()
            && let Ok(server) = remote.object_format()
            && server != self.repo.object_format()
        {
            self.repo
                .set_empty_object_format(server)
                .map_err(|error| git_error(format!("fatal: {}", crate::config_value::said(&error)), 128))?;
            answer = remote.download(specs, Some(&mut options));
        }
        answer.map_err(|error| {
            crate::other_repository::transfer_between_formats(&error, self.cancel)
                .unwrap_or_else(|| link.map_error(error))
        })
    }

    /// The `branch.<name>.merge` values of the current branch when it follows `remote` (`branch.<name>.remote`).
    fn merges_of(&self, remote: &str) -> Result<Vec<Setting>> {
        let Some(branch) = current_branch(&self.repo) else { return Ok(Vec::new()) };
        match remote_of(&self.config, &branch).refused()? {
            Some(followed) if followed.value.as_deref() == Some(remote.as_bytes()) => {
                merge_values(&self.config, &branch).refused()
            }
            _ => Ok(Vec::new()),
        }
    }

    /// FETCH_HEAD in Git's format: one line per fetched reference, those the current branch follows first.
    /// The first `count` entries of FETCH_HEAD.
    fn write_fetch_head_entries(&self, entries: &[(Option<String>, String)], count: usize) -> Result<()> {
        let text: String = entries.iter().take(count).map(|(_, line)| line.as_str()).collect();
        let path = self.repo.path().join("FETCH_HEAD");
        crate::written::write(&path, text)
            .map_err(|error| git_error(format!("error: cannot write {}: {error}", path.display()), 1))
    }

    // ---- push ---------------------------------------------------------------------------------------------------

    /// A submodule for which a commit records another state, among the commits of `pushed` that no branch of the remote is
    /// known to have: what `push.recurseSubmodules` is about (`git help config`). Git then looks into the submodule; the
    /// engine stops there (`tests/native_push_worktrees.rs`).
    fn submodule_changed_by(&self, remote_name: &str, pushed: &[Oid]) -> Result<Option<String>> {
        let failed = |error: git2::Error| git_error(format!("fatal: {}", crate::config_value::said(&error)), 128);
        let mut walk = self.repo.revwalk().map_err(failed)?;
        for id in pushed.iter().filter(|id| !id.is_zero()) {
            // (a tag of a tree or a file brings no commit)
            let object = self.repo.find_object(*id, None).map_err(failed)?;
            if let Ok(commit) = object.peel_to_commit() {
                walk.push(commit.id()).map_err(failed)?;
            }
        }
        crate::network_current::hide_tracking(&self.repo, &mut walk, remote_name).map_err(failed)?;
        for id in walk {
            self.cancel.check()?;
            let commit = self.repo.find_commit(id.map_err(failed)?).map_err(failed)?;
            let tree = commit.tree().map_err(failed)?;
            let parents = commit
                .parents()
                .map(|parent| parent.tree())
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(failed)?;
            let mut options = git2::DiffOptions::new();
            options.ignore_submodules(false);
            let diff = self.repo.diff_tree_to_tree(parents.first(), Some(&tree), Some(&mut options)).map_err(failed)?;
            for delta in diff.deltas().filter(|delta| delta.new_file().mode() == git2::FileMode::Commit) {
                let file = delta.new_file();
                let Some(bytes) = file.path_bytes() else { continue };
                // a merge that takes the state of one of its parents changes nothing
                let path = crate::paths::from_bytes(bytes);
                let same = |parent: &git2::Tree<'_>| {
                    path.as_deref().is_some_and(|path| parent.get_path(path).is_ok_and(|entry| entry.id() == file.id()))
                };
                if !parents.iter().skip(1).any(same) {
                    return Ok(Some(String::from_utf8_lossy(bytes).into_owned()));
                }
            }
        }
        Ok(None)
    }

    /// `notes`: what earlier runs of this push know of its large files; the error is for [`crate::lfs::upload::rounds`] when
    /// some have to be uploaded first.
    ///
    /// Pushes `refspec` (`[+]src:dst`, one branch) to `remote_name`. `lease` is the value the remote's reference must
    /// still have. Returns when the remote has answered; the error in `Ok` is that of a `reference-transaction` hook which
    /// refused the remote-tracking branch after the remote had taken the push.
    fn push(
        &self,
        remote_name: &str,
        refspec: &str,
        lease: Option<(&str, Oid)>,
        expected_new: Option<Oid>,
        profile: Option<&GitAuthentication>,
        notes: &PushNotes,
    ) -> Result<Option<anyhow::Error>> {
        let remote = self.repo.find_remote(remote_name).map_err(|_| is_missing_remote(remote_name))?;
        // Git pushes to every address of a remote; the engine pushes to one, so several are refused.
        let mut addresses = push_addresses(&self.config, remote_name).refused()?;
        if addresses.len() > 1 {
            return Err(crate::network_error::refused(
                config_value::shown(format!("remote.{remote_name}.pushurl").as_bytes()),
                format!(
                    "The remote '{}' has {} push addresses and Git pushes to all of them, which Simple Git \
                     Desktop does not do. Keep one address (git remote set-url --push).",
                    config_value::shown_address(remote_name),
                    addresses.len()
                ),
            ));
        }
        let url = addresses.pop().ok_or_else(|| is_missing_remote(remote_name))?;
        remote_rules::check_all(&self.config, Format::of(&self.repo)?)?;
        let rules = fetch_refspecs(&remote, remote_name)?;
        let table = Table::read(rules.iter().map(|text| text.as_bytes()), Format::of(&self.repo)?)?;
        drop(remote);
        let spec = Spec::parse(refspec).ok_or_else(|| invalid_argument("The refspec is not valid."))?;
        // (what the pre-push hook is given: the address after `insteadOf` and `pushInsteadOf`, a relative folder still relative)
        let told_url = url.clone();
        let url = self.connected_address(url)?;
        crate::network_policy::check_transfer_settings(&self.config, true, false)?;
        crate::network_policy::check_remote_side_program(&self.config, remote_name, &url, true)?;
        notes.password.replace(self.passwords_in_addresses(remote_name, &url)?);
        let with_submodules = crate::network_policy::submodule_recurse_counts(&self.config)?;
        let mut link = Link::new(self.git, &self.config, &url, profile, self.cancel)?;
        notes.warnings.replace(link.notice().into_iter().collect());
        link.start_in(&self.repo);
        link.signs_in_for(scope_for(&self.repo, &self.config, &link.connect_url)?);
        link.choose_proxy(&self.config, remote_name)?;
        link.keep_of_a_push(&self.config)?;
        let mut local_target = None;
        if let Some(path) = local_path(&url) {
            let absolute = if path.is_absolute() {
                path
            } else {
                full_path(self.repo.workdir().unwrap_or(self.repo.path()).join(path))
            };
            let shown = crate::network_policy::shown_folder(&url, &absolute);
            let target = check_local_push_target(self.git, &self.repo, &absolute, &shown)?;
            if let Some(instead) = &target.instead {
                link.connect_url = instead.clone();
            }
            let connected = link.connect_url.clone();
            let folder = if target.instead.is_some() { Path::new(&connected) } else { &absolute };
            if let Some(address) = crate::network_policy::address_of_folder(&connected, folder) {
                link.connect_url = address;
            }
            local_target = Some(target);
        }
        let mut hooks = HookSet::locate(self.git, &self.repo, "push")?;
        // (Git tells `reference-transaction` of the remote-tracking branch that follows the push)
        hooks.ensure_runnable("push", &["pre-push", "reference-transaction"])?;
        let hooks = RefCell::new(hooks);
        self.cancel.check()?;
        self.report(Progress::phase(Progress::CONNECTING, true));
        let mut anonymous = self
            .repo
            .remote_anonymous_exact(&link.connect_url)
            .map_err(|error| git_error(format!("fatal: {}", crate::config_value::said(&error)), 128))?;
        let rejection: RefCell<Option<anyhow::Error>> = RefCell::new(None);
        let refused_by_remote: RefCell<Vec<(String, String)>> = RefCell::new(Vec::new());
        let accepted_by_remote: RefCell<Vec<String>> = RefCell::new(Vec::new());
        // what the push asks for, by the name on the other side: the old value there and the new one
        let updated: RefCell<Vec<(String, Oid, Oid)>> = RefCell::new(Vec::new());
        let display = link.display_url.clone();
        let force = spec.force;
        let src = spec.src.clone();
        let dst = spec.dst.clone().unwrap_or_else(|| spec.src.clone());
        if let Some(target) = &local_target {
            target.check_hidden(&dst)?;
        }
        let follow_tags = config_value::flag(&self.config, "push.followTags").refused()? == Some(true);
        let mut refspecs = vec![refspec.to_string()];
        // the tags that go with the branch, and the branch's rejection where they go all the same (said after they have)
        let mut tags: Vec<String> = Vec::new();
        let mut branch_rejected: Option<anyhow::Error> = None;
        {
            link.new_connection();
            // Git chooses the tags from what the other side lists, on the connection it then pushes over
            let mut connected;
            let remote = if follow_tags {
                let opened = anonymous.connect_with(
                    git2::Direction::Push,
                    link.callbacks(),
                    link.proxy()?,
                    link.redirects(),
                    &link.headers(),
                );
                connected = match opened {
                    Ok(connected) => connected,
                    Err(error) => {
                        self.cancel.check()?;
                        return Err(crate::other_repository::push_between_formats(&error, self.cancel)
                            .unwrap_or_else(|| link.map_error(error)));
                    }
                };
                let mut heads = remote_heads(connected.remote())?;
                // (what a folder hides is not in the list that Git gets of it)
                heads.retain(|head| local_target.as_ref().is_none_or(|target| target.check_hidden(&head.name).is_ok()));
                let new = self
                    .repo
                    .refname_to_id(&src)
                    .map_err(|error| git_error(format!("fatal: {}", crate::config_value::said(&error)), 128))?;
                if expected_new.is_some_and(|expected| expected != new) {
                    return Err(changed_while_pushing());
                }
                tags = self.tags_to_follow(&heads, &dst, new)?;
                if !tags.is_empty() {
                    let old = heads.iter().find(|head| head.name == dst).map(|head| head.oid);
                    let moves = old != Some(new);
                    branch_rejected = if let Some((lease_ref, expected)) = lease
                        && dst == lease_ref
                        && moves
                        && old != Some(expected)
                    {
                        Some(push_rejected(&display, &src, &dst, "stale info"))
                    } else if !force
                        && moves
                        && old.map_or(Ok(false), |old| self.is_fast_forward(old, new).map(|yes| !yes))?
                    {
                        Some(push_rejected(&display, &src, &dst, NOT_FORWARD))
                    } else {
                        match local_target.as_ref().filter(|_| moves).and_then(|to| to.denies(&dst, old.is_some())) {
                            None => None,
                            Some(Denial::Rejected(why)) => Some(remote_rejected(&display, &src, &dst, &why)),
                            // (the tags stay here too)
                            Some(Denial::Refused(why)) => return Err(why),
                        }
                    };
                    if branch_rejected.is_some() {
                        refspecs.clear();
                    }
                    refspecs.extend(tags.iter().map(|name| format!("{name}:{name}")));
                }
                connected.remote()
            } else {
                &mut anonymous
            };
            // (what goes out is listed: only this repository is read)
            let is_listing = std::cell::Cell::new(false);
            // Git's pre-push hook: arguments the remote's name and address; a line per reference on its input. It runs before the
            // objects are listed, as in Git, unless it uploads no large files: then the look for them comes first, which wants the list.
            let is_hook_done = std::cell::Cell::new(false);
            let run_hook = |updates: &[git2::PushUpdate<'_>]| -> Result<(), git2::Error> {
                let mut input = String::new();
                // (a reference that is up to date gets no line; the hook runs all the same)
                for update in updates.iter().filter(|update| update.src() != update.dst()) {
                    let local = update.src_refname().unwrap_or("");
                    input.push_str(&format!(
                        "{local} {} {} {}\n",
                        update.dst(),
                        update.dst_refname().unwrap_or(""),
                        update.src()
                    ));
                }
                let arguments = [remote_name.to_string(), told_url.clone()];
                let ran = hooks.borrow_mut().run(
                    "pre-push",
                    &arguments,
                    Some(input.as_bytes()),
                    &[],
                    Strength::Aborts,
                    self.cancel,
                );
                if let Err(error) = ran {
                    let cancelled = crate::cancel::is_cancelled(&error);
                    *rejection.borrow_mut() = Some(error);
                    return Err(git2::Error::from_str(if cancelled {
                        "cancelled"
                    } else {
                        "the pre-push hook failed"
                    }));
                }
                // the server accepted the request that asked for the push
                link.confirm_sent();
                is_hook_done.set(true);
                Ok(())
            };
            let mut callbacks = link.callbacks();
            // A request to stop is no answer to what the remote says: that a push it has finished was cancelled would be
            // wrong. Cancel ends the waiting between the messages instead (`network_wait`).
            callbacks.sideband_progress(|data| {
                self.on_sideband(data);
                true
            });
            callbacks.push_negotiation(|updates| {
                self.cancel.check().map_err(|_| git2::Error::from_str("cancelled"))?;
                for update in updates {
                    let old = update.src();
                    let new = update.dst();
                    let name = update.dst_refname().unwrap_or("").to_string();
                    updated.borrow_mut().push((name.clone(), old, new));
                    if name == dst && expected_new.is_some_and(|expected| expected != new) {
                        *rejection.borrow_mut() = Some(changed_while_pushing());
                        return Err(git2::Error::from_str("the branch changed"));
                    }
                    // (as in Git, a branch that is up to date asks for no lease: the push arrived the last time, and this
                    // repository did not hear of it or could not note it)
                    if let Some((lease_ref, expected)) = lease
                        && name == lease_ref
                        && old != new
                        && old != expected
                    {
                        *rejection.borrow_mut() = Some(push_rejected(&display, &src, &name, "stale info"));
                        return Err(git2::Error::from_str("stale info"));
                    }
                    if !force && !old.is_zero() && old != new {
                        let why = match self.is_fast_forward(old, new) {
                            Ok(true) => None,
                            Ok(false) => Some(push_rejected(&display, &src, &name, NOT_FORWARD)),
                            Err(error) => Some(error),
                        };
                        if let Some(why) = why {
                            *rejection.borrow_mut() = Some(why);
                            return Err(git2::Error::from_str("non-fast-forward"));
                        }
                    }
                }
                for update in updates.iter().filter(|update| update.src() != update.dst()) {
                    let name = update.dst_refname().unwrap_or("");
                    let is_listed = !update.src().is_zero();
                    if let Some(denial) = local_target.as_ref().and_then(|target| target.denies(name, is_listed)) {
                        *rejection.borrow_mut() = Some(match denial {
                            Denial::Rejected(why) => remote_rejected(&display, &src, name, &why),
                            Denial::Refused(why) => why,
                        });
                        return Err(git2::Error::from_str("denied by the remote's worktrees"));
                    }
                }
                if with_submodules {
                    // (a tag that goes with the push stands for its commit)
                    let pushed: Vec<Oid> = updates.iter().map(|update| self.commit_of(update.dst())).collect();
                    let error = match self.submodule_changed_by(remote_name, &pushed) {
                        Ok(changed) => changed.map(with_a_submodule),
                        Err(error) => Some(error),
                    };
                    if error.is_some() {
                        *rejection.borrow_mut() = error;
                        return Err(git2::Error::from_str("the submodules would have to be pushed"));
                    }
                }
                if crate::lfs::hook::missing(self.git, &self.repo, &hooks.borrow()).is_none() {
                    run_hook(updates)?;
                }
                self.report(Progress::phase("Counting objects", true));
                is_listing.set(true);
                Ok(())
            });
            callbacks.push_listed(|updates, objects| {
                is_listing.set(false);
                self.cancel.check().map_err(|_| git2::Error::from_str("cancelled"))?;
                // Git LFS: pointers go out only when something uploads their content
                if !is_hook_done.get() {
                    let values: Vec<(Oid, Oid)> = updates.iter().map(|update| (update.src(), update.dst())).collect();
                    let moved = || updates.iter().filter(|update| !update.dst().is_zero());
                    let error = moved().map(|update| self.commit_of(update.dst())).next().and_then(|tip| {
                        let pushes = crate::lfs::upload::Pushes {
                            remote: remote_name,
                            updates: &values,
                            address: &url,
                            tip,
                            profile,
                            key: link.signed_in_with(),
                            reference: moved().find_map(|update| update.dst_refname().ok()),
                        };
                        notes.uploads.look(self.git, &self.repo, &self.config, &pushes, objects, self.cancel).err()
                    });
                    if let Some(error) = error {
                        let cancelled = crate::cancel::is_cancelled(&error);
                        *rejection.borrow_mut() = Some(error);
                        let why = if cancelled { "cancelled" } else { "Git LFS content would not be uploaded" };
                        return Err(git2::Error::from_str(why));
                    }
                    run_hook(updates)?;
                }
                crate::network_push_check::listed(
                    updates.iter().filter_map(|to| Some((to.dst_refname().ok()?.to_string(), to.src()))).collect(),
                );
                // A pack does nothing before its last bytes are there, so from its first bytes on (below) the push may have
                // reached the remote. A deletion needs no pack, and a folder's references may be written without a report.
                if local_target.is_some() || updates.iter().any(|update| update.dst().is_zero()) {
                    link.mark_pack_sent();
                }
                self.report(Progress::phase("Writing objects", true));
                Ok(())
            });
            // (called for the first time just before the first bytes of the pack go to the transport, which looks for a cancel
            // after that call: with one the pack stays here, without one it goes out)
            callbacks.push_transfer_progress(|current, total, bytes| {
                self.report(Progress {
                    phase: "Writing objects".into(),
                    percent: (total > 0).then(|| (current * 100 / total) as i32),
                    completed: Some(current as i64),
                    total: Some(total as i64),
                    can_cancel: true,
                    is_remote: false,
                    detail: None,
                });
                if bytes > 0 || !self.cancel.is_cancelled() {
                    link.mark_pack_sent();
                }
            });
            callbacks.push_update_reference(|name, status| {
                match status {
                    Some(status) => {
                        let why = if crate::network_push_check::is_rewind(name) { NOT_FORWARD } else { status };
                        refused_by_remote.borrow_mut().push((name.to_string(), why.to_string()));
                    }
                    None => accepted_by_remote.borrow_mut().push(name.to_string()),
                }
                Ok(())
            });
            let mut options = PushOptions::new();
            options.remote_callbacks(callbacks);
            // (pack.threads, or else one for each processor)
            options.packbuilder_parallelism(0);
            options.proxy_options(link.proxy()?);
            options.follow_redirects(link.redirects());
            options.custom_headers(&link.headers()).map_err(|error| link.map_error(error))?;
            let checks = local_target
                .as_ref()
                .map(|to| crate::network_push_check::begin(&self.repo, to.denies_rewinds(), &to.who, self.cancel));
            let mut sent = remote.push(&refspecs, Some(&mut options));
            if link.was_push_closed()
                && let Err(error) = sent
            {
                let failure = link.map_error(error);
                let asked = updated.borrow().clone();
                self.report(Progress::phase(Progress::CONNECTING, true));
                if let Err(refusal) = self.push_once_more(&link, &refspecs, &asked) {
                    let end = match self.cancel.is_cancelled() {
                        true => PushEnd::Cancelled,
                        false => PushEnd::Interrupted(refusal.unwrap_or_else(|| failure.to_string())),
                    };
                    return Err(push_unsure(&link.display_url, &dst, end));
                }
                accepted_by_remote.borrow_mut().extend(asked.into_iter().map(|(name, ..)| name));
                sent = Ok(());
            }
            if let Err(error) = sent {
                // (a folder's references are written after all was looked at)
                let unchanged = checks.as_ref().is_some_and(|checks| !checks.began_to_write());
                if let Some(reason) = rejection.borrow_mut().take() {
                    return Err(reason);
                }
                if let Some(why) = checks.as_ref().and_then(|checks| checks.failed()) {
                    return Err(match crate::cancel::is_cancelled(&why) {
                        true => why,
                        false => git_error(
                            format!(
                                "{why:#}\nThe remote was not changed.\nerror: failed to push some refs to '{}'",
                                link.display_url
                            ),
                            1,
                        ),
                    });
                }
                if !link.is_pack_sent()
                    && let Some(refusal) = crate::other_repository::push_between_formats(&error, self.cancel)
                {
                    return Err(refusal);
                }
                if link.is_push_given()
                    && let Some(why) = crate::network_conn::redirect_of_a_push(&error)
                {
                    let url = &link.display_url;
                    return Err(git_error(format!("{why}\nerror: failed to push some refs to '{url}'"), 1));
                }
                if let Some(why) = crate::network_conn::unreadable_object(&error) {
                    return Err(git_error(
                        format!(
                            "The push was stopped: {why}. The remote was not changed.\nerror: failed to push some refs to '{}'",
                            link.display_url
                        ),
                        1,
                    ));
                }
                if is_listing.get() && !self.cancel.is_cancelled() {
                    let changed: Vec<(Oid, Oid)> = updated.borrow().iter().map(|&(_, old, new)| (old, new)).collect();
                    return Err(self.why_not_listed(remote_name, &changed, &error, &link.display_url));
                }
                let status = push_status(&error);
                let is_asked_late = error.message() == ASKED_WITH_THE_PACK;
                let failure = link.map_error(error);
                // (408 when all of the push went out on a used connection: `git_http_client_may_be_unasked` in libgit2)
                if let Some(why) = status.and_then(|status| push_refused_by_status(status, is_asked_late))
                    && link.is_push_given()
                    && !(status == Some(408) && link.is_pack_sent())
                {
                    return Err(push_refused(&why, &link.display_url));
                }
                if link.is_pack_sent() && !unchanged {
                    // A timeout, a lost connection, a cancel: the pack is out, so the remote may have taken it.
                    let end = if crate::cancel::is_cancelled(&failure) {
                        PushEnd::Cancelled
                    } else if let Some(server) = crate::network_error::timed_out(&failure) {
                        PushEnd::TimedOut(server.host.clone(), server.port)
                    } else if let Some(status) = status {
                        PushEnd::Status(status, failure.to_string())
                    } else {
                        PushEnd::Interrupted(failure.to_string())
                    };
                    return Err(push_unsure(&link.display_url, &dst, end));
                }
                return Err(failure);
            }
            // the server took the request with the push, so it took the sign-in it asked for there
            link.confirm_sent();
        }
        let refused = refused_by_remote.into_inner();
        let accepted = accepted_by_remote.into_inner();
        let updated = updated.into_inner();
        // The remote-tracking reference of each reference the remote took (Git: "update by push"), whatever it says about
        // the others. Each is a transaction of its own for the `reference-transaction` hook, zeros for the old value also when
        // the push changed nothing. The remote has the commits by then: Cancel no longer applies, and a hook that refuses
        // stops these updates, not the push.
        let mut hook_refused: Option<anyhow::Error> = None;
        let mut hooks = hooks.into_inner();
        'updated: for (name, _, new) in updated.iter().filter(|(name, ..)| accepted.contains(name)) {
            // (of several refspecs that fit, Git takes the first, and none for a branch that one names and a negative one leaves
            // out)
            if let Found::At(named) = table.stored(name.as_bytes())
                && let Ok(named) = String::from_utf8(named)
                && let Some(local) = written_through(&self.repo, &named)
            {
                let is_noted = match crate::network_current::id_of(&self.repo, &local) {
                    Ok(now) => now == Some(*new),
                    // (it stays as it is, as after Git's push, and the hook is not told)
                    Err(error) => {
                        notes.stays(&local, &error.to_string());
                        continue 'updated;
                    }
                };
                let line = |name: &str| transaction_line(Format::of_id(*new), None, Some(*new), name);
                match RefTransaction::written_through(line(&named), line(&local)).announce(&mut hooks, &Cancel::new()) {
                    Ok(told) => {
                        if notes.move_reference(&self.repo, &local, *new, is_noted) {
                            told.committed();
                        }
                    }
                    Err(error) => {
                        hook_refused = Some(git_error(
                            format!("{error:#}\nThe remote has the push, but {local} was not updated here."),
                            128,
                        ));
                        break 'updated;
                    }
                }
            }
        }
        if let Some(target) = &local_target {
            let moved = updated.iter().filter(|(name, old, new)| old != new && accepted.contains(name));
            notes.warnings.borrow_mut().extend(moved.filter_map(|(name, ..)| target.warning(name)));
        }
        // what went although the push as a whole did not: Git lists each reference, so the person must be told
        let branch_went = updated.iter().any(|(name, old, new)| *name == dst && old != new && accepted.contains(name));
        let tags_went: Vec<&str> = tags.iter().filter(|tag| accepted.contains(tag)).map(String::as_str).collect();
        let what_went = what_went(branch_went.then_some(dst.as_str()), &tags_went);
        if !refused.is_empty() {
            let mut text = String::new();
            // (a server says such things itself)
            for (name, _) in refused.iter().filter(|(_, why)| local_target.is_some() && why == NOT_FORWARD) {
                text.push_str(&format!("remote: error: denying non-fast-forward {name} (you should pull first)\n"));
            }
            text.push_str(&format!("To {}\n", link.display_url));
            for (name, why) in &refused {
                let source = if *name == dst { &src } else { name };
                text.push_str(&format!(" ! [remote rejected] {} ({why})\n", source_and_target(source, name)));
            }
            text.push_str(&format!("error: failed to push some refs to '{}'", link.display_url));
            return Err(git_error(with_line(text, &what_went), 1));
        }
        // Success is the remote saying so about each reference: a reply without a line for one is not a success.
        for name in refspecs.iter().filter_map(|text| text.rsplit(':').next()) {
            if let Some(reason) = push_outcome(name, &accepted) {
                let reason = match &what_went {
                    Some(went) => format!("{went} {reason}"),
                    None => reason,
                };
                return Err(push_unsure(&link.display_url, name, PushEnd::Interrupted(reason)));
            }
        }
        if let Some(rejected) = branch_rejected {
            return Err(match rejected.downcast_ref::<GitError>() {
                Some(error) => git_error(with_line(error.message.clone(), &what_went), error.exit_code),
                None => rejected,
            });
        }
        if let Some(said) = link.ended_badly() {
            return Err(git_error(
                format!(
                    "{said} after the push.\nerror: failed to push some refs to '{}'\nhint: The remote reported that it \
                     took the update.",
                    link.display_url
                ),
                1,
            ));
        }
        Ok(hook_refused)
    }

    /// After a push that went on a used connection and ended without a byte of an answer: the server may have closed the
    /// connection before the push came, or after it took it. Its list says which. Where all of it is as before, the push goes
    /// once more, on a connection of its own; the server compares the old values, so that of the two at most one changes a
    /// reference. Ok: the server has all of it. Err: nobody knows, or the server refused the second one, in its words.
    fn push_once_more(
        &self,
        link: &Link<'_>,
        refspecs: &[String],
        asked: &[(String, Oid, Oid)],
    ) -> std::result::Result<(), Option<String>> {
        let unknown = |_| None;
        self.cancel.check().map_err(|_| None)?;
        link.new_connection();
        let mut remote = self.repo.remote_anonymous_exact(&link.connect_url).map_err(unknown)?;
        let mut connected = remote
            .connect_with(
                git2::Direction::Push,
                link.callbacks(),
                link.proxy().map_err(|_| None)?,
                link.redirects(),
                &link.headers(),
            )
            .map_err(unknown)?;
        let heads = remote_heads(connected.remote()).map_err(|_| None)?;
        let is_at = |name: &str, id: Oid| match heads.iter().find(|head| head.valid_text && head.name == name) {
            Some(head) => head.oid == id,
            None => id.is_zero(),
        };
        if asked.is_empty() {
            return Err(None);
        }
        if asked.iter().all(|(name, _, new)| is_at(name, *new)) {
            return Ok(());
        }
        if !asked.iter().all(|(name, old, _)| is_at(name, *old)) {
            return Err(None);
        }
        let refused: RefCell<Option<String>> = RefCell::new(None);
        let accepted: RefCell<Vec<String>> = RefCell::new(Vec::new());
        let mut callbacks = link.callbacks();
        callbacks.sideband_progress(|data| {
            self.on_sideband(data);
            true
        });
        // (the hooks have seen this push; it is the same one or none)
        callbacks.push_negotiation(|updates| {
            let same = updates.len() == asked.len()
                && updates.iter().all(|update| {
                    let name = update.dst_refname().unwrap_or("");
                    asked
                        .iter()
                        .any(|(asked, old, new)| (asked.as_str(), *old, *new) == (name, update.src(), update.dst()))
                });
            match same && !self.cancel.is_cancelled() {
                true => Ok(()),
                false => Err(git2::Error::from_str("this is not the same push")),
            }
        });
        callbacks.push_update_reference(|name, status| {
            match status {
                Some(why) => {
                    refused.borrow_mut().get_or_insert_with(|| {
                        format!("sent once more, the push to {name} was refused by the remote: {why}")
                    });
                }
                None => accepted.borrow_mut().push(name.to_string()),
            }
            Ok(())
        });
        let mut options = PushOptions::new();
        options.remote_callbacks(callbacks);
        options.packbuilder_parallelism(0);
        options.proxy_options(link.proxy().map_err(|_| None)?);
        options.follow_redirects(link.redirects());
        options.custom_headers(&link.headers()).map_err(unknown)?;
        link.push_goes_alone();
        self.report(Progress::phase("Writing objects", true));
        let sent = connected.remote().push(refspecs, Some(&mut options));
        drop(options);
        if let Some(why) = refused.take() {
            return Err(Some(why));
        }
        let accepted = accepted.take();
        match sent.is_ok() && asked.iter().all(|(name, ..)| accepted.contains(name)) {
            true => Ok(()),
            false => Err(None),
        }
    }

    /// The commit an object stands for; itself where it stands for none.
    fn commit_of(&self, id: Oid) -> Oid {
        self.repo.find_object(id, None).and_then(|object| object.peel_to_commit()).map_or(id, |commit| commit.id())
    }

    /// Refuses the push when the annotated tag `id` leads to a commit that is here and can't be read, by itself or through
    /// other tags: Git ends there, too ("loose object ... is corrupt"). It goes on when the commit is missing, and does not
    /// look at a file or a folder that a tag names.
    fn refuse_a_tag_of_damage(&self, name: &[u8], id: Oid) -> Result<()> {
        let failed = |error: git2::Error| git_error(format!("fatal: {}", crate::config_value::said(&error)), 128);
        let mut at = self.repo.find_tag(id).ok();
        while let Some(tag) = at {
            let target = tag.target_id();
            let kind = match tag.target_type() {
                Some(git2::ObjectType::Commit) => "commit",
                Some(git2::ObjectType::Tag) => "tag",
                _ => return Ok(()),
            };
            match self.repo.odb().map_err(failed)?.read(target) {
                // (Git takes one that can be read, and is another object than its name says, for missing)
                Err(error) if matches!(error.code(), git2::ErrorCode::NotFound | git2::ErrorCode::HashsumMismatch) => {
                    return Ok(());
                }
                Err(_) => {
                    let short = name.strip_prefix(b"refs/tags/").unwrap_or(name);
                    let short = crate::config_value::shown(short);
                    return Err(git_error(
                        format!(
                            "fatal: the tag '{short}' would go with this push (push.followTags), and the {kind} it names \
                             cannot be read: {target} is damaged. Nothing was sent. Repair the object, or delete the tag."
                        ),
                        128,
                    ));
                }
                Ok(_) => at = self.repo.find_tag(target).ok(),
            }
        }
        Ok(())
    }

    /// The tags `push.followTags` adds to a push of `new` to `destination`, sorted, as Git chooses them: annotated, of a
    /// name the other side does not have, and on a commit it has or gets (what it lists and this repository has, without
    /// the old value of the destination, and what is pushed).
    fn tags_to_follow(&self, heads: &[RemoteRef], destination: &str, new: Oid) -> Result<Vec<String>> {
        let failed = |error: git2::Error| git_error(format!("fatal: {}", crate::config_value::said(&error)), 128);
        let there: HashSet<&str> = heads.iter().map(|head| head.name.as_str()).collect();
        let mut candidates: Vec<(Vec<u8>, Oid)> = Vec::new();
        // (Git leaves a tag at home that it cannot read)
        for (name, id) in crate::ref_store::as_far_as_readable(&self.repo, "refs/tags/").map_err(failed)? {
            let text = std::str::from_utf8(&name);
            if text.is_ok_and(|name| there.contains(name)) {
                continue;
            }
            // (a symbolic one: what it leads to)
            let Some(id) = id.or_else(|| self.repo.refname_to_id(text.ok()?).ok()) else { continue };
            let annotated = self.repo.find_object(id, None).is_ok_and(|o| o.kind() == Some(git2::ObjectType::Tag));
            if annotated {
                self.refuse_a_tag_of_damage(&name, id)?;
            }
            let commit = self.commit_of(id);
            if annotated && self.repo.find_commit(commit).is_ok() {
                candidates.push((name, commit));
            }
        }
        if candidates.is_empty() {
            return Ok(Vec::new());
        }
        let mut tips = vec![self.commit_of(new)];
        for head in heads {
            if head.name.starts_with("refs/") && head.name != destination && !head.name.ends_with("^{}") {
                let commit = self.commit_of(head.oid);
                if self.repo.find_commit(commit).is_ok() {
                    tips.push(commit);
                }
            }
        }
        tips.sort();
        tips.dedup();
        // one walk per commit that carries tags, down to where it meets what is there: as Git's cost, not the whole history
        let mut reached = HashMap::new();
        for (_, commit) in &candidates {
            self.cancel.check()?;
            if !reached.contains_key(commit) {
                reached.insert(*commit, self.repo.graph_reachable_from_any(*commit, &tips).map_err(failed)?);
            }
        }
        let mut tags = Vec::new();
        for (name, _) in candidates.into_iter().filter(|(_, commit)| reached[commit]) {
            tags.push(String::from_utf8(name).map_err(|_| {
                crate::network_error::refused(
                    "push.followTags",
                    "This repository sets push.followTags, and a tag that would go with the push has a name that is not \
                     UTF-8 text, which Simple Git Desktop cannot send. Turn the setting off, or push with Git.",
                )
            })?);
        }
        tags.sort();
        Ok(tags)
    }

    /// What to say when the objects that go out could not be listed: one of them can't be read here, and nothing was asked of the
    /// remote. The look at the commits names what it is, where it is one of them or a folder.
    fn why_not_listed(&self, remote: &str, changed: &[(Oid, Oid)], error: &git2::Error, url: &str) -> anyhow::Error {
        match crate::lfs::outgoing::pointers(&self.repo, remote, changed, false, self.cancel) {
            Err(why) => why,
            Ok(_) => push_refused(&format!("The push was stopped: {}.", error.message()), url),
        }
    }

    /// (An old value this repository does not have cannot be an ancestor: Git rejects that push as well.)
    fn is_fast_forward(&self, old: Oid, new: Oid) -> Result<bool> {
        // (a test cancels here, behind the last other look at the token)
        crate::native_write::failpoint("push:forward").map_err(|error| git_error(format!("fatal: {error}"), 128))?;
        Forward::new(&self.repo, self.cancel).is_forward(old, new)
    }
}

/// The branch or HEAD is not the one the person chose any more.
fn changed_while_pushing() -> anyhow::Error {
    git_error("The selected branch or HEAD changed, or Git has an operation in progress. Refresh and try again.", 1)
}

/// What of a push that failed did reach the remote, in a sentence or two; three tags are named at most.
fn what_went(branch: Option<&str>, tags: &[&str]) -> Option<String> {
    let mut said = Vec::new();
    if let Some(branch) = branch {
        said.push(format!("{} was pushed.", branch.strip_prefix("refs/heads/").unwrap_or(branch)));
    }
    if !tags.is_empty() {
        let names: Vec<&str> = tags.iter().take(3).map(|tag| tag.strip_prefix("refs/tags/").unwrap_or(tag)).collect();
        let more = match tags.len().saturating_sub(3) {
            0 => String::new(),
            more => format!(" and {more} more"),
        };
        let (noun, was) = if tags.len() == 1 { ("tag", "was") } else { ("tags", "were") };
        said.push(format!("{} {noun} {was} pushed: {}{more}.", tags.len(), names.join(", ")));
    }
    (!said.is_empty()).then(|| said.join(" "))
}

fn with_line(text: String, line: &Option<String>) -> String {
    match line {
        Some(line) => format!("{text}\n{line}"),
        None => text,
    }
}

fn push_refused(why: &str, url: &str) -> anyhow::Error {
    git_error(format!("{why} The remote was not changed.\nerror: failed to push some refs to '{url}'"), 1)
}

/// libgit2 says this of a large push that the server asks for a sign-in after all: the small request before it had settled that, and
/// the push is out and not kept.
const ASKED_WITH_THE_PACK: &str = "unexpected authentication failure";

/// The HTTP status that was the answer to a push, when that wasn't a success.
fn push_status(error: &git2::Error) -> Option<u16> {
    if error.class() != git2::ErrorClass::Http {
        return None;
    }
    match error.message() {
        ASKED_WITH_THE_PACK => Some(401),
        "proxy authentication required again" => Some(407),
        _ => http_status(error),
    }
}

/// What to say when that status refuses the push: whoever answers 4xx has not taken it. Any other leaves it open: a gateway says
/// 502 or 504 when the server behind it has the push and did not report in time.
fn push_refused_by_status(status: u16, is_asked_late: bool) -> Option<String> {
    if is_asked_late {
        return Some(format!(
            "The server refused the push: it asked for a sign-in when the pack came, and a push of this size isn't kept, so it \
             can't go again (HTTP {status}). If it is smaller than 16 MiB, set http.postBuffer to more than its size."
        ));
    }
    let who = if status == 407 { "proxy" } else { "server" };
    let why = match status {
        401 => ": it asked for a sign-in, or did not accept the one it got",
        403 => ": it is not allowed",
        404 => ": it has no such repository, or doesn't show it to you",
        407 => ": it asked for a sign-in",
        408 => ": it had to wait too long for it",
        413 => ": it is too large",
        429 => ": there were too many requests",
        400..500 => "",
        _ => return None,
    };
    Some(format!("The {who} refused the push{why} (HTTP {status})."))
}

/// A push whose pack was sent and whose result is not known.
fn push_unsure(url: &str, destination: &str, end: PushEnd) -> anyhow::Error {
    PushUnsure { end, url: url.to_string(), destination: destination.to_string() }.into()
}

/// Whether the remote reported the update of `reference` as done: None when it did, else what to tell the person.
fn push_outcome(reference: &str, accepted: &[String]) -> Option<String> {
    if accepted.iter().any(|name| name == reference) {
        None
    } else {
        Some(format!("the remote did not report an update of {reference}"))
    }
}

const TAGS: &str = "refs/tags/*:refs/tags/*";

/// A name that is asked for only to be told the server's references.
const NO_REFERENCE: &str = "refs/none/asked-for";

fn spec_text(spec: &Spec) -> String {
    let force = if spec.force { "+" } else { "" };
    match &spec.dst {
        Some(dst) => format!("{force}{}:{dst}", spec.src),
        None => format!("{force}{}", spec.src),
    }
}

/// `name` as `network_refs::unreadable` gives it.
fn cannot_be_read_there(name: &str) -> anyhow::Error {
    let what = match name.strip_suffix('/') {
        Some(folder) => format!("the folder '{}' of the remote repository cannot be opened", folder.escape_debug()),
        None => format!(
            "the remote repository cannot read its reference '{}': its file is damaged or not readable, or it names an object \
             that is damaged or missing",
            name.escape_debug()
        ),
    };
    git_error(format!("fatal: {what}. No reference was changed."), 128)
}

fn remote_heads(remote: &git2::Remote<'_>) -> Result<Vec<RemoteRef>> {
    let list =
        remote.list().map_err(|error| git_error(format!("fatal: {}", crate::config_value::said(&error)), 128))?;
    Ok(list
        .iter()
        .map(|head| RemoteRef {
            // text from a server may not be UTF-8 (R3): shown with replacement characters, never a panic
            name: String::from_utf8_lossy(head.name_bytes()).into_owned(),
            oid: head.oid(),
            symref_target: head.symref_target_bytes().map(|bytes| String::from_utf8_lossy(bytes).into_owned()),
            valid_text: std::str::from_utf8(head.name_bytes()).is_ok(),
        })
        .collect())
}

/// Git's words for a branch the repository on the other side does not take.
fn remote_rejected(url: &str, src: &str, dst: &str, why: &str) -> anyhow::Error {
    let what = source_and_target(src, dst);
    git_error(format!("To {url}\n ! [remote rejected] {what} ({why})\nerror: failed to push some refs to '{url}'"), 1)
}

/// Why a branch gets no value that was not built on the one it has.
const NOT_FORWARD: &str = "non-fast-forward";

/// `main -> main`, the names as Git shows them. Without a source the target is deleted.
fn source_and_target(src: &str, dst: &str) -> String {
    let short = |name: &str| {
        let short = name.strip_prefix("refs/heads/").or(name.strip_prefix("refs/tags/"));
        short.unwrap_or(name).to_string()
    };
    if src.is_empty() { short(dst) } else { format!("{} -> {}", short(src), short(dst)) }
}

/// The refusal of a push for which Git would push the submodule at `path` first.
fn with_a_submodule(path: String) -> anyhow::Error {
    crate::network_error::refused(
        "submodule.recurse",
        format!(
            "This repository sets submodule.recurse, so Git pushes the submodules first, and the commits to push change \
             the submodule '{path}'. Simple Git Desktop does not do that yet. Push the submodule yourself, and then this \
             repository with push.recurseSubmodules set to no (after submodule.recurse, as the later one counts)."
        ),
    )
}

fn push_rejected(url: &str, source: &str, destination: &str, why: &str) -> anyhow::Error {
    let hint = if why == NOT_FORWARD {
        "\nhint: Updates were rejected because the tip of your current branch is behind\nhint: its remote counterpart. \
         Integrate the remote changes before pushing again."
    } else {
        ""
    };
    git_error(
        format!(
            "To {url}\n ! [rejected]        {source} -> {destination} ({why})\nerror: failed to push some refs to \
             '{url}'{hint}"
        ),
        1,
    )
}

impl Git {
    /// Native fetch of the checkout's default remote (or the one named by an authentication profile).
    pub(crate) fn native_fetch(
        &self,
        location: &RepositoryLocation,
        cancel: &Cancel,
        progress: Option<&dyn Fn(Progress)>,
        profiles: Option<&AuthenticationProfiles>,
    ) -> Result<Vec<String>> {
        self.fetch_asked_by(None, location, cancel, progress, profiles)
    }

    /// `native_fetch` with the value of `GIT_PROTOCOL_FROM_USER` for the policy (`None`: the variable says it). The fetch that an
    /// update of the submodules makes is not the person's own request (`Some(false)`, tests/native_submodule_transport.rs).
    pub(crate) fn fetch_asked_by(
        &self,
        from_user: Option<bool>,
        location: &RepositoryLocation,
        cancel: &Cancel,
        progress: Option<&dyn Fn(Progress)>,
        profiles: Option<&AuthenticationProfiles>,
    ) -> Result<Vec<String>> {
        cancel.check()?;
        let mut engine = Engine::new(self, location, cancel, progress)?;
        engine.from_user = from_user;
        engine.fetch(None, profiles)?;
        Ok(engine.notices.take())
    }

    /// Native `git pull --ff-only --no-rebase` up to the decision: fetches the branch's remote as `native_fetch` does and
    /// then says what Git says: up to date, no merge candidate, several, diverged; or moves the branch, the index and the
    /// working folder to the fetched commit (a fast-forward, see `network_pull`). A tracked pull (`tracked`: the one that
    /// asks for progress) writes `pull --progress --ff-only --no-rebase` into the reflogs, as the command does. Returns the
    /// lines the fetch has to say (see `fetch_noticing`) and those of files the move could not handle.
    ///
    /// `going` is what an earlier run of the same pull has decided, when that ended to download large files: this one goes on
    /// from there, without another fetch. A branch that was moved meanwhile is refused.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn native_pull(
        &self,
        location: &RepositoryLocation,
        cancel: &Cancel,
        progress: Option<&dyn Fn(Progress)>,
        profiles: Option<&AuthenticationProfiles>,
        tracked: bool,
        round: crate::lfs::bring::Round<'_>,
        going: &mut Option<crate::network_pull::Going>,
    ) -> Result<Vec<String>> {
        require_worktree(location)?;
        cancel.check()?;
        if let Some(going) = going {
            // (all but the fetch is looked at anew)
            let repo = crate::native_write::open_for_write(self, location, "pull")?;
            crate::native_write::interrupted_merge::before_write(&repo, "pull")?;
            crate::network_pull::refuse_before_fetch(&repo)?;
            crate::network_pull::refuse_moved(&repo, going)?;
            return self.go_on_with_a_pull(location, cancel, going, round);
        }
        let mut engine = Engine::new(self, location, cancel, progress)?;
        // what Git checks before it fetches
        crate::native_write::interrupted_merge::before_write(&engine.repo, "pull")?;
        crate::native_write::stopped_switch::before_write(self, &engine.repo, cancel)?;
        crate::network_pull::refuse_before_fetch(&engine.repo)?;
        // (what the move after the fetch would refuse is known now, with nothing fetched)
        HookSet::locate(self, &engine.repo, "pull")?.ensure_runnable("pull", &crate::network_pull::HOOKS)?;
        engine.action = Some(format!("pull{} --ff-only --no-rebase", if tracked { " --progress" } else { "" }));
        // Git compares the branch before and after its fetch (a fetch into the checked-out branch, or another program
        // moving it, is "fetch updated the current branch head"); this engine does not go on in that case
        crate::ref_store::refs::HeadState::read_to_write(&engine.repo)?;
        let tip_before = engine.repo.head().ok().and_then(|head| head.target());
        engine.fetch(None, profiles)?;
        let notes = engine.notices.take();
        cancel.check()?;
        let Some(decided) = engine.decide_pull(tip_before)? else { return Ok(notes) };
        let going = going.insert(crate::network_pull::Going { notes, ..decided });
        self.go_on_with_a_pull(location, cancel, going, round)
    }

    fn go_on_with_a_pull(
        &self,
        location: &RepositoryLocation,
        cancel: &Cancel,
        going: &crate::network_pull::Going,
        round: crate::lfs::bring::Round<'_>,
    ) -> Result<Vec<String>> {
        let the_move = crate::network_pull::Move {
            git: self,
            location,
            branch: &going.branch,
            head: going.head,
            target: going.target,
            action: &going.action,
            cancel,
        };
        let notices = crate::network_pull::fast_forward(&the_move, round)?;
        Ok(going.notes.iter().cloned().chain(notices).collect())
    }

    /// Native "Test connection" of a remote (see `Engine::check`).
    pub(crate) fn native_check_remote(
        &self,
        location: &RepositoryLocation,
        name: &str,
        cancel: &Cancel,
        profile: Option<&GitAuthentication>,
    ) -> Result<()> {
        crate::network_retry::repeating(cancel, None, |_| {
            cancel.check()?;
            Engine::new(self, location, cancel, None)?.check(name, profile)
        })
    }

    /// Native push of `branch`: to its upstream, or, for a branch that has none, to `first_remote` with the upstream
    /// set afterwards.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn native_push(
        &self,
        location: &RepositoryLocation,
        branch: &str,
        target: PushTarget<'_>,
        cancel: &Cancel,
        progress: Option<&dyn Fn(Progress)>,
        profiles: Option<&AuthenticationProfiles>,
        notes: &PushNotes,
    ) -> Result<()> {
        require_worktree(location)?;
        cancel.check()?;
        let engine = Engine::new(self, location, cancel, progress)?;
        let reference = format!("refs/heads/{branch}");
        if engine.repo.find_reference(&reference).is_err() {
            return Err(git_error(
                format!("error: src refspec {branch} does not match any\nerror: failed to push some refs"),
                1,
            ));
        }
        let (remote, follow) = match target {
            PushTarget::Named { remote, follow } => (remote, follow),
            PushTarget::Usual { first_remote } => {
                if let Some((remote, merge)) = upstream_of(&engine.config, branch).refused()? {
                    let profile = authentication_for(profiles, Some(&remote));
                    let refused = engine.push(&remote, &format!("{reference}:{merge}"), None, None, profile, notes)?;
                    return refused.map_or(Ok(()), Err);
                }
                let Some(remote) = first_remote.map(str::trim).filter(|name| !name.is_empty()) else {
                    return Err(git_error("Choose a remote to publish this branch.", -1));
                };
                (remote, true)
            }
            PushTarget::Shown { remote, reference: there } => {
                let now = upstream_of(&engine.config, branch).refused()?;
                if now.is_none_or(|(now, merge)| now != remote || merge != there) {
                    return Err(crate::network::upstream_changed(branch));
                }
                let profile = authentication_for(profiles, Some(remote));
                let refused = engine.push(remote, &format!("{reference}:{there}"), None, None, profile, notes)?;
                return refused.map_or(Ok(()), Err);
            }
        };
        let profile = authentication_for(profiles, Some(remote));
        let refused = engine.push(remote, &format!("{reference}:{reference}"), None, None, profile, notes)?;
        if !follow {
            return refused.map_or(Ok(()), Err);
        }
        // --set-upstream (also when a hook refused the remote-tracking branch, as Git): both settings or none, and the file
        // keeps its mode, as Git's does
        let settings = [
            (format!("branch.{branch}.remote"), remote.to_string()),
            (format!("branch.{branch}.merge"), reference.clone()),
        ];
        let settings: Vec<(&str, &str)> = settings.iter().map(|(key, value)| (key.as_str(), value.as_str())).collect();
        let saved = ConfigEdit::begin(engine.repo.commondir(), "push").and_then(|edit| {
            let text = edit.with(&settings)?;
            edit.commit(&text)
        });
        if let Err(error) = saved {
            notes.upstream_not_saved(branch, crate::native_write::why(&error));
        }
        refused.map_or(Ok(()), Err)
    }

    /// See `Git::push_plan`.
    pub(crate) fn native_push_plan(&self, location: &RepositoryLocation, branch: &str) -> Result<PushPlan> {
        let repo = open_repository(self, location)?;
        let config = config_value::as_they_are(&repo)
            .map_err(|error| git_error(format!("fatal: {}", config_value::said(&error)), 128))?;
        let configured: Vec<String> = repo
            .remotes()
            .map_err(|error| git_error(format!("fatal: {}", config_value::said(&error)), 128))?
            .iter()
            .flatten()
            .map(String::from)
            .collect();
        push_plan(&config, branch, &configured).refused()
    }

    /// Native `git push --force-with-lease=<ref>:<id> -- <remote> <commit>:<ref>` with the checks of
    /// `verify_remote_rewrite`.
    pub(crate) fn native_rewrite_remote(
        &self,
        location: &RepositoryLocation,
        rewrite: &RemoteRewrite,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
        profile: Option<&GitAuthentication>,
        notes: &PushNotes,
    ) -> Result<()> {
        cancel.check()?;
        ensure_object_id(&rewrite.expected_remote_commit)?;
        ensure_object_id(&rewrite.local_commit)?;
        require_worktree(location)?;
        let engine = Engine::new(self, location, cancel, progress)?;
        let changed_head = || {
            git_error(
                "The selected branch or HEAD changed, or Git has an operation in progress. Refresh and try again.",
                1,
            )
        };
        let ids = Format::of(&engine.repo)?;
        let local = ids.parse(&rewrite.local_commit).map_err(|_| changed_head())?;
        let expected = ids
            .parse(&rewrite.expected_remote_commit)
            .map_err(|_| invalid_argument("A full Git object ID is required."))?;
        let head = engine.repo.find_reference("HEAD").map_err(|_| changed_head())?;
        let on_branch =
            head.symbolic_target().ok().flatten() == Some(format!("refs/heads/{}", rewrite.branch).as_str());
        let tip = engine.repo.refname_to_id("HEAD").ok();
        if !on_branch || tip != Some(local) || operation(&location.git_directory)?.is_some() {
            return Err(changed_head());
        }
        let upstream_changed = || git_error("The upstream changed. Review the current target before rewriting it.", 1);
        let Some((remote, merge)) = upstream_of(&engine.config, &rewrite.branch).refused()? else {
            return Err(upstream_changed());
        };
        if remote != rewrite.remote || merge != rewrite.remote_ref {
            return Err(upstream_changed());
        }
        engine.repo.find_remote(&remote).map_err(|_| upstream_changed())?;
        let mut addresses = push_addresses(&engine.config, &remote).refused()?;
        if addresses.len() != 1 {
            return Err(git_error("Remote rewrite requires a single push URL.", 1));
        }
        if addresses.pop().as_ref() != Some(&rewrite.push_url) {
            return Err(upstream_changed());
        }
        engine.require_small_rewrite(local, expected)?;
        cancel.check()?;
        let source = format!("refs/heads/{}", rewrite.branch);
        let refused = engine.push(
            &remote,
            &format!("+{source}:{}", rewrite.remote_ref),
            Some((rewrite.remote_ref.as_str(), expected)),
            Some(local),
            profile,
            notes,
        )?;
        refused.map_or(Ok(()), Err)
    }

    /// Native clone with optional progress; a stage folder holds the transfer until it is complete.
    pub(crate) fn native_clone(
        &self,
        remote: &str,
        path: &Path,
        parent: &Path,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
        profile: Option<&GitAuthentication>,
    ) -> Result<(RepositoryLocation, Vec<String>)> {
        crate::network_retry::repeating(cancel, progress, |progress| {
            self.native_clone_once(remote, path, parent, progress, cancel, profile)
        })
    }

    fn native_clone_once(
        &self,
        remote: &str,
        path: &Path,
        parent: &Path,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
        profile: Option<&GitAuthentication>,
    ) -> Result<(RepositoryLocation, Vec<String>)> {
        cancel.check()?;
        self.config_context().activate().map_err(|reason| unsupported_error("clone", reason.reason().to_string()))?;
        check_formats(self, "clone", Made::ByClone)?;
        // an address rule that cannot be read is refused before anything is made
        if let Ok(global) = Config::open_default() {
            let address = instead_of(&global, &clone_address(remote, parent)).refused()?;
            check_passwords(&global, has_password(&address).then(|| "The address to clone".to_string()))?;
        }
        let existed = path.try_exists()?;
        let root = if existed { path } else { parent };
        // the staging folder is made by the resolved folder (see `open_repository`)
        let resolved_root = crate::native_write::resolved_folder(root);
        // what a killed clone left in the folder the staging folder goes in (see `network_stage`)
        let mut clone_notes: Vec<String> = crate::network_stage::sweep(&resolved_root);
        if existed {
            crate::network::check_empty_destination(path, None)?;
        }
        let guard = crate::network_stage::Stage::create(&resolved_root)
            .map_err(|error| git_error(format!("Could not prepare a clone in {}. {error}", root.display()), -1))?;
        let stage = guard.folder().to_path_buf();
        // (until this returns the clone is opened as what it is, a new repository of ours)
        let mut at_work = None;
        let outcome = (|| -> Result<()> {
            // A clone is an empty repository and the engine's own fetch, as Git's clone is: one connection and one download
            // whatever the server's reference names are (libgit2's clone cannot write a name that is not text, not a file
            // name here, or that differs only in capitals from another, and fetching again after its failure would download
            // the pack twice).
            let options = CloneOptions { progress, cancel, profile, from_user: None, follow_format: true, above: None };
            let (new, left_out) = self.clone_by_fetch(remote, parent, &stage, &options)?;
            at_work = new;
            clone_notes.extend(left_out);
            let report = |progress_value: Progress| {
                if let Some(report) = progress {
                    report(progress_value);
                }
            };
            cancel.check()?;
            report(Progress::phase(Progress::FINISHING, false));
            if existed {
                crate::network::check_empty_destination(path, Some(&stage))?;
            } else {
                std::fs::create_dir(path).map_err(|error| {
                    git_error(format!("Could not create the destination {}. {error}", path.display()), -1)
                })?;
            }
            let _ = crate::native_write::failpoint("clone:move");
            crate::held_file::move_folder(&stage.join(".git"), &path.join(".git")).map_err(|error| {
                if !existed {
                    let _ = std::fs::remove_dir(path);
                }
                git_error(format!("Could not move the cloned repository into {}. {error}", path.display()), -1)
            })?;
            if let Some(new) = &mut at_work {
                // (the clone is whole and in its place: where this fails, the new place is asked for like any other)
                let _ = new.moved(path.join(".git"));
            }
            Ok(())
        })()
        .map_err(|error| crate::held_file::told_new(&stage.join(".git"), error));
        if outcome.is_err() && stage.symlink_metadata().is_ok_and(|metadata| metadata.is_dir()) {
            crate::network::remove_clone(&stage.join(".git"));
        }
        if let Err(error) = std::fs::remove_dir(&stage)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            let reason = outcome.as_ref().err().map_or_else(
                || format!("The repository is in {} but checkout has not started.", path.display()),
                |error| error.to_string(),
            );
            return Err(git_error(format!("{reason} Could not remove {}. {error}", stage.display()), -1));
        }
        drop(guard);
        outcome?;
        if let Err(error) = crate::native_write::first_hooks::after_fetch(self, path, parent, cancel) {
            crate::network::remove_clone(&path.join(".git"));
            if !existed {
                let _ = std::fs::remove_dir(path);
            }
            return Err(error);
        }

        let _sharing = crate::native_write::sharing::enter();
        let checkout = (|| -> Result<(RepositoryLocation, Vec<String>)> {
            let location = self.open(path)?;
            let failed = |error: git2::Error| git_error(format!("fatal: {}", crate::config_value::said(&error)), 128);
            let repository = Repository::open(crate::native_write::resolved_folder(path)).map_err(failed)?;
            let config = repository.config().map_err(failed)?;
            crate::native_write::sharing::read(&repository, &config, "clone a repository")?;
            if repository.head().is_ok() {
                let _ = crate::native_write::failpoint("clone:checkout");
                // the engine's own writer; `None`: libgit2 writes them (a name only it takes, or it was asked for)
                if let Some(lines) = crate::network_clone_files::first_checkout(self, &repository, progress)? {
                    let mut notes = std::mem::take(&mut clone_notes);
                    notes.extend(lines);
                    return Ok((location, notes));
                }
                let mut options = CheckoutBuilder::new();
                // (a new clone has no conflicts to write. Without a style libgit2 would look for `merge.conflictStyle`, which Git
                // does not in a clone)
                options.safe().recreate_missing(true).conflict_style_merge(true);
                options.progress(|_, current, total| {
                    if let Some(report) = progress {
                        report(Progress {
                            phase: "Updating files".to_string(),
                            percent: (total > 0).then(|| (current * 100 / total) as i32),
                            completed: Some(current as i64),
                            total: Some(total as i64),
                            can_cancel: false,
                            is_remote: false,
                            detail: None,
                        });
                    }
                });
                repository.checkout_head(Some(&mut options)).map_err(|error| {
                    match crate::native_write::duplicate_entries(&error) {
                        Some(refusal) => git_error(refusal, 1),
                        None => git_error(format!("error: {}", crate::config_value::said(&error)), 1),
                    }
                })?;
                // Files with attributes libgit2 does not honour are written as Git writes them, or named for the notice
                let mut notes = std::mem::take(&mut clone_notes);
                notes.extend(crate::network_clone_files::after_checkout(self, &repository));
                return Ok((location, notes));
            }
            Ok((location, std::mem::take(&mut clone_notes)))
        })();
        let (location, mut notes) = checkout.map_err(|error| {
            git_error(format!("The repository was cloned to {} but checkout failed.\n\n{error}", path.display()), -1)
        })?;
        notes.extend(crate::native_write::first_hooks::after_checkout(self, path).map_err(|error| {
            git_error(
                format!("The repository was cloned to {}, and its files are there.\n\n{error}", path.display()),
                1,
            )
        })?);
        Ok((location, notes))
    }
}

/// Whether the repository in `common` has no object at all, nor another place to look for one: its folder of objects has
/// nothing but an empty `info` and an empty `pack`. (A template can bring some.) What can't be read is no such folder.
fn has_no_object(common: &Path) -> bool {
    let entries = |folder: &Path| -> std::io::Result<Vec<std::ffi::OsString>> {
        std::fs::read_dir(folder)?.map(|entry| Ok(entry?.file_name())).collect()
    };
    let objects = common.join("objects");
    entries(&objects).is_ok_and(|names| {
        names.iter().all(|name| {
            (name == "info" || name == "pack") && entries(&objects.join(name)).is_ok_and(|inside| inside.is_empty())
        })
    })
}

/// The ids in FETCH_HEAD that are to be merged. What stands behind them is of any bytes (a branch, an address).
fn heads_to_merge(entries: &[u8], ids: Format) -> Vec<Oid> {
    let id_of = |line: &[u8]| {
        let mut fields = line.splitn(3, |byte| *byte == b'\t');
        let (id, flag) = (fields.next()?, fields.next()?);
        if !flag.is_empty() {
            return None;
        }
        ids.parse(std::str::from_utf8(id).ok()?).ok()
    };
    entries.split(|byte| *byte == b'\n').filter_map(id_of).collect()
}

/// The entries of FETCH_HEAD as (the local reference the entry updates, if any, and the line), in the order Git writes
/// them: the references marked for merge first.
fn fetch_head_entries(url: &str, plan: &Plan, merges: &[String]) -> Vec<(Option<String>, String)> {
    // Git writes the address without trailing slashes and without a final `.git`
    let url = url.trim_end_matches('/');
    let url = if url.len() > 5 { url.strip_suffix(".git").unwrap_or(url) } else { url };
    let url = &url.replace('\n', "\\n");
    let mut lines: Vec<(bool, Option<String>, String)> = Vec::new();
    let mut marked: Vec<&str> = Vec::new();
    // (only names that can be written as text)
    for fetched in plan.fetched.iter().filter(|fetched| !fetched.source.contains(char::is_control)) {
        // a reference asked for twice (the upstream is a tag, and the tag was followed too) is marked for merge once:
        // Git writes the merge line, and the followed tag after it as `not-for-merge`
        let merges = merges.iter().any(|merge| merge == &fetched.source) && !marked.contains(&fetched.source.as_str());
        if merges {
            marked.push(&fetched.source);
        }
        let what = match fetched.source.as_str() {
            name if name.starts_with("refs/heads/") => {
                format!("branch '{}' of {url}", &name["refs/heads/".len()..])
            }
            name if name.starts_with("refs/tags/") => format!("tag '{}' of {url}", &name["refs/tags/".len()..]),
            name if name.starts_with("refs/remotes/") => {
                format!("remote-tracking branch '{}' of {url}", &name["refs/remotes/".len()..])
            }
            "HEAD" => url.to_string(),
            name => format!("'{name}' of {url}"),
        };
        let flag = if merges { "" } else { "not-for-merge" };
        lines.push((merges, fetched.local.clone(), format!("{}\t{flag}\t{what}\n", fetched.oid)));
    }
    lines.sort_by_key(|(merges, _, _)| !*merges);
    lines.into_iter().map(|(_, local, line)| (local, line)).collect()
}

/// The address a clone remembers: as typed (a `file://` address too, as Git keeps it: rules may match it), but a relative path
/// is put behind `base`. Its `..` stays: behind a link it leads out of the folder that the link leads to. Windows takes a `..`
/// back by the name alone, so there `base` is named as the system names it (`tests/native_junction.rs`).
fn clone_address(remote: &str, base: &Path) -> String {
    match local_path(remote).filter(|_| !remote.starts_with("file://")) {
        Some(local) if !local.is_absolute() => {
            let below = !matches!(
                local.components().next(),
                Some(std::path::Component::Prefix(_) | std::path::Component::RootDir)
            );
            let folder = full_path(base);
            // (`\x` and `C:x` are not below `base`; it only gives them their drive)
            let folder = if cfg!(windows) && below { named_by_the_system(folder) } else { folder };
            let absolute = folder.join(local).to_string_lossy().into_owned();
            if cfg!(windows) { absolute.replace('\\', "/") } else { absolute }
        }
        _ => remote.to_string(),
    }
}

/// `folder` without a junction, a `subst` drive or other capitals in it. As given when the system cannot say, or has only a name
/// for it that cannot be written without `\\?\` (a volume without a letter): `/` does not separate in such a path.
fn named_by_the_system(folder: std::path::PathBuf) -> std::path::PathBuf {
    let real = crate::native_write::resolved_folder(&folder);
    if real.to_str().is_none_or(|real| real.starts_with(r"\\?\")) { folder } else { real }
}

impl Git {
    /// A clone made of an empty repository and the engine's own fetch, as Git makes it: every tag, `refs/remotes/origin/HEAD`,
    /// and the references libgit2's clone cannot write (see `network_refs::apply`). Those that cannot be written at all (a
    /// name that is not text) are left out and named in the returned notice lines. The default branch is set up as a clone
    /// does (a local branch that follows `origin`), or, when it is one of those left out, no branch is checked out.
    fn clone_by_fetch(
        &self,
        remote: &str,
        base: &Path,
        stage: &Path,
        options: &CloneOptions<'_>,
    ) -> Result<(Option<AtWork>, Vec<String>)> {
        let CloneOptions { progress, cancel, profile, from_user, follow_format, .. } = *options;
        let address = clone_address(remote, base);
        let _sharing = crate::native_write::sharing::enter();
        let _patience = crate::held_file::patience();
        // (where a test holds a file)
        let before = |step: &str| drop(crate::native_write::failpoint(step));
        let at_work;
        {
            let failed = |error: git2::Error| git_error(format!("fatal: {}", crate::config_value::said(&error)), 128);
            let mut made = git2::RepositoryInitOptions::new();
            crate::native_write::template::Template::chosen(self, base)?.prepare(&stage.join(".git"), &mut made)?;
            before("clone:repository");
            let repo;
            (repo, at_work) = crate::native_write::init::make(stage, &made).map_err(failed)?;
            crate::native_write::sharing::new_repository(repo.path(), "clone a repository")?;
            // (hooks that cannot be run are refused before the connection)
            if follow_format {
                HookSet::locate(self, &repo, "clone")?
                    .ensure_runnable("clone", &crate::native_write::first_hooks::HOOKS)?;
            }
            before("clone:remote");
            repo.remote("origin", &address).map_err(failed)?;
            // A folder says its format before the connection, and the repository is opened with it below: libgit2 makes its
            // reader of the list a shallow history begins at when it opens one, for the names it has then. (A server that
            // sends such a list is not taken, see `download`.)
            if follow_format {
                let config = repo
                    .config()
                    .map_err(|error| git_error(format!("fatal: {}", crate::config_value::said(&error)), 128))?;
                let source = local_path(&repository_address(instead_of(&config, &address).refused()?));
                if source.and_then(|path| crate::other_repository::format_of_source(&path)) == Some(Format::Sha256) {
                    before("clone:format");
                    repo.set_empty_object_format(Format::Sha256.to_git2())
                        .map_err(|error| git_error(format!("fatal: {}", crate::config_value::said(&error)), 128))?;
                }
            }
        }
        let location = self.open(stage)?;
        let mut engine = Engine::new(self, &location, cancel, progress)?;
        engine.from_user = from_user;
        engine.follow_format = follow_format;
        engine.persons_clone = from_user.is_none();
        engine.all_tags.set(true);
        engine.fetch_named("origin".to_string(), profile)?;
        let mut notes = engine.notices.take();
        let seen = engine.seen.take();
        let repo = &engine.repo;
        // what the reflogs say, as Git's clone writes them: the commit HEAD is at, and the references that log it
        let mut logged: Option<(Oid, Vec<String>)> = None;
        let packed_head = repo.refname_to_id("refs/remotes/origin/HEAD").ok();
        let reason = format!("clone: from {}", crate::network_conn::anonymize_url(&address));
        if let Some(seen) = &seen
            && let Some(head) = &seen.head
        {
            let target = head.symref_target.as_deref().and_then(|target| target.strip_prefix("refs/heads/"));
            let chosen: Option<(String, Oid)> = match target {
                Some(name) => seen.branches.iter().find(|(branch, _)| branch == name).cloned(),
                // a server that does not say where HEAD points: the branch at the same commit, `init.defaultBranch` first
                None => {
                    let preferred = config_value::bytes(&engine.config, "init.defaultBranch").refused()?;
                    let preferred = preferred.unwrap_or_else(|| b"master".to_vec());
                    let mut same: Vec<&(String, Oid)> =
                        seen.branches.iter().filter(|(_, oid)| *oid == head.oid).collect();
                    same.sort_by(|a, b| {
                        (a.0.as_bytes() != preferred).cmp(&(b.0.as_bytes() != preferred)).then_with(|| a.0.cmp(&b.0))
                    });
                    same.first().map(|entry| (*entry).clone())
                }
            };
            // a default branch that cannot be a file here (`aux`): left out like the others, and said
            let chosen = chosen
                .filter(|(branch, _)| !crate::network_packed::is_not_a_file_name(&format!("refs/heads/{branch}")));
            match chosen {
                Some((branch, oid)) => {
                    let name = format!("refs/heads/{branch}");
                    before("clone:branch");
                    repo.reference(&name, oid, false, &reason)
                        .map_err(|error| git_error(format!("fatal: {}", crate::config_value::said(&error)), 128))?;
                    let mut config = repo
                        .config()
                        .map_err(|error| git_error(format!("fatal: {}", crate::config_value::said(&error)), 128))?;
                    before("clone:settings");
                    for (key, value) in [("remote", "origin".to_string()), ("merge", name.clone())] {
                        config
                            .set_str(&format!("branch.{branch}.{key}"), &value)
                            .map_err(|error| git_error(format!("fatal: {}", crate::config_value::said(&error)), 128))?;
                    }
                    before("clone:head");
                    repo.set_head(&name)
                        .map_err(|error| git_error(format!("fatal: {}", crate::config_value::said(&error)), 128))?;
                    // `refs/remotes/origin/HEAD` points at the remote's default branch, as `git clone` sets it
                    let tracking = format!("refs/remotes/origin/{branch}");
                    let mut logs = vec!["HEAD".to_string(), name.clone()];
                    if repo.find_reference(&tracking).is_ok()
                        || crate::network_packed::read_packed(repo.commondir(), Format::of_id(oid), &tracking)?
                            .is_some()
                    {
                        before("clone:origin-head");
                        repo.reference_symbolic("refs/remotes/origin/HEAD", &tracking, true, &reason)
                            .map_err(|error| git_error(format!("fatal: {}", crate::config_value::said(&error)), 128))?;
                        logs.push("refs/remotes/origin/HEAD".to_string());
                    }
                    logged = Some((oid, logs));
                }
                None if target.is_some() => notes.push(format!(
                    "The default branch of the server ({}) was one of those left out, so no branch is checked out.",
                    head.symref_target.as_deref().unwrap_or_default().trim_start_matches("refs/heads/")
                )),
                // a server whose HEAD is no branch's tip: a clone is detached at that commit
                None => {
                    repo.set_head_detached(head.oid)
                        .map_err(|error| git_error(format!("fatal: {}", crate::config_value::said(&error)), 128))?;
                    logged = Some((head.oid, vec!["HEAD".to_string()]));
                }
            }
        } else if let Some(seen) = &seen {
            if seen.total == 0 {
                // An empty repository: Git (protocol 0) keeps its own default branch, unborn, with the branch's settings.
                // (With protocol 2 it takes the server's unborn branch; libgit2 speaks protocol 0 only.)
                let branch = repo
                    .find_reference("HEAD")
                    .ok()
                    .and_then(|head| head.symbolic_target().ok().flatten().map(str::to_string))
                    .and_then(|target| target.strip_prefix("refs/heads/").map(str::to_string));
                if let Some(branch) = branch {
                    let mut config = repo
                        .config()
                        .map_err(|error| git_error(format!("fatal: {}", crate::config_value::said(&error)), 128))?;
                    before("clone:settings");
                    for (key, value) in [("remote", "origin".to_string()), ("merge", format!("refs/heads/{branch}"))] {
                        config
                            .set_str(&format!("branch.{branch}.{key}"), &value)
                            .map_err(|error| git_error(format!("fatal: {}", crate::config_value::said(&error)), 128))?;
                    }
                }
                notes.push("You appear to have cloned an empty repository.".to_string());
            } else {
                // References, but no HEAD among them (the server's HEAD names a branch that is not there). Git, with
                // protocol 0, guesses: the branch of the default name (`init.defaultBranch`, else `master`) if the server has
                // it, which is checked out with its settings and no `origin/HEAD`; else nothing is checked out, the unborn
                // default branch gets the settings, and Git says so
                let local = repo
                    .find_reference("HEAD")
                    .ok()
                    .and_then(|head| head.symbolic_target().ok().flatten().map(str::to_string))
                    .and_then(|target| target.strip_prefix("refs/heads/").map(str::to_string));
                let guess = local.as_ref().and_then(|branch| {
                    seen.branches
                        .iter()
                        .find(|(name, _)| name == branch)
                        .filter(|_| !crate::network_packed::is_not_a_file_name(&format!("refs/heads/{branch}")))
                        .map(|(_, oid)| (branch.clone(), *oid))
                });
                if let Some(branch) = &local {
                    let mut config = repo
                        .config()
                        .map_err(|error| git_error(format!("fatal: {}", crate::config_value::said(&error)), 128))?;
                    before("clone:settings");
                    for (key, value) in [("remote", "origin".to_string()), ("merge", format!("refs/heads/{branch}"))] {
                        config
                            .set_str(&format!("branch.{branch}.{key}"), &value)
                            .map_err(|error| git_error(format!("fatal: {}", crate::config_value::said(&error)), 128))?;
                    }
                }
                match guess {
                    Some((branch, oid)) => {
                        let name = format!("refs/heads/{branch}");
                        before("clone:branch");
                        repo.reference(&name, oid, false, &reason)
                            .map_err(|error| git_error(format!("fatal: {}", crate::config_value::said(&error)), 128))?;
                        before("clone:head");
                        repo.set_head(&name)
                            .map_err(|error| git_error(format!("fatal: {}", crate::config_value::said(&error)), 128))?;
                        logged = Some((oid, vec!["HEAD".to_string(), name]));
                    }
                    None => notes.push("remote HEAD refers to nonexistent ref, unable to checkout.".to_string()),
                }
            }
        }
        before("clone:logs");
        match logged {
            Some((oid, names)) => crate::network_refs::write_clone_logs(repo, &reason, oid, &names, packed_head)
                .map_err(|error| git_error(format!("fatal: {}", crate::config_value::said(&error)), 128))?,
            // nothing was checked out: Git's clone leaves no reflog, and the fetch's own are dropped
            None => {
                let _ = std::fs::remove_dir_all(repo.path().join("logs"));
            }
        }
        // a clone leaves no FETCH_HEAD
        let _ = std::fs::remove_file(repo.path().join("FETCH_HEAD"));
        if from_user.is_none() {
            self.name_the_typed_account(repo, &engine.config, &address)?;
        }
        Ok((at_work, notes))
    }

    /// Writes what was chosen for this clone into its settings. For a repository kept apart, the marker. The account into
    /// `origin`'s address, where that one is kept apart or another account is known for the server: the next fetch then
    /// sends this one. An address that an `insteadOf` rewrites, or that names a user, is left as it is.
    fn name_the_typed_account(&self, repo: &Repository, config: &Config, address: &str) -> Result<()> {
        let used = instead_of(config, address).refused()?;
        let chosen = repository_key(&used).and_then(|key| self.network().chosen_for(&key));
        let (Some(chosen), Some((server, user))) = (chosen, service_of(&used)) else { return Ok(()) };
        let marker = format!("credential.{server}.useHttpPath");
        let with_account = crate::settings::replace_user_info(address, Some(chosen.username()));
        let mut settings: Vec<(&str, &str)> = Vec::new();
        if chosen.only_here {
            settings.push((&marker, "true"));
        }
        if chosen.named && used == address && user.is_none() {
            settings.push(("remote.origin.url", &with_account));
        }
        if settings.is_empty() {
            return Ok(());
        }
        let held = ConfigEdit::begin(repo.commondir(), "clone a repository")?;
        let text = held.with(&settings)?;
        held.commit(&text)
    }

    /// The transfer half of a submodule's clone: `stage` holds `.git` afterwards, with no file checked out and the address as
    /// typed in `remote "origin"`. The transports are checked before anything is made, with the `from_user` of the options (a
    /// submodule's clone is not the person's own request: `Some(false)`). Returns what was left out, for the notice, and what lets
    /// the new repository be opened until it is dropped ([`crate::native_write::init::make`]).
    pub(crate) fn clone_to_stage(
        &self,
        remote: &str,
        base: &Path,
        stage: &Path,
        options: &CloneOptions<'_>,
    ) -> Result<(Option<AtWork>, Vec<String>)> {
        let global = Config::open_default()
            .map_err(|error| git_error(format!("fatal: {}", crate::config_value::said(&error)), 128))?;
        // `url.<base>.insteadOf` decides where the engine connects; the repository keeps the address as typed.
        let connect = instead_of(&global, &clone_address(remote, base)).refused()?;
        crate::network_policy::check_protocol_allowed_as(self, &global, &connect, options.from_user)?;
        crate::network_policy::check_transfer_settings(&global, false, true)?;
        for config in [Some(&global), options.above].into_iter().flatten() {
            check_passwords(config, has_password(&connect).then(|| "The address of the submodule".to_string()))?;
        }
        network_refs::check_committer(self, &global)?;
        check_formats(self, "clone a submodule", Made::ByClone)?;
        // a source of the other object format is refused by name, as by a clone
        if let Some(refusal) =
            local_path(&repository_address(connect)).and_then(|source| crate::other_repository::refused_source(&source))
        {
            return Err(refusal);
        }
        self.clone_by_fetch(remote, base, stage, options)
            .map_err(|error| crate::held_file::told_new(&stage.join(".git"), error))
    }
}

impl Engine<'_> {
    /// C#: `RequireSmallRewriteAsync`: at most `MAXIMUM_REWRITE_DIVERGENCE` commits on either side.
    fn require_small_rewrite(&self, local: Oid, remote: Oid) -> Result<()> {
        let maximum = crate::revisions::MAXIMUM_REWRITE_DIVERGENCE + 1;
        let count = |tip: Oid, hidden: Oid| -> Result<usize> {
            let mut walk = self
                .repo
                .revwalk()
                .map_err(|error| git_error(format!("fatal: {}", crate::config_value::said(&error)), 128))?;
            walk.push(tip).map_err(|error| {
                git_error(format!("fatal: bad object {tip}: {}", crate::config_value::said(&error)), 128)
            })?;
            walk.hide(hidden).map_err(|error| {
                git_error(format!("fatal: bad object {hidden}: {}", crate::config_value::said(&error)), 128)
            })?;
            Ok(walk.take(maximum).count())
        };
        let ahead = count(local, remote)? as i64;
        let behind = count(remote, local)? as i64;
        if !crate::revisions::is_small_remote_rewrite(ahead, behind) {
            return Err(git_error(
                format!(
                    "Remote rewrite is available for differences of up to {} commits on either side.",
                    crate::revisions::MAXIMUM_REWRITE_DIVERGENCE
                ),
                1,
            ));
        }
        Ok(())
    }
}

impl Git {
    /// `git remote`: the names of the remotes, sorted.
    pub(crate) fn native_list_remotes(&self, location: &RepositoryLocation) -> Result<Vec<String>> {
        let repo = open_repository(self, location)?;
        let mut names: Vec<String> = repo
            .remotes()
            .map_err(|error| git_error(format!("fatal: {}", crate::config_value::said(&error)), 128))?
            .iter()
            .flatten()
            .map(String::from)
            .collect();
        names.sort();
        names.dedup();
        Ok(names)
    }

    /// See `Git::unusable_remotes`.
    pub(crate) fn native_unusable_remotes(&self, location: &RepositoryLocation) -> Result<Vec<String>> {
        let repo = open_repository(self, location)?;
        let names =
            repo.remotes().map_err(|error| git_error(format!("fatal: {}", crate::config_value::said(&error)), 128))?;
        let odd = names.iter_bytes().filter(|name| std::str::from_utf8(name).is_err());
        let mut shown: Vec<String> = odd.map(|name| String::from_utf8_lossy(name).into_owned()).collect();
        shown.sort();
        Ok(shown)
    }

    /// `git remote get-url -- <remote>`.
    pub(crate) fn native_remote_url(&self, location: &RepositoryLocation, remote: &str) -> Result<String> {
        let repo = open_repository(self, location)?;
        let config =
            repo.config().map_err(|error| git_error(format!("fatal: {}", crate::config_value::said(&error)), 128))?;
        // libgit2 loads the remote below, and ends the process on an address rule without a value
        crate::network_policy::check_values_present(&config)?;
        repo.find_remote(remote)
            .map_err(|_| git_error(format!("error: No such remote '{}'", config_value::shown_address(remote)), 2))?;
        Ok(fetch_address(&config, remote).refused()?.unwrap_or_default())
    }

    /// The web page of a branch's remote (see `get_remote_page`).
    pub(crate) fn native_get_remote_page(
        &self,
        location: &RepositoryLocation,
        branch: Option<&str>,
    ) -> Result<Option<String>> {
        let repo = open_repository(self, location)?;
        let config =
            repo.config().map_err(|error| git_error(format!("fatal: {}", crate::config_value::said(&error)), 128))?;
        let mut remote: Option<String> = None;
        if let Some(branch) = branch {
            let followed = remote_of(&config, branch.as_bytes()).refused()?;
            remote = followed.map(|name| name.text().map(|name| name.trim().to_string())).transpose().refused()?;
        }
        if remote.as_deref().is_none_or(|name| name.is_empty() || name == ".") {
            let remotes = self.native_list_remotes(location)?;
            remote = if remotes.iter().any(|name| name == "origin") {
                Some("origin".to_string())
            } else {
                remotes.first().cloned()
            };
        }
        match remote {
            None => Ok(None),
            Some(remote) => self.get_remote_page_for(location, &remote),
        }
    }
}

/// Where a push notes what the remote has: the reference itself, or the one a symbolic reference leads to, which stays symbolic.
/// None when that is no remote-tracking reference. (Git moves a local branch then, which can take commits off it.)
fn written_through(repo: &Repository, name: &str) -> Option<String> {
    let mut name = name.to_string();
    // (as many steps as Git follows)
    for _ in 0..5 {
        let Ok(found) = repo.find_reference(&name) else { return Some(name) };
        if found.kind() != Some(git2::ReferenceType::Symbolic) {
            return Some(name);
        }
        name = found.symbolic_target().ok().flatten()?.to_string();
        if !name.starts_with("refs/remotes/") {
            return None;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repository_has_no_object_only_while_nothing_can_bring_one() {
        let root = std::env::temp_dir().join(format!("simplegit-no-object-{}", crate::revisions::unique_name()));
        let repo = Repository::init_bare(&root).unwrap();
        let objects = root.join("objects");
        assert!(has_no_object(&root));
        for path in ["pack/pack-1.pack", "info/alternates", "ab/1", "anything"] {
            let path = objects.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            crate::written::write(&path, b"x").unwrap();
            assert!(!has_no_object(&root), "{}", path.display());
            std::fs::remove_file(&path).unwrap();
            if path.parent().unwrap().ends_with("ab") {
                assert!(!has_no_object(&root), "a folder for loose objects");
                std::fs::remove_dir(path.parent().unwrap()).unwrap();
            }
            assert!(has_no_object(&root));
        }
        std::fs::remove_dir_all(&objects).unwrap();
        assert!(!has_no_object(&root), "it can't be read");
        drop(repo);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_branch_name_that_is_not_text_hides_no_head_to_merge() {
        let (one, two) = ("1".repeat(40), "2".repeat(40));
        let mut entries = format!("{one}\t\tbranch 'main' of x\n{two}\tnot-for-merge\tbranch '").into_bytes();
        entries.extend(b"b\xe9' of x\n");
        let found = heads_to_merge(&entries, Format::Sha1);
        assert_eq!(found.iter().map(Oid::to_string).collect::<Vec<_>>(), [one]);
        assert!(heads_to_merge(b"", Format::Sha1).is_empty());
    }

    #[test]
    fn a_push_succeeds_only_when_the_remote_reports_the_reference() {
        let accepted = vec!["refs/heads/other".to_string()];
        assert!(push_outcome("refs/heads/main", &accepted).is_some(), "no line for the reference is not a success");
        assert!(push_outcome("refs/heads/main", &[]).is_some());
        assert!(push_outcome("refs/heads/main", &["refs/heads/main".to_string()]).is_none());
    }
}

#[cfg(test)]
mod clone_address_tests {
    use super::*;

    #[test]
    fn only_a_relative_address_gets_the_folder() {
        let base = std::env::temp_dir().join("no-such-folder-of-a-clone");
        let behind = |rest: &str| {
            let text = format!("{}{}{rest}", base.to_str().unwrap(), std::path::MAIN_SEPARATOR);
            if cfg!(windows) { text.replace('\\', "/") } else { text }
        };
        // (the folder is not there: nothing can say its real name)
        assert_eq!(clone_address("../x", &base), behind("../x"));
        assert_eq!(clone_address("./x/", &base), behind("./x/"));
        for typed in ["https://example.invalid/x", "file:///srv/x", "host:x", "git@example.invalid:../x"] {
            assert_eq!(clone_address(typed, &base), typed);
        }
        let absolute = std::env::temp_dir().join("x");
        assert_eq!(clone_address(absolute.to_str().unwrap(), &base), absolute.to_str().unwrap());
    }

    #[test]
    fn a_folder_that_cannot_be_resolved_stays_as_given() {
        let folder = std::env::temp_dir().join("no-such-folder-of-a-clone");
        assert_eq!(named_by_the_system(folder.clone()), folder);
    }

    #[cfg(windows)]
    #[test]
    fn a_folder_has_its_name_without_the_verbatim_prefix() {
        let made = std::env::temp_dir().join(format!("simplegit-clone-address-{}", std::process::id()));
        std::fs::create_dir_all(made.join("MixedCase")).unwrap();
        let verbatim = std::fs::canonicalize(made.join("MixedCase")).unwrap();
        let said = [verbatim.clone(), made.join("MIXEDcase")].map(|base| clone_address("../x", &base));
        std::fs::remove_dir_all(&made).unwrap();
        let plain = verbatim.to_str().unwrap().strip_prefix(r"\\?\").unwrap().replace('\\', "/");
        assert_eq!(said, [format!("{plain}/../x"), format!("{plain}/../x")]);
    }
}

/// A checkout reached through a junction or a link is opened by its resolved folder (review L8 of recheck G2fix4: libgit2
/// creates the pack of a fetch there with an exclusive create, which some systems answer with "The file exists" by the
/// junction's path). The handle's working folder shows which path libgit2 was given.
#[cfg(test)]
mod resolved_open_tests {
    use crate::model::RepositoryLocation;
    use std::path::{Path, PathBuf};

    fn link_folder(link: &Path, target: &Path) {
        #[cfg(windows)]
        {
            let plain = |path: &Path| path.to_string_lossy().replace('/', "\\");
            let status = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(plain(link))
                .arg(plain(target))
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(status.success(), "mklink /J");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).unwrap();
        }
    }

    #[test]
    fn the_network_and_submodule_opens_use_the_resolved_folder() {
        crate::network_stage::in_own_process(
            "network_native::resolved_open_tests::the_network_and_submodule_opens_use_the_resolved_folder",
            body,
        );
    }

    fn body() {
        let root = std::env::temp_dir().join(format!("simplegit-resolved-{}", crate::revisions::unique_name()));
        std::fs::create_dir_all(&root).unwrap();
        let real = crate::native_write::resolved_folder(&root).join("real");
        git2::Repository::init(&real).unwrap();
        let link = crate::native_write::resolved_folder(&root).join("link");
        link_folder(&link, &real);
        let location = RepositoryLocation {
            git_directory: link.join(".git"),
            common_directory: link.join(".git"),
            worktree_path: Some(link.clone()),
            is_bare: false,
        };
        let git = crate::Git::native(Vec::new());
        let same = |a: &Path, b: &Path| {
            let (a, b) = (crate::native_write::resolved_folder(a), crate::native_write::resolved_folder(b));
            a == b
        };
        let spelled = |workdir: Option<&Path>| -> PathBuf { workdir.expect("a working folder").to_path_buf() };

        let repo = super::open_repository(&git, &location).expect("the network open");
        let workdir = spelled(repo.workdir());
        assert!(same(&workdir, &real), "{workdir:?}");
        assert!(!workdir.starts_with(&link) || cfg!(unix), "the network open used the link's own path: {workdir:?}");

        let repo = git.open_for_submodules(&location).expect("the submodule open");
        let workdir = spelled(repo.workdir());
        assert!(same(&workdir, &real), "{workdir:?}");
        assert!(!workdir.starts_with(&link) || cfg!(unix), "the submodule open used the link's own path: {workdir:?}");

        let _ = std::fs::remove_dir(&link).or_else(|_| std::fs::remove_file(&link));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
