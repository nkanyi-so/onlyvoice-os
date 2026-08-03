//! Minimal WAV (PCM16 mono) writing with explicit fsync control, plus header
//! repair for chunks left behind by a crash.
//!
//! We write the 44-byte header with placeholder sizes, append PCM16 frames,
//! and patch the sizes on finalize. A chunk that was never finalized has
//! placeholder sizes but valid PCM data; [`repair_header`] reconstructs the
//! sizes from the file length, which is what recovery relies on.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use crate::Result;

const HEADER_LEN: u64 = 44;
/// Placeholder written before finalize; also the recovery marker.
const PLACEHOLDER: u32 = 0xFFFF_FFFF;

pub struct WavChunkWriter {
    file: File,
    sample_rate: u32,
    samples_written: u64,
    samples_since_sync: u64,
    finalized: bool,
}

impl WavChunkWriter {
    pub fn create(path: &Path, sample_rate: u32) -> Result<Self> {
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .read(true)
            .open(path)?;
        file.write_all(&header_bytes(sample_rate, PLACEHOLDER, PLACEHOLDER))?;
        Ok(Self {
            file,
            sample_rate,
            samples_written: 0,
            samples_since_sync: 0,
            finalized: false,
        })
    }

    /// Append samples. Returns true if a periodic durability sync happened.
    pub fn write_samples(&mut self, samples: &[i16], sync_every_samples: u64) -> Result<bool> {
        let mut buf = Vec::with_capacity(samples.len() * 2);
        for s in samples {
            buf.extend_from_slice(&s.to_le_bytes());
        }
        self.file.write_all(&buf)?;
        self.samples_written += samples.len() as u64;
        self.samples_since_sync += samples.len() as u64;
        if self.samples_since_sync >= sync_every_samples {
            self.file.sync_data()?;
            self.samples_since_sync = 0;
            return Ok(true);
        }
        Ok(false)
    }

    pub fn samples_written(&self) -> u64 {
        self.samples_written
    }

    /// Patch the header with real sizes, fsync file contents and metadata.
    pub fn finalize(mut self) -> Result<u64> {
        let data_bytes = self.samples_written * 2;
        self.file.seek(SeekFrom::Start(0))?;
        self.file.write_all(&header_bytes(
            self.sample_rate,
            (HEADER_LEN as u32 - 8) + data_bytes as u32,
            data_bytes as u32,
        ))?;
        self.file.sync_all()?;
        self.finalized = true;
        Ok(self.samples_written)
    }
}

impl Drop for WavChunkWriter {
    fn drop(&mut self) {
        if !self.finalized {
            // Best effort: data durability even on unexpected teardown paths.
            let _ = self.file.sync_data();
        }
    }
}

fn header_bytes(sample_rate: u32, riff_size: u32, data_size: u32) -> [u8; HEADER_LEN as usize] {
    let byte_rate = sample_rate * 2; // mono PCM16
    let mut h = [0u8; HEADER_LEN as usize];
    h[0..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&riff_size.to_le_bytes());
    h[8..12].copy_from_slice(b"WAVE");
    h[12..16].copy_from_slice(b"fmt ");
    h[16..20].copy_from_slice(&16u32.to_le_bytes()); // fmt chunk size
    h[20..22].copy_from_slice(&1u16.to_le_bytes()); // PCM
    h[22..24].copy_from_slice(&1u16.to_le_bytes()); // mono
    h[24..28].copy_from_slice(&sample_rate.to_le_bytes());
    h[28..32].copy_from_slice(&byte_rate.to_le_bytes());
    h[32..34].copy_from_slice(&2u16.to_le_bytes()); // block align
    h[34..36].copy_from_slice(&16u16.to_le_bytes()); // bits per sample
    h[36..40].copy_from_slice(b"data");
    h[40..44].copy_from_slice(&data_size.to_le_bytes());
    h
}

/// True if this WAV still has placeholder sizes (i.e. was never finalized).
pub fn needs_repair(path: &Path) -> Result<bool> {
    let mut f = File::open(path)?;
    let mut h = [0u8; HEADER_LEN as usize];
    if f.read_exact(&mut h).is_err() {
        // Shorter than a header: treat as needing repair; repair will handle it.
        return Ok(true);
    }
    // A mangled magic (e.g. a zeroed page after power loss) also means the
    // header can't be trusted — repair rebuilds it from the file length.
    if &h[0..4] != b"RIFF" || &h[8..12] != b"WAVE" {
        return Ok(true);
    }
    let data_size = u32::from_le_bytes([h[40], h[41], h[42], h[43]]);
    Ok(data_size == PLACEHOLDER)
}

/// Rewrite the header sizes from the actual file length. Returns sample count.
/// Truncates a trailing odd byte (half-written sample) if present.
pub fn repair_header(path: &Path, sample_rate: u32) -> Result<u64> {
    let mut file = OpenOptions::new().read(true).write(true).open(path)?;
    let len = file.metadata()?.len();
    if len < HEADER_LEN {
        // No complete header ever made it to disk; write a valid empty one.
        file.set_len(0)?;
        file.seek(SeekFrom::Start(0))?;
        file.write_all(&header_bytes(sample_rate, HEADER_LEN as u32 - 8, 0))?;
        file.sync_all()?;
        return Ok(0);
    }
    let mut data_bytes = len - HEADER_LEN;
    if data_bytes % 2 == 1 {
        data_bytes -= 1;
        file.set_len(HEADER_LEN + data_bytes)?;
    }
    file.seek(SeekFrom::Start(0))?;
    file.write_all(&header_bytes(
        sample_rate,
        (HEADER_LEN as u32 - 8) + data_bytes as u32,
        data_bytes as u32,
    ))?;
    file.sync_all()?;
    Ok(data_bytes / 2)
}

/// Read PCM16 mono samples (for tests and re-transcription).
pub fn read_samples(path: &Path) -> Result<(u32, Vec<i16>)> {
    let mut f = File::open(path)?;
    let mut h = [0u8; HEADER_LEN as usize];
    f.read_exact(&mut h)?;
    let sample_rate = u32::from_le_bytes([h[24], h[25], h[26], h[27]]);
    let mut data = Vec::new();
    f.read_to_end(&mut data)?;
    if data.len() % 2 == 1 {
        data.pop();
    }
    let samples = data
        .chunks_exact(2)
        .map(|b| i16::from_le_bytes([b[0], b[1]]))
        .collect();
    Ok((sample_rate, samples))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_finalize_read_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.wav");
        let mut w = WavChunkWriter::create(&p, 16_000).unwrap();
        let samples: Vec<i16> = (0..1600).map(|i| (i % 100) as i16).collect();
        w.write_samples(&samples, u64::MAX).unwrap();
        assert_eq!(w.finalize().unwrap(), 1600);
        assert!(!needs_repair(&p).unwrap());
        let (rate, read) = read_samples(&p).unwrap();
        assert_eq!(rate, 16_000);
        assert_eq!(read, samples);
    }

    #[test]
    fn unfinalized_chunk_is_detected_and_repaired() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.wav");
        let mut w = WavChunkWriter::create(&p, 16_000).unwrap();
        w.write_samples(&vec![7i16; 4000], u64::MAX).unwrap();
        drop(w); // simulate crash: no finalize
        assert!(needs_repair(&p).unwrap());
        let n = repair_header(&p, 16_000).unwrap();
        assert_eq!(n, 4000);
        assert!(!needs_repair(&p).unwrap());
        let (_, read) = read_samples(&p).unwrap();
        assert_eq!(read.len(), 4000);
    }

    #[test]
    fn repair_handles_truncated_header_and_odd_byte() {
        let dir = tempfile::tempdir().unwrap();
        // Truncated header (crash before header write completed)
        let p1 = dir.path().join("t.wav");
        std::fs::write(&p1, b"RIFF").unwrap();
        assert!(needs_repair(&p1).unwrap());
        assert_eq!(repair_header(&p1, 16_000).unwrap(), 0);
        // Odd trailing byte (crash mid-sample)
        let p2 = dir.path().join("o.wav");
        let mut w = WavChunkWriter::create(&p2, 16_000).unwrap();
        w.write_samples(&[1i16; 100], u64::MAX).unwrap();
        drop(w);
        let mut f = OpenOptions::new().append(true).open(&p2).unwrap();
        f.write_all(&[0xAB]).unwrap();
        drop(f);
        assert_eq!(repair_header(&p2, 16_000).unwrap(), 100);
    }
}
