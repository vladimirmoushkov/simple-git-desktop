//! What a repository says about the sign-ins of one server: the names under which a sign-in typed for it is kept, and the
//! account a submodule takes from its superproject.

use crate::Git;
use crate::cancel::Cancel;
use crate::config_value::{self, Choose as _};
use crate::lfs::endpoint::Endpoint;
use crate::model::RepositoryLocation;
use crate::native_write::config_text;
use crate::native_write::config_text::{ConfigEdit, edit_config};
use crate::network_auth::service_of;
use crate::network_native::instead_of;
use crate::network_policy::asks_for_the_path;
use crate::network_policy::helpers::Helpers;
use crate::process::git_error;
use crate::write_guard::WriteKind;
use anyhow::Result;
use git2::{Config, Repository};
use std::path::{Path, PathBuf};

/// What a repository says about the sign-ins of one server.
#[derive(Debug, Clone, Default)]
pub(crate) struct Scope {
    /// The key of the address in use first, then those of the repository's other remotes on this server, `origin` first.
    pub keys: Vec<String>,
    /// The repository is kept apart: only the sign-ins of `keys`.
    pub exclusive: bool,
    /// Tried first, where the address names nobody and `exclusive` is off.
    pub preferred: Option<String>,
    /// The credential helpers of the Git settings.
    pub helpers: Helpers,
    /// The address that decides which of them count, where it is not the one that is asked about: git-lfs takes the remote's
    /// for the large files on its server.
    pub address: Option<String>,
}

impl Scope {
    /// No repository says anything: only the settings do.
    pub(crate) fn of_nothing(config: &Config) -> Result<Scope> {
        Ok(Scope { helpers: Helpers::of(config)?, ..Scope::default() })
    }

    /// What of it counts for a connection to `url`: on the server of its keys all, also where that has sent an `http`
    /// connection on to `https`, and on any other server nothing.
    pub(crate) fn at(&self, url: &str) -> Scope {
        let nothing = || Scope { helpers: self.helpers.clone(), address: self.address.clone(), ..Scope::default() };
        let Some((server, _)) = service_of(url) else { return nothing() };
        let is_there = |key: &String| key.strip_prefix(server.as_str()).is_some_and(|rest| rest.starts_with('/'));
        let keys: Vec<String> = self.keys.iter().flat_map(|key| names_of(key)).filter(is_there).collect();
        if keys.is_empty() { nothing() } else { Scope { keys, ..self.clone() } }
    }

    /// Whether the Git settings switch the credential helpers off for `url` with the user name `user`. Fails where Git can't
    /// read them.
    pub(crate) fn are_helpers_off(&self, url: &str, user: Option<&str>) -> Result<bool> {
        let named = |user: &str| crate::settings::replace_user_info(url, Some(user));
        let asked = match user.filter(|user| !user.is_empty() && self.address.is_none()) {
            Some(user) => named(user),
            None => self.address.clone().unwrap_or_else(|| url.to_string()),
        };
        self.helpers.are_off(&asked)
    }

    /// What a sign-in that is only kept in memory is under for `url`: the key of the repository. Where it has none on that
    /// server (its own file named it, or the address has no path) it is the address itself.
    pub(crate) fn key_in_memory(&self, url: &str) -> Option<String> {
        let (server, _) = service_of(url)?;
        self.at(url).keys.into_iter().next().or_else(|| repository_key(url)).or_else(|| Some(format!("{server}/")))
    }
}

/// The keys that a sign-in for the repository `key` can be under: a server can send an `http` connection on to `https`, and
/// what is typed there is never kept for the address without encryption.
pub(crate) fn names_of(key: &str) -> Vec<String> {
    let secure = key.strip_prefix("http://").map(|rest| format!("https://{rest}"));
    std::iter::once(key.to_string()).chain(secure).collect()
}

/// What a repository says about the sign-in of one of its remotes. Read from its settings alone: the store is not asked.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RepositorySignIn {
    /// `https://host[:port]`; empty where the address is none of HTTP.
    pub server: String,
    /// What the sign-in of this repository alone is saved under.
    pub key: Option<String>,
    /// The repository is kept apart from the others on the server.
    pub apart: bool,
    /// The account the address names, else empty.
    pub account: String,
    /// The Git settings switch saved sign-ins off for the address (an empty `credential.helper`).
    pub helpers_off: bool,
}

impl Git {
    /// What the repository says about the sign-in of its remote `remote`.
    pub fn repository_sign_in(&self, location: &RepositoryLocation, remote: &str) -> Result<RepositorySignIn> {
        let repo = Repository::open(&location.git_directory)?;
        sign_in_of(&repo, &repo.config()?.snapshot()?, remote)
    }

    /// Keeps the sign-in of the server of `remote` apart for this repository (`credential.<server>.useHttpPath`), or takes
    /// that back: then what is saved for the repository there goes first, and when the store does not let it go, the settings
    /// stay as they are.
    pub fn set_repository_sign_in(&self, location: &RepositoryLocation, remote: &str, apart: bool) -> Result<()> {
        self.in_write_lock(location, WriteKind::SaveRemote, &Cancel::new(), None, || {
            let found = self.repository_sign_in(location, remote)?;
            if found.server.is_empty() {
                return Ok(());
            }
            let marker = format!("credential.{}.useHttpPath", found.server);
            let operation = "set a repository's own sign-in";
            if apart {
                let held = ConfigEdit::begin(&location.common_directory, operation)?;
                let text = held.with(&[(&marker, "true")])?;
                return held.commit(&text);
            }
            if found.apart {
                let theirs = remotes_beside(location, &found)?;
                let accounts: Vec<&str> = theirs.iter().map(|theirs| theirs.account.as_str()).collect();
                self.erase_own(&theirs, &accounts)
                    .map_err(|error| git_error(format!("{error} The repository's settings were not changed."), -1))?;
            }
            let written = format!("credential.{}.usehttppath", found.server);
            edit_config(&location.common_directory, operation, |text| {
                config_text::unset_all(text, &written).ok().flatten()
            })?;
            // (written in another way, it still counts: the exact name then says no)
            let address = found.key.unwrap_or(found.server);
            if is_marked(&location.common_directory, &address)? {
                let held = ConfigEdit::begin(&location.common_directory, operation)?;
                let text = held.with(&[(&marker, "false")])?;
                held.commit(&text)?;
            }
            Ok(())
        })
    }

    /// Removes the sign-in saved for this repository alone, and what is in memory of it: that of the account the address of
    /// `remote` names, or of every account where it names none. All remotes on the server share it, so it goes from each.
    pub fn forget_repository_sign_in(&self, location: &RepositoryLocation, remote: &str) -> Result<()> {
        self.in_write_lock(location, WriteKind::SaveRemote, &Cancel::new(), None, || {
            let found = self.repository_sign_in(location, remote)?;
            self.erase_own(&remotes_beside(location, &found)?, &[&found.account])
        })
    }

    /// After a remote of a repository kept apart got another address or account: removes the sign-in saved for what it
    /// was (`former`), unless a remote of the repository still has that key and account.
    pub fn forget_former_sign_in(&self, location: &RepositoryLocation, former: &RepositorySignIn) -> Result<()> {
        let Some(key) = former.key.as_ref().filter(|_| former.apart) else { return Ok(()) };
        let beside = remotes_beside(location, former)?;
        let used: Vec<String> =
            beside.into_iter().filter(|now| now.key.as_ref() == Some(key)).map(|now| now.account).collect();
        if used.contains(&former.account) {
            return Ok(());
        }
        // (an address that named nobody and names one of them now: that one stays)
        self.network().erase_at(key, &former.account, &used).map_err(|reason| anyhow::anyhow!(reason))
    }

    fn erase_own(&self, remotes: &[RepositorySignIn], accounts: &[&str]) -> Result<()> {
        for key in remotes.iter().filter_map(|remote| remote.key.as_ref()) {
            for account in accounts {
                let erased = self.network().erase_at(key, account, &[]);
                erased.map_err(|reason| git_error(format!("The sign-in could not be removed: {reason}."), -1))?;
            }
        }
        Ok(())
    }
}

/// What the remotes on the server of `one` say, that one included when it still is a remote.
fn remotes_beside(location: &RepositoryLocation, one: &RepositorySignIn) -> Result<Vec<RepositorySignIn>> {
    let repo = Repository::open(&location.git_directory)?;
    let config = repo.config()?.snapshot()?;
    let names = repo.remotes()?;
    let all: Result<Vec<_>> = names.iter().flatten().map(|name| sign_in_of(&repo, &config, name)).collect();
    Ok(all?.into_iter().filter(|theirs| !theirs.server.is_empty() && theirs.server == one.server).collect())
}

fn sign_in_of(repo: &Repository, config: &Config, remote: &str) -> Result<RepositorySignIn> {
    let Some(address) = address_of(repo, config, remote) else { return Ok(RepositorySignIn::default()) };
    let Some((server, user)) = service_of(&address) else { return Ok(RepositorySignIn::default()) };
    Ok(RepositorySignIn {
        apart: is_marked(repo.commondir(), &address)?,
        key: repository_key(&address),
        account: user.unwrap_or_default(),
        // (settings that Git can't read are told where a sign-in is needed)
        helpers_off: Helpers::of(config).and_then(|helpers| helpers.are_off(&address)).unwrap_or(false),
        server,
    })
}

/// The server and the path of an HTTP(S) address (`https://host[:port]/team/app.git`), without user, query or fragment and
/// without a slash at the end; the path keeps its escapes as written. None for every other address, and without a path.
pub fn repository_key(url: &str) -> Option<String> {
    let (service, _) = service_of(url)?;
    let parsed = crate::transport::Url::parse(url)?;
    let path = parsed.path.trim_matches('/');
    (!path.is_empty()).then(|| format!("{service}/{path}"))
}

/// Whether the repository's own configuration keeps the sign-ins of the server of `url` apart
/// (`credential.<server>.useHttpPath`). Only `<common>/config` counts, without what it includes.
pub(crate) fn is_marked(common: &Path, url: &str) -> Result<bool> {
    let Some(text) = config_text::read_text(&common.join("config"))? else { return Ok(false) };
    Ok(asks_for_the_path(config_text::with_subsection(&text, "credential", "usehttppath"), url))
}

/// The scope of `url` (after `insteadOf`) in `repo`.
pub(crate) fn scope_for(repo: &Repository, config: &Config, url: &str) -> Result<Scope> {
    let helpers = Helpers::of(config)?;
    let (Some(key), Some((server, _))) = (repository_key(url), service_of(url)) else {
        return Ok(Scope { helpers, ..Scope::default() });
    };
    let mut keys = vec![key];
    let add = |keys: &mut Vec<String>, addresses: &[String]| {
        for key in addresses.iter().filter_map(|address| repository_key(address)) {
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
    };
    if is_marked(repo.commondir(), url)? {
        add(&mut keys, &remotes_on(repo, config, &server));
        return Ok(Scope { keys, exclusive: true, helpers, ..Scope::default() });
    }
    // A submodule takes what its superproject says about a server they share.
    let mut preferred = None;
    for folder in superprojects(repo.commondir()) {
        let Ok(superproject) = Repository::open(&folder) else { continue };
        let theirs = remotes_on(&superproject, config, &server);
        if theirs.is_empty() {
            continue;
        }
        if is_marked(superproject.commondir(), url)? {
            add(&mut keys, &theirs);
            return Ok(Scope { keys, exclusive: true, helpers, ..Scope::default() });
        }
        preferred = preferred.or_else(|| theirs.iter().find_map(|address| service_of(address)?.1));
    }
    Ok(Scope { keys, preferred, helpers, ..Scope::default() })
}

/// The scope for the large files at `endpoint` that belong to the remote `remote`: that of the remote's address where it is
/// on the same server, else of another remote there, else of the address of the large files itself. A server that only the
/// repository's own file named has none.
pub(crate) fn scope_for_large_files(
    repo: &Repository,
    config: &Config,
    remote: &str,
    endpoint: &Endpoint,
) -> Result<Scope> {
    let service = service_of(&endpoint.url).map(|(server, _)| server);
    let own = address_of(repo, config, remote)
        .filter(|address| service.is_some() && service_of(address).map(|(theirs, _)| theirs) == service);
    let address = own.clone();
    let Some(server) = service.filter(|_| !endpoint.asked_by_repository) else {
        return Ok(Scope { helpers: Helpers::of(config)?, address, ..Scope::default() });
    };
    let base = own.or_else(|| remotes_on(repo, config, &server).into_iter().next()).unwrap_or_else(|| {
        let url = endpoint.url.trim_end_matches('/');
        url.strip_suffix("/info/lfs").unwrap_or(url).to_string()
    });
    Ok(Scope { address, ..scope_for(repo, config, &base)? })
}

/// The addresses (after `insteadOf`) of the remotes of `repo` on `server`, `origin` first.
fn remotes_on(repo: &Repository, config: &Config, server: &str) -> Vec<String> {
    let Ok(names) = repo.remotes() else { return Vec::new() };
    let mut names: Vec<&str> = names.iter().flatten().collect();
    names.sort_by_key(|name| *name != "origin");
    names
        .into_iter()
        .filter_map(|name| address_of(repo, config, name))
        .filter(|address| service_of(address).is_some_and(|(theirs, _)| theirs == server))
        .collect()
}

/// The address of the remote `name` of `repo`, after `insteadOf`.
fn address_of(repo: &Repository, config: &Config, name: &str) -> Option<String> {
    let own = repo.config().ok()?;
    let address = config_value::bytes(&own, &format!("remote.{name}.url")).refused().ok()??;
    instead_of(config, std::str::from_utf8(&address).ok()?).refused().ok()
}

/// The git folders of the repositories that `common` is a submodule's in, nearest first.
fn superprojects(common: &Path) -> Vec<PathBuf> {
    let is_repository = |folder: &Path| {
        folder.join("HEAD").is_file()
            && (folder.join("commondir").is_file()
                || folder.join("objects").is_dir() && folder.join("config").is_file())
    };
    common
        .ancestors()
        .skip(1)
        .filter(|folder| folder.file_name().is_some_and(|name| name == "modules"))
        .filter_map(Path::parent)
        .filter(|folder| is_repository(folder))
        .map(Path::to_path_buf)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index_tests::common;

    #[test]
    fn the_key_of_a_repository_is_its_server_and_path() {
        for (url, key) in [
            ("https://Host.Example/team/App.git", Some("https://host.example/team/App.git")),
            ("https://ann@host.example:443/team/app.git/", Some("https://host.example/team/app.git")),
            ("http://host.example:8080/a%20b.git?x=1#y", Some("http://host.example:8080/a%20b.git")),
            ("http://[::1]:8080/r", Some("http://[::1]:8080/r")),
            ("https://host.example", None),
            ("https://host.example/", None),
            ("ssh://git@host.example/r.git", None),
            ("/folder/r.git", None),
        ] {
            assert_eq!(repository_key(url).as_deref(), key, "{url}");
        }
    }

    /// The settings about the helpers go with every scope, also with one that has no key: for an address without a path, for
    /// another server, for one that can't be read.
    #[test]
    fn no_scope_forgets_that_the_helpers_are_off() {
        let sandbox = common::Sandbox::new("scope_helpers");
        let repo = Repository::open(sandbox.init("repo")).unwrap();
        let file = repo.path().join("config");
        let plain = std::fs::read_to_string(&file).unwrap();
        let other = "https://other.example/x.git";
        for (text, off) in [("", false), ("[credential]\n\thelper =\n", true)] {
            std::fs::write(&file, format!("{plain}{text}")).unwrap();
            let config = repo.config().unwrap().snapshot().unwrap();
            let endpoint = Endpoint {
                url: other.to_string(),
                origin: "https://other.example".to_string(),
                user_info: None,
                asked_by_repository: true,
                ssh: None,
            };
            let scopes = [
                scope_for(&repo, &config, "https://host.example/a.git").unwrap(),
                scope_for(&repo, &config, "https://host.example").unwrap(),
                scope_for(&repo, &config, "no address").unwrap(),
                scope_for_large_files(&repo, &config, "origin", &endpoint).unwrap(),
                Scope::of_nothing(&config).unwrap(),
            ];
            for scope in scopes {
                for url in ["https://host.example/a.git", "https://host.example", other, "http://%zz", "no address"] {
                    assert_eq!(scope.are_helpers_off(url, None).unwrap(), off, "{url}: {scope:?}");
                    assert_eq!(scope.at(url).are_helpers_off(url, None).unwrap(), off, "at {url}: {scope:?}");
                }
            }
        }
    }

    #[test]
    fn only_the_last_fitting_setting_of_the_repository_marks_it() {
        let folder = std::env::temp_dir().join(format!("sgd-sign-in-scope-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let marked = |text: &str, url: &str| {
            std::fs::write(folder.join("config"), text).unwrap();
            is_marked(&folder, url).unwrap()
        };
        let url = "https://host.example/team/app.git";
        assert!(!is_marked(&folder, url).unwrap(), "no file");
        for (text, expected) in [
            ("[credential \"https://host.example\"]\n\tuseHttpPath = true\n", true),
            ("[credential \"https://HOST.example\"]\n\tusehttppath\n", true),
            ("[credential \"https://host.example\"]\n\tuseHttpPath = 1\n", true),
            ("[credential \"https://host.example\"]\n\tuseHttpPath = true\n\tuseHttpPath = false\n", false),
            ("[credential \"https://other.example\"]\n\tuseHttpPath = true\n", false),
            ("[credential \"http://host.example\"]\n\tuseHttpPath = true\n", false),
            ("[credential \"https://host.example:8443\"]\n\tuseHttpPath = true\n", false),
            ("[credential]\n\thelper = store\n", false),
        ] {
            assert_eq!(marked(text, url), expected, "{text}");
        }
        // an included file is another file
        std::fs::write(folder.join("more"), "[credential \"https://host.example\"]\nuseHttpPath = true\n").unwrap();
        assert!(!marked("[include]\n\tpath = more\n", url));
        let port = "https://host.example:8443/r";
        assert!(marked("[credential \"https://host.example:8443\"]\n\tuseHttpPath = yes\n", port));
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
