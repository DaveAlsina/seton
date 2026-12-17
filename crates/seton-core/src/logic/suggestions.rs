use std::collections::{HashMap, HashSet};

use crate::domain::note::{KnownTextContext, TextContextRelationship};
use crate::logic::contexts::normalize_url;

pub const MAX_SUGGESTIONS: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SuggestionSection {
    Clipboard,
    Related,
    Frequent,
    Create,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SuggestionKind {
    Existing,
    Create,
    ClipboardUrl,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suggestion {
    pub label: String,
    pub kind: SuggestionKind,
    pub section: SuggestionSection,
    pub score: i64,
    pub use_count: i64,
    pub related_score: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GhostCompletion {
    pub full_label: String,
    pub suffix: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommitTarget {
    Url(String),
    Tag(String),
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
            let section = if boost > 0 {
                SuggestionSection::Related
            } else {
                SuggestionSection::Frequent
            };
            Some(Suggestion {
                label: ctx.label.clone(),
                kind: SuggestionKind::Existing,
                section,
                score: base_score + boost,
                use_count: ctx.use_count,
                related_score: boost,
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

/// Builds the full suggestion list with optional clipboard URL fast-path,
/// Related (co-occurrence) and Frequent sections, and a `Create` entry when
/// `query` is non-empty, not a URL, and not already an existing/selected tag.
pub fn build_grouped_suggestions(
    query: &str,
    selected_labels: &[String],
    selected_urls: &[String],
    known_contexts: &[KnownTextContext],
    relationships: &[TextContextRelationship],
    clipboard_url: Option<&str>,
) -> Vec<Suggestion> {
    let trimmed = query.trim();
    let mut items = Vec::new();

    if trimmed.is_empty()
        && let Some(raw_clip) = clipboard_url
        && let Some(norm_url) = normalize_url(raw_clip)
    {
        let already_attached = selected_urls
            .iter()
            .any(|u| u.trim().eq_ignore_ascii_case(&norm_url));
        if !already_attached {
            items.push(Suggestion {
                label: norm_url,
                kind: SuggestionKind::ClipboardUrl,
                section: SuggestionSection::Clipboard,
                score: i64::MAX,
                use_count: 0,
                related_score: 0,
            });
        }
    }

    if !trimmed.is_empty() && normalize_url(trimmed).is_some() {
        return items;
    }

    items.extend(rank_text_context_suggestions(
        query,
        selected_labels,
        known_contexts,
        relationships,
    ));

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
                section: SuggestionSection::Create,
                score: -1,
                use_count: 0,
                related_score: 0,
            });
        }
    }

    items
}

/// Backwards-compatible wrapper around `build_grouped_suggestions` without clipboard URLs.
pub fn build_suggestion_belt(
    query: &str,
    selected_labels: &[String],
    known_contexts: &[KnownTextContext],
    relationships: &[TextContextRelationship],
) -> Vec<Suggestion> {
    build_grouped_suggestions(
        query,
        selected_labels,
        &[],
        known_contexts,
        relationships,
        None,
    )
}

/// Computes an inline ghost-text completion suffix for the current query from
/// the top prefix-matching existing tag (for `Tab` acceptance).
pub fn inline_ghost_completion(query: &str, suggestions: &[Suggestion]) -> Option<GhostCompletion> {
    let trimmed = query.trim();
    if trimmed.is_empty() || normalize_url(trimmed).is_some() {
        return None;
    }
    let query_lower = trimmed.to_lowercase();
    let query_chars = trimmed.chars().count();

    for suggestion in suggestions {
        if suggestion.kind != SuggestionKind::Existing {
            continue;
        }
        let cand_lower = suggestion.label.to_lowercase();
        if cand_lower.starts_with(&query_lower) && suggestion.label.chars().count() > query_chars {
            let suffix: String = suggestion.label.chars().skip(query_chars).collect();
            if !suffix.is_empty() {
                return Some(GhostCompletion {
                    full_label: suggestion.label.clone(),
                    suffix,
                });
            }
        }
    }

    None
}

/// Resolves what committing the composer should attach:
/// - Explicit URL input -> `CommitTarget::Url(normalized)`
/// - If the user explicitly navigated the popover (`explicit_selection = Some(ix)`),
///   commits that exact suggestion row.
/// - If `accept_suggestion` is true (`Tab`), accepts the inline ghost completion
///   or the first suggestion row.
/// - Otherwise (`Enter` with no arrow navigation), commits the exact typed query
///   (canonicalizing casing if it exact-matches an existing tag) without hijacking
///   novel prefixes into longer existing tags.
pub fn resolve_commit_target(
    query: &str,
    suggestions: &[Suggestion],
    explicit_selection: Option<usize>,
    accept_suggestion: bool,
) -> Option<CommitTarget> {
    let trimmed = query.trim();

    if let Some(url) = normalize_url(trimmed) {
        return Some(CommitTarget::Url(url));
    }

    if let Some(ix) = explicit_selection
        && let Some(selected) = suggestions.get(ix)
    {
        return Some(suggestion_to_commit_target(selected));
    }

    if accept_suggestion {
        if let Some(ghost) = inline_ghost_completion(trimmed, suggestions) {
            return Some(CommitTarget::Tag(ghost.full_label));
        }
        if let Some(first) = suggestions.first() {
            return Some(suggestion_to_commit_target(first));
        }
    }

    if trimmed.is_empty() {
        return None;
    }

    if let Some(exact) = suggestions
        .iter()
        .find(|s| s.kind == SuggestionKind::Existing && s.label.eq_ignore_ascii_case(trimmed))
    {
        return Some(CommitTarget::Tag(exact.label.clone()));
    }

    Some(CommitTarget::Tag(trimmed.to_string()))
}

fn suggestion_to_commit_target(suggestion: &Suggestion) -> CommitTarget {
    match suggestion.kind {
        SuggestionKind::ClipboardUrl => CommitTarget::Url(suggestion.label.clone()),
        SuggestionKind::Existing | SuggestionKind::Create => {
            CommitTarget::Tag(suggestion.label.clone())
        }
    }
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

    #[test]
    fn enter_does_not_hijack_novel_prefix_while_tab_accepts_ghost() {
        let known = vec![ctx("rust-lang", 5)];
        let belt = build_suggestion_belt("rust", &[], &known, &[]);

        // Enter without arrowing commits the novel tag "rust", not "rust-lang"
        assert_eq!(
            resolve_commit_target("rust", &belt, None, false),
            Some(CommitTarget::Tag("rust".into()))
        );

        // Ghost completion offers "-lang"
        assert_eq!(
            inline_ghost_completion("rust", &belt),
            Some(GhostCompletion {
                full_label: "rust-lang".into(),
                suffix: "-lang".into(),
            })
        );

        // Tab accepts the ghost completion "rust-lang"
        assert_eq!(
            resolve_commit_target("rust", &belt, None, true),
            Some(CommitTarget::Tag("rust-lang".into()))
        );

        // Arrow selection explicitly commits the selected row
        assert_eq!(
            resolve_commit_target("rust", &belt, Some(0), false),
            Some(CommitTarget::Tag("rust-lang".into()))
        );
    }

    #[test]
    fn grouped_suggestions_include_clipboard_url_and_sections() {
        let known = vec![ctx("cryptography", 3), ctx("number theory", 2), ctx("notes", 10)];
        let rels = vec![TextContextRelationship {
            left: "cryptography".into(),
            right: "number theory".into(),
            use_count: 4,
        }];

        let grouped = build_grouped_suggestions(
            "",
            &["cryptography".into()],
            &[],
            &known,
            &rels,
            Some("github.com/cbr4l0k/seton"),
        );

        assert_eq!(grouped[0].kind, SuggestionKind::ClipboardUrl);
        assert_eq!(grouped[0].section, SuggestionSection::Clipboard);
        assert_eq!(grouped[0].label, "https://github.com/cbr4l0k/seton");

        assert_eq!(grouped[1].label, "number theory");
        assert_eq!(grouped[1].section, SuggestionSection::Related);

        assert_eq!(grouped[2].label, "notes");
        assert_eq!(grouped[2].section, SuggestionSection::Frequent);

        // Tab on empty query commits the clipboard URL
        assert_eq!(
            resolve_commit_target("", &grouped, None, true),
            Some(CommitTarget::Url("https://github.com/cbr4l0k/seton".into()))
        );
    }
}
