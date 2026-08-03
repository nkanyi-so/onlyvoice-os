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
}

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
    issues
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
    fn short_utterances_are_not_over_penalized() {
        // "yes let's do that" → "Yes, let's do that." must pass.
        assert!(vet_polish("yes let's do that", "Yes, let's do that.").is_empty());
    }
}
