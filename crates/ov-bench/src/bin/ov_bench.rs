//! Own-voice ASR benchmark (DECISIONS #6, VERIFY §2): runs every installed
//! engine over a fixtures directory of `<name>.wav` (16 kHz mono PCM16) +
//! `<name>.txt` (reference transcript) pairs, reports per-engine WER and
//! real-time factor, and writes a JSON report.
//!
//! Usage:
//!   ov-bench --models-dir <dir> --fixtures <dir> [--out report.json]
//!   ov-bench --models-dir <dir> --download        # fetch models first

use std::io::Write as _;
use std::path::PathBuf;

use ov_asr::{is_installed, wer, AsrEngine, EngineId, MODELS};
use ov_bench::download;

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn arg_value(args: &[String], flag: &str) -> Option<String> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let models_dir = PathBuf::from(
        arg_value(&args, "--models-dir").ok_or("--models-dir <dir> is required")?,
    );

    if args.iter().any(|a| a == "--download") {
        for spec in MODELS {
            if is_installed(spec, &models_dir) {
                println!("{} already installed", spec.id);
                continue;
            }
            println!(
                "downloading {} ({:.0} MB)…",
                spec.id,
                spec.total_bytes() as f64 / 1e6
            );
            let mut last_pct = -1i64;
            download(spec, &models_dir, |file, done, total| {
                let pct = (done as f64 / total as f64 * 100.0) as i64;
                if pct != last_pct && pct % 5 == 0 {
                    println!("  {file}: {pct}%");
                    last_pct = pct;
                }
            })?;
            println!("  {} ok (checksums verified)", spec.id);
        }
        return Ok(());
    }

    let fixtures_dir =
        PathBuf::from(arg_value(&args, "--fixtures").ok_or("--fixtures <dir> is required")?);
    let out_path = arg_value(&args, "--out");

    // Collect fixture pairs.
    let mut fixtures: Vec<(String, PathBuf, String)> = Vec::new();
    for entry in std::fs::read_dir(&fixtures_dir)? {
        let path = entry?.path();
        if path.extension().and_then(|e| e.to_str()) == Some("wav") {
            let txt = path.with_extension("txt");
            if txt.exists() {
                let name = path.file_stem().unwrap().to_string_lossy().into_owned();
                let reference = std::fs::read_to_string(&txt)?;
                fixtures.push((name, path, reference));
            }
        }
    }
    fixtures.sort_by(|a, b| a.0.cmp(&b.0));
    if fixtures.is_empty() {
        return Err(format!("no <name>.wav + <name>.txt pairs in {}", fixtures_dir.display()).into());
    }
    println!("{} fixtures", fixtures.len());

    let engine_ids = [EngineId::WhisperLargeV3TurboQ5, EngineId::ParakeetV3Int8];
    let mut report = Vec::new();

    for id in engine_ids {
        let mut engine = match AsrEngine::load(id, &models_dir) {
            Ok(e) => e,
            Err(e) => {
                println!("skipping {}: {e}", id.as_str());
                continue;
            }
        };
        let mut total_errs = 0usize;
        let mut total_ref = 0usize;
        let mut total_audio = 0f64;
        let mut total_wall = 0f64;
        let mut per_fixture = Vec::new();
        for (name, wav, reference) in &fixtures {
            let pcm = read_wav_16k_mono(wav)?;
            let result = engine.transcribe(&pcm, &[])?;
            let (w, errs, n) = wer(reference, &result.text);
            total_errs += errs;
            total_ref += n;
            total_audio += result.audio_secs as f64;
            total_wall += result.wall_ms as f64 / 1000.0;
            per_fixture.push(serde_json::json!({
                "fixture": name,
                "wer": w,
                "errors": errs,
                "ref_words": n,
                "flags": format!("{:?}", result.flags),
                "hypothesis": result.text,
            }));
            println!("  {:<28} {:<8} WER {:>5.1}%", name, id.as_str(), w * 100.0);
        }
        let agg_wer = total_errs as f64 / total_ref.max(1) as f64;
        let rtf = total_audio / total_wall.max(1e-9);
        println!(
            "{}: aggregate WER {:.2}% · {:.1}x realtime ({:.1}s audio in {:.1}s)",
            id.as_str(),
            agg_wer * 100.0,
            rtf,
            total_audio,
            total_wall
        );
        report.push(serde_json::json!({
            "engine": id.as_str(),
            "aggregate_wer": agg_wer,
            "errors": total_errs,
            "ref_words": total_ref,
            "realtime_factor": rtf,
            "fixtures": per_fixture,
        }));
    }

    if let Some(out) = out_path {
        let mut f = std::fs::File::create(&out)?;
        f.write_all(serde_json::to_string_pretty(&report)?.as_bytes())?;
        println!("report written to {out}");
    }
    Ok(())
}

/// Minimal WAV reader for 16 kHz mono PCM16 (the format ov-audio writes and
/// the fixture converter produces). Rejects anything else loudly.
fn read_wav_16k_mono(path: &std::path::Path) -> Result<Vec<i16>, Box<dyn std::error::Error>> {
    let bytes = std::fs::read(path)?;
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(format!("{}: not a WAV file", path.display()).into());
    }
    let channels = u16::from_le_bytes([bytes[22], bytes[23]]);
    let rate = u32::from_le_bytes([bytes[24], bytes[25], bytes[26], bytes[27]]);
    let bits = u16::from_le_bytes([bytes[34], bytes[35]]);
    if channels != 1 || rate != 16_000 || bits != 16 {
        return Err(format!(
            "{}: need 16kHz mono PCM16, got {rate}Hz {channels}ch {bits}bit",
            path.display()
        )
        .into());
    }
    // Find the data chunk (fixtures from afconvert may carry extra chunks).
    let mut off = 12usize;
    while off + 8 <= bytes.len() {
        let id = &bytes[off..off + 4];
        let size = u32::from_le_bytes([bytes[off + 4], bytes[off + 5], bytes[off + 6], bytes[off + 7]])
            as usize;
        if id == b"data" {
            let start = off + 8;
            let end = (start + size).min(bytes.len());
            return Ok(bytes[start..end]
                .chunks_exact(2)
                .map(|b| i16::from_le_bytes([b[0], b[1]]))
                .collect());
        }
        off += 8 + size + (size % 2);
    }
    Err(format!("{}: no data chunk", path.display()).into())
}
