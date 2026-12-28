//! The flyout of the repository, worktree and branch chips. Port of `Controls/SelectorPanel.axaml(.cs)` (`SelectorPanel`
//! and `SelectorFlyout`) over `sgd_workspace::selectors::SelectorViewModel`: a filter field that has the focus (typing
//! filters, Down and Up move the highlight, Page Down and Page Up eight rows, Enter accepts, Escape closes), rows with
//! a title, a muted detail, tags and a secondary line, row actions on the highlighted row, labelled footer commands,
//! and the empty, loading and error message.
//!
//! - Generic over the row type through `FlyoutRow` (what a row action runs on: `HeaderActions::run_row_action`).
//! - Rows are fixed-height (35 px, 46 px with a second line) so the rows below one never move when its actions show,
//!   and only the rows near the viewport are built (C#: the virtualized `ListBox`).
//! - One active row: the pointer entering a row highlights it, as in a native menu, and the highlighted row is the one
//!   whose actions show. Leaving it for its own buttons, the gaps, the filter or outside the flyout changes nothing,
//!   so the buttons stay until the pointer enters another row, the keyboard moves the highlight or the flyout closes.
//!   A keyboard move under a resting pointer keeps the keyboard's row (GPUI reports no hover after keyboard input).
//! - Deviations: the title, detail and tags share a row by flex shrink (C#'s `ShrinkPanel` narrows the longest
//!   first); C# showed a hovered row's actions on a surface of its own, which vanished on the way to them.

use std::sync::Arc;

use gpui::{
    AnyElement, App, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, ParentElement, Render, ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled,
    Subscription, Window, actions, div, point, prelude::*, px,
};
use sgd_workspace::commands::{CommandRegistry, repository_commands};
use sgd_workspace::header::RowTarget;
use sgd_workspace::selectors::{
    BranchItem, RepositoryItem, SelectorEvent, SelectorItem, SelectorRow, SelectorRowAction, SelectorViewModel,
    WorktreeItem,
};
use sgd_workspace::shell::TitleBarViewModel;

use super::icons::icon_path;
use crate::controls::a11y::{A11y, AccessibleExt as _, LiveSetting};
use crate::controls::access_keys::{self, AccessKeys, Marked};
use crate::controls::button::{Press, ring_visible};
use crate::kit::{self, icon, middle_text, probe, tag, tip};
use crate::palette::Palette;
use crate::text_input::{TextInput, TextInputEvent, field_frame};
use crate::views::command;

actions!(sg_selector, [SelectNext, SelectPrev, PageDown, PageUp, NextStop, PreviousStop, CloseFlyout]);

/// Binds the keys of the title bar: the flyouts' list and the sync button.
pub fn bind_keys(cx: &mut App) {
    super::sync_button::bind_keys(cx);
    cx.bind_keys([
        gpui::KeyBinding::new("down", SelectNext, Some("SgSelector")),
        gpui::KeyBinding::new("up", SelectPrev, Some("SgSelector")),
        gpui::KeyBinding::new("pagedown", PageDown, Some("SgSelector")),
        gpui::KeyBinding::new("pageup", PageUp, Some("SgSelector")),
        gpui::KeyBinding::new("tab", NextStop, Some("SgSelector")),
        gpui::KeyBinding::new("shift-tab", PreviousStop, Some("SgSelector")),
        gpui::KeyBinding::new("escape", CloseFlyout, Some("SgSelector")),
    ]);
}

/// A row type the flyout shows: what a row action of it runs on.
pub trait FlyoutRow: SelectorRow {
    fn target(item: Arc<Self>) -> RowTarget;
}

impl FlyoutRow for RepositoryItem {
    fn target(item: Arc<Self>) -> RowTarget {
        RowTarget::Repository(item)
    }
}

impl FlyoutRow for WorktreeItem {
    fn target(item: Arc<Self>) -> RowTarget {
        RowTarget::Worktree(item)
    }
}

impl FlyoutRow for BranchItem {
    fn target(item: Arc<Self>) -> RowTarget {
        RowTarget::Branch(item)
    }
}

/// A one-line row: the title's line plus the padding the C# row has (5 + 6) and the 22 px minimum of the action buttons.
pub const ROW_HEIGHT: f32 = 35.;
/// A row with a second line (the path, where a branch is checked out).
pub const TWO_LINE_ROW_HEIGHT: f32 = 46.;
/// A row action button's square.
const ACTION_SIZE: f32 = 22.;
/// The most the flyout is high (C#: `MaxHeight` 420).
pub const MAX_HEIGHT: f32 = 420.;
/// How far past the viewport rows are built.
const OVERDRAW: f32 = 140.;
/// Page Up and Page Down.
const PAGE: isize = 8;

fn base<T: SelectorRow>(item: &Arc<T>) -> &SelectorItem {
    (**item).as_ref()
}

fn row_height(item: &SelectorItem) -> f32 {
    if item.has_subtitle() { TWO_LINE_ROW_HEIGHT } else { ROW_HEIGHT }
}

pub struct SelectorPanel<T: FlyoutRow> {
    /// The probe prefix: `repository`, `worktree`, `branch`.
    kind: &'static str,
    model: Entity<SelectorViewModel<T>>,
    title: Entity<TitleBarViewModel>,
    input: Entity<TextInput>,
    width: f32,
    scroll: ScrollHandle,
    focus: FocusHandle,
    /// The highlighted row's buttons and the footer's, by position: Tab goes through them.
    action_focus: Vec<FocusHandle>,
    footer_focus: Vec<FocusHandle>,
    /// The key of the row the list last scrolled to.
    revealed: Option<String>,
    /// The highlight moved to another row: the next frame scrolls it into view.
    reveal_pending: bool,
    _subscriptions: Vec<Subscription>,
}

impl<T: FlyoutRow> EventEmitter<DismissEvent> for SelectorPanel<T> {}

impl<T: FlyoutRow> Focusable for SelectorPanel<T> {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl<T: FlyoutRow> SelectorPanel<T> {
    /// The panel over `model`, which has been opened (`SelectorViewModel::opened`). The filter field takes the focus.
    pub fn new(
        kind: &'static str,
        model: Entity<SelectorViewModel<T>>,
        title: Entity<TitleBarViewModel>,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder = model.read(cx).placeholder().clone();
        let input = cx.new(|cx| TextInput::new(placeholder.clone(), cx).label(placeholder).tab_stop(false));
        let subscriptions = vec![
            cx.subscribe(&input, |this, input, event: &TextInputEvent, cx| match event {
                TextInputEvent::Changed => {
                    let text = input.read(cx).text().to_string();
                    this.model.update(cx, |model, cx| model.set_filter(&text, cx));
                }
                TextInputEvent::Confirm => SelectorViewModel::accept(&this.model, None, cx),
                TextInputEvent::Cancel => cx.emit(DismissEvent),
            }),
            cx.observe(&model, |this, _, cx| {
                this.reveal_highlight(cx);
                cx.notify();
            }),
            cx.subscribe(&model, |_, _, event: &SelectorEvent, cx| match event {
                SelectorEvent::CloseRequested => cx.emit(DismissEvent),
                SelectorEvent::ReadBusy => {}
            }),
            // Row actions follow the operations (a write disables them).
            cx.observe(&title, |_, _, cx| cx.notify()),
        ];
        let focus = cx.focus_handle();
        window.focus(&input.read(cx).focus_handle(cx), cx);
        let mut this = Self {
            kind,
            model,
            title,
            input,
            width,
            scroll: ScrollHandle::new(),
            focus,
            action_focus: Vec::new(),
            footer_focus: Vec::new(),
            revealed: None,
            reveal_pending: false,
            _subscriptions: subscriptions,
        };
        this.reveal_highlight(cx);
        this
    }

    /// The filter field's focus.
    pub fn filter_focus(&self, cx: &App) -> FocusHandle {
        self.input.read(cx).focus_handle(cx)
    }

    pub fn model(&self) -> &Entity<SelectorViewModel<T>> {
        &self.model
    }

    /// Asks the next frame to scroll the highlighted row into view when the highlight moved to another row. Only a
    /// frame knows the list's height: it grows when the rows arrive behind the cached ones, and the last frame's
    /// height once scrolled the current branch out of view at the top of a long list.
    fn reveal_highlight(&mut self, cx: &mut Context<Self>) {
        let key = self.model.read(cx).highlighted().map(|item| base(item).key.clone());
        if key == self.revealed {
            return;
        }
        self.revealed = key;
        self.reveal_pending = true;
    }

    /// Tab stays in the flyout: the filter, the highlighted row's buttons, the footer, and round again. Only what
    /// can be pressed is a stop. "Compare branches" stands before the row's other buttons and comes after them here: it
    /// is the newest, and the others keep both their places and their keys.
    fn move_stop(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let mut stops = vec![self.filter_focus(cx)];
        let header = self.title.read(cx).actions().cloned();
        if let (Some(item), Some(header)) = (self.model.read(cx).highlighted().cloned(), header) {
            let target = T::target(item.clone());
            let compares = |action: &SelectorRowAction| action.command == repository_commands::COMPARE_BRANCHES;
            let (last, first): (Vec<_>, Vec<_>) =
                base(&item).actions.iter().enumerate().partition(|(_, action)| compares(action));
            for (n, action) in first.into_iter().chain(last) {
                if header.read(cx).gates().can_run(&action.command, Some(&target), cx) {
                    stops.extend(self.action_focus.get(n).cloned());
                }
            }
        }
        for (n, id) in self.model.read(cx).footer().to_vec().iter().enumerate() {
            if command::command(id, cx).enabled {
                stops.extend(self.footer_focus.get(n).cloned());
            }
        }
        let at = stops.iter().position(|stop| stop.is_focused(window)).unwrap_or(0);
        let step = if forward { 1 } else { stops.len() - 1 };
        window.focus(&stops[(at + step) % stops.len()], cx);
        cx.notify();
    }

    fn next_stop(&mut self, _: &NextStop, window: &mut Window, cx: &mut Context<Self>) {
        self.move_stop(true, window, cx);
    }

    fn previous_stop(&mut self, _: &PreviousStop, window: &mut Window, cx: &mut Context<Self>) {
        self.move_stop(false, window, cx);
    }

    fn close(&mut self, _: &CloseFlyout, _window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(DismissEvent);
    }

    fn select_next(&mut self, _: &SelectNext, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.filter_focus(cx), cx);
        self.model.update(cx, |model, cx| model.move_by(1, cx));
    }

    fn select_prev(&mut self, _: &SelectPrev, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.filter_focus(cx), cx);
        self.model.update(cx, |model, cx| model.move_by(-1, cx));
    }

    fn page_down(&mut self, _: &PageDown, _window: &mut Window, cx: &mut Context<Self>) {
        self.model.update(cx, |model, cx| model.move_by(PAGE, cx));
    }

    fn page_up(&mut self, _: &PageUp, _window: &mut Window, cx: &mut Context<Self>) {
        self.model.update(cx, |model, cx| model.move_by(-PAGE, cx));
    }

    /// One row. `position` is its place among the visible rows.
    #[allow(clippy::too_many_arguments)]
    fn row(
        &self,
        position: usize,
        count: usize,
        item: &Arc<T>,
        highlighted: bool,
        registry: Option<&Entity<CommandRegistry>>,
        palette: &Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let data = base(item);
        let palette = *palette;
        let height = row_height(data);
        let model = self.model.clone();
        let chosen = item.clone();
        let muted_title = !data.is_enabled;
        // Only the highlighted row has its buttons (in the accessibility tree too). The other rows keep their room
        // with empty boxes of the same size, so a row's text never moves when its buttons come, and nothing there
        // catches the pointer: entering a row anywhere, its buttons' room included, highlights it.
        let actions: Vec<AnyElement> = match registry {
            Some(registry) if highlighted => self.row_actions(position, item, registry, &palette, window, cx),
            Some(_) => {
                data.actions.iter().map(|_| div().flex_none().size(px(ACTION_SIZE)).into_any_element()).collect()
            }
            None => Vec::new(),
        };
        let has_actions = !actions.is_empty();
        let entered = item.clone();
        let tooltip = data.tooltip.clone();
        let row = div()
            .id(("selector-row", position))
            .a11y(A11y::option(data.accessible_name(), position, count, highlighted))
            .relative()
            .flex_none()
            .h(px(height))
            .mx(px(4.))
            .rounded(px(4.))
            .pl(px(if data.is_nested { 12. + 20. } else { 12. }))
            .pr(px(6.))
            // The C# row pads 5 above and 6 below its 22 px minimum: the text sits a pixel above the middle.
            .pb(px(2.))
            .flex()
            .flex_row()
            .items_center()
            .cursor_pointer()
            .when(highlighted, |d| d.bg(palette.row_selected_inactive))
            .on_click(move |_, _, cx| SelectorViewModel::accept(&model, Some(chosen.clone()), cx))
            // Entering highlights; leaving does nothing (the row stays active until another row is entered). The
            // highlighted row's buttons occlude it, so moving onto them reports a leave, which must not hide them.
            // The row is under the pointer already, so the list does not scroll to it (a row cut at an edge would
            // otherwise move under a resting pointer).
            .on_hover(cx.listener(move |this, hover: &bool, _, cx| {
                if *hover {
                    this.revealed = Some(base(&entered).key.clone());
                    this.model.update(cx, |model, cx| model.set_highlighted(Some(&entered), cx));
                }
            }))
            .when(highlighted, |d| {
                d.child(
                    div()
                        .absolute()
                        .left(px(0.))
                        .top(px(5.))
                        .bottom(px(5.))
                        .w(px(2.))
                        .rounded(px(1.))
                        .bg(palette.accent),
                )
            })
            .child(probe(format!("selector:{}:row:{position}", self.kind)))
            .child(
                div()
                    .id(("selector-row-text", position))
                    .flex_1()
                    .min_w(px(0.))
                    .h_full()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .justify_center()
                    // The row's tooltip is on its text, not on the row: GPUI keeps a shown tooltip while the pointer is
                    // inside its element, so on the row's buttons the row's tooltip would stay over them.
                    .when_some(tooltip, |d, text| d.tooltip(tip(text)))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.))
                            .min_w(px(0.))
                            // A long name keeps both ends (the row's tooltip has it whole).
                            .child(
                                div().min_w(px(0.)).max_w(px(260.)).flex().child(
                                    middle_text(
                                        data.title.clone(),
                                        if muted_title { palette.text_muted } else { palette.text },
                                    )
                                    .weight(gpui::FontWeight::SEMIBOLD),
                                ),
                            )
                            .children(data.detail.clone().filter(|detail| !detail.is_empty()).map(|detail| {
                                // A short detail ("main") stays whole; the long name beside it gives way.
                                let short = detail.chars().count() <= 20;
                                div()
                                    .min_w(px(0.))
                                    .max_w(px(200.))
                                    .truncate()
                                    .when(short, |d| d.flex_none())
                                    .text_color(palette.text_muted)
                                    .child(detail)
                            }))
                            .children(data.tags.iter().map(|text| tag(text.clone(), &palette))),
                    )
                    .children(data.subtitle.clone().filter(|subtitle| !subtitle.is_empty()).map(|subtitle| {
                        // A path keeps its first characters and its end ("C:\Users…\orchard").
                        div()
                            .min_w(px(0.))
                            .flex()
                            .child(middle_text(subtitle, palette.text_muted).keep_head(8).size(11.))
                    })),
            )
            .when(has_actions, |d| {
                d.child(div().flex().flex_row().gap(px(2.)).flex_none().ml(px(8.)).children(actions))
            });
        row.into_any_element()
    }

    /// The row's actions as buttons: named and with a tooltip, disabled where the command cannot run for the row.
    fn row_actions(
        &self,
        position: usize,
        item: &Arc<T>,
        registry: &Entity<CommandRegistry>,
        palette: &Palette,
        window: &Window,
        cx: &App,
    ) -> Vec<AnyElement> {
        let data = base(item);
        let registry = registry.read(cx);
        let header = self.title.read(cx).actions().cloned();
        let palette = *palette;
        data.actions
            .iter()
            .enumerate()
            .map(|(n, action)| {
                let command_id = action.command.clone();
                let name = action.accessible_name(registry);
                let tooltip = action.tooltip(registry);
                let path = action.icon(registry).and_then(|key| icon_path(&key)).unwrap_or("icons/ellipsis.svg");
                let target = T::target(item.clone());
                let enabled = header
                    .as_ref()
                    .is_some_and(|actions| actions.read(cx).gates().can_run(&command_id, Some(&target), cx));
                let run = header.clone();
                let (fg, hover_fg) = if enabled {
                    (palette.text_muted, palette.text)
                } else {
                    (palette.text_disabled, palette.text_disabled)
                };
                let focus = self.action_focus.get(n).cloned();
                let ring = focus.as_ref().is_some_and(|focus| ring_visible(focus, window, cx));
                let press = (command_id.clone(), target.clone(), run.clone());
                kit::icon_button(
                    ("selector-action", position * 8 + n),
                    path,
                    14.,
                    ACTION_SIZE,
                    fg,
                    if enabled { palette.row_selected } else { gpui::transparent_black() },
                    hover_fg,
                    4.,
                )
                // The row's tooltip and click stay off the buttons.
                .occlude()
                .border_1()
                .border_color(if ring { palette.focus_ring } else { gpui::transparent_black() })
                .when_some(focus, |d, focus| d.track_focus(&focus))
                .key_context("SgButton")
                .on_action(move |_: &Press, _, cx| {
                    let (id, target, actions) = &press;
                    if enabled && let Some(actions) = actions {
                        actions.update(cx, |actions, cx| {
                            actions.run_row_action(id, target.clone(), cx);
                        });
                    }
                })
                .a11y(A11y::button(name).disabled(!enabled))
                .tooltip(tip(tooltip))
                .child(probe(format!("selector:{}:action:{position}:{n}", self.kind)))
                .on_click(move |_, _, cx| {
                    if enabled && let Some(actions) = &run {
                        let (id, target) = (command_id.clone(), target.clone());
                        actions.update(cx, |actions, cx| {
                            actions.run_row_action(&id, target, cx);
                        });
                    }
                })
                .into_any_element()
            })
            .collect()
    }
}

impl<T: FlyoutRow> Render for SelectorPanel<T> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *Palette::get(cx);
        let registry = command::registry(cx);
        let rows_actions = self.model.read(cx).highlighted().map_or(0, |item| base(item).actions.len());
        let footers = self.model.read(cx).footer().len();
        for (handles, wanted) in [(&mut self.action_focus, rows_actions), (&mut self.footer_focus, footers)] {
            while handles.len() < wanted {
                handles.push(cx.focus_handle().tab_stop(true));
            }
        }
        let model = self.model.read(cx);
        let visible: Vec<Arc<T>> = model.visible().to_vec();
        let highlighted = model.highlighted_index();
        let message = model.message();
        let footer: Vec<SharedString> = model.footer().to_vec();
        let list_name = model.name().clone();
        let highlighted_name: SharedString =
            model.highlighted().map(|item| base(item).accessible_name()).unwrap_or_default().into();
        let count = visible.len();

        // The rows near the viewport; the others are one spacer above and one below.
        let heights: Vec<f32> = visible.iter().map(|item| row_height(base(item))).collect();
        let total: f32 = heights.iter().sum();
        // The list is never taller than the flyout. The last frame's height is no guide: the list grows when the rows
        // arrive behind the cached ones, and an empty list's few pixels once made the current branch look far away.
        let viewport = MAX_HEIGHT;
        // A highlighted row far outside the rows drawn below: jump near it first, so that it is drawn.
        if self.reveal_pending
            && let Some(index) = highlighted.filter(|index| *index < count)
        {
            let top: f32 = heights[..index].iter().sum();
            let bottom = top + heights[index];
            let scrolled = -f32::from(self.scroll.offset().y);
            if bottom < scrolled - OVERDRAW || top > scrolled + viewport + OVERDRAW {
                let target = if top < scrolled { top } else { (bottom - viewport).max(0.) };
                self.scroll.set_offset(point(px(0.), px(-target)));
            }
        }
        let scrolled = -f32::from(self.scroll.offset().y);
        let (mut first, mut last, mut above) = (0, count, 0.);
        if total > viewport + 2. * OVERDRAW {
            let (mut top, mut start) = (0., None);
            for (index, height) in heights.iter().enumerate() {
                if start.is_none() && top + height >= scrolled - OVERDRAW {
                    start = Some((index, top));
                }
                if top > scrolled + viewport + OVERDRAW {
                    last = index;
                    break;
                }
                top += height;
            }
            (first, above) = start.unwrap_or((0, 0.));
        }
        let below = total - above - heights[first.min(count)..last.min(count)].iter().sum::<f32>();
        // GPUI scrolls the least that shows the whole row, with this frame's heights (the list's first child is the
        // spacer above the rows).
        if self.reveal_pending {
            self.reveal_pending = false;
            if let Some(index) = highlighted.filter(|index| (first..last.min(count)).contains(index)) {
                self.scroll.scroll_to_item(index - first + 1);
            }
        }
        let rows: Vec<AnyElement> = (first..last.min(count))
            .map(|position| {
                self.row(
                    position,
                    count,
                    &visible[position],
                    highlighted == Some(position),
                    registry.as_ref(),
                    &palette,
                    window,
                    cx,
                )
            })
            .collect();

        let search = field_frame(&self.input, Some(kit::ic::SEARCH), window, cx);
        let footer_buttons: Vec<AnyElement> = footer
            .iter()
            .enumerate()
            .map(|(n, id)| {
                let view = command::command(id, cx);
                let (label, enabled) = (view.label.clone(), view.enabled);
                let path = registry
                    .as_ref()
                    .and_then(|registry| registry.read(cx).get(id).and_then(|command| command.icon().cloned()))
                    .and_then(|key| icon_path(&key))
                    .unwrap_or("icons/plus.svg");
                let id: SharedString = id.clone();
                // C#: the footer's `AccessText` ("_Add existing…"): Alt plus the letter presses it while the flyout is
                // open; the letter shows underlined while Alt is held.
                let marked = registry
                    .as_ref()
                    .filter(|registry| registry.read(cx).get(&id).is_some())
                    .map(|registry| Marked::parse(&registry.read(cx).access_text(&id)))
                    .filter(|marked| marked.key().is_some());
                if let (Some(key), true) = (marked.as_ref().and_then(Marked::key), enabled) {
                    let command_id = id.clone();
                    AccessKeys::register(
                        cx,
                        key,
                        Some(&self.focus),
                        std::rc::Rc::new(move |window, cx| {
                            command::execute(&command_id, window, cx);
                        }),
                    );
                }
                let mut a11y = registry
                    .as_ref()
                    .and_then(|registry| registry.read(cx).get(&id).map(|c| A11y::command(c, None)))
                    .unwrap_or_else(|| A11y::button(label.clone()));
                if let Some(marked) = &marked {
                    let help = access_keys::help_with(Some(&view.description), marked);
                    a11y = a11y.help(help.unwrap_or_else(|| view.description.clone()));
                }
                let focus = self.footer_focus.get(n).cloned();
                let ring = focus.as_ref().is_some_and(|focus| ring_visible(focus, window, cx));
                let pressed = id.clone();
                div()
                    .id(("selector-footer", n))
                    .a11y(a11y)
                    .border_1()
                    .border_color(if ring { palette.focus_ring } else { gpui::transparent_black() })
                    .when_some(focus, |d, focus| d.track_focus(&focus))
                    .key_context("SgButton")
                    .on_action(move |_: &Press, window, cx| {
                        if enabled {
                            command::execute(&pressed, window, cx);
                        }
                    })
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .h(px(30.))
                    .px(px(10.))
                    .rounded(px(6.))
                    .when(enabled, |d| d.cursor_pointer().hover(move |s| s.bg(palette.row_hover)))
                    .text_color(if enabled { palette.text } else { palette.text_disabled })
                    .tooltip(tip(view.tooltip.clone()))
                    .child(probe(format!("selector:{}:footer:{n}", self.kind)))
                    .child(icon(path, 15., if enabled { palette.text_muted } else { palette.text_disabled }))
                    .child(match &marked {
                        Some(marked) => marked.element(access_keys::shown(window)),
                        None => label.into_any_element(),
                    })
                    .on_click(move |_, window, cx| {
                        if enabled {
                            command::execute(&id, window, cx);
                        }
                    })
                    .into_any_element()
            })
            .collect();

        div()
            .key_context("SgSelector")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::select_prev))
            .on_action(cx.listener(Self::page_down))
            .on_action(cx.listener(Self::page_up))
            .on_action(cx.listener(Self::next_stop))
            .on_action(cx.listener(Self::previous_stop))
            .on_action(cx.listener(Self::close))
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(DismissEvent)))
            // A press on a row or on the panel's own room leaves the keyboard in the filter field: without this the
            // panel takes it, and Escape, Enter and typing go nowhere.
            .on_any_mouse_down(|_, window, _| window.prevent_default())
            .occlude()
            .w(px(self.width))
            .max_h(px(MAX_HEIGHT))
            .flex()
            .flex_col()
            .rounded(px(8.))
            .overflow_hidden()
            .bg(palette.raised_bg)
            .border_1()
            .border_color(palette.popup_line)
            .shadow_lg()
            .text_size(px(13.))
            .text_color(palette.text)
            .child(
                div()
                    .relative()
                    .flex_none()
                    .mx(px(8.))
                    .mt(px(8.))
                    .mb(px(6.))
                    .child(search)
                    .child(probe(format!("selector:{}:filter", self.kind))),
            )
            .child(
                div()
                    .id("selector-rows")
                    // The highlighted row is the list's value: the focus stays in the filter field, which the rows are
                    // not inside (an active descendant needs the focused element to contain it).
                    .a11y(A11y::list(list_name, count).value(highlighted_name))
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .pb(px(4.))
                    .child(div().h(px(above)).flex_none())
                    .children(rows)
                    .child(div().h(px(below.max(0.))).flex_none())
                    .children(message.map(|text| {
                        div()
                            .id("selector-message")
                            .a11y(A11y::status(text.clone(), LiveSetting::Polite))
                            .px(px(16.))
                            .pt(px(14.))
                            .pb(px(18.))
                            .text_size(px(12.))
                            .text_color(palette.text_muted)
                            .flex()
                            .justify_center()
                            .text_center()
                            .child(text)
                    })),
            )
            .when(!footer_buttons.is_empty(), |d| {
                d.child(kit::hline(palette.line)).child(div().flex_none().p(px(4.)).children(footer_buttons))
            })
    }
}
