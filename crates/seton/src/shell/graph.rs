//! Concept map: a ringed layout of tag co-occurrence on the left, and a
//! structured explorer on the right (focused tag, its neighbours, AND-filter).

use std::collections::HashSet;

use gpui::prelude::FluentBuilder;
use gpui::{
    Context, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled,
    Window, div, px,
};
use seton_core::logic::graph::{ConceptGraphSnapshot, GraphFocus};

use super::SetonShell;
use super::widgets::{eyebrow, ghost_button, kbd, meta, pill, primary_button, shortcut};
use crate::actions::ToggleGraph;
use crate::theme::SetonTheme;

impl SetonShell {
    pub(super) fn render_graph(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = SetonTheme::get(cx).clone();
        let graph = self.graph(cx);
        let graph = graph.read(cx);
        let snapshot = graph.snapshot().clone();
        let focus = graph.focus().cloned();
        let filter: Vec<String> = graph.and_filter().to_vec();
        let filter_ids: HashSet<String> = filter.iter().map(|l| l.trim().to_lowercase()).collect();

        let focus_node = match &focus {
            Some(GraphFocus::Node(id)) => Some(id.clone()),
            _ => None,
        };
        let focus_edge = match &focus {
            Some(GraphFocus::Edge { left_id, right_id }) => {
                Some((left_id.clone(), right_id.clone()))
            }
            _ => None,
        };

        let map = self.render_map(&t, &snapshot, &focus_node, &focus_edge, &filter_ids, cx);

        // ── explorer panel ──────────────────────────────────────────────
        let panel = self
            .render_graph_panel(&t, &snapshot, focus_node, focus_edge, &filter_ids, cx)
            .into_any_element();

        // ── header ──────────────────────────────────────────────────────
        let rail_toggle = self.render_rail_toggle(window, cx);
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .h(px(48.0))
            .px(px(24.0))
            .border_b_1()
            .border_color(t.hairline)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .children(rail_toggle)
                    .child(meta(&t).text_color(t.ink_soft).child("Concept map"))
                    .child(meta(&t).child(format!(
                        "{} tags · {} links",
                        snapshot.nodes.len(),
                        snapshot.edges.len()
                    )))
                    .when(!filter.is_empty(), |el| {
                        el.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(meta(&t).child("· notes with"))
                                .children(filter.iter().enumerate().map(|(ix, label)| {
                                    let label = label.clone();
                                    pill(&t, ("filter-chip", ix))
                                        .h(px(22.0))
                                        .border_color(t.accent)
                                        .bg(t.accent_soft)
                                        .text_color(t.fg)
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let label = label.clone();
                                            this.graph(cx).update(cx, |g, cx| {
                                                g.toggle_filter_label(label, cx)
                                            });
                                        }))
                                        .child(format!("#{}", filter[ix]))
                                        .child(div().text_color(t.faint).child("×"))
                                }))
                                .child(ghost_button(&t, "graph-clear-filter", "Clear").on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.graph(cx).update(cx, |g, cx| g.clear_filter(cx));
                                    }),
                                )),
                        )
                    }),
            )
            .child(
                ghost_button(&t, "graph-back", "Back to writing")
                    .child(kbd(&t, shortcut("G")))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.on_toggle_graph(&ToggleGraph, window, cx);
                    })),
            );

        div()
            .flex()
            .flex_col()
            .size_full()
            .child(header)
            .child(div().flex().flex_1().min_h_0().child(map).child(panel))
    }

    fn render_graph_panel(
        &self,
        t: &SetonTheme,
        snapshot: &ConceptGraphSnapshot,
        focus_node: Option<String>,
        focus_edge: Option<(String, String)>,
        filter_ids: &HashSet<String>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let label_of = |id: &str| -> String {
            snapshot
                .nodes
                .iter()
                .find(|n| n.id == id)
                .map(|n| n.label.clone())
                .unwrap_or_else(|| id.to_string())
        };

        let mut body = div()
            .id("graph-panel")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(18.0))
            .py(px(16.0))
            .gap(px(14.0));

        if let Some((l, r)) = focus_edge {
            let left = label_of(&l);
            let right = label_of(&r);
            let together = snapshot
                .edges
                .iter()
                .find(|e| {
                    (e.left_id == l && e.right_id == r) || (e.left_id == r && e.right_id == l)
                })
                .map(|e| e.use_count)
                .unwrap_or(0);
            let labels = vec![left.clone(), right.clone()];
            body = body
                .child(eyebrow(t, "Link"))
                .child(
                    div()
                        .font_family(t.prose_font.clone())
                        .text_size(px(20.0))
                        .child(format!("#{left}  ↔  #{right}")),
                )
                .child(meta(t).child(match together {
                    1 => "Together on 1 note".to_string(),
                    n => format!("Together on {n} notes"),
                }))
                .child(
                    primary_button(t, "edge-filter", "Show these notes").on_click(cx.listener(
                        move |this, _, _, cx| {
                            let labels = labels.clone();
                            this.graph(cx)
                                .update(cx, |g, cx| g.set_filter_labels(labels, cx));
                        },
                    )),
                )
                .child(
                    ghost_button(t, "edge-back", "← Back to #".to_string() + &left)
                        .ml(px(-8.0))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let l = l.clone();
                            this.graph(cx).update(cx, |g, cx| g.focus_node(Some(l), cx));
                        })),
                );
        } else if let Some(id) = focus_node {
            let node = snapshot.nodes.iter().find(|n| n.id == id);
            let label = node.map(|n| n.label.clone()).unwrap_or_else(|| id.clone());
            let use_count = node.map(|n| n.use_count).unwrap_or(0);
            let filtered = filter_ids.contains(&id);

            let mut links: Vec<(String, String, i64)> = snapshot
                .edges
                .iter()
                .filter_map(|e| {
                    if e.left_id == id {
                        Some((e.right_id.clone(), e.right_label.clone(), e.use_count))
                    } else if e.right_id == id {
                        Some((e.left_id.clone(), e.left_label.clone(), e.use_count))
                    } else {
                        None
                    }
                })
                .collect();
            links.sort_by(|a, b| b.2.cmp(&a.2).then(a.1.cmp(&b.1)));

            let toggle_label = label.clone();
            body = body
                .child(eyebrow(t, "Tag"))
                .child(
                    div()
                        .font_family(t.prose_font.clone())
                        .text_size(px(24.0))
                        .child(format!("#{label}")),
                )
                .child(meta(t).child(format!(
                    "{} · {}",
                    match use_count {
                        1 => "1 note".to_string(),
                        n => format!("{n} notes"),
                    },
                    match links.len() {
                        1 => "1 link".to_string(),
                        n => format!("{n} links"),
                    }
                )))
                .child(
                    primary_button(
                        t,
                        "node-filter",
                        if filtered {
                            "Remove from filter"
                        } else {
                            "Filter notes by this tag"
                        },
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let label = toggle_label.clone();
                        this.graph(cx)
                            .update(cx, |g, cx| g.toggle_filter_label(label, cx));
                    })),
                )
                .when(!links.is_empty(), |el| {
                    el.child(eyebrow(t, "Often together with"))
                })
                .children(links.into_iter().enumerate().map(
                    |(ix, (other_id, other_label, count))| {
                        let edge_left = id.clone();
                        let edge_right = other_id.clone();
                        let add_label = other_label.clone();
                        let in_filter = filter_ids.contains(&other_id);
                        let hover = t.hover;
                        div()
                            .id(("link-row", ix))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .mx(px(-8.0))
                            .px(px(8.0))
                            .py(px(5.0))
                            .rounded(t.radius_sm)
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let (l, r) = (edge_left.clone(), edge_right.clone());
                                this.graph(cx).update(cx, |g, cx| g.focus_edge(l, r, cx));
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .min_w_0()
                                    .child(div().text_color(t.accent).child("#"))
                                    .child(div().truncate().child(other_label.clone()))
                                    .child(meta(t).child(format!("×{count}"))),
                            )
                            .child(
                                div()
                                    .id(("link-add", ix))
                                    .px(px(6.0))
                                    .rounded(t.radius_sm)
                                    .font_family(t.mono_font.clone())
                                    .text_size(t.meta_size)
                                    .text_color(if in_filter { t.accent } else { t.muted })
                                    .hover(|s| s.bg(t.accent_soft))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        let label = add_label.clone();
                                        this.graph(cx)
                                            .update(cx, |g, cx| g.toggle_filter_label(label, cx));
                                    }))
                                    .child(if in_filter { "in filter" } else { "+ filter" }),
                            )
                    },
                ));
        } else {
            let mut all: Vec<_> = snapshot.nodes.iter().collect();
            all.sort_by(|a, b| {
                b.use_count
                    .cmp(&a.use_count)
                    .then(a.label.to_lowercase().cmp(&b.label.to_lowercase()))
            });
            body = body
                .child(
                    div()
                        .text_size(t.small_size)
                        .text_color(t.muted)
                        .child("Pick a tag to see what it travels with. Add tags to the filter to narrow the notes in the rail."),
                )
                .child(eyebrow(t, "All tags"))
                .children(all.into_iter().enumerate().map(|(ix, n)| {
                    let id = n.id.clone();
                    let in_filter = filter_ids.contains(&n.id);
                    let hover = t.hover;
                    div()
                        .id(("tag-row", ix))
                        .flex()
                        .items_center()
                        .justify_between()
                        .mx(px(-8.0))
                        .px(px(8.0))
                        .py(px(4.0))
                        .rounded(t.radius_sm)
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let id = id.clone();
                            this.graph(cx).update(cx, |g, cx| g.focus_node(Some(id), cx));
                        }))
                        .child(
                            div()
                                .flex()
                                .gap(px(6.0))
                                .min_w_0()
                                .child(div().text_color(t.accent).child("#"))
                                .child(
                                    div()
                                        .truncate()
                                        .text_color(if in_filter { t.accent } else { t.fg })
                                        .child(n.label.clone()),
                                ),
                        )
                        .child(meta(t).child(n.use_count.to_string()))
                }));
        }

        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(288.0))
            .h_full()
            .border_l_1()
            .border_color(t.hairline)
            .bg(t.sidebar)
            .child(body)
    }
}
