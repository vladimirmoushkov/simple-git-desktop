//! Refuses to build against an OpenSSL older than 3. libssh2 (every OS) and libgit2's HTTPS (Linux) use it; OpenSSL
//! 1.x has a licence this project does not accept (tools/gpui/licences.py), and 1.1.1 and older no longer get fixes.
//! On Windows and macOS `openssl-sys` builds OpenSSL 3 from source; on Linux it links the distribution's libssl.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // The OpenSSL that openssl-src builds leaves a reference to its PDB (`ossl_static.pdb`) in every object, and the MSVC
    // linker warns about each one (LNK4099: no debug information is linked for them). Silence it for this crate's own
    // test and tool binaries; the app's crate does the same where it links.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg=/IGNORE:4099");
    }
    println!("cargo:rerun-if-env-changed=DEP_OPENSSL_VERSION_NUMBER");
    println!("cargo:rerun-if-env-changed=DEP_OPENSSL_LIBRESSL_VERSION_NUMBER");
    if std::env::var_os("DEP_OPENSSL_LIBRESSL_VERSION_NUMBER").is_some() {
        panic!("sgd_core needs OpenSSL 3, and the OpenSSL found is LibreSSL. Install the libssl3 development package.");
    }
    let Ok(text) = std::env::var("DEP_OPENSSL_VERSION_NUMBER") else {
        panic!("DEP_OPENSSL_VERSION_NUMBER is not set: sgd_core must depend on openssl-sys directly.");
    };
    let number = u64::from_str_radix(text.trim_start_matches("0x"), 16)
        .unwrap_or_else(|_| panic!("DEP_OPENSSL_VERSION_NUMBER is not a hexadecimal number: {text}"));
    if number < 0x3000_0000 {
        panic!(
            "sgd_core needs OpenSSL 3 or later, and the OpenSSL found has the version number {number:#x}. On Linux \
             install the libssl3 development package (libssl-dev, openssl-devel); Windows and macOS build their own."
        );
    }
}
