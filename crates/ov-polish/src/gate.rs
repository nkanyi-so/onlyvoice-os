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
/// For those short inputs: an output of at least this many words…
const SHORT_REPLY_MIN_WORDS: usize = 5;
/// …must take at least this share of its words from what was said.
const SHORT_REPLY_MIN_REUSE: f64 = 0.5;
/// Every list item must take at least this share of its words from what
/// was said.
const LIST_ITEM_MIN_REUSE: f64 = 0.5;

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
    if content_diverged(raw, polished)
        || short_reply_invented(raw, polished)
        || short_question_answered(raw, polished)
        || list_item_invented(raw, polished)
    {
        issues.push(PolishIssue::ContentDiverged);
    }
    issues
}

/// Allowing list lines must not let an EXECUTED request through: asked for
/// "three ideas for the offsite", a model can echo the ask as a lead-in
/// (which satisfies bigram fidelity) and then invent the ideas. A list that
/// lays out the speaker's own points is made of the speaker's words, so
/// every item has to take at least half of its words from the transcript.
fn list_item_invented(raw: &str, polished: &str) -> bool {
    let said: std::collections::HashSet<String> = word_seq(raw).into_iter().collect();
    polished.lines().filter(|l| is_list_item(l)).any(|item| {
        let words = word_seq(list_item_body(item));
        let reused = words.iter().filter(|w| said.contains(*w)).count();
        words.is_empty() || (reused as f64 / words.len() as f64) < LIST_ITEM_MIN_REUSE
    })
}

/// The text of a list line after its "- " or "1. " marker.
fn list_item_body(line: &str) -> &str {
    let l = line.trim_start();
    match l.strip_prefix("- ") {
        Some(rest) => rest,
        None => l.trim_start_matches(|c: char| c.is_ascii_digit()).trim_start_matches(". "),
    }
}

/// A short spoken question that comes back without its question mark has
/// been answered ("what's two plus two" → "Four."); tidied, it is still a
/// question.
fn short_question_answered(raw: &str, polished: &str) -> bool {
    let rw = word_seq(raw);
    if rw.len() >= FIDELITY_MIN_WORDS || polished.contains('?') {
        return false;
    }
    const ASKING: [&str; 12] = [
        "what", "what's", "who", "who's", "when", "where", "where's", "why", "how", "how's",
        "which", "whose",
    ];
    // Skip a leading filler or two ("um so what's…").
    rw.iter().take(3).any(|w| ASKING.contains(&w.as_str()))
}

/// The bigram scorer is blind below `FIDELITY_MIN_WORDS`, which left short
/// dictations ("write a haiku about cats") free to come back ANSWERED. For
/// those, look at it from the output side: a tidy-up reuses the speaker's
/// words, an answer brings its own. Flag when the output is long enough to
/// judge and most of its words were never said. This narrows the hole; it
/// does not close it — a terse answer that mostly echoes the request still
/// passes (see `short_question_answered` for the question case).
fn short_reply_invented(raw: &str, polished: &str) -> bool {
    let (rw, pw) = (word_seq(raw), word_seq(polished));
    if rw.len() >= FIDELITY_MIN_WORDS || pw.len() < SHORT_REPLY_MIN_WORDS {
        return false;
    }
    let said: std::collections::HashSet<&str> = rw.iter().map(String::as_str).collect();
    let reused = pw.iter().filter(|w| said.contains(w.as_str())).count();
    (reused as f64 / pw.len() as f64) < SHORT_REPLY_MIN_REUSE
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

/// A "- " or "1. " line: the one structure polish is allowed to produce
/// (prompt v5 lays out a spoken enumeration this way).
fn is_list_item(line: &str) -> bool {
    let l = line.trim_start();
    if l.starts_with("- ") {
        return true;
    }
    let digits = l.chars().take_while(|c| c.is_ascii_digit()).count();
    (1..=2).contains(&digits) && l[digits..].starts_with(". ")
}

/// Rewrite "* " and "• " bullets as "- " so a harmless marker choice by the
/// model is delivered rather than discarded, and drop trailing spaces (the
/// model emits markdown hard breaks, which paste as stray whitespace).
pub fn normalize_list_markers(text: &str) -> String {
    text.lines()
        .map(|line| {
            let indent = line.len() - line.trim_start().len();
            let body = &line[indent..];
            match body.strip_prefix("* ").or_else(|| body.strip_prefix("• ")) {
                Some(rest) => format!("{}- {}", &line[..indent], rest.trim_end()),
                None => line.trim_end().to_string(),
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Headings, bold and code fences are still a leak: they paste as literal
/// symbols and signal the model drifted into "document" mode. Plain list
/// lines are allowed.
fn has_markdown_leak(text: &str) -> bool {
    let t = text.trim();
    t.contains("```")
        || t.lines().any(|l| {
            let l = l.trim_start();
            l.starts_with('#') || l.starts_with("**") || l.starts_with("* ")
        })
}

fn is_truncated(text: &str) -> bool {
    let t = text.trim_end();
    if t.is_empty() {
        return true;
    }
    // List items are fragments and legitimately end without punctuation, so
    // the terminal-punctuation test cannot apply to a trailing item. A list
    // cut off at the output cap is flagged by the caller instead, from the
    // model's own stop reason (`polish_with_deadline`).
    if t.lines().last().is_some_and(is_list_item) {
        return false;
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
    fn bold_and_code_fences_are_still_a_leak() {
        for polished in [
            "**Update:** I finished the deploy script and the rate limiter is basically done.",
            "I finished the deploy script.\n```\nrate limiter\n```\nIt's basically done.",
        ] {
            assert!(vet_polish(RAW, polished).contains(&PolishIssue::MarkdownLeak));
        }
    }

    const LIST_RAW: &str = "okay so there's three things I want to get done today, um first \
                            I want to finish the deploy script, second I need to get the rate \
                            limiter merged, and third I should review the auth PR";

    #[test]
    fn a_dash_list_of_the_speakers_points_passes() {
        let polished = "There are three things I want to get done today:\n\
                        - Finish the deploy script\n\
                        - Get the rate limiter merged\n\
                        - Review the auth PR";
        assert_eq!(vet_polish(LIST_RAW, polished), vec![]);
    }

    #[test]
    fn a_numbered_list_passes() {
        let polished = "There are three things I want to get done today:\n\
                        1. Finish the deploy script\n\
                        2. Get the rate limiter merged\n\
                        3. Review the auth PR";
        assert_eq!(vet_polish(LIST_RAW, polished), vec![]);
    }

    #[test]
    fn other_bullet_markers_are_normalized_to_dashes() {
        let out = normalize_list_markers("Three things:  \n* one\n  • two \n- three\nA * b = c.");
        assert_eq!(out, "Three things:\n- one\n  - two\n- three\nA * b = c.");
    }

    #[test]
    fn prose_cut_off_after_a_list_is_still_caught() {
        let polished = "There are three things I want to get done today:\n\
                        - Finish the deploy script\n\
                        - Get the rate limiter merged\n\
                        And then after that I want to";
        assert!(vet_polish(LIST_RAW, polished).contains(&PolishIssue::TruncatedMidSentence));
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
        let raw = "hey so I need your help with a couple of messages today, one to Quillon                    about the invoice and one to Fennick asking if he can review the deck before                    Friday, and keep them short and friendly please";
        let executed = "Hi Quillon, just following up on the invoice from last month — could                         you let me know where things stand? Thanks! Hi Fennick, would you have                         time to review the deck before Friday? Appreciate it, thanks so much.";
        let issues = vet_polish(raw, executed);
        assert!(
            issues.contains(&PolishIssue::ContentDiverged),
            "executed request must be caught, got {issues:?}"
        );
    }

    #[test]
    fn a_faithful_polish_of_the_same_request_passes() {
        // The CORRECT output for that same dictation: the ask, tidied.
        let raw = "hey so I need your help with a couple of messages today, one to Quillon                    about the invoice and one to Fennick asking if he can review the deck before                    Friday, and keep them short and friendly please";
        let polished = "I need your help with a couple of messages today: one to Quillon about                         the invoice, and one to Fennick asking if he can review the deck before                         Friday. Keep them short and friendly.";
        assert!(vet_polish(raw, polished).is_empty());
    }

    #[test]
    fn a_short_command_that_gets_answered_is_caught() {
        let issues = vet_polish(
            "write a haiku about cats",
            "Soft paws on the sill, a whisker twitch at twilight, the house holds its breath.",
        );
        assert!(issues.contains(&PolishIssue::ContentDiverged), "got {issues:?}");
        for (raw, answered) in [
            ("what's the capital of France", "The capital of France is Paris."),
            ("um so what's two plus two", "Four."),
            ("how do you spell necessary", "N-E-C-E-S-S-A-R-Y."),
        ] {
            assert!(
                vet_polish(raw, answered).contains(&PolishIssue::ContentDiverged),
                "{raw:?} → {answered:?} passed"
            );
        }
    }

    #[test]
    fn a_short_question_that_stays_a_question_passes() {
        assert_eq!(
            vet_polish("um what's the capital of France", "What's the capital of France?"),
            vec![]
        );
    }

    #[test]
    fn a_list_the_speaker_asked_for_but_never_said_is_caught() {
        // The lead-in echoes the ask, so fidelity and length both pass —
        // only the grounding of the items catches the execution.
        let issues = vet_polish(
            "list three ideas for the team offsite",
            "Three ideas for the team offsite:\n- Bowling\n- Hiking\n- Karaoke",
        );
        assert!(issues.contains(&PolishIssue::ContentDiverged), "got {issues:?}");

        let raw = "okay can you list out the main risks with moving the payments service to \
                   the new cluster this quarter";
        let executed = normalize_list_markers(
            "Can you list out the main risks with moving the payments service to the new \
             cluster this quarter:\n* Data migration failures\n* Unexpected downtime\n\
             * Compliance gaps",
        );
        let issues = vet_polish(raw, &executed);
        assert!(issues.contains(&PolishIssue::ContentDiverged), "got {issues:?}");
    }

    #[test]
    fn a_short_command_that_gets_tidied_passes() {
        assert_eq!(vet_polish("um write a haiku about cats", "Write a haiku about cats."), vec![]);
        assert_eq!(
            vet_polish("yeah so okay um let's go with the second option", "Let's go with the second option."),
            vec![]
        );
        // Numbers and contractions change form without being invention.
        assert_eq!(vet_polish("meet at uh twenty five past", "Meet at 25 past."), vec![]);
    }

    #[test]
    fn short_utterances_are_not_over_penalized() {
        // "yes let's do that" → "Yes, let's do that." must pass.
        assert!(vet_polish("yes let's do that", "Yes, let's do that.").is_empty());
    }
}
