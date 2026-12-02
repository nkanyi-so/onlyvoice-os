//! OnlyVoice ASR layer.
//!
//! On-device transcription behind one interface (DECISIONS #6): Whisper
//! large-v3-turbo (whisper.cpp/Metal) and Parakeet TDT 0.6B v3 (ONNX), both
//! swappable; the shipped default is chosen by the own-voice WER benchmark
//! (`ov-bench`), not by leaderboard folklore.
//!
//! Network policy (DECISIONS #3/#9): transcription itself NEVER touches the
//! network. The only networked code in this crate — and in the whole
//! workspace — is [`models::download`], invoked explicitly, verifying a
//! pinned SHA-256 for every file before it is trusted.

pub mod disfluency;
pub mod engine;
pub mod gate;
pub mod models;
pub mod vocab;
pub mod wer;

pub use disfluency::strip_disfluencies;
pub use engine::{AsrEngine, AsrResult, AsrSegment, EngineId};
pub use gate::{analyze_audio, gate, AudioStats, GateFlag};
pub use models::{download, is_installed, ModelFile, ModelSpec, MODELS};
pub use vocab::{apply_corrections, is_auto_applicable, mine_corrections, MinedRule};
pub use wer::wer;

/// Read a 16 kHz mono PCM16 WAV (walks RIFF chunks to find `data`).
pub fn wav_read(path: &std::path::Path) -> Result<(u32, Vec<i16>)> {
    let bytes = std::fs::read(path)?;
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(AsrError::Engine(format!("{}: not a WAV file", path.display())));
    }
    let rate = u32::from_le_bytes([bytes[24], bytes[25], bytes[26], bytes[27]]);
    let mut off = 12usize;
    while off + 8 <= bytes.len() {
        let id = &bytes[off..off + 4];
        let size = u32::from_le_bytes([bytes[off + 4], bytes[off + 5], bytes[off + 6], bytes[off + 7]])
            as usize;
        if id == b"data" {
            let start = off + 8;
            let end = (start + size).min(bytes.len());
            return Ok((
                rate,
                bytes[start..end]
                    .chunks_exact(2)
                    .map(|b| i16::from_le_bytes([b[0], b[1]]))
                    .collect(),
            ));
        }
        off += 8 + size + (size % 2);
    }
    Err(AsrError::Engine(format!("{}: no data chunk", path.display())))
}

#[derive(thiserror::Error, Debug)]
pub enum AsrError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("engine error: {0}")]
    Engine(String),
    #[error("model not installed: {0} (run the model download first)")]
    NotInstalled(String),
    #[error("download failed: {0}")]
    Download(String),
    #[error("checksum mismatch for {file}: expected {expected}, got {actual}")]
    Checksum {
        file: String,
        expected: String,
        actual: String,
    },
}

pub type Result<T> = std::result::Result<T, AsrError>;
