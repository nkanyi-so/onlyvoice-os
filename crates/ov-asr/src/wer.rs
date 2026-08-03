//! Word Error Rate: Levenshtein distance over normalized words. The metric
//! behind the own-voice benchmark that picks the default engine
//! (DECISIONS #6, VERIFY §2).

/// Number-ish tokens dropped from BOTH sides before scoring. Engines differ
/// in inverse text normalization ("ninety five percent" vs "95%"); scoring
/// those differences as word errors would bias the engine comparison the
/// benchmark exists to make. Dropping them symmetrically loses a little
/// signal but removes the bias entirely.
const NUMBER_WORDS: &[&str] = &[
    "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten",
    "eleven", "twelve", "thirteen", "fourteen", "fifteen", "sixteen", "seventeen", "eighteen",
    "nineteen", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
    "hundred", "thousand", "million", "billion", "percent",
];

/// Normalize for fair comparison: lowercase, unify curly apostrophes, strip
/// punctuation (keep intra-word apostrophes), drop number-ish tokens.
pub fn normalize(text: &str) -> Vec<String> {
    text.to_lowercase()
        .replace('\u{2019}', "'") // curly apostrophe → ASCII ("don’t" == "don't")
        .split_whitespace()
        .map(|w| {
            w.chars()
                .filter(|c| c.is_alphanumeric() || *c == '\'')
                .collect::<String>()
        })
        .filter(|w| !w.is_empty())
        .filter(|w| !is_numberish(w))
        .collect()
}

fn is_numberish(w: &str) -> bool {
    w.chars().all(|c| c.is_ascii_digit()) || NUMBER_WORDS.contains(&w)
}

/// WER = edit distance(reference, hypothesis) / len(reference).
/// Returns (wer, substitutions+insertions+deletions, reference_len).
pub fn wer(reference: &str, hypothesis: &str) -> (f64, usize, usize) {
    let r = normalize(reference);
    let h = normalize(hypothesis);
    if r.is_empty() {
        return if h.is_empty() {
            (0.0, 0, 0)
        } else {
            (1.0, h.len(), 0)
        };
    }
    let dist = levenshtein(&r, &h);
    (dist as f64 / r.len() as f64, dist, r.len())
}

fn levenshtein(a: &[String], b: &[String]) -> usize {
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut curr = vec![0usize; b.len() + 1];
    for (i, wa) in a.iter().enumerate() {
        curr[0] = i + 1;
        for (j, wb) in b.iter().enumerate() {
            let cost = usize::from(wa != wb);
            curr[j + 1] = (prev[j] + cost).min(prev[j + 1] + 1).min(curr[j] + 1);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_text_is_zero() {
        assert_eq!(wer("hello world", "hello world").0, 0.0);
    }

    #[test]
    fn punctuation_and_case_do_not_count() {
        assert_eq!(wer("Hello, world!", "hello world").0, 0.0);
        assert_eq!(wer("It's done.", "it's done").0, 0.0);
    }

    #[test]
    fn known_edit_distances() {
        // 1 substitution over 4 reference words.
        let (w, errs, n) = wer("the cat sat down", "the dog sat down");
        assert_eq!((errs, n), (1, 4));
        assert!((w - 0.25).abs() < 1e-9);
        // 1 deletion.
        assert_eq!(wer("the cat sat down", "the cat down").1, 1);
        // 1 insertion.
        assert_eq!(wer("the cat sat", "the big cat sat").1, 1);
    }

    #[test]
    fn curly_apostrophes_match_ascii_ones() {
        // OpenAI-style references use U+2019; engines emit ASCII.
        assert_eq!(wer("don\u{2019}t stop, it\u{2019}s fine", "don't stop it's fine").0, 0.0);
    }

    #[test]
    fn number_style_differences_do_not_count() {
        // "ninety five percent" vs "95%" is inverse-text-normalization style,
        // not a recognition error.
        let (w, _, _) = wer(
            "the limiter handles ninety five percent of requests",
            "the limiter handles 95% of requests",
        );
        assert_eq!(w, 0.0);
        // But a genuinely wrong word still counts.
        let (w2, errs, _) = wer(
            "the limiter handles ninety five percent of requests",
            "the limiter drops 95% of requests",
        );
        assert!(w2 > 0.0);
        assert_eq!(errs, 1);
    }

    #[test]
    fn empty_edge_cases() {
        assert_eq!(wer("", "").0, 0.0);
        assert_eq!(wer("", "surprise words").0, 1.0);
        assert_eq!(wer("reference here", "").0, 1.0);
    }
}
