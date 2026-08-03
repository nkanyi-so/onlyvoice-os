//! Streaming resampler: device-native rate → 16 kHz mono, f32 → i16.
//!
//! Uses rubato's sinc resampler in streaming mode with an internal carry
//! buffer, so arbitrary-sized input batches work. When the source rate is
//! already 16 kHz it passes through untouched.

use rubato::{Resampler, SincFixedIn, SincInterpolationParameters, SincInterpolationType, WindowFunction};

use crate::{AudioError, Result, TARGET_SAMPLE_RATE};

pub struct StreamResampler {
    inner: Option<SincFixedIn<f32>>,
    input_rate: u32,
    carry: Vec<f32>,
    chunk_in: usize,
}

impl StreamResampler {
    pub fn new(input_rate: u32) -> Result<Self> {
        if input_rate == TARGET_SAMPLE_RATE {
            return Ok(Self {
                inner: None,
                input_rate,
                carry: Vec::new(),
                chunk_in: 0,
            });
        }
        let chunk_in = (input_rate / 50).max(64) as usize; // ~20 ms blocks
        let params = SincInterpolationParameters {
            sinc_len: 128,
            f_cutoff: 0.95,
            interpolation: SincInterpolationType::Linear,
            oversampling_factor: 128,
            window: WindowFunction::BlackmanHarris2,
        };
        let inner = SincFixedIn::<f32>::new(
            TARGET_SAMPLE_RATE as f64 / input_rate as f64,
            1.0,
            params,
            chunk_in,
            1,
        )
        .map_err(|e| AudioError::Device(format!("resampler init: {e}")))?;
        Ok(Self {
            inner: Some(inner),
            input_rate,
            carry: Vec::new(),
            chunk_in,
        })
    }

    pub fn input_rate(&self) -> u32 {
        self.input_rate
    }

    /// Feed a batch, get out whatever full blocks are ready, as i16 PCM.
    pub fn process(&mut self, input: &[f32]) -> Result<Vec<i16>> {
        let Some(inner) = self.inner.as_mut() else {
            return Ok(input.iter().map(|&s| to_i16(s)).collect());
        };
        self.carry.extend_from_slice(input);
        let mut out = Vec::new();
        while self.carry.len() >= self.chunk_in {
            let block: Vec<f32> = self.carry.drain(..self.chunk_in).collect();
            let res = inner
                .process(&[block], None)
                .map_err(|e| AudioError::Device(format!("resample: {e}")))?;
            out.extend(res[0].iter().map(|&s| to_i16(s)));
        }
        Ok(out)
    }

    /// Flush remaining carried samples (pad with silence to a full block).
    pub fn flush(&mut self) -> Result<Vec<i16>> {
        if self.inner.is_none() || self.carry.is_empty() {
            return Ok(Vec::new());
        }
        let mut last = std::mem::take(&mut self.carry);
        let keep = last.len(); // real (non-padding) input samples
        last.resize(self.chunk_in, 0.0);
        let inner = self.inner.as_mut().unwrap();
        let res = inner
            .process(&[last], None)
            .map_err(|e| AudioError::Device(format!("resample flush: {e}")))?;
        // Keep only the output that corresponds to real input.
        let ratio = TARGET_SAMPLE_RATE as f64 / self.input_rate as f64;
        let real_out = (keep as f64 * ratio).round() as usize;
        Ok(res[0]
            .iter()
            .take(real_out.min(res[0].len()))
            .map(|&s| to_i16(s))
            .collect())
    }
}

fn to_i16(s: f32) -> i16 {
    (s.clamp(-1.0, 1.0) * 32767.0) as i16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passthrough_at_target_rate() {
        let mut r = StreamResampler::new(16_000).unwrap();
        let out = r.process(&[0.5, -0.5, 0.0]).unwrap();
        assert_eq!(out.len(), 3);
        assert_eq!(out[0], 16383);
    }

    #[test]
    fn downsamples_48k_to_16k_ratio() {
        let mut r = StreamResampler::new(48_000).unwrap();
        let secs = 2.0f32;
        let n = (48_000f32 * secs) as usize;
        let input: Vec<f32> = (0..n)
            .map(|i| (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 48_000.0).sin() * 0.5)
            .collect();
        let mut out = Vec::new();
        // Feed in awkward batch sizes to exercise the carry buffer.
        for chunk in input.chunks(777) {
            out.extend(r.process(chunk).unwrap());
        }
        out.extend(r.flush().unwrap());
        let expected = (16_000f32 * secs) as usize;
        let tolerance = 16_000 / 10; // resampler latency/edge effects
        assert!(
            (out.len() as i64 - expected as i64).unsigned_abs() < tolerance as u64,
            "expected ~{expected} samples, got {}",
            out.len()
        );
        // Signal survived: non-trivial amplitude present.
        assert!(out.iter().any(|&s| s.abs() > 8_000));
    }
}
