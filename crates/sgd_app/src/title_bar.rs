//! The chrome band: the 44 px title (repository, worktree and branch chips, sync button, settings, window controls)
//! and the 24 px status row. Ports `Views/TitleBar.axaml` and `Views/StatusBar.axaml`.

use gpui::{
    Anchor, Context, Hsla, IntoElement, ParentElement, SharedString, Stateful, Styled, Window, WindowControlArea,
    anchored, deferred, div, img, point, prelude::*, px,
};

use crate::kit::{ic, icon, icon_button, middle_text, tip};
use crate::palette::Palette;
use crate::workspace::{FlyoutKind, Workspace};

/// What the primary segment of the sync button says (`Header/SyncRules.cs`, without the remotes the proof of
/// concept does not read: a branch with an upstream has a remote).
struct SyncView {
    label: &'static str,
    icon: &'static str,
    counts: String,
    tooltip: String,
}

fn sync_view(status: &sgd_core::RepositoryStatus) -> SyncView {
    let has_upstream = status.upstream.is_some();
    let diverged = status.ahead > 0 && status.behind > 0;
    let counts = match (status.ahead, status.behind) {
        _ if status.operation.is_some() => String::new(),
        (a, b) if a > 0 && b > 0 => format!("↑{a} ↓{b}"),
        (a, _) if a > 0 => format!("↑{a}"),
        (_, b) if b > 0 => format!("↓{b}"),
        _ => String::new(),
    };
    let upstream = status.upstream.clone().unwrap_or_default();
    let (label, icon, tooltip) = if status.operation.is_some() || diverged {
        ("Resolve", ic::TERMINAL, "Resolve it in a terminal".to_string())
    } else if has_upstream && status.ahead > 0 {
        (
            "Push",
            ic::PUSH,
            format!("Push {} commit{} to {upstream}", status.ahead, if status.ahead == 1 { "" } else { "s" }),
        )
    } else if has_upstream && status.behind > 0 {
        ("Pull", ic::PULL, "Fetch and fast-forward this branch".to_string())
    } else if !has_upstream && status.branch.is_some() && status.head.is_some() {
        (
            "Publish",
            "icons/cloud-upload.svg",
            format!("Publish {} to a remote and track it", status.branch.clone().unwrap_or_default()),
        )
    } else {
        ("Fetch", ic::FETCH, "Fetch from the branch's remote".to_string())
    };
    SyncView { label, icon, counts, tooltip }
}

impl Workspace {
    pub(crate) fn render_chrome(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *Palette::get(cx);
        div()
            .flex_none()
            .w_full()
            .h(px(68.))
            .flex()
            .flex_col()
            .bg(palette.chrome_bg)
            .text_color(palette.chrome_text)
            .child(self.render_title(&palette, window, cx))
            .child(self.render_status_row(&palette, cx))
    }

    /// The app icon across the title and status rows (a 56 px picture with 2 px of hover surface around it).
    pub(crate) fn render_app_icon(&self, palette: &Palette) -> impl IntoElement {
        let hover = palette.chrome_hover;
        div()
            .id("app-icon")
            .absolute()
            .left(px(6.))
            .top(px(4.))
            .size(px(60.))
            .p(px(2.))
            .rounded(px(8.))
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .tooltip(tip("Simple Git Desktop on GitHub"))
            .child(img("app-icon.png").size(px(56.)))
    }

    fn render_title(&mut self, palette: &Palette, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let session = self.controller.read(cx).session().cloned();
        let has_session = session.is_some();
        let title = self.title.read(cx);
        let repository = (title.repository_text().clone(), title.repository_tooltip().clone());
        let worktree = (title.worktree_text().clone(), title.worktree_tooltip().clone());
        let branch = (title.branch_text().clone(), title.branch_tooltip().clone());
        let sync = session.as_ref().map(|session| sync_view(&session.status));
        let maximized = window.is_maximized();
        let palette = *palette;

        let repository_chip = self.chip(
            FlyoutKind::Repository,
            "repository-chip",
            ic::REPOSITORY,
            repository,
            has_session,
            &palette,
            window,
            cx,
        );
        let worktree_chip =
            self.chip(FlyoutKind::Worktree, "worktree-chip", ic::WORKTREE, worktree, true, &palette, window, cx);
        let branch_chip = self.chip(FlyoutKind::Branch, "branch-chip", ic::BRANCH, branch, true, &palette, window, cx);

        div()
            .id("title")
            .window_control_area(WindowControlArea::Drag)
            .flex_none()
            .w_full()
            .h(px(44.))
            .flex()
            .flex_row()
            .items_center()
            // Column 0: the repository chip spans the sidebar, after the app icon (72 px) and before the seam.
            .child(div().w(px(383.)).flex_none().pl(px(72.)).pr(px(7.)).flex().child(repository_chip))
            .when(has_session, |row| {
                row.child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .ml(px(8.))
                        .mr(px(32.))
                        .flex()
                        .flex_row()
                        .gap(px(8.))
                        .child(worktree_chip.max_w(px(240.)))
                        .child(branch_chip.max_w(px(300.))),
                )
                .children(sync.map(|sync| self.render_sync(&sync, &palette, window, cx)))
            })
            .when(!has_session, |row| row.child(div().flex_1()))
            .child(
                icon_button(
                    "settings",
                    ic::SETTINGS,
                    16.,
                    30.,
                    palette.chrome_muted,
                    palette.chrome_hover,
                    palette.chrome_text,
                    6.,
                )
                .occlude()
                .mr(px(4.))
                .tooltip(tip("Settings")),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .h_full()
                    .flex_none()
                    .child(caption_button("minimize", ic::CAPTION_MIN, WindowControlArea::Min, false, &palette))
                    .child(caption_button(
                        "maximize",
                        if maximized { ic::CAPTION_RESTORE } else { ic::CAPTION_MAX },
                        WindowControlArea::Max,
                        false,
                        &palette,
                    ))
                    .child(caption_button("close", ic::CAPTION_CLOSE, WindowControlArea::Close, true, &palette)),
            )
    }

    /// One selector chip with its flyout (`Button.chip`: 30 px, medium surface, icon, middle-trimmed name, chevron).
    #[allow(clippy::too_many_arguments)]
    fn chip(
        &mut self,
        kind: FlyoutKind,
        id: &'static str,
        leading: &'static str,
        (text, tooltip): (SharedString, SharedString),
        enabled: bool,
        palette: &Palette,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let open = self.flyout.as_ref().is_some_and(|f| f.kind == kind);
        let (bg, line) = if open {
            (palette.selector_open, palette.selector_line)
        } else {
            (palette.selector_bg, gpui::transparent_black())
        };
        let hover = palette.selector_hover;
        let (muted, fg) = if enabled {
            (palette.selector_muted, palette.selector_text)
        } else {
            (palette.chrome_muted, palette.chrome_muted)
        };
        let chip = div()
            .id(id)
            .occlude()
            .flex()
            .flex_row()
            .items_center()
            .h(px(30.))
            .min_w(px(0.))
            .w_full()
            .pl(px(9.))
            .pr(px(7.))
            .rounded(px(6.))
            .border_1()
            .border_color(line)
            .bg(bg)
            .text_color(fg)
            .when(enabled, |d| d.cursor_pointer().when(!open, |d| d.hover(move |s| s.bg(hover))))
            .child(icon(leading, 16., muted).mr(px(8.)))
            .child(middle_text(text, fg).weight(gpui::FontWeight::SEMIBOLD))
            .child(icon(ic::CHEVRON_DOWN, 14., muted).ml(px(6.)))
            .when(!open, |d| d.tooltip(tip(tooltip)))
            .when(enabled, |d| {
                d.on_click(cx.listener(move |this, _, window, cx| this.toggle_flyout(kind, window, cx)))
            });
        let view = self.flyout.as_ref().filter(|f| f.kind == kind).map(|f| f.view.clone());
        div().relative().min_w(px(0.)).flex().when(kind == FlyoutKind::Repository, |d| d.flex_1()).child(chip).children(
            view.map(|view| {
                deferred(
                    anchored()
                        .anchor(Anchor::TopLeft)
                        .snap_to_window_with_margin(px(8.))
                        .offset(point(px(0.), px(34.)))
                        .child(view),
                )
                .with_priority(1)
            }),
        )
    }

    /// The sync split button: the verb with its counts, and the chevron segment with the Fetch/Pull/Push menu.
    fn render_sync(
        &mut self,
        sync: &SyncView,
        palette: &Palette,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let (bg, hover, fg) = (palette.sync_bg, palette.sync_hover, palette.sync_text);
        let menu_open = self.sync_menu;
        let menu =
            menu_open.then(|| {
                let p = *palette;
                let rows = [
                    (ic::FETCH, "Fetch", "Fetch from the branch's remote"),
                    (ic::PULL, "Pull", "Fetch and fast-forward this branch"),
                    (ic::PUSH, "Push", "Push the commits to the upstream branch"),
                ];
                deferred(
                    anchored()
                        .anchor(Anchor::TopRight)
                        .snap_to_window_with_margin(px(8.))
                        .offset(point(px(0.), px(34.)))
                        .child(
                            div()
                                .occlude()
                                .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                                    this.sync_menu = false;
                                    cx.notify();
                                }))
                                .w(px(300.))
                                .p(px(4.))
                                .rounded(px(8.))
                                .bg(p.raised_bg)
                                .border_1()
                                .border_color(p.popup_line)
                                .shadow_lg()
                                .text_color(p.text)
                                .text_size(px(13.))
                                .children(rows.into_iter().enumerate().map(|(n, (path, label, description))| {
                                    div()
                                        .id(("sync-item", n))
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(10.))
                                        .px(px(10.))
                                        .py(px(5.))
                                        .rounded(px(4.))
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(p.row_hover))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.sync_menu = false;
                                            cx.notify();
                                        }))
                                        .child(icon(path, 15., p.text_muted))
                                        .child(div().flex().flex_col().child(div().child(label)).child(
                                            div().text_size(px(11.)).text_color(p.text_muted).child(description),
                                        ))
                                })),
                        ),
                )
                .with_priority(1)
            });
        let counts = sync.counts.clone();
        div()
            .relative()
            .flex_none()
            .mr(px(6.))
            .flex()
            .flex_row()
            .child(
                div()
                    .id("sync-primary")
                    .occlude()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .h(px(30.))
                    .px(px(10.))
                    .rounded_l(px(6.))
                    .bg(bg)
                    .text_color(fg)
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .tooltip(tip(sync.tooltip.clone()))
                    .child(icon(sync.icon, 15., fg))
                    .child(sync.label)
                    .when(!counts.is_empty(), |d| d.child(div().font_weight(gpui::FontWeight::NORMAL).child(counts))),
            )
            .child(
                div()
                    .id("sync-menu-button")
                    .occlude()
                    .flex()
                    .items_center()
                    .justify_center()
                    .ml(px(1.))
                    .w(px(26.))
                    .h(px(30.))
                    .rounded_r(px(6.))
                    .bg(bg)
                    .text_color(fg)
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .tooltip(tip("Sync options"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sync_menu = !this.sync_menu;
                        cx.notify();
                    }))
                    .child(icon(ic::CHEVRON_DOWN, 14., fg)),
            )
            .children(menu)
    }

    fn render_status_row(&mut self, palette: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *palette;
        let status = self.status.read(cx);
        let path = status.idle_text().clone();
        let error = status.is_error().then(|| (status.error_text().clone(), status.error_tooltip().clone()));
        let busy = status.is_busy().then(|| status.busy_text().clone());
        div()
            .flex_none()
            .w_full()
            .h(px(24.))
            .flex()
            .flex_row()
            .text_size(px(12.))
            .child(
                div()
                    .w(px(383.))
                    .flex_none()
                    .pl(px(76.))
                    .pr(px(7.))
                    .pb(px(4.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .child(
                        div()
                            .id("idle-text")
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_color(palette.chrome_muted)
                            .tooltip(tip(path.clone()))
                            .child(path),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_none()
                            .gap(px(2.))
                            .ml(px(8.))
                            .child(status_button(
                                "open-folder",
                                ic::FOLDER_OPEN,
                                "Open the checkout's folder",
                                &palette,
                            ))
                            .child(status_button(
                                "open-terminal",
                                ic::TERMINAL,
                                "Open a terminal in the checkout",
                                &palette,
                            )),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .pl(px(12.))
                    .pr(px(6.))
                    .pb(px(4.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .when_some(error, |d, (text, tooltip)| {
                        d.child(icon(ic::WARNING, 13., palette.chrome_danger))
                            .child(
                                div()
                                    .id("error-text")
                                    .min_w(px(0.))
                                    .max_w(px(640.))
                                    .truncate()
                                    .text_color(palette.chrome_danger)
                                    .tooltip(tip(tooltip))
                                    .child(text),
                            )
                            .child(status_button("dismiss-error", ic::CLOSE, "Dismiss the error", &palette).on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.run_command(
                                        sgd_workspace::commands::workspace_commands::DISMISS_ERROR,
                                        window,
                                        cx,
                                    )
                                }),
                            ))
                    })
                    .when_some(busy, |d, text| d.child(div().truncate().text_color(palette.chrome_text).child(text))),
            )
    }
}

fn status_button(
    id: &'static str,
    path: &'static str,
    tooltip: &'static str,
    palette: &Palette,
) -> Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .w(px(22.))
        .h(px(20.))
        .rounded(px(4.))
        .cursor_pointer()
        .group("sb")
        .hover({
            let bg = palette.chrome_hover;
            move |s| s.bg(bg)
        })
        .tooltip(tip(tooltip))
        .child(icon(path, 14., palette.chrome_muted).group_hover("sb", {
            let fg = palette.chrome_text;
            move |s| s.text_color(fg)
        }))
}

fn caption_button(
    id: &'static str,
    path: &'static str,
    area: WindowControlArea,
    close: bool,
    palette: &Palette,
) -> Stateful<gpui::Div> {
    let (hover_bg, hover_fg): (Hsla, Hsla) = if close {
        (palette.caption_close_hover, palette.caption_close_text)
    } else {
        (palette.chrome_hover, palette.chrome_text)
    };
    div()
        .id(id)
        .occlude()
        .window_control_area(area)
        .flex()
        .items_center()
        .justify_center()
        .w(px(46.))
        .h_full()
        .group("cap")
        .hover(move |s| s.bg(hover_bg))
        .child(icon(path, 10., palette.chrome_text).group_hover("cap", move |s| s.text_color(hover_fg)))
}
