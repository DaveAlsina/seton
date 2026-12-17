use std::collections::{HashMap, HashSet};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::domain::note::KnownTextContext;
use crate::error::{CoreError, CoreResult};
use crate::logic::memory::{NoteRelation, RecallGrade, ScoredSentence};
use crate::logic::resonance::{GhostReason, GhostTag, ResonantEcho};

pub const DEFAULT_JEV_ENDPOINT: &str = "https://api.typesafe.ai/v1/systemone";
pub const DEFAULT_JEV_MODEL: &str = "jev-latest";

const MAX_JEV_TAG_CANDIDATES: usize = 32;
const MAX_JEV_ECHO_CANDIDATES: usize = 6;
const TAG_NOUL_THRESHOLD: f64 = 0.72;
const ECHO_NOUL_THRESHOLD: f64 = 0.68;
const CONFLICT_NOUL_THRESHOLD: f64 = 0.78;
const CONNECTION_NOUL_THRESHOLD: f64 = 0.76;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JevConfig {
    pub api_key: String,
    pub endpoint: String,
    pub model: String,
}

impl JevConfig {
    /// Resolves Jev credentials from `TYPESAFE_API_KEY` or `JEV_API_KEY`,
    /// falling back to `<config_dir>/typesafe/api_key` (e.g.
    /// `~/.config/typesafe/api_key`). Optional overrides: `JEV_ENDPOINT`, `JEV_MODEL`.
    pub fn resolve() -> Option<Self> {
        let api_key = std::env::var("TYPESAFE_API_KEY")
            .ok()
            .or_else(|| std::env::var("JEV_API_KEY").ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(Self::read_key_from_config_file)?;

        let endpoint = std::env::var("JEV_ENDPOINT")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_JEV_ENDPOINT.to_string());

        let model = std::env::var("JEV_MODEL")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_JEV_MODEL.to_string());

        Some(Self {
            api_key,
            endpoint,
            model,
        })
    }

    fn read_key_from_config_file() -> Option<String> {
        let path = dirs::config_dir()?.join("typesafe").join("api_key");
        let raw = std::fs::read_to_string(path).ok()?;
        let trimmed = raw.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JevEnrichment {
    pub semantic_ghosts: Vec<GhostTag>,
    /// All tag labels Jev explicitly evaluated in this pass (so rejected local
    /// guesses can be cleanly evicted).
    pub evaluated_tags: Vec<String>,
    pub reranked_echoes: Vec<ResonantEcho>,
}

#[derive(Debug, Serialize)]
struct JevRequest {
    model: String,
    state: Value,
    questions: HashMap<String, JevQuestion>,
}

#[derive(Debug, Serialize)]
struct JevQuestion {
    #[serde(rename = "type")]
    kind: &'static str,
    instructions: String,
}

#[derive(Debug, Deserialize)]
struct JevResponse {
    #[serde(default)]
    answers: HashMap<String, JevAnswer>,
}

#[derive(Debug, Deserialize)]
struct JevAnswer {
    #[serde(default)]
    noul: Option<f64>,
}

#[derive(Clone)]
pub struct JevClient {
    config: JevConfig,
    http: reqwest::Client,
}

impl JevClient {
    pub fn new(config: JevConfig) -> CoreResult<Self> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_millis(6000))
            .build()
            .map_err(|err| CoreError::Runtime(format!("failed to build Jev HTTP client: {err}")))?;
        Ok(Self { config, http })
    }

    /// Evaluates candidate vault tags and candidate past notes in a single
    /// TypeSafe Jev `systemone` request using `noul` propositions.
    ///
    /// `priority_tags` (e.g. tags from FTS5-similar notes or local matches) are
    /// included ahead of pure frequency order so niche vault tags are never
    /// starved out of the candidate window.
    pub async fn score_marginalia(
        &self,
        body: &str,
        attached_tags: &[String],
        dismissed_tags: &[String],
        known_contexts: &[KnownTextContext],
        priority_tags: &[String],
        candidate_echoes: &[ResonantEcho],
    ) -> CoreResult<JevEnrichment> {
        let excluded: HashSet<String> = attached_tags
            .iter()
            .chain(dismissed_tags.iter())
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty())
            .collect();

        let known_by_norm: HashMap<&str, &KnownTextContext> = known_contexts
            .iter()
            .map(|c| (c.normalized_label.as_str(), c))
            .collect();

        let mut tag_candidates: Vec<&KnownTextContext> = Vec::new();
        let mut chosen: HashSet<&str> = HashSet::new();

        for label in priority_tags {
            let norm = label.trim().to_lowercase();
            if excluded.contains(&norm) {
                continue;
            }
            if let Some(&ctx) = known_by_norm.get(norm.as_str())
                && chosen.insert(ctx.normalized_label.as_str())
            {
                tag_candidates.push(ctx);
                if tag_candidates.len() >= MAX_JEV_TAG_CANDIDATES {
                    break;
                }
            }
        }

        if tag_candidates.len() < MAX_JEV_TAG_CANDIDATES {
            for ctx in known_contexts {
                if excluded.contains(&ctx.normalized_label) {
                    continue;
                }
                if chosen.insert(ctx.normalized_label.as_str()) {
                    tag_candidates.push(ctx);
                    if tag_candidates.len() >= MAX_JEV_TAG_CANDIDATES {
                        break;
                    }
                }
            }
        }

        let echo_candidates: Vec<&ResonantEcho> = candidate_echoes
            .iter()
            .take(MAX_JEV_ECHO_CANDIDATES)
            .collect();

        if tag_candidates.is_empty() && echo_candidates.is_empty() {
            return Ok(JevEnrichment::default());
        }

        let request = build_marginalia_request(
            &self.config.model,
            body,
            attached_tags,
            &tag_candidates,
            &echo_candidates,
        );

        let payload = serde_json::to_vec(&request)
            .map_err(|err| CoreError::Runtime(format!("failed to serialize Jev request: {err}")))?;

        let resp = self
            .http
            .post(&self.config.endpoint)
            .bearer_auth(&self.config.api_key)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(payload)
            .send()
            .await
            .map_err(|err| CoreError::Runtime(format!("Jev request failed: {err}")))?;

        if !resp.status().is_success() {
            let status = resp.status();
            return Err(CoreError::Runtime(format!("Jev returned HTTP {status}")));
        }

        let bytes = resp
            .bytes()
            .await
            .map_err(|err| CoreError::Runtime(format!("failed reading Jev response: {err}")))?;

        let parsed: JevResponse = serde_json::from_slice(&bytes)
            .map_err(|err| CoreError::Runtime(format!("invalid Jev response JSON: {err}")))?;

        Ok(parse_marginalia_response(
            &parsed,
            &tag_candidates,
            &echo_candidates,
        ))
    }

    /// Grades a user's recall attempt against each sentence of the original note
    /// in a single batched `noul` call so remembered sentences come up in full ink
    /// and forgotten sentences stay pale.
    pub async fn grade_recall(
        &self,
        attempt: &str,
        sentences: &[String],
    ) -> CoreResult<RecallGrade> {
        if sentences.is_empty() {
            return Ok(RecallGrade {
                sentences: Vec::new(),
                overall_pct: 100,
            });
        }

        let mut questions = HashMap::new();
        for (ix, _) in sentences.iter().enumerate() {
            questions.insert(
                format!("sent_{ix}"),
                JevQuestion {
                    kind: "noul",
                    instructions: format!(
                        "Does recall_attempt capture the core idea of original_sentences[{ix}] (even if paraphrased in different words)?"
                    ),
                },
            );
        }

        let request = JevRequest {
            model: self.config.model.clone(),
            state: json!({
                "recall_attempt": attempt,
                "original_sentences": sentences,
            }),
            questions,
        };

        let payload = serde_json::to_vec(&request)
            .map_err(|err| CoreError::Runtime(format!("failed to serialize Jev recall request: {err}")))?;

        let resp = self
            .http
            .post(&self.config.endpoint)
            .bearer_auth(&self.config.api_key)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(payload)
            .send()
            .await
            .map_err(|err| CoreError::Runtime(format!("Jev recall request failed: {err}")))?;

        if !resp.status().is_success() {
            let status = resp.status();
            return Err(CoreError::Runtime(format!("Jev recall returned HTTP {status}")));
        }

        let bytes = resp
            .bytes()
            .await
            .map_err(|err| CoreError::Runtime(format!("failed reading Jev recall response: {err}")))?;

        let parsed: JevResponse = serde_json::from_slice(&bytes)
            .map_err(|err| CoreError::Runtime(format!("invalid Jev recall JSON: {err}")))?;

        let mut scored = Vec::with_capacity(sentences.len());
        let mut total = 0u32;
        for (ix, text) in sentences.iter().enumerate() {
            let prob = parsed
                .answers
                .get(&format!("sent_{ix}"))
                .and_then(|a| a.noul)
                .unwrap_or(0.5);
            let pct = (prob * 100.0).round().clamp(0.0, 100.0) as u8;
            total += pct as u32;
            scored.push(ScoredSentence {
                text: text.clone(),
                recall_pct: pct,
            });
        }

        let overall_pct = (total / scored.len() as u32) as u8;
        Ok(RecallGrade {
            sentences: scored,
            overall_pct,
        })
    }
}

fn build_marginalia_request(
    model: &str,
    body: &str,
    attached_tags: &[String],
    tag_candidates: &[&KnownTextContext],
    echo_candidates: &[&ResonantEcho],
) -> JevRequest {
    let mut questions = HashMap::new();

    for (ix, ctx) in tag_candidates.iter().enumerate() {
        questions.insert(
            format!("tag_{ix}"),
            JevQuestion {
                kind: "noul",
                instructions: format!(
                    "Would a careful writer specifically file current_note under the tag '{}'? Answer yes only if the note is directly and substantially about '{}', not merely tangentially related.",
                    ctx.label, ctx.label
                ),
            },
        );
    }

    let echo_state: Vec<Value> = echo_candidates
        .iter()
        .enumerate()
        .map(|(ix, echo)| {
            questions.insert(
                format!("echo_{ix}"),
                JevQuestion {
                    kind: "noul",
                    instructions: format!(
                        "Is past_notes[{ix}] genuinely about the same topic or directly useful background for current_note (not just a coincidental word overlap)?"
                    ),
                },
            );
            questions.insert(
                format!("conflict_{ix}"),
                JevQuestion {
                    kind: "noul",
                    instructions: format!(
                        "Do current_note and past_notes[{ix}] make conflicting claims, tension, or opposing recommendations that require a qualification for both to hold?"
                    ),
                },
            );
            if echo.shared_tags.is_empty() {
                questions.insert(
                    format!("bridge_{ix}"),
                    JevQuestion {
                        kind: "noul",
                        instructions: format!(
                            "Do current_note and past_notes[{ix}] express the same underlying principle or pattern despite coming from different topics or domains?"
                        ),
                    },
                );
            }
            json!({
                "index": ix,
                "excerpt": echo.body_excerpt,
                "tags": echo.tags,
            })
        })
        .collect();

    let state = json!({
        "current_note": body,
        "attached_tags": attached_tags,
        "past_notes": echo_state,
    });

    JevRequest {
        model: model.to_string(),
        state,
        questions,
    }
}

fn parse_marginalia_response(
    response: &JevResponse,
    tag_candidates: &[&KnownTextContext],
    echo_candidates: &[&ResonantEcho],
) -> JevEnrichment {
    let mut semantic_ghosts = Vec::new();
    for (ix, ctx) in tag_candidates.iter().enumerate() {
        let key = format!("tag_{ix}");
        if let Some(prob) = response.answers.get(&key).and_then(|a| a.noul)
            && prob >= TAG_NOUL_THRESHOLD
        {
            let pct = (prob * 100.0).round().clamp(1.0, 100.0) as u8;
            semantic_ghosts.push(GhostTag {
                label: ctx.label.clone(),
                reason: GhostReason::Semantic(pct),
                strength: pct,
                use_count: ctx.use_count,
            });
        }
    }
    semantic_ghosts.sort_by(|a, b| {
        b.strength
            .cmp(&a.strength)
            .then_with(|| b.use_count.cmp(&a.use_count))
            .then_with(|| a.label.to_lowercase().cmp(&b.label.to_lowercase()))
    });

    let mut scored_echoes: Vec<(u8, ResonantEcho)> = Vec::new();
    for (ix, echo) in echo_candidates.iter().enumerate() {
        let rel_prob = response
            .answers
            .get(&format!("echo_{ix}"))
            .and_then(|a| a.noul)
            .unwrap_or(0.0);
        let conflict_prob = response
            .answers
            .get(&format!("conflict_{ix}"))
            .and_then(|a| a.noul)
            .unwrap_or(0.0);
        let bridge_prob = response
            .answers
            .get(&format!("bridge_{ix}"))
            .and_then(|a| a.noul)
            .unwrap_or(0.0);

        let is_conflict = conflict_prob >= CONFLICT_NOUL_THRESHOLD;
        let is_connection = !is_conflict
            && echo.shared_tags.is_empty()
            && bridge_prob >= CONNECTION_NOUL_THRESHOLD;
        let is_related = rel_prob >= ECHO_NOUL_THRESHOLD;

        if !is_conflict && !is_connection && !is_related {
            continue;
        }

        let mut enriched = (*echo).clone();
        let best_prob = if is_conflict {
            enriched.relation = NoteRelation::Conflict;
            enriched.relation_note = Some("Conflicts with current note".into());
            conflict_prob.max(rel_prob)
        } else if is_connection {
            enriched.relation = NoteRelation::Connection;
            enriched.relation_note = echo
                .tags
                .first()
                .map(|t| format!("Similar idea · #{t}"))
                .or_else(|| Some("Similar idea".into()));
            bridge_prob.max(rel_prob)
        } else if echo.is_due {
            enriched.relation = NoteRelation::Recall;
            rel_prob
        } else {
            enriched.relation = NoteRelation::Related;
            rel_prob
        };

        let pct = (best_prob * 100.0).round().clamp(1.0, 100.0) as u8;
        enriched.semantic_score = Some(pct);
        // Slightly prioritize conflicts & cross-domain connections in ranking.
        let sort_key = pct.saturating_add(if is_conflict {
            8
        } else if is_connection {
            4
        } else {
            0
        });
        scored_echoes.push((sort_key, enriched));
    }
    scored_echoes.sort_by(|a, b| b.0.cmp(&a.0));
    let reranked_echoes: Vec<ResonantEcho> = scored_echoes
        .into_iter()
        .take(3)
        .map(|(_, echo)| echo)
        .collect();

    let evaluated_tags = tag_candidates.iter().map(|c| c.label.clone()).collect();

    JevEnrichment {
        semantic_ghosts,
        evaluated_tags,
        reranked_echoes,
    }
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
    fn builds_batched_noul_request_and_parses_probabilities() {
        let tags = vec![ctx("cryptography", 5), ctx("cooking", 2)];
        let tag_refs: Vec<&KnownTextContext> = tags.iter().collect();
        let echoes = vec![ResonantEcho {
            id: "n1".into(),
            preview: "Diffie-Hellman notes".into(),
            body_excerpt: "Diffie-Hellman key exchange over elliptic curves.".into(),
            updated_at: "2026-01-01T00:00:00Z".into(),
            tags: vec!["cryptography".into()],
            shared_tags: vec![],
            matched_terms: vec![],
            semantic_score: None,
            relation: NoteRelation::Related,
            is_due: false,
            relation_note: None,
            source_label: None,
        }];
        let echo_refs: Vec<&ResonantEcho> = echoes.iter().collect();

        let req = build_marginalia_request(
            DEFAULT_JEV_MODEL,
            "Studying elliptic curve key agreement",
            &[],
            &tag_refs,
            &echo_refs,
        );
        assert_eq!(req.model, "jev-latest");
        assert!(req.questions.contains_key("tag_0"));
        assert!(req.questions.contains_key("tag_1"));
        assert!(req.questions.contains_key("echo_0"));

        let resp: JevResponse = serde_json::from_value(json!({
            "answers": {
                "tag_0": { "type": "noul", "noul": 0.92 },
                "tag_1": { "type": "noul", "noul": 0.04 },
                "echo_0": { "type": "noul", "noul": 0.87 }
            }
        }))
        .unwrap();

        let parsed = parse_marginalia_response(&resp, &tag_refs, &echo_refs);
        assert_eq!(parsed.semantic_ghosts.len(), 1);
        assert_eq!(parsed.semantic_ghosts[0].label, "cryptography");
        assert_eq!(parsed.semantic_ghosts[0].reason, GhostReason::Semantic(92));

        assert_eq!(parsed.reranked_echoes.len(), 1);
        assert_eq!(parsed.reranked_echoes[0].id, "n1");
        assert_eq!(parsed.reranked_echoes[0].semantic_score, Some(87));
    }
}
