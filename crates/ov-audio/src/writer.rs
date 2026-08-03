//! Chunked session writer: 16 kHz mono i16 in, durable chunk files out.
//!
//! Rotation every `chunk_secs` (default [`crate::CHUNK_SECS`]); each finalized
//! chunk is `sync_all`'d and recorded in the manifest before the next starts.
//! Mid-chunk data is `sync_data`'d every [`crate::SYNC_INTERVAL_SECS`].
//! Loss bounds: on a process kill, ~0 (page cache survives the process); on
//! power loss, at most the unfinalized tail chunk (≤ `chunk_secs` seconds),
//! which is exactly VERIFY.md's bound.
//!
//! Each live session holds an exclusive `flock` on `session.lock`; recovery
//! skips sessions whose lock is held, so a second app instance can never
//! finalize (and truncate) a recording that is still being written. The lock
//! dies with the process, so crashed sessions recover normally.

use std::fs::{File, OpenOptions};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};

use crate::manifest::{now_ms, sync_dir, ChunkMeta, Manifest, SessionStatus};
use crate::wav::WavChunkWriter;
use crate::{AudioError, Result, SYNC_INTERVAL_SECS, TARGET_SAMPLE_RATE};

pub const LOCK_FILE: &str = "session.lock";

pub struct SessionWriter {
    session_dir: PathBuf,
    manifest: Manifest,
    current: Option<WavChunkWriter>,
    chunk_index: u32,
    samples_in_chunk: u64,
    chunk_samples: u64,
    sync_every: u64,
    /// Held for the writer's lifetime; releases automatically on process death.
    _lock: File,
}

/// Take the exclusive session lock (non-blocking). Fails if another live
/// process holds it.
pub fn acquire_session_lock(session_dir: &Path) -> Result<File> {
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(session_dir.join(LOCK_FILE))?;
    let rc = unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc != 0 {
        return Err(AudioError::State(
            "session is locked by a live writer".into(),
        ));
    }
    Ok(lock)
}

impl SessionWriter {
    /// Create the session directory + initial manifest, durably.
    pub fn create(
        recordings_dir: &Path,
        recording_id: &str,
        account_id: &str,
        chunk_secs: u32,
    ) -> Result<Self> {
        let session_dir = recordings_dir.join(recording_id);
        std::fs::create_dir_all(&session_dir)?;
        sync_dir(recordings_dir)?;
        let lock = acquire_session_lock(&session_dir)?;
        let manifest = Manifest::new(
            recording_id.to_string(),
            account_id.to_string(),
            TARGET_SAMPLE_RATE,
            now_ms(),
        );
        manifest.store(&session_dir)?;
        Ok(Self {
            session_dir,
            manifest,
            current: None,
            chunk_index: 0,
            samples_in_chunk: 0,
            chunk_samples: (TARGET_SAMPLE_RATE as u64) * chunk_secs as u64,
            sync_every: (TARGET_SAMPLE_RATE as f32 * SYNC_INTERVAL_SECS) as u64,
            _lock: lock,
        })
    }

    pub fn session_dir(&self) -> &Path {
        &self.session_dir
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    fn chunk_name(index: u32) -> String {
        format!("chunk-{index:06}.wav")
    }

    /// Append samples, rotating chunks as needed. Returns indexes of chunks
    /// finalized during this call (usually empty or one).
    pub fn write(&mut self, mut samples: &[i16]) -> Result<Vec<u32>> {
        let mut finalized = Vec::new();
        while !samples.is_empty() {
            if self.current.is_none() {
                self.chunk_index += 1;
                let path = self.session_dir.join(Self::chunk_name(self.chunk_index));
                self.current = Some(WavChunkWriter::create(&path, TARGET_SAMPLE_RATE)?);
                self.samples_in_chunk = 0;
                // Manifest gains the chunk row up front (finalized: false) so
                // recovery knows a partial chunk may exist.
                self.manifest.chunks.push(ChunkMeta {
                    file: Self::chunk_name(self.chunk_index),
                    samples: 0,
                    finalized: false,
                });
                self.manifest.store(&self.session_dir)?;
            }
            let room = (self.chunk_samples - self.samples_in_chunk) as usize;
            let take = room.min(samples.len());
            let w = self.current.as_mut().unwrap();
            w.write_samples(&samples[..take], self.sync_every)?;
            self.samples_in_chunk += take as u64;
            samples = &samples[take..];
            if self.samples_in_chunk >= self.chunk_samples {
                self.rotate()?;
                finalized.push(self.chunk_index);
            }
        }
        Ok(finalized)
    }

    fn rotate(&mut self) -> Result<()> {
        if let Some(w) = self.current.take() {
            let samples = w.finalize()?;
            if let Some(meta) = self.manifest.chunks.last_mut() {
                meta.samples = samples;
                meta.finalized = true;
            }
            self.manifest.store(&self.session_dir)?;
        }
        Ok(())
    }

    /// Finish the session: finalize the tail chunk, mark manifest Finalized.
    pub fn finish(mut self) -> Result<Manifest> {
        self.rotate()?;
        // Drop a zero-sample trailing chunk row if rotation never wrote one.
        if let Some(last) = self.manifest.chunks.last() {
            if last.samples == 0 && !last.finalized {
                self.manifest.chunks.pop();
            }
        }
        self.manifest.status = SessionStatus::Finalized;
        self.manifest.stopped_at_ms = Some(now_ms());
        self.manifest.store(&self.session_dir)?;
        // Best-effort tidy-up; the flock itself dies with `self._lock`.
        let _ = std::fs::remove_file(self.session_dir.join(LOCK_FILE));
        Ok(self.manifest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{wav, CHUNK_SECS};

    #[test]
    fn rotates_at_chunk_boundary_and_finalizes() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = SessionWriter::create(dir.path(), "rec-1", "acc-1", CHUNK_SECS).unwrap();
        // 25 s of audio → chunks of 10s + 10s + 5s tail.
        let batch = vec![100i16; TARGET_SAMPLE_RATE as usize]; // 1 s
        for _ in 0..25 {
            w.write(&batch).unwrap();
        }
        let manifest = w.finish().unwrap();
        assert_eq!(manifest.status, SessionStatus::Finalized);
        assert_eq!(manifest.chunks.len(), 3);
        assert!(manifest.chunks.iter().all(|c| c.finalized));
        assert_eq!(
            manifest.total_samples(),
            25 * TARGET_SAMPLE_RATE as u64
        );
        // Every chunk file is a valid, readable WAV.
        for c in &manifest.chunks {
            let (rate, samples) = wav::read_samples(&dir.path().join("rec-1").join(&c.file)).unwrap();
            assert_eq!(rate, TARGET_SAMPLE_RATE);
            assert_eq!(samples.len() as u64, c.samples);
        }
    }

    #[test]
    fn exact_multiple_leaves_no_empty_tail_chunk() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = SessionWriter::create(dir.path(), "rec-2", "acc-1", CHUNK_SECS).unwrap();
        let batch = vec![7i16; (TARGET_SAMPLE_RATE * CHUNK_SECS) as usize]; // exactly 1 chunk
        w.write(&batch).unwrap();
        let manifest = w.finish().unwrap();
        assert_eq!(manifest.chunks.len(), 1);
        assert!(manifest.chunks[0].finalized);
    }
}
