//! What the built-in network engine knows about the person's sign-ins: saved HTTPS sign-ins in Git Credential
//! Manager's format (read, and written or removed only when the person asks), sign-ins given for this session, the servers approved for the Windows account, SSH
//! key passphrases and the certificates the person decided to trust. All of it is per `Git` instance and set through
//! the functions below, never read from a place the person did not name. No credential helper and no Git Credential
//! Manager program is ever started.

use crate::Git;
use crate::network_certificates::{Accepted, Known, PassedOver, hash_of};
use crate::network_error::{NeedsSignIn, SignInPlace, SignInReason};
use crate::network_policy::percent_decode;
use crate::network_sign_in_scope::{Scope, names_of};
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

    /// The name of every sign-in whose service starts with `prefix`, as (service, user name). No secret is read.
    fn names(&self, prefix: &str) -> std::result::Result<Vec<(String, String)>, String>;

    /// The sign-in saved under `service` for `username`, or None.
    fn read(&self, service: &str, username: &str) -> std::result::Result<Option<StoredCredential>, String>;

    /// Whether this store can be written at all on this system (the dialog offers "Save" only then).
    fn writable(&self) -> bool {
        false
    }

    /// Whether the store is there right now: a Linux desktop without a password store is not an error, the sign-in then
    /// stays with this run only.
    fn available(&self) -> bool {
        true
    }

    /// Saves a sign-in under `service` (the person asked for it). A store that cannot write says why.
    fn save(&self, _service: &str, _credential: &StoredCredential) -> std::result::Result<(), String> {
        Err(READ_ONLY.to_string())
    }

    /// Removes the sign-in saved under `service` for `username` (the person asked for it). Nothing saved is not an error.
    fn erase(&self, _service: &str, _username: &str) -> std::result::Result<(), String> {
        Err(READ_ONLY.to_string())
    }
}

const READ_ONLY: &str = "this sign-in store cannot be written on this system";

/// A saved password or token as text. One that is not text cannot be sent as it is; it is never sent changed, and never
/// shown. (`find` gives this error; `list` leaves such a sign-in out, so that it hides no other one.)
fn secret_text(secret: &[u8]) -> std::result::Result<String, String> {
    std::str::from_utf8(secret).map(String::from).map_err(|_| SECRET_NOT_TEXT.to_string())
}

const SECRET_NOT_TEXT: &str =
    "the saved password or token is not UTF-8 text and was not sent; save the sign-in for this server again";

/// Git Credential Manager's stores as far as they are read here. Windows: the generic credentials named
/// `git:https://host` in Windows Credential Manager. macOS and Linux: not read yet.
#[derive(Debug, Default)]
pub struct SystemCredentialStore;

impl CredentialStore for SystemCredentialStore {
    fn find(&self, service: &str) -> std::result::Result<Option<StoredCredential>, String> {
        system::find(service)
    }

    fn names(&self, prefix: &str) -> std::result::Result<Vec<(String, String)>, String> {
        system::names(prefix)
    }

    fn read(&self, service: &str, username: &str) -> std::result::Result<Option<StoredCredential>, String> {
        system::read(service, username)
    }

    fn writable(&self) -> bool {
        cfg!(any(windows, target_os = "macos", target_os = "linux"))
    }

    fn available(&self) -> bool {
        system::available()
    }

    fn save(&self, service: &str, credential: &StoredCredential) -> std::result::Result<(), String> {
        system::save(service, credential)
    }

    fn erase(&self, service: &str, username: &str) -> std::result::Result<(), String> {
        system::erase(service, username)
    }
}

#[cfg(windows)]
mod system {
    use super::StoredCredential;
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::Security::Credentials::{
        CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredEnumerateW, CredFree, CredReadW,
        CredWriteW,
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
    pub(super) fn decode_secret(blob: &[u8]) -> Result<String, String> {
        if blob.len() >= 2 && blob.len().is_multiple_of(2) && blob[1] == 0 {
            let units: Vec<u16> = blob.as_chunks::<2>().0.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
            String::from_utf16(&units).map_err(|_| super::SECRET_NOT_TEXT.to_string())
        } else {
            super::secret_text(blob)
        }
    }

    /// The target and the user name of a credential: its blob is not looked at.
    ///
    /// # Safety
    /// `credential` points to a CREDENTIALW the system returned.
    unsafe fn name_of(credential: *const CREDENTIALW) -> (String, String) {
        // SAFETY: see above.
        let credential = unsafe { &*credential };
        // SAFETY: both strings are terminated or null.
        unsafe { (from_wide(credential.TargetName), from_wide(credential.UserName)) }
    }

    /// # Safety
    /// `credential` points to a CREDENTIALW the system returned.
    unsafe fn sign_in_of(credential: *const CREDENTIALW) -> Result<StoredCredential, String> {
        // SAFETY: see above.
        let credential = unsafe { &*credential };
        let blob = if credential.CredentialBlob.is_null() || credential.CredentialBlobSize == 0 {
            &[][..]
        } else {
            // SAFETY: the blob is `CredentialBlobSize` bytes long.
            unsafe { std::slice::from_raw_parts(credential.CredentialBlob, credential.CredentialBlobSize as usize) }
        };
        // SAFETY: the string is terminated or null.
        decode_secret(blob)
            .map(|secret| StoredCredential { username: unsafe { from_wide(credential.UserName) }, secret })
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
        let credential = unsafe { sign_in_of(found) };
        // SAFETY: `found` came from CredReadW.
        unsafe { CredFree(found.cast()) };
        credential.map(Some)
    }

    /// Writes the sign-in as Git Credential Manager does: a generic credential named `git:<service>` whose user name is
    /// the account and whose blob is the secret in UTF-8, kept for this computer.
    pub(super) fn save(service: &str, credential: &StoredCredential) -> Result<(), String> {
        let mut target = wide(&format!("git:{service}"));
        let mut user = wide(&credential.username);
        let mut blob = credential.secret.as_bytes().to_vec();
        // SAFETY: an all-zero CREDENTIALW is valid (null pointers, zero sizes); the fields set below point at buffers
        // that outlive the call.
        let mut entry: CREDENTIALW = unsafe { std::mem::zeroed() };
        entry.Type = CRED_TYPE_GENERIC;
        entry.TargetName = target.as_mut_ptr();
        entry.UserName = user.as_mut_ptr();
        entry.CredentialBlobSize = blob.len() as u32;
        entry.CredentialBlob = blob.as_mut_ptr();
        entry.Persist = CRED_PERSIST_LOCAL_MACHINE;
        // SAFETY: `entry` is fully initialised and its buffers are alive.
        let ok = unsafe { CredWriteW(&entry, 0) };
        // the secret does not stay in memory longer than needed
        blob.fill(0);
        if ok == 0 {
            // SAFETY: plain call.
            let code = unsafe { GetLastError() };
            return Err(format!("Windows Credential Manager could not be written (error {code})"));
        }
        Ok(())
    }

    /// Removes the credential `git:<service>` when it belongs to `username` (nothing saved is not an error).
    pub(super) fn erase(service: &str, username: &str) -> Result<(), String> {
        match find(service)? {
            Some(found) if found.username == username => {}
            _ => return Ok(()),
        }
        let target = wide(&format!("git:{service}"));
        // SAFETY: `target` is terminated.
        let ok = unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) };
        if ok == 0 {
            // SAFETY: plain call.
            let code = unsafe { GetLastError() };
            if code != NOT_FOUND {
                return Err(format!("Windows Credential Manager could not be changed (error {code})"));
            }
        }
        Ok(())
    }

    pub(super) fn available() -> bool {
        true
    }

    /// The sign-in `git:<service>` when it belongs to `username`.
    pub(super) fn read(service: &str, username: &str) -> Result<Option<StoredCredential>, String> {
        Ok(find(service)?.filter(|found| found.username == username))
    }

    pub(super) fn names(prefix: &str) -> Result<Vec<(String, String)>, String> {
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
            let (target, username) = unsafe { name_of(*found.add(index)) };
            // (one without a user name is left out, as on the other systems)
            if let Some(service) = target.strip_prefix("git:")
                && !username.is_empty()
            {
                entries.push((service.to_string(), username));
            }
        }
        // SAFETY: `found` came from CredEnumerateW.
        unsafe { CredFree(found.cast()) };
        Ok(entries)
    }
}

#[cfg(target_os = "macos")]
#[path = "credentials_macos.rs"]
mod system;

#[cfg(target_os = "linux")]
#[path = "credentials_linux.rs"]
mod system;

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
mod system {
    use super::StoredCredential;

    const WHY: &str = "saved sign-ins cannot be read or written on this system";

    pub(super) fn available() -> bool {
        false
    }

    pub(super) fn find(_service: &str) -> Result<Option<StoredCredential>, String> {
        Err(WHY.to_string())
    }

    pub(super) fn names(_prefix: &str) -> Result<Vec<(String, String)>, String> {
        Err(WHY.to_string())
    }

    pub(super) fn read(_service: &str, _username: &str) -> Result<Option<StoredCredential>, String> {
        Err(WHY.to_string())
    }

    pub(super) fn save(_service: &str, _credential: &StoredCredential) -> Result<(), String> {
        Err(WHY.to_string())
    }

    pub(super) fn erase(_service: &str, _username: &str) -> Result<(), String> {
        Err(WHY.to_string())
    }
}

/// A question of the ssh program: host and port of the connection, and its words.
type SshAsked = (String, u16, String);

/// A sign-in typed in this session, for every repository of its server.
struct Typed {
    service: String,
    sign_in: StoredCredential,
    /// The key of the repository whose clone asked for it, until that clone has succeeded.
    for_clone: Option<String>,
}

/// A sign-in typed for one repository.
#[derive(Clone)]
pub(crate) struct Chosen {
    sign_in: StoredCredential,
    /// The person wants it for this repository alone.
    pub(crate) only_here: bool,
    /// The repository's address has to name the account: another one would be sent otherwise.
    pub(crate) named: bool,
}

impl Chosen {
    pub(crate) fn username(&self) -> &str {
        &self.sign_in.username
    }
}

/// What some servers take as the password when the user name is the token: such a name is no name for an address.
const NAME_IS_THE_TOKEN: &str = "x-oauth-basic";

/// The part of the per-instance state the engine reads (see `lib.rs`: `Inner::network`).
#[derive(Default)]
pub(crate) struct NetworkSettings {
    approved_hosts: Mutex<BTreeSet<String>>,
    store: Mutex<Option<Arc<dyn CredentialStore>>>,
    session: Mutex<Vec<Typed>>,
    /// Sign-ins typed for one repository, by its key.
    chosen: Mutex<HashMap<String, Chosen>>,
    /// The repositories (by key) whose remote the person set to "HTTPS account" in the app, with the account.
    accounts_set: Mutex<BTreeSet<(String, String)>>,
    /// Sign-ins a server rejected in this session (service, sign-in): they are not sent again, and stay where they are
    /// saved until the person decides to remove or replace them.
    rejected: Mutex<Vec<(String, StoredCredential)>>,
    /// The sign-in last sent to each server (service, sign-in) and not refused since: the one a server accepted, when
    /// the operation went on after it. Only such a sign-in is saved when the person asked to keep it.
    sent: Mutex<Vec<(String, StoredCredential, bool)>>,
    passphrases: Mutex<HashMap<PathBuf, String>>,
    /// Those for signing, only while an operation holds its [`SigningPassphrases`].
    signing: Mutex<HashMap<PathBuf, String>>,
    /// How many hold them.
    signing_holders: Mutex<usize>,
    /// Answers to the ssh program's other questions: the server of the address, its port and the question as it was asked;
    /// the answer and whether it is for one use.
    ssh_answers: Mutex<HashMap<SshAsked, (String, bool)>>,
    /// Host keys the person approved for the ssh program: host, port, key type, fingerprint, as ssh names them.
    ssh_hosts: Mutex<BTreeSet<(String, u16, String, String)>>,
    /// The program that answers ssh's questions: the app itself.
    askpass_helper: Mutex<Option<PathBuf>>,
    pub(crate) askpass_proof: crate::ssh_askpass::Proof,
    /// Asks the person what a signing program wants to know.
    signing_question: Mutex<Option<SigningQuestion>>,
    /// The server certificates the person decided to trust, each for one host and port only.
    trusted_certificates: Mutex<Vec<(String, u16, Vec<u8>)>>,
    /// The same decision restored from the settings of an earlier run: host, port and the certificate's fingerprint.
    trusted_fingerprints: Mutex<Vec<(String, u16, String)>>,
    /// See there.
    passed_over: PassedOver,
    /// (connect, read) in milliseconds; None is the default of [`DEFAULT_CONNECT_TIMEOUT`] and [`DEFAULT_READ_TIMEOUT`].
    timeouts: Mutex<Option<(u32, u32)>>,
    /// See [`Git::set_server_work_limit`].
    work_limit: Mutex<Option<std::time::Duration>>,
}

impl std::fmt::Debug for NetworkSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("NetworkSettings")
    }
}

/// `https://host` or `https://host:8443` in one form (lower case, the default port left out), or None when `text` is
/// anything else: no scheme but http and https, no user information, no path, no empty or odd host, no wrong port.
pub fn normalize_origin(text: &str) -> Option<String> {
    let text = text.trim();
    let (scheme, rest) = text.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    let default_port = match scheme.as_str() {
        "http" => 80,
        "https" => 443,
        _ => return None,
    };
    if rest.is_empty() || rest.contains(|c: char| c.is_whitespace() || c.is_control() || "/@?#\\%".contains(c)) {
        return None;
    }
    let (host, port) = match rest.rsplit_once(':') {
        Some((host, port)) if !host.ends_with(':') && !port.contains(']') => {
            (host, port.parse::<u16>().ok().filter(|port| *port != 0)?)
        }
        _ => (rest, default_port),
    };
    let host = host.to_ascii_lowercase();
    let bare = host.strip_prefix('[').and_then(|inner| inner.strip_suffix(']')).unwrap_or(&host);
    if bare.is_empty() || bare.starts_with('.') || bare.ends_with("..") || bare.contains("..") {
        return None;
    }
    if !bare.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':')) {
        return None;
    }
    Some(if port == default_port { format!("{scheme}://{host}") } else { format!("{scheme}://{host}:{port}") })
}

/// The origin (`https://host[:port]`, in the form the Windows account is approved by) of an HTTP(S) address, or None for
/// any other address.
pub fn origin_of(url: &str) -> Option<String> {
    service_of(url).and_then(|(service, _)| normalize_origin(&service))
}

/// The scheme-and-host part of an address, in Git Credential Manager's form, and the user name the address carries.
pub(crate) fn service_of(url: &str) -> Option<(String, Option<String>)> {
    // (no connection is made with such an address: `one_server::check`; no sign-in belongs to it either)
    if !crate::one_server::names_one_server(url) {
        return None;
    }
    let parsed = crate::transport::Url::parse(url)?;
    if !matches!(parsed.scheme.as_str(), "http" | "https") {
        return None;
    }
    // decoded once, as the stores and the server have it (a name that is not text stays as written)
    let user = (!parsed.user_info.is_empty()).then(|| {
        let written = parsed.user_info.split(':').next().unwrap_or("");
        String::from_utf8(percent_decode(written)).unwrap_or_else(|_| written.to_string())
    });
    let host = match parsed.port.filter(|port| Some(*port) != parsed.default_port()) {
        Some(port) => format!("{}:{port}", parsed.host),
        None => parsed.host.clone(),
    };
    Some((format!("{}://{host}", parsed.scheme), user))
}

/// The names the sign-in of `user` at `service` (`scheme://host[:port]`, or the key of a repository) can be saved under
/// with the account in it: the name as it is and, where that differs, percent-escaped.
fn account_services(service: &str, user: &str) -> Vec<String> {
    let Some((scheme, rest)) = service.split_once("://") else { return Vec::new() };
    let mut names = vec![format!("{scheme}://{user}@{rest}")];
    let escaped = crate::settings::escape_user(user);
    if escaped != user {
        names.push(format!("{scheme}://{escaped}@{rest}"));
    }
    names
}

/// Whether `saved` is, as a whole, `scheme://user@host[:port]` of `service` for the account `user`: nothing may stand
/// before or after.
fn is_account_of(saved: &str, service: &str, user: &str) -> bool {
    let Some((scheme, rest)) = service.split_once("://") else { return false };
    saved
        .strip_prefix(scheme)
        .and_then(|tail| tail.strip_prefix("://"))
        .and_then(|tail| tail.strip_suffix(rest))
        .and_then(|tail| tail.strip_suffix('@'))
        .is_some_and(|written| written == user || percent_decode(written) == user.as_bytes())
}

/// Asks the person a question that keeps a commit from being signed: [`crate::NeedsPassphrase`], or a
/// [`crate::SshQuestion`] (the PIN of a security key). Called on the operation's thread, which waits for it: it returns
/// true when the answer was given to the `Git` ([`Git::set_signing_passphrase`], [`Git::answer_ssh_question_with`]) and
/// the signing program is to start again, and false when there is no answer, which ends the operation as cancelled. It
/// must return when the [`crate::Cancel`], the operation's, is cancelled.
pub type SigningQuestion = Arc<dyn Fn(anyhow::Error, &crate::Cancel) -> bool + Send + Sync>;

/// Ends what was given to sign with: when the last one is dropped, every passphrase for signing is overwritten and
/// forgotten. (Continue of a cherry-pick holds one, and the commit it makes first another.)
pub struct SigningPassphrases(Git);

impl Drop for SigningPassphrases {
    fn drop(&mut self) {
        let mut holders = self.0.network().signing_holders.lock().unwrap();
        *holders -= 1;
        if *holders > 0 {
            return;
        }
        for (_, passphrase) in self.0.network().signing.lock().unwrap().drain() {
            passphrase.into_bytes().fill(0);
        }
    }
}

impl NetworkSettings {
    /// Whether the Windows account was approved for the server `url` names (scheme, host and port).
    pub(crate) fn is_approved(&self, url: &str) -> bool {
        service_of(url)
            .and_then(|(service, _)| normalize_origin(&service))
            .is_some_and(|origin| self.approved_hosts.lock().unwrap().contains(&origin))
    }

    pub(crate) fn signing_passphrase(&self, key: &Path) -> Option<String> {
        self.signing.lock().unwrap().get(key).cloned()
    }

    pub(crate) fn signing_question(&self) -> Option<SigningQuestion> {
        self.signing_question.lock().unwrap().clone()
    }

    pub(crate) fn askpass_helper(&self) -> Option<PathBuf> {
        self.askpass_helper.lock().unwrap().clone()
    }

    pub(crate) fn is_ssh_host_approved(&self, host: &str, port: u16, key_type: &str, fingerprint: &str) -> bool {
        let asked = (host.to_string(), port, key_type.to_string(), fingerprint.to_string());
        self.ssh_hosts.lock().unwrap().contains(&asked)
    }

    pub(crate) fn approve_ssh_host(&self, key: &crate::UnknownHostKey) {
        let approved = (key.host.clone(), key.port, key.key_type.clone(), key.fingerprint.clone());
        self.ssh_hosts.lock().unwrap().insert(approved);
    }

    /// The person's answer to exactly this question; one for a single use is gone with it.
    pub(crate) fn ssh_answer(&self, question: &crate::SshQuestion) -> Option<String> {
        let mut all = self.ssh_answers.lock().unwrap();
        let key = (question.host.clone(), question.port, question.asked.clone());
        match all.get(&key) {
            Some((_, true)) => all.remove(&key).map(|(answer, _)| answer),
            found => found.map(|(answer, _)| answer.clone()),
        }
    }

    pub(crate) fn forget_ssh_answer(&self, question: &crate::SshQuestion) {
        self.forget_ssh_answer_to(&question.host, question.port, &question.asked);
    }

    pub(crate) fn forget_ssh_answer_to(&self, host: &str, port: u16, asked: &str) {
        self.ssh_answers.lock().unwrap().remove(&(host.to_string(), port, asked.to_string()));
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
            || {
                let fingerprint = crate::network_ssh::fingerprint(der);
                self.trusted_fingerprints
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|(h, p, known)| *h == host && *p == port && *known == fingerprint)
            }
    }

    /// What [`Self::is_certificate_trusted`] goes by, for an operation that begins now with an address of this port.
    pub(crate) fn known_certificates(&self, port: u16) -> Known {
        let one = |host: &String, hash| Accepted { host: host.clone(), port, hash };
        let trusted = self.trusted_certificates.lock().unwrap();
        let mut all: Vec<Accepted> =
            trusted.iter().filter(|(_, p, _)| *p == port).map(|(host, _, der)| one(host, hash_of(der))).collect();
        drop(trusted);
        let restored = self.trusted_fingerprints.lock().unwrap();
        let restored = restored.iter().filter(|(_, p, _)| *p == port);
        all.extend(restored.filter_map(|(host, _, text)| Some(one(host, crate::network_ssh::hash_in(text)?))));
        Known::new(port, all, self.passed_over.clone())
    }

    /// Notes whether the person set the remote of the repository `scope` to the account `user` in the app.
    pub(crate) fn note_account(&self, scope: &Scope, user: Option<String>, is_set: bool) {
        let Some((key, user)) = scope.keys.first().cloned().zip(user) else { return };
        let mut all = self.accounts_set.lock().unwrap();
        if is_set {
            all.insert((key, user))
        } else {
            all.remove(&(key, user))
        };
    }

    /// Whether no saved sign-in may be used for `url`, and none saved or removed, because the Git settings switch the
    /// credential helpers off. What the person told this app about the one repository counts more: that it is kept apart, or
    /// that its remote signs in with the account the address names. Then only that sign-in is used. Fails for settings that
    /// Git can't read.
    pub(crate) fn is_store_off(&self, scope: &Scope, url: &str, username: Option<&str>) -> Result<bool> {
        if !scope.are_helpers_off(url, username)? {
            return Ok(false);
        }
        let here = scope.at(url);
        let user = username.map(str::to_string).or_else(|| service_of(url)?.1);
        let set = here.keys.iter().zip(user).any(|(key, user)| {
            let all = self.accounts_set.lock().unwrap();
            // (sent on from http to https, it is still the same remote)
            all.iter().any(|(known, account)| *account == user && names_of(known).contains(key))
        });
        Ok(!here.exclusive && !set)
    }

    /// Where the answer to a question about `url` is kept, outside a clone.
    pub(crate) fn place_in(&self, scope: &Scope, url: &str, username: Option<&str>, clone: bool) -> SignInPlace {
        if self.is_store_off(scope, url, username).unwrap_or(true)
            && let Some(repository) = scope.key_in_memory(url)
        {
            return SignInPlace::NotSaved { repository, clone };
        }
        let here = scope.at(url);
        match here.keys.into_iter().next() {
            Some(repository) if here.exclusive => SignInPlace::Repository { repository },
            _ => SignInPlace::Server,
        }
    }

    /// Whether `credential` is what the store holds for the server of `url` (under either name it is saved by), or, for a
    /// repository kept apart, under one of its keys.
    pub(crate) fn is_saved_in(
        &self,
        scope: &Scope,
        url: &str,
        username: Option<&str>,
        credential: &StoredCredential,
    ) -> bool {
        let Some((service, _)) = service_of(url) else { return false };
        if self.is_store_off(scope, url, username).unwrap_or(true) {
            return false;
        }
        let store = self.store();
        let scope = scope.at(url);
        let bases = if scope.exclusive { scope.keys } else { vec![service] };
        bases.iter().any(|base| {
            let mut names = account_services(base, &credential.username);
            names.push(base.clone());
            names.iter().any(|name| matches!(store.find(name), Ok(Some(found)) if found == *credential))
        })
    }

    /// Whether there is a store that a sign-in can be saved in.
    pub(crate) fn has_a_store(&self) -> bool {
        let store = self.store();
        store.writable() && store.available()
    }

    /// Removes what is saved and what is in memory under `key`, the key of one repository: for `account`, or, where that is
    /// empty, for every account but `but`.
    pub(crate) fn erase_at(&self, key: &str, account: &str, but: &[String]) -> Result<(), String> {
        let store = self.store();
        for key in names_of(key) {
            let mut accounts = match account {
                "" => self.accounts(&key)?,
                account => vec![account.to_string()],
            };
            accounts.retain(|user| !but.contains(user));
            for user in &accounts {
                let mut targets = account_services(&key, user);
                targets.push(key.clone());
                for target in targets {
                    store.erase(&target, user)?;
                }
            }
            let goes = |user: &str| (account.is_empty() || user == account) && !but.iter().any(|kept| kept == user);
            self.chosen.lock().unwrap().retain(|known, chosen| *known != key || !goes(chosen.username()));
        }
        Ok(())
    }

    fn store(&self) -> Arc<dyn CredentialStore> {
        self.store.lock().unwrap().clone().unwrap_or_else(|| Arc::new(SystemCredentialStore))
    }

    /// The sign-ins to try for `url`, best first: this session's, then the saved ones. A user name in the address, or
    /// asked for by the server, narrows them. Each candidate appears once.
    #[cfg(test)]
    pub(crate) fn candidates(&self, url: &str, username: Option<&str>) -> Result<Vec<StoredCredential>, String> {
        self.candidates_in(&Scope::default(), url, username)
    }

    /// The same for a repository with the scope `scope`: what was typed for it is tried alone, and its preferred account
    /// comes first.
    pub(crate) fn candidates_in(
        &self,
        scope: &Scope,
        url: &str,
        username: Option<&str>,
    ) -> Result<Vec<StoredCredential>, String> {
        let Some((service, url_user)) = service_of(url) else { return Ok(Vec::new()) };
        let wanted = username.map(str::to_string).or(url_user);
        let is_off = self.is_store_off(scope, url, wanted.as_deref()).map_err(|error| format!("{error:#}"))?;
        let in_memory = is_off.then(|| scope.key_in_memory(url)).flatten();
        let mut scope = scope.at(url);
        if let Some(key) = in_memory {
            scope.keys = vec![key];
        }
        let mut found: Vec<StoredCredential> = Vec::new();
        let rejected: Vec<StoredCredential> = self
            .rejected
            .lock()
            .unwrap()
            .iter()
            .filter(|(known, _)| *known == service)
            .map(|(_, c)| c.clone())
            .collect();
        let typed = {
            let chosen = self.chosen.lock().unwrap();
            let fits = |user: &str| wanted.as_ref().is_none_or(|wanted| wanted == user);
            let found = scope.keys.iter().find_map(|key| chosen.get(key).filter(|chosen| fits(chosen.username())));
            found.map(|chosen| chosen.sign_in.clone())
        };
        let wanted = match typed {
            // What was typed for this repository is tried alone.
            Some(typed) if !rejected.contains(&typed) => return Ok(vec![typed]),
            // Refused, it is not made up for by another account: the person chose this one.
            Some(typed) => Some(typed.username),
            None => wanted,
        };
        if is_off {
            return Ok(Vec::new());
        }
        let mut add = |credential: StoredCredential| {
            if wanted.as_ref().is_none_or(|wanted| *wanted == credential.username)
                && !found.contains(&credential)
                && !rejected.contains(&credential)
            {
                found.push(credential);
            }
        };
        // A repository that is kept apart has its own entries and no others: neither the server's nor this session's.
        let bases = if scope.exclusive {
            scope.keys
        } else {
            for typed in self.session.lock().unwrap().iter().filter(|typed| typed.service == service) {
                add(typed.sign_in.clone());
            }
            vec![service]
        };
        let store = self.store();
        let mut error = None;
        for base in bases {
            let mut services = wanted.as_deref().map(|user| account_services(&base, user)).unwrap_or_default();
            services.push(base.clone());
            for name in services {
                match store.find(&name) {
                    Ok(Some(credential)) => add(credential),
                    Ok(None) => {}
                    Err(reason) => error = Some(reason),
                }
            }
            // no account named: the ones saved with their user name (`https://user@host`) are candidates too
            if wanted.is_none()
                && let Some((scheme, _)) = base.split_once("://")
                && let Ok(all) = store.names(&format!("{scheme}://"))
            {
                // by the names first: only the secrets of these entries are read
                for (saved, username) in all {
                    if !is_account_of(&saved, &base, &username) {
                        continue;
                    }
                    match store.read(&saved, &username) {
                        Ok(Some(credential)) => add(credential),
                        Ok(None) => {}
                        // one that can't be read, or that the person does not allow, hides no other one
                        Err(reason) => {
                            error.get_or_insert(reason);
                        }
                    }
                }
            }
        }
        if found.is_empty()
            && let Some(reason) = error
        {
            return Err(reason);
        }
        if let Some(preferred) = &scope.preferred {
            found.sort_by_key(|credential| credential.username != *preferred);
        }
        Ok(found)
    }

    /// What was typed for the repository `key`.
    pub(crate) fn chosen_for(&self, key: &str) -> Option<Chosen> {
        let chosen = self.chosen.lock().unwrap();
        names_of(key).iter().find_map(|key| chosen.get(key).cloned())
    }

    /// Whether another account than `user` is known for the server `service`: saved, or typed in this session.
    fn knows_another(&self, service: &str, user: &str) -> bool {
        let typed = |typed: &Typed| typed.service == service && typed.sign_in.username != user;
        self.session.lock().unwrap().iter().any(typed)
            || self.accounts(service).is_ok_and(|names| names.iter().any(|name| name != user))
    }

    /// `credential` was sent to the server of `url`: it counts as accepted until the server refuses it.
    pub(crate) fn note_sent(&self, url: &str, credential: &StoredCredential) {
        let Some((service, _)) = service_of(url) else { return };
        let mut sent = self.sent.lock().unwrap();
        sent.retain(|(known, ..)| *known != service);
        sent.push((service, credential.clone(), false));
    }

    /// The server refused `credential`: it was not accepted.
    pub(crate) fn forget_sent(&self, url: &str, credential: &StoredCredential) {
        let Some((service, _)) = service_of(url) else { return };
        self.sent.lock().unwrap().retain(|(known, c, _)| !(*known == service && c == credential));
    }

    /// The server answered a request that carried the sign-in sent last to `url` with a success: data came back (or went
    /// out) after it. Only then does the sign-in count as accepted when the operation fails for another reason.
    pub(crate) fn confirm_sent(&self, url: &str) {
        let Some((service, _)) = service_of(url) else { return };
        for entry in self.sent.lock().unwrap().iter_mut().filter(|(known, ..)| *known == service) {
            entry.2 = true;
        }
    }

    /// Whether `credential` is the one sent last to the server of `url`, not refused since, and answered with a success
    /// (`confirm_sent`), or the whole operation succeeded (`operation_succeeded`). A 403, a 500 or a lost connection after
    /// the sign-in is no acceptance: Git saves only after an HTTP 200.
    pub(crate) fn was_accepted(&self, url: &str, credential: &StoredCredential, operation_succeeded: bool) -> bool {
        let Some((service, _)) = service_of(url) else { return false };
        self.sent
            .lock()
            .unwrap()
            .iter()
            .any(|(known, c, confirmed)| *known == service && c == credential && (*confirmed || operation_succeeded))
    }

    /// A server answered `credential` (sent for `url`) with a refusal: it is not offered again in this session.
    pub(crate) fn mark_rejected(&self, url: &str, credential: &StoredCredential) {
        let Some((service, _)) = service_of(url) else { return };
        self.forget_sent(url, credential);
        let mut rejected = self.rejected.lock().unwrap();
        if !rejected.iter().any(|(known, c)| *known == service && c == credential) {
            rejected.push((service, credential.clone()));
        }
    }

    /// The names of the accounts saved for the server `service` (`scheme://host[:port]`). No secret is read.
    pub(crate) fn accounts(&self, service: &str) -> Result<Vec<String>, String> {
        let Some((scheme, _)) = service.split_once("://") else { return Ok(Vec::new()) };
        let mut names: Vec<String> = self
            .store()
            .names(&format!("{scheme}://"))?
            .into_iter()
            .filter(|(saved, username)| saved == service || is_account_of(saved, service, username))
            .map(|(_, username)| username)
            .filter(|name| !name.is_empty())
            .collect();
        names.sort();
        names.dedup();
        Ok(names)
    }
}

/// The question follows a 404 or a 403: the sign-in that was sent is good, but does not open this repository.
fn is_about_another_account(need: &NeedsSignIn) -> bool {
    matches!(need.reason, SignInReason::NotShown | SignInReason::NotAllowed)
}

/// What became of a sign-in the person asked to keep.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveOutcome {
    Saved,
    /// There is no password store at the moment (a Linux desktop without one): the sign-in stays until the app closes.
    KeptForSession,
    /// The operation did not finish, and this sign-in is saved only after one that did.
    NotFinished,
    /// The person did not ask to keep it.
    NotAsked,
    /// The server did not accept this sign-in in the operation (another one got in, or none was needed): nothing saved.
    NotAccepted,
}

/// How long a connection may take to be made, and how long a silent server is waited for (per wait, not in total; not
/// while it works, see [`Git::set_server_work_limit`]).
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

    /// Sets how long a server may be silent while it counts the objects of a fetch or checks a pack that was pushed (None,
    /// the default: as long as it takes, as with Git; see `network_wait`).
    pub fn set_server_work_limit(&self, limit: Option<std::time::Duration>) {
        *self.network().work_limit.lock().unwrap() = limit;
    }

    pub(crate) fn server_work_limit(&self) -> Option<std::time::Duration> {
        *self.network().work_limit.lock().unwrap()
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

    /// How long a connection may take to be made.
    pub(crate) fn network_connect_timeout(&self) -> std::time::Duration {
        let set = *self.network().timeouts.lock().unwrap();
        set.map_or(DEFAULT_CONNECT_TIMEOUT, |(connect, _)| std::time::Duration::from_millis(connect.into()))
    }

    /// How long a server may say nothing.
    pub(crate) fn network_read_timeout(&self) -> std::time::Duration {
        let set = *self.network().timeouts.lock().unwrap();
        set.map_or(DEFAULT_READ_TIMEOUT, |(_, read)| std::time::Duration::from_millis(read.into()))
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
        self.type_in(url, username, secret, None);
    }

    fn type_in(&self, url: &str, username: &str, secret: &str, for_clone: Option<String>) {
        let Some((service, _)) = service_of(url) else { return };
        let mut session = self.network().session.lock().unwrap();
        session.retain(|typed| !(typed.service == service && typed.sign_in.username == username));
        let given = StoredCredential { username: username.to_string(), secret: secret.to_string() };
        // A password the person types again is theirs to send once more, even if it was refused before; the other
        // refused sign-ins stay refused.
        self.network()
            .rejected
            .lock()
            .unwrap()
            .retain(|(known, credential)| !(*known == service && *credential == given));
        session.push(Typed { service, sign_in: given, for_clone });
    }

    /// Takes the person's answer to the question `need`. It is kept in memory: for the server, as
    /// [`Git::set_session_credential`] keeps it, or for the one repository. The latter where the person wants it for that one
    /// alone (`only_here`), where another account is known for the server, so that it is not sent in its place, and after a
    /// 404 or a 403: nobody knows yet whether this one opens more. `finish_chosen_sign_in` saves it.
    pub fn choose_sign_in(&self, need: &NeedsSignIn, username: &str, secret: &str, only_here: bool) {
        let Some((service, _)) = service_of(&need.url) else { return };
        let network = self.network();
        let key = need.place.repository();
        let after_a_status = is_about_another_account(need);
        // The sign-in that got the 404 or 403 stays, good as it is for other repositories, unless it was typed for this very
        // clone: then it has opened nothing.
        if after_a_status && key.is_some() {
            let goes = |typed: &Typed| {
                typed.service == service
                    && typed.for_clone.as_deref() == key
                    && Some(&typed.sign_in.username) == need.username.as_ref()
            };
            network.session.lock().unwrap().retain(|typed| !goes(typed));
        }
        let Some(key) = key else {
            // (what the server has refused since it was typed for a repository makes room)
            let refused = network.rejected.lock().unwrap().clone();
            let is_refused = |sign_in: &StoredCredential| refused.contains(&(service.clone(), sign_in.clone()));
            network.chosen.lock().unwrap().retain(|_, chosen| !is_refused(&chosen.sign_in));
            return self.set_session_credential(&need.url, username, secret);
        };
        let is_off = matches!(need.place, SignInPlace::NotSaved { .. });
        let only_here = only_here && !is_off;
        let others = !is_off && !need.username_locked && network.knows_another(&service, username);
        if !(only_here || others || after_a_status || is_off || matches!(need.place, SignInPlace::Repository { .. })) {
            network.chosen.lock().unwrap().remove(key);
            return self.type_in(&need.url, username, secret, Some(key.to_string()));
        }
        let sign_in = StoredCredential { username: username.to_string(), secret: secret.to_string() };
        network.rejected.lock().unwrap().retain(|(known, c)| !(*known == service && *c == sign_in));
        let named = (only_here || others) && secret != NAME_IS_THE_TOKEN;
        network.chosen.lock().unwrap().insert(key.to_string(), Chosen { sign_in, only_here, named });
    }

    /// Ends the answer that `choose_sign_in` took, after the operation: saves it when the person asked for that (`save`)
    /// and the server accepted it, and forgets what a clone that did not succeed was given for its repository. An answer to a
    /// 404 or a 403 is saved only when the operation succeeded.
    pub fn finish_chosen_sign_in(
        &self,
        need: &NeedsSignIn,
        username: &str,
        save: bool,
        succeeded: bool,
    ) -> Result<SaveOutcome> {
        let network = self.network();
        let key = need.place.repository();
        let in_a_clone = matches!(need.place, SignInPlace::Choice { .. } | SignInPlace::NotSaved { clone: true, .. })
            || is_about_another_account(need);
        let chosen = key.and_then(|key| {
            let chosen = network.chosen.lock().unwrap();
            chosen.get(key).filter(|chosen| chosen.username() == username).cloned()
        });
        let (Some(key), Some(chosen)) = (key, chosen) else {
            if succeeded {
                let mut session = network.session.lock().unwrap();
                session.iter_mut().filter(|typed| typed.for_clone.as_deref() == key).for_each(|t| t.for_clone = None);
            }
            return match (save, succeeded) {
                (false, _) => Ok(SaveOutcome::NotAsked),
                (true, false) if is_about_another_account(need) => Ok(SaveOutcome::NotFinished),
                // (a clone that ended early says nothing about the sign-in)
                (true, false) if in_a_clone => Ok(match self.save_session_sign_in(&need.url, username, false)? {
                    SaveOutcome::NotAccepted => SaveOutcome::NotFinished,
                    outcome => outcome,
                }),
                (true, _) => self.save_session_sign_in(&need.url, username, succeeded),
            };
        };
        if !succeeded && in_a_clone {
            network.chosen.lock().unwrap().remove(key);
            return Ok(if save { SaveOutcome::NotFinished } else { SaveOutcome::NotAsked });
        }
        // (switched off in the Git settings, nothing is saved whatever was answered)
        if !save || matches!(need.place, SignInPlace::NotSaved { .. }) {
            return Ok(SaveOutcome::NotAsked);
        }
        let Chosen { sign_in, only_here, .. } = chosen;
        if !network.was_accepted(&need.url, &sign_in, succeeded) {
            return Ok(SaveOutcome::NotAccepted);
        }
        if !network.store().available() {
            return Ok(SaveOutcome::KeptForSession);
        }
        if only_here || matches!(need.place, SignInPlace::Repository { .. }) {
            self.save_at(key, &need.url, &sign_in.username, &sign_in.secret)?;
        } else {
            self.save_sign_in(&need.url, &sign_in.username, &sign_in.secret)?;
        }
        network.chosen.lock().unwrap().remove(key);
        Ok(SaveOutcome::Saved)
    }

    /// Forgets every sign-in given with `set_session_credential`.
    pub fn clear_session_credentials(&self) {
        self.network().session.lock().unwrap().clear();
        self.network().chosen.lock().unwrap().clear();
    }

    /// Lets the built-in engine answer a server's NTLM or Negotiate request with the signed-in Windows account, for
    /// this origin only: `https://host` or `https://host:8443` (scheme, host and port; the default port is not
    /// written). Without it the request fails with a `NeedsSignIn` of reason `WindowsAccountNotApproved`. Returns false
    /// and approves nothing when `origin` is not of that form.
    pub fn approve_windows_sign_in(&self, origin: &str) -> bool {
        let Some(origin) = normalize_origin(origin) else { return false };
        self.network().approved_hosts.lock().unwrap().insert(origin);
        true
    }

    /// Takes the approval of `origin` back at once (the person removed it in Settings).
    pub fn forget_windows_sign_in(&self, origin: &str) {
        if let Some(origin) = normalize_origin(origin) {
            self.network().approved_hosts.lock().unwrap().remove(&origin);
        }
    }

    /// The origins approved for the Windows account, sorted.
    pub fn approved_windows_sign_ins(&self) -> Vec<String> {
        self.network().approved_hosts.lock().unwrap().iter().cloned().collect()
    }

    /// Replaces the whole list of approved origins (the person's saved choices). An entry that is not an origin (a bare
    /// host name from a hand-edited file, a path, anything else) is ignored.
    pub fn set_approved_windows_sign_ins(&self, origins: impl IntoIterator<Item = String>) {
        *self.network().approved_hosts.lock().unwrap() =
            origins.into_iter().filter_map(|origin| normalize_origin(&origin)).collect();
    }

    /// Takes back the trust in the certificate of `host`:`port` (given with `trust_certificate` or restored from the
    /// settings), at once.
    pub fn forget_trusted_certificate(&self, host: &str, port: u16) {
        let host = host.trim().to_ascii_lowercase();
        self.network().trusted_certificates.lock().unwrap().retain(|(h, p, _)| !(*h == host && *p == port));
        self.network().trusted_fingerprints.lock().unwrap().retain(|(h, p, _)| !(*h == host && *p == port));
    }

    /// Replaces every restored trust (`trust_certificate_fingerprint`) with exactly these (host, port, fingerprint):
    /// what the person kept in Settings. A row that is not well formed is ignored. Certificates trusted in this run
    /// (`trust_certificate`) stay.
    pub fn set_trusted_certificate_fingerprints(&self, rows: impl IntoIterator<Item = (String, u16, String)>) {
        self.network().trusted_fingerprints.lock().unwrap().clear();
        for (host, port, fingerprint) in rows {
            self.trust_certificate_fingerprint(&host, port, &fingerprint);
        }
    }

    /// The passphrase of a private key file, for this `Git` only (`None` forgets it).
    pub fn set_ssh_passphrase(&self, key_path: &Path, passphrase: Option<&str>) {
        let mut all = self.network().passphrases.lock().unwrap();
        match passphrase {
            Some(passphrase) => all.insert(key_path.to_path_buf(), passphrase.to_string()),
            None => all.remove(key_path),
        };
    }

    /// Gives the passphrase of a key that signs, after [`crate::NeedsPassphrase`] with that purpose; None forgets it. It
    /// lives until the operation's [`SigningPassphrases`] is dropped.
    pub fn set_signing_passphrase(&self, key_path: &Path, passphrase: Option<&str>) {
        let mut all = self.network().signing.lock().unwrap();
        if let Some(old) = all.remove(key_path) {
            old.into_bytes().fill(0);
        }
        if let Some(passphrase) = passphrase {
            all.insert(key_path.to_path_buf(), passphrase.to_string());
        }
    }

    /// Held by an operation that signs, from before its first run until it has ended, the runs after a question included.
    pub fn signing_passphrases(&self) -> SigningPassphrases {
        *self.network().signing_holders.lock().unwrap() += 1;
        SigningPassphrases(self.clone())
    }

    /// How the person is asked while a commit is being signed. Without it a signing program is kept from asking through the
    /// app. (It is kept as long as this `Git`: it must not hold one itself.)
    pub fn set_signing_question(&self, ask: SigningQuestion) {
        *self.network().signing_question.lock().unwrap() = Some(ask);
    }

    /// The program that passes the questions of the person's ssh program on to this process (`SSH_ASKPASS`): one whose
    /// `main` calls [`crate::answer_ssh_question`] first. Without one, or when it does not start, the ssh program is kept from asking.
    pub fn set_ssh_question_helper(&self, program: &Path) {
        *self.network().askpass_helper.lock().unwrap() = Some(program.to_path_buf());
    }

    /// Answers a question of the person's ssh program, for this `Git` only. A password is kept until the server refuses
    /// it; any other answer is used once.
    pub fn answer_ssh_question_with(&self, question: &crate::SshQuestion, answer: &str) {
        let once = !matches!(question.kind, crate::SshQuestionKind::Password { .. });
        let key = (question.host.clone(), question.port, question.asked.clone());
        self.network().ssh_answers.lock().unwrap().insert(key, (answer.to_string(), once));
    }

    /// Trusts a server certificate (its DER bytes) that the system does not trust, after the person decided so. The
    /// trust holds for that host and port only (take them from the [`crate::UntrustedCertificate`]), for this `Git`
    /// only.
    pub fn trust_certificate(&self, host: &str, port: u16, der: &[u8]) {
        let host = host.to_ascii_lowercase();
        self.network().passed_over.lock().unwrap().retain(|one| !(one.host == host && one.port == port));
        // One certificate per host and port, as the settings keep it: trusting another one replaces the earlier one.
        self.network().trusted_fingerprints.lock().unwrap().retain(|(h, p, _)| !(*h == host && *p == port));
        let mut all = self.network().trusted_certificates.lock().unwrap();
        all.retain(|(h, p, known)| !(*h == host && *p == port) || known == der);
        if !all.iter().any(|(h, p, known)| *h == host && *p == port && known == der) {
            all.push((host, port, der.to_vec()));
        }
    }

    /// The sign-ins a server rejected in this session, as (service, account): they are not sent again, and are still
    /// saved wherever they were found. Offer the person to replace them (`save_sign_in`) or remove them
    /// (`forget_saved_sign_in`); `forget_rejection` lets this `Git` try one again.
    pub fn rejected_sign_ins(&self) -> Vec<(String, String)> {
        self.network()
            .rejected
            .lock()
            .unwrap()
            .iter()
            .map(|(service, c)| (service.clone(), c.username.clone()))
            .collect()
    }

    /// Lets this `Git` offer a rejected sign-in of `username` at `url` again (nothing is saved or removed).
    pub fn forget_rejection(&self, url: &str, username: &str) {
        if let Some((service, _)) = service_of(url) {
            self.network().rejected.lock().unwrap().retain(|(known, c)| !(*known == service && c.username == username));
        }
    }

    /// Saves a sign-in for the servers at `url` in the sign-in store (Windows Credential Manager, in Git Credential
    /// Manager's format), because the person asked. Replaces what was saved for that account; the rejection of an
    /// earlier password for it is forgotten. Other systems have no writable store yet and say so.
    pub fn save_sign_in(&self, url: &str, username: &str, secret: &str) -> Result<()> {
        let Some((service, _)) = service_of(url) else {
            return Err(crate::cancel::invalid_argument("Only http and https addresses have saved sign-ins."));
        };
        self.save_at(&service, url, username, secret)
    }

    /// Saves under `base`: the server, or the key of one repository.
    fn save_at(&self, base: &str, url: &str, username: &str, secret: &str) -> Result<()> {
        if username.trim().is_empty() {
            return Err(crate::cancel::invalid_argument("A saved sign-in needs a user name."));
        }
        let named = match base.split_once("://") {
            Some((scheme, rest)) => format!("{scheme}://{username}@{rest}"),
            None => base.to_string(),
        };
        // An account saved under the plain name (as Git Credential Manager does) is replaced where it is; a new one is
        // saved under the name with the account, which never overwrites another account's sign-in.
        let store = self.network().store();
        let target = match store.find(base) {
            Ok(Some(existing)) if existing.username == username => base.to_string(),
            _ => named,
        };
        self.network()
            .store()
            .save(&target, &StoredCredential { username: username.to_string(), secret: secret.to_string() })
            .map_err(|reason| crate::errors::git_error(format!("The sign-in could not be saved: {reason}."), -1))?;
        self.forget_rejection(url, username);
        Ok(())
    }

    /// Removes the sign-in saved for `username` at `url` from the sign-in store, because the person asked.
    pub fn forget_saved_sign_in(&self, url: &str, username: &str) -> Result<()> {
        let Some((service, _)) = service_of(url) else {
            return Err(crate::cancel::invalid_argument("Only http and https addresses have saved sign-ins."));
        };
        let store = self.network().store();
        let mut targets = account_services(&service, username);
        targets.push(service);
        for target in targets {
            store.erase(&target, username).map_err(|reason| {
                crate::errors::git_error(format!("The sign-in could not be removed: {reason}."), -1)
            })?;
        }
        self.forget_rejection(url, username);
        Ok(())
    }

    /// Trusts the certificate with this fingerprint (`SHA256:` and the unpadded base64 of its SHA-256, as
    /// [`crate::UntrustedCertificate::fingerprint`] shows it) for `host` and `port`, as an earlier run's decision that
    /// the settings kept. Returns false, and trusts nothing, when `fingerprint` or `port` is not well formed.
    pub fn trust_certificate_fingerprint(&self, host: &str, port: u16, fingerprint: &str) -> bool {
        let host = host.trim().to_ascii_lowercase();
        let digest = fingerprint.strip_prefix("SHA256:").unwrap_or("");
        let well_formed =
            digest.len() == 43 && digest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/');
        if host.is_empty() || port == 0 || !well_formed {
            return false;
        }
        let mut all = self.network().trusted_fingerprints.lock().unwrap();
        all.retain(|(h, p, _)| !(*h == host && *p == port));
        all.push((host, port, fingerprint.to_string()));
        true
    }

    /// Whether the sign-in store of this system can be written (the dialog offers "Save" only then).
    pub fn can_save_sign_ins(&self) -> bool {
        self.network().store().writable()
    }

    /// Saves the sign-in the person gave for this session (`set_session_credential`) in the sign-in store. The flow
    /// calls it when the operation ended after the server was given that sign-in; it is saved only if the server did
    /// not refuse it and answered a request that carried it with a success (or `operation_succeeded`) ([`SaveOutcome::NotAccepted`] otherwise). A system with no password store at the moment keeps the
    /// sign-in for this run only: that is [`SaveOutcome::KeptForSession`], not an error.
    pub fn save_session_sign_in(&self, url: &str, username: &str, operation_succeeded: bool) -> Result<SaveOutcome> {
        let Some((service, _)) = service_of(url) else {
            return Err(crate::cancel::invalid_argument("Only http and https addresses have saved sign-ins."));
        };
        let credential = self
            .network()
            .session
            .lock()
            .unwrap()
            .iter()
            .find(|typed| typed.service == service && typed.sign_in.username == username)
            .map(|typed| typed.sign_in.clone());
        let Some(credential) = credential else {
            return Err(crate::cancel::invalid_argument("There is no sign-in of this session to save."));
        };
        if !self.network().was_accepted(url, &credential, operation_succeeded) {
            return Ok(SaveOutcome::NotAccepted);
        }
        if !self.network().store().available() {
            return Ok(SaveOutcome::KeptForSession);
        }
        self.save_sign_in(url, &credential.username, &credential.secret)?;
        Ok(SaveOutcome::Saved)
    }

    /// The names of the accounts saved for GitHub in the sign-in store (Git Credential Manager's `github list`).
    pub fn saved_github_accounts(&self) -> Result<Vec<String>> {
        self.network()
            .accounts("https://github.com")
            .map_err(|reason| crate::errors::git_error(format!("Saved sign-ins could not be read: {reason}."), -1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_secret_that_is_not_text_is_an_error_that_does_not_show_it() {
        assert_eq!(secret_text("p\u{e4}ss".as_bytes()), Ok("p\u{e4}ss".to_string()));
        let error = secret_text(b"hidden-\xe4").unwrap_err();
        assert!(!error.contains("hidden") && !error.contains(char::REPLACEMENT_CHARACTER), "{error}");
        #[cfg(windows)]
        {
            assert_eq!(system::decode_secret(b"a\0b\0"), Ok("ab".to_string()));
            assert_eq!(system::decode_secret(b"a\0\x00\xd8"), Err(SECRET_NOT_TEXT.to_string()));
            assert_eq!(system::decode_secret(b"hidden-\xe4"), Err(SECRET_NOT_TEXT.to_string()));
        }
    }

    /// A store in memory: no test touches a real one.
    #[derive(Debug, Default)]
    struct Memory {
        entries: Mutex<Vec<(String, StoredCredential)>>,
        /// The names whose secret was handed out or asked for.
        secrets_read: Mutex<Vec<String>>,
        /// The names whose secret cannot be read (the person refused, or it is not text).
        unreadable: Mutex<Vec<String>>,
    }

    impl Memory {
        fn secret_of(&self, service: &str) -> std::result::Result<(), String> {
            self.secrets_read.lock().unwrap().push(service.to_string());
            if self.unreadable.lock().unwrap().iter().any(|name| name == service) {
                return Err("refused".to_string());
            }
            Ok(())
        }

        fn secrets_read(&self) -> Vec<String> {
            let mut read = self.secrets_read.lock().unwrap().clone();
            read.sort();
            read.dedup();
            read
        }
    }

    impl CredentialStore for Memory {
        fn writable(&self) -> bool {
            true
        }

        fn find(&self, service: &str) -> std::result::Result<Option<StoredCredential>, String> {
            let found = self.entries.lock().unwrap().iter().find(|(known, _)| known == service).map(|(_, c)| c.clone());
            if found.is_some() {
                self.secret_of(service)?;
            }
            Ok(found)
        }

        fn names(&self, prefix: &str) -> std::result::Result<Vec<(String, String)>, String> {
            let entries = self.entries.lock().unwrap();
            let fitting = entries.iter().filter(|(known, _)| known.starts_with(prefix));
            Ok(fitting.map(|(known, c)| (known.clone(), c.username.clone())).collect())
        }

        fn read(&self, service: &str, username: &str) -> std::result::Result<Option<StoredCredential>, String> {
            self.secret_of(service)?;
            let entries = self.entries.lock().unwrap();
            Ok(entries.iter().find(|(known, c)| known == service && c.username == username).map(|(_, c)| c.clone()))
        }

        fn save(&self, service: &str, credential: &StoredCredential) -> std::result::Result<(), String> {
            let mut entries = self.entries.lock().unwrap();
            entries.retain(|(known, _)| known != service);
            entries.push((service.to_string(), credential.clone()));
            Ok(())
        }

        fn erase(&self, service: &str, username: &str) -> std::result::Result<(), String> {
            self.entries.lock().unwrap().retain(|(known, c)| !(known == service && c.username == username));
            Ok(())
        }
    }

    #[derive(Debug)]
    struct ReadOnly;

    impl CredentialStore for ReadOnly {
        fn find(&self, _: &str) -> std::result::Result<Option<StoredCredential>, String> {
            Ok(None)
        }

        fn names(&self, _: &str) -> std::result::Result<Vec<(String, String)>, String> {
            Ok(Vec::new())
        }

        fn read(&self, _: &str, _: &str) -> std::result::Result<Option<StoredCredential>, String> {
            Ok(None)
        }
    }

    fn engine(store: Arc<dyn CredentialStore>) -> Git {
        let git = Git::native(Vec::new());
        git.set_credential_store(store);
        git
    }

    #[test]
    fn a_saved_sign_in_is_written_only_when_asked_and_found_again() {
        let store = Arc::new(Memory::default());
        let git = engine(store.clone());
        assert!(git.network().candidates("https://example.com/r.git", None).unwrap().is_empty());
        assert!(store.entries.lock().unwrap().is_empty(), "looking for sign-ins writes nothing");
        git.save_sign_in("https://example.com/r.git", "ann", "pw").unwrap();
        assert_eq!(store.entries.lock().unwrap()[0].0, "https://ann@example.com");
        let found = git.network().candidates("https://example.com/r.git", None).unwrap();
        assert_eq!(found, vec![StoredCredential { username: "ann".into(), secret: "pw".into() }]);
        assert!(git.save_sign_in("ssh://example.com/r.git", "ann", "pw").is_err());
        assert!(git.save_sign_in("https://example.com/r.git", " ", "pw").is_err());
    }

    fn names(git: &Git, url: &str, wanted: Option<&str>) -> Vec<String> {
        git.network().candidates(url, wanted).unwrap().into_iter().map(|found| found.username).collect()
    }

    fn holding(entries: &[(&str, &str)]) -> Arc<Memory> {
        let store = Arc::new(Memory::default());
        for (service, user) in entries {
            let credential = StoredCredential { username: user.to_string(), secret: format!("pw-of-{user}") };
            store.save(service, &credential).unwrap();
        }
        store
    }

    #[test]
    fn only_a_saved_name_that_is_the_servers_as_a_whole_counts() {
        let git = engine(holding(&[
            ("https://corp.example/x@host.example", "ann"),
            ("https://ann@host.example/team/r.git", "ann"),
            ("https://ann@other.host.example", "ann"),
            ("https://ann@host.example:8443", "ann"),
            ("https://bob@host.example", "carol"),
        ]));
        assert_eq!(names(&git, "https://host.example/team/r.git", None), Vec::<String>::new());
        let git = engine(holding(&[("https://bob@host.example", "bob")]));
        assert_eq!(names(&git, "https://host.example/r.git", None), ["bob"]);
    }

    #[test]
    fn an_account_with_an_at_sign_is_found_however_it_is_written() {
        for saved in ["https://bob@corp.example@host.example", "https://bob%40corp.example@host.example"] {
            let git = engine(holding(&[(saved, "bob@corp.example")]));
            for (url, wanted) in [
                ("https://host.example/r.git", None),
                ("https://bob%40corp.example@host.example/r.git", None),
                ("https://host.example/r.git", Some("bob@corp.example")),
            ] {
                assert_eq!(names(&git, url, wanted), ["bob@corp.example"], "{saved} {url}");
                let credential = git.network().candidates(url, wanted).unwrap().remove(0);
                assert!(git.network().is_saved_in(&Scope::default(), url, None, &credential), "{saved} {url}");
            }
            git.forget_saved_sign_in("https://host.example/", "bob@corp.example").unwrap();
            assert_eq!(names(&git, "https://host.example/r.git", None), Vec::<String>::new(), "{saved}");
        }
    }

    #[test]
    fn the_github_accounts_are_those_of_github_alone() {
        let git = engine(holding(&[
            ("https://github.com", "ann"),
            ("https://bob@github.com", "bob"),
            ("https://github.com.other.example", "eve"),
            ("https://eve@github.com.other.example", "eve"),
            ("https://github.com/org/repo", "pat"),
            ("https://pat@github.com/org/repo", "pat"),
            ("https://corp.example/x@github.com", "pat"),
        ]));
        assert_eq!(git.saved_github_accounts().unwrap(), ["ann", "bob"]);
    }

    #[test]
    fn the_github_accounts_are_listed_without_reading_a_secret() {
        let store = holding(&[
            ("https://github.com", "ann"),
            ("https://bob@github.com", "bob"),
            ("https://ann@other.example", "ann"),
        ]);
        let git = engine(store.clone());
        assert_eq!(git.saved_github_accounts().unwrap(), ["ann", "bob"]);
        assert_eq!(store.secrets_read(), Vec::<String>::new());
    }

    #[test]
    fn a_question_reads_only_the_secrets_of_the_server_asked_about() {
        let store = holding(&[
            ("https://a.example", "ann"),
            ("https://bob@a.example", "bob"),
            ("https://b.example", "ann"),
            ("https://bob@b.example", "bob"),
            ("https://cid@c.example", "cid"),
            ("https://cid@a.example:8443", "cid"),
        ]);
        let git = engine(store.clone());
        assert_eq!(names(&git, "https://a.example/r.git", None), ["ann", "bob"]);
        assert_eq!(store.secrets_read(), ["https://a.example", "https://bob@a.example"]);
    }

    #[test]
    fn an_entry_that_cannot_be_read_does_not_hide_the_others() {
        let store = holding(&[("https://bad@a.example", "bad"), ("https://bob@a.example", "bob")]);
        store.unreadable.lock().unwrap().push("https://bad@a.example".to_string());
        let git = engine(store.clone());
        assert_eq!(names(&git, "https://a.example/r.git", None), ["bob"]);
        // nothing else there: the reason it could not be read is told
        let store = holding(&[("https://bad@a.example", "bad")]);
        store.unreadable.lock().unwrap().push("https://bad@a.example".to_string());
        let git = engine(store);
        assert_eq!(git.network().candidates("https://a.example/r.git", None), Err("refused".to_string()));
    }

    #[test]
    fn a_rejected_sign_in_is_not_offered_again_and_stays_saved_until_the_person_decides() {
        let store = Arc::new(Memory::default());
        let git = engine(store.clone());
        git.save_sign_in("https://example.com/r.git", "ann", "old").unwrap();
        let old = StoredCredential { username: "ann".into(), secret: "old".into() };
        git.network().mark_rejected("https://example.com/r.git", &old);
        assert!(git.network().candidates("https://example.com/r.git", None).unwrap().is_empty(), "not sent again");
        assert_eq!(store.entries.lock().unwrap().len(), 1, "and not removed by itself");
        assert_eq!(git.rejected_sign_ins(), vec![("https://example.com".to_string(), "ann".to_string())]);
        // another server, and another account at the same server, are not affected
        git.save_sign_in("https://example.org/r.git", "ann", "old").unwrap();
        assert_eq!(git.network().candidates("https://example.org/r.git", None).unwrap().len(), 1);
        // a new password for the account is a new sign-in (saving it also forgets the rejection)
        git.save_sign_in("https://example.com/r.git", "ann", "new").unwrap();
        assert_eq!(git.network().candidates("https://example.com/r.git", None).unwrap()[0].secret, "new");
        assert!(git.rejected_sign_ins().is_empty());
        // the person can let the engine try the rejected one again
        git.network().mark_rejected("https://example.com/r.git", &old);
        git.forget_rejection("https://example.com/r.git", "ann");
        assert!(git.rejected_sign_ins().is_empty());
    }

    #[test]
    fn origins_are_written_in_one_form_and_a_bare_host_is_none() {
        for (text, expected) in [
            ("https://Git.Example.com", Some("https://git.example.com")),
            ("https://git.example.com:443", Some("https://git.example.com")),
            ("http://git.example.com:80", Some("http://git.example.com")),
            ("https://git.example.com:8443", Some("https://git.example.com:8443")),
            ("http://[::1]:8080", Some("http://[::1]:8080")),
            ("git.example.com", None),
            ("https://", None),
            ("https://host/path", None),
            ("https://user@host", None),
            ("ssh://host", None),
            ("https://host:0", None),
            ("https://host:99999", None),
            ("https://ho st", None),
            ("https://host..example", None),
            ("", None),
        ] {
            assert_eq!(normalize_origin(text).as_deref(), expected, "{text}");
        }
    }

    #[test]
    fn trusting_another_certificate_for_a_server_replaces_the_one_trusted_before() {
        let git = engine(Arc::new(Memory::default()));
        let network = git.network();
        git.trust_certificate("git.example.com", 443, b"first");
        git.trust_certificate("git.example.com", 8443, b"other port");
        git.trust_certificate("Git.Example.com", 443, b"second");
        assert!(!network.is_certificate_trusted("git.example.com", 443, b"first"), "replaced, not added");
        assert!(network.is_certificate_trusted("git.example.com", 443, b"second"));
        assert!(network.is_certificate_trusted("git.example.com", 8443, b"other port"), "another port is untouched");
        // the same for one that was restored from the settings
        let restored = crate::network_ssh::fingerprint(b"restored");
        assert!(git.trust_certificate_fingerprint("old.example.com", 443, &restored));
        git.trust_certificate("old.example.com", 443, b"new");
        assert!(!network.is_certificate_trusted("old.example.com", 443, b"restored"));
        assert!(network.is_certificate_trusted("old.example.com", 443, b"new"));
    }

    #[test]
    fn the_origin_of_an_address_is_what_the_approval_is_kept_by() {
        assert_eq!(origin_of("https://ann@Git.Example.com:443/team/r.git").as_deref(), Some("https://git.example.com"));
        assert_eq!(origin_of("http://git.example.com:8080/r.git").as_deref(), Some("http://git.example.com:8080"));
        assert_eq!(origin_of("ssh://git@git.example.com/r.git"), None);
        assert_eq!(origin_of("not an address"), None);
    }

    #[test]
    fn the_windows_account_is_approved_for_one_scheme_host_and_port() {
        let git = engine(Arc::new(Memory::default()));
        assert!(git.approve_windows_sign_in("https://tfs.example.com"));
        assert!(!git.approve_windows_sign_in("tfs.example.com"), "a bare host name approves nothing");
        let network = git.network();
        assert!(network.is_approved("https://tfs.example.com/team/repo.git"));
        assert!(network.is_approved("https://TFS.example.com:443/other.git"));
        assert!(!network.is_approved("http://tfs.example.com/team/repo.git"), "another scheme");
        assert!(!network.is_approved("https://tfs.example.com:8443/team/repo.git"), "another port");
        assert!(!network.is_approved("https://other.example.com/team/repo.git"), "another host");
        // what is restored from the settings: only origins count
        git.set_approved_windows_sign_ins(["tfs.example.com".to_string(), "https://git.example.com:8443".to_string()]);
        assert_eq!(git.approved_windows_sign_ins(), vec!["https://git.example.com:8443".to_string()]);
        git.forget_windows_sign_in("https://git.example.com:8443");
        assert!(git.approved_windows_sign_ins().is_empty());
    }

    #[test]
    fn a_trusted_certificate_comes_back_by_exact_host_port_and_full_fingerprint() {
        let git = engine(Arc::new(Memory::default()));
        let der = b"a certificate".to_vec();
        let fingerprint = crate::network_ssh::fingerprint(&der);
        assert!(git.trust_certificate_fingerprint("Git.Example.com", 8443, &fingerprint));
        let network = git.network();
        assert!(network.is_certificate_trusted("git.example.com", 8443, &der));
        assert!(!network.is_certificate_trusted("git.example.com", 443, &der), "another port");
        assert!(!network.is_certificate_trusted("other.example.com", 8443, &der), "another host");
        assert!(!network.is_certificate_trusted("git.example.com", 8443, b"another certificate"), "another one");
        // rows that are not well formed trust nothing
        for bad in ["", "SHA256:", "SHA256:abc", "sha256:abc", &fingerprint[..fingerprint.len() - 1], "MD5:aa:bb"] {
            assert!(!git.trust_certificate_fingerprint("bad.example.com", 443, bad), "{bad}");
        }
        assert!(!git.trust_certificate_fingerprint("", 443, &fingerprint));
        assert!(!git.trust_certificate_fingerprint("git.example.com", 0, &fingerprint));
        assert!(!network.is_certificate_trusted("bad.example.com", 443, &der));
        // the settings replace what was restored, and Settings can take it back at once
        git.set_trusted_certificate_fingerprints([
            ("git.example.com".to_string(), 8443, "garbage".to_string()),
            ("two.example.com".to_string(), 443, fingerprint.clone()),
        ]);
        assert!(!network.is_certificate_trusted("git.example.com", 8443, &der));
        assert!(network.is_certificate_trusted("two.example.com", 443, &der));
        git.forget_trusted_certificate("two.example.com", 443);
        assert!(!network.is_certificate_trusted("two.example.com", 443, &der));
        git.trust_certificate("run.example.com", 443, &der);
        git.forget_trusted_certificate("RUN.example.com", 443);
        assert!(!network.is_certificate_trusted("run.example.com", 443, &der));
    }

    #[test]
    fn a_password_typed_again_is_sent_once_and_the_other_refused_ones_stay_refused() {
        let git = engine(Arc::new(Memory::default()));
        let url = "https://example.com/r.git";
        let ann = StoredCredential { username: "ann".into(), secret: "pw".into() };
        let bob = StoredCredential { username: "bob".into(), secret: "pw2".into() };
        git.network().mark_rejected(url, &ann);
        git.network().mark_rejected(url, &bob);
        git.set_session_credential(url, "ann", "pw");
        assert_eq!(git.network().candidates(url, None).unwrap(), vec![ann.clone()], "the retyped one only");
        assert_eq!(git.rejected_sign_ins(), vec![("https://example.com".to_string(), "bob".to_string())]);
    }

    #[test]
    fn a_session_sign_in_is_saved_after_the_fact_and_where_there_is_no_store_it_is_kept_for_the_session() {
        let store = Arc::new(Memory::default());
        let git = engine(store.clone());
        git.set_session_credential("https://example.com/r.git", "ann", "pw");
        assert!(store.entries.lock().unwrap().is_empty(), "nothing is saved before the caller says so");
        assert_eq!(
            git.save_session_sign_in("https://example.com/r.git", "ann", true).unwrap(),
            SaveOutcome::NotAccepted,
            "a sign-in no server accepted is not saved"
        );
        git.network()
            .note_sent("https://example.com/r.git", &StoredCredential { username: "ann".into(), secret: "pw".into() });
        // sent, but no request that carried it got a success answer, and the operation failed: not saved (a 500, a 403 or a
        // lost connection after the sign-in)
        assert_eq!(
            git.save_session_sign_in("https://example.com/r.git", "ann", false).unwrap(),
            SaveOutcome::NotAccepted
        );
        assert!(store.entries.lock().unwrap().is_empty());
        // a success answer came: saved, also when the operation then failed
        git.network().confirm_sent("https://example.com/r.git");
        assert_eq!(git.save_session_sign_in("https://example.com/r.git", "ann", false).unwrap(), SaveOutcome::Saved);
        assert_eq!(store.entries.lock().unwrap()[0].1.secret, "pw");
        store.entries.lock().unwrap().clear();
        // the operation succeeded: that is a success answer too
        git.network()
            .note_sent("https://example.com/r.git", &StoredCredential { username: "ann".into(), secret: "pw".into() });
        assert_eq!(git.save_session_sign_in("https://example.com/r.git", "ann", true).unwrap(), SaveOutcome::Saved);
        assert!(git.save_session_sign_in("https://example.com/r.git", "bob", true).is_err(), "no such sign-in");
        // an account saved under the plain name is replaced where it is, not saved twice
        store.entries.lock().unwrap().clear();
        store
            .entries
            .lock()
            .unwrap()
            .push(("https://example.com".into(), StoredCredential { username: "ann".into(), secret: "old".into() }));
        git.save_sign_in("https://example.com/r.git", "ann", "new").unwrap();
        let entries = store.entries.lock().unwrap().clone();
        assert_eq!(entries.len(), 1, "{entries:?}");
        assert_eq!((entries[0].0.as_str(), entries[0].1.secret.as_str()), ("https://example.com", "new"));
    }

    #[test]
    fn saved_names_that_contain_an_at_sign_are_found() {
        let store = Arc::new(Memory::default());
        let git = engine(store.clone());
        git.save_sign_in("https://example.com/r.git", "ann@example.org", "pw").unwrap();
        let found = git.network().candidates("https://example.com/r.git", None).unwrap();
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].username, "ann@example.org");
    }

    #[test]
    fn forgetting_a_saved_sign_in_removes_that_account_only() {
        let store = Arc::new(Memory::default());
        let git = engine(store.clone());
        git.save_sign_in("https://example.com/", "ann", "a").unwrap();
        git.save_sign_in("https://example.com/", "bob", "b").unwrap();
        git.forget_saved_sign_in("https://example.com/r.git", "ann").unwrap();
        let left: Vec<String> = store.entries.lock().unwrap().iter().map(|(service, _)| service.clone()).collect();
        assert_eq!(left, ["https://bob@example.com"]);
    }

    #[test]
    fn a_store_that_cannot_write_says_so_and_loses_nothing() {
        let git = engine(Arc::new(ReadOnly));
        let error = git.save_sign_in("https://example.com/r.git", "ann", "pw").unwrap_err();
        assert!(format!("{error:#}").contains("cannot be written"), "{error:#}");
        assert!(git.forget_saved_sign_in("https://example.com/r.git", "ann").is_err());
    }

    #[test]
    fn a_connection_that_was_sent_elsewhere_gets_nothing_of_the_repository() {
        let git = engine(holding(&[("https://bob@host.example/a.git", "bob")]));
        let scope = Scope { keys: vec!["https://host.example/a.git".into()], exclusive: true, ..Scope::default() };
        let found = |url: &str| git.network().candidates_in(&scope, url, None).unwrap().len();
        assert_eq!(found("https://host.example/moved.git"), 1);
        assert_eq!(found("https://other.example/a.git"), 0);
        assert_eq!(found("http://host.example/a.git"), 0);
    }

    /// A question of the clone of `a.git` on host.example.
    fn question(reason: SignInReason, username: Option<&str>) -> NeedsSignIn {
        NeedsSignIn {
            url: "https://host.example/a.git".into(),
            host: "host.example".into(),
            username: username.map(str::to_string),
            reason,
            saved_refused: false,
            username_locked: false,
            password_allowed: true,
            large_files: None,
            header_kept_back: None,
            place: SignInPlace::Choice { repository: "https://host.example/a.git".into(), fixed: false, offered: true },
            other_accounts: Vec::new(),
            helper_not_used: None,
            failure: None,
        }
    }

    /// Who is sent for another repository of the server, in order, with what.
    fn sent_elsewhere(git: &Git) -> Vec<(String, String)> {
        let found = git.network().candidates("https://host.example/other.git", None).unwrap();
        found.into_iter().map(|c| (c.username, c.secret)).collect()
    }

    #[test]
    fn another_token_that_opens_nothing_either_is_not_sent_for_other_repositories() {
        let store = Arc::new(Memory::default());
        let git = engine(store.clone());
        git.save_sign_in("https://host.example/", "ann", "old-token").unwrap();
        let need = question(SignInReason::NotAllowed, Some("ann"));
        git.choose_sign_in(&need, "ann", "new-token", false);
        let scope = Scope { keys: vec!["https://host.example/a.git".into()], ..Scope::default() };
        let here = git.network().candidates_in(&scope, &need.url, None).unwrap();
        assert_eq!(here.iter().map(|c| c.secret.as_str()).collect::<Vec<_>>(), ["new-token"], "it alone for the clone");
        assert_eq!(git.finish_chosen_sign_in(&need, "ann", true, false).unwrap(), SaveOutcome::NotFinished);
        assert_eq!(sent_elsewhere(&git), [("ann".to_string(), "old-token".to_string())]);
    }

    #[test]
    fn a_sign_in_of_this_session_that_opens_other_repositories_stays_after_a_404() {
        let git = engine(Arc::new(Memory::default()));
        // typed for a fetch of another repository, and not saved
        git.set_session_credential("https://host.example/other.git", "ann", "pw");
        git.choose_sign_in(&question(SignInReason::NotShown, Some("ann")), "bob", "pw-bob", false);
        assert_eq!(sent_elsewhere(&git), [("ann".to_string(), "pw".to_string())]);

        // typed for this very clone: it opened nothing
        let git = engine(Arc::new(Memory::default()));
        git.choose_sign_in(&question(SignInReason::NothingStored, None), "ann", "pw", false);
        assert_eq!(sent_elsewhere(&git).len(), 1);
        git.choose_sign_in(&question(SignInReason::NotShown, Some("ann")), "bob", "pw-bob", false);
        assert!(sent_elsewhere(&git).iter().all(|(user, _)| user != "ann"));
    }
}
