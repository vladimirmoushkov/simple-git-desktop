//! The composer's identity picker: the flyout of the identity chip (who the next commit is by). Port of
//! `ComposerView.ShowIdentityPicker`: Automatic (with what Git resolves to), App default, the saved profiles, then
//! Edit identities… (the settings feature's command). The current choice is checked. The menu itself is `menu.rs`;
//! this builds its entries from `ComposerViewModel::identity_options`.

use std::rc::Rc;

use gpui::{App, Entity};
use sgd_workspace::shell::ComposerViewModel;

use crate::controls::menu::{MenuChoice, MenuItemSpec};

pub(super) fn entries(composer: &Entity<ComposerViewModel>, cx: &App) -> Vec<MenuChoice> {
    composer
        .read(cx)
        .identity_options(cx)
        .into_iter()
        .enumerate()
        .map(|(index, option)| {
            if option.is_separator {
                return MenuChoice::Separator;
            }
            if let Some(id) = option.command_id {
                return MenuChoice::Command(id);
            }
            let choice = option.choice.clone();
            let composer = composer.clone();
            MenuChoice::Item(MenuItemSpec {
                id: format!("identity-{index}").into(),
                label: option.label.into(),
                detail: option.detail.filter(|detail| !detail.is_empty()).map(Into::into),
                gesture: None,
                tooltip: Default::default(),
                enabled: true,
                checked: Some(option.is_checked),
                run: Rc::new(move |_, cx| {
                    if let Some(choice) = choice.clone() {
                        composer.update(cx, |composer, cx| composer.choose(choice, cx));
                    }
                }),
            })
        })
        .collect()
}
