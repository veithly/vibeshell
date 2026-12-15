//! Tab dragging and OS caption dragging are distinct gestures. Preview is
//! calculated from measured rectangles, never by temporarily mutating layout.
use crate::{
    Workspace, chrome,
    icon::{self, icon},
    launcher::tool,
    layout::{Axis, Edge, Layout, Node, PageId},
    panels::Page,
    theme::Palette,
    workspace::single,
};
use gpui::{
    Bounds, Context, CursorStyle, Div, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, Point, Size, Window, WindowBounds, canvas, div, point, prelude::*, px, relative, size,
};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

type Rect = Bounds<Pixels>;
type Position = Point<Pixels>;

#[derive(Default)]
struct Geometry {
    tabs: BTreeMap<PageId, Rect>,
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
    parent_window: Option<gpui::AnyWindowHandle>,
    incoming: Option<(PageId, ReturnZone)>,
}

impl Dock {
    pub(crate) fn active(&self) -> bool {
        self.gesture.is_some()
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
                        self.tabs.iter().position(|t| t.id == source),
                        self.tabs.iter().position(|t| t.id == target),
                    ) {
                        let tab = self.tabs.remove(from);
                        self.tabs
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

    pub(crate) fn toolbar(&self, window: &Window, p: Palette, cx: &Context<Self>) -> Div {
        *self.dock.geometry.borrow_mut() = Geometry::default();
        let detached = self.owner.is_some();
        let mut bar = div()
            .w_full()
            .h(px(chrome::HEIGHT))
            .flex_none()
            .flex()
            .items_center()
            .bg(crate::material::current(cx).chrome(p))
            .border_b_1()
            .border_color(p.bg_hl)
            .child(chrome::gutter(cx).w(px(
                if cfg!(target_os = "macos") && !window.is_fullscreen() {
                    84.
                } else {
                    8.
                },
            )));
        if matches!(self.dock.incoming, Some((_, ReturnZone::Tabs))) {
            bar = bar.border_color(p.accent).bg(p.accent.opacity(0.18));
        }
        if !self.tabs.is_empty() || self.documents.ids().next().is_some() {
            let mut rail = div()
                .id("tabs")
                .track_scroll(&self.tab_scroll)
                .flex()
                .min_w_0()
                .items_center()
                .gap(px(4.))
                .overflow_x_scroll();
            for t in &self.tabs {
                let id = t.id;
                let session = t.session.read(cx);
                let color = if session.ended {
                    p.red
                } else if session.connected.is_some() {
                    p.green
                } else {
                    p.yellow
                };
                let active = self.active == Some(id);
                let mut tab = div()
                    .id(("tab", id))
                    .relative()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(6.))
                    .px(px(10.))
                    .h(px(36.))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .when(active, |d| d.bg(p.bg).border_color(p.bg_hl).shadow_sm())
                    .hover(move |d| d.bg(p.bg_hl))
                    .child(self.dock.measuring(move |geo, b| {
                        geo.tabs.insert(id, b);
                    }))
                    .child(div().size(px(7.)).rounded_full().bg(color))
                    .when(session.panels.read(cx).is_recording(), |d| {
                        d.child(
                            div()
                                .debug_selector(|| "recording-indicator".into())
                                .text_color(p.red)
                                .child("REC"),
                        )
                    })
                    .child(
                        div()
                            .w(px(112.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(session.title.clone()),
                    )
                    .when(detached && DRAG_RETURN, |d| d.cursor(CursorStyle::OpenHand))
                    .when(!detached || DRAG_RETURN, |d| {
                        d.on_mouse_down(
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
                    });
                if !detached {
                    tab = tab.child(
                        div()
                            .id(("close", id))
                            .aria_label("Close session")
                            .size(px(18.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_md()
                            .cursor_pointer()
                            .hover(move |d| d.bg(p.red).text_color(p.on_accent))
                            .child(icon(icon::CLOSE, 13., p.fg_dark))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |s, _, w, cx| s.ask_close(id, w, cx))),
                    );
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
            for id in self.documents.ids() {
                rail = rail.child(self.document_tab(id, p, cx));
            }
            bar = bar.child(rail);
        }
        if !detached {
            bar = bar
                .child(
                    tool("New session", icon::ADD, p)
                        .on_click(cx.listener(|s, _, w, cx| s.show_launcher(false, w, cx))),
                )
                .child(
                    tool("Open local files", icon::DOCUMENT, p)
                        .on_click(cx.listener(|s, _, w, cx| s.pick_documents(w, cx))),
                );
        }
        if !detached
            && cx
                .try_global::<crate::terminal::PreferenceStore>()
                .is_some_and(|store| store.0.is_ok())
        {
            bar = bar.child(
                crate::button("Drafts", p, false)
                    .debug_selector(|| "recover-drafts".into())
                    .on_click(cx.listener(|s, _, w, cx| s.show_drafts(0, w, cx))),
            );
        }
        bar = bar.child(chrome::gutter(cx).flex_1().min_w(px(48.)));
        if detached {
            bar = bar.child(
                tool("Return to main window", icon::BACK, p)
                    .on_click(cx.listener(|s, _, w, cx| s.request_close(w, cx))),
            );
        } else if let Some(id) = self.active.filter(|_| self.current().is_some()) {
            bar = bar.child(
                tool("Open in a separate window", icon::OUT, p)
                    .on_click(cx.listener(move |s, _, w, cx| s.detach(id, w, cx))),
            );
            if self.current().is_some_and(|s| s.read(cx).ended) {
                bar = bar.child(
                    crate::button("Reconnect", p, false)
                        .debug_selector(|| "reconnect-session".into())
                        .on_click(cx.listener(move |s, _, w, cx| s.reconnect(id, w, cx))),
                );
            }
        }
        let available = self
            .current()
            .is_some_and(|s| s.read(cx).connected.is_some());
        if self.backend.is_ok() {
            bar = bar.child(
                tool("Recordings", icon::RECORDINGS, p)
                    .on_click(cx.listener(|s, _, w, cx| s.panel(Page::Recordings, w, cx))),
            );
        }
        if available
            && self.current().is_some_and(|s| {
                matches!(s.read(cx).target, vibeshell_native_core::Target::Saved(_))
            })
        {
            bar = bar.child(
                tool("SSH Tunnels", icon::TUNNELS, p)
                    .on_click(cx.listener(|s, _, w, cx| s.panel(Page::Tunnels, w, cx))),
            );
        }
        if available
            && self.current().is_some_and(|s| {
                matches!(s.read(cx).target, vibeshell_native_core::Target::Saved(_))
            })
        {
            bar = bar.child(
                tool("Agent review", icon::AGENT, p)
                    .on_click(cx.listener(|s, _, w, cx| s.panel(Page::Agent, w, cx))),
            );
        }
        bar.child(
            tool("Files", icon::FILES, p)
                .when(!available, |d| d.opacity(0.45).cursor_default())
                .when(available, |d| {
                    d.on_click(cx.listener(|s, _, w, cx| s.panel(Page::Files, w, cx)))
                }),
        )
        .child(
            tool("Snippets", icon::SNIPPETS, p)
                .on_click(cx.listener(|s, _, w, cx| s.panel(Page::Snippets, w, cx))),
        )
        .child(
            tool("Plugins", icon::PLUGINS, p)
                .debug_selector(|| "plugin-toolbar".into())
                .on_click(cx.listener(|s, _, w, cx| s.panel(Page::Plugins, w, cx))),
        )
        .child(
            tool("Settings", icon::SETTINGS, p)
                .on_click(cx.listener(|s, _, w, cx| s.panel(Page::Settings, w, cx))),
        )
        .child(chrome::controls(window, p, cx))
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
        if let Some(document) = self.document_view(p, cx) {
            area.child(document)
        } else if let Some(group) = self.active_group() {
            let tree = self.groups[group].root();
            area.child(self.render_node(tree, vec![], group, p, cx))
        } else if self.owner.is_some() {
            area.bg(crate::material::current(cx).panel(p))
                .child("Moving session…")
        } else {
            area.bg(crate::material::current(cx).panel(p))
                .flex_col()
                .gap_3()
                .text_color(p.fg_dark)
                .child(if DRAG_RETURN {
                    "Drag a detached tab here on the same display, or use Return to main window."
                } else {
                    "To return a detached tab, use Return to main window in its toolbar."
                })
                .child(
                    crate::button("Open a connection", p, true)
                        .on_click(cx.listener(|s, _, w, cx| s.show_launcher(false, w, cx))),
                )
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
                let Some(session) = self
                    .tabs
                    .iter()
                    .find(|t| t.id == id)
                    .map(|t| t.session.clone())
                else {
                    return base;
                };
                let split = !path.is_empty();
                let mut pane = base
                    .border_1()
                    .border_color(if self.active == Some(id) && split {
                        p.accent
                    } else {
                        p.bg_hl
                    })
                    .child(self.dock.measuring(move |geo, b| {
                        geo.panes.insert(id, b);
                    }))
                    .child(session)
                    // Terminal selection consumes the bubble phase. Record
                    // the real clicked session first so toolbar actions don't
                    // target the previously active pane.
                    .capture_any_mouse_down(cx.listener(
                        move |s, event: &MouseDownEvent, _, cx| {
                            if event.button == MouseButton::Left
                                && s.active != Some(id)
                                && s.dialog.is_none()
                                && !s.dock.active()
                            {
                                s.cancel_remote_checks();
                                s.cancel_pending_insertion(cx);
                                s.active = Some(id);
                                s.changed(cx);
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
                    .hover(move |s| s.bg(p.accent))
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

    fn detach(&mut self, id: PageId, window: &mut Window, cx: &mut Context<Self>) {
        if self.owner.is_some() || self.opening.is_some() || self.dialog.is_some() {
            return;
        }
        if self.tabs.iter().find(|t| t.id == id).is_some_and(|tab| {
            self.documents
                .pending_for(tab.session.read(cx).connected.as_ref())
        }) {
            self.notice = Some(
                "Save or discard the edits attached to this session before detaching it.".into(),
            );
            cx.notify();
            return;
        }
        self.cancel_gesture(cx);
        self.opening = Some(id);
        let owner = cx.weak_entity();
        let backend = self.backend.clone();
        let parent_window = window.window_handle();
        let mut options = chrome::options(cx);
        options.display_id = window.display(cx).map(|d| d.id());
        let bounds = window.bounds();
        let origin = point(bounds.left() + px(32.), bounds.top() + px(32.));
        options.window_bounds = Some(WindowBounds::Windowed(Bounds::new(
            origin,
            size(px(880.), px(640.)),
        )));
        let opening = cx.open_window(options, move |window, cx| {
            let destination =
                cx.new(|cx| Self::new(backend, Some(owner.clone()), Ok(None), window, cx));
            destination.update(cx, |s, _| s.dock.parent_window = Some(parent_window));
            let receiver = destination.downgrade();
            // This callback is registered on the receiver itself. An open error,
            // early close or missing source leaves the original entity in place.
            window.on_next_frame(move |window, cx| {
                let _ = receiver.update(cx, |to, cx| {
                    let transferred = owner
                        .update(cx, |from, cx| {
                            if from.opening != Some(id) {
                                return None;
                            }
                            from.opening = None;
                            let tab = from.tabs.iter().find(|t| t.id == id)?;
                            from.detached.insert(id, Self::saved_tab(tab, cx));
                            from.remove_tab(id, cx)
                        })
                        .ok()
                        .flatten();
                    let Some(session) = transferred else {
                        window.remove_window();
                        return;
                    };
                    session.update(cx, |s, cx| s.hide_recordings_for_handoff(cx));
                    session.update(cx, |s, cx| s.stop_agent_for_handoff(cx));
                    session.update(cx, |s, cx| s.suspend_plugins_for_handoff(cx));
                    to.tabs.push(Self::make_tab(id, session, cx));
                    to.groups.push(single(id));
                    to.activate(id, window, cx);
                });
            });
            destination
        });
        cx.spawn(async move |owner, cx| {
            if let Err(error) = opening.await {
                let _ = owner.update(cx, |s, cx| {
                    if s.opening == Some(id) {
                        s.opening = None;
                    }
                    s.notice = Some(format!("Could not open the separate window: {error}"));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(crate) fn return_to_owner(&mut self, cx: &mut Context<Self>) -> bool {
        self.transfer_to_owner(ReturnZone::Tabs, cx)
    }

    fn transfer_to_owner(&mut self, zone: ReturnZone, cx: &mut Context<Self>) -> bool {
        let Some(parent) = self.owner.clone() else {
            return false;
        };
        let tab = self.tabs.first().map(|t| (t.id, t.session.clone()));
        let returned = parent
            .update(cx, move |s, cx| {
                let Some((id, session)) = tab else {
                    s.opening = None;
                    return true;
                };
                if !s.detached.contains_key(&id) || s.tabs.iter().any(|t| t.id == id) {
                    return false;
                }
                // All fallible checks precede the ownership mutation. A stale
                // target or full group leaves the child and its PTY intact.
                match zone {
                    ReturnZone::Tabs => s.groups.push(single(id)),
                    ReturnZone::Pane(target, edge) => {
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
                s.cancel_pending_insertion(cx);
                s.detached.remove(&id);
                session.update(cx, |s, cx| s.hide_recordings_for_handoff(cx));
                session.update(cx, |s, cx| s.stop_agent_for_handoff(cx));
                session.update(cx, |s, cx| s.suspend_plugins_for_handoff(cx));
                s.tabs.push(Self::make_tab(id, session, cx));
                s.cancel_remote_checks();
                s.active = Some(id);
                s.dock.focus_on_return = true;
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
        if std::mem::take(&mut self.dock.focus_on_return) {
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
