//! Interactive concept map canvas: force-directed layout, pan (drag empty
//! space), zoom (scroll wheel, around the cursor), and draggable tags.
//!
//! Positions live in "world" units owned by [`MapView`]; the screen position
//! of a node is `world * zoom + pan`, relative to the map's top-left corner.

use std::cell::Cell;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Bounds, Context, Hsla, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, PathBuilder, Pixels, Point,
    ScrollWheelEvent, SharedString, StatefulInteractiveElement, Styled, canvas, div, point, px,
};
use seton_core::logic::graph::{ConceptGraphSnapshot, GraphFocus};

use super::SetonShell;
use super::widgets::{ghost_button, meta};
use crate::theme::SetonTheme;

/// Ideal edge length in world units.
const K: f32 = 90.0;
const MIN_ZOOM: f32 = 0.15;
const MAX_ZOOM: f32 = 4.0;
/// Pointer travel (px) below which a press counts as a click, not a drag.
const CLICK_SLOP: f32 = 4.0;
/// Room reserved around the fitted graph so labels never hit the edges.
const FIT_PAD_X: f32 = 150.0;
const FIT_PAD_Y: f32 = 48.0;

type P = Point<f32>;

enum Drag {
    Pan {
        start: Point<Pixels>,
        pan0: P,
        moved: bool,
    },
    Node {
        id: String,
        grab: P,
        start: Point<Pixels>,
        moved: bool,
    },
}

pub(super) struct MapView {
    pos: HashMap<String, P>,
    signature: u64,
    pan: P,
    zoom: f32,
    needs_fit: bool,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    drag: Option<Drag>,
}

impl Default for MapView {
    fn default() -> Self {
        Self {
            pos: HashMap::new(),
            signature: 0,
            pan: point(0.0, 0.0),
            zoom: 1.0,
            needs_fit: true,
            bounds: Rc::new(Cell::new(Bounds::default())),
            drag: None,
        }
    }
}

fn len(p: P) -> f32 {
    (p.x * p.x + p.y * p.y).sqrt()
}

fn signature(snapshot: &ConceptGraphSnapshot) -> u64 {
    let mut h = DefaultHasher::new();
    let mut ids: Vec<&str> = snapshot.nodes.iter().map(|n| n.id.as_str()).collect();
    ids.sort_unstable();
    ids.hash(&mut h);
    let mut edges: Vec<&str> = snapshot.edges.iter().map(|e| e.id.as_str()).collect();
    edges.sort_unstable();
    edges.hash(&mut h);
    h.finish()
}

impl MapView {
    fn origin(&self) -> Point<Pixels> {
        self.bounds.get().origin
    }

    fn size(&self) -> (f32, f32) {
        let s = self.bounds.get().size;
        (f32::from(s.width), f32::from(s.height))
    }

    fn local(&self, pos: Point<Pixels>) -> P {
        let o = self.origin();
        point(f32::from(pos.x - o.x), f32::from(pos.y - o.y))
    }

    fn to_world(&self, local: P) -> P {
        point(
            (local.x - self.pan.x) / self.zoom,
            (local.y - self.pan.y) / self.zoom,
        )
    }

    fn to_screen(&self, world: P) -> P {
        point(
            world.x * self.zoom + self.pan.x,
            world.y * self.zoom + self.pan.y,
        )
    }

    /// Re-runs the layout when the set of tags/links changed. Existing
    /// positions (including ones the user dragged) seed the new layout.
    fn sync(&mut self, snapshot: &ConceptGraphSnapshot) {
        let sig = signature(snapshot);
        if sig == self.signature {
            return;
        }
        self.signature = sig;
        let fresh = self.pos.is_empty();

        let ids: Vec<&str> = snapshot.nodes.iter().map(|n| n.id.as_str()).collect();
        let index: HashMap<&str, usize> = ids.iter().enumerate().map(|(i, id)| (*id, i)).collect();
        let max_edge = snapshot
            .edges
            .iter()
            .map(|e| e.use_count)
            .max()
            .unwrap_or(1)
            .max(1) as f32;
        let edges: Vec<(usize, usize, f32)> = snapshot
            .edges
            .iter()
            .filter_map(|e| {
                Some((
                    *index.get(e.left_id.as_str())?,
                    *index.get(e.right_id.as_str())?,
                    e.use_count as f32 / max_edge,
                ))
            })
            .collect();

        // Seed: keep known positions; new tags start near their placed
        // neighbours, or on a golden-angle spiral.
        let mut known: Vec<Option<P>> = ids.iter().map(|id| self.pos.get(*id).copied()).collect();
        let mut seeded: Vec<P> = Vec::with_capacity(ids.len());
        for i in 0..ids.len() {
            let p = known[i].unwrap_or_else(|| {
                let (mut sx, mut sy, mut c) = (0.0, 0.0, 0.0);
                for &(a, b, _) in &edges {
                    let other = if a == i {
                        b
                    } else if b == i {
                        a
                    } else {
                        continue;
                    };
                    if let Some(q) = known[other] {
                        sx += q.x;
                        sy += q.y;
                        c += 1.0;
                    }
                }
                let angle = i as f32 * 2.399_963;
                if c > 0.0 {
                    point(sx / c + 20.0 * angle.cos(), sy / c + 20.0 * angle.sin())
                } else {
                    let r = 40.0 * ((i + 1) as f32).sqrt();
                    point(r * angle.cos(), r * angle.sin())
                }
            });
            known[i] = Some(p);
            seeded.push(p);
        }

        let n = ids.len().max(1) as f32;
        let budget = 3_000_000.0 / (n * n);
        let (iterations, t0) = if fresh {
            (budget.clamp(40.0, 300.0) as usize, 80.0)
        } else {
            ((budget * 0.4).clamp(20.0, 120.0) as usize, 16.0)
        };
        let laid = simulate(seeded, &edges, iterations, t0);

        self.pos = ids
            .iter()
            .zip(laid)
            .map(|(id, p)| (id.to_string(), p))
            .collect();
        if fresh {
            self.needs_fit = true;
        }
    }

    fn fit(&mut self) {
        let (w, h) = self.size();
        if w <= 0.0 || h <= 0.0 || self.pos.is_empty() {
            return;
        }
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for p in self.pos.values() {
            x0 = x0.min(p.x);
            y0 = y0.min(p.y);
            x1 = x1.max(p.x);
            y1 = y1.max(p.y);
        }
        let bw = (x1 - x0).max(1.0);
        let bh = (y1 - y0).max(1.0);
        let zx = (w - 2.0 * FIT_PAD_X).max(60.0) / bw;
        let zy = (h - 2.0 * FIT_PAD_Y).max(60.0) / bh;
        self.zoom = zx.min(zy).clamp(MIN_ZOOM, 1.6);
        let cx = (x0 + x1) / 2.0;
        let cy = (y0 + y1) / 2.0;
        self.pan = point(w / 2.0 - cx * self.zoom, h / 2.0 - cy * self.zoom);
        self.needs_fit = false;
    }

    /// Zooms by `factor`, keeping the world point under `anchor` (local px) fixed.
    fn zoom_at(&mut self, anchor: P, factor: f32) {
        let world = self.to_world(anchor);
        self.zoom = (self.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        self.pan = point(
            anchor.x - world.x * self.zoom,
            anchor.y - world.y * self.zoom,
        );
    }

    fn zoom_center(&mut self, factor: f32) {
        let (w, h) = self.size();
        self.zoom_at(point(w / 2.0, h / 2.0), factor);
    }
}

/// Fruchterman–Reingold with a gentle pull to the origin so isolated tags
/// don't drift away.
fn simulate(mut p: Vec<P>, edges: &[(usize, usize, f32)], iterations: usize, t0: f32) -> Vec<P> {
    let n = p.len();
    let mut disp = vec![point(0.0f32, 0.0f32); n];
    for it in 0..iterations {
        let temp = t0 * (1.0 - it as f32 / iterations as f32) + 0.5;
        disp.iter_mut().for_each(|d| *d = point(0.0, 0.0));

        for i in 0..n {
            for j in (i + 1)..n {
                let mut d = point(p[i].x - p[j].x, p[i].y - p[j].y);
                let mut dist = len(d);
                if dist < 0.01 {
                    let a = (i * 31 + j * 17) as f32;
                    d = point(a.cos(), a.sin());
                    dist = 1.0;
                }
                let f = K * K / dist;
                let (ux, uy) = (d.x / dist * f, d.y / dist * f);
                disp[i].x += ux;
                disp[i].y += uy;
                disp[j].x -= ux;
                disp[j].y -= uy;
            }
        }

        for &(a, b, w) in edges {
            let d = point(p[a].x - p[b].x, p[a].y - p[b].y);
            let dist = len(d).max(0.01);
            let f = dist * dist / K * (0.6 + 0.6 * w);
            let (ux, uy) = (d.x / dist * f, d.y / dist * f);
            disp[a].x -= ux;
            disp[a].y -= uy;
            disp[b].x += ux;
            disp[b].y += uy;
        }

        for i in 0..n {
            disp[i].x -= p[i].x * 0.04;
            disp[i].y -= p[i].y * 0.04;
            let l = len(disp[i]);
            if l > 0.0 {
                let step = l.min(temp);
                p[i].x += disp[i].x / l * step;
                p[i].y += disp[i].y / l * step;
            }
        }
    }
    p
}

impl SetonShell {
    fn map_mouse_down(&mut self, ev: &MouseDownEvent, cx: &mut Context<Self>) {
        if ev.click_count >= 2 {
            self.map.fit();
            self.map.drag = None;
            cx.notify();
            return;
        }
        self.map.drag = Some(Drag::Pan {
            start: ev.position,
            pan0: self.map.pan,
            moved: false,
        });
    }

    fn node_mouse_down(&mut self, id: &str, ev: &MouseDownEvent, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let Some(node) = self.map.pos.get(id).copied() else {
            return;
        };
        let world = self.map.to_world(self.map.local(ev.position));
        self.map.drag = Some(Drag::Node {
            id: id.to_string(),
            grab: point(node.x - world.x, node.y - world.y),
            start: ev.position,
            moved: false,
        });
    }

    fn map_mouse_move(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        if ev.pressed_button != Some(MouseButton::Left) {
            self.map.drag = None;
            return;
        }
        let local = self.map.local(ev.position);
        let world = self.map.to_world(local);
        match &mut self.map.drag {
            Some(Drag::Pan { start, pan0, moved }) => {
                let dx = f32::from(ev.position.x - start.x);
                let dy = f32::from(ev.position.y - start.y);
                if !*moved && dx.hypot(dy) < CLICK_SLOP {
                    return;
                }
                *moved = true;
                self.map.pan = point(pan0.x + dx, pan0.y + dy);
                cx.notify();
            }
            Some(Drag::Node {
                id,
                grab,
                start,
                moved,
            }) => {
                let dx = f32::from(ev.position.x - start.x);
                let dy = f32::from(ev.position.y - start.y);
                if !*moved && dx.hypot(dy) < CLICK_SLOP {
                    return;
                }
                *moved = true;
                let next = point(world.x + grab.x, world.y + grab.y);
                if let Some(p) = self.map.pos.get_mut(id.as_str()) {
                    *p = next;
                }
                cx.notify();
            }
            None => {}
        }
    }

    fn map_mouse_up(&mut self, _: &MouseUpEvent, cx: &mut Context<Self>) {
        match self.map.drag.take() {
            // A click (no travel) on a tag toggles focus on it.
            Some(Drag::Node {
                id, moved: false, ..
            }) => {
                self.graph(cx).update(cx, |g, cx| {
                    let already = matches!(g.focus(), Some(GraphFocus::Node(f)) if *f == id);
                    g.focus_node((!already).then_some(id), cx);
                });
            }
            // A click on empty space clears focus.
            Some(Drag::Pan { moved: false, .. }) => {
                self.graph(cx).update(cx, |g, cx| {
                    if g.focus().is_some() {
                        g.focus_node(None, cx);
                    }
                });
            }
            _ => {}
        }
        cx.notify();
    }

    fn map_scroll(&mut self, ev: &ScrollWheelEvent, cx: &mut Context<Self>) {
        let dy = f32::from(ev.delta.pixel_delta(px(20.0)).y);
        if dy == 0.0 {
            return;
        }
        let factor = (dy * 0.0025).exp();
        let anchor = self.map.local(ev.position);
        self.map.zoom_at(anchor, factor);
        cx.stop_propagation();
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_map(
        &mut self,
        t: &SetonTheme,
        snapshot: &ConceptGraphSnapshot,
        focus_node: &Option<String>,
        focus_edge: &Option<(String, String)>,
        filter_ids: &HashSet<String>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if snapshot.nodes.is_empty() {
            return div()
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(6.0))
                        .max_w(px(340.0))
                        .child(
                            div()
                                .font_family(t.prose_font.clone())
                                .text_size(px(20.0))
                                .child("No tags yet"),
                        )
                        .child(
                            div()
                                .text_size(t.small_size)
                                .text_color(t.muted)
                                .text_center()
                                .child("Tags that appear on the same note get linked here."),
                        ),
                )
                .into_any_element();
        }

        self.map.sync(snapshot);
        if self.map.needs_fit {
            self.map.fit();
        }

        // Neighbourhood of the focus, for dimming.
        let mut neighbours: HashSet<&str> = HashSet::new();
        if let Some(f) = focus_node {
            for e in &snapshot.edges {
                if &e.left_id == f {
                    neighbours.insert(&e.right_id);
                } else if &e.right_id == f {
                    neighbours.insert(&e.left_id);
                }
            }
        }
        let lit = |id: &str| match (focus_node, focus_edge) {
            (Some(f), _) => f == id || neighbours.contains(id),
            (_, Some((l, r))) => l == id || r == id,
            _ => true,
        };
        let any_focus = focus_node.is_some() || focus_edge.is_some();

        let (w, h) = self.map.size();
        let zoom = self.map.zoom;
        let pan = self.map.pan;

        // ── edges ───────────────────────────────────────────────────────
        let max_edge = snapshot
            .edges
            .iter()
            .map(|e| e.use_count)
            .max()
            .unwrap_or(1)
            .max(1) as f32;
        let lines: Vec<(P, P, f32, Hsla)> = snapshot
            .edges
            .iter()
            .filter_map(|e| {
                let a = *self.map.pos.get(&e.left_id)?;
                let b = *self.map.pos.get(&e.right_id)?;
                let wgt = e.use_count as f32 / max_edge;
                let hot = match (focus_node, focus_edge) {
                    (Some(f), _) => &e.left_id == f || &e.right_id == f,
                    (_, Some((l, r))) => {
                        (&e.left_id == l && &e.right_id == r)
                            || (&e.left_id == r && &e.right_id == l)
                    }
                    _ => false,
                };
                let color = if hot {
                    t.accent.opacity(0.6 + 0.4 * wgt)
                } else if any_focus {
                    t.rule.opacity(0.25)
                } else {
                    t.rule.opacity(0.5 + 0.5 * wgt)
                };
                let width = (if hot {
                    1.4 + 2.2 * wgt
                } else {
                    0.8 + 1.6 * wgt
                }) * zoom.sqrt().clamp(0.6, 1.5);
                Some((a, b, width, color))
            })
            .collect();

        let bounds_cell = self.map.bounds.clone();
        let edges_canvas = canvas(
            move |bounds, window, _| {
                let prev = bounds_cell.get();
                bounds_cell.set(bounds);
                if prev.size != bounds.size {
                    window.refresh();
                }
            },
            move |bounds: Bounds<Pixels>, _, window, _| {
                let at = |p: P| {
                    point(
                        bounds.origin.x + px(p.x * zoom + pan.x),
                        bounds.origin.y + px(p.y * zoom + pan.y),
                    )
                };
                for (a, b, width, color) in &lines {
                    let mut builder = PathBuilder::stroke(px(*width));
                    builder.move_to(at(*a));
                    builder.line_to(at(*b));
                    if let Ok(path) = builder.build() {
                        window.paint_path(path, *color);
                    }
                }
            },
        )
        .absolute()
        .size_full();

        // ── nodes ───────────────────────────────────────────────────────
        let max_use = snapshot
            .nodes
            .iter()
            .map(|n| n.use_count)
            .max()
            .unwrap_or(1)
            .max(1) as f32;
        // Labels: all when zoomed in; otherwise only the most connected tags
        // and whatever relates to the focus/filter.
        let mut by_degree: Vec<usize> = snapshot.nodes.iter().map(|n| n.degree).collect();
        by_degree.sort_unstable_by(|a, b| b.cmp(a));
        let label_degree = by_degree.get(14).copied().unwrap_or(0).max(1);
        let node_scale = zoom.sqrt().clamp(0.6, 1.5);
        let dragging = match &self.map.drag {
            Some(Drag::Node {
                id, moved: true, ..
            }) => Some(id.clone()),
            _ => None,
        };

        let mut nodes: Vec<AnyElement> = Vec::with_capacity(snapshot.nodes.len());
        for n in &snapshot.nodes {
            let Some(world) = self.map.pos.get(&n.id).copied() else {
                continue;
            };
            let s = self.map.to_screen(world);
            if w > 0.0 && (s.x < -220.0 || s.x > w + 220.0 || s.y < -40.0 || s.y > h + 40.0) {
                continue;
            }
            let r = (4.0 + 7.0 * (n.use_count as f32 / max_use).sqrt()) * node_scale;
            let is_focus = focus_node.as_deref() == Some(n.id.as_str())
                || focus_edge
                    .as_ref()
                    .is_some_and(|(l, rr)| l == &n.id || rr == &n.id);
            let in_filter = filter_ids.contains(&n.id);
            let related = any_focus && lit(&n.id);
            let dim = !lit(&n.id);
            let show_label = zoom >= 0.85
                || n.degree >= label_degree
                || is_focus
                || related
                || in_filter
                || dragging.as_deref() == Some(n.id.as_str());
            // Labels flip to the left near the right edge so they stay inside.
            let flip = w > 0.0 && s.x > w - 170.0;
            let id = n.id.clone();
            let pad = 4.0;

            nodes.push(
                div()
                    .id(SharedString::from(format!("node-{}", n.id)))
                    .absolute()
                    .top(px(s.y - r - pad))
                    .map(|el| {
                        if flip {
                            el.right(px(w - s.x - r - pad)).flex_row_reverse()
                        } else {
                            el.left(px(s.x - r - pad))
                        }
                    })
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .p(px(pad))
                    .rounded(px(999.0))
                    .cursor_pointer()
                    .when(dim, |el| el.opacity(0.3))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            this.node_mouse_down(&id, ev, cx);
                        }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .size(px(r * 2.0))
                            .rounded(px(999.0))
                            .border_1()
                            .map(|el| {
                                if is_focus {
                                    el.bg(t.accent).border_color(t.accent)
                                } else if in_filter {
                                    el.bg(t.accent_soft).border_color(t.accent)
                                } else {
                                    el.bg(t.raised).border_color(t.ink_soft)
                                }
                            }),
                    )
                    .when(show_label, |el| {
                        el.child(
                            div()
                                .whitespace_nowrap()
                                .px(px(4.0))
                                .rounded(px(3.0))
                                .bg(t.bg.opacity(0.85))
                                .text_size(if is_focus { t.ui_size } else { t.small_size })
                                .text_color(if is_focus || in_filter || related {
                                    t.fg
                                } else {
                                    t.ink_soft
                                })
                                .child(n.label.clone()),
                        )
                    })
                    .into_any_element(),
            );
        }

        // ── zoom controls ───────────────────────────────────────────────
        let controls = div()
            .id("map-controls")
            .absolute()
            .left(px(16.0))
            .bottom(px(14.0))
            .flex()
            .items_center()
            .gap(px(2.0))
            .px(px(4.0))
            .py(px(3.0))
            .rounded(t.radius)
            .bg(t.raised)
            .border_1()
            .border_color(t.hairline)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .child(
                ghost_button(t, "zoom-out", "−").on_click(cx.listener(|this, _, _, cx| {
                    this.map.zoom_center(1.0 / 1.25);
                    cx.notify();
                })),
            )
            .child(
                meta(t)
                    .w(px(40.0))
                    .text_center()
                    .child(format!("{:.0}%", zoom * 100.0)),
            )
            .child(
                ghost_button(t, "zoom-in", "+").on_click(cx.listener(|this, _, _, cx| {
                    this.map.zoom_center(1.25);
                    cx.notify();
                })),
            )
            .child(div().w(px(1.0)).h(px(16.0)).bg(t.hairline))
            .child(
                ghost_button(t, "zoom-fit", "Fit").on_click(cx.listener(|this, _, _, cx| {
                    this.map.fit();
                    cx.notify();
                })),
            );

        let hint = meta(t)
            .absolute()
            .right(px(16.0))
            .bottom(px(18.0))
            .text_color(t.faint)
            .child("Scroll to zoom · drag to pan · drag a tag to move it · double-click to fit");

        div()
            .id("concept-map")
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .map(|el| {
                if self.map.drag.is_some() {
                    el.cursor_grabbing()
                } else {
                    el.cursor_grab()
                }
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| this.map_mouse_down(ev, cx)),
            )
            .on_mouse_move(
                cx.listener(|this, ev: &MouseMoveEvent, _, cx| this.map_mouse_move(ev, cx)),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseUpEvent, _, cx| this.map_mouse_up(ev, cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseUpEvent, _, cx| this.map_mouse_up(ev, cx)),
            )
            .on_scroll_wheel(
                cx.listener(|this, ev: &ScrollWheelEvent, _, cx| this.map_scroll(ev, cx)),
            )
            .child(edges_canvas)
            .children(nodes)
            .child(hint)
            .child(controls)
            .into_any_element()
    }
}
