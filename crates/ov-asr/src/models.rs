//! Model registry + checksummed downloads (VERIFY §5: tampered files are
//! rejected; DECISIONS #9: explicit, checksummed model downloads are one of
//! the three allowed egress paths).
//!
//! Every file has a pinned SHA-256. Downloads stream to a `.partial` file
//! while hashing; only a hash match promotes the file to its real name, so a
//! torn or tampered download can never be loaded as a model.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::{AsrError, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelFile {
    pub name: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
    pub bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelSpec {
    /// Stable id, also the subdirectory name under the models dir and the
    /// `engine` string recorded on transcripts in ov-store.
    pub id: &'static str,
    pub display_name: &'static str,
    pub files: &'static [ModelFile],
}

impl ModelSpec {
    pub fn total_bytes(&self) -> u64 {
        self.files.iter().map(|f| f.bytes).sum()
    }

    pub fn dir(&self, models_dir: &Path) -> PathBuf {
        models_dir.join(self.id)
    }
}

pub const WHISPER_LARGE_V3_TURBO_Q5: ModelSpec = ModelSpec {
    id: "whisper-large-v3-turbo-q5",
    display_name: "Whisper large-v3-turbo (q5_0)",
    files: &[ModelFile {
        name: "ggml-large-v3-turbo-q5_0.bin",
        url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin",
        sha256: "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2",
        bytes: 574_041_195,
    }],
};

pub const PARAKEET_V3_INT8: ModelSpec = ModelSpec {
    id: "parakeet-tdt-0.6b-v3-int8",
    display_name: "Parakeet TDT 0.6B v3 (int8)",
    files: &[
        ModelFile {
            name: "encoder-model.int8.onnx",
            url: "https://huggingface.co/istupakov/parakeet-tdt-0.6b-v3-onnx/resolve/main/encoder-model.int8.onnx",
            sha256: "6139d2fa7e1b086097b277c7149725edbab89cc7c7ae64b23c741be4055aff09",
            bytes: 652_183_999,
        },
        ModelFile {
            name: "decoder_joint-model.int8.onnx",
            url: "https://huggingface.co/istupakov/parakeet-tdt-0.6b-v3-onnx/resolve/main/decoder_joint-model.int8.onnx",
            sha256: "eea7483ee3d1a30375daedc8ed83e3960c91b098812127a0d99d1c8977667a70",
            bytes: 18_202_004,
        },
        ModelFile {
            name: "nemo128.onnx",
            url: "https://huggingface.co/istupakov/parakeet-tdt-0.6b-v3-onnx/resolve/main/nemo128.onnx",
            sha256: "a9fde1486ebfcc08f328d75ad4610c67835fea58c73ba57e3209a6f6cf019e9f",
            bytes: 139_764,
        },
        ModelFile {
            name: "vocab.txt",
            url: "https://huggingface.co/istupakov/parakeet-tdt-0.6b-v3-onnx/resolve/main/vocab.txt",
            sha256: "d58544679ea4bc6ac563d1f545eb7d474bd6cfa467f0a6e2c1dc1c7d37e3c35d",
            bytes: 93_939,
        },
    ],
};

pub const MODELS: &[ModelSpec] = &[WHISPER_LARGE_V3_TURBO_Q5, PARAKEET_V3_INT8];

pub fn spec_by_id(id: &str) -> Option<&'static ModelSpec> {
    MODELS.iter().find(|m| m.id == id)
}

/// All files present with the right sizes (cheap check; integrity was proven
/// at download time by the hash gate).
pub fn is_installed(spec: &ModelSpec, models_dir: &Path) -> bool {
    let dir = spec.dir(models_dir);
    spec.files.iter().all(|f| {
        dir.join(f.name)
            .metadata()
            .map(|m| m.len() == f.bytes)
            .unwrap_or(false)
    })
}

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
        .map_err(|e| AsrError::Download(format!("{}: {e}", file.name)))?;
    let mut reader = resp.body_mut().as_reader();
    let mut out = std::fs::File::create(&partial)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    let mut downloaded: u64 = 0;
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| AsrError::Download(format!("{}: {e}", file.name)))?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n])?;
        hasher.update(&buf[..n]);
        downloaded += n as u64;
        progress(file.name, downloaded, file.bytes);
    }
    out.sync_all()?;
    drop(out);
    let actual = hex(&hasher.finalize());
    if actual != file.sha256 {
        let _ = std::fs::remove_file(&partial);
        return Err(AsrError::Checksum {
            file: file.name.to_string(),
            expected: file.sha256.to_string(),
            actual,
        });
    }
    std::fs::rename(&partial, target)?;
    Ok(())
}

/// Verify an already-downloaded file against a pinned hash (used by tests and
/// by a future `--verify` maintenance command).
pub fn verify_file(path: &Path, expected_sha256: &str) -> Result<()> {
    let mut f = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let actual = hex(&hasher.finalize());
    if actual != expected_sha256 {
        return Err(AsrError::Checksum {
            file: path.display().to_string(),
            expected: expected_sha256.to_string(),
            actual,
        });
    }
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tampered_file_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("model.bin");
        std::fs::write(&p, b"legitimate model bytes").unwrap();
        // sha256 of "legitimate model bytes"
        let good = {
            let mut h = Sha256::new();
            h.update(b"legitimate model bytes");
            hex(&h.finalize())
        };
        verify_file(&p, &good).unwrap();
        // Tamper.
        std::fs::write(&p, b"legitimate model bytes, now evil").unwrap();
        let err = verify_file(&p, &good).unwrap_err();
        assert!(matches!(err, AsrError::Checksum { .. }));
    }

    #[test]
    fn registry_is_well_formed() {
        for spec in MODELS {
            assert!(!spec.files.is_empty());
            for f in spec.files {
                assert_eq!(f.sha256.len(), 64, "{} hash must be sha256 hex", f.name);
                assert!(f.url.starts_with("https://"), "{} must use https", f.name);
                assert!(f.bytes > 0);
            }
            assert!(spec_by_id(spec.id).is_some());
        }
    }

    #[test]
    fn is_installed_requires_all_files_with_exact_sizes() {
        let dir = tempfile::tempdir().unwrap();
        let spec = &PARAKEET_V3_INT8;
        assert!(!is_installed(spec, dir.path()));
        let mdir = spec.dir(dir.path());
        std::fs::create_dir_all(&mdir).unwrap();
        // Right names, wrong sizes → still not installed.
        for f in spec.files {
            std::fs::write(mdir.join(f.name), b"stub").unwrap();
        }
        assert!(!is_installed(spec, dir.path()));
    }
}
