//! End-to-end smoke test against REAL models. Ignored by default (models are
//! a ~1.2 GB download); run explicitly:
//!
//!   OV_ASR_MODELS_DIR=~/Library/Application\ Support/com.onlyvoice.app/models \
//!     cargo test -p ov-asr --release -- --ignored
//!
//! Speech comes from macOS `say` (offline, deterministic text), converted to
//! 16 kHz mono PCM16 via afconvert — no audio fixtures in the repo, no
//! network beyond the one-time model download.

use std::path::PathBuf;
use std::process::Command;

use ov_asr::{wer, AsrEngine, EngineId};

const SPOKEN: &str = "The quick brown fox jumps over the lazy dog while the \
                      rate limiter handles ninety five percent of requests";

fn models_dir() -> Option<PathBuf> {
    std::env::var_os("OV_ASR_MODELS_DIR").map(PathBuf::from)
}

fn synth_speech(dir: &std::path::Path) -> PathBuf {
    let aiff = dir.join("spoken.aiff");
    let wav = dir.join("spoken.wav");
    let ok = Command::new("say")
        .args(["-o"])
        .arg(&aiff)
        .arg(SPOKEN)
        .status()
        .expect("run `say`")
        .success();
    assert!(ok, "say failed");
    let ok = Command::new("afconvert")
        .arg(&aiff)
        .arg(&wav)
        .args(["-d", "LEI16@16000", "-c", "1", "-f", "WAVE"])
        .status()
        .expect("run afconvert")
        .success();
    assert!(ok, "afconvert failed");
    wav
}

fn read_wav(path: &std::path::Path) -> Vec<i16> {
    let bytes = std::fs::read(path).unwrap();
    // afconvert writes a canonical 44-byte-header WAV for this format, but
    // walk chunks to be safe.
    let mut off = 12usize;
    while off + 8 <= bytes.len() {
        let id = &bytes[off..off + 4];
        let size =
            u32::from_le_bytes([bytes[off + 4], bytes[off + 5], bytes[off + 6], bytes[off + 7]])
                as usize;
        if id == b"data" {
            let start = off + 8;
            let end = (start + size).min(bytes.len());
            return bytes[start..end]
                .chunks_exact(2)
                .map(|b| i16::from_le_bytes([b[0], b[1]]))
                .collect();
        }
        off += 8 + size + (size % 2);
    }
    panic!("no data chunk in {}", path.display());
}

#[test]
#[ignore = "requires downloaded models (OV_ASR_MODELS_DIR)"]
fn engines_transcribe_synthesized_speech_accurately() {
    let Some(models) = models_dir() else {
        panic!("set OV_ASR_MODELS_DIR to run this test");
    };
    let tmp = tempfile::tempdir().unwrap();
    let wav = synth_speech(tmp.path());
    let pcm = read_wav(&wav);
    assert!(pcm.len() > 16_000, "should have >1s of audio");

    for id in [EngineId::WhisperLargeV3TurboQ5, EngineId::ParakeetV3Int8] {
        let mut engine = match AsrEngine::load(id, &models) {
            Ok(e) => e,
            Err(e) => panic!("{}: {e}", id.as_str()),
        };
        let result = engine.transcribe(&pcm, &[]).unwrap();
        let (w, _, _) = wer(SPOKEN, &result.text);
        println!(
            "{}: {:.0}ms for {:.1}s audio · WER {:.1}% · {:?}\n  \"{}\"",
            id.as_str(),
            result.wall_ms,
            result.audio_secs,
            w * 100.0,
            result.flags,
            result.text
        );
        assert!(
            w < 0.35,
            "{} WER {:.1}% too high on clean synthetic speech: {}",
            id.as_str(),
            w * 100.0,
            result.text
        );
        assert!(
            !result
                .flags
                .contains(&ov_asr::GateFlag::HallucinationSuspect),
            "clean speech must not be flagged as hallucination"
        );
    }
}

#[test]
#[ignore = "requires downloaded models (OV_ASR_MODELS_DIR)"]
fn chunked_transcription_matches_single_pass() {
    // Regression for the 590s incident: audio past Parakeet's single-pass
    // cap must transcribe completely via energy-adaptive chunking. A tiny
    // injected cap (4s) on the ~6s fixture forces split + remainder + merge.
    let Some(models) = models_dir() else {
        panic!("set OV_ASR_MODELS_DIR to run this test");
    };
    let tmp = tempfile::tempdir().unwrap();
    let wav = synth_speech(tmp.path());
    let pcm = read_wav(&wav);

    let mut engine = AsrEngine::load(EngineId::ParakeetV3Int8, &models).unwrap();
    let single = engine.transcribe(&pcm, &[]).unwrap();
    let chunked = engine.transcribe_with_max_pass(&pcm, &[], 4.0).unwrap();
    let (w, _, _) = wer(&single.text, &chunked.text);
    println!(
        "single: {}\nchunked: {}\nWER between: {:.1}%",
        single.text,
        chunked.text,
        w * 100.0
    );
    assert!(
        w < 0.20,
        "chunked transcription diverged from single-pass ({:.0}% WER): {}",
        w * 100.0,
        chunked.text
    );
    // Nothing at the tail may be dropped (min_chunk_secs = 0).
    let (w_ref, _, _) = wer(SPOKEN, &chunked.text);
    assert!(w_ref < 0.35, "chunked WER vs reference too high: {}", chunked.text);
}

#[test]
#[ignore = "requires downloaded models (OV_ASR_MODELS_DIR)"]
fn silence_produces_no_hallucinated_prose() {
    let Some(models) = models_dir() else {
        panic!("set OV_ASR_MODELS_DIR to run this test");
    };
    let silence = vec![0i16; 16_000 * 5]; // 5s of digital silence
    for id in [EngineId::WhisperLargeV3TurboQ5, EngineId::ParakeetV3Int8] {
        let mut engine = AsrEngine::load(id, &models).unwrap();
        let result = engine.transcribe(&silence, &[]).unwrap();
        let ok = result.text.trim().is_empty()
            || result
                .flags
                .contains(&ov_asr::GateFlag::HallucinationSuspect);
        assert!(
            ok,
            "{}: silence produced unflagged text: \"{}\" (VERIFY §2 regression)",
            id.as_str(),
            result.text
        );
    }
}
