//! The per-session manifest: `session.json`, atomically replaced on every
//! state change (tmp file → fsync → rename → fsync dir). If the process dies
//! between chunk writes and manifest updates, recovery trusts the chunk files
//! on disk over the manifest chunk list — files are canonical, the manifest
//! is an index.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{AudioError, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    Recording,
    Finalized,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChunkMeta {
    pub file: String,
    pub samples: u64,
    pub finalized: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub version: u32,
    pub recording_id: String,
    pub account_id: String,
    pub started_at_ms: u64,
    pub sample_rate: u32,
    pub channels: u16,
    pub status: SessionStatus,
    pub chunks: Vec<ChunkMeta>,
    pub stopped_at_ms: Option<u64>,
}

impl Manifest {
    pub fn new(recording_id: String, account_id: String, sample_rate: u32, now_ms: u64) -> Self {
        Self {
            version: 1,
            recording_id,
            account_id,
            started_at_ms: now_ms,
            sample_rate,
            channels: 1,
            status: SessionStatus::Recording,
            chunks: Vec::new(),
            stopped_at_ms: None,
        }
    }

    pub fn path(session_dir: &Path) -> PathBuf {
        session_dir.join("session.json")
    }

    pub fn load(session_dir: &Path) -> Result<Self> {
        let raw = fs::read_to_string(Self::path(session_dir))?;
        serde_json::from_str(&raw).map_err(|e| AudioError::Manifest(e.to_string()))
    }

    /// Atomic durable write: tmp → fsync → rename → fsync(dir).
    pub fn store(&self, session_dir: &Path) -> Result<()> {
        let tmp = session_dir.join("session.json.tmp");
        let json =
            serde_json::to_vec_pretty(self).map_err(|e| AudioError::Manifest(e.to_string()))?;
        {
            let mut f = OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(&tmp)?;
            f.write_all(&json)?;
            f.sync_all()?;
        }
        fs::rename(&tmp, Self::path(session_dir))?;
        sync_dir(session_dir)?;
        Ok(())
    }

    pub fn total_samples(&self) -> u64 {
        self.chunks.iter().map(|c| c.samples).sum()
    }

    pub fn duration_secs(&self) -> f64 {
        self.total_samples() as f64 / self.sample_rate as f64
    }
}

/// fsync a directory so renames/creates within it are durable.
pub fn sync_dir(dir: &Path) -> Result<()> {
    let f = File::open(dir)?;
    f.sync_all()?;
    Ok(())
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_load_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = Manifest::new("rec1".into(), "acc1".into(), 16_000, 42);
        m.chunks.push(ChunkMeta {
            file: "chunk-000001.wav".into(),
            samples: 160_000,
            finalized: true,
        });
        m.store(dir.path()).unwrap();
        let loaded = Manifest::load(dir.path()).unwrap();
        assert_eq!(loaded.recording_id, "rec1");
        assert_eq!(loaded.total_samples(), 160_000);
        assert_eq!(loaded.status, SessionStatus::Recording);
        assert!((loaded.duration_secs() - 10.0).abs() < f64::EPSILON);
    }

    #[test]
    fn store_leaves_no_tmp_file() {
        let dir = tempfile::tempdir().unwrap();
        let m = Manifest::new("rec1".into(), "acc1".into(), 16_000, 42);
        m.store(dir.path()).unwrap();
        assert!(!dir.path().join("session.json.tmp").exists());
    }
}
