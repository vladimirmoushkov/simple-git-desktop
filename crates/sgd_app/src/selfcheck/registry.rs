//! The registry of the checks: every `#[view_test]` function and every `package` check.

use gpui::TestAppContext;

/// One check: a view test's steps over a `TestAppContext`, as `#[view_test]` registers it.
pub struct Check {
    /// `module_path!()` and the function's name: `sgd_app::views::changes::tests::the_changes_list_...`.
    pub name: &'static str,
    pub run: fn(&mut TestAppContext),
}

inventory::collect!(Check);

impl Check {
    /// The name without the crate and the `tests` modules: `views::changes::the_changes_list_...`.
    pub fn display_name(&self) -> String {
        self.name.trim_start_matches("sgd_app::").replace("::tests::", "::").replace("::selfcheck::", "::")
    }

    /// The areas that run this check (C#: the area whose self-check covers the same surface).
    pub fn areas(&self) -> &'static [&'static str] {
        areas_of(self.name)
    }
}

/// Chooses the areas from the module path. A cherry-pick check runs in `history` and alone in `cherrypick`, as in C#.
pub fn areas_of(name: &str) -> &'static [&'static str] {
    let cherry = name.contains("cherry");
    if name.contains("::title_bar::") {
        &["header"]
    } else if name.contains("::views::changes::")
        || name.contains("::views::stash::")
        || name.contains("::comparison::")
    {
        &["changes"]
    } else if name.contains("::cherry_pick_banner::") || (name.contains("::views::history::") && cherry) {
        &["history", "cherrypick"]
    } else if name.contains("::views::history::") {
        &["history"]
    } else if name.contains("settings_views_tests") {
        &["settings"]
    } else if name.contains("::views::submodules::") {
        &["submodules"]
    } else {
        // The window's own rules (workspace_tests), the status row, the dialog host, the examples and the package.
        &["shell"]
    }
}

/// The checks of `area`, in name order, that contain `filter`.
pub fn checks_of(area: &str, filter: Option<&str>) -> Vec<&'static Check> {
    let mut checks: Vec<&'static Check> = inventory::iter::<Check>
        .into_iter()
        .filter(|check| check.areas().contains(&area))
        .filter(|check| filter.is_none_or(|text| check.name.contains(text)))
        .collect();
    checks.sort_by_key(|check| check.name);
    checks
}

#[cfg(test)]
mod tests {
    use super::areas_of;

    #[test]
    fn a_checks_area_follows_its_module() {
        assert_eq!(areas_of("sgd_app::views::title_bar::tests::a"), ["header"]);
        assert_eq!(areas_of("sgd_app::views::stash::tests::a"), ["changes"]);
        assert_eq!(areas_of("sgd_app::views::history::tests::a_commit"), ["history"]);
        assert_eq!(areas_of("sgd_app::views::history::tests::cherry_pick_shows_a_banner"), ["history", "cherrypick"]);
        assert_eq!(areas_of("sgd_app::views::cherry_pick_banner::tests::a"), ["history", "cherrypick"]);
        assert_eq!(areas_of("sgd_app::dialogs::settings_views_tests::a"), ["settings"]);
        assert_eq!(areas_of("sgd_app::workspace::tests::a"), ["shell"]);
        assert_eq!(areas_of("sgd_app::selfcheck::package::a"), ["shell"]);
    }
}
