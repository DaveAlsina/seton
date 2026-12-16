use std::collections::HashMap;

use crate::domain::note::{KnownTextContext, TextContextRelationship};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConceptGraphNode {
    pub id: String,
    pub label: String,
    pub use_count: i64,
    pub degree: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConceptGraphEdge {
    pub id: String,
    pub left_id: String,
    pub right_id: String,
    pub left_label: String,
    pub right_label: String,
    pub use_count: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GraphFocus {
    Node(String),
    Edge { left_id: String, right_id: String },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConceptGraphSnapshot {
    pub nodes: Vec<ConceptGraphNode>,
    pub edges: Vec<ConceptGraphEdge>,
    pub degree_map: HashMap<String, usize>,
}

pub fn build_graph_snapshot(
    known_contexts: &[KnownTextContext],
    relationships: &[TextContextRelationship],
) -> ConceptGraphSnapshot {
    let mut degree_map: HashMap<String, usize> = HashMap::new();
    let mut edges = Vec::with_capacity(relationships.len());

    for rel in relationships {
        let left_id = rel.left.trim().to_lowercase();
        let right_id = rel.right.trim().to_lowercase();
        if left_id.is_empty() || right_id.is_empty() || left_id == right_id {
            continue;
        }
        *degree_map.entry(left_id.clone()).or_insert(0) += 1;
        *degree_map.entry(right_id.clone()).or_insert(0) += 1;

        edges.push(ConceptGraphEdge {
            id: format!("{left_id}::{right_id}"),
            left_id,
            right_id,
            left_label: rel.left.clone(),
            right_label: rel.right.clone(),
            use_count: rel.use_count,
        });
    }

    let nodes = known_contexts
        .iter()
        .map(|ctx| ConceptGraphNode {
            id: ctx.normalized_label.clone(),
            label: ctx.label.clone(),
            use_count: ctx.use_count,
            degree: degree_map.get(&ctx.normalized_label).copied().unwrap_or(0),
        })
        .collect();

    ConceptGraphSnapshot {
        nodes,
        edges,
        degree_map,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_nodes_edges_and_degrees() {
        let contexts = vec![
            KnownTextContext {
                label: "Rust".into(),
                normalized_label: "rust".into(),
                use_count: 3,
            },
            KnownTextContext {
                label: "GPUI".into(),
                normalized_label: "gpui".into(),
                use_count: 2,
            },
        ];
        let rels = vec![TextContextRelationship {
            left: "Rust".into(),
            right: "GPUI".into(),
            use_count: 2,
        }];

        let snap = build_graph_snapshot(&contexts, &rels);
        assert_eq!(snap.nodes.len(), 2);
        assert_eq!(snap.edges.len(), 1);
        assert_eq!(snap.degree_map.get("rust"), Some(&1));
        assert_eq!(snap.degree_map.get("gpui"), Some(&1));
    }
}
