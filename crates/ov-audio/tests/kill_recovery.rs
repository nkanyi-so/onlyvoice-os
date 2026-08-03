//! The trust test (VERIFY.md §1): kill -9 a real recording process mid-flight,
//! then prove recovery reassembles the session with bounded loss.

use std::process::{Command, Stdio};
use std::time::Duration;

use ov_audio::{recover_all, Manifest, SessionStatus};

fn helper_path() -> std::path::PathBuf {
    // Cargo puts test binaries in target/<profile>/deps; the helper bin sits
    // one level up in target/<profile>.
    let mut p = std::env::current_exe().expect("current exe");
    p.pop(); // deps/
    p.pop(); // <profile>/
    p.push("ov-rec-helper");
    p
}

#[test]
fn kill_nine_mid_recording_loses_at_most_the_sync_window() {
    let dir = tempfile::tempdir().unwrap();
    let recordings_dir = dir.path().to_path_buf();

    let mut child = Command::new(helper_path())
        .arg(&recordings_dir)
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn ov-rec-helper (build it with `cargo build` first)");

    // Read the recording id line the helper prints at start.
    let recording_id = {
        use std::io::{BufRead, BufReader};
        let stdout = child.stdout.take().unwrap();
        let mut line = String::new();
        BufReader::new(stdout).read_line(&mut line).unwrap();
        line.trim().to_string()
    };
    assert!(!recording_id.is_empty(), "helper must print a recording id");

    // Let it record ~12s of synthetic audio — past one chunk rotation —
    // then kill it hard. No SIGTERM, no cleanup, no mercy.
    std::thread::sleep(Duration::from_secs(12));

    // VERIFY §1 literal check: chunks exist on disk WHILE recording is
    // still in progress, before the kill.
    let session_dir = recordings_dir.join(&recording_id);
    let chunks_before_kill = std::fs::read_dir(&session_dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.starts_with("chunk-") && n.ends_with(".wav")
        })
        .count();
    assert!(
        chunks_before_kill >= 1,
        "chunks must be on disk during recording, found {chunks_before_kill}"
    );

    unsafe {
        libc::kill(child.id() as i32, libc::SIGKILL);
    }
    let _ = child.wait();

    // The session on disk must be un-finalized (we really did interrupt it).
    let session_dir = recordings_dir.join(&recording_id);
    let pre = Manifest::load(&session_dir).expect("manifest exists");
    assert_eq!(
        pre.status,
        SessionStatus::Recording,
        "kill must have happened mid-recording"
    );

    // Recovery: exactly one session comes back, repaired and finalized.
    let recovered = recover_all(&recordings_dir, "test-account").expect("recovery scan");
    assert_eq!(recovered.len(), 1);
    let r = &recovered[0];
    assert_eq!(r.recording_id, recording_id);

    // Loss bound: we recorded ~12s wall-clock; at least one full 10s chunk is
    // fsync'd, and periodic sync bounds tail loss to ~2s + buffers. Requiring
    // ≥9s recovered proves both the rotation fsync and the periodic sync
    // actually happened (VERIFY.md's bound is "≤ one 10s chunk lost").
    assert!(
        r.duration_secs >= 9.0,
        "recovered only {:.1}s of ~12s recorded",
        r.duration_secs
    );
    assert!(r.chunk_count >= 1);

    // The recovered session is now a normal, finalized session.
    let post = Manifest::load(&session_dir).unwrap();
    assert_eq!(post.status, SessionStatus::Finalized);
    assert_eq!(post.chunks.len(), r.chunk_count);
    assert!(post.chunks.iter().all(|c| c.finalized));

    // And a second scan is a no-op (idempotence).
    assert!(recover_all(&recordings_dir, "test-account").unwrap().is_empty());
}
