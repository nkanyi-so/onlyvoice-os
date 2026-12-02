//! What runs at launch and in the background: crash recovery, store
//! reconciliation, the discard purge and audio retention.

use ov_audio::recover_all;
use ov_store::RecordingStatus;
use tauri::{AppHandle, Emitter, Manager};

use super::delivery::process_session;
use crate::discard;
use crate::state::AppState;

/// Delete discarded takes whose grace window has passed: audio directory,
/// recording row, and the discard mark. Runs at launch and after each
/// discard. A take that cannot be deleted now stays marked and is retried.
pub fn purge_expired_discards(app: &AppHandle) {
    let state = app.state::<AppState>();
    let expired = {
        let store = state.store.lock().unwrap();
        discard::expired(&discard::load(&store, &state.account_id), ov_store::Store::now_ms())
    };
    for id in expired {
        if state.live_recording_id().as_deref() == Some(id.as_str()) {
            continue;
        }
        // Everything is re-checked under the store lock, which is held
        // through the delete: a recover or re-transcribe that began since
        // the snapshot has already unmarked the take (under this same lock)
        // and must find its audio intact.
        let store = state.store.lock().unwrap();
        let now = ov_store::Store::now_ms();
        let still_expired = discard::expired(&discard::load(&store, &state.account_id), now)
            .contains(&id);
        if !still_expired {
            continue;
        }
        let purgeable = discard::is_recording_id(&id)
            && store
                .get_recording(&state.account_id, &id)
                .is_ok_and(|r| r.status == RecordingStatus::Done)
            && store
                .transcripts_for(&state.account_id, &id)
                .is_ok_and(|ts| ts.is_empty());
        if !purgeable {
            // Not a thrown-away take as this module makes them (a mark
            // edited in from outside, or a take that has since been
            // transcribed): drop the mark and delete nothing.
            let _ = discard::unmark(&store, &state.account_id, &id);
            continue;
        }
        let dir = state.recordings_dir.join(&id);
        if dir.exists() && std::fs::remove_dir_all(&dir).is_err() {
            continue; // stays marked; retried on the next purge
        }
        let _ = store.delete_recording(&state.account_id, &id);
        let _ = discard::unmark(&store, &state.account_id, &id);
    }
}

/// Launch-time recovery (VERIFY §1), two passes:
/// 1. Filesystem: finalize crashed sessions and register them in the store.
/// 2. Store reconciliation: EVERY recording still needing a transcript —
///    including ones a previous launch failed while the engine was loading,
///    or that a quit interrupted mid-transcription — gets processed. This is
///    what makes "audio persists until transcription succeeds" true at the
///    app level, not just the file level.
///
/// No insertion for any of it — no surprises.
pub fn recover_on_launch(app: AppHandle) {
    std::thread::spawn(move || {
        let state = app.state::<AppState>();
        match recover_all(&state.recordings_dir, &state.account_id) {
            Ok(recovered) => {
                if !recovered.is_empty() {
                    let _ = app.emit(
                        "ov://notice",
                        format!("Recovered {} unfinished recording(s)", recovered.len()),
                    );
                }
                let store = state.store.lock().unwrap();
                for r in &recovered {
                    // Row may or may not exist depending on when the crash hit.
                    if store.get_recording(&state.account_id, &r.recording_id).is_err() {
                        let _ = store.insert_recording(
                            &r.recording_id,
                            &state.account_id,
                            &r.session_dir.to_string_lossy(),
                            ov_store::Store::now_ms(),
                            None,
                        );
                    }
                    let _ = store.finish_recording(
                        &state.account_id,
                        &r.recording_id,
                        ov_store::Store::now_ms(),
                        r.duration_secs,
                        true,
                        RecordingStatus::Recovering,
                    );
                }
            }
            Err(e) => {
                let _ = app.emit("ov://notice", format!("Recovery scan failed: {e}"));
            }
        }

        let pending = {
            let store = state.store.lock().unwrap();
            store
                .recordings_needing_transcription(&state.account_id)
                .unwrap_or_default()
        };
        for rec in pending {
            // Only sessions whose audio still exists can be retried; the rest
            // stay Failed (visible in history) without looping forever.
            if !state.recordings_dir.join(&rec.id).join("session.json").exists() {
                continue;
            }
            process_session(&app, &rec.id, rec.duration_secs, None, rec.faulted, false, false);
        }

        purge_expired_discards(&app);

        // Retention (DECISIONS #16): audio past its window is deleted from
        // disk; transcripts stay. "0" days means keep forever.
        let retention_days: u32 = {
            let store = state.store.lock().unwrap();
            store
                .get_setting(&state.account_id, "audio_retention_days")
                .ok()
                .flatten()
                .and_then(|v| v.parse().ok())
                .unwrap_or(90)
        };
        if retention_days > 0 {
            let expired = {
                let store = state.store.lock().unwrap();
                store
                    .recordings_with_expired_audio(
                        &state.account_id,
                        ov_store::Store::now_ms(),
                        retention_days,
                    )
                    .unwrap_or_default()
            };
            let mut deleted = 0usize;
            for (id, _) in expired {
                // Re-check right before deleting: a re-transcription started
                // since the snapshot moves the row off 'done' and must keep
                // its audio.
                let still_expired = {
                    let store = state.store.lock().unwrap();
                    store
                        .get_recording(&state.account_id, &id)
                        .map(|r| {
                            r.status == ov_store::RecordingStatus::Done
                                && r.audio_deleted_at_ms.is_none()
                        })
                        .unwrap_or(false)
                };
                if !still_expired {
                    continue;
                }
                let dir = state.recordings_dir.join(&id);
                if dir.exists() && std::fs::remove_dir_all(&dir).is_err() {
                    continue; // try again next launch
                }
                let store = state.store.lock().unwrap();
                if store.mark_audio_deleted(&state.account_id, &id).is_ok() {
                    deleted += 1;
                }
            }
            if deleted > 0 {
                let _ = app.emit(
                    "ov://notice",
                    format!("Retention: deleted audio for {deleted} recording(s); transcripts kept"),
                );
            }
        }
    });
}
