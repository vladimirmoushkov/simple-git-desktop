//! What the built-in network engine refuses before it connects, and why. libgit2's transports ignore, or cannot honour,
//! several settings Git reads. Ignoring one silently would change what the person asked for (a pinned CA, a client
//! certificate, a verification switch, an SSH command), so each is refused with a message that names the setting.
//!
//! Refused: `http.sslVerify=false` (and `GIT_SSL_NO_VERIFY`), client certificates (`http.sslCert`, `http.sslKey`),
//! `http.sslCAInfo` and `http.sslCAPath` on Windows and macOS (WinHTTP and SecureTransport read the system store only),
//! `core.sshCommand` and `GIT_SSH_COMMAND` (they name a program this engine never starts), custom remote helpers
//! (`ext::`, `name::address`), and a push to a local repository that has a working tree, hooks or `receive.*`
//! settings (libgit2's local push runs none of them).

use crate::Git;
use crate::network_error::refused;
use crate::other_repository::NotOpened;
use crate::process::git_error;
use anyhow::Result;
use git2::Config;
use std::path::{Path, PathBuf};

/// What the settings of a remote ask for that the engine can honour.
#[derive(Debug, Default, Clone)]
pub(crate) struct RemoteSettings {
    /// `remote.<name>.proxy`: None is unset (the system's and `http.proxy` apply), Some("") turns the proxy off.
    pub remote_proxy: Option<String>,
    /// `http.extraHeader` lines, in order.
    pub extra_headers: Vec<String>,
}

fn is_false(value: &str) -> bool {
    matches!(value.trim().to_ascii_lowercase().as_str(), "false" | "no" | "off" | "0")
}

fn is_true(value: &str) -> bool {
    matches!(value.trim().to_ascii_lowercase().as_str(), "true" | "yes" | "on" | "1" | "")
}

/// The values of `http.<key>` that apply to `url`: the plain `http.<key>` and `http.<prefix>.<key>` for a prefix of the
/// address, in file order. (Git applies the most specific one last; callers read the last.)
pub(crate) fn http_values(config: &Config, url: &str, key: &str) -> Vec<String> {
    let mut values = Vec::new();
    let Ok(mut entries) = config.entries(Some("^http\\.")) else { return values };
    while let Some(Ok(entry)) = entries.next() {
        let Ok(name) = entry.name() else { continue };
        // `[http] sslVerify` alone has no value (Git reads it as true), and `value()` panics for it.
        let value = if entry.has_value() {
            match entry.value() {
                Ok(value) => value,
                Err(_) => continue,
            }
        } else {
            ""
        };
        let name = name.to_ascii_lowercase();
        let rest = &name["http.".len()..];
        if rest == key.to_ascii_lowercase() {
            values.push(value.to_string());
        } else if let Some(prefix) = rest.strip_suffix(&format!(".{}", key.to_ascii_lowercase())) {
            let url = url.to_ascii_lowercase();
            let prefix = prefix.trim_end_matches('/');
            if url == prefix || url.strip_prefix(prefix).is_some_and(|tail| tail.starts_with('/')) {
                values.push(value.to_string());
            }
        }
    }
    values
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

/// `http.proxy` (or `http.<url>.proxy`) without a value, for an http(s) address: Git stops with `missing value`; it does
/// not read the setting for any other kind of address.
fn check_http_proxy_present(config: &Config) -> Result<()> {
    let Ok(mut entries) = config.entries(Some("^http\\.")) else { return Ok(()) };
    while let Some(Ok(entry)) = entries.next() {
        let Ok(name) = entry.name() else { continue };
        if !entry.has_value() && name.to_ascii_lowercase().ends_with(".proxy") {
            return Err(refused(
                name.to_string(),
                format!(
                    "fatal: missing value for '{name}'. Give the setting a value, or remove it from the configuration."
                ),
            ));
        }
    }
    Ok(())
}

/// Refuses, naming the setting, a text setting of the repository's configuration that has no value. libgit2 reads some
/// of them without looking (and the engine would otherwise act on half a configuration).
pub(crate) fn check_values_present(config: &Config) -> Result<()> {
    let Ok(mut entries) = config.entries(None) else { return Ok(()) };
    while let Some(Ok(entry)) = entries.next() {
        if entry.has_value() {
            continue;
        }
        let Ok(name) = entry.name() else { continue };
        if needs_a_value(&name.to_ascii_lowercase()) {
            return Err(refused(
                name.to_string(),
                format!(
                    "fatal: missing value for '{name}'. Give the setting a value, or remove it from the configuration."
                ),
            ));
        }
    }
    Ok(())
}

/// What an operation does with the proxy: the settings of `http.proxy` and the environment, none at all, or an address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ProxyChoice {
    Auto,
    Off,
    Url(String),
}

pub(crate) fn proxy_choice(remote_proxy: Option<&str>) -> ProxyChoice {
    match remote_proxy {
        None => ProxyChoice::Auto,
        Some(value) if value.trim().is_empty() => ProxyChoice::Off,
        Some(value) => ProxyChoice::Url(value.trim().to_string()),
    }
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

/// `check_protocol_allowed` for a request that is not the person's own: a submodule's clone runs with
/// `GIT_PROTOCOL_FROM_USER=0` (`from_user: Some(false)`), so `protocol.file.allow=user` (Git's default for `file`)
/// refuses a local address there. `None` reads the variable as Git does.
pub(crate) fn check_protocol_allowed_as(git: &Git, config: &Config, url: &str, from_user: Option<bool>) -> Result<()> {
    // a remote helper is refused as a whole by `check_remote`, with the better explanation
    if is_remote_helper(url) {
        return Ok(());
    }
    let name = protocol_name(url);
    let specific = format!("protocol.{name}.allow");
    let configured = config
        .get_string(&specific)
        .ok()
        .map(|value| (specific.clone(), value))
        .or_else(|| config.get_string("protocol.allow").ok().map(|value| ("protocol.allow".to_string(), value)));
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
    let from_user =
        from_user.unwrap_or_else(|| git.variable("GIT_PROTOCOL_FROM_USER").is_none_or(|value| value != "0"));
    let allowed = match value.as_str() {
        "always" => true,
        "never" => false,
        "user" => from_user,
        _ => true,
    };
    if allowed {
        return Ok(());
    }
    Err(refused(
        setting.clone(),
        format!(
            "fatal: transport '{name}' not allowed. The setting {setting} does not allow {name} addresses here. Change \
             it, or use another address."
        ),
    ))
}

/// Settings of a transfer that the engine does not do and Git would: refused by name rather than ignored.
pub(crate) fn check_transfer_settings(config: &Config, push: bool, fetching: bool) -> Result<()> {
    let flag = |key: &str| config.get_bool(key).unwrap_or(false);
    if fetching
        && (flag("fetch.fsckObjects")
            || (config.get_bool("fetch.fsckObjects").is_err() && flag("transfer.fsckObjects")))
    {
        let setting = if flag("fetch.fsckObjects") { "fetch.fsckObjects" } else { "transfer.fsckObjects" };
        return Err(refused(
            setting,
            format!(
                "This repository sets {setting}, which makes Git check every object it receives. Simple Git Desktop \
                 does not do that check yet, so it does not fetch with the setting on. Turn it off, or fetch with Git."
            ),
        ));
    }
    if push {
        if flag("push.followTags") {
            return Err(refused(
                "push.followTags",
                "This repository sets push.followTags, which sends the annotated tags that point into what is pushed. \
                 Simple Git Desktop does not do that yet. Turn it off, or push the tags by name.",
            ));
        }
        if let Ok(value) = config.get_string("push.recurseSubmodules")
            && matches!(value.to_ascii_lowercase().as_str(), "check" | "on-demand" | "only")
        {
            return Err(refused(
                "push.recurseSubmodules",
                format!(
                    "This repository sets push.recurseSubmodules to {value}, which pushes or checks the submodules \
                     too. Simple Git Desktop does not do that yet. Set it to no, or push the submodules yourself."
                ),
            ));
        }
    }
    Ok(())
}

fn env_set(git: &Git, name: &str) -> bool {
    git.variable(name).is_some_and(|value| !value.is_empty())
}

fn is_remote_helper(url: &str) -> bool {
    let Some((name, _)) = url.split_once("::") else { return false };
    !name.is_empty()
        && name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

pub(crate) fn is_ssh(url: &str) -> bool {
    if let Some(parsed) = crate::transport::Url::parse(url) {
        return parsed.scheme == "ssh" || parsed.scheme == "git+ssh" || parsed.scheme == "ssh+git";
    }
    if url.contains("://") {
        return false;
    }
    // scp-like: user@host:path (a colon before any slash, and not a drive letter)
    match (url.find(':'), url.find(['/', '\\'])) {
        (Some(colon), slash) => colon > 1 && slash.is_none_or(|slash| colon < slash),
        _ => false,
    }
}

pub(crate) fn is_http(url: &str) -> bool {
    crate::transport::Url::parse(url).is_some_and(|parsed| matches!(parsed.scheme.as_str(), "http" | "https"))
}

/// Checks the settings that apply to a connection to `url` and returns what can be honoured.
pub(crate) fn check_remote(git: &Git, config: &Config, url: &str) -> Result<RemoteSettings> {
    if crate::transport::address_has_no_host(url) {
        return Err(git_error(
            format!(
                "fatal: The address {} has no host name. Enter an address such as https://example.com/owner/repo.git.",
                crate::network_conn::anonymize_url(url)
            ),
            128,
        ));
    }
    if is_remote_helper(url) {
        return Err(refused(
            "remote helper",
            format!("The address {url} needs a remote helper program, which Simple Git Desktop does not start."),
        ));
    }
    let mut settings = RemoteSettings::default();
    if is_http(url) {
        check_http_proxy_present(config)?;
        if http_values(config, url, "sslVerify").last().is_some_and(|value| is_false(value)) {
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
            if !http_values(config, url, key).is_empty() {
                return Err(refused(
                    format!("http.{key}"),
                    format!(
                        "This repository sets http.{key}, a client certificate. Simple Git Desktop does not support \
                         client certificates yet."
                    ),
                ));
            }
        }
        if http_values(config, url, "sslCertPasswordProtected").last().is_some_and(|value| is_true(value)) {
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
        let ca_info = http_values(config, url, "sslCAInfo").pop().or_else(|| git.variable("GIT_SSL_CAINFO"));
        let ca_path = http_values(config, url, "sslCAPath").pop().or_else(|| git.variable("GIT_SSL_CAPATH"));
        let ca_info = ca_info.filter(|value| !value.is_empty());
        let ca_path = ca_path.filter(|value| !value.is_empty());
        // Git's http.sslCAInfo / sslCAPath REPLACE the trusted authorities for that remote. libgit2 can only add to one
        // process-wide set (every later connection of the process would trust the file too), and so can the system
        // store: neither is the setting's meaning, so it is refused on every system, never silently left out.
        if ca_info.is_some() || ca_path.is_some() {
            let setting = if ca_info.is_some() { "http.sslCAInfo" } else { "http.sslCAPath" };
            return Err(refused(
                setting,
                format!(
                    "This repository sets {setting}. The connection is checked against the system certificate store \
                     only, so a separate certificate file would silently trust more (or other) authorities than the \
                     setting says. Add the authority to the system store, or remove the setting."
                ),
            ));
        }
        settings.extra_headers =
            http_values(config, url, "extraHeader").into_iter().filter(|h| !h.is_empty()).collect();
    }
    if is_ssh(url) {
        if let Ok(command) = config.get_string("core.sshCommand")
            && !command.trim().is_empty()
        {
            return Err(refused(
                "core.sshCommand",
                "This repository sets core.sshCommand, which names an SSH program. Simple Git Desktop connects with \
                 its own SSH and never starts one. Remove the setting, or put the options in your ssh_config.",
            ));
        }
        for name in ["GIT_SSH_COMMAND", "GIT_SSH"] {
            if env_set(git, name) {
                return Err(refused(
                    name,
                    format!(
                        "The environment variable {name} names an SSH program. Simple Git Desktop connects with its \
                         own SSH and never starts one. Unset it to continue."
                    ),
                ));
            }
        }
    }
    Ok(settings)
}

/// The folder a local address (a path or `file://`) names; None for a network address.
pub(crate) fn local_path(url: &str) -> Option<PathBuf> {
    if let Some(rest) = url.strip_prefix("file://") {
        // file:///C:/dir -> C:/dir, file:///srv/x -> /srv/x, file://localhost/x
        let rest = rest.strip_prefix("localhost").unwrap_or(rest);
        let decoded = percent_decode(rest);
        let trimmed =
            decoded.strip_prefix('/').filter(|tail| tail.as_bytes().get(1) == Some(&b':')).unwrap_or(&decoded);
        return Some(PathBuf::from(trimmed));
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

fn percent_decode(text: &str) -> String {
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
    String::from_utf8_lossy(&out).into_owned()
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

/// A push into a local repository is made by libgit2 itself: no `receive-pack` runs, so no hook runs and no `receive.*`
/// setting is read. Plain bare repositories are fine; anything that would have changed the outcome is refused.
pub(crate) fn check_local_push_target(path: &Path) -> Result<()> {
    let name = path.display();
    let target = crate::other_repository::open(path).map_err(|error| match error {
        NotOpened::Format(format) => refused("local push", format!("The repository {name} {}.", format.reason())),
        NotOpened::Git(error) => {
            crate::process::git_error(format!("The repository {name} could not be opened: {}.", error.message()), 128)
        }
    })?;
    if !target.is_bare() {
        return Err(refused(
            "local push",
            format!(
                "{name} is a repository with a working tree. Pushing into it could leave its files out of step with \
                 its branch, so it is refused. Push to a bare repository, or fetch from {name} instead."
            ),
        ));
    }
    let config = target.config().ok();
    if let Some(config) = &config {
        if let Ok(mut entries) = config.entries(Some("^receive\\.")) {
            while let Some(Ok(entry)) = entries.next() {
                if let Ok(key) = entry.name() {
                    return Err(refused(
                        key.to_string(),
                        format!(
                            "{name} sets {key}, which only Git's own receive-pack reads. Simple Git Desktop pushes \
                             into local repositories itself and does not apply it, so the push is refused."
                        ),
                    ));
                }
            }
        }
        if config.get_string("core.hookspath").is_ok_and(|value| !value.trim().is_empty()) {
            return Err(refused(
                "core.hooksPath",
                format!(
                    "{name} sets core.hooksPath, so it may run hooks on a push. Simple Git Desktop does not run hooks."
                ),
            ));
        }
    }
    let hooks = target.path().join("hooks");
    for hook in SERVER_HOOKS {
        let found = std::fs::read_dir(&hooks).into_iter().flatten().flatten().any(|entry| {
            let file = entry.file_name().to_string_lossy().to_string();
            file == hook || file.strip_prefix(hook).is_some_and(|rest| rest.starts_with('.') && rest != ".sample")
        });
        if found {
            return Err(refused(
                format!("hooks/{hook}"),
                format!(
                    "{name} has a {hook} hook, which Simple Git Desktop does not run on a push, so the push is refused."
                ),
            ));
        }
    }
    Ok(())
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

    fn config_of(text: &str, name: &str) -> Config {
        let dir = std::env::temp_dir().join(format!("simplegit-policy-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("config");
        std::fs::write(&file, text).unwrap();
        Config::open(&file).unwrap()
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
        assert_eq!(refused_by("[push]\n\tfollowTags = true\n", true, false).as_deref(), Some("push.followTags"));
        assert_eq!(refused_by("[push]\n\tfollowTags = true\n", false, true), None);
        assert_eq!(
            refused_by("[push]\n\trecurseSubmodules = on-demand\n", true, false).as_deref(),
            Some("push.recurseSubmodules")
        );
        assert_eq!(refused_by("[push]\n\trecurseSubmodules = no\n", true, false), None);
    }

    #[test]
    fn the_proxy_of_a_remote_decides_between_automatic_none_and_an_address() {
        assert_eq!(proxy_choice(None), ProxyChoice::Auto);
        assert_eq!(proxy_choice(Some("")), ProxyChoice::Off);
        assert_eq!(
            proxy_choice(Some(" http://proxy.example.com:8080 ")),
            ProxyChoice::Url("http://proxy.example.com:8080".into())
        );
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
        assert_eq!(http_values(&config, "https://internal.example.com/repo.git", "sslVerify"), vec!["true", "false"]);
        assert_eq!(http_values(&config, "https://other.example.com/repo.git", "sslVerify"), vec!["true"]);
        assert_eq!(
            http_values(&config, "https://internal.example.com.evil.test/x", "extraHeader"),
            Vec::<String>::new()
        );
        assert_eq!(http_values(&config, "https://internal.example.com/repo.git", "extraHeader"), vec!["X-One: 1"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_setting_without_a_value_does_not_panic_and_reads_as_empty() {
        let dir = std::env::temp_dir().join(format!("simplegit-policy-novalue-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("config");
        std::fs::write(&file, "[http]\n\tsslVerify\n\textraHeader = X-One: 1\n[receive]\n\tdenyDeletes\n").unwrap();
        let config = Config::open(&file).unwrap();
        // empty means true for a boolean (`is_true("")`), so this is not read as `sslVerify = false`
        assert_eq!(http_values(&config, "https://example.com/r.git", "sslVerify"), vec![""]);
        assert!(is_true(""));
        assert_eq!(http_values(&config, "https://example.com/r.git", "extraHeader"), vec!["X-One: 1"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
