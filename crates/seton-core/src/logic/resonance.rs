use std::collections::{HashMap, HashSet};

use crate::domain::note::{KnownTextContext, TextContextRelationship};
use crate::logic::contexts::starts_with_http_scheme;
use crate::logic::memory::NoteRelation;

pub const MAX_GHOST_TAGS: usize = 5;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GhostReason {
    /// A term or phrase in the current prose matched this existing tag.
    ProseMatch(String),
    /// Frequently co-occurs with an attached or matched tag.
    CoOccursWith(String),
    /// Conceptually inferred by TypeSafe Jev (`0..=100` calibrated probability).
    Semantic(u8),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GhostTag {
    pub label: String,
    pub reason: GhostReason,
    /// Relative resonance strength in `1..=100`.
    pub strength: u8,
    pub use_count: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResonantEcho {
    pub id: String,
    pub preview: String,
    pub body_excerpt: String,
    pub updated_at: String,
    pub tags: Vec<String>,
    pub shared_tags: Vec<String>,
    pub matched_terms: Vec<String>,
    /// Optional calibrated relevance percentage (`0..=100`) from TypeSafe Jev.
    pub semantic_score: Option<u8>,
    /// Classified relationship to the current draft (`Recall`, `Conflict`, `Connection`, `Related`).
    pub relation: NoteRelation,
    /// True when spaced-memory scheduling says this note should appear veiled for recall.
    pub is_due: bool,
    /// Optional concise explanation of the relation (e.g. `"Similar idea · #software"`).
    pub relation_note: Option<String>,
    /// Optional primary source title (e.g. `"NotebookLM · 05:12"` or `"Paper Title"`)
    /// shown on veiled cards as a memory cue.
    pub source_label: Option<String>,
}

/// Extracts inline `#tag` tokens from note prose while ignoring:
/// - Markdown headings (`# Heading`)
/// - Fenced code blocks (```` ```...``` ````) and inline code spans (`` `...` ``)
/// - URLs (`https://example.com/#anchor`)
/// - Pure numeric references (`#42`) and CSS hex colors (`#fff`, `#1a2b3c`)
///
/// Deduplicates case-insensitively while preserving first-seen order.
pub fn extract_inline_tags(body: &str) -> Vec<String> {
    let mut tags = Vec::new();
    let mut seen = HashSet::new();
    let mut in_fence = false;

    for line in body.lines() {
        let trimmed_start = line.trim_start();
        if trimmed_start.starts_with("```") || trimmed_start.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }

        let chars: Vec<(usize, char)> = line.char_indices().collect();
        let mut i = 0;
        let mut in_inline_code = false;

        while i < chars.len() {
            let (byte_ix, ch) = chars[i];
            if ch == '`' {
                in_inline_code = !in_inline_code;
                i += 1;
                continue;
            }
            if in_inline_code {
                i += 1;
                continue;
            }

            // Skip http:// or https:// URLs so fragments like `#section` aren't tags.
            if starts_with_http_scheme(&line[byte_ix..]) {
                while i < chars.len() && !chars[i].1.is_whitespace() {
                    i += 1;
                }
                continue;
            }

            if ch == '#' {
                let prev_ok = i == 0
                    || matches!(
                        chars[i - 1].1,
                        ' ' | '\t' | '(' | '[' | '{' | ',' | ';' | '"' | '\''
                    );
                if prev_ok && i + 1 < chars.len() {
                    let next_ch = chars[i + 1].1;
                    if next_ch.is_alphabetic() {
                        let start = chars[i + 1].0;
                        let mut end_idx = i + 1;
                        while end_idx < chars.len() {
                            let c = chars[end_idx].1;
                            if c.is_alphanumeric() || matches!(c, '-' | '_' | '/') {
                                end_idx += 1;
                            } else {
                                break;
                            }
                        }
                        let end_byte = if end_idx < chars.len() {
                            chars[end_idx].0
                        } else {
                            line.len()
                        };
                        let candidate = line[start..end_byte].trim_end_matches(['-', '_', '/']);
                        if !candidate.is_empty() && !is_hex_color(candidate) {
                            let key = candidate.to_lowercase();
                            if seen.insert(key) {
                                tags.push(candidate.to_string());
                            }
                        }
                        i = end_idx;
                        continue;
                    }
                }
            }

            i += 1;
        }
    }

    tags
}

fn is_hex_color(s: &str) -> bool {
    matches!(s.len(), 3 | 6 | 8)
        && s.bytes().all(|b| b.is_ascii_hexdigit())
        && s.bytes().any(|b| b.is_ascii_digit())
}

/// Infers up to `limit` Ghost Tags from live prose and co-occurring tags,
/// keeping previously shown ghosts in stable numbered slots so `Alt+1..5`
/// does not jump under the user's fingers while writing.
pub fn infer_ghost_tags(
    body: &str,
    attached_labels: &[String],
    dismissed_labels: &[String],
    known_contexts: &[KnownTextContext],
    relationships: &[TextContextRelationship],
    previous_slots: &[String],
    limit: usize,
) -> Vec<GhostTag> {
    if limit == 0 || known_contexts.is_empty() {
        return Vec::new();
    }

    let excluded: HashSet<String> = attached_labels
        .iter()
        .chain(dismissed_labels.iter())
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .collect();

    let prose_lower = strip_code_and_urls(body).to_lowercase();
    let prose_tokens = tokenize_prose(&prose_lower);

    let mut candidates: HashMap<String, (i64, GhostReason, &KnownTextContext)> = HashMap::new();
    let mut matched_seeds: Vec<(String, String)> = Vec::new();

    // 1. Direct prose resonance against known tags (word, phrase, or stem).
    if !prose_tokens.is_empty() {
        for ctx in known_contexts {
            if excluded.contains(&ctx.normalized_label) || ctx.normalized_label.len() < 2 {
                continue;
            }
            if let Some((score, matched_term)) =
                prose_tag_match(&prose_lower, &prose_tokens, &ctx.normalized_label)
            {
                let total = score + (ctx.use_count.min(20));
                matched_seeds.push((ctx.normalized_label.clone(), ctx.label.clone()));
                candidates.insert(
                    ctx.normalized_label.clone(),
                    (total, GhostReason::ProseMatch(matched_term), ctx),
                );
            }
        }
    }

    // 2. Co-occurrence resonance from attached tags + prose-matched tags.
    let mut seed_map: HashMap<String, String> = HashMap::new();
    for label in attached_labels {
        let norm = label.trim().to_lowercase();
        if !norm.is_empty() {
            seed_map.insert(norm, label.trim().to_string());
        }
    }
    for (norm, display) in matched_seeds {
        seed_map.entry(norm).or_insert(display);
    }

    if !seed_map.is_empty() {
        let known_by_norm: HashMap<&str, &KnownTextContext> = known_contexts
            .iter()
            .map(|c| (c.normalized_label.as_str(), c))
            .collect();

        for rel in relationships {
            let left = rel.left.trim().to_lowercase();
            let right = rel.right.trim().to_lowercase();
            let (target, seed_display) = if let Some(display) = seed_map.get(&left) {
                if seed_map.contains_key(&right) {
                    continue;
                }
                (right, display.clone())
            } else if let Some(display) = seed_map.get(&right) {
                if seed_map.contains_key(&left) {
                    continue;
                }
                (left, display.clone())
            } else {
                continue;
            };

            if excluded.contains(&target) || rel.use_count < 2 {
                continue;
            }
            let Some(&ctx) = known_by_norm.get(target.as_str()) else {
                continue;
            };

            let boost = (rel.use_count * 12).clamp(30, 70) + ctx.use_count.min(10);
            candidates
                .entry(target)
                .and_modify(|(score, _reason, _)| {
                    *score = (*score).max(boost) + 10;
                })
                .or_insert((boost, GhostReason::CoOccursWith(seed_display), ctx));
        }
    }

    let mut ranked: Vec<GhostTag> = candidates
        .into_values()
        .map(|(score, reason, ctx)| GhostTag {
            label: ctx.label.clone(),
            reason,
            strength: score.clamp(20, 100) as u8,
            use_count: ctx.use_count,
        })
        .collect();

    ranked.sort_by(|a, b| {
        b.strength
            .cmp(&a.strength)
            .then_with(|| b.use_count.cmp(&a.use_count))
            .then_with(|| a.label.to_lowercase().cmp(&b.label.to_lowercase()))
    });
    ranked.truncate(limit);

    // 3. Stabilize numbered slots so existing ghosts stay at their previous index.
    stabilize_slots(ranked, previous_slots, limit)
}

/// Merges local lexical/co-occurrence Ghost Tags with Jev semantic Ghost Tags
/// while preserving stable numbered slots for `Alt+1..5`.
///
/// Any tag that Jev explicitly evaluated (`evaluated_labels`) is governed
/// authoritatively by Jev: if Jev rejected it (didn't include it in `semantic`),
/// a noisy local stem/co-occurrence guess is evicted rather than kept.
pub fn merge_semantic_ghost_tags(
    local: Vec<GhostTag>,
    semantic: Vec<GhostTag>,
    evaluated_labels: &[String],
    previous_slots: &[String],
    limit: usize,
) -> Vec<GhostTag> {
    let evaluated: HashSet<String> = evaluated_labels
        .iter()
        .map(|s| s.trim().to_lowercase())
        .collect();

    let mut by_norm: HashMap<String, GhostTag> = HashMap::new();
    for ghost in local {
        let key = ghost.label.to_lowercase();
        // If Jev evaluated this tag, let Jev decide whether it belongs.
        if !evaluated.contains(&key) {
            by_norm.insert(key, ghost);
        }
    }
    for sem in semantic {
        by_norm.insert(sem.label.to_lowercase(), sem);
    }

    let mut merged: Vec<GhostTag> = by_norm.into_values().collect();
    merged.sort_by(|a, b| {
        b.strength
            .cmp(&a.strength)
            .then_with(|| b.use_count.cmp(&a.use_count))
            .then_with(|| a.label.to_lowercase().cmp(&b.label.to_lowercase()))
    });
    merged.truncate(limit);

    stabilize_slots(merged, previous_slots, limit)
}

fn stabilize_slots(ranked: Vec<GhostTag>, previous_slots: &[String], limit: usize) -> Vec<GhostTag> {
    if previous_slots.is_empty() || ranked.len() <= 1 {
        return ranked;
    }

    let mut by_norm: HashMap<String, GhostTag> = ranked
        .iter()
        .map(|g| (g.label.to_lowercase(), g.clone()))
        .collect();

    let mut slots: Vec<Option<GhostTag>> = vec![None; ranked.len().min(limit)];
    for (ix, prev) in previous_slots.iter().take(slots.len()).enumerate() {
        if let Some(ghost) = by_norm.remove(&prev.to_lowercase()) {
            slots[ix] = Some(ghost);
        }
    }

    let mut remaining: Vec<GhostTag> = ranked
        .into_iter()
        .filter(|g| by_norm.contains_key(&g.label.to_lowercase()))
        .collect();
    remaining.reverse();

    for slot in &mut slots {
        if slot.is_none() {
            *slot = remaining.pop();
        }
    }

    slots.into_iter().flatten().collect()
}

fn prose_tag_match(prose_lower: &str, tokens: &[String], tag_norm: &str) -> Option<(i64, String)> {
    if is_stopword(tag_norm) {
        return None;
    }

    // Multi-word tag phrase match (e.g. "number theory") on word boundaries.
    if tag_norm.contains(' ') {
        if contains_phrase_bounded(prose_lower, tag_norm) {
            return Some((88, tag_norm.to_string()));
        }
        return None;
    }

    // Single-word exact token match (ignoring stopwords).
    for token in tokens {
        if is_stopword(token) {
            continue;
        }
        if token == tag_norm {
            return Some((85, token.clone()));
        }
    }

    // Tight morphological/stem match: only for >= 5-char non-stopwords that
    // share a long root (>= 6 chars, or exact plural/verb suffix like `rusts`,
    // `cryptographic` <-> `cryptography`). Avoids 4-char collisions like
    // `form`/`formal` or `work`/`workshop`.
    if tag_norm.len() >= 5 {
        for token in tokens {
            if token.len() < 5 || is_stopword(token) {
                continue;
            }
            if is_close_inflection(token, tag_norm) {
                return Some((62, token.clone()));
            }
        }
    }

    None
}

fn contains_phrase_bounded(haystack: &str, needle: &str) -> bool {
    let mut start = 0;
    while let Some(rel) = haystack[start..].find(needle) {
        let idx = start + rel;
        let before_ok = haystack[..idx]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_alphanumeric());
        let after_ok = haystack[idx + needle.len()..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_alphanumeric());
        if before_ok && after_ok {
            return true;
        }
        start = idx + needle.len().max(1);
    }
    false
}

fn is_close_inflection(a: &str, b: &str) -> bool {
    let common = a
        .chars()
        .zip(b.chars())
        .take_while(|(ca, cb)| ca == cb)
        .count();
    let min_len = a.chars().count().min(b.chars().count());
    let max_len = a.chars().count().max(b.chars().count());
    // Either one is a direct suffix extension of the other (<= 3 extra chars, e.g. plural/ed/ing)
    // or both share at least 75% of the longer word and >= 6 leading characters
    // (e.g. `cryptographic` / `cryptography`).
    (common == min_len && max_len - min_len <= 3)
        || (common >= 6 && common * 4 >= max_len * 3)
}

/// Extracts distinctive keywords from prose for live FTS5 echo retrieval.
pub fn extract_echo_keywords(body: &str, max_terms: usize) -> Vec<String> {
    if max_terms == 0 {
        return Vec::new();
    }
    let clean = strip_code_and_urls(body).to_lowercase();
    let tokens = tokenize_prose(&clean);

    let mut freq: HashMap<String, usize> = HashMap::new();
    let mut first_pos: HashMap<String, usize> = HashMap::new();

    for (pos, tok) in tokens.into_iter().enumerate() {
        if tok.len() < 3 || is_stopword(&tok) || tok.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        *freq.entry(tok.clone()).or_insert(0) += 1;
        first_pos.entry(tok).or_insert(pos);
    }

    let mut ranked: Vec<(String, usize, usize)> = freq
        .into_iter()
        .map(|(word, count)| {
            let pos = first_pos.get(&word).copied().unwrap_or(0);
            (word, count, pos)
        })
        .collect();

    // Favor longer, repeated, more specific terms; break ties by recency in prose.
    ranked.sort_by(|a, b| {
        let score_a = a.1 * 10 + a.0.len().min(12);
        let score_b = b.1 * 10 + b.0.len().min(12);
        score_b.cmp(&score_a).then_with(|| b.2.cmp(&a.2))
    });

    ranked
        .into_iter()
        .take(max_terms)
        .map(|(word, _, _)| word)
        .collect()
}

fn strip_code_and_urls(body: &str) -> String {
    let mut out = String::with_capacity(body.len());
    let mut in_fence = false;
    for line in body.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        for word in line.split_whitespace() {
            let lower = word.to_ascii_lowercase();
            if lower.starts_with("http://") || lower.starts_with("https://") {
                continue;
            }
            out.push_str(word);
            out.push(' ');
        }
        out.push('\n');
    }
    out
}

fn tokenize_prose(lower_text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    for ch in lower_text.chars() {
        if ch.is_alphanumeric() || ch == '-' || ch == '_' {
            current.push(ch);
        } else if !current.is_empty() {
            let trimmed = current.trim_matches(['-', '_']);
            if !trimmed.is_empty() {
                tokens.push(trimmed.to_string());
            }
            current.clear();
        }
    }
    if !current.is_empty() {
        let trimmed = current.trim_matches(['-', '_']);
        if !trimmed.is_empty() {
            tokens.push(trimmed.to_string());
        }
    }
    tokens
}

const STOPWORDS: &[&str] = &[
    "about", "after", "again", "all", "also", "and", "any", "are", "because", "been", "before",
    "being", "between", "both", "but", "can", "could", "did", "does", "doing", "done", "down",
    "each", "even", "for", "from", "get", "getting", "got", "had", "has", "have", "having", "her",
    "here", "hers", "him", "his", "how", "into", "its", "just", "like", "make", "many", "may",
    "more", "most", "much", "must", "need", "not", "now", "off", "one", "only", "other", "our",
    "out", "over", "own", "really", "same", "see", "she", "should", "some", "still", "such",
    "take", "than", "that", "the", "their", "them", "then", "there", "these", "they", "thing",
    "think", "this", "those", "through", "time", "too", "under", "use", "using", "very", "want",
    "was", "way", "well", "were", "what", "when", "where", "which", "while", "who", "why", "will",
    "with", "without", "would", "you", "your",
];

fn is_stopword(word: &str) -> bool {
    STOPWORDS.binary_search(&word).is_ok()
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
    fn extracts_inline_tags_from_multibyte_prose() {
        // Regression: byte offsets 7/8 used to land inside `ó` and panic.
        assert_eq!(
            extract_inline_tags("Sobre cómo #diseño https://example.com/año#sección"),
            vec!["diseño"]
        );
    }

    #[test]
    fn extracts_inline_tags_while_ignoring_headings_code_and_urls() {
        let body = "\
# Markdown Heading
Reading about #cryptography and #gpui-ui today.
Check https://example.com/docs/#section and `#code-tag` and color #1a2b3c or #42.
```rust
let x = \"#fenced\";
```
Also (#rust) and #Cryptography again.";

        assert_eq!(
            extract_inline_tags(body),
            vec!["cryptography", "gpui-ui", "rust"]
        );
    }

    #[test]
    fn infers_ghost_tags_from_prose_and_cooccurrence_with_stable_slots() {
        let known = vec![
            ctx("cryptography", 5),
            ctx("number theory", 4),
            ctx("gpui", 3),
            ctx("rust", 8),
        ];
        let rels = vec![TextContextRelationship {
            left: "cryptography".into(),
            right: "number theory".into(),
            use_count: 4,
        }];

        let ghosts = infer_ghost_tags(
            "Working on cryptographic proofs in Rust",
            &[],
            &[],
            &known,
            &rels,
            &[],
            5,
        );
        let labels: Vec<&str> = ghosts.iter().map(|g| g.label.as_str()).collect();
        assert!(labels.contains(&"rust"));
        assert!(labels.contains(&"cryptography"));
        assert!(labels.contains(&"number theory"));

        // Re-running with previous_slots keeps existing ghosts in their exact slot index.
        let prev = vec!["number theory".to_string(), "rust".to_string()];
        let stable = infer_ghost_tags(
            "Working on cryptographic proofs in Rust",
            &[],
            &[],
            &known,
            &rels,
            &prev,
            5,
        );
        assert_eq!(stable[0].label, "number theory");
        assert_eq!(stable[1].label, "rust");
    }

    #[test]
    fn extracts_distinctive_echo_keywords_without_stopwords() {
        let kw = extract_echo_keywords(
            "This is just a note about spatial hypertext and incremental formalization https://example.com/foo",
            5,
        );
        assert!(kw.contains(&"spatial".to_string()));
        assert!(kw.contains(&"hypertext".to_string()));
        assert!(kw.contains(&"incremental".to_string()));
        assert!(kw.contains(&"formalization".to_string()));
        assert!(!kw.contains(&"this".to_string()));
        assert!(!kw.contains(&"about".to_string()));
    }
}
