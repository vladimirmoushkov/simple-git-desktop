//! The cherry-pick banner: an amber band across the window under the status row while a cherry-pick is stopped.
//! Owner: agent C (docs/RUST.md, "Views").
//!
//! TODO(port): `Views/CherryPickBannerView.axaml(.cs)` over `CherryPickBanner` (`shell.cherry_pick()`): shown while
//! `is_visible`; the headline, the steps ("✓ applied · ✗ stopped on · n more after it"), the explanation, and
//! Continue, Skip and Abort bound to their commands (`cherry_pick_commands`). The band's colours are palette tokens
//! (add them to `design/palette.json` if missing).

use gpui::{Context, Entity, IntoElement, Render, Subscription, Window, div};
use sgd_workspace::workflow::CherryPickBanner;

use crate::views::redraw_on;

/// An entity the window shows between the status row and the body, uncached.
pub struct CherryPickBannerView {
    banner: Entity<CherryPickBanner>,
    _subscriptions: Vec<Subscription>,
}

impl CherryPickBannerView {
    pub fn new(banner: Entity<CherryPickBanner>, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![redraw_on(&banner, cx)];
        CherryPickBannerView { banner, _subscriptions: subscriptions }
    }
}

impl Render for CherryPickBannerView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Nothing yet, also while `is_visible` (an empty div takes no room in the window's column).
        let _ = self.banner.read(cx).is_visible();
        div()
    }
}
