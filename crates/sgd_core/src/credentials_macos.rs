//! Saved sign-ins in the macOS Keychain, in the form Git Credential Manager uses, so both programs see the same
//! accounts. Source of the form: Git Credential Manager's `src/Core/Interop/MacOS/MacOSKeychain.cs`
//! (github.com/git-ecosystem/git-credential-manager): a generic password (`kSecClassGenericPassword`) whose service
//! is the namespace `git`, a colon and the server (`git:https://github.com`), whose account is the user name, and
//! whose data is the secret in UTF-8.
//!
//! NOT COMPILED OR RUN in the Windows development environment: it is written against `security-framework` 3.7.0
//! (already in `Cargo.lock` through gpui's TLS stack) and has to be built on a Mac.

use security_framework::item::{ItemClass, ItemSearchOptions, Limit, SearchResult};
use security_framework::passwords::{PasswordOptions, delete_generic_password, generic_password, set_generic_password};
use security_framework_sys::base::errSecItemNotFound;

use super::StoredCredential;

fn failed(what: &str, error: security_framework::base::Error) -> String {
    match error.message() {
        Some(message) => format!("the macOS Keychain could not {what} ({message}, code {})", error.code()),
        None => format!("the macOS Keychain could not {what} (code {})", error.code()),
    }
}

fn is_not_found(error: &security_framework::base::Error) -> bool {
    error.code() == errSecItemNotFound
}

/// The keychain is always there on a Mac.
pub(super) fn available() -> bool {
    true
}

/// The accounts saved under `git:<service>`, without their secrets (which can ask the person to unlock an item).
fn accounts(name: &str, limit: Limit) -> Result<Vec<(String, String)>, String> {
    let found = match ItemSearchOptions::new()
        .class(ItemClass::generic_password())
        .service(name)
        .load_attributes(true)
        .limit(limit)
        .search()
    {
        Ok(found) => found,
        Err(error) if is_not_found(&error) => return Ok(Vec::new()),
        Err(error) => return Err(failed("be read", error)),
    };
    Ok(found
        .iter()
        .filter_map(SearchResult::simplify_dict)
        .filter_map(|attributes| Some((attributes.get("svce")?.clone(), attributes.get("acct")?.clone())))
        .collect())
}

fn read_named(name: &str, account: &str) -> Result<Option<StoredCredential>, String> {
    match generic_password(PasswordOptions::new_generic_password(name, account)) {
        Ok(data) => {
            let secret = super::secret_text(&data)?;
            Ok(Some(StoredCredential { username: account.to_string(), secret }))
        }
        Err(error) if is_not_found(&error) => Ok(None),
        Err(error) => Err(failed("be read", error)),
    }
}

pub(super) fn find(service: &str) -> Result<Option<StoredCredential>, String> {
    let name = format!("git:{service}");
    match accounts(&name, Limit::Max(1))?.into_iter().next() {
        Some((_, account)) => read_named(&name, &account),
        None => Ok(None),
    }
}

pub(super) fn read(service: &str, username: &str) -> Result<Option<StoredCredential>, String> {
    read_named(&format!("git:{service}"), username)
}

/// From the attributes alone: no item's secret is read, so the person is not asked about any. An item without an account
/// is left out.
pub(super) fn names(prefix: &str) -> Result<Vec<(String, String)>, String> {
    let wanted = format!("git:{prefix}");
    let all = match ItemSearchOptions::new()
        .class(ItemClass::generic_password())
        .load_attributes(true)
        .limit(Limit::All)
        .search()
    {
        Ok(found) => found,
        Err(error) if is_not_found(&error) => return Ok(Vec::new()),
        Err(error) => return Err(failed("be read", error)),
    };
    Ok(all
        .iter()
        .filter_map(SearchResult::simplify_dict)
        .filter_map(|attributes| {
            let name = attributes.get("svce").filter(|name| name.starts_with(&wanted))?;
            Some((name.strip_prefix("git:")?.to_string(), attributes.get("acct")?.clone()))
        })
        .collect())
}

/// Creates or updates the item of this server and account.
pub(super) fn save(service: &str, credential: &StoredCredential) -> Result<(), String> {
    set_generic_password(&format!("git:{service}"), &credential.username, credential.secret.as_bytes())
        .map_err(|error| failed("be written", error))
}

/// Removes the item of this server and account (nothing saved is not an error).
pub(super) fn erase(service: &str, username: &str) -> Result<(), String> {
    match delete_generic_password(&format!("git:{service}"), username) {
        Err(error) if !is_not_found(&error) => Err(failed("be changed", error)),
        _ => Ok(()),
    }
}
