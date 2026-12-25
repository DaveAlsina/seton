use chrono::{DateTime, Duration, Utc};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NoteRelation {
    /// Past note is due for recall (shown veiled until recalled or revealed).
    Recall,
    /// Current note conflicts with or qualifies this past note.
    Conflict,
    /// Distant note in another topic that shares the same underlying principle.
    Connection,
    /// Plain open related note.
    #[default]
    Related,
}

impl NoteRelation {
    pub fn as_link_str(self) -> &'static str {
        match self {
            Self::Conflict => "conflict",
            Self::Connection | Self::Recall | Self::Related => "connection",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MemoryState {
    pub note_id: String,
    pub stability_days: f64,
    pub difficulty: f64,
    pub reps: i64,
    pub last_reviewed_at: Option<String>,
    pub due_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScoredSentence {
    pub text: String,
    /// `0..=100` recall match (drives per-sentence ink opacity after reveal).
    pub recall_pct: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecallGrade {
    pub sentences: Vec<ScoredSentence>,
    pub overall_pct: u8,
}

/// Returns `true` when a note is due for veiled recall:
/// - If it has an explicit `MemoryState`, due when `now >= due_at`.
/// - If never reviewed yet, due once the note is at least 18 hours old
///   (fresh notes you just wrote today stay open so they never feel annoying).
pub fn is_note_due_for_recall(
    memory: Option<&MemoryState>,
    note_updated_at: &str,
    now: DateTime<Utc>,
) -> bool {
    if let Some(mem) = memory {
        if let Some(due) = parse_utc_timestamp(&mem.due_at) {
            return now >= due;
        }
        return false;
    }

    if let Some(updated) = parse_utc_timestamp(note_updated_at) {
        return now.signed_duration_since(updated) >= Duration::hours(18);
    }

    false
}

fn parse_utc_timestamp(raw: &str) -> Option<DateTime<Utc>> {
    let trimmed = raw.trim();
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }
    if let Ok(naive) = chrono::NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M:%S") {
        return Some(DateTime::from_naive_utc_and_offset(naive, Utc));
    }
    None
}

/// FSRS-inspired spacing update driven by `recall_ratio` (`0.0..=1.0`).
/// Keeps memory scheduling completely silent and local.
pub fn next_memory_state(
    note_id: &str,
    prev: Option<&MemoryState>,
    recall_ratio: f64,
    now: DateTime<Utc>,
) -> MemoryState {
    let ratio = recall_ratio.clamp(0.0, 1.0);
    let (prev_s, prev_d, prev_reps) = match prev {
        Some(m) => (m.stability_days.max(0.5), m.difficulty.clamp(1.0, 10.0), m.reps),
        None => (1.0, 5.0, 0),
    };

    let (next_s, next_d) = if ratio >= 0.65 {
        let growth = 1.9 + 0.7 * ratio - 0.08 * (prev_d - 5.0);
        let s = (prev_s * growth.max(1.3)).clamp(2.0, 180.0);
        let d = (prev_d - 0.35 * ratio).clamp(1.0, 10.0);
        (s, d)
    } else if ratio >= 0.35 {
        let s = (prev_s * 1.25).clamp(1.5, 90.0);
        let d = (prev_d + 0.15).clamp(1.0, 10.0);
        (s, d)
    } else {
        let s = 1.0;
        let d = (prev_d + 0.6).clamp(1.0, 10.0);
        (s, d)
    };

    let due = now + Duration::seconds((next_s * 86_400.0).round() as i64);
    let now_str = now.to_rfc3339();

    MemoryState {
        note_id: note_id.to_string(),
        stability_days: next_s,
        difficulty: next_d,
        reps: prev_reps + 1,
        last_reviewed_at: Some(now_str),
        due_at: due.to_rfc3339(),
    }
}

/// Splits a note body into up to `max_sentences` clean readable sentences for
/// per-sentence ink reveal after Recall.
pub fn split_sentences(body: &str, max_sentences: usize) -> Vec<String> {
    if max_sentences == 0 {
        return Vec::new();
    }
    let mut sentences = Vec::new();
    let mut current = String::new();

    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if !current.trim().is_empty() {
                sentences.push(current.trim().to_string());
                current.clear();
                if sentences.len() >= max_sentences {
                    return sentences;
                }
            }
            continue;
        }
        let clean_line = trimmed.trim_start_matches(['#', '-', '*', '>', ' ']).trim();
        if clean_line.is_empty() {
            continue;
        }

        for ch in clean_line.chars() {
            current.push(ch);
            if matches!(ch, '.' | '!' | '?') && current.trim().len() >= 12 {
                sentences.push(current.trim().to_string());
                current.clear();
                if sentences.len() >= max_sentences {
                    return sentences;
                }
            }
        }
        if !current.trim().is_empty() {
            sentences.push(current.trim().to_string());
            current.clear();
            if sentences.len() >= max_sentences {
                return sentences;
            }
        }
    }

    if !current.trim().is_empty() && sentences.len() < max_sentences {
        sentences.push(current.trim().to_string());
    }

    sentences
}

/// Local offline fallback for grading a recall attempt against original sentences
/// via meaningful word overlap (used when Jev is unavailable or on covert reveal).
pub fn grade_recall_locally(attempt: &str, sentences: &[String]) -> RecallGrade {
    let attempt_trim = attempt.trim();
    if attempt_trim.is_empty() {
        // Covert reveal (no typed attempt): reveal all sentences cleanly at full ink.
        return RecallGrade {
            sentences: sentences
                .iter()
                .map(|s| ScoredSentence {
                    text: s.clone(),
                    recall_pct: 100,
                })
                .collect(),
            overall_pct: 70,
        };
    }

    let attempt_words: std::collections::HashSet<String> = attempt_trim
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() >= 3)
        .map(str::to_string)
        .collect();

    let mut scored = Vec::with_capacity(sentences.len());
    let mut total = 0u32;

    for sentence in sentences {
        let s_words: Vec<String> = sentence
            .to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.len() >= 3)
            .map(str::to_string)
            .collect();
        let pct = if s_words.is_empty() {
            50
        } else {
            let hits = s_words
                .iter()
                .filter(|w| {
                    attempt_words.contains(w.as_str())
                        || attempt_words.iter().any(|aw| {
                            aw.len() >= 5
                                && w.len() >= 5
                                && aw.chars().take(4).eq(w.chars().take(4))
                        })
                })
                .count();
            (((hits as f64 / (s_words.len().min(6) as f64)) * 100.0).round() as u8).clamp(15, 100)
        };
        total += pct as u32;
        scored.push(ScoredSentence {
            text: sentence.clone(),
            recall_pct: pct,
        });
    }

    let overall_pct = if scored.is_empty() {
        0
    } else {
        (total / scored.len() as u32) as u8
    };

    RecallGrade {
        sentences: scored,
        overall_pct,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grades_recall_with_multibyte_words() {
        // Regression: byte offset 4 used to land inside `á` and panic.
        let sentences = vec!["Las notas están guardadas".to_string()];
        let grade = grade_recall_locally("estás guardando", &sentences);
        assert_eq!(grade.sentences.len(), 1);
        assert!(grade.overall_pct > 15);
    }

    #[test]
    fn spacing_grows_on_good_recall_and_resets_on_miss() {
        let now = Utc::now();
        let first = next_memory_state("n1", None, 0.85, now);
        assert!(first.stability_days >= 2.0);
        assert_eq!(first.reps, 1);

        let second = next_memory_state("n1", Some(&first), 0.90, now);
        assert!(second.stability_days > first.stability_days);
        assert_eq!(second.reps, 2);

        let missed = next_memory_state("n1", Some(&second), 0.15, now);
        assert_eq!(missed.stability_days, 1.0);
        assert!(missed.difficulty > second.difficulty);
    }

    #[test]
    fn splits_sentences_and_grades_recall_locally() {
        let body = "Willpower is a red herring. People who seem strong-willed design temptation out of their environment.";
        let sents = split_sentences(body, 6);
        assert_eq!(sents.len(), 2);

        let grade = grade_recall_locally("environment beats willpower", &sents);
        assert_eq!(grade.sentences.len(), 2);
        assert!(grade.overall_pct >= 30);
    }

    #[test]
    fn fresh_notes_are_not_due_while_older_notes_are() {
        let now = Utc::now();
        let fresh = (now - Duration::hours(2)).to_rfc3339();
        let old = (now - Duration::days(3)).to_rfc3339();
        assert!(!is_note_due_for_recall(None, &fresh, now));
        assert!(is_note_due_for_recall(None, &old, now));
    }
}
