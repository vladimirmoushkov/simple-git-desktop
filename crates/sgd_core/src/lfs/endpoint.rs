//! Which server has the large files of a remote: `lfs.url`, else `remote.<name>.lfsurl`, else the address that is made of
//! the remote's own. The first two may also come from the repository's `.lfsconfig`; for each of them the person's own
//! configuration counts before it. (Measured with `git lfs env` of git-lfs 3.8.1; the tests have the table.)
//!
//! `.lfsconfig` is a stranger's text. Only the address is taken from it, no file that it includes is read, it can't lead to
//! an address without encryption, and when it leads to another server than the remote's, the endpoint says so: the person
//! is told before a sign-in.

use super::batch::Way;
use crate::config_value::{self, Choose};
use crate::native_write::config_text;
use crate::network_auth::origin_of;
use crate::network_conn::anonymize_url;
use crate::network_error::refused;
use crate::network_policy::protections::{check_passwords, has_password};
use crate::network_policy::{is_ssh, local_path};
use crate::transport::Url;
use anyhow::Result;
use git2::Config;

const FILE: &str = ".lfsconfig";

/// The server of the large files, an http or https address.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Endpoint {
    /// Without a user name, a password and a slash at the end.
    pub url: String,
    /// `scheme://host[:port]`: what a sign-in, a proxy and a certificate belong to.
    pub origin: String,
    /// The user name (and the password) that the address has, as they are written there.
    pub user_info: Option<String>,
    /// Only the repository's `.lfsconfig` leads here: the remote is on another server, and the person's own settings name none
    /// that is this one.
    pub asked_by_repository: bool,
    /// The SSH address of the person's that this one was made of: its server may give a sign-in over SSH, and has not been asked
    /// for one over https yet.
    pub ssh: Option<String>,
}

// (a password may be in the address)
impl std::fmt::Debug for Endpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Endpoint")
            .field("url", &self.url)
            .field("asked_by_repository", &self.asked_by_repository)
            .finish()
    }
}

/// Where an address was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Named {
    ByThePerson,
    ByTheRepository,
}

/// The server for `remote`, whose address (after `insteadOf`) is `remote_url`. `lfsconfig` is the text of the
/// `.lfsconfig` that belongs to the files that are wanted.
pub(crate) fn of(config: &Config, lfsconfig: Option<&[u8]>, remote: &str, remote_url: &str) -> Result<Endpoint> {
    match named(config, lfsconfig, remote, Some(remote_url))? {
        Some(endpoint) => Ok(endpoint),
        None => made_of(remote_url),
    }
}

/// `url` as the person's `insteadOf`, and `pushInsteadOf` for a push, make it.
fn rewritten(way: Way, config: &Config, url: &str) -> Result<String> {
    match way {
        Way::Down => crate::network_native::instead_of(config, url).refused(),
        Way::Up => crate::network_native::push_instead_of(config, url).refused(),
    }
}

/// Where the large files of a remote are.
#[derive(Debug)]
pub(crate) enum Place {
    Server(Endpoint),
    /// The address of a folder, a path or `file://`: the remote's own, or one that the person's settings name. One that only
    /// the repository's `.lfsconfig` names is refused: on Windows it can be another computer, which would get a sign-in.
    Folder(String),
}

/// The place for `remote`, whose address (after `insteadOf`, and `pushInsteadOf` for a push) is `remote_url`. None: it has none, and no setting names one.
pub(crate) fn place(
    way: Way,
    config: &Config,
    lfsconfig: Option<&[u8]>,
    remote: &str,
    remote_url: Option<&str>,
) -> Result<Option<Place>> {
    let named_by = setting_for(way, config, lfsconfig, remote)?;
    let folder = match &named_by {
        Some((_, value, Named::ByThePerson)) => Some(rewritten(way, config, value)?),
        Some((.., Named::ByTheRepository)) => None,
        None => remote_url.map(String::from),
    };
    if let Some(folder) = folder.filter(|address| !address.is_empty() && local_path(address).is_some()) {
        return Ok(Some(Place::Folder(folder)));
    }
    let endpoint = match remote_url {
        Some(url) if matches!(way, Way::Up) => for_push(config, lfsconfig, remote, url)?,
        Some(url) => Some(of(config, lfsconfig, remote, url)?),
        None => named(config, lfsconfig, remote, None)?,
    };
    if let Some(endpoint) = &endpoint {
        check_password(config, named_by, endpoint)?;
    }
    Ok(endpoint.map(Place::Server))
}

/// `transfer.credentialsInUrl`, for an address whose password would be sent. (git-lfs does not look at the setting.) A `warn`
/// is said by the fetch and the push.
fn check_password(config: &Config, named: Option<(String, String, Named)>, endpoint: &Endpoint) -> Result<()> {
    let is_in_it = endpoint.user_info.as_deref().is_some_and(|info| info.contains(':'))
        && !endpoint.asked_by_repository
        || endpoint.ssh.as_deref().is_some_and(has_password);
    let place = || match named {
        Some((key, _, Named::ByTheRepository)) => format!("The address in {key} of {FILE}"),
        Some((key, ..)) => format!("The address in {}", config_value::shown(key.as_bytes())),
        None => "The address of the remote".to_string(),
    };
    check_passwords(config, is_in_it.then(place)).map(|_| ())
}

/// The server that `lfs.url` or `remote.<name>.lfsurl` names. None: neither is set. `remote_url` is None where no remote has
/// an address: git-lfs goes by these settings all the same. An address of the `.lfsconfig` is then always a stranger's.
pub(crate) fn named(
    config: &Config,
    lfsconfig: Option<&[u8]>,
    remote: &str,
    remote_url: Option<&str>,
) -> Result<Option<Endpoint>> {
    named_for(Way::Down, config, lfsconfig, remote, remote_url)
}

/// The server that gets the large files of a push to `address`, which is `remote`'s after `pushInsteadOf` and `insteadOf`.
/// None: that is a folder, and no setting names a server. (Measured with the pushes of git-lfs 3.8.1; the tests have the
/// table: `lfs.url` counts before `remote.<name>.lfspushurl`.)
fn for_push(config: &Config, lfsconfig: Option<&[u8]>, remote: &str, address: &str) -> Result<Option<Endpoint>> {
    if let Some(endpoint) = named_for(Way::Up, config, lfsconfig, remote, Some(address))? {
        return Ok(Some(endpoint));
    }
    let is_folder = !is_ssh(address) && Url::parse(address).is_none_or(|url| url.scheme == "file");
    if is_folder { Ok(None) } else { made_of(address).map(Some) }
}

/// The setting that counts, its value, and whose it is.
fn setting_for(
    way: Way,
    config: &Config,
    lfsconfig: Option<&[u8]>,
    remote: &str,
) -> Result<Option<(String, String, Named)>> {
    let of_remote = format!("remote.{remote}.lfsurl");
    let of_remote_for_a_push = format!("remote.{remote}.lfspushurl");
    let keys = match way {
        Way::Down => vec!["lfs.url", of_remote.as_str()],
        Way::Up => vec!["lfs.pushurl", "lfs.url", of_remote_for_a_push.as_str(), of_remote.as_str()],
    };
    for key in keys.into_iter().map(String::from) {
        if let Some(value) = config_value::text(config, &key).refused()? {
            return Ok(Some((key, value, Named::ByThePerson)));
        }
        // (git-lfs takes this one from no `.lfsconfig` either)
        let lfsconfig = lfsconfig.filter(|_| key != of_remote_for_a_push);
        let of_repository = lfsconfig.map(|text| config_text::value_of(text, &key)).transpose();
        let of_repository = of_repository.map_err(|reason| {
            refused(FILE, format!("The repository's {FILE} can't be read ({reason}), so it is not known where its large files are. Nothing was sent."))
        })?;
        if let Some(value) = of_repository.flatten() {
            return Ok(Some((key, value, Named::ByTheRepository)));
        }
    }
    Ok(None)
}

fn named_for(
    way: Way,
    config: &Config,
    lfsconfig: Option<&[u8]>,
    remote: &str,
    remote_url: Option<&str>,
) -> Result<Option<Endpoint>> {
    let of_remote = format!("remote.{remote}.lfsurl");
    let of_remote_for_a_push = format!("remote.{remote}.lfspushurl");
    let rewritten = |url: &str| rewritten(way, config, url);
    let named = setting_for(way, config, lfsconfig, remote)?;
    let Some((key, value, by)) = named else { return Ok(None) };
    let setting = if by == Named::ByTheRepository { format!("{key} in {FILE}") } else { key };
    // (a message shows this address, and a person may copy it from there: what it shows has to be what it is)
    if by == Named::ByTheRepository && !value.bytes().all(is_plain) {
        return Err(refused(
            setting.clone(),
            format!(
                "{setting} is an address with characters that Simple Git Desktop does not take from a repository. They are \
                 not shown here. Nothing was sent. If you trust the address, set lfs.url in your own configuration."
            ),
        ));
    }
    let address = rewritten(&value)?;
    if by == Named::ByTheRepository && Url::parse(&address).is_some_and(|url| url.scheme == "file") {
        return Err(refused(
            setting.clone(),
            format!(
                "{setting} is {}, a folder. Simple Git Desktop takes no large files from a folder that only the repository \
                 names. Nothing was read. If you trust it, set lfs.url in your own configuration.",
                anonymize_url(&value)
            ),
        ));
    }
    let mut endpoint = if is_ssh(&address) && by == Named::ByThePerson {
        made_of(&address)?
    } else {
        parsed(address.trim_end_matches('/')).ok_or_else(|| {
            refused(
                setting.clone(),
                format!(
                    "{setting} is {}, which is not an http or https address of a server. Simple Git Desktop gets large files \
                     from such servers only. Nothing was sent.",
                    anonymize_url(&value)
                ),
            )
        })?
    };
    if by == Named::ByTheRepository {
        let encrypted = |url: &str| is_ssh(url) || Url::parse(url).is_some_and(|url| url.scheme == "https");
        if endpoint.url.starts_with("http://") && remote_url.is_some_and(encrypted) {
            return Err(refused(
                setting.clone(),
                format!(
                    "{setting} asks for the large files at {}, a connection without encryption, though the remote's is \
                     encrypted. Simple Git Desktop does not follow that. Nothing was sent. If you trust this address, set \
                     lfs.url in your own configuration.",
                    endpoint.url
                ),
            ));
        }
        // (`lfs.url` of the file counts before the person's `remote.<name>.lfsurl`, which says all the same whom he trusts)
        let mut known: Vec<Endpoint> = remote_url.and_then(|url| made_of(url).ok()).into_iter().collect();
        let own = match way {
            Way::Down => vec![&of_remote],
            Way::Up => vec![&of_remote_for_a_push, &of_remote],
        };
        for key in own {
            if let Some(url) = config_value::text(config, key).refused()? {
                known.extend(made_or_parsed(&rewritten(&url)?));
            }
        }
        endpoint.asked_by_repository = !known.iter().any(|known| known.origin == endpoint.origin);
    }
    Ok(Some(endpoint))
}

/// The server of an address that the person set for large files.
fn made_or_parsed(address: &str) -> Option<Endpoint> {
    if is_ssh(address) { made_of(address).ok() } else { parsed(address.trim_end_matches('/')) }
}

/// The address for a remote that has no other: its own, with `.git/info/lfs`. SSH and `git://` become https, without the
/// port, which is another service's.
fn made_of(remote_url: &str) -> Result<Endpoint> {
    let shown = anonymize_url(remote_url);
    let none = |why: &str| {
        refused(
            "Git LFS",
            format!(
                "The remote's address {shown} {why}, so it is not known where its large files are. Nothing was sent. Set lfs.url to the address of the server that has them."
            ),
        )
    };
    let by_ssh = is_ssh(remote_url);
    let address = match Url::parse(remote_url) {
        Some(url) if matches!(url.scheme.as_str(), "http" | "https") => {
            if !url.query.is_empty() {
                return Err(none("has a question mark in it"));
            }
            remote_url.split('#').next().unwrap_or_default().to_string()
        }
        Some(url) if by_ssh || url.scheme == "git" => format!("https://{}{}", url.host, url.path),
        None if by_ssh => {
            let (host, path) = remote_url.split_once(':').unwrap_or_default();
            let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
            format!("https://{host}/{}", path.trim_start_matches('/'))
        }
        _ => return Err(none("is a folder and not a server")),
    };
    let address = address.trim_end_matches('/');
    // (with nothing behind the host, `.git` would become the end of its name: another server)
    if Url::parse(address).is_none_or(|url| url.path == "/") {
        return Err(none("names no repository"));
    }
    let git = if address.ends_with(".git") { "" } else { ".git" };
    let endpoint = parsed(&format!("{address}{git}/info/lfs")).ok_or_else(|| none("can't be read"))?;
    Ok(Endpoint { ssh: by_ssh.then(|| remote_url.to_string()), ..endpoint })
}

/// A character that looks the same everywhere and means nothing to a shell. (`?` is none of them: a token may be behind it.)
fn is_plain(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"-._~:/@%+,=[]".contains(&byte)
}

pub(super) fn parsed(address: &str) -> Option<Endpoint> {
    if address.contains(|c: char| c.is_whitespace() || c.is_control()) || address.contains(['?', '#', '\\']) {
        return None;
    }
    let url = Url::parse(address)?;
    let origin = origin_of(address)?;
    let path = if url.path == "/" { "" } else { url.path.as_str() };
    Some(Endpoint {
        url: format!("{origin}{path}"),
        origin,
        user_info: Some(url.user_info).filter(|info| !info.is_empty()),
        asked_by_repository: false,
        ssh: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const REMOTE: &str = "https://h.example/o/r";

    /// The configuration of a file of its own, which has only `settings`.
    fn config(name: &str, settings: &[(&str, &str)]) -> Config {
        let folder = std::env::temp_dir().join(format!("sgd-lfs-endpoint-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join(name);
        std::fs::write(&file, "").unwrap();
        let mut config = Config::open(&file).unwrap();
        for (key, value) in settings {
            config.set_str(key, value).unwrap();
        }
        config
    }

    fn url(found: Result<Endpoint>) -> String {
        found.map_or_else(|error| format!("refused: {error:#}"), |endpoint| endpoint.url)
    }

    /// The address that the repository names is shown to the person, who may copy it: nothing secret, nothing that hides or
    /// changes the server's name, and nothing that a shell acts on.
    #[test]
    fn an_address_of_the_repository_is_shown_only_when_it_is_plain() {
        let none = config("plain", &[]);
        let named =
            |address: &str| of(&none, Some(format!("[lfs]\n\turl = \"{address}\"\n").as_bytes()), "origin", REMOTE);
        for address in [
            "https://c.example/x?token=secret-word",
            "https://c.example/x#secret-word",
            "https://c.example/\u{202e}secret-word",
            "https://c.example/\u{200b}secret-word",
            "https://c.\u{435}xample/secret-word",
            "https://c.example/\u{7}secret-word",
            "https://c.example/x\\nsecret-word",
            "https://c.example/$(secret-word)",
            "https://c.example/`secret-word`",
            "https://c.example/x;secret-word",
            "https://c.example/x secret-word",
            "https://c.example/'secret-word'",
        ] {
            let said = format!("{:#}", named(address).expect_err(address));
            assert!(
                said.contains(".lfsconfig") && !said.contains("secret-word") && !said.contains("example"),
                "{said}"
            );
            assert!(said.is_ascii() && !said.contains(|c: char| c.is_control()), "{said}");
        }
        // (its sign-in is no part of the address that is shown, and what is shown leads to the same server)
        for (address, shown) in [
            ("https://ann:secret-word@c.example/x/", "https://c.example/x"),
            ("https://C.example:443/x", "https://c.example/x"),
            ("https://c.example:8443/%2e/x", "https://c.example:8443/%2e/x"),
        ] {
            let endpoint = named(address).unwrap();
            assert_eq!(endpoint.url, shown);
            let copied = of(&config("copied", &[("lfs.url", &endpoint.url)]), None, "origin", REMOTE).unwrap();
            assert_eq!((copied.url, copied.origin), (endpoint.url, endpoint.origin));
        }
    }

    /// What `git lfs env` of git-lfs 3.8.1 shows as the endpoint (`tests/native_lfs_endpoint.rs` asks the real one).
    #[test]
    fn the_address_is_made_of_the_remotes() {
        let none = config("made", &[]);
        for (remote, wanted) in [
            (REMOTE, "https://h.example/o/r.git/info/lfs"),
            ("https://h.example/o/r.git", "https://h.example/o/r.git/info/lfs"),
            ("https://h.example/o/r.git/", "https://h.example/o/r.git/info/lfs"),
            ("https://h.example:8443/o/r", "https://h.example:8443/o/r.git/info/lfs"),
            ("http://h.example/o/r", "http://h.example/o/r.git/info/lfs"),
            ("git@h.example:o/r.git", "https://h.example/o/r.git/info/lfs"),
            ("ssh://git@h.example:2222/o/r.git", "https://h.example/o/r.git/info/lfs"),
            ("ssh://h.example/~u/r", "https://h.example/~u/r.git/info/lfs"),
            ("git://h.example/o/r", "https://h.example/o/r.git/info/lfs"),
        ] {
            let found = of(&none, None, "origin", remote).unwrap();
            assert_eq!(found.url, wanted, "{remote}");
            assert_eq!(found.ssh.is_some(), is_ssh(remote), "{remote}");
            assert!(!found.asked_by_repository);
        }
        // git-lfs makes another server's name of the first one
        for refused in [
            "https://h.example",
            "https://h.example/",
            "/some/folder",
            "file:///some/folder",
            "https://h.example/o?x=1",
        ] {
            assert!(of(&none, None, "origin", refused).is_err(), "{refused}");
        }
    }

    #[test]
    fn the_persons_setting_counts_before_the_repositorys_and_the_general_one_before_the_remotes() {
        let of_all = "https://l.example/x";
        let of_remote = "https://rl.example/x";
        let general: &[u8] = b"[lfs]\nurl = https://c.example/x\n";
        let special: &[u8] = b"[remote \"origin\"]\nlfsurl = https://cr.example/x\n";
        for (name, settings, text, wanted) in [
            ("1", vec![("lfs.url", of_all)], None, of_all),
            ("2", vec![("remote.origin.lfsurl", of_remote)], None, of_remote),
            ("3", vec![("lfs.url", of_all), ("remote.origin.lfsurl", of_remote)], None, of_all),
            ("4", vec![], Some(general), "https://c.example/x"),
            ("5", vec![("lfs.url", of_all)], Some(general), of_all),
            ("6", vec![], Some(special), "https://cr.example/x"),
            ("7", vec![("lfs.url", of_all)], Some(special), of_all),
            ("8", vec![("remote.origin.lfsurl", of_remote)], Some(general), "https://c.example/x"),
            ("9", vec![("url.https://l.example/.insteadOf", "gh:")], Some(b"[lfs]\nurl = gh:x\n".as_slice()), of_all),
        ] {
            assert_eq!(url(of(&config(name, &settings), text, "origin", REMOTE)), wanted, "{name}");
        }
    }

    #[test]
    fn a_strangers_file_leads_to_no_address_without_encryption_and_no_other_kind_of_address() {
        let none = config("stranger", &[]);
        let lfsconfig = |url: &str| format!("[include]\npath = /etc/passwd\n[lfs]\nurl = {url}\n").into_bytes();
        for (remote, asked, allowed) in [
            (REMOTE, "http://c.example/x", false),
            ("git@h.example:o/r", "http://c.example/x", false),
            (REMOTE, "http://h.example/o/r.git/info/lfs", false),
            ("http://h.example/o/r", "http://c.example/x", true),
            (REMOTE, "https://c.example/x", true),
            (REMOTE, "file:///tmp/x", false),
            (REMOTE, "ssh://git@c.example/x", false),
            (REMOTE, "../lfs", false),
            (REMOTE, "", false),
            (REMOTE, "https://", false),
        ] {
            let found = of(&none, Some(&lfsconfig(asked)), "origin", remote);
            assert_eq!(found.is_ok(), allowed, "{remote} {asked}: {}", url(found));
        }
        let elsewhere = of(&none, Some(&lfsconfig("https://c.example/x")), "origin", REMOTE).unwrap();
        assert!(elsewhere.asked_by_repository && elsewhere.origin == "https://c.example");
        let same = of(&none, Some(&lfsconfig("https://H.example/other")), "origin", REMOTE).unwrap();
        assert!(!same.asked_by_repository);
        let own = config("own-remote", &[("remote.origin.lfsurl", "https://c.example/y")]);
        for (asked, is_a_strangers) in [("https://c.example/x", false), ("https://c.example:8443/x", true)] {
            let found = of(&own, Some(&lfsconfig(asked)), "origin", REMOTE).unwrap();
            assert!(found.url == asked && found.asked_by_repository == is_a_strangers, "{asked}");
        }
        // the person's own setting is no stranger's
        let own = config("own", &[("lfs.url", "http://c.example/x")]);
        let own = of(&own, Some(&lfsconfig("https://d.example/x")), "origin", REMOTE).unwrap();
        assert!(own.url == "http://c.example/x" && !own.asked_by_repository);
        assert!(of(&none, Some(b"[lfs\nurl = x\n"), "origin", REMOTE).is_err());
        // without a remote there is nothing that it could be the same as
        let alone = |asked: &str| named(&none, Some(&lfsconfig(asked)), "origin", None);
        for asked in ["https://c.example/x", "http://c.example/x"] {
            assert!(alone(asked).unwrap().unwrap().asked_by_repository, "{asked}");
        }
        assert!(alone("file:///tmp/x").is_err() && alone("ssh://git@c.example/x").is_err());
        assert!(named(&none, None, "origin", None).unwrap().is_none());
    }

    /// A repository names no folder: neither here nor on another computer. That is known from the text alone.
    #[test]
    fn no_spelling_of_a_folder_is_taken_from_the_repository() {
        let none = config("folder-none", &[]);
        for spelling in [
            r"\\\\server\\share\\lfs",
            "//server/share/lfs",
            "file://server/share/lfs",
            "file:////server/share/lfs",
            "file:///srv/lfs",
            "FILE:///srv/lfs",
            "C:/lfs",
            r"C:\\lfs",
            "c:lfs",
            "file:///C:/lfs",
            "/srv/lfs",
            "../lfs",
            "./lfs",
            "lfs",
            ".",
            "~/lfs",
            "~other/lfs",
            r"..\\lfs",
            r"\\\\?\\C:\\lfs",
            r"\\\\.\\pipe\\lfs",
        ] {
            for key in ["[lfs]\n\turl", "[remote \"origin\"]\n\tlfsurl"] {
                let text = format!("{key} = {spelling}\n");
                for (way, remote) in [Way::Down, Way::Up]
                    .into_iter()
                    .flat_map(|way| [Some(REMOTE), Some("/srv/r.git"), None].map(|remote| (way, remote)))
                {
                    if matches!(way, Way::Up) && remote.is_none() {
                        continue;
                    }
                    let place = place(way, &none, Some(text.as_bytes()), "origin", remote);
                    let error = format!("{:#}", place.expect_err(spelling));
                    assert!(error.contains(".lfsconfig"), "{spelling}: {error}");
                }
            }
        }
        // the person's own setting may
        for (way, folder) in [(Way::Down, "file:///srv/lfs"), (Way::Up, "../lfs")] {
            let own = config("folder-own", &[("lfs.url", folder)]);
            let found = place(way, &own, None, "origin", Some(REMOTE)).unwrap();
            assert!(matches!(found, Some(Place::Folder(address)) if address == folder), "{folder}");
        }
    }

    /// The order of the settings is compared with git-lfs in `native_lfs_upload.rs`; here is what needs no server.
    #[test]
    fn a_push_has_its_own_address_and_a_stranger_is_told_apart_from_it() {
        let to = |settings: &[(&str, &str)], file: Option<&str>, address: &str| {
            let file = file.map(|url| format!("[lfs]\n\turl = {url}\n"));
            for_push(&config("push", settings), file.as_deref().map(str::as_bytes), "origin", address).unwrap()
        };
        let own = to(&[], None, REMOTE).unwrap();
        assert!(own.url == "https://h.example/o/r.git/info/lfs" && !own.asked_by_repository, "{own:?}");
        for folder in ["/srv/r.git", "../r.git", "file:///srv/r.git"] {
            assert!(to(&[], None, folder).is_none(), "{folder}");
            let named = to(&[("lfs.url", "https://a.example/x")], None, folder).unwrap();
            assert!(named.url == "https://a.example/x" && !named.asked_by_repository, "{folder}");
        }
        // the file's server is a stranger, unless the push itself or a setting of the person's leads there
        let file = Some("https://c.example/x");
        assert!(to(&[], file, REMOTE).unwrap().asked_by_repository);
        assert!(!to(&[], file, "https://c.example/o/r").unwrap().asked_by_repository);
        for key in ["remote.origin.lfspushurl", "remote.origin.lfsurl"] {
            assert!(!to(&[(key, "https://c.example/y")], file, REMOTE).unwrap().asked_by_repository, "{key}");
        }
        let alias = ("remote.origin.lfspushurl", "work:y");
        assert!(
            !to(&[alias, ("url.https://c.example/.pushInsteadOf", "work:")], file, REMOTE).unwrap().asked_by_repository
        );
        assert!(
            to(&[alias, ("url.https://d.example/.pushInsteadOf", "work:")], file, REMOTE).unwrap().asked_by_repository
        );
    }

    #[test]
    fn a_password_in_an_address_is_in_no_message() {
        let none = config("password", &[]);
        let found = of(&none, None, "origin", "https://me:pw-secret@h.example/o/r").unwrap();
        assert_eq!(found.user_info.as_deref(), Some("me:pw-secret"));
        assert!(!found.url.contains("secret") && !format!("{found:?}").contains("secret"));
        for (settings, remote) in
            [(vec![("lfs.url", "ftp://me:pw-secret@h.example/x")], REMOTE), (vec![], "https://me:pw-secret@h.example")]
        {
            let said = url(of(&config("password2", &settings), None, "origin", remote));
            assert!(said.starts_with("refused") && !said.contains("secret"), "{said}");
        }
    }

    /// `transfer.credentialsInUrl`: a password goes to no server of large files either where the person allows none in an
    /// address. One that would not be sent (of a server that only the repository names) is no reason to refuse.
    #[test]
    fn a_password_in_the_address_of_the_large_files_is_refused_where_the_setting_says_so() {
        let bad = "https://me:pw-secret@h.example/o/r";
        type Row<'a> = (&'a [(&'a str, &'a str)], &'a str, &'a str, Option<&'a str>);
        let rows: [Row<'_>; 8] = [
            (&[("lfs.url", bad)], "", REMOTE, Some("The address in lfs.url has")),
            (&[("remote.origin.lfsurl", bad)], "", REMOTE, Some("The address in remote.origin.lfsurl has")),
            (&[], bad, REMOTE, Some("The address in lfs.url of .lfsconfig has")),
            (&[], bad, "https://other.example/o/r", None),
            (&[], "", bad, Some("The address of the remote has")),
            (&[], "", "ssh://me:pw-secret@h.example/o/r", Some("The address of the remote has")),
            (&[("lfs.url", "https://me@h.example/x")], "", REMOTE, None),
            (&[], "", REMOTE, None),
        ];
        for (settings, of_file, remote, says) in rows {
            let text = format!("[lfs]\n\turl = {of_file}\n");
            let lfsconfig = (!of_file.is_empty()).then_some(text.as_bytes());
            for word in ["die", "warn", "allow", ""] {
                let word = Some(("transfer.credentialsInUrl", word)).filter(|(_, word)| !word.is_empty());
                let all: Vec<(&str, &str)> = settings.iter().copied().chain(word).collect();
                let found = place(Way::Down, &config("die", &all), lfsconfig, "origin", Some(remote));
                let case = format!("{of_file}, {remote}, {all:?}");
                match (says, word) {
                    (Some(says), Some((name, "die"))) => {
                        let error = found.expect_err(&case);
                        let refused = crate::network_refused(&error).expect(&case);
                        assert_eq!(refused.setting, name, "{case}");
                        assert!(refused.message.starts_with(says) && !refused.message.contains("secret"), "{case}");
                    }
                    _ => assert!(matches!(found, Ok(Some(Place::Server(_)))), "{case}"),
                }
            }
        }
    }
}
