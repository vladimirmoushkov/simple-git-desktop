//! What the built-in network engine knows about the person's sign-ins: saved HTTPS sign-ins in Git Credential
//! Manager's format (read only), sign-ins given for this session, the servers approved for the Windows account, SSH
//! key passphrases and the certificates the person decided to trust. All of it is per `Git` instance and set through
//! the functions below, never read from a place the person did not name. No credential helper and no Git Credential
//! Manager program is ever started.

use crate::Git;
use anyhow::Result;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// A saved or given sign-in. The secret is a password or a token.
#[derive(Clone, PartialEq, Eq)]
pub struct StoredCredential {
    pub username: String,
    pub secret: String,
}

impl std::fmt::Debug for StoredCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredCredential").field("username", &self.username).field("secret", &"<hidden>").finish()
    }
}

/// A place saved sign-ins are read from. `service` is Git Credential Manager's name for a server: `https://host`, or
/// `https://user@host` for an account that was saved with a user name (GCM's target is `git:` and this). Real stores
/// are read only. Tests give a fake: they never touch the owner's Credential Manager or Keychain.
pub trait CredentialStore: Send + Sync + std::fmt::Debug {
    /// The sign-in saved under `service`, or None. An error is a store that cannot be read.
    fn find(&self, service: &str) -> std::result::Result<Option<StoredCredential>, String>;

    /// Every sign-in whose service starts with `prefix` (for the accounts list).
    fn list(&self, prefix: &str) -> std::result::Result<Vec<(String, StoredCredential)>, String>;
}

/// Git Credential Manager's stores as far as they are read here. Windows: the generic credentials named
/// `git:https://host` in Windows Credential Manager. macOS and Linux: not read yet.
#[derive(Debug, Default)]
pub struct SystemCredentialStore;

impl CredentialStore for SystemCredentialStore {
    fn find(&self, service: &str) -> std::result::Result<Option<StoredCredential>, String> {
        system::find(service)
    }

    fn list(&self, prefix: &str) -> std::result::Result<Vec<(String, StoredCredential)>, String> {
        system::list(prefix)
    }
}

#[cfg(windows)]
mod system {
    use super::StoredCredential;
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::Security::Credentials::{
        CRED_TYPE_GENERIC, CREDENTIALW, CredEnumerateW, CredFree, CredReadW,
    };

    const NOT_FOUND: u32 = 1168; // ERROR_NOT_FOUND

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// # Safety
    /// `text` is null or a NUL-terminated UTF-16 string.
    unsafe fn from_wide(text: *const u16) -> String {
        if text.is_null() {
            return String::new();
        }
        let mut length = 0;
        // SAFETY: the caller promises a terminated string.
        while unsafe { *text.add(length) } != 0 {
            length += 1;
        }
        // SAFETY: `length` code units were just read.
        String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, length) })
    }

    /// GCM writes the secret as UTF-8 bytes; some versions wrote UTF-16. UTF-16 text with ASCII characters has a zero
    /// in every second byte, which no UTF-8 secret has.
    pub(super) fn decode_secret(blob: &[u8]) -> String {
        if blob.len() >= 2 && blob.len().is_multiple_of(2) && blob[1] == 0 {
            let units: Vec<u16> = blob.as_chunks::<2>().0.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
            String::from_utf16_lossy(&units)
        } else {
            String::from_utf8_lossy(blob).into_owned()
        }
    }

    /// # Safety
    /// `credential` points to a CREDENTIALW the system returned.
    unsafe fn read(credential: *const CREDENTIALW) -> (String, StoredCredential) {
        // SAFETY: see above.
        let credential = unsafe { &*credential };
        let blob = if credential.CredentialBlob.is_null() || credential.CredentialBlobSize == 0 {
            &[][..]
        } else {
            // SAFETY: the blob is `CredentialBlobSize` bytes long.
            unsafe { std::slice::from_raw_parts(credential.CredentialBlob, credential.CredentialBlobSize as usize) }
        };
        (
            // SAFETY: both strings are terminated or null.
            unsafe { from_wide(credential.TargetName) },
            StoredCredential { username: unsafe { from_wide(credential.UserName) }, secret: decode_secret(blob) },
        )
    }

    pub(super) fn find(service: &str) -> Result<Option<StoredCredential>, String> {
        let target = wide(&format!("git:{service}"));
        let mut found: *mut CREDENTIALW = std::ptr::null_mut();
        // SAFETY: `target` is terminated; `found` receives a buffer that `CredFree` releases.
        let ok = unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut found) };
        if ok == 0 {
            // SAFETY: plain call.
            let code = unsafe { GetLastError() };
            return if code == NOT_FOUND {
                Ok(None)
            } else {
                Err(format!("Windows Credential Manager could not be read (error {code})"))
            };
        }
        // SAFETY: `found` was returned by CredReadW.
        let (_, credential) = unsafe { read(found) };
        // SAFETY: `found` came from CredReadW.
        unsafe { CredFree(found.cast()) };
        Ok(Some(credential))
    }

    pub(super) fn list(prefix: &str) -> Result<Vec<(String, StoredCredential)>, String> {
        let filter = wide(&format!("git:{prefix}*"));
        let mut count = 0u32;
        let mut found: *mut *mut CREDENTIALW = std::ptr::null_mut();
        // SAFETY: `filter` is terminated; `found` receives an array that `CredFree` releases.
        let ok = unsafe { CredEnumerateW(filter.as_ptr(), 0, &mut count, &mut found) };
        if ok == 0 {
            // SAFETY: plain call.
            let code = unsafe { GetLastError() };
            return if code == NOT_FOUND {
                Ok(Vec::new())
            } else {
                Err(format!("Windows Credential Manager could not be read (error {code})"))
            };
        }
        let mut entries = Vec::new();
        for index in 0..count as usize {
            // SAFETY: `found` holds `count` valid pointers.
            let (target, credential) = unsafe { read(*found.add(index)) };
            if let Some(service) = target.strip_prefix("git:") {
                entries.push((service.to_string(), credential));
            }
        }
        // SAFETY: `found` came from CredEnumerateW.
        unsafe { CredFree(found.cast()) };
        Ok(entries)
    }
}

#[cfg(not(windows))]
mod system {
    use super::StoredCredential;

    const WHY: &str = "saved sign-ins of Git Credential Manager cannot be read on this system yet";

    pub(super) fn find(_service: &str) -> Result<Option<StoredCredential>, String> {
        Err(WHY.to_string())
    }

    pub(super) fn list(_prefix: &str) -> Result<Vec<(String, StoredCredential)>, String> {
        Err(WHY.to_string())
    }
}

/// The part of the per-instance state the engine reads (see `lib.rs`: `Inner::network`).
#[derive(Default)]
pub(crate) struct NetworkSettings {
    approved_hosts: Mutex<BTreeSet<String>>,
    store: Mutex<Option<Arc<dyn CredentialStore>>>,
    session: Mutex<Vec<(String, StoredCredential)>>,
    passphrases: Mutex<HashMap<PathBuf, String>>,
    /// The server certificates the person decided to trust, each for one host and port only.
    trusted_certificates: Mutex<Vec<(String, u16, Vec<u8>)>>,
    /// (connect, read) in milliseconds; None is the default of [`DEFAULT_CONNECT_TIMEOUT`] and [`DEFAULT_READ_TIMEOUT`].
    timeouts: Mutex<Option<(u32, u32)>>,
}

impl std::fmt::Debug for NetworkSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("NetworkSettings")
    }
}

/// The scheme-and-host part of an address, in Git Credential Manager's form, and the user name the address carries.
pub(crate) fn service_of(url: &str) -> Option<(String, Option<String>)> {
    let parsed = crate::transport::Url::parse(url)?;
    if !matches!(parsed.scheme.as_str(), "http" | "https") {
        return None;
    }
    let user = (!parsed.user_info.is_empty()).then(|| parsed.user_info.split(':').next().unwrap_or("").to_string());
    let host = match parsed.port.filter(|port| Some(*port) != parsed.default_port()) {
        Some(port) => format!("{}:{port}", parsed.host),
        None => parsed.host.clone(),
    };
    Some((format!("{}://{host}", parsed.scheme), user))
}

impl NetworkSettings {
    pub(crate) fn is_approved(&self, host: &str) -> bool {
        self.approved_hosts.lock().unwrap().contains(&host.to_ascii_lowercase())
    }

    pub(crate) fn passphrase(&self, key: &Path) -> Option<String> {
        self.passphrases.lock().unwrap().get(key).cloned()
    }

    pub(crate) fn is_certificate_trusted(&self, host: &str, port: u16, der: &[u8]) -> bool {
        let host = host.to_ascii_lowercase();
        self.trusted_certificates
            .lock()
            .unwrap()
            .iter()
            .any(|(h, p, trusted)| *h == host && *p == port && trusted == der)
    }

    fn store(&self) -> Arc<dyn CredentialStore> {
        self.store.lock().unwrap().clone().unwrap_or_else(|| Arc::new(SystemCredentialStore))
    }

    /// The sign-ins to try for `url`, best first: this session's, then the saved ones. A user name in the address, or
    /// asked for by the server, narrows them. Each candidate appears once.
    pub(crate) fn candidates(&self, url: &str, username: Option<&str>) -> Result<Vec<StoredCredential>, String> {
        let Some((service, url_user)) = service_of(url) else { return Ok(Vec::new()) };
        let wanted = username.map(str::to_string).or(url_user);
        let mut found: Vec<StoredCredential> = Vec::new();
        let mut add = |credential: StoredCredential| {
            if wanted.as_ref().is_none_or(|wanted| *wanted == credential.username) && !found.contains(&credential) {
                found.push(credential);
            }
        };
        for (session_service, credential) in self.session.lock().unwrap().iter() {
            if *session_service == service {
                add(credential.clone());
            }
        }
        let store = self.store();
        let mut error = None;
        let mut services = Vec::new();
        if let Some(user) = &wanted
            && let Some((scheme, rest)) = service.split_once("://")
        {
            services.push(format!("{scheme}://{user}@{rest}"));
        }
        services.push(service.clone());
        for name in services {
            match store.find(&name) {
                Ok(Some(credential)) => add(credential),
                Ok(None) => {}
                Err(reason) => error = Some(reason),
            }
        }
        if found.is_empty()
            && let Some(reason) = error
        {
            return Err(reason);
        }
        Ok(found)
    }

    pub(crate) fn accounts(&self, prefix: &str) -> Result<Vec<String>, String> {
        let mut names: Vec<String> = self
            .store()
            .list(prefix)?
            .into_iter()
            .map(|(_, credential)| credential.username)
            .filter(|name| !name.is_empty())
            .collect();
        names.sort();
        names.dedup();
        Ok(names)
    }
}

/// How long a connection may take to be made, and how long a silent server is waited for (per wait, not in total).
pub const DEFAULT_CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
pub const DEFAULT_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

impl Git {
    /// Sets how long the network operations of this `Git` wait to connect and for a server that says nothing (every
    /// wait on its own). libgit2 holds these two numbers once per process: the latest operation's setting is the one
    /// in force while it runs.
    pub fn set_network_timeouts(&self, connect: std::time::Duration, read: std::time::Duration) {
        let millis = |duration: std::time::Duration| duration.as_millis().clamp(1, i32::MAX as u128) as u32;
        *self.network().timeouts.lock().unwrap() = Some((millis(connect), millis(read)));
    }

    /// Puts this `Git`'s timeouts in force for the operation that is starting.
    pub(crate) fn apply_network_timeouts(&self) {
        let (connect, read) = self
            .network()
            .timeouts
            .lock()
            .unwrap()
            .unwrap_or((DEFAULT_CONNECT_TIMEOUT.as_millis() as u32, DEFAULT_READ_TIMEOUT.as_millis() as u32));
        // SAFETY: libgit2 stores two integers; a concurrent connection reads one or the other value, both valid.
        unsafe {
            let _ = git2::opts::set_server_connect_timeout_in_milliseconds(connect as i32);
            let _ = git2::opts::set_server_timeout_in_milliseconds(read as i32);
        }
    }

    pub(crate) fn network(&self) -> &NetworkSettings {
        &self.inner.network
    }

    /// Replaces where saved sign-ins are read from (default: Git Credential Manager's store of the system, read only).
    pub fn set_credential_store(&self, store: Arc<dyn CredentialStore>) {
        *self.network().store.lock().unwrap() = Some(store);
    }

    /// Gives a sign-in for the servers at `url` (`https://host[:port]`) for the life of this `Git`. It is tried before
    /// the saved ones. Nothing is written anywhere.
    pub fn set_session_credential(&self, url: &str, username: &str, secret: &str) {
        let Some((service, _)) = service_of(url) else { return };
        let mut session = self.network().session.lock().unwrap();
        session.retain(|(known, credential)| !(*known == service && credential.username == username));
        session.push((service, StoredCredential { username: username.to_string(), secret: secret.to_string() }));
    }

    /// Forgets every sign-in given with `set_session_credential`.
    pub fn clear_session_credentials(&self) {
        self.network().session.lock().unwrap().clear();
    }

    /// Lets the built-in engine answer a server's NTLM or Negotiate request with the signed-in Windows account, for
    /// this host only. Without it the request fails with a `NeedsSignIn` of reason `WindowsAccountNotApproved`.
    pub fn approve_windows_sign_in(&self, host: &str) {
        self.network().approved_hosts.lock().unwrap().insert(host.trim().to_ascii_lowercase());
    }

    /// The hosts approved for the Windows account, sorted.
    pub fn approved_windows_sign_in_hosts(&self) -> Vec<String> {
        self.network().approved_hosts.lock().unwrap().iter().cloned().collect()
    }

    /// Replaces the whole list of hosts approved for the Windows account (the person's saved choices).
    pub fn set_approved_windows_sign_in_hosts(&self, hosts: impl IntoIterator<Item = String>) {
        *self.network().approved_hosts.lock().unwrap() =
            hosts.into_iter().map(|host| host.trim().to_ascii_lowercase()).collect();
    }

    /// The passphrase of a private key file, for this `Git` only (`None` forgets it).
    pub fn set_ssh_passphrase(&self, key_path: &Path, passphrase: Option<&str>) {
        let mut all = self.network().passphrases.lock().unwrap();
        match passphrase {
            Some(passphrase) => all.insert(key_path.to_path_buf(), passphrase.to_string()),
            None => all.remove(key_path),
        };
    }

    /// Trusts a server certificate (its DER bytes) that the system does not trust, after the person decided so. The
    /// trust holds for that host and port only (take them from the [`crate::UntrustedCertificate`]), for this `Git`
    /// only.
    pub fn trust_certificate(&self, host: &str, port: u16, der: &[u8]) {
        let host = host.to_ascii_lowercase();
        let mut all = self.network().trusted_certificates.lock().unwrap();
        if !all.iter().any(|(h, p, known)| *h == host && *p == port && known == der) {
            all.push((host, port, der.to_vec()));
        }
    }

    /// The names of the accounts saved for GitHub in the sign-in store (Git Credential Manager's `github list`).
    pub fn saved_github_accounts(&self) -> Result<Vec<String>> {
        self.network()
            .accounts("https://github.com")
            .map_err(|reason| crate::process::git_error(format!("Saved sign-ins could not be read: {reason}."), -1))
    }
}
