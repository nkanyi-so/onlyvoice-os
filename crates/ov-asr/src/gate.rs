//! Confidence gating (DECISIONS #11) — the fix for the old app's known gap:
//! its polish LLM would happily turn an ASR hallucination on silence into
//! fluent prose. These heuristics flag suspect transcripts *before* text
//! flows downstream; the UI shows flags, the polish layer never invents
//! content for flagged spans.
//!
//! Deliberately model-agnostic (energy + text statistics), because Parakeet
//! exposes no token confidences and whisper.cpp's are engine-specific.

/// Energy profile of a recording, from 100 ms RMS windows.
#[derive(Debug, Clone, Copy)]
pub struct AudioStats {
    pub duration_secs: f32,
    /// Seconds of windows whose RMS clears the speech-energy floor.
    pub speech_secs: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateFlag {
    /// Text was produced from audio with (almost) no speech energy — the
    /// classic Whisper-on-silence hallucination.
    HallucinationSuspect,
    /// The engine repeated itself pathologically (decoder loop).
    RepetitionLoop,
    /// Plenty of speech energy but implausibly little text — output may be
    /// truncated.
    TruncationSuspect,
    /// Speech energy present but the transcript is empty.
    EmptyTranscript,
}

/// RMS floor for "this window contains speech-like energy", on i16 samples.
/// ~1.5% of full scale — above mic self-noise, below any real utterance.
const SPEECH_RMS_FLOOR: f32 = 500.0;
const WINDOW_SECS: f32 = 0.1;

pub fn analyze_audio(pcm: &[i16], sample_rate: u32) -> AudioStats {
    let window = (sample_rate as f32 * WINDOW_SECS) as usize;
    if pcm.is_empty() || window == 0 {
        return AudioStats {
            duration_secs: 0.0,
            speech_secs: 0.0,
        };
    }
    let mut speech_windows = 0usize;
    let mut total_windows = 0usize;
    for chunk in pcm.chunks(window) {
        total_windows += 1;
        let rms = (chunk.iter().map(|&s| (s as f32) * (s as f32)).sum::<f32>()
            / chunk.len() as f32)
            .sqrt();
        if rms > SPEECH_RMS_FLOOR {
            speech_windows += 1;
        }
    }
    let _ = total_windows;
    AudioStats {
        duration_secs: pcm.len() as f32 / sample_rate as f32,
        speech_secs: speech_windows as f32 * WINDOW_SECS,
    }
}

/// Judge a transcript against the audio's energy profile.
pub fn gate(text: &str, stats: &AudioStats) -> Vec<GateFlag> {
    let mut flags = Vec::new();
    let words: Vec<&str> = text.split_whitespace().collect();

    // Text from (near-)silence: hallucination.
    if !words.is_empty() && stats.speech_secs < 0.3 {
        flags.push(GateFlag::HallucinationSuspect);
    }
    // Speech but no text.
    if words.is_empty() && stats.speech_secs > 1.0 {
        flags.push(GateFlag::EmptyTranscript);
    }
    // Sustained speech with implausibly few words (< ~0.4 words/sec of
    // speech; conversational English runs 2–3).
    if !words.is_empty()
        && stats.speech_secs > 5.0
        && (words.len() as f32) < stats.speech_secs * 0.4
    {
        flags.push(GateFlag::TruncationSuspect);
    }
    // Decoder loop: some n-gram (n = 1..=5) repeated back-to-back enough
    // times that no human phrasing explains it. Shorter units need more
    // repeats before they stop being plausible emphasis ("very very very").
    if (1..=5usize).any(|n| {
        let needed = repeats_needed(n);
        has_consecutive_ngram_repeats(&words, n, needed)
    }) {
        flags.push(GateFlag::RepetitionLoop);
    }
    flags
}

/// How many consecutive repeats of an n-word unit constitute a decoder loop.
fn repeats_needed(n: usize) -> usize {
    // ≥ ~10 repeated words for tiny units, floor of 3 repeats for long units.
    (10usize.div_ceil(n)).max(3)
}

fn has_consecutive_ngram_repeats(words: &[&str], n: usize, times: usize) -> bool {
    if words.len() < n * times {
        return false;
    }
    'outer: for start in 0..=(words.len() - n * times) {
        let pattern = &words[start..start + n];
        for rep in 1..times {
            let offset = start + rep * n;
            if &words[offset..offset + n] != pattern {
                continue 'outer;
            }
        }
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn silence(secs: f32) -> Vec<i16> {
        vec![0i16; (16_000.0 * secs) as usize]
    }

    /// Loud alternating signal — trips the RMS floor like speech does.
    fn loud(secs: f32) -> Vec<i16> {
        (0..(16_000.0 * secs) as usize)
            .map(|i| if i % 2 == 0 { 8000 } else { -8000 })
            .collect()
    }

    #[test]
    fn text_from_silence_is_flagged_as_hallucination() {
        let stats = analyze_audio(&silence(5.0), 16_000);
        assert!(stats.speech_secs < 0.1);
        let flags = gate("thank you for watching, don't forget to subscribe", &stats);
        assert!(flags.contains(&GateFlag::HallucinationSuspect));
    }

    #[test]
    fn normal_speech_with_normal_text_passes_clean() {
        let stats = analyze_audio(&loud(10.0), 16_000);
        assert!(stats.speech_secs > 9.0);
        let text = "okay so standup for today I finished the deploy script and \
                    I want to get the rate limiter merged before lunch";
        assert!(gate(text, &stats).is_empty());
    }

    #[test]
    fn empty_text_on_speech_is_flagged() {
        let stats = analyze_audio(&loud(4.0), 16_000);
        let flags = gate("", &stats);
        assert_eq!(flags, vec![GateFlag::EmptyTranscript]);
    }

    #[test]
    fn sparse_text_on_long_speech_is_truncation_suspect() {
        let stats = analyze_audio(&loud(30.0), 16_000);
        let flags = gate("hello there", &stats);
        assert!(flags.contains(&GateFlag::TruncationSuspect));
    }

    #[test]
    fn decoder_loops_are_flagged() {
        let stats = analyze_audio(&loud(10.0), 16_000);
        let looped = "I think we should I think we should I think we should I think we should go";
        assert!(gate(looped, &stats).contains(&GateFlag::RepetitionLoop));
        // Natural double repetition is fine.
        let natural = "it was very very good and we should really really ship it soon I believe";
        assert!(!gate(natural, &stats).contains(&GateFlag::RepetitionLoop));
    }

    #[test]
    fn short_quiet_recordings_do_not_false_positive() {
        // A genuinely quiet-but-real half-second "yes" shouldn't be flagged
        // as hallucination if there is real energy.
        let mut pcm = silence(0.2);
        pcm.extend(loud(0.4));
        pcm.extend(silence(0.2));
        let stats = analyze_audio(&pcm, 16_000);
        assert!(gate("yes", &stats).is_empty());
    }
}
