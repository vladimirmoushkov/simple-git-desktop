//! Checks about the executable rather than a view: what a broken package would lack. They are in the `shell` area
//! and run on the same test context as the view tests. (That the executable starts at all is the smoke test's own
//! first step, `--version`.)

use gpui::{AssetSource as _, TestAppContext};

use crate::assets::Assets;

fn the_embedded_icons_and_the_app_icon_are_in_the_executable(_cx: &mut TestAppContext) {
    let icons = Assets.list("icons/").expect("list the icons");
    assert!(icons.len() > 40, "only {} embedded icons", icons.len());
    for icon in icons {
        let bytes = Assets.load(&icon).expect("load").unwrap_or_else(|| panic!("{icon} is listed but not loadable"));
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains("<svg"), "{icon} is not an SVG");
    }
    let logo = Assets.load("app-icon.png").expect("load").expect("the app icon is embedded");
    assert!(logo.starts_with(&[0x89, b'P', b'N', b'G']), "the app icon is not a PNG");
}

fn the_version_line_names_the_product_and_this_version(_cx: &mut TestAppContext) {
    let line = crate::cli::version_text();
    assert!(line.starts_with("Simple Git Desktop "), "{line}");
    assert!(line.contains(env!("CARGO_PKG_VERSION")), "{line}");
}

fn the_apps_own_git_engine_needs_no_git_program(_cx: &mut TestAppContext) {
    let git = sgd_core::Git::native(Vec::new());
    assert!(git.is_native());
    assert!(git.executable().is_none());
    assert_eq!(git.cli_attempts().len(), 0, "{:?}", git.cli_attempts());
}

/// The fixtures and the engine under test read their configuration from the private files only: nothing from this
/// machine's system, program-data, XDG or global configuration (the C# self-checks ran with `GIT_CONFIG_NOSYSTEM=1` and
/// a temporary global file for the same reason). Git for Windows' system file says `core.autocrlf = true`, for example:
/// a fixture that reads it has CRLF files, and a check that depends on a setting nobody wrote down passes on one machine
/// only. The effective configuration of a fresh fixture repository is read entry by entry, with the level each entry
/// comes from: only the repository's own file and the private global file (this process's `GIT_CONFIG_GLOBAL`, which
/// the engine reaches through its own generated include) may appear, and every global entry must be one of that file's.
fn the_fixtures_and_the_engine_read_only_the_private_configuration(_cx: &mut TestAppContext) {
    use std::collections::BTreeSet;

    use git2::{Config, ConfigLevel, Repository};

    let sandbox = crate::views::minigit::Sandbox::new("config_isolation");
    let repo = sandbox.init("repo");
    let private =
        std::env::var_os("GIT_CONFIG_GLOBAL").map(std::path::PathBuf::from).expect("GIT_CONFIG_GLOBAL is set");
    assert!(private.starts_with(crate::views::minigit::root()), "the global configuration is not private: {private:?}");
    let own = Config::open(&private).expect("the private configuration opens");
    let mut written: BTreeSet<(String, Option<String>)> = BTreeSet::new();
    let mut entries = own.entries(None).expect("entries of the private file");
    while let Some(entry) = entries.next() {
        let entry = entry.expect("an entry");
        // `value` panics for a setting written without one: ask first.
        let value = entry.has_value().then(|| entry.value().unwrap_or_default().to_string());
        written.insert((entry.name().unwrap_or_default().to_string(), value));
    }
    assert!(!written.is_empty(), "the private configuration is empty");

    let effective = Repository::open(&repo).expect("open the fixture").config().expect("its configuration");
    let mut strangers = Vec::new();
    let mut entries = effective.entries(None).expect("entries of the effective configuration");
    while let Some(entry) = entries.next() {
        let entry = entry.expect("an entry");
        let value = entry.has_value().then(|| entry.value().unwrap_or_default().to_string());
        let pair = (entry.name().unwrap_or_default().to_string(), value);
        let own_file = match entry.level() {
            ConfigLevel::Local => true,
            // (The engine reaches `GIT_CONFIG_GLOBAL` through a small generated file that includes it: that one entry.)
            ConfigLevel::Global => {
                written.contains(&pair)
                    || (pair.0 == "include.path"
                        && pair.1.as_deref().unwrap_or_default().replace('\\', "/").to_lowercase()
                            == private.to_string_lossy().replace('\\', "/").to_lowercase())
            }
            _ => false,
        };
        if !own_file {
            strangers.push(format!("{} = {:?} ({:?})", pair.0, pair.1, entry.level()));
        }
    }
    assert!(strangers.is_empty(), "settings from outside the private files reach the fixtures: {strangers:?}");
    // The checks that depend on it: no CRLF conversion, the identity of the private file.
    let text = effective.get_string("core.autocrlf").expect("core.autocrlf");
    assert_eq!(text, "false");
}

macro_rules! register {
    ($($name:ident),+ $(,)?) => {
        $(inventory::submit! {
            super::Check { name: concat!(module_path!(), "::", stringify!($name)), run: $name }
        })+
    };
}

register!(
    the_embedded_icons_and_the_app_icon_are_in_the_executable,
    the_version_line_names_the_product_and_this_version,
    the_apps_own_git_engine_needs_no_git_program,
    the_fixtures_and_the_engine_read_only_the_private_configuration,
);
