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
use crate::cancel::{Cancel, invalid_argument};
use crate::config_value::{self, Choose, Read, Setting, Unusable, Why};
use crate::model::{RemoteRewrite, RepositoryLocation};
use crate::native_write::config_text::ConfigEdit;
use crate::native_write::guards::{UseKind, UsesOf, folder_of, used_branches};
use crate::native_write::hooks::{HookSet, Strength};
use crate::native_write::lock_held;
use crate::network_conn::Link;
use crate::network_current::Current;
use crate::network_policy::{check_local_push_target, local_path};
use crate::network_refs::{self, Plan, RemoteRef, Spec, TagMode, apply, followed_tags, plan, stale};
use crate::object_id::Format;
use crate::parse::{ensure_object_id, operation};
use crate::process::{full_path, git_error, unsupported_error};
use crate::progress::{Progress, parse_progress};
use crate::repository::require_worktree;
use crate::transport::{AuthenticationProfiles, GitAuthentication, authentication_for};
use anyhow::Result;
use git2::build::{CheckoutBuilder, CloneLocal, RepoBuilder};
use git2::{AutotagOption, Config, FetchOptions, Oid, PushOptions, Repository};
use std::cell::RefCell;
use std::collections::HashSet;
use std::path::Path;

/// What a transfer into a staging folder needs besides the address and the folders (see [`Git::clone_to_stage`]).
#[derive(Clone, Copy)]
pub(crate) struct CloneOptions<'a> {
    pub progress: Option<&'a dyn Fn(Progress)>,
    pub cancel: &'a Cancel,
    pub profile: Option<&'a GitAuthentication>,
    /// The value of `GIT_PROTOCOL_FROM_USER` for the policy: a submodule clone is not the person's own request (`Some(false)`).
    pub from_user: Option<bool>,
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
    /// A clone's own fetch takes every tag in the first transfer, as `git clone` does (no later request for tags the pack
    /// did not carry), whatever `remote.<name>.tagopt` says.
    all_tags: std::cell::Cell<bool>,
    /// Git's `GIT_REFLOG_ACTION` while a pull runs ("pull --ff-only --no-rebase"): the fetch of a pull writes it, instead of
    /// "fetch <remote>", into the reflogs of the references it updates.
    action: Option<String>,
}

/// The remote's HEAD and branches, as the last `fetch` read them (`total`: how many references it showed).
struct Seen {
    head: Option<RemoteRef>,
    branches: Vec<(String, Oid)>,
    total: usize,
}

fn open_repository(git: &Git, location: &RepositoryLocation) -> Result<Repository> {
    git.config_context()
        .activate()
        .map_err(|reason| unsupported_error("reach a remote", reason.reason().to_string()))?;
    // The checkout may be reached through a junction or a link: libgit2 then creates its files (the pack of a fetch, with
    // an exclusive create) by that path, which some systems answer with "The file exists". The resolved folder is the same
    // folder.
    Repository::open(crate::native_write::resolved_folder(location.command_directory()))
        .map_err(|error| git_error(format!("fatal: {}", error.message()), 128))
}

fn is_missing_remote(name: &str) -> anyhow::Error {
    git_error(
        format!(
            "fatal: '{name}' does not appear to be a git repository\nfatal: Could not read from remote repository.\n\n\
             Please make sure you have the correct access rights\nand the repository exists."
        ),
        128,
    )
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

/// The replacement of the longest `url.<base>.<suffix>` prefix that `address` starts with, as Git's `alias_url` does it: of
/// two equally long prefixes the one whose base was named first wins, and an empty value starts every address. Git goes on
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

/// The address Git fetches from: the first of `remote.<name>.url`, after `insteadOf` (`remote.c`, `alias_all_urls`). The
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
    let specs = remote.fetch_refspecs().map_err(|error| git_error(format!("fatal: {}", error.message()), 128))?;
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
    let mut found = config_value::settings(config, "branch", key)?;
    found.retain(|setting| setting.middle.as_deref() == Some(branch));
    Ok(found)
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
    let names = repo.remotes().map_err(|error| git_error(format!("fatal: {}", error.message()), 128))?;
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
            .map_err(|error| git_error(format!("fatal: {}", error.message()), 128))?;
        crate::network_policy::check_values_present(&config)?;
        Ok(Engine {
            git,
            repo,
            config,
            cancel,
            location,
            progress,
            notices: Default::default(),
            seen: Default::default(),
            all_tags: Default::default(),
            action: None,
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

    /// What `git pull --ff-only --no-rebase` decides after its fetch, with Git's sentences.
    fn decide_pull(&self, tip_before: Option<Oid>) -> Result<Vec<String>> {
        let name = current_branch(&self.repo);
        let heads = self.merge_heads()?;
        let branch = name.as_ref().map(|name| String::from_utf8_lossy(name).into_owned());
        if heads.is_empty() {
            let (Some(name), Some(branch)) = (name, branch) else {
                return Err(git_error(
                    "You are not currently on a branch.\nPlease specify which branch you want to merge with.\nSee git-pull(1) \
                     for details.\n\n    git pull <remote> <branch>\n",
                    1,
                ));
            };
            if let Some(merge) = merge_values(&self.config, &name).refused()?.first() {
                return Err(git_error(
                    format!(
                        "Your configuration specifies to merge with the ref '{}'\nfrom the remote, but no such ref was \
                         fetched.",
                        String::from_utf8_lossy(merge.value.as_deref().unwrap_or_default())
                    ),
                    1,
                ));
            }
            let remote = default_remote(&self.repo, &self.config)?.unwrap_or_else(|| "<remote>".to_string());
            return Err(git_error(
                format!(
                    "There is no tracking information for the current branch.\nPlease specify which branch you want to merge \
                     with.\nSee git-pull(1) for details.\n\n    git pull <remote> <branch>\n\nIf you wish to set tracking \
                     information for this branch you can do so with:\n\n    git branch --set-upstream-to={remote}/<branch> \
                     {branch}\n"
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
        let descends = |tip: Oid, base: Oid| tip == base || self.repo.graph_descendant_of(tip, base).unwrap_or(false);
        if descends(head, target) {
            // Already up to date. Git's merge still writes ORIG_HEAD
            if branch.is_some() {
                crate::network_pull::record_up_to_date(self.git, self.location, head, self.cancel)?;
            }
            return Ok(Vec::new());
        }
        if descends(target, head) {
            // A fast-forward: the branch, the index and the working folder move to the fetched commit (see `network_pull`).
            let Some(branch) = branch else {
                return Err(unsupported_error(
                    "pull".to_string(),
                    "HEAD is not on a branch, and this engine moves only a branch; nothing was changed beyond the fetch"
                        .to_string(),
                ));
            };
            let action = self.action.clone().unwrap_or_else(|| "pull".to_string());
            return crate::network_pull::fast_forward(&crate::network_pull::Move {
                git: self.git,
                location: self.location,
                branch: &branch,
                head,
                target,
                action: &action,
                cancel: self.cancel,
            });
        }
        let advice = self.config.get_bool("advice.diverging").unwrap_or(true)
            && self.config.get_bool("advice.default").unwrap_or(true);
        let hint = if advice {
            "hint: Diverging branches can't be fast-forwarded, you need to either:\nhint:\nhint: \tgit merge --no-ff\nhint:\nhint: \
             or:\nhint:\nhint: \tgit rebase\nhint:\nhint: Disable this message with \"git config set advice.diverging false\"\n"
        } else {
            ""
        };
        Err(git_error(format!("{hint}fatal: Not possible to fast-forward, aborting."), 128))
    }

    // ---- fetch --------------------------------------------------------------------------------------------------

    fn fetch(&self, remote: Option<&str>, profiles: Option<&AuthenticationProfiles>) -> Result<()> {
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
        // A `reference-transaction` hook sees every reference the fetch writes, as Git runs it (a clone's engine is the
        // person's own new repository, which has none yet: no hook runs for it).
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
        let url = self.relative_to_worktree(url);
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
        crate::network_policy::check_protocol_allowed(self.git, &self.config, &url)?;
        crate::network_policy::check_transfer_settings(&self.config, false, true)?;
        network_refs::check_committer(self.git, &self.config)?;
        let mut link = Link::new(self.git, &self.config, &url, profile, self.cancel)?;
        link.choose_proxy(&self.config, &name)?;
        let anonymous_merges = self.repo.find_remote(&name).is_err() && !merges_of.is_empty();
        let mut specs: Vec<Spec> = specs.iter().filter_map(|text| Spec::parse(text)).collect();
        if specs.is_empty() {
            specs.push(Spec::parse("HEAD").expect("HEAD is a refspec"));
        }
        self.cancel.check()?;
        self.report(Progress::phase(Progress::CONNECTING, true));
        let mut anonymous = self
            .repo
            .remote_anonymous_exact(&link.connect_url)
            .map_err(|error| git_error(format!("fatal: {}", error.message()), 128))?;
        // libgit2 does not read negative refspecs when it chooses what to download: they are applied to the plan below
        let mut wanted: Vec<String> = specs.iter().filter(|spec| !spec.negative).map(spec_text).collect();
        // A merge reference the fetch refspecs do not cover is fetched into FETCH_HEAD only, as Git does.
        let extra_merges: Vec<&String> =
            merges_of.iter().filter(|merge| !specs.iter().any(|spec| !spec.negative && spec.selects(merge))).collect();
        wanted.extend(extra_merges.iter().map(|merge| merge.to_string()));
        if tags == TagMode::All {
            wanted.push("refs/tags/*:refs/tags/*".to_string());
        }
        self.download(
            &mut anonymous,
            &link,
            &wanted,
            if tags == TagMode::All { AutotagOption::All } else { AutotagOption::Auto },
        )?;
        let heads = remote_heads(&anonymous)?;
        // A reference whose name is not valid text cannot be written exactly (a Rust string and libgit2's file names are
        // UTF-8): it is left out, and the person is told which.
        let left_out: Vec<String> =
            heads.iter().filter(|head| !head.valid_text).map(|head| head.name.clone()).collect();
        let heads: Vec<RemoteRef> = heads.into_iter().filter(|head| head.valid_text).collect();
        *self.seen.borrow_mut() = Some(Seen {
            head: heads.iter().find(|head| head.name == "HEAD").cloned(),
            branches: heads
                .iter()
                .filter_map(|head| head.name.strip_prefix("refs/heads/").map(|name| (name.to_string(), head.oid)))
                .collect(),
            total: heads.len() + left_out.len(),
        });
        if !left_out.is_empty() {
            let text = format!(
                "{} not fetched, because the name is not valid text: {}.",
                if left_out.len() == 1 {
                    "1 reference was".to_string()
                } else {
                    format!("{} references were", left_out.len())
                },
                left_out.join(", ")
            );
            self.report(Progress { detail: Some(format!("warning: {text}")), ..Progress::phase("Fetching", true) });
            self.notices.borrow_mut().push(text);
        }
        // A merge reference the remote does not have is skipped as long as another one is there (Git's own rule).
        if anonymous_merges && specs.iter().any(|spec| heads.iter().any(|head| head.name == spec.src)) {
            specs.retain(|spec| heads.iter().any(|head| head.name == spec.src));
        }
        let current = Current::read(&self.repo);
        let mut plan = plan(&specs, &heads, tags, &|name| current.is_symbolic(name))
            .map_err(|source| git_error(format!("fatal: couldn't find remote ref {source}"), 128))?;
        for merge in extra_merges {
            if let Some(head) = heads.iter().find(|head| &head.name == merge)
                && !plan.fetched.iter().any(|fetched| fetched.source == head.name)
            {
                plan.fetched.push(network_refs::Fetched { source: head.name.clone(), oid: head.oid, local: None });
            }
        }
        if tags == TagMode::Auto {
            let odb = self.repo.odb().map_err(|error| git_error(format!("fatal: {}", error.message()), 128))?;
            let exists = |id: Oid| odb.exists(id);
            let has_ref = |name: &str| current.has(name);
            let followed: Vec<_> = followed_tags(&heads, &plan, &exists, &has_ref)
                .into_iter()
                .filter(|update| !specs.iter().any(|spec| spec.excludes(&update.source)))
                .collect();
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
        let _ = anonymous.disconnect();
        // The download is complete. A request to stop now (it can still be made until the references change) leaves
        // the references as they were; the complete pack stays, as it does when Git is stopped at this point.
        self.report(Progress {
            phase: "Checking connectivity".to_string(),
            can_cancel: true,
            ..Progress::phase("", true)
        });
        self.cancel.check()?;
        let odb = self.repo.odb().map_err(|error| git_error(format!("fatal: {}", error.message()), 128))?;
        if let Some(update) = plan.updates.iter().find(|update| !odb.exists(update.oid)) {
            return Err(git_error(
                format!("fatal: the remote did not send the object {} of {}", update.oid, update.source),
                128,
            ));
        }
        self.guard_current_branch(&plan)?;
        self.report(Progress::phase(Progress::FINISHING, false));
        // `pruneTags` only adds the tags to what `prune` removes: alone it removes nothing (Git's own rule).
        let deletes = if prune {
            let mut prune_specs = specs.clone();
            if prune_tags {
                prune_specs.push(Spec::parse("refs/tags/*:refs/tags/*").expect("a refspec"));
            }
            let locals = self.local_references();
            let planned: HashSet<&str> = plan.updates.iter().map(|update| update.local.as_str()).collect();
            stale(&prune_specs, &heads, &locals).into_iter().filter(|name| !planned.contains(name.as_str())).collect()
        } else {
            Vec::new()
        };
        let label = self.action.clone().unwrap_or_else(|| format!("fetch {name}"));
        // what FETCH_HEAD gets, in the order Git writes it and updates the references
        let shown = if typed_address {
            crate::network_conn::anonymize_url(&name)
        } else {
            crate::network_conn::anonymize_url(&written)
        };
        let write_head = self.config.get_bool("fetch.writeFetchHEAD").unwrap_or(true);
        let entries = fetch_head_entries(&shown, &plan, &merges_of);
        // the Fetch is `git fetch --atomic`; the fetch inside a pull is Git's plain fetch
        let batching =
            if self.action.is_some() { network_refs::Batching::Plain } else { network_refs::Batching::Atomic };
        let applied = match hooks.as_mut() {
            Some(hooks) => {
                let order: Vec<Option<&str>> = entries.iter().map(|(local, _)| local.as_deref()).collect();
                match network_refs::apply_with_hooks(
                    &self.repo,
                    &label,
                    &plan.updates,
                    &deletes,
                    &order,
                    batching,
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
            None => match apply(&self.repo, &label, &plan.updates, &deletes, batching == network_refs::Batching::Plain)
            {
                Ok(applied) => applied,
                Err(error) => {
                    // Git has truncated FETCH_HEAD when it starts: a fetch that writes nothing leaves it empty
                    if write_head {
                        self.write_fetch_head_entries(&entries, 0)?;
                    }
                    return Err(error);
                }
            },
        };
        if !applied.unkept.is_empty() {
            let text = format!(
                "{} not kept, because a reference whose name differs only in capitals already has the file: {}.",
                if applied.unkept.len() == 1 {
                    "1 reference was".to_string()
                } else {
                    format!("{} references were", applied.unkept.len())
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
        // `refs/remotes/<name>/HEAD` follows the remote's HEAD branch (a saved remote's fetch of its own branches)
        if !self.all_tags.get()
            && !typed_address
            && self.repo.find_remote(&name).is_ok()
            && let Some(branch) = heads
                .iter()
                .find(|head| head.name == "HEAD")
                .and_then(|head| head.symref_target.as_deref())
                .and_then(|target| target.strip_prefix("refs/heads/"))
            && let Some(local) = specs.iter().find_map(|spec| spec.local_name(&format!("refs/heads/{branch}")))
        {
            let (mode, unrecognized) = network_refs::FollowHead::of(&self.config, &name);
            let mut said: Vec<String> = unrecognized.into_iter().collect();
            said.extend(network_refs::follow_remote_head(
                &self.repo,
                hooks.as_mut(),
                &name,
                &local,
                &mode,
                self.cancel,
            )?);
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
        let url = self.relative_to_worktree(url);
        crate::network_policy::check_protocol_allowed(self.git, &self.config, &url)?;
        crate::network_policy::check_transfer_settings(&self.config, false, true)?;
        let mut link = Link::new(self.git, &self.config, &url, profile, self.cancel)?;
        link.choose_proxy(&self.config, name)?;
        self.cancel.check()?;
        let mut anonymous = self
            .repo
            .remote_anonymous_exact(&link.connect_url)
            .map_err(|error| git_error(format!("fatal: {}", error.message()), 128))?;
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

    /// A relative local path names a place from the worktree's top folder, as Git reads it, whatever folder the app runs in.
    fn relative_to_worktree(&self, url: String) -> String {
        match local_path(&url) {
            Some(path) if path.is_relative() && !url.contains("://") => {
                full_path(self.repo.workdir().unwrap_or(self.repo.path()).join(path)).to_string_lossy().into_owned()
            }
            _ => url,
        }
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
            let Some(mut uses) = used.remove(branch.as_bytes()) else { continue };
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

    fn local_references(&self) -> Vec<String> {
        let Ok(references) = self.repo.references() else { return Vec::new() };
        references
            .flatten()
            .filter(|reference| matches!(reference.symbolic_target(), Ok(None)))
            .filter_map(|reference| reference.name().ok().map(String::from))
            .collect()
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
        remote.download(specs, Some(&mut options)).map_err(|error| {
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
        std::fs::write(&path, text)
            .map_err(|error| git_error(format!("error: cannot write {}: {error}", path.display()), 1))
    }

    // ---- push ---------------------------------------------------------------------------------------------------

    /// A submodule for which a commit records another state, among the commits of `pushed` that no branch of the remote is
    /// known to have (`find_unpushed_submodules`). Git then looks into the submodule; the engine stops there.
    fn submodule_changed_by(&self, remote_name: &str, pushed: &[Oid]) -> Result<Option<String>> {
        let failed = |error: git2::Error| git_error(format!("fatal: {}", error.message()), 128);
        let mut walk = self.repo.revwalk().map_err(failed)?;
        for id in pushed.iter().filter(|id| !id.is_zero()) {
            // (a tag of a tree or a file brings no commit)
            let object = self.repo.find_object(*id, None).map_err(failed)?;
            if let Ok(commit) = object.peel_to_commit() {
                walk.push(commit.id()).map_err(failed)?;
            }
        }
        walk.hide_glob(&format!("refs/remotes/{remote_name}/*")).map_err(failed)?;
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

    /// Pushes `refspec` (`[+]src:dst`, one branch) to `remote_name`. `lease` is the value the remote's reference must
    /// still have. Returns when the remote has answered.
    fn push(
        &self,
        remote_name: &str,
        refspec: &str,
        lease: Option<(&str, Oid)>,
        expected_new: Option<Oid>,
        profile: Option<&GitAuthentication>,
    ) -> Result<()> {
        let remote = self.repo.find_remote(remote_name).map_err(|_| is_missing_remote(remote_name))?;
        // Git pushes to every address of a remote; the engine pushes to one, so several are refused.
        let mut addresses = push_addresses(&self.config, remote_name).refused()?;
        if addresses.len() > 1 {
            return Err(crate::network_error::refused(
                format!("remote.{remote_name}.pushurl"),
                format!(
                    "The remote '{remote_name}' has {} push addresses and Git pushes to all of them, which Simple Git \
                     Desktop does not do. Keep one address (git remote set-url --push).",
                    addresses.len()
                ),
            ));
        }
        let url = addresses.pop().ok_or_else(|| is_missing_remote(remote_name))?;
        let fetch_specs: Vec<Spec> =
            fetch_refspecs(&remote, remote_name)?.iter().filter_map(|text| Spec::parse(text)).collect();
        drop(remote);
        let spec = Spec::parse(refspec).ok_or_else(|| invalid_argument("The refspec is not valid."))?;
        let url = self.relative_to_worktree(url);
        crate::network_policy::check_protocol_allowed(self.git, &self.config, &url)?;
        crate::network_policy::check_transfer_settings(&self.config, true, false)?;
        let with_submodules = crate::network_policy::submodule_recurse_counts(&self.config)?;
        let mut link = Link::new(self.git, &self.config, &url, profile, self.cancel)?;
        link.choose_proxy(&self.config, remote_name)?;
        let mut local_target = None;
        if let Some(path) = local_path(&url) {
            let absolute = if path.is_absolute() {
                path
            } else {
                full_path(self.repo.workdir().unwrap_or(self.repo.path()).join(path))
            };
            let target = check_local_push_target(self.git, &absolute)?;
            if let Some(instead) = &target.instead {
                link.connect_url = instead.clone();
            }
            local_target = Some(target);
        }
        let mut hooks = HookSet::locate(self.git, &self.repo, "push")?;
        hooks.ensure_runnable("push", &["pre-push"])?;
        let hooks = RefCell::new(hooks);
        self.cancel.check()?;
        self.report(Progress::phase(Progress::CONNECTING, true));
        let mut anonymous = self
            .repo
            .remote_anonymous_exact(&link.connect_url)
            .map_err(|error| git_error(format!("fatal: {}", error.message()), 128))?;
        let rejection: RefCell<Option<anyhow::Error>> = RefCell::new(None);
        let refused_by_remote: RefCell<Vec<(String, String)>> = RefCell::new(Vec::new());
        let accepted_by_remote: RefCell<Vec<String>> = RefCell::new(Vec::new());
        let new_value: RefCell<Option<Oid>> = RefCell::new(None);
        let display = link.display_url.clone();
        let force = spec.force;
        let src = spec.src.clone();
        let dst = spec.dst.clone().unwrap_or_else(|| spec.src.clone());
        {
            link.new_connection();
            let mut callbacks = link.callbacks();
            // Once the objects are on their way the push is not stopped: a request to stop is not an answer to the
            // remote's messages (returning false would abort a push the remote is already acting on).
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
                    *new_value.borrow_mut() = Some(new);
                    if expected_new.is_some_and(|expected| expected != new) {
                        *rejection.borrow_mut() = Some(git_error(
                            "The selected branch or HEAD changed, or Git has an operation in progress. Refresh and try again.",
                            1,
                        ));
                        return Err(git2::Error::from_str("the branch changed"));
                    }
                    if let Some((lease_ref, expected)) = lease
                        && name == lease_ref
                        && old != expected
                    {
                        *rejection.borrow_mut() = Some(push_rejected(&display, &src, &name, "stale info"));
                        return Err(git2::Error::from_str("stale info"));
                    }
                    if !force && !old.is_zero() && old != new && !self.is_fast_forward(old, new) {
                        *rejection.borrow_mut() = Some(push_rejected(&display, &src, &name, "non-fast-forward"));
                        return Err(git2::Error::from_str("non-fast-forward"));
                    }
                }
                for update in updates.iter().filter(|update| update.src() != update.dst()) {
                    let name = update.dst_refname().unwrap_or("");
                    if let Some(why) = local_target.as_ref().and_then(|target| target.denies(name)) {
                        *rejection.borrow_mut() = Some(remote_rejected(&display, &src, name, why));
                        return Err(git2::Error::from_str("denied by the remote's worktrees"));
                    }
                }
                if with_submodules {
                    let pushed: Vec<Oid> = updates.iter().map(|update| update.dst()).collect();
                    let error = match self.submodule_changed_by(remote_name, &pushed) {
                        Ok(changed) => changed.map(with_a_submodule),
                        Err(error) => Some(error),
                    };
                    if error.is_some() {
                        *rejection.borrow_mut() = error;
                        return Err(git2::Error::from_str("the submodules would have to be pushed"));
                    }
                }
                // Git's pre-push hook: arguments the remote's name and address; a line per reference on its input.
                let mut input = String::new();
                for update in updates {
                    let local = update.src_refname().unwrap_or("");
                    input.push_str(&format!(
                        "{local} {} {} {}\n",
                        update.dst(),
                        update.dst_refname().unwrap_or(""),
                        update.src()
                    ));
                }
                let arguments = [remote_name.to_string(), url.clone()];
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
                    return Err(git2::Error::from_str(if cancelled { "cancelled" } else { "the pre-push hook failed" }));
                }
                // Past this point the push cannot be stopped, and whatever goes wrong now may have reached the remote.
                link.mark_pack_sent();
                self.report(Progress { phase: "Writing objects".into(), can_cancel: false, ..Progress::phase("", false) });
                Ok(())
            });
            callbacks.push_transfer_progress(|current, total, _bytes| {
                self.report(Progress {
                    phase: "Writing objects".into(),
                    percent: (total > 0).then(|| (current * 100 / total) as i32),
                    completed: Some(current as i64),
                    total: Some(total as i64),
                    can_cancel: false,
                    is_remote: false,
                    detail: None,
                });
            });
            callbacks.push_update_reference(|name, status| {
                match status {
                    Some(status) => refused_by_remote.borrow_mut().push((name.to_string(), status.to_string())),
                    None => accepted_by_remote.borrow_mut().push(name.to_string()),
                }
                Ok(())
            });
            let mut options = PushOptions::new();
            options.remote_callbacks(callbacks);
            options.proxy_options(link.proxy()?);
            options.follow_redirects(link.redirects());
            options.custom_headers(&link.headers()).map_err(|error| link.map_error(error))?;
            let sent = anonymous.push(&[refspec], Some(&mut options));
            if let Err(error) = sent {
                if let Some(reason) = rejection.borrow_mut().take() {
                    return Err(reason);
                }
                if !link.is_pack_sent()
                    && let Some(refusal) = crate::other_repository::push_between_formats(&error, self.cancel)
                {
                    return Err(refusal);
                }
                let failure = link.map_error(error);
                if link.is_pack_sent() {
                    // A timeout, a lost connection, a cancel: the pack is out, so the remote may have taken it.
                    return Err(push_unsure(&link.display_url, &dst, &failure.to_string()));
                }
                return Err(failure);
            }
        }
        let refused = refused_by_remote.into_inner();
        if !refused.is_empty() {
            let mut text = format!("To {}\n", link.display_url);
            for (name, why) in &refused {
                text.push_str(&format!(" ! [remote rejected] {src} -> {name} ({why})\n"));
            }
            text.push_str(&format!("error: failed to push some refs to '{}'", link.display_url));
            return Err(git_error(text, 1));
        }
        // Success is the remote saying so about the reference: a reply without a line for it is not a success.
        if let Some(reason) = push_outcome(&dst, &accepted_by_remote.into_inner()) {
            return Err(push_unsure(&link.display_url, &dst, &reason));
        }
        // The remote-tracking reference of what was pushed (Git: "update by push").
        if let Some(oid) = new_value.into_inner() {
            for fetch_spec in &fetch_specs {
                if let Some(local) = fetch_spec.local_name(&dst) {
                    let _ = self.repo.reference(&local, oid, true, "update by push");
                }
            }
        }
        Ok(())
    }

    fn is_fast_forward(&self, old: Oid, new: Oid) -> bool {
        // An old value this repository does not have cannot be an ancestor: Git rejects that push as well.
        self.repo.graph_descendant_of(new, old).unwrap_or(false)
    }
}

/// A push whose pack was sent and whose result is not known.
fn push_unsure(url: &str, destination: &str, reason: &str) -> anyhow::Error {
    git_error(
        format!(
            "error: {reason}\nerror: failed to push some refs to '{url}'\nhint: The push may or may not have reached \
             the remote. Fetch to see where {destination} is now."
        ),
        1,
    )
}

/// Whether the remote reported the update of `reference` as done: None when it did, else what to tell the person.
fn push_outcome(reference: &str, accepted: &[String]) -> Option<String> {
    if accepted.iter().any(|name| name == reference) {
        None
    } else {
        Some(format!("the remote did not report an update of {reference}"))
    }
}

fn spec_text(spec: &Spec) -> String {
    let force = if spec.force { "+" } else { "" };
    match &spec.dst {
        Some(dst) => format!("{force}{}:{dst}", spec.src),
        None => format!("{force}{}", spec.src),
    }
}

fn remote_heads(remote: &git2::Remote<'_>) -> Result<Vec<RemoteRef>> {
    let list = remote.list().map_err(|error| git_error(format!("fatal: {}", error.message()), 128))?;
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
    let short = |name: &str| name.strip_prefix("refs/heads/").unwrap_or(name).to_string();
    let what = if src.is_empty() { short(dst) } else { format!("{} -> {}", short(src), short(dst)) };
    git_error(format!("To {url}\n ! [remote rejected] {what} ({why})\nerror: failed to push some refs to '{url}'"), 1)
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
    let hint = if why == "non-fast-forward" {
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
        cancel.check()?;
        let engine = Engine::new(self, location, cancel, progress)?;
        engine.fetch(None, profiles)?;
        Ok(engine.notices.take())
    }

    /// Native `git pull --ff-only --no-rebase` up to the decision: fetches the branch's remote as `native_fetch` does and
    /// then says what Git says: up to date, no merge candidate, several, diverged; or moves the branch, the index and the
    /// working folder to the fetched commit (a fast-forward, see `network_pull`). A tracked pull (`tracked`: the one that
    /// asks for progress) writes `pull --progress --ff-only --no-rebase` into the reflogs, as the command does. Returns the
    /// lines the fetch has to say (see `fetch_noticing`) and those of files the move could not handle.
    pub(crate) fn native_pull(
        &self,
        location: &RepositoryLocation,
        cancel: &Cancel,
        progress: Option<&dyn Fn(Progress)>,
        profiles: Option<&AuthenticationProfiles>,
        tracked: bool,
    ) -> Result<Vec<String>> {
        require_worktree(location)?;
        cancel.check()?;
        let mut engine = Engine::new(self, location, cancel, progress)?;
        // what Git checks before it fetches
        crate::network_pull::refuse_before_fetch(&engine.repo)?;
        engine.action = Some(format!("pull{} --ff-only --no-rebase", if tracked { " --progress" } else { "" }));
        // Git compares the branch before and after its fetch (a fetch into the checked-out branch, or another program
        // moving it, is "fetch updated the current branch head"); this engine does not go on in that case
        let tip_before = engine.repo.head().ok().and_then(|head| head.target());
        engine.fetch(None, profiles)?;
        let mut notes = engine.notices.take();
        cancel.check()?;
        notes.extend(engine.decide_pull(tip_before)?);
        Ok(notes)
    }

    /// Native "Test connection" of a remote (see `Engine::check`).
    pub(crate) fn native_check_remote(
        &self,
        location: &RepositoryLocation,
        name: &str,
        cancel: &Cancel,
        profile: Option<&GitAuthentication>,
    ) -> Result<()> {
        cancel.check()?;
        Engine::new(self, location, cancel, None)?.check(name, profile)
    }

    /// Native push of `branch`: to its upstream, or, for a branch that has none, to `first_remote` with the upstream
    /// set afterwards.
    pub(crate) fn native_push(
        &self,
        location: &RepositoryLocation,
        branch: &str,
        first_remote: Option<&str>,
        cancel: &Cancel,
        progress: Option<&dyn Fn(Progress)>,
        profiles: Option<&AuthenticationProfiles>,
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
        if let Some((remote, merge)) = upstream_of(&engine.config, branch).refused()? {
            let profile = authentication_for(profiles, Some(&remote));
            return engine.push(&remote, &format!("{reference}:{merge}"), None, None, profile);
        }
        let Some(remote) = first_remote.map(str::trim).filter(|name| !name.is_empty()) else {
            return Err(git_error("Choose a remote to publish this branch.", -1));
        };
        let profile = authentication_for(profiles, Some(remote));
        engine.push(remote, &format!("{reference}:{reference}"), None, None, profile)?;
        // --set-upstream: both settings or none, and the file keeps its mode, as Git's does
        let settings = [
            (format!("branch.{branch}.remote"), remote.to_string()),
            (format!("branch.{branch}.merge"), reference.clone()),
        ];
        let settings: Vec<(&str, &str)> = settings.iter().map(|(key, value)| (key.as_str(), value.as_str())).collect();
        let saved = ConfigEdit::begin(engine.repo.commondir(), "push").and_then(|edit| {
            let text = edit.with(&settings)?;
            edit.commit(&text)
        });
        saved.map_err(|error| {
            let why = match lock_held(&error) {
                Some(held) => format!("{} exists. If no Git program is running, remove that file", held.lock),
                None => format!("{error:#}"),
            };
            git_error(format!("error: {branch} was pushed, but its upstream was not saved: {why}."), 1)
        })?;
        Ok(())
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
        engine.push(
            &remote,
            &format!("+{source}:{}", rewrite.remote_ref),
            Some((rewrite.remote_ref.as_str(), expected)),
            Some(local),
            profile,
        )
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
        cancel.check()?;
        self.config_context().activate().map_err(|reason| unsupported_error("clone", reason.reason().to_string()))?;
        // a source of the other object format is refused before anything is made, where it is a folder
        // (so is an address rule that cannot be read)
        if let Ok(global) = Config::open_default() {
            let source = instead_of(&global, &clone_address(remote, parent)).refused()?;
            if let Some(refusal) =
                local_path(&source).and_then(|source| crate::other_repository::refused_source(&source))
            {
                return Err(refusal);
            }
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
        let outcome = (|| -> Result<()> {
            // A clone is an empty repository and the engine's own fetch, as Git's clone is: one connection and one download
            // whatever the server's reference names are (libgit2's clone cannot write a name that is not text, not a file
            // name here, or that differs only in capitals from another, and fetching again after its failure would download
            // the pack twice).
            clone_notes.extend(self.clone_by_fetch(remote, parent, &stage, progress, cancel, profile)?);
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
            std::fs::rename(stage.join(".git"), path.join(".git")).map_err(|error| {
                git_error(format!("Could not move the cloned repository into {}. {error}", path.display()), -1)
            })?;
            Ok(())
        })();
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

        let checkout = (|| -> Result<(RepositoryLocation, Vec<String>)> {
            let location = self.open(path)?;
            let repository = Repository::open(crate::native_write::resolved_folder(path))
                .map_err(|error| git_error(format!("fatal: {}", error.message()), 128))?;
            if repository.head().is_ok() {
                // the engine's own writer, where it is asked for; `None`: the tree has names only libgit2 can write
                if crate::network_clone_files::own_writer()
                    && let Some(lines) = crate::network_clone_files::first_checkout(self, &repository, progress)?
                {
                    let mut notes = std::mem::take(&mut clone_notes);
                    notes.extend(lines);
                    return Ok((location, notes));
                }
                let mut options = CheckoutBuilder::new();
                options.safe().recreate_missing(true);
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
                        None => git_error(format!("error: {}", error.message()), 1),
                    }
                })?;
                // Files with attributes libgit2 does not honour are written as Git writes them, or named for the notice
                let mut notes = std::mem::take(&mut clone_notes);
                notes.extend(crate::network_clone_files::after_checkout(self, &repository));
                return Ok((location, notes));
            }
            Ok((location, std::mem::take(&mut clone_notes)))
        })();
        checkout.map_err(|error| {
            git_error(format!("The repository was cloned to {} but checkout failed.\n\n{error}", path.display()), -1)
        })
    }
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
    let mut lines: Vec<(bool, Option<String>, String)> = Vec::new();
    let mut marked: Vec<&str> = Vec::new();
    for fetched in &plan.fetched {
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

/// The address a clone remembers: a local path made absolute (relative ones are read from `base`), anything else as typed
/// (a `file://` address too, as Git keeps it: rules may match it).
fn clone_address(remote: &str, base: &Path) -> String {
    match local_path(remote).filter(|_| !remote.starts_with("file://")) {
        Some(local) => {
            let absolute = if local.is_absolute() { local } else { full_path(base.join(local)) };
            absolute.to_string_lossy().replace('\\', "/")
        }
        None => remote.to_string(),
    }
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
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
        profile: Option<&GitAuthentication>,
    ) -> Result<Vec<String>> {
        let address = clone_address(remote, base);
        {
            let repo =
                Repository::init(stage).map_err(|error| git_error(format!("fatal: {}", error.message()), 128))?;
            repo.remote("origin", &address).map_err(|error| git_error(format!("fatal: {}", error.message()), 128))?;
        }
        let location = self.open(stage)?;
        let engine = Engine::new(self, &location, cancel, progress)?;
        engine.all_tags.set(true);
        engine.fetch_named("origin".to_string(), profile)?;
        let mut notes = engine.notices.take();
        let seen = engine.seen.take();
        let repo = &engine.repo;
        // what the reflogs say, as Git's clone writes them: the commit HEAD is at, and the references that log it
        let mut logged: Option<(Oid, Vec<String>)> = None;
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
                    repo.reference(&name, oid, false, &reason)
                        .map_err(|error| git_error(format!("fatal: {}", error.message()), 128))?;
                    let mut config =
                        repo.config().map_err(|error| git_error(format!("fatal: {}", error.message()), 128))?;
                    for (key, value) in [("remote", "origin".to_string()), ("merge", name.clone())] {
                        config
                            .set_str(&format!("branch.{branch}.{key}"), &value)
                            .map_err(|error| git_error(format!("fatal: {}", error.message()), 128))?;
                    }
                    repo.set_head(&name).map_err(|error| git_error(format!("fatal: {}", error.message()), 128))?;
                    // `refs/remotes/origin/HEAD` points at the remote's default branch, as `git clone` sets it
                    let tracking = format!("refs/remotes/origin/{branch}");
                    let mut logs = vec!["HEAD".to_string(), name.clone()];
                    if repo.find_reference(&tracking).is_ok()
                        || crate::network_packed::read_packed(repo.commondir(), Format::of_id(oid), &tracking).is_some()
                    {
                        repo.reference_symbolic("refs/remotes/origin/HEAD", &tracking, true, &reason)
                            .map_err(|error| git_error(format!("fatal: {}", error.message()), 128))?;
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
                        .map_err(|error| git_error(format!("fatal: {}", error.message()), 128))?;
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
                    let mut config =
                        repo.config().map_err(|error| git_error(format!("fatal: {}", error.message()), 128))?;
                    for (key, value) in [("remote", "origin".to_string()), ("merge", format!("refs/heads/{branch}"))] {
                        config
                            .set_str(&format!("branch.{branch}.{key}"), &value)
                            .map_err(|error| git_error(format!("fatal: {}", error.message()), 128))?;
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
                    let mut config =
                        repo.config().map_err(|error| git_error(format!("fatal: {}", error.message()), 128))?;
                    for (key, value) in [("remote", "origin".to_string()), ("merge", format!("refs/heads/{branch}"))] {
                        config
                            .set_str(&format!("branch.{branch}.{key}"), &value)
                            .map_err(|error| git_error(format!("fatal: {}", error.message()), 128))?;
                    }
                }
                match guess {
                    Some((branch, oid)) => {
                        let name = format!("refs/heads/{branch}");
                        repo.reference(&name, oid, false, &reason)
                            .map_err(|error| git_error(format!("fatal: {}", error.message()), 128))?;
                        repo.set_head(&name).map_err(|error| git_error(format!("fatal: {}", error.message()), 128))?;
                        logged = Some((oid, vec!["HEAD".to_string(), name]));
                    }
                    None => notes.push("remote HEAD refers to nonexistent ref, unable to checkout.".to_string()),
                }
            }
        }
        match logged {
            Some((oid, names)) => crate::network_refs::write_clone_logs(repo, &reason, oid, &names)
                .map_err(|error| git_error(format!("fatal: {}", error.message()), 128))?,
            // nothing was checked out: Git's clone leaves no reflog, and the fetch's own are dropped
            None => {
                let _ = std::fs::remove_dir_all(repo.path().join("logs"));
            }
        }
        // a clone leaves no FETCH_HEAD
        let _ = std::fs::remove_file(repo.path().join("FETCH_HEAD"));
        Ok(notes)
    }

    /// The transfer half of a clone: connects (policy, sign-in, proxy, time limits and Cancel as for any transfer),
    /// downloads into `stage` (a folder that holds `.git` afterwards, with no file checked out) and leaves the address
    /// as typed in `remote "origin"`. Relative local addresses are read from `base`. `from_user` is the value of
    /// `GIT_PROTOCOL_FROM_USER` for the policy: a submodule clone is not the person's own request (`Some(false)`).
    /// Returns the address the repository remembers.
    pub(crate) fn clone_to_stage(
        &self,
        remote: &str,
        base: &Path,
        stage: &Path,
        options: &CloneOptions<'_>,
    ) -> Result<String> {
        let CloneOptions { progress, cancel, profile, from_user } = *options;
        let parent = base;
        let global = Config::open_default().map_err(|error| git_error(format!("fatal: {}", error.message()), 128))?;
        let address = clone_address(remote, parent);
        // `url.<base>.insteadOf` decides where the engine connects; the repository keeps the address as typed.
        let connect = instead_of(&global, &address).refused()?;
        crate::network_policy::check_protocol_allowed_as(self, &global, &connect, from_user)?;
        crate::network_policy::check_transfer_settings(&global, false, true)?;
        network_refs::check_committer(self, &global)?;
        let mut link = Link::new(self, &global, &connect, profile, cancel)?;
        link.choose_proxy(&global, "origin")?;
        let report = |progress_value: Progress| {
            if let Some(report) = progress {
                report(progress_value);
            }
        };
        report(Progress::phase(Progress::CONNECTING, true));
        let transfer = |stats: &git2::Progress<'_>| -> bool {
            let total = stats.total_objects();
            let received = stats.received_objects();
            let (phase, completed, of) = if received < total || stats.total_deltas() == 0 {
                ("Receiving objects", received, total)
            } else {
                ("Resolving deltas", stats.indexed_deltas(), stats.total_deltas())
            };
            report(Progress {
                phase: phase.to_string(),
                percent: (of > 0).then(|| (completed * 100 / of) as i32),
                completed: Some(completed as i64),
                total: Some(of as i64),
                can_cancel: true,
                is_remote: false,
                detail: None,
            });
            !cancel.is_cancelled()
        };
        link.new_connection();
        let mut callbacks = link.callbacks();
        callbacks.transfer_progress(|stats| {
            link.confirm_sent();
            transfer(&stats)
        });
        let mut fetch = FetchOptions::new();
        fetch.remote_callbacks(callbacks);
        fetch.proxy_options(link.proxy()?);
        fetch.follow_redirects(link.redirects());
        fetch.custom_headers(&link.headers()).map_err(|error| link.map_error(error))?;
        // the tags that point into the history that arrives, as `git clone` follows them
        fetch.download_tags(AutotagOption::Auto);
        let mut checkout = CheckoutBuilder::new();
        // The files are written in the final place, below.
        checkout.dry_run();
        let mut builder = RepoBuilder::new();
        builder.fetch_options(fetch).with_checkout(checkout).clone_local(CloneLocal::None);
        // `origin` gets the address worked out above as it is: libgit2 would apply `insteadOf` to it once more
        builder.remote_create(|repository, name, url| repository.remote_exact(name, url));
        let cloned = builder.clone(&link.connect_url, stage).map_err(|error| link.map_error(error))?;
        // The address the person typed (an SSH alias, an address `insteadOf` rewrites), not the one the connection
        // was made to, is what the repository remembers, as with Git.
        cloned
            .remote_set_url("origin", &address)
            .map_err(|error| git_error(format!("fatal: {}", error.message()), 128))?;
        drop(cloned);
        Ok(address)
    }
}

impl Engine<'_> {
    /// C#: `RequireSmallRewriteAsync`: at most `MAXIMUM_REWRITE_DIVERGENCE` commits on either side.
    fn require_small_rewrite(&self, local: Oid, remote: Oid) -> Result<()> {
        let maximum = crate::revisions::MAXIMUM_REWRITE_DIVERGENCE + 1;
        let count = |tip: Oid, hidden: Oid| -> Result<usize> {
            let mut walk =
                self.repo.revwalk().map_err(|error| git_error(format!("fatal: {}", error.message()), 128))?;
            walk.push(tip).map_err(|error| git_error(format!("fatal: bad object {tip}: {}", error.message()), 128))?;
            walk.hide(hidden)
                .map_err(|error| git_error(format!("fatal: bad object {hidden}: {}", error.message()), 128))?;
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
            .map_err(|error| git_error(format!("fatal: {}", error.message()), 128))?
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
        let names = repo.remotes().map_err(|error| git_error(format!("fatal: {}", error.message()), 128))?;
        let odd = names.iter_bytes().filter(|name| std::str::from_utf8(name).is_err());
        let mut shown: Vec<String> = odd.map(|name| String::from_utf8_lossy(name).into_owned()).collect();
        shown.sort();
        Ok(shown)
    }

    /// `git remote get-url -- <remote>`.
    pub(crate) fn native_remote_url(&self, location: &RepositoryLocation, remote: &str) -> Result<String> {
        let repo = open_repository(self, location)?;
        let config = repo.config().map_err(|error| git_error(format!("fatal: {}", error.message()), 128))?;
        // libgit2 loads the remote below, and ends the process on an address rule without a value
        crate::network_policy::check_values_present(&config)?;
        repo.find_remote(remote).map_err(|_| git_error(format!("error: No such remote '{remote}'"), 2))?;
        Ok(fetch_address(&config, remote).refused()?.unwrap_or_default())
    }

    /// The web page of a branch's remote (see `get_remote_page`).
    pub(crate) fn native_get_remote_page(
        &self,
        location: &RepositoryLocation,
        branch: Option<&str>,
    ) -> Result<Option<String>> {
        let repo = open_repository(self, location)?;
        let config = repo.config().map_err(|error| git_error(format!("fatal: {}", error.message()), 128))?;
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

#[cfg(test)]
mod tests {
    use super::*;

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
