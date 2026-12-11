//! Small drawing helpers shared by the views: icons, tooltips, buttons, badges, tags, hairlines and the two text
//! elements that trim by themselves (a middle-trimmed name and a file path with a muted folder).

use gpui::{
    AnyView, App, Bounds, Element, ElementId, GlobalElementId, Hsla, InspectorElementId, IntoElement, LayoutId, Pixels,
    Render, ShapedLine, SharedString, Size, Stateful, Style, Svg, TextRun, Window, div, point, prelude::*, px, svg,
};

use crate::assets::UI_FONT;
use crate::palette::Palette;

/// Lucide icon paths (served by `assets::Assets`).
pub mod ic {
    pub const REPOSITORY: &str = "icons/folder-git-2.svg";
    pub const WORKTREE: &str = "icons/folder-tree.svg";
    pub const BRANCH: &str = "icons/git-branch.svg";
    pub const CHEVRON_DOWN: &str = "icons/chevron-down.svg";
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

struct TextTip(SharedString);

impl Render for TextTip {
    fn render(&mut self, _window: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let palette = Palette::get(cx);
        div()
            .px(px(8.))
            .py(px(5.))
            .rounded(px(6.))
            .bg(palette.tooltip_bg)
            .text_color(palette.tooltip_text)
            .text_size(px(12.))
            .max_w(px(420.))
            .child(self.0.clone())
    }
}

/// A tooltip builder for `.tooltip(...)`.
pub fn tip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text: SharedString = text.into();
    move |_window, cx| cx.new(|_| TextTip(text.clone())).into()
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

/// Window bounds of the things the bench clicks, keyed by id (`tab:changes`, `tab:history`, `unstaged:<i>`,
/// `staged:<i>`, `commit:<i>`, `file:<i>`; the index is the row's place in its list). `Workspace::render` clears the
/// map and every probe in the frame it draws writes its entry again, so only what the latest frame drew is in it.
/// Bounds are in logical pixels of the window's client area, cut to the visible part of their container.
#[derive(Clone, Default)]
pub struct UiBounds(std::rc::Rc<std::cell::RefCell<std::collections::HashMap<SharedString, Bounds<Pixels>>>>);

impl gpui::Global for UiBounds {}

impl UiBounds {
    /// The shared map (created on first use).
    pub fn of(cx: &mut App) -> UiBounds {
        cx.default_global::<UiBounds>().clone()
    }

    pub fn get(&self, id: &str) -> Option<Bounds<Pixels>> {
        self.0.borrow().get(id).copied()
    }

    /// All entries whose id starts with `prefix`, ordered by the index after the colon.
    pub fn with_prefix(&self, prefix: &str) -> Vec<(SharedString, Bounds<Pixels>)> {
        let mut found: Vec<_> =
            self.0.borrow().iter().filter(|(id, _)| id.starts_with(prefix)).map(|(id, b)| (id.clone(), *b)).collect();
        found.sort_by_key(|(id, _)| id.rsplit(':').next().and_then(|n| n.parse::<usize>().ok()).unwrap_or(usize::MAX));
        found
    }

    pub(crate) fn clear(&self) {
        self.0.borrow_mut().clear();
    }
}

/// An invisible child that records its parent's window bounds under `id` while the frame is prepainted.
pub fn probe(id: impl Into<SharedString>) -> impl IntoElement {
    let id: SharedString = id.into();
    gpui::canvas(
        move |bounds, window, cx| {
            let visible = bounds.intersect(&window.content_mask().bounds);
            if visible.size.width > px(0.) && visible.size.height > px(0.) {
                UiBounds::of(cx).0.borrow_mut().insert(id, visible);
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_full()
}

/// A thin overlay scrollbar thumb for a `uniform_list` (not draggable); `None` while the content fits.
pub fn scrollbar(handle: &gpui::UniformListScrollHandle, palette: &Palette) -> Option<gpui::Div> {
    let base = handle.0.borrow().base_handle.clone();
    let max = base.max_offset().y;
    let viewport = base.bounds().size.height;
    if max <= px(1.) || viewport <= px(0.) {
        return None;
    }
    let content = viewport + max;
    let thumb = (viewport * (viewport / content)).max(px(28.));
    let travel = (viewport - thumb).max(px(0.));
    let top = travel * ((-base.offset().y) / max).clamp(0., 1.);
    Some(div().absolute().right(px(2.)).top(top).w(px(6.)).h(thumb).rounded(px(3.)).bg(palette.scroll_thumb))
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

/// `text` cut in the middle ("long-na…me.rs") so that it fits `width`.
fn middle_trim(
    window: &Window,
    text: &str,
    width: Pixels,
    font_size: Pixels,
    font: &gpui::Font,
    color: Hsla,
    start: bool,
) -> ShapedLine {
    let full = shape(window, text, font_size, font, color);
    if full.width <= width {
        return full;
    }
    let chars: Vec<char> = text.chars().collect();
    // Keep `keep` characters, split between both ends (the end gets the extra one: extensions stay visible).
    let build = |keep: usize| -> String {
        if start {
            let mut s = String::from("…");
            s.extend(chars[chars.len() - keep..].iter());
            return s;
        }
        let tail = keep.div_ceil(2);
        let head = keep - tail;
        let mut s: String = chars[..head].iter().collect();
        s.push('…');
        s.extend(chars[chars.len() - tail..].iter());
        s
    };
    let (mut lo, mut hi) = (0usize, chars.len());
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
    start: bool,
}

pub fn middle_text(text: impl Into<SharedString>, color: Hsla) -> MiddleText {
    MiddleText { text: text.into(), color, font_size: 13., weight: gpui::FontWeight::NORMAL, start: false }
}

impl MiddleText {
    /// Trim at the start instead of the middle ("…\dev\orchard"), for paths.
    pub fn trim_start(mut self) -> Self {
        self.start = true;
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
    fn font(&self) -> gpui::Font {
        let mut font = gpui::font(UI_FONT);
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
        let font = self.font();
        let line =
            middle_trim(window, &self.text, bounds.size.width, px(self.font_size), &font, self.color, self.start);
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
            middle_trim(window, &self.name, width, name_size, &font, self.color, false)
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
