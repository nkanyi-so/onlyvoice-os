//! Diagnostic CLI: transcribe a session directory (or single wav) exactly the
//! way the app does — same chunk assembly, same engines — printing the result
//! or the REAL error. Read-only on the audio; writes nothing anywhere.
//!
//! Usage:
//!   ov_transcribe --models-dir <dir> --session <session_dir> [--engine parakeet|whisper] [--out file.txt]

use std::path::PathBuf;

use ov_asr::{AsrEngine, EngineId};

fn arg(args: &[String], flag: &str) -> Option<String> {
    args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).cloned()
}

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let models_dir = PathBuf::from(arg(&args, "--models-dir").ok_or("--models-dir required")?);
    let session = PathBuf::from(arg(&args, "--session").ok_or("--session required")?);
    let engine_id = match arg(&args, "--engine").as_deref() {
        Some("whisper") => EngineId::WhisperLargeV3TurboQ5,
        _ => EngineId::ParakeetV3Int8,
    };

    // Assemble PCM the way the pipeline does: manifest order, chunk by chunk.
    let manifest_path = session.join("session.json");
    let pcm: Vec<i16> = if manifest_path.exists() {
        let manifest: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&manifest_path)?)?;
        let mut all = Vec::new();
        for chunk in manifest["chunks"].as_array().ok_or("bad manifest")? {
            let file = chunk["file"].as_str().ok_or("bad chunk entry")?;
            let (_, samples) = ov_asr::wav_read(&session.join(file))?;
            all.extend(samples);
        }
        all
    } else {
        let (_, samples) = ov_asr::wav_read(&session)?;
        samples
    };
    eprintln!(
        "assembled {:.1}s of audio ({} samples); engine {}",
        pcm.len() as f64 / 16_000.0,
        pcm.len(),
        engine_id.as_str()
    );

    eprintln!("loading engine…");
    let started = std::time::Instant::now();
    let mut engine = AsrEngine::load(engine_id, &models_dir)?;
    eprintln!("loaded in {:.1}s; transcribing…", started.elapsed().as_secs_f64());

    let t0 = std::time::Instant::now();
    let result = engine.transcribe(&pcm, &[])?;
    eprintln!(
        "transcribed {:.1}s of audio in {:.1}s ({:.1}x realtime) · flags: {:?}",
        result.audio_secs,
        t0.elapsed().as_secs_f64(),
        result.audio_secs as f64 / t0.elapsed().as_secs_f64(),
        result.flags
    );
    match arg(&args, "--out") {
        Some(path) => {
            std::fs::write(&path, &result.text)?;
            eprintln!("transcript written to {path} ({} chars)", result.text.len());
        }
        None => println!("{}", result.text),
    }
    Ok(())
}
