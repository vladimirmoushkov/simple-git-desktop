//! Saved sign-ins in the desktop's password store (the freedesktop Secret Service: GNOME Keyring, KWallet, ...), in
//! the form Git Credential Manager uses, so both programs see the same accounts. Source of the form: Git Credential
//! Manager's `src/Core/Interop/Linux/SecretServiceCollection.cs` (github.com/git-ecosystem/git-credential-manager):
//! an item in the default collection with the schema `com.microsoft.GitCredentialManager` and the attributes
//! `service` (`git:https://github.com`, which is also the label) and `account` (the user name); the secret is the
//! password or token.
//!
//! No Secret Service on the desktop (no session bus, nothing that answers on it) is not an error: `available()` says
//! so and the sign-in stays with this run only. Everything else (a locked store the person did not unlock, a
//! dismissed prompt, no answer in 30 seconds) is reported.
//!
//! NOT COMPILED OR RUN in the Windows development environment: it is written against `oo7` 0.7.3 (with the features
//! gpui already enables, `async-std` and `native_crypto`) and `smol` 2, both already in `Cargo.lock`, and has to be
//! built on Linux.

use std::collections::HashMap;
use std::future::Future;
use std::time::Duration;

use oo7::{Keyring, Secret};

use super::StoredCredential;

const SCHEMA: &str = "com.microsoft.GitCredentialManager";

/// How long one call may take: an unlock prompt can stay open, and a blocked call must not hold the worker for good.
const TIMEOUT: Duration = Duration::from_secs(30);

/// Runs `work` to its end on this worker thread, or gives up after [`TIMEOUT`].
fn blocking<T>(work: impl Future<Output = Result<T, oo7::Error>>) -> Result<T, String> {
    let timeout = async {
        smol::Timer::after(TIMEOUT).await;
        Err("the desktop's password store did not answer in 30 seconds".to_string())
    };
    smol::block_on(smol::future::or(
        async { work.await.map_err(|error| format!("the desktop's password store failed ({error})")) },
        timeout,
    ))
}

/// The keyring, unlocked; `None` when there is no Secret Service to talk to.
fn open() -> Result<Option<Keyring>, String> {
    let keyring = match blocking(Keyring::new()) {
        Ok(keyring) => keyring,
        // no session bus, or nothing on it that keeps secrets
        Err(_) => return Ok(None),
    };
    blocking(keyring.unlock())?;
    Ok(Some(keyring))
}

pub(super) fn available() -> bool {
    blocking(Keyring::new()).is_ok()
}

fn attributes_of(service: &str, account: Option<&str>) -> HashMap<String, String> {
    let mut attributes = HashMap::from([("service".to_string(), format!("git:{service}"))]);
    if let Some(account) = account {
        attributes.insert("account".to_string(), account.to_string());
    }
    attributes
}

fn credential_of(item: &oo7::Item) -> Result<StoredCredential, String> {
    let attributes = blocking(item.attributes())?;
    let secret = blocking(item.secret())?;
    let username = attributes.get("account").cloned().unwrap_or_default();
    Ok(StoredCredential { username, secret: super::secret_text(secret.as_bytes())? })
}

pub(super) fn find(service: &str) -> Result<Option<StoredCredential>, String> {
    let Some(keyring) = open()? else { return Ok(None) };
    // (an item without an account is another program's: it is left out)
    for item in blocking(keyring.search_items(&attributes_of(service, None)))? {
        if blocking(item.attributes())?.contains_key("account") {
            return credential_of(&item).map(Some);
        }
    }
    Ok(None)
}

pub(super) fn read(service: &str, username: &str) -> Result<Option<StoredCredential>, String> {
    let Some(keyring) = open()? else { return Ok(None) };
    for item in blocking(keyring.search_items(&attributes_of(service, Some(username))))? {
        if blocking(item.attributes())?.get("xdg:schema").map(String::as_str) == Some(SCHEMA) {
            return credential_of(&item).map(Some);
        }
    }
    Ok(None)
}

/// From the attributes alone: no item's secret is read. An item without an account is left out.
pub(super) fn names(prefix: &str) -> Result<Vec<(String, String)>, String> {
    let Some(keyring) = open()? else { return Ok(Vec::new()) };
    let wanted = format!("git:{prefix}");
    let mut entries = Vec::new();
    for item in blocking(keyring.items())? {
        let attributes = blocking(item.attributes())?;
        if attributes.get("xdg:schema").map(String::as_str) != Some(SCHEMA) {
            continue;
        }
        let Some(name) = attributes.get("service").filter(|name| name.starts_with(&wanted)) else { continue };
        if let (Some(service), Some(username)) = (name.strip_prefix("git:"), attributes.get("account")) {
            entries.push((service.to_string(), username.clone()));
        }
    }
    Ok(entries)
}

/// Creates the item of this server and account, or replaces the secret of the one that is there.
pub(super) fn save(service: &str, credential: &StoredCredential) -> Result<(), String> {
    let Some(keyring) = open()? else {
        return Err("there is no password store on this desktop".to_string());
    };
    let mut attributes = attributes_of(service, Some(&credential.username));
    attributes.insert("xdg:schema".to_string(), SCHEMA.to_string());
    blocking(keyring.create_item(&format!("git:{service}"), &attributes, Secret::text(&credential.secret), true))
}

/// Removes the item of this server and account (nothing saved is not an error).
pub(super) fn erase(service: &str, username: &str) -> Result<(), String> {
    let Some(keyring) = open()? else { return Ok(()) };
    blocking(keyring.delete(&attributes_of(service, Some(username))))
}
