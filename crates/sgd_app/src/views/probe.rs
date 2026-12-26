//! Bounds probes: the window bounds of the things the bench, the view tests and the self-checks click, keyed by id
//! (`tab:changes`, `tab:history`, `unstaged:<i>`, `staged:<i>`, `commit:<i>`, `file:<i>`, `diff:next`; the index is
//! the row's place in its list). Bounds are in logical pixels of the window's client area, cut to the visible part
//! of their container. Moved here from `kit.rs` (which re-exports both names) when the window was split into areas.
//!
//! Only what the latest frame drew is in the map, also when an area is a cached view that GPUI did not render again:
//! - A probe belongs to the innermost `probe_scope` around it (each area's render wraps its content in one with the
//!   area's entity id), or to nobody outside every scope (the window's own parts, the comparison panes).
//! - The window's render calls `begin_frame` with the areas it draws: it forgets the probes of nobody and of every
//!   other area. Unscoped probes are drawn again in every frame, because the views that hold them are not cached.
//! - A scope forgets its own probes when its content is laid out again; when GPUI reuses a cached area (nothing in it
//!   changed), its probes stay as they were, and so do its bounds, because a cached view that moves is drawn again.
//! - Views nested in an area (an entity the area shows with `.child(entity)`) need nothing: their probes belong to the
//!   area's scope. A nested view must not be cached itself, or its probes would vanish when only it is reused.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, Element, ElementId, EntityId, GlobalElementId, InspectorElementId, IntoElement, LayoutId,
    Pixels, SharedString, Styled as _, Window, px,
};

#[derive(Default)]
struct Probes {
    entries: HashMap<SharedString, (Option<EntityId>, Bounds<Pixels>)>,
    /// The scopes being prepainted, innermost last.
    scopes: Vec<EntityId>,
}

/// The shared map of probe bounds (a global; see the module documentation).
#[derive(Clone, Default)]
pub struct UiBounds(Rc<RefCell<Probes>>);

impl gpui::Global for UiBounds {}

impl UiBounds {
    /// The shared map (created on first use).
    pub fn of(cx: &mut App) -> UiBounds {
        cx.default_global::<UiBounds>().clone()
    }

    pub fn get(&self, id: &str) -> Option<Bounds<Pixels>> {
        self.0.borrow().entries.get(id).map(|(_, bounds)| *bounds)
    }

    /// All entries whose id starts with `prefix`, ordered by the index after the colon.
    pub fn with_prefix(&self, prefix: &str) -> Vec<(SharedString, Bounds<Pixels>)> {
        let mut found: Vec<_> = self
            .0
            .borrow()
            .entries
            .iter()
            .filter(|(id, _)| id.starts_with(prefix))
            .map(|(id, (_, bounds))| (id.clone(), *bounds))
            .collect();
        found.sort_by_key(|(id, _)| id.rsplit(':').next().and_then(|n| n.parse::<usize>().ok()).unwrap_or(usize::MAX));
        found
    }

    /// The window's render, first: keeps only the probes of the areas in `drawn` (the areas this frame shows).
    pub fn begin_frame(&self, drawn: &[EntityId]) {
        let mut probes = self.0.borrow_mut();
        probes.entries.retain(|_, (owner, _)| owner.is_some_and(|owner| drawn.contains(&owner)));
        probes.scopes.clear();
    }

    fn begin_scope(&self, area: EntityId) {
        let mut probes = self.0.borrow_mut();
        probes.entries.retain(|_, (owner, _)| *owner != Some(area));
        probes.scopes.push(area);
    }

    fn end_scope(&self) {
        self.0.borrow_mut().scopes.pop();
    }

    pub(crate) fn record(&self, id: SharedString, bounds: Bounds<Pixels>) {
        let mut probes = self.0.borrow_mut();
        let owner = probes.scopes.last().copied();
        probes.entries.insert(id, (owner, bounds));
    }
}

/// An invisible child that records its parent's window bounds under `id` while the frame is prepainted.
pub fn probe(id: impl Into<SharedString>) -> impl IntoElement {
    let id: SharedString = id.into();
    gpui::canvas(
        move |bounds, window, cx| {
            let visible = bounds.intersect(&window.content_mask().bounds);
            if visible.size.width > px(0.) && visible.size.height > px(0.) {
                UiBounds::of(cx).record(id, visible);
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// Wraps an area's content: the probes inside belong to `area` (see the module documentation). Laid out as its
/// content (the scope adds no box of its own).
pub fn probe_scope(area: EntityId, content: impl IntoElement) -> ProbeScope {
    ProbeScope { area, content: content.into_any_element() }
}

pub struct ProbeScope {
    area: EntityId,
    content: AnyElement,
}

impl Element for ProbeScope {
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
        (self.content.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let probes = UiBounds::of(cx);
        probes.begin_scope(self.area);
        self.content.prepaint(window, cx);
        probes.end_scope();
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.content.paint(window, cx);
    }
}
