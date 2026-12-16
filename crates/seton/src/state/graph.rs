use gpui::{Context, EventEmitter};
use seton_core::logic::graph::{ConceptGraphSnapshot, GraphFocus, build_graph_snapshot};
use seton_core::{KnownTextContext, TextContextRelationship};

#[derive(Clone, Debug)]
pub enum GraphEvent {
    Changed,
    FilterRequested(Vec<String>),
}

pub struct Graph {
    snapshot: ConceptGraphSnapshot,
    focus: Option<GraphFocus>,
    and_filter: Vec<String>,
}

impl Default for Graph {
    fn default() -> Self {
        Self::new()
    }
}

impl EventEmitter<GraphEvent> for Graph {}

impl Graph {
    pub fn new() -> Self {
        Self {
            snapshot: ConceptGraphSnapshot::default(),
            focus: None,
            and_filter: Vec::new(),
        }
    }

    pub fn snapshot(&self) -> &ConceptGraphSnapshot {
        &self.snapshot
    }

    pub fn focus(&self) -> Option<&GraphFocus> {
        self.focus.as_ref()
    }

    pub fn and_filter(&self) -> &[String] {
        &self.and_filter
    }

    pub fn rebuild(
        &mut self,
        known_contexts: &[KnownTextContext],
        relationships: &[TextContextRelationship],
        cx: &mut Context<Self>,
    ) {
        self.snapshot = build_graph_snapshot(known_contexts, relationships);
        cx.emit(GraphEvent::Changed);
        cx.notify();
    }

    pub fn focus_node(&mut self, node_id: Option<String>, cx: &mut Context<Self>) {
        self.focus = node_id.map(GraphFocus::Node);
        cx.emit(GraphEvent::Changed);
        cx.notify();
    }

    pub fn focus_edge(&mut self, left_id: String, right_id: String, cx: &mut Context<Self>) {
        self.focus = Some(GraphFocus::Edge { left_id, right_id });
        cx.emit(GraphEvent::Changed);
        cx.notify();
    }

    pub fn toggle_filter_label(&mut self, label: String, cx: &mut Context<Self>) {
        let normalized = label.trim().to_lowercase();
        if normalized.is_empty() {
            return;
        }
        if let Some(pos) = self
            .and_filter
            .iter()
            .position(|existing| existing.to_lowercase() == normalized)
        {
            self.and_filter.remove(pos);
        } else {
            self.and_filter.push(label);
        }
        cx.emit(GraphEvent::FilterRequested(self.and_filter.clone()));
        cx.emit(GraphEvent::Changed);
        cx.notify();
    }

    pub fn set_filter_labels(&mut self, labels: Vec<String>, cx: &mut Context<Self>) {
        self.and_filter = labels;
        cx.emit(GraphEvent::FilterRequested(self.and_filter.clone()));
        cx.emit(GraphEvent::Changed);
        cx.notify();
    }

    pub fn clear_filter(&mut self, cx: &mut Context<Self>) {
        if !self.and_filter.is_empty() {
            self.and_filter.clear();
            cx.emit(GraphEvent::FilterRequested(Vec::new()));
            cx.emit(GraphEvent::Changed);
            cx.notify();
        }
    }
}
