//! Record a benchmark fixture from the real microphone using the production
//! capture core (Recorder + CpalSource). Doubles as a live hardware test of
//! the capture path.
//!
//! Usage: ov_record_fixture --out <fixtures_dir> --name <fixture_name>
//! Reads the script in <fixtures_dir>/<name>.txt aloud; press Enter to stop.
//! Produces <fixtures_dir>/<name>.wav (16 kHz mono PCM16).

use std::io::BufRead;
use std::path::PathBuf;

use ov_audio::source::cpal_source::CpalSource;
use ov_audio::wav::{read_samples, WavChunkWriter};
use ov_audio::{AudioSource, Manifest, Recorder, RecorderConfig, RecorderEvent};

fn arg_value(args: &[String], flag: &str) -> Option<String> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let out = PathBuf::from(arg_value(&args, "--out").expect("--out <fixtures_dir> required"));
    let name = arg_value(&args, "--name").expect("--name <fixture_name> required");
    std::fs::create_dir_all(&out).expect("create fixtures dir");

    let script = out.join(format!("{name}.txt"));
    if script.exists() {
        println!("── read this aloud ──────────────────────────────");
        println!("{}", std::fs::read_to_string(&script).unwrap());
        println!("─────────────────────────────────────────────────");
    } else {
        println!("(no {name}.txt script found — free-form recording)");
    }

    let tmp = std::env::temp_dir().join(format!("ov-fixture-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&tmp).expect("create temp session dir");
    let config = RecorderConfig::new(tmp.clone(), "fixture".into());
    let factory: ov_audio::recorder::SourceFactory =
        Box::new(|| Ok(Box::new(CpalSource::default_input()?) as Box<dyn AudioSource>));
    let (recorder, events) = Recorder::start(config, factory).expect("start recorder");

    // Show levels so the user can see the mic is live.
    std::thread::spawn(move || {
        let mut n = 0u64;
        for ev in events.iter() {
            if let RecorderEvent::Level { rms } = ev {
                n += 1;
                if n % 10 == 0 {
                    let bars = "#".repeat(((rms * 300.0) as usize).min(40));
                    eprint!("\r[{bars:<40}]");
                }
            }
        }
    });

    println!("recording… press Enter to stop.");
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line).ok();

    let summary = recorder.stop().expect("stop recorder");
    eprintln!();
    println!(
        "captured {:.1}s in {} chunk(s), device ok",
        summary.duration_secs, summary.chunk_count
    );

    // Concatenate session chunks into a single fixture wav.
    let manifest = Manifest::load(&summary.session_dir).expect("manifest");
    let target = out.join(format!("{name}.wav"));
    let mut writer = WavChunkWriter::create(&target, 16_000).expect("create fixture wav");
    for chunk in &manifest.chunks {
        let (_, samples) = read_samples(&summary.session_dir.join(&chunk.file)).expect("chunk");
        writer.write_samples(&samples, u64::MAX).expect("write");
    }
    let total = writer.finalize().expect("finalize");
    let _ = std::fs::remove_dir_all(&tmp);
    println!(
        "wrote {} ({:.1}s)",
        target.display(),
        total as f64 / 16_000.0
    );
    if !script.exists() {
        println!("remember to create {} with the exact reference text", script.display());
    }
}
