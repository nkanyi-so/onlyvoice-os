//! The one piece of OnlyVoice that reaches the internet: fetching the speech
//! models, on an explicit command (`ov_bench --download`).
//!
//! It lives here, in the tools crate, and not in `ov-asr`, so that the
//! capture and transcription crates have no network library in their
//! dependency tree at all. `tests/no_network_in_capture_path.rs` in the app
//! crate fails if that ever changes.

use std::io::{Read, Write};
use std::path::Path;

use ov_asr::models::verify_file;
use ov_asr::{ModelFile, ModelSpec};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Download every missing file of a model, verifying its pinned SHA-256.
/// `progress` receives (file_name, downloaded_bytes, total_bytes).
pub fn download(
    spec: &ModelSpec,
    models_dir: &Path,
    mut progress: impl FnMut(&str, u64, u64),
) -> Result<()> {
    let dir = spec.dir(models_dir);
    std::fs::create_dir_all(&dir)?;
    for file in spec.files {
        let target = dir.join(file.name);
        if target.metadata().map(|m| m.len() == file.bytes).unwrap_or(false) {
            continue; // already present and sized right
        }
        download_one(file, &target, &mut progress)?;
    }
    Ok(())
}

fn download_one(
    file: &ModelFile,
    target: &Path,
    progress: &mut impl FnMut(&str, u64, u64),
) -> Result<()> {
    let partial = target.with_extension("partial");
    // https_only: a redirect must never downgrade to plaintext (DECISIONS #9;
    // the SHA-256 pin already guarantees integrity, this guards privacy too).
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .https_only(true)
        .build()
        .into();
    let mut resp = agent
        .get(file.url)
        .call()
        .map_err(|e| format!("download failed: {}: {e}", file.name))?;
    let mut reader = resp.body_mut().as_reader();
    let mut out = std::fs::File::create(&partial)?;
    let mut buf = vec![0u8; 1024 * 1024];
    let mut downloaded: u64 = 0;
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("download failed: {}: {e}", file.name))?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n])?;
        downloaded += n as u64;
        progress(file.name, downloaded, file.bytes);
    }
    out.sync_all()?;
    drop(out);
    // Checked before the file gets its real name: a tampered or truncated
    // download never becomes an installed model.
    if let Err(e) = verify_file(&partial, file.sha256) {
        let _ = std::fs::remove_file(&partial);
        return Err(e.into());
    }
    std::fs::rename(&partial, target)?;
    Ok(())
}
