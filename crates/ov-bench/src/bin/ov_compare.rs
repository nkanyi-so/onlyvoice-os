//! Engine A/B over the user's own recordings.
//!
//! The default engine was chosen without measurement (VERIFY §2 requires the
//! benchmark winner). Recording new fixtures is friction, so this measures
//! against the real corpus already on disk.
//!
//! Ground truth is genuinely scarce, so three complementary signals:
//!
//! 1. **Term scorecard** — the strongest one. Every learned correction
//!    (`mixed panel → Mixpanel`) is a known-correct answer for a specific
//!    utterance. Counting how often each engine produces the canonical form
//!    versus the mis-heard one measures exactly what the user complains about.
//! 2. **Disagreement rate** — where two engines differ, one is wrong. A high
//!    rate says the choice matters; sampled snippets let a human adjudicate.
//! 3. **Speed (RTF)** — the delivery path has a latency budget.
//!
//! Usage:
//!   ov_compare --db <path> --models-dir <dir> --recordings <dir>
//!         [--max-minutes 30] [--out report.json]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use ov_asr::{AsrEngine, EngineId};

fn arg(args: &[String], flag: &str) -> Option<String> {
    args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).cloned()
}

struct Sample {
    id: String,
    pcm: Vec<i16>,
    secs: f64,
}

struct EngineRun {
    id: EngineId,
    texts: BTreeMap<String, String>,
    audio_secs: f64,
    wall_secs: f64,
}

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let db = PathBuf::from(arg(&args, "--db").ok_or("--db required")?);
    let models_dir = PathBuf::from(arg(&args, "--models-dir").ok_or("--models-dir required")?);
    let recordings = PathBuf::from(arg(&args, "--recordings").ok_or("--recordings required")?);
    let max_minutes: f64 = arg(&args, "--max-minutes")
        .and_then(|v| v.parse().ok())
        .unwrap_or(30.0);

    let store = ov_store::Store::open(&db)?;
    let account = store
        .list_accounts()?
        .into_iter()
        .next()
        .ok_or("no account in database")?;

    // Known-correct answers: what the user has actually corrected. Falls back
    // to mining the edit history directly, so measurement never depends on
    // the user having pressed "Import" first.
    let mut corrections: Vec<(String, String)> = store
        .list_corrections(&account.id, None)?
        .into_iter()
        .map(|c| (c.heard, c.meant))
        .collect();
    if corrections.is_empty() {
        for (before, after) in store.all_edit_pairs(&account.id)? {
            for r in ov_asr::mine_corrections(&before, &after) {
                if !corrections.iter().any(|(h, m)| *h == r.heard && *m == r.meant) {
                    corrections.push((r.heard, r.meant));
                }
            }
        }
        eprintln!("(mined {} corrections from edit history)", corrections.len());
    }
    // Keep only real VOCABULARY items. Edits also contain stylistic rewrites
    // ("but it", "that", "them"); scoring those measures nothing about
    // recognition and swamps the signal with noise.
    corrections.retain(|(heard, meant)| {
        let looks_like_vocab = meant.chars().any(|c| c.is_uppercase())
            || meant.chars().filter(|c| c.is_alphanumeric()).count() >= 8;
        let substantive = heard.chars().filter(|c| c.is_alphanumeric()).count() >= 4;
        looks_like_vocab && substantive
    });
    corrections.sort();
    corrections.dedup();
    eprintln!(
        "{} vocabulary corrections usable as ground truth",
        corrections.len()
    );

    // Sample recordings, newest first, until the audio budget is spent.
    let rows = store.list_recordings(&account.id, 500, None)?;
    let mut samples: Vec<Sample> = Vec::new();
    let mut total = 0f64;
    for r in rows {
        if total / 60.0 >= max_minutes {
            break;
        }
        let dir = recordings.join(&r.id);
        if !dir.join("session.json").exists() {
            continue;
        }
        match load_session(&dir) {
            Ok(pcm) if pcm.len() > 16_000 => {
                let secs = pcm.len() as f64 / 16_000.0;
                total += secs;
                samples.push(Sample {
                    id: r.id.clone(),
                    pcm,
                    secs,
                });
            }
            _ => continue,
        }
    }
    if samples.is_empty() {
        return Err("no usable recordings found".into());
    }
    eprintln!(
        "{} recordings, {:.1} minutes of real audio\n",
        samples.len(),
        total / 60.0
    );

    // Transcribe with every installed engine.
    let mut runs: Vec<EngineRun> = Vec::new();
    for id in [EngineId::ParakeetV3Int8, EngineId::WhisperLargeV3TurboQ5] {
        let mut engine = match AsrEngine::load(id, &models_dir) {
            Ok(e) => e,
            Err(e) => {
                eprintln!("skipping {}: {e}", id.as_str());
                continue;
            }
        };
        eprintln!("── {} ─────────────────────", id.as_str());
        let mut run = EngineRun {
            id,
            texts: BTreeMap::new(),
            audio_secs: 0.0,
            wall_secs: 0.0,
        };
        for (n, s) in samples.iter().enumerate() {
            let t0 = std::time::Instant::now();
            match engine.transcribe(&s.pcm, &[]) {
                Ok(res) => {
                    let wall = t0.elapsed().as_secs_f64();
                    run.audio_secs += s.secs;
                    run.wall_secs += wall;
                    run.texts.insert(s.id.clone(), res.text);
                    eprint!("\r  {}/{} ({:.0}s audio)", n + 1, samples.len(), run.audio_secs);
                }
                Err(e) => eprintln!("\n  {} failed: {e}", s.id),
            }
        }
        eprintln!(
            "\r  {} recordings · {:.1}x realtime          ",
            run.texts.len(),
            run.audio_secs / run.wall_secs.max(1e-9)
        );
        runs.push(run);
    }
    if runs.len() < 2 {
        return Err("need at least two installed engines to compare".into());
    }

    // ── 1. term scorecard ──────────────────────────────────────────────
    println!("\n══ TERM SCORECARD ══════════════════════════════════════════");
    println!("How often each engine produced the form you actually meant.\n");
    let mut totals: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    println!(
        "{:<24} {:>22} {:>22}",
        "term",
        runs[0].id.as_str(),
        runs[1].id.as_str()
    );
    for (heard_raw, meant_raw) in &corrections {
        let meant = meant_raw.to_lowercase();
        let heard = heard_raw.to_lowercase();
        let mut cells = Vec::new();
        for run in &runs {
            let (mut good, mut bad) = (0usize, 0usize);
            for t in run.texts.values() {
                let lower = t.to_lowercase();
                good += lower.matches(&meant).count();
                bad += lower.matches(&heard).count();
            }
            let e = totals.entry(run.id.as_str()).or_insert((0, 0));
            e.0 += good;
            e.1 += bad;
            cells.push(format!("{good} right / {bad} wrong"));
        }
        if cells.iter().any(|c| !c.starts_with("0 right / 0")) {
            println!("{:<24} {:>22} {:>22}", trunc(meant_raw, 23), cells[0], cells[1]);
        }
    }
    println!("\n{:<24} {:>22} {:>22}", "TOTAL", fmt_total(&totals, runs[0].id.as_str()), fmt_total(&totals, runs[1].id.as_str()));

    // ── 2. disagreement ────────────────────────────────────────────────
    println!("\n══ DISAGREEMENT ════════════════════════════════════════════");
    let mut worst: Vec<(f64, String)> = Vec::new();
    let (mut errs, mut words) = (0usize, 0usize);
    for s in &samples {
        if let (Some(a), Some(b)) = (runs[0].texts.get(&s.id), runs[1].texts.get(&s.id)) {
            let (w, e, n) = ov_asr::wer(a, b);
            errs += e;
            words += n;
            worst.push((w, s.id.clone()));
        }
    }
    println!(
        "engines differ on {:.1}% of words ({} of {})",
        100.0 * errs as f64 / words.max(1) as f64,
        errs,
        words
    );
    worst.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
    println!("\nmost-divergent recordings (judge these by ear if the scorecard is close):");
    for (w, id) in worst.iter().take(3) {
        println!("  {:.0}% — {}", w * 100.0, id);
    }

    // ── 3. speed ───────────────────────────────────────────────────────
    println!("\n══ SPEED ═══════════════════════════════════════════════════");
    for run in &runs {
        let rtf = run.audio_secs / run.wall_secs.max(1e-9);
        println!(
            "{:<28} {:>6.1}x realtime   ({:.0}s of audio in {:.0}s)",
            run.id.as_str(),
            rtf,
            run.audio_secs,
            run.wall_secs
        );
    }

    if let Some(out) = arg(&args, "--out") {
        let json = serde_json::json!({
            "recordings": samples.len(),
            "audio_minutes": total / 60.0,
            "engines": runs.iter().map(|r| serde_json::json!({
                "engine": r.id.as_str(),
                "realtime_factor": r.audio_secs / r.wall_secs.max(1e-9),
                "term_right": totals.get(r.id.as_str()).map(|t| t.0).unwrap_or(0),
                "term_wrong": totals.get(r.id.as_str()).map(|t| t.1).unwrap_or(0),
            })).collect::<Vec<_>>(),
            "disagreement_rate": errs as f64 / words.max(1) as f64,
        });
        std::fs::write(&out, serde_json::to_string_pretty(&json)?)?;
        println!("\nreport written to {out}");
    }
    Ok(())
}

fn fmt_total(totals: &BTreeMap<&str, (usize, usize)>, id: &str) -> String {
    totals
        .get(id)
        .map(|(g, b)| format!("{g} right / {b} wrong"))
        .unwrap_or_else(|| "—".into())
}

fn trunc(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        s.chars().take(n - 1).collect::<String>() + "…"
    }
}

/// Assemble a session's chunks exactly as the pipeline does.
fn load_session(dir: &Path) -> Result<Vec<i16>, Box<dyn std::error::Error>> {
    let manifest = ov_audio::Manifest::load(dir)?;
    let mut pcm = Vec::new();
    for chunk in &manifest.chunks {
        let (_, samples) = ov_audio::wav::read_samples(&dir.join(&chunk.file))?;
        pcm.extend(samples);
    }
    Ok(pcm)
}
