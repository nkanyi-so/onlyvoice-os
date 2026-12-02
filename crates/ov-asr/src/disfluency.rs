//! Rule-based removal of the disfluencies that are never content: hesitation
//! sounds ("um", "uh") and stuttered function words ("the the", "I, I").
//!
//! This is the floor under the LLM polish. When polish is off, times out, or
//! is held back by its gate, the transcript ships as spoken; this pass makes
//! sure that fallback is at least free of the noise no reader wants. Anything
//! that needs judgment ("like", "you know", "yeah") is left to the polish.
//!
//! Like [`crate::vocab::apply_corrections`], the output is byte-identical to
//! the input when no rule fires. On a line where a rule does fire, runs of
//! spaces collapse to one. The stored transcript is never rewritten —
//! callers apply this to delivery text only.

/// Hesitation sounds. Deliberately short. "er" is absent ("the ER"), and a
/// token only counts when written lower- or Title-case, so an acronym that
/// happens to spell one is left alone.
const HESITATIONS: &[&str] = &["um", "umm", "uh", "uhh", "uhm", "erm"];

/// "uh" directly before one of these is a word, not a hesitation
/// ("uh huh", "uh oh", "uh-uh" written apart).
const UH_COMPANIONS: &[&str] = &["huh", "oh", "uh"];

/// Function words whose immediate repetition is a stutter. Words that repeat
/// legitimately are absent — not only "had had" and "that that" but also the
/// short prepositions and verbs that double in ordinary sentences ("what it
/// is is", "check in in an hour", "turn it on on Monday", "so so", "of, of
/// course").
const STUTTERS: &[&str] = &[
    "an", "the", "i", "we", "you", "he", "she", "it", "they", "i'm", "i'll", "i've", "it's",
    "we're", "they're", "you're", "and", "but", "my", "this",
];

/// Lower-case ("um") or Title-case ("Um"), never "UM" or "uM".
fn is_plain_case(word: &str) -> bool {
    let mut chars = word.chars();
    chars.next().is_some() && chars.all(|c| !c.is_uppercase())
}

fn is_edge_punct(c: char) -> bool {
    !c.is_alphanumeric() && c != '\''
}

/// The word inside a token, lowercased, with surrounding punctuation removed
/// and typographic apostrophes folded.
fn core(token: &str) -> String {
    token
        .trim_matches(is_edge_punct)
        .replace('’', "'")
        .to_lowercase()
}

fn ends_sentence(token: &str) -> bool {
    token
        .trim_end_matches(['"', '\'', ')', '”', '’'])
        .ends_with(['.', '!', '?', '…'])
}

/// Capitalize a token that now opens a sentence — unless its own casing is
/// deliberate ("iPhone", "eBay").
fn capitalize(token: &str) -> String {
    if token.chars().skip(1).any(char::is_uppercase) {
        return token.to_string();
    }
    let mut chars = token.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// The mark that closes a sentence-ending token (".", "?", "!", "…").
fn terminator(token: &str) -> Option<char> {
    token
        .trim_end_matches(['"', '\'', ')', '”', '’'])
        .chars()
        .last()
        .filter(|c| matches!(c, '.' | '!' | '?' | '…'))
}

fn clean_line(line: &str) -> Option<String> {
    let mut out: Vec<String> = Vec::new();
    let mut changed = false;
    // The next kept token opens a sentence whose original first word was
    // removed, so it inherits the capital.
    let mut capitalize_next = false;

    let tokens: Vec<&str> = line.split_whitespace().collect();
    for (i, token) in tokens.iter().copied().enumerate() {
        let word = core(token);

        let is_hesitation = HESITATIONS.contains(&word.as_str())
            && is_plain_case(token.trim_matches(is_edge_punct))
            && !(word == "uh"
                && tokens
                    .get(i + 1)
                    .is_some_and(|next| UH_COMPANIONS.contains(&core(next).as_str())));
        if is_hesitation {
            changed = true;
            let at_sentence_start = out.last().is_none_or(|prev| ends_sentence(prev));
            if let Some(mark) = terminator(token) {
                // "…is fine, um." → "…is fine."; "is it done, um?" keeps
                // its question mark.
                if let Some(prev) = out.last_mut() {
                    if !ends_sentence(prev) {
                        let trimmed = prev.trim_end_matches([',', ';', ':']).to_string();
                        *prev = format!("{trimmed}{mark}");
                    }
                }
            } else if at_sentence_start {
                capitalize_next = true;
            }
            continue;
        }

        let mut token = token.to_string();
        if capitalize_next {
            token = capitalize(&token);
            capitalize_next = false;
        }

        // "the the" / "I, I think": keep the later token, which carries the
        // punctuation that belongs to the sentence.
        if let Some(prev) = out.last_mut() {
            let prev_is_bare = prev
                .chars()
                .last()
                .is_some_and(|c| c.is_alphanumeric() || c == ',' || c == '\'');
            if prev_is_bare && STUTTERS.contains(&word.as_str()) && core(prev) == word {
                // Preserve a capital that opened the sentence.
                let keep_capital = prev.chars().next().is_some_and(char::is_uppercase);
                *prev = if keep_capital { capitalize(&token) } else { token };
                changed = true;
                continue;
            }
        }
        out.push(token);
    }

    changed.then(|| out.join(" "))
}

/// Remove hesitation sounds and stuttered function words. Returns the input
/// unchanged (byte-identical) when there is nothing to remove.
pub fn strip_disfluencies(text: &str) -> String {
    let mut any = false;
    let lines: Vec<String> = text
        .split('\n')
        .map(|line| match clean_line(line) {
            Some(cleaned) => {
                any = true;
                cleaned
            }
            None => line.to_string(),
        })
        .collect();
    if any {
        lines.join("\n")
    } else {
        text.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn untouched_text_is_byte_identical() {
        for text in [
            "Yesterday I finished the deploy script.  Two spaces stay.",
            "I had had enough, and I said that that was fine. No, no.",
            "The umbrella and the summer house. Her error, erm-free.",
            "",
            "line one\n\nline three",
        ] {
            assert_eq!(strip_disfluencies(text), text);
        }
    }

    #[test]
    fn words_that_only_look_like_disfluencies_are_kept() {
        for text in [
            "I went to the ER yesterday.",
            "Did it work? Uh huh.",
            "Uh oh, that broke.",
            "What it is is a mess.",
            "It consists of, of course, three parts.",
            "Let's check in in an hour.",
            "Turn it on on Monday.",
            "It was so so.",
            "The code is A A 7.",
            "I need to to-do list this.",
            "The UM campus and the UH system.",
        ] {
            assert_eq!(strip_disfluencies(text), text);
        }
    }

    #[test]
    fn deliberate_casing_and_closing_marks_survive() {
        assert_eq!(strip_disfluencies("Um, iPhone sales are up."), "iPhone sales are up.");
        assert_eq!(strip_disfluencies("Is it done, um?"), "Is it done?");
        assert_eq!(strip_disfluencies("Stop, uh!"), "Stop!");
    }

    #[test]
    fn hesitations_are_removed_with_their_commas() {
        // A comma the transcript put BEFORE the hesitation is kept: whether
        // it belongs to the sentence cannot be known from here.
        assert_eq!(
            strip_disfluencies("Okay, so, um, I need the, uh, deploy script."),
            "Okay, so, I need the, deploy script."
        );
        assert_eq!(strip_disfluencies("it was um great"), "it was great");
    }

    #[test]
    fn a_sentence_that_opened_with_a_hesitation_keeps_its_capital() {
        assert_eq!(strip_disfluencies("Um, i think so."), "I think so.");
        assert_eq!(
            strip_disfluencies("That's done. Uh, the next one is harder."),
            "That's done. The next one is harder."
        );
    }

    #[test]
    fn a_sentence_that_closed_with_a_hesitation_keeps_its_full_stop() {
        assert_eq!(strip_disfluencies("That's fine, um. Next."), "That's fine. Next.");
        assert_eq!(strip_disfluencies("That's fine. Um. Next."), "That's fine. Next.");
    }

    #[test]
    fn stuttered_function_words_collapse() {
        assert_eq!(
            strip_disfluencies("I, I think the the problem is it's it's late"),
            "I think the problem is it's late"
        );
        assert_eq!(strip_disfluencies("a  b um  c"), "a b c");
        assert_eq!(strip_disfluencies("The the deploy and and the test"), "The deploy and the test");
        assert_eq!(strip_disfluencies("they’re they’re happy"), "they’re happy");
    }

    #[test]
    fn a_repeat_across_a_sentence_boundary_is_not_a_stutter() {
        let text = "I gave it to you. You said thanks.";
        assert_eq!(strip_disfluencies(text), text);
    }

    #[test]
    fn line_breaks_survive() {
        assert_eq!(strip_disfluencies("um first\n\nsecond uh line"), "First\n\nsecond line");
    }
}
