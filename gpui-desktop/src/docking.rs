//! Tab dragging and OS caption dragging are distinct gestures. Preview is
//! calculated from measured rectangles, never by temporarily mutating layout.
use crate::i18n::tr;
use crate::snapshot::{ScreenBounds, WindowGeometry};
use crate::{
    DetachedPage, Workspace, chrome, icon,
    launcher::tool,
    layout::{Axis, Edge, Layout, Node, PageId},
    theme::Palette,
    workspace::single,
};
use gpui::{
    Bounds, Context, CursorStyle, Div, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, Point, Size, Window, WindowBounds, WindowOptions, canvas, div, point, prelude::*, px,
    relative, size,
};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

type Rect = Bounds<Pixels>;
type Position = Point<Pixels>;

#[derive(Default)]
struct Geometry {
    tabs: BTreeMap<PageId, Rect>,
    tools: Vec<(chrome::Tool, Rect)>,
    panes: BTreeMap<PageId, Rect>,
    splits: BTreeMap<Vec<bool>, Rect>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Destination {
    Split(PageId, Edge),
    Reorder(PageId, bool),
    Detach,
}

/// A return is either a stand-alone tab or a split in the visible group.
/// Never promote an invalid split to a tab drop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReturnZone {
    Tabs,
    Pane(PageId, Edge),
}

// Wayland does not provide cross-window coordinates. Keep native caption
// movement and the explicit Return action there, as in the old frontend.
const DRAG_RETURN: bool = cfg!(any(
    target_os = "macos",
    windows,
    all(test, feature = "ui-tests")
));

enum MovingPage {
    Session(gpui::Entity<crate::Session>),
    Document(crate::documents::Document),
    Bookmark(crate::documents::Bookmark),
    Plugin(crate::panels::PluginPage),
}

#[derive(Clone, Copy)]
enum Opening {
    Detach { page: PageId, generation: u64 },
    Restore(u64),
}

struct Handoff {
    pages: Vec<(PageId, MovingPage)>,
    groups: Vec<Layout>,
    active: PageId,
}

enum Gesture {
    Tab {
        source: PageId,
        origin: Position,
        moved: bool,
    },
    Divider {
        group: usize,
        path: Vec<bool>,
        axis: Axis,
        bounds: Rect,
    },
}

#[derive(Default)]
pub(crate) struct Dock {
    geometry: Rc<RefCell<Geometry>>,
    gesture: Option<Gesture>,
    preview: Option<Destination>,
    focus_on_return: bool,
    // A page id can be reused immediately after Escape. Only a matching
    // generation may acknowledge or cancel an in-flight native window.
    opening_generation: u64,
    pending: Option<Opening>,
    parent_window: Option<gpui::AnyWindowHandle>,
    incoming: Option<(PageId, ReturnZone)>,
}

impl Dock {
    pub(crate) fn active(&self) -> bool {
        self.gesture.is_some()
    }

    pub(crate) fn tab_at(&self, pos: Position) -> Option<PageId> {
        self.geometry
            .borrow()
            .tabs
            .iter()
            .find_map(|(&id, rect)| rect.contains(&pos).then_some(id))
    }

    pub(crate) fn measure_tool(&self, tool: chrome::Tool) -> impl IntoElement + use<> {
        self.measuring(move |geo, bounds| geo.tools.push((tool, bounds)))
    }

    pub(crate) fn tool_at(&self, pos: Position) -> Option<chrome::Tool> {
        self.geometry
            .borrow()
            .tools
            .iter()
            .find_map(|(tool, rect)| rect.contains(&pos).then_some(*tool))
    }

    fn measuring<F: Fn(&mut Geometry, Rect) + 'static>(
        &self,
        store: F,
    ) -> impl IntoElement + use<F> {
        let geometry = self.geometry.clone();
        canvas(
            move |bounds, _, _| store(&mut geometry.borrow_mut(), bounds),
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
    }

    fn destination(
        &self,
        source: PageId,
        pos: Position,
        viewport: Size<Pixels>,
    ) -> Option<Destination> {
        if pos.y < px(4.) || pos.x < px(0.) || pos.x > viewport.width || pos.y > viewport.height {
            return Some(Destination::Detach);
        }
        let rects = self.geometry.borrow();
        for (id, rect) in &rects.tabs {
            if *id != source && rect.contains(&pos) {
                return Some(Destination::Reorder(*id, pos.x >= rect.center().x));
            }
        }
        for (id, rect) in &rects.panes {
            if *id != source
                && rect.contains(&pos)
                && let Some(edge) = edge_at(*rect, pos)
            {
                return Some(Destination::Split(*id, edge));
            }
        }
        None
    }
}

fn engaged(delta: Position) -> bool {
    f32::from(delta.x).hypot(f32::from(delta.y)) >= 5.
}

fn edge_at(rect: Rect, pos: Position) -> Option<Edge> {
    if rect.size.width <= px(0.) || rect.size.height <= px(0.) || !rect.contains(&pos) {
        return None;
    }
    let x = f64::from(f32::from(pos.x - rect.left())) / f64::from(f32::from(rect.size.width));
    let y = f64::from(f32::from(pos.y - rect.top())) / f64::from(f32::from(rect.size.height));
    [
        (x, Edge::Left),
        (1. - x, Edge::Right),
        (y, Edge::Top),
        (1. - y, Edge::Bottom),
    ]
    .into_iter()
    .min_by(|a, b| a.0.total_cmp(&b.0))
    // Match sideAt in src/lib/docking.ts, including left/top priority
    // on exact ties and the right-hand side for middle drops.
    .map(|(distance, edge)| if distance > 0.3 { Edge::Right } else { edge })
}

fn detached_options(
    mut options: WindowOptions,
    geometry: Option<&WindowGeometry>,
    fallback: Bounds<Pixels>,
    window: &Window,
    cx: &Context<Workspace>,
) -> WindowOptions {
    let display = geometry
        .and_then(|saved| {
            saved.display_uuid.as_deref().and_then(|uuid| {
                cx.displays().into_iter().find(|display| {
                    display
                        .uuid()
                        .ok()
                        .is_some_and(|candidate| candidate.to_string() == uuid)
                })
            })
        })
        .or_else(|| window.display(cx))
        .or_else(|| cx.primary_display());
    let Some(display) = display else {
        options.window_bounds = Some(WindowBounds::Windowed(fallback));
        return options;
    };
    let visible = display.visible_bounds();
    let screen = ScreenBounds {
        x: f32::from(visible.origin.x),
        y: f32::from(visible.origin.y),
        width: f32::from(visible.size.width),
        height: f32::from(visible.size.height),
    };
    let saved = geometry.cloned().unwrap_or_else(|| WindowGeometry {
        x: f32::from(fallback.origin.x),
        y: f32::from(fallback.origin.y),
        width: f32::from(fallback.size.width),
        height: f32::from(fallback.size.height),
        display_uuid: None,
    });
    let clamped = saved.clamped_to(screen, 640., 480.);
    options.display_id = Some(display.id());
    options.window_bounds = Some(WindowBounds::Windowed(Bounds::new(
        point(px(clamped.x), px(clamped.y)),
        size(px(clamped.width), px(clamped.height)),
    )));
    options.window_min_size = Some(size(
        px(800_f32.min(screen.width.max(1.))),
        px(600_f32.min(screen.height.max(1.))),
    ));
    options
}

impl Workspace {
    fn clear_return_preview(&self, cx: &mut Context<Self>) {
        if let (Some(owner), Some(id)) = (&self.owner, self.active) {
            let _ = owner.update(cx, |s, cx| {
                if s.dock.incoming.is_some_and(|(source, _)| source == id) {
                    s.dock.incoming = None;
                    cx.notify();
                }
            });
        }
    }

    /// The screen-space position is live, including the final, possibly
    /// coalesced mouse-up. GPUI's macOS bounds are display-relative. Never
    /// compare coordinates from different display spaces or scale factors.
    fn owner_zone(
        &self,
        pos: Position,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<ReturnZone> {
        // The stationary source still covers part of its owner. A drop
        // inside this window must never reach a hidden pane underneath.
        let viewport = window.viewport_size();
        if pos.x >= px(0.) && pos.y >= px(0.) && pos.x < viewport.width && pos.y < viewport.height {
            return None;
        }
        let owner = self.owner.as_ref()?;
        let id = self.active?;
        let display = window.display(cx)?.id();
        let absolute = window.bounds().origin + pos;
        self.dock
            .parent_window?
            .update(cx, |_, main, cx| {
                if !main.is_visible()
                    || main.display(cx)?.id() != display
                    || main.scale_factor() != window.scale_factor()
                {
                    return None;
                }
                let parent = main.root::<Self>()??;
                if parent.entity_id() != owner.entity_id() {
                    return None;
                }
                let s = parent.read(cx);
                if s.dialog.is_some()
                    || s.opening.is_some()
                    || s.dock.active()
                    || !s.detached.contains_key(&id)
                {
                    return None;
                }
                let local = absolute - main.bounds().origin;
                let size = main.viewport_size();
                if local.x < px(0.)
                    || local.y < px(0.)
                    || local.x >= size.width
                    || local.y >= size.height
                {
                    return None;
                }
                if local.y < px(chrome::HEIGHT) || (s.active.is_none() && s.tabs.is_empty()) {
                    return Some(ReturnZone::Tabs);
                }
                // A split target can admit one pane, never discard the rest
                // of a multi-page window. Return that window on the tab rail.
                if self.page_order.len() != 1 {
                    return None;
                }
                let group = s.active_group()?;
                s.dock
                    .geometry
                    .borrow()
                    .panes
                    .iter()
                    .find_map(|(&pane, &rect)| {
                        if !s.groups[group].root().contains(pane) {
                            return None;
                        }
                        edge_at(rect, local).map(|edge| ReturnZone::Pane(pane, edge))
                    })
            })
            .ok()?
    }

    fn preview_return(&self, pos: Position, window: &Window, cx: &mut Context<Self>) {
        let Some(owner) = &self.owner else {
            return;
        };
        let next = self.active.zip(self.owner_zone(pos, window, cx));
        let _ = owner.update(cx, |s, cx| {
            if s.dock.incoming != next {
                s.dock.incoming = next;
                cx.notify();
            }
        });
    }

    pub(crate) fn cancel_gesture(&mut self, cx: &mut Context<Self>) {
        self.window_drag.reset();
        if self.dock.gesture.take().is_some() {
            self.clear_return_preview(cx);
            self.dock.preview = None;
            cx.notify();
        }
    }

    fn active_group(&self) -> Option<usize> {
        self.groups
            .iter()
            .position(|g| self.active.is_some_and(|id| g.root().contains(id)))
    }

    pub(crate) fn pointer_moved(
        &mut self,
        mouse: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if mouse.pressed_button != Some(MouseButton::Left) {
            self.cancel_gesture(cx);
            return;
        }
        let Some(gesture) = self.dock.gesture.as_mut() else {
            return;
        };
        match gesture {
            Gesture::Tab {
                source,
                origin,
                moved,
            } => {
                let delta = mouse.position - *origin;
                if !*moved && !engaged(delta) {
                    return;
                }
                *moved = true;
                if self.owner.is_some() {
                    self.preview_return(mouse.position, window, cx);
                    return;
                }
                let source = *source;
                let destination =
                    self.dock
                        .destination(source, mouse.position, window.viewport_size());
                if destination != self.dock.preview {
                    self.dock.preview = destination;
                    cx.notify();
                }
            }
            Gesture::Divider {
                group,
                path,
                axis,
                bounds,
            } => {
                let share = match axis {
                    Axis::Horizontal => (mouse.position.x - bounds.left()) / bounds.size.width,
                    Axis::Vertical => (mouse.position.y - bounds.top()) / bounds.size.height,
                };
                if let Some(group) = self.groups.get_mut(*group)
                    && group.resize(path, (share * 10_000.) as u16).is_ok()
                {
                    self.changed(cx);
                }
            }
        }
    }

    pub(crate) fn pointer_up(
        &mut self,
        mouse: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(gesture) = self.dock.gesture.take() else {
            return;
        };
        self.dock.preview = None;
        cx.notify();
        if let Gesture::Tab {
            source,
            origin,
            moved,
        } = gesture
        {
            // macOS synthetic cancellation can deliver (-1, -1) instead
            // of a release point. Do not guess the destination from a
            // stale hover or let the sentinel tear out the original tab.
            if mouse.position == point(px(-1.), px(-1.)) {
                self.clear_return_preview(cx);
                return;
            }
            // The platform can coalesce the last move beyond the content
            // hitbox. Use the actual release point, not just the last hover.
            let delta = mouse.position - origin;
            if !moved && !engaged(delta) {
                self.activate(source, window, cx);
                return;
            }
            if self.owner.is_some() {
                self.clear_return_preview(cx);
                if let Some(zone) = self.owner_zone(mouse.position, window, cx)
                    && self.transfer_to_owner(zone, cx)
                {
                    window.remove_window();
                }
                return;
            }
            match self
                .dock
                .destination(source, mouse.position, window.viewport_size())
            {
                Some(Destination::Split(target, edge)) => {
                    if self.split(source, target, edge) {
                        self.activate(source, window, cx);
                    } else {
                        self.notice = Some(
                            "Cannot move this pane. A group may contain at most nine panes.".into(),
                        );
                    }
                }
                Some(Destination::Reorder(target, after)) => {
                    if let (Some(from), Some(to)) = (
                        self.page_order.iter().position(|id| *id == source),
                        self.page_order.iter().position(|id| *id == target),
                    ) {
                        let tab = self.page_order.remove(from);
                        self.page_order
                            .insert(to + usize::from(after) - usize::from(from < to), tab);
                        self.changed(cx);
                    }
                }
                Some(Destination::Detach) => self.detach(source, window, cx),
                None => {}
            }
        }
    }

    /// Validate and commit the destination before removing any page from its
    /// previous group. A rejected plan leaves all groups untouched.
    fn split(&mut self, source: PageId, target: PageId, edge: Edge) -> bool {
        let Some(group) = self.groups.iter_mut().find(|g| g.root().contains(target)) else {
            return false;
        };
        if group.root().contains(source) {
            let Ok(plan) = group.plan_move(source, target, edge) else {
                return false;
            };
            return group.commit(plan).is_ok();
        }
        let Ok(plan) = group.plan_add(source, target, edge) else {
            return false;
        };
        let mut combined = Layout::new(group.root().clone()).expect("validated layout");
        // Validate on a fresh copy, then replace once the old group was pruned.
        // Keep the real revision counter for plans on a resized group.
        std::mem::swap(group, &mut combined);
        if combined.commit(plan).is_err() {
            std::mem::swap(group, &mut combined);
            return false;
        }
        self.remove_from_group(source);
        *self
            .groups
            .iter_mut()
            .find(|g| g.root().contains(target))
            .expect("target retained") = combined;
        true
    }

    pub(crate) fn drag_handle<E: InteractiveElement + Styled>(
        &self,
        el: E,
        id: PageId,
        cx: &Context<Self>,
    ) -> E {
        el.cursor(CursorStyle::OpenHand).on_mouse_down(
            MouseButton::Left,
            cx.listener(move |s, mouse: &MouseDownEvent, _, _| {
                if s.opening.is_none() && s.dialog.is_none() {
                    s.dock.gesture = Some(Gesture::Tab {
                        source: id,
                        origin: mouse.position,
                        moved: false,
                    });
                }
            }),
        )
    }

    pub(crate) fn toolbar(&self, window: &Window, p: Palette, cx: &Context<Self>) -> Div {
        *self.dock.geometry.borrow_mut() = Geometry::default();
        let detached = self.owner.is_some();
        let single = detached && self.page_order.len() == 1;
        let mut bar = div()
            .debug_selector(|| "workspace-titlebar".into())
            .relative()
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .w_full()
                    .h(px(1.))
                    .bg(if p.is_light() {
                        p.bg.alpha(0.78)
                    } else {
                        p.fg.alpha(0.09)
                    }),
            )
            .w_full()
            .h(px(chrome::HEIGHT))
            .pr(px(8.))
            .pt(px(1.))
            .flex_none()
            .flex()
            .items_center()
            .bg(crate::material::current(cx).chrome(p))
            .border_b_1()
            .border_color(p.fg.alpha(0.13))
            .when(!detached && cfg!(target_os = "macos"), |d| {
                d.child(chrome::controls(window, false, p, cx))
            })
            .child(
                chrome::gutter(cx)
                    .flex_none()
                    .w(px(if detached { 12. } else { 8. })),
            );
        if matches!(self.dock.incoming, Some((_, ReturnZone::Tabs))) {
            bar = bar.border_color(p.accent).bg(p.accent.opacity(0.18));
        }
        let mut rail = div()
            .id("tabs")
            .debug_selector(|| "workspace-tabs".into())
            .role(gpui::Role::TabList)
            .aria_label(tr(cx, "Sessions"))
            .track_scroll(&self.tab_scroll)
            .flex()
            .min_w_0()
            .items_center()
            .gap(px(6.))
            .overflow_x_scroll()
            .when(!single, |d| d.px(px(1.)).py(px(4.)))
            .when(single, |d| d.h_full());
        for id in self.page_ids() {
            let mut tab = self
                .strip_tab(id, p, cx)
                .relative()
                .child(self.dock.measuring(move |geo, b| {
                    geo.tabs.insert(id, b);
                }));
            if detached && !DRAG_RETURN {
                tab = tab.on_click(cx.listener(move |s, _, w, cx| s.activate(id, w, cx)));
            } else {
                tab = self.drag_handle(tab, id, cx);
            }
            if let Some(Destination::Reorder(target, after)) = self.dock.preview
                && target == id
            {
                tab = tab.child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .w(px(3.))
                        .bg(p.accent)
                        .map(|d| if after { d.right_0() } else { d.left_0() }),
                );
            }
            rail = rail.child(tab);
        }
        if !detached {
            rail = rail.child(
                tool(cx, "New session", icon::ADD, p)
                    .track_focus(&self.launcher.plus)
                    .relative()
                    .child(self.dock.measure_tool(chrome::Tool::New))
                    .on_click(cx.listener(|s, _, w, cx| s.open_launcher(w, cx))),
            );
        }
        bar = bar.child(rail).child(
            chrome::gutter(cx)
                .debug_selector(|| "workspace-caption-gutter".into())
                .flex_1()
                .min_w(px(24.))
                .mx(px(6.))
                .when(detached, |d| {
                    d.on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|s, _, w, cx| s.open_chrome_menu(None, w, cx)),
                    )
                }),
        );
        if !detached {
            bar = bar.child(self.pinned_actions(p, cx));
        }
        if detached || !cfg!(target_os = "macos") {
            bar = bar.child(chrome::controls(window, detached, p, cx));
        }
        bar
    }

    // The opaque fallback in src/glass.css uses two ellipses relative to
    // the viewport. Reuse one small BGRA texture through window resizes.
    fn home_background(&mut self, area: Div, p: Palette, cx: &Context<Self>) -> Div {
        let tint = crate::material::current(cx).panel(p);
        if tint.a < 1. {
            return area.bg(tint);
        }
        if self.home_tint.as_ref().is_none_or(|(bg, _)| *bg != p.bg) {
            let tile = image::RgbaImage::from_fn(128, 128, |x, y| {
                let (x, y) = (x as f32 / 127., y as f32 / 127.);
                let lower = (1. - (1. - x).hypot(1. - y) / (0.70 * 2_f32.sqrt())).max(0.);
                let upper = (1. - ((x - 0.05) / 0.95).hypot(y) / (0.65 * 2_f32.sqrt())).max(0.);
                let color =
                    p.bg.blend(p.bg_dark.alpha(lower * 0.85))
                        .blend(p.fg.alpha(upper * 0.09));
                image::Rgba([color.b, color.g, color.r, 1.].map(|c| (255. * c).round() as u8))
            });
            self.home_tint = Some((
                p.bg,
                std::sync::Arc::new(gpui::RenderImage::new([image::Frame::new(tile)])),
            ));
        }
        let image = self.home_tint.as_ref().unwrap().1.clone();
        area.bg(p.bg).child(
            canvas(
                |_, _, _| {},
                move |bounds, (), window, _| {
                    let mut viewport = bounds;
                    viewport.origin.y -= px(chrome::HEIGHT);
                    viewport.size.height += px(chrome::HEIGHT);
                    // Extend the last texel past the clip to avoid an atlas seam.
                    viewport.size.width += viewport.size.width / 128.;
                    viewport.size.height += viewport.size.height / 128.;
                    let _ = window.paint_image(
                        viewport,
                        viewport,
                        gpui::Corners::default(),
                        image.clone(),
                        0,
                        false,
                    );
                },
            )
            .absolute()
            .inset_0(),
        )
    }

    pub(crate) fn content(&mut self, p: Palette, cx: &Context<Self>) -> Div {
        let area = div()
            .relative()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center();
        if let Some(group) = self.active_group() {
            let tree = self.groups[group].root();
            area.child(self.render_node(tree, vec![], group, p, cx))
        } else if self.dialog.is_some() {
            // Keep empty-state text out of a glass dialog and its accessibility tree.
            self.home_background(area, p, cx)
        } else if self.owner.is_some() {
            area.bg(crate::material::current(cx).panel(p))
                .child(tr(cx, "Moving session…"))
        } else {
            self.home_background(area,p,cx)
                .font_weight(gpui::FontWeight::LIGHT)
                .text_size(px(14.)).line_height(px(20.)).text_color(p.fg_dark)
                .child(if self.detached.is_empty() {
                    tr(cx,"Connect to a server or create a new session to get started.")
                } else if DRAG_RETURN {
                    tr(cx,"Drag a detached tab here on the same display, or use Return to main window.")
                } else {
                    tr(cx,"To return a detached tab, use Return to main window in its toolbar.")
                })
        }
    }

    fn render_node(
        &self,
        node: &Node,
        path: Vec<bool>,
        group: usize,
        p: Palette,
        cx: &Context<Self>,
    ) -> Div {
        let base = div()
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .relative();
        match node {
            Node::Pane(id) => {
                let id = *id;
                let content = div()
                    .id(("workspace-page", id))
                    .debug_selector(move || format!("workspace-page-{id}"))
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .min_w_0();
                let content = if let Some(tab) = self.tabs.iter().find(|t| t.id == id) {
                    content.child(tab.session.clone())
                } else if let Some(page) = self.plugin_pages.get(&id) {
                    if let Some(panel) = page.panel() {
                        content.child(panel.clone())
                    } else {
                        content.child(self.paused_plugin(id, page, p, cx))
                    }
                } else if let Some(doc) = self.document_view(id, p, cx) {
                    content.child(doc)
                } else {
                    return base;
                };
                let split = !path.is_empty();
                let mut pane = base
                    .flex()
                    .flex_col()
                    .when(split, |d| d.child(self.split_caption(id, p, cx)))
                    .child(self.dock.measuring(move |geo, b| {
                        geo.panes.insert(id, b);
                    }))
                    .child(content)
                    // Terminal selection consumes the bubble phase. Record
                    // the real clicked session first so toolbar actions don't
                    // target the previously active pane.
                    .capture_any_mouse_down(cx.listener(
                        move |s, event: &MouseDownEvent, window, cx| {
                            if event.button == MouseButton::Left
                                && s.active != Some(id)
                                && s.dialog.is_none()
                                && !s.dock.active()
                            {
                                s.activate(id, window, cx);
                            }
                        },
                    ));
                let preview = match self.dock.incoming {
                    Some((_, ReturnZone::Pane(target, edge))) => {
                        Some(Destination::Split(target, edge))
                    }
                    _ => self.dock.preview,
                };
                if let Some(Destination::Split(target, edge)) = preview
                    && id == target
                {
                    let overlay = div()
                        .absolute()
                        .border_2()
                        .border_color(p.accent)
                        .bg(p.accent.opacity(0.18));
                    pane = pane.child(match edge {
                        Edge::Left => overlay.left_0().top_0().h_full().w(relative(0.5)),
                        Edge::Right => overlay.right_0().top_0().h_full().w(relative(0.5)),
                        Edge::Top => overlay.left_0().top_0().w_full().h(relative(0.5)),
                        Edge::Bottom => overlay.left_0().bottom_0().w_full().h(relative(0.5)),
                    });
                }
                pane
            }
            Node::Split {
                axis,
                first_share,
                first,
                second,
            } => {
                let axis = *axis;
                let horizontal = axis == Axis::Horizontal;
                let share = relative(f32::from(*first_share) / 10_000.);
                let mut a = path.clone();
                a.push(false);
                let mut b = path.clone();
                b.push(true);
                let key = path.clone();
                let first = self
                    .render_node(first, a, group, p, cx)
                    .flex_none()
                    .map(|d| if horizontal { d.w(share) } else { d.h(share) });
                let second = self.render_node(second, b, group, p, cx).flex_1();
                let divider = div()
                    .absolute()
                    .occlude()
                    .bg(crate::material::current(cx)
                        .chrome(p)
                        .blend(p.fg.alpha(0.13)))
                    .hover(move |s| s.bg(p.ink()))
                    .map(|d| {
                        if horizontal {
                            d.left(share)
                                .ml(px(-3.))
                                .top_0()
                                .w(px(6.))
                                .h_full()
                                .cursor(CursorStyle::ResizeLeftRight)
                        } else {
                            d.top(share)
                                .mt(px(-3.))
                                .left_0()
                                .h(px(6.))
                                .w_full()
                                .cursor(CursorStyle::ResizeUpDown)
                        }
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |s, _, _, cx| {
                            if let Some(bounds) =
                                s.dock.geometry.borrow().splits.get(&path).copied()
                            {
                                s.dock.gesture = Some(Gesture::Divider {
                                    group,
                                    path: path.clone(),
                                    axis,
                                    bounds,
                                });
                                cx.stop_propagation();
                            }
                        }),
                    );
                base.flex()
                    .when(!horizontal, |d| d.flex_col())
                    .child(self.dock.measuring(move |geo, b| {
                        geo.splits.insert(key.clone(), b);
                    }))
                    .child(first)
                    .child(second)
                    .child(divider)
            }
        }
    }

    pub(crate) fn detach(&mut self, id: PageId, window: &mut Window, cx: &mut Context<Self>) {
        if self.owner.is_some() || self.opening.is_some() || self.dialog.is_some() {
            return;
        }
        if self.documents.ids().any(|page| page == id) && !self.can_move_document(id, cx) {
            return;
        }
        if self
            .tabs
            .iter()
            .find(|t| t.id == id)
            .is_some_and(|tab| self.pending_document_for(tab.session.read(cx).connected.as_ref()))
        {
            self.notice = Some(
                "Save or discard the edits attached to this session before detaching it.".into(),
            );
            cx.notify();
            return;
        }
        self.cancel_gesture(cx);
        self.opening = Some(id);
        self.dock.opening_generation = self.dock.opening_generation.wrapping_add(1);
        // Window IDs are independent of page IDs in v3. In particular a
        // restored window may already be using this page's number.
        let mut window_id = id.max(1);
        while self.detached_windows.contains_key(&window_id)
            || self.opening_windows.contains_key(&window_id)
        {
            window_id = window_id.wrapping_add(1).max(1);
        }
        let bounds = window.bounds();
        let origin = point(bounds.left() + px(32.), bounds.top() + px(32.));
        let fallback = Bounds::new(origin, size(px(880.), px(640.)));
        let options = detached_options(chrome::options(cx), None, fallback, window, cx);
        self.open_child(
            window_id,
            Opening::Detach {
                page: id,
                generation: self.dock.opening_generation,
            },
            options,
            cx,
        );
    }

    pub(crate) fn open_restored_window(
        &mut self,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let fallback = Bounds::new(point(px(64.), px(64.)), size(px(880.), px(640.)));
        let geometry = self.opening_windows[&id].geometry.as_ref();
        let options = detached_options(chrome::options(cx), geometry, fallback, window, cx);
        self.open_child(id, Opening::Restore(id), options, cx);
    }

    fn open_child(
        &self,
        window_id: u64,
        request: Opening,
        options: WindowOptions,
        cx: &mut Context<Self>,
    ) {
        let owner = cx.weak_entity();
        let parent_window = self.window_handle;
        let backend = self.backend.clone();
        let opening = cx.open_window(options, move |window, cx| {
            let destination = cx.new(|cx| {
                let mut child = Self::new(backend, Some(owner.clone()), Ok(None), window, cx);
                child.dock.parent_window = Some(parent_window);
                child.dock.pending = Some(request);
                child.detached_window_id = Some(window_id);
                // A platform can drop a receiver without a should-close event.
                cx.on_release(|child, cx| child.cancel_receiver(cx))
                    .detach();
                child
            });
            let receiver = destination.downgrade();
            window.on_next_frame(move |window, cx| {
                let _ = receiver.update(cx, |to, cx| {
                    let Some(request) = to.dock.pending.take() else {
                        window.remove_window();
                        return;
                    };
                    let handoff = owner
                        .update(cx, |from, cx| {
                            let handoff = from.begin_handoff(request, cx)?;
                            from.detached_windows.insert(window_id, receiver.clone());
                            Some(handoff)
                        })
                        .ok()
                        .flatten();
                    let Some(handoff) = handoff else {
                        window.remove_window();
                        return;
                    };
                    for (id, page) in handoff.pages {
                        to.receive_page(id, page, cx);
                    }
                    to.groups = handoff.groups;
                    to.remember_window_geometry(window, cx);
                    to.activate(handoff.active, window, cx);
                });
            });
            destination
        });
        cx.spawn(async move |owner, cx| {
            if let Err(error) = opening.await {
                let _ = owner.update(cx, |s, cx| {
                    if s.cancel_opening(request, cx) {
                        s.notice = Some(format!("Could not open the separate window: {error}"));
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    fn cancel_receiver(&mut self, cx: &mut gpui::App) {
        if let (Some(request), Some(parent)) = (self.dock.pending.take(), &self.owner) {
            let _ = parent.update(cx, |s, cx| s.cancel_opening(request, cx));
        }
    }

    fn claim_detach(&mut self, page: PageId, generation: u64, cx: &mut Context<Self>) -> bool {
        if self.opening != Some(page) || self.dock.opening_generation != generation {
            return false;
        }
        self.opening = None;
        cx.notify();
        true
    }

    fn cancel_opening(&mut self, request: Opening, cx: &mut Context<Self>) -> bool {
        match request {
            Opening::Restore(id) => self.restore_detached_fallback(id, cx),
            Opening::Detach { page, generation } => self.claim_detach(page, generation, cx),
        }
    }

    // Consume a pending record exactly once. Cancellation, native open error
    // and a late first frame all compete for the same record.
    pub(crate) fn restore_detached_fallback(&mut self, id: u64, cx: &mut Context<Self>) -> bool {
        let Some(saved) = self.opening_windows.remove(&id) else {
            return false;
        };
        self.page_order.extend(saved.tabs.iter().map(|t| t.id));
        self.groups.extend(
            saved
                .groups
                .into_iter()
                .map(|node| Layout::new(node).expect("validated detached layout")),
        );
        if self.active.is_none() {
            self.active = saved.active.or_else(|| self.page_order.first().copied());
            self.reveal_active();
            self.dock.focus_on_return = true;
        }
        self.notice = Some(
            "A detached window could not be restored; its pages remain in the main window.".into(),
        );
        self.changed(cx);
        true
    }

    fn begin_handoff(&mut self, request: Opening, cx: &mut Context<Self>) -> Option<Handoff> {
        let (order, groups, active) = match request {
            Opening::Detach { page, generation } => {
                if !self.claim_detach(page, generation, cx)
                    || self.dialog.is_some()
                    || !self.page_order.contains(&page)
                {
                    return None;
                }
                if let Some(tab) = self.tabs.iter().find(|t| t.id == page) {
                    if self.pending_document_for(tab.session.read(cx).connected.as_ref()) {
                        return None;
                    }
                } else if !self.plugin_pages.contains_key(&page)
                    && !self.can_move_document(page, cx)
                {
                    return None;
                }
                // The selected page takes its focus handle into the child.
                // Focus the replacement only when the source becomes active.
                if self.active == Some(page) {
                    self.dock.focus_on_return = true;
                }
                (vec![page], vec![single(page)], page)
            }
            Opening::Restore(id) => {
                let saved = self.opening_windows.get(&id)?;
                // No mutation until the entire window is admissible.
                let order = saved.tabs.iter().map(|t| t.id).collect::<Vec<_>>();
                if !order.iter().all(|&page| {
                    self.tabs.iter().any(|t| t.id == page)
                        || self.plugin_pages.contains_key(&page)
                        || self.can_handoff_file(page)
                }) {
                    self.restore_detached_fallback(id, cx);
                    return None;
                }
                let saved = self.opening_windows.remove(&id)?;
                let groups = saved
                    .groups
                    .into_iter()
                    .map(|node| Layout::new(node).expect("validated detached layout"))
                    .collect();
                let active = saved.active.unwrap_or(order[0]);
                (order, groups, active)
            }
        };
        let mut pages = Vec::with_capacity(order.len());
        for id in order {
            let mut page = self.take_page(id, cx);
            let reservation = match &mut page {
                MovingPage::Session(_) => DetachedPage::Session,
                MovingPage::Document(doc) => DetachedPage::Document(doc.reservation()),
                MovingPage::Bookmark(_) => DetachedPage::Bookmark,
                MovingPage::Plugin(page) => DetachedPage::Plugin(page.key.clone()),
            };
            self.detached.insert(id, reservation);
            pages.push((id, page));
        }
        Some(Handoff {
            pages,
            groups,
            active,
        })
    }

    fn take_page(&mut self, id: PageId, cx: &mut Context<Self>) -> MovingPage {
        if let Some(session) = self.take_session(id) {
            MovingPage::Session(session)
        } else if let Some(page) = self.take_plugin(id, cx) {
            MovingPage::Plugin(page)
        } else if let Some(bookmark) = self.take_bookmark(id) {
            MovingPage::Bookmark(bookmark)
        } else {
            MovingPage::Document(self.take_document(id))
        }
    }

    fn receive_page(&mut self, id: PageId, page: MovingPage, cx: &mut Context<Self>) {
        match page {
            MovingPage::Session(session) => self.receive_session(id, session, cx),
            MovingPage::Document(doc) => self.receive_document(doc, cx),
            MovingPage::Bookmark(bookmark) => self.receive_bookmark(id, bookmark, cx),
            MovingPage::Plugin(page) => self.receive_plugin(id, page, cx),
        }
        self.page_order.push(id);
    }

    fn receive_session(
        &mut self,
        id: PageId,
        session: gpui::Entity<crate::Session>,
        cx: &mut Context<Self>,
    ) {
        session.update(cx, |s, cx| {
            s.panels.update(cx, |p, cx| p.revoke_bound_review(cx));
            s.hide_recordings_for_handoff(cx);
            s.stop_agent_for_handoff(cx);
            s.suspend_plugins_for_handoff(cx);
        });
        self.tabs.push(Self::make_tab(id, session, cx));
    }

    pub(crate) fn return_to_owner(&mut self, cx: &mut Context<Self>) -> bool {
        self.transfer_to_owner(ReturnZone::Tabs, cx)
    }

    fn transfer_to_owner(&mut self, zone: ReturnZone, cx: &mut Context<Self>) -> bool {
        let Some(parent) = self.owner.clone() else {
            return false;
        };
        if self.dock.pending.is_some() {
            self.cancel_receiver(cx);
            return true;
        }
        let (Some(id), Some(window_id)) = (self.active, self.detached_window_id) else {
            return false;
        };
        if self.opening_files()
            || self.page_order.iter().any(|&page| {
                !self.tabs.iter().any(|t| t.id == page)
                    && !self.plugin_pages.contains_key(&page)
                    && !self.can_handoff_file(page)
            })
        {
            self.notice =
                Some(tr(cx, "Wait for the file to finish saving before moving it.").into());
            cx.notify();
            return false;
        }
        let source = cx.entity_id();
        let returned = parent
            .update(cx, |s, cx| {
                if s.detached_windows
                    .get(&window_id)
                    .map(|child| child.entity_id())
                    != Some(source)
                    || self
                        .page_order
                        .iter()
                        .any(|page| !s.detached.contains_key(page) || s.page_order.contains(page))
                {
                    return false;
                }
                // A close/Return always transfers the whole native window.
                // A rejected split leaves the source and every entity intact.
                match zone {
                    ReturnZone::Tabs => s.groups.append(&mut self.groups),
                    ReturnZone::Pane(target, edge) => {
                        if self.page_order.len() != 1 {
                            return false;
                        }
                        let Some(group) = s.active_group().and_then(|n| s.groups.get_mut(n)) else {
                            return false;
                        };
                        let Ok(plan) = group.plan_add(id, target, edge) else {
                            return false;
                        };
                        if group.commit(plan).is_err() {
                            return false;
                        }
                    }
                }
                // Returning ownership must not dismiss or defocus a review on
                // the current page. A background session does not block return.
                let select_returned = s.active.is_none() || !s.file_review_active(cx);
                s.detached_windows.remove(&window_id);
                for page in std::mem::take(&mut self.page_order) {
                    s.detached.remove(&page);
                    s.receive_page(page, self.take_page(page, cx), cx);
                }
                self.active = None;
                if select_returned {
                    s.cancel_pending_insertion(cx);
                    s.cancel_remote_checks();
                    s.active = Some(id);
                    s.reveal_active();
                    s.dock.focus_on_return = true;
                }
                s.changed(cx);
                true
            })
            .unwrap_or(false);
        if !returned {
            self.notice =
                Some("Return rejected. Your session is still open in this window.".into());
            cx.notify();
        }
        returned
    }

    pub(crate) fn focus_returned(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog.is_none() && std::mem::take(&mut self.dock.focus_on_return) {
            self.refocus(window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn drag_requires_five_points_of_euclidean_travel() {
        assert!(!engaged(point(px(3.), px(3.))));
        assert!(engaged(point(px(3.), px(-4.))));
    }

    #[test]
    fn relative_edges_and_middle_match_the_original_split_policy() {
        let rect = Bounds::new(point(px(50.), px(100.)), size(px(300.), px(600.)));
        for (x, y, expected) in [
            (51., 350., Some(Edge::Left)),
            (348., 350., Some(Edge::Right)),
            (200., 106., Some(Edge::Top)),
            (200., 690., Some(Edge::Bottom)),
            (200., 380., Some(Edge::Right)),
            (140., 380., Some(Edge::Left)),
            (141., 380., Some(Edge::Right)),
            (125., 250., Some(Edge::Left)),
            (10., 110., None),
        ] {
            assert_eq!(edge_at(rect, point(px(x), px(y))), expected);
        }
    }
}
