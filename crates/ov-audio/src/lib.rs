//! OnlyVoice capture core.
//!
//! Invariant this crate exists to uphold (DECISIONS.md #5): recorded audio is
//! never lost. Audio streams to fsync'd WAV chunks *while recording*; a crash
//! at any point loses at most the samples not yet flushed (bounded by
//! `SYNC_INTERVAL_SECS`, well under one chunk). Everything else — transcription,
//! polish, UI — is downstream of files that already exist.
//!
//! Layout on disk, per recording session:
//! ```text
//! <recordings_dir>/<recording_id>/
//!   session.json        # manifest, atomically replaced on every state change
//!   chunk-000001.wav    # ~10s of 16kHz mono PCM16, finalized + fsync'd
//!   chunk-000002.wav
//!   ...
//! ```
//! A session whose manifest status is not `Finalized` is recoverable: the last
//! chunk's WAV header is repaired from the file length and the session is
//! re-registered for transcription.

pub mod manifest;
pub mod preflight;
pub mod recorder;
pub mod recovery;
pub mod resample;
pub mod source;
pub mod wav;
pub mod writer;

pub use manifest::{ChunkMeta, Manifest, SessionStatus};
pub use preflight::{check_free_space, DiskStatus};
pub use recorder::{Recorder, RecorderConfig, RecorderEvent, SessionSummary};
pub use recovery::{finalized_sessions, recover_all, FinalizedSession, RecoveredSession};
pub use source::{AudioSource, SourceBatch, SourceEvent, SyntheticSource};

/// Sample rate everything downstream (ASR) consumes.
pub const TARGET_SAMPLE_RATE: u32 = 16_000;
/// Chunk rotation interval in seconds.
pub const CHUNK_SECS: u32 = 10;
/// Data is fdatasync'd at least this often, bounding worst-case loss.
pub const SYNC_INTERVAL_SECS: f32 = 2.0;

#[derive(thiserror::Error, Debug)]
pub enum AudioError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("audio device error: {0}")]
    Device(String),
    #[error("insufficient disk space: {free} bytes free, {required} required")]
    DiskFull { free: u64, required: u64 },
    #[error("manifest error: {0}")]
    Manifest(String),
    #[error("recorder is not in a state that allows this operation: {0}")]
    State(String),
}

pub type Result<T> = std::result::Result<T, AudioError>;
