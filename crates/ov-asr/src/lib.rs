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

pub mod engine;
pub mod gate;
pub mod models;
pub mod wer;

pub use engine::{AsrEngine, AsrResult, AsrSegment, EngineId};
pub use gate::{analyze_audio, gate, AudioStats, GateFlag};
pub use models::{download, is_installed, ModelFile, ModelSpec, MODELS};
pub use wer::wer;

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
