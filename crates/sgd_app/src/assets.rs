//! Embedded assets: Lucide icons (ISC), the app icon, and the fonts (Inter, JetBrains Mono).

use std::borrow::Cow;

use anyhow::Result;
use gpui::{App, AssetSource, SharedString};

pub struct Assets;

static FILES: &[(&str, &[u8])] = &[
    ("icons/monitor.svg", include_bytes!("../assets/icons/monitor.svg")),
    ("icons/sun.svg", include_bytes!("../assets/icons/sun.svg")),
    ("icons/moon.svg", include_bytes!("../assets/icons/moon.svg")),
    ("icons/user.svg", include_bytes!("../assets/icons/user.svg")),
    ("icons/globe.svg", include_bytes!("../assets/icons/globe.svg")),
    ("icons/circle-check.svg", include_bytes!("../assets/icons/circle-check.svg")),
    ("icons/loader-circle.svg", include_bytes!("../assets/icons/loader-circle.svg")),
    ("icons/archive.svg", include_bytes!("../assets/icons/archive.svg")),
    ("icons/arrow-down.svg", include_bytes!("../assets/icons/arrow-down.svg")),
    ("icons/arrow-down-to-line.svg", include_bytes!("../assets/icons/arrow-down-to-line.svg")),
    ("icons/arrow-up.svg", include_bytes!("../assets/icons/arrow-up.svg")),
    ("icons/arrow-up-from-line.svg", include_bytes!("../assets/icons/arrow-up-from-line.svg")),
    ("icons/caption-close.svg", include_bytes!("../assets/icons/caption-close.svg")),
    ("icons/caption-max.svg", include_bytes!("../assets/icons/caption-max.svg")),
    ("icons/caption-min.svg", include_bytes!("../assets/icons/caption-min.svg")),
    ("icons/caption-restore.svg", include_bytes!("../assets/icons/caption-restore.svg")),
    ("icons/check.svg", include_bytes!("../assets/icons/check.svg")),
    ("icons/chevron-down.svg", include_bytes!("../assets/icons/chevron-down.svg")),
    ("icons/chevron-down-wide.svg", include_bytes!("../assets/icons/chevron-down-wide.svg")),
    ("icons/chevron-left.svg", include_bytes!("../assets/icons/chevron-left.svg")),
    ("icons/chevron-right.svg", include_bytes!("../assets/icons/chevron-right.svg")),
    ("icons/chevron-up.svg", include_bytes!("../assets/icons/chevron-up.svg")),
    ("icons/circle-alert.svg", include_bytes!("../assets/icons/circle-alert.svg")),
    ("icons/circle-user.svg", include_bytes!("../assets/icons/circle-user.svg")),
    ("icons/cloud-download.svg", include_bytes!("../assets/icons/cloud-download.svg")),
    ("icons/cloud-upload.svg", include_bytes!("../assets/icons/cloud-upload.svg")),
    ("icons/copy.svg", include_bytes!("../assets/icons/copy.svg")),
    ("icons/ellipsis.svg", include_bytes!("../assets/icons/ellipsis.svg")),
    ("icons/file-diff.svg", include_bytes!("../assets/icons/file-diff.svg")),
    ("icons/folder-git-2.svg", include_bytes!("../assets/icons/folder-git-2.svg")),
    ("icons/folder-input.svg", include_bytes!("../assets/icons/folder-input.svg")),
    ("icons/folder-open.svg", include_bytes!("../assets/icons/folder-open.svg")),
    ("icons/folder-tree.svg", include_bytes!("../assets/icons/folder-tree.svg")),
    ("icons/folder-tree-thin.svg", include_bytes!("../assets/icons/folder-tree-thin.svg")),
    ("icons/git-branch.svg", include_bytes!("../assets/icons/git-branch.svg")),
    ("icons/git-merge.svg", include_bytes!("../assets/icons/git-merge.svg")),
    ("icons/history.svg", include_bytes!("../assets/icons/history.svg")),
    ("icons/list-filter.svg", include_bytes!("../assets/icons/list-filter.svg")),
    ("icons/lock.svg", include_bytes!("../assets/icons/lock.svg")),
    ("icons/lock-open.svg", include_bytes!("../assets/icons/lock-open.svg")),
    ("icons/maximize-2.svg", include_bytes!("../assets/icons/maximize-2.svg")),
    ("icons/minus.svg", include_bytes!("../assets/icons/minus.svg")),
    ("icons/plus.svg", include_bytes!("../assets/icons/plus.svg")),
    ("icons/refresh-cw.svg", include_bytes!("../assets/icons/refresh-cw.svg")),
    ("icons/rotate-cw.svg", include_bytes!("../assets/icons/rotate-cw.svg")),
    ("icons/search.svg", include_bytes!("../assets/icons/search.svg")),
    ("icons/settings.svg", include_bytes!("../assets/icons/settings.svg")),
    ("icons/square-terminal.svg", include_bytes!("../assets/icons/square-terminal.svg")),
    ("icons/trash-2.svg", include_bytes!("../assets/icons/trash-2.svg")),
    ("icons/triangle-alert.svg", include_bytes!("../assets/icons/triangle-alert.svg")),
    ("icons/undo-2.svg", include_bytes!("../assets/icons/undo-2.svg")),
    ("icons/x.svg", include_bytes!("../assets/icons/x.svg")),
    ("app-icon.png", include_bytes!("../assets/app-icon.png")),
];

static FONTS: &[&[u8]] = &[
    include_bytes!("../assets/fonts/Inter-Bold.ttf"),
    include_bytes!("../assets/fonts/Inter-Medium.ttf"),
    include_bytes!("../assets/fonts/Inter-Regular.ttf"),
    include_bytes!("../assets/fonts/Inter-SemiBold.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Bold.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf"),
];

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(FILES.iter().find(|(name, _)| *name == path).map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(FILES.iter().filter(|(name, _)| name.starts_with(path)).map(|(name, _)| SharedString::from(*name)).collect())
    }
}

/// Registers the embedded fonts with the text system. Families: "Inter" and "JetBrains Mono".
pub fn register_fonts(cx: &App) {
    let fonts = FONTS.iter().map(|bytes| Cow::Borrowed(*bytes)).collect();
    if let Err(error) = cx.text_system().add_fonts(fonts) {
        log::error!("could not register the embedded fonts: {error:#}");
    }
}

pub const UI_FONT: &str = "Inter";
pub const MONO_FONT: &str = "JetBrains Mono";
