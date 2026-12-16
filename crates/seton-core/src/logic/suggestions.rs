use std::collections::{HashMap, HashSet};

use crate::domain::note::{KnownTextContext, TextContextRelationship};

pub const MAX_SUGGESTIONS: usize = 5;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SuggestionKind {
    Existing,
    Create,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suggestion {
    pub label: String,
    pub kind: SuggestionKind,
    pub score: i64,
    pub use_count: i64,
}

/// Ranks shared text contexts for the context composer:
/// - Match scores: exact (1000), prefix (700), substring (500), subsequence (300)
/// - Co-occurrence boost: `use_count * 10` when the paired label is already selected
/// - Excludes already-selected labels
/// - Returns at most `MAX_SUGGESTIONS` (5), tie-breaking by `use_count DESC`, then `label ASC`
pub fn rank_text_context_suggestions(
    query: &str,
    selected_labels: &[String],
    known_contexts: &[KnownTextContext],
    relationships: &[TextContextRelationship],
) -> Vec<Suggestion> {
    let normalized_query = query.trim().to_lowercase();
    let selected_normalized: HashSet<String> = selected_labels
        .iter()
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .collect();

    let relationship_boosts = build_relationship_boosts(&selected_normalized, relationships);

    let mut ranked: Vec<Suggestion> = known_contexts
        .iter()
        .filter(|ctx| !selected_normalized.contains(&ctx.normalized_label))
        .filter_map(|ctx| {
            let base_score = if normalized_query.is_empty() {
                0
            } else {
                match_score(&normalized_query, &ctx.normalized_label)?
            };
            let boost = relationship_boosts
                .get(&ctx.normalized_label)
                .copied()
                .unwrap_or(0);
            Some(Suggestion {
                label: ctx.label.clone(),
                kind: SuggestionKind::Existing,
                score: base_score + boost,
                use_count: ctx.use_count,
            })
        })
        .collect();

    ranked.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| b.use_count.cmp(&a.use_count))
            .then_with(|| a.label.to_lowercase().cmp(&b.label.to_lowercase()))
    });

    ranked.truncate(MAX_SUGGESTIONS);
    ranked
}

/// Builds the full suggestion belt, appending a `Create` entry when `query` is
/// non-empty and does not already match an existing or selected label.
pub fn build_suggestion_belt(
    query: &str,
    selected_labels: &[String],
    known_contexts: &[KnownTextContext],
    relationships: &[TextContextRelationship],
) -> Vec<Suggestion> {
    let mut items =
        rank_text_context_suggestions(query, selected_labels, known_contexts, relationships);

    let trimmed = query.trim();
    if !trimmed.is_empty() {
        let normalized = trimmed.to_lowercase();
        let already_exists = known_contexts
            .iter()
            .any(|c| c.normalized_label == normalized)
            || selected_labels
                .iter()
                .any(|s| s.trim().to_lowercase() == normalized);

        if !already_exists {
            items.push(Suggestion {
                label: trimmed.to_string(),
                kind: SuggestionKind::Create,
                score: -1,
                use_count: 0,
            });
        }
    }

    items
}

fn build_relationship_boosts(
    selected_normalized: &HashSet<String>,
    relationships: &[TextContextRelationship],
) -> HashMap<String, i64> {
    let mut boosts: HashMap<String, i64> = HashMap::new();
    if selected_normalized.is_empty() {
        return boosts;
    }

    for rel in relationships {
        let left = rel.left.trim().to_lowercase();
        let right = rel.right.trim().to_lowercase();
        let left_selected = selected_normalized.contains(&left);
        let right_selected = selected_normalized.contains(&right);

        if left_selected && !right_selected {
            *boosts.entry(right).or_insert(0) += rel.use_count * 10;
        } else if right_selected && !left_selected {
            *boosts.entry(left).or_insert(0) += rel.use_count * 10;
        }
    }

    boosts
}

fn match_score(query: &str, candidate: &str) -> Option<i64> {
    if candidate == query {
        Some(1000)
    } else if candidate.starts_with(query) {
        Some(700)
    } else if candidate.contains(query) {
        Some(500)
    } else if is_subsequence_match(query, candidate) {
        Some(300)
    } else {
        None
    }
}

fn is_subsequence_match(query: &str, candidate: &str) -> bool {
    let mut q_chars = query.chars().peekable();
    for c in candidate.chars() {
        if q_chars.peek() == Some(&c) {
            q_chars.next();
            if q_chars.peek().is_none() {
                return true;
            }
        }
    }
    q_chars.peek().is_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(label: &str, use_count: i64) -> KnownTextContext {
        KnownTextContext {
            label: label.into(),
            normalized_label: label.to_lowercase(),
            use_count,
        }
    }

    #[test]
    fn ranks_exact_prefix_substring_subsequence_and_cooccurrence() {
        let known = vec![
            ctx("cryptography", 3),
            ctx("crypto", 1),
            ctx("applied cryptography", 5),
            ctx("c-r-y-p-t", 2),
            ctx("number theory", 4),
        ];
        let rels = vec![TextContextRelationship {
            left: "cryptography".into(),
            right: "number theory".into(),
            use_count: 5,
        }];

        let results = rank_text_context_suggestions("crypto", &[], &known, &rels);
        let labels: Vec<&str> = results.iter().map(|s| s.label.as_str()).collect();
        assert_eq!(
            labels,
            vec!["crypto", "cryptography", "applied cryptography"]
        );

        // With "cryptography" selected, "number theory" gets a co-occurrence boost of +50
        let boosted =
            rank_text_context_suggestions("", &["cryptography".into()], &known, &rels);
        assert_eq!(boosted[0].label, "number theory");
        assert_eq!(boosted[0].score, 50);
    }

    #[test]
    fn belt_appends_create_entry_for_novel_query() {
        let known = vec![ctx("rust", 2)];
        let belt = build_suggestion_belt("gpui", &[], &known, &[]);
        assert_eq!(belt.len(), 1);
        assert_eq!(belt[0].kind, SuggestionKind::Create);
        assert_eq!(belt[0].label, "gpui");

        let exact_belt = build_suggestion_belt("Rust", &[], &known, &[]);
        assert_eq!(exact_belt.len(), 1);
        assert_eq!(exact_belt[0].kind, SuggestionKind::Existing);
    }
}
