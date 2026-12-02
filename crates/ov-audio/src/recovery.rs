//! Launch-time recovery: find sessions that never finalized (crash, kill,
//! power loss), repair their tail chunks, and report them so the app can
//! re-register them for transcription.
//!
//! Trust order: chunk files on disk > manifest chunk list > manifest status.
//! A manifest may be a whole chunk behind reality (we crash between a chunk
//! write and its manifest update), so recovery always re-scans the directory.

use std::fs;
use std::path::{Path, PathBuf};

use crate::manifest::{now_ms, Manifest, SessionStatus};
use crate::wav;
use crate::{Result, TARGET_SAMPLE_RATE};

#[derive(Debug, Clone)]
pub struct RecoveredSession {
    pub recording_id: String,
    pub session_dir: PathBuf,
    pub duration_secs: f64,
    pub chunk_count: usize,
    /// True if the tail chunk needed a header repair (hard crash signature).
    pub tail_repaired: bool,
}

/// Scan the recordings dir; repair and finalize every incomplete session.
/// Returns the sessions that were recovered (empty on a clean start).
/// `fallback_account` owns any recording whose manifest was lost — recordings
/// must never become invisible to account-scoped queries (DECISIONS #19).
pub fn recover_all(recordings_dir: &Path, fallback_account: &str) -> Result<Vec<RecoveredSession>> {
    let mut recovered = Vec::new();
    if !recordings_dir.exists() {
        return Ok(recovered);
    }
    for entry in fs::read_dir(recordings_dir)? {
        // Best-effort per session: one damaged directory must never block
        // recovery of every other recording.
        let Ok(entry) = entry else { continue };
        if !entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let session_dir = entry.path();
        if let Ok(Some(r)) = recover_session(&session_dir, fallback_account) {
            recovered.push(r);
        }
    }
    // Oldest first, so re-transcription queues in recording order.
    recovered.sort_by(|a, b| a.recording_id.cmp(&b.recording_id));
    Ok(recovered)
}

/// A session whose manifest says it finished cleanly.
#[derive(Debug, Clone)]
pub struct FinalizedSession {
    pub recording_id: String,
    pub session_dir: PathBuf,
    pub account_id: String,
    pub started_at_ms: u64,
    pub stopped_at_ms: Option<u64>,
    pub duration_secs: f64,
}

/// Every finalized session under `recordings_dir` that holds audio, oldest
/// first. Read-only: nothing on disk is touched. The app compares this list
/// with its database at launch, so a session that finished on disk but
/// never reached the database (a crash between the two) is still found.
pub fn finalized_sessions(recordings_dir: &Path) -> Vec<FinalizedSession> {
    let Ok(entries) = fs::read_dir(recordings_dir) else {
        return Vec::new();
    };
    let mut found: Vec<FinalizedSession> = entries
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .filter_map(|e| {
            let session_dir = e.path();
            let m = Manifest::load(&session_dir).ok()?;
            if m.status != SessionStatus::Finalized || m.total_samples() == 0 {
                return None;
            }
            Some(FinalizedSession {
                recording_id: e.file_name().to_string_lossy().into_owned(),
                session_dir,
                account_id: m.account_id.clone(),
                started_at_ms: m.started_at_ms,
                stopped_at_ms: m.stopped_at_ms,
                duration_secs: m.duration_secs(),
            })
        })
        .collect();
    found.sort_by(|a, b| a.recording_id.cmp(&b.recording_id));
    found
}

/// Recover one session directory. Returns None if it was already finalized,
/// or if a live writer still holds the session lock (never touch a recording
/// that is actively being written).
pub fn recover_session(
    session_dir: &Path,
    fallback_account: &str,
) -> Result<Option<RecoveredSession>> {
    // Load the manifest if it exists and is readable; otherwise rebuild it.
    // Finalized sessions are checked before locking so we don't litter them
    // with lock files (only a live writer can move a manifest off Finalized,
    // and live writers are excluded by the lock check right below).
    let manifest = match Manifest::load(session_dir) {
        Ok(m) => {
            if m.status == SessionStatus::Finalized {
                return Ok(None);
            }
            Some(m)
        }
        Err(_) => None, // corrupt/missing manifest: rebuild below
    };

    // Respect a live writer's exclusive lock. Holding the lock ourselves for
    // the duration of recovery also fences against concurrent recovery scans.
    let _lock_guard = match crate::writer::acquire_session_lock(session_dir) {
        Ok(guard) => guard,
        Err(crate::AudioError::State(_)) => return Ok(None), // writer alive
        Err(e) => return Err(e),
    };

    // Reality: the chunk files actually on disk, in order.
    let mut chunk_files: Vec<String> = fs::read_dir(session_dir)?
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("chunk-") && n.ends_with(".wav"))
        .collect();
    chunk_files.sort();

    if chunk_files.is_empty() {
        // Nothing was captured; drop the session dir — but only if it holds
        // nothing beyond session bookkeeping (never delete unknown files).
        remove_session_dir_if_bare(session_dir)?;
        return Ok(None);
    }

    let mut tail_repaired = false;
    let mut chunks = Vec::new();
    for name in &chunk_files {
        let path = session_dir.join(name);
        let samples = if wav::needs_repair(&path)? {
            tail_repaired = true;
            wav::repair_header(&path, TARGET_SAMPLE_RATE)?
        } else {
            let (_, s) = wav::read_samples(&path)?;
            s.len() as u64
        };
        chunks.push(crate::manifest::ChunkMeta {
            file: name.clone(),
            samples,
            finalized: true,
        });
    }
    // Drop a zero-sample tail chunk (created but never written).
    if let Some(last) = chunks.last() {
        if last.samples == 0 {
            fs::remove_file(session_dir.join(&chunks.pop().unwrap().file))?;
            if chunks.is_empty() {
                remove_session_dir_if_bare(session_dir)?;
                return Ok(None);
            }
        }
    }

    let recording_id = session_dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut m = manifest.unwrap_or_else(|| {
        Manifest::new(
            recording_id.clone(),
            fallback_account.to_string(),
            TARGET_SAMPLE_RATE,
            now_ms(),
        )
    });
    if m.account_id.is_empty() {
        m.account_id = fallback_account.to_string();
    }
    m.chunks = chunks;
    m.status = SessionStatus::Finalized;
    m.stopped_at_ms = Some(m.stopped_at_ms.unwrap_or_else(now_ms));
    m.store(session_dir)?;
    let _ = fs::remove_file(session_dir.join(crate::writer::LOCK_FILE));

    Ok(Some(RecoveredSession {
        recording_id,
        session_dir: session_dir.to_path_buf(),
        duration_secs: m.duration_secs(),
        chunk_count: m.chunks.len(),
        tail_repaired,
    }))
}

/// Delete a session dir only when it contains nothing but session
/// bookkeeping files. Anything unexpected means we leave the dir alone.
fn remove_session_dir_if_bare(session_dir: &Path) -> Result<()> {
    const KNOWN: [&str; 3] = ["session.json", "session.json.tmp", crate::writer::LOCK_FILE];
    for entry in fs::read_dir(session_dir)? {
        let name = entry?.file_name();
        if !KNOWN.iter().any(|k| name.to_string_lossy() == *k) {
            return Ok(()); // unknown content: refuse to delete
        }
    }
    fs::remove_dir_all(session_dir)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wav::WavChunkWriter;
    use crate::writer::SessionWriter;
    use crate::CHUNK_SECS;

    #[test]
    fn live_session_with_held_lock_is_skipped() {
        let dir = tempfile::tempdir().unwrap();
        // A writer is actively recording: lock held, manifest = Recording.
        let mut w = SessionWriter::create(dir.path(), "rec-live", "acc", CHUNK_SECS).unwrap();
        w.write(&vec![5i16; 16_000]).unwrap();
        // Recovery must not touch it while the writer is alive.
        let recovered = recover_all(dir.path(), "fallback-acc").unwrap();
        assert!(recovered.is_empty(), "live session must be skipped");
        let m = Manifest::load(&dir.path().join("rec-live")).unwrap();
        assert_eq!(m.status, SessionStatus::Recording, "must stay untouched");
        // Once the writer finishes, there is nothing to recover either.
        w.finish().unwrap();
        assert!(recover_all(dir.path(), "fallback-acc").unwrap().is_empty());
    }

    #[test]
    fn finalized_sessions_lists_only_finished_sessions_with_audio() {
        let dir = tempfile::tempdir().unwrap();
        // Finished, with audio.
        let done = dir.path().join("rec-done");
        fs::create_dir_all(&done).unwrap();
        let mut w = wav::WavChunkWriter::create(&done.join("chunk-00000.wav"), TARGET_SAMPLE_RATE).unwrap();
        w.write_samples(&vec![1i16; 16_000], u64::MAX).unwrap();
        w.finalize().unwrap();
        let mut m = Manifest::new("rec-done".into(), "acc".into(), TARGET_SAMPLE_RATE, 1_000);
        m.chunks.push(crate::manifest::ChunkMeta { file: "chunk-00000.wav".into(), samples: 16_000, finalized: true });
        m.status = SessionStatus::Finalized;
        m.stopped_at_ms = Some(2_000);
        m.store(&done).unwrap();
        // Still recording.
        let live = dir.path().join("rec-live");
        fs::create_dir_all(&live).unwrap();
        Manifest::new("rec-live".into(), "acc".into(), TARGET_SAMPLE_RATE, 1_000).store(&live).unwrap();
        // Finished but empty.
        let empty = dir.path().join("rec-empty");
        fs::create_dir_all(&empty).unwrap();
        let mut e = Manifest::new("rec-empty".into(), "acc".into(), TARGET_SAMPLE_RATE, 1_000);
        e.status = SessionStatus::Finalized;
        e.store(&empty).unwrap();

        let found = finalized_sessions(dir.path());
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].recording_id, "rec-done");
        assert_eq!(found[0].account_id, "acc");
        assert!((found[0].duration_secs - 1.0).abs() < 1e-9);
        assert!(finalized_sessions(&dir.path().join("missing")).is_empty());
    }

    #[test]
    fn finalized_sessions_are_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = SessionWriter::create(dir.path(), "rec-a", "acc", CHUNK_SECS).unwrap();
        w.write(&vec![5i16; 16_000]).unwrap();
        w.finish().unwrap();
        let recovered = recover_all(dir.path(), "fallback-acc").unwrap();
        assert!(recovered.is_empty());
    }

    #[test]
    fn crashed_session_with_unfinalized_tail_recovers() {
        let dir = tempfile::tempdir().unwrap();
        let session = dir.path().join("rec-b");
        fs::create_dir_all(&session).unwrap();
        // Finalized first chunk + unfinalized tail, no finalized manifest —
        // exactly what a kill mid-recording leaves behind.
        let mut c1 = WavChunkWriter::create(&session.join("chunk-000001.wav"), 16_000).unwrap();
        c1.write_samples(&vec![3i16; 160_000], u64::MAX).unwrap();
        c1.finalize().unwrap();
        let mut c2 = WavChunkWriter::create(&session.join("chunk-000002.wav"), 16_000).unwrap();
        c2.write_samples(&vec![4i16; 48_000], u64::MAX).unwrap();
        drop(c2); // crash: never finalized
        let m = Manifest::new("rec-b".into(), "acc".into(), 16_000, 1);
        m.store(&session).unwrap();

        let recovered = recover_all(dir.path(), "fallback-acc").unwrap();
        assert_eq!(recovered.len(), 1);
        let r = &recovered[0];
        assert!(r.tail_repaired);
        assert_eq!(r.chunk_count, 2);
        assert!((r.duration_secs - 13.0).abs() < 0.01, "10s + 3s of audio");
        // Session is now finalized and idempotent: second scan finds nothing.
        assert!(recover_all(dir.path(), "fallback-acc").unwrap().is_empty());
    }

    #[test]
    fn empty_session_dir_is_cleaned_up() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("rec-c")).unwrap();
        let recovered = recover_all(dir.path(), "fallback-acc").unwrap();
        assert!(recovered.is_empty());
        assert!(!dir.path().join("rec-c").exists());
    }

    #[test]
    fn corrupt_manifest_is_rebuilt_from_chunks() {
        let dir = tempfile::tempdir().unwrap();
        let session = dir.path().join("rec-d");
        fs::create_dir_all(&session).unwrap();
        let mut c1 = WavChunkWriter::create(&session.join("chunk-000001.wav"), 16_000).unwrap();
        c1.write_samples(&vec![9i16; 32_000], u64::MAX).unwrap();
        c1.finalize().unwrap();
        fs::write(session.join("session.json"), b"{not json").unwrap();
        let recovered = recover_all(dir.path(), "fallback-acc").unwrap();
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0].chunk_count, 1);
        let m = Manifest::load(&session).unwrap();
        assert_eq!(m.status, SessionStatus::Finalized);
        assert_eq!(m.total_samples(), 32_000);
        // Rebuilt manifests must belong to the fallback account, never to
        // an empty id invisible to account-scoped queries (DECISIONS #19).
        assert_eq!(m.account_id, "fallback-acc");
    }
}
