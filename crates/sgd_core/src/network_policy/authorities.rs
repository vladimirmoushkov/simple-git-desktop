//! The settings that name the authorities of a connection: `http.sslCAInfo`, `http.sslCAPath`, `GIT_SSL_CAINFO` and
//! `GIT_SSL_CAPATH`.
//!
//! For Git they REPLACE the trusted authorities of that remote. libgit2 can only add to one process-wide set (every later
//! connection of the process would trust the file too), and so can the system store: neither is the setting's meaning, so it is
//! refused on every system, never silently left out.
//!
//! Two of them are no choice of the person. The installer of Git for Windows writes for the whole computer which TLS library
//! Git uses, and for OpenSSL the list of the public authorities that comes with Git, because OpenSSL does not look into the
//! store of Windows. We do look there, so nothing has to follow from either.

use super::http_settings;
use crate::Git;
use crate::config_context::git_for_windows_roots_in;
use crate::config_value::{self, Choose};
use crate::network_error::refused;
use anyhow::Result;
use git2::Config;
use std::path::{Component, Path, PathBuf};

/// Refuses a connection to `url` for which other authorities are set than the ones of this computer.
pub(super) fn check(git: &Git, config: &Config, url: &str) -> Result<()> {
    let roots = git_for_windows_roots_in(&|name| git.variable(name));
    check_as(git, config, url, &roots, cfg!(windows))
}

fn check_as(git: &Git, config: &Config, url: &str, roots: &[PathBuf], on_windows: bool) -> Result<()> {
    for (key, name, what) in
        [("sslCAInfo", "GIT_SSL_CAINFO", "certificate file"), ("sslCAPath", "GIT_SSL_CAPATH", "folder of certificates")]
    {
        let found = http_settings(config, url, key)?.pop();
        let set = found.as_ref().map(|found| found.text()).transpose().refused()?.filter(|value| !value.is_empty());
        let variable = config_value::variable(git, name).refused()?.filter(|value| !value.is_empty());
        // (the variable comes before the setting: git-config, http.sslCAInfo)
        let Some(value) = variable.as_deref().or(set) else { continue };
        if key == "sslCAInfo" && (is_list_of_git(value, roots) || (on_windows && schannel_takes_no_file(config, url)?))
        {
            continue;
        }
        let system = match (on_windows, cfg!(target_os = "macos")) {
            (true, _) => "Windows",
            (_, true) => "macOS",
            _ => "this computer",
        };
        let (setting, value, end) = match (&variable, found.as_ref().and_then(|found| found.file.as_ref())) {
            (Some(_), _) => (name.to_string(), value.to_string(), "unset the variable"),
            (None, Some(file)) => (format!("http.{key}"), format!("{value}, set in {file}"), "remove the setting"),
            (None, None) => (format!("http.{key}"), value.to_string(), "remove the setting"),
        };
        return Err(refused(
            setting.clone(),
            format!(
                "{setting} names a {what} of its own ({value}). Simple Git Desktop checks servers against the certificates of \
                 {system} only. Nothing was sent. For your company's authority: add it to the certificates of {system}, and \
                 {end}. For a server's own self-signed certificate: {end}; the app then shows the certificate and asks."
            ),
        ));
    }
    Ok(())
}

/// Whether Git leaves the file aside: with Windows' own TLS library it uses the store of Windows, unless
/// `http.schannelUseSSLCAInfo` says otherwise (git-config).
fn schannel_takes_no_file(config: &Config, url: &str) -> Result<bool> {
    let backend = http_settings(config, url, "sslBackend")?.pop().and_then(|found| found.value);
    if !backend.is_some_and(|name| name.eq_ignore_ascii_case(b"schannel")) {
        return Ok(false);
    }
    let mut uses_the_file = false;
    for found in http_settings(config, url, "schannelUseSSLCAInfo")? {
        uses_the_file = found.flag().refused()?;
    }
    Ok(!uses_the_file)
}

/// Whether `value` names the list of the public authorities in one of these installations of Git for Windows. Which folder has
/// it differs with the version and the processor, so any folder inside counts. The file need not be there: the setting can be
/// older than the installation.
fn is_list_of_git(value: &str, roots: &[PathBuf]) -> bool {
    const LIST: &str = "ca-bundle.crt";
    let value = value.replace('\\', "/");
    let Some((folder, name)) = value.rsplit_once('/') else { return false };
    if !name.eq_ignore_ascii_case(LIST) {
        return false;
    }
    roots.iter().any(|root| {
        let folder = match folder.strip_prefix("%(prefix)").filter(|rest| rest.is_empty() || rest.starts_with('/')) {
            Some(rest) => from_prefix(rest).map(|inside| root.join(inside)),
            None => Some(PathBuf::from(folder)),
        };
        folder.is_some_and(|folder| folder.is_absolute() && is_inside(&folder, root))
    })
}

/// `rest` behind `%(prefix)`, the folder of the Git that runs (git-config, "pathname"), seen from the installation. That is one
/// of its folders, and which one is not known here: it gets a name that no folder has. None: `rest` leads out.
fn from_prefix(rest: &str) -> Option<PathBuf> {
    let mut inside = vec!["the folder of the Git that runs"];
    for part in rest.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                inside.pop()?;
            }
            part => inside.push(part),
        }
    }
    Some(inside.iter().collect())
}

/// Whether `folder` is `root` or below it, however it is written: capitals, a link, a short name of Windows (`PROGRA~1`).
fn is_inside(folder: &Path, root: &Path) -> bool {
    let (Some(folder), Some(root)) = (real(folder), real(root)) else { return false };
    let mut parts = folder.components();
    root.components().all(|part| parts.next().is_some_and(|other| part.as_os_str().eq_ignore_ascii_case(other)))
}

/// The folder a path really leads to, as far as it is there. None: what is not there goes back up.
fn real(path: &Path) -> Option<PathBuf> {
    path.ancestors().find_map(|there| {
        let real = std::fs::canonicalize(there).ok()?;
        let rest = path.strip_prefix(there).ok()?;
        Some((!rest.components().any(|part| part == Component::ParentDir)).then(|| real.join(rest)))
    })?
}

#[cfg(test)]
mod tests {
    use super::*;

    const URL: &str = "https://example.com/r.git";

    /// A folder of its own with an installation in `Program Files/Git`, and the engine that finds it.
    struct Installed {
        folder: PathBuf,
        root: PathBuf,
        variables: Vec<(String, String)>,
    }

    impl Installed {
        fn new(name: &str) -> Installed {
            let folder = std::env::temp_dir().join(format!("simplegit-authorities-{name}-{}", std::process::id()));
            let root = folder.join("Program Files").join("Git");
            for inside in ["etc", "ucrt64/etc/ssl/certs"] {
                std::fs::create_dir_all(root.join(inside)).unwrap();
            }
            std::fs::write(root.join("etc/gitconfig"), "").unwrap();
            std::fs::write(root.join("ucrt64/etc/ssl/certs/ca-bundle.crt"), "").unwrap();
            let programs = folder.join("Program Files").display().to_string();
            let nothing = folder.join("nothing").display().to_string();
            let variables = vec![("ProgramFiles".into(), programs), ("LOCALAPPDATA".into(), nothing)];
            Installed { folder, root, variables }
        }

        fn write(&self, text: &str) -> Config {
            let file = self.folder.join("config");
            std::fs::write(&file, text).unwrap();
            Config::open(&file).unwrap()
        }

        /// The message of the refusal, or None.
        fn refusal(&self, text: &str, more: &[(&str, &str)], on_windows: bool) -> Option<String> {
            let mut variables = self.variables.clone();
            variables.extend(more.iter().map(|(name, value)| (name.to_string(), value.to_string())));
            let git = Git::native(variables);
            let roots = git_for_windows_roots_in(&|name| git.variable(name));
            assert_eq!(roots, std::slice::from_ref(&self.root));
            check_as(&git, &self.write(text), URL, &roots, on_windows)
                .map_err(|error| crate::network_refused(&error).unwrap().message.clone())
                .err()
        }
    }

    impl Drop for Installed {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.folder);
        }
    }

    #[test]
    fn the_list_that_comes_with_git_for_windows_is_no_choice_of_the_person() {
        let made = Installed::new("list");
        let root = made.root.to_string_lossy().replace('\\', "/");
        let inside = |rest: &str| format!("{root}/{rest}");
        let outside = made.folder.to_string_lossy().replace('\\', "/");
        let list = "ucrt64/etc/ssl/certs/ca-bundle.crt";
        let mut rows = vec![
            (inside(list), true),
            // (these folders are not there)
            (inside("ucrt64/ssl/certs/ca-bundle.crt"), true),
            (inside("clangarm64/etc/ssl/certs/ca-bundle.crt"), true),
            (inside("mingw64/etc/ssl/certs/ca-bundle.crt"), true),
            (inside("mingw64/ssl/certs/ca-bundle.crt"), true),
            (inside("mingw32/ssl/certs/ca-bundle.crt"), true),
            (inside("usr/ssl/certs/ca-bundle.crt"), true),
            (inside("UCRT64/etc/SSL/certs/CA-bundle.crt"), true),
            (inside(list).replace('/', "\\\\"), true),
            ("%(prefix)/etc/ssl/certs/ca-bundle.crt".to_string(), true),
            ("%(prefix)/../usr/ssl/certs/ca-bundle.crt".to_string(), true),
            (inside("ucrt64/etc/../etc/ssl/certs/ca-bundle.crt"), true),
            // another file of that installation, and other places
            (inside("ucrt64/etc/ssl/certs/company.crt"), false),
            (format!("{root}ty/{list}"), false),
            (format!("{outside}/{list}"), false),
            (format!("{outside}/ca-bundle.crt"), false),
            (inside("../../ca-bundle.crt"), false),
            (inside("not/there/../../../../../ca-bundle.crt"), false),
            ("%(prefix)/../../ca-bundle.crt".to_string(), false),
            ("%(prefix)/../../Other/ca-bundle.crt".to_string(), false),
            ("%(prefix)ish/ca-bundle.crt".to_string(), false),
            ("ca-bundle.crt".to_string(), false),
            (list.to_string(), false),
        ];
        // (an absolute path without its drive is not known here)
        rows.extend(cfg!(windows).then(|| (format!("/{list}"), false)));
        for (value, goes) in &rows {
            for section in ["http", "http \"https://example.com\""] {
                let refusal = made.refusal(&format!("[{section}]\n\tsslCAInfo = \"{value}\"\n"), &[], cfg!(windows));
                assert_eq!(refusal.is_none(), *goes, "{value}: {refusal:?}");
            }
            let variable = value.replace("\\\\", "\\");
            let refusal = made.refusal("", &[("GIT_SSL_CAINFO", variable.as_str())], cfg!(windows));
            assert_eq!(refusal.is_none(), *goes, "GIT_SSL_CAINFO={value}: {refusal:?}");
            // as a folder it says something else
            assert!(made.refusal(&format!("[http]\n\tsslCAPath = \"{value}\"\n"), &[], cfg!(windows)).is_some());
        }
        // the variable comes before the setting
        let (ours, own) = (inside(list), format!("{outside}/own.crt"));
        let setting = |value: &str| format!("[http]\n\tsslCAInfo = {value}\n");
        assert_eq!(made.refusal(&setting(&own), &[("GIT_SSL_CAINFO", ours.as_str())], false), None);
        assert!(made.refusal(&setting(&ours), &[("GIT_SSL_CAINFO", own.as_str())], false).is_some());
        assert_eq!(made.refusal(&setting(&ours), &[("GIT_SSL_CAINFO", "")], false), None);
    }

    /// A short name, a junction or a link leads to the same folder.
    #[cfg(unix)]
    #[test]
    fn a_link_to_the_installation_leads_to_the_same_list() {
        let made = Installed::new("link");
        let link = made.folder.join("PROGRA~1");
        std::os::unix::fs::symlink(made.folder.join("Program Files"), &link).unwrap();
        for (rest, goes) in [("Git/mingw64/ssl/certs", true), ("Other/ssl/certs", false)] {
            let text = format!("[http]\n\tsslCAInfo = {}/{rest}/ca-bundle.crt\n", link.display());
            assert_eq!(made.refusal(&text, &[], true).is_none(), goes, "{rest}");
        }
    }

    /// `http.sslBackend=schannel`: Git uses the store of Windows and leaves the file aside. Elsewhere there is no such library,
    /// and the file counts.
    #[test]
    fn with_the_tls_library_of_windows_the_file_counts_only_when_a_setting_says_so() {
        let made = Installed::new("schannel");
        let file = "[http]\n\tsslCAInfo = /company/ca.pem\n";
        for (more, goes) in [
            ("sslBackend = schannel\n", true),
            ("sslBackend = SChannel\n", true),
            ("sslBackend = schannel\n\tschannelUseSSLCAInfo = false\n", true),
            ("sslBackend = schannel\n\tschannelUseSSLCAInfo = true\n", false),
            ("sslBackend = schannel\n\tschannelUseSSLCAInfo\n", false),
            ("sslBackend = openssl\n", false),
            ("sslBackend = schannel\n[http \"https://example.com\"]\n\tsslBackend = openssl\n", false),
            ("sslBackend = openssl\n[http \"https://example.com\"]\n\tsslBackend = schannel\n", true),
            ("sslBackend = schannel\n\tsslCAPath = /company\n", false),
        ] {
            let text = format!("{file}\t{more}");
            assert_eq!(made.refusal(&text, &[], true).is_none(), goes, "{more}");
            assert!(made.refusal(&text, &[], false).is_some(), "{more}");
            let variable = [("GIT_SSL_CAINFO", "/company/other.pem")];
            assert_eq!(made.refusal(&format!("[http]\n\t{more}"), &variable, true).is_none(), goes, "{more}");
        }
    }

    #[test]
    fn the_refusal_names_the_file_and_where_it_is_set() {
        let made = Installed::new("words");
        let config = made.folder.join("config").to_string_lossy().replace('\\', "/");
        let said = made.refusal("[http]\n\tsslCAInfo = /company/ca.pem\n", &[], true).unwrap();
        assert_eq!(
            said.replace('\\', "/"),
            format!(
                "http.sslCAInfo names a certificate file of its own (/company/ca.pem, set in {config}). Simple Git Desktop checks \
                 servers against the certificates of Windows only. Nothing was sent. For your company's authority: add it to the \
                 certificates of Windows, and remove the setting. For a server's own self-signed certificate: remove the setting; \
                 the app then shows the certificate and asks."
            )
        );
        let said = made.refusal("", &[("GIT_SSL_CAPATH", "/company")], true).unwrap();
        assert_eq!(
            said,
            "GIT_SSL_CAPATH names a folder of certificates of its own (/company). Simple Git Desktop checks servers against the \
             certificates of Windows only. Nothing was sent. For your company's authority: add it to the certificates of Windows, \
             and unset the variable. For a server's own self-signed certificate: unset the variable; the app then shows the \
             certificate and asks."
        );
    }
}
