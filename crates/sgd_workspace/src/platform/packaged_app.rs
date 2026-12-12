//! Port of `Platform/PackagedApp.cs`.
//!
//! Whether this process runs with package identity, as the Microsoft Store edition (MSIX) does. The Store updates that
//! edition itself, so it must never run the app's own update check. Read once from Windows
//! (`GetCurrentPackageFullName`); false outside Windows and in the zip, MSI and development builds.

use std::sync::OnceLock;

/// C#: `PackagedApp`.
pub struct PackagedApp;

static IDENTITY: OnceLock<Option<String>> = OnceLock::new();

impl PackagedApp {
    /// True in the Microsoft Store edition (an MSIX package).
    pub fn is_packaged() -> bool {
        Self::full_name().is_some()
    }

    /// The package full name (`name_version_architecture_resource_publisherId`), or `None` when not packaged.
    pub fn full_name() -> Option<&'static str> {
        IDENTITY.get_or_init(read).as_deref()
    }
}

#[cfg(windows)]
fn read() -> Option<String> {
    const ERROR_SUCCESS: i32 = 0;
    const ERROR_INSUFFICIENT_BUFFER: i32 = 122;
    /// APPMODEL_ERROR_NO_PACKAGE: the process has no package identity.
    const NO_PACKAGE: i32 = 15700;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentPackageFullName(length: *mut u32, name: *mut u16) -> i32;
    }

    let mut length: u32 = 0;
    // SAFETY: a null buffer with a zero length only asks for the required length.
    let code = unsafe { GetCurrentPackageFullName(&mut length, std::ptr::null_mut()) };
    if code == NO_PACKAGE || code != ERROR_INSUFFICIENT_BUFFER || length == 0 {
        return None;
    }
    let mut buffer = vec![0u16; length as usize];
    // SAFETY: `buffer` holds `length` UTF-16 units, as the call above asked for.
    let code = unsafe { GetCurrentPackageFullName(&mut length, buffer.as_mut_ptr()) };
    if code != ERROR_SUCCESS {
        return None;
    }
    let text = String::from_utf16_lossy(&buffer);
    Some(text.trim_end_matches('\0').to_string())
}

#[cfg(not(windows))]
fn read() -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    // C#: PackagedAppTests.A_process_without_package_identity_is_not_packaged. The test host never runs from an MSIX.
    #[test]
    fn a_process_without_package_identity_is_not_packaged() {
        assert!(!PackagedApp::is_packaged());
        assert_eq!(PackagedApp::full_name(), None);
    }
}
