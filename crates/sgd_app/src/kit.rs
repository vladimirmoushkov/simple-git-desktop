//! Small drawing helpers shared by the views: icons, tooltips, buttons, badges, tags, hairlines and the two text
//! elements that trim by themselves (a middle-trimmed name and a file path with a muted folder).

use std::collections::HashMap;
use std::rc::Rc;

use gpui::{
    AnyView, App, Bounds, Element, ElementId, EntityId, Global, GlobalElementId, Hsla, InspectorElementId, IntoElement,
    LayoutId, Pixels, Render, ShapedLine, SharedString, Size, Stateful, Style, Svg, TextRun, Window, canvas, div,
    point, prelude::*, px, svg,
};

use crate::assets::UI_FONT;
use crate::palette::Palette;

/// A wish to bring the control the keyboard just moved to into sight: its scrolled body asks, and the control, painted
/// between the body's two ends, answers with where it is.
#[derive(Default)]
pub struct Reveal {
    pub wanted: bool,
    pub inside: bool,
    pub found: Option<Bounds<Pixels>>,
}

impl Global for Reveal {}

/// A child of the focused control's (relative) box: says where the control is, when that was asked.
pub fn reveal() -> impl IntoElement {
    canvas(
        |bounds, _, cx| {
            // (whole, not cut to what shows: the keyboard test compares it with the body)
            crate::views::probe::UiBounds::of(cx).record("dialog:focused".into(), bounds);
            if let Some(reveal) = cx.try_global::<Reveal>()
                && reveal.wanted
                && reveal.inside
            {
                cx.global_mut::<Reveal>().found = Some(bounds);
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// Lucide icon paths (served by `assets::Assets`).
pub mod ic {
    pub const REPOSITORY: &str = "icons/folder-git-2.svg";
    pub const WORKTREE: &str = "icons/folder-tree.svg";
    pub const BRANCH: &str = "icons/git-branch.svg";
    pub const CHEVRON_DOWN: &str = "icons/chevron-down.svg";
    /// The combo box's glyph: 12 px wide at size 12, thin (C#: Fluent `ComboBox`).
    pub const CHEVRON_COMBO: &str = "icons/chevron-down-wide.svg";
    pub const CHEVRON_RIGHT: &str = "icons/chevron-right.svg";
    pub const CHEVRON_LEFT: &str = "icons/chevron-left.svg";
    pub const CHEVRON_UP: &str = "icons/chevron-up.svg";
    pub const CHECK: &str = "icons/check.svg";
    pub const MONITOR: &str = "icons/monitor.svg";
    pub const SUN: &str = "icons/sun.svg";
    pub const MOON: &str = "icons/moon.svg";
    pub const USER: &str = "icons/user.svg";
    pub const GLOBE: &str = "icons/globe.svg";
    pub const SUCCESS: &str = "icons/circle-check.svg";
    pub const SPINNER: &str = "icons/loader-circle.svg";
    pub const ERROR: &str = "icons/circle-alert.svg";
    pub const SETTINGS: &str = "icons/settings.svg";
    pub const REFRESH: &str = "icons/rotate-cw.svg";
    pub const PLUS: &str = "icons/plus.svg";
    pub const MINUS: &str = "icons/minus.svg";
    pub const LOCK: &str = "icons/lock.svg";
    pub const SEARCH: &str = "icons/search.svg";
    pub const ARROW_UP: &str = "icons/arrow-up.svg";
    pub const FETCH: &str = "icons/refresh-cw.svg";
    pub const PULL: &str = "icons/arrow-down-to-line.svg";
    pub const PUSH: &str = "icons/arrow-up-from-line.svg";
    pub const FOLDER_OPEN: &str = "icons/folder-open.svg";
    pub const TERMINAL: &str = "icons/square-terminal.svg";
    pub const ARCHIVE: &str = "icons/archive.svg";
    pub const MORE: &str = "icons/ellipsis.svg";
    pub const COPY: &str = "icons/copy.svg";
    pub const FILTER: &str = "icons/list-filter.svg";
    pub const CLOSE: &str = "icons/x.svg";
    pub const UNDO: &str = "icons/undo-2.svg";
    pub const EXPAND: &str = "icons/maximize-2.svg";
    pub const MOVE: &str = "icons/folder-input.svg";
    pub const TRASH: &str = "icons/trash-2.svg";
    pub const WARNING: &str = "icons/triangle-alert.svg";
    pub const CAPTION_MIN: &str = "icons/caption-min.svg";
    pub const CAPTION_MAX: &str = "icons/caption-max.svg";
    pub const CAPTION_RESTORE: &str = "icons/caption-restore.svg";
    pub const CAPTION_CLOSE: &str = "icons/caption-close.svg";
}

pub fn icon(path: &'static str, px_size: f32, color: Hsla) -> Svg {
    svg().path(path).size(px(px_size)).flex_none().text_color(color)
}

/// How far below the pointer a tooltip begins.
pub(crate) const TOOLTIP_BELOW: f32 = 18.;

/// The text, asked for each time the tooltip is drawn.
struct TextTip(Rc<dyn Fn(&App) -> SharedString>);

impl Render for TextTip {
    fn render(&mut self, window: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        // C# hides a button's tooltip when its menu opens; here the tooltip would be drawn on top of the menu's items.
        // A tooltip of something inside an open popup (the pointer is over it) still shows.
        if popup_hides_tooltip(window.mouse_position(), cx) || dialog_hides_tooltip(window.mouse_position(), cx) {
            return div().into_any_element();
        }
        let palette = Palette::get(cx);
        // (a tooltip is not inside the window's root element, so it does not inherit its font)
        let text = div()
            .font_family(UI_FONT)
            .px(px(8.))
            .py(px(5.))
            .rounded(px(6.))
            .bg(palette.tooltip_bg)
            .text_color(palette.tooltip_text)
            .text_size(px(12.))
            .max_w(px(420.))
            .relative()
            .child(probe("tooltip:text"))
            .child((self.0)(cx));
        // GPUI puts a tooltip's corner at the pointer, where it would cover the rest of the row and its buttons.
        div().pt(px(TOOLTIP_BELOW)).child(text).into_any_element()
    }
}

/// A tooltip builder for `.tooltip(...)`.
pub fn tip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text: SharedString = text.into();
    live_tip(move |_| text.clone())
}

/// As [`tip`], for a control whose text can change while the pointer rests on it: the open tooltip says the new one.
pub fn live_tip(text: impl Fn(&App) -> SharedString + 'static) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text = Rc::new(text);
    move |_window, cx| {
        let text = text.clone();
        cx.new(|_| TextTip(text)).into()
    }
}

/// Where the pointer rested when the newest dialog opened, while one is open.
#[derive(Default)]
struct PointerAtDialog(Option<gpui::Point<Pixels>>);

impl Global for PointerAtDialog {}

/// Tells the tooltips that a dialog opened over everything (`Some`: where the pointer is) or that none is open.
pub(crate) fn set_dialog_opened(pointer: Option<gpui::Point<Pixels>>, cx: &mut App) {
    cx.set_global(PointerAtDialog(pointer));
}

/// A tooltip shown, or about to be, for what the pointer rested on when a dialog opened belongs to what is now behind
/// the dialog. A tooltip of the dialog's own needs the pointer to move, which also ends the old one.
fn dialog_hides_tooltip(pointer: gpui::Point<Pixels>, cx: &App) -> bool {
    cx.try_global::<PointerAtDialog>().is_some_and(|at| at.0 == Some(pointer))
}

/// The popups that are open (menus), by their owner's entity, with the bounds they were drawn at.
#[derive(Default)]
struct OpenPopups {
    popups: HashMap<EntityId, Option<Bounds<Pixels>>>,
}

impl Global for OpenPopups {}

/// Tells the tooltips that the popup of `owner` (a menu) opened or closed. While one is open, a tooltip is hidden
/// unless the pointer is over a popup (so the trigger's own tooltip never covers the items). Pair an open popup with
/// a [`popup_bounds`] child.
pub fn set_popup_open(owner: EntityId, open: bool, cx: &mut App) {
    let popups = cx.default_global::<OpenPopups>();
    if open {
        popups.popups.entry(owner).or_insert(None);
    } else {
        popups.popups.remove(&owner);
    }
}

/// An invisible child for the popup's surface that records where it is drawn, for [`set_popup_open`].
pub fn popup_bounds(owner: EntityId) -> impl IntoElement {
    canvas(
        move |bounds, _, cx| {
            if let Some(slot) = cx.default_global::<OpenPopups>().popups.get_mut(&owner) {
                *slot = Some(bounds);
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_full()
}

/// Window-level input handlers must leave the menu's target alone while the pointer moves to an item.
pub(crate) fn popup_open(cx: &App) -> bool {
    cx.try_global::<OpenPopups>().is_some_and(|open| !open.popups.is_empty())
}

/// Whether a tooltip is hidden now: a popup is open and the pointer is not over one.
pub(crate) fn popup_hides_tooltip(pointer: gpui::Point<Pixels>, cx: &App) -> bool {
    let Some(popups) = cx.try_global::<OpenPopups>() else { return false };
    !popups.popups.is_empty() && !popups.popups.values().any(|bounds| bounds.is_some_and(|b| b.contains(&pointer)))
}

pub fn hline(color: Hsla) -> gpui::Div {
    div().h(px(1.)).w_full().flex_none().bg(color)
}

/// The count badge beside a tab or section name.
pub fn badge(text: impl Into<SharedString>, palette: &Palette) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .h(px(16.))
        .min_w(px(18.))
        .px(px(5.))
        .rounded(px(8.))
        .flex_none()
        .bg(palette.panel_alt_bg)
        .text_size(px(11.))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(palette.text_muted)
        .child(text.into())
}

/// A small outlined state label ("Main", "Locked").
pub fn tag(text: impl Into<SharedString>, palette: &Palette) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .h(px(16.))
        .px(px(5.))
        .rounded(px(4.))
        .flex_none()
        .border_1()
        .border_color(palette.line_strong)
        .text_size(px(10.5))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(palette.text_muted)
        .child(text.into())
}

/// A square quiet icon button (`Button.icon`): `box_px` square, hover surface, optional tooltip.
///
/// **No accessible name**: a screen reader cannot reach it. Use [`icon_button_named`], which takes the tooltip text as
/// the name, or chain `.a11y(A11y::button(tooltip))` (`controls::a11y`). Kept until its callers move (the title bar,
/// the sidebar and the selectors).
#[allow(clippy::too_many_arguments)]
pub fn icon_button(
    id: impl Into<ElementId>,
    path: &'static str,
    icon_px: f32,
    box_px: f32,
    fg: Hsla,
    hover_bg: Hsla,
    hover_fg: Hsla,
    radius: f32,
) -> Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .flex_none()
        .size(px(box_px))
        .rounded(px(radius))
        .cursor_pointer()
        .group("ib")
        .hover(move |s| s.bg(hover_bg))
        .child(icon(path, icon_px, fg).group_hover("ib", move |s| s.text_color(hover_fg)))
}

/// A square quiet icon button with its tooltip, which is also its accessible name (C#: `ToolTip.Tip` and
/// `AutomationProperties.Name` are the same string on every icon button). Add `.a11y(...)` again only to say more
/// (help text, a disabled state: `A11y::button(name).disabled(true)`).
#[allow(clippy::too_many_arguments)]
pub fn icon_button_named(
    id: impl Into<ElementId>,
    name: impl Into<SharedString>,
    path: &'static str,
    icon_px: f32,
    box_px: f32,
    fg: Hsla,
    hover_bg: Hsla,
    hover_fg: Hsla,
    radius: f32,
) -> Stateful<gpui::Div> {
    use crate::controls::a11y::{A11y, AccessibleExt as _};
    let name: SharedString = name.into();
    icon_button(id, path, icon_px, box_px, fg, hover_bg, hover_fg, radius)
        .a11y(A11y::button(name.clone()))
        .tooltip(tip(name))
}

// The bounds probes moved to `views::probe` (the window is split into areas); the old paths still work.
pub use crate::views::probe::{UiBounds, probe};

/// The scroll thumb of a `uniform_list` (not draggable); nothing while the rows fit. Put it beside the list, after it: as
/// `scroll_thumb` it is measured when it is painted.
pub fn scrollbar(handle: &gpui::UniformListScrollHandle, palette: &Palette) -> Option<gpui::AnyElement> {
    crate::controls::field::scroll_thumb(&handle.0.borrow().base_handle, palette)
}

// ---------------------------------------------------------------------------------------------------------------
// Text elements that fit themselves into the width they are given.

fn run(len: usize, font: &gpui::Font, color: Hsla) -> TextRun {
    TextRun { len, font: font.clone(), color, background_color: None, underline: None, strikethrough: None }
}

fn shape(window: &Window, text: &str, font_size: Pixels, font: &gpui::Font, color: Hsla) -> ShapedLine {
    let text: SharedString = text.to_string().into();
    let len = text.len();
    window.text_system().shape_line(text, font_size, &[run(len, font, color)], None)
}

/// Where a text too long for its width is cut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trim {
    /// "long-na…me.rs": both ends stay (the end gets the extra character: extensions stay visible).
    Middle,
    /// "…\dev\orchard": the end stays.
    Start,
    /// "C:\Users…\orchard": the first `n` characters and the end stay (Avalonia's `PrefixCharacterEllipsis`).
    Prefix(usize),
    /// "/home/al…/orchard": cut in the middle, but the last folder stays whole as long as it fits at all.
    Path,
    /// The first and the last so many characters stay; the cut is in the middle of what is between.
    Within(usize, usize),
}

/// The characters of the last folder of a path, with the separator before it.
fn last_part(chars: &[char]) -> usize {
    let end = chars.len() - chars.iter().rev().take_while(|c| matches!(c, '/' | '\\')).count();
    chars[..end].iter().rposition(|c| matches!(c, '/' | '\\')).map_or(0, |start| chars.len() - start)
}

/// `chars` with `keep` of them left around one "…" (of the part between the kept ends for [`Trim::Within`]).
fn shortened(chars: &[char], keep: usize, trim: Trim) -> String {
    if let Trim::Within(head, tail) = trim {
        let (first, rest) = chars.split_at(head.min(chars.len()));
        let (name, last) = rest.split_at(rest.len().saturating_sub(tail));
        let mut s: String = first.iter().collect();
        s.push_str(&shortened(name, keep.min(name.len()), Trim::Middle));
        s.extend(last);
        return s;
    }
    if trim == Trim::Start {
        let mut s = String::from("…");
        s.extend(&chars[chars.len() - keep..]);
        return s;
    }
    let (head, tail) = match trim {
        Trim::Prefix(prefix) if keep > prefix => (prefix, keep - prefix),
        Trim::Path => {
            let tail = keep.div_ceil(2).max(last_part(chars)).min(keep);
            (keep - tail, tail)
        }
        _ => (keep / 2, keep.div_ceil(2)),
    };
    let mut s: String = chars[..head].iter().collect();
    s.push('…');
    s.extend(&chars[chars.len() - tail..]);
    s
}

/// `text` cut so that it fits `width`.
fn middle_trim(
    window: &Window,
    text: &str,
    width: Pixels,
    font_size: Pixels,
    font: &gpui::Font,
    color: Hsla,
    trim: Trim,
) -> ShapedLine {
    let full = shape(window, text, font_size, font, color);
    if full.width <= width {
        return full;
    }
    let chars: Vec<char> = text.chars().collect();
    let build = |keep: usize| shortened(&chars, keep, trim);
    let most = match trim {
        Trim::Within(head, tail) => chars.len().saturating_sub(head + tail),
        _ => chars.len(),
    };
    let (mut lo, mut hi) = (0usize, most);
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if shape(window, &build(mid), font_size, font, color).width <= width {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    shape(window, &build(lo), font_size, font, color)
}

/// One line of text trimmed in the middle when the width runs short. Shrinks like a flex item (min content is one
/// ellipsis).
pub struct MiddleText {
    text: SharedString,
    color: Hsla,
    font_size: f32,
    weight: gpui::FontWeight,
    trim: Trim,
    family: &'static str,
    instead: Option<SharedString>,
    instead_probe: Option<SharedString>,
}

pub fn middle_text(text: impl Into<SharedString>, color: Hsla) -> MiddleText {
    MiddleText {
        text: text.into(),
        color,
        font_size: 13.,
        weight: gpui::FontWeight::NORMAL,
        trim: Trim::Middle,
        family: UI_FONT,
        instead: None,
        instead_probe: None,
    }
}

impl MiddleText {
    /// Keep the first `head` and the last `tail` characters whole and cut only between them, as a button's words around
    /// a long name.
    pub fn keep_around(mut self, head: usize, tail: usize) -> Self {
        self.trim = Trim::Within(head, tail);
        self
    }
    /// Trim at the start instead of the middle ("…\dev\orchard"), for paths.
    pub fn trim_start(mut self) -> Self {
        self.trim = Trim::Start;
        self
    }
    /// Keep the first `n` characters and the end ("C:\Users…\orchard"), for paths in a list.
    pub fn keep_head(mut self, n: usize) -> Self {
        self.trim = Trim::Prefix(n);
        self
    }
    /// Cut in the middle, keeping the last folder.
    pub fn path(mut self) -> Self {
        self.trim = Trim::Path;
        self
    }
    /// Where the whole text has no room, `short` is shown, not the text cut in its middle.
    pub fn instead(mut self, short: SharedString) -> Self {
        self.instead = Some(short);
        self
    }
    /// Records the bounds under `id` while the short text is the one shown (view tests).
    pub fn probe_instead(mut self, id: impl Into<SharedString>) -> Self {
        self.instead_probe = Some(id.into());
        self
    }
    pub fn family(mut self, family: &'static str) -> Self {
        self.family = family;
        self
    }
    pub fn size(mut self, px_size: f32) -> Self {
        self.font_size = px_size;
        self
    }
    pub fn weight(mut self, weight: gpui::FontWeight) -> Self {
        self.weight = weight;
        self
    }
    /// `instead` where the whole text has no room in `width`.
    fn shown(&self, window: &Window, width: Pixels) -> &SharedString {
        match &self.instead {
            Some(short) if shape(window, &self.text, px(self.font_size), &self.font(), self.color).width > width => {
                short
            }
            _ => &self.text,
        }
    }
    fn font(&self) -> gpui::Font {
        let mut font = gpui::font(self.family);
        font.weight = self.weight;
        font
    }
}

impl Element for MiddleText {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        _cx: &mut App,
    ) -> (LayoutId, ()) {
        let font = self.font();
        let font_size = px(self.font_size);
        let text = self.text.clone();
        let color = self.color;
        let line_height = px((self.font_size * 1.3).round());
        let mut style = Style { flex_shrink: 1., ..Style::default() };
        style.min_size.width = px(0.).into();
        let id = window.request_measured_layout(style, move |known, available, window, _cx| {
            let full = shape(window, &text, font_size, &font, color).width;
            let width = known.width.unwrap_or(match available.width {
                gpui::AvailableSpace::Definite(w) => full.min(w),
                gpui::AvailableSpace::MinContent => px(10.).min(full),
                gpui::AvailableSpace::MaxContent => full,
            });
            Size { width, height: known.height.unwrap_or(line_height) }
        });
        (id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(id) = &self.instead_probe
            && self.shown(window, bounds.size.width) != &self.text
        {
            UiBounds::of(cx).record(id.clone(), bounds);
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let font = self.font();
        let size = px(self.font_size);
        let text = self.shown(window, bounds.size.width);
        let line = middle_trim(window, text, bounds.size.width, size, &font, self.color, self.trim);
        let line_height = px((self.font_size * 1.3).round());
        let _ = line.paint(bounds.origin, line_height, gpui::TextAlign::Left, None, window, cx);
    }
}

/// A repository path as the file name in normal text and the folder after it in smaller muted text. When the width
/// runs short the folder is trimmed first (end ellipsis); only when the name alone does not fit is the name trimmed
/// in the middle.
pub struct PathText {
    name: SharedString,
    dir: SharedString,
    color: Hsla,
    muted: Hsla,
    name_size: f32,
    dir_size: f32,
}

pub fn path_text(name: impl Into<SharedString>, dir: impl Into<SharedString>, color: Hsla, muted: Hsla) -> PathText {
    PathText { name: name.into(), dir: dir.into(), color, muted, name_size: 13., dir_size: 12. }
}

impl Element for PathText {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style { flex_grow: 1., flex_shrink: 1., ..Style::default() };
        style.min_size.width = px(0.).into();
        style.size.width = gpui::relative(1.).into();
        style.size.height = px(18.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut Window,
        _: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        const GAP: f32 = 8.;
        let font = gpui::font(UI_FONT);
        let width = bounds.size.width;
        let name_size = px(self.name_size);
        let dir_size = px(self.dir_size);
        let name_full = shape(window, &self.name, name_size, &font, self.color);
        let line_height = px(18.);
        let y_name = bounds.origin.y + (bounds.size.height - line_height) / 2.;
        let name_line = if name_full.width <= width {
            name_full
        } else {
            middle_trim(window, &self.name, width, name_size, &font, self.color, Trim::Middle)
        };
        let name_width = name_line.width;
        let _ = name_line.paint(point(bounds.origin.x, y_name), line_height, gpui::TextAlign::Left, None, window, cx);
        if self.dir.is_empty() {
            return;
        }
        let room = width - name_width - px(GAP);
        if room < px(24.) {
            return;
        }
        let dir_line = shape(window, &self.dir, dir_size, &font, self.muted);
        let dir_line = if dir_line.width <= room {
            dir_line
        } else {
            // End ellipsis: the longest prefix that fits with "…".
            let chars: Vec<char> = self.dir.chars().collect();
            let (mut lo, mut hi) = (0usize, chars.len());
            while lo < hi {
                let mid = (lo + hi).div_ceil(2);
                let candidate: String = chars[..mid].iter().collect::<String>() + "…";
                if shape(window, &candidate, dir_size, &font, self.muted).width <= room {
                    lo = mid;
                } else {
                    hi = mid - 1;
                }
            }
            let candidate: String = chars[..lo].iter().collect::<String>() + "…";
            shape(window, &candidate, dir_size, &font, self.muted)
        };
        let _ = dir_line.paint(
            point(bounds.origin.x + name_width + px(GAP), y_name + px(0.5)),
            line_height,
            gpui::TextAlign::Left,
            None,
            window,
            cx,
        );
    }
}

#[cfg(test)]
mod path_trim_tests {
    use super::last_part;

    #[test]
    fn the_last_folder_of_a_path_is_measured_with_its_separator() {
        let part = |text: &str| last_part(&text.chars().collect::<Vec<_>>());
        assert_eq!(part("/home/alex/dev/orchard"), "/orchard".len());
        assert_eq!(part("/home/alex/dev/orchard/"), "/orchard/".len());
        assert_eq!(part(r"C:\dev\orchard"), r"\orchard".len());
        assert_eq!(part("orchard"), 0);
    }
}

#[cfg(test)]
mod shortened_tests {
    use super::{Trim, shortened};

    #[test]
    fn the_cut_stays_between_the_kept_ends() {
        let chars: Vec<char> = "Use feature/long-name's version".chars().collect();
        let tail = "'s version".len();
        assert_eq!(shortened(&chars, 6, Trim::Within(4, tail)), "Use fea…ame's version");
        assert_eq!(shortened(&chars, 0, Trim::Within(4, tail)), "Use …'s version");
    }
}
