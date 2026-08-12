//! Vocabulary corrections — the app learning the words it mis-hears.
//!
//! Two halves:
//! * [`mine_corrections`] reads a review-window edit (before → after) and
//!   extracts substitution rules.
//! * [`apply_corrections`] applies approved rules to a fresh transcript.
//!
//! ## The safety rule
//!
//! A correction may only auto-apply when it cannot fire in a context where
//! the replacement would be wrong. "Cody" is a perfectly good spelling — only
//! *Codie Sanchez* is the exception — so `cody → Codie` must never run. The
//! discriminator is **what stayed the same**:
//!
//! * `mixed panel → Mixpanel` — every word changed; the whole phrase *is* the
//!   mis-hearing. Safe.
//! * `cody sanchez → Codie Sanchez` — "sanchez" is unchanged and is a proper
//!   noun, so the rule can only fire on the intended name. Safe.
//! * `cody today → Codie today` — "today" is unchanged but ordinary, so the
//!   rule would fire on "seeing Cody today". **Refused.**
//! * `met cody → met Codie`, `clue is → Claude is`, `was cody → was Codie` —
//!   same failure, same refusal.
//!
//! An anchor qualifies only if the corrected text capitalizes it — a name is
//! anchored by another name. A hand-kept list of "ordinary words" would always
//! have holes ("met" was one), and every hole is a corrupted transcript.
//!
//! Rules that fail the bar are still kept and shown, but only as dictionary
//! hints: they bias recognition without ever rewriting a word.

use std::collections::HashSet;

/// A substitution mined from an edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MinedRule {
    /// Normalized (lowercase) phrase as mis-transcribed.
    pub heard: String,
    /// Canonical replacement, in the user's casing.
    pub meant: String,
}

/// Longest phrase (in words) considered on either side of a substitution.
const MAX_RULE_WORDS: usize = 3;
/// A lone token must be at least this long (and unusual) to auto-apply.
const MIN_SOLO_TOKEN_LEN: usize = 7;
/// Mining is O(n·m); refuse absurd inputs rather than stall the UI thread.
const MAX_DIFF_WORDS: usize = 4000;

/// Ordinary English words. A word from this list can never serve as the
/// anchor that makes a rule specific, and can never be the sole changed
/// token — both would let a rule fire on innocent text.
const COMMON_WORDS: &[&str] = &[
    "a", "about", "actually", "after", "again", "all", "already", "also", "always", "am", "an",
    "and", "another", "any", "anything", "are", "around", "as", "ask", "at", "back", "be",
    "because", "been", "before", "being", "believe", "best", "better", "between", "big", "both",
    "but", "by", "call", "came", "can", "come", "could", "day", "days", "did", "different", "do",
    "does", "doing", "done", "down", "each", "early", "else", "end", "enough", "even", "evening",
    "ever", "every", "everyone", "everything", "example", "far", "feel", "few", "find", "first",
    "for", "friday", "from", "get", "give", "go", "going", "good", "got", "great", "had", "half",
    "has", "have", "he", "her", "here", "hers", "him", "his", "hour", "hours", "how", "however",
    "i", "if", "important", "in", "into", "is", "it", "its", "just", "keep", "kind", "know",
    "last", "late", "later", "least", "less", "let", "life", "like", "little", "long", "look",
    "lot", "made", "make", "man", "many", "maybe", "me", "mean", "might", "mine", "minute",
    "minutes", "moment", "monday", "month", "months", "more", "morning", "most", "much", "must",
    "my", "need", "never", "new", "next", "nice", "night", "no", "not", "nothing", "now", "of",
    "off", "often", "old", "on", "once", "one", "only", "or", "other", "our", "out", "over",
    "own", "part", "people", "perhaps", "person", "place", "point", "probably", "put",
    "question", "quite", "really", "right", "run", "said", "same", "saturday", "say", "see",
    "seem", "sense", "set", "she", "should", "side", "since", "small", "so", "some", "someone",
    "something", "sometimes", "soon", "sort", "still", "stuff", "such", "sunday", "sure", "take",
    "team", "tell", "than", "that", "the", "their", "them", "then", "there", "these", "they",
    "thing", "things", "think", "this", "those", "though", "thought", "three", "through",
    "thursday", "time", "times", "to", "today", "together", "tomorrow", "tonight", "too", "took",
    "try", "tuesday", "turn", "two", "under", "until", "up", "us", "use", "used", "very", "want",
    "was", "way", "we", "wednesday", "week", "weeks", "well", "went", "were", "what", "whatever",
    "when", "where", "whether", "which", "while", "who", "why", "will", "with", "within",
    "without", "word", "words", "work", "working", "would", "year", "years", "yes", "yesterday",
    "yet", "you", "your", "yours", "quickly", "returned",
    // Long ordinary words. These clear the solo length bar on their own, so
    // without them a one-off grammar fix ("message" → "messages") would become
    // an auto-applying rule that rewrites every later "message".
    "absolutely", "basically", "business", "certainly", "company", "complete", "computer",
    "consider", "customer", "definitely", "document", "everybody", "exactly", "experience",
    "feature", "finally", "following", "generally", "honestly", "including", "information",
    "instead", "interest", "interested", "meeting", "message", "messages", "necessary",
    "obviously", "particular", "personal", "picture", "possible", "presentation", "process",
    "product", "project", "property", "purpose", "recently", "release", "remember", "request",
    "require", "research", "resource", "response", "schedule", "security", "service", "similar",
    "specific", "started", "straight", "suggest", "support", "suppose", "thinking", "understand",
    "version", "whatever", "actually", "anyway", "alright", "hey", "listen", "okay", "yeah",
];

/// Normalized comparison key: lowercase, letters/digits/apostrophes only.
fn norm(word: &str) -> String {
    word.chars()
        .filter(|c| c.is_alphanumeric() || *c == '\'')
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn is_common(tok: &str) -> bool {
    COMMON_WORDS.contains(&tok)
}

/// Does this token end a sentence? Looks past closing quotes and brackets —
/// `clue." Thandi` and `clue…` end sentences just as much as `clue.` does,
/// and a correction may never span one.
fn ends_sentence(word: &str) -> bool {
    word.trim_end()
        .trim_end_matches(['"', '\'', ')', ']', '}', '»', '”', '’'])
        .ends_with(['.', '!', '?', '…'])
}

fn norm_tokens(s: &str) -> Vec<String> {
    s.split_whitespace()
        .map(norm)
        .filter(|w| !w.is_empty())
        .collect()
}

/// May this rule rewrite text automatically?
///
/// Needs both sides: safety depends on which words *stayed the same*. See the
/// module docs — this is the Cody rule.
pub fn is_auto_applicable(heard: &str, meant: &str) -> bool {
    let h = norm_tokens(heard);
    if h.is_empty() || h.len() > MAX_RULE_WORDS {
        return false;
    }
    let m_raw: Vec<&str> = meant.split_whitespace().collect();
    let m_norm: Vec<String> = m_raw.iter().map(|w| norm(w)).collect();
    let m: HashSet<&String> = m_norm.iter().collect();
    let (anchors, changed): (Vec<&String>, Vec<&String>) = h.iter().partition(|t| m.contains(*t));

    // Something must actually change.
    if changed.is_empty() {
        return false;
    }
    // Every unchanged word must be specific enough that the rule can only
    // fire where it is meant to. The test is proper-noun capitalization in
    // the corrected text: "Sanchez" anchors, "today"/"met"/"is" do not.
    let anchor_ok = |a: &String| -> bool {
        if is_common(a) {
            return false;
        }
        let Some(i) = m_norm.iter().position(|x| x == a) else {
            return false;
        };
        // Position 0 is worthless as evidence: EVERY word is capitalized at
        // the start of a sentence. "Hey cody" → "Hey Codie" would otherwise
        // qualify and then rewrite "Hey cody, can you review this?".
        if i == 0 {
            return false;
        }
        m_raw
            .get(i)
            .and_then(|w| w.chars().find(|c| c.is_alphabetic()))
            .is_some_and(|c| c.is_uppercase())
    };
    if !anchors.iter().all(|a| anchor_ok(a)) {
        return false;
    }
    // At least one replaced word must be unusual, so a rule made only of
    // ordinary words ("to the" → "too the") can never auto-apply.
    if !changed.iter().any(|c| !is_common(c)) {
        return false;
    }
    // A lone word carries no context at all, so it must be long and unusual.
    if h.len() == 1 {
        return h[0].chars().count() >= MIN_SOLO_TOKEN_LEN && !is_common(&h[0]);
    }
    true
}

// ── mining ─────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Debug)]
enum Op {
    Equal,
    Replace,
    Delete,
    Insert,
}

/// Word-level diff (case/punctuation-insensitive alignment) returning runs of
/// `(op, a_start, a_end, b_start, b_end)`.
fn diff_ops(a: &[&str], b: &[&str]) -> Vec<(Op, usize, usize, usize, usize)> {
    let (an, bn): (Vec<String>, Vec<String>) =
        (a.iter().map(|w| norm(w)).collect(), b.iter().map(|w| norm(w)).collect());
    let (n, m) = (a.len(), b.len());
    let mut lcs = vec![0u32; (n + 1) * (m + 1)];
    let idx = |i: usize, j: usize| i * (m + 1) + j;
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[idx(i, j)] = if an[i] == bn[j] {
                lcs[idx(i + 1, j + 1)] + 1
            } else {
                lcs[idx(i + 1, j)].max(lcs[idx(i, j + 1)])
            };
        }
    }
    let mut raw: Vec<(Op, usize, usize)> = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    while i < n && j < m {
        if an[i] == bn[j] {
            raw.push((Op::Equal, i, j));
            i += 1;
            j += 1;
        } else if lcs[idx(i + 1, j)] >= lcs[idx(i, j + 1)] {
            raw.push((Op::Delete, i, j));
            i += 1;
        } else {
            raw.push((Op::Insert, i, j));
            j += 1;
        }
    }
    while i < n {
        raw.push((Op::Delete, i, j));
        i += 1;
    }
    while j < m {
        raw.push((Op::Insert, i, j));
        j += 1;
    }

    // Coalesce runs, merging adjacent delete/insert (in either order) into a
    // single replace — the LCS walk can emit them either way round.
    let mut out: Vec<(Op, usize, usize, usize, usize)> = Vec::new();
    let mut k = 0usize;
    while k < raw.len() {
        let op = raw[k].0;
        let (i0, j0) = (raw[k].1, raw[k].2);
        let mut k2 = k;
        while k2 < raw.len() && raw[k2].0 == op {
            k2 += 1;
        }
        let partner = match op {
            Op::Delete => Some(Op::Insert),
            Op::Insert => Some(Op::Delete),
            _ => None,
        };
        if let Some(partner) = partner {
            if k2 < raw.len() && raw[k2].0 == partner {
                let mut k3 = k2;
                while k3 < raw.len() && raw[k3].0 == partner {
                    k3 += 1;
                }
                let (i_end, j_end) = if k3 < raw.len() {
                    (raw[k3].1, raw[k3].2)
                } else {
                    (n, m)
                };
                out.push((Op::Replace, i0, i_end, j0, j_end));
                k = k3;
                continue;
            }
        }
        let (i1, j1) = if k2 < raw.len() {
            (raw[k2].1, raw[k2].2)
        } else {
            (n, m)
        };
        out.push((op, i0, i1, j0, j1));
        k = k2;
    }
    out
}

fn clean_word(w: &str) -> &str {
    w.trim_matches(|c: char| !c.is_alphanumeric() && c != '\'' && c != '-')
}

/// Extract substitution rules from an edit. `before` is what the app
/// produced, `after` is the user's correction.
///
/// Rules that cannot be made specific are still returned — they simply won't
/// pass [`is_auto_applicable`], and the UI offers them as dictionary hints.
pub fn mine_corrections(before: &str, after: &str) -> Vec<MinedRule> {
    let (a, b): (Vec<&str>, Vec<&str>) =
        (before.split_whitespace().collect(), after.split_whitespace().collect());
    if a.is_empty() || b.is_empty() || a.len() > MAX_DIFF_WORDS || b.len() > MAX_DIFF_WORDS {
        return Vec::new();
    }
    let ops = diff_ops(&a, &b);
    let mut rules: Vec<MinedRule> = Vec::new();

    for (n, op) in ops.iter().enumerate() {
        let (kind, i0, i1, j0, j1) = *op;
        if kind != Op::Replace {
            continue;
        }
        if i1 - i0 == 0 || j1 - j0 == 0 || i1 - i0 > MAX_RULE_WORDS || j1 - j0 > MAX_RULE_WORDS {
            continue;
        }
        let bare_heard: Vec<String> = a[i0..i1].iter().map(|w| norm(w)).collect();
        let bare_meant: Vec<String> = b[j0..j1].iter().map(|w| clean_word(w).to_string()).collect();
        if bare_heard.iter().any(|w| w.is_empty()) || bare_meant.iter().any(|w| w.is_empty()) {
            continue;
        }

        let mut candidates: Vec<(Vec<String>, Vec<String>)> = Vec::new();
        // Preferred: anchor to a neighbouring unchanged word, but ONLY if that
        // word is distinctive. An ordinary anchor ("today", "is") would let
        // the rule fire on innocent text — the Cody failure.
        let next_equal = ops.get(n + 1).filter(|o| o.0 == Op::Equal);
        // Candidate anchorings; is_auto_applicable does the vetting below.
        //
        // Never anchor ACROSS a sentence break. The next sentence's first word
        // is capitalized by grammar, not because it is a name, so it is no
        // evidence at all — and swallowing the boundary would delete the full
        // stop from the user's text ("ask Claude. Thandi will know").
        let crosses_sentence = ends_sentence(a[i1 - 1]) || ends_sentence(b[j1 - 1]);
        if let Some(&(_, ni0, _, nj0, _)) = next_equal.filter(|_| !crosses_sentence) {
            let anchor = norm(a[ni0]);
            if !anchor.is_empty() {
                let mut h = bare_heard.clone();
                let mut m = bare_meant.clone();
                h.push(anchor);
                m.push(clean_word(b[nj0]).to_string());
                candidates.push((h, m));
            }
        }
        // No backward anchoring: a preceding anchor is phrase-initial, where
        // capitalization proves nothing (see anchor_ok). Such corrections fall
        // back to hint-only, which is the safe outcome.
        candidates.push((bare_heard, bare_meant));

        // Take the first candidate that is safe to auto-apply; if none is,
        // keep the bare form as a hint-only suggestion.
        let chosen = candidates
            .iter()
            .find(|(h, m)| is_auto_applicable(&h.join(" "), &m.join(" ")))
            .unwrap_or_else(|| candidates.last().unwrap());
        let rule = MinedRule {
            heard: chosen.0.join(" "),
            meant: chosen.1.join(" "),
        };
        if !rule.heard.is_empty()
            && rule.heard != norm_tokens(&rule.meant).join(" ")
            && !rules.contains(&rule)
        {
            rules.push(rule);
        }
    }
    rules
}

// ── applying ───────────────────────────────────────────────────────────────

/// Apply approved rules to a transcript, preserving the original text's
/// whitespace and paragraph structure. Returns the text and how many
/// replacements were made; when nothing fires the input is returned byte for
/// byte.
pub fn apply_corrections(text: &str, rules: &[MinedRule]) -> (String, usize) {
    let usable: Vec<&MinedRule> = rules
        .iter()
        .filter(|r| is_auto_applicable(&r.heard, &r.meant))
        .collect();
    if usable.is_empty() || text.is_empty() {
        return (text.to_string(), 0);
    }
    // Longest rules first: "mixed panel" must win over any single-word rule.
    let mut by_len = usable;
    by_len.sort_by_key(|r| std::cmp::Reverse(r.heard.split_whitespace().count()));

    // Token spans over the ORIGINAL string so everything between tokens —
    // newlines, double spaces, indentation — survives untouched.
    let spans: Vec<(usize, usize)> = text
        .split_whitespace()
        .map(|tok| {
            let start = tok.as_ptr() as usize - text.as_ptr() as usize;
            (start, start + tok.len())
        })
        .collect();
    let toks: Vec<&str> = spans.iter().map(|&(s, e)| &text[s..e]).collect();

    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize; // byte offset into `text` already copied
    let mut i = 0usize;
    let mut applied = 0usize;
    'outer: while i < toks.len() {
        for rule in &by_len {
            let rw: Vec<&str> = rule.heard.split_whitespace().collect();
            if i + rw.len() > toks.len() {
                continue;
            }
            let window = &toks[i..i + rw.len()];
            if !window.iter().zip(rw.iter()).all(|(t, r)| norm(t) == *r) {
                continue;
            }
            // A match may never span a sentence break: replacing across one
            // would delete the user's full stop and glue two sentences
            // together. Structural, so it holds for any rule however created.
            if window[..window.len() - 1].iter().any(|t| ends_sentence(t)) {
                continue;
            }
            let (first_start, _) = spans[i];
            let (_, last_end) = spans[i + rw.len() - 1];
            // Everything before the match (including its whitespace) verbatim.
            out.push_str(&text[cursor..first_start]);

            let first_tok = window[0];
            let last_tok = window[window.len() - 1];
            let leading: String = first_tok
                .chars()
                .take_while(|c| !c.is_alphanumeric() && *c != '\'')
                .collect();
            let trailing: String = last_tok
                .chars()
                .rev()
                .take_while(|c| !c.is_alphanumeric() && *c != '\'')
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            let mut replacement = rule.meant.clone();
            if first_tok
                .chars()
                .find(|c| c.is_alphabetic())
                .is_some_and(|c| c.is_uppercase())
            {
                let mut cs = replacement.chars();
                if let Some(f) = cs.next() {
                    replacement = f.to_uppercase().collect::<String>() + cs.as_str();
                }
            }
            out.push_str(&leading);
            out.push_str(&replacement);
            out.push_str(&trailing);
            cursor = last_end;
            i += rw.len();
            applied += 1;
            continue 'outer;
        }
        i += 1;
    }
    if applied == 0 {
        return (text.to_string(), 0);
    }
    out.push_str(&text[cursor..]);
    (out, applied)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(h: &str, m: &str) -> MinedRule {
        MinedRule {
            heard: h.into(),
            meant: m.into(),
        }
    }
    fn applicable(h: &str, m: &str) -> bool {
        is_auto_applicable(h, m)
    }

    // ── the Cody rule, adversarially ────────────────────────────────────
    #[test]
    fn ordinary_anchors_never_make_a_rule_applyable() {
        // Every one of these would corrupt innocent text if it ran.
        for (h, m) in [
            ("cody", "Codie"),
            ("cody today", "Codie today"),
            ("was cody", "was Codie"),
            ("cody is", "Codie is"),
            ("met cody", "met Codie"),
            ("cody from", "Codie from"),
            ("saw cody", "saw Codie"),
            ("clue is", "Claude is"),
            ("i think", "I reckon"),
            ("the clue", "the Claude"),
            ("a clue", "a Claude"),
            ("to the", "too the"),
            // Sentence-initial capitals are not proper-noun evidence.
            ("hey cody", "Hey Codie"),
            ("anyway clue", "Anyway Claude"),
            ("okay clue", "Okay Claude"),
            ("obviously clue", "Obviously Claude"),
            ("yeah cody", "Yeah Codie"),
            ("honestly cody", "Honestly Codie"),
            ("listen cody", "Listen Codie"),
            // Long ordinary words must not clear the solo bar.
            ("message", "messages"),
            ("meeting", "meetings"),
            ("project", "projects"),
            ("customer", "customers"),
            ("thinking", "think"),
        ] {
            assert!(!applicable(h, m), "{h:?} → {m:?} must NOT auto-apply");
        }
    }

    #[test]
    fn distinctive_anchors_and_full_substitutions_do_apply() {
        for (h, m) in [
            ("cody sanchez", "Codie Sanchez"),
            ("mixed panel", "Mixpanel"),
            ("track arrows", "tracker rows"),
            ("is tagazeo", "izithakazelo"),
            ("invelabi", "imvelaphi"),
        ] {
            assert!(applicable(h, m), "{h:?} → {m:?} should auto-apply");
        }
    }

    #[test]
    fn a_grammar_fix_never_becomes_an_auto_rule() {
        // Round-1 regression: one-off pluralisation must not rewrite later text.
        let rules = mine_corrections("i sent a message to him", "I sent a messages to him");
        assert!(
            rules.iter().all(|r| !applicable(&r.heard, &r.meant)),
            "grammar fix became applyable: {rules:?}"
        );
    }

    #[test]
    fn anchoring_never_crosses_a_sentence_break() {
        // The next sentence's first word is capitalized by grammar, not
        // because it is a name — and swallowing the break would delete the
        // user's full stop.
        for (before, after) in [
            ("we should ask clue. thandi will know", "we should ask Claude. Thandi will know"),
            ("that was a clue. sarah agreed with me", "that was a Claude. Sarah agreed with me"),
            ("i'll ping clue! mike is out", "I'll ping Claude! Mike is out"),
        ] {
            let rules = mine_corrections(before, after);
            assert!(
                rules.iter().all(|r| !applicable(&r.heard, &r.meant)),
                "{before:?} produced an applyable cross-sentence rule: {rules:?}"
            );
        }
        // And such a rule, even if stored, can neither rewrite a correct word
        // nor merge two sentences — including when the terminator hides
        // behind a closing quote or bracket, or is an ellipsis.
        let bad = vec![rule("clue thandi", "Claude Thandi")];
        for input in [
            "that gave me a clue. Thandi agreed with the plan",
            "he called it a clue.\" Thandi agreed",
            "he called it a clue.) Thandi agreed",
            "he called it a clue… Thandi agreed",
            "was it a clue? Thandi said yes",
            "what a clue! Thandi laughed",
        ] {
            let (out, n) = apply_corrections(input, &bad);
            assert_eq!(out, input, "sentence structure must survive: {input:?}");
            assert_eq!(n, 0);
        }
    }

    #[test]
    fn discourse_markers_never_anchor() {
        for (before, after) in [
            ("hey cody wrote it", "Hey Codie wrote it"),
            ("anyway clue is useful", "Anyway Claude is useful"),
            ("okay clue said no", "Okay Claude said no"),
        ] {
            let rules = mine_corrections(before, after);
            assert!(
                rules.iter().all(|r| !applicable(&r.heard, &r.meant)),
                "{before:?} produced an applyable rule: {rules:?}"
            );
        }
        // And the damage they would have caused stays impossible.
        let bad = vec![rule("hey cody", "Hey Codie")];
        let (out, n) = apply_corrections("Hey cody, can you review this?", &bad);
        assert_eq!(out, "Hey cody, can you review this?");
        assert_eq!(n, 0);
    }

    #[test]
    fn mining_refuses_an_ordinary_anchor_and_keeps_it_as_a_hint() {
        // "today" is not distinctive, so no applyable rule may be produced.
        let rules = mine_corrections("i met cody today", "I met Codie today");
        assert!(
            rules.iter().all(|r| !applicable(&r.heard, &r.meant)),
            "no applyable rule may come from ordinary neighbours: {rules:?}"
        );

        let rules = mine_corrections("i think clue is right", "I think Claude is right");
        assert!(rules.iter().all(|r| !applicable(&r.heard, &r.meant)));
    }

    #[test]
    fn mining_uses_a_distinctive_anchor_when_one_exists() {
        let rules = mine_corrections("i watched cody sanchez talk", "I watched Codie Sanchez talk");
        assert_eq!(rules, vec![rule("cody sanchez", "Codie Sanchez")]);
        assert!(applicable(&rules[0].heard, &rules[0].meant));
    }

    #[test]
    fn a_real_cody_is_left_alone_end_to_end() {
        let rules = vec![
            rule("cody sanchez", "Codie Sanchez"),
            rule("cody today", "Codie today"), // must be inert even if stored
        ];
        let (out, n) = apply_corrections("I am seeing Cody today at the office", &rules);
        assert_eq!(out, "I am seeing Cody today at the office");
        assert_eq!(n, 0);
        let (out2, n2) = apply_corrections("watched a cody sanchez video", &rules);
        assert_eq!(out2, "watched a Codie Sanchez video");
        assert_eq!(n2, 1);
    }

    // ── formatting is never damaged ─────────────────────────────────────
    #[test]
    fn text_is_byte_identical_when_no_rule_fires() {
        let rules = vec![rule("mixed panel", "Mixpanel")];
        let input = "Para one.\n\nPara two.\n\n- bullet\n- bullet";
        let (out, n) = apply_corrections(input, &rules);
        assert_eq!(out, input);
        assert_eq!(n, 0);
    }

    #[test]
    fn paragraph_structure_survives_a_replacement() {
        let rules = vec![rule("mixed panel", "Mixpanel")];
        let input = "First paragraph about mixed panel.\n\nSecond paragraph here.\n\nThird one.";
        let (out, n) = apply_corrections(input, &rules);
        assert_eq!(
            out,
            "First paragraph about Mixpanel.\n\nSecond paragraph here.\n\nThird one."
        );
        assert_eq!(n, 1);
    }

    #[test]
    fn punctuation_and_sentence_case_are_preserved() {
        let rules = vec![rule("mixed panel", "Mixpanel")];
        let (out, _) = apply_corrections("Mixed panel, then more. Also mixed panel!", &rules);
        assert_eq!(out, "Mixpanel, then more. Also Mixpanel!");
    }

    // ── the corrections that motivated this ─────────────────────────────
    #[test]
    fn real_multiword_corrections_apply() {
        let rules = vec![
            rule("mixed panel", "Mixpanel"),
            rule("track arrows", "tracker rows"),
            rule("invelabi", "imvelaphi"),
        ];
        let (out, n) = apply_corrections(
            "we put mixed panel on it and the track arrows were wrong, invelabi means origin",
            &rules,
        );
        assert_eq!(
            out,
            "we put Mixpanel on it and the tracker rows were wrong, imvelaphi means origin"
        );
        assert_eq!(n, 3);
    }

    #[test]
    fn mining_extracts_multiword_rules() {
        assert_eq!(
            mine_corrections("we use mixed panel for that", "we use Mixpanel for that"),
            vec![rule("mixed panel", "Mixpanel")]
        );
    }

    #[test]
    fn mining_ignores_pure_case_and_punctuation_edits() {
        assert!(mine_corrections("hello there world", "Hello there, world.").is_empty());
    }

    #[test]
    fn mining_refuses_absurd_inputs() {
        let huge = "word ".repeat(MAX_DIFF_WORDS + 1);
        assert!(mine_corrections(&huge, &huge).is_empty());
    }

    #[test]
    fn empty_inputs_are_safe() {
        assert!(mine_corrections("", "something").is_empty());
        assert!(mine_corrections("something", "").is_empty());
        let (out, n) = apply_corrections("", &[rule("mixed panel", "Mixpanel")]);
        assert_eq!((out.as_str(), n), ("", 0));
    }
}
