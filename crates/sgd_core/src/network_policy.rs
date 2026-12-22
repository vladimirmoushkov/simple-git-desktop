//! What the built-in network engine refuses before it connects, and why. libgit2's transports ignore, or cannot honour,
//! several settings Git reads. Ignoring one silently would change what the person asked for (a pinned CA, a client
//! certificate, a verification switch, an SSH command), so each is refused with a message that names the setting.
//!
//! Refused: `http.sslVerify=false` (and `GIT_SSL_NO_VERIFY`), client certificates (`http.sslCert`, `http.sslKey`),
//! `http.sslCAInfo` and `http.sslCAPath` on Windows and macOS (WinHTTP and SecureTransport read the system store only),
//! `core.sshCommand` and `GIT_SSH_COMMAND` (they name a program this engine never starts), custom remote helpers
//! (`ext::`, `name::address`), and a push to a local repository that has a working tree, hooks or `receive.*`
//! settings (libgit2's local push runs none of them). The proxy is in `proxy`.

pub(crate) mod proxy;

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
    /// The proxy, once `Link::choose_proxy` found it.
    pub proxy: Option<proxy::ProxyChoice>,
    /// `http.extraHeader` lines, in order.
    pub extra_headers: Vec<String>,
}

pub(super) enum Variable {
    Unset,
    Text(String),
    Unreadable,
}

/// `Git::variable` says "not set" for a value that is not UTF-8.
pub(super) fn variable(git: &Git, name: &str) -> Variable {
    match git.variable(name) {
        Some(value) => Variable::Text(value),
        None if std::env::var_os(name).is_some() => Variable::Unreadable,
        None => Variable::Unset,
    }
}

fn unreadable_configuration(error: git2::Error) -> anyhow::Error {
    git_error(format!("fatal: the configuration can't be read: {}", error.message()), 128)
}

fn missing_value(name: &str) -> anyhow::Error {
    refused(
        name.to_string(),
        format!("fatal: missing value for '{name}'. Give the setting a value, or remove it from the configuration."),
    )
}

/// A setting or a variable that is set, to something that is not text. Left out, it would be as if nobody had set it.
fn not_text(name: &str) -> anyhow::Error {
    refused(
        name.to_string(),
        format!("The value of {name} can't be read: it is not UTF-8 text. Nothing was sent. Correct it, or remove it."),
    )
}

/// The value of a text setting, or None when it is not set.
fn text_setting(config: &Config, name: &str) -> Result<Option<String>> {
    let entry = match config.get_entry(name) {
        Ok(entry) => entry,
        Err(error) if error.code() == git2::ErrorCode::NotFound => return Ok(None),
        Err(error) => return Err(unreadable_configuration(error)),
    };
    if !entry.has_value() {
        return Err(missing_value(name));
    }
    std::str::from_utf8(entry.value_bytes()).map(|value| Some(value.to_string())).map_err(|_| not_text(name))
}

/// A boolean setting; false when it is not set. Another word is an error, as in Git.
fn bool_setting(config: &Config, name: &str) -> Result<bool> {
    match config.get_bool(name) {
        Ok(value) => Ok(value),
        Err(error) if error.code() == git2::ErrorCode::NotFound => Ok(false),
        Err(_) => Err(match text_setting(config, name)? {
            Some(value) if value.is_empty() => return Ok(false),
            Some(value) => refused(name, format!("fatal: bad boolean config value '{value}' for '{name}'")),
            None => return Ok(false),
        }),
    }
}

fn is_false(value: &str) -> bool {
    matches!(value.trim().to_ascii_lowercase().as_str(), "false" | "no" | "off" | "0")
}

fn is_true(value: &str) -> bool {
    matches!(value.trim().to_ascii_lowercase().as_str(), "true" | "yes" | "on" | "1" | "")
}

/// The values of `http.<key>` that apply to `url`: the plain `http.<key>` and `http.<prefix>.<key>` for a prefix of the
/// address, in file order. (Git applies the most specific one last; callers read the last.) One that applies and is not text
/// is an error.
fn http_values(config: &Config, url: &str, key: &str) -> Result<Vec<String>> {
    let mut values = Vec::new();
    let mut entries = config.entries(Some("^http\\.")).map_err(unreadable_configuration)?;
    while let Some(entry) = entries.next() {
        let entry = entry.map_err(unreadable_configuration)?;
        // (the address in the name is not text: not the address of this connection)
        let Ok(name) = entry.name() else { continue };
        // `[http] sslVerify` alone has no value: Git reads it as true
        let value = if entry.has_value() { std::str::from_utf8(entry.value_bytes()).ok() } else { Some("") };
        let mut add = || {
            values.push(value.ok_or_else(|| not_text(&format!("http.{key}")))?.to_string());
            anyhow::Ok(())
        };
        let name = name.to_ascii_lowercase();
        let rest = &name["http.".len()..];
        if rest == key.to_ascii_lowercase() {
            add()?;
        } else if let Some(prefix) = rest.strip_suffix(&format!(".{}", key.to_ascii_lowercase())) {
            let url = url.to_ascii_lowercase();
            let prefix = prefix.trim_end_matches('/');
            if url == prefix || url.strip_prefix(prefix).is_some_and(|tail| tail.starts_with('/')) {
                add()?;
            }
        }
    }
    Ok(values)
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
        let name = String::from_utf8_lossy(entry.name_bytes());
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
    let mut configured = text_setting(config, &specific)?.map(|value| (specific.clone(), value));
    if configured.is_none() {
        configured = text_setting(config, "protocol.allow")?.map(|value| ("protocol.allow".to_string(), value));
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
                format!("fatal: unknown value for config '{setting}': {unknown}. Git knows always, never and user."),
            ));
        }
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

/// `GIT_PROTOCOL_FROM_USER`, a boolean that is true when it is not set. Another word is an error, as in Git.
fn by_the_user(git: &Git) -> Result<bool> {
    const NAME: &str = "GIT_PROTOCOL_FROM_USER";
    match variable(git, NAME) {
        Variable::Unset => Ok(true),
        Variable::Text(value) if value.is_empty() || is_false(&value) => Ok(false),
        Variable::Text(value) if is_true(&value) => Ok(true),
        Variable::Text(value) => match value.trim().parse::<i32>() {
            Ok(number) => Ok(number != 0),
            Err(_) => Err(refused(NAME, format!("fatal: bad boolean environment value '{value}' for '{NAME}'"))),
        },
        Variable::Unreadable => Err(not_text(NAME)),
    }
}

/// Settings of a transfer that the engine does not do and Git would: refused by name rather than ignored.
pub(crate) fn check_transfer_settings(config: &Config, push: bool, fetching: bool) -> Result<()> {
    let set = |key: &str| match config.get_entry(key) {
        Ok(_) => Ok(true),
        Err(error) if error.code() == git2::ErrorCode::NotFound => Ok(false),
        Err(error) => Err(unreadable_configuration(error)),
    };
    // (both are read, so a word Git does not know is an error in either)
    let of_a_fetch = if set("fetch.fsckObjects")? { "fetch.fsckObjects" } else { "transfer.fsckObjects" };
    let checks = fetching && bool_setting(config, "transfer.fsckObjects")? | bool_setting(config, "fetch.fsckObjects")?;
    if checks && bool_setting(config, of_a_fetch)? {
        let setting = of_a_fetch;
        return Err(refused(
            setting,
            format!(
                "This repository sets {setting}, which makes Git check every object it receives. Simple Git Desktop \
                 does not do that check yet, so it does not fetch with the setting on. Turn it off, or fetch with Git."
            ),
        ));
    }
    if push {
        if bool_setting(config, "push.followTags")? {
            return Err(refused(
                "push.followTags",
                "This repository sets push.followTags, which sends the annotated tags that point into what is pushed. \
                 Simple Git Desktop does not do that yet. Turn it off, or push the tags by name.",
            ));
        }
        if let Some(value) = text_setting(config, "push.recurseSubmodules")?
            && !(value.is_empty() || is_false(&value))
        {
            if !matches!(value.as_str(), "check" | "on-demand" | "only") {
                return Err(refused(
                    "push.recurseSubmodules",
                    format!("fatal: bad push.recursesubmodules argument: {value}"),
                ));
            }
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

/// Whether the variable has a value, text or not.
fn env_set(git: &Git, name: &str) -> bool {
    match variable(git, name) {
        Variable::Unset => false,
        Variable::Text(value) => !value.is_empty(),
        Variable::Unreadable => true,
    }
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
        let verify = http_values(config, url, "sslVerify")?;
        if let Some(word) = verify.iter().find(|word| !is_true(word) && !is_false(word) && word.parse::<i32>().is_err())
        {
            return Err(refused(
                "http.sslVerify",
                format!("fatal: bad boolean config value '{word}' for 'http.sslverify'"),
            ));
        }
        if verify.last().is_some_and(|value| is_false(value) || value.parse() == Ok(0)) {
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
            if !http_values(config, url, key)?.is_empty() {
                return Err(refused(
                    format!("http.{key}"),
                    format!(
                        "This repository sets http.{key}, a client certificate. Simple Git Desktop does not support \
                         client certificates yet."
                    ),
                ));
            }
        }
        if http_values(config, url, "sslCertPasswordProtected")?.last().is_some_and(|value| is_true(value)) {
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
        let mut authority = None;
        for (key, name) in [("sslCAInfo", "GIT_SSL_CAINFO"), ("sslCAPath", "GIT_SSL_CAPATH")] {
            let set = match http_values(config, url, key)?.pop() {
                Some(value) => (!value.is_empty()).then(|| format!("http.{key}")),
                None => env_set(git, name).then(|| name.to_string()),
            };
            authority = authority.or(set);
        }
        // Git's http.sslCAInfo / sslCAPath REPLACE the trusted authorities for that remote. libgit2 can only add to one
        // process-wide set (every later connection of the process would trust the file too), and so can the system
        // store: neither is the setting's meaning, so it is refused on every system, never silently left out.
        if let Some(setting) = authority {
            return Err(refused(
                setting.clone(),
                format!(
                    "{setting} is set. The connection is checked against the system certificate store \
                     only, so a separate certificate file would silently trust more (or other) authorities than the \
                     setting says. Add the authority to the system store, or remove the setting."
                ),
            ));
        }
        settings.extra_headers =
            http_values(config, url, "extraHeader")?.into_iter().filter(|h| !h.is_empty()).collect();
    }
    if is_ssh(url) {
        if let Some(command) = text_setting(config, "core.sshCommand")?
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
    let config = target.config().map_err(unreadable_configuration)?;
    let mut entries = config.entries(Some("^receive\\.")).map_err(unreadable_configuration)?;
    if let Some(entry) = entries.next() {
        let entry = entry.map_err(unreadable_configuration)?;
        let key = String::from_utf8_lossy(entry.name_bytes()).into_owned();
        return Err(refused(
            key.clone(),
            format!(
                "{name} sets {key}, which only Git's own receive-pack reads. Simple Git Desktop pushes into local \
                 repositories itself and does not apply it, so the push is refused."
            ),
        ));
    }
    if text_setting(&config, "core.hooksPath")?.is_some_and(|value| !value.trim().is_empty()) {
        return Err(refused(
            "core.hooksPath",
            format!(
                "{name} sets core.hooksPath, so it may run hooks on a push. Simple Git Desktop does not run hooks."
            ),
        ));
    }
    let hooks = target.path().join("hooks");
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
    for hook in SERVER_HOOKS {
        let found = files.iter().any(|file| {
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
        // a word Git does not know is an error there too, not "off"
        for (text, push, setting) in [
            ("[fetch]\n\tfsckObjects = maybe\n", false, "fetch.fsckObjects"),
            ("[transfer]\n\tfsckObjects = maybe\n", false, "transfer.fsckObjects"),
            ("[push]\n\tfollowTags = maybe\n", true, "push.followTags"),
            ("[push]\n\trecurseSubmodules = maybe\n", true, "push.recurseSubmodules"),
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
        assert_eq!(
            http_values(&config, "https://internal.example.com/repo.git", "sslVerify").unwrap(),
            vec!["true", "false"]
        );
        assert_eq!(http_values(&config, "https://other.example.com/repo.git", "sslVerify").unwrap(), vec!["true"]);
        assert_eq!(
            http_values(&config, "https://internal.example.com.evil.test/x", "extraHeader").unwrap(),
            Vec::<String>::new()
        );
        assert_eq!(
            http_values(&config, "https://internal.example.com/repo.git", "extraHeader").unwrap(),
            vec!["X-One: 1"]
        );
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
        assert_eq!(http_values(&config, "https://example.com/r.git", "sslVerify").unwrap(), vec![""]);
        assert!(is_true(""));
        assert_eq!(http_values(&config, "https://example.com/r.git", "extraHeader").unwrap(), vec!["X-One: 1"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
