//! What runs at launch and in the background: crash recovery, store
//! reconciliation, the discard purge and audio retention.

use std::path::Path;

use ov_audio::{finalized_sessions, recover_all, FinalizedSession};
use ov_store::{RecordingStatus, Store};
use tauri::{AppHandle, Emitter, Manager};

use super::delivery::process_session;
use crate::discard;
use crate::state::AppState;
use crate::sync::LockExt;

/// Delete discarded takes whose grace window has passed: audio directory,
/// recording row, and the discard mark. Runs at launch and after each
/// discard. A take that cannot be deleted now stays marked and is retried.
pub fn purge_expired_discards(app: &AppHandle) {
    let state = app.state::<AppState>();
    let expired = {
        let store = state.store.lock_safe();
        discard::expired(
            &discard::load(&store, &state.account_id),
            ov_store::Store::now_ms(),
        )
    };
    for id in expired {
        if state.live_recording_id().as_deref() == Some(id.as_str()) {
            continue;
        }
        // Everything is re-checked under the store lock, which is held
        // through the delete: a recover or re-transcribe that began since
        // the snapshot has already unmarked the take (under this same lock)
        // and must find its audio intact.
        let store = state.store.lock_safe();
        let now = ov_store::Store::now_ms();
        let still_expired =
            discard::expired(&discard::load(&store, &state.account_id), now).contains(&id);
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

/// Finish a recording's row after capture stops, creating the row first if
/// it is missing (the insert at capture start is best-effort, and capture
/// never waits on the database). Without a row the transcript would have
/// nowhere to be stored.
pub(super) fn finish_or_register(
    store: &Store,
    account_id: &str,
    summary: &ov_audio::SessionSummary,
    status: RecordingStatus,
) {
    let finish = |store: &Store| {
        store.finish_recording(
            account_id,
            &summary.recording_id,
            Store::now_ms(),
            summary.duration_secs,
            summary.faulted,
            status,
        )
    };
    if finish(store).is_err() {
        let _ = store.insert_recording(
            &summary.recording_id,
            account_id,
            &summary.session_dir.to_string_lossy(),
            Store::now_ms(),
            None,
        );
        let _ = finish(store);
    }
}

/// Bring the database in line with the finished sessions on disk. Returns
/// how many recordings were queued for transcription.
///
/// Crash recovery (`recover_all`) only looks at sessions that never
/// finalized. Two cases fall outside it, and both would leave audio on disk
/// that the app never transcribes or shows:
///
/// 1. The session finalized on disk but its row still says `recording`: the
///    app died between the recorder finishing and the row being updated.
/// 2. The session finalized on disk and has no row at all: the insert at
///    capture start failed.
///
/// Both are moved to `recovering`, which the transcription pass picks up.
/// `on_disk` is the list of finished sessions, read before any lock is
/// taken. `in_flight` says whether the running app is itself handling a
/// recording (a take being captured, stopped or transcribed right now); it
/// must not take the store or recorder lock, because the caller holds the
/// store lock for the whole call. Holding it is what makes this safe
/// against a take that stops meanwhile: a row can only leave `recording`
/// under the store lock, and a take stays in flight until after that.
pub(super) fn reconcile_finished_sessions(
    store: &Store,
    account_id: &str,
    recordings_dir: &Path,
    on_disk: &[FinalizedSession],
    in_flight: impl Fn(&str) -> bool,
) -> usize {
    let mut queued = 0;

    // Case 1: rows left at `recording`.
    for row in store
        .recordings_still_marked_recording(account_id)
        .unwrap_or_default()
    {
        if in_flight(&row.id) {
            continue;
        }
        let Some(session) = on_disk.iter().find(|s| s.recording_id == row.id) else {
            // No finished session to transcribe. If the directory exists it
            // is unfinalized and belongs to crash recovery or to a live
            // writer; leave the row alone. If it is gone, or finished with
            // no audio in it, say so in history instead of showing a
            // recording that never ends.
            let dir = recordings_dir.join(&row.id);
            let finished_empty = ov_audio::Manifest::load(&dir)
                .is_ok_and(|m| m.status == ov_audio::SessionStatus::Finalized);
            if !dir.exists() || finished_empty {
                let _ = store.set_recording_status(account_id, &row.id, RecordingStatus::Failed);
            }
            continue;
        };
        let stopped = session.stopped_at_ms.unwrap_or_else(Store::now_ms);
        if store
            .finish_recording(
                account_id,
                &row.id,
                stopped,
                session.duration_secs,
                row.faulted,
                RecordingStatus::Recovering,
            )
            .is_ok()
        {
            queued += 1;
        }
    }

    // Case 2: finished sessions with no row.
    for session in on_disk {
        if session.account_id != account_id
            || in_flight(&session.recording_id)
            || !discard::is_recording_id(&session.recording_id)
            || store
                .get_recording(account_id, &session.recording_id)
                .is_ok()
        {
            continue;
        }
        if store
            .insert_recording(
                &session.recording_id,
                account_id,
                &session.session_dir.to_string_lossy(),
                session.started_at_ms,
                None,
            )
            .is_err()
        {
            continue;
        }
        let stopped = session.stopped_at_ms.unwrap_or_else(Store::now_ms);
        if store
            .finish_recording(
                account_id,
                &session.recording_id,
                stopped,
                session.duration_secs,
                false,
                RecordingStatus::Recovering,
            )
            .is_ok()
        {
            queued += 1;
        }
    }
    queued
}

/// Launch-time recovery (VERIFY §1), three passes:
/// 1. Filesystem: finalize crashed sessions and register them in the store.
/// 2. Finished sessions the store does not know about, or still shows as
///    recording, are queued (`reconcile_finished_sessions`).
/// 3. Store reconciliation: EVERY recording still needing a transcript —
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
                let store = state.store.lock_safe();
                for r in &recovered {
                    // Row may or may not exist depending on when the crash hit.
                    if store
                        .get_recording(&state.account_id, &r.recording_id)
                        .is_err()
                    {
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

        // Read the disk before taking any lock: with a long history this is
        // hundreds of small files, and the store lock is what a new take
        // needs to register itself.
        let on_disk = finalized_sessions(&state.recordings_dir);
        let pending = {
            let store = state.store.lock_safe();
            let found = reconcile_finished_sessions(
                &store,
                &state.account_id,
                &state.recordings_dir,
                &on_disk,
                |id| state.is_in_flight(id),
            );
            if found > 0 {
                let _ = app.emit(
                    "ov://notice",
                    format!("Found {found} finished recording(s) that were never transcribed"),
                );
            }
            store
                .recordings_needing_transcription(&state.account_id)
                .unwrap_or_default()
        };
        for rec in pending {
            // Only sessions whose audio still exists can be retried; the rest
            // stay Failed (visible in history) without looping forever.
            if !state
                .recordings_dir
                .join(&rec.id)
                .join("session.json")
                .exists()
            {
                continue;
            }
            // A take the user stopped while this was running is already
            // being transcribed by its own thread.
            if state.is_in_flight(&rec.id) {
                continue;
            }
            process_session(
                &app,
                &rec.id,
                rec.duration_secs,
                None,
                rec.faulted,
                false,
                crate::rewrite::Level::Clean,
                false,
            );
        }

        purge_expired_discards(&app);

        // Retention (DECISIONS #16): audio past its window is deleted from
        // disk; transcripts stay. "0" days means keep forever.
        let retention_days: u32 = {
            let store = state.store.lock_safe();
            store
                .get_setting(&state.account_id, "audio_retention_days")
                .ok()
                .flatten()
                .and_then(|v| v.parse().ok())
                .unwrap_or(90)
        };
        if retention_days > 0 {
            let expired = {
                let store = state.store.lock_safe();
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
                    let store = state.store.lock_safe();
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
                let store = state.store.lock_safe();
                if store.mark_audio_deleted(&state.account_id, &id).is_ok() {
                    deleted += 1;
                }
            }
            if deleted > 0 {
                let _ = app.emit(
                    "ov://notice",
                    format!(
                        "Retention: deleted audio for {deleted} recording(s); transcripts kept"
                    ),
                );
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::Duration;

    use ov_audio::{AudioSource, Recorder, RecorderConfig, SessionSummary, SyntheticSource};

    /// Record a short real session with the capture core and stop it
    /// cleanly, so the directory on disk is exactly what the app produces.
    fn finished_session(recordings_dir: &Path, account_id: &str) -> SessionSummary {
        let config = RecorderConfig::new(recordings_dir.to_path_buf(), account_id.to_string());
        let factory: ov_audio::recorder::SourceFactory =
            Box::new(|| Ok(Box::new(SyntheticSource::new(true)) as Box<dyn AudioSource>));
        let (recorder, _events) = Recorder::start(config, factory).unwrap();
        std::thread::sleep(Duration::from_millis(600));
        let summary = recorder.stop().unwrap();
        assert!(summary.duration_secs > 0.0);
        summary
    }

    fn setup() -> (Store, String, tempfile::TempDir, PathBuf) {
        let store = Store::open_in_memory().unwrap();
        let account = store.ensure_default_account().unwrap().id;
        let dir = tempfile::tempdir().unwrap();
        let recordings = dir.path().to_path_buf();
        (store, account, dir, recordings)
    }

    fn needing(store: &Store, account: &str) -> Vec<String> {
        store
            .recordings_needing_transcription(account)
            .unwrap()
            .into_iter()
            .map(|r| r.id)
            .collect()
    }

    /// Audit finding 3, case 1: the app died after the recorder finalized
    /// the session and before the row was updated.
    #[test]
    fn a_row_left_at_recording_is_queued_for_transcription() {
        let (store, account, _dir, recordings) = setup();
        let s = finished_session(&recordings, &account);
        store
            .insert_recording(&s.recording_id, &account, "dir", 1_000, None)
            .unwrap();
        assert!(needing(&store, &account).is_empty(), "the hole this closes");

        let queued = reconcile_finished_sessions(
            &store,
            &account,
            &recordings,
            &finalized_sessions(&recordings),
            |_| false,
        );

        assert_eq!(queued, 1);
        assert_eq!(needing(&store, &account), vec![s.recording_id.clone()]);
        let row = store.get_recording(&account, &s.recording_id).unwrap();
        assert_eq!(row.status, RecordingStatus::Recovering);
        assert!(
            row.duration_secs > 0.0,
            "duration comes from the audio on disk"
        );
    }

    /// Audit finding 3, case 2: the insert at capture start failed, so the
    /// finished session has no row at all.
    #[test]
    fn a_finished_session_with_no_row_is_registered() {
        let (store, account, _dir, recordings) = setup();
        let s = finished_session(&recordings, &account);
        assert!(store.get_recording(&account, &s.recording_id).is_err());

        let queued = reconcile_finished_sessions(
            &store,
            &account,
            &recordings,
            &finalized_sessions(&recordings),
            |_| false,
        );

        assert_eq!(queued, 1);
        assert_eq!(needing(&store, &account), vec![s.recording_id.clone()]);
        // A second launch finds nothing new.
        assert_eq!(
            reconcile_finished_sessions(
                &store,
                &account,
                &recordings,
                &finalized_sessions(&recordings),
                |_| false
            ),
            0
        );
    }

    #[test]
    fn the_live_take_and_settled_recordings_are_left_alone() {
        let (store, account, _dir, recordings) = setup();
        // The live take: a row at `recording`, named by `is_live`.
        let live = finished_session(&recordings, &account);
        store
            .insert_recording(&live.recording_id, &account, "dir", 1_000, None)
            .unwrap();
        // A discarded take: `done` with no transcript, by design.
        let discarded = finished_session(&recordings, &account);
        store
            .insert_recording(&discarded.recording_id, &account, "dir", 1_000, None)
            .unwrap();
        store
            .finish_recording(
                &account,
                &discarded.recording_id,
                2_000,
                1.0,
                false,
                RecordingStatus::Done,
            )
            .unwrap();

        let live_id = live.recording_id.clone();
        let queued = reconcile_finished_sessions(
            &store,
            &account,
            &recordings,
            &finalized_sessions(&recordings),
            |id| id == live_id,
        );

        assert_eq!(queued, 0);
        assert!(needing(&store, &account).is_empty());
        assert_eq!(
            store
                .get_recording(&account, &live.recording_id)
                .unwrap()
                .status,
            RecordingStatus::Recording
        );
        assert_eq!(
            store
                .get_recording(&account, &discarded.recording_id)
                .unwrap()
                .status,
            RecordingStatus::Done
        );
    }

    #[test]
    fn a_row_whose_audio_is_gone_is_marked_failed_not_left_recording() {
        let (store, account, _dir, recordings) = setup();
        store
            .insert_recording(
                "019a8c1e-7b3a-7c2d-9f41-0123456789ab",
                &account,
                "dir",
                1_000,
                None,
            )
            .unwrap();
        assert_eq!(
            reconcile_finished_sessions(
                &store,
                &account,
                &recordings,
                &finalized_sessions(&recordings),
                |_| false
            ),
            0
        );
        let row = store
            .get_recording(&account, "019a8c1e-7b3a-7c2d-9f41-0123456789ab")
            .unwrap();
        assert_eq!(row.status, RecordingStatus::Failed);
    }

    /// A finished session that holds no audio has nothing to transcribe;
    /// its row must not stay at `recording` forever.
    #[test]
    fn a_finished_session_with_no_audio_is_marked_failed() {
        let (store, account, _dir, recordings) = setup();
        let id = "019a8c1e-7b3a-7c2d-9f41-0123456789ac";
        let dir = recordings.join(id);
        std::fs::create_dir_all(&dir).unwrap();
        let mut m = ov_audio::Manifest::new(id.into(), account.clone(), 16_000, 1_000);
        m.status = ov_audio::SessionStatus::Finalized;
        m.store(&dir).unwrap();
        store
            .insert_recording(id, &account, "dir", 1_000, None)
            .unwrap();
        let queued = reconcile_finished_sessions(
            &store,
            &account,
            &recordings,
            &finalized_sessions(&recordings),
            |_| false,
        );
        assert_eq!(queued, 0);
        assert_eq!(
            store.get_recording(&account, id).unwrap().status,
            RecordingStatus::Failed
        );
    }

    #[test]
    fn finishing_a_take_creates_its_row_when_the_first_insert_was_lost() {
        let (store, account, _dir, recordings) = setup();
        let s = finished_session(&recordings, &account);
        finish_or_register(&store, &account, &s, RecordingStatus::Transcribing);
        let row = store.get_recording(&account, &s.recording_id).unwrap();
        assert_eq!(row.status, RecordingStatus::Transcribing);
        assert!(row.duration_secs > 0.0);
    }
}
