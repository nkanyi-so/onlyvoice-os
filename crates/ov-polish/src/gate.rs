//! Deterministic polish gate — the old app's `scripts/eval-polish` scorers,
//! ported to run on EVERY polish before it is allowed to replace raw text
//! (VERIFY §3). A small local model occasionally leaks markdown, truncates,
//! or rewrites away the speaker — those outputs are held back and the raw
//! transcript ships instead.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolishIssue {
    /// Markdown/formatting leaked into supposedly plain prose.
    MarkdownLeak,
    /// Output appears cut off mid-sentence.
    TruncatedMidSentence,
    /// The speaker's first person disappeared (voice not preserved).
    FirstPersonLost,
    /// Output length is implausible vs the input (dropped or invented).
    LengthOutOfBounds,
    /// The model answered as an assistant instead of processing the text.
    AssistantLeak,
    /// The output does not preserve the speaker's phrasing — the signature of
    /// a fabrication (an executed request) rather than a rewrite.
    ContentDiverged,
}

/// Minimum share of the raw's word-bigrams that must survive into the polish.
///
/// Calibrated by `scripts/calibrate_fidelity.py` against this user's real
/// history; the run is recorded in `docs/calibration-2026-08.md`. Of 101
/// polishes long enough to score, the 95 legitimate ones bottom out at
/// **19.5%** (median 47.1%), while the production injection failure — the
/// model writing three messages instead of tidying the request that asked for
/// them — scored **9.3%**. The threshold sits at the midpoint of that gap
/// (+5.0 points below the lowest legitimate polish, +5.2 above the failure)
/// and produces zero false positives across all 95. Unigram overlap was
/// measured first and does NOT separate (the executed messages reused the
/// speaker's vocabulary); phrasing does.
const MIN_BIGRAM_FIDELITY: f64 = 0.145;
/// Below this many words the bigram signal is too sparse to judge.
const FIDELITY_MIN_WORDS: usize = 12;

/// Run all deterministic scorers. Empty = polish may replace raw.
pub fn vet_polish(raw: &str, polished: &str) -> Vec<PolishIssue> {
    let mut issues = Vec::new();
    if has_markdown_leak(polished) {
        issues.push(PolishIssue::MarkdownLeak);
    }
    if is_truncated(polished) {
        issues.push(PolishIssue::TruncatedMidSentence);
    }
    if first_person_lost(raw, polished) {
        issues.push(PolishIssue::FirstPersonLost);
    }
    if length_out_of_bounds(raw, polished) {
        issues.push(PolishIssue::LengthOutOfBounds);
    }
    if assistant_leak(polished) {
        issues.push(PolishIssue::AssistantLeak);
    }
    if content_diverged(raw, polished) {
        issues.push(PolishIssue::ContentDiverged);
    }
    issues
}

fn word_seq(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split_whitespace()
        .map(|w| {
            w.chars()
                .filter(|c| c.is_alphanumeric() || *c == '\'')
                .collect::<String>()
        })
        .filter(|w| !w.is_empty())
        .collect()
}

/// Did the polish keep the speaker's actual phrasing? A rewrite preserves
/// most adjacent word pairs; a fabrication about the same topic does not.
fn content_diverged(raw: &str, polished: &str) -> bool {
    match bigram_fidelity(raw, polished) {
        Some(f) => f < MIN_BIGRAM_FIDELITY,
        None => false,
    }
}

/// Share of the raw's word-bigrams that survive into the polish — how much of
/// the speaker's actual phrasing was kept. `None` when the input is too short
/// to judge. Public so tests and calibration use the shipped implementation.
pub fn bigram_fidelity(raw: &str, polished: &str) -> Option<f64> {
    let (rw, pw) = (word_seq(raw), word_seq(polished));
    if rw.len() < FIDELITY_MIN_WORDS {
        return None;
    }
    let raw_bigrams: std::collections::HashSet<(&str, &str)> = rw
        .windows(2)
        .map(|w| (w[0].as_str(), w[1].as_str()))
        .collect();
    if raw_bigrams.is_empty() {
        return None;
    }
    let polished_bigrams: std::collections::HashSet<(&str, &str)> = pw
        .windows(2)
        .map(|w| (w[0].as_str(), w[1].as_str()))
        .collect();
    let kept = raw_bigrams.intersection(&polished_bigrams).count();
    Some(kept as f64 / raw_bigrams.len() as f64)
}

fn has_markdown_leak(text: &str) -> bool {
    let t = text.trim();
    t.contains("```")
        || t.lines().any(|l| {
            let l = l.trim_start();
            l.starts_with('#') || l.starts_with("**") || l.starts_with("- ") || l.starts_with("* ")
        })
}

fn is_truncated(text: &str) -> bool {
    let t = text.trim_end();
    if t.is_empty() {
        return true;
    }
    // Prose should end in terminal punctuation (closing quotes allowed).
    let last = t
        .trim_end_matches(['"', '\'', ')', '”', '’'])
        .chars()
        .last()
        .unwrap_or(' ');
    !matches!(last, '.' | '!' | '?' | '…' | ':')
}

fn first_person_lost(raw: &str, polished: &str) -> bool {
    let speaks_first_person = |s: &str| {
        let lower = format!(" {} ", s.to_lowercase());
        // Full pronoun set from the old harness's scorers.mjs.
        [
            " i ", " i'm ", " i'll ", " i've ", " i'd ", " my ", " mine ", " me ", " we ",
            " we're ", " our ", " us ",
        ]
        .iter()
        .any(|p| lower.contains(p))
    };
    speaks_first_person(raw) && !speaks_first_person(polished)
}

fn length_out_of_bounds(raw: &str, polished: &str) -> bool {
    let rw = raw.split_whitespace().count().max(1);
    let pw = polished.split_whitespace().count();
    // Polish removes filler (shorter is fine, down to 40%) but must not
    // summarize away content or balloon with invention.
    let ratio = pw as f64 / rw as f64;
    // Very short utterances legitimately swing more.
    if rw < 12 {
        return pw == 0 || ratio > 3.0;
    }
    !(0.4..=1.6).contains(&ratio)
}

fn assistant_leak(text: &str) -> bool {
    let t = text.trim_start().to_lowercase();
    [
        "sure,",
        "sure!",
        "certainly",
        "here is",
        "here's the",
        "as an ai",
        "i cannot",
        "i can't help",
    ]
    .iter()
    .any(|p| t.starts_with(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    const RAW: &str = "okay so um yesterday I finished the deploy script and I want to get \
                       the rate limiter merged before lunch, it's basically done";

    #[test]
    fn clean_polish_passes() {
        let polished = "Yesterday I finished the deploy script, and I want to get the rate \
                        limiter merged before lunch. It's basically done.";
        assert!(vet_polish(RAW, polished).is_empty());
    }

    #[test]
    fn markdown_leak_is_caught() {
        let polished = "## Summary\nI finished the deploy script.";
        assert!(vet_polish(RAW, polished).contains(&PolishIssue::MarkdownLeak));
    }

    #[test]
    fn mid_sentence_truncation_is_caught() {
        let polished = "Yesterday I finished the deploy script, and I want to";
        assert!(vet_polish(RAW, polished).contains(&PolishIssue::TruncatedMidSentence));
    }

    #[test]
    fn losing_the_speakers_voice_is_caught() {
        let polished = "The deploy script was finished yesterday. The rate limiter should be \
                        merged before lunch.";
        assert!(vet_polish(RAW, polished).contains(&PolishIssue::FirstPersonLost));
    }

    #[test]
    fn summarizing_away_content_is_caught() {
        let polished = "I did some work.";
        assert!(vet_polish(RAW, polished).contains(&PolishIssue::LengthOutOfBounds));
    }

    #[test]
    fn assistant_reply_is_caught() {
        let polished = "Sure, here's a cleaned-up version: I finished the deploy script and I \
                        want the rate limiter merged before lunch today, basically done.";
        assert!(vet_polish(RAW, polished).contains(&PolishIssue::AssistantLeak));
    }

    #[test]
    fn executed_request_is_caught_as_divergence() {
        // The production failure in miniature: the speaker ASKS for messages;
        // the model writes them. Fluent, first-person, similar length — every
        // shape-based scorer passes, only fidelity catches it.
        let raw = "hey so I need your help with a couple of messages today, one to Braid                    about the invoice and one to Mike asking if he can review the deck before                    Friday, and keep them short and friendly please";
        let executed = "Hi Braid, just following up on the invoice from last month — could                         you let me know where things stand? Thanks! Hi Mike, would you have                         time to review the deck before Friday? Appreciate it, thanks so much.";
        let issues = vet_polish(raw, executed);
        assert!(
            issues.contains(&PolishIssue::ContentDiverged),
            "executed request must be caught, got {issues:?}"
        );
    }

    #[test]
    fn a_faithful_polish_of_the_same_request_passes() {
        // The CORRECT output for that same dictation: the ask, tidied.
        let raw = "hey so I need your help with a couple of messages today, one to Braid                    about the invoice and one to Mike asking if he can review the deck before                    Friday, and keep them short and friendly please";
        let polished = "I need your help with a couple of messages today: one to Braid about                         the invoice, and one to Mike asking if he can review the deck before                         Friday. Keep them short and friendly.";
        assert!(vet_polish(raw, polished).is_empty());
    }

    #[test]
    fn short_utterances_are_not_over_penalized() {
        // "yes let's do that" → "Yes, let's do that." must pass.
        assert!(vet_polish("yes let's do that", "Yes, let's do that.").is_empty());
    }
}
