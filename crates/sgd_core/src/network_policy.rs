//! What the built-in network engine refuses before it connects, and why. libgit2's transports ignore, or cannot honour,
//! several settings Git reads. Ignoring one silently would change what the person asked for (a pinned CA, a client
//! certificate, a verification switch), so each is refused with a message that names the setting. The settings that name an
//! SSH program are followed (`network_ssh_program`).
//!
//! Refused: `http.sslVerify=false` (and `GIT_SSL_NO_VERIFY`), client certificates (`http.sslCert`, `http.sslKey`), other
//! authorities than the ones of this computer (`http.sslCAInfo`, `http.sslCAPath`, see `authorities`), custom remote helpers
//! (`ext::`, `name::address`), and a push to a local repository that has a working tree or hooks (libgit2's local push runs
//! none of them), or to a branch one of its worktrees has checked out. What the settings of such a repository ask of a push is
//! in `receive`, the proxy in `proxy`, and what a person allows no server to do in `protections`.

mod authorities;
pub(crate) mod helpers;
pub(crate) mod protections;
pub(crate) mod proxy;
mod receive;
mod url_settings;

use crate::Git;
use crate::config_value::{self, Choose, Setting, Unusable, Why};
use crate::errors::git_error;
use crate::native_write::guards::{UsedBranches, UsesOf, used_branches};
use crate::native_write::hooks::{Configured, configured_folder};
use crate::network_error::refused;
pub(crate) use crate::network_ssh_address::is_ssh;
use crate::object_id::Format;
use crate::other_repository::NotOpened;
use anyhow::Result;
use git2::{Config, Repository};
use std::io::Read;
use std::path::{Path, PathBuf};

/// What the settings of a remote ask for that the engine can honour.
#[derive(Debug, Default, Clone)]
pub(crate) struct RemoteSettings {
    /// The proxy, once `Link::choose_proxy` found it.
    pub proxy: Option<proxy::ProxyChoice>,
    /// `http.extraHeader` lines, in order.
    pub extra_headers: Vec<String>,
    /// How often the first question is asked again when the server limits requests.
    pub retries: crate::network_retry::Retries,
    /// The setting that allows no redirect (`http.followRedirects`).
    pub no_redirects: Option<String>,
    /// The oldest version of TLS that a connection may have (`http.sslVersion`).
    pub least_tls: Option<protections::LeastTls>,
    /// What the person hears of beside the result.
    pub notice: Option<String>,
}

fn unreadable_configuration(error: git2::Error) -> anyhow::Error {
    git_error(format!("fatal: the configuration can't be read: {}", crate::config_value::said(&error)), 128)
}

/// The values of `http.<key>` that Git takes for `url`, in order: of the plain `http.<key>` and the `http.<url>.<key>` that
/// fit it, each one that fits at least as closely as those before it. The last one counts.
fn http_settings(config: &Config, url: &str, key: &str) -> Result<Vec<Setting>> {
    Ok(url_settings::fitting(config_value::settings(config, "http", key).refused()?, url))
}

/// Whether the last of the settings `credential.<address>.useHttpPath` (each as its address and value) that fit `url` is
/// true. A setting without a value is true, as Git reads it.
pub(crate) fn asks_for_the_path(settings: Vec<(String, Option<String>)>, url: &str) -> bool {
    let settings = settings.into_iter().map(|(address, value)| Setting {
        name: String::new(),
        middle: Some(address.into_bytes()),
        value: value.map(String::into_bytes),
        file: None,
    });
    url_settings::fitting(settings.collect(), url).last().is_some_and(|last| match &last.value {
        None => true,
        Some(value) => std::str::from_utf8(value).ok().and_then(config_value::boolean) == Some(true),
    })
}

/// The same for `lfs.<key>` and `lfs.<url>.<key>`.
pub(crate) fn lfs_settings(config: &Config, url: &str, key: &str) -> Result<Vec<Setting>> {
    Ok(url_settings::fitting(config_value::settings(config, "lfs", key).refused()?, url))
}

/// The settings of `http.extraHeader` that count for `url`: an empty one empties the list before it.
fn extra_header_settings(config: &Config, url: &str) -> Result<Vec<Setting>> {
    let mut headers: Vec<Setting> = Vec::new();
    for found in http_settings(config, url, "extraHeader")? {
        match found.bytes().refused()? {
            b"" => headers.clear(),
            _ => headers.push(found),
        }
    }
    Ok(headers)
}

/// Whether a `http.<url>.extraHeader` sets a header for `url` by name, not only `http.extraHeader` for every server.
pub(crate) fn has_header_by_name(config: &Config, url: &str) -> Result<bool> {
    Ok(extra_header_settings(config, url)?.iter().any(|found| found.middle.is_some()))
}

/// The lines of `http.extraHeader` that go to a server which a stranger's file chose: those the person set for `url` with a
/// `http.<url>.extraHeader`. True: others, set for every server, count for `url` too and are left out. (A token can be in any
/// of them, whatever its name is.)
pub(crate) fn extra_headers_by_name(config: &Config, url: &str) -> Result<(Vec<String>, bool)> {
    let (by_name, for_all): (Vec<Setting>, Vec<Setting>) =
        extra_header_settings(config, url)?.into_iter().partition(|found| found.middle.is_some());
    let mut lines = Vec::new();
    for found in &by_name {
        lines.extend(extra_header(found.text().refused()?)?.map(String::from));
    }
    Ok((lines, !for_all.is_empty()))
}

/// `http.postBuffer`: how many bytes of a push are kept in memory and go out as one request, so that they can go again when the
/// server asks for a sign-in only then. A larger push asks with a small request first, and 0 or less means always. At most
/// 16 MiB, whatever the setting says. None: it is not set, or is no number (Git refuses that; here the usual limit counts).
pub(crate) fn push_kept_in_memory(config: &Config, url: &str) -> Result<Option<i32>> {
    const MOST: i64 = 16 * 1024 * 1024;
    let set = http_settings(config, url, "postBuffer")?.pop();
    let number = set.and_then(|found| found.text().ok().and_then(|text| Config::parse_i64(text).ok()));
    Ok(number.map(|bytes| bytes.clamp(0, MOST) as i32))
}

/// Whether `name` (lower case, as libgit2 reports it) is a setting the engine reads as text: Git refuses such a setting
/// without a value (`missing value for '<name>'`), and so does the engine. The boolean ones (`prune`, `sslVerify`, ...)
/// mean "true" without a value and are not listed.
fn needs_a_value(name: &str) -> bool {
    let last = name.rsplit('.').next().unwrap_or("");
    if let Some(rest) = name.strip_prefix("remote.") {
        return rest.contains('.') && matches!(last, "url" | "pushurl" | "fetch" | "push" | "tagopt" | "proxy");
    }
    if let Some(rest) = name.strip_prefix("url.") {
        return rest.contains('.') && matches!(last, "insteadof" | "pushinsteadof");
    }
    if let Some(rest) = name.strip_prefix("branch.") {
        return rest.contains('.') && matches!(last, "remote" | "merge");
    }
    false
}

/// Refuses, naming the setting, a text setting of the repository's configuration that has no value. libgit2 reads some
/// of them without looking (and the engine would otherwise act on half a configuration).
pub(crate) fn check_values_present(config: &Config) -> Result<()> {
    let mut entries = config.entries(None).map_err(unreadable_configuration)?;
    while let Some(entry) = entries.next() {
        let entry = entry.map_err(unreadable_configuration)?;
        if entry.has_value() {
            continue;
        }
        let name = String::from_utf8_lossy(entry.name_bytes()).to_ascii_lowercase();
        if needs_a_value(&name) {
            return Err(Unusable { setting: config_value::shown(entry.name_bytes()), why: Why::NoValue }.refused());
        }
    }
    Ok(())
}

/// The scheme name `protocol.<name>.allow` is about: the address's scheme, `file` for a path.
fn protocol_name(url: &str) -> String {
    if is_remote_helper(url) {
        return url.split("::").next().unwrap_or("").to_string();
    }
    match crate::transport::Url::parse(url) {
        Some(parsed) => match parsed.scheme.as_str() {
            "git+ssh" | "ssh+git" => "ssh".to_string(),
            scheme => scheme.to_string(),
        },
        None if local_path(url).is_some() => "file".to_string(),
        None if is_ssh(url) => "ssh".to_string(),
        None => url.split("::").next().unwrap_or("").to_string(),
    }
}

/// `protocol.allow`, `protocol.<name>.allow` and `GIT_PROTOCOL_FROM_USER` for an address: the engine only has to know
/// when Git would refuse it (`never`, or `user` with the variable at 0). The defaults: http, https, git, ssh and file
/// are always allowed (`file` as `user`: the person's own request, not a submodule's), `ext` never, anything else only
/// when the person asked for it.
pub(crate) fn check_protocol_allowed(git: &Git, config: &Config, url: &str) -> Result<()> {
    check_protocol_allowed_as(git, config, url, None)
}

/// `check_protocol_allowed` for a request that is not the person's own: a submodule's clone and the fetch of its update run with
/// `GIT_PROTOCOL_FROM_USER=0` (`from_user: Some(false)`), so `protocol.file.allow=user` (Git's default for `file`)
/// refuses a local address there. `None` reads the variable as Git does.
pub(crate) fn check_protocol_allowed_as(git: &Git, config: &Config, url: &str, from_user: Option<bool>) -> Result<()> {
    // a remote helper is refused as a whole by `check_remote`, with the better explanation
    if is_remote_helper(url) {
        return Ok(());
    }
    // (first of all: the scheme is read from the address, and the message shows it)
    crate::one_server::check(url)?;
    let name = protocol_name(url);
    let specific = format!("protocol.{name}.allow");
    let mut configured = config_value::text(config, &specific).refused()?.map(|value| (specific.clone(), value));
    if configured.is_none() {
        configured =
            config_value::text(config, "protocol.allow").refused()?.map(|value| ("protocol.allow".to_string(), value));
    }
    let (setting, value) = match configured {
        Some((setting, value)) => (setting, value.to_ascii_lowercase()),
        None => {
            let default = match name.as_str() {
                "http" | "https" | "git" | "ssh" => "always",
                "ext" => "never",
                _ => "user",
            };
            (specific.clone(), default.to_string())
        }
    };
    let from_user_is_no = from_user == Some(false);
    // (read only where it counts, as in Git)
    let from_user = || match from_user {
        Some(known) => Ok(known),
        None => by_the_user(git),
    };
    let allowed = match value.as_str() {
        "always" => true,
        "never" => false,
        "user" => from_user()?,
        unknown => {
            return Err(refused(
                setting.clone(),
                format!(
                    "fatal: unknown value for config '{setting}': {}. Git knows always, never and user.",
                    config_value::without_sign_in(unknown)
                ),
            ));
        }
    };
    if allowed {
        return Ok(());
    }
    // (not the person's own request, and nothing but that is in the way)
    let of_a_submodule = from_user_is_no && value == "user";
    let why = match of_a_submodule {
        true => format!(
            "A submodule is fetched from {} only when {setting} is \"always\". Set that in your Git configuration if you trust \
             the address, or give the submodule another one.",
            if name == "file" { "a folder".to_string() } else { format!("a {name} address") }
        ),
        false => {
            format!("The setting {setting} does not allow {name} addresses here. Change it, or use another address.")
        }
    };
    Err(refused(setting, format!("fatal: transport '{name}' not allowed. {why}")))
}

/// The address to connect to, which `connected` makes of the one in the settings. Whether the transport is allowed is asked
/// first: the folder of a local address is looked at only when it may be used.
pub(crate) fn allowed_address(
    git: &Git,
    config: &Config,
    from_user: Option<bool>,
    url: String,
    connected: impl FnOnce(String) -> String,
) -> Result<String> {
    check_protocol_allowed_as(git, config, &url, from_user)?;
    Ok(connected(url))
}

/// `GIT_PROTOCOL_FROM_USER`, a boolean that is true when it is not set. Another word is an error, as in Git.
fn by_the_user(git: &Git) -> Result<bool> {
    const NAME: &str = "GIT_PROTOCOL_FROM_USER";
    let Some(value) = config_value::variable(git, NAME).refused()? else { return Ok(true) };
    config_value::boolean(&value)
        .ok_or_else(|| refused(NAME, format!("fatal: bad boolean environment value '{value}' for '{NAME}'")))
}

/// Settings of a transfer that the engine does not do and Git would: refused by name rather than ignored.
pub(crate) fn check_transfer_settings(config: &Config, push: bool, fetching: bool) -> Result<()> {
    // (both are read, so a word Git does not know is an error in either)
    let (all, of_a_fetch) = if fetching {
        (
            config_value::flag(config, "transfer.fsckObjects").refused()?,
            config_value::flag(config, "fetch.fsckObjects").refused()?,
        )
    } else {
        (None, None)
    };
    if of_a_fetch.or(all) == Some(true) {
        let setting = if of_a_fetch.is_some() { "fetch.fsckObjects" } else { "transfer.fsckObjects" };
        return Err(refused(
            setting,
            format!(
                "This repository sets {setting}, which makes Git check every object it receives. Simple Git Desktop \
                 does not do that check yet, so it does not fetch with the setting on. Turn it off, or fetch with Git."
            ),
        ));
    }
    if push {
        // (a word Git does not know is an error before anything is contacted)
        config_value::flag(config, "push.followTags").refused()?;
        submodule_recurse_counts(config)?;
        protections::check_signed_push(config)?;
    }
    Ok(())
}

/// `remote.<name>.uploadpack` and `receivepack` name another program for the remote's side. Git starts it through ssh, or on
/// this computer for a local folder; over HTTP it only warns. The engine always asks for the usual one, so another is refused.
/// (Shown by `another_program_for_the_remote_side_is_refused_where_git_starts_it`.)
pub(crate) fn check_remote_side_program(config: &Config, name: &str, url: &str, push: bool) -> Result<()> {
    if is_http(url) {
        return Ok(());
    }
    let (key, usual) = if push { ("receivepack", "git-receive-pack") } else { ("uploadpack", "git-upload-pack") };
    let setting = format!("remote.{name}.{key}");
    match config_value::bytes(config, &setting).refused()? {
        Some(program) if program != usual.as_bytes() => Err(refused(
            setting.clone(),
            format!(
                "This repository sets {setting}, another program for the remote's side of the connection. Simple Git \
                 Desktop does not start it. Remove the setting to use {usual}."
            ),
        )),
        _ => Ok(()),
    }
}

/// Whether `submodule.recurse` makes Git push the submodules first (`on-demand`). It and `push.recurseSubmodules` are one
/// setting for a push, and the later one counts; `push.recurseSubmodules` itself is refused here.
pub(crate) fn submodule_recurse_counts(config: &Config) -> Result<bool> {
    const PUSH: &str = "push.recurseSubmodules";
    let mut counts = None;
    // (each is looked at: a word Git does not know is an error in any of them)
    for setting in config_value::any_of(config, &[PUSH, "submodule.recurse"]).refused()? {
        if setting.name != PUSH {
            counts = setting.flag().refused()?.then_some(setting);
            continue;
        }
        let value = setting.text().refused()?;
        if config_value::boolean(value) == Some(false) {
            counts = None;
        } else if matches!(value, "check" | "on-demand" | "only") {
            counts = Some(setting);
        } else {
            return Err(refused(
                PUSH,
                format!("fatal: bad push.recursesubmodules argument: {}", config_value::without_sign_in(value)),
            ));
        }
    }
    match counts {
        Some(setting) if setting.name == PUSH => Err(refused(
            PUSH,
            format!(
                "This repository sets push.recurseSubmodules to {}, which pushes or checks the submodules too. Simple \
                 Git Desktop does not do that yet. Set it to no, or push the submodules yourself.",
                setting.text().refused()?
            ),
        )),
        counts => Ok(counts.is_some()),
    }
}

/// Whether the variable has a value, text or not.
fn env_set(git: &Git, name: &str) -> bool {
    git.variable_os(name).is_some_and(|value| !value.is_empty())
}

fn is_remote_helper(url: &str) -> bool {
    let Some((name, _)) = url.split_once("::") else { return false };
    !name.is_empty()
        && name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

pub(crate) fn is_http(url: &str) -> bool {
    crate::transport::Url::parse(url).is_some_and(|parsed| matches!(parsed.scheme.as_str(), "http" | "https"))
}

/// The refusal of an address with nothing where the host belongs.
pub(crate) fn no_host(url: &str) -> anyhow::Error {
    git_error(
        format!(
            "fatal: The address {} has no host name. Enter an address such as https://example.com/owner/repo.git.",
            crate::network_conn::anonymize_url(url)
        ),
        128,
    )
}

/// Checks the settings that apply to a connection to `url` and returns what can be honoured.
pub(crate) fn check_remote(git: &Git, config: &Config, url: &str) -> Result<RemoteSettings> {
    if crate::transport::address_has_no_host(url) {
        return Err(no_host(url));
    }
    if is_remote_helper(url) {
        return Err(refused(
            "remote helper",
            format!(
                "The address {} needs a remote helper program, which Simple Git Desktop does not start.",
                config_value::shown_address(url)
            ),
        ));
    }
    crate::one_server::check(url)?;
    let mut settings = RemoteSettings::default();
    if is_http(url) {
        let mut verify = true;
        for found in http_settings(config, url, "sslVerify")? {
            verify = found.flag().refused()?;
        }
        if !verify {
            return Err(refused(
                "http.sslVerify",
                "This repository sets http.sslVerify to false, which turns certificate checks off. Simple Git Desktop \
                 refuses that setting. Trust the server's certificate instead, or remove the setting.",
            ));
        }
        if env_set(git, "GIT_SSL_NO_VERIFY") {
            return Err(refused(
                "GIT_SSL_NO_VERIFY",
                "The environment variable GIT_SSL_NO_VERIFY turns certificate checks off. Simple Git Desktop refuses \
                 it. Unset it to continue.",
            ));
        }
        for key in ["sslCert", "sslKey"] {
            if let Some(found) = http_settings(config, url, key)?.pop() {
                found.text().refused()?;
                return Err(refused(
                    format!("http.{key}"),
                    format!(
                        "This repository sets http.{key}, a client certificate. Simple Git Desktop does not support \
                         client certificates yet."
                    ),
                ));
            }
        }
        let protected = http_settings(config, url, "sslCertPasswordProtected")?.pop().map(|found| found.flag());
        if protected.transpose().refused()? == Some(true) {
            return Err(refused(
                "http.sslCertPasswordProtected",
                "This repository uses a password-protected client certificate (http.sslCertPasswordProtected). \
                 Simple Git Desktop does not support client certificates yet.",
            ));
        }
        for name in ["GIT_SSL_CERT", "GIT_SSL_KEY"] {
            if env_set(git, name) {
                return Err(refused(
                    name,
                    format!("The environment variable {name} names a client certificate, which is not supported yet."),
                ));
            }
        }
        authorities::check(git, config, url)?;
        protections::check_pinned_key(config, url)?;
        (settings.least_tls, settings.notice) = protections::least_tls(git, config, url)?;
        settings.no_redirects = protections::no_redirects(config, url)?;
        settings.retries = crate::network_retry::Retries::read(git, |key| http_settings(config, url, key))?;
        for found in &extra_header_settings(config, url)? {
            settings.extra_headers.extend(extra_header(found.text().refused()?)?.map(String::from));
        }
    }
    Ok(settings)
}

/// Whether a line of `http.extraHeader` is the header `Authorization`.
pub(crate) fn is_authorization(line: &str) -> bool {
    line.split(':').next().is_some_and(|name| name.eq_ignore_ascii_case("Authorization"))
}

/// Refuses more than one `Authorization` header among those that are sent (`RemoteSettings::extra_headers`). Git sends each of
/// them, and so does the connection elsewhere; WinHTTP sends no request then ("Cannot create a file when that file already
/// exists"). It takes several headers of another name.
pub(crate) fn one_authorization(headers: &[String]) -> Result<()> {
    if headers.iter().filter(|line| is_authorization(line)).count() < 2 {
        return Ok(());
    }
    Err(refused(
        "http.extraHeader",
        "http.extraHeader sets more than one Authorization header for this address, and on Windows Simple Git Desktop can send \
         only one. Nothing was sent. Remove the lines that are not needed; an empty http.extraHeader drops the ones before it.",
    ))
}

/// A line of `http.extraHeader` as it is sent; `None` for a name without a value, which curl leaves out. Refused is what is
/// no header, and a header the connection makes itself, which would be there twice (Git's would be replaced). The message
/// never says what is in the line: it may be a token.
fn extra_header(line: &str) -> Result<Option<&str>> {
    const SETTING: &str = "http.extraHeader";
    const OWN: [&str; 6] = ["User-Agent", "Host", "Accept", "Content-Type", "Transfer-Encoding", "Content-Length"];
    let (name, value) = line.split_once(':').unwrap_or_default();
    if name.is_empty()
        || name.contains(|c: char| c.is_whitespace() || c.is_control())
        || value.contains(['\r', '\n', '\0'])
    {
        return Err(refused(
            SETTING,
            "A line of http.extraHeader is not a header (a name, a colon and a value). Nothing was sent. The line is not shown \
             here, because it may hold a password or a token. Correct it, or remove it.",
        ));
    }
    // (libgit2 refuses the beginning of such a name as well, `Content` for one, and its message shows the line)
    if let Some(own) = OWN.iter().find(|own| own.eq_ignore_ascii_case(name) || own.starts_with(name)) {
        return Err(refused(
            SETTING,
            format!(
                "http.extraHeader sets the header {own} (or one whose name is the beginning of that), which Simple Git \
                 Desktop's connection makes itself. Nothing was sent. Remove that line to continue."
            ),
        ));
    }
    Ok((!value.trim_matches([' ', '\t']).is_empty()).then_some(line))
}

/// The address of `folder` for libgit2, when it would take the plain path `url` for a server: outside of Windows it does so
/// with every path that has a colon in it and connects by ssh (`/srv/ann@host:x`).
pub(crate) fn address_of_folder(url: &str, folder: &Path) -> Option<String> {
    let path = folder.to_str().filter(|path| path.contains(':') && folder.is_absolute())?;
    if cfg!(windows) || url.contains("://") {
        return None;
    }
    let encoded = |c: u8| match c.is_ascii_alphanumeric() || b"/-._~".contains(&c) {
        true => char::from(c).to_string(),
        false => format!("%{c:02X}"),
    };
    Some(format!("file:///{}", path.trim_start_matches('/').bytes().map(encoded).collect::<String>()))
}

/// The folder of the repository that Git finds for the local path `folder`. Where that holds none, the one with `.git` behind its
/// name is looked at. A `.git` that is a file (of a linked worktree, or a submodule) stands for the folder around it. (Git
/// follows such a file under every name. Under another one it is refused here: `check_folder_is_there`.)
pub(crate) fn repository_folder(folder: PathBuf) -> PathBuf {
    let is_git_folder = |place: &Path| {
        // (a HEAD can be a link to a branch that is not there)
        std::fs::symlink_metadata(place.join("HEAD")).is_ok()
            && (place.join("objects").is_dir() || place.join("commondir").is_file())
    };
    let holds_one = |place: &Path| {
        let inside = place.join(".git");
        inside.is_file() || is_git_folder(&inside) || is_git_folder(place)
    };
    let (Some(name), Some(around)) = (folder.file_name(), folder.parent()) else { return folder };
    if folder.is_file() {
        return if name == ".git" { around.to_path_buf() } else { folder };
    }
    let mut longer = name.to_os_string();
    longer.push(".git");
    let longer = around.join(longer);
    if !holds_one(&folder) && holds_one(&longer) { longer } else { folder }
}

/// The address `url` with the folder that `repository_folder` finds. That of a server stays as it is.
pub(crate) fn repository_address(url: String) -> String {
    let Some(folder) = local_path(&url) else { return url };
    let found = repository_folder(folder.clone());
    if found == folder {
        return url;
    }
    // (in the text of the address, which can have signs that are written as `%20`)
    let text = url.trim_end_matches(std::path::is_separator);
    let changed = if folder.starts_with(&found) {
        text.strip_suffix(".git").unwrap_or(text).trim_end_matches(std::path::is_separator).to_string()
    } else {
        format!("{text}.git")
    };
    if local_path(&changed).as_ref() == Some(&found) { changed } else { url }
}

/// The folder of a local address for a message. (Of `file://user:password@host/folder` a password would be in its name.)
pub(crate) fn shown_folder(url: &str, folder: &Path) -> String {
    match config_value::shown_address(url) {
        shown if shown != url => shown,
        _ => folder.display().to_string(),
    }
}

/// Refuses a local address where no repository can be, in Git's words. libgit2 would call it a protocol it does not know, and
/// on Windows take the drive for the name of a server and ask that one by ssh.
pub(crate) fn check_folder_is_there(url: &str, folder: &Path) -> Result<()> {
    // (one that can't be looked at is left to the connection, which says why)
    if matches!(folder.try_exists(), Ok(false)) {
        return Err(crate::network_native::is_missing_remote(&shown_folder(url, folder)));
    }
    let mut start = [0; 3];
    let is_a_bundle = |mut file: std::fs::File| file.read_exact(&mut start).is_ok_and(|()| &start == b"# v");
    if folder.is_file() && !std::fs::File::open(folder).is_ok_and(is_a_bundle) {
        let shown = shown_folder(url, folder);
        return Err(git_error(format!("fatal: '{shown}' is a file. Name the folder of the repository instead."), 128));
    }
    Ok(())
}

/// The folder a local address (a path or `file://`) names; None for a network address.
pub(crate) fn local_path(url: &str) -> Option<PathBuf> {
    if let Some(rest) = url.strip_prefix("file://") {
        // file:///C:/dir -> C:/dir, file:///srv/x -> /srv/x, file://localhost/x
        let rest = rest.strip_prefix("localhost").unwrap_or(rest);
        let decoded = percent_decode(rest);
        let path = decoded.strip_prefix(b"/").filter(|tail| tail.get(1) == Some(&b':')).unwrap_or(&decoded);
        // (on Windows no file has a name that is not text: the path then shown does not exist)
        let shown = || PathBuf::from(String::from_utf8_lossy(path).into_owned());
        return Some(crate::paths::from_bytes(path).unwrap_or_else(shown));
    }
    if url.contains("://") || is_remote_helper(url) {
        return None;
    }
    if is_ssh(url) {
        // `C:\x` and `C:/x` have a colon too, but a drive letter is not a host
        let bytes = url.as_bytes();
        let drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
        if !drive {
            return None;
        }
    }
    Some(PathBuf::from(url))
}

pub(crate) fn percent_decode(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && let Some(code) = text.get(index + 1..index + 3).and_then(|hex| u8::from_str_radix(hex, 16).ok())
        {
            out.push(code);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    out
}

const SERVER_HOOKS: [&str; 8] = [
    "pre-receive",
    "update",
    "post-receive",
    "post-update",
    "reference-transaction",
    "push-to-checkout",
    "proc-receive",
    "pre-auto-gc",
];

/// A push into a local repository is made by libgit2 itself: no `receive-pack` runs, so no hook runs. Bare repositories are
/// fine, and so are their linked worktrees. Their settings are followed ([`receive`]); anything else that would have changed the
/// outcome is refused. What the push makes there has the rights that the repository's own `core.sharedRepository` gives.
/// `source`: the repository that pushes.
pub(crate) fn check_local_push_target(git: &Git, source: &Repository, path: &Path, name: &str) -> Result<LocalTarget> {
    let ids = Format::of(source)?;
    let target = crate::other_repository::open_target(path, ids).map_err(|error| match error {
        NotOpened::Format(format) => refused("local push", format!("The repository {name} {}.", format.reason())),
        NotOpened::Git(error) if error.code() == git2::ErrorCode::NotFound => {
            crate::network_native::is_missing_remote(name)
        }
        NotOpened::Untrusted(why) => git_error(why, 128),
        NotOpened::Git(error) => {
            // (libgit2 names the folder as it is on the disk)
            let why = config_value::said(&error).replace(&path.display().to_string(), name);
            crate::errors::git_error(format!("The repository {name} could not be opened: {why}."), 128)
        }
    })?;
    // libgit2 pushes into bare repositories only. A linked worktree is none, but the repository it belongs to can be one.
    let common = match target.is_worktree() {
        true => Some(
            crate::other_repository::open_target(target.commondir(), ids)
                .map_err(|error| error.into_error("push", &format!("the repository of the worktree {name}")))?,
        ),
        false => None,
    };
    if !common.as_ref().unwrap_or(&target).is_bare() {
        return Err(refused(
            "local push",
            format!(
                "{name} is a repository with a working tree. Pushing into it could leave its files out of step with \
                 its branch, so it is refused. Push to a bare repository, or fetch from {name} instead."
            ),
        ));
    }
    let config = target.config().map_err(unreadable_configuration)?;
    let receive = receive::Receive::read(&config, name, source.is_shallow())?;
    crate::native_write::sharing::read(&target, &config, "push")?;
    // The hooks are in the folder that all worktrees share. (`path` is that of one worktree when the address names it.)
    let hooks = configured_folder(git, &target)
        .map_err(|reason| {
            refused(
                "core.hooksPath",
                format!(
                    "{name} sets core.hooksPath in a way that can't be followed ({reason}), so it is not known whether a \
                     push runs a hook. Nothing was sent."
                ),
            )
        })?
        .unwrap_or_else(|| target.commondir().join("hooks"));
    let files: Vec<String> = match std::fs::read_dir(&hooks).and_then(Iterator::collect::<std::io::Result<Vec<_>>>) {
        Ok(entries) => entries.iter().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => {
            return Err(refused(
                "hooks",
                format!("The hooks of {name} can't be read ({error}), so it is not known whether a push runs one."),
            ));
        }
    };
    let configured = Configured::read(&target);
    for hook in SERVER_HOOKS {
        let found = files.iter().any(|file| {
            file == hook || file.strip_prefix(hook).is_some_and(|rest| rest.starts_with('.') && rest != ".sample")
        });
        if found && !configured.as_ref().is_ok_and(|configured| configured.is_off(hook)) {
            return Err(refused(
                format!("hooks/{hook}"),
                format!(
                    "{name} has a {hook} hook, which Simple Git Desktop does not run on a push, so the push is refused."
                ),
            ));
        }
    }
    let configured = configured.map_err(|reason| {
        refused("hook", format!("{reason} in {name}, so it is not known whether a push runs a hook. Nothing was sent."))
    })?;
    for hook in SERVER_HOOKS {
        if let Some(setting) = configured.for_event(hook) {
            return Err(refused(
                setting.clone(),
                format!(
                    "{setting} in the Git configuration is a {hook} hook, which Git would run in {name} and Simple Git \
                     Desktop does not run on a push, so the push is refused."
                ),
            ));
        }
    }
    let instead = match &common {
        None => None,
        Some(common) => Some(common.path().to_str().map(String::from).ok_or_else(|| {
            refused(
                "local push",
                format!("The folder of the repository {name} belongs to has a name that is not text."),
            )
        })?),
    };
    let checked_out = checked_out_in(&target).map_err(|reason| {
        refused(
            "local push",
            format!("It is not known which branches of {name} are checked out ({reason}). Nothing was sent."),
        )
    })?;
    Ok(LocalTarget {
        name: name.to_string(),
        instead,
        receive,
        who: crate::network_refs::committer_of_a_push(git, &config)?,
        checked_out,
        common: target.commondir().to_path_buf(),
        ids,
    })
}

/// A local repository a push may go to.
pub(crate) struct LocalTarget {
    /// For a message.
    name: String,
    /// For a linked worktree: the address of the repository it belongs to, which is the one to connect to.
    pub instead: Option<String>,
    receive: receive::Receive,
    /// The name and the address of who pushes, for the logs there.
    pub who: (String, String),
    /// The branches in use in a worktree.
    checked_out: UsedBranches,
    /// The folder with the references.
    common: PathBuf,
    ids: crate::object_id::Format,
}

/// Why a reference of a local repository does not get its new value.
pub(crate) enum Denial {
    /// This one alone is rejected, for the reason that `receive-pack` gives.
    Rejected(String),
    /// Git would do more there than is done here: nothing is sent.
    Refused(anyhow::Error),
}

impl LocalTarget {
    /// Whether a branch only moves forward there, also with force.
    pub(crate) fn denies_rewinds(&self) -> bool {
        self.receive.denies_rewinds
    }

    /// An error when `reference` is hidden there: Git has it not in its list, and takes no push to it.
    pub(crate) fn check_hidden(&self, reference: &str) -> Result<()> {
        self.receive.check_hidden(reference, &self.name)
    }

    /// What Git warns of after a push to `reference` that went.
    pub(crate) fn warning(&self, reference: &str) -> Option<String> {
        let branch = reference.strip_prefix("refs/heads/").filter(|_| self.receive.warns())?;
        let is_used = self.checked_out.of(branch).is_ok_and(|uses| !uses.is_empty());
        is_used.then(|| {
            format!(
                "The remote warns: updating the current branch. A worktree of {} has {branch} checked out. Its files stayed as \
                 they were, so they show as changed there",
                self.name
            )
        })
    }

    /// Why `reference` does not get a new value. `is_listed`: the other side has the reference in its list.
    pub(crate) fn denies(&self, reference: &str, is_listed: bool) -> Option<Denial> {
        if let Err(hidden) = self.check_hidden(reference) {
            return Some(Denial::Refused(hidden));
        }
        if let Some(branch) = reference.strip_prefix("refs/heads/") {
            let Ok(uses) = self.checked_out.of(branch) else {
                return Some(Denial::Rejected("it is not known whether the branch is checked out".to_string()));
            };
            if !uses.is_empty()
                && let Some(denial) = self.receive.of_a_used_one(branch, &self.name)
            {
                return Some(denial);
            }
        }
        self.has_no_place(reference, is_listed).map(Denial::Rejected)
    }

    /// Why `reference` can't be written there.
    fn has_no_place(&self, reference: &str, is_listed: bool) -> Option<String> {
        if let Some(branch) = reference.strip_prefix("refs/heads/") {
            // (a disk of a Mac has one file for both spellings of an accent)
            let is_another = crate::ref_store::meets_another(&self.common, reference, is_listed).unwrap_or(false);
            if is_another {
                return Some("reference already exists, with its accents written in another way".to_string());
            }
            if is_listed {
                return None;
            }
            // (a new file would answer for a branch that only `packed-refs` has there; Git 2.56.1 lets that happen)
            return match crate::ref_store::refs::packed_in_place_below(&self.common, self.ids, reference) {
                Ok(there) => there.first().map(|stored| {
                    let stored = stored.strip_prefix("refs/heads/").unwrap_or(stored);
                    format!("a branch named '{stored}' already exists there, and '{branch}' cannot have a file of its own beside it")
                }),
                Err(error) => Some(format!("it is not known whether another branch has this name: {error}")),
            };
        }
        // these belong to one worktree, and the connection goes to the repository
        let own = ["refs/bisect/", "refs/worktree/", "refs/rewritten/"].iter().any(|own| reference.starts_with(own));
        (self.instead.is_some() && (own || !reference.starts_with("refs/")))
            .then(|| "Simple Git Desktop does not push to a reference of one worktree".to_string())
    }
}

/// The branches in use in any worktree of `target`, one whose folder is missing included, or why that can't be told.
fn checked_out_in(target: &Repository) -> std::result::Result<UsedBranches, String> {
    let worktrees = target.commondir().join("worktrees");
    let said = |path: &Path, error: std::io::Error| format!("{}: {error}", path.display());
    match std::fs::read_dir(&worktrees) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(said(&worktrees, error)),
        Ok(entries) => {
            for entry in entries {
                let folder = entry.map_err(|error| said(&worktrees, error))?.path();
                // (Git takes a folder without `gitdir` for no worktree)
                if folder.join("gitdir").symlink_metadata().is_ok() {
                    // no HEAD at all is refused here; one that can't be read by `used_branches`, with the way out
                    let head = folder.join("HEAD");
                    if let Err(error) = head.symlink_metadata() {
                        return Err(said(&head, error));
                    }
                }
            }
        }
    }
    used_branches(target, true, UsesOf::Head).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_addresses_are_told_from_network_ones() {
        assert_eq!(local_path("C:\\srv\\repo.git"), Some(PathBuf::from("C:\\srv\\repo.git")));
        assert_eq!(local_path("C:/srv/repo.git"), Some(PathBuf::from("C:/srv/repo.git")));
        assert_eq!(local_path("file:///C:/srv/repo.git"), Some(PathBuf::from("C:/srv/repo.git")));
        assert_eq!(local_path("file:///srv/repo%20x.git"), Some(PathBuf::from("/srv/repo x.git")));
        #[cfg(unix)]
        assert_eq!(
            local_path("file:///srv/caf%E9.git"),
            Some(PathBuf::from(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(b"/srv/caf\xe9.git")))
        );
        assert_eq!(local_path("/srv/repo.git"), Some(PathBuf::from("/srv/repo.git")));
        assert_eq!(local_path("../repo.git"), Some(PathBuf::from("../repo.git")));
        assert_eq!(local_path("https://example.com/a.git"), None);
        assert_eq!(local_path("git@example.com:owner/repo.git"), None);
        assert_eq!(local_path("ssh://git@example.com/repo"), None);
        assert_eq!(local_path("ext::sh -c x"), None);
        assert!(is_ssh("git@example.com:owner/repo.git"));
        assert!(is_ssh("ssh://example.com/x"));
        assert!(!is_ssh("C:\\x"));
        assert!(!is_ssh("https://example.com/x"));
    }

    #[test]
    fn an_address_is_changed_only_where_another_folder_has_the_repository() {
        let root = std::env::temp_dir().join(format!("sgd-repository-address-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        Repository::init_bare(root.join("a b.git")).unwrap();
        Repository::init_bare(root.join("both")).unwrap();
        Repository::init_bare(root.join("both.git")).unwrap();
        std::fs::create_dir_all(root.join("linked")).unwrap();
        std::fs::write(root.join("linked/.git"), "gitdir: ../both\n").unwrap();
        std::fs::write(root.join("file"), "gitdir: both\n").unwrap();
        let at = root.to_str().unwrap().replace('\\', "/");
        let at = at.trim_start_matches('/');
        let slash = if cfg!(windows) { "" } else { "/" };
        for (asked, found) in [
            ("a b", "a b.git"),
            ("a b/", "a b.git"),
            ("a%20b", "a%20b"),
            ("a b.git", "a b.git"),
            ("a b/.git", "a b/.git"),
            ("both", "both"),
            ("both.git/", "both.git/"),
            ("linked", "linked"),
            ("linked/.git", "linked"),
            ("file", "file"),
            ("gone", "gone"),
        ] {
            let text = |name: &str| format!("{slash}{at}/{name}");
            assert_eq!(repository_address(text(asked)), text(found));
            let text = |name: &str| format!("file:///{at}/{}", name.replace(' ', "%20"));
            let found = if asked == "a%20b" { "a b.git" } else { found };
            assert_eq!(repository_address(text(asked)), text(found));
        }
        for server in ["https://h.test/a", "git@h.test:a", "ssh://h.test/a"] {
            assert_eq!(repository_address(server.to_string()), server);
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    fn values(config: &Config, url: &str, key: &str) -> Vec<String> {
        let text = |found: Setting| found.value.map_or("(none)".into(), |value| String::from_utf8(value).unwrap());
        http_settings(config, url, key).unwrap().into_iter().map(text).collect()
    }

    fn config_of(text: &str, name: &str) -> Config {
        let dir = std::env::temp_dir().join(format!("simplegit-policy-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("config");
        std::fs::write(&file, text).unwrap();
        Config::open(&file).unwrap()
    }

    #[test]
    fn the_folder_of_an_address_is_looked_at_when_its_transport_is_allowed() {
        let git = Git::native(Vec::new());
        // the setting, `GIT_PROTOCOL_FROM_USER`, whether the folder is looked at
        for (value, from_user, looked_at) in [
            (None, None, true),
            (None, Some(false), false),
            (Some("always"), Some(false), true),
            (Some("user"), Some(false), false),
            (Some("user"), Some(true), true),
            (Some("never"), None, false),
        ] {
            let text = value.map(|value| format!("[protocol \"file\"]\n\tallow = {value}\n")).unwrap_or_default();
            for url in ["/srv/repo.git", "../repo", "file:///srv/repo", "//host/share/repo", "C:/repo"] {
                let asked = std::cell::RefCell::new(Vec::new());
                let answer = allowed_address(&git, &config_of(&text, "looked"), from_user, url.to_string(), |url| {
                    asked.borrow_mut().push(url.clone());
                    format!("{url}/found")
                });
                let what = format!("{value:?} {from_user:?} {url}");
                assert_eq!(asked.take(), if looked_at { vec![url.to_string()] } else { vec![] }, "{what}");
                match answer {
                    Ok(address) => assert_eq!((looked_at, address), (true, format!("{url}/found")), "{what}"),
                    Err(error) => {
                        assert_eq!(crate::network_refused(&error).unwrap().setting, "protocol.file.allow", "{what}");
                        assert!(!looked_at, "{what}");
                    }
                }
            }
        }
    }

    #[test]
    fn protocol_allow_settings_are_honoured() {
        let git = Git::native(Vec::new());
        let name_of = |text: &str, url: &str| {
            check_protocol_allowed(&git, &config_of(text, "protocol"), url)
                .err()
                .map(|error| crate::network_refused(&error).unwrap().setting.clone())
        };
        assert_eq!(name_of("", "https://example.com/r.git"), None);
        assert_eq!(name_of("", "/srv/repo.git"), None, "file is always allowed by default");
        assert_eq!(name_of("", "ext::sh -c x"), None, "a remote helper is refused by check_remote, not here");
        assert_eq!(name_of("", "gopher://example.com/r"), None, "other schemes are 'user' by default");
        assert_eq!(
            name_of("[protocol]\n\tallow = never\n", "gopher://example.com/r").as_deref(),
            Some("protocol.allow")
        );
        assert_eq!(
            name_of("[protocol]\n\tallow = never\n", "https://example.com/r").as_deref(),
            Some("protocol.allow")
        );
        assert_eq!(
            name_of("[protocol]\n\tallow = never\n[protocol \"https\"]\n\tallow = always\n", "https://example.com/r"),
            None,
            "the setting of the protocol wins"
        );
        assert_eq!(
            name_of("[protocol \"file\"]\n\tallow = never\n", "C:\\srv\\repo.git").as_deref(),
            Some("protocol.file.allow")
        );
        assert_eq!(
            name_of("[protocol \"ssh\"]\n\tallow = never\n", "git@example.com:o/r.git").as_deref(),
            Some("protocol.ssh.allow")
        );
        assert_eq!(name_of("[protocol]\n\tallow = user\n", "https://example.com/r"), None);
    }

    #[test]
    fn transfer_settings_the_engine_does_not_do_are_refused_by_name() {
        let refused_by = |text: &str, push: bool, fetching: bool| {
            check_transfer_settings(&config_of(text, "transfer"), push, fetching)
                .err()
                .map(|error| crate::network_refused(&error).unwrap().setting.clone())
        };
        assert_eq!(refused_by("[fetch]\n\tfsckObjects = true\n", false, true).as_deref(), Some("fetch.fsckObjects"));
        assert_eq!(
            refused_by("[transfer]\n\tfsckObjects = true\n", false, true).as_deref(),
            Some("transfer.fsckObjects")
        );
        assert_eq!(refused_by("[transfer]\n\tfsckObjects = true\n[fetch]\n\tfsckObjects = false\n", false, true), None);
        assert_eq!(refused_by("[transfer]\n\tfsckObjects = true\n", true, false), None, "a push does not fetch");
        assert_eq!(refused_by("[push]\n\tfollowTags = true\n", true, false), None);
        assert_eq!(refused_by("[push]\n\tfollowTags = true\n", false, true), None);
        assert_eq!(
            refused_by("[push]\n\trecurseSubmodules = on-demand\n", true, false).as_deref(),
            Some("push.recurseSubmodules")
        );
        assert_eq!(refused_by("[push]\n\trecurseSubmodules = no\n", true, false), None);
        assert_eq!(refused_by("[push]\n\tgpgSign = true\n", true, false).as_deref(), Some("push.gpgSign"));
        assert_eq!(refused_by("[push]\n\tgpgSign = true\n", false, true), None, "a fetch signs nothing");
        // `submodule.recurse` is the same setting for a push, and the later one counts
        let counts = |text: &str| submodule_recurse_counts(&config_of(text, "recurse")).ok();
        assert_eq!(counts(""), Some(false));
        assert_eq!(counts("[submodule]\n\trecurse\n"), Some(true));
        assert_eq!(counts("[submodule]\n\trecurse = true\n\trecurse = false\n"), Some(false));
        assert_eq!(counts("[submodule]\n\trecurse = true\n[push]\n\trecurseSubmodules = no\n"), Some(false));
        assert_eq!(counts("[push]\n\trecurseSubmodules = no\n[submodule]\n\trecurse = true\n"), Some(true));
        assert_eq!(counts("[push]\n\trecurseSubmodules = check\n[submodule]\n\trecurse = false\n"), Some(false));
        assert_eq!(counts("[submodule]\n\trecurse = false\n[push]\n\trecurseSubmodules = check\n"), None);
        // a word Git does not know is an error there too, not "off"
        for (text, push, setting) in [
            ("[fetch]\n\tfsckObjects = maybe\n", false, "fetch.fsckObjects"),
            ("[transfer]\n\tfsckObjects = maybe\n", false, "transfer.fsckObjects"),
            ("[push]\n\tfollowTags = maybe\n", true, "push.followTags"),
            ("[push]\n\trecurseSubmodules = maybe\n", true, "push.recurseSubmodules"),
            ("[submodule]\n\trecurse = on-demand\n", true, "submodule.recurse"),
        ] {
            assert_eq!(refused_by(text, push, !push).as_deref(), Some(setting), "{text}");
        }
    }

    #[test]
    fn a_pinned_authority_is_refused_on_every_system() {
        let dir = std::env::temp_dir().join(format!("simplegit-policy-ca-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("config");
        for (text, setting) in [
            ("[http]\n\tsslCAInfo = /etc/pinned.pem\n", "http.sslCAInfo"),
            ("[http \"https://example.com\"]\n\tsslCAPath = /etc/pinned\n", "http.sslCAPath"),
        ] {
            std::fs::write(&file, text).unwrap();
            let config = Config::open(&file).unwrap();
            let git = Git::native(Vec::new());
            let error = check_remote(&git, &config, "https://example.com/r.git").unwrap_err();
            assert_eq!(crate::network_refused(&error).unwrap().setting, setting);
            // it applies to http(s) addresses only
            assert!(check_remote(&git, &config, "ssh://git@example.com/r.git").is_ok());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn url_specific_settings_apply_to_their_prefix_only() {
        let dir = std::env::temp_dir().join(format!("simplegit-policy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("config");
        std::fs::write(
            &file,
            "[http]\n\tsslVerify = true\n[http \"https://internal.example.com/\"]\n\tsslVerify = false\n\textraHeader = X-One: 1\n",
        )
        .unwrap();
        let config = Config::open(&file).unwrap();
        assert_eq!(values(&config, "https://internal.example.com/repo.git", "sslVerify"), vec!["true", "false"]);
        assert_eq!(values(&config, "https://other.example.com/repo.git", "sslVerify"), vec!["true"]);
        assert_eq!(values(&config, "https://internal.example.com.evil.test/x", "extraHeader"), Vec::<String>::new());
        assert_eq!(values(&config, "https://internal.example.com/repo.git", "extraHeader"), vec!["X-One: 1"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn more_than_one_authorization_header_is_counted_among_those_that_are_sent() {
        let dir = std::env::temp_dir().join(format!("simplegit-policy-authorization-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("config");
        let one = "extraHeader = Authorization: Bearer made-up-one\n";
        let two = "extraHeader = AUTHORIZATION: Bearer made-up-two\n";
        for (settings, refused) in [
            (format!("[http]\n{one}"), false),
            (format!("[http]\n{one}{two}"), true),
            (format!("[http]\n{one}{one}"), true),
            (format!("[http]\n{one}extraHeader =\n{two}"), false),
            (format!("[http]\n{one}extraHeader = \"Authorization: \"\n"), false),
            (
                format!("[http]\n{one}extraHeader = Authorization-Info: 1\nextraHeader = Proxy-Authorization: 1\n"),
                false,
            ),
            ("[http]\nextraHeader = X-Same: 1\nextraHeader = X-Same: 2\n".to_string(), false),
            (format!("[http]\n{one}[http \"https://example.com/\"]\n{two}"), true),
            (format!("[http]\n{one}[http \"https://example.com/\"]\nextraHeader =\n{two}"), false),
            (format!("[http]\n{one}[http \"https://other.example.com/\"]\n{two}"), false),
        ] {
            std::fs::write(&file, &settings).unwrap();
            let config = Config::open(&file).unwrap();
            let remote = check_remote(&Git::native(Vec::new()), &config, "https://example.com/r.git").unwrap();
            let checked = one_authorization(&remote.extra_headers);
            assert_eq!(checked.is_err(), refused, "{settings}");
            if let Err(error) = checked {
                let refusal = crate::network_error::network_refused(&error).expect("refused by name");
                assert_eq!(refusal.setting, "http.extraHeader");
                assert!(!format!("{error:#} {error:?}").contains("made-up"), "the header is shown");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_setting_without_a_value_does_not_panic_and_is_true_for_a_boolean() {
        let dir = std::env::temp_dir().join(format!("simplegit-policy-novalue-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("config");
        std::fs::write(&file, "[http]\n\tsslVerify\n\textraHeader = X-One: 1\n[receive]\n\tdenyDeletes\n").unwrap();
        let config = Config::open(&file).unwrap();
        // (true for a boolean, so this is not read as `sslVerify = false`)
        assert_eq!(values(&config, "https://example.com/r.git", "sslVerify"), vec!["(none)"]);
        assert!(check_remote(&Git::native(Vec::new()), &config, "https://example.com/r.git").is_ok());
        assert_eq!(values(&config, "https://example.com/r.git", "extraHeader"), vec!["X-One: 1"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
