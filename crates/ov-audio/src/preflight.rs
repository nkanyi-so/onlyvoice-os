//! Disk space checks: refuse to start a recording without headroom, and warn
//! (then stop cleanly) if space runs out mid-recording. Never die silently.

use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use crate::{AudioError, Result};

/// Default minimum free space to start a recording (500 MB).
pub const DEFAULT_MIN_FREE_BYTES: u64 = 500 * 1024 * 1024;
/// Hard floor mid-recording: below this, stop cleanly and preserve audio.
pub const HARD_FLOOR_BYTES: u64 = 100 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskStatus {
    Ok { free: u64 },
    Low { free: u64 },
    Critical { free: u64 },
}

pub fn free_bytes(path: &Path) -> Result<u64> {
    let c = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| AudioError::Device("invalid path".into()))?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(c.as_ptr(), &mut stat) };
    if rc != 0 {
        return Err(AudioError::Io(std::io::Error::last_os_error()));
    }
    // f_bavail: blocks available to unprivileged users.
    Ok(stat.f_bavail as u64 * stat.f_frsize)
}

/// Classify current free space against thresholds.
pub fn check_free_space(path: &Path, min_free: u64) -> Result<DiskStatus> {
    let free = free_bytes(path)?;
    Ok(if free < HARD_FLOOR_BYTES {
        DiskStatus::Critical { free }
    } else if free < min_free {
        DiskStatus::Low { free }
    } else {
        DiskStatus::Ok { free }
    })
}

/// Fail-fast gate used before starting a recording.
pub fn require_headroom(path: &Path, min_free: u64) -> Result<()> {
    let free = free_bytes(path)?;
    if free < min_free {
        return Err(AudioError::DiskFull {
            free,
            required: min_free,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_bytes_reports_something_sane() {
        let dir = tempfile::tempdir().unwrap();
        let free = free_bytes(dir.path()).unwrap();
        assert!(free > 1024 * 1024, "free space should exceed 1MB");
    }

    #[test]
    fn require_headroom_fails_with_absurd_threshold() {
        let dir = tempfile::tempdir().unwrap();
        let err = require_headroom(dir.path(), u64::MAX).unwrap_err();
        matches!(err, AudioError::DiskFull { .. });
    }
}
