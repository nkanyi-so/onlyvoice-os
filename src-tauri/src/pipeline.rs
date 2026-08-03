//! The dictation pipeline: start → capture events → stop → transcribe →
//! route (insert at cursor / clipboard). Every failure path preserves audio
//! and tells the user; nothing here can lose a recording.

use std::time::{Duration, Instant};

use ov_asr::AsrEngine;
use ov_audio::source::cpal_source::CpalSource;
use ov_audio::{recover_all, wav, AudioSource, Manifest, Recorder, RecorderConfig, RecorderEvent};
use ov_mac::{frontmost_app, insert_text, FrontmostApp, InsertMethod, MacError};
use ov_store::RecordingStatus;
use tauri::{AppHandle, Emitter, Manager};

use crate::state::{AppState, EngineSlot};

/// How long a transcription job will wait for the engine loader before
/// giving up (the row stays reconcilable — it is retried next launch).
const ENGINE_WAIT: Duration = Duration::from_secs(180);

// ── HUD ────────────────────────────────────────────────────────────────────

/// Show the HUD pill bottom-center of the monitor with the cursor.
pub fn hud_show(app: &AppHandle) {
    let Some(w) = app.get_webview_window("hud") else {
        return;
    };
    if let Ok(Some(monitor)) = w.current_monitor() {
        let size = monitor.size();
        let pos = monitor.position();
        let (ww, wh) = (360.0, 84.0);
        let x = pos.x as f64 + (size.width as f64 - ww) / 2.0;
        let y = pos.y as f64 + size.height as f64 - wh - 78.0; // ~12pt above dock
        let _ = w.set_position(tauri::PhysicalPosition::new(x, y));
    }
    let _ = w.set_ignore_cursor_events(true); // click-through by default
    let _ = w.show();
}

pub fn hud_hide(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("hud") {
        let _ = w.hide();
    }
}

/// Open the review window for a recording (long memos, flagged/faulted
/// transcripts). Remembers the dictation target for "Insert into X".
fn open_review(app: &AppHandle, recording_id: &str, target: Option<FrontmostApp>) {
    let state = app.state::<AppState>();
    let target_name = target.as_ref().map(|t| t.name.clone());
    *state.review_target.lock().unwrap() = target;
    let _ = app.emit(
        "ov://open-review",
        serde_json::json!({ "recording_id": recording_id, "target_name": target_name }),
    );
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.set_focus();
    }
}

/// Recordings at or under this many seconds insert at the cursor; longer
/// ones go to the clipboard (review window arrives with the UI phase).
const DEFAULT_INSERT_THRESHOLD_SECS: f64 = 45.0;

// ── commands (frontend) ────────────────────────────────────────────────────

#[tauri::command]
pub fn cmd_start(app: AppHandle) {
    start_recording(app);
}

#[tauri::command]
pub fn cmd_stop(app: AppHandle) {
    stop_and_process(app);
}

#[tauri::command]
pub fn cmd_status(app: AppHandle) -> serde_json::Value {
    let state = app.state::<AppState>();
    // try_lock: a transcription in progress holds the engine; the status
    // command must never block behind it.
    let engine_loaded = state
        .engine
        .0
        .try_lock()
        .map(|slot| matches!(*slot, EngineSlot::Ready(_)))
        .unwrap_or(true); // locked by a job ⇒ it is loaded and busy
    serde_json::json!({
        "recording": state.is_recording(),
        "engine_loaded": engine_loaded,
    })
}

// ── recording lifecycle ────────────────────────────────────────────────────

pub fn start_recording(app: AppHandle) {
    let state = app.state::<AppState>();
    let mut slot = state.recorder.lock().unwrap();
    if slot.is_some() {
        return;
    }
    let config = RecorderConfig::new(state.recordings_dir.clone(), state.account_id.clone());
    let factory: ov_audio::recorder::SourceFactory =
        Box::new(|| Ok(Box::new(CpalSource::default_input()?) as Box<dyn AudioSource>));
    match Recorder::start(config, factory) {
        Ok((recorder, events)) => {
            let recording_id = recorder.recording_id().to_string();
            let session_dir = state.recordings_dir.join(&recording_id);
            {
                let store = state.store.lock().unwrap();
                let _ = store.insert_recording(
                    &recording_id,
                    &state.account_id,
                    &session_dir.to_string_lossy(),
                    ov_store::Store::now_ms(),
                    None,
                );
            }
            *state.pressed_at.lock().unwrap() = Some(Instant::now());
            *slot = Some(recorder);
            drop(slot);
            let _ = app.emit("ov://state", "recording");
            hud_show(&app);

            // Forward recorder events to the UI (levels throttled).
            let fwd = app.clone();
            std::thread::spawn(move || {
                let mut last_level = Instant::now();
                for ev in events.iter() {
                    match ev {
                        RecorderEvent::Level { rms } => {
                            if last_level.elapsed().as_millis() >= 66 {
                                last_level = Instant::now();
                                let _ = fwd.emit("ov://level", rms);
                            }
                        }
                        RecorderEvent::DiskLow { free } => {
                            let _ = fwd.emit(
                                "ov://notice",
                                format!("Disk low: {:.1} GB free", free as f64 / 1e9),
                            );
                        }
                        RecorderEvent::DeviceChanged { device } => {
                            let _ = fwd.emit("ov://notice", format!("Input → {device}"));
                        }
                        RecorderEvent::Fault { message } => {
                            let _ = fwd.emit(
                                "ov://notice",
                                format!("Audio saved — {message}"),
                            );
                        }
                        RecorderEvent::Stopped { .. } => break,
                        _ => {}
                    }
                }
            });

            // Watchdog: if the recorder faults on its own (device gone, disk
            // critical), finish the bookkeeping even without a user stop.
            let watch = app.clone();
            std::thread::spawn(move || loop {
                std::thread::sleep(std::time::Duration::from_millis(500));
                let state = watch.state::<AppState>();
                let finished = state
                    .recorder
                    .lock()
                    .unwrap()
                    .as_ref()
                    .map(|r| r.is_finished())
                    .unwrap_or(true);
                if finished {
                    if state.is_recording() {
                        stop_and_process(watch.clone());
                    }
                    return;
                }
            });
        }
        Err(e) => {
            let _ = app.emit("ov://notice", format!("Can't record: {e}"));
        }
    }
}

/// Synchronous stop for app exit: audio is finalized on disk BEFORE this
/// returns; transcription is deliberately skipped (the row stays at
/// Transcribing and launch reconciliation picks it up next time).
pub fn stop_for_quit(app: &AppHandle) {
    let state = app.state::<AppState>();
    let Some(recorder) = state.recorder.lock().unwrap().take() else {
        return;
    };
    if let Ok(summary) = recorder.stop() {
        let store = state.store.lock().unwrap();
        let _ = store.finish_recording(
            &state.account_id,
            &summary.recording_id,
            ov_store::Store::now_ms(),
            summary.duration_secs,
            summary.faulted,
            RecordingStatus::Transcribing,
        );
    }
}

pub fn stop_and_process(app: AppHandle) {
    let state = app.state::<AppState>();
    let Some(recorder) = state.recorder.lock().unwrap().take() else {
        return;
    };
    *state.pressed_at.lock().unwrap() = None;
    // Capture the insertion target BEFORE anything else: the frontmost app
    // is where the user was dictating.
    let target = frontmost_app();
    let _ = app.emit("ov://state", "transcribing");

    std::thread::spawn(move || {
        let state = app.state::<AppState>();
        let summary = match recorder.stop() {
            Ok(s) => s,
            Err(e) => {
                let _ = app.emit("ov://notice", format!("Stop failed ({e}) — audio is on disk"));
                let _ = app.emit("ov://state", "idle");
                return;
            }
        };
        {
            let store = state.store.lock().unwrap();
            let _ = store.finish_recording(
                &state.account_id,
                &summary.recording_id,
                ov_store::Store::now_ms(),
                summary.duration_secs,
                summary.faulted,
                RecordingStatus::Transcribing,
            );
        }
        process_session(
            &app,
            &summary.recording_id,
            summary.duration_secs,
            target,
            summary.faulted,
            true,
        );
        let _ = app.emit("ov://state", "idle");
        // Leave the pill up briefly so its final state (inserted / error) is
        // readable, then fade.
        std::thread::sleep(Duration::from_millis(1400));
        // A new recording may have started in the meantime — don't yank its HUD.
        if !app.state::<AppState>().is_recording() {
            hud_hide(&app);
        }
    });
}

/// Run `f` with the loaded engine, waiting (bounded) for the background
/// loader first. Errors leave the recording reconcilable — never lost.
fn with_engine<T>(
    state: &AppState,
    f: impl FnOnce(&mut AsrEngine) -> T,
) -> std::result::Result<T, String> {
    let (lock, cvar) = &*state.engine;
    let mut slot = lock.lock().unwrap();
    let deadline = Instant::now() + ENGINE_WAIT;
    loop {
        match &mut *slot {
            EngineSlot::Ready(engine) => return Ok(f(engine)),
            EngineSlot::Failed(e) => return Err(e.clone()),
            EngineSlot::Loading => {
                let now = Instant::now();
                if now >= deadline {
                    return Err("engine load timed out".into());
                }
                let (s, _) = cvar.wait_timeout(slot, deadline - now).unwrap();
                slot = s;
            }
        }
    }
}

/// Transcribe a finished session and route the text. `deliver` is false for
/// recovered/reconciled sessions (transcribe + store only, no surprise
/// insertions). `faulted` sessions never auto-insert either — a recording
/// that ended because the mic died must not paste a half-sentence unasked.
pub fn process_session(
    app: &AppHandle,
    recording_id: &str,
    duration_secs: f64,
    target: Option<FrontmostApp>,
    faulted: bool,
    deliver: bool,
) {
    let state = app.state::<AppState>();
    let session_dir = state.recordings_dir.join(recording_id);

    // Assemble PCM from the session's chunks, tracking gaps: a transcript
    // with a silently missing middle must never look healthy.
    let mut chunk_gaps = 0u32;
    let pcm: Vec<i16> = match Manifest::load(&session_dir) {
        Ok(manifest) => {
            let mut all = Vec::new();
            for chunk in &manifest.chunks {
                match wav::read_samples(&session_dir.join(&chunk.file)) {
                    Ok((_, samples)) => all.extend(samples),
                    Err(e) => {
                        chunk_gaps += 1;
                        let _ = app.emit("ov://notice", format!("Chunk read failed: {e}"));
                    }
                }
            }
            all
        }
        Err(e) => {
            mark_failed(app, recording_id, &format!("manifest: {e}"));
            return;
        }
    };
    if pcm.is_empty() {
        mark_failed(app, recording_id, "no audio samples");
        return;
    }

    // Transcribe (waits for the loader if needed; audio already safe on disk).
    let dictionary = {
        let store = state.store.lock().unwrap();
        store.dictionary(&state.account_id).unwrap_or_default()
    };
    let result = match with_engine(&state, |engine| engine.transcribe(&pcm, &dictionary)) {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => {
            mark_failed(app, recording_id, &format!("transcription: {e}"));
            return;
        }
        Err(e) => {
            mark_failed(app, recording_id, &format!("engine: {e}"));
            return;
        }
    };

    // Store transcript + title. Chunk gaps mark the recording Failed even
    // though a (partial) transcript exists — visible in history, and the
    // stored transcript keeps reconciliation from retrying a corrupt chunk
    // forever.
    {
        let store = state.store.lock().unwrap();
        let segments = serde_json::to_string(
            &result
                .segments
                .iter()
                .map(|s| serde_json::json!({"start_s": s.start_s, "end_s": s.end_s, "text": s.text}))
                .collect::<Vec<_>>(),
        )
        .ok();
        let _ = store.insert_transcript(
            &state.account_id,
            recording_id,
            result.engine,
            &result.text,
            segments.as_deref(),
        );
        let title: String = result.text.split_whitespace().take(7).collect::<Vec<_>>().join(" ");
        if !title.is_empty() {
            let _ = store.set_recording_title(&state.account_id, recording_id, &title);
        }
        let status = if chunk_gaps > 0 {
            RecordingStatus::Failed
        } else {
            RecordingStatus::Done
        };
        let _ = store.set_recording_status(&state.account_id, recording_id, status);
    }

    let flagged = !result.flags.is_empty();
    let _ = app.emit(
        "ov://transcript",
        serde_json::json!({
            "recording_id": recording_id,
            "text": result.text,
            "flags": format!("{:?}", result.flags),
            "engine": result.engine,
            "wall_ms": result.wall_ms,
            "audio_secs": result.audio_secs,
        }),
    );

    let _ = app.emit("ov://history-changed", ());
    if !deliver || result.text.is_empty() {
        return;
    }
    // Anything that deserves human eyes opens the review window instead of
    // inserting: long memos (DECISIONS #8), suspect transcripts (#11), audio
    // gaps, and fault-ended recordings.
    if chunk_gaps > 0 || faulted || flagged || duration_secs > insert_threshold(&state) {
        open_review(app, recording_id, target);
        return;
    }
    // The user may have switched apps during transcription; pasting into a
    // different app than they dictated in would be worse than a clipboard.
    let now_front = frontmost_app();
    if let (Some(t), Some(f)) = (&target, &now_front) {
        if t.bundle_id != f.bundle_id {
            clipboard_only(
                app,
                &result.text,
                &format!("you switched to {} — text on your clipboard", f.name),
            );
            return;
        }
    }
    {
        match insert_text(&result.text, InsertMethod::PasteRestore)
            .or_else(|e| match e {
                // Paste path failed outright — try typing before giving up.
                MacError::Insert(_) => insert_text(&result.text, InsertMethod::UnicodeTyping),
                other => Err(other),
            }) {
            Ok(outcome) => {
                let _ = app.emit(
                    "ov://inserted",
                    serde_json::json!({
                        "app": target.map(|t| t.name),
                        "method": format!("{:?}", outcome.method),
                    }),
                );
            }
            Err(MacError::SecureInput) => {
                clipboard_only(app, &result.text, "secure field — text on your clipboard");
            }
            Err(MacError::NotTrusted) => {
                clipboard_only(
                    app,
                    &result.text,
                    "grant Accessibility to insert directly — text on your clipboard",
                );
            }
            Err(e) => {
                clipboard_only(app, &result.text, &format!("insert failed ({e}) — on your clipboard"));
            }
        }
    }
}

fn insert_threshold(state: &AppState) -> f64 {
    state
        .store
        .lock()
        .unwrap()
        .get_setting(&state.account_id, "insert_threshold_secs")
        .ok()
        .flatten()
        .and_then(|v| v.parse().ok())
        .unwrap_or(DEFAULT_INSERT_THRESHOLD_SECS)
}

fn clipboard_only(app: &AppHandle, text: &str, notice: &str) {
    ov_mac::set_clipboard(text);
    let _ = app.emit("ov://notice", notice.to_string());
}

fn mark_failed(app: &AppHandle, recording_id: &str, reason: &str) {
    let state = app.state::<AppState>();
    {
        let store = state.store.lock().unwrap();
        let _ =
            store.set_recording_status(&state.account_id, recording_id, RecordingStatus::Failed);
    }
    let _ = app.emit(
        "ov://notice",
        format!("Audio saved; transcription pending — {reason}"),
    );
    // HUD error state ("Audio saved — transcription will retry · Retry now"):
    // needs clicks, so lift the click-through while it shows.
    let _ = app.emit(
        "ov://fault",
        serde_json::json!({ "recording_id": recording_id }),
    );
    if let Some(w) = app.get_webview_window("hud") {
        let _ = w.set_ignore_cursor_events(false);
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
            process_session(&app, &rec.id, rec.duration_secs, None, rec.faulted, false);
        }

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
