//! Windows resources of the executable: the app icon (resource 1, which GPUI loads for the window class) and the
//! version information Explorer and Task Manager show. The C# app's apphost carried the same: product "Simple Git
//! Desktop", file version `major.minor.patch.0`, product version `major.minor.patch[-suffix][+commit]`.
//!
//! The application manifest (per-monitor DPI v2, Common Controls 6, Windows 10, segment heap) is GPUI's own: its build
//! script links it into every binary that depends on it. A second manifest here would be a duplicate resource.
//!
//! Other systems need nothing here. `SGD_COMMIT` (the packaging script sets it to the commit's id) is added to the
//! product version and to `--version`.

fn main() {
    println!("cargo:rerun-if-env-changed=SGD_COMMIT");
    println!("cargo:rerun-if-changed=build.rs");
    let commit = std::env::var("SGD_COMMIT").unwrap_or_default();
    println!("cargo:rustc-env=SGD_COMMIT={commit}");

    // The OpenSSL objects inside libssh2-sys point at a debug-information file (`ossl_static.pdb`) that does not ship, and
    // MSVC's linker prints LNK4099 for each of them (hundreds of lines). The objects link correctly without it.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg=/IGNORE:4099");
    }

    // `embed-resource` is a build dependency on Windows hosts only (Cargo.toml), and the app is never cross-compiled,
    // so the host's cfg decides; the target check stays for clarity.
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        windows::embed(&commit);
    }
}

#[cfg(windows)]
mod windows {
    use std::path::PathBuf;

    pub fn embed(commit: &str) {
        let manifest_dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
        let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
        // The icon is shared with the installers (the MSI's Add/Remove Programs entry and the MSIX's taskbar sizes).
        let icon = manifest_dir.join("../../packaging/windows/SimpleGitDesktop.ico");
        println!("cargo:rerun-if-changed={}", icon.display());

        let version = std::env::var("CARGO_PKG_VERSION").expect("CARGO_PKG_VERSION");
        let numeric = version.split(['-', '+']).next().unwrap_or("0.0.0");
        let mut parts = numeric.split('.').map(|part| part.parse::<u16>().unwrap_or(0));
        let (major, minor, patch) = (parts.next().unwrap_or(0), parts.next().unwrap_or(0), parts.next().unwrap_or(0));
        let product_version = if commit.is_empty() { version.clone() } else { format!("{version}+{commit}") };
        let file_version = format!("{major}.{minor}.{patch}.0");

        // rc.exe wants forward slashes or doubled backslashes inside string literals.
        let icon = icon.canonicalize().unwrap_or(icon).display().to_string();
        let icon = icon.trim_start_matches(r"\\?\").replace('\\', "/");

        let rc = format!(
            r#"1 ICON "{icon}"
1 VERSIONINFO
 FILEVERSION {major},{minor},{patch},0
 PRODUCTVERSION {major},{minor},{patch},0
 FILEFLAGSMASK 0x3f
 FILEFLAGS 0
 FILEOS 0x40004
 FILETYPE 1
 FILESUBTYPE 0
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "CompanyName", "Vladimir Moushkov"
      VALUE "FileDescription", "Simple Git Desktop"
      VALUE "FileVersion", "{file_version}"
      VALUE "InternalName", "SimpleGitDesktop"
      VALUE "LegalCopyright", "Copyright 2026 Vladimir Moushkov"
      VALUE "OriginalFilename", "SimpleGitDesktop.exe"
      VALUE "ProductName", "Simple Git Desktop"
      VALUE "ProductVersion", "{product_version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x0409, 0x04B0
  END
END
"#
        );
        let rc_path = out_dir.join("SimpleGitDesktop.rc");
        std::fs::write(&rc_path, rc).expect("write the resource script");
        if let Err(error) = embed_resource::compile(&rc_path, embed_resource::NONE).manifest_required() {
            panic!("the Windows resources did not compile (rc.exe from the Windows SDK is needed): {error}");
        }
    }
}
