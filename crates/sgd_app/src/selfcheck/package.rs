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

fn the_apps_own_git_discovery_finds_git(_cx: &mut TestAppContext) {
    use sgd_workspace::platform::GitDiscovery as _;
    let found = crate::platform::SystemGitDiscovery::current().find_git();
    assert!(found.is_some(), "the discovery the app uses at start-up found no Git on this machine");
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
    the_apps_own_git_discovery_finds_git,
);
