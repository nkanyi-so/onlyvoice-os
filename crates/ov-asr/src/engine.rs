//! The unified engine wrapper: load by id, feed 16 kHz mono PCM16, get text +
//! segments + gate flags. Whisper receives the personal dictionary as an
//! initial prompt (biasing); Parakeet has no biasing hook — dictionary
//! handling for it happens downstream in the polish layer.

use std::path::Path;

use transcribe_rs::onnx::parakeet::ParakeetModel;
use transcribe_rs::onnx::Quantization;
use transcribe_rs::transcriber::{EnergyAdaptiveChunked, EnergyAdaptiveConfig, Transcriber};
use transcribe_rs::whisper_cpp::{WhisperEngine, WhisperInferenceParams};
use transcribe_rs::{SpeechModel, TranscribeOptions};

use crate::gate::{analyze_audio, gate, GateFlag};
use crate::models::{is_installed, PARAKEET_V3_INT8, WHISPER_LARGE_V3_TURBO_Q5};
use crate::{AsrError, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineId {
    WhisperLargeV3TurboQ5,
    ParakeetV3Int8,
}

impl EngineId {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::WhisperLargeV3TurboQ5 => WHISPER_LARGE_V3_TURBO_Q5.id,
            Self::ParakeetV3Int8 => PARAKEET_V3_INT8.id,
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            _ if s == WHISPER_LARGE_V3_TURBO_Q5.id => Some(Self::WhisperLargeV3TurboQ5),
            _ if s == PARAKEET_V3_INT8.id => Some(Self::ParakeetV3Int8),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct AsrSegment {
    pub start_s: f32,
    pub end_s: f32,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct AsrResult {
    pub engine: &'static str,
    pub text: String,
    pub segments: Vec<AsrSegment>,
    /// Confidence-gate findings (DECISIONS #11). Empty = nothing suspicious.
    pub flags: Vec<GateFlag>,
    pub audio_secs: f32,
    pub wall_ms: u64,
}

enum Inner {
    Whisper(WhisperEngine),
    Parakeet(ParakeetModel),
}

pub struct AsrEngine {
    id: EngineId,
    inner: Inner,
}

impl AsrEngine {
    /// Load an installed engine from the models directory.
    pub fn load(id: EngineId, models_dir: &Path) -> Result<Self> {
        let inner = match id {
            EngineId::WhisperLargeV3TurboQ5 => {
                let spec = &WHISPER_LARGE_V3_TURBO_Q5;
                if !is_installed(spec, models_dir) {
                    return Err(AsrError::NotInstalled(spec.id.into()));
                }
                let path = spec.dir(models_dir).join(spec.files[0].name);
                Inner::Whisper(
                    WhisperEngine::load(&path).map_err(|e| AsrError::Engine(e.to_string()))?,
                )
            }
            EngineId::ParakeetV3Int8 => {
                let spec = &PARAKEET_V3_INT8;
                if !is_installed(spec, models_dir) {
                    return Err(AsrError::NotInstalled(spec.id.into()));
                }
                Inner::Parakeet(
                    ParakeetModel::load(&spec.dir(models_dir), &Quantization::Int8)
                        .map_err(|e| AsrError::Engine(e.to_string()))?,
                )
            }
        };
        Ok(Self { id, inner })
    }

    pub fn id(&self) -> EngineId {
        self.id
    }

    /// The Parakeet ONNX export's relative-position table caps a single pass
    /// at ≈400s of audio (5000 frames × 80ms); beyond it, inference fails
    /// with a broadcast error. Long audio is chunked at natural pauses well
    /// under that ceiling. Whisper needs none of this — whisper.cpp windows
    /// internally for arbitrary lengths.
    const PARAKEET_MAX_SINGLE_PASS_SECS: f32 = 300.0;
    const CHUNK_TARGET_SECS: f32 = 240.0;
    const CHUNK_SEARCH_SECS: f32 = 15.0;

    /// Transcribe 16 kHz mono PCM16. `dictionary` biases Whisper via the
    /// initial prompt; ignored by Parakeet.
    pub fn transcribe(&mut self, pcm: &[i16], dictionary: &[String]) -> Result<AsrResult> {
        self.transcribe_with_max_pass(pcm, dictionary, Self::PARAKEET_MAX_SINGLE_PASS_SECS)
    }

    /// Test seam: same as [`transcribe`] with an injectable single-pass cap
    /// so chunking is exercisable on short fixtures.
    #[doc(hidden)]
    pub fn transcribe_with_max_pass(
        &mut self,
        pcm: &[i16],
        dictionary: &[String],
        max_single_pass_secs: f32,
    ) -> Result<AsrResult> {
        let samples: Vec<f32> = pcm.iter().map(|&s| s as f32 / 32768.0).collect();
        let audio_secs = samples.len() as f32 / 16_000.0;
        let started = std::time::Instant::now();

        let needs_chunking =
            matches!(self.inner, Inner::Parakeet(_)) && audio_secs > max_single_pass_secs;

        let result = if needs_chunking {
            let Inner::Parakeet(model) = &mut self.inner else {
                unreachable!("needs_chunking implies Parakeet");
            };
            let target = Self::CHUNK_TARGET_SECS.min(max_single_pass_secs * 0.8);
            let search = Self::CHUNK_SEARCH_SECS.min(target * 0.1);
            let mut chunker = EnergyAdaptiveChunked::new(
                EnergyAdaptiveConfig {
                    target_chunk_secs: target,
                    search_window_secs: search,
                    // 0.0 disables per-chunk lead-in padding entirely (the
                    // library overrides Parakeet's 250ms default for chunked
                    // paths); validated empirically — chunked output is
                    // word-identical to single-pass on the regression test.
                    padding_secs: 0.0,
                    // 0.0: NEVER skip the trailing remainder — the last second
                    // of a memo is often the ask. Sub-100ms remainders go to
                    // the model unpadded; probed safe on the real engine.
                    min_chunk_secs: 0.0,
                    ..Default::default()
                },
                TranscribeOptions {
                    language: Some("en".to_string()),
                    ..Default::default()
                },
            );
            chunker
                .transcribe(model as &mut dyn SpeechModel, &samples)
                .map_err(|e| AsrError::Engine(e.to_string()))?
        } else {
            match &mut self.inner {
            Inner::Whisper(engine) => {
                let params = WhisperInferenceParams {
                    language: Some("en".to_string()),
                    initial_prompt: if dictionary.is_empty() {
                        None
                    } else {
                        // Whisper treats the prompt as preceding context; a
                        // plain glossary biases proper-noun spelling.
                        Some(format!("Glossary: {}.", dictionary.join(", ")))
                    },
                    ..Default::default()
                };
                engine
                    .transcribe_with(&samples, &params)
                    .map_err(|e| AsrError::Engine(e.to_string()))?
            }
            Inner::Parakeet(model) => {
                let options = TranscribeOptions {
                    language: Some("en".to_string()),
                    ..Default::default()
                };
                model
                    .transcribe(&samples, &options)
                    .map_err(|e| AsrError::Engine(e.to_string()))?
            }
            }
        };

        let wall_ms = started.elapsed().as_millis() as u64;
        let stats = analyze_audio(pcm, 16_000);
        let flags = gate(&result.text, &stats);
        Ok(AsrResult {
            engine: self.id.as_str(),
            text: result.text.trim().to_string(),
            segments: result
                .segments
                .unwrap_or_default()
                .into_iter()
                .map(|s| AsrSegment {
                    start_s: s.start,
                    end_s: s.end,
                    text: s.text,
                })
                .collect(),
            flags,
            audio_secs,
            wall_ms,
        })
    }
}
