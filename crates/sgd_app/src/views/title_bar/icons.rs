//! The icon keys the commands and the sync rules carry (`IconLock`, `IconPush`, ... in `design/icons.json`) as the
//! embedded Lucide files (`assets/icons/*.svg`). C#: `Application.FindResource(key)` in `CommandBinder` and
//! `sg:Icon IconKey=`.

/// The asset path of the icon `key`, or `None` for a key without an embedded file.
pub fn icon_path(key: &str) -> Option<&'static str> {
    Some(match key {
        "IconRepository" => "icons/folder-git-2.svg",
        "IconWorktree" => "icons/folder-tree.svg",
        "IconBranch" => "icons/git-branch.svg",
        "IconMerge" => "icons/git-merge.svg",
        "IconFetch" => "icons/refresh-cw.svg",
        "IconPull" => "icons/arrow-down-to-line.svg",
        "IconPush" => "icons/arrow-up-from-line.svg",
        "IconPublish" => "icons/cloud-upload.svg",
        "IconClone" => "icons/cloud-download.svg",
        "IconArrowUp" => "icons/arrow-up.svg",
        "IconArrowDown" => "icons/arrow-down.svg",
        "IconChevronDown" => "icons/chevron-down.svg",
        "IconChevronUp" => "icons/chevron-up.svg",
        "IconChevronRight" => "icons/chevron-right.svg",
        "IconChevronLeft" => "icons/chevron-left.svg",
        "IconSettings" => "icons/settings.svg",
        "IconRefresh" => "icons/rotate-cw.svg",
        "IconPlus" | "IconStage" => "icons/plus.svg",
        "IconMinus" | "IconUnstage" => "icons/minus.svg",
        "IconDelete" => "icons/trash-2.svg",
        "IconLock" => "icons/lock.svg",
        "IconUnlock" => "icons/lock-open.svg",
        "IconMove" => "icons/folder-input.svg",
        "IconSearch" => "icons/search.svg",
        "IconClose" => "icons/x.svg",
        "IconCheck" => "icons/check.svg",
        "IconCopy" => "icons/copy.svg",
        "IconMore" => "icons/ellipsis.svg",
        "IconUndo" => "icons/undo-2.svg",
        "IconHistory" => "icons/history.svg",
        "IconFilter" => "icons/list-filter.svg",
        "IconUser" => "icons/circle-user.svg",
        "IconWarning" => "icons/triangle-alert.svg",
        "IconError" => "icons/circle-alert.svg",
        "IconSuccess" => "icons/circle-check.svg",
        "IconFolderOpen" => "icons/folder-open.svg",
        "IconTerminal" => "icons/square-terminal.svg",
        "IconGlobe" => "icons/globe.svg",
        "IconSun" => "icons/sun.svg",
        "IconMoon" => "icons/moon.svg",
        "IconMonitor" => "icons/monitor.svg",
        "IconChanges" => "icons/file-diff.svg",
        "IconArchive" => "icons/archive.svg",
        "IconExpand" => "icons/maximize-2.svg",
        _ => return None,
    })
}

/// Turn only the chevron while opening the popover. Its target and popover are
/// present immediately, including when reduced motion is enabled.
pub(super) fn chevron(id: &'static str, open: bool, color: gpui::Hsla, cx: &gpui::App) -> gpui::AnyElement {
    use crate::kit::{ic, icon};
    use gpui::{Animation, AnimationExt as _, IntoElement as _, Transformation, percentage};
    let glyph = icon(ic::CHEVRON_DOWN, 14., color);
    if !open {
        return glyph.into_any_element();
    }
    if cx.reduce_motion() {
        return glyph.with_transformation(Transformation::rotate(percentage(0.5))).into_any_element();
    }
    glyph
        .with_animation(id, Animation::new(std::time::Duration::from_millis(110)), |svg, t| {
            let eased = 1. - (1. - t).powi(3);
            svg.with_transformation(Transformation::rotate(percentage(0.5 * eased)))
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assets::Assets;
    use gpui::AssetSource as _;

    /// Every key the header's commands and sync rules use has an embedded file.
    #[test]
    fn the_icons_of_the_title_bar_are_embedded() {
        for key in [
            "IconRepository",
            "IconWorktree",
            "IconBranch",
            "IconMerge",
            "IconFetch",
            "IconPull",
            "IconPush",
            "IconPublish",
            "IconClone",
            "IconArrowUp",
            "IconArrowDown",
            "IconChevronDown",
            "IconSettings",
            "IconPlus",
            "IconDelete",
            "IconLock",
            "IconUnlock",
            "IconMove",
            "IconClose",
            "IconFolderOpen",
            "IconTerminal",
            "IconGlobe",
        ] {
            let path = icon_path(key).unwrap_or_else(|| panic!("no file for {key}"));
            assert!(Assets.load(path).unwrap().is_some(), "{path} for {key} is not embedded");
        }
        assert_eq!(icon_path("IconNothing"), None);
    }
}
