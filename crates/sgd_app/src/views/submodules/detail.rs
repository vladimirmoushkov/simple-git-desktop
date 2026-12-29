//! A submodule's detail in the comparison column (a selected submodule row, or a row of the Submodules list): its
//! commits instead of a diff. Port of `Views/SubmoduleDetailView.axaml(.cs)` over `SubmodulesWorkflow::detail`
//! (`SubmoduleDetail`): the 40 px header (name, "submodule", the two commits as a range), the subtitle and summary,
//! the recorded and the checked-out commit with their subjects, the commits between them in a bordered list, the
//! "changed inside" text, the warning's amber edge and the actions (Initialize, Open, Stage the new pointer, Pull
//! latest, Check out recorded), each bound to its command so its blocked reason is its tooltip.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use gpui::{
    AnyElement, App, Context, Entity, FocusHandle, IntoElement, ParentElement, Pixels, Render, Role, SharedString,
    Styled, Subscription, TextRun, Window, div, prelude::*, px,
};
use sgd_workspace::commands::submodule_commands;
use sgd_workspace::workflow::{CommitItem, SubmoduleCommitLine, SubmoduleDetail, SubmodulesWorkflow};

use crate::assets::MONO_FONT;
use crate::controls::ButtonKind;
use crate::controls::a11y::{A11y, AccessibleExt as _};
use crate::controls::button::ring_visible;
use crate::kit::{hline, ic, icon, tip};
use crate::palette::Palette;
use crate::views::sidebar_pane::{command_button, probed, text_node};
use crate::views::{ages, command, redraw_on};

/// An entity the window shows in the comparison column, uncached (C#: `MainWindow`'s `SubmoduleDetail`).
pub struct SubmoduleDetailView {
    list: Entity<SubmodulesWorkflow>,
    /// One handle per action button, in `ACTIONS` order, and the body's own: where F6 goes when no action is shown
    /// (C#: `FocusTarget`).
    action_focus: Vec<FocusHandle>,
    body_focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

/// The action buttons by name, the order of `SubmoduleDetailView::action_focus` (Open may be shown first or after
/// Stage the new pointer, never twice).
const ACTIONS: [&str; 5] = ["initialize", "open", "stage-pointer", "pull-latest", "check-out-recorded"];

/// One action button as the detail shows it.
struct Action {
    name: &'static str,
    command_id: &'static str,
    text: String,
    kind: ButtonKind,
}

impl SubmoduleDetailView {
    pub fn new(list: Entity<SubmodulesWorkflow>, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = vec![redraw_on(&list, cx)];
        // The action buttons read the commands' state (a write in progress, the labels that name the submodule).
        if let Some(registry) = command::registry(cx) {
            subscriptions.push(redraw_on(&registry, cx));
        }
        SubmoduleDetailView {
            list,
            action_focus: ACTIONS.iter().map(|_| cx.focus_handle().tab_stop(true)).collect(),
            body_focus: cx.focus_handle().tab_stop(true),
            _subscriptions: subscriptions,
        }
    }

    /// Where F6 takes focus: the first action shown (the primary one first), else the body (C#:
    /// `SubmoduleDetailView.FocusTarget`). None while that action cannot run: `MovePaneFocus` skips a disabled target.
    pub fn focus_target(&self, cx: &App) -> Option<FocusHandle> {
        let detail = self.list.read(cx).detail().clone();
        let actions = actions_of(&detail);
        let first = actions.iter().find(|action| action.kind == ButtonKind::Primary).or_else(|| actions.first());
        match first {
            Some(action) => {
                let at = ACTIONS.iter().position(|name| *name == action.name)?;
                command::command(action.command_id, cx).enabled.then(|| self.action_focus[at].clone())
            }
            None => Some(self.body_focus.clone()),
        }
    }

    /// The detail replaces the comparison pane (C#: `SubmodulesWorkflow.DetailVisible`).
    pub fn is_shown(&self, cx: &App) -> bool {
        self.list.read(cx).detail_visible()
    }
}

/// The width of `text` in the window's text style at `size` px.
fn text_width(window: &Window, text: &str, size: f32) -> Pixels {
    let style = window.text_style();
    let text: SharedString = text.to_string().into();
    let run = TextRun {
        len: text.len(),
        font: style.font(),
        color: style.color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window.text_system().shape_line(text, px(size), &[run], None).width
}

impl Render for SubmoduleDetailView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *Palette::get(cx);
        let detail = self.list.read(cx).detail().clone();
        // The endpoints' label column is as wide as the wider label (C#: an `Auto` column) plus 16 px.
        let label_width = [detail.from.as_ref(), detail.to.as_ref()]
            .into_iter()
            .flatten()
            .map(|line| text_width(window, &line.label, 12.))
            .fold(px(0.), Pixels::max)
            + px(16.);
        let header = div()
            .flex_none()
            .h(px(40.))
            .mx(px(14.))
            .flex()
            .flex_row()
            .items_center()
            .child(
                div()
                    .id("submodule-detail-title")
                    .min_w(px(0.))
                    .truncate()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(detail.name.clone()),
            )
            .when(!detail.name.is_empty(), |d| {
                d.child(div().flex_none().ml(px(8.)).text_color(palette.text_muted).child("submodule"))
            })
            .when(detail.has_range(), |d| {
                d.child(
                    div()
                        .flex_none()
                        .ml(px(14.))
                        .font_family(MONO_FONT)
                        .text_size(px(12.))
                        .text_color(palette.text_muted)
                        .child(detail.range_text.clone()),
                )
            });
        let body = body(&detail, label_width, &self.action_focus, &palette, cx);
        // The body is a tab stop (it scrolls); it has no edge of its own, so its ring is just inside it.
        let ring = ring_visible(&self.body_focus, window, cx).then(|| {
            let line = div().size_full().border(px(1.5)).border_color(palette.focus_ring);
            div()
                .absolute()
                .top(px(1.))
                .left(px(1.))
                .right(px(1.))
                .bottom(px(1.))
                .child(crate::kit::probe("submodule-body-ring"))
                .child(line)
        });
        let scroll = div()
            .id("submodule-detail-body")
            .track_focus(&self.body_focus)
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .child(div().p(px(16.)).child(body));
        let body = div().relative().flex_1().min_h(px(0.)).flex().flex_col().child(scroll).children(ring);
        div().size_full().flex().flex_col().bg(palette.surface_bg).child(header).child(hline(palette.line)).child(body)
    }
}

fn secondary(text: &str, kind: &'static str, palette: &Palette) -> AnyElement {
    div().text_size(px(12.)).text_color(palette.text_muted).child(text_node(kind, text.to_string())).into_any_element()
}

fn body(
    detail: &SubmoduleDetail,
    label_width: Pixels,
    focus: &[FocusHandle],
    palette: &Palette,
    cx: &App,
) -> impl IntoElement + use<> {
    let palette = *palette;
    let now = ages::now(cx);
    div()
        .max_w(px(760.))
        .flex()
        .flex_col()
        .gap(px(12.))
        .when(!detail.subtitle.is_empty(), |d| d.child(secondary(&detail.subtitle, "submodule-subtitle", &palette)))
        .when(!detail.summary.is_empty(), |d| {
            d.child(div().child(text_node("submodule-summary", detail.summary.clone())))
        })
        .when(detail.is_loading(), |d| d.child(secondary(&detail.loading_text, "submodule-loading", &palette)))
        .when(detail.has_from(), |d| d.child(endpoints(detail, label_width, now, &palette)))
        .when(detail.has_distance(), |d| d.child(distance(detail, now, &palette)))
        .when(detail.has_inside(), |d| d.child(div().child(text_node("submodule-inside", detail.inside_text.clone()))))
        .when(detail.has_warning(), |d| d.child(warning(&detail.warning, &palette)))
        .child(actions(detail, focus, cx))
}

/// The two commits: label, short ID, subject, then author and age.
fn endpoints(
    detail: &SubmoduleDetail,
    label_width: Pixels,
    now: DateTime<Utc>,
    palette: &Palette,
) -> impl IntoElement + use<> {
    let palette = *palette;
    let line = move |index: usize, line: &SubmoduleCommitLine| {
        div()
            .flex()
            .flex_row()
            .when(index > 0, |d| d.mt(px(8.)))
            .child(
                div()
                    .flex_none()
                    .w(label_width)
                    .mt(px(2.))
                    .text_size(px(12.))
                    .text_color(palette.text_muted)
                    .child(line.label.clone()),
            )
            .child(
                div()
                    .id(("submodule-endpoint", index))
                    .a11y(A11y::group(line.accessible_name(now)))
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_none()
                                    .font_family(MONO_FONT)
                                    .text_size(px(12.))
                                    .child(line.short_id.clone()),
                            )
                            .child(div().min_w(px(0.)).truncate().child(line.subject.clone())),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(palette.text_muted)
                            .min_w(px(0.))
                            .truncate()
                            .child(line.meta(now)),
                    ),
            )
    };
    div()
        .flex()
        .flex_col()
        .children(detail.from.as_ref().map(|from| line(0, from)))
        .children(detail.to.as_ref().map(|to| line(1, to)))
}

/// "3 commits ahead of the recorded commit:", the commits between them and "and 12 more".
fn distance(detail: &SubmoduleDetail, now: DateTime<Utc>, palette: &Palette) -> impl IntoElement + use<> {
    let palette = *palette;
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(secondary(&detail.distance_text, "submodule-distance", &palette))
        .when(detail.has_commits(), |d| {
            d.child(
                div()
                    .id("submodule-commits")
                    .a11y(A11y::new(Role::List, "Commits"))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(palette.line)
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .children(
                        detail.commits.iter().enumerate().map(|(ix, commit)| commit_row(ix, commit, now, &palette)),
                    ),
            )
        })
        .when(detail.has_more(), |d| {
            d.child(
                div()
                    .ml(px(12.))
                    .text_size(px(11.))
                    .text_color(palette.text_muted)
                    .child(text_node("submodule-more", detail.more_text.clone())),
            )
        })
}

/// One commit of the list: the subject and under it the byline; a hairline below.
fn commit_row(ix: usize, commit: &Arc<CommitItem>, now: DateTime<Utc>, palette: &Palette) -> impl IntoElement + use<> {
    div()
        .id(("submodule-commit", ix))
        .a11y(A11y::new(Role::ListItem, commit.accessible_name(now)))
        .px(px(12.))
        .py(px(7.))
        .border_b_1()
        .border_color(palette.line)
        .flex()
        .flex_col()
        .gap(px(2.))
        .tooltip(tip(commit.tooltip.clone()))
        .child(div().min_w(px(0.)).truncate().child(commit.subject.clone()))
        .child(div().min_w(px(0.)).truncate().text_size(px(11.)).text_color(palette.text_muted).child(commit.meta(now)))
}

/// A commit others cannot fetch, or commits a checkout would leave behind: the warning's amber edge.
fn warning(text: &str, palette: &Palette) -> impl IntoElement + use<> {
    div()
        .id("submodule-warning")
        .flex()
        .flex_row()
        .px(px(12.))
        .py(px(8.))
        .rounded(px(6.))
        .border_1()
        .border_color(palette.warning_line)
        .bg(palette.warning_soft)
        .child(div().flex_none().mt(px(2.)).mr(px(8.)).child(icon(ic::WARNING, 14., palette.warning)))
        .child(div().flex_1().min_w(px(0.)).child(text_node("submodule-warning-text", text.to_string())))
}

/// The actions, the primary one first: Initialize, Open (primary in the list), Stage the new pointer, Open, Pull
/// latest, Check out the recorded commit.
fn actions_of(detail: &SubmoduleDetail) -> Vec<Action> {
    let kind = |primary: bool| if primary { ButtonKind::Primary } else { ButtonKind::Secondary };
    let open_text = format!("Open {}", detail.name);
    let mut actions = Vec::new();
    let mut add = |name: &'static str, command_id: &'static str, text: String, kind: ButtonKind| {
        actions.push(Action { name, command_id, text, kind });
    };
    if detail.show_initialize {
        add("initialize", submodule_commands::INITIALIZE, "Initialize".into(), ButtonKind::Primary);
    }
    if detail.show_open_first() {
        add("open", submodule_commands::OPEN, open_text.clone(), ButtonKind::Primary);
    }
    if detail.show_stage_pointer {
        add(
            "stage-pointer",
            submodule_commands::STAGE_POINTER,
            "Stage the new pointer".into(),
            kind(detail.stage_pointer_is_primary),
        );
    }
    if detail.show_open_after_stage() {
        add("open", submodule_commands::OPEN, open_text, ButtonKind::Secondary);
    }
    if detail.show_pull_latest {
        add("pull-latest", submodule_commands::PULL_LATEST, detail.pull_latest_text.clone(), ButtonKind::Secondary);
    }
    if detail.show_check_out_recorded {
        add(
            "check-out-recorded",
            submodule_commands::CHECK_OUT_RECORDED,
            detail.check_out_recorded_text.clone(),
            ButtonKind::Secondary,
        );
    }
    actions
}

fn actions(detail: &SubmoduleDetail, focus: &[FocusHandle], cx: &App) -> impl IntoElement + use<> {
    let buttons: Vec<AnyElement> = actions_of(detail)
        .into_iter()
        .map(|action| {
            let at = ACTIONS.iter().position(|name| *name == action.name).unwrap_or(0);
            probed(
                format!("detail:{}", action.name),
                command_button(action.name, action.command_id, action.text, action.kind, cx).focus(&focus[at]),
            )
        })
        .collect();
    div().flex().flex_row().flex_wrap().gap(px(8.)).children(buttons)
}
